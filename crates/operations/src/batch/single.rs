//! A local file is displayed, reviewed and finally written at three distinct
//! times. Never infer approval of later bytes from a matching path and XY.

use super::*;
use revgrove_diff::DiffDocument;
use revgrove_git::{DiffOptions, DiffTarget};
use std::{fs, io, time::SystemTime};

#[derive(PartialEq, Eq)]
pub(super) struct Stamp {
    owner: Repository,
    ids: [FileIdentity; 3],
    index: Option<(FileIdentity, u64, SystemTime)>,
    files: Vec<CheckedPath>,
    times: Vec<Option<SystemTime>>,
}

/// Captured by the worker for the same request as the displayed local diff.
/// A view does not authorize a write.
pub struct FileView {
    action: BatchAction,
    change: Change,
    stamp: Stamp,
    raw_oids: Option<Vec<u8>>,
}

impl FileView {
    /// Staged previews have immutable Git objects for both sides. A local
    /// worktree preview also needs the complete, unfiltered working bytes.
    pub fn reader_source_known(&self) -> bool {
        self.action == BatchAction::Unstage || self.raw_oids.is_some()
    }

    /// A necessary check for retaining a read position, never an approval.
    /// The caller must additionally compare the exact patch or the immutable
    /// object IDs of both displayed sides. An unrelated index update can
    /// leave the selected content unchanged, so do not compare index mtimes.
    pub fn same_reader_source(&self, other: &Self) -> bool {
        self.reader_source_known()
            && self.action == other.action
            && self.change == other.change
            && self.stamp.owner == other.stamp.owner
            && self.stamp.ids == other.stamp.ids
            && self.stamp.files == other.stamp.files
            && (self.action == BatchAction::Unstage || self.raw_oids == other.raw_oids)
    }
}

pub struct FilePlan {
    plan: BatchPlan,
    stamp: Stamp,
}

impl FilePlan {
    pub fn matches(&self, action: BatchAction, change: &Change) -> bool {
        self.plan.action == action && self.plan.selected.as_slice() == std::slice::from_ref(change)
    }
    pub fn affected(&self) -> &[PathBuf] {
        self.plan.affected()
    }
}

fn stale() -> revgrove_git::Error {
    invalid("文件、暂存内容或工作树已变化，请关闭并刷新后重新预览")
}

impl Operations<'_> {
    pub(super) fn file_stamp(&self, paths: &[PathBuf]) -> Result<Stamp> {
        let index_path = self.repo.git_dir.join("index");
        let index = match fs::symlink_metadata(&index_path) {
            Ok(meta) => Some((
                FileIdentity::single_file(&index_path)?,
                meta.len(),
                meta.modified()?,
            )),
            Err(e) if e.kind() == io::ErrorKind::NotFound && self.repo.head.is_none() => None,
            Err(_) => return Err(invalid("无法核实当前工作树索引")),
        };
        let files = paths
            .iter()
            .map(|path| CheckedPath::capture(self.repo, path))
            .collect::<Result<Vec<_>>>()?;
        let times = files
            .iter()
            .map(|file| {
                file.file_id
                    .map(|_| fs::symlink_metadata(self.repo.root.join(&file.relative))?.modified())
                    .transpose()
            })
            .collect::<io::Result<Vec<_>>>()?;
        Ok(Stamp {
            owner: self.repo.clone(),
            ids: self.checkout_ids()?,
            index,
            files,
            times,
        })
    }

    pub fn file_view(&self, action: BatchAction, change: &Change) -> Result<FileView> {
        let one = std::slice::from_ref(change);
        let paths = selected_paths(one, one, action)?;
        let stamp = self.file_stamp(&paths)?;
        // Do not read a potentially multi-gigabyte file just to display a
        // bounded prefix. Those previews stay read-only in the viewer. A
        // complete large text diff is checked again before making a plan.
        let raw_oids = stamp
            .files
            .iter()
            .all(|f| f.bytes <= revgrove_git::PREVIEW_LIMIT)
            .then(|| self.raw_file_ids(&stamp.files))
            .transpose()?;
        Ok(FileView {
            action,
            change: change.clone(),
            stamp,
            raw_oids,
        })
    }

    pub fn file_preview(
        &self,
        view: &FileView,
        text: Option<(&DiffDocument, DiffOptions)>,
    ) -> Result<FilePlan> {
        self.guarded(|| {
            let plan = self.prepare_batch(view.action, std::slice::from_ref(&view.change))?;
            if plan.owner != view.stamp.owner
                || plan.ids != view.stamp.ids
                || plan.files != view.stamp.files
                || view
                    .raw_oids
                    .as_ref()
                    .is_some_and(|oids| oids != &plan.raw_oids)
            {
                return Err(stale());
            }
            if let Some((doc, options)) = text {
                let target = match view.action {
                    BatchAction::Unstage => DiffTarget::Staged,
                    BatchAction::Stage if view.change.is_untracked() => DiffTarget::Untracked,
                    BatchAction::Stage => DiffTarget::Worktree,
                };
                if self.repo.diff_change_with_options(
                    &target,
                    &view.change,
                    &options,
                    self.cancel,
                )? != doc.raw()
                {
                    return Err(stale());
                }
            }
            let stamp = self.file_stamp(&plan.affected)?;
            if stamp != view.stamp {
                return Err(stale());
            }
            Ok(FilePlan { plan, stamp })
        })
    }

    pub fn file_execute(&self, approved: &FilePlan) -> Result<String> {
        self.guarded(|| {
            if self.file_stamp(&approved.plan.affected)? != approved.stamp {
                return Err(stale());
            }
            self.recheck_batch(&approved.plan)?;
            self.write_selection(&approved.plan, Some(&approved.stamp))
        })
    }

    pub(crate) fn immediate_file(&self, action: BatchAction, change: &Change) -> Result<String> {
        self.guarded(|| {
            let plan = self.prepare_batch(action, std::slice::from_ref(change))?;
            let stamp = self.file_stamp(&plan.affected)?;
            self.write_selection(&plan, Some(&stamp))
        })
    }
}
