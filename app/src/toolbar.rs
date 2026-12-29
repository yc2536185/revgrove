//! The same actions are used by the toolbar, palette and keyboard shortcuts.
use super::*;
use crate::{
    glyph::{Glyph, draw},
    hub::Page as Manager,
    navigation::Command,
    sync::Page as Sync,
    ui::*,
};

fn separator(p: Colors) -> Div {
    div()
        .w(px(1.))
        .h(px(19.))
        .flex_shrink_0()
        .mx_1()
        .bg(rgb(p.line))
}
impl Shell {
    pub fn toolbar(&self, p: Colors, cx: &Context<Self>) -> Div {
        let t = &self.tabs[self.active];
        let width = self.nav.width;
        let small = width < 1000.;
        // The writable history strip shares a row with navigation and
        // search. Expanding the six labels together costs about 180 px.
        let shared = !t.show_local && !self.nav.zen && !self.actions.readonly;
        let full = if shared {
            width >= 1560.
        } else {
            width >= 1300. || (t.show_local && width >= 1080.)
        };
        let button =
            |id: &'static str, label: &'static str, icon: Glyph, show: bool, help: &'static str| {
                btn(id, p, false)
                    .h(px(30.))
                    .gap_1()
                    .px(px(if small { 5. } else { 7. }))
                    .child(draw(icon, 16.))
                    .when(show, |d| d.child(label))
                    .aria_label(label)
                    .tooltip(tip(help, p))
            };
        let mut strip = bar(p)
            .h(px(43.))
            .gap_1()
            .child(
                button(
                    "toggle-sidebar",
                    "侧栏",
                    Glyph::Sidebar,
                    false,
                    if self.settings.choices.classic_keys {
                        "显示或折叠侧栏"
                    } else {
                        "显示或折叠侧栏   Ctrl+B"
                    },
                )
                .when(self.settings.collapse_sidebar, |d| {
                    d.text_color(rgb(p.accent))
                })
                .on_click(cx.listener(|s, _, w, cx| s.invoke(Command::Sidebar, w, cx))),
            )
            .child(
                button("refresh", "刷新", Glyph::Refresh, full, "刷新仓库   F5")
                    .on_click(cx.listener(|s, _, w, cx| s.invoke(Command::Refresh, w, cx))),
            );
        if t.repo.is_some() {
            if !small {
                // Give each visit its own pressed state. A refresh or a tab
                // change between mouse down and up must cancel the action.
                let key = t.key(worker::Scope::Load);
                let visit = t.visited;
                let generation = self.tool_generation();
                let ready = self.can_open();
                let launch = |command| {
                    cx.listener(move |s, e: &ClickEvent, w, cx| {
                        if ready
                            && e.click_count() < 2
                            && !s.overview
                            && s.tool_generation() == generation
                            && s.tabs.get(s.active).is_some_and(|tab| {
                                tab.key(worker::Scope::Load) == key && tab.visited == visit
                            })
                        {
                            s.invoke(command, w, cx);
                        }
                    })
                };
                let mut tools = row()
                    .id(SharedString::from(format!(
                        "checkout-tools-{}-{}-{visit}-{generation}-{ready}",
                        key.0, key.2
                    )))
                    .flex_shrink_0()
                    .gap_1()
                    .child(
                        button(
                            "folder",
                            "资源管理器",
                            Glyph::Folder,
                            false,
                            "在资源管理器中定位仓库",
                        )
                        .on_click(launch(Command::Explorer)),
                    )
                    .child(
                        button(
                            "terminal",
                            "终端",
                            Glyph::Terminal,
                            false,
                            "在仓库打开终端   Ctrl+\u{60}",
                        )
                        .on_click(launch(Command::Terminal)),
                    );
                if width >= 1150.
                    && !t.demo
                    && !self.actions.readonly
                    && t.repo.as_ref().is_some_and(|repo| !repo.bare)
                {
                    tools = tools.child(
                        button(
                            "folder-editor",
                            "打开工作树目录",
                            Glyph::Edit,
                            false,
                            "在编辑器打开工作树目录   Ctrl+Shift+E",
                        )
                        .on_click(launch(Command::FolderEditor)),
                    );
                }
                strip = strip.child(tools);
            }
            strip = strip.child(separator(p)).child(
                button(
                    "connect-remotes",
                    "远程",
                    Glyph::Remote,
                    false,
                    "管理远程配置",
                )
                .on_click(cx.listener(|s, _, w, cx| s.open_connect(connect::Page::Remotes, w, cx))),
            );
            if t.repo.as_ref().is_some_and(|r| !r.bare) && !self.actions.readonly {
                for (id, name, icon, page, help) in [
                    (
                        "sync-fetch",
                        "抓取",
                        Glyph::Fetch,
                        Sync::Fetch,
                        if self.settings.choices.classic_keys {
                            "选择远程并预览抓取   Ctrl+↓"
                        } else {
                            "抓取指定远程的更新"
                        },
                    ),
                    (
                        "sync-pull",
                        "拉取",
                        Glyph::Pull,
                        Sync::Pull,
                        if self.settings.choices.classic_keys {
                            "预览拉取到当前分支   Ctrl+Shift+↓"
                        } else {
                            "拉取到当前分支 · 默认仅快进"
                        },
                    ),
                    (
                        "sync-push",
                        "推送",
                        Glyph::Push,
                        Sync::Push,
                        if self.settings.choices.classic_keys {
                            "选择目标并预览推送   Ctrl+Shift+↑"
                        } else {
                            "选择远程与目标分支，预览推送"
                        },
                    ),
                    (
                        "sync-upstream",
                        "上游",
                        Glyph::Branch,
                        Sync::Upstream,
                        "设置或取消当前分支的上游",
                    ),
                ] {
                    strip =
                        strip
                            .child(button(id, name, icon, full, help).on_click(
                                cx.listener(move |s, _, w, cx| s.open_sync(page, w, cx)),
                            ));
                }
            }
            if !t.comparing_file_revisions() {
                strip = strip.child(separator(p)).child(
                    button(
                        "patch-tools",
                        "补丁",
                        Glyph::File,
                        full,
                        "补丁 · 导出、检查、应用与恢复",
                    )
                    .on_click(cx.listener(|s, _, w, cx| s.open_patch_dialog(None, w, cx))),
                );
            }
            if !self.actions.readonly {
                strip = strip.child(
                    button(
                        "action-menu",
                        "Git 操作",
                        Glyph::More,
                        !small && (!shared || width >= 1200.),
                        "分支、工作树、储藏与同步",
                    )
                    .on_click(cx.listener(|s, _, w, cx| s.dialog(actions::Op::Menu, w, cx))),
                );
            }
            strip = strip.child(separator(p));
        }
        if self.nav.zen {
            strip = strip.child(div().flex_1()).child(
                btn("exit-zen", p, true)
                    .child(draw(Glyph::Restore, 15.))
                    .child("退出专注   Esc")
                    .on_click(cx.listener(|s, _, w, cx| s.invoke(Command::Zen, w, cx))),
            );
        } else if t.show_local {
            if let Some(r) = &t.repo {
                let name = r.branch.clone().unwrap_or_else(|| {
                    format!("分离 HEAD · {}", short(r.head.as_deref().unwrap_or("")))
                });
                let upstream = t
                    .refs
                    .iter()
                    .find(|e| e.current)
                    .and_then(|e| e.upstream.clone());
                strip = strip
                    .child(div().flex_1())
                    .child(
                        btn("toolbar-branch", p, true)
                            .max_w(px(240.))
                            .child(draw(Glyph::Branch, 15.))
                            .child(cut().child(name))
                            .on_click(
                                cx.listener(|s, _, w, cx| s.open_hub(Manager::Branches, w, cx)),
                            ),
                    )
                    .when_some(upstream, |d, up| {
                        d.child(draw(Glyph::Forward, 13.).text_color(rgb(p.dim)))
                            .child(cut().max_w(px(190.)).text_color(rgb(p.dim)).child(up))
                    });
            }
        } else {
            strip = strip.child(self.history_toolbar(p, cx))
        }
        strip
    }
}
