//! The registration can be displayed before a status query completes.
//! A missing directory can still be protected from pruning. Other failures
//! must never be interpreted as permission to act on an unknown location.
use super::{
    CancelToken, Hub, Intent, Page, Path, ScopeFilter, Summary, Target, TreeList, Worktree,
};
use crate::checkout_guard::CheckoutGuard;
use revgrove_git::FileIdentity;
use std::{cmp::Reverse, sync::Arc};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum TreeOrder {
    #[default]
    Registered,
    Branch,
    Directory,
    Conflicts,
}

impl TreeOrder {
    pub(super) fn needs_status(self, scope: ScopeFilter) -> bool {
        self == Self::Conflicts || scope.uses_tree_status()
    }
}

// Status checks can finish in any order. Never let a late result insert a
// worktree under a pointer press. Registration filters stay available while
// checking, and status filters and ordering publish one complete snapshot.
#[derive(Default)]
pub(super) struct TreeChecks {
    entries: Vec<TreeStatus>,
    remaining: usize,
    cursor: usize,
    // Include queued work and replies waiting for the UI. Each reply frees
    // just its own slot, so one slow status cannot hold up the other slot.
    scheduled: [Option<usize>; 2],
}

impl TreeChecks {
    pub(super) fn new(count: usize) -> Self {
        Self {
            entries: vec![TreeStatus::Checking; count],
            remaining: count,
            ..Self::default()
        }
    }

    pub(super) fn scheduled(&self, index: usize) -> bool {
        self.scheduled.contains(&Some(index))
    }

    // Prefer the latest selection, then resume Git order without rescanning
    // the prefix. A prior selection may already be running or complete.
    pub(super) fn take(&mut self, selected: Option<usize>, cancel: &CancelToken) -> Option<usize> {
        if cancel.is_cancelled() || self.remaining == 0 {
            return None;
        }
        let slot = self.scheduled.iter().position(Option::is_none)?;
        let available = |&i: &usize| {
            matches!(self.entries.get(i), Some(TreeStatus::Checking))
                && !self.scheduled.contains(&Some(i))
        };
        let index = selected.filter(available).or_else(|| {
            let index = (self.cursor..self.entries.len()).find(available)?;
            self.cursor = index + 1;
            Some(index)
        })?;
        self.scheduled[slot] = Some(index);
        Some(index)
    }

    pub(super) fn record(&mut self, index: usize, status: TreeStatus) -> bool {
        let Some(slot) = self.scheduled.iter_mut().find(|s| **s == Some(index)) else {
            return false;
        };
        if matches!(status, TreeStatus::Checking) {
            return false;
        }
        *slot = None;
        self.entries[index] = status;
        self.remaining -= 1;
        true
    }

    pub(super) fn checked(&self) -> usize {
        self.entries.len() - self.remaining
    }

    pub(super) fn waiting(&self, scope: ScopeFilter, order: TreeOrder) -> bool {
        self.remaining != 0 && order.needs_status(scope)
    }

    fn status(&self, index: usize) -> &TreeStatus {
        self.entries.get(index).unwrap_or(&TreeStatus::Checking)
    }

    pub(super) fn rows(
        &self,
        trees: &[Worktree],
        scope: ScopeFilter,
        order: TreeOrder,
        filter: &str,
    ) -> Vec<usize> {
        if self.waiting(scope, order) {
            return vec![];
        }
        let contains = |s: &str| s.to_lowercase().contains(filter);
        let mut rows: Vec<_> = trees
            .iter()
            .enumerate()
            .filter(|(i, tree)| {
                scope.tree(tree)
                    && scope.matches_status(self.status(*i))
                    && (filter.is_empty()
                        || contains(&tree.path.to_string_lossy())
                        || tree.branch.as_deref().is_some_and(contains)
                        || tree.head.as_deref().is_some_and(contains)
                        || tree.locked.as_deref().is_some_and(contains)
                        || tree.prunable.as_deref().is_some_and(contains))
            })
            .map(|(i, _)| i)
            .collect();
        // Sort only visible indices. Git's first registration is always the
        // primary checkout. Stable ties keep Git order, including equal names.
        match order {
            TreeOrder::Registered => {}
            TreeOrder::Branch => rows.sort_by_cached_key(|&i| {
                let branch = trees[i].branch.as_deref();
                (branch.is_none(), branch.unwrap_or_default().to_lowercase())
            }),
            TreeOrder::Directory => rows.sort_by_cached_key(|&i| {
                let path = &trees[i].path;
                path.file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy()
                    .to_lowercase()
            }),
            TreeOrder::Conflicts => rows.sort_by_key(|&i| match self.status(i) {
                TreeStatus::Ready(s, _) if s.conflicts > 0 => (0, Reverse(s.conflicts)),
                TreeStatus::Ready(s, _) if s.dirty => (1, Reverse(0)),
                TreeStatus::Ready(..) => (2, Reverse(0)),
                _ => (3, Reverse(0)),
            }),
        }
        rows
    }
}

// None starts a new search. NoTree preserves an explicit empty selection,
// even if the next refresh adds a row at the old position.
fn tree_position(target: Option<&Target>, visible: &[usize], trees: &[Worktree]) -> Option<usize> {
    match target {
        None => (!visible.is_empty()).then_some(0),
        Some(Target::Tree(path)) => {
            let mut matches = visible
                .iter()
                .enumerate()
                .filter_map(|(row, &i)| (trees[i].path == *path).then_some(row));
            let row = matches.next()?;
            matches.next().is_none().then_some(row)
        }
        Some(_) => None,
    }
}

impl ScopeFilter {
    pub(super) fn uses_tree_status(self) -> bool {
        matches!(
            self,
            Self::TreeDirty | Self::TreeConflicts | Self::TreeDiverged | Self::TreeUnavailable
        )
    }

    pub(super) fn matches_status(self, status: &TreeStatus) -> bool {
        match self {
            Self::TreeDirty => matches!(status, TreeStatus::Ready(s, _) if s.dirty),
            Self::TreeConflicts => matches!(status, TreeStatus::Ready(s, _) if s.conflicts != 0),
            Self::TreeDiverged => {
                matches!(status, TreeStatus::Ready(s, _) if s.upstream.is_some() && (s.ahead != 0 || s.behind != 0))
            }
            Self::TreeUnavailable => matches!(status, TreeStatus::Missing | TreeStatus::Failed(_)),
            _ => true,
        }
    }
}

#[derive(Clone)]
pub enum TreeStatus {
    Checking,
    // Bind Explorer to the checkout opened by this status worker. No handles
    // are kept while the user is browsing, and summaries stay independent.
    Ready(Summary, Option<Arc<CheckoutGuard>>),
    Missing,
    Failed(String),
}

impl TreeStatus {
    pub(super) fn read(
        listed: &TreeList,
        index: usize,
        owner: &Path,
        cancel: &CancelToken,
    ) -> Self {
        let changed = || Self::Failed("无法核对原工作树、分支或提交，请按 F5 刷新".into());
        let Some(tree) = listed.get(index) else {
            return changed();
        };
        if cancel.is_cancelled() || !tree.path.is_absolute() {
            return changed();
        }
        // Status can start long after the registration list was displayed.
        // Even an unchanged gitfile must not bind the row to a new root.
        let root = match FileIdentity::read(&tree.path) {
            Ok(id) if listed.root_id(index) == Some(id) => id,
            Ok(_) => return changed(),
            // Only an absent directory allows offline lock protection.
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound
                    && !cancel.is_cancelled()
                    && matches!(tree.path.try_exists(), Ok(false)) =>
            {
                return Self::Missing;
            }
            Err(e) => return Self::Failed(e.to_string()),
        };
        if cancel.is_cancelled() {
            return changed();
        }
        let entry = match crate::runtime::git().open(&tree.path, cancel) {
            Ok(entry) => entry,
            Err(e) => return Self::Failed(e.to_string()),
        };
        if cancel.is_cancelled()
            || entry.root != tree.path
            || entry.common_dir != owner
            || entry.bare != tree.bare
            || entry.checkout_identities().is_none_or(|ids| ids[0] != root)
        {
            return changed();
        }
        match entry.summary(cancel) {
            Ok(_) if cancel.is_cancelled() => changed(),
            Ok(s) if !tree.bare && (s.branch != tree.branch || s.head != tree.head) => changed(),
            Ok(s) => {
                let guard = CheckoutGuard::capture(&entry).ok().map(Arc::new);
                if cancel.is_cancelled()
                    || (guard.is_none() && FileIdentity::read(&tree.path).ok() != Some(root))
                {
                    return changed();
                }
                Self::Ready(s, guard)
            }
            Err(e) => Self::Failed(e.to_string()),
        }
    }

    pub(super) fn paint_key(&self) -> &'static str {
        match self {
            Self::Checking => "tree-checking",
            Self::Ready(s, _) if s.upstream.is_some() => "tree-upstream",
            Self::Ready(..) => "tree-ready",
            Self::Missing => "tree-missing",
            Self::Failed(_) => "tree-unavailable",
        }
    }

    pub(super) fn can_open(&self, tree: &Worktree) -> bool {
        // Opening revalidates independently in open_worktree::verify.
        tree.path.is_absolute()
            && tree.prunable.is_none()
            && matches!(self, Self::Checking | Self::Ready(..))
    }

    fn allows(&self, tree: &Worktree, current: &Path, intent: &Intent) -> bool {
        if tree.bare || !tree.path.is_absolute() {
            return false;
        }
        let ready = matches!(self, Self::Ready(..));
        match intent {
            Intent::Lock(path) => {
                path == &tree.path
                    && tree.locked.is_none()
                    && (ready || matches!(self, Self::Missing))
            }
            Intent::Unlock(path) => path == &tree.path && tree.locked.is_some() && ready,
            Intent::Move(path) | Intent::Remove(path) => {
                path == &tree.path
                    && current != path
                    && tree.locked.is_none()
                    && tree.prunable.is_none()
                    && ready
            }
            _ => false,
        }
    }
}

impl Hub {
    pub(super) fn waiting_for_trees(&self) -> bool {
        self.page == Page::Trees && self.statuses.waiting(self.scope, self.tree_order)
    }

    pub(super) fn tree_status(&self, index: usize) -> &TreeStatus {
        self.statuses.status(index)
    }

    pub(super) fn remember_tree_selection(&mut self) {
        // F5 or a second sort can arrive while the first batch is pending.
        // In that case the target still belongs to the last usable listing.
        if !self.loading && !self.waiting_for_trees() && self.error.is_empty() {
            self.target = Some(self.current_target().unwrap_or(Target::NoTree));
        } else if !self.error.is_empty() && self.target.is_none() {
            self.target = Some(Target::NoTree);
        }
    }

    pub(super) fn restore_tree_selection(&mut self) {
        if self.loading || self.waiting_for_trees() || !self.error.is_empty() {
            return;
        }
        let visible = self.indexes();
        let position = tree_position(self.target.take().as_ref(), &visible, &self.trees);
        // One past the end means neither Enter nor a detail action has a target.
        self.select(position.unwrap_or(visible.len()));
        if let Some(row) = position {
            self.scroll
                .scroll_to_item_strict(row, gpui::ScrollStrategy::Center);
        } else if !visible.is_empty() {
            self.scroll
                .scroll_to_item_strict(0, gpui::ScrollStrategy::Top);
        }
    }

    pub(super) fn order_trees(&mut self, order: TreeOrder) {
        if self.tree_order == order {
            return;
        }
        self.remember_tree_selection();
        self.tree_order = order;
        self.visible.take();
        self.invalidate_rows();
        self.restore_tree_selection();
    }

    pub(super) fn tree_action_selection(
        &self,
        index: usize,
        current: &Path,
        intent: &Intent,
    ) -> Option<&Arc<revgrove_operations::WorktreeSelection>> {
        if !self.allows_tree_action(index, current, intent) {
            return None;
        }
        self.tree_write_identity(index)
    }

    pub(super) fn tree_write_identity(
        &self,
        index: usize,
    ) -> Option<&Arc<revgrove_operations::WorktreeSelection>> {
        let shown = self.trees.selection(index)?;
        match (self.tree_status(index), shown.root_id()) {
            (TreeStatus::Ready(_, Some(_)), Some(_)) | (TreeStatus::Missing, None) => Some(shown),
            _ => None,
        }
    }

    fn allows_tree_action(&self, index: usize, current: &Path, intent: &Intent) -> bool {
        self.page == Page::Trees
            && !self.loading
            && self.error.is_empty()
            && index != 0
            && self.indexes().get(self.selected) == Some(&index)
            && self
                .trees
                .get(index)
                .is_some_and(|tree| self.tree_status(index).allows(tree, current, intent))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Request, Scope, current_reply, renew_request};
    use super::{
        CancelToken, Intent, ScopeFilter, Summary, Target, TreeChecks, TreeOrder, TreeStatus,
        Worktree, tree_position,
    };

    fn checkout(path: &str, branch: Option<&str>) -> Worktree {
        Worktree {
            path: path.into(),
            head: Some("same".into()),
            branch: branch.map(str::to_owned),
            bare: false,
            detached: branch.is_none(),
            locked: None,
            prunable: None,
        }
    }

    #[test]
    fn registration_and_name_orders_stay_available_and_keep_ties_in_git_order() {
        use ScopeFilter::{All, Detached, Locked};
        use TreeOrder::{Branch, Directory};
        let mut trees = [
            checkout("parent/Zeta", Some("main")),
            checkout("first/中文", Some("B-中文")),
            checkout("second/中文", Some("b-中文")),
            checkout("third/ALPHA", None),
            checkout("fourth/alpha", Some("a")),
            checkout("other/六", Some("中文")),
            checkout("bare", None),
        ];
        trees[1].locked = Some("Pin-甲".into());
        trees[6].bare = true;
        trees[6].detached = false;
        let checks = TreeChecks::new(trees.len());
        let rows = |scope, order, text| checks.rows(&trees, scope, order, text);
        assert_eq!(rows(All, TreeOrder::default(), ""), [0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(rows(All, Branch, ""), [4, 1, 2, 0, 5, 3, 6]);
        assert_eq!(rows(All, Directory, ""), [3, 4, 6, 0, 1, 2, 5]);
        assert_eq!(rows(All, Branch, "b-中文"), [1, 2]);
        assert_eq!(rows(All, Directory, "中文"), [1, 2, 5]);
        assert_eq!(rows(Detached, Branch, ""), [3]);
        assert_eq!(rows(Locked, Directory, "pin-甲"), [1]);
        assert_eq!(
            rows(All, TreeOrder::Registered, "same"),
            [0, 1, 2, 3, 4, 5, 6]
        );
    }

    #[test]
    fn conflicts_and_changes_publish_once_regardless_of_status_arrival_order() {
        use ScopeFilter::{All, TreeConflicts, TreeDirty, TreeUnavailable};
        use TreeOrder::{Branch, Conflicts, Directory};
        let trees: Vec<_> = (0..7)
            .map(|i| checkout(&format!("tree-{i}"), None))
            .collect();
        let mut checks = TreeChecks::new(trees.len());
        let cancel = CancelToken::new();
        let dirty = |conflicts| {
            TreeStatus::Ready(
                Summary {
                    dirty: true,
                    conflicts,
                    ..Summary::default()
                },
                None,
            )
        };
        for (i, status) in [
            (5, TreeStatus::Failed("changed".into())),
            (4, dirty(1)),
            (2, dirty(1)),
            (1, dirty(0)),
            (3, TreeStatus::Missing),
            (0, TreeStatus::Ready(Summary::default(), None)),
        ] {
            assert_eq!(checks.take(Some(i), &cancel), Some(i));
            assert!(checks.record(i, status));
            assert!(checks.rows(&trees, All, Conflicts, "").is_empty());
            assert!(checks.rows(&trees, TreeDirty, Branch, "").is_empty());
            assert_eq!(checks.rows(&trees, All, Directory, "tree-2"), [2]);
        }
        assert_eq!(checks.take(None, &cancel), Some(6));
        assert!(checks.record(6, dirty(3)));
        let rows = |scope| checks.rows(&trees, scope, Conflicts, "");
        assert_eq!(rows(All), [6, 2, 4, 1, 0, 3, 5]);
        assert_eq!(rows(TreeDirty), [6, 2, 4, 1]);
        assert_eq!(rows(TreeConflicts), [6, 2, 4]);
        assert_eq!(rows(TreeUnavailable), [3, 5]);
        assert_eq!(checks.rows(&trees, TreeDirty, Branch, ""), [1, 2, 4, 6]);
    }

    #[test]
    fn tree_target_survives_resort_and_renumbering_but_never_falls_back_to_a_namesake() {
        let a = checkout("one/同名", Some("right"));
        let b = checkout("another/同名", Some("left"));
        let requested = Target::Tree(a.path.clone());
        let mut trees = vec![a, b];
        assert_eq!(tree_position(Some(&requested), &[1, 0], &trees), Some(1));
        trees.swap(0, 1);
        assert_eq!(tree_position(Some(&requested), &[1, 0], &trees), Some(0));
        assert_eq!(tree_position(Some(&requested), &[0], &trees), None);
        trees.push(trees[1].clone());
        assert_eq!(tree_position(Some(&requested), &[1, 2], &trees), None);
        trees.truncate(1);
        assert_eq!(tree_position(Some(&requested), &[0], &trees), None);
        assert_eq!(tree_position(Some(&Target::NoTree), &[0], &trees), None);
        assert_eq!(tree_position(None, &[0], &trees), Some(0));
        assert_eq!(tree_position(None, &[], &trees), None);
    }

    #[test]
    fn large_directory_groups_keep_every_source_index_and_the_full_selection_path() {
        let trees: Vec<_> = (0..4096)
            .map(|i| checkout(&format!("group-{i}/共享-{:02}", i % 23), None))
            .collect();
        let rows =
            TreeChecks::new(trees.len()).rows(&trees, ScopeFilter::All, TreeOrder::Directory, "");
        let expected: Vec<_> = (0..23).flat_map(|i| (i..trees.len()).step_by(23)).collect();
        assert_eq!(rows, expected);
        let target = Target::Tree(trees[4059].path.clone());
        let position = tree_position(Some(&target), &rows, &trees).unwrap();
        assert_eq!(rows[position], 4059);
    }

    #[test]
    fn worktree_status_results_are_published_once_in_registration_order() {
        use ScopeFilter::{All, Locked, TreeDirty, TreeUnavailable};
        let mut batch = TreeChecks::new(3);
        let cancel = CancelToken::new();
        assert!(batch.waiting(TreeDirty, TreeOrder::Registered));
        assert!(!batch.waiting(All, TreeOrder::Registered));
        assert!(!batch.waiting(Locked, TreeOrder::Registered));
        assert!(!batch.record(3, TreeStatus::Missing));
        assert_eq!(batch.take(Some(2), &cancel), Some(2));
        assert_eq!(batch.take(Some(2), &cancel), Some(0));
        assert!(!batch.record(1, TreeStatus::Missing));
        assert!(!batch.record(0, TreeStatus::Checking));
        assert_eq!(batch.take(None, &cancel), None);
        assert!(batch.record(2, TreeStatus::Missing));
        assert_eq!(batch.take(Some(2), &cancel), Some(1));
        assert!(batch.record(1, TreeStatus::Ready(Summary::default(), None)));
        assert!(!batch.record(2, TreeStatus::Ready(Summary::default(), None)));
        assert_eq!(batch.checked(), 2);
        assert!(batch.waiting(TreeUnavailable, TreeOrder::Registered));
        assert!(batch.record(0, TreeStatus::Failed("offline".into())));
        assert!(!batch.waiting(TreeDirty, TreeOrder::Registered));
        assert!(!batch.waiting(TreeUnavailable, TreeOrder::Registered));
        assert_eq!(batch.checked(), 3);
        assert!(!batch.record(0, TreeStatus::Missing));
        assert!(!TreeChecks::new(0).waiting(TreeUnavailable, TreeOrder::Registered));
        let hits: Vec<_> = batch
            .entries
            .iter()
            .enumerate()
            .filter(|(_, s)| TreeUnavailable.matches_status(s))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(hits, [0, 2]);
    }

    #[test]
    fn a_blocked_read_leaves_one_slot_for_the_selected_tree_and_the_entire_tail() {
        use ScopeFilter::{All, TreeDirty, TreeUnavailable};
        use TreeOrder::{Branch, Conflicts, Directory};
        use std::sync::mpsc::channel;

        let trees: Vec<_> = (0..4096)
            .map(|i| {
                checkout(
                    &format!("group-{i}/同名"),
                    Some(&format!("b-{:04}", 4095 - i)),
                )
            })
            .collect();
        let mut batch = TreeChecks::new(trees.len());
        let cancel = CancelToken::new();
        let (entered, started) = channel();
        let (release, gate) = channel();
        let first = batch.take(None, &cancel).unwrap();
        let slow = std::thread::spawn(move || {
            entered.send(()).unwrap();
            gate.recv().unwrap();
            (first, TreeStatus::Missing)
        });
        started.recv().unwrap();
        assert_eq!(batch.take(None, &cancel), Some(1));
        let selected = batch.rows(&trees, All, Branch, "")[0];
        assert_eq!(selected, 4095);
        assert_eq!(batch.take(Some(selected), &cancel), None);
        let clean = || TreeStatus::Ready(Summary::default(), None);
        assert!(batch.record(1, clean()));
        assert_eq!(batch.take(Some(selected), &cancel), Some(selected));
        assert!(!batch.record(1, TreeStatus::Missing));
        assert_eq!(batch.take(None, &cancel), None);
        let dirty = Summary {
            dirty: true,
            ..Summary::default()
        };
        assert!(batch.record(selected, TreeStatus::Ready(dirty, None)));
        assert!(TreeDirty.matches_status(batch.status(selected)));
        for i in 2..selected {
            assert_eq!(batch.take(Some(selected), &cancel), Some(i));
            assert_eq!(batch.take(None, &cancel), None);
            assert!(batch.record(i, clean()));
        }
        assert_eq!(batch.checked(), trees.len() - 1);
        assert!(batch.scheduled(0));
        assert!(batch.rows(&trees, TreeDirty, Directory, "").is_empty());
        assert!(batch.rows(&trees, All, Conflicts, "").is_empty());
        let target = Target::Tree(trees[selected].path.clone());
        let rows = batch.rows(&trees, All, Directory, "");
        assert_eq!(tree_position(Some(&target), &rows, &trees), Some(selected));

        release.send(()).unwrap();
        let (i, status) = slow.join().unwrap();
        assert!(batch.record(i, status));
        assert_eq!(batch.checked(), trees.len());
        assert_eq!(batch.take(None, &cancel), None);
        assert_eq!(batch.rows(&trees, TreeUnavailable, Branch, ""), [0]);
        assert_eq!(batch.rows(&trees, TreeDirty, Directory, ""), [selected]);
        let rows = batch.rows(&trees, All, Conflicts, "");
        assert_eq!(tree_position(Some(&target), &rows, &trees), Some(0));
        assert_eq!(rows.last(), Some(&0));
    }

    #[test]
    fn cancellation_stops_refills_and_stale_replies_cannot_release_a_reused_slot() {
        let mut next = 0;
        let mut request = Request::default();
        renew_request(&mut request, &mut next);
        let old = request.clone();
        let mut previous = TreeChecks::new(4096);
        assert_eq!(previous.take(Some(42), &old.token), Some(42));
        renew_request(&mut request, &mut next);
        assert_eq!(previous.take(None, &old.token), None);

        let mut current = TreeChecks::new(4096);
        let id = request.generation;
        assert_eq!(current.take(Some(42), &request.token), Some(42));
        assert_eq!(current.take(None, &request.token), Some(0));
        for (tab, key, payload) in [
            (8, old.generation, old.generation),
            (8, old.generation, id),
            (8, id, old.generation),
            (9, id, id),
        ] {
            assert!(!current_reply(
                &request,
                8,
                (tab, Scope::Summary, key),
                payload
            ));
        }
        assert_eq!(current.take(None, &request.token), None);
        assert!(current_reply(&request, 8, (8, Scope::Summary, id), id));
        assert!(current.record(42, TreeStatus::Missing));
        request.token.cancel();
        assert!(!current_reply(&request, 8, (8, Scope::Summary, id), id));
        assert_eq!(current.take(None, &request.token), None);
        assert_eq!(current.checked(), 1);
    }

    #[test]
    fn status_filters_use_only_confirmed_local_summary_fields() {
        use ScopeFilter::{All, TreeConflicts, TreeDirty, TreeDiverged, TreeUnavailable};
        for status in [
            TreeStatus::Checking,
            TreeStatus::Missing,
            TreeStatus::Failed("mismatched checkout".into()),
            TreeStatus::Ready(Summary::default(), None),
        ] {
            assert!(All.matches_status(&status));
            assert!(!TreeDirty.matches_status(&status));
            assert!(!TreeConflicts.matches_status(&status));
            assert!(!TreeDiverged.matches_status(&status));
            assert_eq!(
                TreeUnavailable.matches_status(&status),
                matches!(status, TreeStatus::Missing | TreeStatus::Failed(_))
            );
        }
        for (ahead, behind) in [(1, 0), (0, 1), (1, 2), (0, 0)] {
            let mut summary = Summary {
                dirty: true,
                ahead,
                behind,
                ..Summary::default()
            };
            let local = TreeStatus::Ready(summary.clone(), None);
            assert!(TreeDirty.matches_status(&local));
            assert!(!TreeConflicts.matches_status(&local));
            assert!(!TreeDiverged.matches_status(&local));
            summary.upstream = Some("origin/main".into());
            summary.conflicts = 2;
            let tracked = TreeStatus::Ready(summary, None);
            assert!(TreeConflicts.matches_status(&tracked));
            assert!(TreeDirty.matches_status(&tracked));
            assert!(!TreeUnavailable.matches_status(&tracked));
            assert_eq!(
                TreeDiverged.matches_status(&tracked),
                ahead != 0 || behind != 0
            );
        }
    }

    #[test]
    fn offline_protection_is_distinct_from_unverified_or_obsolete_worktree_actions() {
        let current = std::env::temp_dir().join("current");
        let path = current.with_file_name("target");
        let mut tree = Worktree {
            path: path.clone(),
            head: None,
            branch: None,
            bare: false,
            detached: true,
            locked: None,
            prunable: None,
        };
        let lock = Intent::Lock(path.clone());
        let unlock = Intent::Unlock(path.clone());
        let relocate = Intent::Move(path.clone());
        let remove = Intent::Remove(path.clone());
        for state in [TreeStatus::Checking, TreeStatus::Failed("replaced".into())] {
            for action in [&lock, &unlock, &relocate, &remove] {
                assert!(!state.allows(&tree, &current, action));
            }
        }
        assert!(TreeStatus::Checking.can_open(&tree));
        let ready = TreeStatus::Ready(Summary::default(), None);
        assert!(ready.allows(&tree, &current, &lock));
        assert!(!ready.allows(&tree, &current, &Intent::Lock(current.clone())));
        for action in [&relocate, &remove] {
            assert!(ready.allows(&tree, &current, action));
            assert!(!ready.allows(&tree, &path, action));
            assert!(!TreeStatus::Missing.allows(&tree, &current, action));
        }
        tree.prunable = Some("missing".into());
        assert!(!ready.can_open(&tree));
        assert!(TreeStatus::Missing.allows(&tree, &current, &lock));
        assert!(!ready.allows(&tree, &current, &remove));
        tree.prunable = None;
        tree.locked = Some("reserved".into());
        assert!(!TreeStatus::Missing.allows(&tree, &current, &unlock));
        assert!(ready.allows(&tree, &current, &unlock));
        for action in [&lock, &relocate, &remove] {
            assert!(!ready.allows(&tree, &current, action));
        }
    }
}
