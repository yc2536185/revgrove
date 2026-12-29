use super::*;

// Loading a checkout may enable both tools while the pointer is already
// over Close Others. Keep these rows in place without an action or hover.
fn inactive_tab_row(key: &str, tools: bool, transfer: bool) -> Option<&'static str> {
    match key {
        "tab-explorer" if tools => Some("tab-explorer-unavailable"),
        "tab-terminal" if tools => Some("tab-terminal-unavailable"),
        "tab-transfer" if transfer => Some("tab-transfer-unavailable"),
        _ => None,
    }
}

fn tab_at(tabs: &[Tab], index: usize, id: u64) -> bool {
    tabs.get(index).is_some_and(|tab| tab.id == id)
}

// Follow the visible strip order, including pinned and parked checkouts.
fn adjacent_tab(active: usize, count: usize, reverse: bool) -> Option<usize> {
    if active >= count {
        return None;
    }
    Some(if reverse {
        active.checked_sub(1).unwrap_or(count - 1)
    } else {
        (active + 1) % count
    })
}

// Unlike tab switching, a move does not wrap. A drag stops at the first
// pin boundary, even for a restored session with noncontiguous pins.
#[derive(Clone, Copy)]
enum Destination {
    Left,
    Right,
    Drop(usize),
}

fn move_target(
    tabs: &[Tab],
    from: usize,
    destination: Destination,
    pinned: impl Fn(&Tab) -> bool,
) -> Result<usize, &'static str> {
    let tab = tabs.get(from).ok_or("标签已关闭")?;
    let to = match destination {
        Destination::Left => from.checked_sub(1).ok_or("已是最左侧的标签")?,
        Destination::Right => from + 1,
        Destination::Drop(to) => to,
    };
    if to >= tabs.len() {
        return Err("已是最右侧的标签");
    }
    let fixed = pinned(tab);
    let mut target = from;
    while target != to {
        let next = if target < to { target + 1 } else { target - 1 };
        if pinned(&tabs[next]) != fixed {
            break;
        }
        target = next;
    }
    if target == from {
        return Err("固定标签和普通标签只能在各自区域内移动");
    }
    Ok(target)
}

// Move the live tab, including any pending jobs, draft and parked view.
// Never visit a tab or recreate its repository just to change its slot.
fn place_tab(tabs: &mut [Tab], active: usize, from: usize, to: usize) -> usize {
    let current = tabs[active].id;
    if from < to {
        tabs[from..=to].rotate_left(1);
    } else {
        tabs[to..=from].rotate_right(1);
    }
    tabs.iter().position(|t| t.id == current).unwrap()
}

// The live slice belongs to one workspace. Visits follow a tab through
// reordering and cache eviction. Restored but unopened tabs have no visit.
pub(super) fn recent_tab(tabs: &[Tab], active: usize) -> Option<usize> {
    let visited = |t: &Tab| !t.demo && t.visited != 0 && t.path.is_absolute();
    if !visited(tabs.get(active)?) {
        return None;
    }
    tabs.iter()
        .enumerate()
        .filter(|(index, tab)| *index != active && visited(tab))
        .max_by_key(|(_, tab)| tab.visited)
        .map(|(index, _)| index)
}

#[derive(Clone)]
struct DragTab {
    id: u64,
    title: String,
    panel: Colors,
}
impl Render for DragTab {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        row()
            .h(px(31.))
            .max_w(px(230.))
            .px_3()
            .gap_2()
            .rounded_md()
            .bg(rgb(self.panel.sel))
            .text_color(rgb(self.panel.text))
            .shadow_md()
            .child(glyph(Glyph::Repo))
            .child(cut().child(self.title.clone()))
    }
}
impl Shell {
    pub(crate) fn reopen_closed(&mut self, id: u64) {
        if !self.can_open() {
            return;
        }
        let Some(closed) = self.settings.library.active_mut().take_closed(id) else {
            self.notice = "关闭记录已变化，请重新选择".into();
            return;
        };
        let path = revgrove_git::watch::normalize(&closed.path);
        if self
            .tabs
            .iter()
            .any(|t| !t.demo && revgrove_git::watch::normalize(&t.path) == path)
        {
            self.notice = "该目录已经打开，请切换到相应标签".into();
            return;
        }
        let index = self.insert(closed.path, false);
        let tab = &mut self.tabs[index];
        tab.root_only |= closed.root_only;
        if let Some(owner) = closed.owner {
            self.settings
                .library
                .active_mut()
                .checkouts
                .reopen(&tab.path, &owner);
            tab.offline = Some(owner);
        }
        self.switch(index);
        trace(self.startup, "closed-tab-reopened");
    }
    pub fn dismiss_tab(&mut self, i: usize) {
        let Some(t) = self.tabs.get(i) else { return };
        if self.actions.busy {
            return;
        }
        if self.pinned(t) {
            self.notice = "已固定标签，取消固定后可关闭".into();
            return;
        }
        self.settings.library.active_mut().remember_closed(t);
        self.close(i);
    }
    fn apply_tab_order(&mut self, from: usize, to: usize) {
        self.active = place_tab(&mut self.tabs, self.active, from, to);
        self.tab_strip.reveal_move(self.active, to);
        self.save();
    }
    fn reorder(&mut self, from: usize, destination: Destination) {
        match move_target(&self.tabs, from, destination, |t| self.pinned(t)) {
            Ok(to) => {
                self.notice = format!("标签已移到第 {} 位", to + 1);
                self.apply_tab_order(from, to);
            }
            Err(_) if matches!(destination, Destination::Drop(_)) => {}
            Err(reason) => self.notice = reason.into(),
        }
    }
    pub(super) fn move_active_tab(&mut self, left: bool) {
        self.reorder(
            self.active,
            if left {
                Destination::Left
            } else {
                Destination::Right
            },
        );
    }
    fn fix_tab(&mut self, i: usize) {
        let Some(tab) = self.tabs.get(i) else { return };
        if tab.demo {
            return;
        }
        let path = tab.path.clone();
        let fixed = &mut self.settings.library.active_mut().fixed;
        let target = if fixed.contains(&path) {
            fixed.retain(|p| p != &path);
            fixed.len()
        } else {
            fixed.push(path);
            fixed.len() - 1
        };
        self.apply_tab_order(i, target.min(self.tabs.len() - 1));
    }
    fn close_neighbors(&mut self, i: usize, only_right: bool) {
        if self.actions.busy || i >= self.tabs.len() {
            return;
        }
        let wanted = self.tabs[i].id;
        let fixed: HashSet<_> = self
            .settings
            .library
            .active()
            .fixed
            .iter()
            .cloned()
            .collect();
        // Preserve the old right-to-left reopen order, but retire watches,
        // activate the survivor and save the session only once per command.
        let old = std::mem::take(&mut self.tabs);
        for (n, tab) in old.into_iter().enumerate().rev() {
            if n == i || (only_right && n < i) || fixed.contains(&tab.path) {
                self.tabs.push(tab);
                continue;
            }
            self.settings.library.active_mut().remember_closed(&tab);
            self.retire_tab(tab);
        }
        self.tabs.reverse();
        let keep: Vec<_> = self.tabs.iter().map(|t| t.id).collect();
        self.watch.retain(&keep);
        if let Some(next) = self.tabs.iter().position(|t| t.id == wanted) {
            self.switch(next)
        }
    }
    pub fn tabs_bar(&mut self, p: Colors, cx: &Context<Self>) -> Div {
        let overview = self.overview || self.tabs.is_empty();
        let count = self.tabs.len();
        let indices = self.tab_strip.visible(
            count,
            self.active,
            self.nav.width,
            self.nav.compact,
            overview,
            !self.actions.readonly && !self.demo_only,
        );
        let overflow = indices.len() < count;
        row()
            .h(px(43.))
            .px_2()
            .gap_2()
            .flex_shrink_0()
            .bg(rgb(p.top))
            .border_b_1()
            .border_color(rgb(p.line))
            .child(
                btn("overview", p, overview)
                    .h(px(31.))
                    .child(glyph(Glyph::Overview))
                    .when(!self.nav.compact, |d| d.child("仓库总览"))
                    .aria_label("仓库总览")
                    .tooltip(tip("仓库总览   Ctrl+Home", p))
                    .on_click(cx.listener(|s, _, w, cx| s.invoke(Command::Overview, w, cx))),
            )
            .child(div().h(px(20.)).w(px(1.)).bg(rgb(p.line)))
            .child(
                row()
                    .id("tabs")
                    .role(Role::TabList)
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .gap_1()
                    .on_scroll(cx.listener(|s, e: &ScrollEvent, _, cx| {
                        let delta = e.delta.pixel_delta(px(38.));
                        let dx = if delta.x == px(0.) { delta.y } else { delta.x };
                        if s.tab_strip.scroll(f32::from(dx), s.tabs.len()) {
                            cx.notify()
                        }
                        cx.stop_propagation();
                    }))
                    .children(indices.into_iter().map(|i| {
                        let t = &self.tabs[i];
                        let current = i == self.active && !overview;
                        let pinned = self.pinned(t);
                        let title = self.title_for(t);
                        let drag = DragTab {
                            id: t.id,
                            title: title.clone(),
                            panel: p,
                        };
                        let key = ("tab", i);
                        let branch = t
                            .repo
                            .as_ref()
                            .and_then(|r| r.branch.as_deref())
                            .unwrap_or("");
                        let marker = if pinned {
                            Glyph::Pin
                        } else if t.parked {
                            Glyph::Clock
                        } else if t.repo.as_ref().is_some_and(|r| r.common_dir != r.git_dir) {
                            Glyph::Worktree
                        } else {
                            Glyph::Repo
                        };
                        let count = t.status.as_deref().map_or(0, <[Change]>::len);
                        let selected = t.id;
                        // A press belongs to the tab instance, not to the next
                        // occupant of its slot after a reorder or late discovery.
                        let live = move |s: &Shell| tab_at(&s.tabs, i, selected);
                        let cell = row().id(("repo-tab", selected as usize));
                        let cell = probe::instrument(cell, &key.into());
                        probe::instrument(cell, &("tab-instance", selected as usize).into())
                            .when(current, |d| {
                                probe::instrument(d, &("tab-current", i).into())
                            })
                            .role(Role::Tab)
                            .aria_label(title.clone())
                            .aria_selected(current)
                            .flex_1()
                            .min_w_0()
                            .max_w(px(220.))
                            .overflow_hidden()
                            .gap_1()
                            .pl_2()
                            .pr_1()
                            .h(px(33.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .bg(rgb(if current { p.bg } else { p.top }))
                            .text_color(rgb(if current { p.text } else { p.dim }))
                            .hover(move |d| d.bg(rgb(p.hover)).text_color(rgb(p.text)))
                            .drag_over::<DragTab>(move |d, _, _, _| {
                                d.bg(rgb(p.sel)).border_l_2().border_color(rgb(p.accent))
                            })
                            .child(glyph(marker).text_color(rgb(if !t.problem.is_empty() {
                                p.red
                            } else if current {
                                p.accent
                            } else {
                                p.dim
                            })))
                            .child(cut().flex_1().child(title.clone()))
                            .when(count > 0, |d| {
                                d.child(
                                    badge(
                                        p,
                                        if count > 999 {
                                            "999+".into()
                                        } else {
                                            count.to_string()
                                        },
                                    )
                                    .flex_shrink_0(),
                                )
                            })
                            .when(!pinned, |d| {
                                d.child(
                                    btn(("remove", i), p, false)
                                        .w(px(22.))
                                        .h(px(22.))
                                        .px_0()
                                        .justify_center()
                                        .aria_label("关闭标签")
                                        .child(draw(Glyph::Close, 12.))
                                        .on_click(cx.listener(move |s, _, w, cx| {
                                            cx.stop_propagation();
                                            if !live(s) {
                                                return;
                                            }
                                            s.dismiss_tab(i);
                                            s.focus.focus(w, cx);
                                            cx.notify()
                                        })),
                                )
                            })
                            .when(pinned, |d| d.pr_3())
                            .tooltip(tip(
                                format!("{}   {}\n{}", title, branch, t.path.display()),
                                p,
                            ))
                            .on_drag(drag, |value: &DragTab, _, _, cx| cx.new(|_| value.clone()))
                            .on_drop(cx.listener(move |s, drag: &DragTab, _, cx| {
                                if let Some(from) = s.tabs.iter().position(|t| t.id == drag.id)
                                    && live(s)
                                {
                                    s.reorder(from, Destination::Drop(i));
                                    cx.notify()
                                }
                            }))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                                    if !live(s) {
                                        return;
                                    }
                                    s.menu = None;
                                    s.nav.tab_menu = Some((selected, e.position));
                                    s.focus.focus(w, cx);
                                    cx.notify();
                                }),
                            )
                            .on_mouse_down(
                                MouseButton::Middle,
                                cx.listener(move |s, _, _, cx| {
                                    if !live(s) {
                                        return;
                                    }
                                    s.dismiss_tab(i);
                                    cx.notify()
                                }),
                            )
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if !live(s) {
                                    return;
                                }
                                s.activate_tab(i);
                                s.focus.focus(w, cx);
                                cx.notify()
                            }))
                    })),
            )
            .when(overflow, |bar| {
                let mouse = self.settings.choices.side_buttons == preferences::SideButtons::Tabs
                    && !overview;
                let previous = btn("tab-prev", p, false)
                    .px_1()
                    .child(glyph(Glyph::Back))
                    .aria_label("上一个标签页")
                    .tooltip(tip(
                        if mouse {
                            "上一个标签页   Ctrl+Shift+Tab · 鼠标后退键"
                        } else {
                            "上一个标签页   Ctrl+Shift+Tab"
                        },
                        p,
                    ))
                    .on_click(cx.listener(|s, _, w, cx| s.step_tab(true, w, cx)));
                let next = btn("tab-next", p, false)
                    .px_1()
                    .child(glyph(Glyph::Forward))
                    .aria_label("下一个标签页")
                    .tooltip(tip(
                        if mouse {
                            "下一个标签页   Ctrl+Tab · 鼠标前进键"
                        } else {
                            "下一个标签页   Ctrl+Tab"
                        },
                        p,
                    ))
                    .on_click(cx.listener(|s, _, w, cx| s.step_tab(false, w, cx)));
                bar.child(
                    row()
                        .gap_px()
                        .flex_shrink_0()
                        .child(previous)
                        .child(
                            btn("tab-jump", p, false)
                                .px_1()
                                .gap_1()
                                .aria_label("切换已打开的标签页")
                                .tooltip(tip("按序号或名称切换标签页   Ctrl+Shift+A", p))
                                .child(
                                    cut()
                                        .max_w(px(76.))
                                        .text_size(p.font(12.))
                                        .child(format!("{} / {count}", self.active + 1)),
                                )
                                .child(draw(Glyph::Down, 12.))
                                .on_click(
                                    cx.listener(|s, _, w, cx| s.open_palette_with(":", w, cx)),
                                ),
                        )
                        .child(next),
                )
            })
            .child(
                btn("open", p, false)
                    .aria_label("打开仓库")
                    .child(glyph(Glyph::Add))
                    .when(!self.nav.compact, |d| d.child("打开仓库"))
                    .tooltip(tip("打开仓库   Ctrl+O", p))
                    .on_click(cx.listener(|s, _, w, cx| s.invoke(Command::Open, w, cx))),
            )
            .when(!self.actions.readonly && !self.demo_only, |bar| {
                bar.child(
                    btn("connect-init", p, false)
                        .child(glyph(Glyph::Repo))
                        .when(self.overview, |d| d.child("初始化"))
                        .aria_label("初始化仓库")
                        .tooltip(tip("初始化仓库", p))
                        .on_click(cx.listener(|s, _, w, cx| {
                            s.open_connect(crate::connect::Page::Init, w, cx)
                        })),
                )
                .child(
                    btn("connect-clone", p, false)
                        .child(glyph(Glyph::Fetch))
                        .when(self.overview, |d| d.child("克隆"))
                        .aria_label("克隆仓库")
                        .tooltip(tip("克隆仓库", p))
                        .on_click(cx.listener(|s, _, w, cx| {
                            s.open_connect(crate::connect::Page::Clone, w, cx)
                        })),
                )
            })
            .child(
                btn("palette", p, false)
                    .aria_label("快速切换和命令")
                    .child(glyph(Glyph::Command))
                    .tooltip(tip("快速切换 Ctrl+P · 命令 Ctrl+Shift+P", p))
                    .on_click(cx.listener(|s, _, w, cx| s.open_palette(false, w, cx))),
            )
            .child(
                btn("theme", p, false)
                    .aria_label("切换明暗主题")
                    .child(glyph(if self.settings.light {
                        Glyph::Moon
                    } else {
                        Glyph::Sun
                    }))
                    .tooltip(tip("切换明暗主题", p))
                    .on_click(cx.listener(|s, _, w, cx| s.invoke(Command::ToggleTheme, w, cx))),
            )
            .child(
                btn("preferences", p, false)
                    .aria_label("设置")
                    .child(glyph(Glyph::Settings))
                    .tooltip(tip("设置   Ctrl+,", p))
                    .on_click(cx.listener(|s, _, w, cx| {
                        s.preferences(preferences::Page::Appearance, w, cx)
                    })),
            )
    }
    pub(crate) fn step_tab(&mut self, reverse: bool, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(target) = adjacent_tab(self.active, self.tabs.len(), reverse) {
            self.activate_tab(target);
            self.focus.focus(w, cx);
            cx.notify();
        }
    }
    pub(super) fn companion_tab(&mut self, i: usize, readonly: bool) {
        if self.actions.busy || (self.actions.readonly && !readonly) {
            return;
        }
        let Some(tab) = self.tabs.get(i).filter(|t| !t.demo) else {
            return;
        };
        let Some(stamp) = tab.companion_stamp() else {
            self.notice = "无法确认工作树身份，请先打开并刷新原标签".into();
            return;
        };
        self.notice = match crate::instance::companion(&tab.path, &stamp, readonly) {
            Ok(()) => {
                crate::worker::trace(
                    self.startup,
                    if readonly {
                        "window-readonly"
                    } else {
                        "window-independent"
                    },
                );
                if readonly {
                    "正在打开只读窗口"
                } else {
                    "正在打开独立窗口，原标签页保留"
                }
                .into()
            }
            Err(e) => format!("无法启动独立窗口 · {e}"),
        };
    }
    fn tab_move_controls(&self, i: usize, p: Colors, cx: &Context<Self>) -> Div {
        let id = self.tabs[i].id;
        let mut controls = row().gap_1().flex_shrink_0();
        for (destination, key, unavailable, label, sym) in [
            (
                Destination::Left,
                "tab-move-left",
                "tab-move-left-unavailable",
                "向左移动",
                Glyph::Back,
            ),
            (
                Destination::Right,
                "tab-move-right",
                "tab-move-right-unavailable",
                "向右移动",
                Glyph::Forward,
            ),
        ] {
            let target = if self.actions.busy {
                Err("请等待当前操作完成")
            } else {
                move_target(&self.tabs, i, destination, |t| self.pinned(t))
            };
            let button = match target {
                Err(reason) => probe::instrument(row().id(unavailable), &unavailable.into())
                    .text_color(rgb(p.dim))
                    .tooltip(tip(reason, p)),
                Ok(to) => {
                    let neighbour = self.tabs[to].id;
                    btn(key, p, false).aria_label(label).on_click(cx.listener(
                        move |s, _, _, cx| {
                            if s.nav.tab_menu.is_none_or(|(current, _)| current != id) {
                                return;
                            }
                            s.nav.tab_menu = None;
                            if s.can_open()
                                && s.tabs.get(i).is_some_and(|t| t.id == id)
                                && s.tabs.get(to).is_some_and(|t| t.id == neighbour)
                            {
                                s.reorder(i, destination);
                            } else {
                                s.notice = "标签已变化，请重新选择".into();
                            }
                            cx.notify();
                        },
                    ))
                }
            };
            controls = controls.child(
                button
                    .flex_1()
                    .h(px(29.))
                    .justify_center()
                    .gap_1()
                    .child(glyph(sym))
                    .child(label),
            );
        }
        controls
    }
    pub fn tab_popup(&self, p: Colors, w: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        let (id, pos) = self.nav.tab_menu?;
        let i = self.tabs.iter().position(|t| t.id == id)?;
        let t = &self.tabs[i];
        let pinned = self.pinned(t);
        let terminal = self.tab_tool(t, Command::Terminal);
        let explorer = self.tab_tool(t, Command::Explorer);
        let tool_rows = !self.demo_only && !t.demo;
        let transfer_row = self.has_tab_transfer_slot(t);
        let generation = self.tool_generation();
        let mut menu = col()
            .id(SharedString::from(format!(
                "tab-options-{id}-{}-{}-{generation}-{}",
                t.key(worker::Scope::Load).2,
                t.visited,
                terminal.is_some()
            )))
            .absolute()
            .top(pos.y.min(w.viewport_size().height - px(452.)).max(px(0.)))
            .left(pos.x.min(w.viewport_size().width - px(255.)).max(px(0.)))
            .w(px(245.))
            .gap_px()
            .p_1()
            .rounded_md()
            .bg(rgb(p.panel))
            .shadow_lg()
            .border_1()
            .border_color(rgb(p.line))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                cut()
                    .p_2()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.title_for(t)),
            )
            .when(!t.demo && self.tabs.len() > 1, |m| {
                m.child(self.tab_move_controls(i, p, cx))
            });
        let path = t.path.clone();
        for (key, name, sym, enabled) in [
            (
                "tab-pin",
                if pinned {
                    "取消固定"
                } else {
                    "固定标签"
                },
                Glyph::Pin,
                !t.demo,
            ),
            ("tab-organize", "编辑名称和分组", Glyph::Edit, !t.demo),
            (
                "tab-transfer",
                "移到其他工作空间…",
                Glyph::Forward,
                self.offers_tab_transfer(t),
            ),
            (
                "tab-separate",
                "在独立窗口打开",
                Glyph::Expand,
                !t.demo && !self.actions.readonly,
            ),
            ("tab-readonly", "在只读窗口打开", Glyph::History, !t.demo),
            ("tab-copy", "复制路径", Glyph::Copy, !t.demo),
            (
                "tab-explorer",
                "在资源管理器中定位",
                Glyph::Folder,
                explorer.is_some(),
            ),
            (
                "tab-terminal",
                "在这里打开终端",
                Glyph::Terminal,
                terminal.is_some(),
            ),
            ("tab-close", "关闭标签", Glyph::Close, !pinned),
            (
                "tab-others",
                "关闭其他未固定标签",
                Glyph::Layers,
                self.tabs.len() > 1,
            ),
            (
                "tab-right",
                "关闭右侧未固定标签",
                Glyph::Forward,
                i + 1 < self.tabs.len(),
            ),
            (
                "tab-reopen",
                "重新打开关闭的标签",
                Glyph::Clock,
                !self.settings.library.active().closed.is_empty(),
            ),
        ] {
            if !enabled {
                if let Some(slot) = inactive_tab_row(key, tool_rows, transfer_row) {
                    menu = menu.child(
                        probe::instrument(row().id(slot), &slot.into())
                            .flex_shrink_0()
                            .gap_2()
                            .h(px(29.))
                            .px_2()
                            .text_color(rgb(p.dim))
                            .child(glyph(sym))
                            .child(name),
                    );
                }
                continue;
            }
            let target = path.clone();
            let launch = match key {
                "tab-explorer" => explorer.clone(),
                "tab-terminal" => terminal.clone(),
                _ => None,
            };
            menu = menu.child(
                btn(key, p, false)
                    .h(px(29.))
                    .child(glyph(sym))
                    .child(name)
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if s.nav.tab_menu.is_none_or(|(current, _)| current != id) {
                            return;
                        }
                        s.nav.tab_menu = None;
                        let Some(i) = s.tabs.iter().position(|tab| tab.id == id) else {
                            return;
                        };
                        match key {
                            "tab-pin" => s.fix_tab(i),
                            "tab-organize" => s.organize(target.clone(), w, cx),
                            "tab-transfer" if s.tabs[i].path == target => {
                                s.begin_tab_transfer(id, w, cx)
                            }
                            "tab-transfer" => s.notice = "标签路径已更新，请重新选择。".into(),
                            "tab-copy" => cx.write_to_clipboard(ClipboardItem::new_string(
                                target.display().to_string(),
                            )),
                            "tab-explorer" | "tab-terminal" => {
                                if let Some(intent) = &launch {
                                    s.launch_catalog_tool(intent.clone(), cx);
                                }
                            }
                            "tab-separate" | "tab-readonly" => {
                                s.companion_tab(i, key == "tab-readonly")
                            }
                            "tab-close" => s.dismiss_tab(i),
                            "tab-others" => s.close_neighbors(i, false),
                            "tab-right" => s.close_neighbors(i, true),
                            "tab-reopen" => s.invoke(Command::Reopen, w, cx),
                            _ => {}
                        }
                        cx.notify()
                    })),
            );
        }
        Some(menu.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Destination::*, Tab, adjacent_tab, inactive_tab_row, move_target, place_tab, recent_tab,
    };

    fn checkout(id: u64, visited: u64) -> Tab {
        let mut tab = Tab::new(id, std::env::temp_dir().join(format!("tree-{id}")), false);
        tab.visited = visited;
        tab
    }

    #[test]
    fn moves_and_drags_stop_on_the_same_side_of_each_pin_boundary() {
        let tabs = (0..5).map(|i| checkout(i, i)).collect::<Vec<_>>();
        assert!(move_target(&[], 0, Left, |_| false).is_err());
        assert!(move_target(&tabs, tabs.len(), Right, |_| false).is_err());
        assert!(move_target(&tabs, 0, Drop(tabs.len()), |_| false).is_err());
        for count in 1..=tabs.len() {
            let tabs = &tabs[..count];
            for fixed in 0..=count {
                let pinned = |tab: &Tab| (tab.id as usize) < fixed;
                for from in 0..count {
                    let (first, last) = if from < fixed {
                        (0, fixed - 1)
                    } else {
                        (fixed, count - 1)
                    };
                    let target = |dest| move_target(tabs, from, dest, pinned).ok();
                    assert_eq!(target(Left), from.checked_sub(1).filter(|i| *i >= first));
                    assert_eq!(target(Right), (from < last).then_some(from + 1));
                    for to in 0..count {
                        let clamped = to.clamp(first, last);
                        assert_eq!(target(Drop(to)), (from != clamped).then_some(clamped));
                    }
                }
            }
        }
        let mixed = |tab: &Tab| tab.id == 2;
        assert_eq!(move_target(&tabs, 0, Drop(4), mixed), Ok(1));
        assert_eq!(move_target(&tabs, 4, Drop(0), mixed), Ok(3));
    }

    #[test]
    fn moving_across_the_active_tab_preserves_visits_jobs_cache_and_session_selection() {
        let mut tabs = vec![
            checkout(1, 3),
            checkout(2, 9),
            checkout(3, 7),
            checkout(4, 0),
        ];
        tabs[2].parked = true;
        tabs[2].stale = true;
        tabs[1].query = "保留筛选".into();
        let key = tabs[1].key(crate::Scope::Load);
        let mut active = 1;
        for (from, to, order) in [
            (2, 1, [1, 3, 2, 4]),
            (2, 3, [1, 3, 4, 2]),
            (3, 2, [1, 3, 2, 4]),
            (0, 3, [3, 2, 4, 1]),
            (3, 0, [1, 3, 2, 4]),
        ] {
            active = place_tab(&mut tabs, active, from, to);
            assert_eq!(tabs.iter().map(|t| t.id).collect::<Vec<_>>(), order);
            let tab = &tabs[active];
            assert_eq!(tab.id, 2);
            assert_eq!(tab.query, "保留筛选");
            assert_eq!(tab.visited, 9);
            assert_eq!(tab.key(crate::Scope::Load), key);
            let previous = &tabs[recent_tab(&tabs, active).unwrap()];
            assert_eq!(previous.id, 3);
            assert!(previous.stale && previous.parked);
            let mut space = crate::catalog::Workspace::default();
            space.set_tabs(tabs.iter().map(|t| t.path.clone()).collect(), active);
            assert_eq!(space.tabs[space.selected], tab.path);
            assert_eq!(space.selected, active);
        }
    }

    #[test]
    fn a_pressed_tab_slot_cannot_operate_on_a_replacement_or_reordered_tab() {
        let mut tabs = [checkout(11, 1), checkout(12, 2)];
        let expected = tabs[1].id;
        assert!(super::tab_at(&tabs, 1, expected));
        tabs.swap(0, 1);
        assert!(!super::tab_at(&tabs, 1, expected));
        assert!(super::tab_at(&tabs, 0, expected));
        let mut replacement = checkout(13, 3);
        replacement.path.clone_from(&tabs[0].path);
        tabs[0] = replacement;
        assert!(!super::tab_at(&tabs, 0, expected));
        assert!(!super::tab_at(&[], 0, expected));
    }

    #[test]
    fn recent_tab_alternates_by_visit_across_reorder_and_eviction() {
        let mut tabs = vec![
            checkout(1, 40),
            checkout(2, 20),
            checkout(3, 30),
            checkout(4, 10),
        ];
        tabs[2].parked = true;
        tabs[2].stale = true;
        let mut active = 0;
        for (visit, id) in [(41, 3), (42, 1), (43, 3)] {
            active = recent_tab(&tabs, active).unwrap();
            assert_eq!(tabs[active].id, id);
            tabs[active].visited = visit;
        }
        tabs.swap(0, 3);
        assert_eq!(recent_tab(&tabs, active), Some(3));
        tabs.remove(3);
        assert_eq!(recent_tab(&tabs, active), Some(1));
    }

    #[test]
    fn recent_tab_skips_demo_and_never_opens_a_restored_or_closed_tab() {
        let mut tabs = vec![checkout(1, 8), checkout(2, 0), checkout(3, 9)];
        tabs[2].demo = true;
        assert_eq!(recent_tab(&[], 0), None);
        assert_eq!(recent_tab(&tabs, tabs.len()), None);
        for active in 0..tabs.len() {
            assert_eq!(recent_tab(&tabs, active), None);
        }
        tabs[1].visited = 10;
        assert_eq!(recent_tab(&tabs, 1), Some(0));
        tabs.remove(0);
        assert_eq!(recent_tab(&tabs, 0), None);
    }

    #[test]
    fn finishing_a_load_or_transfer_cannot_move_the_close_commands() {
        for ready in [false, true] {
            for busy in [false, true] {
                let above_close = [
                    ("tab-transfer", !busy),
                    ("tab-explorer", ready && !busy),
                    ("tab-terminal", ready && !busy),
                ];
                assert_eq!(
                    above_close
                        .iter()
                        .filter(
                            |(key, active)| *active || inactive_tab_row(key, true, true).is_some()
                        )
                        .count(),
                    3
                );
            }
        }
    }

    #[test]
    fn unavailable_menu_rows_have_no_action_identifier_or_inapplicable_slot() {
        for key in ["tab-explorer", "tab-terminal", "tab-transfer"] {
            assert_ne!(inactive_tab_row(key, true, true).unwrap(), key);
            assert_eq!(inactive_tab_row(key, false, false), None);
        }
        assert_eq!(inactive_tab_row("tab-transfer", true, false), None);
        assert_eq!(inactive_tab_row("tab-explorer", false, true), None);
        assert_eq!(inactive_tab_row("tab-close", true, true), None);
    }

    #[test]
    fn side_buttons_and_keyboard_follow_the_same_order() {
        for reverse in [true, false] {
            assert_eq!(adjacent_tab(0, 0, reverse), None);
            assert_eq!(adjacent_tab(3, 3, reverse), None);
            assert_eq!(adjacent_tab(0, 1, reverse), Some(0));
        }
        for count in [2, 3, 128] {
            assert_eq!(adjacent_tab(0, count, true), Some(count - 1));
            assert_eq!(adjacent_tab(count - 1, count, false), Some(0));
            for active in 0..count {
                let next = adjacent_tab(active, count, false).unwrap();
                assert_eq!(adjacent_tab(next, count, true), Some(active));
            }
        }
    }
}
