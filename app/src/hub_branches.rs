//! Relationships are keyed by an exact branch, upstream ref or detached
//! commit. A display label or a coincidentally equal branch tip is not a link.
use super::{Hub, Page, Ref, RefKind, Target, Worktree};
use revgrove_operations::BranchDirectory;
use std::collections::{HashMap, HashSet};

// Repository::refs is ordered by full refname. A missing upstream must not
// fall through to a tag, a short name, the current checkout or an equal tip.
pub(super) fn endpoint<'a>(refs: &'a [Ref], local: &Ref, full: &str) -> Option<&'a Ref> {
    if local.kind != RefKind::Local || local.full_name == full {
        return None;
    }
    let index = refs
        .binary_search_by(|r| r.full_name.as_str().cmp(full))
        .ok()?;
    let item = &refs[index];
    matches!(item.kind, RefKind::Local | RefKind::Remote).then_some(item)
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum ScopeFilter {
    #[default]
    All,
    Local,
    Remote,
    Occupied,
    Free,
    Locked,
    Detached,
    Prunable,
    TreeDirty,
    TreeConflicts,
    TreeDiverged,
    TreeUnavailable,
    Assumed,
    Skipped,
}
impl ScopeFilter {
    pub fn options(page: Page) -> &'static [(Self, &'static str, &'static str)] {
        use ScopeFilter::*;
        match page {
            Page::Trees => &[
                (All, "hub-all", "全部"),
                (Locked, "hub-locked", "锁定"),
                (Detached, "hub-detached", "分离"),
                (Prunable, "hub-prunable", "失效"),
                (TreeDirty, "hub-tree-dirty", "有修改"),
                (TreeConflicts, "hub-tree-conflicts", "冲突"),
                (TreeDiverged, "hub-tree-diverged", "待同步"),
                (TreeUnavailable, "hub-tree-unavailable", "不可用"),
            ],
            Page::Branches => &[
                (All, "hub-all", "全部"),
                (Local, "hub-local", "本地"),
                (Remote, "hub-remote", "远程"),
                (Occupied, "hub-occupied", "占用"),
                (Free, "hub-free", "空闲"),
            ],
            Page::Index => &[
                (All, "hub-all", "全部"),
                (Assumed, "hub-assumed", "假定未改"),
                (Skipped, "hub-skipped", "跳过工作树"),
            ],
            _ => &[],
        }
    }
    pub fn flag(self, flag: revgrove_operations::IndexFlag) -> bool {
        use revgrove_operations::IndexFlag::*;
        match self {
            Self::Assumed => matches!(flag, Assume | Both),
            Self::Skipped => matches!(flag, Skip | Both),
            _ => true,
        }
    }
    pub fn tree(self, tree: &Worktree) -> bool {
        match self {
            Self::Locked => tree.locked.is_some(),
            Self::Detached => tree.detached,
            Self::Prunable => tree.prunable.is_some(),
            _ => true,
        }
    }
}

#[derive(Default)]
pub(super) struct Links {
    occupied: HashMap<String, usize>,
    tracked: HashMap<String, Vec<usize>>,
    detached: HashMap<String, Vec<usize>>,
    pub directory: Option<BranchDirectory>,
}
impl Links {
    pub fn new(trees: &[Worktree], directory: Option<BranchDirectory>) -> Self {
        let mut result = Self::default();
        for (index, tree) in trees.iter().enumerate() {
            if tree.bare {
                continue;
            }
            if let Some(name) = &tree.branch {
                result.occupied.insert(name.clone(), index);
                if let Some(full) = directory.as_ref().and_then(|d| d.upstream(name)) {
                    result
                        .tracked
                        .entry(full.to_owned())
                        .or_default()
                        .push(index);
                }
            } else if tree.detached
                && let Some(id) = &tree.head
            {
                result.detached.entry(id.clone()).or_default().push(index);
            }
        }
        result.directory = directory;
        result
    }
    pub fn occupied(&self, name: &str) -> Option<usize> {
        self.occupied.get(name).copied()
    }
    pub fn related(&self, r: &Ref) -> &[usize] {
        match r.kind {
            RefKind::Local => None,
            RefKind::Remote => self.tracked.get(&r.full_name),
            RefKind::Tag => self.detached.get(&r.id),
        }
        .map_or(&[], Vec::as_slice)
    }
    pub fn note(&self, r: &Ref) -> Option<&str> {
        if r.kind != RefKind::Local {
            return None;
        }
        self.directory.as_ref()?.description(&r.name)
    }
    fn free(&self, r: &Ref) -> bool {
        r.kind == RefKind::Local && !r.current && !self.occupied.contains_key(&r.name)
    }
    pub fn selectable(&self, r: &Ref) -> bool {
        self.free(r) && !revgrove_operations::DeleteBranchesPlan::protected(&r.name)
    }
    pub fn matches(&self, scope: ScopeFilter, r: &Ref) -> bool {
        match scope {
            ScopeFilter::Local => r.kind == RefKind::Local,
            ScopeFilter::Remote => r.kind == RefKind::Remote,
            ScopeFilter::Occupied => r.kind == RefKind::Local && !self.free(r),
            ScopeFilter::Free => self.free(r),
            _ => true,
        }
    }
}

impl Hub {
    pub(super) fn invalidate_rows(&mut self) {
        // Moving the selection alone must preserve double-click state on a
        // tree or index row. A changed filter, order or batch cancels the press.
        self.rows_revision += 1;
        self.selection_revision += 1;
    }

    pub(super) fn set_batch(&mut self, enabled: bool) {
        self.picks = enabled.then(Picks::new);
        self.pick_counts.take();
        self.invalidate_rows();
    }

    pub(super) fn reset_rows(&mut self) {
        if self.page == Page::Trees {
            // A new search or scope supersedes the pending F5 selection.
            self.target = None;
        }
        self.distances.cancel();
        self.upstream_notice = None;
        self.visible.take();
        self.pick_counts.take();
        // A new filter may keep the same first item. Invalidate the old
        // card even when neither its visible nor its source index changed.
        self.invalidate_rows();
        self.selected = 0;
        self.scroll
            .scroll_to_item_strict(0, gpui::ScrollStrategy::Top);
    }
    pub(super) fn current_target(&self) -> Option<Target> {
        let i = *self.indexes().get(self.selected)?;
        match self.page {
            Page::Trees => Some(Target::Tree(self.trees.get(i)?.path.clone())),
            Page::Index => Some(Target::IndexPath(self.flags.entries.get(i)?.path.clone())),
            Page::Branches | Page::Tags => {
                Some(Target::Reference(self.references.get(i)?.full_name.clone()))
            }
            _ => None,
        }
    }
    pub(super) fn toggle_pick(&mut self, i: usize) {
        if self.indexes().get(self.selected) != Some(&i) {
            return;
        }
        if let Some(picks) = self.picks.as_mut()
            && let Some(item) = self.references.get(i)
            && self.links.selectable(item)
        {
            let removed = picks.remove(&item.full_name);
            if !removed {
                picks.insert(item.full_name.clone());
            }
            // The item is visible and selectable. Update the cached count in
            // place, even when clicking near the end of a very long list.
            if let Some((count, _)) = self.pick_counts.get_mut() {
                if removed {
                    *count -= 1;
                } else {
                    *count += 1;
                }
            }
            self.invalidate_rows();
        }
    }
    pub(super) fn toggle_visible(&mut self) {
        let visible = self.indexes();
        let Some(picks) = self.picks.as_mut() else {
            return;
        };
        let items = visible
            .iter()
            .filter_map(|i| self.references.get(*i))
            .filter(|r| self.links.selectable(r));
        let clearing = items.clone().all(|r| picks.contains(&r.full_name));
        for r in items {
            if clearing {
                picks.remove(&r.full_name);
            } else {
                picks.insert(r.full_name.clone());
            }
        }
        if let Some((count, total)) = self.pick_counts.get_mut() {
            *count = if clearing { 0 } else { *total };
        }
        self.invalidate_rows();
    }
    pub(super) fn deletion_targets(&self) -> Vec<(String, String)> {
        let Some(picks) = &self.picks else {
            return vec![];
        };
        self.indexes()
            .iter()
            .filter_map(|i| self.references.get(*i))
            .filter(|r| self.links.selectable(r) && picks.contains(&r.full_name))
            .map(|r| (r.name.clone(), r.id.clone()))
            .collect()
    }
}

pub(super) type Picks = HashSet<String>;

#[cfg(test)]
mod tests {
    use super::*;
    fn tree(name: Option<&str>, id: &str) -> Worktree {
        Worktree {
            path: format!("fixture/{id}").into(),
            head: Some(id.into()),
            branch: name.map(str::to_owned),
            bare: false,
            detached: name.is_none(),
            locked: None,
            prunable: None,
        }
    }
    fn reference(name: &str, kind: RefKind) -> Ref {
        let group = match kind {
            RefKind::Local => "heads",
            RefKind::Remote => "remotes",
            RefKind::Tag => "tags",
        };
        Ref {
            name: name.into(),
            full_name: format!("refs/{group}/{name}"),
            kind,
            id: "same".into(),
            current: false,
            upstream: None,
        }
    }
    #[test]
    fn tag_links_only_match_detached_commits_and_offline_branches_stay_occupied() {
        let mut trees = [
            tree(Some("topic"), "same"),
            tree(None, "same"),
            tree(None, "other"),
            tree(None, "same"),
        ];
        trees[0].prunable = Some("moved".into());
        trees[1].locked = Some("locked".into());
        let links = Links::new(&trees, None);
        let local = reference("topic", RefKind::Local);
        assert!(links.matches(ScopeFilter::Occupied, &local));
        assert!(!links.selectable(&local));
        assert!(links.matches(ScopeFilter::Free, &reference("free", RefKind::Local)));
        assert!(!links.selectable(&reference("origin/topic", RefKind::Remote)));
        assert!(
            links
                .related(&reference("origin/topic", RefKind::Remote))
                .is_empty()
        );
        assert_eq!(links.related(&reference("topic", RefKind::Tag)), &[1, 3]);
        assert!(ScopeFilter::Prunable.tree(&trees[0]));
        assert!(ScopeFilter::Locked.tree(&trees[1]));
        assert!(!ScopeFilter::Detached.tree(&trees[0]));
    }
}
