//! Six optional application-local function keys. Persist stable navigation
//! codes only. External tools, scripts, writes and paths are not bindings.
use super::*;
use crate::navigation::Command;
use std::collections::BTreeMap;

const KEYS: [&str; 6] = ["F2", "F4", "F6", "F7", "F8", "F9"];
const COLS: usize = 2;

// The same allowlist is used for parsing, routing and the chooser.
const ACTIONS: [(&str, &str, Option<Command>); 20] = [
    ("", "不分配", None),
    ("overview", "仓库总览", Some(Command::Overview)),
    ("history", "提交历史", Some(Command::History)),
    ("changes", "本地修改", Some(Command::Changes)),
    ("branches", "分支管理", Some(Command::Branches)),
    ("tags", "标签管理", Some(Command::Tags)),
    ("worktrees", "工作树管理", Some(Command::Trees)),
    ("stashes", "储藏列表", Some(Command::Stashes)),
    ("activity", "操作记录", Some(Command::Activity)),
    ("closed-tabs", "最近关闭", Some(Command::ClosedTabs)),
    ("find", "搜索提交", Some(Command::Find)),
    ("find-file", "仓库文件", Some(Command::FindFile)),
    ("find-changes", "查找本地变更", Some(Command::FindChanges)),
    ("find-diff", "查找差异", Some(Command::FindDiff)),
    ("go-line", "转到行号或字节", Some(Command::GoLine)),
    ("columns", "单栏与双栏", Some(Command::Split)),
    ("history-focus", "聚焦提交图", Some(Command::HistoryFocus)),
    ("zen", "聚焦差异", Some(Command::Zen)),
    ("sidebar", "切换侧边栏", Some(Command::Sidebar)),
    ("files", "切换文件列表", Some(Command::Files)),
];

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Bindings([usize; KEYS.len()]);

impl Serialize for Bindings {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.0
            .iter()
            .enumerate()
            .filter_map(|(slot, &value)| (value != 0).then_some((KEYS[slot], ACTIONS[value].0)))
            .collect::<BTreeMap<_, _>>()
            .serialize(s)
    }
}

impl<'de> Deserialize<'de> for Bindings {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let saved = serde_json::Value::deserialize(d)?;
        let mut map = Self::default();
        // Never reject the entire session because a newer client knows
        // another action. Resolve duplicates in physical key order.
        for (slot, key) in KEYS.iter().enumerate() {
            if let Some(code) = saved.get(*key).and_then(|v| v.as_str())
                && let Some(value) = ACTIONS.iter().position(|e| e.0 == code)
                && let Ok(next) = map.assigned(slot, value)
            {
                map = next;
            }
        }
        Ok(map)
    }
}

impl Bindings {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.iter().all(|x| *x == 0)
    }
    fn conflict(&self, slot: usize, value: usize) -> Option<usize> {
        if value == 0 {
            return None;
        }
        self.0
            .iter()
            .position(|&n| n == value)
            .filter(|&i| i != slot)
    }
    fn assigned(mut self, slot: usize, value: usize) -> Result<Self, &'static str> {
        if slot >= KEYS.len() || value >= ACTIONS.len() {
            return Err("无效功能键");
        }
        if let Some(owner) = self.conflict(slot, value) {
            return Err(KEYS[owner]);
        }
        self.0[slot] = value;
        Ok(self)
    }

    pub(crate) fn key(self, cmd: Command) -> Option<&'static str> {
        self.0
            .iter()
            .position(|&index| ACTIONS[index].2 == Some(cmd))
            .map(|i| KEYS[i])
    }
    pub(crate) fn route(self, ev: &KeyDownEvent) -> Option<Command> {
        let slot = key_slot(ev)?;
        ACTIONS[self.0[slot]].2
    }
}

fn plain_press(ev: &KeyDownEvent) -> bool {
    let k = &ev.keystroke;
    let m = k.modifiers;
    !ev.is_held
        && !ev.prefer_character_input
        && k.key_char.is_none()
        && !(m.alt || m.control || m.shift || m.platform || m.function)
}

fn key_slot(ev: &KeyDownEvent) -> Option<usize> {
    if !plain_press(ev) {
        return None;
    }
    KEYS.iter()
        .position(|key| key.eq_ignore_ascii_case(&ev.keystroke.key))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Edit {
    ticket: u64,
    slot: usize,
    selected: usize,
    before: Bindings,
}

impl Edit {
    fn new(ticket: u64, slot: usize, before: Bindings) -> Option<Self> {
        Some(Self {
            ticket,
            slot,
            selected: *before.0.get(slot)?,
            before,
        })
    }
    fn moved(self, key: &str) -> Option<Self> {
        let row = self.selected / COLS;
        let col = self.selected % COLS;
        let height = ACTIONS.len() / COLS;
        let selected = match key {
            "left" | "right" => row * COLS + 1 - col,
            "down" => ((row + 1) % height) * COLS + col,
            "up" => ((row + height - 1) % height) * COLS + col,
            "home" | "delete" => 0,
            "end" => ACTIONS.len() - 1,
            _ => return None,
        };
        Some(Self { selected, ..self })
    }
}

// Key editing is a local draft. Both presses and displayed callbacks carry
// the editor instance so an old row cannot save to a new function key.
impl Shell {
    fn key_page(&mut self) -> Option<&mut Panel> {
        self.preferences
            .as_mut()
            .filter(|p| p.page == Page::Shortcuts)
    }
    fn edit_key(&mut self, slot: usize, cx: &mut Context<Self>) {
        if !self
            .preferences
            .as_ref()
            .is_some_and(|p| p.page == Page::Shortcuts && p.key_edit.is_none())
        {
            return;
        }
        self.next += 1;
        let draft = Edit::new(self.next, slot, self.settings.choices.function_keys);
        if let Some(panel) = self.key_page() {
            panel.key_edit = draft;
            panel.key_error.clear();
            cx.notify();
        }
    }
    fn set_key_choice(&mut self, old: Edit, next: Option<Edit>, cx: &mut Context<Self>) {
        if let Some(panel) = self.key_page().filter(|p| p.key_edit == Some(old)) {
            panel.key_edit = next;
            panel.key_error.clear();
            cx.notify();
        }
    }
    fn apply_key_choice(&mut self, edit: Edit, cx: &mut Context<Self>) {
        let old = self.settings.choices.function_keys;
        if old != edit.before
            || !self
                .preferences
                .as_ref()
                .is_some_and(|p| p.page == Page::Shortcuts && p.key_edit == Some(edit))
        {
            return;
        }
        let Ok(new) = old.assigned(edit.slot, edit.selected) else {
            return;
        };
        if new != old {
            self.settings.choices.function_keys = new;
            if let Err(error) = self.try_save() {
                self.settings.choices.function_keys = old;
                if let Some(panel) = self.key_page() {
                    panel.key_error = format!("功能键未保存 · {error}");
                    trace(self.startup, "function-key-save-failed");
                }
                cx.notify();
                return;
            }
            trace(self.startup, "function-key-changed");
        }
        self.set_key_choice(edit, None, cx)
    }
    pub(super) fn function_edit_keys(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let Some(panel) = self
            .preferences
            .as_ref()
            .filter(|p| p.page == Page::Shortcuts)
        else {
            return false;
        };
        if let Some(edit) = panel.key_edit {
            if plain_press(ev) {
                let key = ev.keystroke.key.as_str();
                match key {
                    "escape" => self.set_key_choice(edit, None, cx),
                    "enter" => self.apply_key_choice(edit, cx),
                    _ => {
                        if let Some(next) = edit.moved(key) {
                            self.set_key_choice(edit, Some(next), cx)
                        }
                    }
                }
            }
            return true;
        }
        if let Some(slot) = key_slot(ev) {
            self.edit_key(slot, cx);
            return true;
        }
        false
    }
    pub(super) fn function_key_list(&self, p: Colors, cx: &Context<Self>) -> Div {
        let map = self.settings.choices.function_keys;
        let mut body = col()
            .p_3()
            .gap_2()
            .bg(rgb(p.panel))
            .border_1()
            .border_color(rgb(p.line))
            .rounded_md()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("常用操作 · 功能键"),
            )
            .child(
                div()
                    .text_size(p.font(12.))
                    .text_color(rgb(p.dim))
                    .child("点选或按下功能键进行分配。保留原有快捷键，编辑文本时暂停。"),
            );
        for first in [0, 3] {
            let mut line = row().gap_2().w_full();
            for i in first..first + 3 {
                let slot = KEYS[i];
                let label = ACTIONS[map.0[i]].1;
                let key = btn(("fn-slot", i), p, false)
                    .flex_1()
                    .min_w_0()
                    .h(px(32.))
                    .bg(rgb(p.bg))
                    .aria_label(format!("{slot} · {label}"))
                    .tooltip(tip(format!("{slot} · {label}"), p))
                    .child(badge(p, slot))
                    .child(cut().flex_1().child(label))
                    .on_click(cx.listener(move |s, _, _, cx| s.edit_key(i, cx)));
                line = line.child(key);
            }
            body = body.child(line);
        }
        body
    }

    pub(super) fn function_editor(&self, edit: Edit, p: Colors, cx: &Context<Self>) -> Div {
        let key = KEYS[edit.slot];
        let old = ACTIONS[edit.before.0[edit.slot]].1;
        let label = ACTIONS[edit.selected].1;
        let conflict = edit.before.conflict(edit.slot, edit.selected);
        let mut header = row()
            .gap_2()
            .child(badge(p, key))
            .child(cut().flex_1().child(format!("{old}  →  {label}")))
            .child(
                btn("fn-cancel", p, false)
                    .child("取消")
                    .on_click(cx.listener(move |s, _, _, cx| s.set_key_choice(edit, None, cx))),
            );
        if conflict.is_none() {
            header = header.child(
                primary("fn-apply", p)
                    .child("确定")
                    .on_click(cx.listener(move |s, _, _, cx| s.apply_key_choice(edit, cx))),
            );
        }
        let error = self
            .preferences
            .as_ref()
            .map(|q| q.key_error.as_str())
            .unwrap_or_default();
        let note = if !error.is_empty() {
            error.to_owned()
        } else if let Some(slot) = conflict {
            format!("{} 已使用此操作。请先取消该键的分配。", KEYS[slot])
        } else {
            "方向键选择，Enter 确定，Esc 取消。Delete 选中“不分配”。".to_string()
        };
        let mut body = col().gap_2().child(header).child(
            div()
                .text_size(p.font(12.))
                .text_color(rgb(if !error.is_empty() || conflict.is_some() {
                    p.red
                } else {
                    p.dim
                }))
                .child(note),
        );
        for (row_index, entries) in ACTIONS.chunks(COLS).enumerate() {
            let mut line = row().gap_2();
            for (col, (_, text, _)) in entries.iter().enumerate() {
                let i = row_index * COLS + col;
                let selected = i == edit.selected;
                let mut item = btn(("fn-choice", i), p, selected)
                    .flex_1()
                    .min_w_0()
                    .h(px(30.))
                    .child(cut().flex_1().child(*text))
                    .aria_label(*text)
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.set_key_choice(
                            edit,
                            Some(Edit {
                                selected: i,
                                ..edit
                            }),
                            cx,
                        );
                    }));
                if selected {
                    item = crate::probe::instrument(item, &("fn-selected", i).into())
                        .child(draw(Glyph::Check, 14.));
                }
                if let Some(at) = edit.before.conflict(edit.slot, i) {
                    item = item.child(badge(p, KEYS[at]));
                }
                line = line.child(item);
            }
            body = body.child(line)
        }
        body
    }
}

#[cfg(test)]
#[path = "function_keys_tests.rs"]
mod tests;
