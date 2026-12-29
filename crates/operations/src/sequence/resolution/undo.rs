use super::{Conflict, Kind, Operations, Resolution, Snapshot, change::ResolutionRecord, invalid};
use revgrove_git::Result;
use std::{
    collections::VecDeque,
    fmt,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex},
};

// Undo is local to this process. No private file contents go to a stash,
// ref or persistent sidecar in the checkout.
static RECORDS: LazyLock<Mutex<VecDeque<Arc<ResolutionRecord>>>> = LazyLock::new(Mutex::default);

pub(in crate::sequence) fn forget(dir: &Path) {
    RECORDS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|r| r.repo.git_dir != dir);
}

pub(super) fn remember(record: ResolutionRecord) {
    let weight = |item: &ResolutionRecord| {
        item.markers.byte_len()
            + item.before.as_ref().map_or(0, |b| b.len())
            + item.after.as_ref().map_or(0, |b| b.len())
    };
    let mut records = RECORDS.lock().unwrap_or_else(|e| e.into_inner());
    records.retain(|r| {
        r.repo.git_dir != record.repo.git_dir || r.conflict.path != record.conflict.path
    });
    let mut bytes = weight(&record) + records.iter().map(|r| weight(r)).sum::<usize>();
    while records.len() >= 8 || bytes > 64 * 1024 * 1024 {
        let Some(old) = records.pop_front() else {
            return;
        };
        bytes -= weight(&old);
    }
    records.push_back(Arc::new(record));
}

#[derive(Clone, PartialEq, Eq)]
pub struct UndoPreview {
    record: Arc<ResolutionRecord>,
    snapshot: Snapshot,
}

impl fmt::Debug for UndoPreview {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UndoPreview")
            .field("path", &self.path())
            .field("choice", &self.choice())
            .finish_non_exhaustive()
    }
}

impl UndoPreview {
    pub fn path(&self) -> &Path {
        &self.record.conflict.path
    }
    pub fn conflict(&self) -> &Conflict {
        &self.record.conflict
    }
    pub fn kind(&self) -> Option<Kind> {
        self.record.kind
    }
    pub fn choice(&self) -> Resolution {
        self.record.choice
    }
    pub fn current_bytes(&self) -> Option<&[u8]> {
        self.record.after.as_deref()
    }
    pub fn restored_bytes(&self) -> Option<&[u8]> {
        self.record.before.as_deref()
    }
    pub fn summary(&self) -> String {
        if self.current_bytes() == self.restored_bytes() {
            "恢复此文件的原始冲突索引，保留已编辑的工作区内容。".to_owned()
        } else {
            "恢复此文件被替换前的工作区原文和冲突索引。".to_owned()
        }
    }
}

impl Operations<'_> {
    fn undo_records(&self) -> Vec<Arc<ResolutionRecord>> {
        RECORDS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .rev()
            .filter(|r| &r.repo == self.repo)
            .cloned()
            .collect()
    }

    pub fn undoable_resolutions(&self) -> Result<Vec<PathBuf>> {
        if self.undo_records().is_empty() {
            return Ok(Vec::new());
        }
        self.guarded(|| {
            let snapshot = self.resolution_snapshot()?;
            Ok(self
                .undo_records()
                .into_iter()
                .filter(|r| r.matches(&snapshot))
                .map(|r| r.conflict.path.clone())
                .collect())
        })
    }

    pub fn preview_undo_resolution(&self, path: &Path) -> Result<UndoPreview> {
        self.guarded(|| self.plan_undo(path))
    }

    fn plan_undo(&self, path: &Path) -> Result<UndoPreview> {
        let snapshot = self.resolution_snapshot()?;
        let record = self
            .undo_records()
            .into_iter()
            .find(|r| r.conflict.path == path && r.matches(&snapshot))
            .ok_or_else(|| invalid("没有可撤销的记录，或文件、索引、HEAD 已变化"))?;
        Ok(UndoPreview { record, snapshot })
    }

    pub fn undo_resolution_checked(&self, preview: &UndoPreview) -> Result<String> {
        self.guarded(|| {
            let current = self.plan_undo(preview.path())?;
            if &current != preview || !Arc::ptr_eq(&current.record, &preview.record) {
                return Err(invalid("撤销预览已过期，请重新检查"));
            }
            current.record.apply(self, &current.snapshot, true)?;
            RECORDS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|r| !Arc::ptr_eq(r, &current.record));
            Ok("已恢复此文件原有的冲突阶段".to_owned())
        })
    }
}
