//! One cheap outline for the visible worktrees and refs. The underlying
//! arrays retain Git's exact order and identity after filtering and folding.
use revgrove_git::{Ref, RefKind, Worktree};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

const FOLDER_DEPTH: usize = 6;

#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
pub enum Group {
    Trees,
    Local,
    Remote,
    Tags,
    // Appended to keep existing sidebar group identities unchanged.
    Pinned,
}
impl Group {
    pub fn title(self) -> &'static str {
        match self {
            Self::Trees => "工作树",
            Self::Local => "本地分支",
            Self::Remote => "远程分支",
            Self::Tags => "标签",
            Self::Pinned => "已固定分支",
        }
    }
    fn from(kind: RefKind) -> Self {
        match kind {
            RefKind::Local => Self::Local,
            RefKind::Remote => Self::Remote,
            RefKind::Tag => Self::Tags,
        }
    }
}
#[derive(Debug)]
pub enum Row {
    Title(Group, usize),
    Tree(usize),
    Pinned(usize),
    Folder {
        group: Group,
        prefix: String,
        depth: usize,
        total: usize,
    },
    Leaf {
        index: usize,
        depth: usize,
        offset: usize,
        checkout: Option<usize>,
    },
}
impl Row {
    pub fn selectable(&self) -> bool {
        matches!(self, Self::Leaf { .. } | Self::Tree(_) | Self::Pinned(_))
    }
}
#[derive(Clone, Debug)]
pub struct Filter {
    pub text: String,
    pub flat: bool,
    pub closed: [bool; 5],
    pub(super) pins: Arc<PinOrder>,
    // Branch folders start closed, tag folders start open. Store only
    // explicit changes so newly fetched branch prefixes also start closed.
    folder_overrides: BTreeSet<(Group, String)>,
}
impl Default for Filter {
    fn default() -> Self {
        Self {
            text: String::new(),
            flat: false,
            closed: [true; 5],
            pins: Default::default(),
            folder_overrides: Default::default(),
        }
    }
}
#[derive(Default, Debug)]
pub(super) struct PinOrder(HashMap<String, usize>);

impl PinOrder {
    pub(super) fn new(names: &[String]) -> Self {
        Self(
            names
                .iter()
                .enumerate()
                .map(|(position, name)| (name.clone(), position))
                .collect(),
        )
    }

    fn position(&self, r: &Ref) -> Option<usize> {
        if r.kind != RefKind::Local
            || r.full_name.strip_prefix("refs/heads/") != Some(r.name.as_str())
        {
            return None;
        }
        self.0.get(&r.full_name).copied()
    }

    pub(super) fn contains(&self, r: &Ref) -> bool {
        self.position(r).is_some()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl Filter {
    /// Reveal exactly one local branch. Matching text and folded siblings
    /// stay intact, including same-named remote and tag folders.
    pub(super) fn reveal_local(&mut self, item: &Ref) -> bool {
        if item.kind != RefKind::Local || !item.current {
            return false;
        }
        self.closed[Group::Local as usize] = false;
        for (slash, _) in item.name.match_indices('/').take(FOLDER_DEPTH) {
            self.folder_overrides
                .insert((Group::Local, item.name[..slash].to_owned()));
        }
        let hidden = !self.text.is_empty()
            && !ref_matches(&self.text.split_whitespace().collect::<Vec<_>>(), item);
        if hidden {
            self.text.clear();
        }
        hidden
    }

    pub fn folder_closed(&self, group: Group, prefix: &str) -> bool {
        matches!(group, Group::Local | Group::Remote)
            ^ self.folder_overrides.contains(&(group, prefix.to_owned()))
    }
    pub fn toggle(&mut self, group: Group, prefix: String) {
        let value = (group, prefix);
        if !self.folder_overrides.remove(&value) {
            self.folder_overrides.insert(value);
        }
    }
    pub fn expanded(&self, group: Group) -> bool {
        !self.text.is_empty() || !self.closed[group as usize]
    }
    pub fn rows(&self, trees: &[Worktree], refs: &[Ref], cancelled: impl Fn() -> bool) -> Vec<Row> {
        let mut out = Vec::new();
        let mut groups: [Vec<usize>; 5] = Default::default();
        let mut pinned = vec![None; self.pins.0.len()];
        let words: Vec<_> = self.text.split_whitespace().collect();
        let query = !words.is_empty();
        let mut used = HashMap::new();
        for (i, t) in trees.iter().enumerate() {
            if let Some(branch) = &t.branch {
                used.insert(branch.as_str(), i);
            }
            if !query
                || contains(
                    &words,
                    format!(
                        "{} {} {}",
                        t.path.display(),
                        t.branch.as_deref().unwrap_or(""),
                        t.head.as_deref().unwrap_or("")
                    ),
                )
            {
                groups[0].push(i);
            }
        }
        for (i, r) in refs.iter().enumerate() {
            if i % 128 == 0 && cancelled() {
                return vec![];
            }
            if !query || ref_matches(&words, r) {
                groups[Group::from(r.kind) as usize].push(i);
                if !pinned.is_empty()
                    && let Some(position) = self.pins.position(r)
                    && let Some(slot) = pinned.get_mut(position)
                {
                    *slot = Some(i);
                }
            }
        }
        groups[Group::Pinned as usize].extend(pinned.into_iter().flatten());
        for group in [
            Group::Pinned,
            Group::Trees,
            Group::Local,
            Group::Remote,
            Group::Tags,
        ] {
            let entries = &groups[group as usize];
            if (query || group == Group::Pinned) && entries.is_empty() {
                continue;
            }
            out.push(Row::Title(group, entries.len()));
            if !self.expanded(group) {
                continue;
            }
            if group == Group::Trees {
                // A worktree row is an actual checkout, never a synthetic
                // folder. Group by the checked out branch, keeping Git's
                // original indices for opening, selection and occupancy.
                let nested =
                    |i: &usize| trees[*i].branch.as_deref().is_some_and(|b| b.contains('/'));
                if self.flat || query {
                    out.extend(entries.iter().copied().map(Row::Tree));
                } else {
                    out.extend(entries.iter().copied().filter(nested).map(Row::Tree));
                    out.extend(
                        entries
                            .iter()
                            .copied()
                            .filter(|i| !nested(i))
                            .map(Row::Tree),
                    );
                }
                continue;
            }
            if group == Group::Pinned {
                for (n, &index) in entries.iter().enumerate() {
                    if n % 128 == 0 && cancelled() {
                        return vec![];
                    }
                    out.push(Row::Pinned(index));
                }
                continue;
            }
            // Git sorts bytewise by full name. All names under a given
            // directory prefix are therefore contiguous in our filtered list.
            let mut parents: Vec<(&str, usize, bool)> = vec![];
            // Delay only direct children, not entire subtrees. Flush them
            // when leaving their parent, after all its subfolders. This keeps
            // sibling order without sorting or renumbering the shared refs.
            let folders_first = group == Group::Local && !self.flat && !query;
            let mut leaves: [Vec<Row>; FOLDER_DEPTH + 1] = Default::default();
            for &index in entries {
                if index % 128 == 0 && cancelled() {
                    return vec![];
                }
                let name = &refs[index].name;
                let mut offset = 0;
                let mut depth = 0;
                let mut hidden = false;
                if !self.flat && !query {
                    for (slash, _) in name.match_indices('/').take(FOLDER_DEPTH) {
                        let key = &name[..slash];
                        if parents.get(depth).is_none_or(|p| p.0 != key) {
                            if folders_first {
                                for rows in leaves[depth + 1..].iter_mut().rev() {
                                    out.append(rows);
                                }
                            }
                            parents.truncate(depth);
                            let fold = self.folder_closed(group, key);
                            parents.push((key, out.len(), fold));
                            out.push(Row::Folder {
                                group,
                                prefix: key.to_owned(),
                                depth,
                                total: 0,
                            });
                        }
                        let (_, at, fold) = parents[depth];
                        if let Row::Folder { total, .. } = &mut out[at] {
                            *total += 1
                        }
                        if fold {
                            hidden = true;
                            break;
                        }
                        offset = slash + 1;
                        depth += 1;
                    }
                }
                if !hidden {
                    let checkout = if group == Group::Local {
                        used.get(name.as_str()).copied()
                    } else {
                        None
                    };
                    let row = Row::Leaf {
                        index,
                        depth,
                        offset,
                        checkout,
                    };
                    if folders_first {
                        leaves[depth].push(row);
                    } else {
                        out.push(row);
                    }
                }
            }
            for rows in leaves.iter_mut().rev() {
                out.append(rows);
            }
        }
        out
    }
}
fn ref_matches(words: &[&str], r: &Ref) -> bool {
    contains(
        words,
        format!(
            "{} {} {} {}",
            r.name,
            r.full_name,
            r.id,
            r.upstream.as_deref().unwrap_or("")
        ),
    )
}

fn contains(words: &[&str], haystack: String) -> bool {
    let haystack = haystack.to_lowercase();
    words.iter().all(|w| haystack.contains(*w))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item(name: &str, kind: RefKind) -> Ref {
        Ref {
            name: name.to_owned(),
            full_name: name.to_owned(),
            kind,
            id: "a".repeat(40),
            upstream: None,
            current: false,
        }
    }
    #[test]
    fn local_folders_precede_leaf_siblings_without_reindexing_worktrees() {
        let refs = [
            "aaa",
            "abc/0",
            "abc/team/a",
            "abc/team/组/1",
            "abc/z",
            "beta",
            "末/尾",
        ]
        .map(|name| item(name, RefKind::Local));
        let trees = ["aaa", "末/尾", "beta", "abc/team/a"].map(|name| Worktree {
            path: name.into(),
            head: Some("a".repeat(40)),
            branch: Some(name.into()),
            bare: false,
            detached: false,
            locked: None,
            prunable: None,
        });
        let mut f = Filter::default();
        f.closed[Group::Trees as usize] = false;
        f.closed[Group::Local as usize] = false;
        let rows = f.rows(&trees, &refs, || false);
        assert!(matches!(
            &rows[1..5],
            [Row::Tree(1), Row::Tree(3), Row::Tree(0), Row::Tree(2)]
        ));
        assert!(matches!(&rows[6..10], [
            Row::Folder { prefix, total: 4, .. }, Row::Folder { total: 1, .. },
            Row::Leaf { index: 0, .. }, Row::Leaf { index: 5, .. }
        ] if prefix == "abc"));
        for key in ["abc", "abc/team", "abc/team/组", "末"] {
            f.toggle(Group::Local, key.into());
        }
        let indices = |f: &Filter| {
            f.rows(&trees, &refs, || false)
                .into_iter()
                .filter_map(|row| {
                    if let Row::Leaf {
                        index, checkout, ..
                    } = row
                    {
                        Some((index, checkout))
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            indices(&f),
            [
                (3, None),
                (2, Some(3)),
                (1, None),
                (4, None),
                (6, Some(1)),
                (0, Some(0)),
                (5, Some(2))
            ]
        );
        f.flat = true;
        assert_eq!(
            indices(&f).iter().map(|e| e.0).collect::<Vec<_>>(),
            (0..7).collect::<Vec<_>>()
        );
        f.flat = false;
        f.text = "abc".into();
        assert_eq!(indices(&f), [(1, None), (2, Some(3)), (3, None), (4, None)]);
    }

    #[test]
    fn a_fresh_outline_folds_all_branch_levels_and_search_never_changes_the_choices() {
        let trees = [Worktree {
            path: "linked tree".into(),
            head: Some("a".repeat(40)),
            branch: Some("team/甲/topic".into()),
            bare: false,
            detached: false,
            locked: None,
            prunable: None,
        }];
        let refs = [
            item("team/甲/topic", RefKind::Local),
            item("team/甲/topic", RefKind::Remote),
            item("team/甲/topic", RefKind::Tag),
        ];
        let mut f = Filter::default();
        let rows = |f: &Filter| f.rows(&trees, &refs, || false);
        assert!(matches!(
            &rows(&f)[..],
            [
                Row::Title(Group::Trees, 1),
                Row::Title(Group::Local, 1),
                Row::Title(Group::Remote, 1),
                Row::Title(Group::Tags, 1)
            ]
        ));
        f.text = "topic".into();
        assert_eq!(rows(&f).iter().filter(|r| r.selectable()).count(), 4);
        f.text.clear();
        assert_eq!(rows(&f).len(), 4);
        for group in [Group::Trees, Group::Local, Group::Remote] {
            f.closed[group as usize] = false;
        }
        assert_eq!(rows(&f).iter().filter(|r| r.selectable()).count(), 1);
        f.toggle(Group::Local, "team".into());
        assert!(rows(&f).iter().any(|r| matches!(
            r,
            Row::Folder {
                group: Group::Local,
                depth: 1,
                total: 1,
                ..
            }
        )));
        assert!(f.folder_closed(Group::Remote, "team"));
        assert!(!f.folder_closed(Group::Tags, "team"));
        assert!(f.folder_closed(Group::Local, "team/甲"));
        f.toggle(Group::Local, "team/甲".into());
        f.text = "absent".into();
        assert!(rows(&f).is_empty());
        f.text.clear();
        f.closed[Group::Local as usize] = true;
        assert_eq!(rows(&f).iter().filter(|r| r.selectable()).count(), 1);
        f.closed[Group::Local as usize] = false;
        let refreshed = f.clone();
        assert!(rows(&refreshed).iter().any(|r| matches!(
            r,
            Row::Leaf {
                index: 0,
                checkout: Some(0),
                depth: 2,
                ..
            }
        )));
        assert!(refreshed.folder_closed(Group::Local, "team/新目录"));
        assert!(refreshed.folder_closed(Group::Remote, "team"));
        f.flat = true;
        assert_eq!(rows(&f).iter().filter(|r| r.selectable()).count(), 3);
        f.flat = false;
        assert_eq!(rows(&f).iter().filter(|r| r.selectable()).count(), 2);
    }
    #[test]
    fn collapsed_namespaces_do_not_lose_or_reindex_sibling_refs() {
        let refs = [
            item("dev/一", RefKind::Local),
            item("dev/项目/二", RefKind::Local),
            item("dev/项目/四", RefKind::Local),
            item("devA", RefKind::Local),
            item("dev/项目/三", RefKind::Remote),
            item("dev/项目/三", RefKind::Tag),
        ];
        let mut f = Filter::default();
        for group in [Group::Local, Group::Remote] {
            f.closed[group as usize] = false;
            f.toggle(group, "dev".into());
            f.toggle(group, "dev/项目".into());
        }
        f.toggle(Group::Local, "dev/项目".into());
        let rows = f.rows(&[], &refs, || false);
        let leaves = rows
            .iter()
            .filter_map(|r| {
                if let Row::Leaf { index, .. } = r {
                    Some(*index)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        assert_eq!(leaves, [0, 3, 4]);
        assert!(rows.iter().any(|r| matches!(
            r,
            Row::Folder {
                group: Group::Local,
                depth: 1,
                total: 2,
                ..
            }
        )));
        f.text = "项目 三".into();
        let rows = f.rows(&[], &refs, || false);
        assert_eq!(rows.iter().filter(|r| r.selectable()).count(), 2);
        assert!(rows.iter().any(|r| matches!(
            r,
            Row::Leaf {
                index: 5,
                offset: 0,
                ..
            }
        )));
    }
    #[test]
    fn reveal_opens_only_current_local_ancestors_and_clears_only_hiding_filters() {
        let mut branch = item("team/组/主线", RefKind::Local);
        branch.current = true;
        let same_tag = item("team/组/主线", RefKind::Tag);
        let refs = [item("team/other/x", RefKind::Local), branch, same_tag];
        let mut f = Filter::default();
        f.closed[Group::Local as usize] = true;
        f.toggle(Group::Tags, "team".into());
        f.text = "other".into();
        assert!(!f.reveal_local(&refs[2]));
        assert_eq!(f.text, "other");
        assert!(f.reveal_local(&refs[1]));
        assert!(f.text.is_empty());
        assert!(f.expanded(Group::Local));
        assert!(f.folder_closed(Group::Local, "team/other"));
        assert!(f.folder_closed(Group::Remote, "team"));
        assert!(f.folder_closed(Group::Tags, "team"));
        let rows = f.rows(&[], &refs, || false);
        assert!(rows.iter().any(|r| matches!(r, Row::Leaf { index: 1, .. })));
        assert_eq!(rows.iter().filter(|r| r.selectable()).count(), 1);
        f.text = "team 主线".into();
        assert!(!f.reveal_local(&refs[1]));
        assert_eq!(f.text, "team 主线");
    }

    #[test]
    fn restored_pins_start_closed_and_search_respects_the_tabs_own_expansion() {
        let mut branch = item("team/版本", RefKind::Local);
        branch.full_name = format!("refs/heads/{}", branch.name);
        let pins = Arc::new(PinOrder::new(std::slice::from_ref(&branch.full_name)));
        let restored = || Filter {
            pins: pins.clone(),
            ..Default::default()
        };
        let rows = |f: &Filter| f.rows(&[], std::slice::from_ref(&branch), || false);
        let mut main = restored();
        assert!(matches!(
            &rows(&main)[..],
            [
                Row::Title(Group::Pinned, 1),
                Row::Title(Group::Trees, 0),
                Row::Title(Group::Local, 1),
                Row::Title(Group::Remote, 0),
                Row::Title(Group::Tags, 0),
            ]
        ));
        main.closed[Group::Pinned as usize] = false;
        let mut sibling = restored();
        for tab in [&mut main, &mut sibling] {
            tab.text = "版本".into();
            assert!(matches!(rows(tab)[1], Row::Pinned(0)));
            tab.text.clear();
        }
        assert!(matches!(rows(&main)[1], Row::Pinned(0)));
        assert!(matches!(rows(&sibling)[1], Row::Title(Group::Trees, 0)));
    }

    #[test]
    fn pins_preserve_order_and_keep_local_tree_folder_and_filter_semantics() {
        let mut refs = [
            item("team/main", RefKind::Local),
            item("team/版本", RefKind::Local),
            item("team/main", RefKind::Remote),
            item("team/main", RefKind::Tag),
        ];
        for (r, prefix) in refs.iter_mut().zip(["heads", "heads", "remotes", "tags"]) {
            r.full_name = format!("refs/{prefix}/{}", r.name);
        }
        refs[0].current = true;
        let pins = Arc::new(PinOrder::new(&[
            refs[1].full_name.clone(),
            "refs/heads/gone".into(),
            refs[0].full_name.clone(),
        ]));
        let mut f = Filter {
            pins,
            ..Default::default()
        };
        f.closed[Group::Pinned as usize] = false;
        f.closed[Group::Local as usize] = false;
        f.toggle(Group::Local, "team".into());
        let rows = f.rows(&[], &refs, || false);
        assert!(matches!(
            &rows[..],
            [
                Row::Title(Group::Pinned, 2),
                Row::Pinned(1),
                Row::Pinned(0),
                ..
            ]
        ));
        assert_eq!(
            rows.iter()
                .filter(|r| matches!(r, Row::Leaf { index: 0 | 1, .. }))
                .count(),
            2
        );
        f.toggle(Group::Local, "team".into());
        f.closed[Group::Local as usize] = true;
        let rows = f.rows(&[], &refs, || false);
        assert_eq!(
            rows.iter().filter(|r| matches!(r, Row::Pinned(_))).count(),
            2
        );
        assert!(
            !rows
                .iter()
                .any(|r| matches!(r, Row::Leaf { index: 0 | 1, .. }))
        );
        f.closed[Group::Pinned as usize] = true;
        assert!(
            !f.rows(&[], &refs, || false)
                .iter()
                .any(|r| matches!(r, Row::Pinned(_)))
        );
        f.text = "refs/heads/ 版本".into();
        let rows = f.rows(&[], &refs, || false);
        assert!(matches!(
            &rows[..],
            [
                Row::Title(Group::Pinned, 1),
                Row::Pinned(1),
                Row::Title(Group::Local, 1),
                Row::Leaf { index: 1, .. }
            ]
        ));
        assert!(f.reveal_local(&refs[0]));
        let rows = f.rows(&[], &refs, || false);
        assert!(rows.iter().any(|r| matches!(r, Row::Leaf { index: 0, .. })));
        assert!(!rows.iter().any(|r| matches!(r, Row::Pinned(_))));
        assert!(f.pins.contains(&refs[1]));
        assert!(!f.pins.contains(&refs[2]) && !f.pins.contains(&refs[3]));
    }

    #[test]
    fn a_large_filtered_namespace_retains_the_real_pin_index_and_cancels_cleanly() {
        let refs = (0..25_000)
            .map(|i| {
                let mut branch = item(&format!("group/name-{i:05}"), RefKind::Local);
                branch.full_name = format!("refs/heads/{}", branch.name);
                branch
            })
            .collect::<Vec<_>>();
        let mut filter = Filter {
            text: "24999".into(),
            pins: Arc::new(PinOrder::new(&[
                refs[24_999].full_name.clone(),
                refs[0].full_name.clone(),
            ])),
            ..Default::default()
        };
        let rows = filter.rows(&[], &refs, || false);
        assert!(matches!(rows.get(1), Some(Row::Pinned(24_999))));
        assert!(matches!(rows.last(), Some(Row::Leaf { index: 24_999, .. })));
        filter.text = "hidden".into();
        assert!(filter.rows(&[], &refs, || false).is_empty());
        filter.text.clear();
        assert!(filter.rows(&[], &refs, || true).is_empty());
        assert!(filter.pins.contains(&refs[24_999]));
    }

    #[test]
    fn long_ref_lists_are_searchable_past_the_old_render_limit() {
        let refs = (0..25_000)
            .map(|i| item(&format!("origin/issue/{i:05}"), RefKind::Remote))
            .collect::<Vec<_>>();
        let mut f = Filter::default();
        f.closed[Group::Remote as usize] = false;
        f.toggle(Group::Remote, "origin".into());
        f.toggle(Group::Remote, "origin/issue".into());
        assert_eq!(
            f.rows(&[], &refs, || false)
                .iter()
                .filter(|r| r.selectable())
                .count(),
            25_000
        );
        f.text = "24999".into();
        let rows = f.rows(&[], &refs, || false);
        assert!(matches!(rows.last(), Some(Row::Leaf { index: 24999, .. })));
        assert!(f.rows(&[], &refs, || true).is_empty());
    }
}
