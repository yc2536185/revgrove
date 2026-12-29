//! Per-tab Diff reading state. Worker results may be applied only to the
//! exact document and request that launched them. All interactions keep
//! unified patch indexes, independent of the current projection.

use super::*;
use revgrove_diff::{
    ChangeMap, ContextFolds, ContextIndex, DiffEncoding, Language, MapKind, SearchIndex,
    SearchMatch, SearchOptions, Side, SyntaxIndex, TextMetrics, TextPoint, TextSelection, ViewRows,
};
use std::sync::atomic::{AtomicBool, Ordering};
use ui::*;

#[path = "diff_cell.rs"]
mod cell;

const MAP_WIDTH: f32 = 18.;
const GUTTER: f32 = 54.;

mod blocks;
mod context;
pub(crate) use context::ContextAction;
mod divider;
mod edge;
mod find;
mod jump;
mod menu;
mod overview;
mod profile;
mod reload;
mod selection;
pub(crate) use menu::ReaderMenu;
use selection::Drag;
mod slider;
mod style;
pub(crate) use style::ReadingStyle;

// Only these shell shortcuts pass through a focused reader field after
// composition and the field's own commands have been handled.
pub(crate) fn reader_field_keeps_key(ctrl: bool, key: &str) -> bool {
    !(key == "f5" || (ctrl && matches!(key, "f" | "o" | "w" | "tab")))
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Panel {
    #[default]
    Closed,
    Find,
    Jump,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenPanel {
    Find,
    SelectionOnly,
    ResumeFind,
    Jump,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Plan {
    language: Language,
    show_header: bool,
    encoding: DiffEncoding,
    unified: bool,
    wrap: Option<usize>,
    query: String,
    options: SearchOptions,
    filter: bool,
    tab_width: u8,
    minimap: bool,
    folded: Vec<usize>,
}

struct PreparedView {
    plan: Plan,
    metrics: Arc<TextMetrics>,
    syntax: Arc<SyntaxIndex>,
    results: Option<Arc<SearchIndex>>,
    rows: Arc<ViewRows>,
    reveal: bool,
    contexts: Arc<ContextIndex>,
    folds: ContextFolds,
    overview: Option<Arc<ChangeMap>>,
}

impl PreparedView {
    fn build(
        doc: &DiffDocument,
        plan: Plan,
        old: Option<Arc<Self>>,
        cancelled: impl Fn() -> bool,
    ) -> Option<Self> {
        let old = old
            .as_ref()
            .filter(|prev| prev.plan.encoding == plan.encoding);
        let contexts = if let Some(prev) = old {
            prev.contexts.clone()
        } else {
            Arc::new(ContextIndex::build(doc, &cancelled)?)
        };
        let metrics = if let Some(prev) = old.filter(|p| p.plan.tab_width == plan.tab_width) {
            prev.metrics.clone()
        } else {
            Arc::new(TextMetrics::with_tabs(
                doc,
                plan.encoding,
                usize::from(plan.tab_width),
                &cancelled,
            )?)
        };
        let syntax = if let Some(prev) = old.filter(|prev| prev.plan.language == plan.language) {
            prev.syntax.clone()
        } else {
            Arc::new(SyntaxIndex::build(
                doc,
                plan.encoding,
                plan.language,
                &cancelled,
            )?)
        };
        let results = if plan.query.is_empty() {
            None
        } else if let Some(prev) =
            old.filter(|prev| prev.plan.query == plan.query && prev.plan.options == plan.options)
        {
            prev.results.clone()
        } else {
            Some(Arc::new(SearchIndex::build_measured(
                doc,
                &metrics,
                &plan.query,
                plan.options,
                &cancelled,
            )?))
        };
        let filter = if plan.filter {
            results.as_deref()
        } else {
            None
        };
        let reveal = plan.show_header
            || results.as_ref().is_some_and(|hits| {
                doc.hunks()
                    .first()
                    .is_some_and(|h| (0..h.header.min(8)).any(|id| hits.contains_line(id)))
            });
        let folds = contexts.select(&plan.folded);
        let rows = if let Some(prev) = old.filter(|v| {
            v.reveal == reveal
                && v.plan.unified == plan.unified
                && v.plan.wrap == plan.wrap
                && v.plan.tab_width == plan.tab_width
                && v.plan.folded == plan.folded
                && !v.plan.filter
                && !plan.filter
        }) {
            prev.rows.clone()
        } else {
            let rows = ViewRows::project(
                doc,
                &metrics,
                plan.unified,
                plan.wrap,
                filter,
                &folds,
                &cancelled,
            )?;
            Arc::new(if reveal {
                rows
            } else {
                rows.fold_preamble(doc)
            })
        };
        let overview = if plan.minimap {
            Some(Arc::new(ChangeMap::build(
                doc,
                &rows,
                results.as_deref(),
                &cancelled,
            )?))
        } else {
            None
        };
        Some(Self {
            plan,
            metrics,
            syntax,
            results,
            rows,
            reveal,
            contexts,
            folds,
            overview,
        })
    }
}

#[derive(Default)]
pub(crate) struct DiffState {
    ready: Option<Arc<PreparedView>>,
    requested: Option<Plan>,
    pending: Option<Arc<AtomicBool>>,
    match_steps: Option<find::Deferred>,
    reload: Option<Box<reload::Reading>>,
    panel: Panel,
    find_input: Option<(worker::Key, Entity<TextInput>)>,
    jump_input: Option<Entity<TextInput>>,
    jump: Option<Box<jump::Session>>,
    flash: Option<jump::Flash>,
    query: String,
    options: SearchOptions,
    filter: bool,
    wrap: bool,
    plain: bool,
    show_header: bool,
    options_open: bool,
    style: ReadingStyle,
    measured_size: u8,
    advance: f32,
    folded: Vec<usize>,
    map_drag: bool,
    row_side: Option<Side>,
    row_ambiguous: bool,
    columns: usize,
    profile_owner: Option<String>,
    before_full: Option<usize>,
    context: Option<context::Adjustment>,
    width: f32,
    divider: divider::Divider,
    hit: Option<SearchMatch>,
    cursor: Option<TextPoint>,
    selection: Option<TextSelection>,
    selection_column: Option<usize>,
    selection_invalidated: bool,
    dragging: Option<Drag>,
    edge: Option<edge::Track>,
    slider: Option<Box<slider::Press>>,
}

impl DiffState {
    pub(crate) fn has_field(&self) -> bool {
        self.panel != Panel::Closed
    }

    pub(crate) fn close_revision_fields(&mut self) {
        self.retire_jump();
        self.panel = Panel::Closed;
        self.find_input = None;
        self.jump_input = None;
        self.query.clear();
    }

    pub fn use_defaults(&mut self, choices: &crate::preferences::Choices) {
        self.wrap = choices.wrap;
        self.plain = choices.plain;
        self.show_header = choices.header;
        self.style = choices.reading.normalized();
        self.switch_layout();
    }
    pub(crate) fn inspect_position(&mut self, index: usize) {
        self.panel = Panel::Closed;
        self.cursor = Some(TextPoint { index, byte: 0 });
    }

    fn cancel(&mut self) {
        if let Some(token) = self.pending.take() {
            token.store(true, Ordering::Relaxed);
        }
    }
    pub fn unload(&mut self, jobs: &Jobs) {
        self.retire_jump();
        self.cancel();
        self.match_steps = None;
        self.context = None;
        self.reload = None;
        self.edge = None;
        self.divider.cancel();
        self.slider = None;
        self.dragging = None;
        if let Some(prepared) = self.ready.take() {
            jobs.retire(prepared)
        }
    }
    /// Keep user preferences but drop locations and any result for the old file.
    pub(crate) fn reset(&mut self) {
        self.retire_jump();
        self.cancel();
        self.context = None;
        self.reload = None;
        self.ready = None;
        self.requested = None;
        self.folded.clear();
        self.clear_points();
    }
    pub(crate) fn switch_layout(&mut self) {
        // A split-side drag has no unique equivalent on the unified side.
        // Preserve the find cursor and line-based navigation independently.
        self.selection = None;
        self.selection_column = None;
        self.dragging = None;
        self.edge = None;
        self.slider = None;
        self.map_drag = false;
        self.divider.cancel();
    }
    fn clear_points(&mut self) {
        self.match_steps = None;
        self.switch_layout();
        self.selection_invalidated = false;
        self.cursor = None;
        self.hit = None;
        self.row_side = None;
        self.row_ambiguous = false;
    }
    fn input(&self) -> Option<&Entity<TextInput>> {
        match self.panel {
            Panel::Find => self.find_input.as_ref().map(|(_, input)| input),
            Panel::Jump => self.jump_input.as_ref(),
            Panel::Closed => None,
        }
    }
    fn filtered(&self) -> bool {
        (self.showing_find() && self.filter && !self.query.is_empty())
            || !self.folded.is_empty()
            || self
                .ready
                .as_ref()
                .is_some_and(|v| v.rows.is_filtered() || v.rows.has_folds())
    }
    fn row_height(&self) -> f32 {
        (f32::from(self.style.font_size) * 1.35 + 4.)
            .round()
            .max(20.)
    }
    fn cell_width(&self) -> f32 {
        if self.measured_size > 0 && self.advance > 0. {
            // Scale the last measured glyph during a zoom change. The next
            // prepaint measures the font again at its new logical size.
            self.advance * f32::from(self.style.font_size) / f32::from(self.measured_size)
        } else {
            7.4 * f32::from(self.style.font_size) / 13.
        }
    }
    fn count(&self) -> usize {
        self.ready
            .as_ref()
            .and_then(|v| v.results.as_ref())
            .map_or(0, |r| r.len())
    }
    fn max_offset(&self) -> f32 {
        self.horizontal_span().0
    }
}

impl Drop for DiffState {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Tab {
    /// A drag or a filtered projection must never silently turn into a
    /// staging range containing hidden, unselected edits.
    pub fn selection(&self) -> Option<(usize, usize)> {
        if self.comparing_file_revisions()
            || self.options != revgrove_git::DiffOptions::default()
            || self.changing_context()
            || self.diff.pending.is_some()
            || self
                .patch
                .as_ref()
                .is_some_and(|p| p.is_display_only() || p.is_binary() || !p.issues().is_empty())
            || self.diff.dragging.is_some()
            || self.diff.filtered()
            || self.diff.row_ambiguous
        {
            return None;
        }
        self.reading_rows()
    }

    /// Project the checked row selection into independent line and whole-hunk
    /// actions. A click on @@ names the hunk, never a line modification.
    pub(crate) fn partial_choices(&self) -> revgrove_diff::PatchChoices {
        if self.show_local
            && (self.status_pending || self.loading || self.stale || self.dirty.is_some())
        {
            return Default::default();
        }
        let (Some(doc), Some((a, b))) = (&self.patch, self.selection()) else {
            return Default::default();
        };
        if self.inspecting.is_some()
            || self
                .file
                .and_then(|i| self.files.get(i))
                .is_none_or(|f| f.is_untracked() || f.is_conflicted())
        {
            return Default::default();
        }
        revgrove_diff::PatchBuilder::new(doc).choices(a, b)
    }

    fn reading_rows(&self) -> Option<(usize, usize)> {
        let (a, b) = (self.anchor?, self.line?);
        if self.diff.selection.is_some_and(|s| s.anchor != s.head)
            || (self.diff.filtered() && a != b)
        {
            return None;
        }
        Some((a.min(b), a.max(b)))
    }

    fn clear_reading_selection(&mut self) {
        self.line = None;
        self.anchor = None;
        self.diff.clear_points();
    }

    pub(crate) fn cycle_diff_encoding(&mut self) {
        // Resetting the decoder also drops the pane and its ambiguity flag.
        // A surviving Shift range could then include changes on the other side.
        let blocked = self.diff.selection_invalidated
            || self.line.is_some()
            || self.anchor.is_some()
            || self.diff.selection.is_some()
            || self.diff.hit.is_some();
        self.line = None;
        self.anchor = None;
        self.diff.reset();
        // Repeated encoding changes must not let Ctrl+C copy a history ID.
        self.diff.selection_invalidated = blocked;
        self.offset = 0.;
        self.encoding = match self.encoding {
            DiffEncoding::Utf8 => DiffEncoding::Gb18030,
            DiffEncoding::Gb18030 => DiffEncoding::Utf8Bom,
            DiffEncoding::Utf8Bom => DiffEncoding::Utf8,
        };
    }

    fn row_in_pane(&self, index: usize) -> bool {
        match self.diff.row_side {
            Some(side @ (Side::Left | Side::Right)) => self.patch.as_ref().is_some_and(|doc| {
                doc.split_index(index)
                    .and_then(|r| doc.split_indices(r))
                    .is_some_and(|ids| ids[usize::from(side == Side::Right)] == Some(index))
            }),
            _ => true,
        }
    }

    fn set_row_selection(&mut self, index: usize, side: Side, extend: bool) {
        if !extend
            || self.anchor.is_none()
            || self.diff.filtered()
            || self.diff.row_side != Some(side)
        {
            self.anchor = Some(index);
        }
        self.line = Some(index);
        self.diff.row_side = Some(side);
        let anchor = self.anchor.unwrap_or(index);
        // Shift-selection in a split pane may skip rows in the other pane.
        // Only a contiguous set of real patch rows is eligible for a write.
        self.diff.row_ambiguous = side != Side::Unified
            && anchor != index
            && (index.min(anchor)..=index.max(anchor)).any(|i| !self.row_in_pane(i));
    }

    fn reading_metrics(&self) -> Option<&TextMetrics> {
        self.diff
            .ready
            .as_ref()
            .filter(|v| v.plan.encoding == self.encoding)
            .map(|v| v.metrics.as_ref())
    }

    fn reading_line(&self, index: usize) -> Option<revgrove_diff::DiffLine<'_>> {
        let doc = self.patch.as_ref()?;
        match self.reading_metrics() {
            Some(metrics) => metrics.line(doc, index),
            None => doc.line_encoded(index, self.encoding),
        }
    }

    fn clipboard_text(&self) -> Option<String> {
        if self.diff.selection_invalidated
            && (self.patch.is_some() || self.changing_context())
            && self.inspecting.is_none()
        {
            return None;
        }
        let visible = |index| {
            self.patch.as_ref().is_some_and(|doc| {
                self.diff
                    .ready
                    .as_ref()
                    .is_none_or(|v| v.rows.locate(doc, TextPoint { index, byte: 0 }).is_some())
            })
        };
        if let Some(doc) = self.patch.as_ref()
            && self.inspecting.is_none()
        {
            if let Some(sel) = self.diff.selection
                && (sel.anchor != sel.head || self.line.is_none())
            {
                return if let Some(metrics) = self.reading_metrics() {
                    metrics.selected_text(doc, sel, visible)
                } else {
                    doc.selected_text(self.encoding, sel, visible)
                };
            }
            if let Some((a, b)) = self.reading_rows() {
                let mut text = String::new();
                let mut first = true;
                for i in a..=b {
                    if (a != b && !doc.kind(i)?.is_source()) || !visible(i) || !self.row_in_pane(i)
                    {
                        continue;
                    }
                    if !first {
                        text.push_str("\r\n");
                    }
                    text.push_str(&self.reading_line(i)?.text);
                    first = false;
                }
                return (!first).then_some(text);
            }
            if let Some(hit) = &self.diff.hit {
                return self
                    .reading_line(hit.index)?
                    .text
                    .get(hit.range.clone())
                    .map(str::to_owned);
            }
        }
        if self.comparing_file_revisions() {
            return None;
        }
        self.selected
            .and_then(|i| self.history.commits.get(i))
            .map(|c| c.id.clone())
    }

    fn toggle_context(&mut self, header: usize) {
        if self.diff.panel != Panel::Closed
            || !self
                .diff
                .ready
                .as_ref()
                .is_some_and(|r| r.contexts.hidden_count(header) > 0)
        {
            return;
        }
        self.clear_reading_selection();
        self.diff.cursor = Some(TextPoint {
            index: header,
            byte: 0,
        });
        match self.diff.folded.binary_search(&header) {
            Ok(i) => {
                self.diff.folded.remove(i);
            }
            Err(i) => self.diff.folded.insert(i, header),
        }
    }

    fn plan(&self, unified: bool) -> Plan {
        let d = &self.diff;
        let language = if let Some(path) = self.file_revision_path() {
            Language::for_path(path)
        } else if self.demo {
            Language::Rust
        } else {
            self.file
                .and_then(|i| self.files.get(i))
                .map_or(Language::Plain, |file| Language::for_path(&file.path))
        };
        let query = if d.showing_find() {
            d.query.clone()
        } else {
            String::new()
        };
        Plan {
            language,
            show_header: d.show_header,
            encoding: self.encoding,
            unified,
            wrap: d.wrap.then_some(d.columns.max(4)),
            filter: d.filter && !query.is_empty(),
            tab_width: d.style.tab_width,
            minimap: d.style.minimap,
            // A search can always see text the user previously folded.
            folded: if query.is_empty() {
                d.folded.clone()
            } else {
                vec![]
            },
            query,
            options: d.options,
        }
    }

    // Check after the document and worker token match. The same search
    // may still be useful for F3 while its filtered rows are already stale.
    fn validate_projection(&mut self, plan: &Plan, unified: bool) -> bool {
        if self.plan(unified) == *plan {
            return true;
        }
        self.diff.cancel();
        self.diff.requested = None;
        false
    }

    fn scroll_to_text(&mut self, point: TextPoint, strategy: ScrollStrategy) {
        let Some(doc) = &self.patch else { return };
        let Some(prepared) = &self.diff.ready else {
            return;
        };
        if let Some(row) = prepared.rows.locate(doc, point) {
            self.diff_scroll.scroll_to_item(row, strategy);
        }
        if !self.diff.wrap {
            self.reveal_column(point);
        }
    }

    fn top_text(&self) -> Option<TextPoint> {
        let top = (-f32::from(self.diff_scroll.0.borrow().base_handle.offset().y)
            / self.diff.row_height()) as usize;
        let doc = self.patch.as_ref()?;
        let view = self.diff.ready.as_ref()?;
        let pair = view.rows.indices(doc, top)?;
        let index = pair[0].or(pair[1])?;
        let line = view.metrics.line(doc, index)?;
        let byte = view
            .rows
            .fragment(top, pair[0].is_none(), line.text.len())?
            .bytes
            .start;
        Some(TextPoint { index, byte })
    }

    fn show_hit(&mut self, ordinal: usize) {
        let Some(doc) = &self.patch else { return };
        let Some(found) = self
            .diff
            .ready
            .as_ref()
            .and_then(|v| v.results.as_ref()?.get_measured(doc, &v.metrics, ordinal))
        else {
            return;
        };
        let cursor = TextPoint {
            index: found.index,
            byte: found.range.start,
        };
        self.clear_reading_selection();
        self.diff.hit = Some(found);
        self.diff.cursor = Some(cursor);
        self.scroll_to_text(cursor, ScrollStrategy::Center);
    }

    fn reveal_location(&mut self, index: usize) {
        self.clear_reading_selection();
        let cursor = TextPoint { index, byte: 0 };
        self.diff.cursor = Some(cursor);
        if self.diff.filtered() {
            self.diff.filter = false;
            if let Some(header) = self
                .diff
                .ready
                .as_ref()
                .and_then(|r| r.folds.enclosing_header(index))
            {
                self.diff.folded.retain(|&h| h != header);
            }
        }
        self.scroll_to_text(cursor, ScrollStrategy::Center);
    }

    fn reading_position(&self) -> Option<usize> {
        let cursor = self
            .diff
            .cursor
            .or(self.line.map(|index| TextPoint { index, byte: 0 }));
        if let (Some(point), Some(doc), Some(current)) = (cursor, &self.patch, &self.diff.ready)
            && let Some(row) = current.rows.locate(doc, point)
        {
            let scroll = self.diff_scroll.0.borrow();
            // GPUI applies scroll_to_item in the next list layout. A second
            // click can arrive before then. Only the exact requested row is
            // authoritative, and only until GPUI consumes that request.
            if scroll
                .deferred_scroll_to_item
                .is_some_and(|request| request.item_index == row)
            {
                return Some(point.index);
            }
            let h = self.diff.row_height();
            let y = row as f32 * h + f32::from(scroll.base_handle.offset().y);
            if y > -h && y < f32::from(scroll.base_handle.bounds().size.height) {
                return Some(point.index);
            }
        }
        self.top_text().map(|p| p.index)
    }

    pub(crate) fn full_context(&self) -> bool {
        self.options.unified == crate::image_diff::MAX_PATCH_ROWS
    }

    fn scroll_columns(&mut self, delta: f32) {
        if !self.diff.wrap && self.diff.panel != Panel::Jump {
            self.diff.slider = None;
            self.offset = (self.offset + delta).clamp(0., self.diff.max_offset());
        }
    }
}

fn parse_location(text: &str, doc: &DiffDocument) -> Option<(usize, Side)> {
    let text = text.trim();
    let (side, value) = if let Some(i) = text.strip_prefix('#') {
        (Some(Side::Unified), i)
    } else if let Some(i) = text
        .strip_prefix('-')
        .or_else(|| text.strip_prefix("L:"))
        .or_else(|| text.strip_prefix("l:"))
    {
        (Some(Side::Left), i)
    } else if let Some(i) = text
        .strip_prefix('+')
        .or_else(|| text.strip_prefix("R:"))
        .or_else(|| text.strip_prefix("r:"))
    {
        (Some(Side::Right), i)
    } else {
        (None, text)
    };
    // Integer parsing alone also accepts a second '+' (e.g. -+7, #+7).
    let value = value.trim();
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if side == Some(Side::Unified) {
        let row = value.parse::<usize>().ok()?.checked_sub(1)?;
        return (row < doc.len()).then_some((row, Side::Unified));
    }
    let number = value.parse::<u32>().ok()?;
    let find = |side| doc.source_index(side, number).map(|index| (index, side));
    match side {
        Some(side) => find(side),
        // A shared context row can have two different line numbers.
        // Preserve the actual hit rather than inferring its side from kind.
        None => find(Side::Right).or_else(|| find(Side::Left)),
    }
}

impl Shell {
    fn prepare_diff(&mut self, id: u64, width: f32, w: &Window, cx: &mut Context<Self>) {
        let unified = self.settings.unified;
        let Some(tab) = self
            .tabs
            .get_mut(self.active)
            .filter(|t| t.id == id && t.inspecting.is_none())
        else {
            return;
        };
        if tab.discard_obsolete_jump() {
            cx.notify();
        }
        let Some(doc) = tab.patch.clone() else { return };
        let style = tab.diff.style;
        if tab.diff.measured_size != style.font_size {
            let font_id = w.text_system().resolve_font(&font("Consolas"));
            tab.diff.advance = w
                .text_system()
                .em_advance(font_id, px(f32::from(style.font_size)))
                .map(f32::from)
                .unwrap_or(0.);
            tab.diff.measured_size = style.font_size;
        }
        // Prepaint has measured the actual list, excluding the scrollbar
        // and map. Use the toolbar estimate when there is no visible list
        // or we need the original fixed-width wrapping budget.
        let width = if !unified
            && !tab.diff.wrap
            && tab.diff.ready.as_ref().is_some_and(|v| !v.rows.is_empty())
        {
            f32::from(
                tab.displayed_scroll()
                    .0
                    .borrow()
                    .base_handle
                    .bounds()
                    .size
                    .width,
            )
        } else {
            (width - 11. - if style.minimap { MAP_WIDTH } else { 0. }).max(0.)
        };
        // Keep the worker's one common wrap width independent of dragging.
        let columns = tab.diff.content_columns(
            if unified { width } else { width / 2. },
            unified,
            doc.is_display_only(),
        );
        if tab.diff.columns != columns || tab.diff.width != width {
            tab.diff.slider = None;
            tab.diff.columns = columns;
            tab.diff.width = width;
            tab.offset = tab.offset.min(tab.diff.max_offset());
            cx.notify();
        }
        tab.check_thumb();
        tab.check_divider(unified);
        let plan = tab.plan(unified);
        if tab.diff.requested.as_ref() == Some(&plan) {
            return;
        }
        let prev = tab.diff.ready.clone();
        let query_changed = prev.as_ref().is_none_or(|p| {
            p.plan.query != plan.query
                || p.plan.encoding != plan.encoding
                || p.plan.options != plan.options
        });
        let wait = if !plan.query.is_empty() && query_changed {
            90
        } else if prev.is_some() && plan.wrap.is_some() {
            45
        } else {
            0
        };
        tab.diff.cancel();
        let cancel = Arc::new(AtomicBool::new(false));
        tab.diff.pending = Some(cancel.clone());
        tab.diff.requested = Some(plan.clone());
        if query_changed {
            tab.diff.hit = None;
            if !plan.query.is_empty() {
                tab.diff.cursor = None;
            }
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            if wait > 0 {
                cx.background_executor()
                    .timer(Duration::from_millis(wait))
                    .await;
            }
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let worker_cancel = cancel.clone();
            let input = doc.clone();
            let ready = cx
                .background_executor()
                .spawn(async move {
                    PreparedView::build(&input, plan, prev, || {
                        worker_cancel.load(Ordering::Relaxed)
                    })
                })
                .await;
            let Some(ready) = ready else { return };
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let _ = this.update(cx, |shell, cx| {
                let foreground=shell.tabs.get(shell.active).is_some_and(|t|t.id==id);
                let Some(t) = shell.tabs.iter_mut().find(|t| t.id == id) else {
                    return;
                };
                if !t
                    .patch
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &doc))
                    || !t
                        .diff
                        .pending
                        .as_ref()
                        .is_some_and(|p| Arc::ptr_eq(p, &cancel))
                {
                    return;
                }
                // Input may have changed before the next prepaint.
                if !t.validate_projection(&ready.plan, shell.settings.unified) {
                    cx.notify();
                    return;
                }
                let top = t.top_text();
                let old_mode = t.diff.ready.as_ref().map(|v| v.plan.unified);
                let mode_changed = old_mode.is_some_and(|u| u != ready.plan.unified);
                trace(
                    shell.startup,
                    &format!(
                        "diff-layout rows={} hits={} columns={} unified={} wrap={} filter={} hidden={}",
                        ready.rows.len()+ready.rows.hidden_prefix(),
                        ready.results.as_ref().map_or(0, |r| r.len()),
                        t.diff.columns,
                        ready.plan.unified,
                        ready.plan.wrap.is_some(),
                        ready.plan.filter,
                        ready.rows.hidden_prefix()
                    ),
                );
                if ready.rows.has_folds() {
                    trace(shell.startup,&format!("diff-folded groups={} visible={}",ready.plan.folded.len(),ready.rows.len()));
                }
                if t.clear_if_new_rows(&ready.rows) {
                    if foreground {
                        shell.notice=selection::CHANGED_ROWS.into();
                    }
                    trace(shell.startup,"diff-selection-cleared visibility");
                }
                t.diff.pending = None;
                t.diff.ready = Some(Arc::new(ready));
                t.offset = t.offset.min(t.diff.max_offset());
                let hidden = t.restore_context(shell.startup);
                if let Some(message) = hidden
                    && foreground
                {
                    shell.notice = message.into();
                }
                if let Some(position)=t.finish_match_steps() {
                    trace(shell.startup,&format!("diff-match {position}"));
                } else if query_changed && t.diff.count() > 0 && t.diff.cursor.is_none() && hidden.is_none() {
                    t.show_hit(0);
                } else if let Some(cursor) = t.diff.cursor {
                    t.scroll_to_text(cursor, ScrollStrategy::Center);
                } else if mode_changed && let Some(index) = t.line {
                    t.scroll_to_text(TextPoint { index, byte: 0 }, ScrollStrategy::Center);
                } else if let Some(point) = top {
                    t.scroll_to_text(point, ScrollStrategy::Top);
                }
                if foreground && t.diff.panel == Panel::Jump {
                    t.update_jump(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn diff_field(&mut self, jump: bool, w: &mut Window, cx: &mut Context<Self>) {
        self.open_diff_panel(
            if jump {
                OpenPanel::Jump
            } else {
                OpenPanel::Find
            },
            w,
            cx,
        )
    }

    pub(crate) fn find_selected_text(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.open_diff_panel(OpenPanel::SelectionOnly, w, cx);
    }

    fn open_diff_panel(&mut self, panel: OpenPanel, w: &mut Window, cx: &mut Context<Self>) {
        if self.overview || !self.can_open() {
            return;
        }
        let Some(tab) = self
            .tabs
            .get_mut(self.active)
            .filter(|t| t.patch.is_some() && t.inspecting.is_none())
        else {
            return;
        };
        if panel == OpenPanel::Jump {
            self.begin_jump(w, cx);
            return;
        }
        if tab.diff.input().is_some_and(|i| i.read(cx).is_composing())
            || self.search.read(cx).is_composing()
        {
            return;
        }
        // F3 resumes the previous query. A focused editor keeps its value
        // and caret, even if a source selection is still painted beneath it.
        let seeded = (panel == OpenPanel::SelectionOnly
            || (panel == OpenPanel::Find && self.focus.is_focused(w)))
            && tab.find_selection(self.settings.unified);
        if panel == OpenPanel::SelectionOnly && !seeded {
            return;
        }
        if tab.diff.panel == Panel::Jump {
            tab.dismiss_jump();
        }
        if tab.diff.panel != Panel::Find {
            tab.diff.match_steps = None;
        }
        tab.diff.panel = Panel::Find;
        tab.bind_diff_find(w, cx);
        trace(self.startup, "diff-find-open");
        if let Some(input) = tab.diff.input() {
            input.focus_handle(cx).focus(w, cx);
            if seeded {
                input.update(cx, |editor, cx| {
                    if editor.content.as_ref() != tab.diff.query {
                        editor.set_value(tab.diff.query.clone(), w, cx);
                    }
                    editor.select_all(w, cx);
                });
                trace(self.startup, "diff-find-selection");
            }
        }
        cx.notify();
    }

    fn close_diff_panel(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let tab = &mut self.tabs[self.active];
        if tab.diff.panel == Panel::Jump {
            tab.dismiss_jump();
            if let Some(input) = tab.diff.input() {
                input.focus_handle(cx).focus(w, cx);
            } else {
                self.focus.focus(w, cx);
            }
            trace(self.startup, "diff-panel-closed");
            trace(self.startup, "diff-jump-cancel");
            cx.notify();
            return;
        }
        if let Some(cursor) = tab.diff.cursor
            && let Some(current) = tab.diff.ready.as_ref()
            && !tab.diff.folded.is_empty()
            && let Some(header) = current
                .contexts
                .select(&tab.diff.folded)
                .enclosing_header(cursor.index)
        {
            tab.diff.folded.retain(|&h| h != header);
        }
        tab.diff.panel = Panel::Closed;
        tab.diff.match_steps = None;
        trace(self.startup, "diff-panel-closed");
        tab.diff.hit = None;
        self.focus.focus(w, cx);
        cx.notify();
    }

    /// Return true if the keystroke belongs to the Diff pane or an active
    /// Diff text field. Keep global history search and dialogs independent.
    pub(crate) fn diff_keys(
        &mut self,
        ev: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.overview || self.actions.page.is_some() {
            return false;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return false;
        };
        if tab.inspecting.is_some() || (tab.patch.is_none() && !tab.visible_revision_field()) {
            return false;
        }
        let k = &ev.keystroke;
        let key = k.key.as_str();
        let ctrl = k.modifiers.control;
        let shift = k.modifiers.shift;
        let alt = k.modifiers.alt;
        // Windows AltGr can report both Control and Alt for printable input.
        if ctrl && alt && (ev.prefer_character_input || k.key_char.is_some()) {
            // Do not fall through to the shell's Ctrl+C or Ctrl+O handlers.
            return true;
        }
        let field = tab
            .diff
            .input()
            .filter(|input| input.focus_handle(cx).is_focused(w));
        let focused = field.is_some();
        if field.is_some_and(|i| i.read(cx).is_composing()) {
            return true;
        }
        if key == "escape" && (tab.diff.divider.dragging() || tab.diff.slider.is_some()) {
            self.tabs[self.active].diff.slider = None;
            self.tabs[self.active].diff.divider.cancel();
            cx.notify();
            return true;
        }
        // An options reload can leave a focused field on screen while the
        // document is absent. Enter and arrows must not visit a graph row.
        if tab.patch.is_none() && key != "escape" {
            return focused && reader_field_keeps_key(ctrl, key);
        }
        if ctrl && !alt && key == "f" && shift {
            if !ev.is_held {
                self.open_diff_panel(OpenPanel::Find, w, cx);
            }
        } else if ctrl && !alt && key == "g" {
            if jump::initial_press(ev) {
                self.open_diff_panel(OpenPanel::Jump, w, cx);
            }
        } else if key == "escape"
            && tab.diff.panel != Panel::Closed
            && !self.search.focus_handle(cx).is_focused(w)
        {
            // A held Escape that just restored Find must not close it too.
            if !ev.is_held {
                self.close_diff_panel(w, cx);
            }
        } else if key == "f3" || (focused && key == "enter" && tab.diff.panel == Panel::Find) {
            if tab.diff.panel != Panel::Find {
                self.open_diff_panel(OpenPanel::ResumeFind, w, cx);
            } else if let Some(position) = self.tabs[self.active].step_match(shift) {
                trace(self.startup, &format!("diff-match {position}"));
            } else if self.tabs[self.active].diff.match_steps.is_some() {
                trace(self.startup, "diff-match-deferred");
            }
        } else if focused && key == "enter" && tab.diff.panel == Panel::Jump {
            self.submit_jump(w, cx);
        } else if focused {
            // Let the field consume cursor, selection and clipboard commands.
            return reader_field_keeps_key(ctrl, key);
        } else if self.search.focus_handle(cx).is_focused(w) {
            return false;
        } else if let Some(motion) = tab.selection_shortcut(ev, || {
            self.focus.is_focused(w)
                && self.can_open()
                && !self.search.read(cx).is_composing()
                && tab.diff.input().is_none_or(|i| !i.read(cx).is_composing())
        }) {
            self.tabs[self.active].apply_reader_motion(motion, self.settings.unified);
        } else if shift
            && !ctrl
            && !alt
            && key == "f10"
            && self.focus.is_focused(w)
            && tab.has_reader_selection()
        {
            self.show_reader_menu(None, None, w, cx);
            return true;
        } else if ctrl
            && !shift
            && !alt
            && key == "insert"
            && self.focus.is_focused(w)
            && tab.has_reader_selection()
        {
            self.copy_selection(cx);
            return true;
        } else if let Some(step) = tab.change_shortcut(ev, || {
            self.focus.is_focused(w)
                && self.can_open()
                && !self.search.read(cx).is_composing()
                && tab.diff.input().is_none_or(|i| !i.read(cx).is_composing())
        }) {
            self.navigate_change(step, w, cx);
            return true;
        } else if !ctrl && !alt && matches!(key, "left" | "right" | "home" | "end") {
            let tab = &mut self.tabs[self.active];
            let step = match key {
                "home" => -tab.offset,
                "end" => tab.diff.max_offset(),
                "left" => -12. * tab.diff.cell_width(),
                _ => 12. * tab.diff.cell_width(),
            };
            tab.scroll_columns(step);
        } else {
            return false;
        }
        cx.notify();
        true
    }

    pub(crate) fn copy_selection(&mut self, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get(self.active) else {
            return;
        };
        let text = t.clipboard_text();
        if let Some(text) = text {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.notice = "已复制".into();
            cx.notify();
        } else if t.diff.selection_invalidated {
            self.notice = selection::CHANGED_ROWS.into();
            cx.notify();
        }
    }

    fn diff_toolbar(&self, p: Colors, cx: &Context<Self>) -> Div {
        let t = &self.tabs[self.active];
        let d = &t.diff;
        let slim = self.nav.panels.reader < 620.;
        let mut controls = bar(p)
            .gap_1()
            .when(slim, |d| d.px_1().gap_px())
            .text_size(px(12.))
            .overflow_hidden();
        if let Some(input) = d.input() {
            let input_id = if d.panel == Panel::Find {
                "diff-find-input"
            } else {
                "diff-jump-input"
            };
            let field = crate::probe::instrument(div().id(input_id).relative(), &input_id.into())
                .flex_1()
                .min_w_0()
                .px_1()
                .h(px(26.))
                .bg(rgb(p.bg))
                .border_1()
                .border_color(rgb(p.line))
                .rounded(px(4.))
                .child(input.clone());
            controls = controls.child(field);
            if d.panel == Panel::Find {
                use find::Toggle;
                if let Some(issue) = t.find_issue() {
                    let (label, hint) = find::explain(issue);
                    let empty = matches!(issue, revgrove_diff::SearchIssue::OnlyEmpty);
                    let tag: ElementId = if empty {
                        "diff-regex-empty"
                    } else {
                        "diff-regex-error"
                    }
                    .into();
                    controls = controls.child(
                        crate::probe::instrument(cut().id(tag.clone()).relative(), &tag)
                            .text_color(rgb(if empty { p.dim } else { p.red }))
                            .tooltip(tip(hint, p))
                            .child(label),
                    );
                } else {
                    let label = if d.pending.is_some()
                        || d.ready
                            .as_ref()
                            .is_none_or(|view| !t.is_live_search(&view.plan))
                    {
                        "查找中".to_owned()
                    } else {
                        let index = d.hit.as_ref().map_or(0, |h| h.ordinal + 1);
                        format!("{index}/{}", d.count())
                    };
                    controls = controls.child(cut().text_color(rgb(p.dim)).child(label));
                }
                if d.filter && !d.query.is_empty() && d.width > 620. {
                    controls = controls.child(badge(p, "筛选阅读"));
                }
                for (button, label, short, active, help) in [
                    (
                        Toggle::Case,
                        "Aa",
                        "Aa",
                        d.options.case_sensitive,
                        "区分大小写",
                    ),
                    (
                        Toggle::Word,
                        "整词",
                        "整词",
                        d.options.whole_word,
                        "整词匹配 · 前后不能紧邻字母、汉字、数字或下划线",
                    ),
                    (
                        Toggle::Regex,
                        "正则",
                        "正则",
                        d.options.regex,
                        r"按行使用正则表达式，如 ADC\d+。跳过零宽匹配。关闭后按字面查找。",
                    ),
                    (
                        Toggle::Changes,
                        "仅改动",
                        "改动",
                        d.options.changes_only,
                        "仅搜索新增和删除的行",
                    ),
                    (
                        Toggle::Filter,
                        "仅匹配行",
                        "筛选",
                        d.filter,
                        "仅显示命中行 · 双栏保留对照行",
                    ),
                ] {
                    let owner = input.clone();
                    controls = controls.child(
                        btn(label, p, active)
                            .when(slim, |d| d.px(px(3.)))
                            .aria_label(label)
                            .tooltip(tip(help, p))
                            .child(if slim { short } else { label })
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if s.tabs.get(s.active).and_then(|t| t.diff.input()) != Some(&owner)
                                {
                                    return;
                                }
                                let tab = &mut s.tabs[s.active];
                                tab.toggle_find(button);
                                if let Some(input) = tab.diff.input() {
                                    input.focus_handle(cx).focus(w, cx);
                                }
                                cx.notify();
                            })),
                    );
                }
                for (backwards, name) in [(true, "↑"), (false, "↓")] {
                    let owner = input.clone();
                    controls = controls.child(
                        btn(name, p, false)
                            .when(slim, |d| d.px_1())
                            .tooltip(tip(
                                if backwards {
                                    "上一处 · Shift+F3"
                                } else {
                                    "下一处 · F3"
                                },
                                p,
                            ))
                            .child(name)
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if s.tabs.get(s.active).and_then(|t| t.diff.input()) != Some(&owner)
                                {
                                    return;
                                }
                                if let Some(position) = s.tabs[s.active].step_match(backwards) {
                                    trace(s.startup, &format!("diff-match {position}"));
                                }
                                if let Some(input) = s.tabs[s.active].diff.input() {
                                    input.focus_handle(cx).focus(w, cx);
                                }
                                cx.notify();
                            })),
                    );
                }
            } else {
                controls = controls.child(d.jump_hint(p));
                let owner = input.clone();
                controls = controls.child(btn("jump-go", p, true).child("跳转").on_click(
                    cx.listener(move |s, _, w, cx| {
                        if s.tabs.get(s.active).and_then(|t| t.diff.input()) == Some(&owner) {
                            s.submit_jump(w, cx);
                        }
                    }),
                ));
            }
            let owner = input.clone();
            return controls.child(btn("leave-diff-input", p, false).child("✕").on_click(
                cx.listener(move |s, _, w, cx| {
                    if s.tabs.get(s.active).and_then(|t| t.diff.input()) == Some(&owner)
                        && !owner.read(cx).is_composing()
                    {
                        s.close_diff_panel(w, cx)
                    }
                }),
            ));
        }
        controls = self.change_buttons(controls, p, slim, cx);
        if t.full_context() {
            controls = controls.child(
                btn("diff-full-exit", p, true)
                    .px_1()
                    .child(if slim {
                        "全文"
                    } else {
                        "全文 · 返回差异"
                    })
                    .tooltip(tip("退出全文，恢复先前的上下文行数", p))
                    .on_click(self.context_click(ContextAction::Full, cx)),
            );
        }
        if t.has_reader_selection() {
            controls = controls.child(
                btn("diff-selection-menu", p, false)
                    .px_1()
                    .aria_label("选区操作")
                    .tooltip(tip(
                        "选区操作 · Shift+F10\nShift+方向键续选 · Ctrl+A 全选本栏可见源码",
                        p,
                    ))
                    .child(crate::glyph::glyph(crate::glyph::Glyph::More))
                    .on_click(cx.listener(|s, _, w, cx| s.show_reader_menu(None, None, w, cx))),
            );
        }
        controls = controls.child(div().flex_1());
        if !t.demo {
            controls = controls.child(
                btn(
                    "diff-settings",
                    p,
                    d.options_open
                        || d.show_header
                        || t.options != revgrove_git::DiffOptions::default(),
                )
                .child(crate::glyph::glyph(crate::glyph::Glyph::Settings))
                .aria_label("差异选项")
                .tooltip(tip(
                    "差异选项 · 上下文、仓库默认值、字号、Tab、空白符与变化地图",
                    p,
                ))
                .on_click(cx.listener(|s, _, _, cx| {
                    let d = &mut s.tabs[s.active].diff;
                    d.options_open = !d.options_open;
                    cx.notify()
                })),
            );
        }
        let find_hint = if self.settings.choices.classic_keys && !t.demo {
            "查找差异 · Ctrl+F\n选中单行文字后可按原文查找，最多 4 KiB"
        } else {
            "查找差异 · Ctrl+Shift+F\n选中单行文字后可按原文查找，最多 4 KiB"
        };
        for (panel, name) in [(OpenPanel::Find, "查找"), (OpenPanel::Jump, "跳行")] {
            let owner = t.key(Scope::File);
            controls = controls.child(
                btn(name, p, false)
                    .child(name)
                    .when(panel == OpenPanel::Find, |b| b.tooltip(tip(find_hint, p)))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if s.tabs
                            .get(s.active)
                            .is_some_and(|t| t.key(Scope::File) == owner)
                        {
                            s.open_diff_panel(panel, w, cx);
                        }
                    })),
            );
        }
        controls
            .child(
                btn("toggle-diff-color", p, !d.plain)
                    .child("语法")
                    .on_click(cx.listener(|s, _, _, cx| {
                        let d = &mut s.tabs[s.active].diff;
                        d.plain = !d.plain;
                        cx.notify()
                    })),
            )
            .child(
                btn("diff-wrap", p, d.wrap)
                    .child("自动换行")
                    .on_click(cx.listener(|s, _, _, cx| {
                        let t = &mut s.tabs[s.active];
                        t.diff.divider.cancel();
                        t.diff.slider = None;
                        t.diff.wrap = !t.diff.wrap;
                        t.offset = 0.;
                        cx.notify()
                    })),
            )
    }

    fn diff_options(&self, p: Colors, cx: &Context<Self>) -> Div {
        let t = &self.tabs[self.active];
        let opts = t.options;
        let mut row = row()
            .flex_shrink_0()
            .flex_wrap()
            .gap_1()
            .px_2()
            .py_1()
            .text_size(px(12.))
            .bg(rgb(p.panel))
            .border_b_1()
            .border_color(rgb(p.line))
            .child(self.context_steps(p, cx));
        for n in [0, 3, 4, 5, 10, 25, 50, 100] {
            row = row.child(
                btn(("diff-context", n), p, n == opts.unified)
                    .px_1()
                    .child(n.to_string())
                    .on_click(self.context_click(ContextAction::Lines(n), cx)),
            );
        }
        row = row.child(
            btn("diff-full", p, t.full_context())
                .px_1()
                .child("全文")
                .tooltip(tip(
                    "显示完整上下文。补丁超过 50 万行、64 MiB 或单行 1 MiB 时转入只读分页。",
                    p,
                ))
                .on_click(self.context_click(ContextAction::Full, cx)),
        );
        row = row
            .child(div().flex_1())
            .child(self.original_reading(p, cx))
            .child(
                btn("diff-cr", p, opts.ignore_cr_at_eol)
                    .child("忽略行尾 CR")
                    .on_click(self.context_click(ContextAction::Cr, cx)),
            )
            .child(
                btn("diff-metadata", p, t.diff.show_header)
                    .child("补丁头")
                    .on_click(cx.listener(|s, _, _, cx| {
                        let t = &mut s.tabs[s.active];
                        t.diff.show_header = !t.diff.show_header;
                        t.diff.switch_layout();
                        t.diff_scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
                        t.offset = 0.;
                        cx.notify();
                    })),
            );
        col()
            .flex_shrink_0()
            .child(row)
            .child(self.diff_style_options(p, cx))
            .child(self.diff_profile_options(p, cx))
    }

    pub(crate) fn diff_reader(&self, p: Colors, cx: &Context<Self>) -> Div {
        let tab = &self.tabs[self.active];
        let id = tab.id;
        let mut surface = col()
            .w_full()
            .flex_1()
            .overflow_hidden()
            .child(self.diff_toolbar(p, cx))
            .on_children_prepainted(cx.processor(move |s, bounds: Vec<Bounds<Pixels>>, w, cx| {
                if let Some(bounds) = bounds.first() {
                    s.prepare_diff(id, f32::from(bounds.size.width), w, cx);
                }
            }));
        if tab.diff.options_open && tab.diff.panel == Panel::Closed {
            surface = surface.child(self.diff_options(p, cx))
        }
        if tab.options != revgrove_git::DiffOptions::default() {
            surface = surface.child(self.context_status(p, cx));
        }
        // Keep the controls at stable coordinates but do not expose rows or
        // copy targets until the matching document and layout are ready.
        let Some(doc) = tab.patch.clone().filter(|_| !tab.changing_context()) else {
            return surface.child(div().p_3().text_color(rgb(p.dim)).child("正在更新差异…"));
        };
        let light = self.settings.light;
        let unified = self.settings.unified;
        let ready = tab
            .diff
            .ready
            .clone()
            .filter(|v| v.plan.encoding == tab.encoding && v.plan.unified == unified);
        let fallback = ViewRows::plain(&doc, unified);
        let fallback = if tab.diff.show_header {
            fallback
        } else {
            fallback.fold_preamble(&doc)
        };
        let count = ready.as_ref().map_or(fallback.len(), |v| v.rows.len());
        let map = ready
            .as_ref()
            .and_then(|v| v.overview.clone())
            .filter(|_| tab.diff.style.minimap);
        if count == 0 {
            if let Some(issue) = tab.find_issue() {
                let (_, hint) = find::explain(issue);
                return surface.child(div().p_3().text_color(rgb(p.dim)).child(hint));
            }
            let message = div().p_3().text_color(rgb(p.dim));
            if doc.is_empty() {
                let id: ElementId = "diff-empty-text".into();
                return surface.child(
                    crate::probe::instrument(message.id(id.clone()).relative(), &id)
                        .child("当前选项下没有文本差异"),
                );
            }
            return surface.child(message.child("没有匹配的行"));
        }
        let list = uniform_list(
            ("patch", id as usize),
            count,
            cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                let Some(t) = s.tabs.get(s.active).filter(|t| t.id == id) else {
                    return Vec::new();
                };
                viewer::scroll_trace("patch", &range);
                if let Some(edge) = &t.diff.edge {
                    edge.begin_frame(t.diff_scroll.0.borrow().base_handle.offset());
                }
                let rows = ready.as_ref().map_or(&fallback, |v| v.rows.as_ref());
                let frame = cell::Frame {
                    tab: t,
                    doc: &doc,
                    rows,
                    prepared: ready.as_deref(),
                    p,
                    light,
                };
                range.map(|visual| frame.row(visual, cx)).collect()
            }),
        );
        let list = scroll_list("rail-patch", list, tab.displayed_scroll(), p, cx);
        if let Some(map) = map {
            surface = surface.child(
                row()
                    .items_stretch()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .w_full()
                    .child(list)
                    .child(self.change_map(map, p, cx)),
            );
        } else {
            surface = surface.child(list);
        }
        if let Some(slider) = self.diff_slider(p, cx) {
            surface = surface.child(slider);
        }
        surface
            .when(tab.diff.divider.dragging(), |d| {
                d.cursor_col_resize()
                    .on_mouse_move(cx.listener(|s, e: &MouseMoveEvent, _, cx| {
                        if e.dragging() {
                            s.move_divider(e.position.x, false, cx);
                        } else {
                            s.tabs[s.active].diff.divider.cancel();
                            cx.notify();
                        }
                    }))
            })
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|s, e: &MouseUpEvent, _, cx| {
                    s.move_divider(e.position.x, true, cx);
                    s.move_diff_thumb(e.position.x, true, cx);
                    s.finish_reading_drag(e.position, false, cx)
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|s, e: &MouseUpEvent, _, cx| {
                    s.move_divider(e.position.x, true, cx);
                    s.move_diff_thumb(e.position.x, true, cx);
                    s.finish_reading_drag(e.position, true, cx)
                }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Arc, DiffDocument, Panel, Plan, PreparedView, ReadingStyle, Side, Tab, TextPoint,
        TextSelection, parse_location,
    };

    impl super::DiffState {
        // Seed the same pending reader state without creating a GPUI window.
        pub(crate) fn pending_revision_field(&mut self, jump: bool) -> Arc<super::AtomicBool> {
            self.panel = if jump { Panel::Jump } else { Panel::Find };
            self.query = "old revision".to_owned();
            let token = Arc::new(super::AtomicBool::new(false));
            self.pending = Some(token.clone());
            token
        }
    }

    #[test]
    fn display_settings_are_backward_compatible_and_clamped() {
        let cfg: crate::preferences::Choices = serde_json::from_str(r#"{"wrap":true}"#).unwrap();
        assert_eq!(cfg.reading, ReadingStyle::default());
        let old: ReadingStyle = serde_json::from_str(r#"{"font_size":255,"tab_width":0}"#).unwrap();
        assert_eq!(
            old.normalized(),
            ReadingStyle {
                font_size: 24,
                tab_width: 1,
                ..Default::default()
            }
        );
    }

    #[test]
    fn visible_text_can_be_copied_without_whitespace_marks_or_opposite_pane() {
        let doc = Arc::new(DiffDocument::parse(
            "@@ -1,3 +1,3 @@\n 起点\t \n-旧 名\n+新 名\n 完成\n"
                .as_bytes()
                .to_vec(),
        ));
        let mut tab = Tab {
            patch: Some(doc.clone()),
            ..Default::default()
        };
        tab.diff.style = ReadingStyle {
            tab_width: 8,
            whitespace: true,
            endings: true,
            ..Default::default()
        };
        tab.diff.wrap = true;
        tab.diff.columns = 5;
        for (side, expected) in [
            (Side::Left, "旧 名"),
            (Side::Right, "新 名"),
            (Side::Unified, "旧 名\r\n新 名"),
        ] {
            let plan = tab.plan(side == Side::Unified);
            tab.diff.ready = Some(Arc::new(
                PreparedView::build(&doc, plan, None, || false).unwrap(),
            ));
            tab.set_row_selection(1, side, false);
            tab.set_row_selection(4, side, true);
            assert_eq!(
                tab.clipboard_text(),
                Some(format!("起点\t \r\n{expected}\r\n完成"))
            );
            assert_eq!(tab.selection(), (side == Side::Unified).then_some((1, 4)));
            tab.diff.selection = Some(TextSelection {
                side,
                anchor: TextPoint { index: 4, byte: 3 },
                head: TextPoint { index: 1, byte: 3 },
            });
            assert_eq!(
                tab.clipboard_text(),
                Some(format!("点\t \r\n{expected}\r\n完"))
            );
            assert_eq!(tab.selection(), None);
            tab.clear_reading_selection();
        }
    }

    #[test]
    fn wrapped_mixed_text_navigation_and_copy_use_exact_source_offsets() {
        let prefix = "测量\tA👩‍💻e\u{301} 计数 ".repeat(1000);
        let rows = format!("@@ -1 +1 @@\n-前置\t中文\n+{prefix}中文\t尾行\n");
        let doc = Arc::new(DiffDocument::parse(rows.into_bytes()));
        for unified in [false, true] {
            let mut tab = Tab {
                patch: Some(doc.clone()),
                ..Default::default()
            };
            tab.diff.panel = Panel::Find;
            tab.diff.query = "中文".into();
            tab.diff.wrap = true;
            tab.diff.columns = 7;
            tab.diff.style.whitespace = true;
            tab.diff.ready = Some(Arc::new(
                PreparedView::build(&doc, tab.plan(unified), None, || false).unwrap(),
            ));
            assert_eq!(tab.diff.count(), 2);
            tab.step_match(true);
            assert_eq!(
                tab.diff.cursor,
                Some(TextPoint {
                    index: 2,
                    byte: prefix.len()
                })
            );
            assert_eq!(tab.clipboard_text().as_deref(), Some("中文"));
            let view = tab.diff.ready.as_ref().unwrap();
            assert!(view.rows.locate(&doc, tab.diff.cursor.unwrap()).unwrap() > 1000);
            tab.step_match(false);
            assert_eq!(
                tab.diff.cursor,
                Some(TextPoint {
                    index: 1,
                    byte: "前置\t".len()
                })
            );
            tab.diff.selection = Some(TextSelection {
                side: if unified { Side::Unified } else { Side::Right },
                head: TextPoint {
                    index: 2,
                    byte: prefix.len(),
                },
                anchor: TextPoint {
                    index: 2,
                    byte: prefix.len() + "中文\t尾行".len(),
                },
            });
            assert_eq!(tab.clipboard_text().as_deref(), Some("中文\t尾行"));
            assert!(tab.selection().is_none());
        }
    }

    #[test]
    fn folded_hunks_fail_closed_while_layout_changes_and_clipboard_skips_hidden_rows() {
        let doc = Arc::new(DiffDocument::parse(
            b"@@ -1,7 +1,7 @@\n near\n hide1\n hide2\n hide3\n hide4\n far\n-a\n+b\n".to_vec(),
        ));
        let mut tab = Tab {
            patch: Some(doc.clone()),
            ..Default::default()
        };
        let build = |tab: &Tab| {
            Arc::new(
                PreparedView::build(&doc, tab.plan(false), tab.diff.ready.clone(), || false)
                    .unwrap(),
            )
        };
        tab.diff.ready = Some(build(&tab));
        tab.toggle_context(0);
        tab.set_row_selection(7, Side::Left, false);
        assert_eq!(tab.selection(), None);
        tab.diff.ready = Some(build(&tab));
        assert_eq!(tab.selection(), None);
        tab.diff.selection = Some(TextSelection {
            side: Side::Left,
            anchor: TextPoint { index: 1, byte: 0 },
            head: TextPoint { index: 7, byte: 1 },
        });
        assert_eq!(tab.clipboard_text().as_deref(), Some("near\r\nfar\r\na"));
        tab.toggle_context(0);
        tab.set_row_selection(7, Side::Left, false);
        assert_eq!(tab.selection(), None);
        tab.diff.ready = Some(build(&tab));
        assert_eq!(tab.selection(), Some((7, 7)));
    }

    #[test]
    fn query_keeps_existing_wrap_and_code_indexes_but_new_tab_stops_reflow() {
        let doc = DiffDocument::parse(b"@@ -1 +1 @@\n-old\ttext\n+new\ttext\n".to_vec());
        let plan = Plan {
            wrap: Some(8),
            tab_width: 4,
            minimap: true,
            ..Default::default()
        };
        let initial = Arc::new(PreparedView::build(&doc, plan.clone(), None, || false).unwrap());
        let query = Plan {
            query: "text".to_string(),
            ..plan
        };
        let found = Arc::new(
            PreparedView::build(&doc, query.clone(), Some(initial.clone()), || false).unwrap(),
        );
        assert!(Arc::ptr_eq(&initial.rows, &found.rows));
        assert!(Arc::ptr_eq(&initial.metrics, &found.metrics));
        assert!(Arc::ptr_eq(&initial.syntax, &found.syntax));
        let larger = Plan {
            tab_width: 8,
            ..query
        };
        let changed = PreparedView::build(&doc, larger, Some(found.clone()), || false).unwrap();
        assert!(!Arc::ptr_eq(&found.rows, &changed.rows));
        assert!(!Arc::ptr_eq(&found.metrics, &changed.metrics));
        assert!(Arc::ptr_eq(&found.syntax, &changed.syntax));
        assert!(Arc::ptr_eq(
            found.results.as_ref().unwrap(),
            changed.results.as_ref().unwrap()
        ));
        assert!(changed.rows.len() > found.rows.len());
    }

    #[test]
    fn projections_reuse_immutable_data_and_cancel_obsolete_requests() {
        let doc = DiffDocument::parse(b"@@ -1 +1 @@\n-old\n+new\n".to_vec());
        let initial = Plan {
            query: "new".into(),
            ..Default::default()
        };
        let previous =
            Arc::new(PreparedView::build(&doc, initial.clone(), None, || false).unwrap());
        let filtered = Plan {
            filter: true,
            wrap: Some(4),
            ..initial
        };
        let next =
            PreparedView::build(&doc, filtered.clone(), Some(previous.clone()), || false).unwrap();
        assert!(Arc::ptr_eq(&previous.metrics, &next.metrics));
        assert!(Arc::ptr_eq(&previous.syntax, &next.syntax));
        assert!(Arc::ptr_eq(
            previous.results.as_ref().unwrap(),
            next.results.as_ref().unwrap()
        ));
        assert_eq!(next.rows.len(), 1);
        assert!(PreparedView::build(&doc, filtered, Some(previous), || true).is_none());
    }

    #[test]
    fn character_and_filtered_selections_never_become_patch_selections() {
        let mut tab = Tab {
            line: Some(3),
            anchor: Some(3),
            ..Default::default()
        };
        assert_eq!(tab.selection(), Some((3, 3)));
        tab.diff.selection = Some(TextSelection {
            anchor: TextPoint { index: 3, byte: 0 },
            head: TextPoint { index: 3, byte: 2 },
            ..Default::default()
        });
        assert_eq!(tab.selection(), None);
        tab.diff.selection = None;
        tab.diff.panel = Panel::Find;
        tab.diff.query = "visible".into();
        tab.diff.filter = true;
        assert_eq!(tab.reading_rows(), Some((3, 3)));
        assert_eq!(tab.selection(), None);
    }

    #[test]
    fn jump_locations_keep_old_new_and_patch_numbers_distinct() {
        let doc = DiffDocument::parse(b"@@ -8 +8 @@\n-x\n+y\n".to_vec());
        for (input, expected) in [
            ("8", Some((2, Side::Right))),
            ("-8", Some((1, Side::Left))),
            ("R:8", Some((2, Side::Right))),
            ("L:8", Some((1, Side::Left))),
            ("#1", Some((0, Side::Unified))),
            (" r: 008 ", Some((2, Side::Right))),
            ("++8", None),
            ("-+8", None),
            ("L:+8", None),
            ("R:-8", None),
            ("#+1", None),
            ("#18446744073709551616", None),
            ("4294967296", None),
            ("８", None),
            ("1 2", None),
            ("#0", None),
            ("0", None),
            ("9", None),
            ("#4", None),
            ("xyz", None),
        ] {
            assert_eq!(parse_location(input, &doc), expected);
        }
    }
}
