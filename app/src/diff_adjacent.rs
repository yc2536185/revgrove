//! Browse only the projected leaves of the current changes pane. The file
//! preview can differ from both the list cursor and the batch selection.
use super::*;
use crate::glyph::{Glyph, draw};
use model::Neighbours;

#[cfg(test)]
#[path = "diff_adjacent_tests.rs"]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Direction {
    Previous,
    Next,
}

impl Direction {
    fn shortcut(event: &KeyDownEvent, focused: impl FnOnce() -> bool) -> Option<Self> {
        let k = &event.keystroke;
        let m = k.modifiers;
        if !m.control
            || !m.alt
            || m.shift
            || m.platform
            || m.function
            || event.is_held
            || event.prefer_character_input
            || k.key_char.is_some()
        {
            return None;
        }
        let step = match k.key.as_str() {
            "pageup" => Self::Previous,
            "pagedown" => Self::Next,
            _ => return None,
        };
        focused().then_some(step)
    }

    fn destination(self, files: Neighbours) -> Result<usize, &'static str> {
        match self {
            Self::Previous => files.previous.ok_or("已是首个可见文件"),
            Self::Next => files.next.ok_or("已是末个可见文件"),
        }
    }
}

// A file request can change without a new commit, and filters, view switches
// or folds can change the two destinations without a new file request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Browse {
    history: history::HistoryFrame,
    file: worker::Key,
    local: Option<(bool, worker::Key)>,
    visible: Neighbours,
}

impl Tab {
    fn browse_files(&self) -> Result<Browse, &'static str> {
        if self.demo
            || self.showing_commit_details()
            || self.history_only
            || self.comparing_file_revisions()
            || self.inspecting.is_some()
        {
            return Err("请先返回变更文件差异");
        }
        if self.history_popup_open() || (!self.show_local && self.marked_rows().is_some()) {
            return Err("请先退出提交菜单或多选");
        }
        if self.loading
            || self.stale
            || self.parked
            || self.open_file.is_some()
            || self.inspect_target.is_some()
        {
            return Err("请等待当前仓库完成加载");
        }
        if self.diff.reader_dragging() || self.media.as_ref().is_some_and(|m| m.dragging()) {
            return Err("请先结束拖动");
        }
        if (self.diff.has_field() && (self.patch.is_some() || self.changing_context()))
            || self.paged.as_ref().is_some_and(|p| p.handles_escape(false))
        {
            return Err("请先结束查找、跳转或翻页");
        }
        let current = self.file.ok_or("请先选择变更文件")?;
        let visible = self.change_list.model.neighbours(&self.files, current)?;
        let history = self.history_frame();
        let local = match (&self.target, self.show_local, self.staged) {
            (Some(DiffTarget::Commit(_) | DiffTarget::Range(..)), false, _)
                if self.accepts_history_frame(history) =>
            {
                None
            }
            (Some(DiffTarget::Staged), true, true) | (Some(DiffTarget::Worktree), true, false)
                if !self.status_pending
                    && self.dirty.is_none()
                    && self.status.is_some()
                    && [Some(visible.current), visible.previous, visible.next]
                        .into_iter()
                        .flatten()
                        .all(|i| included(&self.files[i], self.staged)) =>
            {
                Some((self.staged, self.key(Scope::Status)))
            }
            _ => return Err("请等待当前文件列表刷新"),
        };
        Ok(Browse {
            history,
            file: self.key(Scope::File),
            local,
            visible,
        })
    }
}

impl Shell {
    fn active_files(&self, cx: &Context<Self>) -> Result<Browse, &'static str> {
        if self.overview
            || !self.can_open()
            || self.drag != 0
            || self.scroll_drag.is_some()
            || cx.has_active_drag()
        {
            return Err("请先关闭弹窗或结束拖动");
        }
        let tab = self
            .tabs
            .get(self.active)
            .filter(|t| t.repo.is_some())
            .ok_or("请先打开仓库")?;
        if self.search.read(cx).is_composing()
            || tab.side_composing(cx)
            || tab.change_list.input.as_ref().is_some_and(|field| {
                let field = field.read(cx);
                field.is_composing()
                    || field.content.as_ref() != tab.change_list.model.query.as_str()
            })
        {
            return Err("请先完成输入或等待筛选生效");
        }
        tab.browse_files()
    }

    fn browse_adjacent(
        &mut self,
        direction: Direction,
        painted: Option<Browse>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Ok(live) = self.active_files(cx) else {
            return;
        };
        if painted.is_some_and(|old| old != live) {
            return;
        }
        let Ok(source) = direction.destination(live.visible) else {
            return;
        };
        // A preview uses the shared cancellation, scroll and selection path.
        // It never turns an untracked row into an explicit move request.
        self.tabs[self.active].select_file(source, &self.jobs);
        if painted.is_some() {
            self.focus.focus(w, cx);
        }
        trace(
            self.startup,
            match direction {
                Direction::Previous => "diff-file-prev",
                Direction::Next => "diff-file-next",
            },
        );
        cx.notify();
    }

    pub(super) fn adjacent_file_key(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(direction) = Direction::shortcut(event, || {
            self.focus.is_focused(w)
                || self
                    .tabs
                    .get(self.active)
                    .is_some_and(|t| t.change_list.list_focused(w))
        }) else {
            return false;
        };
        self.browse_adjacent(direction, None, w, cx);
        true
    }

    pub(crate) fn adjacent_file_buttons(&self, p: Colors, cx: &Context<Self>) -> Stateful<Div> {
        let t = &self.tabs[self.active];
        let scope: ElementId = match (t.show_local, t.staged) {
            (false, _) => "diff-files-history",
            (true, false) => "diff-files-worktree",
            (true, true) => "diff-files-index",
        }
        .into();
        let mut pair = probe::instrument(row().id(scope.clone()).relative(), &scope)
            .flex_shrink_0()
            .gap_px();
        let wide = self.nav.panels.reader >= 900.;
        let files = self.active_files(cx);
        for (direction, id, disabled, label, hint, glyph) in [
            (
                Direction::Previous,
                "diff-file-prev",
                "diff-file-prev-disabled",
                "上一文件",
                "Ctrl+Alt+PageUp",
                Glyph::Back,
            ),
            (
                Direction::Next,
                "diff-file-next",
                "diff-file-next-disabled",
                "下一文件",
                "Ctrl+Alt+PageDown",
                Glyph::Forward,
            ),
        ] {
            let target = files.and_then(|f| direction.destination(f.visible).map(|i| (f, i)));
            let tip_text = match target {
                Ok((frame, i)) => format!(
                    "{label}   {hint}\n{}\n当前文件 {}/{}，按可见文件顺序",
                    t.files[i].path.display(),
                    frame.visible.position,
                    frame.visible.count
                ),
                Err(reason) => format!("{label}   {hint}\n{reason}"),
            };
            let button = btn(id, p, false)
                .px_1()
                .gap_1()
                .justify_center()
                .child(draw(glyph, 15.))
                .when(wide, |d| d.child(label))
                .aria_label(label)
                .tooltip(tip(tip_text, p));
            let button = if let Ok((frame, _)) = target {
                button.on_click(cx.listener(move |s, _, w, cx| {
                    cx.stop_propagation();
                    s.browse_adjacent(direction, Some(frame), w, cx);
                }))
            } else {
                probe::instrument(button.cursor_default().opacity(0.42), &disabled.into())
            };
            pair = pair.child(button);
        }
        pair
    }
}
