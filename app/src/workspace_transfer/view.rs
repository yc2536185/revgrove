use super::*;

impl Shell {
    fn select_transfer_space(&mut self, ticket: u64, index: usize, cx: &mut Context<Self>) {
        let Some(d) =
            self.dashboard.transfer.as_mut().filter(|d| {
                d.request.generation == ticket && !d.pending && index < d.choices.len()
            })
        else {
            return;
        };
        self.next += 1;
        d.request.generation = self.next;
        d.selected = index;
        d.review = None;
        d.error.clear();
        d.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn cancel_tab_transfer(&mut self, ticket: u64, w: &mut Window, cx: &mut Context<Self>) {
        if self
            .dashboard
            .transfer
            .as_ref()
            .is_some_and(|d| d.request.generation == ticket)
        {
            self.dashboard.transfer = None;
            self.focus.focus(w, cx);
            trace(self.startup, "tab-transfer-cancelled");
            cx.notify();
        }
    }

    pub(crate) fn transfer_keys(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(d) = self.dashboard.transfer.as_ref() else {
            return false;
        };
        let ticket = d.request.generation;
        let selected = d.selected;
        let last = d.choices.len().saturating_sub(1);
        let confirm = d.review.is_some();
        let key = &event.keystroke;
        match key.key.as_str() {
            "escape" if !event.is_held => self.cancel_tab_transfer(ticket, w, cx),
            _ if d.pending || key.modifiers.modified() => {}
            "enter" if !event.is_held => self.check_transfer(ticket, confirm, w, cx),
            "backspace" if confirm => self.select_transfer_space(ticket, selected, cx),
            _ if !confirm => {
                let next = match key.key.as_str() {
                    "up" => selected.saturating_sub(1),
                    "down" => (selected + 1).min(last),
                    "pageup" => selected.saturating_sub(6),
                    "pagedown" => (selected + 6).min(last),
                    "home" => 0,
                    "end" => last,
                    _ => return true,
                };
                self.select_transfer_space(ticket, next, cx);
            }
            _ => {}
        }
        true
    }

    fn transfer_choices(&self, d: &Dialog, p: Colors, cx: &Context<Self>) -> Div {
        let ticket = d.request.generation;
        let list = uniform_list(
            "transfer-list",
            d.choices.len(),
            cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                let Some(d) = s
                    .dashboard
                    .transfer
                    .as_ref()
                    .filter(|d| d.request.generation == ticket)
                else {
                    return vec![];
                };
                range
                    .filter_map(|row| {
                        let (index, name) = d.choices.get(row)?;
                        let space = s.settings.library.spaces.get(*index)?;
                        Some(
                            btn(("transfer-space", *index), p, d.selected == row)
                                .w_full()
                                .h(px(38.))
                                .gap_2()
                                .child(super::super::view::workspace_icon(*index, space.color))
                                .child(cut().flex_1().child(name.clone()))
                                .child(badge(p, format!("{} 个标签", space.tabs.len())))
                                .when(space.start_empty, |b| b.child(badge(p, "启动仅显示目录")))
                                .when(d.selected == row, |b| {
                                    // The row bounds don't change with the selection. Expose
                                    // only the painted workspace ordinal to the layout probe.
                                    probe::instrument(
                                        b.child(glyph(Glyph::Check)),
                                        &("transfer-selected", *index).into(),
                                    )
                                })
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    s.select_transfer_space(ticket, row, cx)
                                })),
                        )
                    })
                    .collect()
            }),
        );
        col()
            .flex_1()
            .gap_2()
            .child(div().text_color(rgb(p.dim)).child("选择目标工作空间"))
            .child(scroll_list("transfer-rail", list, &d.scroll, p, cx))
    }

    pub(crate) fn transfer_view(&self, p: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        let d = self.dashboard.transfer.as_ref()?;
        let ticket = d.request.generation;
        let confirming = d.review.is_some();
        let mut content = col()
            .flex_1()
            .p_4()
            .gap_3()
            .child(
                row()
                    .gap_2()
                    .child(badge(p, d.from.name.clone()))
                    .child(
                        cut()
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(d.from.item.title()),
                    )
                    .child(badge(
                        p,
                        if d.from.active() {
                            "当前标签"
                        } else {
                            "后台标签"
                        },
                    )),
            )
            .child(
                cut()
                    .id("transfer-root")
                    .flex_shrink_0()
                    .text_color(rgb(p.dim))
                    .child(d.from.path().display().to_string())
                    .tooltip(tip(d.from.path().display().to_string(), p)),
            );
        if let Some(review) = &d.review {
            content = content.child(review.summary(p));
        } else {
            content = content.child(self.transfer_choices(d, p, cx));
        }
        if !d.error.is_empty() {
            content = content.child(
                probe::instrument(div().id("transfer-error"), &"transfer-error".into())
                    .max_h(px(90.))
                    .overflow_y_scroll()
                    .flex_shrink_0()
                    .text_color(rgb(p.red))
                    .child(d.error.clone()),
            );
        }
        let mut footer = bar(p)
            .h(px(52.))
            .gap_2()
            .px_4()
            .child(cut().flex_1().text_color(rgb(p.dim)).child(if d.pending {
                "正在核对工作树与操作状态…"
            } else if confirming {
                "Enter 确认 · Backspace 返回"
            } else {
                "↑ ↓ 选择 · Enter 核对"
            }))
            .child(
                btn("transfer-cancel", p, false)
                    .child("取消  Esc")
                    .on_click(cx.listener(move |s, _, w, cx| s.cancel_tab_transfer(ticket, w, cx))),
            );
        if !d.pending {
            let (id, label) = if confirming {
                ("transfer-confirm", "确认移动")
            } else {
                ("transfer-preview", "核对目标")
            };
            footer = footer.child(primary(id, p).child(label).on_click(cx.listener(
                move |s, e: &ClickEvent, w, cx| {
                    if e.click_count() == 1 {
                        s.check_transfer(ticket, confirming, w, cx)
                    }
                },
            )));
            // The previous preview position must not become a confirmation
            // on the second press of a double click.
            if confirming {
                let selected = d.selected;
                footer = footer.child(btn("transfer-back", p, false).child("返回选择").on_click(
                    cx.listener(move |s, _, _, cx| s.select_transfer_space(ticket, selected, cx)),
                ));
            }
        }
        Some(overlay(
            col()
                .id(("transfer-stage", ticket as usize))
                .w(px(642.))
                .max_w(relative(0.94))
                .h(relative(0.87))
                .max_h(px(516.))
                .rounded_lg()
                .border_1()
                .border_color(rgb(p.line))
                .bg(rgb(p.bg))
                .shadow_lg()
                .overflow_hidden()
                .child(
                    bar(p)
                        .h(px(44.))
                        .px_4()
                        .gap_2()
                        .child(glyph(Glyph::Layers))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("将标签移到工作空间"),
                        ),
                )
                .child(content)
                .child(footer),
        ))
    }
}

impl Review {
    fn summary(&self, p: Colors) -> Stateful<Div> {
        let plan = &self.placement;
        let target = plan.existing.as_ref().unwrap_or(&plan.from.item);
        let branch = self.repo.branch.as_deref().unwrap_or(if self.repo.bare {
            "裸仓库"
        } else {
            "分离 HEAD"
        });
        let mut body = col().id("transfer-summary").flex_1().gap_2().overflow_y_scroll()
            .child(div().flex_shrink_0().text_color(rgb(p.accent)).font_weight(FontWeight::SEMIBOLD)
                .child(format!("移入「{}」的第 {} 个标签位置", plan.name, plan.count + 1)))
            .child(div().flex_shrink_0().child(self.repo.root.display().to_string()))
            .child(div().flex_shrink_0().child(format!("{}  ·  {}", branch, self.repo.head.as_deref().unwrap_or("尚无提交"))))
            .child(div().flex_shrink_0().child(format!(
                "目标名称  {}    ·    分组  {}    ·    {}", target.title(),
                if target.group.is_empty() { "未分组" } else { &target.group },
                if target.pinned { "已收藏" } else { "未收藏" }
            )))
            .child(div().flex_shrink_0().child("仅移出来源标签，保留来源目录项。已有目标标签顺序和选择不变。工作树目录与 Git 内容保持原样。"));
        for (show, key, text) in [
            (
                plan.existing.is_some(),
                "transfer-existing",
                "沿用目标空间已有的名称、分组与收藏。",
            ),
            (
                plan.same_title,
                "transfer-same-name",
                "目标空间还有同名仓库，请核对完整路径。",
            ),
            (
                plan.from.draft.as_ref().is_some_and(|(_, v)| !v.is_empty()),
                "transfer-draft",
                "提交草稿由本窗口暂存。再次打开原工作树并核对身份后可继续编辑，不随会话保存。",
            ),
            (
                plan.start_empty,
                "transfer-start-empty",
                "目标空间下次启动只显示仓库目录，届时请手动打开。",
            ),
        ] {
            if show {
                body = body.child(
                    probe::instrument(div().id(key), &key.into())
                        .flex_shrink_0()
                        .text_color(rgb(p.accent))
                        .child(text),
                );
            }
        }
        body
    }
}
