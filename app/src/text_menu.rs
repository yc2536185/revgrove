//! Window-local edit menu. The input owns the editor state and the menu
//! keeps only a weak target, so dismissing a dialog cannot revive an editor.
use super::TextInput;
use crate::{Shell, ui::*};
use gpui::{prelude::*, *};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Edit {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    Delete,
    SelectAll,
}

const COMMANDS: [(Edit, &str, &str, &str); 7] = [
    (Edit::Undo, "input-undo", "撤销", "Ctrl+Z"),
    (Edit::Redo, "input-redo", "重做", "Ctrl+Y"),
    (Edit::Cut, "input-cut", "剪切", "Ctrl+X"),
    (Edit::Copy, "input-copy", "复制", "Ctrl+C"),
    (Edit::Paste, "input-paste", "粘贴", "Ctrl+V"),
    (Edit::Delete, "input-delete", "删除", "Delete"),
    (Edit::SelectAll, "input-all", "全选", "Ctrl+A"),
];

pub(crate) struct Menu {
    target: WeakEntity<TextInput>,
    point: Point<Pixels>,
    current: Option<usize>,
}

impl TextInput {
    pub(super) fn context_menu(
        &mut self,
        e: &MouseDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        if self.is_composing() {
            return;
        }
        if let Some(pos) = self.hit(e.position) {
            let range = self.selection();
            if range.is_empty() || pos < range.start || pos > range.end {
                self.buffer.move_to(pos, false);
                self.moved(w, cx);
            }
        }
        self.show_menu(e.position, w, cx);
    }

    pub(super) fn menu_at_caret(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let p = self
            .last
            .as_ref()
            .and_then(|l| l.rectangles(self.caret..self.caret).into_iter().next())
            .map(|b| b.bottom_left())
            .unwrap_or_else(|| w.mouse_position());
        self.show_menu(p, w, cx)
    }
    fn show_menu(&mut self, point: Point<Pixels>, w: &mut Window, cx: &mut Context<Self>) {
        let target = cx.weak_entity();
        self.selecting = false;
        self.focus.focus(w, cx);
        w.defer(cx, move |w, cx| {
            if let Some(shell) = w.root::<Shell>().flatten()
                && target.upgrade().is_some()
            {
                shell.update(cx, |s, cx| {
                    s.input_menu = Some(Menu {
                        target,
                        point,
                        current: None,
                    });
                    s.focus.focus(w, cx);
                    cx.notify();
                })
            }
        });
    }
    fn enabled(&self, cmd: Edit) -> bool {
        match cmd {
            Edit::Cut | Edit::Copy | Edit::Delete => !self.selection().is_empty(),
            Edit::Undo => self.can_undo(false),
            Edit::Redo => self.can_undo(true),
            Edit::SelectAll => !self.content.is_empty(),
            Edit::Paste => true,
        }
    }
    fn apply_edit(&mut self, cmd: Edit, w: &Window, cx: &mut Context<Self>) {
        if self.is_composing() || !self.enabled(cmd) {
            return;
        }
        match cmd {
            Edit::Undo | Edit::Redo => self.buffer.undo(cmd == Edit::Redo),
            Edit::Delete => self.buffer.replace(None, ""),
            Edit::Copy | Edit::Cut => {
                let text = self.content[self.selection()].replace('\n', "\r\n");
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                if cmd == Edit::Copy {
                    return;
                }
                self.buffer.replace(None, "");
            }
            Edit::Paste => {
                let Some(text) = cx.read_from_clipboard().and_then(|v| v.text()) else {
                    return;
                };
                if text.is_empty() || self.reject_line(&text, w, cx) {
                    return;
                }
                self.buffer.replace(None, &text);
            }
            Edit::SelectAll => {
                self.select_all(w, cx);
                return;
            }
        }
        self.changed(w, cx);
    }
}

impl Shell {
    fn edit_command(&mut self, cmd: Option<Edit>, w: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.input_menu.take() else {
            return;
        };
        if let Some(input) = menu.target.upgrade() {
            input.update(cx, |e, cx| {
                e.focus.focus(w, cx);
                if let Some(c) = cmd {
                    e.apply_edit(c, w, cx)
                }
            });
        }
        cx.notify()
    }

    pub(crate) fn input_menu_keys(
        &mut self,
        e: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(menu) = &mut self.input_menu else {
            return false;
        };
        let key = e.keystroke.key.as_str();
        let m = e.keystroke.modifiers;
        let len = COMMANDS.len();
        cx.stop_propagation();
        w.prevent_default();
        match key {
            "up" | "down" | "tab" | "home" | "end" => {
                let Some(target) = menu.target.upgrade() else {
                    self.input_menu = None;
                    return true;
                };
                let back = matches!(key, "up" | "end") || key == "tab" && m.shift;
                let start = match key {
                    "home" => 0,
                    "end" => len - 1,
                    _ if back => (menu.current.unwrap_or(0) + len - 1) % len,
                    _ => menu.current.map_or(0, |i| (i + 1) % len),
                };
                menu.current = (0..len)
                    .map(|n| {
                        if back {
                            (start + len - n) % len
                        } else {
                            (start + n) % len
                        }
                    })
                    .find(|&i| target.read(cx).enabled(COMMANDS[i].0));
                cx.notify();
            }
            "enter" | "space" if !e.is_held => {
                if let Some(i) = menu.current {
                    self.edit_command(Some(COMMANDS[i].0), w, cx)
                }
            }
            "escape" => self.edit_command(None, w, cx),
            _ if !m.alt && !m.platform && !e.is_held => {
                let cmd = match (m.control, key) {
                    (true, "a") => Edit::SelectAll,
                    (true, "c" | "insert") => Edit::Copy,
                    (true, "x") => Edit::Cut,
                    (true, "v") => Edit::Paste,
                    (true, "z") if !m.shift => Edit::Undo,
                    (true, "y" | "z") => Edit::Redo,
                    (false, "delete") if !m.shift => Edit::Delete,
                    _ => return true,
                };
                self.edit_command(Some(cmd), w, cx)
            }
            _ => {}
        }
        true
    }

    pub(crate) fn input_menu_view(
        &self,
        p: Colors,
        w: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let menu = self.input_menu.as_ref()?;
        let input = menu.target.upgrade()?;
        let input = input.read(cx);
        let size = w.viewport_size();
        let left = menu
            .point
            .x
            .min((size.width - px(218.)).max(px(4.)))
            .max(px(4.));
        let top = menu
            .point
            .y
            .min((size.height - px(229.)).max(px(4.)))
            .max(px(4.));
        let mut popup = col()
            .absolute()
            .left(left)
            .top(top)
            .w(px(210.))
            .p_1()
            .bg(rgb(p.panel))
            .rounded_md()
            .shadow_lg()
            .border_1()
            .border_color(rgb(p.line))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        for (i, (cmd, id, title, key)) in COMMANDS.into_iter().enumerate() {
            if i == 2 || i == 6 {
                popup = popup.child(div().mx_1().my(px(3.)).h(px(1.)).bg(rgb(p.line)))
            }
            let enabled = input.enabled(cmd);
            let text = row()
                .w_full()
                .gap_3()
                .child(div().flex_1().child(title))
                .child(div().text_size(px(12.)).text_color(rgb(p.dim)).child(key));
            popup = if enabled {
                popup.child(
                    btn(id, p, menu.current == Some(i))
                        .aria_label(title)
                        .w_full()
                        .h(px(28.))
                        .child(text)
                        .on_click(cx.listener(move |s, _, w, cx| s.edit_command(Some(cmd), w, cx))),
                )
            } else {
                popup.child(
                    row()
                        .px_2()
                        .h(px(28.))
                        .opacity(0.5)
                        .text_color(rgb(p.dim))
                        .child(text),
                )
            }
        }
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|s, _, w, cx| {
                        cx.stop_propagation();
                        s.edit_command(None, w, cx)
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|s, _, w, cx| {
                        cx.stop_propagation();
                        s.edit_command(None, w, cx)
                    }),
                )
                .child(popup)
                .into_any_element(),
        )
    }
}
