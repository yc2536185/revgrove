use super::*;
use crate::custom_action::Target as ActionTarget;

fn note(p: Colors, value: impl Into<SharedString>) -> Div {
    div()
        .text_size(p.font(12.))
        .text_color(rgb(p.dim))
        .child(value.into())
}
fn wrap_args(value: &str) -> String {
    let mut text = String::with_capacity(value.len());
    let mut count = 0;
    for ch in value.chars() {
        if ch == '\n' {
            count = 0;
        } else if count >= 32 {
            text.push('\u{200b}');
            count = 0;
        }
        text.push(if ch.is_control() && !matches!(ch, '\n' | '\t') {
            '\u{fffd}'
        } else {
            ch
        });
        count += 1;
    }
    text
}
fn field(id: &'static str, f: &Entity<TextInput>, p: Colors) -> Stateful<Div> {
    probe::instrument(row().id(id).flex_1().min_w_0(), &id.into()).child(input_field(f, p))
}
fn back(p: Colors, cx: &Context<Shell>) -> Stateful<Div> {
    btn("tool-back", p, false)
        .child("返回")
        .on_click(cx.listener(|s, _, w, cx| {
            s.custom_back(w, cx);
        }))
}
fn title(label: &'static str) -> Div {
    div()
        .font_weight(FontWeight::BOLD)
        .text_size(px(18.))
        .child(label)
}
fn card(p: Colors) -> Div {
    col()
        .flex_shrink_0()
        .rounded_md()
        .p_3()
        .gap_2()
        .border_1()
        .border_color(rgb(p.line))
        .bg(rgb(p.panel))
}
impl Shell {
    pub(in crate::preferences) fn custom_view(&self, p: Colors, cx: &Context<Self>) -> Div {
        let state = self.custom().unwrap();
        let defs = &self.settings.choices.custom_actions;
        if self.actions.readonly {
            return col()
                .gap_3()
                .child(title("自定义动作"))
                .child(note(p, "只读窗口不配置或运行外部动作。"));
        }
        if state.pending.is_some() {
            return col().gap_3().child(title("自定义动作")).child(
                card(p)
                    .child(state.message.clone())
                    .child(note(
                        p,
                        "停止会请求结束进程。已经修改的文件和仓库状态不会自动回退。",
                    ))
                    .child(
                        row().child(btn("tool-stop", p, false).child("停止").on_click(
                            cx.listener(|s, _, w, cx| {
                                s.custom_back(w, cx);
                            }),
                        )),
                    ),
            );
        }
        if let Some((ok, text)) = &state.result {
            let value = text.clone();
            let shown = wrap_args(
                &text
                    .replace("\r\n", "\n")
                    .chars()
                    .take(4096)
                    .collect::<String>(),
            );
            return col()
                .gap_3()
                .child(
                    row()
                        .gap_2()
                        .child(title(if *ok {
                            "程序已完成"
                        } else {
                            "动作未完成"
                        }))
                        .child(div().flex_1())
                        .child(back(p, cx)),
                )
                .child(
                    card(p)
                        .child(
                            row()
                                .gap_2()
                                .child(badge(p, if *ok { "退出码 0" } else { "请检查" }))
                                .when(!text.is_empty(), |d| {
                                    d.child(
                                        btn("tool-copy", p, false)
                                            .child("复制已捕获的文本")
                                            .on_click(cx.listener(move |_, _, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    value.clone(),
                                                ))
                                            })),
                                    )
                                }),
                        )
                        .when(text.is_empty(), |d| d.child(note(p, "程序没有返回文本。")))
                        .child(
                            div()
                                .text_color(rgb(if *ok { p.text } else { p.red }))
                                .child(shown),
                        ),
                )
                .child(note(
                    p,
                    "显示前 4096 个字符。标准输出和错误各保留最多 32 KiB，本窗口关闭后不保存。",
                ));
        }
        if let Some(i) = state.remove
            && let Some(def) = defs.get(i)
        {
            return col().gap_3().child(title("移除动作")).child(
                card(p)
                    .child(def.name.clone())
                    .child(note(p, "只移除本机配置，保留程序与工作区文件。"))
                    .child(
                        row().gap_2().child(back(p, cx)).child(
                            btn("tool-delete", p, false)
                                .text_color(rgb(p.red))
                                .child("确认移除")
                                .on_click(cx.listener(move |s, _, w, cx| s.delete_tool(i, w, cx))),
                        ),
                    ),
            );
        }
        if let Some(d) = &state.draft {
            let mut page = col()
                .gap_2()
                .child(title(if d.index.is_some() {
                    "编辑动作"
                } else {
                    "新建动作"
                }))
                .child(note(
                    p,
                    "仅直接启动受信任的本机 .exe。参数以明文存储，请勿填写密码或令牌。",
                ))
                .child(
                    card(p)
                        .child(
                            row()
                                .gap_2()
                                .child("名称")
                                .child(field("tool-name", &d.name, p)),
                        )
                        .child(
                            row()
                                .gap_2()
                                .child("程序")
                                .child(field("tool-program", &d.program, p))
                                .child(
                                    btn("tool-browse", p, false)
                                        .child("浏览…")
                                        .on_click(cx.listener(|s, _, w, cx| s.tool_browse(w, cx))),
                                ),
                        )
                        .child(row().child(field("tool-args", &d.args, p)))
                        .child(note(
                            p,
                            format!("每行一个参数或变量。{}", TOKENS.join("  ")),
                        )),
                );
            if !state.message.is_empty() {
                page = page.child(div().text_color(rgb(p.red)).child(state.message.clone()))
            }
            return page
                .child(
                    row().gap_2().child(back(p, cx)).child(
                        primary("tool-save", p)
                            .child("保存动作")
                            .on_click(cx.listener(|s, _, w, cx| s.save_tool(w, cx))),
                    ),
                )
                .child(note(
                    p,
                    "从文件或引用右键菜单取得对应变量。SHA 默认使用 HEAD，也可从提交菜单选取。",
                ));
        }
        if let Some(plan) = &state.preview {
            let mut block = card(p)
                .child(plan.definition.name.clone())
                .child(note(p, "应用程序"))
                .child(wrap_args(&plan.definition.program.to_string_lossy()))
                .child(note(p, "工作目录"))
                .child(wrap_args(&plan.source.repo.root.to_string_lossy()));
            for (i, v) in plan.values.iter().enumerate() {
                block = block.child(
                    row()
                        .gap_2()
                        .child(badge(p, format!("{}", i + 1)))
                        .child(div().flex_1().min_w_0().child(wrap_args(v))),
                );
            }
            return col().gap_3().child(title("确认运行动作")).child(block)
                .child(div().text_color(rgb(p.red)).child("外部程序拥有当前账户的权限，可以修改仓库、文件或访问网络。仅运行完全信任的程序与参数。"))
                .child(row().gap_2().child(back(p,cx)).child(primary("tool-run",p).child("确认运行")
                    .on_click(cx.listener(|s,_,_,cx|s.run_tool(cx)))));
        }
        let active = self
            .tabs
            .get(self.active)
            .filter(|_| !self.overview)
            .and_then(|t| t.repo.as_ref())
            .filter(|r| !r.bare);
        let description = match &state.target {
            ActionTarget::Current => active
                .map(|r| r.root.display().to_string())
                .unwrap_or_else(|| "打开一个非裸工作树后可预览和运行".into()),
            ActionTarget::Commit(id) => format!("提交  {}", id),
            ActionTarget::File(path) => format!("工作区文件  {}", path.display()),
            ActionTarget::Reference(r) => format!("引用  {}", r.full_name),
        };
        let mut page = col()
            .gap_3()
            .child(row().justify_between().child(title("自定义动作")).when(
                defs.len() < LIMIT,
                |r| {
                    r.child(
                        primary("tool-new", p)
                            .child("新建动作")
                            .on_click(cx.listener(|s, _, w, cx| s.edit_tool(None, w, cx))),
                    )
                },
            ))
            .child(note(p, wrap_args(&description)))
            .child(note(
                p,
                "手动预览并确认后才会运行。这里的本机设置不会随工作空间导出。",
            ));
        if defs.is_empty() {
            return page.child(
                card(p)
                    .child("还没有自定义动作")
                    .child(note(
                        p,
                        "例如，选择 git.exe 并按行填写以下参数，查看提交的变更统计。",
                    ))
                    .child(div().font_family("Consolas").child("show\n--stat\n${SHA}")),
            );
        }
        for (i, d) in defs.iter().take(LIMIT).enumerate() {
            page =
                page.child(
                    card(p)
                        .child(
                            row()
                                .gap_1()
                                .child(
                                    cut()
                                        .flex_1()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(d.name.clone()),
                                )
                                .child(btn(("tool-edit", i), p, false).child("编辑").on_click(
                                    cx.listener(move |s, _, w, cx| s.edit_tool(Some(i), w, cx)),
                                ))
                                .child(btn(("tool-remove", i), p, false).child("移除").on_click(
                                    cx.listener(move |s, _, w, cx| s.delete_tool(i, w, cx)),
                                ))
                                .when(active.is_some(), |r| {
                                    r.child(
                                        btn(("tool-preview", i), p, true).child("预览…").on_click(
                                            cx.listener(move |s, _, _, cx| s.review_tool(i, cx)),
                                        ),
                                    )
                                }),
                        )
                        .child(
                            cut()
                                .text_color(rgb(p.dim))
                                .child(d.program.display().to_string()),
                        ),
                );
        }
        page
    }
}
