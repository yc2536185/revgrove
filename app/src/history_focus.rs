//! Expand the graph without discarding the current review. Hidden preview
//! controls do not receive keystrokes, and a new selection defers its content.
use super::*;
use crate::{
    glyph::{Glyph, draw},
    navigation::Command,
    ui::*,
};

impl Tab {
    pub(crate) fn restore_history_detail(&mut self, jobs: &Jobs) {
        if std::mem::take(&mut self.history_only)
            && self.metadata.deferred_files
            && !self.show_local
            && self.selected.is_some()
        {
            self.show_details(self.detail_open, jobs);
        }
    }
    fn graph_label(&self) -> String {
        if let Some(label) = &self.custom_compare {
            return label.clone();
        }
        if let Some(commit) = self.selected.and_then(|i| self.history.commits.get(i)) {
            return format!("{}   {}", short(&commit.id), commit.subject);
        }
        "未选择提交".to_string()
    }
}

impl Shell {
    pub(crate) fn history_only(&self) -> bool {
        !self.overview
            && !self.nav.zen
            && self
                .tabs
                .get(self.active)
                .is_some_and(|t| t.history_only && !t.show_local)
    }
    pub(crate) fn toggle_history_focus(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self
            .tabs
            .get_mut(self.active)
            .filter(|t| !t.show_local && t.inspecting.is_none())
        else {
            return;
        };
        self.nav.zen = false;
        self.scroll_drag = None;
        self.drag = 0;
        self.file_menu = None;
        if tab.history_only {
            tab.restore_history_detail(&self.jobs);
            trace(self.startup, "history-detail-restored");
        } else {
            tab.history_only = true;
            trace(self.startup, "history-detail-collapsed");
        }
        self.focus.focus(w, cx);
        cx.notify();
    }
    pub(crate) fn history_focus_shortcut(&self) -> &'static str {
        if self.settings.choices.classic_keys {
            "Ctrl+J"
        } else {
            "Ctrl+Shift+J"
        }
    }
    pub(crate) fn restore_detail_bar(
        &self,
        p: Colors,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let t = &self.tabs[self.active];
        btn("history-restore", p, false)
            .w_full()
            .h(px(32.))
            .flex_shrink_0()
            .gap_2()
            .bg(rgb(p.panel))
            .child(draw(Glyph::History, 15.))
            .child(cut().flex_1().child(t.graph_label()))
            .child("展开详情")
            .child(badge(p, self.history_focus_shortcut()))
            .aria_label("展开当前选择的详情")
            .on_click(cx.listener(|s, _, w, cx| s.invoke(Command::HistoryFocus, w, cx)))
    }
    pub(crate) fn collapsed_detail_key(
        &mut self,
        e: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let k = &e.keystroke;
        let m = k.modifiers;
        if !self.focus.is_focused(w) || m.alt || m.platform || m.shift {
            return false;
        }
        if !m.control && matches!(k.key.as_str(), "escape" | "enter") {
            if !e.is_held {
                self.invoke(Command::HistoryFocus, w, cx);
            }
            return true;
        }
        if m.control && matches!(k.key.as_str(), "c" | "insert") {
            let tab = &self.tabs[self.active];
            if !e.is_held
                && let Some(commit) = tab.selected.and_then(|i| tab.history.commits.get(i))
            {
                cx.write_to_clipboard(ClipboardItem::new_string(commit.id.clone()));
                self.notice = "已复制提交 ID".into();
                cx.notify();
            }
            return true;
        }
        false
    }
}
