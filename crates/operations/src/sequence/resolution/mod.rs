//! Resolve one regular file at a time. Worktree bytes, stage object IDs,
//! operation markers and the checkout itself participate in confirmation.
mod blocks;
mod change;
mod markers;
mod undo;

use super::{Conflict, Kind, Markers, Operations, Stage, invalid, recovery, state::Snapshot};
use crate::protected_path::CheckedPath;
pub use blocks::{
    BlockChoice, ConflictBlock, ConflictBlocks, EditableResult, MAX_EDIT_BYTES, MergeCopies,
    MergeOutput,
};
use revgrove_git::{CancelToken, Result, run_operation};
use std::{ffi::OsString, fmt, ops::Deref, path::Path, sync::Arc};
pub use undo::UndoPreview;
pub(super) use undo::forget;

type Image = Option<Arc<[u8]>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    MarkResolved,
    Ours,
    Theirs,
    Blocks,
}

/// Raw index objects and the current checkout. A missing stage carries no
/// bytes, which is different from an existing zero-length file.
#[derive(Clone, PartialEq, Eq)]
pub struct ConflictView {
    rules: Result<markers::Rules>,
    conflict: Conflict,
    kind: Option<Kind>,
    current: Image,
    blobs: [Image; 3],
}

impl fmt::Debug for ConflictView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConflictView")
            .field("conflict", &self.conflict)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl ConflictView {
    /// Zero-based preview rows and their marker character. An unsupported
    /// filter may still be inspected, but never authorizes a write.
    pub fn marker_rows(&self, limit: usize) -> Vec<(usize, u8)> {
        let Some(bytes) = self.current_bytes() else {
            return Vec::new();
        };
        self.rules
            .clone()
            .unwrap_or_else(|_| markers::Rules::new(self.path(), 7))
            .lines(bytes)
            .take(limit)
            .enumerate()
            .filter_map(|(index, (_, mark))| mark.map(|m| (index, m.kind)))
            .collect()
    }
    pub fn path(&self) -> &Path {
        &self.conflict.path
    }
    pub fn conflict(&self) -> &Conflict {
        &self.conflict
    }
    pub fn kind(&self) -> Option<Kind> {
        self.kind
    }
    pub fn current_bytes(&self) -> Option<&[u8]> {
        self.current.as_deref()
    }
    pub fn stage_bytes(&self, stage: u8) -> Option<&[u8]> {
        self.blobs
            .get(usize::from(stage.checked_sub(1)?))?
            .as_deref()
    }
    pub fn ours_label(&self) -> &'static str {
        self.kind.map_or("索引阶段 2", Kind::ours_label)
    }
    pub fn theirs_label(&self) -> &'static str {
        self.kind.map_or("索引阶段 3", Kind::theirs_label)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct ResolutionPreview {
    view: ConflictView,
    snapshot: Snapshot,
    choice: Resolution,
    after: Image,
    stage: Option<Stage>,
    block_choices: Option<Arc<[BlockChoice]>>,
    result_edit: Option<Arc<str>>,
    external: Option<Arc<MergeOutput>>,
    checked: Option<CheckedPath>,
}

impl fmt::Debug for ResolutionPreview {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolutionPreview")
            .field("view", &self.view)
            .field("choice", &self.choice)
            .finish_non_exhaustive()
    }
}

impl Deref for ResolutionPreview {
    type Target = ConflictView;
    fn deref(&self) -> &ConflictView {
        &self.view
    }
}

impl ResolutionPreview {
    pub fn choice(&self) -> Resolution {
        self.choice
    }
    pub fn resolved_bytes(&self) -> Option<&[u8]> {
        self.after.as_deref()
    }
    pub fn summary(&self) -> String {
        match self.choice {
            Resolution::MarkResolved if self.after.is_none() => {
                "此文件已不存在。将删除记录为冲突解决结果。".into()
            }
            Resolution::MarkResolved => {
                "将当前工作区内容标记为已解决并暂存，保留工作区文件。".into()
            }
            Resolution::Ours => format!("用{}替换冲突文件并暂存。", self.ours_label()),
            Resolution::Theirs => format!("用{}替换冲突文件并暂存。", self.theirs_label()),
            Resolution::Blocks if self.external.is_some() => format!(
                "用外部工具的完整结果替换工作区文件并暂存，共 {} 字节。冲突块之外的修改也会写入。",
                self.resolved_bytes().map_or(0, <[u8]>::len)
            ),
            Resolution::Blocks if self.result_edit.is_some() => format!(
                "用手动编辑的完整结果替换工作区文件并暂存，共 {} 字节。冲突块之外的内容也会按预览写入。",
                self.resolved_bytes().map_or(0, <[u8]>::len)
            ),
            Resolution::Blocks => format!(
                "应用 {} 处逐块选择并暂存，保留冲突块之外的原始内容。",
                self.block_choices.as_ref().map_or(0, |c| c.len())
            ),
        }
    }
}

impl Operations<'_> {
    pub fn inspect_conflict(&self, path: &Path) -> Result<ConflictView> {
        self.guarded(|| {
            let snapshot = self.resolution_snapshot()?;
            self.read_conflict(&snapshot, path)
        })
    }

    pub fn preview_resolution(&self, path: &Path, choice: Resolution) -> Result<ResolutionPreview> {
        self.guarded(|| self.plan_resolution(path, choice))
    }

    pub fn resolve_checked(&self, preview: &ResolutionPreview) -> Result<String> {
        self.guarded(|| {
            if &preview.snapshot.repo != self.repo {
                return Err(invalid("解决预览不属于当前工作树"));
            }
            let _held = preview
                .external
                .as_ref()
                .map(|output| output.pin_result())
                .transpose()?;
            let fresh = if let Some(output) = &preview.external {
                self.refresh_external(output)?
            } else if preview.choice == Resolution::Blocks {
                self.refresh_blocks(preview)?
            } else {
                self.plan_resolution(preview.path(), preview.choice)?
            };
            if &fresh != preview {
                return Err(invalid("预览后冲突内容或索引已变化，请重新确认"));
            }
            if matches!(
                preview.choice,
                Resolution::MarkResolved | Resolution::Blocks
            ) && let Some(bytes) = preview.resolved_bytes()
            {
                // Hash the approved bytes, never reread an editor's newer version
                // into the index. Git applies the same EOL conversion as git add.
                let actual = self.resolution_oid(preview.path(), bytes, true)?;
                if preview.stage.as_ref().is_none_or(|s| s.oid != actual) {
                    return Err(invalid("Git 内容转换结果已变化，请重新预览"));
                }
            }
            let mut record = change::ResolutionRecord::new(preview);
            let identity = record.apply(self, &preview.snapshot, false)?;
            record.bind_result(identity);
            undo::remember(record);
            Ok("已解决当前文件并更新暂存区".into())
        })
    }

    fn resolution_snapshot(&self) -> Result<Snapshot> {
        if self.repo.bare {
            return Err(invalid("裸仓库没有工作区文件"));
        }
        Snapshot::read(self, Markers::read(&self.repo.git_dir)?)
    }

    fn read_conflict(&self, snapshot: &Snapshot, path: &Path) -> Result<ConflictView> {
        let conflict = snapshot
            .state
            .conflicts
            .iter()
            .find(|c| c.path == path)
            .ok_or_else(|| invalid("此路径不是当前索引中的冲突文件"))?
            .clone();
        let current = recovery::image(&self.repo.root, &conflict.path, recovery::MAX_BYTES)?;
        let stages = [&conflict.base, &conflict.ours, &conflict.theirs];
        let ids = stages
            .iter()
            .filter_map(|s| s.as_ref().map(|entry| entry.oid.as_str()))
            .collect::<Vec<_>>();
        let mut values = self.repo.objects(&ids, self.cancel)?.into_iter();
        let mut blobs = [None, None, None];
        for (i, stage) in stages.into_iter().enumerate() {
            let Some(stage) = stage else { continue };
            let obj = values
                .next()
                .flatten()
                .ok_or_else(|| invalid("缺少冲突阶段对象"))?;
            if obj.kind != "blob" || obj.id != stage.oid || obj.data.len() > recovery::MAX_BYTES {
                return Err(invalid("只支持每侧不超过 16 MiB 的普通文件"));
            }
            blobs[i] = Some(obj.data.into());
        }
        let rules = self
            .conflict_attributes(&conflict.path)
            .map(|size| markers::Rules::new(&conflict.path, size));
        if let Err(error) = &rules
            && error.kind != revgrove_git::ErrorKind::InvalidInput
        {
            return Err(error.clone());
        }
        Ok(ConflictView {
            rules,
            conflict,
            current,
            blobs,
            kind: snapshot.state.kind,
        })
    }

    fn plan_resolution(&self, path: &Path, choice: Resolution) -> Result<ResolutionPreview> {
        let snapshot = self.resolution_snapshot()?;
        if let Some(reason) = &snapshot.state.reason {
            return Err(invalid(reason));
        }
        let view = self.read_conflict(&snapshot, path)?;
        let c = &view.conflict;
        let mode = c
            .ours
            .as_ref()
            .or(c.theirs.as_ref())
            .or(c.base.as_ref())
            .map(|entry| entry.mode.as_str())
            .ok_or_else(|| invalid("缺少冲突阶段"))?;
        if !matches!(mode, "100644" | "100755")
            || [&c.ours, &c.theirs, &c.base]
                .into_iter()
                .flatten()
                .any(|entry| entry.mode != mode)
        {
            return Err(invalid("链接、子模块及文件模式冲突请使用命令行处理"));
        }
        let rules = view.rules.clone()?;
        let (stage, after) = match choice {
            Resolution::Blocks => return Err(invalid("逐块处理需要逐项选择并完成结果预览")),
            Resolution::MarkResolved => {
                let stage = if let Some(bytes) = view.current_bytes() {
                    rules.check(bytes)?;
                    Some(Stage {
                        mode: mode.to_owned(),
                        oid: self.resolution_oid(&c.path, bytes, false)?,
                    })
                } else {
                    None
                };
                (stage, view.current.clone())
            }
            Resolution::Ours | Resolution::Theirs => {
                let stage = if choice == Resolution::Ours {
                    &c.ours
                } else {
                    &c.theirs
                };
                let stage = stage
                    .clone()
                    .ok_or_else(|| invalid("所选一侧没有文件，不自动删除工作区内容"))?;
                let current = view
                    .current_bytes()
                    .ok_or_else(|| invalid("工作区文件已删除，不自动恢复"))?;
                if !self.pristine_conflict(&snapshot, &c.path, current)? {
                    return Err(invalid(
                        "冲突文件可能已被手工编辑，不能整侧替换。请检查后标记已解决。",
                    ));
                }
                let mut cmd = self.repo.command("cat-file");
                cmd.env("GIT_NO_REPLACE_OBJECTS", "1")
                    .arg("--filters")
                    .arg(path_option(&c.path))
                    .arg(&stage.oid);
                let bytes = run_operation(&mut cmd, None, self.cancel)?;
                rules.check(&bytes)?;
                if bytes.len() > recovery::MAX_BYTES
                    || self.resolution_oid(&c.path, &bytes, false)? != stage.oid
                {
                    return Err(invalid("所选版本无法无损写回当前工作树"));
                }
                (Some(stage), Some(bytes.into()))
            }
        };
        Ok(ResolutionPreview {
            view,
            snapshot,
            choice,
            after,
            stage,
            checked: None,
            block_choices: None,
            result_edit: None,
            external: None,
        })
    }

    fn pristine_conflict(&self, snapshot: &Snapshot, path: &Path, current: &[u8]) -> Result<bool> {
        if let Some(same) = recovery::original_matches(snapshot, path, current) {
            return Ok(same);
        }
        // A native external merge may still have its AUTO_MERGE tree. Compare
        // bytes strictly, even if a configured clean filter would mask an edit.
        let Some(tree) = snapshot.markers.oid("AUTO_MERGE") else {
            return Ok(false);
        };
        let mut expr = OsString::from(format!("{tree}:"));
        expr.push(path);
        let mut cmd = self.repo.command("cat-file");
        cmd.env("GIT_NO_REPLACE_OBJECTS", "1").arg("blob").arg(expr);
        Ok(run_operation(&mut cmd, None, self.cancel)? == current)
    }

    fn conflict_attributes(&self, path: &Path) -> Result<usize> {
        let mut cmd = self.repo.command("check-attr");
        cmd.args([
            "-z",
            "filter",
            "working-tree-encoding",
            "conflict-marker-size",
            "--",
        ])
        .arg(path);
        let attrs = run_operation(&mut cmd, None, self.cancel)?;
        let values = attrs.split(|b| *b == 0).collect::<Vec<_>>();
        if values.len() != 10 || !values[9].is_empty() {
            return Err(invalid("无法核实文件属性"));
        }
        for value in [values[2], values[5]] {
            if !matches!(value, b"unset" | b"unspecified") {
                return Err(invalid("文件使用自定义转换器或工作区编码，请用命令行解决"));
            }
        }
        if matches!(values[8], b"unset" | b"unspecified") {
            return Ok(7);
        }
        std::str::from_utf8(values[8])
            .ok()
            .and_then(|n| n.parse().ok())
            .filter(|n| *n > 0)
            .ok_or_else(|| invalid("无法识别冲突标记长度"))
    }

    fn resolution_oid(&self, path: &Path, data: &[u8], store: bool) -> Result<String> {
        let mut cmd = self.repo.command("hash-object");
        cmd.arg("--stdin").arg(path_option(path));
        if store {
            cmd.arg("-w");
        }
        let token = CancelToken::new();
        let result = run_operation(
            &mut cmd,
            Some(data),
            if store { &token } else { self.cancel },
        )?;
        String::from_utf8(result)
            .ok()
            .map(|s| s.trim_end().to_owned())
            .filter(|id| super::valid_id(id))
            .ok_or_else(|| invalid("Git 无法确认文件对象 ID"))
    }
}

fn path_option(path: &Path) -> OsString {
    let mut value = OsString::from("--path=");
    value.push(path);
    value
}
