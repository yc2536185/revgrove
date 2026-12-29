//! Worktree operations are planned on a worker. The plan is opaque so a UI
//! cannot change Git arguments after showing its confirmation text.
mod add;
mod lifecycle;
mod paths;
mod prune;
mod repair;
mod selection;

pub use selection::WorktreeSelection;

use super::{Operations, invalid};
use revgrove_git::{FileIdentity, Repository, Result, Worktree};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorktreeSource {
    /// Existing, unoccupied local branch (short name).
    Local(String),
    /// A remote-tracking ref such as origin/topic and a new local branch.
    Track { remote: String, branch: String },
    /// Copy the selected remote-tracking tip without setting an upstream.
    Remote {
        remote: String,
        branch: Option<String>,
    },
    /// A named local tag. None leaves the new checkout detached.
    Tag {
        name: String,
        branch: Option<String>,
    },
    /// Create a local branch at a full commit ID. Never infer an upstream.
    New { branch: String, start: String },
    /// A full commit ID, not an arbitrary revision expression.
    Detached(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorktreeAction {
    Add {
        path: PathBuf,
        source: WorktreeSource,
    },
    Move {
        from: PathBuf,
        to: PathBuf,
    },
    Remove {
        path: PathBuf,
    },
    /// Apply the configured gc.worktreePruneExpire grace period.
    Prune,
    /// Explicitly include recent missing directories. This can discard the
    /// registration of a moved or temporarily disconnected checkout.
    PruneNow,
    /// The actual checkout directory, not the old missing location.
    Repair {
        path: PathBuf,
    },
    Lock {
        path: PathBuf,
        reason: String,
    },
    Unlock {
        path: PathBuf,
    },
}

/// Uses the same short names returned by Repository::worktrees. A locked or
/// disconnected checkout continues to occupy its branch.
pub fn worktree_for_branch<'a>(trees: &'a [Worktree], name: &str) -> Option<&'a Worktree> {
    trees
        .iter()
        .find(|tree| !tree.bare && tree.branch.as_deref() == Some(name))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreePlan {
    action: WorktreeAction,
    owner: Repository,
    trees: Vec<Worktree>,
    // Filesystem identity protects against substitution that preserves all
    // textual paths and Git object IDs, e.g. replacing an empty destination.
    identities: Vec<(PathBuf, FileIdentity)>,
    selection: Option<Box<WorktreeSelection>>,
    pruning: Option<prune::PruneEvidence>,
    addition: Option<Box<add::Addition>>,
    source: Option<Box<Repository>>,
    args: Vec<OsString>,
    affected: Vec<PathBuf>,
    summary: String,
    success: &'static str,
}

impl WorktreePlan {
    pub fn action(&self) -> &WorktreeAction {
        &self.action
    }

    pub fn summary(&self) -> &str {
        &self.summary
    }

    pub fn affected(&self) -> &[PathBuf] {
        &self.affected
    }

    pub fn is_empty(&self) -> bool {
        self.affected.is_empty()
    }

    /// Moves and removals both affect saved entries outside the active tab.
    pub fn source_checkout(&self) -> Option<&Repository> {
        self.source.as_deref()
    }

    /// A move changes only the working directory name. Preserve the
    /// checkout's physical folder IDs and linked administrative paths.
    pub fn relocation(&self) -> Option<(&Repository, Repository)> {
        let destination = self.affected.get(1)?;
        let from = self.source_checkout()?;
        let mut to = from.clone();
        to.root.clone_from(destination);
        Some((from, to))
    }

    fn new(ops: &Operations<'_>, action: WorktreeAction) -> Result<Self> {
        ops.check_idle()?;
        let mut plan = Self {
            action,
            owner: ops.repo.clone(),
            trees: ops.repo.worktrees(ops.cancel)?,
            identities: Vec::new(),
            selection: None,
            pruning: None,
            addition: None,
            source: None,
            args: Vec::new(),
            affected: Vec::new(),
            summary: String::new(),
            success: "",
        };
        plan.bind(&ops.repo.root)?;
        plan.bind(&ops.repo.git_dir)?;
        if ops.repo.git_dir != ops.repo.common_dir {
            plan.bind(&ops.repo.common_dir)?;
        }
        Ok(plan)
    }

    fn set_lock(&mut self, path: &Path, reason: Option<&str>) -> Result<()> {
        let tree = self.linked(path)?;
        if !tree.path.try_exists()? {
            // A disconnected worktree can still be protected against prune.
            if reason.is_none() {
                return Err(invalid("离线工作树请先恢复连接后再解锁"));
            }
        } else {
            self.linked_admin(&tree.path)?;
        }
        if let Some(reason) = reason {
            if tree.locked.is_some() || reason.chars().any(char::is_control) {
                return Err(invalid("工作树已锁定，或锁定说明包含控制字符"));
            }
            self.args.push("lock".into());
            let reason = reason.trim();
            if !reason.is_empty() {
                self.args.extend(["--reason".into(), reason.into()]);
            }
            self.summary = format!("锁定工作树 {}\n{}", tree.path.display(), reason)
                .trim_end()
                .to_owned();
            self.success = "已锁定工作树";
        } else {
            let reason = tree
                .locked
                .as_deref()
                .ok_or_else(|| invalid("工作树尚未锁定"))?;
            self.args.push("unlock".into());
            self.summary = format!("解锁工作树 {}\n{}", tree.path.display(), reason)
                .trim_end()
                .to_owned();
            self.success = "已解锁工作树";
        }
        self.args
            .extend(["--".into(), tree.path.clone().into_os_string()]);
        self.affected.push(tree.path);
        Ok(())
    }
}

impl Operations<'_> {
    fn prepare_worktree(
        &self,
        action: &WorktreeAction,
        previous: Option<&WorktreePlan>,
        selection: Option<&WorktreeSelection>,
    ) -> Result<WorktreePlan> {
        let mut plan = WorktreePlan::new(self, action.clone())?;
        if let Some(shown) = selection {
            shown.check(&plan)?;
        }
        match action {
            WorktreeAction::Add { path, source } => plan.add(self, path, source)?,
            WorktreeAction::Repair { path } => plan.repair(self, path)?,
            WorktreeAction::Move { from, to } => plan.relocate(self, from, Some(to))?,
            WorktreeAction::Remove { path } => plan.relocate(self, path, None)?,
            WorktreeAction::Prune | WorktreeAction::PruneNow => {
                plan.prune(self, previous.and_then(|p| p.pruning.as_ref()))?;
            }
            WorktreeAction::Lock { path, reason } => plan.set_lock(path, Some(reason))?,
            WorktreeAction::Unlock { path } => plan.set_lock(path, None)?,
        }
        if let Some(shown) = selection {
            // The clean-tree checks can be slow. Recheck before publishing
            // the preview, and again after preflight on confirmation.
            shown.check(&plan)?;
            plan.selection = Some(Box::new(shown.clone()));
        }
        Ok(plan)
    }

    /// Capture a repeatable preview. Do not hold the lock while waiting for UI input.
    pub fn worktree_preview(&self, action: WorktreeAction) -> Result<WorktreePlan> {
        self.guarded(|| self.prepare_worktree(&action, None, None))
    }

    /// A row-based command must still address the checkout shown before the
    /// user opened its form, including retries after a rejected preview.
    pub fn worktree_preview_selected(
        &self,
        action: WorktreeAction,
        shown: &WorktreeSelection,
    ) -> Result<WorktreePlan> {
        self.guarded(|| self.prepare_worktree(&action, None, Some(shown)))
    }

    /// Re-run preflight under the common-directory write lock before giving
    /// control to Git. An empty, unchanged plan never starts a write command.
    pub fn worktree_execute(&self, expected: &WorktreePlan) -> Result<String> {
        self.guarded(|| {
            if expected.owner != *self.repo {
                return Err(invalid("工作树预览不属于当前仓库或当前提交"));
            }
            let fresh = self.prepare_worktree(
                &expected.action,
                Some(expected),
                expected.selection.as_deref(),
            )?;
            if &fresh != expected {
                return Err(invalid("工作树、路径或引用已变化，请重新预览"));
            }
            self.apply_worktree(&fresh)
        })
    }

    fn apply_worktree(&self, plan: &WorktreePlan) -> Result<String> {
        if plan.is_empty() {
            return Ok(plan.summary.clone());
        }
        if let Some(prune) = &plan.pruning {
            prune.recheck(self)?;
        }
        let mut cmd = self.repo.command("worktree");
        let result = self
            .write(cmd.args(&plan.args), None, plan.success)
            .map_err(|mut e| {
                if plan.addition.is_some() && e.kind != revgrove_git::ErrorKind::Cancelled {
                    e.message = format!("工作树创建未完整成功，请刷新核对目录和分支。{}", e.message)
                }
                e
            })?;
        if let Some(addition) = &plan.addition {
            addition.verify(self)?;
        }
        if let Some((_, expected)) = plan.relocation() {
            let current = self
                .repo
                .git()
                .open(&expected.root, &revgrove_git::CancelToken::new());
            if !current.is_ok_and(|actual| expected.same_checkout(&actual)) {
                return Err(invalid(
                    "Git 已执行移动，但新位置的工作树身份无法核对。未迁移标签和草稿，请检查原位置及新位置。",
                ));
            }
        }
        if let Some(prune) = &plan.pruning {
            prune.verify_result()?;
        }
        if matches!(plan.action, WorktreeAction::Repair { .. }) {
            plan.verify_repair()?;
        }
        Ok(result)
    }

    // Retain the original immediate APIs. UI confirmations should use a
    // WorktreePlan so the exact preview can be revalidated on acceptance.
    fn worktree_now(&self, action: WorktreeAction) -> Result<String> {
        self.guarded(|| self.apply_worktree(&self.prepare_worktree(&action, None, None)?))
    }

    pub fn worktree_add(&self, path: &Path, branch: &str) -> Result<String> {
        let source = if branch.is_empty() {
            WorktreeSource::Detached(
                self.repo
                    .head
                    .clone()
                    .ok_or_else(|| invalid("当前仓库尚无提交"))?,
            )
        } else {
            WorktreeSource::Local(branch.to_owned())
        };
        self.worktree_now(WorktreeAction::Add {
            path: path.to_owned(),
            source,
        })
    }

    pub fn worktree_lock(&self, path: &Path, reason: &str) -> Result<String> {
        self.worktree_now(WorktreeAction::Lock {
            path: path.to_owned(),
            reason: reason.to_owned(),
        })
    }

    pub fn worktree_unlock(&self, path: &Path) -> Result<String> {
        self.worktree_now(WorktreeAction::Unlock {
            path: path.to_owned(),
        })
    }
}
