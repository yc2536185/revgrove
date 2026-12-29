//! Explicit Git operations. Run on a background worker.
#![forbid(unsafe_code)]

mod amend;
mod batch;
mod checkout;
mod discard;
pub mod gitflow;
mod index;
mod index_flags;
pub mod interactive;
mod lfs;
mod protected_path;
mod references;
mod repository_settings;
mod reset;
pub mod sequence;
mod stashes;
mod submodules;
mod sync;
mod worktree;

pub use amend::AmendPlan;
pub use batch::{BatchAction, BatchPlan, FilePlan, FileView};
pub use checkout::{
    AutoBranch, CheckoutAction, CheckoutAdvance, CheckoutCounts, CheckoutOutcome, CheckoutPlan,
    CheckoutProgress, CheckoutStage,
};
pub use discard::patch::{
    PatchChange, PatchFile, PatchPlan, PatchReceipt, PatchTarget, read_patch, save_patch,
};
pub use discard::{DiscardPlan, RecoveryPlan, RecoveryPoint, UntrackedPlan, is_untracked_point};
pub use index::IndexSnapshot;
pub use index_flags::{FlagAction, FlagList, FlagPlan, FlaggedEntry, IndexFlag};
pub use lfs::{LfsAction, LfsPlan};
pub use references::{
    BranchObservation, DeleteBranchesPlan, DeleteBranchesReport, RefReviewAction, RefReviewPlan,
    ReferenceAction, ReferencePlan, ReviewedRef,
};
pub use repository_settings::{
    BranchDirectory, ConfigKey, ConfigScope, ConfigValue, DescriptionPlan, IgnoreAction,
    IgnorePlan, IgnoreRule, IgnoreRules, RepositorySettings, SettingEdit, SettingsPlan,
    literal_ignore_rule,
};
pub use reset::{ResetMode, ResetPlan};
pub use revgrove_git::{CommitGraphPlan, ObjectReport};
pub use revgrove_git::{SubmoduleAction, SubmoduleAdd, SubmoduleEdit, SubmodulePlan};
pub use stashes::{StashAction, StashCreate, StashCreatePlan, StashEntry, StashPlan, StashScope};
pub use sync::{
    PullStrategy, PushTarget, SyncAction, SyncOptions, SyncPlan, TargetedAction, TargetedPlan,
};
pub use worktree::{
    WorktreeAction, WorktreePlan, WorktreeSelection, WorktreeSource, worktree_for_branch,
};

use revgrove_diff::{DiffDocument, PatchBuilder, PatchDirection};
use revgrove_git::{
    CancelToken, Change, DiffTarget, Error, ErrorKind, Repository, Result, run_operation,
};
use std::{
    collections::HashMap,
    path::{Component, Path, PathBuf},
    process::Command,
    sync::{Arc, LazyLock, Mutex, Weak},
};

/// Commands sharing a Git common directory, including linked worktrees, must
/// serialize their preflight checks and writes. Git also takes its own locks.
/// Drop unused keys as repositories leave the UI.
fn write_lock(common: &Path) -> Arc<Mutex<()>> {
    type Locks = HashMap<PathBuf, Weak<Mutex<()>>>;
    static LOCKS: LazyLock<Mutex<Locks>> = LazyLock::new(Mutex::default);
    let mut locks = LOCKS.lock().unwrap_or_else(|e| e.into_inner());
    locks.retain(|_, lock| lock.strong_count() > 0);
    if let Some(lock) = locks.get(common).and_then(Weak::upgrade) {
        return lock;
    }
    let lock = Arc::new(Mutex::new(()));
    locks.insert(common.to_owned(), Arc::downgrade(&lock));
    lock
}

fn invalid(message: impl Into<String>) -> Error {
    Error {
        kind: ErrorKind::InvalidInput,
        message: message.into(),
        code: None,
    }
}

/// Operations on a snapshot returned by `Git::open`. Refresh the
/// repository after any write, especially after changing the current HEAD.
/// Cancellation is honoured until a write starts. After that, let Git finish
/// its transaction even if the initiating tab is closed.
pub struct Operations<'a> {
    repo: &'a Repository,
    cancel: &'a CancelToken,
    checkout: checkout::Reporter<'a>,
}

impl<'a> Operations<'a> {
    pub fn new(repo: &'a Repository, cancel: &'a CancelToken) -> Self {
        Self {
            repo,
            cancel,
            checkout: checkout::Reporter::Off,
        }
    }

    pub fn commit_graph_preview(&self, expected: &ObjectReport) -> Result<CommitGraphPlan> {
        self.guarded(|| {
            self.check_idle()?;
            self.repo.commit_graph_preview(expected, self.cancel)
        })
    }

    pub fn commit_graph_execute(&self, plan: &CommitGraphPlan) -> Result<String> {
        self.guarded(|| {
            self.check_idle()?;
            self.repo.create_commit_graph(plan, self.cancel)
        })
    }

    fn guarded<T>(&self, action: impl FnOnce() -> Result<T>) -> Result<T> {
        self.guarded_inner(false, action)
    }

    fn guarded_inner<T>(&self, checkout: bool, action: impl FnOnce() -> Result<T>) -> Result<T> {
        let lock = write_lock(&self.repo.common_dir);
        let _guard = if checkout {
            loop {
                match lock.try_lock() {
                    Ok(guard) => break guard,
                    Err(std::sync::TryLockError::Poisoned(e)) => break e.into_inner(),
                    Err(std::sync::TryLockError::WouldBlock) => {
                        self.check_cancellation()?;
                        std::thread::sleep(std::time::Duration::from_millis(15));
                    }
                }
            }
        } else {
            lock.lock().unwrap_or_else(|e| e.into_inner())
        };
        if checkout {
            self.checkout_stage(CheckoutStage::Identity);
        }
        self.check_snapshot()?;
        action()
    }

    fn check_snapshot(&self) -> Result<()> {
        if &self.repo.git().open(&self.repo.root, self.cancel)? != self.repo {
            return Err(invalid("仓库或 HEAD 已变化，请先刷新"));
        }
        Ok(())
    }

    /// Read the checkout's index lock and operation markers without running
    /// any Git command. A UI preflight never replaces write-time checks.
    pub fn check_idle(&self) -> Result<()> {
        Self::check_idle_dir(&self.repo.git_dir)
    }

    fn check_idle_dir(git_dir: &Path) -> Result<()> {
        if git_dir.join("index.lock").try_exists()? {
            return Err(invalid("请先完成仓库中正在进行的操作并刷新"));
        }
        Self::check_sequence_markers(git_dir)
    }

    // Also used immediately before replacing an index while holding our own lock.
    fn check_sequence_markers(git_dir: &Path) -> Result<()> {
        for marker in [
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "rebase-merge",
            "rebase-apply",
            "sequencer",
            "BISECT_LOG",
        ] {
            if git_dir.join(marker).try_exists()? {
                return Err(invalid("请先完成仓库中正在进行的操作并刷新"));
            }
        }
        Ok(())
    }

    fn check_cancellation(&self) -> Result<()> {
        if self.cancel.is_cancelled() {
            return Err(Error {
                kind: ErrorKind::Cancelled,
                message: "已取消操作".into(),
                code: None,
            });
        }
        Ok(())
    }

    fn write(&self, cmd: &mut Command, input: Option<&[u8]>, message: &str) -> Result<String> {
        self.check_cancellation()?;
        run_operation(cmd, input, &CancelToken::new())?;
        Ok(message.to_owned())
    }

    fn validate_change(&self, change: &Change, staged: bool) -> Result<()> {
        if change.is_conflicted() {
            return Err(invalid("请先处理文件冲突"));
        }
        if (staged && (change.is_untracked() || change.index == ' '))
            || (!staged && change.worktree == ' ')
        {
            return Err(invalid("当前侧没有可操作的改动"));
        }
        for path in std::iter::once(&change.path).chain(&change.old_path) {
            if path.as_os_str().is_empty()
                || path
                    .components()
                    .any(|part| !matches!(part, Component::Normal(_)))
            {
                return Err(invalid("请选择仓库内的单个文件"));
            }
        }
        let status = self.repo.status(self.cancel)?;
        if !status.contains(change) {
            return Err(invalid("文件状态已变化，请先刷新"));
        }
        // Literal Git pathspecs still match a directory recursively. A file
        // replaced by a tree (or the reverse) can affect more than this row,
        // even for --staged operations that never read the working tree.
        let action = if staged {
            change.index
        } else {
            change.worktree
        };
        for selected in
            std::iter::once(&change.path).chain(change.old_path.iter().filter(|_| action == 'R'))
        {
            if status
                .iter()
                .flat_map(|row| std::iter::once(&row.path).chain(&row.old_path))
                .any(|other| {
                    other != selected
                        && (other.starts_with(selected) || selected.starts_with(other))
                })
            {
                return Err(invalid("文件和目录的路径冲突，请检查相关改动"));
            }
        }
        Ok(())
    }

    /// Immediate API. Interactive callers retain file_preview until confirmation.
    pub fn stage(&self, change: &Change) -> Result<String> {
        self.immediate_file(BatchAction::Stage, change)
    }

    /// Restore only the index. An unborn branch has no HEAD to restore from.
    pub fn unstage(&self, change: &Change) -> Result<String> {
        self.immediate_file(BatchAction::Unstage, change)
    }

    /// `hunk_index` is an ordinal in `document.hunks()`, starting at zero.
    pub fn apply_hunk(
        &self,
        change: &Change,
        target: &DiffTarget,
        document: &DiffDocument,
        hunk_index: usize,
    ) -> Result<String> {
        let hunk = document
            .hunks()
            .get(hunk_index)
            .ok_or_else(|| invalid("无效的差异块"))?;
        self.apply_lines(change, target, document, hunk.header..hunk.end)
    }

    /// Recompute the Git diff and compare raw bytes, including file headers
    /// and blob IDs. Reject stale previews and patches from another file.
    /// Both directions are applied to the index only.
    pub fn apply_lines(
        &self,
        change: &Change,
        target: &DiffTarget,
        document: &DiffDocument,
        indices: impl IntoIterator<Item = usize>,
    ) -> Result<String> {
        let (direction, message) = match target {
            DiffTarget::Worktree => (PatchDirection::Forward, "已暂存选区"),
            DiffTarget::Staged => (PatchDirection::Reverse, "已取消暂存选区"),
            _ => return Err(invalid("只能对本地文件的改动执行选区操作")),
        };
        let patch = PatchBuilder::new(document)
            .build(indices, direction)
            .map_err(|e| invalid(e.to_string()))?;
        self.guarded(|| {
            self.validate_change(change, *target == DiffTarget::Staged)?;
            if self.repo.diff_change(target, change, self.cancel)? != document.raw() {
                return Err(invalid("文件内容已变化，请刷新后重新选择"));
            }
            let apply = || {
                let mut cmd = self.repo.command("apply");
                cmd.args(["--cached", "--whitespace=nowarn"]);
                cmd
            };
            run_operation(apply().arg("--check"), Some(&patch), self.cancel)?;
            self.write(&mut apply(), Some(&patch), message)
        })
    }

    fn check_branch(&self, name: &str) -> Result<()> {
        if name.is_empty() || name.starts_with('-') || name.contains(['\0', '\n', '\r']) {
            return Err(invalid("无效的本地分支名"));
        }
        let mut check = self.repo.command("check-ref-format");
        check.args(["--branch", name]);
        let resolved = run_operation(&mut check, None, self.cancel)?;
        // Do not permit checkout shorthand such as @{-1}.
        if resolved.strip_suffix(b"\n").unwrap_or(&resolved) != name.as_bytes() {
            return Err(invalid("请选择明确的本地分支名"));
        }
        self.require_direct_ref(&format!("refs/heads/{name}"))?;
        Ok(())
    }

    /// Create a local branch at the displayed HEAD without switching to it.
    pub fn create_branch(&self, name: &str) -> Result<String> {
        self.guarded(|| {
            self.check_branch(name)?;
            let head = self
                .repo
                .head
                .as_ref()
                .ok_or_else(|| invalid("当前仓库尚无提交"))?;
            let mut cmd = self.repo.command("branch");
            cmd.args(["--no-track", "--", name, head]);
            self.write(&mut cmd, None, "已创建本地分支")
        })
    }
}
