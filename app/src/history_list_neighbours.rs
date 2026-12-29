//! Direct edges within the displayed list. The UI may append pages while a
//! cancelled request unwinds, so take commit pointers, never the graph Arc.
use revgrove_git::{CancelToken, Commit, HISTORY_LINK_LIMIT, RelatedCommit};
use std::{collections::HashSet, sync::Arc};

pub(super) struct Listed {
    rows: Vec<Arc<Commit>>,
    child_of: Option<String>,
    first_parent: bool,
}

fn parents(commit: &Commit, first_only: bool) -> &[String] {
    if first_only && !commit.parents.is_empty() {
        &commit.parents[..1]
    } else {
        &commit.parents
    }
}

impl Listed {
    pub(super) fn capture(
        commits: &[Arc<Commit>],
        visible: &[usize],
        index: impl Fn(&str) -> Option<usize>,
        source: &str,
        children: bool,
        first_parent: bool,
    ) -> Option<Self> {
        let row = index(source)?;
        let pos = visible.binary_search(&row).ok()?;
        let commit = commits.get(row).filter(|c| c.id == source)?;
        let rows = if children {
            // Both --date-order and --topo-order visit children before
            // parents. Keep the order of the visible rows, including merges.
            visible[..pos]
                .iter()
                .map(|&i| commits.get(i).cloned())
                .collect::<Option<Vec<_>>>()?
        } else {
            // Restrict the real parent list before filtering. A visible
            // second parent cannot replace a filtered-out first parent.
            let mut seen = HashSet::new();
            parents(commit, first_parent)
                .iter()
                .filter_map(|id| {
                    let i = index(id)?;
                    visible.binary_search(&i).ok()?;
                    let c = commits.get(i).filter(|c| c.id == *id)?;
                    seen.insert(i).then(|| c.clone())
                })
                .take(HISTORY_LINK_LIMIT + 1)
                .collect()
        };
        Some(Self {
            rows,
            child_of: children.then(|| source.to_owned()),
            first_parent,
        })
    }

    pub(super) fn resolve(self, cancel: &CancelToken) -> (Vec<RelatedCommit>, bool) {
        let mut items = Vec::new();
        for c in self.rows {
            if cancel.is_cancelled() {
                return (Vec::new(), false);
            }
            if let Some(source) = &self.child_of
                && !parents(&c, self.first_parent).contains(source)
            {
                continue;
            }
            if items.len() == HISTORY_LINK_LIMIT {
                return (items, true);
            }
            // This is a compact picker. A single Git field in the loaded
            // history may be several MiB, so bound the copied preview text.
            let preview = |s: &str| {
                if s.len() > 1024 {
                    format!("{}…", &s[..s.floor_char_boundary(1024)])
                } else {
                    s.to_owned()
                }
            };
            items.push(RelatedCommit {
                id: c.id.clone(),
                subject: preview(&c.subject),
                author: preview(&c.author),
                timestamp: c.timestamp,
            });
        }
        (items, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, parents: &[&str]) -> Arc<Commit> {
        Arc::new(Commit {
            id: id.into(),
            parents: parents.iter().map(|s| (*s).into()).collect(),
            author: "甲".into(),
            email: String::new(),
            timestamp: 7,
            committer_timestamp: 9,
            subject: format!("提交 {id}"),
            body: String::new(),
            decorations: vec![],
        })
    }

    fn list(
        rows: &[Arc<Commit>],
        visible: &[usize],
        source: &str,
        children: bool,
        first: bool,
    ) -> Option<Listed> {
        Listed::capture(
            rows,
            visible,
            |id| rows.iter().position(|c| c.id == id),
            source,
            children,
            first,
        )
    }

    #[test]
    fn parents_keep_git_order_and_never_promote_a_hidden_first_parent() {
        let rows = [
            row("merge", &["first", "second", "first", "not-loaded"]),
            row("second", &[]),
            row("first", &[]),
        ];
        let ids = |visible: &[usize], first| {
            let step = list(&rows, visible, "merge", false, first).unwrap();
            let (items, partial) = step.resolve(&CancelToken::new());
            assert!(!partial);
            items.into_iter().map(|c| c.id).collect::<Vec<_>>()
        };
        assert_eq!(ids(&[0, 1, 2], false), ["first", "second"]);
        assert_eq!(ids(&[0, 1, 2], true), ["first"]);
        assert_eq!(ids(&[0, 1], false), ["second"]);
        assert!(ids(&[0, 1], true).is_empty());
        assert!(list(&rows, &[1, 2], "merge", false, false).is_none());
        assert!(list(&rows, &[0, 1, 2], "missing", true, false).is_none());
    }

    #[test]
    fn children_use_visible_edges_in_row_order_without_bridging_a_gap() {
        let root = "b".repeat(64);
        let similar = format!("{}a", &root[..63]);
        let rows = [
            row("grandchild", &["hidden"]),
            row("merge", &["other", &root]),
            row("unrelated", &[&similar]),
            row("hidden", &[&root]),
            row("direct", &[&root]),
            row(&root, &[]),
        ];
        let ids = |visible: &[usize], first| {
            let step = list(&rows, visible, &root, true, first).unwrap();
            let (items, partial) = step.resolve(&CancelToken::new());
            assert!(!partial);
            items.into_iter().map(|c| c.id).collect::<Vec<_>>()
        };
        assert_eq!(ids(&[0, 1, 2, 4, 5], false), ["merge", "direct"]);
        assert_eq!(ids(&[0, 1, 2, 4, 5], true), ["direct"]);
        assert!(ids(&[0, 2, 5], false).is_empty());
    }

    #[test]
    fn bounded_picker_marks_only_an_actual_extra_match_and_cancels_cleanly() {
        let mut rows: Vec<_> = (0..=HISTORY_LINK_LIMIT)
            .map(|i| row(&i.to_string(), &["base"]))
            .collect();
        Arc::make_mut(&mut rows[1]).subject = "中文内容".repeat(1024);
        rows.push(row("base", &[]));
        let visible: Vec<_> = (0..rows.len()).collect();
        let step = |visible: &[usize]| list(&rows, visible, "base", true, false).unwrap();
        let (items, partial) = step(&visible).resolve(&CancelToken::new());
        assert!(partial);
        assert_eq!(items.len(), HISTORY_LINK_LIMIT);
        assert!(items[1].subject.ends_with('…'));
        assert!(items[1].subject.len() <= 1027);
        let (items, partial) = step(&visible[1..]).resolve(&CancelToken::new());
        assert!(!partial);
        assert_eq!(items.len(), HISTORY_LINK_LIMIT);
        let token = CancelToken::new();
        token.cancel();
        assert_eq!(step(&visible).resolve(&token), (vec![], false));
    }
}
