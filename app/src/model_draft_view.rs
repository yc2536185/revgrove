use super::*;
use crate::glyph::{Glyph, glyph};

fn note(p: Colors, text: impl Into<SharedString>) -> Div {
    div()
        .text_size(p.font(12.))
        .text_color(rgb(p.dim))
        .child(text.into())
}
fn input(id: &'static str, field: &Entity<TextInput>, p: Colors) -> Stateful<Div> {
    probe::instrument(row().id(id).min_w_0().flex_1(), &id.into()).child(input_field(field, p))
}
fn document(p: Colors, text: &str) -> Div {
    let mut visible = String::new();
    let mut width = 0;
    for c in text.chars() {
        if c == '\n' {
            width = 0;
        } else if width == 28 {
            visible.push('\u{200b}');
            width = 0;
        }
        visible.push(c);
        width += 1;
    }
    div()
        .p_3()
        .bg(rgb(p.panel))
        .rounded_md()
        .text_size(p.font(12.))
        .child(visible)
}
impl Shell {
    pub(in crate::actions) fn local_draft_view(&self, p: Colors, cx: &Context<Self>) -> AnyElement {
        let d = self.actions.assistant.as_ref().unwrap();
        let busy = d.pending.is_some();
        let heading = match (&d.prompt, &d.reply) {
            (Some(_), Some(_)) => "检查模型草稿",
            (Some(_), None) => "确认本机模型输入",
            _ => "本机模型 · 提交说明",
        };
        let mut body = col().gap_3().flex_shrink_0();
        let mut foot = row()
            .h(px(53.))
            .flex_shrink_0()
            .border_t_1()
            .border_color(rgb(p.line))
            .px_4()
            .gap_2()
            .child(
                btn("model-close", p, false)
                    .child(if busy {
                        "停止等待   Esc"
                    } else {
                        "返回提交   Esc"
                    })
                    .on_click(cx.listener(|s, _, w, cx| s.close_model_draft(w, cx))),
            )
            .child(div().flex_1());
        if busy {
            let text = if d.reply.is_some() {
                "正在复核暂存区…"
            } else if d.prompt.is_some() {
                "等待本机模型回复…  返回将忽略结果，已发出的请求无法撤回。"
            } else {
                "正在读取暂存区…"
            };
            body = body.child(note(p, text));
        } else if let Some(preview) = &d.prompt {
            body = body.child(
                row()
                    .gap_2()
                    .child(badge(p, format!("127.0.0.1:{}", preview.target.port)))
                    .child(cut().flex_1().child(preview.target.model.clone())),
            );
            foot = foot.child(
                btn("model-change", p, false)
                    .child("修改输入")
                    .on_click(cx.listener(|s, _, w, cx| s.revise_model_draft(w, cx))),
            );
            if let Some(text) = &d.reply {
                body = body
                    .child(note(
                        p,
                        "请核对内容。采用后只替换当前草稿，可在提交框按 Ctrl+Z 撤销。",
                    ))
                    .child(document(p, text));
                foot = foot.child(
                    primary("model-apply", p)
                        .child("采用到草稿")
                        .on_click(cx.listener(|s, _, w, cx| s.model_work(Step::Apply, w, cx))),
                );
            } else {
                body = body
                    .child(div().text_color(rgb(p.red)).child(
                        "确认服务可信、下方内容可以交给它处理。服务本身可能保留或转发数据。",
                    ))
                    .child(note(p, "POST /v1/chat/completions  ·  系统提示"))
                    .child(document(p, preview.system))
                    .child(note(p, format!("用户消息  ·  {} 字节", preview.user.len())))
                    .child(document(p, &preview.user));
                foot = foot.child(
                    primary("model-send", p)
                        .child("确认发送到本机")
                        .on_click(cx.listener(|s, _, w, cx| s.model_work(Step::Send, w, cx))),
                );
            }
        } else {
            body=body.child(note(p,"仅使用已在 127.0.0.1 运行的兼容聊天服务，不启动或下载模型。先预览实际输入，确认后才会发出请求。"))
              .child(row().gap_2().child("本机端口").child(row().w(px(95.)).child(input("model-port",&d.fields[0],p)))
                   .child("模型").child(input("model-name",&d.fields[1],p)))
              .child(row().gap_2().child("发送范围")
                   .child(btn("model-names",p,!d.include_patch).child("文件列表").on_click(cx.listener(|s,_,_,cx|{
                        if let Some(q)=&mut s.actions.assistant{q.include_patch=false;q.error.clear();cx.notify()}
                    })))
                   .child(btn("model-patch",p,d.include_patch).child("暂存补丁").on_click(cx.listener(|s,_,_,cx|{
                        if let Some(q)=&mut s.actions.assistant{q.include_patch=true;q.error.clear();cx.notify()}
                    }))))
              .child(note(p,if d.include_patch{
                  "包括暂存的代码、上下文与相对路径。请检查是否包含敏感信息。"
              }else{"默认只提供暂存文件的状态和相对路径，不含文件正文。"}))
              .child("补充说明").child(row().child(input("model-notes",&d.fields[2],p)))
              .child(note(p,"端口和模型名称仅在本次会话中复用。输入最多 32 KiB，超过上限时不会自动截断或发送。"));
            foot = foot.child(
                primary("model-prepare", p)
                    .child("生成输入预览")
                    .on_click(cx.listener(|s, _, w, cx| s.model_work(Step::Prepare, w, cx))),
            );
        }
        let title = row()
            .h(px(48.))
            .px_4()
            .bg(rgb(p.panel))
            .flex_shrink_0()
            .gap_2()
            .child(glyph(Glyph::Edit))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(16.))
                    .child(heading),
            );
        overlay(
            col()
                .w(px(725.))
                .max_w(relative(0.92))
                .h(relative(0.84))
                .max_h(px(660.))
                .rounded_lg()
                .bg(rgb(p.bg))
                .border_1()
                .border_color(rgb(p.line))
                .shadow_lg()
                .overflow_hidden()
                .child(title)
                .child(
                    col()
                        .id("model-page")
                        .track_scroll(&d.scroll)
                        .p_4()
                        .flex_1()
                        .overflow_y_scroll()
                        .child(body),
                )
                .when(!d.error.is_empty(), |page| {
                    page.child(
                        div()
                            .flex_shrink_0()
                            .mx_4()
                            .mb_1()
                            .text_color(rgb(p.red))
                            .child(d.error.clone()),
                    )
                })
                .child(foot),
        )
    }
}
