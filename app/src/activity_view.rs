use super::*;

impl Shell {
    pub(crate) fn activity_status(&self, p: Colors, cx: &Context<Self>) -> Div {
        let mut entry = btn("activity-open", p, false)
            .h(px(23.))
            .gap_1()
            .text_color(rgb(p.dim))
            .tooltip(tip(
                if self.settings.choices.classic_keys {
                    "查看本次会话的 Git 命令及操作通知    Ctrl+Shift+J"
                } else {
                    "查看本次会话的 Git 命令及操作通知    Ctrl+J"
                },
                p,
            ))
            .on_click(cx.listener(|s, _, w, cx| s.open_activity(w, cx)));
        let mut status = row().flex_shrink_0();
        if let Some(message) = self.activity.banner {
            let (icon, label) = match message.outcome {
                Outcome::Done => (Glyph::Check, "完成"),
                Outcome::Cancelled => (Glyph::Clock, "已取消"),
                Outcome::Incomplete => (Glyph::Warning, "未完成"),
            };
            entry = entry
                .text_color(rgb(message.outcome.color(p)))
                .child(glyph(icon))
                .child(
                    cut()
                        .max_w(px(if self.nav.compact { 138. } else { 272. }))
                        .child(format!("{} · {label}", message.title)),
                );
            status = status.child(entry).child(
                btn("activity-dismiss", p, false)
                    .px_1()
                    .h(px(22.))
                    .child(glyph(Glyph::Close))
                    .tooltip(tip("隐藏本条通知", p))
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.activity.banner = None;
                        cx.notify()
                    })),
            );
        } else {
            status = status.child(entry.child(glyph(Glyph::Clock)).child("操作记录"));
        }
        status
    }

    pub(crate) fn activity_view(&self, p: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        let panel = self.activity.panel.as_ref()?;
        let filter = panel.filter();
        let count = panel.rows.len();
        let header = row()
            .h(px(56.))
            .px_4()
            .gap_3()
            .flex_shrink_0()
            .child(glyph(Glyph::Clock).text_color(rgb(p.accent)))
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("操作记录"),
            )
            .child(cut().text_color(rgb(p.dim)).flex_1().child(format!(
                "本次会话   ·   {} 条命令   ·   {} 条通知",
                panel.commands,
                self.activity.messages.len()
            )))
            .when(panel.running > 0, |d| {
                d.child(badge(p, format!("{} 正在运行", panel.running)))
            })
            .child(
                btn("activity-close", p, false)
                    .child("Esc")
                    .child(glyph(Glyph::Close))
                    .on_click(cx.listener(|s, _, w, cx| s.close_activity(w, cx))),
            );
        let mut filters = row()
            .h(px(40.))
            .px_3()
            .gap_1()
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgb(p.line));
        for (kind, id, title) in FILTERS {
            filters = filters.child(
                btn(id, p, filter == kind)
                    .child(title)
                    .when(kind == Filter::Slow, |d| {
                        d.tooltip(tip("仅列出耗时达到 500 毫秒的命令", p))
                    })
                    .on_click(cx.listener(move |s, _, _, cx| s.filter_activity(kind, cx))),
            );
        }
        filters = filters
            .child(
                cut()
                    .flex_1()
                    .px_2()
                    .text_color(rgb(p.dim))
                    .child(format!("{count} 项")),
            )
            .when(count > 0, |d| {
                d.child(
                    btn("activity-copy", p, false)
                        .tooltip(tip("复制筛选后的全部记录    Ctrl+Shift+C", p))
                        .child(glyph(Glyph::Copy))
                        .child("复制列表")
                        .on_click(cx.listener(|s, _, _, cx| s.copy_activity(true, cx))),
                )
            })
            .child(
                btn("activity-clear", p, false)
                    .tooltip(tip("清空已结束的命令和操作通知，保留正在运行的任务", p))
                    .child(glyph(Glyph::Trash))
                    .child("清空")
                    .on_click(cx.listener(|s, _, _, cx| s.clear_activity(cx))),
            );
        let selected = panel
            .rows
            .get(panel.selected)
            .copied()
            .and_then(Item::request);
        let can_scope = self
            .tabs
            .get(self.active)
            .is_some_and(|t| !self.overview && !t.demo);
        let group_controls = row()
            .h(px(37.))
            .px_3()
            .gap_2()
            .flex_shrink_0()
            .bg(rgb(p.panel))
            .when(can_scope, |d| {
                d.child(
                    btn("activity-tab", p, panel.tab.is_some())
                        .child("当前标签页")
                        .tooltip(tip("只看当前打开的工作树请求    T", p))
                        .on_click(cx.listener(|s, _, _, cx| s.limit_activity(true, cx))),
                )
            })
            .when(panel.group.is_some() || selected.is_some(), |d| {
                d.child(
                    btn("activity-group", p, panel.group.is_some())
                        .child(if panel.group.is_some() {
                            "返回请求列表"
                        } else {
                            "同次请求"
                        })
                        .tooltip(tip("查看选中操作关联的命令与通知    G", p))
                        .on_click(cx.listener(|s, _, _, cx| s.limit_activity(false, cx))),
                )
            })
            .child(
                cut()
                    .flex_1()
                    .text_color(rgb(p.dim))
                    .text_size(p.font(12.))
                    .child(if let Some(group) = panel.group {
                        let span = panel.span().map_or_else(String::new, |elapsed| {
                            format!("   ·   命令跨度 {:.1} ms", elapsed.as_secs_f64() * 1000.)
                        });
                        format!("{}  #{}{}", task_label(group.task), group.id, span)
                    } else if panel.tab.is_some() {
                        "不含窗口级任务或其他工作树的命令".to_owned()
                    } else {
                        "选择记录后按 G 查看同次请求".to_owned()
                    }),
            );
        let mut body = col()
            .w(px(780.))
            .max_w(relative(0.94))
            .h(relative(0.83))
            .max_h(px(636.))
            .bg(rgb(p.bg))
            .rounded_lg()
            .overflow_hidden()
            .shadow_lg()
            .border_1()
            .border_color(rgb(p.line))
            .child(header)
            .child(filters)
            .child(group_controls);
        if count == 0 {
            let hint = match filter {
                Filter::All => "打开仓库后，Git 命令会显示在这里。",
                Filter::Messages => "暂时没有操作通知",
                Filter::Issues => "没有记录到异常",
                Filter::Slow => "没有耗时达到 500 毫秒的命令",
            };
            body = body.child(
                col()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .text_color(rgb(p.dim))
                    .child(glyph(Glyph::Clock))
                    .child(hint),
            );
        } else {
            let headings = row()
                .h(px(28.))
                .flex_shrink_0()
                .pl_4()
                .pr(px(26.))
                .gap_3()
                .bg(rgb(p.panel))
                .text_color(rgb(p.dim))
                .text_size(p.font(12.))
                .child(div().w(px(102.)).child("本地时间"))
                .child(div().flex_1().child("操作"))
                .child(div().w(px(150.)).child("请求"))
                .child(div().w(px(74.)).child("状态"))
                .child(div().w(px(108.)).text_right().child("耗时"));
            let list = uniform_list(
                "activity-list",
                count,
                cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                    let Some(panel) = &s.activity.panel else {
                        return vec![];
                    };
                    range
                        .filter_map(|i| {
                            let item = *panel.rows.get(i)?;
                            let selected = i == panel.selected;
                            let key = ("activity-row", i);
                            let color = item.color(p);
                            let mark = match item {
                                Item::Command(_) => Glyph::Terminal,
                                Item::Action(m) => match m.outcome {
                                    Outcome::Done => Glyph::Check,
                                    Outcome::Incomplete => Glyph::Warning,
                                    Outcome::Cancelled => Glyph::Clock,
                                },
                            };
                            Some(
                                crate::probe::instrument(row().id(key), &key.into())
                                    .h(px(34.))
                                    .pl_4()
                                    .pr_4()
                                    .w_full()
                                    .gap_3()
                                    .bg(rgb(if selected { p.sel } else { p.bg }))
                                    .cursor_pointer()
                                    .hover(move |d| d.bg(rgb(p.hover)))
                                    .child(
                                        div()
                                            .w(px(102.))
                                            .font_family("Consolas")
                                            .text_size(p.font(12.))
                                            .text_color(rgb(p.dim))
                                            .child(item.clock()),
                                    )
                                    .child(
                                        row()
                                            .flex_1()
                                            .min_w_0()
                                            .gap_2()
                                            .child(glyph(mark).text_color(rgb(
                                                if matches!(item, Item::Action(_)) {
                                                    color
                                                } else {
                                                    p.dim
                                                },
                                            )))
                                            .child(cut().child(item.name())),
                                    )
                                    .child(
                                        cut()
                                            .w(px(150.))
                                            .flex_shrink_0()
                                            .text_color(rgb(p.dim))
                                            .text_size(p.font(12.))
                                            .child(item.bucket()),
                                    )
                                    .child(
                                        div().w(px(74.)).text_color(rgb(color)).child(item.state()),
                                    )
                                    .child(
                                        cut()
                                            .w(px(108.))
                                            .text_right()
                                            .font_family("Consolas")
                                            .text_color(rgb(if item.matches(Filter::Slow) {
                                                p.accent
                                            } else {
                                                p.dim
                                            }))
                                            .child(item.duration()),
                                    )
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        if let Some(p) = &mut s.activity.panel
                                            && let Some(index) =
                                                p.rows.iter().position(|r| r.id() == item.id())
                                        {
                                            p.select(index);
                                            cx.notify()
                                        }
                                    })),
                            )
                        })
                        .collect::<Vec<_>>()
                }),
            );
            body = body.child(headings).child(scroll_list(
                "activity-rail",
                list,
                &panel.scroll,
                p,
                cx,
            ));
        }
        let mut detail = row()
            .flex_shrink_0()
            .px_4()
            .gap_2()
            .h(px(44.))
            .border_t_1()
            .border_color(rgb(p.line));
        if let Some(item) = panel.rows.get(panel.selected).copied() {
            let note = if let Some((_, n)) = panel.copied {
                format!("已复制 {n} 条记录")
            } else {
                item.detail()
            };
            detail = detail.child(cut().flex_1().child(note)).child(
                btn("activity-copy-current", p, false)
                    .child("复制此条")
                    .child(badge(p, "Ctrl+C"))
                    .on_click(cx.listener(|s, _, _, cx| s.copy_activity(false, cx))),
            );
        } else {
            detail = detail.child(
                div()
                    .text_color(rgb(p.dim))
                    .child("← → 切换筛选      ↑ ↓ 选择记录"),
            );
        }
        let footer = row()
            .h(px(34.))
            .px_4()
            .flex_shrink_0()
            .gap_2()
            .bg(rgb(p.panel))
            .text_size(p.font(12.))
            .text_color(rgb(p.dim))
            .child(glyph(Glyph::Lock))
            .child(cut().flex_1().child(format!(
                "仅保留最近 {} 条已结束命令和 {MAX_MESSAGES} 条通知，不收集参数、路径或输出。",
                journal::CAPACITY
            )));
        Some(overlay(body.child(detail).child(footer)))
    }
}
