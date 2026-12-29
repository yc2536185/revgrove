//! Reversible worktree edits. Plans hold exact bytes, never decoded text.
//! Write a durable recovery point outside every checkout before changing files.
mod archive;
mod checkout;
mod lines;
pub(super) mod patch;
mod untracked;
mod write;

pub use untracked::{UntrackedPlan, is_untracked_point};

use super::batch::{BatchAction, selected_paths};
use super::protected_path::CheckedPath;
use super::{IndexSnapshot, Operations, invalid};
use revgrove_git::{Change, FileIdentity, Repository, Result};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const FILE_LIMIT: usize = 64 * 1024 * 1024;
const RECORD_LIMIT: usize = 128 * 1024 * 1024;

#[derive(Clone, PartialEq, Eq)]
struct Image {
    state: CheckedPath,
    index: checkout::IndexEntry,
    before: Option<Arc<[u8]>>,
    after: Arc<[u8]>,
}

#[derive(Clone, PartialEq, Eq)]
struct Edits {
    repo: Repository,
    ids: [FileIdentity; 3],
    index: IndexSnapshot,
    files: Vec<Image>,
    paths: Vec<PathBuf>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct DiscardPlan {
    changes: Vec<Change>,
    selection: Option<lines::Selection>,
    edits: Edits,
    summary: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryPoint {
    directory: PathBuf,
    directory_id: FileIdentity,
    summary: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct RecoveryPlan {
    point: PathBuf,
    edits: Edits,
    summary: String,
}

impl DiscardPlan {
    pub fn summary(&self) -> &str {
        &self.summary
    }
    pub fn affected(&self) -> &[PathBuf] {
        &self.edits.paths
    }
}

impl RecoveryPoint {
    pub fn directory(&self) -> &Path {
        &self.directory
    }
    pub fn summary(&self) -> &str {
        &self.summary
    }
}

impl RecoveryPlan {
    pub fn summary(&self) -> &str {
        &self.summary
    }
    pub fn affected(&self) -> &[PathBuf] {
        &self.edits.paths
    }
}

impl fmt::Debug for DiscardPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DiscardPlan")
            .field("summary", &self.summary)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for RecoveryPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecoveryPlan")
            .field("summary", &self.summary)
            .finish_non_exhaustive()
    }
}

impl Operations<'_> {
    /// Only tracked, unstaged changes are eligible. The current index is
    /// authoritative, including when the same file also has staged changes.
    pub fn discard_files_preview(&self, changes: &[Change]) -> Result<DiscardPlan> {
        self.guarded(|| self.prepare_discard(changes, None))
    }

    pub fn discard_execute(
        &self,
        plan: &DiscardPlan,
        recovery_root: &Path,
    ) -> Result<RecoveryPoint> {
        self.guarded(|| {
            if plan.edits.repo != *self.repo
                || self.prepare_discard(&plan.changes, plan.selection.as_ref())? != *plan
            {
                return Err(invalid(
                    "文件内容、路径或索引已变化，请重新选择要丢弃的改动",
                ));
            }
            let point = archive::save(self, &plan.edits, recovery_root)?;
            self.apply_edits(&plan.edits, Some(&point))
                .map_err(|mut err| {
                    err.message = format!(
                        "{}\n恢复点已保存在 {}",
                        err.message,
                        point.directory.display()
                    );
                    err
                })?;
            Ok(point)
        })
    }

    /// The caller can retain just the directory and reopen the recovery
    /// point after restarting the app. Every file is revalidated before use.
    pub fn recovery_preview(&self, directory: &Path) -> Result<RecoveryPlan> {
        self.guarded(|| self.prepare_recovery(directory))
    }

    pub fn recovery_execute(&self, plan: &RecoveryPlan) -> Result<String> {
        self.guarded(|| {
            if plan.edits.repo != *self.repo || self.prepare_recovery(&plan.point)? != *plan {
                return Err(invalid("恢复点或工作区已变化，请重新预览"));
            }
            self.apply_edits(&plan.edits, None)?;
            Ok("已恢复丢弃前的工作区内容，暂存区未改变".to_owned())
        })
    }

    fn prepare_discard(
        &self,
        changes: &[Change],
        selection: Option<&lines::Selection>,
    ) -> Result<DiscardPlan> {
        self.check_idle()?;
        if changes.is_empty()
            || changes
                .iter()
                .any(|c| c.is_conflicted() || c.is_untracked() || !matches!(c.worktree, 'M' | 'D'))
        {
            return Err(invalid("只能丢弃已跟踪普通文件在工作区的修改或删除"));
        }
        let (status, index) = self.status_snapshot()?;
        let paths = selected_paths(&status, changes, BatchAction::Stage)?;
        let items = checkout::entries(self, &paths)?;
        let mut files = Vec::new();
        let mut total = 0;
        let mut summary = format!(
            "丢弃 {} 个文件的工作区改动？\n将恢复为暂存区版本，不改动暂存区。先保存可恢复的原始内容，再改写文件。",
            paths.len()
        );
        for path in &paths {
            let state = writable(self.repo, path)?;
            let entry = items.get(path).ok_or_else(|| invalid("未找到暂存区文件"))?;
            let before = write::read_current(self.repo, &state)?;
            let mut after = entry.checkout_bytes(self, path)?;
            if let Some(selection) = selection {
                let current = before
                    .as_deref()
                    .ok_or_else(|| invalid("按行丢弃需要存在的普通文件"))?;
                let [change] = changes else {
                    return Err(invalid("按行丢弃只能选定一个文件"));
                };
                (after, summary) = selection.restore(self, change, current, &after)?;
            }
            if before.as_deref() == Some(after.as_slice()) {
                return Err(invalid("文件字节没有变化，无法按内容丢弃权限或模式差异"));
            }
            total += state.bytes as usize + after.len();
            if total > RECORD_LIMIT {
                return Err(invalid("恢复点会超过 128 MiB，请分批处理"));
            }
            files.push(Image {
                state,
                index: entry.clone(),
                before,
                after: after.into(),
            });
        }
        let edits = Edits {
            repo: self.repo.clone(),
            ids: self.checkout_ids()?,
            index,
            files,
            paths,
        };
        Ok(DiscardPlan {
            changes: changes.to_owned(),
            selection: selection.cloned(),
            edits,
            summary,
        })
    }

    fn prepare_recovery(&self, directory: &Path) -> Result<RecoveryPlan> {
        self.check_idle()?;
        let stored = archive::load(self, directory)?;
        let paths: Vec<_> = stored.iter().map(|item| item.path.clone()).collect();
        let index = checkout::entries(self, &paths)?;
        let mut files = Vec::new();
        let mut affected = Vec::new();
        let mut deleted = 0;
        for item in stored {
            if index.get(&item.path) != Some(&item.index) {
                return Err(invalid("恢复点中的暂存版本已经改变，请先核对索引"));
            }
            let state = writable(self.repo, &item.path)?;
            let current = write::read_current(self.repo, &state)?;
            if current == item.before {
                // A previous write may have stopped part way through. Leave
                // already-restored content exactly where it is.
                continue;
            }
            if current.as_deref() != Some(item.after.as_ref())
                || item.expected_id != state.file_id.map(FileIdentity::to_bytes)
            {
                return Err(invalid(format!(
                    "丢弃后文件已被修改或替换，不能覆盖 {}",
                    item.path.display()
                )));
            }
            deleted += usize::from(item.before.is_none());
            affected.push(item.path);
            files.push(Image {
                state,
                index: item.index,
                before: item.before,
                after: item.after,
            });
        }
        if files.is_empty() {
            return Err(invalid("恢复点中的内容已恢复，无需再次写入"));
        }
        let mut summary = format!(
            "恢复 {} 个文件丢弃前的原始内容？\n暂存区保持不变。",
            files.len()
        );
        if deleted != 0 {
            summary.push_str(&format!(
                "\n有 {deleted} 个已跟踪文件原本处于删除状态，将恢复为缺失。"
            ));
        }
        let edits = Edits {
            repo: self.repo.clone(),
            ids: self.checkout_ids()?,
            index: self.index_snapshot()?,
            files,
            paths: affected,
        };
        Ok(RecoveryPlan {
            point: directory.to_owned(),
            edits,
            summary,
        })
    }

    fn apply_edits(&self, edits: &Edits, point: Option<&RecoveryPoint>) -> Result<()> {
        let restore = point.is_none();
        let opened = write::open_all(self.repo, &edits.files, restore)?;
        if self.index_snapshot()? != edits.index || self.checkout_ids()? != edits.ids {
            return Err(invalid("写入前暂存内容或工作树已变化"));
        }
        self.check_idle()?;
        if self.cancel.is_cancelled() {
            return Err(revgrove_git::Error {
                kind: revgrove_git::ErrorKind::Cancelled,
                message: "已取消操作".into(),
                code: None,
            });
        }
        write::apply(self.repo, &edits.files, opened, restore, |ids| {
            if let Some(point) = point {
                let token = revgrove_git::CancelToken::new();
                archive::save_created(&Operations::new(self.repo, &token), point, ids)?;
            }
            Ok(())
        })
    }
}

fn writable(repo: &Repository, path: &Path) -> Result<CheckedPath> {
    let state = CheckedPath::capture(repo, path)?;
    if repo.root.join(path).parent() != Some(&state.parent) {
        return Err(invalid("原文件的父目录已不存在，不能自动创建目录树"));
    }
    if state.readonly {
        return Err(invalid(format!("文件为只读 {}", path.display())));
    }
    if state.bytes > FILE_LIMIT as u64 {
        return Err(invalid("单个文件超过 64 MiB，不能创建恢复点"));
    }
    Ok(state)
}
