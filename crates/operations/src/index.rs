use super::{Operations, invalid};
use revgrove_git::{Change, Result, run_operation};
use std::{fmt, path::PathBuf, sync::Arc};

/// Read-only identity of the staged content, independent of worktree refresh
/// timestamps. Includes full object IDs, file modes, path bytes and HEAD.
#[derive(Clone, Eq, PartialEq)]
pub struct IndexSnapshot {
    git_dir: PathBuf,
    head: Option<String>,
    branch: Option<String>,
    changes: Arc<[u8]>,
}

impl fmt::Debug for IndexSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IndexSnapshot")
            .field("head", &self.head)
            .finish_non_exhaustive()
    }
}

impl IndexSnapshot {
    pub(super) fn bytes(&self) -> &[u8] {
        &self.changes
    }
}

impl Operations<'_> {
    fn read_index(&self) -> Result<IndexSnapshot> {
        if self.repo.bare {
            return Err(invalid("裸仓库没有工作区暂存内容"));
        }
        // Unlike write-tree, this does not create objects or update the
        // index. Disable rename heuristics, external helpers and path quoting.
        let mut cmd = self.repo.command("diff");
        cmd.args([
            "--cached",
            "--raw",
            "-z",
            "--no-abbrev",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--ignore-submodules=none",
            "--",
        ]);
        Ok(IndexSnapshot {
            git_dir: self.repo.git_dir.clone(),
            head: self.repo.head.clone(),
            branch: self.repo.branch.clone(),
            changes: run_operation(&mut cmd, None, self.cancel)?.into(),
        })
    }

    /// Capture the displayed index for a later `commit_checked`.
    pub fn index_snapshot(&self) -> Result<IndexSnapshot> {
        let index = self.read_index()?;
        self.check_snapshot()?;
        Ok(index)
    }

    /// Read the UI's status list between two observations of the staged
    /// content. Reject a refresh that raced another Git process.
    pub fn status_snapshot(&self) -> Result<(Vec<Change>, IndexSnapshot)> {
        let before = self.read_index()?;
        let status = self.repo.status(self.cancel)?;
        let after = self.index_snapshot()?;
        if before != after {
            return Err(invalid("读取期间暂存区已变化，请重新刷新"));
        }
        Ok((status, after))
    }

    /// Commit the current index only. Callers that showed a confirmation
    /// dialog should use `commit_checked` with the snapshot shown there.
    pub fn commit(&self, message: &str) -> Result<String> {
        self.commit_index(message, None, false)
    }

    /// Verify the complete preview, not just file names or XY status codes.
    /// After preflight Git owns the transaction, including native hooks.
    pub fn commit_checked(&self, message: &str, expected: &IndexSnapshot) -> Result<String> {
        self.commit_index(message, Some(expected), false)
    }

    /// Explicit, per-attempt DCO trailer. This is not a cryptographic
    /// signature. Git resolves the committer and still runs normal hooks.
    pub fn commit_with_signoff(&self, message: &str, expected: &IndexSnapshot) -> Result<String> {
        self.commit_index(message, Some(expected), true)
    }
    fn commit_index(
        &self,
        message: &str,
        expected: Option<&IndexSnapshot>,
        signoff: bool,
    ) -> Result<String> {
        if message.trim().is_empty() || message.contains('\0') {
            return Err(invalid("请输入有效的提交说明"));
        }
        self.guarded(|| {
            self.check_idle()?;
            let current = self.read_index()?;
            if expected.is_some_and(|preview| *preview != current) {
                return Err(invalid("暂存内容或当前分支已变化，请刷新后重新确认"));
            }
            if current.changes.is_empty() {
                return Err(invalid("暂存区没有可提交的修改"));
            }
            self.check_idle()?;
            let mut cmd = self.repo.command("commit");
            cmd.args(["--file=-", "--cleanup=whitespace"]);
            if signoff {
                cmd.arg("--signoff");
            }
            self.write(&mut cmd, Some(message.as_bytes()), "已提交暂存的改动")
        })
    }
}
