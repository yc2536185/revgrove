use super::*;
use revgrove_git::RefKind;

fn caption(item: &RelatedCommit) -> String {
    let date = chrono::DateTime::from_timestamp(item.timestamp, 0)
        .map(|d| {
            d.with_timezone(&chrono::Local)
                .format("%Y-%m-%d")
                .to_string()
        })
        .unwrap_or_default();
    format!("{}   {date}", item.author)
}

fn heading(label: &'static str, n: usize, partial: bool, p: Colors) -> Div {
    bar(p)
        .gap_2()
        .h(px(38.))
        .child(label)
        .child(badge(p, format!("{}{}", n, if partial { "+" } else { "" })))
}

fn empty(text: &'static str, p: Colors) -> Div {
    div()
        .p_3()
        .text_size(px(12.))
        .text_color(rgb(p.dim))
        .child(text)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Position {
    Parent,
    Focus,
    Child,
}

impl Position {
    fn key(self) -> &'static str {
        match self {
            Self::Parent => "parent",
            Self::Focus => "focus",
            Self::Child => "child",
        }
    }

    fn card(
        self,
        item: &RelatedCommit,
        index: usize,
        t: &Tab,
        shown: RelationFrame,
        p: Colors,
        cx: &Context<Shell>,
    ) -> Div {
        let key = self.key();
        let oid = item.id.clone();
        let open = oid.clone();
        let name = short(&oid).to_owned();
        let id = |action: &str| SharedString::from(format!("graph-{key}-{action}-{index}"));
        let focus = self == Self::Focus;
        let tip_text = format!("{}\n{}\n{}", item.subject, caption(item), item.id);
        let summary = row()
            .gap_1()
            .w_full()
            .when(self == Self::Parent, |r| {
                r.child(badge(p, format!("P{}", index + 1)))
            })
            .child(
                div()
                    .font_family("Consolas")
                    .text_color(rgb(p.accent))
                    .child(name),
            )
            .child(cut().flex_1().child(item.subject.clone()));
        let uid: ElementId = id("open").into();
        let title = probe::instrument(div().id(uid.clone()), &uid)
            .w_full()
            .min_w_0()
            .rounded_sm()
            .when(!focus, |d| {
                d.cursor_pointer()
                    .hover(move |s| s.bg(rgb(p.hover)))
                    .on_click(shown.item(cx, move |s, w, cx| s.open_relations(open.clone(), w, cx)))
            })
            .tooltip(tip(tip_text, p))
            .child(summary)
            .child(
                cut()
                    .text_size(px(12.))
                    .text_color(rgb(p.dim))
                    .child(caption(item)),
            );
        let mut actions = row().gap_1().child(
            btn(id("jump"), p, false)
                .h(px(24.))
                .px_1()
                .child("定位")
                .tooltip(tip("在提交图中定位，未加载时从这里开始浏览", p))
                .on_click(shown.item(cx, move |s, w, cx| s.relation_jump(oid.clone(), w, cx))),
        );
        for (slot, label, action) in [(0, "固定 A", "a"), (1, "固定 B", "b")] {
            let chosen = t.panel.pins.0[slot].as_ref() == Some(item);
            let item = item.clone();
            actions = actions.child(
                btn(id(action), p, chosen)
                    .px_1()
                    .h(px(24.))
                    .child(label)
                    .on_click(shown.item(cx, move |s, _, cx| {
                        s.pin_relation(slot, Some(item.clone()), cx);
                    })),
            );
        }
        col()
            .w_full()
            .h(px(90.))
            .flex_shrink_0()
            .overflow_hidden()
            .justify_center()
            .gap_1()
            .px_2()
            .border_b_1()
            .border_color(rgb(p.line))
            .when(focus, |d| d.bg(rgb(p.sel)))
            .child(title)
            .child(actions)
    }

    fn column(
        self,
        panel: &Inspector,
        data: &HistoryRelations,
        shown: RelationFrame,
        p: Colors,
        cx: &Context<Shell>,
    ) -> Div {
        let (label, items, partial, handle, rail, none) = match self {
            Self::Parent => (
                "父提交",
                &data.parents,
                data.parents_truncated,
                &panel.parents,
                "rail-graph-parents",
                "没有父提交",
            ),
            Self::Child => (
                "子提交",
                &data.children,
                data.children_truncated,
                &panel.children,
                "rail-graph-children",
                "当前引用中未找到直接子提交",
            ),
            Self::Focus => unreachable!(),
        };
        let base = col()
            .h_full()
            .flex_1()
            .child(heading(label, items.len(), partial, p));
        if items.is_empty() {
            return base.child(empty(
                if partial {
                    "已到查询上限，结果不完整"
                } else {
                    none
                },
                p,
            ));
        }
        let list = uniform_list(
            self.key(),
            items.len(),
            cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                let Some(data) = s.live_relations(shown) else {
                    return Vec::new();
                };
                let t = &s.tabs[s.active];
                let rows = if self == Self::Parent {
                    &data.parents
                } else {
                    &data.children
                };
                range
                    .filter_map(|i| rows.get(i).map(|item| self.card(item, i, t, shown, p, cx)))
                    .collect()
            }),
        );
        base.child(scroll_list(rail, list, handle, p, cx))
    }
}

fn reference(
    item: &Ref,
    index: usize,
    oid: &str,
    shown: RelationFrame,
    p: Colors,
    cx: &Context<Shell>,
) -> Div {
    let direct = item.id == oid;
    let kind = match item.kind {
        RefKind::Local if item.current => "HEAD",
        RefKind::Local => "本地",
        RefKind::Remote => "远端",
        RefKind::Tag => "标签",
    };
    let mut details = format!("{}\n{}", item.full_name, item.id);
    if let Some(upstream) = &item.upstream {
        details.push_str(&format!("\n上游 {upstream}"));
    }
    details.push_str("\n点击从该引用的提交开始浏览，不切换工作树");
    let id = item.id.clone();
    let name = item.name.clone();
    let text = if direct {
        "指向此提交"
    } else {
        "包含此提交"
    };
    let control: ElementId = ("graph-ref", index).into();
    let mut actions = row().gap_1().child(
        cut()
            .flex_1()
            .text_size(px(11.))
            .text_color(rgb(if direct { p.green } else { p.dim }))
            .child(format!("{}    {}", text, short(&id))),
    );
    for (exclude, key, caption) in [
        (false, "graph-ref-include", "包含"),
        (true, "graph-ref-exclude", "排除"),
    ] {
        let full_name = item.full_name.clone();
        actions = actions.child(
            btn((key, index), p, false)
                .h(px(20.))
                .px_1()
                .text_size(px(11.))
                .child(caption)
                .on_click(shown.item(cx, move |s, w, cx| {
                    s.relations = None;
                    s.filter_history_ref(full_name.clone(), exclude, w, cx);
                })),
        );
    }
    div()
        .w_full()
        .h(px(54.))
        .border_b_1()
        .border_color(rgb(p.line))
        .child(
            probe::instrument(col().id(control.clone()), &control)
                .size_full()
                .px_2()
                .justify_center()
                .cursor_pointer()
                .hover(move |d| d.bg(rgb(p.hover)))
                .tooltip(tip(details, p))
                .child(
                    row()
                        .gap_1()
                        .child(badge(p, kind))
                        .child(cut().flex_1().child(name.clone())),
                )
                .child(actions)
                .on_click(shown.item(cx, move |s, w, cx| {
                    s.relation_branch(id.clone(), name.clone(), w, cx)
                })),
        )
}

impl Inspector {
    fn center(
        &self,
        data: &HistoryRelations,
        t: &Tab,
        shown: RelationFrame,
        p: Colors,
        cx: &Context<Shell>,
    ) -> Div {
        let base = col()
            .h_full()
            .w(relative(0.36))
            .flex_shrink_0()
            .border_l_1()
            .border_r_1()
            .border_color(rgb(p.line))
            .child(
                bar(p)
                    .h(px(38.))
                    .child("当前提交")
                    .child(div().flex_1())
                    .child(badge(p, "浏览中心")),
            )
            .child(Position::Focus.card(&data.commit, 0, t, shown, p, cx))
            .child(heading(
                "分支与标签",
                data.refs.len(),
                data.refs_truncated,
                p,
            ));
        if data.refs.is_empty() {
            return base.child(empty("没有包含此提交的分支或标签", p));
        }
        let list = uniform_list(
            "graph-references",
            data.refs.len(),
            cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                let Some(data) = s.live_relations(shown) else {
                    return Vec::new();
                };
                range
                    .filter_map(|i| {
                        data.refs
                            .get(i)
                            .map(|r| reference(r, i, &data.commit.id, shown, p, cx))
                    })
                    .collect()
            }),
        );
        base.child(scroll_list("rail-graph-refs", list, &self.refs, p, cx))
    }
}

fn endpoint(
    slot: usize,
    pins: &Pins,
    data: &HistoryRelations,
    shown: RelationFrame,
    p: Colors,
    cx: &Context<Shell>,
) -> Div {
    let label = if slot == 0 { "A" } else { "B" };
    let pinned = pins.0[slot].is_some();
    let item = pins.items(data)[slot];
    let state = if pinned {
        "已固定"
    } else if slot == 0 {
        "自动 · 第一父提交"
    } else {
        "自动 · 当前提交"
    };
    let mut tied = row()
        .gap_2()
        .child(badge(p, label))
        .child(cut().text_size(px(12.)).text_color(rgb(p.dim)).child(state))
        .child(div().flex_1());
    if pinned {
        tied = tied.child(
            btn(("graph-unpin", slot), p, false)
                .px_1()
                .h(px(21.))
                .child("取消固定")
                .on_click(shown.item(cx, move |s, _, cx| s.pin_relation(slot, None, cx))),
        );
    }
    let mut base = col()
        .flex_1()
        .h(px(62.))
        .px_2()
        .justify_center()
        .gap_1()
        .rounded_md()
        .bg(rgb(p.bg))
        .border_1()
        .border_color(rgb(if pinned { p.accent } else { p.line }))
        .child(tied);
    if let Some(item) = item {
        let id = item.id.clone();
        let control: ElementId = ("graph-endpoint", slot).into();
        base = base.child(
            probe::instrument(row().id(control.clone()), &control)
                .gap_2()
                .cursor_pointer()
                .tooltip(tip(format!("展开关系  {}\n{}", item.id, item.subject), p))
                .child(
                    div()
                        .font_family("Consolas")
                        .text_color(rgb(p.accent))
                        .child(short(&id).to_owned()),
                )
                .child(cut().flex_1().child(item.subject.clone()))
                .on_click(shown.item(cx, move |s, w, cx| s.open_relations(id.clone(), w, cx))),
        );
    } else {
        base = base.child(
            cut()
                .text_color(rgb(p.dim))
                .child("根提交没有父提交，可手动固定 A"),
        );
    }
    base
}

impl Shell {
    pub fn relation_view(&self, p: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        let panel = self.relations.as_ref()?;
        let tab = self.tabs.get(self.active).filter(|t| t.id == panel.tab)?;
        if let Some(review) = &panel.review {
            return Some(review.view(p, cx));
        }
        if let Some(replay) = &panel.replay {
            return Some(replay.view(p, cx));
        }
        if let Some(dialog) = &panel.bases {
            return Some(dialog.view(p, cx));
        }
        if let Some(dialog) = &panel.candidates {
            return Some(dialog.view(tab, p, cx));
        }
        if let Some(choice) = &panel.neighbours {
            return Some(choice.view(&panel.oid, p, cx));
        }
        let shown = panel.shown(tab)?;
        let stale = panel.graph != Some(shown) || tab.repo.is_none();
        let data = panel.graph_data(tab, shown).filter(|_| !stale);
        let header = bar(p)
            .h(px(48.))
            .gap_2()
            .when(!stale && !panel.previous.is_empty(), |d| {
                d.child(
                    btn("graph-back", p, false)
                        .child("返回")
                        .on_click(shown.click(Control::Back, cx)),
                )
            })
            .child("提交关系")
            .child(badge(p, short(&panel.oid).to_owned()))
            .child(div().flex_1())
            .when(
                data.is_some()
                    && !self.actions.readonly
                    && !self.actions.busy
                    && tab.repo.as_ref().is_some_and(|r| !r.bare),
                |bar| {
                    bar.child(
                        btn("graph-publish", p, false)
                            .child("发布为新分支…")
                            .on_click(shown.click(Control::Publish, cx)),
                    )
                    .child(
                        btn("graph-move-branch", p, false)
                            .child("移动分支…")
                            .tooltip(tip("将未检出的本地分支移动到此提交", p))
                            .on_click(shown.click(Control::Move, cx)),
                    )
                    .child(
                        btn("graph-delete-tags", p, false)
                            .child("批量标签…")
                            .tooltip(tip("逐项审阅本地标签删除与恢复引用", p))
                            .on_click(shown.click(Control::Tags, cx)),
                    )
                },
            )
            .when(data.is_some(), |bar| {
                bar.child(
                    btn("graph-copy-id", p, false)
                        .child("复制 ID")
                        .on_click(shown.click(Control::Copy, cx)),
                )
                .child(
                    btn("graph-tree", p, false)
                        .child("文件树")
                        .on_click(shown.click(Control::Tree, cx)),
                )
            })
            .child(
                btn("graph-refresh", p, false)
                    .child("刷新")
                    .on_click(shown.click(Control::Refresh, cx)),
            )
            .child(
                btn("graph-close", p, false)
                    .child(icon("\u{e711}"))
                    .on_click(shown.click(Control::Close, cx)),
            );
        let mut body = col()
            .id((
                if stale { "graph-stale" } else { "graph-panel" },
                shown.serial,
            ))
            .w(relative(0.94))
            .h(relative(0.84))
            .max_w(px(1150.))
            .max_h(px(720.))
            .rounded_lg()
            .bg(rgb(p.bg))
            .shadow_lg()
            .border_1()
            .border_color(rgb(p.line))
            .overflow_hidden()
            .child(header);
        if let Some(data) = data {
            let pins = &tab.panel.pins;
            let can_compare = pins.pair(data).is_some();
            let partial = data.parents_truncated || data.children_truncated || data.refs_truncated;
            let hint = if partial {
                "带 + 的列只显示部分结果。每列最多 512 项，子提交查询最多检查 250,000 个后代。"
            } else if !can_compare && pins.items(data)[0].is_some() {
                "A 和 B 指向同一提交。请选择不同的比较端点。"
            } else {
                "点击标题展开关系，点击引用浏览该分支或标签。固定端点保留在本标签页。Enter 比较，Esc 关闭。"
            };
            body = body
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_h_0()
                        .child(Position::Parent.column(panel, data, shown, p, cx))
                        .child(panel.center(data, tab, shown, p, cx))
                        .child(Position::Child.column(panel, data, shown, p, cx)),
                )
                .child(
                    bar(p)
                        .h(px(82.))
                        .border_t_1()
                        .border_color(rgb(p.line))
                        .gap_2()
                        .child(endpoint(0, pins, data, shown, p, cx))
                        .child(
                            btn("graph-swap", p, false)
                                .child("交换")
                                .when(can_compare, |d| d.on_click(shown.click(Control::Swap, cx)))
                                .when(!can_compare, |d| d.opacity(0.45)),
                        )
                        .child(endpoint(1, pins, data, shown, p, cx))
                        .child(
                            btn("graph-bases", p, false)
                                .child("共同祖先…")
                                .tooltip(tip("核对 A 和 B 的共同祖先，查看从分叉点到 B 的改动", p))
                                .when(can_compare, |d| d.on_click(shown.click(Control::Bases, cx)))
                                .when(!can_compare, |d| d.opacity(0.45)),
                        )
                        .child(
                            primary("graph-compare", p)
                                .child("比较 A → B")
                                .when(can_compare, |d| {
                                    d.on_click(shown.click(Control::Compare, cx))
                                })
                                .when(!can_compare, |d| d.opacity(0.45)),
                        ),
                )
                .child(
                    bar(p)
                        .h(px(32.))
                        .text_size(px(12.))
                        .text_color(rgb(if partial { p.accent } else { p.dim }))
                        .child(cut().child(hint)),
                );
        } else if stale {
            body = body.child(empty("仓库已重新加载，请刷新提交关系或关闭面板。", p));
        } else if panel.error.is_empty() {
            body = body.child(empty("正在读取父提交、子提交和包含此提交的引用…", p));
        } else {
            body = body.child(
                div()
                    .p_4()
                    .text_color(rgb(p.red))
                    .child(panel.error.clone()),
            );
        }
        Some(
            div()
                .absolute()
                .inset_0()
                .bg(rgba(0x0307109c))
                .flex()
                .items_center()
                .justify_center()
                .occlude()
                .child(body)
                .into_any_element(),
        )
    }
}
