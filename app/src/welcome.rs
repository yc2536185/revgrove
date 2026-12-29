//! First-run and empty-workspace view. Draw the branching motif locally so
//! startup has no remote icons, fonts, avatars or other network dependencies.
use super::*;
use crate::connect;

fn branches(p: Colors) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |b, _, w, _| {
            let pos = |x: f32, y: f32| b.origin + point(px(x), px(y));
            let stroke = |color: u32, points: &[(f32, f32)], w: &mut Window| {
                let mut line = PathBuilder::stroke(px(2.5));
                let (x, y) = points[0];
                line.move_to(pos(x, y));
                for [(x0, y0), (x1, y1), (x2, y2)] in points[1..].as_chunks::<3>().0 {
                    line.cubic_bezier_to(pos(*x2, *y2), pos(*x0, *y0), pos(*x1, *y1));
                }
                if let Ok(path) = line.build() {
                    w.paint_path(path, rgb(color))
                }
            };
            let dot = |x, y, color: u32, w: &mut Window| {
                for (r, fill_color) in [(5., color), (2.4, p.bg)] {
                    w.paint_quad(
                        fill(
                            Bounds::new(
                                pos(x, y) - point(px(r), px(r)),
                                size(px(r * 2.), px(r * 2.)),
                            ),
                            rgb(fill_color),
                        )
                        .corner_radii(px(r)),
                    );
                }
            };
            let teal = if p.bg == 0xffffff { 0x148779 } else { 0x41c4ad };
            let purple = if p.bg == 0xffffff { 0x906bd5 } else { 0xb493f7 };
            stroke(
                p.line,
                &[(0., 46.), (52., 46.), (151., 46.), (252., 46.)],
                w,
            );
            stroke(
                teal,
                &[
                    (59., 46.),
                    (89., 46.),
                    (79., 16.),
                    (110., 16.),
                    (118., 16.),
                    (143., 16.),
                    (149., 16.),
                    (176., 16.),
                    (167., 46.),
                    (197., 46.),
                ],
                w,
            );
            stroke(
                purple,
                &[
                    (107., 46.),
                    (141., 46.),
                    (126., 75.),
                    (159., 75.),
                    (181., 75.),
                    (203., 75.),
                    (229., 75.),
                ],
                w,
            );
            stroke(
                p.accent,
                &[(16., 46.), (76., 46.), (184., 46.), (226., 46.)],
                w,
            );
            for x in [25., 59., 107., 160., 197., 226.] {
                dot(x, 46., p.accent, w)
            }
            for x in [110., 149.] {
                dot(x, 16., teal, w)
            }
            for x in [159., 193., 229.] {
                dot(x, 75., purple, w)
            }
        },
    )
    .w(px(252.))
    .h(px(90.))
    .flex_shrink_0()
}
fn card(
    id: &'static str,
    icon: Glyph,
    title: &'static str,
    help: &'static str,
    p: Colors,
    primary: bool,
) -> Stateful<Div> {
    probe::instrument(col().id(id), &id.into())
        .role(Role::Button)
        .aria_label(title)
        .flex_1()
        .h(px(114.))
        .rounded_lg()
        .px_4()
        .py_3()
        .justify_between()
        .cursor_pointer()
        .bg(rgb(if primary { p.sel } else { p.panel }))
        .border_1()
        .border_color(rgb(if primary { p.badge } else { p.line }))
        .hover(move |d| d.border_color(rgb(p.accent)).bg(rgb(p.hover)))
        .child(
            row()
                .justify_between()
                .child(draw(icon, 23.).text_color(rgb(p.accent)))
                .child(draw(Glyph::Forward, 15.).text_color(rgb(p.dim))),
        )
        .child(
            col()
                .gap_1()
                .child(
                    cut()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(15.))
                        .child(title),
                )
                .child(cut().text_size(px(12.)).text_color(rgb(p.dim)).child(help)),
        )
}
impl Shell {
    pub(super) fn welcome(&self, p: Colors, cx: &Context<Self>) -> Div {
        let wide = self.nav.width > 1050.;
        let mut actions = row().gap_3().w_full().child(
            card(
                "open-home",
                Glyph::Folder,
                "打开仓库",
                "选择本地目录  ·  Ctrl+O",
                p,
                true,
            )
            .on_click(cx.listener(|s, _, _, cx| s.pick(cx))),
        );
        if !self.actions.readonly {
            actions = actions
                .child(
                    card(
                        "home-clone",
                        Glyph::Fetch,
                        "克隆仓库",
                        "从远程或本地获取副本",
                        p,
                        false,
                    )
                    .on_click(
                        cx.listener(|s, _, w, cx| s.open_connect(connect::Page::Clone, w, cx)),
                    ),
                )
                .child(
                    card(
                        "home-init",
                        Glyph::Repo,
                        "新建仓库",
                        "初始化目录或裸仓库",
                        p,
                        false,
                    )
                    .on_click(
                        cx.listener(|s, _, w, cx| s.open_connect(connect::Page::Init, w, cx)),
                    ),
                );
        } else {
            actions = actions.child(
                card(
                    "home-readonly",
                    Glyph::Lock,
                    "只读窗口",
                    "了解当前运行模式",
                    p,
                    false,
                )
                .on_click(
                    cx.listener(|s, _, w, cx| s.preferences(preferences::Page::About, w, cx)),
                ),
            );
        }
        let mut entry = col()
            .flex_shrink_0()
            .max_w(px(792.))
            .w_full()
            .gap_5()
            .child(
                row()
                    .gap_4()
                    .w_full()
                    .h(px(90.))
                    .child(
                        div()
                            .flex()
                            .size(px(if wide { 60. } else { 49. }))
                            .flex_shrink_0()
                            .items_center()
                            .justify_center()
                            .rounded(px(15.))
                            .bg(rgb(p.primary))
                            .text_color(rgb(0xffffff))
                            .child(draw(Glyph::Branch, if wide { 39. } else { 30. })),
                    )
                    .child(
                        col()
                            .flex_1()
                            .gap_2()
                            .child(
                                row()
                                    .gap_2()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::BOLD)
                                            .text_size(px(26.))
                                            .child("RevGrove"),
                                    )
                                    .child(badge(p, env!("CARGO_PKG_VERSION"))),
                            )
                            .child(
                                cut()
                                    .text_color(rgb(p.dim))
                                    .child("拖入一个或多个仓库目录，或选择下方的打开方式。"),
                            ),
                    )
                    .when(wide, |v| v.child(branches(p))),
            )
            .child(actions)
            .child(
                row()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        btn("scan", p, false)
                            .child(glyph(Glyph::Search))
                            .child("扫描目录")
                            .child(badge(p, "Ctrl+Shift+O"))
                            .on_click(cx.listener(|s, _, w, cx| s.scan_dialog(w, cx))),
                    )
                    .when(!self.transient, |d| {
                        d.child(
                            btn("welcome-import", p, false)
                                .child(glyph(Glyph::Layers))
                                .child("导入工作空间")
                                .on_click(cx.listener(|s, _, w, cx| s.exchange(false, w, cx))),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        btn("welcome-shortcuts", p, false)
                            .child(glyph(Glyph::Command))
                            .child("快捷键")
                            .on_click(cx.listener(|s, _, w, cx| {
                                s.preferences(preferences::Page::Shortcuts, w, cx)
                            })),
                    ),
            );
        if !self.settings.recent.is_empty() {
            let mut list = col()
                .border_t_1()
                .border_color(rgb(p.line))
                .pt_3()
                .gap_px()
                .child(
                    div()
                        .px_2()
                        .mb_2()
                        .text_color(rgb(p.dim))
                        .text_size(px(12.))
                        .child("最近访问"),
                );
            for (i, path) in self.settings.recent.iter().enumerate().take(10) {
                let open = path.clone();
                let title = label(path);
                let hint = path.display().to_string();
                list = list.child(
                    btn(("recent", i), p, false)
                        .h(px(40.))
                        .gap_3()
                        .child(glyph(Glyph::Clock).text_color(rgb(p.dim)))
                        .child(
                            cut()
                                .max_w(relative(0.37))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .child(
                            cut()
                                .text_color(rgb(p.dim))
                                .text_size(px(12.))
                                .flex_1()
                                .child(hint.clone()),
                        )
                        .child(draw(Glyph::Chevron, 12.).text_color(rgb(p.dim)))
                        .tooltip(tip(hint, p))
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.open(open.clone());
                            s.focus.focus(w, cx);
                            cx.notify()
                        })),
                );
            }
            entry = entry.child(list);
        } else {
            entry = entry.child(
                row()
                    .w_full()
                    .px_1()
                    .pt_3()
                    .border_t_1()
                    .border_color(rgb(p.line))
                    .gap_2()
                    .text_size(px(12.))
                    .text_color(rgb(p.dim))
                    .child(glyph(Glyph::Worktree))
                    .child(
                        cut()
                            .flex_1()
                            .child("关联工作树可在同一工作空间中分标签打开。"),
                    )
                    .child(
                        btn("try-demo", p, false)
                            .child("试用示例仓库")
                            .child(draw(Glyph::Forward, 14.))
                            .on_click(cx.listener(|s, _, w, cx| {
                                let index = s.insert("demo".into(), true);
                                s.switch(index);
                                s.focus.focus(w, cx);
                                cx.notify()
                            })),
                    ),
            );
        }
        entry
    }
}
