//! Optional graph selection keeps the regular single-click and Shift comparison
//! paths intact. Rows are only valid within one installed history generation.
use super::marks::{Jump, Selection};
use super::*;

/// A menu is bound to the exact selection that was painted, including
/// re-entering multi-selection with the same number of rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HistoryFrame {
    visit: HistoryVisit,
    walk: u64,
    filter: u64,
    graph: u64,
    detail: u64,
    marked: Option<usize>,
}

impl HistoryFrame {
    pub(super) fn element(&self, prefix: &str) -> SharedString {
        let HistoryVisit((tab, _, load), visit) = self.visit;
        SharedString::from(format!(
            "{prefix}-{tab}-{load}-{visit}-{}-{}-{}-{}-{}",
            self.walk,
            self.filter,
            self.graph,
            self.detail,
            self.marked.unwrap_or_default()
        ))
    }

    // Successive row picks need not wait for a repaint. A change to the
    // installed list or the selection mode invalidates the original hit.
    pub(super) fn same_list(self, other: Self) -> bool {
        self.visit == other.visit
            && self.walk == other.walk
            && self.filter == other.filter
            && self.graph == other.graph
            && self.marked.is_some() == other.marked.is_some()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CopyFormat {
    Id,
    IdSubject,
    Subject,
}

const COPY_LIMIT: usize = 16 * 1024 * 1024;

impl Tab {
    pub(crate) fn history_frame(&self) -> HistoryFrame {
        HistoryFrame {
            visit: self.history_visit(),
            walk: self.panel.request.generation,
            filter: self.panel.filter.generation,
            graph: self.panel.graph_generation,
            detail: self.key(Scope::Detail).2,
            marked: self.panel.selection.as_ref().map(|m| m.revision),
        }
    }

    pub(crate) fn accepts_history_frame(&self, shown: HistoryFrame) -> bool {
        self.history_frame() == shown && !self.show_local && self.history_settled()
    }

    pub(crate) fn history_settled(&self) -> bool {
        !self.loading
            && !self.panel.opening
            && !self.panel.filtering
            && self.panel.due.is_none()
            && self.panel.picker.is_none()
            && !self.panel.trail.restoring()
    }

    pub(crate) fn marked_rows(&self) -> Option<&[usize]> {
        self.panel.selection.as_ref().map(|s| s.rows.as_slice())
    }

    // Build the complete payload before touching the clipboard. A stale
    // row must never silently turn a multi-selection into a partial copy.
    pub(crate) fn history_copy_text(
        &self,
        rows: &[usize],
        format: CopyFormat,
    ) -> Result<String, &'static str> {
        let mut text = String::new();
        for (n, &index) in rows.iter().enumerate() {
            let Some(c) = self
                .history
                .commits
                .get(index)
                .filter(|_| self.visible.binary_search(&index).is_ok())
            else {
                return Err("提交列表已变化，请重新选择。");
            };
            let parts = match format {
                CopyFormat::Id => [c.id.as_str(), "", ""],
                CopyFormat::IdSubject => {
                    [c.id.get(..10).unwrap_or(&c.id), " - ", c.subject.as_str()]
                }
                CopyFormat::Subject => [c.subject.as_str(), "", ""],
            };
            for part in [if n == 0 { "" } else { "\n" }].into_iter().chain(parts) {
                if part.len() > COPY_LIMIT - text.len() {
                    return Err("待复制内容超过 16 MiB，请减少所选提交。");
                }
                text.push_str(part);
            }
        }
        if rows.is_empty() {
            return Err("请先选择提交。");
        }
        Ok(text)
    }

    // Multi-select maintains a distinct set of marked rows. Its cursor may
    // have moved away from the previous single selection or unmarked it.
    pub(crate) fn single_commit_actions(&self) -> bool {
        !self.show_local && self.panel.selection.is_none()
    }

    pub(super) fn row_selected(&self, row: usize) -> bool {
        self.panel.selection.as_ref().map_or_else(
            || self.selected == Some(row) || self.base == Some(row),
            |s| s.rows.binary_search(&row).is_ok(),
        )
    }

    fn initial_selection(&self) -> Selection {
        Selection::new(
            self.selected
                .filter(|row| self.visible.binary_search(row).is_ok()),
        )
    }

    pub(super) fn history_list_cursor(&self) -> Option<usize> {
        self.panel
            .selection
            .as_ref()
            .map_or(self.selected, |m| m.cursor)
    }

    // Every selection revision invalidates the last painted frame. Carry
    // keyboard ownership forward only for a deliberate list interaction.
    fn marks_changed(&mut self) {
        if self.panel.selection.is_some() {
            self.focus_history_pages();
        } else {
            self.panel.page_focus = None;
        }
        self.highlight_selection();
        self.report_history("marked");
    }

    pub(crate) fn pick_history_row(&mut self, row: usize, shift: bool) {
        if self.visible.binary_search(&row).is_err() || row >= self.history.commits.len() {
            return;
        }
        if self.panel.selection.is_none() {
            self.panel.selection = Some(self.initial_selection());
        }
        if let Some(marked) = self.panel.selection.as_mut() {
            marked.pick(row, &self.visible, shift);
            self.marks_changed();
        }
    }

    fn select_visible(&mut self) {
        if let Some(marked) = self.panel.selection.as_mut() {
            marked.select_all(&self.visible);
            self.marks_changed();
        }
    }

    fn jump_selection(&mut self, jump: Jump) {
        let view = self.history_page_view();
        if let Some(next) = self
            .panel
            .selection
            .as_mut()
            .and_then(|m| m.jump(&self.visible, jump, view))
        {
            self.list_scroll.scroll_to_item_strict_with_offset(
                next.row,
                ScrollStrategy::Top,
                next.slot,
            );
            self.marks_changed();
        }
    }

    fn compare_selection(&mut self, jobs: &Jobs) {
        let Some((a, b)) = self.panel.selection.as_ref().and_then(Selection::pair) else {
            return;
        };
        let Ok(pos) = self.visible.binary_search(&b) else {
            return;
        };
        if self.visible.binary_search(&a).is_err() {
            return;
        }
        self.remember_position();
        self.panel.selection = None;
        self.selected = Some(a);
        self.choose(b, true, jobs);
        self.list_scroll.scroll_to_item(pos, ScrollStrategy::Center);
        self.report_history("marked-compare");
    }
}

impl Shell {
    pub(crate) fn accepts_history_frame(&self, frame: HistoryFrame) -> bool {
        self.can_open()
            && !self.overview
            && self
                .tabs
                .get(self.active)
                .is_some_and(|t| t.accepts_history_frame(frame))
    }

    pub(super) fn toggle_history_selection(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self
            .tabs
            .get_mut(self.active)
            .filter(|t| !t.demo && !t.show_local)
        else {
            return;
        };
        if t.panel.selection.take().is_none() {
            t.panel.selection = Some(t.initial_selection());
        }
        t.marks_changed();
        self.focus.focus(w, cx);
        cx.notify();
    }

    pub(super) fn selection_key(
        &mut self,
        ev: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.overview || !self.can_open() || !self.focus.is_focused(w) {
            return false;
        }
        let k = &ev.keystroke;
        if let Some(jump) = Jump::shortcut(&k.key, k.modifiers.shift) {
            if !self.accepts_history_motion(ev, w, cx) {
                return false;
            }
            let Some(t) = self
                .tabs
                .get_mut(self.active)
                .filter(|t| t.panel.selection.is_some() && t.owns_history_list())
            else {
                return false;
            };
            t.jump_selection(jump);
            cx.notify();
            return true;
        }
        let Some(t) = self
            .tabs
            .get_mut(self.active)
            .filter(|t| t.panel.selection.is_some() && !t.show_local)
        else {
            return false;
        };
        match (k.modifiers.control, k.key.as_str()) {
            (false, "escape") => self.toggle_history_selection(w, cx),
            (true, "a") => t.select_visible(),
            (true, "c") => {
                let frame = t.history_frame();
                if !ev.is_held {
                    self.copy_history_rows(frame, None, CopyFormat::Id, cx);
                }
            }
            (false, "enter") => t.compare_selection(&self.jobs),
            (false, "up" | "down") => {
                if let Some(i) = t
                    .panel
                    .selection
                    .as_mut()
                    .and_then(|m| m.step(&t.visible, k.key == "down", k.modifiers.shift))
                {
                    t.list_scroll.scroll_to_item(i, ScrollStrategy::Nearest);
                    t.marks_changed();
                }
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    pub(super) fn history_selection_bar(
        &self,
        marked: &Selection,
        p: Colors,
        cx: &Context<Shell>,
    ) -> Div {
        let count = marked.rows.len();
        let frame = self.tabs[self.active].history_frame();
        let slim = self.tabs[self.active].panel.width < 630.;
        let compare = marked.pair().is_some();
        let controls = bar(p)
            .id(frame.element("history-selection-controls"))
            .h(px(28.))
            .gap_1()
            .text_size(px(12.))
            .child(self.history_reveal_button(frame, slim, p, cx))
            .child(
                btn("history-mark-range", p, marked.extend)
                    .h(px(23.))
                    .child("范围")
                    .tooltip(tip("选择区间终点，或按住 Shift 点选、翻页、按 Home 或 End。仅含已加载的筛选结果", p))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if s.accepts_history_frame(frame)
                            && let Some(m) = s.tabs[s.active].panel.selection.as_mut()
                        {
                            m.toggle_range();
                            s.tabs[s.active].focus_history_pages();
                            cx.notify();
                        }
                    })),
            )
            .child(
                btn("history-mark-all", p, false)
                    .h(px(23.))
                    .child(if slim { "全选" } else { "全选结果" })
                    .tooltip(tip("选中已载入且符合筛选的提交   Ctrl+A", p))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if s.accepts_history_frame(frame) {
                            s.tabs[s.active].select_visible();
                            cx.notify();
                        }
                    })),
            )
            .child(
                btn("history-mark-copy", p, false)
                    .h(px(23.))
                    .child("复制…")
                    .tooltip(tip(
                        "完整 ID、10 位 ID 和摘要、仅摘要   Ctrl+C 复制完整 ID",
                        p,
                    ))
                    .when(count == 0, |d| d.opacity(0.45).cursor_default())
                    .when(count > 0, |d| {
                        d.on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                            s.open_commit_menu(frame, None, e.position(), w, cx)
                        }))
                    }),
            )
            .when(!self.actions.readonly && !self.actions.busy, |d| {
                let d = d.when(
                    (2..=revgrove_operations::interactive::MAX_REPLAY).contains(&count),
                    |bar| {
                        bar.child(
                            btn("history-mark-replay", p, false)
                                .h(px(23.))
                                .px_1()
                                .child(if slim { "批量" } else { "批量操作…" })
                                .tooltip(tip("按真实父链隔离预演多条拣选或还原", p))
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    if s.accepts_history_frame(frame) {
                                        s.open_group_replay(w, cx)
                                    }
                                })),
                        )
                    },
                );
                let enabled = (1..=revgrove_git::MAIL_COMMIT_LIMIT).contains(&count);
                d.child(
                    btn("history-mark-mail", p, false)
                        .h(px(23.))
                        .px_1()
                        .child(if slim { "补丁" } else { "邮件补丁" })
                        .tooltip(tip(
                            "导出 1 至 64 个连续的单父提交，按先后顺序保存到一个邮件文件",
                            p,
                        ))
                        .when(!enabled, |b| b.opacity(0.45))
                        .when(enabled, |b| {
                            b.on_click(cx.listener(move |s, _, w, cx| {
                                if !s.accepts_history_frame(frame) || s.actions.readonly {
                                    return;
                                }
                                let Some(t) = s.tabs.get(s.active) else {
                                    return;
                                };
                                let Some(marked) = t.panel.selection.as_ref() else {
                                    return;
                                };
                                if !(1..=revgrove_git::MAIL_COMMIT_LIMIT).contains(&marked.rows.len()) {
                                    return;
                                }
                                let Some(commits) = marked
                                    .rows
                                    .iter()
                                    .rev()
                                    .map(|&row| {
                                        t.visible.binary_search(&row).ok()?;
                                        t.history.commits.get(row).cloned()
                                    })
                                    .collect::<Option<Vec<_>>>()
                                else {
                                    return;
                                };
                                s.open_mail_patch(commits, w, cx);
                            }))
                        }),
                )
            })
            .child(div().flex_1())
            .child(
                btn("history-mark-compare", p, true)
                    .h(px(23.))
                    .child(if slim { "比较" } else { "比较两端" })
                    .tooltip(tip("从所选最下行比较到最上行，比较两个快照   Enter", p))
                    .when(!compare, |b| b.opacity(0.45))
                    .when(compare, |b| {
                        b.on_click(cx.listener(move |s, _, _, cx| {
                            if s.accepts_history_frame(frame) {
                                s.tabs[s.active].compare_selection(&s.jobs);
                                cx.notify();
                            }
                        }))
                    }),
            )
            .child(
                btn("history-mark-done", p, false)
                    .h(px(23.))
                    .child(if slim { "退出" } else { "退出多选" })
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if s.accepts_history_frame(frame) {
                            s.toggle_history_selection(w, cx)
                        }
                    })),
            );
        div().flex_shrink_0().child(controls)
    }
}

#[cfg(test)]
mod tests {
    use super::Selection;

    #[test]
    fn marked_or_empty_selection_never_reuses_the_old_single_commit() {
        let mut tab = super::Tab {
            selected: Some(0),
            ..Default::default()
        };
        assert!(tab.single_commit_actions());
        let mut marked = Selection::new(Some(0));
        marked.pick(0, &[0, 1, 2], false);
        tab.panel.selection = Some(marked);
        assert!(!tab.single_commit_actions());
        for row in [1, 2] {
            tab.panel
                .selection
                .as_mut()
                .unwrap()
                .pick(row, &[0, 1, 2], false);
            assert_eq!(tab.selected, Some(0));
            assert!(!tab.single_commit_actions());
        }
        tab.panel.selection = None;
        assert!(tab.single_commit_actions());
        tab.show_local = true;
        assert!(!tab.single_commit_actions());
    }

    #[test]
    fn jumping_across_a_merge_keeps_the_single_commit_and_scrolls_by_display_position() {
        use super::{Jump, ScrollStrategy, Tab};
        let mut tab = Tab {
            history: std::sync::Arc::new(super::super::tests::history(&[
                ("tip", &["merge"]),
                ("merge", &["a", "b"]),
                ("a", &["root"]),
                ("b", &["root"]),
                ("root", &[]),
            ])),
            visible: vec![0, 1, 3, 4],
            selected: Some(1),
            ..Default::default()
        };
        tab.panel.selection = Some(tab.initial_selection());
        tab.focus_history_pages();
        let original = tab.history_frame();
        tab.jump_selection(Jump::End { extend: true });
        assert_ne!(tab.history_frame(), original);
        assert_eq!(tab.marked_rows().unwrap(), [1, 3, 4]);
        assert_eq!(tab.selected, Some(1));
        assert_eq!(tab.history_list_cursor(), Some(4));
        assert_eq!(tab.panel.trail.counts(), [0, 0]);
        let pending = tab.list_scroll.0.borrow().deferred_scroll_to_item.unwrap();
        assert_eq!(pending.item_index, 3);
        assert_eq!(pending.strategy, ScrollStrategy::Top);
        assert!(pending.scroll_strict);
        tab.jump_selection(Jump::Home { extend: true });
        assert_eq!(tab.marked_rows().unwrap(), [0, 1]);
        assert_eq!(tab.selected, Some(1));
        assert_eq!(tab.history_list_cursor(), Some(0));
    }

    #[test]
    fn sparse_range_and_toggles_preserve_the_display_order() {
        let mut s = Selection::new(Some(13));
        let visible = [1, 4, 9, 13, 16];
        s.pick(4, &visible, true);
        assert_eq!(s.rows, [4, 9, 13]);
        assert_eq!(s.pair(), Some((13, 4)));
        s.pick(9, &visible, false);
        assert_eq!(s.rows, [4, 13]);
        s.pick(5, &visible, false);
        assert_eq!(s.rows, [4, 13]);
        s.pick(4, &visible, false);
        assert_eq!(s.pair(), None);
        assert_eq!(s.step(&visible, true, false), Some(2));
        assert_eq!(s.step(&visible, true, true), Some(3));
        assert_eq!(s.step(&visible, true, true), Some(4));
        assert_eq!(s.rows, [9, 13, 16]);
        assert_eq!(s.step(&[], false, false), None);
    }
}
