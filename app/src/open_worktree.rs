//! Worktree rows represent verified registrations, not user-supplied paths.
//! The manager and sidebar require the same owner, branch and commit before
//! navigating. A late callback never steals a newly selected tab.
use super::*;
use revgrove_git::FileIdentity;
use revgrove_git::journal::{Request as JournalRequest, Task};
use revgrove_operations::WorktreeSelection;
use std::collections::HashMap;

// Capture the roots with the registrations on the existing list worker.
// Branch and tag pages never run the individual worktree status queries.
// Neither the UI nor opening a row has to wait for those queries.
#[derive(Default)]
pub(crate) struct TreeList {
    entries: Vec<Worktree>,
    roots: Vec<Option<FileIdentity>>,
    selections: HashMap<PathBuf, Arc<WorktreeSelection>>,
}

impl std::ops::Deref for TreeList {
    type Target = [Worktree];

    fn deref(&self) -> &Self::Target {
        &self.entries
    }
}

impl TreeList {
    pub(crate) fn load(owner: &Repository, cancel: &CancelToken) -> revgrove_git::Result<Self> {
        let entries = owner.worktrees(cancel)?;
        Self::capture(entries, cancel, |tree| {
            if tree.path == owner.root {
                owner.checkout_identities().map(|ids| ids[0])
            } else {
                FileIdentity::read(&tree.path).ok()
            }
        })
    }

    // Never publish a partially captured list or let a deferred status
    // worker fill in the identity of a replacement directory.
    fn capture(
        entries: Vec<Worktree>,
        cancel: &CancelToken,
        mut identify: impl FnMut(&Worktree) -> Option<FileIdentity>,
    ) -> revgrove_git::Result<Self> {
        let mut roots = Vec::with_capacity(entries.len());
        for tree in &entries {
            if cancel.is_cancelled() {
                break;
            }
            roots.push(if tree.prunable.is_some() || !tree.path.is_absolute() {
                None
            } else {
                identify(tree)
            });
        }
        if cancel.is_cancelled() {
            return Err(revgrove_git::Error {
                kind: revgrove_git::ErrorKind::Cancelled,
                code: None,
                message: "已取消读取工作树列表".into(),
            });
        }
        Ok(Self {
            entries,
            roots,
            ..Self::default()
        })
    }

    // Only the manager exposes writes on other checkouts. The Git menu
    // can lock or unlock the active linked checkout from a topology read.
    pub(crate) fn bind_writes(
        mut self,
        owner: &Repository,
        cancel: &CancelToken,
        manager: bool,
    ) -> Self {
        let rows = if manager {
            self.entries.get(1..).unwrap_or_default()
        } else {
            self.entries
                .iter()
                .skip(1)
                .find(|r| r.path == owner.root)
                .map(std::slice::from_ref)
                .unwrap_or_default()
        };
        self.selections = Operations::new(owner, cancel).worktree_selections(rows);
        self
    }

    pub(super) fn selection(&self, index: usize) -> Option<&Arc<WorktreeSelection>> {
        let row = self.entries.get(index)?;
        self.selections
            .get(&row.path)
            .filter(|shown| shown.root_id() == self.root_id(index))
    }

    pub(crate) fn current_write(&self, owner: &Repository) -> Option<Arc<WorktreeSelection>> {
        let index = self.iter().position(|tree| {
            tree.path == owner.root && tree.head == owner.head && tree.branch == owner.branch
        })?;
        let shown = self.selection(index)?;
        (shown.root_id()? == owner.checkout_identities()?[0]).then(|| shown.clone())
    }

    pub(super) fn root_id(&self, index: usize) -> Option<FileIdentity> {
        self.roots.get(index).copied().flatten()
    }

    pub(super) fn verify_open(
        &self,
        owner: &Repository,
        expected: &Worktree,
        cancel: &CancelToken,
    ) -> Result<Repository, String> {
        let changed = || "无法确认原工作树目录，请核对后按 F5 刷新".to_owned();
        let root = self
            .iter()
            .position(|tree| tree == expected)
            .and_then(|index| self.root_id(index))
            .ok_or_else(changed)?;
        let unchanged =
            || !cancel.is_cancelled() && FileIdentity::read(&expected.path).ok() == Some(root);
        if !unchanged() {
            return Err(changed());
        }
        // A replacement can keep both the original gitfile and an intact
        // registration. Check the actual checkout as well as the path.
        let actual = verify(owner, expected, cancel)?;
        if actual
            .checkout_identities()
            .is_none_or(|ids| ids[0] != root)
            || !unchanged()
        {
            return Err(changed());
        }
        Ok(actual)
    }
}

pub(super) fn verify(
    owner: &Repository,
    expected: &Worktree,
    cancel: &CancelToken,
) -> Result<Repository, String> {
    let invalid = || "关联工作树、分支或提交已变化，请刷新后重试".to_owned();
    if expected.prunable.is_some() || !expected.path.is_absolute() {
        return Err(invalid());
    }
    if !owner.same_standard_worktree_dirs()
        && !owner
            .git()
            .open(&owner.root, cancel)
            .is_ok_and(|current| owner.same_checkout(&current))
    {
        return Err(invalid());
    }
    let actual = owner
        .git()
        .open(&expected.path, cancel)
        .map_err(|_| invalid())?;
    if actual.common_dir != owner.common_dir {
        return Err("该工作树记录指向另一个仓库，已停止打开。请先核对工作树路径和归属。".into());
    }
    if actual.root != expected.path
        || actual.bare != expected.bare
        || (!actual.bare && (actual.branch != expected.branch || actual.head != expected.head))
    {
        return Err(invalid());
    }
    // A copied gitfile may still resolve to the correct common directory
    // even after the original worktree was moved to a different path.
    let registered = owner.worktrees(cancel).map_err(|_| invalid())?;
    if !registered.iter().any(|tree| {
        tree.path == expected.path
            && tree.prunable.is_none()
            && tree.bare == expected.bare
            && tree.head == expected.head
            && tree.branch == expected.branch
    }) {
        return Err(invalid());
    }
    Ok(actual)
}

impl Shell {
    pub(crate) fn open_outline_tree(
        &mut self,
        expected: Worktree,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overview || !self.can_open() {
            return;
        }
        if expected.prunable.is_some() {
            self.open_hub_target(Page::Trees, Target::Tree(expected.path), w, cx);
            return;
        }
        let Some(t) = self.tabs.get(self.active) else {
            return;
        };
        let Some(owner) = t.repo.clone() else { return };
        let listed = t.trees.clone();
        let tab = t.key(Scope::Load);
        let cancel = t.requests[0].token.clone();
        self.next += 1;
        let ticket = self.next;
        self.focus.focus(w, cx);
        cx.spawn_in(w, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    JournalRequest::new(tab.0, Task::Metadata)
                        .run(|| listed.verify_open(&owner, &expected, &cancel))
                })
                .await;
            let _ = this.update_in(cx, |s, _, cx| {
                if s.next != ticket
                    || s.overview
                    || !s.can_open()
                    || !s
                        .tabs
                        .get(s.active)
                        .is_some_and(|t| t.key(Scope::Load) == tab)
                {
                    return;
                }
                match result {
                    Ok(repo) => s.activate_verified_tree(repo),
                    Err(error) => {
                        s.notice = error;
                        trace(s.startup, "worktree-open-rejected");
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn activate_verified_tree(&mut self, verified: Repository) {
        let key = revgrove_git::watch::normalize(&verified.root);
        let open = self.tabs.iter().position(|t| {
            !t.demo
                && (revgrove_git::watch::normalize(&t.path) == key
                    || t.bound_repo()
                        .is_some_and(|r| r.git_dir == verified.git_dir))
        });
        let mismatch = match open {
            Some(i) => self.tabs[i].path != verified.root || self.tabs[i].rejects(&verified),
            None => self
                .settings
                .library
                .active()
                .checkouts
                .binding(&verified.root)
                .is_some_and(|owner| !owner.matches(&verified)),
        };
        if mismatch {
            self.notice = "目标标签仍绑定另一工作树，请先核对原位置并刷新".into();
            trace(self.startup, "worktree-open-rejected");
            return;
        }
        self.settings
            .library
            .active_mut()
            .ensure(&verified.root)
            .verified_root = true;
        let i = open.unwrap_or_else(|| self.insert(verified.root.clone(), false));
        self.settings
            .library
            .active_mut()
            .checkouts
            .remember(&verified);
        let t = &mut self.tabs[i];
        t.root_only = true;
        if t.repo.as_ref() != Some(&verified) {
            if t.loading || t.repo.is_some() {
                t.suspend_checkout(&self.jobs, String::new());
            }
            // Also recheck after the async gap between inspection and open.
            t.offline = Some(crate::open_location::Binding::Known(verified));
            t.stale = true;
        }
        trace(self.startup, "worktree-open-verified");
        self.switch(i);
    }
}

#[cfg(test)]
mod tests {
    use super::{CancelToken, TreeList, Worktree};

    #[test]
    fn cancelling_during_root_capture_never_publishes_a_partial_list() {
        let row = Worktree {
            path: std::env::temp_dir().join("关联树"),
            head: None,
            branch: None,
            bare: false,
            detached: true,
            locked: None,
            prunable: None,
        };
        for stop in [1, 4096] {
            let cancel = CancelToken::new();
            let mut reads = 0;
            let result = TreeList::capture(vec![row.clone(); 4096], &cancel, |_| {
                reads += 1;
                if reads == stop {
                    cancel.cancel();
                }
                None
            });
            assert_eq!(reads, stop);
            assert!(matches!(result, Err(e) if e.kind == revgrove_git::ErrorKind::Cancelled));
        }
    }
}
