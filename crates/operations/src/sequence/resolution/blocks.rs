//! Resolve complete conflict regions in a verified, unmodified Git merge
//! result. The working file owns all retained bytes (including CRLF), while
//! each stage is consulted to distinguish a marker separator from a real
//! final newline. This parser never rebuilds context from display strings.

use super::markers::{BOM, Rules};
use super::{
    ConflictView, Operations, Resolution, ResolutionPreview, Snapshot, Stage, invalid, recovery,
};
use crate::protected_path::CheckedPath;
use revgrove_git::{Result, run_operation};
use std::{fmt, ops::Range, path::Path, sync::Arc};

mod editor;
mod external;
pub use editor::EditableResult;
pub use external::{MergeCopies, MergeOutput};

const MAX_LINES: usize = 250_000;
const MAX_BLOCKS: usize = 4096;
pub const MAX_EDIT_BYTES: usize = 64 * 1024;

#[derive(Clone, Default, PartialEq, Eq)]
pub enum BlockChoice {
    #[default]
    Pending,
    Ours,
    Theirs,
    OursThenTheirs,
    TheirsThenOurs,
    /// UTF-8 editor content with LF delimiters. Only this block is encoded.
    Edit(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictBlock {
    pub start_line: usize,
    pub end_line: usize,
    full: Range<usize>,
    left: Range<usize>,
    right: Range<usize>,
    ancestor: Option<Range<usize>>,
    ending: Option<&'static str>,
}
impl ConflictBlock {
    /// None means the block mixes LF and CRLF. Verbatim choices remain safe.
    pub fn edit_ending(&self) -> Option<&'static str> {
        self.ending
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct ConflictBlocks {
    view: ConflictView,
    snapshot: Snapshot,
    file: CheckedPath,
    rules: Rules,
    blocks: Vec<ConflictBlock>,
}
impl fmt::Debug for ConflictBlocks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConflictBlocks")
            .field("path", &self.view.path())
            .field("count", &self.blocks.len())
            .finish_non_exhaustive()
    }
}

fn ensure_text(data: &[u8]) -> Result<()> {
    if data.contains(&0)
        || std::str::from_utf8(data).is_err()
        || data
            .split_inclusive(|&b| b == b'\n')
            .nth(MAX_LINES)
            .is_some()
    {
        return Err(invalid(
            "逐块处理仅支持不含 NUL、最多 25 万行的普通 UTF-8 文件",
        ));
    }
    if data
        .iter()
        .enumerate()
        .any(|(i, b)| *b == b'\r' && data.get(i + 1) != Some(&b'\n'))
    {
        return Err(invalid("文件含有独立回车，无法可靠保留行尾"));
    }
    Ok(())
}

fn body(line: &[u8]) -> &[u8] {
    let text = line.strip_suffix(b"\n").unwrap_or(line);
    text.strip_suffix(b"\r").unwrap_or(text)
}

fn ending(block: &[u8]) -> Option<&'static str> {
    let mut found = None;
    for line in block
        .split_inclusive(|&b| b == b'\n')
        .filter(|l| l.ends_with(b"\n"))
    {
        let kind = if line.ends_with(b"\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        if found.is_some_and(|first| first != kind) {
            return None;
        }
        found = Some(kind);
    }
    found
}

struct Open {
    start: usize,
    line: usize,
    ours: usize,
    ancestor: Option<Range<usize>>,
    separator: Option<Range<usize>>,
}

fn parse(current: &[u8], rules: impl Into<Rules>) -> Result<Vec<ConflictBlock>> {
    let rules = rules.into();
    ensure_text(current)?;
    if !(3..=256).contains(&rules.width) {
        return Err(invalid("冲突标记长度超出可安全识别的范围"));
    }
    let mut blocks = vec![];
    let mut pos = 0;
    let mut open: Option<Open> = None;
    for (index, (line, mark)) in rules.lines(current).enumerate() {
        let start = pos;
        pos += line.len();
        let Some(mark) = mark else {
            continue;
        };
        if mark.width != rules.width
            || line.starts_with(BOM)
            || (mark.kind == b'=' && body(line).len() != rules.width)
        {
            return Err(invalid("检测到长度或格式不一致的冲突标记"));
        }
        match mark.kind {
            b'<' if open.is_none() => {
                if blocks.len() >= MAX_BLOCKS {
                    return Err(invalid("冲突块数量超过上限"));
                }
                open = Some(Open {
                    start,
                    line: index + 1,
                    ours: pos,
                    ancestor: None,
                    separator: None,
                });
            }
            b'|' if let Some(s) = &mut open
                && s.ancestor.is_none()
                && s.separator.is_none() =>
            {
                s.ancestor = Some(start..pos);
            }
            b'=' if let Some(s) = &mut open
                && s.separator.is_none() =>
            {
                s.separator = Some(start..pos);
            }
            b'>' => {
                let s = open
                    .take()
                    .ok_or_else(|| invalid("结束标记前缺少开始标记"))?;
                let sep = s.separator.ok_or_else(|| invalid("冲突缺少分隔标记"))?;
                let left_end = s.ancestor.as_ref().map_or(sep.start, |base| base.start);
                blocks.push(ConflictBlock {
                    full: s.start..pos,
                    start_line: s.line,
                    end_line: index + 1,
                    left: s.ours..left_end,
                    right: sep.end..start,
                    ancestor: s.ancestor.map(|base| base.end..sep.start),
                    ending: ending(&current[s.start..pos]),
                });
            }
            _ => return Err(invalid("冲突标记嵌套、顺序错误或已经被部分编辑")),
        }
    }
    if open.is_some() {
        return Err(invalid("工作区冲突标记不完整"));
    }
    if blocks.is_empty() {
        return Err(invalid("没有可逐块处理的冲突标记"));
    }
    Ok(blocks)
}

// Linear subsequence matching across lines. Ignore LF vs CRLF only for
// verifying provenance. Never normalize the actual output slices.
fn find_lines(haystack: &[&[u8]], needle: &[&[u8]]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    let mut fallback = vec![0; needle.len()];
    let mut common = 0;
    for i in 1..needle.len() {
        while common > 0 && needle[i] != needle[common] {
            common = fallback[common - 1];
        }
        if needle[i] == needle[common] {
            common += 1;
        }
        fallback[i] = common;
    }
    common = 0;
    for (i, &line) in haystack.iter().enumerate() {
        while common > 0 && needle[common] != line {
            common = fallback[common - 1];
        }
        if needle[common] == line {
            common += 1;
        }
        if common == needle.len() {
            return Some(i + 1 - needle.len());
        }
    }
    None
}

fn verify_side(
    current: &[u8],
    blocks: &mut [ConflictBlock],
    stage: &[u8],
    left: bool,
) -> Result<()> {
    ensure_text(stage)?;
    let lines = stage
        .split_inclusive(|&b| b == b'\n')
        .map(body)
        .collect::<Vec<_>>();
    let mut cursor = 0;
    for block in blocks {
        let range = if left {
            &mut block.left
        } else {
            &mut block.right
        };
        let part = &current[range.clone()];
        if part.is_empty() {
            continue;
        }
        let chunk = part
            .split_inclusive(|&b| b == b'\n')
            .map(body)
            .collect::<Vec<_>>();
        let last = block.full.end == current.len();
        let offset = if last && lines[cursor..].ends_with(&chunk) {
            lines.len() - cursor - chunk.len()
        } else {
            find_lines(&lines[cursor..], &chunk)
                .ok_or_else(|| invalid("块内容与对应索引阶段不一致，已停止自动处理"))?
        };
        cursor += offset + chunk.len();
        if cursor == lines.len() && !stage.ends_with(b"\n") {
            if !last || !part.ends_with(b"\n") {
                return Err(invalid("无法无损确定此块的末行边界"));
            }
            // The newline was introduced by Git only to put the next marker
            // on its own row. It is not part of the selected stage's content.
            range.end -= if part.ends_with(b"\r\n") { 2 } else { 1 };
        } else if last && !stage.ends_with(b"\n") {
            return Err(invalid("文件末行存在歧义，无法确认原始换行"));
        }
    }
    Ok(())
}

fn append(result: &mut Vec<u8>, bytes: &[u8]) -> Result<()> {
    if result.len().saturating_add(bytes.len()) > recovery::MAX_BYTES {
        return Err(invalid("合并结果超过 16 MiB"));
    }
    result.extend_from_slice(bytes);
    Ok(())
}

fn render(
    current: &[u8],
    blocks: &[ConflictBlock],
    choices: &[BlockChoice],
    rules: impl Into<Rules>,
    complete: bool,
) -> Result<Vec<u8>> {
    render_tracked(current, blocks, choices, rules, complete, |_, _| {})
}

fn render_tracked(
    current: &[u8],
    blocks: &[ConflictBlock],
    choices: &[BlockChoice],
    rules: impl Into<Rules>,
    complete: bool,
    mut pending: impl FnMut(usize, Range<usize>),
) -> Result<Vec<u8>> {
    let rules = rules.into();
    if blocks.len() != choices.len() {
        return Err(invalid("冲突块数量已变化，请重新读取"));
    }
    let mut data = Vec::with_capacity(current.len());
    let mut start = 0;
    for (index, (block, choice)) in blocks.iter().zip(choices).enumerate() {
        append(&mut data, &current[start..block.full.start])?;
        let ours = &current[block.left.clone()];
        let theirs = &current[block.right.clone()];
        match choice {
            BlockChoice::Pending if complete => return Err(invalid("仍有未处理的冲突块")),
            BlockChoice::Pending => {
                let from = data.len();
                append(&mut data, &current[block.full.clone()])?;
                pending(index, from..data.len());
            }
            BlockChoice::Ours => append(&mut data, ours)?,
            BlockChoice::Theirs => append(&mut data, theirs)?,
            BlockChoice::OursThenTheirs | BlockChoice::TheirsThenOurs => {
                let (a, b) = if choice == &BlockChoice::OursThenTheirs {
                    (ours, theirs)
                } else {
                    (theirs, ours)
                };
                if !a.is_empty() && !b.is_empty() && !a.ends_with(b"\n") {
                    return Err(invalid(
                        "第一侧末行没有换行。请编辑此块并明确指定两侧的分隔。",
                    ));
                }
                append(&mut data, a)?;
                append(&mut data, b)?;
            }
            BlockChoice::Edit(text) => {
                if text.len() > MAX_EDIT_BYTES || text.contains(['\0', '\r']) {
                    return Err(invalid(
                        "编辑内容必须为不含独立回车或 NUL 的 UTF-8 文本，最多 64 KiB",
                    ));
                }
                let eol = block
                    .ending
                    .ok_or_else(|| invalid("此块混合了 CRLF 和 LF，只能采用原始片段"))?;
                let value = if eol == "\r\n" {
                    text.replace('\n', eol)
                } else {
                    text.clone()
                };
                rules.check(value.as_bytes())?;
                append(&mut data, value.as_bytes())?;
                if block.full.end != current.len() && !value.is_empty() && !value.ends_with('\n') {
                    append(&mut data, eol.as_bytes())?;
                }
            }
        }
        start = block.full.end;
    }
    append(&mut data, &current[start..])?;
    if complete {
        ensure_text(&data)?;
        rules.check(&data)?;
    }
    Ok(data)
}

impl ConflictBlocks {
    pub fn path(&self) -> &Path {
        self.view.path()
    }
    pub fn blocks(&self) -> &[ConflictBlock] {
        &self.blocks
    }
    pub fn side(&self, index: usize, stage: u8) -> Option<&str> {
        let block = self.blocks.get(index)?;
        let range = match stage {
            1 => block.ancestor.as_ref()?,
            2 => &block.left,
            3 => &block.right,
            _ => return None,
        };
        std::str::from_utf8(self.view.current_bytes()?.get(range.clone())?).ok()
    }

    /// Pending blocks retain their complete original markers in a draft.
    pub fn draft_bytes(&self, choices: &[BlockChoice]) -> Result<Vec<u8>> {
        render(
            self.view.current_bytes().unwrap(),
            &self.blocks,
            choices,
            self.rules,
            false,
        )
    }

    /// Collect original block indices and half-open byte offsets in this
    /// draft, never in the source file. Discard locations on failure. This
    /// view retains unresolved markers and cannot authorize a resolution.
    pub fn draft_with_pending(
        &self,
        choices: &[BlockChoice],
        pending: impl FnMut(usize, Range<usize>),
    ) -> Result<Vec<u8>> {
        let data = render_tracked(
            self.view.current_bytes().unwrap(),
            &self.blocks,
            choices,
            self.rules,
            false,
            pending,
        )?;
        ensure_text(&data)?;
        Ok(data)
    }

    pub fn resolved_bytes(&self, choices: &[BlockChoice]) -> Result<Vec<u8>> {
        render(
            self.view.current_bytes().unwrap(),
            &self.blocks,
            choices,
            self.rules,
            true,
        )
    }
}

impl Operations<'_> {
    pub fn conflict_blocks(&self, view: &ConflictView) -> Result<ConflictBlocks> {
        self.guarded(|| {
            let mut current = self.prepare_blocks(view.path())?;
            if &current.view != view {
                return Err(invalid("读取期间工作区或冲突阶段已变化，请刷新"));
            }
            // The inspector already retains the exact same blobs.
            current.view = view.clone();
            Ok(current)
        })
    }

    fn prepare_blocks(&self, path: &Path) -> Result<ConflictBlocks> {
        let snapshot = self.resolution_snapshot()?;
        if let Some(reason) = &snapshot.state.reason {
            return Err(invalid(reason));
        }
        let file = CheckedPath::capture(self.repo, path)?;
        if file.file_id.is_none() || file.readonly {
            return Err(invalid("逐块处理需要存在且可写的普通文件"));
        }
        let view = self.read_conflict(&snapshot, path)?;
        let current = view
            .current_bytes()
            .ok_or_else(|| invalid("工作区冲突文件不存在"))?;
        let c = &view.conflict;
        let (Some(ours), Some(theirs)) = (&c.ours, &c.theirs) else {
            return Err(invalid("缺少阶段 2 或阶段 3，不能自动逐块合并"));
        };
        if !matches!(ours.mode.as_str(), "100644" | "100755")
            || theirs.mode != ours.mode
            || c.base.as_ref().is_some_and(|base| base.mode != ours.mode)
        {
            return Err(invalid("不支持链接、子模块或文件模式冲突"));
        }
        let rules = view.rules.clone()?;
        let mut attrs = self.repo.command("check-attr");
        attrs.args(["-z", "ident", "merge", "--"]).arg(path);
        let output = run_operation(&mut attrs, None, self.cancel)?;
        let fields = output.split(|&b| b == 0).collect::<Vec<_>>();
        if fields.len() != 7
            || !matches!(fields[2], b"unspecified" | b"unset")
            || !matches!(fields[5], b"unspecified" | b"set" | b"text")
        {
            return Err(invalid("逐块处理不支持标识转换或自定义合并驱动"));
        }
        if !self.pristine_conflict(&snapshot, path, current)? {
            return Err(invalid(
                "文件已经被编辑或无法核实原始冲突，请保留外部内容并手工解决",
            ));
        }
        let mut blocks = parse(current, rules)?;
        for n in 1..=3 {
            if let Some(stage) = view.stage_bytes(n) {
                ensure_text(stage)?;
                if n != 1 {
                    verify_side(current, &mut blocks, stage, n == 2)?;
                }
            }
        }
        if CheckedPath::capture(self.repo, path)? != file {
            return Err(invalid("冲突文件已被替换，请重新读取"));
        }
        Ok(ConflictBlocks {
            view,
            snapshot,
            file,
            rules,
            blocks,
        })
    }

    pub fn preview_block_resolution(
        &self,
        source: &ConflictBlocks,
        choices: &[BlockChoice],
    ) -> Result<ResolutionPreview> {
        self.preview_block_result(source, choices, None)
    }

    pub fn preview_edited_result(
        &self,
        source: &ConflictBlocks,
        choices: &[BlockChoice],
        text: Arc<str>,
    ) -> Result<ResolutionPreview> {
        self.preview_block_result(source, choices, Some(text))
    }

    fn preview_block_result(
        &self,
        source: &ConflictBlocks,
        choices: &[BlockChoice],
        text: Option<Arc<str>>,
    ) -> Result<ResolutionPreview> {
        self.guarded(|| {
            let fresh = self.prepare_blocks(source.path())?;
            if fresh != *source {
                return Err(invalid("冲突文件、操作状态或索引已变化，未使用此前选择"));
            }
            self.finish_blocks(fresh, choices.into(), text)
        })
    }

    pub(super) fn refresh_blocks(&self, preview: &ResolutionPreview) -> Result<ResolutionPreview> {
        let choices = preview
            .block_choices
            .clone()
            .ok_or_else(|| invalid("缺少经过确认的逐块选择"))?;
        self.finish_blocks(
            self.prepare_blocks(preview.path())?,
            choices,
            preview.result_edit.clone(),
        )
    }

    fn finish_blocks(
        &self,
        source: ConflictBlocks,
        choices: Arc<[BlockChoice]>,
        result_edit: Option<Arc<str>>,
    ) -> Result<ResolutionPreview> {
        let bytes = match &result_edit {
            Some(text) => source.editable_result(&choices)?.encode(text)?,
            None => source.resolved_bytes(&choices)?,
        };
        let stage = Stage {
            mode: source.view.conflict.ours.as_ref().unwrap().mode.clone(),
            oid: self.resolution_oid(source.path(), &bytes, false)?,
        };
        Ok(ResolutionPreview {
            view: source.view,
            snapshot: source.snapshot,
            choice: Resolution::Blocks,
            after: Some(bytes.into()),
            stage: Some(stage),
            block_choices: Some(choices),
            result_edit,
            external: None,
            checked: Some(source.file),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_ranges_follow_empty_choices_custom_lines_and_mixed_endings() {
        let a = "<<<<<<<<< A\r\n=========\r\nremove\r\n>>>>>>>>> B\r\n";
        let b = "<<<<<<<<< A\n左\n||||||||| base\n底\n=========\n右\n>>>>>>>>> B\n";
        let c = "<<<<<<<<< A\r\nold\r\n=========\r\nnew\r\n>>>>>>>>> B\r\n";
        let original = format!("首\r\n{a}中\n{b}另一段\r\n{c}{a}末");
        let raw = original.as_bytes();
        let blocks = parse(raw, 9).unwrap();
        let choices = [
            BlockChoice::Ours,
            BlockChoice::Pending,
            BlockChoice::Edit("一\n二\n三".into()),
            BlockChoice::Pending,
        ];
        let mut locations = Vec::new();
        let draft = render_tracked(raw, &blocks, &choices, 9, false, |i, span| {
            locations.push((i, span));
        })
        .unwrap();
        let prefix = "首\r\n中\n";
        let middle = "另一段\r\n一\r\n二\r\n三\r\n";
        let second = prefix.len() + b.len() + middle.len();
        assert_eq!(draft, format!("{prefix}{b}{middle}{a}末").as_bytes());
        assert_eq!(
            locations,
            [
                (1, prefix.len()..prefix.len() + b.len()),
                (3, second..second + a.len())
            ]
        );
        assert_eq!(draft, render(raw, &blocks, &choices, 9, false).unwrap());
        assert!(render(raw, &blocks, &choices, 9, true).is_err());
    }

    #[test]
    fn supports_diff3_and_preserves_every_unselected_original_byte() {
        let raw="开头\r\n<<<<<<< ours\r\n甲\r\n||||||| base\r\n原话\r\n=======\r\n乙\r\n>>>>>>> theirs\r\n尾部\n".as_bytes();
        let blocks = parse(raw, 7).unwrap();
        assert_eq!(blocks[0].start_line, 2);
        assert_eq!(blocks[0].end_line, 8);
        assert_eq!(blocks[0].edit_ending(), Some("\r\n"));
        assert_eq!(
            &raw[blocks[0].ancestor.clone().unwrap()],
            "原话\r\n".as_bytes()
        );
        assert_eq!(
            render(raw, &blocks, &[BlockChoice::Pending], 7, false).unwrap(),
            raw
        );
        assert!(render(raw, &blocks, &[BlockChoice::Pending], 7, true).is_err());
        assert_eq!(
            render(raw, &blocks, &[BlockChoice::TheirsThenOurs], 7, true).unwrap(),
            "开头\r\n乙\r\n甲\r\n尾部\n".as_bytes()
        );
        assert_eq!(
            render(
                raw,
                &blocks,
                &[BlockChoice::Edit("改写\n两行".into())],
                7,
                true
            )
            .unwrap(),
            "开头\r\n改写\r\n两行\r\n尾部\n".as_bytes()
        );
        assert!(
            render(
                raw,
                &blocks,
                &[BlockChoice::Edit("<<<<<<< injected".into())],
                7,
                true
            )
            .is_err()
        );
    }

    #[test]
    fn mixed_delimiters_are_preserved_verbatim_and_not_silently_reencoded() {
        let raw = b"outside\n<<<<<<< a\r\nL\n=======\r\nR\r\n>>>>>>> b\nsuffix";
        let blocks = parse(raw, 7).unwrap();
        assert_eq!(blocks[0].edit_ending(), None);
        assert_eq!(
            render(raw, &blocks, &[BlockChoice::OursThenTheirs], 7, true).unwrap(),
            b"outside\nL\nR\r\nsuffix"
        );
        assert!(render(raw, &blocks, &[BlockChoice::Edit("x".into())], 7, true).is_err());
    }

    #[test]
    fn empty_side_and_multiplier_are_explicit() {
        let raw = b"<<<<<<<<< A\n=========\nright\n>>>>>>>>> B\n";
        let blocks = parse(raw, 9).unwrap();
        assert!(
            render(raw, &blocks, &[BlockChoice::Ours], 9, true)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            render(raw, &blocks, &[BlockChoice::TheirsThenOurs], 9, true).unwrap(),
            b"right\n"
        );
        assert!(parse(raw, 7).is_err());
    }

    #[test]
    fn reject_nested_partial_nontext_and_unknown_provenance() {
        for raw in [
            b"<<<<<<< a\n<<<<<<< nested\nx\n=======\ny\n>>>>>>> b\n".as_slice(),
            b"<<<<<<< a\nx\n=======\ny\n",
            b"=======\n",
            b"<<<<<<< a\nx\n>>>>>>> b\n",
            b"<<<<<<< a\n\xff\n=======\ny\n>>>>>>> b\n",
            b"no marker",
            b"a\0b",
            b"<<<<<<< a\nx\rdata\n=======\ny\n>>>>>>> b\n",
            b"<<<<<<< a\nx\n=======\ny\n||||||| z\n>>>>>>> b\n",
        ] {
            assert!(parse(raw, 7).is_err(), "{raw:?}");
        }
        let raw = b"<<<<<<< a\nx\n=======\ny\n>>>>>>> b\n";
        let mut blocks = parse(raw, 7).unwrap();
        assert!(verify_side(raw, &mut blocks, b"unrelated\n", true).is_err());
        assert!(
            render(
                raw,
                &blocks,
                &[BlockChoice::Edit("z".repeat(MAX_EDIT_BYTES + 1))],
                7,
                true
            )
            .is_err()
        );
    }
}
