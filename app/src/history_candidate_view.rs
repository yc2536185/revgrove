use super::*;
use revgrove_git::HISTORY_LINK_LIMIT as LIMIT;

impl Dialog {
    pub(in crate::history::relations) fn view(
        &self,
        tab: &Tab,
        p: Colors,
        cx: &Context<Shell>,
    ) -> AnyElement {
        let id = self.id;
        let current = self.current(tab);
        let reset = self.error.is_some()
            || self.pages.iter().any(|p| p.failure.is_some())
            || self
                .sides
                .as_ref()
                .is_some_and(|s| s.iter().any(|page| page.offset != 0));
        let mut panel = col()
            .id(("candidates-dialog", id))
            .w(relative(0.92))
            .h(relative(0.74))
            .max_w(px(1080.))
            .max_h(px(620.))
            .rounded_lg()
            .border_1()
            .border_color(rgb(p.line))
            .bg(rgb(p.bg))
            .shadow_lg()
            .overflow_hidden()
            .child(
                bar(p)
                    .h(px(42.))
                    .gap_2()
                    .child("分叉提交")
                    .child(
                        cut()
                            .flex_1()
                            .text_color(rgb(p.dim))
                            .child("按原始 A/B 统计独有提交，列表排除合并和对侧已有的等价补丁"),
                    )
                    .when(current && reset, |d| {
                        d.child(
                            btn("candidates-reset", p, false)
                                .child("两侧回首页")
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.leave_candidates(id, true, w, cx)
                                })),
                        )
                    })
                    .child(btn("candidates-close", p, false).child("关闭").on_click(
                        cx.listener(move |s, _, w, cx| s.leave_candidates(id, false, w, cx)),
                    )),
            );
        if !current {
            panel = panel.child(div().p_3().text_color(rgb(p.dim)).child(STALE));
        } else if let Some([left, right]) = &self.sides {
            let help = "← → 换列　↑ ↓ 选行　Page Up / Down 翻页　Enter 或单击查看差异　后退恢复比较　Esc 关闭";
            panel = panel
                .child(
                    row()
                        .flex_1()
                        .min_h_0()
                        .child(self.column(0, left, p, cx))
                        .child(div().w(px(1.)).h_full().bg(rgb(p.line)))
                        .child(self.column(1, right, p, cx)),
                )
                .child(bar(p).child(cut().flex_1().child(help)));
        } else if let Some(message) = &self.error {
            panel = panel.child(div().p_3().text_color(rgb(p.red)).child(message.clone()));
        } else {
            panel = panel.child(div().p_3().child("正在核对两侧的独有提交和等价补丁…"));
        }
        overlay(panel)
    }

    fn column(
        &self,
        side: usize,
        data: &ComparisonSide,
        p: Colors,
        cx: &Context<Shell>,
    ) -> Stateful<Div> {
        let (label, key, rail) = if side == 0 {
            ("A", "candidate-a", "rail-candidate-a")
        } else {
            ("B", "candidate-b", "rail-candidate-b")
        };
        let page = &self.pages[side];
        let frame = page.frame;
        let offset = data.offset;
        let n = data.commits.len();
        let paged = offset > 0 || data.next.is_some();
        let count = if paged {
            format!(
                "筛选后 {}–{}{}",
                offset + 1,
                offset + n,
                if data.next.is_some() { "+" } else { "" }
            )
        } else {
            format!("筛选后 {n} 条")
        };
        let heading = bar(p)
            .gap_2()
            .child(badge(p, label))
            .child(
                cut()
                    .flex_1()
                    .font_family("Consolas")
                    .child(short(&self.pair[side]).to_owned()),
            )
            .child(format!("独有 {} 条", data.total))
            .child(badge(p, count));

        // A press recorded on a previous page must not turn into a click
        // on a newly painted row at the same screen position.
        let mut column = col()
            .id(("candidate-column", frame))
            .h_full()
            .flex_1()
            .child(heading);
        if n == 0 {
            return column.child(
                div()
                    .p_3()
                    .text_color(rgb(p.dim))
                    .child(if data.total == 0 {
                        "这一侧没有独有提交。"
                    } else {
                        "筛选后没有剩余提交。"
                    }),
            );
        }
        if paged {
            column = column.child(self.pager(side, data, p, cx));
        }
        if let Some(error) = &page.failure {
            column = column.child(
                div()
                    .p_2()
                    .flex_shrink_0()
                    .text_color(rgb(p.red))
                    .child(error.clone()),
            );
        }
        let list = uniform_list(
            key,
            n,
            cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                let Some(d) = s
                    .candidate_dialog()
                    .filter(|d| d.pages[side].frame == frame)
                else {
                    return Vec::new();
                };
                range
                    .filter_map(|i| {
                        let item = d.item(side, i)?;
                        let id = item.id.clone();
                        let title = format!("{}\n{}\n{}", item.subject, item.author, id);
                        let active = d.active == side && d.selected[side] == i;
                        Some(
                            btn((key, offset + i), p, active)
                                .w_full()
                                .h(px(pages::PITCH))
                                .child(
                                    div()
                                        .font_family("Consolas")
                                        .text_color(rgb(p.accent))
                                        .child(short(&id).to_owned()),
                                )
                                .child(cut().flex_1().child(item.subject.clone()))
                                .child(
                                    cut()
                                        .max_w(px(102.))
                                        .text_color(rgb(p.dim))
                                        .child(item.author.clone()),
                                )
                                .tooltip(tip(title, p))
                                .when(d.pages[side].pending.is_none(), |row| {
                                    row.on_click(cx.listener(move |s, _, w, cx| {
                                        s.choose_candidate(side, frame, i, &id, w, cx)
                                    }))
                                }),
                        )
                    })
                    .collect()
            }),
        );
        column.child(
            scroll_list(rail, list, &self.scroll[side], p, cx)
                .when(page.pending.is_some(), |d| d.opacity(0.55)),
        )
    }

    fn pager(&self, side: usize, data: &ComparisonSide, p: Colors, cx: &Context<Shell>) -> Div {
        let page = &self.pages[side];
        let frame = page.frame;
        let (before, after, cancel) = if side == 0 {
            ("candidate-a-prev", "candidate-a-next", "candidate-a-cancel")
        } else {
            ("candidate-b-prev", "candidate-b-next", "candidate-b-cancel")
        };
        let waiting = page.pending.is_some();
        // Reserve both directional buttons even at a boundary. Changing the
        // contents of the middle slot must never move either hit target.
        let direction = |forward: bool| {
            let (id, label, available) = if forward {
                (after, "下一页", data.next.is_some())
            } else {
                (before, "上一页", data.offset > 0)
            };
            let button = btn(id, p, false).w(px(68.)).justify_center().child(label);
            if waiting || !available {
                let disabled: ElementId = SharedString::from(format!("{id}-disabled")).into();
                crate::probe::instrument(button.cursor_default().opacity(0.4), &disabled)
            } else {
                button.on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                    s.turn_candidates(side, frame, forward, e.click_count(), w, cx)
                }))
            }
        };
        let middle = row().flex_1().min_w_0().justify_center().overflow_hidden();
        let middle = if waiting {
            middle.child(
                btn(cancel, p, false)
                    .w(px(82.))
                    .justify_center()
                    .child("取消翻页")
                    .tooltip(tip("正在核对分叉提交，点击只取消本列的翻页请求", p))
                    .on_click(
                        cx.listener(move |s, _, _, cx| s.cancel_candidate_page(side, frame, cx)),
                    ),
            )
        } else {
            middle.child(cut().child(format!("第 {} 页", data.offset / LIMIT + 1)))
        };
        bar(p)
            .gap_1()
            .h(px(34.))
            .child(direction(false))
            .child(middle)
            .child(direction(true))
    }
}
