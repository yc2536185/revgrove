use super::*;

impl Dialog {
    fn choice(&self, pos: usize, p: Colors, cx: &Context<Shell>) -> Option<Stateful<Div>> {
        let i = *self.visible.get(pos)?;
        let item = self.items.get(i)?;
        let owner = self.field.clone();
        let same = self.target.as_ref() == Some(&item.oid);
        let disabled = self.pending || item.occupied || same;
        let selected = self.selected.contains(&i);
        let label = if item.occupied {
            "工作树占用"
        } else if same {
            "已指向目标"
        } else if selected {
            "已选择"
        } else {
            "选择"
        };
        let key = if disabled {
            "ref-choice-disabled"
        } else if selected {
            "ref-chosen"
        } else {
            "ref-choice"
        };
        Some(
            btn((key, pos), p, selected)
                .h(px(40.))
                .w_full()
                .gap_2()
                .child(badge(p, label))
                .child(cut().flex_1().child(item.name.clone()))
                .child(
                    div()
                        .font_family("Consolas")
                        .text_size(px(12.))
                        .child(item.oid.clone()),
                )
                .tooltip(tip(format!("{}\n{}", item.name, item.oid), p))
                .when(disabled, |b| b.opacity(0.55))
                .when(!disabled, |b| {
                    b.on_click(cx.listener(move |s, _, _, cx| {
                        if let Some(d) = s.review_mut().filter(|d| {
                            d.field == owner
                                && !d.pending
                                && d.plan.is_none()
                                && d.visible.get(pos) == Some(&i)
                        }) {
                            if !d.selected.remove(&i) {
                                if d.target.is_some() {
                                    d.selected.clear();
                                }
                                d.selected.insert(i);
                            }
                            d.error.clear();
                            cx.notify();
                        }
                    }))
                }),
        )
    }

    fn card(&self, i: usize, p: Colors, cx: &Context<Shell>) -> Option<Stateful<Div>> {
        let plan = self.plan.as_ref()?;
        let record = plan.records().get(i)?;
        let checked = self.checked.contains(&i);
        let disabled = self.pending || self.done;
        let state = if self.done {
            "已完成"
        } else if checked {
            "已核对"
        } else {
            "点击核对"
        };
        let key = if self.done {
            "ref-done-item"
        } else if checked {
            "ref-checked"
        } else {
            "ref-ack"
        };
        let current = plan.destination();
        let (before, after) = match (current, plan.restoring()) {
            (Some(new), true) => (new, record.object.as_str()),
            (Some(new), false) => (record.object.as_str(), new),
            (None, true) => ("不存在", record.object.as_str()),
            (None, false) => (record.object.as_str(), "删除本地标签"),
        };
        let mut description = col()
            .flex_1()
            .min_w_0()
            .gap_1()
            .child(
                row()
                    .gap_2()
                    .child(badge(p, state))
                    .child(cut().flex_1().child(record.name.clone()))
                    .child(badge(
                        p,
                        if current.is_some() {
                            "本地分支"
                        } else if record.kind == "tag" {
                            "附注标签"
                        } else {
                            "轻量标签"
                        },
                    )),
            )
            .child(
                cut()
                    .font_family("Consolas")
                    .text_size(px(12.))
                    .child(format!("原值  {before}")),
            )
            .child(
                cut()
                    .font_family("Consolas")
                    .text_size(px(12.))
                    .child(format!("新值  {after}")),
            );
        if let Some(peeled) = &record.peeled {
            description = description.child(
                cut()
                    .font_family("Consolas")
                    .text_size(px(12.))
                    .child(format!("指向  {peeled}")),
            );
        }
        let recovery = record.recovery.clone();
        let snapshot = plan.id();
        Some(
            btn((key, i), p, checked)
                .h(px(138.))
                .w_full()
                .px_3()
                .gap_2()
                .child(
                    description.child(
                        cut()
                            .text_color(rgb(p.dim))
                            .text_size(px(12.))
                            .child(format!("恢复引用  {recovery}")),
                    ),
                )
                .tooltip(tip(
                    format!(
                        "{}\n原值  {before}\n新值  {after}\n恢复引用  {recovery}",
                        record.name
                    ),
                    p,
                ))
                .when(!disabled, |b| {
                    b.on_click(cx.listener(move |s, _, _, cx| {
                        if let Some(d) = s.review_mut().filter(|d| {
                            !d.pending
                                && !d.done
                                && d.plan.as_ref().is_some_and(|p| p.id() == snapshot)
                        }) {
                            if !d.checked.remove(&i) {
                                d.checked.insert(i);
                            }
                            cx.notify();
                        }
                    }))
                }),
        )
    }

    pub(crate) fn view(&self, p: Colors, cx: &Context<Shell>) -> AnyElement {
        let moving = self.target.is_some();
        let undo = self.plan.as_ref().is_some_and(|p| p.restoring());
        let title = if undo {
            "恢复本地引用"
        } else if moving {
            "移动未检出的本地分支"
        } else {
            "批量删除本地标签"
        };
        let mut header = bar(p)
            .h(px(46.))
            .gap_2()
            .child(title)
            .child(badge(p, "仅本地"));
        if self.done {
            header = header.child(badge(p, "已完成"));
        }
        let mut body = col().flex_1().min_h_0().p_3().gap_2();
        let mut footer = bar(p).h(px(52.)).gap_2();
        let count;
        if let Some(plan) = &self.plan {
            count = plan.records().len();
            let hint = if self.done {
                "已完成。恢复引用会保留在本地。".to_owned()
            } else if let Some((left, right)) = plan.counts() {
                let (lost, gained) = if undo { (right, left) } else { (left, right) };
                format!(
                    "此分支将不再包含 {lost} 个原有提交，新增 {gained} 个可达提交。保留原提交的恢复引用。"
                )
            } else if undo {
                "恢复原始标签对象。若有同名标签或恢复引用变化，将拒绝整批恢复。".into()
            } else {
                "保留标签对象及其附注或签名。任何一项发生变化都会阻止整批删除。".into()
            };
            body = body.child(
                div()
                    .text_color(rgb(if self.done { p.green } else { p.text }))
                    .child(hint),
            );
            footer = footer.child(badge(
                p,
                if self.done {
                    format!("{count} 项")
                } else {
                    format!("已核对 {} / {count}", self.checked.len())
                },
            ));
            if !self.done && !self.pending && !undo {
                footer = footer.child(btn("ref-review-edit", p, false).child("重新选择").on_click(
                    cx.listener(|s, _, _, cx| {
                        if let Some(d) = s.review_mut().filter(|d| !d.pending && !d.done) {
                            d.plan = None;
                            d.checked.clear();
                            d.list = UniformListScrollHandle::new();
                            d.error.clear();
                            cx.notify();
                        }
                    }),
                ));
            }
        } else {
            count = self.visible.len();
            if let Some(id) = &self.target {
                body = body
                    .child(
                        cut()
                            .text_color(rgb(p.accent))
                            .font_family("Consolas")
                            .child(format!("目标提交  {id}")),
                    )
                    .child("不切换工作树。当前分支和其他工作树使用的分支不可选。");
            } else {
                body = body
                    .child("选择要删除的本地标签。预览后需逐项核对真实对象，不会删除远程标签。");
            }
            let id: ElementId = "ref-review-search".into();
            body = body.child(
                row()
                    .gap_2()
                    .child(
                        probe::instrument(div().id(id.clone()), &id)
                            .min_w_0()
                            .flex_1()
                            .child(input_field(&self.field, p)),
                    )
                    .when(!moving, |r| {
                        r.child(
                            btn("ref-review-clear", p, false)
                                .child("清空选择")
                                .on_click(cx.listener(|s, _, _, cx| {
                                    if let Some(d) = s.review_mut().filter(|d| !d.pending) {
                                        d.selected.clear();
                                        cx.notify();
                                    }
                                })),
                        )
                    }),
            );
            footer = footer.child(badge(
                p,
                format!("已选 {} 项 · 当前显示 {count} 项", self.selected.len()),
            ));
        }
        if count == 0 {
            body = body.child(
                div()
                    .flex_1()
                    .p_3()
                    .text_color(rgb(p.dim))
                    .child("没有匹配的本地引用"),
            );
        } else {
            let cards = self.plan.is_some();
            let list = uniform_list(
                if cards {
                    "ref-approval-list"
                } else {
                    "ref-choice-list"
                },
                count,
                cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                    let Some(d) = s
                        .relations
                        .as_ref()
                        .and_then(|r| r.review.as_deref())
                        .filter(|d| d.plan.is_some() == cards)
                    else {
                        return Vec::new();
                    };
                    range
                        .filter_map(|i| {
                            if cards {
                                d.card(i, p, cx)
                            } else {
                                d.choice(i, p, cx)
                            }
                        })
                        .collect()
                }),
            );
            body = body.child(scroll_list("rail-ref-review", list, &self.list, p, cx));
        }
        if !self.error.is_empty() {
            body = body.child(
                cut()
                    .id("ref-review-message")
                    .text_color(rgb(p.red))
                    .child(self.error.clone())
                    .tooltip(tip(self.error.clone(), p)),
            );
        }
        let writing = self.pending && self.plan.is_some() && !self.done;
        footer = footer.child(div().flex_1()).when(!writing, |d| {
            d.child(
                btn("ref-review-close", p, false)
                    .child(if self.done { "关闭" } else { "取消" })
                    .on_click(cx.listener(|s, _, w, cx| {
                        if !s.actions.busy {
                            s.close_relations(w, cx)
                        }
                    })),
            )
        });
        if self.pending {
            footer = footer.child(if writing {
                "正在执行本地引用事务，请等待完成…"
            } else {
                "正在核实引用和工作树…"
            });
        } else if !(self.done && undo) {
            let (id, label, active) = if self.done {
                ("ref-review-undo", "预览恢复", true)
            } else if self.plan.is_none() {
                ("ref-review-preview", "预览", !self.selected.is_empty())
            } else {
                (
                    "ref-review-apply",
                    if undo {
                        "确认恢复"
                    } else if moving {
                        "确认移动分支"
                    } else {
                        "确认删除本地标签"
                    },
                    self.approved(),
                )
            };
            let owner = self.field.clone();
            let shown = self.plan.as_ref().map(Review::id);
            let name = if active { id } else { "ref-review-disabled" };
            footer = footer.child(
                primary(name, p)
                    .id(ReviewId::button(name, shown))
                    .child(label)
                    .when(!active, |b| b.opacity(0.45))
                    .when(active, |b| {
                        b.on_click(cx.listener(move |s, _, w, cx| {
                            if s.relations
                                .as_ref()
                                .and_then(|p| p.review.as_deref())
                                .is_some_and(|d| d.field == owner)
                            {
                                s.submit_ref_review(shown, w, cx)
                            }
                        }))
                    }),
            );
        }
        overlay(
            col()
                .w(relative(0.91))
                .h(relative(0.86))
                .max_w(px(920.))
                .max_h(px(700.))
                .rounded_lg()
                .bg(rgb(p.bg))
                .shadow_lg()
                .overflow_hidden()
                .border_1()
                .border_color(rgb(p.line))
                .child(header)
                .child(body)
                .child(footer),
        )
    }
}
