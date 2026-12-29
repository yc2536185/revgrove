//! Git may normalize CRLF before producing its diff. Use the patch only
//! for mapping and validation. Take untouched bytes from the physical file
//! and restored bytes from Git's checkout of the staged blob.
use super::{DiscardPlan, FILE_LIMIT, Operations, invalid};
use revgrove_diff::{DiffDocument, LineKind, PatchBuilder, PatchDirection};
use revgrove_git::{Change, DiffTarget, Result};
use std::ops::Range;
use std::sync::Arc;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Selection {
    patch: Arc<[u8]>,
    rows: Range<usize>,
    hunk: Option<usize>,
}

impl Operations<'_> {
    /// The hunk is an ordinal in the default unfiltered worktree diff.
    pub fn discard_hunk_preview(
        &self,
        change: &Change,
        document: &DiffDocument,
        hunk: usize,
    ) -> Result<DiscardPlan> {
        let span = document
            .hunks()
            .get(hunk)
            .ok_or_else(|| invalid("无效的差异块"))?;
        self.preview_selection(change, document, span.header..span.end, Some(hunk))
    }

    /// Indexes refer to raw unified rows. The end of the range is exclusive.
    pub fn discard_lines_preview(
        &self,
        change: &Change,
        document: &DiffDocument,
        lines: Range<usize>,
    ) -> Result<DiscardPlan> {
        self.preview_selection(change, document, lines, None)
    }

    fn preview_selection(
        &self,
        change: &Change,
        document: &DiffDocument,
        rows: Range<usize>,
        hunk: Option<usize>,
    ) -> Result<DiscardPlan> {
        if change.worktree != 'M'
            || document.is_display_only()
            || document.is_binary()
            || !document.issues().is_empty()
            || rows.is_empty()
            || rows.end > document.len()
        {
            return Err(invalid("请选择工作区普通文本文件中的有效改动行"));
        }
        let selection = Selection {
            patch: Arc::from(document.raw()),
            rows,
            hunk,
        };
        self.guarded(|| self.prepare_discard(std::slice::from_ref(change), Some(&selection)))
    }
}

impl Selection {
    pub(super) fn restore(
        &self,
        ops: &Operations<'_>,
        change: &Change,
        current: &[u8],
        checkout: &[u8],
    ) -> Result<(Vec<u8>, String)> {
        let fresh = ops
            .repo
            .diff_change(&DiffTarget::Worktree, change, ops.cancel)?;
        if fresh != self.patch.as_ref() {
            return Err(invalid("差异已变化或启用了显示过滤，请刷新默认工作区差异"));
        }
        if current.contains(&0) || checkout.contains(&0) {
            return Err(invalid("二进制内容不支持按行丢弃"));
        }
        let doc = DiffDocument::parse(fresh);
        // Share the same shape and unterminated-line checks as partial staging.
        PatchBuilder::new(&doc)
            .build(self.rows.clone(), PatchDirection::Reverse)
            .map_err(|_| invalid("请选中完整有效的改动行，无末尾换行的修改需完整选择"))?;
        let result = selected_bytes(&doc, self.rows.clone(), current, checkout)?;
        let added = self
            .rows
            .clone()
            .filter(|&i| doc.kind(i) == Some(LineKind::Addition))
            .count();
        let removed = self
            .rows
            .clone()
            .filter(|&i| doc.kind(i) == Some(LineKind::Deletion))
            .count();
        let scope = self.hunk.map_or_else(
            || "选中的行".to_owned(),
            |index| format!("第 {} 个差异块", index + 1),
        );
        let summary = format!(
            "丢弃 {} 的{scope}？\n撤销 {added} 行新增内容，恢复 {removed} 行删除内容。\n保留暂存区和未选中内容，写入前保存恢复点。",
            change.path.display()
        );
        Ok((result, summary))
    }
}

fn canonical_line(bytes: &[u8]) -> (&[u8], bool) {
    if let Some(body) = bytes.strip_suffix(b"\n") {
        (body.strip_suffix(b"\r").unwrap_or(body), true)
    } else {
        (bytes, false)
    }
}

fn matching<'a>(actual: Option<&'a [u8]>, expected: &[u8]) -> Result<&'a [u8]> {
    actual
        .filter(|line| canonical_line(line) == canonical_line(expected))
        .ok_or_else(|| invalid("原始字节与差异行不一致，未修改文件"))
}

fn selected_bytes(
    doc: &DiffDocument,
    rows: Range<usize>,
    current: &[u8],
    checkout: &[u8],
) -> Result<Vec<u8>> {
    let mut old = checkout.split_inclusive(|b| *b == b'\n');
    let mut new = current.split_inclusive(|b| *b == b'\n');
    let mut output = Vec::with_capacity(current.len());
    let mut cursor = 0usize;
    for hunk in doc.hunks() {
        // Empty ranges are anchored after the preceding line, including
        // position zero for an entirely empty worktree file.
        let offset = hunk.new_start as usize - usize::from(hunk.new_count != 0);
        for _ in cursor..offset {
            let line = new.next().ok_or_else(|| invalid("文件行数与差异不匹配"))?;
            matching(old.next(), line)?;
            output.extend_from_slice(line);
        }
        cursor = offset + hunk.new_count as usize;
        for row in hunk.header + 1..hunk.end {
            if doc.kind(row) == Some(LineKind::NoNewline) {
                continue;
            }
            let raw = doc
                .raw_line(row)
                .and_then(|line| line.get(1..))
                .ok_or_else(|| invalid("缺少差异原始行"))?;
            let expected = if doc.kind(row + 1) == Some(LineKind::NoNewline) {
                // Only the LF was inserted by Git. A trailing CR can be data.
                raw.strip_suffix(b"\n")
                    .ok_or_else(|| invalid("末行标记无效"))?
            } else {
                raw
            };
            match doc.kind(row) {
                Some(LineKind::Context) => {
                    matching(old.next(), expected)?;
                    output.extend_from_slice(matching(new.next(), expected)?);
                }
                Some(LineKind::Addition) => {
                    let line = matching(new.next(), expected)?;
                    if !rows.contains(&row) {
                        output.extend_from_slice(line);
                    }
                }
                Some(LineKind::Deletion) => {
                    let line = matching(old.next(), expected)?;
                    if rows.contains(&row) {
                        output.extend_from_slice(line);
                    }
                }
                _ => return Err(invalid("无法识别的差异行")),
            }
            if output.len() > FILE_LIMIT {
                return Err(invalid("选择结果超过单个文件大小上限"));
            }
        }
    }
    for line in new {
        matching(old.next(), line)?;
        output.extend_from_slice(line);
    }
    if old.next().is_some() || output.len() > FILE_LIMIT {
        return Err(invalid("剩余内容与预览不匹配或超过文件上限"));
    }
    Ok(output)
}
