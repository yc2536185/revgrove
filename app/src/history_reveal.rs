//! Return to the cursor in the installed result. This is a viewport change,
//! never a visit, a new selection, or a request to resolve an object ID.
use super::*;

impl Tab {
    // A viewport gesture enables F12 without giving other list shortcuts
    // permission to change the selection after a header click.
    pub(super) fn focus_history_viewport(&mut self) {
        self.panel.viewport_focus = Some(self.history_frame());
    }

    fn note_viewport_scroll(&mut self, shown: HistoryFrame) {
        if self.inspecting.is_none()
            && self.paged.is_none()
            && !self.diff.reader_dragging()
            && !self.media.as_ref().is_some_and(|m| m.dragging())
            && self.reveal_position(shown).is_some()
        {
            self.focus_history_viewport();
        }
    }

    fn owns_reveal_key(&self) -> bool {
        self.owns_history_list()
            || (self.panel.viewport_focus == Some(self.history_frame())
                && self.inspecting.is_none()
                && self.paged.is_none())
    }

    fn reveal_position(&self, frame: HistoryFrame) -> Option<usize> {
        if !self.accepts_history_frame(frame)
            || self.panel.menu.is_some()
            || self.panel.jump.is_some()
        {
            return None;
        }
        let cursor = self.history_list_cursor()?;
        let commit = self.history.commits.get(cursor)?;
        // A toggle can leave the marked cursor on an unmarked row. Pinned
        // comparisons can have only A visible. Neither has a fallback target.
        if let Some(marked) = &self.panel.selection {
            marked.rows.binary_search(&cursor).ok()?;
        } else if self.current_history_id()? != commit.id.as_str() {
            return None;
        }
        self.visible.binary_search(&cursor).ok()
    }

    fn reveal_selected(&mut self, frame: HistoryFrame, hide_graph: bool) -> bool {
        let Some(row) = self.reveal_position(frame) else {
            return false;
        };
        if let Some(view) = self.displayed_graph(hide_graph)
            && let Some(node) = self.history.graph.row(self.visible[row])
        {
            // Do not rebuild ancestor highlighting or recenter a lane that
            // is already in view. Drop any partial gesture before the pan.
            self.panel
                .set_first_column(view.reveal(node.column).columns().start);
        }
        self.list_scroll
            .scroll_to_item_strict(row, ScrollStrategy::Center);
        self.report_history("reveal-selection");
        true
    }
}

fn reveal_key(event: &KeyDownEvent) -> bool {
    event.keystroke.key == "f12"
        && !event.keystroke.modifiers.shift
        && !event.is_held
        && history_motion_key(event)
}

impl Shell {
    // The selected HEAD can scroll off screen before the first row click.
    // Keep editor focus and the separate permissions for paging intact.
    pub(super) fn note_history_scroll(
        &mut self,
        shown: HistoryFrame,
        w: &Window,
        cx: &Context<Self>,
    ) {
        if self.focus.is_focused(w)
            && self.history_motion_ready(cx)
            && let Some(t) = self.tabs.get_mut(self.active)
            && !t.side_composing(cx)
        {
            t.note_viewport_scroll(shown);
        }
    }

    fn reveal_history(&mut self, frame: HistoryFrame, cx: &mut Context<Self>) -> bool {
        if !self.history_motion_ready(cx) {
            return false;
        }
        let Some(t) = self.tabs.get_mut(self.active) else {
            return false;
        };
        if t.side_composing(cx)
            || !t.reveal_selected(frame, self.settings.history_columns.hide_graph)
        {
            return false;
        }
        t.focus_history_viewport();
        cx.notify();
        true
    }

    pub(super) fn reveal_history_key(
        &mut self,
        ev: &KeyDownEvent,
        w: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !reveal_key(ev) || !self.focus.is_focused(w) {
            return false;
        }
        let Some(t) = self.tabs.get(self.active).filter(|t| t.owns_reveal_key()) else {
            return false;
        };
        self.reveal_history(t.history_frame(), cx)
    }

    pub(super) fn history_reveal_button(
        &self,
        frame: HistoryFrame,
        compact: bool,
        p: Colors,
        cx: &Context<Shell>,
    ) -> Stateful<Div> {
        let t = &self.tabs[self.active];
        let ready = t.reveal_position(frame).is_some();
        let label = match (t.panel.selection.is_some(), ready) {
            (true, true) => "回到多选光标所在的提交，保留已选范围",
            (true, false) => "多选光标未落在已选提交上",
            (false, true) => "回到选中项，保留当前筛选与差异",
            (false, false) => "当前结果中没有选中的提交",
        };
        let button = btn("history-reveal", p, false)
            .h(px(23.))
            .px_1()
            .aria_label(label)
            .tooltip(tip(format!("{label}   F12"), p))
            .when(!ready, |b| b.opacity(0.55).cursor_default())
            .when(ready, |b| {
                b.on_click(cx.listener(move |s, e: &ClickEvent, _, cx| {
                    if !e.is_right_click() {
                        s.reveal_history(frame, cx);
                    }
                }))
            });
        // Keep the existing count in the multi-select bar. Its entire
        // surface is clickable instead of adding another fixed-width item.
        let target = || {
            div()
                .font_family("Segoe UI Symbol")
                .text_size(px(15.))
                .child("◎")
        };
        if let Some(marked) = &t.panel.selection {
            let count = marked.rows.len();
            let id: ElementId = ("history-mark-count", count).into();
            let caption = if compact {
                count.to_string()
            } else {
                format!("已选 {count} 项")
            };
            return button
                .px_0()
                .gap(px(2.))
                .child(target())
                .child(probe::instrument(badge(p, caption).id(id.clone()), &id));
        }
        if compact {
            button.w(px(19.)).px_0().justify_center().child(target())
        } else {
            button.child("回到选中项")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Arc, DiffTarget, Emphasis, HistorySearch, Instant, Menu, Scope, ScrollStrategy, Tab, pan,
        reveal_key,
    };
    use crate::history::tests::history;
    use gpui::{KeyDownEvent, Keystroke, Modifiers};

    fn wide() -> Tab {
        let mut h = history(&[
            ("a", &["0"]),
            ("b", &["1"]),
            ("c", &["2"]),
            ("d", &["3"]),
            ("e", &["4"]),
            ("f", &["5"]),
            ("g", &["6"]),
            ("h", &["7"]),
            ("i", &["8"]),
            ("j", &["9"]),
        ]);
        h.query.first_parent = true;
        h.next = Some("unloaded".into());
        let mut t = Tab::new(7, "fixture".into(), false);
        t.panel.desired = h.query.clone();
        t.panel.first_parent = true;
        t.panel.width = 444.;
        t.panel.lane_limit = 6;
        t.history = Arc::new(h);
        t.visible = (0..10).collect();
        t.selected = Some(9);
        t
    }

    fn centered(tab: &Tab, row: usize) {
        let pending = tab.list_scroll.0.borrow().deferred_scroll_to_item.unwrap();
        assert!(pending.scroll_strict);
        assert_eq!(pending.item_index, row);
        assert_eq!(pending.strategy, ScrollStrategy::Center);
    }

    #[test]
    fn a_viewport_action_does_not_enable_page_keys_or_cross_visits() {
        let mut t = wide();
        assert!(!t.owns_reveal_key());
        t.focus_history_viewport();
        assert!(t.owns_reveal_key());
        assert!(!t.can_page_history());
        t.visited += 1;
        assert!(!t.owns_reveal_key());
        t.focus_history_pages();
        assert!(t.owns_reveal_key() && t.can_page_history());
        t.inspecting = Some(true);
        assert!(!t.owns_reveal_key());
    }

    #[test]
    fn scrolling_authorizes_only_the_painted_cursor_and_never_grants_paging() {
        let mut t = wide();
        t.selected = Some(0);
        let head = t.history_frame();
        t.note_viewport_scroll(head);
        assert!(t.owns_reveal_key() && !t.can_page_history());
        assert!(t.reveal_selected(head, false));
        centered(&t, 0);

        t.visited += 1;
        t.note_viewport_scroll(head);
        assert!(!t.owns_reveal_key());
        let old = t.history_frame();
        t.inspecting = Some(false);
        t.note_viewport_scroll(old);
        t.inspecting = None;
        assert!(!t.owns_reveal_key());
        t.panel.filter.next();
        t.visible = vec![1, 5, 9];
        t.selected = Some(5);
        let filtered = t.history_frame();
        t.note_viewport_scroll(old);
        assert!(!t.owns_reveal_key());
        t.panel.filtering = true;
        t.note_viewport_scroll(filtered);
        t.panel.filtering = false;
        assert!(!t.owns_reveal_key());
        t.note_viewport_scroll(filtered);
        assert!(t.owns_reveal_key() && !t.can_page_history());
        assert!(t.reveal_selected(filtered, false));
        centered(&t, 1);

        t.pick_history_row(9, true);
        let marked = t.history_frame();
        t.note_viewport_scroll(marked);
        assert!(t.owns_history_list()); // a row pick already granted page keys
        t.panel.page_focus = None;
        t.panel.viewport_focus = None; // a click in Diff clears both grants
        t.note_viewport_scroll(filtered);
        assert!(!t.owns_reveal_key());
        t.note_viewport_scroll(marked);
        assert!(t.owns_reveal_key() && !t.owns_history_list());
        assert!(t.reveal_selected(marked, false));
        centered(&t, 2);
        assert_eq!(t.marked_rows().unwrap(), [5, 9]);
        assert_eq!(t.selected, Some(5));
    }

    #[test]
    fn reveal_uses_the_current_lane_width_and_keeps_the_comparison_and_diff() {
        let mut t = wide();
        t.remember_position();
        t.target = Some(DiffTarget::Range("d".into(), "j".into()));
        t.base = Some(3);
        t.custom_compare = Some("d → j".into());
        t.file = Some(2);
        t.line = Some(17);
        t.anchor = Some(13);
        t.offset = 56.;
        t.diff_scroll.scroll_to_item_strict(24, ScrollStrategy::Top);
        t.panel.emphasis = Emphasis::Selected;
        t.highlight_selection();
        t.panel.set_first_column(0);
        let frame = t.history_frame();
        let target = t.target.clone();
        let trail = t.panel.trail.counts();
        let request = t.key(Scope::File);
        let old = t.history.clone();
        assert_eq!(t.viewport().columns(), 0..6);
        assert!(t.reveal_selected(frame, false));
        centered(&t, 9);
        assert_eq!(t.viewport().columns(), 4..10);
        assert_eq!(t.panel.lane_limit, 6);
        assert_eq!(t.panel.trail.counts(), trail);
        assert_eq!(t.history_frame(), frame);
        assert_eq!(t.key(Scope::File), request);
        assert!(Arc::ptr_eq(&old, &t.history));
        assert_eq!(t.history.next.as_deref(), Some("unloaded"));
        assert!(t.panel.first_parent && t.history.query.first_parent);
        assert_eq!(t.custom_compare.as_deref(), Some("d → j"));
        assert_eq!(t.target, target);
        assert_eq!((t.base, t.selected), (Some(3), Some(9)));
        assert!(t.high.as_ref().is_some_and(|h| h.node(3) && h.node(9)));
        assert_eq!(
            (t.file, t.line, t.anchor, t.offset),
            (Some(2), Some(17), Some(13), 56.)
        );
        assert_eq!(
            t.diff_scroll
                .0
                .borrow()
                .deferred_scroll_to_item
                .unwrap()
                .item_index,
            24
        );
    }

    #[test]
    fn no_horizontal_jump_for_an_already_visible_lane_or_a_suppressed_graph() {
        let mut t = wide();
        t.panel.set_first_column(2);
        t.selected = Some(7);
        let view = t.viewport();
        assert_eq!(view.columns(), 2..8);
        let (_, debt) = pan::scroll(view, None, (-5., 0.), true, false, Instant::now()).unwrap();
        let frame = t.history_frame();
        t.panel.pan_remainder = Some((frame, debt.unwrap()));
        assert!(t.reveal_selected(frame, false));
        assert_eq!(t.viewport(), view);
        assert!(t.panel.pan_remainder.is_none());
        t.selected = Some(0);
        assert!(t.reveal_selected(frame, true));
        centered(&t, 0);
        assert_eq!(t.viewport(), view);
        assert!(t.reveal_selected(frame, false));
        assert_eq!(t.viewport().columns(), 0..6);

        t.query = "quick".into();
        t.panel.quick = t.query.clone();
        t.selected = Some(9);
        t.visible = vec![2, 6, 9];
        assert!(t.reveal_selected(frame, false));
        centered(&t, 2);
        assert_eq!(t.viewport().columns(), 0..6);
        assert_eq!(t.query, "quick");
        assert_eq!(t.visible, [2, 6, 9]);
        t.panel.quick.clear();
        assert!(t.displayed_graph(false).is_none());
        t.visible = (0..10).collect();
        Arc::get_mut(&mut t.history).unwrap().query.search =
            Some(HistorySearch::Message("quick".into()));
        assert!(t.reveal_selected(frame, false));
        centered(&t, 9);
        assert_eq!(t.viewport().columns(), 0..6);
    }

    #[test]
    fn marked_cursor_wins_over_single_selection_but_unmarked_endpoints_never_fall_back() {
        let mut t = wide();
        t.selected = Some(1);
        t.pick_history_row(9, true);
        let marked = t.history_frame();
        let before = t.marked_rows().unwrap().to_owned();
        t.panel.set_first_column(0);
        assert!(t.reveal_selected(marked, false));
        centered(&t, 9);
        assert_eq!(t.viewport().columns(), 4..10);
        assert_eq!(t.marked_rows().unwrap(), before);
        assert_eq!(t.selected, Some(1));
        assert_eq!(t.history_frame(), marked);
        t.pick_history_row(5, true);
        assert_eq!(t.marked_rows().unwrap(), [1, 2, 3, 4, 5]);
        assert!(!t.reveal_selected(marked, false));
        t.pick_history_row(5, false);
        assert_eq!(t.history_list_cursor(), Some(5));
        assert!(!t.reveal_selected(t.history_frame(), false));
        centered(&t, 9);
    }

    #[test]
    fn absent_stale_and_busy_selections_cannot_replace_an_existing_scroll() {
        let mut t = wide();
        let frame = t.history_frame();
        t.list_scroll.scroll_to_item_strict(2, ScrollStrategy::Top);
        t.selected = None;
        t.base = Some(1);
        assert!(!t.reveal_selected(frame, false));
        t.selected = Some(9);
        t.custom_compare = Some("b → hidden".into());
        t.target = Some(DiffTarget::Range("b".into(), "hidden".into()));
        assert!(!t.reveal_selected(frame, false));
        t.custom_compare = None;
        t.target = None;
        t.visible.pop();
        assert!(!t.reveal_selected(frame, false));
        t.visible.push(9);
        t.loading = true;
        assert!(!t.reveal_selected(frame, false));
        t.loading = false;
        t.panel.menu = Some(Menu::Columns);
        assert!(!t.reveal_selected(frame, false));
        t.panel.menu = None;
        t.panel.jump = Some("pending".into());
        assert!(!t.reveal_selected(frame, false));
        t.panel.jump = None;
        t.panel.filter.next();
        assert!(!t.reveal_selected(frame, false));
        let frame = t.history_frame();
        t.visited += 1;
        assert!(!t.reveal_selected(frame, false));
        assert_eq!(t.viewport().columns(), 0..6);
        let pending = t.list_scroll.0.borrow().deferred_scroll_to_item.unwrap();
        assert_eq!(pending.item_index, 2);
        assert_eq!(pending.strategy, ScrollStrategy::Top);
    }

    #[test]
    fn only_the_first_plain_f12_press_can_reveal() {
        let mut event = KeyDownEvent {
            keystroke: Keystroke {
                key: "f12".into(),
                key_char: None,
                modifiers: Modifiers::default(),
            },
            is_held: false,
            prefer_character_input: false,
        };
        for mask in 0..32 {
            event.keystroke.modifiers = Modifiers {
                control: mask & 1 != 0,
                shift: mask & 2 != 0,
                alt: mask & 4 != 0,
                platform: mask & 8 != 0,
                function: mask & 16 != 0,
            };
            assert_eq!(reveal_key(&event), mask == 0);
        }
        event.keystroke.modifiers = Modifiers::default();
        event.is_held = true;
        assert!(!reveal_key(&event));
        event.is_held = false;
        event.prefer_character_input = true;
        assert!(!reveal_key(&event));
        event.prefer_character_input = false;
        event.keystroke.key_char = Some("中".into());
        assert!(!reveal_key(&event));
        event.keystroke.key_char = None;
        event.keystroke.key = "f11".into();
        assert!(!reveal_key(&event));
    }
}
