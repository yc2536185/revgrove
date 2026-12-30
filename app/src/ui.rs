use super::*;
pub use crate::scroll::scroll_list;
#[derive(Clone, Copy)]
pub struct Colors {
    font_step: i8,
    pub bg: u32,
    pub panel: u32,
    pub top: u32,
    pub line: u32,
    pub text: u32,
    pub dim: u32,
    pub accent: u32,
    pub primary: u32,
    pub primary_hover: u32,
    pub hover: u32,
    pub sel: u32,
    pub green: u32,
    pub red: u32,
    pub add: u32,
    pub del: u32,
    pub badge: u32,
}
impl Colors {
    pub fn font(self, standard: f32) -> Pixels {
        px((standard + self.font_step as f32).max(10.))
    }
    fn desktop(settings: &Settings) -> Self {
        let light = settings.light;
        let cfg = &settings.choices;
        let mut p = Self::choose(light);
        p.font_step = cfg.pixels() as i8 - 13;
        if !settings.enhanced_contrast() {
            return cfg.accent.apply(p, light);
        }
        if light {
            p.bg = 0xffffff;
            p.panel = 0xf8fafb;
            p.top = 0xf2f5fa;
            p.text = 0x06090c;
            p.dim = 0x354451;
            p.accent = 0x003f9d;
            p.line = 0x8392a0;
            p.sel = 0xc7e0ff;
            p.badge = 0xd6ebff;
            p.hover = 0xe2effd;
            p.green = 0x005525;
            p.red = 0x950923;
            p.del = 0xffe3ea;
            p.add = 0xd6fae3;
        } else {
            p.bg = 0x040608;
            p.panel = 0x101318;
            p.top = 0x16191f;
            p.text = 0xffffff;
            p.dim = 0xd0dbe4;
            p.accent = 0x94d4ff;
            p.line = 0x65788c;
            p.sel = 0x163b5d;
            p.badge = 0x17324a;
            p.hover = 0x253442;
            p.green = 0x7ef5a5;
            p.red = 0xff9caa;
            p.del = 0x472232;
            p.add = 0x073721;
        }
        p.primary = 0x004fb3;
        p.primary_hover = 0x0060ce;
        p
    }
    fn choose(light: bool) -> Self {
        if light {
            Self {
                font_step: 0,
                bg: 0xffffff,
                panel: 0xf6f8fb,
                top: 0xeef2f7,
                line: 0xd4dce7,
                text: 0x263244,
                dim: 0x65748a,
                accent: 0x1461c7,
                primary: 0x2264d0,
                primary_hover: 0x1556bd,
                hover: 0xeaf0f7,
                sel: 0xdceaff,
                green: 0x147946,
                red: 0xba2e41,
                add: 0xe0f8e9,
                del: 0xffeaed,
                badge: 0xc4ddff,
            }
        } else {
            Self {
                font_step: 0,
                bg: 0x14181f,
                panel: 0x191e26,
                top: 0x202730,
                line: 0x303945,
                text: 0xdce4ef,
                dim: 0x95a4b9,
                accent: 0x77b4ff,
                primary: 0x2968d8,
                primary_hover: 0x3478ed,
                hover: 0x252e3b,
                sel: 0x203958,
                green: 0x60d6a4,
                red: 0xf08c94,
                add: 0x16362d,
                del: 0x40242d,
                badge: 0x304d70,
            }
        }
    }
}
pub fn row() -> Div {
    div().flex().flex_row().items_center()
}
pub fn col() -> Div {
    div().flex().flex_col().min_h_0().min_w_0()
}
pub fn cut() -> Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .text_ellipsis()
        .whitespace_nowrap()
}
pub fn icon(s: &'static str) -> Div {
    div()
        .font_family("Segoe MDL2 Assets")
        .text_size(px(14.))
        .child(s)
}
pub fn bar(p: Colors) -> Div {
    row()
        .flex_shrink_0()
        .h(px(36.))
        .gap_1()
        .px_2()
        .bg(rgb(p.panel))
        .border_b_1()
        .border_color(rgb(p.line))
}
pub fn btn(id: impl Into<ElementId>, p: Colors, active: bool) -> Stateful<Div> {
    let id = id.into();
    probe::instrument(row().id(id.clone()), &id)
        .role(Role::Button)
        .flex_shrink_0()
        .cursor_pointer()
        .gap_2()
        .h(px(27.))
        .px_2()
        .rounded(px(5.))
        .text_color(rgb(if active { p.accent } else { p.text }))
        .when(active, |d| d.bg(rgb(p.sel)))
        .hover(move |s| s.bg(rgb(p.hover)).text_color(rgb(p.accent)))
}
pub fn badge(p: Colors, txt: impl Into<SharedString>) -> Div {
    div()
        .rounded(px(4.))
        .text_size(p.font(11.))
        .px_1()
        .bg(rgb(p.badge))
        .text_color(rgb(p.accent))
        .child(txt.into())
}
struct Tip(SharedString, Colors);
impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let p = self.1;
        div()
            .max_w(px(580.))
            .bg(rgb(p.top))
            .text_color(rgb(p.text))
            .font_family("Microsoft YaHei UI")
            .border_1()
            .border_color(rgb(p.line))
            .rounded_md()
            .shadow_md()
            .text_size(px(12.))
            .px_2()
            .py_1()
            .child(self.0.clone())
    }
}
pub fn tip(
    label: impl Into<SharedString>,
    p: Colors,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let label = label.into();
    move |_, cx| cx.new(|_| Tip(label.clone(), p)).into()
}
pub fn primary(id: impl Into<ElementId>, p: Colors) -> Stateful<Div> {
    btn(id, p, false)
        .h(px(31.))
        .px_3()
        .bg(rgb(p.primary))
        .text_color(rgb(0xffffff))
        .hover(move |s| s.bg(rgb(p.primary_hover)).text_color(rgb(0xffffff)))
}
pub fn input_field(input: &Entity<TextInput>, p: Colors) -> Div {
    row()
        .min_w_0()
        .flex_1()
        .px_1()
        .py(px(2.))
        .bg(rgb(p.bg))
        .rounded_md()
        .border_1()
        .border_color(rgb(p.line))
        .in_focus(move |s| s.border_color(rgb(p.accent)))
        .child(input.clone())
}
pub fn overlay(panel: impl IntoElement) -> AnyElement {
    div()
        .absolute()
        .inset_0()
        .bg(rgba(0x0307109c))
        .flex()
        .items_center()
        .justify_center()
        .occlude()
        .child(panel)
        .into_any_element()
}
impl Shell {
    pub fn pick(&mut self, cx: &mut Context<Self>) {
        let dialog = rfd::AsyncFileDialog::new()
            .set_title("打开 Git 仓库或工作树")
            .pick_folders();
        cx.spawn(async move |this, cx| {
            if let Some(files) = dialog.await {
                let _ = this.update(cx, |s, cx| {
                    if s.can_open() {
                        s.open_paths(
                            files
                                .into_iter()
                                .map(|file| file.path().to_owned())
                                .collect(),
                        )
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }
    fn keys(&mut self, ev: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        if self.session_warning.is_some() {
            if ev.keystroke.key == "escape" && !ev.is_held {
                self.cancel_session_exit(w, cx);
            }
            cx.stop_propagation();
            w.prevent_default();
            return;
        }
        if ev.keystroke.key == "escape"
            && !ev.is_held
            && let Some(pending) = &self.auto_branch_write
            && pending.current(self.tabs.get(self.active))
        {
            pending.cancel_checks();
            cx.stop_propagation();
            w.prevent_default();
            cx.notify();
            return;
        }
        if self.draft_keys(ev, w, cx) {
            return;
        }
        if self.input_menu_keys(ev, w, cx) {
            return;
        }
        if self.workspace_manager_keys(ev, w, cx) {
            return;
        }
        if self.activity_keys(ev, w, cx) {
            return;
        }
        if self.exchange_keys(ev, w, cx) {
            return;
        }
        if self.repository_settings_keys(ev, w, cx) {
            return;
        }
        if self.preference_keys(ev, w, cx) {
            return;
        }
        if self.interactive_rebase_keys(ev, w, cx) {
            return;
        }
        if self.patch_keys(ev, w, cx) {
            return;
        }
        if self.modules_keys(ev, w, cx) {
            return;
        }
        if self.sync_keys(ev, w, cx) {
            return;
        }
        if self.revision_keys(ev, w, cx) {
            return;
        }
        if self.relation_keys(ev, w, cx) {
            return;
        }
        if self.bisect_keys(ev, w, cx) {
            return;
        }
        if self.connect_keys(ev, w, cx) {
            return;
        }
        if self.plan_key(ev, w, cx) {
            return;
        }
        if self.conflict_keys(ev, w, cx) {
            return;
        }
        if self.recovery_open {
            if ev.keystroke.key == "escape" {
                self.recovery_open = false;
                self.focus.focus(w, cx);
                cx.notify()
            }
            return;
        }
        if self.actions.page.is_some() {
            self.dialog_key(ev, w, cx);
            return;
        }
        if self.hub_keys(ev, w, cx) {
            return;
        }
        if self.file_menu_keys(ev, w, cx) {
            return;
        }
        if self.commit_menu_keys(ev, w, cx) {
            return;
        }
        if self.side_keys(ev, w, cx) {
            return;
        }
        if !self.dashboard.has_modal() && self.desktop_keys(ev, w, cx) {
            return;
        }
        if self.dashboard_keys(ev, w, cx) {
            return;
        }
        if self.history_navigation_key(ev, w, cx) {
            return;
        }
        let in_details = self
            .tabs
            .get(self.active)
            .is_some_and(Tab::showing_commit_details);
        let hidden = self.history_only();
        if hidden {
            if self.collapsed_detail_key(ev, w, cx) {
                return;
            }
        } else if in_details {
            if ev.keystroke.key == "escape" && !self.search.focus_handle(cx).is_focused(w) {
                self.tabs[self.active].show_details(false, &self.jobs);
                self.focus.focus(w, cx);
                cx.notify();
                return;
            }
        } else if self.change_list_keys(ev, w, cx)
            || self.inspection_keys(ev, w, cx)
            || self.page_keys(ev, w, cx)
            || self.diff_keys(ev, w, cx)
        {
            return;
        }
        let k = &ev.keystroke;
        let ctrl = k.modifiers.control;
        let editing = self.search.focus_handle(cx).is_focused(w);
        match (ctrl, k.key.as_str()) {
            (true, "o") => self.pick(cx),
            (true, "f") if !k.modifiers.shift => self.focus_history(w, cx),

            (true, "tab") if !self.tabs.is_empty() => {
                self.activate_tab((self.active + 1) % self.tabs.len())
            }
            (_, "escape") if self.close_history_menu() => {}
            (false, "enter") if editing && self.submit_history() => {}
            (_, "escape") => {
                self.menu = None;
                self.overview = false;
                self.search.update(cx, |s, cx| s.reset(w, cx));
                self.focus.focus(w, cx);
            }
            (_, "f5") => {
                if let Some(t) = self.tabs.get_mut(self.active) {
                    t.refresh(&self.jobs)
                }
            }
            (true, "c") if hidden => return,
            (true, "c") if in_details && !editing => {
                if let Some(info) = self.tabs[self.active].details() {
                    cx.write_to_clipboard(ClipboardItem::new_string(info.oid.clone()));
                    self.notice = "已复制提交 ID".into();
                }
            }
            (true, "c") if !editing => self.copy_selection(cx),
            (false, "left" | "right") if !editing && !self.tabs.is_empty() => {
                let t = &mut self.tabs[self.active];
                t.offset =
                    (t.offset + if k.key == "right" { 96. } else { -96. }).clamp(0., 60_000.);
            }
            (false, "home") if !editing && !self.tabs.is_empty() => {
                self.tabs[self.active].offset = 0.;
            }
            (false, "pageup" | "pagedown") => return self.page_history(ev, w, cx),
            (false, "up" | "down" | "enter") if !self.tabs.is_empty() => {
                let t = &mut self.tabs[self.active];
                if !t.visible.is_empty() {
                    let pos = t.selected.and_then(|i| t.visible.binary_search(&i).ok());
                    let n = match k.key.as_str() {
                        "up" => pos.unwrap_or(0).saturating_sub(1),
                        "down" => pos.map_or(0, |i| (i + 1).min(t.visible.len() - 1)),
                        _ => 0,
                    };
                    t.visit_commit(t.visible[n], k.modifiers.shift, &self.jobs);
                    t.list_scroll.scroll_to_item(n, ScrollStrategy::Nearest);
                    if k.key == "enter" {
                        self.focus.focus(w, cx);
                    }
                    if self.focus.is_focused(w) {
                        t.focus_history_pages();
                    }
                }
            }
            _ => return,
        }
        cx.notify()
    }
    pub fn divider(&self, n: u8, p: Colors, cx: &Context<Self>) -> Div {
        div()
            .flex_shrink_0()
            .bg(rgb(p.line))
            .when(n == 2, |d| d.w_full().h(px(4.)).cursor_row_resize())
            .when(n != 2, |d| d.h_full().w(px(4.)).cursor_col_resize())
            .hover(move |s| s.bg(rgb(p.accent)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, ev: &MouseDownEvent, _, cx| {
                    if ev.click_count >= 2 {
                        match n {
                            1 => s.settings.sidebar = 228.,
                            2 => s.settings.split = 320.,
                            3 => s.settings.files = 254.,
                            5 => s.settings.choices.timeline_percent = 0,
                            _ => {}
                        }
                        s.save();
                        cx.notify()
                    } else {
                        s.drag = n;
                    }
                }),
            )
    }

    fn finish_pane_drag(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.scroll_drag = None;
        if self.drag != 0 {
            self.save();
            self.drag = 0;
            cx.notify();
        }
    }
}

impl Render for Shell {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.bind_history_search(w, cx);
        self.follow_file_launch(w, cx);
        self.update_change_palette(cx);
        self.bind_side_filter(cx);
        self.observe_checkout_refresh(w, cx);
        let p = Colors::desktop(&self.settings);
        let width = f32::from(w.viewport_size().width);
        let height = f32::from(w.viewport_size().height);
        self.nav.width = width;
        self.nav.compact =
            width < 1120. + (self.settings.choices.pixels() as f32 - 13.).max(0.) * 55.;
        self.nav.panels = layout::Panels::resolve(width, height, &self.settings, self.nav.zen);
        let wide_timeline = !self.history_only()
            && self.settings.choices.horizontal_history
            && !self.overview
            && !self.nav.zen
            && self.tabs.get(self.active).is_some_and(|t| !t.show_local);
        if wide_timeline {
            self.nav.panels = self.nav.panels.with_timeline(width, &self.settings);
        }
        let top_height = self.nav.panels.top;
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.bind_diff_find(w, cx);
            t.fit_history(
                self.nav.panels.timeline.unwrap_or(self.nav.panels.history),
                self.settings.history_columns,
            );
            t.panel.density = self.settings.choices.density;
            if let Some(state) = &mut t.paged {
                state.layout(self.nav.panels.reader);
            }
        }
        let mut title = self
            .tabs
            .get(self.active)
            .map(|t| format!("{}   —   RevGrove", self.title_for(t)))
            .unwrap_or_else(|| "RevGrove".into());
        let mode = if self.demo_only {
            Some(("演示", "合成的提交历史和 Diff，不会写入仓库"))
        } else if self.actions.readonly {
            Some(("只读", "已关闭应用内的 Git 写入操作，不保存当前会话"))
        } else if self.transient {
            Some(("独立窗口", "本窗口不会保存共享会话，Git 写入仍然有效"))
        } else {
            None
        };
        if let Some((name, _)) = mode {
            title.push_str("  ·  ");
            title.push_str(name);
        }
        if self.version_window
            && !self.overview
            && let Some(tab) = self.tabs.get(self.active)
        {
            tab.append_window_target(&mut title);
        }
        if self.frame_title != title {
            w.set_window_title(&title);
            self.frame_title = title;
        }
        if self.frame_theme != Some(self.settings.light) {
            native::sync_chrome(w, self.settings.light, p.top, p.text);
            self.frame_theme = Some(self.settings.light);
        }
        let mut root = col()
            .size_full()
            .bg(rgb(p.bg))
            .text_color(rgb(p.text))
            .font_family(self.settings.choices.ui_font.family())
            .text_size(p.font(13.))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::keys))
            .on_drop(cx.listener(|s, paths: &ExternalPaths, _, cx| {
                if s.can_open() {
                    s.open_paths(paths.paths().to_vec());
                }
                cx.notify()
            }))
            .on_mouse_move(cx.listener(move |s, e: &MouseMoveEvent, _, cx| {
                if !e.dragging() {
                    s.scroll_drag = None;
                    s.drag = 0;
                    return;
                }
                if let Some(drag) = &s.scroll_drag {
                    drag.slide(e.position.y.into());
                    cx.notify();
                    return;
                }
                if s.drag == 0 {
                    return;
                }
                let x = f32::from(e.position.x);
                let y = f32::from(e.position.y);
                match s.drag {
                    1 => s.settings.sidebar = x.clamp(156., (s.nav.width * 0.34).max(156.)),
                    2 => {
                        s.settings.split = (y - layout::TOP).clamp(102., (height - 358.).max(102.))
                    }
                    3 => {
                        s.settings.files = (x - (s.nav.width - s.nav.panels.history))
                            .clamp(160., (s.nav.width * 0.36).max(160.))
                    }
                    4 => s.resize_history_graph(x),
                    5 if s.nav.panels.timeline.is_some() => {
                        s.settings.choices.timeline_percent = s.nav.panels.timeline_ratio(x)
                    }
                    6 => s.resize_history_author(x),
                    _ => {}
                }
                cx.notify();
            }))
            // GPUI suppresses hover after a key press until the next move
            // or press. Releasing a stationary thumb after F12 therefore
            // takes the outside path even when it is still over the rail.
            .on_mouse_up(MouseButton::Left, cx.listener(Self::finish_pane_drag))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::finish_pane_drag))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|s, _, _, cx| {
                    if s.nav.tab_menu.take().is_some() | s.menu.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .child(self.tabs_bar(p, cx));
        root = self.mouse_navigation(root, preferences::SideButtons::Tabs, cx);
        let mut status = "就绪".to_string();
        if self.overview || self.tabs.is_empty() {
            root = root.child(self.home(p, width > 1090., cx));
        } else {
            let t = &self.tabs[self.active];
            let mut body = col().flex_1().overflow_hidden();
            if let Some(banner) = t.operation.banner(p, cx) {
                body = body.child(banner)
            }
            if self.history_only() {
                body = body
                    .child(
                        col()
                            .flex_1()
                            .min_h_0()
                            .overflow_hidden()
                            .child(self.history_view(p, cx)),
                    )
                    .child(self.restore_detail_bar(p, cx));
            } else if let Some(width) = self.nav.panels.timeline {
                body = body.child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .overflow_hidden()
                        .child(
                            col()
                                .w(px(width))
                                .flex_shrink_0()
                                .overflow_hidden()
                                .child(self.history_view(p, cx)),
                        )
                        .child(
                            probe::instrument(
                                row().id("timeline-divider").h_full().flex_shrink_0(),
                                &"timeline-divider".into(),
                            )
                            .child(self.divider(5, p, cx))
                            .tooltip(tip("拖动调整提交图与详情的比例，双击恢复默认", p)),
                        )
                        .child(self.detail(p, cx)),
                );
            } else {
                if !t.show_local && !self.nav.zen {
                    body = body
                        .child(
                            col()
                                .h(px(top_height))
                                .flex_shrink_0()
                                .child(self.history_view(p, cx)),
                        )
                        .child(self.divider(2, p, cx))
                }
                body = body.child(self.detail(p, cx));
            }
            root = root.child(self.toolbar(p, cx)).child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .when(!self.nav.zen && !self.settings.collapse_sidebar, |d| {
                        d.child(self.sidebar(p, cx)).child(self.divider(1, p, cx))
                    })
                    .child(body),
            );
            if !t.problem.is_empty() {
                root =
                    root.child(
                        row()
                            .py_1()
                            .px_3()
                            .bg(rgb(p.del))
                            .text_color(rgb(p.red))
                            .child(cut().flex_1().child(t.problem.clone()))
                            .child(btn("problem", p, false).child("复制错误").on_click(
                                cx.listener(|s, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        s.tabs[s.active].problem.clone(),
                                    ))
                                }),
                            )),
                    );
            }
            let branch = t
                .repo
                .as_ref()
                .and_then(|r| r.branch.as_deref())
                .unwrap_or("HEAD");
            status = format!(
                "{}     {}    {} ",
                branch,
                t.path.display(),
                if t.loading { " · 正在加载…" } else { "" }
            );
        }
        root = root.child(
            row()
                .px_3()
                .h(px(27.))
                .flex_shrink_0()
                .gap_3()
                .text_size(p.font(12.))
                .bg(rgb(p.top))
                .text_color(rgb(p.dim))
                .border_t_1()
                .border_color(rgb(p.line))
                .when_some(mode, |row, (name, explanation)| {
                    let id: ElementId = "window-mode".into();
                    row.child(
                        probe::instrument(badge(p, name).id(id.clone()), &id)
                            .flex_shrink_0()
                            .tooltip(tip(explanation, p)),
                    )
                })
                .child(icon("\u{e8ab}").text_color(rgb(p.accent)))
                .child(cut().flex_1().child(status))
                .child(
                    cut().child(
                        if let Some(pending) = self
                            .auto_branch_write
                            .as_ref()
                            .filter(|p| p.current(self.tabs.get(self.active)))
                        {
                            pending.status()
                        } else if let Some(progress) = self.checkout_refresh_label() {
                            progress
                        } else if self.notice.is_empty() {
                            if self.nav.compact {
                                "Ctrl+P  快速切换      F5  刷新"
                            } else {
                                "Shift + 单击  比较提交或选行      Ctrl+C  复制      F5  刷新"
                            }
                            .to_owned()
                        } else {
                            self.notice.clone()
                        },
                    ),
                )
                .child(self.activity_status(p, cx)),
        );
        if let Some(popup) = self.commit_popup(p, w, cx) {
            root = root.child(popup)
        }
        if let Some(popup) = self.file_popup(p, w, cx) {
            root = root.child(popup)
        }
        if let Some(popup) = self.tab_popup(p, w, cx) {
            root = root.child(popup);
        }
        if let Some(palette) = self.palette_view(p, cx) {
            root = root.child(palette);
        }
        if let Some(dialog) = self.hub_view(p, cx) {
            root = root.child(dialog);
        }
        if let Some(page) = self.actions.page {
            root = root.child(self.dialog_view(page, p, cx));
        }
        if let Some(prompt) = self.workspace_prompt(p, cx) {
            root = root.child(prompt);
        }
        if let Some(dialog) = self.recovery_view(p, cx) {
            root = root.child(dialog)
        }
        if let Some(dialog) = self.conflict_view(p, cx) {
            root = root.child(dialog)
        }
        if let Some(dialog) = self.plan_view(p, cx) {
            root = root.child(dialog);
        }
        if self.connect.is_some() {
            root = root.child(self.connect_view(p, cx));
        }
        if let Some(dialog) = self.bisect_view(p, cx) {
            root = root.child(dialog);
        }
        if let Some(dialog) = self.interactive_rebase_view(p, cx) {
            root = root.child(dialog);
        }
        if let Some(dialog) = self.revision_view(p, cx) {
            root = root.child(dialog);
        }
        if let Some(dialog) = self.relation_view(p, cx) {
            root = root.child(dialog);
        }
        if self.sync.is_some() {
            root = root.child(self.sync_view(p, cx));
        }
        if self.patch_dialog.is_some() {
            root = root.child(self.patch_view(p, cx))
        }
        if let Some(dialog) = self.preference_view(p, cx) {
            root = root.child(dialog)
        }
        if self.modules.is_some() {
            root = root.child(self.modules_view(p, cx))
        }
        if self.repository_settings.is_some() {
            root = root.child(self.repository_settings_view(p, cx))
        }
        if let Some(dialog) = self.exchange_view(p, cx) {
            root = root.child(dialog)
        }
        if let Some(dialog) = self.activity_view(p, cx) {
            root = root.child(dialog);
        }
        if let Some(dialog) = self.workspace_manager_view(p, cx) {
            root = root.child(dialog);
        }
        if let Some(popup) = self.input_menu_view(p, w, cx) {
            root = root.child(popup);
        }
        if let Some(popup) = self.draft_view(p, cx) {
            root = root.child(popup);
        }
        if let Some(popup) = self.session_warning_view(p, cx) {
            root = root.child(popup);
        }
        probe::finish(root)
    }
}
