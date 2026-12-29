//! Character and gutter drags are read-only, even across hidden or padded
//! rows. Only an explicit row click (or the existing Shift row gesture) sets
//! the writable anchor and current line.
use super::*;
use unicode_segmentation::UnicodeSegmentation;

mod keyboard;
use keyboard::Motion;

pub(super) const CHANGED_ROWS: &str = "选区内的可见行已变化，已清除旧选区。请重新选择后复制。";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Drag {
    Text,
    Lines,
}

impl Tab {
    /// Only a deliberate click/drag in this pane starts a text selection.
    /// A find result, jump or history focus must not claim Shift+Up/Down.
    pub(super) fn selection_shortcut(
        &self,
        event: &KeyDownEvent,
        focused: impl FnOnce() -> bool,
    ) -> Option<Motion> {
        let key = &event.keystroke;
        let m = key.modifiers;
        let motion = Motion::shortcut(&key.key, m.control, m.shift)?;
        if m.alt
            || m.platform
            || m.function
            || event.prefer_character_input
            || key.key_char.is_some()
        {
            return None;
        }
        let selection = self.diff.selection?;
        let doc = self.patch.as_ref()?;
        (focused()
            && !self.showing_commit_details()
            && !self.history_popup_open()
            && (self.show_local || self.marked_rows().is_none())
            && self.paged.is_none()
            && self.media.is_none()
            && self.inspecting.is_none()
            && self.diff.panel != Panel::Jump
            && !self.diff.reader_dragging()
            && !self.diff.selection_invalidated
            && self.diff.cursor == Some(selection.head)
            && doc.kind(selection.anchor.index)?.is_source()
            && doc.kind(selection.head.index)?.is_source())
        .then_some(motion)
    }

    pub(super) fn apply_reader_motion(&mut self, motion: Motion, unified: bool) -> bool {
        let (Some(doc), Some(view), Some(selected)) =
            (&self.patch, &self.diff.ready, self.diff.selection)
        else {
            return false;
        };
        // Keep the key in this pane during reflow. Neither the obsolete
        // projection nor a history row may receive an extension intended
        // for the new layout.
        if self.diff.pending.is_some() || self.changing_context() || self.plan(unified) != view.plan
        {
            return false;
        }
        let Some((next, goal)) = motion.apply(
            doc,
            &view.metrics,
            &view.rows,
            selected,
            self.diff.selection_column,
        ) else {
            return false;
        };
        self.set_readonly_text(next);
        self.diff.selection_column = goal;
        if motion != Motion::All {
            self.scroll_to_text(next.head, ScrollStrategy::Nearest);
        }
        true
    }

    /// FileMenu has already validated its document, view and exact selection.
    /// Resolve the two endpoints just once, using the same path as Ctrl+A.
    pub(crate) fn select_visible_source(&mut self, unified: bool, start: Instant) {
        if self.apply_reader_motion(Motion::All, unified) {
            self.trace_reader_selection(start, "diff-select-visible", None);
        }
    }

    pub(super) fn clear_if_new_rows(&mut self, next: &ViewRows) -> bool {
        let (Some(view), Some(doc)) = (&self.diff.ready, &self.patch) else {
            return false;
        };
        if std::ptr::eq(view.rows.as_ref(), next) {
            return false;
        }
        // Esc can close Find without toggling Filter. A click in that
        // read-only view must not acquire a write anchor on the next frame.
        let filtered_click = self.line.is_some() && view.rows.is_filtered() && !next.is_filtered();
        let changed_text = self.diff.selection.is_some_and(|selected| {
            selected.anchor != selected.head && !view.rows.same_selected_rows(next, doc, selected)
        });
        if !filtered_click && !changed_text {
            return false;
        }
        self.line = None;
        self.anchor = None;
        self.diff.selection = None;
        self.diff.selection_column = None;
        self.diff.dragging = None;
        self.diff.edge = None;
        self.diff.row_side = None;
        self.diff.row_ambiguous = true;
        self.diff.hit = None;
        // Ctrl+C must not fall through to the selected history commit's ID.
        self.diff.selection_invalidated = true;
        true
    }

    pub(super) fn has_reader_selection(&self) -> bool {
        let active = self.reading_rows().is_some()
            || self.diff.selection.is_some_and(|s| s.head != s.anchor)
            || self.diff.hit.is_some();
        active
            && self
                .diff
                .cursor
                .or_else(|| self.line.map(|index| TextPoint { index, byte: 0 }))
                .and_then(|p| self.patch.as_ref()?.kind(p.index))
                .is_some_and(|k| k.is_source())
    }

    /// The initial down event can become a row click only if the gesture
    /// stays in this pane. Preserve any text already selected on the source
    /// side so that dragging back can continue from the original anchor.
    pub(super) fn cancel_drag_row(&mut self) -> bool {
        if self.diff.dragging.is_none() || self.line.is_none() {
            return false;
        }
        self.line = None;
        self.anchor = None;
        self.diff.row_ambiguous = true;
        true
    }

    fn source_end(&self, index: usize) -> Option<TextPoint> {
        let line = self.reading_line(index)?;
        line.kind.is_source().then_some(TextPoint {
            index,
            byte: line.text.len(),
        })
    }

    pub(super) fn full_lines(&self, side: Side, from: usize, to: usize) -> Option<TextSelection> {
        let start = |index| TextPoint { index, byte: 0 };
        let (anchor, head) = if from <= to {
            (start(from), self.source_end(to)?)
        } else {
            (self.source_end(from)?, start(to))
        };
        Some(TextSelection { side, anchor, head })
    }

    pub(super) fn set_readonly_text(&mut self, selection: TextSelection) {
        self.diff.selection_invalidated = false;
        self.diff.selection_column = None;
        self.anchor = None;
        self.line = None;
        self.diff.hit = None;
        self.diff.cursor = Some(selection.head);
        self.diff.row_side = Some(selection.side);
        self.diff.row_ambiguous = true;
        self.diff.selection = Some(selection);
    }

    pub(super) fn begin_reading(
        &mut self,
        point: TextPoint,
        side: Side,
        margin: bool,
        shift: bool,
        clicks: usize,
    ) {
        self.diff.selection_invalidated = false;
        self.diff.selection_column = None;
        self.diff.dragging = None;
        self.diff.edge = None;
        if shift
            && let Some(current) = self.diff.selection
            && current.head != current.anchor
        {
            // A text drag can be continued by scrolling and Shift-clicking
            // another visible source row, but it must never migrate panes.
            if current.side == side
                && self
                    .patch
                    .as_ref()
                    .and_then(|d| d.kind(point.index))
                    .is_some_and(|kind| kind.is_source())
            {
                let next = if margin {
                    self.full_lines(side, current.anchor.index, point.index)
                } else {
                    Some(TextSelection {
                        head: point,
                        ..current
                    })
                };
                if let Some(next) = next {
                    self.set_readonly_text(next);
                }
            }
            return;
        }
        self.diff.hit = None;
        self.diff.cursor = Some(point);
        self.diff.selection = None;
        self.set_row_selection(point.index, side, shift);
        if shift {
            return;
        }
        let body = self
            .patch
            .as_ref()
            .and_then(|d| d.kind(point.index))
            .is_some_and(|kind| kind.is_source());
        if body && (clicks >= 3 || (margin && clicks >= 2)) {
            if let Some(full) = self.full_lines(side, point.index, point.index) {
                self.set_readonly_text(full);
            }
            return;
        }
        if !margin
            && clicks >= 2
            && let Some(line) = self.reading_line(point.index)
            && let Some((start, word)) = line
                .text
                .split_word_bound_indices()
                .find(|(start, text)| *start <= point.byte && point.byte < *start + text.len())
        {
            self.set_readonly_text(TextSelection {
                side,
                anchor: TextPoint {
                    index: point.index,
                    byte: start,
                },
                head: TextPoint {
                    index: point.index,
                    byte: start + word.len(),
                },
            });
            return;
        }
        self.diff.dragging = Some(if margin && body {
            Drag::Lines
        } else {
            Drag::Text
        });
        self.diff.selection = Some(TextSelection {
            side,
            anchor: point,
            head: point,
        });
    }

    pub(super) fn extend_reading(&mut self, side: Side, point: TextPoint) -> bool {
        let (Some(selection), Some(drag)) = (self.diff.selection, self.diff.dragging) else {
            return false;
        };
        if selection.side != side
            || (selection.anchor.index != point.index
                && !self
                    .patch
                    .as_ref()
                    .and_then(|d| d.kind(point.index))
                    .is_some_and(|kind| kind.is_source()))
        {
            return self.cancel_drag_row();
        }
        let next = match drag {
            Drag::Text => TextSelection {
                head: point,
                ..selection
            },
            Drag::Lines => {
                let Some(lines) = self.full_lines(side, selection.anchor.index, point.index) else {
                    return false;
                };
                lines
            }
        };
        if next == selection {
            return false;
        }
        self.set_readonly_text(next);
        true
    }

    /// A split row can be blank because the opposite pane has more rows or
    /// wrapped fragments. Snap to the last real boundary on the anchor side.
    /// Inspect only the viewport, not an arbitrarily long run of blank rows.
    pub(super) fn extend_padding(&mut self, visual: usize, side: Side) -> bool {
        let (Some(sel), Some(view), Some(doc)) =
            (self.diff.selection, &self.diff.ready, &self.patch)
        else {
            return false;
        };
        if sel.side != side || self.diff.dragging.is_none() || view.rows.is_unified() {
            return self.cancel_drag_row();
        }
        let Some(anchor) = view.rows.locate(doc, sel.anchor) else {
            return false;
        };
        let down = visual > anchor;
        let right = side == Side::Right;
        let height = f32::from(self.diff_scroll.0.borrow().base_handle.bounds().size.height);
        let limit = (height / self.diff.row_height()).ceil() as usize + 2;
        for delta in 1..=limit {
            let next = if down {
                visual.checked_sub(delta)
            } else {
                visual.checked_add(delta)
            };
            let Some(row) = next else { break };
            let Some(ids) = view.rows.indices(doc, row) else {
                break;
            };
            let Some(index) = ids[usize::from(right)] else {
                continue;
            };
            let Some(line) = self.reading_line(index) else {
                continue;
            };
            if !line.kind.is_source() {
                continue;
            }
            let Some(fragment) = view.rows.fragment(row, right, line.text.len()) else {
                continue;
            };
            let byte = if down {
                fragment.bytes.end
            } else {
                fragment.bytes.start
            };
            return self.extend_reading(side, TextPoint { index, byte });
        }
        self.cancel_drag_row()
    }

    pub(super) fn trace_drag(&self, start: Instant) {
        if let Some(drag) = self.diff.dragging {
            self.trace_reader_selection(start, "diff-drag", Some(drag));
        }
    }

    fn trace_reader_selection(&self, start: Instant, tag: &str, drag: Option<Drag>) {
        if std::env::var_os("REVGROVE_TIMINGS").is_none() {
            return;
        }
        if let Some(selection) = self.diff.selection {
            let (a, b) = selection.ordered();
            let mode = drag.map_or_else(String::new, |value| format!(" mode={value:?}"));
            trace(
                start,
                &format!(
                    "{tag}{mode} side={:?} source={}.{}..{}.{} writable={}",
                    selection.side,
                    a.index,
                    a.byte,
                    b.index,
                    b.byte,
                    self.selection().is_some()
                ),
            );
            // Allow the isolated fixture to verify the exact copy string,
            // without logging source text or touching the system clipboard.
            #[cfg(feature = "ui-diagnostics")]
            if std::env::var_os("REVGROVE_DIAGNOSTICS_DIR").is_some()
                && self
                    .patch
                    .as_ref()
                    .is_some_and(|doc| doc.raw().len() <= 1024 * 1024)
                && let Some(text) = self.clipboard_text()
            {
                let check = text.bytes().fold(0_u32, |sum, b| {
                    sum.wrapping_mul(131).wrapping_add(u32::from(b))
                });
                trace(
                    start,
                    &format!(
                        "{tag}-copy bytes={} tabs={} crlf={} check={check}",
                        text.len(),
                        text.matches('\t').count(),
                        text.matches("\r\n").count()
                    ),
                );
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::{
        Arc, Change, DiffDocument, DiffTarget, Drag, Motion, Panel, PreparedView, Side, Tab,
        TextPoint,
    };
    use gpui::{KeyDownEvent, Keystroke, Modifiers};

    fn source(index: usize, byte: usize) -> TextPoint {
        TextPoint { index, byte }
    }

    fn prepared(text: &str, unified: bool, wrap: bool) -> Tab {
        let doc = Arc::new(DiffDocument::parse(text.as_bytes().to_vec()));
        assert!(doc.issues().is_empty());
        let mut tab = Tab {
            file: Some(0),
            files: vec![Change {
                path: "sample.rs".into(),
                old_path: None,
                index: 'M',
                worktree: 'M',
            }],
            target: Some(DiffTarget::Worktree),
            patch: Some(doc.clone()),
            ..Default::default()
        };
        tab.diff.wrap = wrap;
        tab.diff.columns = 5;
        tab.diff.ready = Some(Arc::new(
            PreparedView::build(&doc, tab.plan(unified), None, || false).unwrap(),
        ));
        tab
    }

    const SAMPLE: &str = "diff --git a/sample.rs b/sample.rs\nindex 123..456 100644\n--- a/sample.rs\n+++ b/sample.rs\n@@ -1,6 +1,6 @@\n 起点\n-旧版\tAlpha\n-旧版 Beta\n+新版\tAlpha\n+新版 Beta\n context\n-尾行\n+结束\n final\n";

    #[test]
    fn keyboard_selection_replaces_the_write_anchor_even_when_it_collapses() {
        for (side, row, name) in [
            (Side::Left, 6, "旧版"),
            (Side::Right, 8, "新版"),
            (Side::Unified, 8, "新版"),
        ] {
            let unified = side == Side::Unified;
            let mut t = prepared(SAMPLE, unified, true);
            t.begin_reading(source(row, 0), side, false, false, 1);
            t.diff.dragging = None;
            assert_eq!(t.selection(), Some((row, row)));
            t.apply_reader_motion(Motion::Right, unified);
            assert_eq!(t.clipboard_text().unwrap(), &name[..3]);
            assert_eq!(t.selection(), None);
            assert!(t.anchor.is_none() && t.line.is_none() && t.diff.row_ambiguous);
            t.apply_reader_motion(Motion::Left, unified);
            assert_eq!(t.clipboard_text(), None);
            assert_eq!(t.selection(), None);
            t.apply_reader_motion(Motion::End, unified);
            assert_eq!(t.clipboard_text().unwrap(), format!("{name}\tAlpha"));
            assert_eq!(t.selection(), None);
            t.apply_reader_motion(Motion::All, unified);
            let text = t.clipboard_text().unwrap();
            assert!(text.starts_with("起点\r\n") && text.ends_with("\r\nfinal"));
            assert_eq!(text.contains("旧版"), side != Side::Right);
            assert_eq!(text.contains("新版"), side != Side::Left);
            assert_eq!(t.selection(), None);
            assert_eq!(t.partial_choices(), Default::default());
        }
    }

    #[test]
    fn selecting_the_visible_side_from_the_menu_uses_the_same_range_as_ctrl_a() {
        let mut t = prepared(SAMPLE, false, true);
        t.begin_reading(source(8, 0), Side::Right, false, false, 1);
        t.diff.dragging = None;
        assert_eq!(t.selection(), Some((8, 8)));
        for (side, index) in [(Side::Left, 6), (Side::Right, 8)] {
            let menu = t.reader_menu(Some((side, source(index, 3)))).unwrap();
            assert!(menu.valid(&t));
            assert_eq!(t.selection(), None);
            t.select_visible_source(false, std::time::Instant::now());
            let selected = t.diff.selection;
            assert_eq!(selected.unwrap().side, side);
            assert!(!menu.valid(&t));
            assert_eq!(t.partial_choices(), Default::default());
            let copy = t.clipboard_text().unwrap();
            assert_eq!(copy.contains("旧版"), side == Side::Left);
            assert_eq!(copy.contains("新版"), side == Side::Right);
            t.begin_reading(source(index, 0), side, true, false, 1);
            t.diff.dragging = None;
            assert!(t.apply_reader_motion(Motion::All, false));
            assert_eq!(t.diff.selection, selected);
            assert_eq!(t.clipboard_text(), Some(copy));
            assert_eq!(t.selection(), None);
        }
    }

    #[test]
    fn selection_shortcuts_require_a_reader_gesture_and_do_not_use_an_obsolete_layout() {
        let mut t = prepared(SAMPLE, false, false);
        let mut e = KeyDownEvent {
            keystroke: Keystroke {
                key: "down".into(),
                key_char: None,
                modifiers: Modifiers {
                    shift: true,
                    ..Default::default()
                },
            },
            is_held: true,
            prefer_character_input: false,
        };
        t.reveal_location(8);
        assert_eq!(t.selection_shortcut(&e, || true), None);
        t.begin_reading(source(8, 3), Side::Right, false, false, 1);
        assert_eq!(t.selection_shortcut(&e, || true), None);
        t.diff.dragging = None;
        assert_eq!(t.selection_shortcut(&e, || true), Some(Motion::Down));
        assert_eq!(t.selection_shortcut(&e, || false), None);
        e.keystroke.modifiers.alt = true;
        assert_eq!(t.selection_shortcut(&e, || true), None);
        e.keystroke.modifiers.alt = false;
        e.prefer_character_input = true;
        assert_eq!(t.selection_shortcut(&e, || true), None);
        e.prefer_character_input = false;
        e.keystroke.key_char = Some("文".into());
        assert_eq!(t.selection_shortcut(&e, || true), None);
        e.keystroke.key_char = None;
        t.diff.panel = Panel::Jump;
        assert_eq!(t.selection_shortcut(&e, || true), None);
        t.diff.panel = Panel::Closed;
        let before = t.diff.selection;
        assert!(!t.apply_reader_motion(Motion::Down, true));
        assert_eq!(t.diff.selection, before);
        t.diff.pending = Some(Arc::new(super::AtomicBool::new(false)));
        assert!(!t.apply_reader_motion(Motion::Down, false));
        assert_eq!(t.diff.selection, before);
        t.diff.pending = None;
        assert!(t.apply_reader_motion(Motion::Down, false));
        assert_eq!(t.clipboard_text().as_deref(), Some("版\tAlpha\r\n新"));
        assert_eq!(t.diff.selection_column, Some(2));
        t.begin_reading(source(4, 0), Side::Unified, false, false, 1);
        t.diff.dragging = None;
        assert_eq!(t.diff.selection_column, None);
        assert_eq!(t.selection_shortcut(&e, || true), None);
    }

    #[test]
    fn closing_a_regex_filter_never_promotes_a_clicked_row_to_a_patch_action() {
        for (side, index) in [(Side::Left, 6), (Side::Right, 8), (Side::Unified, 8)] {
            let unified = side == Side::Unified;
            for shift in [false, true] {
                let mut t = prepared(SAMPLE, unified, true);
                let doc = t.patch.clone().unwrap();
                t.diff.panel = Panel::Find;
                t.diff.options.regex = true;
                t.diff.filter = true;
                t.diff.query = "A.ph.".into();
                t.diff.ready = Some(Arc::new(
                    PreparedView::build(&doc, t.plan(unified), None, || false).unwrap(),
                ));
                t.begin_reading(source(index, 0), side, false, shift, 1);
                t.diff.dragging = None;
                assert!(t.clipboard_text().unwrap().ends_with("Alpha"));
                assert!(t.selection().is_none());

                t.diff.panel = Panel::Closed;
                let next =
                    PreparedView::build(&doc, t.plan(unified), t.diff.ready.clone(), || false)
                        .unwrap();
                t.clear_if_new_rows(&next.rows);
                t.diff.ready = Some(Arc::new(next));
                assert_eq!(t.selection(), None);
                assert_eq!(t.partial_choices(), Default::default());
                assert!(t.reader_menu(None).is_none());
                t.begin_reading(source(index, 0), side, false, false, 1);
                t.diff.dragging = None;
                assert_eq!(t.selection(), Some((index, index)));
            }
        }
    }

    #[test]
    fn leaving_the_hit_filter_never_adds_hidden_source_to_a_copy() {
        let raw = "@@ -1,4 +1,4 @@\n HIT甲\n HIT乙\n 不可复制的隐藏行\n HIT丙\n";
        for (unified, side) in [
            (false, Side::Left),
            (false, Side::Right),
            (true, Side::Unified),
        ] {
            for last in [2, 4] {
                let mut t = prepared(raw, unified, true);
                t.diff.panel = Panel::Find;
                t.diff.filter = true;
                t.diff.query = "HIT".into();
                let doc = t.patch.clone().unwrap();
                t.diff.ready = Some(Arc::new(
                    PreparedView::build(&doc, t.plan(unified), None, || false).unwrap(),
                ));
                t.begin_reading(source(1, 3), side, false, false, 1);
                t.extend_reading(side, source(last, 6));
                t.diff.dragging = None;
                let before = t.clipboard_text().unwrap();
                assert!(!before.contains("隐藏行"));
                t.diff.panel = Panel::Closed;
                let next =
                    PreparedView::build(&doc, t.plan(unified), t.diff.ready.clone(), || false)
                        .unwrap();
                assert_eq!(t.clear_if_new_rows(&next.rows), last == 4);
                t.diff.ready = Some(Arc::new(next));
                assert_eq!(t.clipboard_text(), (last == 2).then_some(before));
                assert!(t.selection().is_none());
                t.begin_reading(source(1, 3), side, false, false, 1);
                t.extend_reading(side, source(2, 6));
                assert_eq!(t.clipboard_text().as_deref(), Some("甲\r\nHIT乙"));
            }
        }
    }

    #[test]
    fn text_drag_is_pane_locked_and_shift_can_extend_past_a_wrapped_row() {
        for wrap in [false, true] {
            for (side, index, name) in [(Side::Left, 6, "旧版"), (Side::Right, 8, "新版")] {
                let mut tab = prepared(SAMPLE, false, wrap);
                tab.begin_reading(source(index, 3), side, false, false, 1);
                assert_eq!(tab.diff.dragging, Some(Drag::Text));
                assert!(tab.extend_reading(Side::Unified, source(10, 1)));
                assert_eq!(tab.selection(), None);
                assert!(tab.extend_reading(side, source(index + 1, 6)));
                assert_eq!(
                    tab.clipboard_text().unwrap(),
                    format!("版\tAlpha\r\n{name}")
                );
                assert_eq!(tab.selection(), None);
                tab.begin_reading(source(10, 3), side, false, true, 1);
                assert_eq!(
                    tab.clipboard_text().unwrap(),
                    format!("版\tAlpha\r\n{name} Beta\r\ncon")
                );
                assert_eq!(tab.selection(), None);
                tab.begin_reading(source(10, 5), Side::Unified, false, true, 1);
                assert_eq!(
                    tab.clipboard_text().unwrap(),
                    format!("版\tAlpha\r\n{name} Beta\r\ncon")
                );
            }
        }
    }

    #[test]
    fn changing_encoding_never_adopts_an_edit_from_the_opposite_pane() {
        use revgrove_diff::DiffEncoding;
        for (side, other, hunk, edit) in [
            (Side::Right, Side::Left, "-1,3 +1,2", "-removed"),
            (Side::Left, Side::Right, "-1,2 +1,3", "+inserted"),
        ] {
            let patch = format!(
                "diff --git a/sample.rs b/sample.rs\nindex abc..def 100644\n--- a/sample.rs\n+++ b/sample.rs\n@@ {hunk} @@\n begin\n{edit}\n end\n"
            );
            let mut t = prepared(&patch, false, false);
            t.show_local = true;
            t.begin_reading(source(5, 0), side, true, false, 1);
            t.diff.dragging = None;
            t.begin_reading(source(7, 0), side, true, true, 1);
            assert_eq!(t.clipboard_text().as_deref(), Some("begin\r\nend"));
            assert_eq!(t.partial_choices(), Default::default());
            for encoding in [
                DiffEncoding::Gb18030,
                DiffEncoding::Utf8Bom,
                DiffEncoding::Utf8,
            ] {
                t.cycle_diff_encoding();
                assert_eq!(t.encoding, encoding);
                assert_eq!((t.anchor, t.line), (None, None));
                assert!(t.diff.selection_invalidated && !t.has_reader_selection());
                assert_eq!(t.clipboard_text(), None);
                assert_eq!(t.partial_choices(), Default::default());
                let doc = t.patch.as_ref().unwrap();
                t.diff.ready = Some(Arc::new(
                    PreparedView::build(doc, t.plan(false), None, || false).unwrap(),
                ));
                assert_eq!(t.clipboard_text(), None);
                assert_eq!(t.partial_choices(), Default::default());
            }
            t.begin_reading(source(6, 0), other, true, false, 1);
            t.diff.dragging = None;
            assert_eq!(t.clipboard_text().as_deref(), Some(&edit[1..]));
            assert_eq!(t.partial_choices().lines, Some((6, 6)));
        }
    }

    #[test]
    fn changing_encoding_clears_single_rows_and_text_during_reflow() {
        for drag in [false, true] {
            let mut t = prepared(SAMPLE, true, true);
            t.begin_reading(source(8, 0), Side::Unified, false, false, 1);
            if drag {
                assert!(t.extend_reading(Side::Unified, source(8, 6)));
            }
            t.diff.dragging = None;
            assert!(t.clipboard_text().is_some());
            let token = Arc::new(std::sync::atomic::AtomicBool::new(false));
            t.diff.pending = Some(token.clone());
            t.cycle_diff_encoding();
            assert!(token.load(std::sync::atomic::Ordering::Relaxed));
            assert!(t.diff.pending.is_none() && t.diff.ready.is_none());
            assert!(t.diff.selection_invalidated && !t.has_reader_selection());
            assert_eq!(t.clipboard_text(), None);
            assert_eq!(t.partial_choices(), Default::default());
        }
    }

    #[test]
    fn reverse_gutter_drag_selects_complete_source_rows_without_enabling_staging() {
        let mut t = prepared(SAMPLE, false, true);
        t.begin_reading(source(10, 0), Side::Right, true, false, 1);
        assert_eq!(t.diff.dragging, Some(Drag::Lines));
        assert!(t.extend_reading(Side::Right, source(8, 6)));
        assert_eq!(
            t.clipboard_text().as_deref(),
            Some("新版\tAlpha\r\n新版 Beta\r\ncontext")
        );
        assert_eq!(t.selection(), None);
        t.begin_reading(source(8, 0), Side::Right, true, false, 1);
        assert_eq!(t.selection(), None);
        t.diff.dragging = None;
        assert_eq!(t.selection(), Some((8, 8)));
        t.begin_reading(source(9, 0), Side::Right, true, true, 1);
        assert_eq!(t.selection(), Some((8, 9)));
        t.begin_reading(source(5, 0), Side::Right, true, true, 1);
        assert_eq!(t.selection(), None);
        t.begin_reading(source(9, 0), Side::Right, false, false, 3);
        assert_eq!(t.clipboard_text().as_deref(), Some("新版 Beta"));
        assert_eq!(t.selection(), None);
    }

    #[test]
    fn padding_uses_the_nearest_real_source_edge_on_the_anchor_side() {
        let mut t = prepared(
            "@@ -1,3 +1,4 @@\n start\n-A\n+one\n+two\n end\n",
            false,
            false,
        );
        t.begin_reading(source(1, 2), Side::Left, false, false, 1);
        assert!(t.extend_padding(3, Side::Right));
        assert!(t.extend_padding(3, Side::Left));
        assert_eq!(t.clipboard_text().as_deref(), Some("art\r\nA"));
        t.begin_reading(source(5, 2), Side::Left, false, false, 1);
        assert!(t.extend_padding(3, Side::Left));
        assert_eq!(t.clipboard_text().as_deref(), Some("en"));
        assert_eq!(t.selection(), None);
    }

    #[test]
    fn crossing_or_leaving_a_pane_never_promotes_the_initial_press() {
        let mut t = prepared(SAMPLE, false, false);
        for side in [Side::Left, Side::Right] {
            let (i, j, other) = if side == Side::Left {
                (6, 9, Side::Right)
            } else {
                (8, 7, Side::Left)
            };
            t.begin_reading(source(i, 3), side, false, false, 1);
            assert_eq!(t.selection(), None);
            assert!(t.extend_reading(other, source(j, 6)));
            t.diff.dragging = None;
            assert_eq!(t.selection(), None);
            assert!(t.clipboard_text().is_none());
            t.begin_reading(source(i, 3), side, false, false, 1);
            assert!(t.cancel_drag_row());
            t.diff.dragging = None;
            assert_eq!(t.selection(), None);
        }
    }

    #[test]
    fn text_menu_only_exports_unambiguous_rows_and_is_invalidated_by_document_changes() {
        let mut t = prepared(SAMPLE, false, true);
        t.begin_reading(source(8, 3), Side::Right, false, false, 1);
        t.extend_reading(Side::Right, source(8, 6));
        let partial = t.reader_menu(None).unwrap();
        assert!(partial.valid(&t) && partial.patch.is_none());
        t.choose_reader_range(partial.lines.unwrap());
        assert!(!partial.valid(&t));
        let full = t.reader_menu(None).unwrap();
        assert_eq!(full.patch, Some((8, 8)));
        assert_eq!(t.selection(), None);
        t.choose_reader_range(full.edit.unwrap());
        let adjacent = t.reader_menu(None).unwrap();
        assert_eq!(adjacent.patch, Some((8, 9)));
        assert_eq!(
            t.clipboard_text().as_deref(),
            Some("新版\tAlpha\r\n新版 Beta")
        );
        assert_eq!(t.selection(), None);
        let all = t.full_lines(Side::Right, 5, 10).unwrap();
        t.choose_reader_range(all);
        assert!(t.reader_menu(None).unwrap().patch.is_none());
        t.choose_reader_range(full.edit.unwrap());
        t.diff.panel = Panel::Find;
        t.diff.filter = true;
        t.diff.query = "Alpha".into();
        assert!(t.reader_menu(None).unwrap().patch.is_none());
        t.diff.filter = false;
        t.options.ignore_whitespace = true;
        assert!(t.reader_menu(None).unwrap().patch.is_none());
        t.options = Default::default();
        let snapshot = t.reader_menu(None).unwrap();
        t.patch = Some(Arc::new(DiffDocument::parse(SAMPLE.as_bytes().to_vec())));
        assert!(!snapshot.valid(&t));
        t.clear_patch();
        assert!(!snapshot.valid(&t));
        assert!(t.diff.selection.is_none() && t.diff.dragging.is_none() && t.diff.cursor.is_none());
    }
}
