//! Shared history and local changes browser. The current preview and the
//! explicit multi-selection are independent: batch writes must read the
//! validated selected_changes snapshot, never a range of projected rows.

use super::*;
use std::cell::OnceCell;
use ui::*;

#[path = "diff_adjacent.rs"]
mod adjacent;
#[path = "change_panes.rs"]
mod panes;
pub(crate) use panes::included;
#[path = "change_menu.rs"]
mod menu;
#[path = "change_list_model.rs"]
mod model;
pub(super) use menu::FileMenu;
use model::{Item, Model, Pick};

const HEIGHT: f32 = 28.;

#[derive(Default)]
pub(crate) struct ChangeListState {
    model: Model,
    other: panes::Other,
    focus: OnceCell<FocusHandle>,
    input: Option<Entity<TextInput>>,
    pub(crate) scroll: UniformListScrollHandle,
}

impl ChangeListState {
    pub(crate) fn reveal_opened_file(&mut self) {
        self.input = None;
        self.model.filter(String::new());
    }
    pub fn unload(&mut self, jobs: &Jobs) {
        self.other = Default::default();
        let mut fresh = Model::default();
        fresh.flat = self.model.flat;
        fresh.query = self.model.query.clone();
        jobs.retire(std::mem::replace(&mut self.model, fresh));
        self.scroll = UniformListScrollHandle::new();
    }
    /// Call whenever Tab::files is assigned or cleared.
    pub(crate) fn reset(&mut self, changes: &[Change]) {
        self.model.reset(changes);
        self.other = Default::default();
        self.scroll = UniformListScrollHandle::new();
    }

    /// Call after assigning the source file ID in Tab::select_file.
    pub(crate) fn focus_file(&mut self, index: usize) {
        if let Some(row) = self.model.focus_file(index) {
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
    }

    pub(crate) fn selected_changes(&self, files: &[Change]) -> Vec<Change> {
        self.model.selected_changes(files)
    }

    pub(crate) fn selected_count(&self) -> usize {
        self.model.selected_count()
    }

    pub(crate) fn selected_untracked(&self, files: &[Change]) -> Option<Vec<Change>> {
        if self.model.selected_count() > 128 || !self.model.explicit_files() {
            return None;
        }
        let selected = self.model.selected_changes(files);
        (!selected.is_empty() && selected.iter().all(Change::is_untracked)).then_some(selected)
    }

    pub(crate) fn list_focused(&self, w: &Window) -> bool {
        self.focus.get().is_some_and(|f| f.is_focused(w))
    }
    fn focus(&self, cx: &App) -> &FocusHandle {
        self.focus.get_or_init(|| cx.focus_handle())
    }
    fn reveal(&self) {
        if let Some(row) = self.model.cursor {
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
    }
}

fn status(
    change: &Change,
    local: bool,
    staged: bool,
    p: Colors,
) -> (&'static str, &'static str, u32) {
    if local && change.is_conflicted() {
        return ("!", "冲突", p.red);
    }
    let kind = if local && !staged {
        change.worktree
    } else {
        change.index
    };
    match kind {
        'A' => ("A", "新增", p.green),
        'D' => ("D", "删除", p.red),
        '?' => ("?", "未跟踪", p.dim),
        'R' => ("R", "重命名", p.accent),
        'C' => ("C", "复制", p.accent),
        'T' => ("T", "类型变化", p.accent),
        'U' => ("!", "冲突", p.red),
        _ => ("M", "修改", p.accent),
    }
}

fn file_icon(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "png" | "jpeg" | "jpg" | "webp" | "gif" | "ico" | "bmp" | "svg" => "\u{eb9f}",
        "zip" | "gz" | "xz" | "7z" | "rar" | "tar" => "\u{f012}",
        "rs" | "c" | "h" | "cpp" | "hpp" | "cs" | "py" | "js" | "ts" | "css" | "go" | "html"
        | "v" | "sv" | "st" | "vhd" | "vhdl" => "\u{e943}",
        "json" | "yaml" | "yml" | "toml" | "ini" | "cfg" => "\u{e713}",
        _ => "\u{e8a5}",
    }
}

fn path_label(tab: &Tab, path: &Path) -> String {
    let base = tab
        .repo
        .as_ref()
        .map_or(tab.path.as_path(), |r| r.root.as_path());
    base.join(path).display().to_string()
}

impl Shell {
    fn select_change(&mut self, row: usize, pick: Pick, w: &mut Window, cx: &mut Context<Self>) {
        let tab = &mut self.tabs[self.active];
        if let Some(source) = tab.change_list.model.choose(row, pick) {
            tab.select_file(source, &self.jobs);
        }
        tab.change_list.focus(cx).focus(w, cx);
        tab.change_list.reveal();
        trace(
            self.startup,
            &format!(
                "change-selection count={}",
                tab.change_list.selected_count()
            ),
        );
        cx.notify();
    }

    fn filter_changes(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let tab = &mut self.tabs[self.active];
        if tab.change_list.input.is_some() {
            tab.change_list.input = None;
            tab.change_list.model.filter(String::new());
            if let Some(id) = tab.file {
                tab.change_list.focus_file(id);
            }
            tab.change_list.focus(cx).focus(w, cx);
        } else {
            let id = tab.id;
            let input = TextInput::create("按路径筛选，空格分词", cx);
            cx.observe(&input, move |shell, field, cx| {
                let Some(tab) = shell.tabs.iter_mut().find(|t| t.id == id) else {
                    return;
                };
                if tab.change_list.input.as_ref() != Some(&field) {
                    return;
                }
                let query = field.read(cx).content.as_ref();
                if tab.change_list.model.query != query {
                    tab.change_list.model.filter(query.to_owned());
                    trace(
                        shell.startup,
                        &format!("change-filter matches={}", tab.change_list.model.matching()),
                    );
                    tab.change_list
                        .scroll
                        .scroll_to_item(0, ScrollStrategy::Top);
                    cx.notify();
                }
            })
            .detach();
            input.focus_handle(cx).focus(w, cx);
            tab.change_list.input = Some(input);
        }
        cx.notify();
    }

    fn copy_change_paths(&mut self, absolute: bool, cx: &mut Context<Self>) {
        let tab = &self.tabs[self.active];
        let base = tab
            .repo
            .as_ref()
            .map_or(tab.path.as_path(), |r| r.root.as_path());
        let snapshot = tab.change_list.selected_changes(&tab.files);
        if let Some(paths) = Model::copied_paths(&snapshot, absolute.then_some(base)) {
            cx.write_to_clipboard(ClipboardItem::new_string(paths));
            self.notice = format!("已复制 {} 个文件路径", tab.change_list.selected_count());
        } else {
            self.notice = "请先选择文件或目录".into();
        }
        cx.notify();
    }

    /// Route after modal dialogs but before Diff and history shortcuts.
    pub(crate) fn change_list_keys(
        &mut self,
        ev: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.overview || self.actions.page.is_some() {
            return false;
        }
        if self.adjacent_file_key(ev, w, cx) {
            return true;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return false;
        };
        let k = &ev.keystroke;
        let key = k.key.as_str();
        let ctrl = k.modifiers.control;
        let shift = k.modifiers.shift;
        let list = &tab.change_list;
        let input = list
            .input
            .as_ref()
            .filter(|i| i.focus_handle(cx).is_focused(w));
        if !list.focus(cx).is_focused(w) && input.is_none() {
            return false;
        }
        if let Some(input) = input {
            if matches!(key, "enter" | "escape")
                && input.update(cx, |field, c| field.marked_text_range(w, c).is_some())
            {
                return true;
            }
            if key == "escape" {
                self.filter_changes(w, cx);
            } else if key == "enter" {
                if let Some(row) = list.model.first_file() {
                    self.select_change(row, Pick::default(), w, cx);
                }
            } else if ctrl && matches!(key, "f" | "g" | "o" | "tab" | "w") || key == "f5" {
                return false;
            }
            return true;
        }
        if k.modifiers.alt {
            return false;
        }
        let tab = &mut self.tabs[self.active];
        let list = &mut tab.change_list;
        let model = &mut list.model;
        let count = model.len();
        let current = model.cursor;
        match (ctrl, key) {
            (true, "a") => model.select_all(),
            (true, "c") => self.copy_change_paths(shift, cx),
            (_, "escape") => {
                if list.input.is_some() {
                    self.filter_changes(w, cx);
                } else {
                    model.clear_selection();
                    self.focus.focus(w, cx);
                }
            }
            (_, "left" | "right") => {
                model.horizontal(key == "right");
                list.reveal();
            }
            (_, "enter" | "space" | " ") => {
                if let Some(i) = current
                    && let Some(item) = model.item(i)
                {
                    if key == "enter" && item.kind == Item::Folder {
                        model.toggle(i);
                        list.reveal();
                    } else {
                        self.select_change(
                            i,
                            Pick {
                                additive: ctrl || key != "enter",
                                range: shift,
                            },
                            w,
                            cx,
                        );
                    }
                }
            }
            (_, "up" | "down" | "home" | "end" | "pageup" | "pagedown") => {
                if count == 0 {
                    return true;
                }
                let height = f32::from(list.scroll.0.borrow().base_handle.bounds().size.height);
                let page = ((height / HEIGHT) as usize).saturating_sub(1).max(1);
                let row = match key {
                    "home" => 0,
                    "end" => count - 1,
                    "up" => current.unwrap_or(0).saturating_sub(1),
                    "down" => current.map_or(0, |i| (i + 1).min(count - 1)),
                    "pageup" => current.unwrap_or(0).saturating_sub(page),
                    _ => (current.unwrap_or(0) + page).min(count - 1),
                };
                if !shift && (ctrl || model.item(row).is_some_and(|r| r.kind == Item::Folder)) {
                    model.cursor = Some(row);
                    list.reveal();
                } else {
                    self.select_change(
                        row,
                        Pick {
                            additive: ctrl,
                            range: shift,
                        },
                        w,
                        cx,
                    );
                }
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    fn change_row(
        &self,
        tab: &Tab,
        index: usize,
        p: Colors,
        w: &Window,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        let list = &tab.change_list;
        let item = list.model.item(index)?;
        let owner = tab.id;
        let projection = list.model.projection_id();
        let current = move |s: &Shell| {
            s.tabs
                .get(s.active)
                .is_some_and(|t| t.id == owner && t.change_list.model.projection_id() == projection)
        };
        let focused = list.model.cursor == Some(index) && list.focus(cx).is_focused(w);
        let active = item.selected != 0 && item.selected == item.total;
        let id = match item.kind {
            Item::Folder => ("change-dir", index),
            Item::File(source) => ("file", source),
        };
        let indent = (item.depth as f32 * 12.).min((self.nav.panels.files - 120.).max(12.));
        let mut entry = btn(id, p, active)
            .rounded_none()
            .h(px(HEIGHT))
            .w_full()
            .min_w_0()
            .gap_1()
            .pl(px(indent + 4.))
            .pr_1()
            .text_size(p.font(12.))
            .border_l_2()
            .border_color(rgb(if focused {
                p.accent
            } else if active {
                p.sel
            } else {
                p.bg
            }))
            .when(!active && item.selected > 0, |d| d.bg(rgb(p.hover)));
        let abs = path_label(tab, item.path);
        match item.kind {
            Item::Folder => {
                let summary = if item.selected > 0 {
                    format!("{}/{}", item.selected, item.total)
                } else {
                    item.total.to_string()
                };
                let arrow = if item.collapsed {
                    "\u{e76c}"
                } else {
                    "\u{e70d}"
                };
                let toggle = btn(("change-fold", index), p, false)
                    .px_0()
                    .w(px(18.))
                    .justify_center()
                    .child(icon(arrow).text_size(px(10.)))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        cx.stop_propagation();
                        if !current(s) {
                            return;
                        }
                        let list = &mut s.tabs[s.active].change_list;
                        list.model.toggle(index);
                        list.focus(cx).focus(w, cx);
                        list.reveal();
                        cx.notify();
                    }));
                entry = entry
                    .child(toggle)
                    .child(
                        icon(if item.collapsed {
                            "\u{e8b7}"
                        } else {
                            "\u{e838}"
                        })
                        .text_color(rgb(p.accent)),
                    )
                    .child(cut().flex_1().child(item.label.to_owned()))
                    .child(badge(p, summary))
                    .tooltip(tip(
                        format!("{abs}\n单击目录选择范围，使用箭头展开或折叠"),
                        p,
                    ));
            }
            Item::File(source) => {
                let file = tab.files.get(source)?;
                if tab.show_local {
                    entry = self.change_draggable(entry, tab, file, tab.staged, active, p)
                }
                let (letter, kind, color) = status(file, tab.show_local, tab.staged, p);
                let tooltip = if let Some(before) = item.old_path {
                    format!("{kind}\n{}\n→ {abs}", path_label(tab, before))
                } else {
                    format!("{kind}\n{abs}")
                };
                entry = entry
                    .child(
                        div()
                            .w(px(18.))
                            .text_center()
                            .flex_shrink_0()
                            .text_color(rgb(color))
                            .font_family("Consolas")
                            .child(letter),
                    )
                    .child(icon(file_icon(item.path)).text_color(rgb(p.dim)))
                    .child(
                        cut()
                            .flex_shrink_0()
                            .max_w(if list.model.flat {
                                relative(0.57)
                            } else {
                                relative(0.8)
                            })
                            .child(item.label.to_owned()),
                    )
                    .when(list.model.flat, |d| {
                        d.child(
                            cut().flex_1().text_color(rgb(p.dim)).child(
                                item.path
                                    .parent()
                                    .unwrap_or(Path::new(""))
                                    .display()
                                    .to_string(),
                            ),
                        )
                    })
                    .when(tab.file == Some(source) && !active, |d| {
                        d.child(div().text_color(rgb(p.accent)).child("•"))
                    })
                    .tooltip(tip(tooltip, p));
            }
        }
        Some(
            entry
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |s, ev: &MouseDownEvent, w, cx| {
                        if current(s) {
                            s.show_change_menu(index, ev.position, w, cx);
                        }
                    }),
                )
                .on_click(cx.listener(move |s, ev: &ClickEvent, w, cx| {
                    if !current(s) {
                        return;
                    }
                    let m = ev.modifiers();
                    if m.control || m.shift {
                        trace(
                            s.startup,
                            &format!("change-click additive={} range={}", m.control, m.shift),
                        );
                    }
                    s.select_change(
                        index,
                        Pick {
                            additive: m.control,
                            range: m.shift,
                        },
                        w,
                        cx,
                    );
                })),
        )
    }

    pub(crate) fn change_files(&self, p: Colors, cx: &Context<Self>) -> Div {
        let tab = &self.tabs[self.active];
        let id = tab.id;
        let list = &tab.change_list;
        let m = &list.model;
        let selected = list.selected_count();
        let summary = if selected > 1 {
            format!("{selected}/{}", m.matching())
        } else {
            m.matching().to_string()
        };
        let action = |id: &'static str, glyph: &'static str, label: &'static str, active: bool| {
            btn(id, p, active)
                .w(px(24.))
                .justify_center()
                .px_0()
                .child(icon(glyph))
                .tooltip(tip(label, p))
        };
        let bar = bar(p)
            .px_1()
            .gap_1()
            .when(self.nav.panels.files < 194., |d| {
                d.gap_px().text_size(p.font(12.))
            })
            .child(cut().flex_1().child(
                if tab.show_local && !self.settings.choices.single_changes {
                    if tab.staged { "已暂存" } else { "未暂存" }
                } else if self.nav.panels.files < 208. {
                    "文件"
                } else {
                    "变更文件"
                },
            ))
            .child(badge(p, summary))
            .when(tab.show_local && self.nav.panels.files >= 194., |d| {
                d.child(
                    action("index-flags", "\u{e72e}", "查看与还原隐藏的索引标记", false)
                        .aria_label("索引标记")
                        .on_click(cx.listener(|s, _, w, cx| s.open_hub(hub::Page::Index, w, cx))),
                )
            })
            .child(
                action(
                    "change-view",
                    if m.flat { "\u{e8b7}" } else { "\u{ea37}" },
                    if m.flat {
                        "切换为文件树"
                    } else {
                        "切换为平铺列表"
                    },
                    m.flat,
                )
                .on_click(cx.listener(|s, _, w, cx| {
                    let state = &mut s.tabs[s.active].change_list;
                    state.model.switch_view();
                    state.focus(cx).focus(w, cx);
                    state.reveal();
                    cx.notify();
                })),
            )
            .when(!m.flat, |d| {
                d.child(
                    action(
                        "change-fold-all",
                        if m.any_closed() {
                            "\u{e70d}"
                        } else {
                            "\u{e70e}"
                        },
                        if m.any_closed() {
                            "展开全部目录"
                        } else {
                            "折叠全部目录"
                        },
                        false,
                    )
                    .on_click(cx.listener(|s, _, w, cx| {
                        let state = &mut s.tabs[s.active].change_list;
                        state.model.fold_all();
                        state.focus(cx).focus(w, cx);
                        state.reveal();
                        cx.notify();
                    })),
                )
            })
            .child(
                action(
                    "change-filter",
                    "\u{e721}",
                    "筛选文件路径",
                    list.input.is_some(),
                )
                .on_click(cx.listener(|s, _, w, cx| s.filter_changes(w, cx))),
            )
            .child(
                action(
                    "change-copy",
                    "\u{e8c8}",
                    "复制相对路径  Ctrl+C\n复制完整路径  Ctrl+Shift+C",
                    false,
                )
                .on_click(cx.listener(|s, ev: &ClickEvent, _, cx| {
                    s.copy_change_paths(ev.modifiers().shift, cx)
                })),
            );
        let mut pane = col()
            .w(px(self.nav.panels.files))
            .flex_shrink_0()
            .overflow_hidden()
            .track_focus(list.focus(cx))
            .child(bar);
        if let Some(input) = &list.input {
            let field: ElementId = "change-filter-input".into();
            pane = pane.child(
                row()
                    .h(px(33.))
                    .px_1()
                    .gap_1()
                    .flex_shrink_0()
                    .child(
                        probe::instrument(div().id(field.clone()).relative(), &field)
                            .flex_1()
                            .min_w_0()
                            .border_1()
                            .border_color(rgb(p.accent))
                            .bg(rgb(p.bg))
                            .rounded(px(4.))
                            .px_1()
                            .child(input.clone()),
                    )
                    .child(
                        action("change-clear", "\u{e711}", "关闭筛选  Esc", false)
                            .on_click(cx.listener(|s, _, w, cx| s.filter_changes(w, cx))),
                    ),
            );
        }
        if m.len() == 0 {
            return pane.child(
                cut()
                    .p_2()
                    .text_color(rgb(p.dim))
                    .child(if m.query.is_empty() {
                        "没有文件"
                    } else {
                        "没有匹配的路径"
                    }),
            );
        }
        let files = uniform_list(
            ("files", id as usize),
            m.len(),
            cx.processor(move |s, range: std::ops::Range<usize>, w, cx| {
                let Some(t) = s.tabs.get(s.active).filter(|t| t.id == id) else {
                    return Vec::new();
                };
                range.filter_map(|i| s.change_row(t, i, p, w, cx)).collect()
            }),
        );
        pane.child(crate::scroll::scroll_list_with_cursor(
            "rail-files",
            files,
            &list.scroll,
            m.cursor.map(|row| (row, HEIGHT)),
            p,
            cx,
        ))
    }
}
