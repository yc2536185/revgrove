use super::*;
use crate::catalog::groups::{BOOKMARKS, Branch, SEP, belongs, label};

#[derive(Clone)]
pub(super) struct DragRepo {
    path: PathBuf,
    title: String,
    p: Colors,
}
impl DragRepo {
    pub(super) fn new(path: PathBuf, title: String, p: Colors) -> Self {
        Self { path, title, p }
    }
}
impl Render for DragRepo {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        row()
            .h(px(32.))
            .max_w(px(320.))
            .px_3()
            .gap_2()
            .rounded_md()
            .bg(rgb(self.p.sel))
            .text_color(rgb(self.p.text))
            .shadow_md()
            .child(glyph(Glyph::Repo))
            .child(cut().child(self.title.clone()))
    }
}
impl Shell {
    pub(super) fn display_groups(&self) -> &[Branch] {
        self.dashboard
            .outline
            .get_or_init(|| self.settings.library.active().group_rows())
    }
    fn toggle_group(&mut self, g: &str, cx: &mut Context<Self>) {
        let book = self.settings.library.active_mut();
        if book.collapsed_groups.iter().any(|s| s == g) {
            book.collapsed_groups.retain(|s| s != g)
        } else {
            book.collapsed_groups.push(g.to_owned());
            if self
                .dashboard
                .selected_group
                .as_ref()
                .is_some_and(|name| name != g && belongs(name, g))
            {
                self.dashboard.filter = Filter::Group(g.to_owned());
                self.dashboard.selected_group = Some(g.to_owned());
                self.dashboard.scroll_to_start();
            }
        }
        self.save();
        cx.notify();
    }
    fn move_repo_group(&mut self, path: &Path, g: &str, cx: &mut Context<Self>) {
        if !self.overview
            || !self.can_open()
            || !self
                .settings
                .library
                .active()
                .groups
                .iter()
                .any(|known| known == g)
        {
            return;
        }
        let Some(&index) = self
            .visible_items()
            .iter()
            .find(|&&i| self.settings.library.active().repos[i].path == path)
        else {
            return;
        };
        let current = &self.settings.library.active().repos[index];
        let paths = if self.dashboard.picks.contains(path) {
            self.picked_paths()
        } else if current.group == g {
            return;
        } else {
            vec![path.to_owned()]
        };
        match self.settings.library.active_mut().assign_group(&paths, g) {
            Ok(n) => {
                self.dashboard.picks.clear();
                self.notice = format!("已将 {n} 个仓库归入「{g}」");
                self.dashboard.scroll_to_start();
                self.save();
                trace(self.startup, "workspace-moved-group")
            }
            Err(e) => self.notice = e,
        }
        cx.notify();
    }
    pub(super) fn dashboard_group(
        &self,
        item: Branch,
        p: Colors,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let space = self.settings.library.active();
        let i = item.index;
        let g = space.groups.get(i)?.clone();
        let active = self.dashboard.filter == Filter::Group(g.clone());
        let count = self.workspace_index().count(&g);
        let toggle = g.clone();
        let drop_target = g.clone();
        let site = super::registration::Target::new(self, &g, None);
        let mut line = row()
            .pl(px((item.level.min(6) * 11) as f32))
            .gap_1()
            .h(px(32.))
            .flex_shrink_0()
            .min_w_0();
        if item.expandable {
            line = line.child(
                btn(("group-toggle", i), p, false)
                    .w(px(20.))
                    .px_0()
                    .justify_center()
                    .aria_label(if item.collapsed {
                        "展开子组"
                    } else {
                        "折叠子组"
                    })
                    .child(draw(
                        if item.collapsed {
                            Glyph::Chevron
                        } else {
                            Glyph::Down
                        },
                        13.,
                    ))
                    .on_click(cx.listener(move |s, _, _, cx| s.toggle_group(&toggle, cx))),
            );
        }
        Some(
            line.child(
                btn(("group-link", i), p, active)
                    .h(px(31.))
                    .min_w_0()
                    .flex_1()
                    .child(glyph(Glyph::Folder))
                    .child(cut().flex_1().child(label(&g).to_owned()))
                    .child(div().text_color(rgb(p.dim)).child(count.to_string()))
                    .tooltip(tip(
                        format!("{}    ·    拖入库内项目可归组，拖入外部路径可登记", g),
                        p,
                    ))
                    .drag_over::<ExternalPaths>(move |d, _, _, _| {
                        d.bg(rgb(p.sel)).border_1().border_color(rgb(p.accent))
                    })
                    .on_drop(cx.listener(move |s, items: &ExternalPaths, w, cx| {
                        cx.stop_propagation();
                        s.register_drop(&site, items.paths(), w, cx);
                    }))
                    .drag_over::<DragRepo>(move |d, _, _, _| {
                        d.bg(rgb(p.sel)).border_1().border_color(rgb(p.accent))
                    })
                    .on_drop(cx.listener(move |s, drag: &DragRepo, _, cx| {
                        s.move_repo_group(&drag.path, &drop_target, cx);
                        cx.stop_propagation()
                    }))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.dashboard.filter = Filter::Group(g.clone());
                        s.dashboard.selected_group = Some(g.clone());
                        s.dashboard.scroll_to_start();
                        cx.notify()
                    })),
            ),
        )
    }

    pub(super) fn bookmark_controls(&self, prompt: &Prompt, p: Colors, cx: &Context<Self>) -> Div {
        let mut controls = row()
            .gap_2()
            .h(px(33.))
            .flex_shrink_0()
            .child("颜色书签")
            .child(
                btn("bookmark-none", p, prompt.bookmark.is_none())
                    .child("无")
                    .on_click(cx.listener(|s, _, _, cx| {
                        if let Some(d) = &mut s.dashboard.prompt {
                            d.bookmark = None;
                            cx.notify()
                        }
                    })),
            );
        for (i, &(name, color)) in BOOKMARKS.iter().enumerate() {
            let code = (i + 1) as u8;
            controls = controls.child(
                btn(("bookmark", i + 1), p, false)
                    .size(px(25.))
                    .px_0()
                    .justify_center()
                    .bg(rgb(color))
                    .aria_label(name)
                    .tooltip(tip(name, p))
                    .hover(move |d| d.bg(rgb(color)).border_1().border_color(rgb(p.text)))
                    .when(prompt.bookmark == Some(code), |d| {
                        d.child(glyph(Glyph::Check).text_color(rgb(0xffffff)))
                    })
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if let Some(d) = &mut s.dashboard.prompt {
                            d.bookmark = Some(code);
                            cx.notify()
                        }
                    })),
            );
        }
        controls
    }
    pub(super) fn subgroup(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(parent) = self.dashboard.selected_group.clone() {
            self.prompt(Form::Group(String::new()), w, cx);
            if let Some(d) = self.dashboard.prompt.as_ref() {
                d.primary
                    .update(cx, |e, cx| e.set_value(format!("{parent}{SEP}"), w, cx));
                d.primary.focus_handle(cx).focus(w, cx);
            }
        }
    }
}
