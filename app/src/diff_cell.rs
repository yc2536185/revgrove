//! Render one visible Diff row. The shaped text and its hit map share the
//! same clipped string, so mouse selection works across tabs and wide glyphs.

use super::*;
use revgrove_diff::{
    DiffLine, DisplaySlice, LineEnding, LineKind, RenderedText, SyntaxKind, SyntaxToken,
};
use std::{ops::Range, rc::Rc};

fn ending_caption(ending: LineEnding, new_context: bool) -> &'static str {
    match (ending, new_context) {
        (LineEnding::Lf, false) => "LF",
        (LineEnding::Crlf, false) => "CRLF",
        (LineEnding::Missing, false) => "EOF",
        (LineEnding::Lf, true) => "新 LF",
        (LineEnding::Crlf, true) => "新 CRLF",
        (LineEnding::Missing, true) => "新 EOF",
    }
}

pub(super) struct Frame<'a> {
    pub tab: &'a Tab,
    pub doc: &'a DiffDocument,
    pub rows: &'a ViewRows,
    pub prepared: Option<&'a PreparedView>,
    pub p: Colors,
    pub light: bool,
}

impl Frame<'_> {
    pub fn row(&self, visual: usize, cx: &Context<Shell>) -> Div {
        let mut result = row().h(px(self.tab.diff.row_height())).w_full();
        let Some([left, right]) = self.rows.indices(self.doc, visual) else {
            return result;
        };
        let across = self.rows.is_unified()
            || left
                .and_then(|i| self.doc.kind(i))
                .is_some_and(LineKind::spans_split);
        if across {
            result = result.child(self.cell(visual, Side::Unified, left, cx));
        } else {
            result = result
                .relative()
                .child(self.cell(visual, Side::Left, left, cx))
                .child(self.cell(visual, Side::Right, right, cx))
                .children(
                    self.tab
                        .divider_grip(visual + self.rows.hidden_prefix(), self.p, cx),
                );
        }
        result.on_scroll(cx.listener(|s, e: &ScrollEvent, _, cx| {
            let cell = s.tabs[s.active].diff.cell_width();
            let (x, y) = match e.delta {
                ScrollDelta::Pixels(p) => (f32::from(p.x), f32::from(p.y)),
                ScrollDelta::Lines(p) => (p.x * cell * 4., p.y * cell * 4.),
            };
            let t = &mut s.tabs[s.active];
            if !t.diff.wrap && (e.modifiers.shift || x.abs() > y.abs()) {
                if t.diff.panel == Panel::Jump {
                    cx.stop_propagation();
                    return;
                }
                let amount = if x.abs() > y.abs() { x } else { y };
                t.scroll_columns(-amount);
                cx.stop_propagation();
                cx.notify();
            }
        }))
    }

    fn cell(
        &self,
        visual: usize,
        side: Side,
        id: Option<usize>,
        cx: &Context<Shell>,
    ) -> AnyElement {
        let p = self.p;
        let style = self.tab.diff.style;
        let cell = self.tab.diff.cell_width();
        let base = row()
            .when(side == Side::Left, |d| {
                d.w(relative(self.tab.diff.split_fraction()))
                    .flex_shrink_0()
            })
            .when(side != Side::Left, |d| d.flex_1())
            .h_full()
            .min_w_0()
            .overflow_hidden()
            .border_r_1()
            .border_color(rgb(p.line))
            .font_family("Consolas")
            .text_size(px(f32::from(style.font_size)));
        let request = self.tab.key(Scope::File);
        let Some(index) = id else {
            let base = if let Some(edge) = &self.tab.diff.edge {
                edge.capture(base, visual, side, None)
            } else {
                base
            };
            return base
                .bg(rgb(p.panel))
                .on_mouse_move(cx.listener(move |s, e: &MouseMoveEvent, _, cx| {
                    let Some(tab) = s
                        .tabs
                        .get_mut(s.active)
                        .filter(|t| t.key(Scope::File) == request)
                    else {
                        return;
                    };
                    if e.dragging() && tab.extend_padding(visual, side) {
                        cx.notify();
                    }
                }))
                .into_any_element();
        };
        let line = if let Some(view) = self.prepared {
            view.metrics.line(self.doc, index)
        } else if self
            .doc
            .display_bytes(index)
            .is_some_and(|b| b.len() > 4096)
        {
            return base
                .bg(rgb(p.panel))
                .text_color(rgb(p.dim))
                .child("正在定位长行…")
                .into_any_element();
        } else {
            self.doc.line_encoded(index, self.tab.encoding)
        };
        let Some(line) = line else {
            return base.into_any_element();
        };
        let (bg, fg) = match line.kind {
            LineKind::Addition => (p.add, p.green),
            LineKind::Deletion => (p.del, p.red),
            LineKind::Hunk => (p.sel, p.accent),
            LineKind::Context => (p.bg, p.dim),
            _ => (p.panel, p.dim),
        };
        let wrapped = self.prepared.is_some_and(|v| v.plan.wrap.is_some());
        let (slice, shift) = if wrapped {
            let Some(slice) = self
                .rows
                .fragment(visual, side == Side::Right, line.text.len())
            else {
                return base.into_any_element();
            };
            (slice, 0.)
        } else {
            let offset = if self.tab.preview_scroll().is_some() {
                0.
            } else {
                self.tab.offset
            };
            let left = (offset / cell) as usize;
            let width = self.tab.diff.pane_columns(side).max(24);
            let cols = left.saturating_sub(12)..left + width + 24;
            let slice = if let Some(view) = self.prepared {
                view.metrics.window(index, &line.text, cols)
            } else {
                TextMetrics::default().window(index, &line.text, cols)
            };
            let shift = left.saturating_sub(slice.column) as f32 * cell + offset % cell;
            (slice, shift)
        };
        let continuation = wrapped && slice.bytes.start > 0;
        let selected = self.tab.diff.row_side.is_none_or(|s| {
            s == Side::Unified
                || s == side
                || (side == Side::Unified && self.tab.row_in_pane(index))
        }) && self
            .tab
            .reading_rows()
            .is_some_and(|(a, b)| a <= index && index <= b);
        let current = self.tab.diff.cursor.is_some_and(|c| {
            c.index == index && (slice.bytes.contains(&c.byte) || (c.byte == 0 && !continuation))
        });
        let tabs = self
            .prepared
            .map_or(usize::from(style.tab_width), |v| v.metrics.tab_width());
        let Some(rendered) = RenderedText::with_tabs(&line.text, &slice, tabs, style.whitespace)
        else {
            return base.into_any_element();
        };
        let colors = self.styles(&line, side, &slice, &rendered);
        let text = StyledText::new(rendered.text.clone()).with_highlights(colors);
        let probe = HitMap {
            text: Rc::new(rendered),
            layout: text.layout().clone(),
            shift,
            index,
            side,
        };
        let press = probe.clone();
        let context = probe.clone();
        let number = |n: Option<u32>| {
            div()
                .w(px(GUTTER))
                .flex_shrink_0()
                .text_right()
                .pr_2()
                .text_color(rgb(if current { p.accent } else { p.dim }))
                .text_size(px(12.))
                .child(if continuation {
                    String::new()
                } else {
                    n.map(|n| n.to_string()).unwrap_or_default()
                })
        };
        let body = matches!(
            line.kind,
            LineKind::Addition | LineKind::Deletion | LineKind::Context
        );
        let base = if body && let Some(edge) = &self.tab.diff.edge {
            edge.capture(base, visual, side, Some(&probe))
        } else {
            base
        };
        // A single column has no right-hand pane to identify the source
        // of a filtered context ending or its separate Git EOF annotation.
        let new_context = side == Side::Unified
            && self.doc.is_display_only()
            && match line.kind {
                LineKind::Context => true,
                LineKind::NoNewline => {
                    self.doc.kind(index.saturating_sub(1)) == Some(LineKind::Context)
                }
                _ => false,
            };
        let ending = (style.endings
            && body
            && slice.bytes.end == line.text.len()
            && (!slice.bytes.is_empty() || line.text.is_empty()))
        .then(|| self.doc.line_ending_on(index, side))
        .flatten();
        let context_button = self
            .prepared
            .filter(|_| {
                self.tab.diff.panel == Panel::Closed && !continuation && line.kind == LineKind::Hunk
            })
            .and_then(|view| {
                let n = view.contexts.hidden_count(index);
                (n > 0).then(|| (n, self.tab.diff.folded.binary_search(&index).is_ok()))
            });
        let gap = self
            .prepared
            .filter(|_| line.kind == LineKind::Context && !continuation)
            .and_then(|v| v.folds.after(index));
        let raw_visual = visual + self.rows.hidden_prefix();
        let flash = self.tab.jump_flash(index, side);
        let fill = if selected { p.badge } else { bg };
        crate::probe::instrument(
            base.id(("diff-cell", raw_visual * 3 + side as usize)),
            &("diff-cell", raw_visual * 3 + side as usize).into(),
        )
        .when(
            !continuation && matches!(line.kind, LineKind::Deletion | LineKind::NoNewline),
            |cell| crate::probe::diff_boundary(cell, self.doc, &line, side),
        )
        .when(flash, |cell| self.tab.time_jump_highlight(cell, cx))
        .when(flash && !continuation, |cell| {
            let lane = match side {
                Side::Left => "jump-flash-left",
                Side::Right => "jump-flash-right",
                Side::Unified => "jump-flash-unified",
            };
            crate::probe::instrument(cell, &(lane, index + 1).into())
        })
        .bg(rgb(if flash {
            // Mix a quarter of the accent into the existing row color,
            // retaining the delta and the selected row's own background.
            let average = |a: u32, b: u32| ((a & 0xfefefe) >> 1) + ((b & 0xfefefe) >> 1);
            average(fill, average(fill, p.accent))
        } else {
            fill
        }))
        .border_l_2()
        .border_color(rgb(if flash || current || selected {
            p.accent
        } else {
            p.line
        }))
        .when_some(context_button, |d, (n, closed)| {
            d.child(
                btn(("diff-fold", index), p, closed)
                    .w(px(GUTTER * 2.))
                    .h(px(self.tab.diff.row_height() - 2.))
                    .text_size(px(11.))
                    .py_0()
                    .px_1()
                    .child(if closed {
                        format!("展开 {n} 行")
                    } else {
                        format!("折叠 {n} 行")
                    })
                    .tooltip(tip("只切换此差异块中已有的上下文。折叠时禁用局部暂存。", p))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.tabs[s.active].toggle_context(index);
                        cx.stop_propagation();
                        cx.notify();
                    })),
            )
        })
        .when(context_button.is_none() && side != Side::Right, |d| {
            d.child(number(line.old_lineno))
        })
        .when(context_button.is_none() && side != Side::Left, |d| {
            d.child(number(line.new_lineno))
        })
        .when_some(gap, |d, (header, n)| {
            d.child(
                btn(("diff-expand", index * 3 + side as usize), p, true)
                    .w(px(18.))
                    .h(px(self.tab.diff.row_height() - 2.))
                    .p_0()
                    .text_size(px(12.))
                    .child("⋯")
                    .tooltip(tip(format!("展开此行后的 {n} 行上下文"), p))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.tabs[s.active].toggle_context(header);
                        cx.stop_propagation();
                        cx.notify();
                    })),
            )
        })
        .when(gap.is_none(), |d| {
            d.child(
                div()
                    .w(px(18.))
                    .flex_shrink_0()
                    .text_color(rgb(fg))
                    .child(if continuation {
                        "↪"
                    } else if new_context && line.kind == LineKind::NoNewline {
                        "新"
                    } else {
                        line.kind.prefix()
                    }),
            )
        })
        .child(
            div().flex_1().overflow_hidden().cursor_text().child(
                div()
                    .whitespace_nowrap()
                    .relative()
                    .left(px(-shift))
                    .text_color(rgb(if body { p.text } else { fg }))
                    .flex()
                    .items_center()
                    .child(div().flex_shrink_0().child(text))
                    .when_some(ending, |d, eol| {
                        d.child(
                            div()
                                .id(("diff-ending", raw_visual * 3 + side as usize))
                                .relative()
                                .flex_shrink_0()
                                .ml_1()
                                .px_1()
                                .text_size(px(10.))
                                .rounded(px(3.))
                                .bg(rgb(p.panel))
                                .text_color(rgb(if eol == LineEnding::Missing {
                                    p.accent
                                } else {
                                    p.dim
                                }))
                                .child(ending_caption(eol, new_context))
                                .when(line.kind == LineKind::Context, |badge| {
                                    let (tag, number) = match side {
                                        Side::Left => ("diff-eol-left", line.old_lineno),
                                        Side::Right => ("diff-eol-right", line.new_lineno),
                                        Side::Unified if new_context => {
                                            ("diff-eol-new", line.new_lineno)
                                        }
                                        Side::Unified => ("diff-eol-unified", line.new_lineno),
                                    };
                                    crate::probe::instrument(
                                        badge,
                                        &(tag, number.unwrap_or_default() as usize).into(),
                                    )
                                }),
                        )
                    }),
            ),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                let Some(tab) = s
                    .tabs
                    .get_mut(s.active)
                    .filter(|t| t.key(Scope::File) == request && t.diff.panel != Panel::Jump)
                else {
                    return;
                };
                press.begin(tab, e);
                if s.notice == selection::CHANGED_ROWS {
                    s.notice.clear();
                }
                s.focus.focus(w, cx);
                s.track_reading_drag(e.position, w, cx);
                cx.notify();
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                if !body
                    || !s.tabs.get(s.active).is_some_and(|t| {
                        t.key(Scope::File) == request && t.diff.panel != Panel::Jump
                    })
                {
                    return;
                }
                let point = context.point(context.local_byte(e.position));
                s.show_reader_menu(Some((side, point)), Some(e.position), w, cx);
                cx.stop_propagation();
            }),
        )
        .on_mouse_move(cx.listener(move |s, e: &MouseMoveEvent, _, cx| {
            let Some(tab) = s
                .tabs
                .get_mut(s.active)
                .filter(|t| t.key(Scope::File) == request)
            else {
                return;
            };
            if e.dragging() && tab.diff.dragging.is_some() && probe.extend(tab, e.position) {
                cx.notify();
            }
        }))
        .into_any_element()
    }

    fn styles(
        &self,
        line: &DiffLine<'_>,
        side: Side,
        slice: &DisplaySlice,
        rendered: &RenderedText,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let d = &self.tab.diff;
        let selection = d
            .selection
            .filter(|s| line.kind.is_source() || s.anchor.index == s.head.index)
            .and_then(|s| s.on_row(line.index, side, line.text.len()));
        let tokens = if let Some(view) = self.prepared.filter(|_| !d.plain) {
            view.syntax
                .tokens(line.index, line.kind, side, &line.text, slice.bytes.clone())
        } else {
            vec![]
        };
        let inline = if d.style.inline && line.kind.is_change() {
            self.doc.word_highlights(line.index, self.tab.encoding)
        } else {
            vec![]
        };
        let hits = self
            .prepared
            .filter(|view| self.tab.is_live_search(&view.plan))
            .and_then(|view| view.results.as_ref())
            .map(|m| m.in_range(line.index, &line.text, slice.bytes.clone()))
            .unwrap_or_default();
        compose(
            rendered,
            &tokens,
            &inline,
            &hits,
            selection,
            d.hit.as_ref().map(|h| h.ordinal),
            line.kind,
            self.light,
        )
    }
}

#[derive(Clone)]
pub(super) struct HitMap {
    text: Rc<RenderedText>,
    layout: TextLayout,
    shift: f32,
    index: usize,
    side: Side,
}

impl HitMap {
    fn local_byte(&self, mut pos: Point<Pixels>) -> usize {
        if self.text.text.is_empty() {
            return 0;
        }
        if let Some(origin) = self.layout.position_for_index(0) {
            pos.y = origin.y + px(5.);
        }
        self.layout
            .index_for_position(pos)
            .unwrap_or_else(|i| i)
            .min(self.text.text.len())
    }
    fn point(&self, byte: usize) -> TextPoint {
        TextPoint {
            index: self.index,
            byte: self.text.source_byte(byte),
        }
    }
    fn begin(&self, tab: &mut Tab, event: &MouseDownEvent) {
        let margin = self
            .layout
            .position_for_index(0)
            .is_some_and(|p| event.position.x < p.x + px(self.shift));
        let point = self.point(self.local_byte(event.position));
        tab.begin_reading(
            point,
            self.side,
            margin,
            event.modifiers.shift,
            event.click_count,
        );
    }
    pub(super) fn extend(&self, tab: &mut Tab, position: Point<Pixels>) -> bool {
        tab.extend_reading(self.side, self.point(self.local_byte(position)))
    }
}

fn foreground(kind: SyntaxKind, light: bool) -> u32 {
    use SyntaxKind::*;
    let (dark, day) = match kind {
        Keyword => (0xdca2f0, 0x80399a),
        Type => (0x69d5ca, 0x086963),
        Function => (0x8cc8ff, 0x095d9b),
        String => (0xe4bc94, 0x8a4115),
        Escape => (0xff9ba9, 0xa22f5c),
        Number => (0xadcff0, 0x1b5b9b),
        Constant => (0xf6c978, 0x895000),
        Property => (0x9bcbeb, 0x145e8e),
        Comment | Documentation => (0x98b796, 0x4e6c43),
        Directive => (0xe6a6c8, 0x913267),
        Operator => (0xafbbca, 0x47586a),
        Heading | Link => (0x84bcff, 0x135aa3),
        Code => (0x67d5bc, 0x076550),
        Emphasis | PlainText => (0xe3e9f2, 0x263244),
    };
    if light { day } else { dark }
}

// GPUI expects sorted, disjoint text runs. Keep syntax foreground separate
// from inline, search and drag backgrounds. The last layer wins overlaps.
#[allow(clippy::too_many_arguments)]
fn compose(
    rendered: &RenderedText,
    tokens: &[SyntaxToken],
    inline: &[Range<usize>],
    matches: &[SearchMatch],
    selection: Option<Range<usize>>,
    current: Option<usize>,
    kind: LineKind,
    light: bool,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut edges = Vec::new();
    let markers = rendered.markers().collect::<Vec<_>>();
    for r in tokens
        .iter()
        .map(|t| &t.range)
        .chain(inline)
        .chain(&markers)
        .chain(matches.iter().map(|m| &m.range))
        .chain(selection.as_ref())
    {
        edges.extend([r.start, r.end]);
    }
    edges.sort_unstable();
    edges.dedup();
    let mut runs = Vec::<(Range<usize>, HighlightStyle)>::new();
    for points in edges.windows(2) {
        let byte = points[0];
        let Some(range) = rendered.local_range(byte..points[1]) else {
            continue;
        };
        let mut style = HighlightStyle::default();
        if let Some(token) = tokens
            .get(tokens.partition_point(|t| t.range.end <= byte))
            .filter(|t| t.range.contains(&byte))
        {
            style.color = Some(rgb(foreground(token.kind, light)).into());
            if matches!(
                token.kind,
                SyntaxKind::Heading | SyntaxKind::Emphasis | SyntaxKind::Documentation
            ) {
                style.font_weight = Some(FontWeight::SEMIBOLD);
            }
        }
        if markers
            .get(markers.partition_point(|r| r.end <= byte))
            .is_some_and(|r| r.contains(&byte))
        {
            style.color = Some(rgb(if light { 0x73869b } else { 0x8795aa }).into());
        }
        if inline.iter().any(|span| span.contains(&byte)) {
            style.background_color = Some(
                rgba(if kind == LineKind::Addition {
                    0x2aa97258
                } else {
                    0xe3546958
                })
                .into(),
            );
        }
        if let Some(hit) = matches
            .get(matches.partition_point(|m| m.range.end <= byte))
            .filter(|m| m.range.contains(&byte))
        {
            let color = if Some(hit.ordinal) == current {
                0xffae51
            } else {
                0xf3de90
            };
            style.background_color = Some(rgb(color).into());
            style.color = Some(rgb(0x332308).into());
        }
        if selection.as_ref().is_some_and(|s| s.contains(&byte)) {
            style.background_color = Some(rgb(if light { 0x2265b1 } else { 0x295e99 }).into());
            style.color = Some(rgb(0xffffff).into());
        }
        if style == HighlightStyle::default() {
            continue;
        }
        if let Some((prev, old)) = runs.last_mut()
            && *old == style
            && prev.end == range.start
        {
            prev.end = range.end;
        } else {
            runs.push((range, style));
        }
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::{
        DisplaySlice, LineEnding, LineKind, RenderedText, SearchMatch, SyntaxKind, SyntaxToken,
        compose, ending_caption, rgb,
    };
    #[test]
    fn unified_filtered_context_identifies_the_new_ending() {
        for (ending, ordinary, new) in [
            (LineEnding::Lf, "LF", "新 LF"),
            (LineEnding::Crlf, "CRLF", "新 CRLF"),
            (LineEnding::Missing, "EOF", "新 EOF"),
        ] {
            assert_eq!(ending_caption(ending, false), ordinary);
            assert_eq!(ending_caption(ending, true), new);
        }
    }

    #[test]
    fn nested_ink_layers_produce_sorted_disjoint_utf8_runs() {
        let source = "a\t变量42";
        let rendered = RenderedText::new(
            source,
            &DisplaySlice {
                bytes: 0..source.len(),
                column: 0,
            },
        )
        .unwrap();
        let code = [SyntaxToken {
            range: 2..8,
            kind: SyntaxKind::Property,
        }];
        let hits = [SearchMatch {
            index: 0,
            ordinal: 1,
            range: 5..10,
        }];
        let runs = compose(
            &rendered,
            &code,
            std::slice::from_ref(&(1..8)),
            &hits,
            Some(5..8),
            Some(1),
            LineKind::Addition,
            false,
        );
        assert_eq!(runs.len(), 4);
        let mut end = 0;
        for (r, _) in &runs {
            assert!(r.start >= end);
            assert!(rendered.text.get(r.clone()).is_some());
            end = r.end;
        }
        assert_eq!(runs[2].1.background_color, Some(rgb(0x295e99).into()));
        assert_eq!(runs[3].1.background_color, Some(rgb(0xffae51).into()));
    }

    #[test]
    fn regex_highlights_clip_variable_length_unicode_matches_to_the_visible_fragment() {
        use revgrove_diff::{DiffDocument, DiffEncoding, SearchIndex, SearchOptions};
        let source = "甲\t测量123,测量9尾";
        let doc = DiffDocument::parse(source.as_bytes().to_vec());
        let index = SearchIndex::build(
            &doc,
            DiffEncoding::Utf8,
            r"测量\d+",
            SearchOptions {
                regex: true,
                ..Default::default()
            },
            || false,
        )
        .unwrap();
        let bytes = "甲\t测".len()..source.len() - "9尾".len();
        let hits = index.in_range(0, source, bytes.clone());
        let rendered = RenderedText::new(source, &DisplaySlice { bytes, column: 0 }).unwrap();
        let runs = compose(
            &rendered,
            &[],
            &[],
            &hits,
            None,
            Some(1),
            LineKind::Addition,
            false,
        );
        assert_eq!(runs.len(), 2);
        assert_eq!(&rendered.text[runs[0].0.clone()], "量123");
        assert_eq!(runs[0].1.background_color, Some(rgb(0xf3de90).into()));
        assert_eq!(&rendered.text[runs[1].0.clone()], "测量");
        assert_eq!(runs[1].1.background_color, Some(rgb(0xffae51).into()));
    }
}
