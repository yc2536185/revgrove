//! Virtual rows and display coordinates. No GPUI layouts, fonts or controls
//! are retained here. Soft wrap and filters never renumber the source patch.

use crate::{DiffDocument, DiffEncoding, DiffLine, LineKind, SearchIndex, Side, TextPoint};
use std::{borrow::Cow, ops::Range};

mod context;
mod overview;
pub use context::{ContextFolds, ContextIndex};
pub use overview::{ChangeMap, MapKind};

const LONG: usize = 4096;
const STRIDE: usize = 256;
const TAB: usize = 4;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Position {
    byte: usize,
    column: usize,
}

/// A whole line or part of one. The column includes invisible preceding
/// fragments so tab stops remain stable while scrolling.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DisplaySlice {
    pub bytes: Range<usize>,
    pub column: usize,
}

#[derive(Debug)]
struct MeasuredLine {
    index: usize,
    text: Box<str>,
    marks: Vec<Position>,
}

/// Wide glyphs occupy two code columns. Combining marks, emoji modifiers,
/// ZWJ sequences and pairs of regional indicators stay on the same row.
fn units(text: &str, initial: usize, tab: usize) -> impl Iterator<Item = (Position, usize)> + '_ {
    let tab = if tab == 0 { TAB } else { tab.min(16) };
    let mut joined = false;
    let mut regional = false;
    let mut column = initial;
    text.char_indices().map(move |(byte, c)| {
        let is_regional = matches!(c, '\u{1f1e6}'..='\u{1f1ff}');
        let width = if joined || (regional && is_regional) {
            0
        } else {
            match c {
                '\t' => tab - column % tab,
                '\u{300}'..='\u{36f}'
                | '\u{1ab0}'..='\u{1aff}'
                | '\u{1dc0}'..='\u{1dff}'
                | '\u{200b}'..='\u{200f}'
                | '\u{20d0}'..='\u{20ff}'
                | '\u{fe00}'..='\u{fe0f}'
                | '\u{fe20}'..='\u{fe2f}'
                | '\u{1f3fb}'..='\u{1f3ff}'
                | '\u{e0100}'..='\u{e01ef}' => 0,
                '\u{1100}'..='\u{115f}'
                | '\u{2329}'..='\u{232a}'
                | '\u{2e80}'..='\u{a4cf}'
                | '\u{ac00}'..='\u{d7a3}'
                | '\u{f900}'..='\u{faff}'
                | '\u{fe10}'..='\u{fe19}'
                | '\u{fe30}'..='\u{fe6f}'
                | '\u{ff01}'..='\u{ff60}'
                | '\u{ffe0}'..='\u{ffe6}'
                | '\u{1f000}'..='\u{1faff}'
                | '\u{20000}'..='\u{3fffd}' => 2,
                _ => 1,
            }
        };
        joined = c == '\u{200d}';
        regional = is_regional && !regional;
        let pos = Position { byte, column };
        column += width;
        (pos, width)
    })
}

#[derive(Debug, Default)]
pub struct TextMetrics {
    encoding: DiffEncoding,
    tab: usize,
    long: Vec<MeasuredLine>,
    // One bound per pane plus the rows spanning both panes. Keep the
    // preamble separate so folding it cannot leave a blank scroll tail.
    columns: [usize; 3],
    preamble: usize,
}

impl LineKind {
    pub fn spans_split(self) -> bool {
        matches!(self, Self::Header | Self::Hunk | Self::Binary | Self::Other)
    }
}

impl TextMetrics {
    pub fn build(
        doc: &DiffDocument,
        encoding: DiffEncoding,
        cancelled: impl Fn() -> bool,
    ) -> Option<Self> {
        Self::with_tabs(doc, encoding, TAB, cancelled)
    }

    pub fn with_tabs(
        doc: &DiffDocument,
        encoding: DiffEncoding,
        tab: usize,
        cancelled: impl Fn() -> bool,
    ) -> Option<Self> {
        let mut metrics = Self {
            encoding,
            tab: if tab == 0 { TAB } else { tab.min(16) },
            ..Default::default()
        };
        let first = doc.hunks().first().map_or(0, |h| h.header);
        for index in 0..doc.len() {
            if cancelled() {
                return None;
            }
            let line = doc.line_encoded(index, encoding)?;
            let long = line.text.len() >= LONG;
            let mut marks = vec![];
            let mut next = STRIDE;
            let mut columns = 0;
            for (pos, width) in units(&line.text, 0, metrics.tab) {
                if long && pos.column >= next && width != 0 {
                    if cancelled() {
                        return None;
                    }
                    marks.push(pos);
                    next = pos.column + STRIDE;
                }
                columns = pos.column + width;
            }
            if index < first {
                metrics.preamble = metrics.preamble.max(columns);
            } else {
                // EOF annotations follow their source, including the
                // new-side-only EOF of filtered context. Do not force
                // construction of the split row index in unified mode.
                let kind = if line.kind == LineKind::NoNewline {
                    if doc.lines[index].new_side_eof {
                        LineKind::Addition
                    } else {
                        doc.kind(index.saturating_sub(1)).unwrap_or(line.kind)
                    }
                } else {
                    line.kind
                };
                let mut include = |side: Side| {
                    let extent = &mut metrics.columns[side as usize];
                    *extent = (*extent).max(columns);
                };
                match kind {
                    LineKind::Deletion => include(Side::Left),
                    LineKind::Addition => include(Side::Right),
                    kind if kind.spans_split() => include(Side::Unified),
                    _ => {
                        include(Side::Left);
                        include(Side::Right);
                    }
                }
            }
            if long {
                metrics.long.push(MeasuredLine {
                    index,
                    text: line.text.into_owned().into_boxed_str(),
                    marks,
                });
            }
        }
        Some(metrics)
    }

    fn measured(&self, index: usize) -> Option<&MeasuredLine> {
        let i = self.long.binary_search_by_key(&index, |m| m.index).ok()?;
        self.long.get(i)
    }

    /// Long lines are validated/decoded once on the worker, then borrowed.
    pub fn line<'a>(&'a self, doc: &'a DiffDocument, index: usize) -> Option<DiffLine<'a>> {
        if let Some(m) = self.measured(index) {
            doc.line_with(index, |_| Cow::Borrowed(&m.text))
        } else {
            doc.line_encoded(index, self.encoding)
        }
    }

    pub fn max_columns(&self) -> usize {
        self.body_columns().max(self.preamble)
    }

    /// In split mode, Unified denotes only the full-width rows.
    pub fn split_columns(&self, side: Side, hide_preamble: bool) -> usize {
        let extent = self.columns[side as usize];
        if side == Side::Unified && !hide_preamble {
            extent.max(self.preamble)
        } else {
            extent
        }
    }

    pub(crate) fn encoding(&self) -> DiffEncoding {
        self.encoding
    }

    pub fn tab_width(&self) -> usize {
        if self.tab == 0 { TAB } else { self.tab }
    }

    pub fn body_columns(&self) -> usize {
        self.columns.into_iter().max().unwrap_or_default()
    }

    fn resume(&self, index: usize, text: &str, before: impl Fn(&Position) -> bool) -> Position {
        let Some(m) = self.measured(index) else {
            return Position::default();
        };
        let n = m.marks.partition_point(before);
        n.checked_sub(1)
            .and_then(|i| m.marks.get(i))
            .copied()
            .filter(|p| text.is_char_boundary(p.byte))
            .unwrap_or_default()
    }

    /// Convert a match position to the scroll column of its first character.
    pub fn column(&self, index: usize, text: &str, byte: usize) -> Option<usize> {
        let start = self.resume(index, text, |p| p.byte <= byte);
        let part = text.get(start.byte..byte)?;
        Some(
            units(part, start.column, self.tab)
                .last()
                .map_or(start.column, |(p, w)| p.column + w),
        )
    }

    /// Extract an unwrapped horizontal viewport, including an entire wide
    /// glyph at either edge. The caller can request a few overscan columns.
    pub fn window(&self, index: usize, text: &str, columns: Range<usize>) -> DisplaySlice {
        let start = self.resume(index, text, |p| p.column <= columns.start);
        let mut left = start;
        let mut end = text.len();
        let mut last_column = start.column;
        for (mut p, width) in units(&text[start.byte..], start.column, self.tab) {
            if width == 0 {
                continue;
            }
            // The first visible cell also owns any leading zero-width
            // scalars. Column zero must map to the true source start.
            p.byte = if p.column == 0 {
                0
            } else {
                start.byte + p.byte
            };
            last_column = p.column + width;
            if p.column <= columns.start {
                left = p;
            }
            if p.column >= columns.end {
                end = p.byte;
                break;
            }
        }
        if columns.start > 0 && last_column <= columns.start {
            return DisplaySlice {
                bytes: text.len()..text.len(),
                column: columns.start,
            };
        }
        DisplaySlice {
            bytes: left.byte..end.max(left.byte),
            column: left.column,
        }
    }
}

#[derive(Default, Debug)]
struct Wrap {
    /// Ordinal among filtered rows, before applying soft wrapping.
    ordinal: usize,
    first: usize,
    breaks: [Vec<Position>; 2],
}

impl Wrap {
    fn extra(&self) -> usize {
        self.breaks[0].len().max(self.breaks[1].len())
    }
}

/// Map visible rows to logical unified/split rows. Unfiltered, unwrapped mode
/// is constant-space. Wrapped mode stores only nontrivial line breaks.
#[derive(Default, Debug)]
pub struct ViewRows {
    unified: bool,
    filtered: Option<Vec<usize>>,
    folded: bool,
    wraps: Vec<Wrap>,
    count: usize,
    hidden: usize,
}

impl ViewRows {
    pub fn plain(doc: &DiffDocument, unified: bool) -> Self {
        Self {
            unified,
            count: if unified { doc.len() } else { doc.split_len() },
            ..Default::default()
        }
    }

    pub fn build(
        doc: &DiffDocument,
        metrics: &TextMetrics,
        unified: bool,
        wrap: Option<usize>,
        filter: Option<&SearchIndex>,
        cancelled: impl Fn() -> bool,
    ) -> Option<Self> {
        Self::project(
            doc,
            metrics,
            unified,
            wrap,
            filter,
            &ContextFolds::default(),
            cancelled,
        )
    }

    pub fn project(
        doc: &DiffDocument,
        metrics: &TextMetrics,
        unified: bool,
        wrap: Option<usize>,
        filter: Option<&SearchIndex>,
        folds: &ContextFolds,
        cancelled: impl Fn() -> bool,
    ) -> Option<Self> {
        if cancelled() {
            return None;
        }
        let folded = filter.is_none() && !folds.is_empty();
        if filter.is_none() && wrap.is_none() && !folded {
            return Some(Self::plain(doc, unified));
        }
        let mut result = Self {
            unified,
            folded,
            filtered: (folded || filter.is_some()).then(Vec::new),
            ..Default::default()
        };
        let logical_count = if unified { doc.len() } else { doc.split_len() };
        for logical in 0..logical_count {
            if cancelled() {
                return None;
            }
            let ids = if unified {
                [Some(logical), None]
            } else {
                doc.split_indices(logical)?
            };
            let ordinal = if let Some(kept) = &mut result.filtered {
                if filter
                    .is_some_and(|filter| !ids.iter().flatten().any(|i| filter.contains_line(*i)))
                {
                    continue;
                }
                if folded
                    && let Some(left) = ids[0]
                    && doc.kind(left) == Some(LineKind::Context)
                    && folds.enclosing_header(left).is_some()
                {
                    continue;
                }
                kept.push(logical);
                kept.len() - 1
            } else {
                logical
            };
            if let Some(columns) = wrap {
                let mut entry = Wrap {
                    ordinal,
                    first: result.count,
                    ..Default::default()
                };
                for (side, id) in ids.into_iter().enumerate() {
                    let Some(id) = id else {
                        continue;
                    };
                    if side == 1 && ids[0] == Some(id) {
                        entry.breaks[1] = entry.breaks[0].clone();
                        continue;
                    }
                    let line = metrics.line(doc, id)?;
                    let wide = !unified
                        && matches!(
                            line.kind,
                            LineKind::Header | LineKind::Hunk | LineKind::Binary
                        );
                    let width = if wide {
                        columns.saturating_mul(2)
                    } else {
                        columns
                    }
                    .max(1);
                    let mut left = 0;
                    for (pos, size) in units(&line.text, 0, metrics.tab) {
                        // A tab may exceed the whole pane. Give it one row
                        // rather than widening every other row or inserting
                        // an empty break in front of the first glyph.
                        if size != 0 && pos.column > left && pos.column + size - left > width {
                            if cancelled() {
                                return None;
                            }
                            entry.breaks[side].push(pos);
                            left = pos.column;
                        }
                    }
                }
                if entry.extra() > 0 {
                    result.count += entry.extra();
                    result.wraps.push(entry);
                }
            }
            result.count += 1;
        }
        Some(result)
    }

    /// Hide the routine, single-file Git preamble for reading. Keep metadata-only
    /// changes, rename and mode-change headers visible. Preserve original patch
    /// indexes and visual row identity, including wrapped preamble lines.
    pub fn fold_preamble(mut self, doc: &DiffDocument) -> Self {
        let Some(first) = doc.hunks().first() else {
            return self;
        };
        let span = first.header;
        if self.hidden == 0
            && !self.is_filtered()
            && (1..=8).contains(&span)
            && !doc.is_binary()
            && doc.issues().is_empty()
            && (0..span).all(|i| {
                doc.kind(i) == Some(LineKind::Header)
                    && doc.raw_line(i).is_some_and(|line| {
                        let routine = [
                            b"index ".as_slice(),
                            b"--- ",
                            b"+++ ",
                            b"new file mode ",
                            b"deleted file mode ",
                        ];
                        (i == 0 && line.starts_with(b"diff --git "))
                            || routine.iter().any(|p| line.starts_with(p))
                    })
            })
            && let Some(top) = self.locate(
                doc,
                TextPoint {
                    index: span,
                    byte: 0,
                },
            )
        {
            self.hidden = top;
        }
        self
    }

    /// Count of visual rows above the currently visible projection.
    pub fn hidden_prefix(&self) -> usize {
        self.hidden
    }
    pub fn len(&self) -> usize {
        self.count - self.hidden
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn is_filtered(&self) -> bool {
        self.filtered.is_some() && !self.folded
    }
    pub fn has_folds(&self) -> bool {
        self.folded
    }
    pub fn is_unified(&self) -> bool {
        self.unified
    }

    /// Compare logical source rows, not visual fragments. A filter may
    /// reveal additional text between unchanged endpoints when it closes.
    /// Ignore headers, padding, and edits belonging only to the other side.
    pub fn same_selected_rows(
        &self,
        next: &Self,
        doc: &DiffDocument,
        selection: crate::TextSelection,
    ) -> bool {
        let (a, b) = selection.ordered();
        if self.unified != next.unified
            || self.unified != (selection.side == crate::Side::Unified)
            || b.index >= doc.len()
        {
            return false;
        }
        if self.filtered.is_none() && next.filtered.is_none() {
            return true;
        }
        let (first, last) = if self.unified {
            (a.index, b.index)
        } else {
            let (Some(first), Some(last)) = (doc.split_index(a.index), doc.split_index(b.index))
            else {
                return false;
            };
            (first, last)
        };
        if last < first {
            return false;
        }
        let source = |row| {
            self.pane_source(doc, selection.side, row)
                .filter(|index| (a.index..=b.index).contains(index))
        };
        self.visible_logical(first, last)
            .filter_map(source)
            .eq(next.visible_logical(first, last).filter_map(source))
    }

    fn pane_source(&self, doc: &DiffDocument, side: Side, row: usize) -> Option<usize> {
        let index = if self.unified {
            row
        } else {
            doc.split_indices(row)?[usize::from(side == Side::Right)]?
        };
        doc.kind(index)?.is_source().then_some(index)
    }

    fn visible_logical(
        &self,
        first: usize,
        last: usize,
    ) -> impl DoubleEndedIterator<Item = usize> + '_ {
        let ids = self.filtered.as_deref().map(|rows| {
            let start = rows.partition_point(|&i| i < first);
            let end = rows.partition_point(|&i| i <= last);
            &rows[start..end]
        });
        (0..ids.map_or(last - first + 1, <[usize]>::len))
            .map(move |i| ids.map_or(first + i, |v| v[i]))
    }

    /// Source rows in the active pane, independent of soft wraps. With no
    /// starting row, seek the first (or last) visible source. Otherwise skip
    /// the starting row and seek its neighbour without wrapping at either end.
    pub fn adjacent_source(
        &self,
        doc: &DiffDocument,
        side: Side,
        from: Option<usize>,
        backwards: bool,
    ) -> Option<usize> {
        if self.unified != (side == Side::Unified) {
            return None;
        }
        let source = |row| self.pane_source(doc, side, row);
        let count = if self.unified {
            doc.len()
        } else {
            doc.split_len()
        };
        let (mut first, mut last) = (0, count.checked_sub(1)?);
        if let Some(index) = from {
            let row = if self.unified {
                index
            } else {
                doc.split_index(index)?
            };
            if source(row) != Some(index)
                || self.locate(doc, TextPoint { index, byte: 0 }).is_none()
            {
                return None;
            }
            if backwards {
                last = row.checked_sub(1)?;
            } else {
                first = row + 1;
            }
        }
        if first > last {
            return None;
        }
        // The preamble hidden by fold_preamble contains no source rows.
        // Filtering and folding already have a sorted logical-row index.
        let mut rows = self.visible_logical(first, last).filter_map(source);
        if backwards {
            rows.next_back()
        } else {
            rows.next()
        }
    }

    /// Return the logical row ID, the continuation number and the matching
    /// wrap record if this visual row belongs to a soft wrapped line.
    fn row(&self, visual: usize) -> Option<(usize, usize, Option<&Wrap>)> {
        let visual = visual.checked_add(self.hidden)?;
        if visual >= self.count {
            return None;
        }
        let n = self.wraps.partition_point(|w| w.first <= visual);
        let prev = n.checked_sub(1).and_then(|i| self.wraps.get(i));
        let (ordinal, part, entry) = match prev {
            Some(w) if visual - w.first <= w.extra() => (w.ordinal, visual - w.first, Some(w)),
            Some(w) => (w.ordinal + (visual - w.first - w.extra()), 0, None),
            None => (visual, 0, None),
        };
        let logical = if let Some(rows) = &self.filtered {
            *rows.get(ordinal)?
        } else {
            ordinal
        };
        Some((logical, part, entry))
    }

    pub fn indices(&self, doc: &DiffDocument, visual: usize) -> Option<[Option<usize>; 2]> {
        let (logical, part, wrap) = self.row(visual)?;
        let mut indices = if self.unified {
            [Some(logical), None]
        } else {
            doc.split_indices(logical)?
        };
        if let Some(w) = wrap {
            for (side, id) in indices.iter_mut().enumerate() {
                if part > w.breaks[side].len() {
                    *id = None;
                }
            }
        }
        Some(indices)
    }

    pub fn fragment(&self, visual: usize, right: bool, len: usize) -> Option<DisplaySlice> {
        let (_, part, entry) = self.row(visual)?;
        let Some(w) = entry else {
            return Some(DisplaySlice {
                bytes: 0..len,
                column: 0,
            });
        };
        let breaks = &w.breaks[usize::from(right)];
        let start = if part == 0 {
            Position::default()
        } else {
            *breaks.get(part - 1)?
        };
        let end = breaks.get(part).map_or(len, |p| p.byte);
        (start.byte <= end && end <= len).then_some(DisplaySlice {
            bytes: start.byte..end,
            column: start.column,
        })
    }

    pub fn locate(&self, doc: &DiffDocument, point: TextPoint) -> Option<usize> {
        if point.index >= doc.len() {
            return None;
        }
        let logical = if self.unified {
            point.index
        } else {
            doc.split_index(point.index)?
        };
        let ordinal = if let Some(rows) = &self.filtered {
            rows.binary_search(&logical).ok()?
        } else {
            logical
        };
        let n = self.wraps.partition_point(|w| w.ordinal <= ordinal);
        let prev = n.checked_sub(1).and_then(|i| self.wraps.get(i));
        let visual = match prev {
            Some(w) if w.ordinal == ordinal => {
                let right = !self.unified && doc.split_indices(logical)?[0] != Some(point.index);
                w.first + w.breaks[usize::from(right)].partition_point(|p| p.byte <= point.byte)
            }
            Some(w) => w.first + w.extra() + ordinal - w.ordinal,
            None => ordinal,
        };
        (visual < self.count)
            .then_some(visual)?
            .checked_sub(self.hidden)
    }
}

#[derive(Clone, Debug)]
struct Expansion {
    source: usize,
    rendered: Range<usize>,
    /// Extra UTF-8 bytes of the first visible symbol, if present.
    extra: usize,
}

/// A visible string plus a sparse map for tabs and control pictures. Clipboard
/// copy uses the source positions, never the spaces inserted for rendering.
#[derive(Debug)]
pub struct RenderedText {
    pub text: String,
    origin: Range<usize>,
    expansions: Vec<Expansion>,
}

impl RenderedText {
    pub fn new(text: &str, slice: &DisplaySlice) -> Option<Self> {
        Self::with_tabs(text, slice, TAB, false)
    }

    /// Decorate visible source bytes only. Spaces and tab arrows consume the
    /// same cells as the undecorated text and never reach clipboard content.
    pub fn with_tabs(
        text: &str,
        slice: &DisplaySlice,
        tab: usize,
        whitespace: bool,
    ) -> Option<Self> {
        let source = text.get(slice.bytes.clone())?;
        let mut output = Self {
            text: String::with_capacity(source.len()),
            origin: slice.bytes.clone(),
            expansions: vec![],
        };
        if !source.bytes().any(|b| b < 32 || (whitespace && b == b' ')) {
            output.text.push_str(source);
            return Some(output);
        }
        for (position, width) in units(source, slice.column, tab) {
            let c = source[position.byte..].chars().next()?;
            if c > ' ' || (!whitespace && c == ' ') {
                output.text.push(c);
                continue;
            }
            let start = output.text.len();
            let marker = match c {
                '\t' if whitespace => '→',
                '\t' => ' ',
                ' ' => '·',
                _ => char::from_u32(0x2400 + c as u32)?,
            };
            output.text.push(marker);
            if c == '\t' {
                output
                    .text
                    .extend(std::iter::repeat_n(' ', width.saturating_sub(1)));
            }
            output.expansions.push(Expansion {
                source: position.byte + slice.bytes.start,
                rendered: start..output.text.len(),
                extra: marker.len_utf8() - 1,
            });
        }
        Some(output)
    }

    /// Source offsets occupied by whitespace and control decorations.
    pub fn markers(&self) -> impl Iterator<Item = Range<usize>> + '_ {
        self.expansions
            .iter()
            .filter(|e| e.extra > 0)
            .map(|e| e.source..e.source + 1)
    }

    fn local(&self, byte: usize) -> usize {
        let n = self.expansions.partition_point(|e| e.source < byte);
        if n == 0 {
            byte - self.origin.start
        } else {
            let last = &self.expansions[n - 1];
            last.rendered.end + (byte - last.source - 1)
        }
    }

    pub fn local_range(&self, source: Range<usize>) -> Option<Range<usize>> {
        let start = source.start.max(self.origin.start);
        let end = source.end.min(self.origin.end);
        if end <= start {
            return None;
        }
        let clipped = self.local(start)..self.local(end);
        self.text.get(clipped.clone()).map(|_| clipped)
    }

    pub fn source_byte(&self, display: usize) -> usize {
        let pos = self.text.floor_char_boundary(display.min(self.text.len()));
        let n = self.expansions.partition_point(|e| e.rendered.start < pos);
        if n == 0 {
            return self.origin.start + self.text.floor_char_boundary(pos);
        }
        let e = &self.expansions[n - 1];
        if pos < e.rendered.end {
            let cells = e.rendered.len() - e.extra;
            let passed = (pos - e.rendered.start).saturating_sub(e.extra);
            e.source + usize::from(passed >= cells.div_ceil(2))
        } else {
            e.source + 1 + (self.text.floor_char_boundary(pos) - e.rendered.end)
        }
    }
}

#[cfg(test)]
mod tests;
