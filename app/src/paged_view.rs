//! File-byte browsing is intentionally independent of DiffDocument. The
//! displayed rows (and especially prefixes) can never be used to stage hunks.

use super::*;
use crate::{
    glyph::{Glyph, glyph},
    ui::*,
};
use revgrove_diff::pages::{BytePage, Format, GUARD, GbBoundaries, PAGE_BYTES, nominal, utf8_cut};
use revgrove_git::{CancelToken, PagedFile, PreviewPair, PreviewSource, PreviewStorage};
use std::{ops::Range, sync::Mutex};
mod navigation;
mod selection;
mod transfer;
use navigation::{Move, Owner, Pending};
use selection::Mark;
use transfer::Purpose;

fn invalid(s: &str) -> revgrove_git::Error {
    revgrove_git::Error {
        kind: revgrove_git::ErrorKind::InvalidInput,
        message: s.into(),
        code: None,
    }
}

struct Side {
    file: PagedFile,
    bom: Option<Format>,
    gb: Mutex<GbBoundaries>,
}
impl Side {
    fn range(
        &self,
        page: u64,
        format: Format,
        c: &CancelToken,
    ) -> revgrove_git::Result<Range<u64>> {
        let size = self.file.len();
        let span = nominal(size, page);
        if span.is_empty() || format == Format::Hex {
            return Ok(span);
        }
        if format == Format::Utf8 || format.is_utf16() {
            let start = span.start.saturating_sub(GUARD);
            let end = size.min(span.end.saturating_add(GUARD));
            let bytes = self.file.read(start..end, c)?;
            let cut = |offset| {
                let pos = (offset - start) as usize;
                let aligned = if format.is_utf16() {
                    format.utf16_cut(&bytes, pos)
                } else {
                    utf8_cut(&bytes, pos)
                };
                start + aligned as u64
            };
            return Ok(cut(span.start)..cut(span.end));
        }
        let mut gb = self.gb.lock().unwrap_or_else(|e| e.into_inner());
        let next = size.min(span.end.saturating_add(GUARD));
        if gb.consumed() < next {
            let start = gb.consumed();
            self.file.visit(start..next, c, |offset, data| {
                gb.extend(data, offset + data.len() as u64 == size)
                    .map_err(invalid)?;
                Ok(true)
            })?;
        }
        let start = gb
            .offset(page)
            .ok_or_else(|| invalid("GB18030 页首对齐失败"))?;
        let end = if span.end == size {
            size
        } else {
            gb.offset(page + 1)
                .ok_or_else(|| invalid("GB18030 页尾对齐失败"))?
        };
        Ok(start..end)
    }

    fn page(&self, page: u64, format: Format, c: &CancelToken) -> revgrove_git::Result<BytePage> {
        let range = self.range(page, format, c)?;
        let bytes = self.file.read(range.clone(), c)?;
        let width = if format == Format::Hex { 8 } else { 44 };
        BytePage::new(
            format,
            range.start,
            bytes,
            range.end == self.file.len(),
            width,
        )
        .ok_or_else(|| invalid("无法创建有界的文件页"))
    }
}

struct Sources {
    sides: [Option<Side>; 2],
    max: u64,
    label: &'static str,
    read_only: bool,
    pointer: Option<(usize, String, u64)>,
}
impl Sources {
    fn mixed_utf16(&self) -> bool {
        matches!(&self.sides,[Some(a),Some(b)] if a.bom.is_some() && b.bom.is_some() && a.bom!=b.bom)
    }

    fn effective(&self, side: &Side, format: Format) -> Format {
        if self.mixed_utf16() && format.is_utf16() {
            side.bom.unwrap_or(format)
        } else {
            format
        }
    }

    fn side(&self, index: usize) -> revgrove_git::Result<&Side> {
        self.sides
            .get(index)
            .and_then(|s| s.as_ref())
            .ok_or_else(|| invalid("该侧没有文件"))
    }
    fn pages(&self) -> u64 {
        self.max.div_ceil(PAGE_BYTES).max(1)
    }

    fn pair(
        &self,
        page: u64,
        format: Format,
        hit: Option<Hit>,
        cancel: &CancelToken,
    ) -> revgrove_git::Result<Sheet> {
        if page >= self.pages() {
            return Err(invalid("页码超出范围"));
        }
        let mut sides = [None, None];
        for (out, side) in sides.iter_mut().zip(&self.sides) {
            if let Some(side) = side {
                *out = Some(side.page(page, self.effective(side, format), cancel)?);
            }
        }
        Ok(Sheet {
            page,
            format,
            sides,
            hit,
        })
    }
    fn request(
        &self,
        current: &Sheet,
        request: Request,
        cancel: &CancelToken,
    ) -> revgrove_git::Result<Sheet> {
        let format = current.format;
        let (side, offset, hit) = match request {
            Request::Page(page, mode) => {
                let mut target = self.pair(page, mode, None, cancel)?;
                // A match may continue onto the next physical page. Retain
                // the exact span only on pages it actually intersects.
                if mode == format
                    && let Some(hit) = &current.hit
                    && hit.whole
                    && let Some(side) = target.at(hit.side)
                    && hit.bytes.start < side.range().end
                    && hit.bytes.end > side.start
                {
                    target.hit = Some(hit.clone());
                }
                return Ok(target);
            }
            Request::Position(side, pos) => {
                let file = self.side(side)?;
                if pos >= file.file.len() {
                    return Err(invalid("字节位置超出当前目标侧"));
                }
                (
                    side,
                    pos,
                    Hit {
                        side,
                        bytes: pos..pos + 1,
                        query: String::new(),
                        whole: false,
                    },
                )
            }
            Request::Search {
                side,
                whole,
                query,
                reverse,
            } => {
                let file = self.side(side)?;
                let encoding = self.effective(file, format);
                let needle = encoding.needle(&query).map_err(invalid)?;
                let start = current.sides[side]
                    .as_ref()
                    .ok_or_else(|| invalid("该侧没有可搜索内容"))?
                    .range();
                let range = if whole {
                    0..file.file.len()
                } else {
                    start.clone()
                };
                let prior = current
                    .hit
                    .as_ref()
                    .filter(|h| h.query == query && h.side == side && h.whole == whole);
                let cursor = prior.map_or_else(
                    || if reverse { start.end } else { start.start },
                    |h| h.bytes.start + u64::from(!reverse),
                );
                let bytes = if encoding.is_utf16() {
                    file.file
                        .find_utf16(&needle, range, cursor, reverse, cancel)?
                } else {
                    file.file.find(&needle, range, cursor, reverse, cancel)?
                }
                .ok_or_else(|| {
                    invalid(if whole {
                        "整文件未找到匹配内容"
                    } else {
                        "当前页未找到匹配内容"
                    })
                })?;
                (
                    side,
                    bytes.start,
                    Hit {
                        side,
                        bytes,
                        query,
                        whole,
                    },
                )
            }
        };
        // An offset inside a multi-byte scalar or CRLF may belong to the
        // preceding page, even when the nominal page number is larger.
        let mut number = offset / PAGE_BYTES;
        let file = self.side(side)?;
        if number > 0
            && offset
                < file
                    .range(number, self.effective(file, format), cancel)?
                    .start
        {
            number -= 1;
        }
        self.pair(number, format, Some(hit), cancel)
    }
}

#[derive(Clone)]
struct Hit {
    side: usize,
    bytes: Range<u64>,
    query: String,
    whole: bool,
}

#[derive(Clone)]
struct Sheet {
    page: u64,
    format: Format,
    sides: [Option<BytePage>; 2],
    hit: Option<Hit>,
}
impl Sheet {
    fn at(&self, index: usize) -> Option<&BytePage> {
        self.sides.get(index)?.as_ref()
    }
    fn count(&self, mode: View) -> usize {
        mode.indices()
            .iter()
            .filter_map(|&i| self.at(i))
            .map(BytePage::len)
            .max()
            .unwrap_or_default()
    }
    fn hit_row(&self) -> Option<usize> {
        let hit = self.hit.as_ref()?;
        let side = self.at(hit.side)?;
        side.locate(hit.bytes.start.max(side.start))
    }
}

pub(crate) struct Loaded {
    source: Arc<Sources>,
    sheet: Arc<Sheet>,
}

pub(crate) fn load(
    repo: &Repository,
    pair: PreviewPair,
    reason: Option<&'static str>,
    cancel: &CancelToken,
) -> revgrove_git::Result<Payload> {
    let mut sides = [None, None];
    let mut max = 0;
    let mut binary = false;
    let mut pointer = None;
    for (index, (out, file)) in sides.iter_mut().zip([pair.old, pair.new]).enumerate() {
        let Some(file) = file else {
            continue;
        };
        if let revgrove_git::PreviewContent::Lfs { oid, size } = file.content {
            pointer = Some((index, oid, size));
            continue;
        }
        let bom = match &file.content {
            revgrove_git::PreviewContent::Prefix(bytes)
            | revgrove_git::PreviewContent::Bytes(bytes) => Format::utf16_bom(bytes),
            _ => None,
        };
        let file = repo.paged_file(file, cancel)?;
        max = max.max(file.len());
        binary |= file.is_binary();
        *out = Some(Side {
            file,
            bom,
            gb: Mutex::default(),
        });
    }
    if sides.iter().all(Option::is_none) {
        return Err(invalid("没有可分页读取的普通文件"));
    }
    let read_only = reason.is_some() || pointer.is_some() || max > revgrove_git::PREVIEW_LIMIT;
    let signature = sides.iter().flatten().find_map(|s| s.bom).filter(|_| {
        sides
            .iter()
            .flatten()
            .all(|s| s.file.is_empty() || s.bom.is_some())
    });
    let source = Arc::new(Sources {
        sides,
        max,
        read_only,
        pointer,
        label: reason.unwrap_or(if signature.is_some() {
            "UTF-16 · BOM"
        } else {
            "二进制"
        }),
    });
    let format = if let Some(format) = signature {
        format
    } else if binary || reason.is_none() {
        Format::Hex
    } else {
        Format::Utf8
    };
    let sheet = Arc::new(source.pair(0, format, None, cancel)?);
    Ok(Payload::Paged(Loaded { source, sheet }))
}

#[derive(Clone, Copy, Eq, PartialEq, Debug)]
enum View {
    Both,
    Old,
    New,
}
impl View {
    fn indices(self) -> &'static [usize] {
        match self {
            Self::Both => &[0, 1],
            Self::Old => &[0],
            Self::New => &[1],
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Panel {
    Closed,
    Jump,
    Search,
}

enum Request {
    Page(u64, Format),
    Position(usize, u64),
    Search {
        side: usize,
        whole: bool,
        query: String,
        reverse: bool,
    },
}

fn position(input: &str, side: usize, format: Format) -> revgrove_git::Result<Request> {
    let value = input.trim();
    if let Some(page) = value.strip_prefix('#') {
        return page
            .trim()
            .parse::<u64>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .map(|n| Request::Page(n, format))
            .ok_or_else(|| invalid("页码从 #1 开始"));
    }
    let number = if let Some(hex) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16)
    } else {
        value.parse::<u64>()
    };
    number
        .map(|n| Request::Position(side, n))
        .map_err(|_| invalid("请输入十进制字节位置、0x 十六进制位置或 #页码"))
}

pub(crate) struct State {
    loaded: Loaded,
    view: View,
    side: usize,
    whole: bool,
    panel: Panel,
    input: Option<Entity<TextInput>>,
    input_text: SharedString,
    query: String,
    scroll: UniformListScrollHandle,
    columns: usize,
    pending: Option<Pending>,
    selection: Option<Mark>,
    checked: Option<String>,
    error: String,
}

#[derive(PartialEq, Eq)]
struct SideId {
    source: PreviewSource,
    path: PathBuf,
    oid: Option<String>,
    len: u64,
    bom: Option<Format>,
}
impl Sources {
    fn reader_ids(&self) -> [Option<SideId>; 2] {
        self.sides.each_ref().map(|side| {
            side.as_ref().map(|s| SideId {
                source: s.file.source().clone(),
                path: s.file.path().to_owned(),
                oid: s.file.oid().map(str::to_owned),
                len: s.file.len(),
                bom: s.bom,
            })
        })
    }
}

/// Keep only the visible 32 KiB pages and UI controls. All file handles,
/// windows and pending jobs must belong to the new, verified request.
pub(crate) struct Bookmark {
    ids: [Option<SideId>; 2],
    read_only: bool,
    sheet: Arc<Sheet>,
    view: View,
    side: usize,
    whole: bool,
    panel: Panel,
    input: Option<Entity<TextInput>>,
    input_text: SharedString,
    query: String,
    scroll: UniformListScrollHandle,
    columns: usize,
    selection: Option<Mark>,
}

impl State {
    pub(crate) fn bookmark(&self) -> Option<Bookmark> {
        if self.pending.is_some() || self.loaded.source.pointer.is_some() || !self.error.is_empty()
        {
            return None;
        }
        Some(Bookmark {
            ids: self.loaded.source.reader_ids(),
            read_only: self.read_only(),
            sheet: self.loaded.sheet.clone(),
            view: self.view,
            side: self.side,
            whole: self.whole,
            panel: self.panel,
            input: self.input.clone(),
            input_text: self.input_text.clone(),
            query: self.query.clone(),
            scroll: self.scroll.clone(),
            columns: self.columns,
            selection: self.selection.clone(),
        })
    }

    pub(crate) fn restore_verified(&mut self, b: Bookmark) -> bool {
        if self.read_only() != b.read_only
            || self.loaded.source.pointer.is_some()
            || self.loaded.source.reader_ids() != b.ids
            || b.sheet.page >= self.loaded.source.pages()
        {
            return false;
        }
        self.loaded.sheet = b.sheet;
        self.view = b.view;
        self.side = b.side;
        self.whole = b.whole;
        self.panel = b.panel;
        self.input = b.input;
        self.input_text = b.input_text;
        self.query = b.query;
        self.scroll = b.scroll;
        self.columns = b.columns;
        self.selection = b.selection;
        true
    }
}

impl State {
    pub(crate) fn new(loaded: Loaded) -> Self {
        let left = loaded.source.sides[0].is_some();
        let right = loaded.source.sides[1].is_some();
        let view = match (left, right) {
            (true, true) => View::Both,
            (true, false) => View::Old,
            _ => View::New,
        };
        let side = usize::from(right);
        Self {
            loaded,
            view,
            side,
            whole: true,
            panel: Panel::Closed,
            input: None,
            input_text: SharedString::default(),
            query: String::new(),
            scroll: UniformListScrollHandle::new(),
            columns: 0,
            pending: None,
            selection: None,
            checked: None,
            error: String::new(),
        }
    }
    pub(crate) fn read_only(&self) -> bool {
        self.loaded.source.read_only
    }

    pub(crate) fn handles_escape(&self, reader_focused: bool) -> bool {
        self.pending.is_some()
            || self.panel != Panel::Closed
            || (self.selection.is_some() && reader_focused)
    }
    pub(crate) fn layout(&mut self, reader: f32) {
        let sheet = &self.loaded.sheet;
        let width = columns(reader, self.view, sheet.format);
        if self.columns == width {
            return;
        }
        let next_page = self.columns == 0;
        let first = (-f32::from(self.scroll.0.borrow().base_handle.offset().y) / 21.) as usize;
        let top = self
            .view
            .indices()
            .iter()
            .find_map(|&i| Some((i, sheet.at(i)?.row_start(first)?)));
        // Render callbacks keep the previous sheet alive only until the next
        // frame. At most two 32 KiB byte pages need reflowing here.
        let sheet = Arc::make_mut(&mut self.loaded.sheet);
        for page in sheet.sides.iter_mut().flatten() {
            page.reflow(width);
        }
        self.columns = width;
        if next_page && let Some(target) = sheet.hit_row() {
            self.scroll.scroll_to_item(target, ScrollStrategy::Center);
        } else if let Some((side, offset)) = top
            && let Some(target) = sheet.at(side).and_then(|p| p.locate(offset))
        {
            self.scroll
                .scroll_to_item_strict(target, ScrollStrategy::Top);
        }
    }
    pub(crate) fn cancel(&mut self) {
        self.checked = None;
        if let Some(job) = self.pending.take() {
            job.token.cancel();
        }
    }
    /// A different term or target cannot reuse the old match as its cursor,
    /// even if the old search finishes before the next paint.
    fn invalidate_hit(&mut self) {
        self.cancel();
        self.selection = None;
        self.error.clear();
        if self.loaded.sheet.hit.is_some() {
            Arc::make_mut(&mut self.loaded.sheet).hit = None;
        }
    }
    fn input_changed(&mut self, text: &SharedString) -> bool {
        if self.input_text == *text {
            return false;
        }
        self.input_text = text.clone();
        self.invalidate_hit();
        true
    }
    fn target(&self) -> &'static str {
        if self.side == 0 { "旧版" } else { "新版" }
    }
    fn format_name(&self) -> &'static str {
        if self.loaded.sheet.format.is_utf16() && self.loaded.source.mixed_utf16() {
            return "UTF-16";
        }
        match self.loaded.sheet.format {
            Format::Utf8 => "UTF-8",
            Format::Utf16Le => "UTF-16LE",
            Format::Utf16Be => "UTF-16BE",
            Format::Gb18030 => "GB18030",
            Format::Hex => "十六进制",
        }
    }
    fn source_label(&self, index: usize) -> String {
        let Some(src) = self.loaded.source.sides[index].as_ref() else {
            return "无文件".into();
        };
        let source = match src.file.source() {
            PreviewSource::Tree(oid) => format!("提交 {}", short(oid)),
            PreviewSource::WorkingTree => "工作区".to_owned(),
            PreviewSource::Index => "暂存区".to_owned(),
        };
        let range = self
            .loaded
            .sheet
            .at(index)
            .map(BytePage::range)
            .unwrap_or_default();
        let at = if range.is_empty() {
            "此页无内容".into()
        } else {
            format!("{}–{}", range.start, range.end - 1)
        };
        let signature = match src.bom {
            Some(Format::Utf16Le) => " · LE BOM",
            Some(Format::Utf16Be) => " · BE BOM",
            _ => "",
        };
        format!("{source}{signature} · {at} / {} B", src.file.len())
    }
    fn summary(&self) -> String {
        if let Some(checked) = &self.checked {
            return checked.clone();
        }
        let sheet = &self.loaded.sheet;
        let scope = if self.whole { "整文件" } else { "当前页" };
        let prefix = if self.read_only() { "只读 · " } else { "" };
        let note = if let Some(mark) = &self.selection {
            format!("选区 {}", mark.label())
        } else if let Some(hit) = sheet
            .hit
            .as_ref()
            .filter(|h| self.view.indices().contains(&h.side))
        {
            let side = if hit.side == 0 { "旧版" } else { "新版" };
            let found = if hit.query.is_empty() {
                "定位"
            } else {
                "命中"
            };
            let scope = if hit.query.is_empty() {
                ""
            } else if hit.whole {
                "整文件 · "
            } else {
                "当前页 · "
            };
            let tail = match sheet.at(hit.side) {
                Some(page) if hit.bytes.start < page.start => " · 承接上一页",
                Some(page) if hit.bytes.end > page.range().end => " · 续至下一页",
                _ => "",
            };
            format!(
                "{scope}{side} {found} 0x{:X}–0x{:X}{tail}",
                hit.bytes.start,
                hit.bytes.end - 1
            )
        } else if self.panel == Panel::Search {
            format!("{} · {scope} · 精确字节搜索", self.target())
        } else if sheet.format == Format::Hex {
            "按字节偏移对照 · 单击选行，Shift 续选".to_owned()
        } else {
            if sheet.format.is_utf16() {
                "按原始字节对照 · UTF-16 按偶数字节查找 · 无效码元显示为 �".to_owned()
            } else {
                "↪ 表示续行 · 单击选行，Shift 续选".to_owned()
            }
        };
        format!("{prefix}{} · {note}", self.loaded.source.label)
    }
    pub(crate) fn trace(&self, start: Instant) {
        let sheet = &self.loaded.sheet;
        let status = self.loaded.source.sides[self.side]
            .as_ref()
            .map(|s| s.file.storage());
        trace(
            start,
            &format!(
                "byte-page page={} format={:?} offset={} readonly={} storage={status:?}",
                sheet.page + 1,
                sheet.format,
                sheet.hit.as_ref().map_or_else(
                    || sheet.at(self.side).map_or(0, |p| p.start),
                    |h| sheet
                        .at(h.side)
                        .map_or(h.bytes.start, |p| h.bytes.start.max(p.start))
                ),
                self.read_only()
            ),
        );
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn columns(reader: f32, view: View, format: Format) -> usize {
    // Reserve the scroll rail, offset gutter and ending label. Both panes
    // always use the same number of bytes or character cells per row.
    let pane = (reader - 16.) / view.indices().len() as f32;
    let (usable, cell, cap) = if format == Format::Hex {
        (pane - 100., 30., 32)
    } else {
        (pane - 122., 7.5, 200)
    };
    ((usable / cell) as usize).clamp(4, cap) / 4 * 4
}

impl Tab {
    /// No file operation can be approved from a projection still loading or
    /// from an oversized or truncated preview. Complete binary files may be
    /// staged as a whole, but their byte rows never represent patch hunks.
    pub(crate) fn preview_locked(&self) -> bool {
        self.comparing_file_revisions()
            || self.paged.as_ref().is_some_and(State::read_only)
            || self.media.as_ref().is_some_and(|m| m.read_only())
            || (self.file.is_some()
                && self.patch.is_none()
                && self.media.is_none()
                && self.paged.is_none())
    }
}

impl Shell {
    fn page_request(&mut self, request: Request, cx: &mut Context<Self>) {
        let tab = &mut self.tabs[self.active];
        let id = tab.id;
        let Some(view) = tab.paged.as_mut() else {
            return;
        };
        if let Some(field) = &view.input {
            view.input_changed(&field.read(cx).content);
        }
        let token = view.begin(&request);
        view.selection = None;
        let source = view.loaded.source.clone();
        let sheet = view.loaded.sheet.clone();
        let submitted = view
            .input
            .as_ref()
            .map(|field| (field.clone(), field.read(cx).content.clone()));
        let cancel = token.clone();
        let task = cx
            .background_executor()
            .spawn(async move { source.request(&sheet, request, &cancel) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            if token.is_cancelled() {
                return;
            }
            let _ = this.update(cx, |s, cx| {
                let Some(view) = s
                    .tabs
                    .iter_mut()
                    .find(|t| t.id == id)
                    .and_then(|t| t.paged.as_mut())
                else {
                    return;
                };
                if !view.finish(&token) {
                    return;
                }
                if let Some((input, text)) = &submitted
                    && (view.input.as_ref() != Some(input) || input.read(cx).content != *text)
                {
                    view.invalidate_hit();
                    cx.notify();
                    return;
                }
                match result {
                    Ok(next) => {
                        view.loaded.sheet = Arc::new(next);
                        view.scroll = UniformListScrollHandle::new();
                        view.columns = 0;
                        view.trace(s.startup);
                    }
                    Err(error) => {
                        view.invalidate_hit();
                        view.error = error.to_string();
                        trace(s.startup, "byte-page-error");
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn page_field(&mut self, jump: bool, w: &mut Window, cx: &mut Context<Self>) {
        self.page_panel(if jump { Panel::Jump } else { Panel::Search }, w, cx)
    }
    fn page_panel(&mut self, panel: Panel, w: &mut Window, cx: &mut Context<Self>) {
        let id = self.tabs[self.active].id;
        let Some(view) = self.tabs[self.active].paged.as_mut() else {
            return;
        };
        if view.panel == Panel::Search
            && let Some(input) = &view.input
        {
            view.query = input.read(cx).content.to_string();
        }
        view.cancel();
        if panel != Panel::Closed {
            view.selection = None;
        }
        if panel != Panel::Closed
            && view.loaded.sheet.hit.as_ref().is_some_and(|hit| {
                panel == Panel::Jump
                    || hit.query.is_empty()
                    || hit.side != view.side
                    || hit.query != view.query
                    || hit.whole != view.whole
            })
        {
            view.invalidate_hit();
        }
        view.panel = panel;
        view.input = None;
        view.error.clear();
        match panel {
            Panel::Closed => self.focus.focus(w, cx),
            Panel::Search | Panel::Jump => {
                let input = if panel == Panel::Jump {
                    TextInput::create("字节位置 0 / 0x10000 / 页码 #3", cx)
                } else {
                    TextInput::prefilled(
                        if view.loaded.sheet.format == Format::Hex {
                            "十六进制，例如 FF 00 A1"
                        } else {
                            "按当前编码搜索原始字节"
                        },
                        &view.query,
                        1,
                        cx,
                    )
                };
                input.focus_handle(cx).focus(w, cx);
                input.update(cx, |f, c| f.select_all(w, c));
                view.input_text = input.read(cx).content.clone();
                cx.observe(&input, move |s, field, cx| {
                    if let Some(view) = s
                        .tabs
                        .iter_mut()
                        .find(|t| t.id == id)
                        .and_then(|t| t.paged.as_mut())
                        && view.input.as_ref() == Some(&field)
                    {
                        let pending = view.pending.is_some();
                        if view.input_changed(&field.read(cx).content) {
                            if pending {
                                trace(s.startup, "byte-query-replaced");
                            }
                            cx.notify();
                        }
                    }
                })
                .detach();
                view.input = Some(input);
            }
        }
        cx.notify();
    }

    fn submit_page(&mut self, reverse: bool, cx: &mut Context<Self>) {
        let Some(view) = self.tabs[self.active].paged.as_mut() else {
            return;
        };
        let Some(input) = view.input.as_ref().map(|i| i.read(cx)) else {
            return;
        };
        if input.is_composing() {
            return;
        }
        let request = if view.panel == Panel::Jump {
            position(&input.content, view.side, view.loaded.sheet.format)
        } else {
            Ok(Request::Search {
                side: view.side,
                query: input.content.to_string(),
                whole: view.whole,
                reverse,
            })
        };
        match request {
            Ok(job) => self.page_request(job, cx),
            Err(error) => {
                view.invalidate_hit();
                view.error = error.to_string();
                cx.notify();
            }
        }
    }

    pub(crate) fn page_keys(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(tab) = self.tabs.get(self.active) else {
            return false;
        };
        if self.overview || tab.inspecting.is_some() {
            return false;
        }
        let Some(view) = &tab.paged else {
            return false;
        };
        let k = &event.keystroke;
        let editing = view
            .input
            .as_ref()
            .filter(|i| i.focus_handle(cx).is_focused(w));
        if editing.is_some_and(|i| i.read(cx).is_composing()) {
            return true;
        }
        match (k.modifiers.control, k.key.as_str()) {
            (true, "f") if k.modifiers.shift => self.page_panel(Panel::Search, w, cx),
            (true, "g") => self.page_panel(Panel::Jump, w, cx),
            (_, "f3") if view.panel != Panel::Search => self.page_panel(Panel::Search, w, cx),
            (_, "f3") | (_, "enter") if editing.is_some() || k.key == "f3" => {
                self.submit_page(k.modifiers.shift, cx)
            }
            (_, "escape") if view.pending.is_some() => {
                self.tabs[self.active].paged.as_mut().unwrap().cancel();
                cx.notify();
            }
            (_, "escape") if view.panel != Panel::Closed => self.page_panel(Panel::Closed, w, cx),
            (_, "escape") if view.selection.is_some() && self.focus.is_focused(w) => {
                self.tabs[self.active]
                    .paged
                    .as_mut()
                    .unwrap()
                    .invalidate_hit();
                cx.notify();
            }
            _ if editing.is_some() => {
                return crate::diff_view::reader_field_keeps_key(k.modifiers.control, &k.key);
            }
            (true, "c" | "insert") => {
                // Always consume this route. With no selectable bytes the
                // shell must not fall back to copying a history commit ID.
                if transfer::copy_key(event) && self.focus.is_focused(w) {
                    self.transfer_bytes(Purpose::Content, w, cx);
                }
            }
            (false, "pageup" | "pagedown") if !self.search.focus_handle(cx).is_focused(w) => {
                self.navigate_page(
                    if k.key == "pageup" {
                        Move::Previous
                    } else {
                        Move::Next
                    },
                    cx,
                );
            }
            _ => return false,
        }
        true
    }

    pub(crate) fn paged_view(&self, p: Colors, cx: &Context<Self>) -> Div {
        let tab = &self.tabs[self.active];
        let state = tab.paged.as_ref().expect("active byte reader");
        let owner = Owner::new(tab, state);
        let data = &state.loaded;
        let current = &data.sheet;
        let pages = data.source.pages();
        let number = current.page;
        let format = current.format;
        let compact = self.nav.panels.reader < 750.;
        let mut toolbar = bar(p).px_1().gap_1().text_size(px(12.));
        if let Some(field) = &state.input {
            toolbar = toolbar.child(
                crate::probe::instrument(div().id("byte-field"), &"byte-field".into())
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .child(input_field(field, p)),
            );
            if state.view == View::Both {
                toolbar = toolbar.child(
                    btn("byte-side", p, state.side == 0)
                        .px_1()
                        .child(state.target())
                        .tooltip(tip("切换定位和搜索的目标侧", p))
                        .on_click(owner.click(cx, |s, _, w, cx| {
                            if let Some(state) = &mut s.tabs[s.active].paged {
                                state.invalidate_hit();
                                state.side = 1 - state.side;
                                if let Some(input) = &state.input {
                                    input.focus_handle(cx).focus(w, cx);
                                }
                                cx.notify();
                            }
                        })),
                );
            }
            if state.panel == Panel::Search {
                toolbar = toolbar.child(
                    btn("byte-scope", p, state.whole)
                        .px_1()
                        .child(if state.whole {
                            "整文件"
                        } else {
                            "当前页"
                        })
                        .tooltip(tip("切换本页与完整原文件搜索", p))
                        .on_click(owner.click(cx, |s, _, w, cx| {
                            if let Some(state) = &mut s.tabs[s.active].paged {
                                state.invalidate_hit();
                                state.whole = !state.whole;
                                if let Some(input) = &state.input {
                                    input.focus_handle(cx).focus(w, cx);
                                }
                                cx.notify();
                            }
                        })),
                );
            }
            if state.pending.is_none() {
                if state.panel == Panel::Search {
                    toolbar = toolbar.child(
                        btn("byte-prev-hit", p, false)
                            .px_1()
                            .child("↑")
                            .tooltip(tip("上一个匹配   Shift+F3", p))
                            .on_click(owner.click(cx, |s, _, _, cx| s.submit_page(true, cx))),
                    );
                }
                toolbar = toolbar.child(
                    btn("byte-submit", p, true)
                        .px_1()
                        .child(if state.panel == Panel::Search {
                            "下一个"
                        } else {
                            "跳转"
                        })
                        .on_click(owner.click(cx, |s, _, _, cx| s.submit_page(false, cx))),
                );
            }
            toolbar = toolbar.child(
                btn("byte-close", p, false)
                    .child(glyph(Glyph::Close))
                    .on_click(owner.click(cx, |s, _, w, cx| {
                        if let Some(state) = &mut s.tabs[s.active].paged {
                            state.cancel();
                        }
                        s.page_panel(Panel::Closed, w, cx);
                    })),
            );
        } else {
            for (mode, label) in [
                (View::Both, "并排"),
                (View::Old, "旧版"),
                (View::New, "新版"),
            ] {
                if mode
                    .indices()
                    .iter()
                    .all(|&i| data.source.sides[i].is_some())
                {
                    toolbar = toolbar.child(
                        btn(label, p, state.view == mode)
                            .px_1()
                            .child(label)
                            .on_click(owner.click(cx, move |s, _, _, cx| {
                                let Some(state) = &mut s.tabs[s.active].paged else {
                                    return;
                                };
                                state.view = mode;
                                if mode != View::Both {
                                    if state.side != usize::from(mode == View::New) {
                                        state.invalidate_hit();
                                    }
                                    state.side = usize::from(mode == View::New);
                                }
                                trace(s.startup, &format!("media-view {mode:?}"));
                                cx.notify();
                            })),
                    );
                }
            }
            toolbar = toolbar.child(div().flex_1());
            if pages > 1 {
                for (id, label, action, help) in [
                    ("byte-first", "⇤", Move::First, "首页"),
                    ("byte-prev", "←", Move::Previous, "上一页  PageUp"),
                    ("byte-next", "→", Move::Next, "下一页  PageDown"),
                    ("byte-last", "⇥", Move::Last, "末页"),
                ] {
                    if compact && matches!(id, "byte-first" | "byte-last") {
                        continue;
                    }
                    toolbar = toolbar.child(
                        btn(id, p, false)
                            .px_1()
                            .child(label)
                            .tooltip(tip(help, p))
                            .on_click(
                                owner.click(cx, move |s, _, _, cx| s.navigate_page(action, cx)),
                            ),
                    );
                }
            }
            // All page and encoding actions share a right-aligned row. Reserve
            // the same hit areas across repaints, including 9 -> 10 and
            // UTF-16 -> BE. Repeated clicks must not land in an adjacent gap.
            let digits = pages.max(1).ilog10() + 1;
            let order_width = px(56.);
            let per_side = format.is_utf16() && data.source.mixed_utf16();
            toolbar = toolbar
                .child(
                    btn("byte-jump", p, false)
                        .w(px(17. + 15. * digits as f32))
                        .justify_center()
                        .when(state.pending.is_none(), |d| {
                            crate::probe::instrument(d, &("byte-page", number as usize + 1).into())
                        })
                        .px_1()
                        .child(format!("{}/{}", number + 1, pages))
                        .tooltip(tip("跳转到字节位置或 #页码   Ctrl+G", p))
                        .on_click(owner.click(cx, |s, _, w, cx| s.page_panel(Panel::Jump, w, cx))),
                )
                .child(
                    btn("byte-mode", p, format != Format::Utf8)
                        .w(px(80.))
                        .justify_center()
                        .when(state.pending.is_none(), |d| {
                            crate::probe::instrument(d, &navigation::mode_id(format).into())
                        })
                        .px_1()
                        .child(state.format_name())
                        .tooltip(tip("切换十六进制、UTF-8 和 GB18030", p))
                        .on_click(owner.click(cx, |s, _, _, cx| s.navigate_page(Move::Cycle, cx))),
                )
                .when(per_side, |d| {
                    d.child(
                        row()
                            .flex_shrink_0()
                            .w(order_width)
                            .justify_center()
                            .text_color(rgb(p.dim))
                            .child("按 BOM"),
                    )
                })
                .when(!per_side, |d| {
                    d.child(
                        btn("byte-utf16", p, false)
                            .w(order_width)
                            .justify_center()
                            .px_1()
                            .child(if !format.is_utf16() {
                                "UTF-16"
                            } else if format == Format::Utf16Le {
                                "BE"
                            } else {
                                "LE"
                            })
                            .tooltip(tip(
                                "切换 UTF-16 小端和大端。两侧 BOM 相反时，分别使用各自的字节序。",
                                p,
                            ))
                            .on_click(
                                owner.click(cx, |s, _, _, cx| s.navigate_page(Move::Utf16, cx)),
                            ),
                    )
                })
                .child(
                    btn("byte-search", p, false)
                        .px_1()
                        .child(glyph(Glyph::Search))
                        .when(!compact, |d| d.child("搜索"))
                        .tooltip(tip("搜索当前页或完整文件   Ctrl+Shift+F", p))
                        .on_click(
                            owner.click(cx, |s, _, w, cx| s.page_panel(Panel::Search, w, cx)),
                        ),
                );
        }

        let mut labels = row()
            .w_full()
            .h(px(30.))
            .flex_shrink_0()
            .text_size(px(11.))
            .bg(rgb(p.panel));
        for &which in state.view.indices() {
            let Some(side) = data.source.sides[which].as_ref() else {
                continue;
            };
            let label = state.source_label(which);
            let storage = match side.file.storage() {
                PreviewStorage::Memory => "驻留原始字节",
                PreviewStorage::Prefix => "尚未展开 Git 对象",
                PreviewStorage::WorkingTree => "只读文件句柄",
                PreviewStorage::TemporaryWindow => "私有临时窗口，关闭时释放",
                PreviewStorage::MemoryWindow => "内存窗口",
            };
            let title = format!("{}\n{label}\n{storage}", side.file.path().display());
            let mut header = row()
                .id(("byte-header", which))
                .min_w_0()
                .flex_1()
                .gap_1()
                .px_2()
                .tooltip(tip(title, p))
                .child(badge(p, if which == 0 { "旧" } else { "新" }))
                .child(cut().flex_1().child(label));
            if let Some(oid) = side.file.oid().map(str::to_owned) {
                header = header.child(
                    btn(("byte-oid", which), p, false)
                        .px_1()
                        .child(short(&oid).to_owned())
                        .tooltip(tip(format!("复制 Git OID\n{oid}"), p))
                        .on_click(owner.click(cx, move |s, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(oid.clone()));
                            s.notice = "已复制 Git 对象 ID".into();
                            cx.notify();
                        })),
                );
            }
            labels = labels.child(header);
        }
        let mut view = col()
            .flex_1()
            .overflow_hidden()
            .child(toolbar)
            .child(labels);
        if let Some((side, oid, size)) = &data.source.pointer {
            let title = if *side == 0 { "旧版" } else { "新版" };
            let oid = oid.clone();
            view = view.child(
                bar(p)
                    .h(px(27.))
                    .text_size(px(11.))
                    .child(
                        cut()
                            .flex_1()
                            .child(format!("{title}为 Git LFS 指针 · {size} B · 未下载内容")),
                    )
                    .child(
                        btn("byte-lfs", p, false)
                            .child(short(&oid).to_owned())
                            .tooltip(tip(format!("复制 LFS 对象 ID\n{oid}"), p))
                            .on_click(owner.click(cx, move |_, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(oid.clone()));
                            })),
                    ),
            );
        }
        let count = current.count(state.view);
        if count == 0 {
            view = view.child(
                div()
                    .flex_1()
                    .p_4()
                    .text_color(rgb(p.dim))
                    .child("这一侧在当前页没有内容"),
            );
        } else {
            let selected = state.view;
            let sheet = current.clone();
            let selection = state.selection.clone();
            let row_owner = owner.clone();
            let list = uniform_list(
                ("byte-rows", tab.id as usize),
                count,
                cx.processor(move |_, range: Range<usize>, _, cx| {
                    crate::viewer::scroll_trace("byte", &range);
                    range
                        .map(|i| {
                            let mut body = row()
                                .w_full()
                                .h(px(21.))
                                .font_family("Consolas")
                                .text_size(px(12.));
                            for &which in selected.indices() {
                                let cell = byte_cell(
                                    &sheet,
                                    which,
                                    i,
                                    selected == View::Both,
                                    selection.as_ref(),
                                    p,
                                );
                                if sheet.at(which).is_none_or(|page| i >= page.len()) {
                                    body = body.child(cell);
                                    continue;
                                }
                                let painted = Arc::downgrade(&sheet);
                                let id = (
                                    if which == 0 {
                                        "byte-row-old"
                                    } else {
                                        "byte-row-new"
                                    },
                                    i,
                                );
                                body = body.child(
                                    crate::probe::instrument(cell.id(id), &id.into())
                                        .cursor_pointer()
                                        .on_click(row_owner.click(cx, move |s, e, w, cx| {
                                            if let Some(view) = &mut s.tabs[s.active].paged
                                                && view.view == selected
                                                && std::ptr::eq(
                                                    painted.as_ptr(),
                                                    view.loaded.sheet.as_ref(),
                                                )
                                                && view.pick_row(which, i, e.modifiers().shift)
                                            {
                                                s.focus.focus(w, cx);
                                                cx.notify();
                                            }
                                        })),
                                );
                            }
                            body
                        })
                        .collect()
                }),
            );
            view = view.child(scroll_list("rail-bytes", list, &state.scroll, p, cx));
        }
        let mut footer = bar(p).h(px(29.)).text_size(px(11.)).text_color(rgb(p.dim));
        let mark = if state.pending.is_none() {
            state.mark()
        } else {
            None
        };
        if tab.full_context() && !tab.reading_revision_file() {
            footer = footer.child(
                btn("byte-full-exit", p, true)
                    .child("返回差异")
                    .tooltip(tip("退出全文分页并恢复先前的上下文", p))
                    .on_click(owner.click(cx, |s, _, _, cx| s.toggle_full_context(cx))),
            );
        }
        if state.pending.is_some() {
            footer = footer
                .child(cut().flex_1().child("正在读取原始字节或建立分页缓存…"))
                .child(
                    btn("byte-cancel", p, false)
                        .child("取消")
                        .on_click(owner.click(cx, |s, _, _, cx| {
                            if let Some(d) = &mut s.tabs[s.active].paged {
                                d.cancel();
                                cx.notify();
                            }
                        })),
                );
        } else if !state.error.is_empty() {
            footer = footer.child(
                cut()
                    .flex_1()
                    .text_color(rgb(p.red))
                    .child(state.error.clone()),
            );
        } else {
            let id = if state.selection.is_some() {
                "byte-selection"
            } else if current.hit.is_some() {
                "byte-hit"
            } else {
                "byte-summary"
            };
            let summary = state.summary();
            let mut label = crate::probe::instrument(cut().id(id), &id.into());
            // Report only geometry and the public byte coordinates of the
            // selection actually painted. No path, query or source content.
            if let Some(mark) = &mark {
                for field in [
                    ("byte-target", mark.side),
                    ("byte-from", mark.bytes.start as usize),
                    ("byte-length", (mark.bytes.end - mark.bytes.start) as usize),
                ] {
                    label = crate::probe::instrument(label, &field.into());
                }
                if state.checked.is_some() {
                    label = crate::probe::instrument(label, &"byte-verified".into());
                }
            }
            footer = footer.child(
                label
                    .flex_1()
                    .tooltip(tip(summary.clone(), p))
                    .child(summary),
            );
            if state.selection.is_none() && current.hit.is_none() && !compact {
                footer = footer.child("偏移从 0 开始 · 32 KiB/页");
            }
        }
        if let Some(mark) = mark {
            footer = state.transfer_buttons(footer, &owner, mark, p, cx);
        }
        view.child(footer)
    }
}

fn byte_cell(
    sheet: &Sheet,
    side: usize,
    row_index: usize,
    compare: bool,
    selection: Option<&Mark>,
    p: Colors,
) -> Div {
    let base = row()
        .flex_1()
        .h_full()
        .min_w_0()
        .overflow_hidden()
        .border_r_1()
        .border_color(rgb(p.line));
    let Some(page) = sheet.at(side) else {
        return base;
    };
    let hit = selection
        .filter(|s| s.side == side)
        .map(|s| &s.bytes)
        .or_else(|| {
            sheet
                .hit
                .as_ref()
                .filter(|h| h.side == side)
                .map(|h| &h.bytes)
        });
    let Some(row) = page.row(row_index, hit) else {
        return base.bg(rgb(p.panel));
    };
    let opposite = sheet.at(1 - side).and_then(|other| other.raw(row_index));
    let bytes = page.raw(row_index).unwrap_or_default();
    let changed = compare && Some(bytes) != opposite;
    let accent = if side == 0 { p.red } else { p.green };
    let bg = if !changed {
        p.bg
    } else if side == 0 {
        p.del
    } else {
        p.add
    };
    let selected = HighlightStyle {
        background_color: Some(rgb(0xffc265).into()),
        color: Some(rgb(0x2e260f).into()),
        ..Default::default()
    };
    let mut styles = Vec::new();
    if sheet.format == Format::Hex {
        for pass in 0..2 {
            for (i, &b) in bytes.iter().enumerate() {
                let marked = hit.is_some_and(|h| h.contains(&(row.range.start + i as u64)));
                let different =
                    compare && opposite.and_then(|other| other.get(i)).copied() != Some(b);
                if !marked && !different {
                    continue;
                }
                let style = if marked {
                    selected
                } else {
                    HighlightStyle {
                        color: Some(rgb(accent).into()),
                        font_weight: Some(FontWeight::BOLD),
                        ..Default::default()
                    }
                };
                let range = if pass == 0 {
                    i * 3..i * 3 + 2
                } else {
                    let pos = bytes.len() * 3 + 1 + i;
                    pos..pos + 1
                };
                styles.push((range, style));
            }
        }
    } else {
        styles.extend(row.highlights.into_iter().map(|range| (range, selected)));
    }
    let active = hit.is_some_and(|h| h.start < row.range.end && h.end > row.range.start);
    base.bg(rgb(bg))
        .child(
            div()
                .w(px(87.))
                .pl_2()
                .flex_shrink_0()
                .text_color(rgb(if active { p.accent } else { p.dim }))
                .child(format!("{:08X}", row.range.start)),
        )
        .child(
            div()
                .min_w_0()
                .flex_1()
                .whitespace_nowrap()
                .child(StyledText::new(row.text).with_highlights(styles)),
        )
        .when(!row.ending.is_empty(), |d| {
            d.child(
                div()
                    .text_color(rgb(p.dim))
                    .pr_1()
                    .text_size(px(10.))
                    .child(row.ending),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::{
        Arc, BytePage, Format, Hit, Loaded, PAGE_BYTES, Request, Sheet, Sources, State, Tab, View,
        columns, position,
    };

    impl Loaded {
        pub(crate) fn revision_test_page() -> Self {
            Self {
                source: Arc::new(Sources {
                    sides: [None, None],
                    max: 0,
                    label: "fixture",
                    read_only: true,
                    pointer: None,
                }),
                sheet: Arc::new(Sheet {
                    page: 0,
                    format: Format::Hex,
                    sides: [None, None],
                    hit: None,
                }),
            }
        }
    }

    #[test]
    fn revision_pager_owns_escape_until_its_work_and_fields_are_closed() {
        let mut page = State::new(Loaded::revision_test_page());
        assert!(!page.handles_escape(true));
        let token = page.begin(&Request::Page(0, Format::Hex));
        assert!(page.handles_escape(false));
        page.cancel();
        assert!(token.is_cancelled());
        page.panel = super::Panel::Search;
        assert!(page.handles_escape(false));
        page.panel = super::Panel::Closed;
        assert!(!page.handles_escape(false));
    }

    #[test]
    fn split_and_single_pane_wrap_at_safe_widths() {
        for width in [492., 740., 1024., 1280., 1800.] {
            for format in [Format::Utf8, Format::Gb18030, Format::Hex] {
                let paired = columns(width, View::Both, format);
                let full = columns(width, View::New, format);
                assert!(paired <= full && paired >= 4);
                let need = if format == Format::Hex {
                    100. + paired as f32 * 30.
                } else {
                    122. + paired as f32 * 7.5
                };
                assert!(need <= (width - 16.) / 2.);
            }
        }
    }

    #[test]
    fn matching_bytes_across_the_seam_remain_marked_on_the_following_page() {
        let page = BytePage::new(Format::Hex, PAGE_BYTES, vec![0x55; 8], false, 4).unwrap();
        let sheet = Sheet {
            page: 1,
            format: Format::Hex,
            sides: [None, Some(page)],
            hit: Some(Hit {
                side: 1,
                bytes: PAGE_BYTES - 1..PAGE_BYTES + 2,
                query: "55 55 55".to_owned(),
                whole: true,
            }),
        };
        assert_eq!(sheet.hit_row(), Some(0));
        let row = sheet
            .at(1)
            .unwrap()
            .row(0, Some(&sheet.hit.as_ref().unwrap().bytes))
            .unwrap();
        assert_eq!(&row.text[row.highlights[0].clone()], "55 55");
    }

    #[test]
    fn changed_input_cancels_late_results_and_invalidates_only_the_current_sheet() {
        let source = Arc::new(Sources {
            sides: [None, None],
            max: 0,
            label: "fixture",
            read_only: true,
            pointer: None,
        });
        let sheet = Arc::new(Sheet {
            page: 2,
            format: Format::Hex,
            sides: [None, None],
            hit: Some(Hit {
                side: 1,
                bytes: 65536..65538,
                query: "AB CD".into(),
                whole: true,
            }),
        });
        let mut state = State::new(Loaded {
            source,
            sheet: sheet.clone(),
        });
        state.input_text = "AB CD".into();
        let token = state.begin(&Request::Page(0, Format::Hex));
        state.error = "old".into();
        assert!(!state.input_changed(&"AB CD".into()));
        assert!(!token.is_cancelled());
        assert!(state.input_changed(&"AB CE".into()));
        assert!(token.is_cancelled());
        assert!(
            state.pending.is_none() && state.loaded.sheet.hit.is_none() && state.error.is_empty()
        );
        assert_eq!(state.loaded.sheet.page, 2);
        assert!(sheet.hit.is_some());
    }

    #[test]
    fn switching_files_cancels_read_and_releases_all_page_sources() {
        for read_only in [true, false] {
            let mut tab = Tab {
                file: Some(0),
                ..Default::default()
            };
            assert!(tab.preview_locked());
            let source = Arc::new(Sources {
                sides: [None, None],
                max: 0,
                label: "fixture",
                read_only,
                pointer: None,
            });
            let weak = Arc::downgrade(&source);
            let sheet = Arc::new(Sheet {
                page: 0,
                format: Format::Hex,
                sides: [None, None],
                hit: None,
            });
            let mut state = State::new(Loaded { source, sheet });
            let token = state.begin(&Request::Page(0, Format::Hex));
            tab.paged = Some(state);
            assert_eq!(tab.preview_locked(), read_only);
            tab.clear_patch();
            assert!(token.is_cancelled());
            assert!(weak.upgrade().is_none());
            assert!(tab.paged.is_none());
        }
    }
    #[test]
    fn offsets_are_zero_based_but_display_page_numbers_start_at_one() {
        assert!(matches!(
            position("#3", 1, Format::Utf8).unwrap(),
            Request::Page(2, Format::Utf8)
        ));
        assert!(matches!(
            position("0x8000", 0, Format::Hex).unwrap(),
            Request::Position(0, 32768)
        ));
        assert!(matches!(
            position("0", 1, Format::Hex).unwrap(),
            Request::Position(1, 0)
        ));
        for wrong in ["#0", "-1", "0xz", "18446744073709551616"] {
            assert!(position(wrong, 1, Format::Hex).is_err());
        }
    }
}
