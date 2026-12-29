//! Edit a workspace transactionally; a draft never opens or modifies a Git
//! repository, including when a workspace contains an offline network path.
use super::*;
use crate::catalog::profile::{COLORS, Profile, workspace_color};

pub(super) struct Dialog {
    profiles: Vec<Profile>,
    index: usize,
    name: Entity<TextInput>,
    dir: Entity<TextInput>,
    removing: bool,
    return_to_search: bool,
    error: String,
    scroll: UniformListScrollHandle,
}
impl Dialog {
    fn resume_path<'a>(&self, book: &'a catalog::Catalog) -> Option<&'a Path> {
        let profile = self.profiles.get(self.index)?;
        let origin = profile.origin?;
        resume::target(
            book.spaces.get(origin)?,
            origin == book.current || profile.start_empty,
        )
    }

    fn sync(&mut self, cx: &App) {
        let row = &mut self.profiles[self.index];
        row.name = self.name.read(cx).content.trim().to_owned();
        row.clone_dir = self.dir.read(cx).content.trim().to_owned();
    }
    fn composing(&self, cx: &App) -> bool {
        self.name.read(cx).is_composing() || self.dir.read(cx).is_composing()
    }
    fn show(&mut self, index: usize, w: &mut Window, cx: &mut Context<Shell>) {
        self.error.clear();
        self.removing = false;
        self.index = index;
        let profile = &self.profiles[index];
        self.name.update(cx, |e, cx| {
            e.set_value(profile.name.clone(), w, cx);
            e.select_all(w, cx);
        });
        self.dir
            .update(cx, |e, cx| e.set_value(profile.clone_dir.clone(), w, cx));
        self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        cx.notify();
    }
}

#[derive(Clone, Copy)]
enum Action {
    Pick(usize),
    New,
    Shift(bool),
    Remove,
    Color(Option<u32>),
    Restore(bool),
    Back,
}

impl Shell {
    pub(crate) fn manage_workspaces(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.can_open() {
            return;
        }
        self.remember_workspace_tabs();
        let list = Profile::from_catalog(&self.settings.library);
        let index = self.settings.library.current;
        let mut d = Dialog {
            profiles: list,
            index,
            name: TextInput::create("工作空间名称", cx),
            dir: TextInput::create("默认克隆父目录（可留空）", cx),
            removing: false,
            return_to_search: self.overview && self.dashboard.input.focus_handle(cx).is_focused(w),
            error: String::new(),
            scroll: Default::default(),
        };
        d.show(index, w, cx);
        let name = d.name.clone();
        let folder = d.dir.clone();
        self.dashboard.manager = Some(d);
        for field in [name, folder] {
            cx.observe(&field, |s, entity, cx| {
                if let Some(d) = &mut s.dashboard.manager
                    && (entity == d.name || entity == d.dir)
                    && !d.composing(cx)
                {
                    d.sync(cx);
                    cx.notify()
                }
            })
            .detach();
        }
        self.focus.focus(w, cx);
        cx.notify();
    }
    fn edit_space(&mut self, action: Action, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = &mut self.dashboard.manager else {
            return;
        };
        if d.composing(cx) {
            return;
        }
        d.sync(cx);
        d.error.clear();
        let i = d.index;
        let n = d.profiles.len();
        match action {
            Action::Pick(index) if index < n => d.show(index, w, cx),
            Action::New if n < 256 => {
                d.profiles.push(Profile::create(&d.profiles));
                d.show(n, w, cx);
                d.name.focus_handle(cx).focus(w, cx);
                return;
            }
            Action::New => d.error = "工作空间已达 256 个".into(),
            Action::Shift(up) => {
                let to = if up {
                    i.saturating_sub(1)
                } else {
                    (i + 1).min(n - 1)
                };
                d.profiles.swap(i, to);
                d.show(to, w, cx)
            }
            Action::Remove if n > 1 => {
                if d.removing {
                    d.profiles.remove(i);
                    d.show(i.min(n - 2), w, cx);
                } else {
                    d.removing = true
                }
            }
            Action::Color(color) => d.profiles[i].color = color,
            Action::Restore(restore) => d.profiles[i].start_empty = !restore,
            Action::Back if d.removing => d.removing = false,
            Action::Back => {
                let restore_search = d.return_to_search;
                self.dashboard.manager = None;
                if restore_search {
                    self.dashboard.input.focus_handle(cx).focus(w, cx);
                    cx.notify();
                    return;
                }
            }
            _ => {}
        }
        self.focus.focus(w, cx);
        cx.notify()
    }
    fn finish_spaces(
        &mut self,
        activation: Option<Destination>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(d) = &mut self.dashboard.manager else {
            return;
        };
        if d.removing
            || d.composing(cx)
            || self.actions.busy
            || (activation == Some(Destination::LastTab)
                && d.resume_path(&self.settings.library).is_none())
        {
            return;
        }
        d.sync(cx);
        let restore_search = d.return_to_search;
        // A checkout may have finished opening while the manager was up.
        if !self.demo_only {
            self.settings
                .library
                .active_mut()
                .remember_open_tabs(&self.tabs, self.active);
        }
        let old = self.settings.library.clone();
        let target = activation.map(|_| d.index);
        let changed = match self.settings.library.apply_profiles(&d.profiles, target) {
            Ok(changed) => changed,
            Err(e) => {
                d.error = e;
                cx.notify();
                return;
            }
        };
        if !self.transient {
            let saved = if let Some(error) = self.settings.error.clone() {
                Err(error)
            } else {
                self.settings.save().map_err(|e| e.to_string())
            };
            if let Err(e) = saved {
                self.settings.library = old;
                d.error = format!("未保存工作空间 · {e}");
                cx.notify();
                return;
            }
        }
        self.dashboard.manager = None;
        self.dashboard.catalog_changed();
        if changed {
            self.restore_space(activation.unwrap_or(Destination::Overview), w, cx);
        } else if restore_search {
            self.dashboard.input.focus_handle(cx).focus(w, cx);
        } else {
            self.focus.focus(w, cx);
        }
        self.notice = if self.transient {
            "仅在本窗口应用工作空间设置"
        } else {
            "已保存工作空间设置"
        }
        .into();
        trace(self.startup, "workspace-profiles-saved");
        cx.notify();
    }
    fn choose_clone_folder(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = &self.dashboard.manager else {
            return;
        };
        let field = d.dir.clone();
        let index = d.index;
        let picker = rfd::AsyncFileDialog::new().set_title("选择此工作空间的默认克隆父目录");
        cx.spawn_in(w, async move |this, cx| {
            let Some(path) = picker.pick_folder().await else {
                return;
            };
            let _ = this.update_in(cx, |s, w, cx| {
                if let Some(d) = &s.dashboard.manager
                    && d.dir == field
                    && d.index == index
                    && !d.removing
                {
                    field.update(cx, |e, cx| {
                        e.set_value(path.path().display().to_string(), w, cx)
                    });
                    field.focus_handle(cx).focus(w, cx);
                }
            });
        })
        .detach();
    }
    pub(crate) fn workspace_manager_keys(
        &mut self,
        e: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.transfer_keys(e, w, cx) {
            return true;
        }
        let Some(d) = &self.dashboard.manager else {
            return false;
        };
        if d.composing(cx) {
            return true;
        }
        let key = &e.keystroke;
        let form = d.name.focus_handle(cx).is_focused(w) || d.dir.focus_handle(cx).is_focused(w);
        match key.key.as_str() {
            "escape" => self.edit_space(Action::Back, w, cx),
            _ if d.removing => {}
            "enter"
                if !e.is_held
                    && !form
                    && key.modifiers.shift
                    && !key.modifiers.control
                    && !key.modifiers.alt =>
            {
                self.finish_spaces(Some(Destination::LastTab), w, cx)
            }
            "enter" if !e.is_held => self.finish_spaces(
                (!form || key.modifiers.control).then_some(Destination::Overview),
                w,
                cx,
            ),
            "tab" => {
                if d.name.focus_handle(cx).is_focused(w) {
                    d.dir.focus_handle(cx).focus(w, cx)
                } else if d.dir.focus_handle(cx).is_focused(w) {
                    self.focus.focus(w, cx)
                } else if key.modifiers.shift {
                    d.dir.focus_handle(cx).focus(w, cx)
                } else {
                    d.name.focus_handle(cx).focus(w, cx)
                }
            }
            "up" | "down" if !form => {
                let up = key.key == "up";
                let target = if up {
                    d.index.saturating_sub(1)
                } else {
                    (d.index + 1).min(d.profiles.len() - 1)
                };
                self.edit_space(
                    if key.modifiers.control {
                        Action::Shift(up)
                    } else {
                        Action::Pick(target)
                    },
                    w,
                    cx,
                )
            }
            _ if !form && !key.modifiers.control && !key.modifiers.alt => {
                if let Ok(n) = key.key.parse::<usize>()
                    && (1..=9).contains(&n)
                    && n <= d.profiles.len()
                {
                    self.edit_space(Action::Pick(n - 1), w, cx);
                    self.finish_spaces(Some(Destination::Overview), w, cx)
                }
            }
            _ => {}
        }
        true
    }
}

fn choice(
    id: &'static str,
    label: &'static str,
    action: Action,
    p: Colors,
    cx: &Context<Shell>,
) -> Stateful<Div> {
    btn(id, p, false)
        .child(label)
        .on_click(cx.listener(move |s, _, w, cx| s.edit_space(action, w, cx)))
}
fn edit_field(id: &'static str, input: &Entity<TextInput>, p: Colors) -> Stateful<Div> {
    probe::instrument(div().id(id), &id.into())
        .w_full()
        .flex_1()
        .min_w_0()
        .child(input_field(input, p))
}
impl Shell {
    pub(crate) fn workspace_manager_view(
        &self,
        p: Colors,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if self.dashboard.transfer.is_some() {
            return self.transfer_view(p, cx);
        }
        let d = self.dashboard.manager.as_ref()?;
        let item = &d.profiles[d.index];
        let current = self.settings.library.current;
        let list = uniform_list(
            "spaces-list",
            d.profiles.len(),
            cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                let Some(d) = &s.dashboard.manager else {
                    return vec![];
                };
                range
                    .filter_map(|i| {
                        let item = d.profiles.get(i)?;
                        let name = if item.name.is_empty() {
                            "未命名".to_owned()
                        } else {
                            item.name.clone()
                        };
                        Some(
                            btn(("ws-select", i), p, d.index == i)
                                .w_full()
                                .h(px(39.))
                                .px_2()
                                .gap_2()
                                .child(super::view::workspace_icon(i, item.color))
                                .child(cut().flex_1().child(name))
                                .when(item.origin == Some(current), |d| {
                                    d.child(glyph(Glyph::Check).text_color(rgb(p.accent)))
                                })
                                .when(i < 9, |d| {
                                    d.child(
                                        div()
                                            .text_size(p.font(11.))
                                            .text_color(rgb(p.dim))
                                            .child((i + 1).to_string()),
                                    )
                                })
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.edit_space(Action::Pick(i), w, cx)
                                })),
                        )
                    })
                    .collect::<Vec<_>>()
            }),
        );
        let left = col()
            .w(px(242.))
            .flex_shrink_0()
            .h_full()
            .p_2()
            .gap_1()
            .bg(rgb(p.panel))
            .border_r_1()
            .border_color(rgb(p.line))
            .child(
                row()
                    .h(px(32.))
                    .px_2()
                    .child(
                        div()
                            .flex_1()
                            .text_color(rgb(p.dim))
                            .child(format!("共 {} 个空间", d.profiles.len())),
                    )
                    .child(
                        choice("ws-add", "＋ 新建", Action::New, p, cx).text_color(rgb(p.accent)),
                    ),
            )
            .child(scroll_list("ws-rail", list, &d.scroll, p, cx))
            .child(
                row()
                    .h(px(36.))
                    .flex_shrink_0()
                    .gap_1()
                    .when(d.index > 0, |r| {
                        r.child(choice("ws-up", "上移", Action::Shift(true), p, cx))
                    })
                    .when(d.index + 1 < d.profiles.len(), |r| {
                        r.child(choice("ws-down", "下移", Action::Shift(false), p, cx))
                    })
                    .child(div().flex_1())
                    .when(d.profiles.len() > 1, |r| {
                        r.child(
                            choice("ws-remove", "移除", Action::Remove, p, cx)
                                .text_color(rgb(p.red)),
                        )
                    }),
            );
        let mut colors = row().gap_1();
        for (i, &color) in COLORS.iter().enumerate() {
            let selected = workspace_color(item.color, d.index) == color;
            colors = colors.child(
                btn(("ws-color", i), p, false)
                    .size(px(28.))
                    .px_0()
                    .justify_center()
                    .bg(rgb(color))
                    .aria_label(format!("工作空间颜色 {}", i + 1))
                    .hover(move |s| s.bg(rgb(color)).border_1().border_color(rgb(p.text)))
                    .when(selected, |s| {
                        s.child(glyph(Glyph::Check).text_color(rgb(0xffffff)))
                    })
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.edit_space(Action::Color(Some(color)), w, cx)
                    })),
            );
        }
        colors = colors.child(choice("ws-auto", "自动", Action::Color(None), p, cx));
        let mut right =
            col()
                .id("workspace-options")
                .p_4()
                .gap_3()
                .h_full()
                .flex_1()
                .overflow_y_scroll()
                .child(
                    row()
                        .gap_2()
                        .child(super::view::workspace_icon(d.index, item.color))
                        .child(
                            cut()
                                .flex_1()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(item.name.clone()),
                        )
                        .child(badge(
                            p,
                            format!("{} 个仓库   {} 个标签", item.repos, item.tabs),
                        )),
                )
                .child(
                    col()
                        .gap_1()
                        .flex_shrink_0()
                        .child("工作空间名称")
                        .child(row().child(edit_field("ws-name", &d.name, p))),
                )
                .child(
                    col()
                        .gap_1()
                        .flex_shrink_0()
                        .child("识别颜色")
                        .child(colors),
                )
                .child(
                    row()
                        .gap_1()
                        .flex_shrink_0()
                        .child(div().flex_1().child("启动时"))
                        .child(
                            btn("ws-restore", p, !item.start_empty)
                                .child("恢复标签")
                                .on_click(cx.listener(|s, _, w, cx| {
                                    s.edit_space(Action::Restore(true), w, cx)
                                })),
                        )
                        .child(
                            btn("ws-empty", p, item.start_empty)
                                .child("仅显示仓库列表")
                                .on_click(cx.listener(|s, _, w, cx| {
                                    s.edit_space(Action::Restore(false), w, cx)
                                })),
                        ),
                )
                .child(
                    col()
                        .gap_1()
                        .flex_shrink_0()
                        .child("默认克隆与扫描目录")
                        .child(
                            row()
                                .gap_1()
                                .child(edit_field("ws-folder", &d.dir, p))
                                .child(btn("ws-browse", p, false).child("浏览…").on_click(
                                    cx.listener(|s, _, w, cx| s.choose_clone_folder(w, cx)),
                                )),
                        )
                        .child(
                            div()
                                .text_size(p.font(12.))
                                .text_color(rgb(p.dim))
                                .child("默认目录只用于预填。保存设置不会扫描或创建目录。"),
                        ),
                );
        if item.start_empty {
            right = right.child(
                div()
                    .text_size(p.font(12.))
                    .text_color(rgb(p.dim))
                    .child("下次启动不还原该空间中的标签和固定顺序，仓库列表、分组与收藏保留。"),
            );
        }
        let mut footer = row()
            .flex_shrink_0()
            .px_3()
            .gap_2()
            .h(px(52.))
            .border_t_1()
            .border_color(rgb(p.line));
        if d.removing {
            footer = footer
                .child(cut().flex_1().text_color(rgb(p.red)).child(format!(
                    "从列表移除「{}」及其分组，磁盘文件保留。",
                    item.name
                )))
                .child(choice("ws-keep", "保留", Action::Back, p, cx))
                .child(
                    choice("ws-confirm-remove", "确认移除", Action::Remove, p, cx)
                        .text_color(rgb(p.red)),
                );
        } else {
            let message = if !d.error.is_empty() {
                d.error.clone()
            } else if self.transient {
                "更改仅在此窗口生效".into()
            } else {
                "Ctrl+↑↓ 排序    数字键切换    Esc 取消".into()
            };
            footer = footer
                .child(
                    cut()
                        .flex_1()
                        .text_size(p.font(12.))
                        .text_color(rgb(if d.error.is_empty() { p.dim } else { p.red }))
                        .child(message),
                )
                .child(choice("ws-close", "取消", Action::Back, p, cx))
                .child(
                    btn("ws-save", p, false)
                        .child("应用")
                        .on_click(cx.listener(|s, _, w, cx| s.finish_spaces(None, w, cx))),
                )
                .child(primary("ws-activate", p).child("应用并切换").on_click(
                    cx.listener(|s, _, w, cx| s.finish_spaces(Some(Destination::Overview), w, cx)),
                ))
                .when_some(d.resume_path(&self.settings.library), |row, path| {
                    row.child(
                        btn("ws-resume", p, false)
                            .child("应用并继续上次标签")
                            .tooltip(tip(
                                format!("列表中按 Shift+Enter 继续\n{}", path.display()),
                                p,
                            ))
                            .on_click(cx.listener(|s, _, w, cx| {
                                s.finish_spaces(Some(Destination::LastTab), w, cx)
                            })),
                    )
                });
        }
        Some(overlay(
            col()
                .w(px(834.))
                .max_w(relative(0.94))
                .h(relative(0.91))
                .max_h(px(530.))
                .rounded_lg()
                .border_1()
                .border_color(rgb(p.line))
                .shadow_lg()
                .bg(rgb(p.bg))
                .overflow_hidden()
                .child(
                    bar(p)
                        .h(px(44.))
                        .px_4()
                        .gap_2()
                        .child(glyph(Glyph::Layers))
                        .child(
                            div()
                                .flex_1()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("管理工作空间"),
                        )
                        .child(badge(p, "Ctrl+Alt+P")),
                )
                .child(div().flex().min_h_0().flex_1().child(left).child(right))
                .child(footer),
        ))
    }
}
