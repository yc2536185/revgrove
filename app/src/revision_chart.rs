use super::super::statistics::Period;
use super::*;

impl Browser {
    pub(super) fn statistics_nav(&self, mut nav: Div, p: Colors, cx: &Context<Shell>) -> Div {
        let mut scopes = vec![
            (HistoryScope::Current, "revision-head", "当前 HEAD"),
            (HistoryScope::All, "revision-all", "全部引用"),
        ];
        if let Some((scope, label)) = &self.report.inherited {
            scopes.push((scope.clone(), "stats-tip", *label));
        }
        for (scope, id, label) in scopes {
            nav = nav.child(
                btn(
                    id,
                    p,
                    self.report.branch.is_none() && self.report.scope == scope,
                )
                .child(label)
                .on_click(self.panel().click(cx, move |s, _, _, cx| {
                    s.change_stats_scope(scope.clone(), cx)
                })),
            );
        }
        nav = nav.child(
            btn("stats-branch", p, self.report.branch.is_some())
                .px_1()
                .child("分支…")
                .tooltip(tip("选择本地或远程跟踪分支，固定本次统计的提交 ID", p))
                .on_click(
                    self.panel()
                        .click(cx, |s, _, w, cx| s.open_stats_refs(w, cx)),
                ),
        );
        if let Some(field) = &self.report.field {
            let id: ElementId = "stats-path".into();
            nav = nav
                .child(
                    probe::instrument(div().id(id.clone()), &id)
                        .flex_1()
                        .min_w_0()
                        .child(input_field(field, p)),
                )
                .child(
                    btn("stats-path-apply", p, false)
                        .child("按路径统计")
                        .on_click(
                            self.panel()
                                .click(cx, |s, _, w, cx| s.apply_stats_path(false, w, cx)),
                        ),
                );
            if self.report.path.is_some() {
                nav = nav.child(
                    btn("stats-path-clear", p, false).child("清除").on_click(
                        self.panel()
                            .click(cx, |s, _, w, cx| s.apply_stats_path(true, w, cx)),
                    ),
                );
            }
        }
        if self.stats.truncated {
            nav = nav.child(badge(p, "仅前 100,000 条"));
        }
        nav
    }

    pub(super) fn stats_view(&self, p: Colors, cx: &Context<Shell>) -> Div {
        let chart = &self.report.chart;
        let mut controls = row().gap_1().flex_wrap();
        for (mode, label) in [
            (Period::Months, "按月"),
            (Period::Weeks, "按周"),
            (Period::ThisMonth, "本月"),
            (Period::ThisWeek, "本周"),
        ] {
            let id = SharedString::from(format!("stats-{}", mode.key()));
            controls = controls.child(
                btn(id, p, self.report.period == mode)
                    .child(label)
                    .on_click(self.panel().click(cx, move |s, _, _, cx| {
                        let author = s.revisions.as_ref().and_then(|b| b.report.chart.author);
                        s.rechart(mode, author, cx)
                    })),
            );
        }
        let period = self.report.period;
        controls = controls.child(div().flex_1()).child(
            btn("stats-all-authors", p, chart.author.is_none())
                .child("全部作者")
                .on_click(
                    self.painted()
                        .click(cx, move |s, _, _, cx| s.rechart(period, None, cx)),
                ),
        );
        let mut result = col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .p_3()
            .gap_2()
            .child(controls)
            .child(
                row()
                    .gap_2()
                    .child(metric("提交", chart.count, p))
                    .child(metric("合并", chart.merges, p))
                    .child(metric("作者", chart.authors, p))
                    .child(metric("活跃天数", chart.days, p)),
            );
        let path = self
            .report
            .path
            .as_deref()
            .map_or_else(|| "所有路径".to_owned(), |path| path.display().to_string());
        let author = chart.author.and_then(|i| self.stats.authors.get(i));
        let summary = format!(
            "{}{}   ·   {}   ·   作者日期 UTC",
            self.report
                .branch
                .as_ref()
                .map_or_else(String::new, |(name, id)| format!(
                    "{} @ {}   ·   ",
                    name,
                    short(id)
                )),
            author.map_or("全部作者", |a| a.name.as_str()),
            path
        );
        result = result.child(
            row()
                .gap_2()
                .child(
                    cut()
                        .flex_1()
                        .id("stats-caption")
                        .tooltip(tip(
                            self.report.branch.as_ref().map_or_else(
                                || summary.clone(),
                                |(_, id)| format!("{summary}\n{id}"),
                            ),
                            p,
                        ))
                        .child(summary),
                )
                .when_some(author.filter(|a| !a.email.is_empty()), |d, a| {
                    d.child(copy(
                        self,
                        "revision-copy-email",
                        "复制邮箱",
                        a.email.clone(),
                        p,
                        cx,
                    ))
                }),
        );
        if let Some(group) = self.report.bucket() {
            let header = row()
                .gap_2()
                .child(
                    btn("stats-overview", p, false).child("返回图表").on_click(
                        self.painted()
                            .click(cx, |s, _, _, cx| s.drill_stats(None, cx)),
                    ),
                )
                .child(badge(
                    p,
                    format!("{}    {} 条", group.label, group.rows.len()),
                ))
                .child(cut().text_color(rgb(p.dim)).child("点击提交定位到历史图"));
            let list = uniform_list(
                "stats-commits",
                group.rows.len(),
                cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                    let Some(b) = s.revisions.as_ref() else {
                        return Vec::new();
                    };
                    let Some(bucket) = b.report.bucket() else {
                        return Vec::new();
                    };
                    range
                        .filter_map(|i| {
                            let record = *bucket.rows.get(i)?;
                            let item = b.stats.records.get(record)?;
                            let author = b.stats.authors.get(item.author)?;
                            let oid = item.oid.clone();
                            let tab = b.tab;
                            Some(
                                btn(("stats-commit", i), p, false)
                                    .id(("stats-record", record))
                                    .w_full()
                                    .h(px(38.))
                                    .gap_2()
                                    .child(
                                        div()
                                            .font_family("Consolas")
                                            .text_color(rgb(p.accent))
                                            .child(short(&oid).to_owned()),
                                    )
                                    .child(cut().flex_1().child(item.subject.clone()))
                                    .child(
                                        cut()
                                            .max_w(px(112.))
                                            .text_color(rgb(p.dim))
                                            .child(author.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .child(utc_day(Some(item.timestamp))),
                                    )
                                    .tooltip(tip(format!("{}\n{}", oid, item.subject), p))
                                    .on_click(b.painted().click(cx, move |s, _, w, cx| {
                                        let Some(b) = s
                                            .revisions
                                            .as_ref()
                                            .filter(|b| b.tab == tab && !b.loading)
                                        else {
                                            return;
                                        };
                                        if b.report
                                            .bucket()
                                            .and_then(|g| g.rows.get(i))
                                            .and_then(|&k| b.stats.records.get(k))
                                            .is_some_and(|c| c.oid == oid)
                                        {
                                            s.close_revision(w, cx);
                                            s.jump(&oid, w, cx);
                                        }
                                    })),
                            )
                        })
                        .collect()
                }),
            );
            return result.child(header).child(scroll_list(
                "rail-stats",
                list,
                &self.content,
                p,
                cx,
            ));
        }
        if chart.bars.is_empty() {
            return result.child(hint("当前范围内没有提交，试试其他时间或路径。", p));
        }
        let max = chart
            .bars
            .iter()
            .map(|b| b.rows.len())
            .max()
            .unwrap_or(1)
            .max(1);
        let title = match period {
            Period::Months => "最近 12 个活跃月",
            Period::Weeks => "最近 12 个活跃周 · 周一起算",
            Period::ThisMonth => "本月活跃日期",
            Period::ThisWeek => "本周活跃日期 · 周一起算",
        };
        let bars = col()
            .id("revision-months")
            .flex_1()
            .min_h_0()
            .gap_1()
            .overflow_y_scroll()
            .children(chart.bars.iter().enumerate().map(|(i, group)| {
                let fraction = group.rows.len() as f32 / max as f32;
                btn(("stats-bar", i), p, false)
                    .w_full()
                    .h(px(28.))
                    .flex_shrink_0()
                    .gap_2()
                    .child(
                        div()
                            .w(px(85.))
                            .font_family("Consolas")
                            .child(group.label.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .h(px(10.))
                            .bg(rgb(p.line))
                            .rounded_sm()
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(fraction))
                                    .min_w(px(2.))
                                    .bg(rgb(p.accent))
                                    .rounded_sm(),
                            ),
                    )
                    .child(
                        div()
                            .w(px(56.))
                            .text_right()
                            .child(group.rows.len().to_string()),
                    )
                    .on_click(
                        self.painted()
                            .click(cx, move |s, _, _, cx| s.drill_stats(Some(i), cx)),
                    )
            }));
        result
            .child(
                row()
                    .gap_2()
                    .child(title)
                    .child(cut().text_color(rgb(p.dim)).child("点击柱形查看提交")),
            )
            .child(bars)
    }
}
