use super::*;

impl Range {
    fn label(self) -> &'static str {
        match self {
            Self::Current => "仅当前工作空间",
            Self::All => "所有有此目录的空间",
        }
    }
}

impl Shell {
    pub(in crate::dashboard) fn relink_scope(
        &self,
        prompt: &Prompt,
        p: Colors,
        cx: &Context<Self>,
    ) -> Div {
        let ticket = prompt.request.generation;
        let current = prompt.relink.range;
        let mut line = row().gap_2().flex_wrap().child("更新范围");
        for (choice, id, marked) in [
            (Range::Current, "relink-current", "relink-current-selected"),
            (Range::All, "relink-all", "relink-all-selected"),
        ] {
            if choice == Range::All && !self.relink_all_available() {
                continue;
            }
            let selected = current == choice;
            line = line.child(
                btn(id, p, selected)
                    .when(selected, |b| {
                        probe::instrument(b.child(glyph(Glyph::Check)), &marked.into())
                    })
                    .child(choice.label())
                    .on_click(cx.listener(move |s, _, w, cx| s.edit_relink(ticket, choice, w, cx))),
            );
        }
        col()
            .gap_1()
            .flex_shrink_0()
            .child(line)
            .child(div().text_color(rgb(p.dim)).child(
            if current == Range::All {
                "按原根目录匹配。请先关闭涉及的标签并处理草稿。任一空间有冲突，全部保持原样。"
            } else if self.transient {
                "独立或只读窗口只在本窗口中保留更改。"
            } else {
                "不会修改其他空间的目录项。核对后需要再次点击确认。"
            },
        ))
    }

    pub(in crate::dashboard) fn relink_summary(
        &self,
        prompt: &Prompt,
        p: Colors,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        let review = prompt.relink.review.as_ref()?;
        let range = review.plan.range;
        let ticket = prompt.request.generation;
        let target = &review.target;
        let repo = &target.repo;
        let plan = &review.plan;
        let blocked = plan.blocked();
        let mut entries = 0;
        let mut occupied = 0;
        let mut conflicts = 0;
        let mut cleared = 0;
        let mut list = col()
            .id("relink-rows")
            .gap_2()
            .max_h(px(175.))
            .overflow_y_scroll()
            .flex_shrink_0();
        for impact in &plan.rows {
            entries += impact.items.len();
            occupied += impact.tabs;
            conflicts += usize::from(!impact.issues.is_empty());
            cleared += impact.closed.len();
            let id = ("relink-space", impact.index);
            let mut line = probe::instrument(col().id(id), &id.into())
                .gap_1()
                .px_2()
                .py_1()
                .flex_shrink_0()
                .rounded_md()
                .bg(rgb(p.bg))
                .child(
                    row()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(impact.name.clone()),
                        )
                        .when(impact.index == plan.current, |r| r.child(badge(p, "当前")))
                        .child(format!(
                            "标签 {} · 固定 {} · 关闭记录 {}",
                            impact.tabs,
                            impact.fixed,
                            impact.closed.len()
                        ))
                        .when(impact.bound, |r| r.child(badge(p, "检出已绑定"))),
                );
            for (_, item) in &impact.items {
                if item.path != target.old {
                    line = line.child(
                        div()
                            .text_color(rgb(p.dim))
                            .child(item.path.display().to_string()),
                    );
                }
                line = line.child(format!(
                    "{}  ·  {}  ·  {}",
                    item.title(),
                    if item.group.is_empty() {
                        "未分组"
                    } else {
                        &item.group
                    },
                    if item.pinned {
                        "已收藏"
                    } else {
                        "未收藏"
                    }
                ));
            }
            for item in &impact.collisions {
                line = line.child(div().text_color(rgb(p.red)).child(format!(
                    "已有目标条目  {}  ·  {}",
                    item.title(),
                    item.path.display()
                )));
            }
            if !impact.issues.is_empty() {
                let id = ("relink-conflict", impact.index);
                line = line.child(
                    probe::instrument(div().id(id), &id.into())
                        .text_color(rgb(p.red))
                        .child(impact.issues.join("。")),
                );
            }
            list = list.child(line);
        }
        let id = if blocked {
            "relink-blocked"
        } else {
            "relink-ready"
        };
        let status=probe::instrument(div().id(id),&id.into())
            .text_color(rgb(if blocked {p.red} else {p.accent}))
            .child(format!("{}  ·  {} 个空间  ·  {entries} 个条目  ·  占用 {occupied} 个标签  ·  {conflicts} 个空间有冲突",
                range.label(),plan.rows.len()));
        let kind = if repo.bare {
            "裸仓库"
        } else if repo.git_dir != repo.common_dir {
            "关联工作树"
        } else {
            "仓库"
        };
        let source = if target.source_present() {
            "原目录仍存在"
        } else {
            "原目录已失联"
        };
        Some(
            col()
                .id("relink-result")
                .gap_2()
                .flex_shrink_0()
                .child(status)
                .child(
                    div()
                        .text_color(rgb(p.accent))
                        .child(format!("最终路径  {}", repo.root.display())),
                )
                .child(format!(
                    "{kind}身份已核实  ·  {}  ·  {}",
                    repo.branch.as_deref().unwrap_or("分离 HEAD"),
                    repo.head.as_deref().unwrap_or("暂无提交")
                ))
                .child(div().text_color(rgb(p.dim)).child(format!(
                    "{source}。无法确认新旧仓库同源，请核实目标。不会带入原身份或草稿。"
                )))
                .child(list)
                .when(blocked, |d| {
                    d.child(
                        div()
                            .text_color(rgb(p.red))
                            .child("此次不能更改任何空间。请先处理以上冲突。"),
                    )
                })
                .when(!blocked && plan.cold.is_some(), |d| {
                    d.child("尚未加载的旧标签将保留位置并使用新检出身份。")
                })
                .when(!blocked && cleared > 0, |d| {
                    d.child(format!("将清除 {cleared} 条涉及新旧路径的最近关闭记录。"))
                })
                .child(
                    row().child(
                        btn("relink-back", p, false)
                            .child("返回修改路径或范围")
                            .on_click(
                                cx.listener(move |s, _, w, cx| s.edit_relink(ticket, range, w, cx)),
                            ),
                    ),
                ),
        )
    }
}
