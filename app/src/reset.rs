//! UI for an already selected commit. The shared plan flow owns cancellation,
//! background preflight, history refresh and the final explicit action.
use super::*;
use revgrove_operations::{ResetMode, ResetPlan};

impl Shell {
    pub fn open_reset(&mut self, id: String, w: &mut Window, cx: &mut Context<Self>) {
        self.start_plan(Intent::Reset(id, ResetMode::Soft), w, cx);
    }

    pub(super) fn reset_options(&self, flow: &Flow, p: Colors, cx: &Context<Self>) -> Option<Div> {
        let Intent::Reset(target, selected) = &flow.intent else {
            return None;
        };
        let mut modes = row().flex_wrap().gap_1();
        for (id, mode) in [
            ("reset-soft", ResetMode::Soft),
            ("reset-mixed", ResetMode::Mixed),
            ("reset-keep", ResetMode::Keep),
        ] {
            let target = target.clone();
            modes = modes.child(
                btn(id, p, *selected == mode)
                    .h(px(31.))
                    .border_1()
                    .border_color(rgb(if *selected == mode { p.accent } else { p.line }))
                    .text_size(px(12.))
                    .child(mode.label())
                    .when(*selected != mode && !self.actions.busy, |d| {
                        d.on_click(cx.listener(move |s, _, w, cx| {
                            // Replace the entire flow, including any earlier approval
                            // text and its asynchronous preview generation.
                            s.start_plan(Intent::Reset(target.clone(), mode), w, cx);
                        }))
                    }),
            );
        }
        Some(
            col()
                .flex_shrink_0()
                .gap_2()
                .child(modes)
                .when(flow.preview.is_none(), |d| {
                    d.child(
                        cut()
                            .font_family("Consolas")
                            .text_color(rgb(p.dim))
                            .child(target.clone()),
                    )
                    .child(div().text_color(rgb(p.dim)).child(selected.warning()))
                }),
        )
    }
}

pub(super) fn approval_field(cx: &mut Context<Shell>) -> Entity<TextInput> {
    let input = TextInput::create("目标提交 ID 前 10 位", cx);
    cx.observe(&input, |s, field, cx| {
        if s.plan.as_ref().is_some_and(|flow| flow.fields[0] == field) {
            cx.notify();
        }
    })
    .detach();
    input
}

pub(super) fn warning(plan: &ResetPlan, input: &Entity<TextInput>, p: Colors) -> Option<Div> {
    let prefix = plan.confirmation()?;
    let key: ElementId = "reset-guard".into();
    let field = crate::probe::instrument(
        row().id(key.clone()).flex_1().child(input_field(input, p)),
        &key,
    );
    Some(
        col()
            .gap_2()
            .flex_shrink_0()
            .child(
                row()
                    .gap_2()
                    .child(glyph(Glyph::Warning).text_color(rgb(p.red)))
                    .child("将替换或移除列出的工作区文件，请核对目标提交。"),
            )
            .child(
                row()
                    .gap_2()
                    .child("输入")
                    .child(
                        div()
                            .font_family("Consolas")
                            .text_color(rgb(p.accent))
                            .child(prefix.to_owned()),
                    )
                    .child("启用确认")
                    .child(field),
            ),
    )
}

pub(super) fn ready(flow: &Flow, plan: &Plan, cx: &Context<Shell>) -> bool {
    if let Plan::Reset(proposal) = plan
        && let Some(prefix) = proposal.confirmation()
    {
        let input = flow.fields[0].read(cx);
        return !input.is_composing() && input.content.as_ref() == prefix;
    }
    true
}
