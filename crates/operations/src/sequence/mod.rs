//! Worktree-local history operations. After a write or a conflict, reopen the
//! repository so the next operation is bound to the new HEAD.
mod markers;
mod plan;
mod recovery;
mod resolution;
mod state;

use crate::{Operations, invalid};
use markers::Markers;
pub use plan::Preview;
pub use resolution::{
    BlockChoice, ConflictBlock, ConflictBlocks, ConflictView, EditableResult, MAX_EDIT_BYTES,
    MergeCopies, MergeOutput, Resolution, ResolutionPreview, UndoPreview,
};
use revgrove_git::{Result, run_operation};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Merge,
    Rebase,
    CherryPick,
    Revert,
    Am,
}

impl Kind {
    pub fn ours_label(self) -> &'static str {
        match self {
            Self::Rebase => "变基目标与已重放的提交（阶段 2）",
            _ => "当前工作树 HEAD（阶段 2）",
        }
    }

    pub fn theirs_label(self) -> &'static str {
        match self {
            Self::Merge => "正在合并的提交（阶段 3）",
            Self::Rebase => "正重放的原分支提交（阶段 3）",
            Self::CherryPick => "正在拣选的提交（阶段 3）",
            Self::Revert => "被还原提交的父版本（阶段 3）",
            Self::Am => "正在应用的邮件补丁版本（阶段 3）",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Merge => "合并",
            Self::Rebase => "变基",
            Self::CherryPick => "拣选",
            Self::Revert => "还原提交",
            Self::Am => "应用邮件补丁",
        }
    }

    pub fn command(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Rebase => "rebase",
            Self::CherryPick => "cherry-pick",
            Self::Revert => "revert",
            Self::Am => "am",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Merge(String),
    Rebase(String),
    CherryPick(String),
    Revert(String),
    Continue,
    Skip,
    Abort,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stage {
    pub oid: String,
    pub mode: String,
}

/// Stages have Git's index meaning even when rebase reverses the roles of
/// the checked-out side and the commit being replayed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    pub path: PathBuf,
    pub base: Option<Stage>,
    pub ours: Option<Stage>,
    pub theirs: Option<Stage>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub kind: Option<Kind>,
    /// Full ID of the patch being replayed or the first merge head, if known.
    pub current: Option<String>,
    pub original_head: Option<String>,
    pub original_branch: Option<String>,
    pub conflicts: Vec<Conflict>,
    /// Excludes unmerged paths, which are enumerated above.
    pub staged: Vec<PathBuf>,
    /// Includes untracked content and dirty submodules.
    pub unstaged: Vec<PathBuf>,
    pub can_continue: bool,
    pub can_skip: bool,
    pub can_abort: bool,
    pub reason: Option<String>,
    pub discard_reason: Option<String>,
}

impl Operations<'_> {
    /// Inspect only this checkout's administrative directory and index.
    /// A plain unmerged index can have conflicts without a resumable operation.
    pub fn sequence_state(&self) -> Result<State> {
        if self.repo.bare {
            return Ok(State::default());
        }
        self.guarded(|| {
            let markers = markers::Markers::read(&self.repo.git_dir)?;
            if !markers.active() {
                let mut cmd = self.repo.command("ls-files");
                cmd.args(["--unmerged", "-v", "-z"]);
                let (conflicts, _) =
                    state::read_index(&run_operation(&mut cmd, None, self.cancel)?)?;
                return Ok(State {
                    conflicts,
                    ..State::default()
                });
            }
            Ok(state::Snapshot::read(self, markers)?.state)
        })
    }
}

fn valid_id(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit())
}
