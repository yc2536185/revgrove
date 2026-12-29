use super::*;
use crate::probe::instrument;

impl Revision {
    fn click(
        self,
        cx: &Context<Shell>,
        action: impl Fn(&mut Shell, &mut Window, &mut Context<Shell>) + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |s, _, w, cx| {
            if let Some(d) = &s.interactive
                && d.revision == self
                && s.tabs.get(s.active).is_some_and(|t| t.id == d.tab)
                && !d.writing
                && !d.composing(cx)
            {
                action(s, w, cx);
            }
        })
    }
}

fn choice_ink(op: Choice, p: Colors) -> u32 {
    match op {
        Choice::Pick => p.dim,
        Choice::Reword => p.accent,
        Choice::Squash | Choice::Fixup => p.green,
        Choice::Drop => p.red,
    }
}

fn subject(message: &str) -> String {
    message
        .lines()
        .find(|s| !s.trim().is_empty())
        .unwrap_or("无提交说明")
        .chars()
        .take(220)
        .collect()
}

fn message_view(id: &'static str, message: &str, p: Colors) -> Stateful<Div> {
    col()
        .id(id)
        .flex_1()
        .overflow_y_scroll()
        .bg(rgb(p.bg))
        .border_1()
        .border_color(rgb(p.line))
        .rounded_md()
        .p_3()
        .child(div().flex_shrink_0().child(message.to_owned()))
}

impl Shell {
    fn draft_row(
        &self,
        d: &Dialog,
        source: &Range,
        index: usize,
        p: Colors,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let item = d.order.rows[index];
        let original = &source.commits()[item.source];
        let active = d.order.selected == index;
        let message = if item.choice == Choice::Reword {
            d.drafts[item.source]
                .as_ref()
                .map(|draft| subject(draft.read(cx).content.as_ref()))
                .unwrap_or_else(|| subject(&original.message))
        } else {
            subject(&original.message)
        };
        btn(("ir-row", index), p, active)
            .when(active, |b| {
                let b = instrument(b, &("ir-selected", index).into());
                instrument(b, &("ir-source", item.source).into())
            })
            .map(|b| {
                instrument(
                    b,
                    &format!("ir-choice-{}-{index}", item.choice.tag()).into(),
                )
            })
            .h(px(53.))
            .w_full()
            .px_2()
            .gap_2()
            .overflow_hidden()
            .child(
                div()
                    .w(px(24.))
                    .text_right()
                    .text_color(rgb(p.dim))
                    .child((index + 1).to_string()),
            )
            .child(
                col()
                    .flex_1()
                    .gap_1()
                    .child(
                        row()
                            .gap_2()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(choice_ink(item.choice, p)))
                                    .child(item.choice.label()),
                            )
                            .child(badge(p, short(&original.id).to_owned()))
                            .when(original.empty, |r| r.child(badge(p, "空提交")))
                            .when(original.signed, |r| r.child(badge(p, "签名")))
                            .child(
                                cut()
                                    .flex_1()
                                    .text_size(px(11.))
                                    .text_color(rgb(p.dim))
                                    .child(original.author.clone()),
                            ),
                    )
                    .child(cut().child(message)),
            )
            .on_click(
                d.revision
                    .click(cx, move |s, w, cx| s.rewrite_select(index, w, cx)),
            )
    }

    fn rewrite_editor(&self, d: &Dialog, source: &Range, p: Colors, cx: &Context<Self>) -> Div {
        let owner = d.revision;
        let index = d.order.selected;
        let row_state = d.order.rows[index];
        let original = &source.commits()[row_state.source];
        let list = uniform_list(
            "ir-list",
            d.order.rows.len(),
            cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                let Some(d) = s.interactive.as_ref().filter(|d| d.revision == owner) else {
                    return Vec::new();
                };
                let Some(source) = &d.source else {
                    return Vec::new();
                };
                range
                    .filter(|&i| i < d.order.rows.len())
                    .map(|i| s.draft_row(d, source, i, p, cx))
                    .collect()
            }),
        );
        let left = col()
            .w(relative(0.41))
            .min_w(px(260.))
            .flex_shrink_0()
            .border_r_1()
            .border_color(rgb(p.line))
            .child(
                bar(p)
                    .gap_1()
                    .child(cut().flex_1().child("重放顺序 · 旧到新"))
                    .when(index > 0, |r| {
                        r.child(
                            btn("ir-up", p, false)
                                .child("上移")
                                .on_click(owner.click(cx, |s, w, cx| s.rewrite_move(-1, w, cx))),
                        )
                    })
                    .when(index + 1 < d.order.rows.len(), |r| {
                        r.child(
                            btn("ir-down", p, false)
                                .child("下移")
                                .on_click(owner.click(cx, |s, w, cx| s.rewrite_move(1, w, cx))),
                        )
                    }),
            )
            .child(scroll_list("ir-rail", list, &d.scroll, p, cx));
        let mut actions = row().flex_wrap().gap_1();
        for (id, op, name) in [
            ("ir-pick", Choice::Pick, "保留"),
            ("ir-reword", Choice::Reword, "改说明"),
            ("ir-squash", Choice::Squash, "合并 Squash"),
            ("ir-fixup", Choice::Fixup, "合入 Fixup"),
            ("ir-drop", Choice::Drop, "删除"),
        ] {
            let allowed = d.order.allows(op);
            actions = actions.child(
                btn(id, p, row_state.choice == op)
                    .border_1()
                    .border_color(rgb(if row_state.choice == op {
                        p.accent
                    } else {
                        p.line
                    }))
                    .text_color(rgb(if !allowed {
                        p.dim
                    } else if op == Choice::Drop {
                        p.red
                    } else {
                        p.text
                    }))
                    .child(name)
                    .tooltip(tip(op.explanation(), p))
                    .when(allowed, |b| {
                        // The base button is also painted when disabled.
                        instrument(b, &format!("ir-enabled-{}-{index}", op.tag()).into())
                            .on_click(owner.click(cx, move |s, w, cx| s.rewrite_choice(op, w, cx)))
                    }),
            );
        }
        let mut details = col()
            .id("ir-details")
            .flex_1()
            .p_4()
            .gap_3()
            .overflow_y_scroll()
            .child(
                cut()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(subject(&original.message)),
            )
            .child(
                cut()
                    .font_family("Consolas")
                    .text_color(rgb(p.dim))
                    .child(original.id.clone()),
            )
            .child(cut().child(format!("{}  <{}>", original.author, original.email)))
            .child(actions)
            .child(
                div()
                    .text_color(rgb(choice_ink(row_state.choice, p)))
                    .child(row_state.choice.explanation()),
            );
        if original.empty {
            details = details.child(
                div()
                    .text_color(rgb(p.accent))
                    .child("该提交没有文件变化。保留或改说明都会保留空提交。"),
            );
        }
        if let Some(editor) = d.editor() {
            let field = instrument(
                row()
                    .id("ir-editor")
                    .flex_shrink_0()
                    .child(input_field(editor, p)),
                &"ir-editor".into(),
            );
            let input = editor.read(cx);
            let marker = if input.is_composing() {
                "ir-editor-composing"
            } else if input.content.is_empty() {
                "ir-editor-empty"
            } else {
                "ir-editor-filled"
            };
            details =
                details
                    .child(
                        row()
                            .gap_2()
                            .child("提交说明")
                            .child(div().flex_1())
                            .child(btn("ir-clear", p, false).child("清空输入").on_click(
                                owner.click(cx, |s, w, cx| s.rewrite_message(false, w, cx)),
                            ))
                            .child(
                                btn("ir-restore-message", p, false)
                                    .child("恢复原文")
                                    .on_click(
                                        owner.click(cx, |s, w, cx| s.rewrite_message(true, w, cx)),
                                    ),
                            ),
                    )
                    .child(instrument(field, &marker.into()));
        } else {
            details =
                details.child(message_view("ir-message", &original.message, p).min_h(px(94.)));
        }
        div().flex().flex_1().min_h_0().child(left).child(details)
    }

    fn rewrite_review(&self, d: &Dialog, plan: &Preview, p: Colors, cx: &Context<Self>) -> Div {
        let owner = d.revision;
        let removed = plan
            .steps()
            .iter()
            .filter(|step| step.edit == Edit::Drop)
            .count();
        let mut modes = bar(p).gap_1();
        for (id, review, name, count) in [
            (
                "ir-results",
                Review::Results,
                "重放结果",
                plan.outputs().len(),
            ),
            ("ir-removed", Review::Removed, "删除的提交", removed),
            (
                "ir-files",
                Review::Paths,
                "工作区路径",
                plan.affected().len(),
            ),
        ] {
            modes = modes.child(
                btn(id, p, d.review == review)
                    .when(d.review == review, |b| {
                        instrument(b, &format!("{id}-active").into())
                    })
                    .child(name)
                    .child(badge(p, count.to_string()))
                    .when(review == Review::Removed && removed > 0, |b| {
                        b.text_color(rgb(p.red))
                    })
                    .on_click(owner.click(cx, move |s, _, cx| {
                        if let Some(d) = &mut s.interactive {
                            d.review = review;
                            d.review_scroll = UniformListScrollHandle::new();
                            d.report(id);
                            cx.notify();
                        }
                    })),
            );
        }
        let mut body = col()
            .flex_1()
            .overflow_hidden()
            .child(
                col()
                    .id("ir-summary")
                    .max_h(px(152.))
                    .overflow_y_scroll()
                    .p_3()
                    .gap_1()
                    .bg(rgb(if removed > 0 { p.del } else { p.top }))
                    .children(
                        plan.summary()
                            .lines()
                            .map(|line| div().flex_shrink_0().child(line.to_owned())),
                    ),
            )
            .child(modes);
        match d.review {
            Review::Results => {
                let list = uniform_list(
                    "ir-output",
                    plan.outputs().len(),
                    cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                        let Some(d) = s
                            .interactive
                            .as_ref()
                            .filter(|d| d.revision == owner && d.review == Review::Results)
                        else {
                            return Vec::new();
                        };
                        let Some(plan) = &d.proposal else {
                            return Vec::new();
                        };
                        range
                            .filter_map(|index| {
                                plan.outputs().get(index).map(|output| {
                                    btn(("ir-result", index), p, d.output == index)
                                        .h(px(43.))
                                        .w_full()
                                        .child(badge(p, short(&output.id).to_owned()))
                                        .when(output.empty, |b| b.child(badge(p, "空提交")))
                                        .child(cut().flex_1().child(subject(&output.message)))
                                        .on_click(owner.click(cx, move |s, _, cx| {
                                            if let Some(d) = &mut s.interactive
                                                && d.review == Review::Results
                                                && d.proposal
                                                    .as_ref()
                                                    .is_some_and(|p| index < p.outputs().len())
                                            {
                                                d.output = index;
                                                cx.notify();
                                            }
                                        }))
                                })
                            })
                            .collect()
                    }),
                );
                let left = col()
                    .w(relative(0.4))
                    .border_r_1()
                    .border_color(rgb(p.line))
                    .child(scroll_list("ir-output-rail", list, &d.review_scroll, p, cx));
                let output = &plan.outputs()[d.output];
                let from = output
                    .originals
                    .iter()
                    .map(|id| short(id))
                    .collect::<Vec<_>>()
                    .join(" + ");
                let right = col()
                    .flex_1()
                    .gap_2()
                    .p_3()
                    .child(cut().child(output.author.clone()))
                    .child(
                        cut()
                            .text_size(px(12.))
                            .font_family("Consolas")
                            .child(output.id.clone()),
                    )
                    .child(
                        cut()
                            .text_color(rgb(p.dim))
                            .child(format!("来源  {from}"))
                            .id("ir-source-tooltip")
                            .tooltip(tip(from, p)),
                    )
                    .child(message_view("ir-result-message", &output.message, p));
                body = body.child(div().flex().flex_1().min_h_0().child(left).child(right));
            }
            Review::Removed => {
                let mut rows = col()
                    .id("ir-removed-list")
                    .flex_1()
                    .overflow_y_scroll()
                    .p_3()
                    .gap_2();
                if removed == 0 {
                    rows = rows.child("没有删除提交。");
                }
                if let Some(source) = &d.source {
                    for step in plan.steps().iter().filter(|step| step.edit == Edit::Drop) {
                        if let Some(original) =
                            source.commits().iter().find(|item| item.id == step.id)
                        {
                            rows = rows.child(
                                row()
                                    .flex_shrink_0()
                                    .gap_2()
                                    .child(div().text_color(rgb(p.red)).child("删除"))
                                    .child(div().font_family("Consolas").child(step.id.clone()))
                                    .child(cut().flex_1().child(subject(&original.message))),
                            );
                        }
                    }
                }
                body = body.child(rows);
            }
            Review::Paths => {
                if plan.affected().is_empty() {
                    body = body.child(
                        div()
                            .p_3()
                            .child("最终文件树没有变化。提交 ID 或说明仍可能改变。"),
                    );
                } else {
                    let list = uniform_list(
                        "ir-paths",
                        plan.affected().len(),
                        cx.processor(move |s, range: std::ops::Range<usize>, _, _| {
                            let Some(plan) = s
                                .interactive
                                .as_ref()
                                .filter(|d| d.revision == owner && d.review == Review::Paths)
                                .and_then(|d| d.proposal.as_ref())
                            else {
                                return Vec::new();
                            };
                            range
                                .filter_map(|i| {
                                    plan.affected().get(i).map(|path| {
                                        let name = path.display().to_string();
                                        cut()
                                            .id(("ir-path", i))
                                            .h(px(26.))
                                            .px_3()
                                            .child(name.clone())
                                            .tooltip(tip(name, p))
                                    })
                                })
                                .collect()
                        }),
                    );
                    body = body.child(scroll_list("ir-paths-rail", list, &d.review_scroll, p, cx));
                }
            }
        }
        body
    }

    pub fn interactive_rebase_view(&self, p: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        let d = self.interactive.as_ref()?;
        if self.tabs.get(self.active)?.id != d.tab {
            return None;
        }
        let owner = d.revision;
        let title = if d.proposal.is_some() {
            "核对交互式变基"
        } else {
            "交互式变基"
        };
        // Keep GPUI's press state scoped to the same revision as its listener.
        let id: ElementId = ("ir-frame", owner.0).into();
        let mut panel = instrument(col().id(id.clone()), &id)
            .w(relative(0.94))
            .h(relative(0.9))
            .max_w(px(1140.))
            .max_h(px(780.))
            .rounded_lg()
            .bg(rgb(p.bg))
            .border_1()
            .border_color(rgb(p.line))
            .shadow_lg()
            .overflow_hidden()
            .child(
                bar(p)
                    .h(px(48.))
                    .gap_2()
                    .child(glyph(Glyph::Layers).text_color(rgb(p.accent)))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(badge(p, d.repo.branch.clone().unwrap_or_default()))
                    .child(
                        cut()
                            .flex_1()
                            .text_color(rgb(p.dim))
                            .child(format!("基点 {} · 整理其后的直线提交", short(&d.base))),
                    )
                    .child(badge(p, "本地隔离预演")),
            );
        let mut controls = bar(p).h(px(49.)).gap_2();
        if d.writing {
            controls = controls.child("正在再次核对快照、建立恢复分支并应用已确认结果…");
        } else {
            controls = controls.child(
                btn("ir-close", p, false)
                    .child("退出")
                    .on_click(owner.click(cx, Self::close_interactive_rebase)),
            );
        }
        if d.loading {
            panel = panel.child(
                div()
                    .p_5()
                    .flex_1()
                    .child("正在读取或隔离预演。此时不会改写源仓库。"),
            );
            if d.source.is_some() {
                controls = controls.child(div().flex_1()).child(
                    btn("ir-cancel", p, true)
                        .child("取消预演")
                        .on_click(owner.click(cx, Self::rewrite_back)),
                );
            }
        } else if let Some(plan) = &d.proposal {
            panel = panel.child(self.rewrite_review(d, plan, p, cx));
            if !d.writing {
                let id: ElementId = "ir-approval".into();
                let field = instrument(
                    row()
                        .id(id.clone())
                        .flex_1()
                        .min_w(px(130.))
                        .child(input_field(&d.approval, p)),
                    &id,
                );
                let input = d.approval.read(cx);
                let marker = if input.is_composing() {
                    "ir-approval-composing"
                } else if input.content.is_empty() {
                    "ir-approval-empty"
                } else if d.approved(cx) {
                    "ir-approval-matched"
                } else if plan.target().get(..10) == Some(input.content.as_ref()) {
                    "ir-approval-target-only"
                } else {
                    "ir-approval-unmatched"
                };
                controls = controls
                    .child(
                        btn("ir-back", p, true)
                            .child("返回调整")
                            .on_click(owner.click(cx, Self::rewrite_back)),
                    )
                    .child(div().flex_1())
                    .child("输入")
                    .child(
                        div()
                            .text_color(rgb(p.red))
                            .font_family("Consolas")
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(plan.confirmation().to_owned()),
                    )
                    .child(instrument(field, &marker.into()))
                    .when(d.approved(cx), |r| {
                        r.child(
                            primary("ir-confirm", p)
                                .bg(rgb(0xc43e4d))
                                .child("确认改写")
                                .on_click(owner.click(cx, |s, _, cx| s.confirm_rewrite(cx))),
                        )
                    });
            }
        } else if let Some(source) = &d.source {
            panel = panel.child(self.rewrite_editor(d, source, p, cx));
            controls = controls
                .when(!d.undo.is_empty(), |r| {
                    r.child(
                        btn("ir-undo", p, false)
                            .child("撤销调整")
                            .on_click(owner.click(cx, Self::rewrite_undo)),
                    )
                })
                .child(
                    cut()
                        .flex_1()
                        .text_color(rgb(p.dim))
                        .child("Alt+↑ ↓ 调整顺序 · Ctrl+Enter 预演"),
                );
            if source.commits().iter().any(|row| row.signed) {
                controls = controls.child(
                    div()
                        .text_color(rgb(p.red))
                        .child("范围包含签名提交，请重新选择基点。"),
                );
            } else {
                controls = controls.child(
                    primary("ir-preview", p)
                        .child("隔离预演")
                        .on_click(owner.click(cx, Self::rewrite_preview)),
                );
            }
        } else {
            panel = panel.child(
                div()
                    .flex_1()
                    .p_5()
                    .text_color(rgb(p.dim))
                    .child("无法加载这段历史。请核实基点和当前分支。"),
            );
        }
        if !d.error.is_empty() {
            panel = panel.child(
                col()
                    .id("ir-error")
                    .max_h(px(115.))
                    .overflow_y_scroll()
                    .p_3()
                    .bg(rgb(p.del))
                    .text_color(rgb(p.red))
                    .child(d.error.clone()),
            );
        }
        Some(overlay(panel.child(controls)))
    }
}
