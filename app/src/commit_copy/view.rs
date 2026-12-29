use super::*;
use unicode_segmentation::UnicodeSegmentation;

fn marked(id: &'static str, text: &'static str) -> Stateful<Div> {
    probe::instrument(div().id(id), &id.into()).child(text)
}

// Insert soft break opportunities for long lines in the preview only. The
// worker and the editor always use the original unmodified message.
fn preview(id: &'static str, title: &'static str, raw: &str, p: Colors) -> Div {
    let mut shown = String::new();
    if raw.is_empty() {
        shown.push_str("（空）");
    } else if raw.len() > store::MAX_TEXT {
        shown.push_str("当前输入超过 128 KiB。请先返回编辑，不能保存或替换这些文字。");
    } else {
        let mut width = 0;
        for part in raw.graphemes(true) {
            if part == "\n" {
                width = 0;
            } else if width >= 18 {
                shown.push('\u{200b}');
                width = 0;
            }
            shown.push_str(part);
            width += 1;
        }
    }
    col()
        .gap_2()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .child(cut().child(format!("{title}  ·  {} 字节", raw.len())))
        .child(
            col()
                .id(id)
                .p_3()
                .flex_1()
                .min_h_0()
                .rounded_md()
                .overflow_y_scroll()
                .bg(rgb(p.panel))
                .child(div().flex_shrink_0().child(shown)),
        )
}

fn confirmation(action: Action, exists: bool) -> (&'static str, &'static str) {
    match action {
        Action::Save if exists => (
            "确认覆盖副本",
            "将用当前输入替换右侧副本。成功后，旧副本不再保留。",
        ),
        Action::Save => (
            "确认保存副本",
            "只保存左侧输入的说明原文。请确认其中不含密码、令牌或其他秘密。",
        ),
        Action::Fill(_) => (
            "确认填入草稿",
            "右侧文字将替换当前输入。可用 Ctrl+Z 撤销，不会提交到 Git。",
        ),
        Action::Reinstate => (
            "确认归位",
            "将保留副本恢复到空缺的本机副本位置。编辑框保持不变。",
        ),
        Action::Remove(Part::Current) => (
            "确认删除本机副本",
            "只删除右侧本机副本，无法撤销。当前输入保持不变。",
        ),
        Action::Remove(Part::Retained) => (
            "确认删除保留副本",
            "只删除右侧保留的旧值，无法撤销。已发布的本机副本保持不变。",
        ),
    }
}

impl Panel {
    fn review(&self, seen: &Preview, p: Colors, cx: &Context<Shell>) -> (Div, Div) {
        let text = seen.text(self.part);
        let issue = seen.issue(self.part);
        let current = self.part == Part::Current;
        let exists = seen.text(Part::Current).is_some();
        let mut title = row().gap_2().h(px(32.)).flex_shrink_0();
        if seen.retained() {
            title = title.child(
                cut()
                    .flex_1()
                    .child("上次更新留下了保留副本。请先核对，期间不会覆盖当前副本。"),
            );
            if self.confirm.is_none() {
                title = title.child(
                    btn("commit-copy-switch", p, false)
                        .child(if current {
                            "查看保留副本"
                        } else {
                            "查看当前副本"
                        })
                        .on_click(cx.listener(|s, _, _, cx| s.switch_copy_part(cx))),
                );
            }
        } else if text == Some(self.raw.as_ref()) {
            title = title.child(marked("commit-copy-equal", "本机副本与当前输入相同。"));
        } else if self.raw.len() > store::MAX_TEXT {
            title = title.child("当前输入超过 128 KiB，不能保存或填入。");
        } else if !store::valid_text(&self.raw) {
            title = title.child("请先输入提交说明，或从已有副本填入。");
        } else {
            title = title.child("请核对两侧原文。副本不会随提交或退出自动更新、删除。");
        }
        let right = match (text, issue) {
            (Some(body), _) if current => preview("commit-copy-current", "本机副本", body, p),
            (Some(body), _) => preview("commit-copy-retained", "保留副本", body, p),
            (_, Some(why)) => col()
                .flex_1()
                .gap_2()
                .text_color(rgb(p.red))
                .child(marked("commit-copy-unknown", "无法核对所选副本"))
                .child(why),
            _ => col()
                .flex_1()
                .text_color(rgb(p.dim))
                .child(marked("commit-copy-absent", "此检出尚无本机副本。")),
        };
        let mut content = col().gap_2().p_3().flex_1().min_h_0().child(title).child(
            div()
                .flex()
                .min_h_0()
                .flex_1()
                .gap_3()
                .child(preview("commit-copy-input", "当前提交说明", &self.raw, p))
                .child(right),
        );
        let mut footer = row()
            .h(px(54.))
            .flex_shrink_0()
            .px_3()
            .gap_2()
            .border_t_1()
            .border_color(rgb(p.line));
        if let Some(action) = self.confirm {
            let (label, hint) = confirmation(action, exists);
            let warning = matches!(action, Action::Remove(_)) || (action == Action::Save && exists);
            content = content.child(
                div()
                    .flex_shrink_0()
                    .when(warning, |d| d.text_color(rgb(p.red)))
                    .child(hint),
            );
            footer = footer
                .child(
                    btn("commit-copy-confirm", p, false)
                        .when(warning, |d| d.text_color(rgb(p.red)))
                        .child(label)
                        .on_click(
                            cx.listener(move |s, _, w, cx| s.confirm_copy_action(action, w, cx)),
                        ),
                )
                .child(div().flex_1())
                .child(
                    primary("commit-copy-cancel", p)
                        .child("取消   Esc")
                        .on_click(cx.listener(|s, _, w, cx| s.back_from_copy(w, cx))),
                );
        } else {
            footer = footer.child(back(p, cx)).child(div().flex_1());
            for (id, action, label) in [
                (
                    "commit-copy-remove",
                    Action::Remove(self.part),
                    if current {
                        "删除本机副本…"
                    } else {
                        "删除保留副本…"
                    },
                ),
                ("commit-copy-reinstate", Action::Reinstate, "副本归位…"),
                ("commit-copy-fill", Action::Fill(self.part), "填入提交说明…"),
                (
                    "commit-copy-save",
                    Action::Save,
                    if exists {
                        "覆盖本机副本…"
                    } else {
                        "保存本机副本…"
                    },
                ),
            ] {
                if self.permits(action) {
                    footer = footer.child(
                        btn(id, p, false)
                            .when(matches!(action, Action::Remove(_)), |d| {
                                d.text_color(rgb(p.red))
                            })
                            .child(label)
                            .on_click(
                                cx.listener(move |s, _, _, cx| s.choose_copy_action(action, cx)),
                            ),
                    );
                }
            }
        }
        (content, footer)
    }

    pub(in crate::actions) fn view(&self, p: Colors, cx: &Context<Shell>) -> AnyElement {
        let (content, footer) = match &self.stage {
            Stage::Ready(seen) => self.review(seen, p, cx),
            stage => {
                let (id, text) = match stage {
                    Stage::Reading => ("commit-copy-pending", "正在核对此检出及本机副本…"),
                    Stage::Applying(_) => {
                        ("commit-copy-pending", "正在复核并应用已确认的操作，请稍候…")
                    }
                    Stage::Finished(message) => ("commit-copy-finished", *message),
                    Stage::Failed(message) => ("commit-copy-failed", *message),
                    Stage::Ready(_) => unreachable!(),
                };
                let body = col()
                    .p_4()
                    .flex_1()
                    .when(matches!(stage, Stage::Failed(_)), |d| {
                        d.text_color(rgb(p.red))
                    })
                    .child(marked(id, text));
                let footer = row()
                    .h(px(54.))
                    .flex_shrink_0()
                    .px_3()
                    .when(!self.writing(), |d| d.child(back(p, cx)));
                (body, footer)
            }
        };
        overlay(col().w(px(812.)).max_w(relative(0.94)).h(relative(0.84)).max_h(px(542.))
            .rounded_lg().bg(rgb(p.bg)).shadow_lg().border_1().border_color(rgb(p.line))
            .overflow_hidden()
            .child(bar(p).h(px(46.)).gap_2().px_3()
                .child(div().font_weight(FontWeight::SEMIBOLD).child("提交说明 · 本机副本"))
                .child(cut().flex_1().child(self.repo.root.display().to_string())))
            .child(div().px_3().py_2().flex_shrink_0().text_size(p.font(12.)).text_color(rgb(p.dim))
                .child("只保存说明原文，由当前 Windows 用户加密。同一账户的其他程序可能访问，请勿保存凭据。"))
            .child(content)
            .child(footer))
    }
}

fn back(p: Colors, cx: &Context<Shell>) -> Stateful<Div> {
    btn("commit-copy-back", p, false)
        .child("返回提交框   Esc")
        .on_click(cx.listener(|s, _, w, cx| s.back_from_copy(w, cx)))
}
