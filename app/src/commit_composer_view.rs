use super::*;

fn field(id: &'static str, p: Colors, input: &Entity<TextInput>) -> Stateful<Div> {
    probe::instrument(div().id(id), &id.into())
        .w_full()
        .min_w_0()
        .child(input_field(input, p))
}
fn muted(text: impl Into<SharedString>, p: Colors) -> Div {
    cut()
        .text_size(p.font(12.))
        .text_color(rgb(p.dim))
        .child(text.into())
}
impl Shell {
    pub(crate) fn commit_dialog_view(&self, p: Colors, cx: &Context<Self>) -> AnyElement {
        #[cfg(windows)]
        if let Some(copy) = &self.actions.copy {
            return copy.view(p, cx);
        }
        if self.actions.assistant.is_some() {
            return self.local_draft_view(p, cx);
        }
        if let Some(d) = &self.actions.composer {
            return self.composer_view(d, p, cx);
        }
        let a = &self.actions;
        let t = &self.tabs[self.active];
        let branch = t
            .repo
            .as_ref()
            .and_then(|r| r.branch.clone())
            .unwrap_or_else(|| "分离 HEAD".to_owned());
        let count = a.staged_names.len();
        let message = a.input.read(cx);
        let title = message.content.lines().next().unwrap_or_default();
        let chars = title.graphemes(true).count();
        let header = row()
            .flex_shrink_0()
            .h(px(48.))
            .px_4()
            .gap_2()
            .bg(rgb(p.panel))
            .child(glyph(Glyph::Check).text_color(rgb(p.accent)))
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("提交暂存的修改"),
            )
            .child(badge(p, branch))
            .child(
                cut()
                    .flex_1()
                    .text_color(rgb(p.dim))
                    .child(t.path.display().to_string()),
            );
        let mut note = row()
            .flex_shrink_0()
            .h(px(34.))
            .gap_1()
            .child(div().font_weight(FontWeight::SEMIBOLD).child("提交说明"))
            .child(div().flex_1())
            .child(
                muted(format!("摘要 {chars} / 72"), p)
                    .when(chars > 72, |d| d.text_color(rgb(p.accent))),
            );
        if !a.busy {
            for (id, label, mode) in [
                ("commit-guide", "规范助手", Mode::Conventional),
                ("commit-template", "模板", Mode::Templates),
                ("commit-reuse", "历史消息", Mode::History),
            ] {
                note = note.child(
                    btn(id, p, false)
                        .child(label)
                        .on_click(cx.listener(move |s, _, w, cx| s.edit_commit(mode, w, cx))),
                );
            }
            if a.approval.is_some() && cfg!(windows) {
                note = note.child(
                    btn("commit-model", p, false)
                        .child("本机模型")
                        .tooltip(tip("使用本机模型撰写草稿，先检查输入再确认发送", p))
                        .on_click(cx.listener(|s, _, w, cx| s.open_model_draft(w, cx))),
                );
            }
        }
        let mut content = col()
            .flex_1()
            .px_4()
            .py_2()
            .gap_1()
            .child(note)
            .when(!a.busy, |d| {
                d.child(field("commit-message", p, &a.input).flex_shrink_0())
            })
            .when(a.busy, |d| {
                d.child(
                    probe::instrument(
                        col()
                            .id("commit-frozen")
                            .h(px(108.))
                            .p_2()
                            .bg(rgb(p.panel))
                            .overflow_y_scroll()
                            .flex_shrink_0(),
                        &"commit-frozen".into(),
                    )
                    .child(a.submitted_text.clone().unwrap_or_default()),
                )
            })
            .child(
                row()
                    .flex_shrink_0()
                    .h(px(34.))
                    .gap_2()
                    .child(
                        cut()
                            .flex_1()
                            .child(format!("将提交以下 {count} 个已暂存文件")),
                    )
                    .when(!a.busy, |d| {
                        d.child(
                            btn("commit-signoff", p, a.signoff)
                                .child(glyph(if a.signoff { Glyph::Check } else { Glyph::Add }))
                                .child("Signed-off-by")
                                .tooltip(tip("由 Git 追加提交者姓名与邮箱尾注，仅本次生效", p))
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.actions.signoff = !s.actions.signoff;
                                    cx.notify()
                                })),
                        )
                    }),
            );
        let list = uniform_list(
            "commit-files",
            count,
            cx.processor(move |s, range: std::ops::Range<usize>, _, _| {
                range
                    .filter_map(|i| {
                        s.actions.staged_names.get(i).map(|name| {
                            row()
                                .h(px(25.))
                                .w_full()
                                .gap_2()
                                .text_color(rgb(p.dim))
                                .child(glyph(Glyph::File))
                                .child(cut().flex_1().child(name.clone()))
                        })
                    })
                    .collect::<Vec<_>>()
            }),
        );
        content = content.child(scroll_list(
            "commit-staged-rail",
            list,
            &a.staged_scroll,
            p,
            cx,
        ));
        if !a.error.is_empty() {
            content = content.child(
                div()
                    .id("write-error")
                    .max_h(px(60.))
                    .overflow_y_scroll()
                    .text_color(rgb(p.red))
                    .child(a.error.clone()),
            );
        }
        let mut footer = bar(p).px_3().gap_2().h(px(50.)).child(
            muted(
                if a.busy {
                    "Git 正在提交…"
                } else if a.approval.is_none() && a.error.is_empty() {
                    "正在核对暂存区…"
                } else if a.signoff {
                    "将追加提交者尾注，Git 可能执行本仓钩子"
                } else {
                    "Git 可能执行本仓钩子和过滤器"
                },
                p,
            )
            .flex_1(),
        );
        if !a.busy {
            #[cfg(windows)]
            if self.commit_copy_available() {
                footer = footer.child(
                    btn("commit-copy", p, false)
                        .child("本机副本…")
                        .tooltip(tip("手动查看、保存或恢复此检出的加密提交说明", p))
                        .on_click(cx.listener(|s, _, w, cx| s.open_commit_copy(w, cx))),
                );
            }
            let shown = a.check_id;
            footer = footer.child(btn("cancel-action", p, false).child("取消  Esc").on_click(
                cx.listener(move |s, _, w, cx| {
                    if s.actions.busy
                        || s.actions.check_id != shown
                        || s.actions.page != Some(Commit)
                    {
                        return;
                    }
                    s.actions.page = None;
                    s.focus.focus(w, cx);
                    cx.notify()
                }),
            ));
            if a.approval.is_some() {
                footer = footer.child(
                    primary("run-action", p)
                        .id(("run-action", shown))
                        .child("确认提交  Ctrl+Enter")
                        .on_click(cx.listener(move |s, _, _, cx| s.execute(Commit, shown, cx))),
                );
            }
        }
        overlay(
            col()
                .w(px(692.))
                .max_w(relative(0.94))
                .h(relative(0.91))
                .max_h(px(528.))
                .overflow_hidden()
                .bg(rgb(p.bg))
                .rounded_lg()
                .shadow_lg()
                .border_1()
                .border_color(rgb(p.line))
                .child(header)
                .child(content)
                .child(footer),
        )
    }

    fn pending_composer_view(
        &self,
        pending: &PendingClose,
        p: Colors,
        cx: &Context<Self>,
    ) -> AnyElement {
        let shown = pending.key;
        let draft = &pending.draft;
        let review = draft.format();
        let mut body = col().p_4().gap_2().flex_shrink_0().child(
            row()
                .gap_2()
                .child(badge(p, TYPES[draft.kind]))
                .when(draft.important, |r| r.child(badge(p, "不兼容变更"))),
        );
        // Display the raw inputs, including incomplete and invalid fields.
        for (label, text) in [
            ("范围", &draft.scope),
            ("摘要", &draft.title),
            ("正文", &draft.body),
            ("不兼容", &draft.breaking),
            ("议题", &draft.issue),
        ] {
            if text.is_empty() {
                continue;
            }
            body = body
                .child(muted(label, p))
                .child(div().child(crate::draft_guard::excerpt(text)));
        }
        if let Err(reason) = &review {
            body = body.child(
                div()
                    .text_color(rgb(p.red))
                    .child(format!("暂时无法填入草稿 · {reason}")),
            );
        }
        let footer = row()
            .flex_shrink_0()
            .px_3()
            .gap_2()
            .h(px(51.))
            .border_t_1()
            .border_color(rgb(p.line))
            .child(
                btn("compose-discard", p, false)
                    .text_color(rgb(p.red))
                    .child(if shown.exiting {
                        "放弃助手修改并继续退出"
                    } else {
                        "放弃助手修改"
                    })
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.finish_composer_prompt(shown, CloseChoice::Discard, w, cx)
                    })),
            )
            .child(div().flex_1())
            .when(review.is_ok(), |r| {
                r.child(
                    btn("compose-keep", p, true)
                        .child("填入草稿")
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.finish_composer_prompt(shown, CloseChoice::Keep, w, cx)
                        })),
                )
            })
            .child(
                primary("compose-stay", p)
                    .child("继续编辑   Esc")
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.finish_composer_prompt(shown, CloseChoice::Resume, w, cx)
                    })),
            );
        overlay(
            col()
                .id(shown.element())
                .w(px(680.))
                .max_w(relative(0.92))
                .h(relative(0.73))
                .max_h(px(560.))
                .rounded_lg()
                .overflow_hidden()
                .shadow_lg()
                .bg(rgb(p.bg))
                .border_1()
                .border_color(rgb(p.line))
                .child(
                    col()
                        .px_4()
                        .py_3()
                        .bg(rgb(p.panel))
                        .flex_shrink_0()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(16.))
                                .child("规范助手里还有未应用的修改"),
                        )
                        .child(muted(
                            "返回编辑会保留全部字段。放弃助手修改不会覆盖原来的提交说明。",
                            p,
                        )),
                )
                .child(
                    col()
                        .id("pending-composer")
                        .flex_1()
                        .overflow_y_scroll()
                        .child(body),
                )
                .child(footer),
        )
    }
    fn composer_view(&self, d: &Composer, p: Colors, cx: &Context<Self>) -> AnyElement {
        if let Some(pending) = &d.pending_close {
            return self.pending_composer_view(pending, p, cx);
        }
        let head = match d.mode {
            Mode::Conventional => "规范提交助手",
            Mode::History => "复用当前标签的历史消息",
            Mode::Templates => "选择提交模板",
        };
        let preview = d.preview(cx);
        let mut panel = col().flex_1().gap_2().p_3();
        if d.mode == Mode::Conventional {
            let mut types = row().flex_wrap().gap_1().flex_shrink_0();
            for (index, name) in TYPES.into_iter().enumerate() {
                types = types.child(
                    btn(("compose-type", index), p, index == d.kind)
                        .child(name)
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if let Some(q) = &mut s.actions.composer {
                                q.kind = index;
                                cx.notify()
                            }
                        })),
                );
            }
            panel = panel.child(types);
            for (i, (id, label)) in [
                ("compose-scope", "范围"),
                ("compose-title", "摘要"),
                ("compose-body", "正文"),
                ("compose-breaking", "不兼容"),
                ("compose-issue", "议题"),
            ]
            .into_iter()
            .enumerate()
            {
                panel = panel.child(
                    row()
                        .gap_2()
                        .flex_shrink_0()
                        .child(div().w(px(44.)).text_color(rgb(p.dim)).child(label))
                        .child(div().flex_1().min_w_0().child(field(id, p, &d.fields[i]))),
                );
            }
            if d.fields[3].read(cx).content.trim().is_empty() {
                panel = panel.child(
                    btn("compose-important", p, d.important)
                        .child(if d.important {
                            "✓ 加入 ! 标记"
                        } else {
                            "加入 ! 标记"
                        })
                        .on_click(cx.listener(|s, _, _, cx| {
                            if let Some(q) = &mut s.actions.composer {
                                q.important = !q.important;
                                cx.notify()
                            }
                        })),
                );
            } else {
                panel = panel.child(muted("已根据不兼容变更说明自动加入 ! 标记", p).h(px(27.)));
            }
        } else {
            let mut choices = col()
                .id("message-choices")
                .flex_1()
                .gap_1()
                .overflow_y_scroll()
                .track_scroll(&d.scroll);
            for (i, item) in d.choices.iter().enumerate() {
                choices = choices.child(
                    btn(("compose-pick", i), p, i == d.selected)
                        .w_full()
                        .h(px(32.))
                        .child(cut().flex_1().child(item.label.clone()))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if let Some(q) = &mut s.actions.composer {
                                q.selected = i;
                                q.error.clear();
                                cx.notify()
                            }
                        })),
                );
            }
            if d.mode == Mode::Templates {
                panel = panel.child(
                    btn("compose-load", p, false)
                        .child(glyph(Glyph::Folder))
                        .child("从 UTF-8 文件载入…")
                        .on_click(cx.listener(|s, _, w, cx| s.pick_template(w, cx))),
                );
            }
            panel = panel
                .child(muted(
                    if d.mode == Mode::History {
                        "已加载的前 40 条提交 · ↑ ↓ 选择"
                    } else {
                        "只读取文本，保留模板原有内容"
                    },
                    p,
                ))
                .child(choices);
        }
        let side = col()
            .w(relative(0.40))
            .h_full()
            .gap_2()
            .p_3()
            .bg(rgb(p.panel))
            .border_l_1()
            .border_color(rgb(p.line))
            .child(row().gap_2().child(glyph(Glyph::File)).child("草稿预览"))
            .child(
                col()
                    .id("commit-preview")
                    .flex_1()
                    .overflow_y_scroll()
                    .text_size(px(13.))
                    .line_height(px(22.))
                    .child(match &preview {
                        Ok(text) => div().child(text.clone()),
                        Err(e) => div().text_color(rgb(p.dim)).child(e.clone()),
                    }),
            );
        let mut controls = bar(p)
            .px_3()
            .h(px(50.))
            .gap_2()
            .child(
                muted(
                    if d.error.is_empty() {
                        "只替换草稿，可用 Ctrl+Z 撤销".to_owned()
                    } else {
                        d.error.clone()
                    },
                    p,
                )
                .when(!d.error.is_empty(), |n| n.text_color(rgb(p.red)))
                .flex_1(),
            )
            .child(
                btn("compose-cancel", p, false)
                    .child("取消  Esc")
                    .on_click(cx.listener(|s, _, w, cx| s.close_composer(false, w, cx))),
            );
        if preview.is_ok() && d.error.is_empty() {
            controls = controls.child(
                primary("compose-apply", p)
                    .child("填入草稿")
                    .on_click(cx.listener(|s, _, w, cx| s.close_composer(true, w, cx))),
            );
        }
        overlay(
            col()
                .w(px(870.))
                .max_w(relative(0.96))
                .h(relative(0.94))
                .max_h(px(560.))
                .bg(rgb(p.bg))
                .border_1()
                .border_color(rgb(p.line))
                .shadow_lg()
                .rounded_lg()
                .overflow_hidden()
                .child(
                    bar(p)
                        .h(px(44.))
                        .px_4()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(head)),
                )
                .child(div().flex().min_h_0().flex_1().child(panel).child(side))
                .child(controls),
        )
    }
}
