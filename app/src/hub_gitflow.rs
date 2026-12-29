//! The local Git Flow page lives inside the existing repository manager.
//! Editing alone does not schedule a write or create a branch.
use super::*;
use revgrove_operations::gitflow::{FlowAction, FlowConfig, FlowKind};

const NAMES: [&str; 6] = [
    "生产分支",
    "开发分支",
    "功能分支前缀",
    "发布分支前缀",
    "热修复分支前缀",
    "版本标签前缀（可选）",
];
const START: [&str; 2] = ["短名称或版本号", "起点（已有本地分支）"];

pub(super) struct Editor {
    kind: Option<FlowKind>,
    fields: Vec<Entity<TextInput>>,
}
impl Editor {
    fn composing(&self, cx: &App) -> bool {
        self.fields
            .iter()
            .any(|input| input.read(cx).is_composing())
    }
    fn request(&self, cx: &App) -> FlowAction {
        let value = |i: usize| self.fields[i].read(cx).content.trim().to_owned();
        if let Some(kind) = self.kind {
            FlowAction::Start {
                kind,
                name: value(0),
                base: value(1),
            }
        } else {
            FlowAction::Configure(FlowConfig {
                production: value(0),
                develop: value(1),
                feature: value(2),
                release: value(3),
                hotfix: value(4),
                version_tag: value(5),
            })
        }
    }
}

impl Shell {
    fn edit_gitflow(&mut self, kind: Option<FlowKind>, w: &mut Window, cx: &mut Context<Self>) {
        if self.actions.readonly || self.actions.busy {
            return;
        }
        let Some(h) = self
            .hub
            .as_mut()
            .filter(|h| h.page == Page::Flow && !h.loading)
        else {
            return;
        };
        let Some(state) = &h.flow else { return };
        let fields: Vec<_> = if let Some(mode) = kind {
            vec![
                TextInput::create(START[0], cx),
                TextInput::prefilled(START[1], state.config.base(mode), 1, cx),
            ]
        } else {
            NAMES
                .into_iter()
                .zip(state.config.values())
                .map(|(label, value)| TextInput::prefilled(label, value, 1, cx))
                .collect()
        };
        fields[0].focus_handle(cx).focus(w, cx);
        h.flow_edit = Some(Editor { kind, fields });
        cx.notify();
    }
    fn preview_gitflow(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(h) = self
            .hub
            .as_ref()
            .filter(|h| h.page == Page::Flow && !h.loading)
        else {
            return;
        };
        let (Some(state), Some(edit)) = (&h.flow, &h.flow_edit) else {
            return;
        };
        if !edit.composing(cx) {
            self.start_plan(Intent::GitFlow(state.clone(), edit.request(cx)), w, cx);
        }
    }
    fn end_gitflow_form(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(h) = &mut self.hub {
            h.flow_edit = None;
        }
        self.focus.focus(w, cx);
        cx.notify();
    }
    pub(super) fn gitflow_keys(
        &mut self,
        e: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = e.keystroke.key.as_str();
        if let Some(editor) = self.hub.as_ref().and_then(|h| h.flow_edit.as_ref()) {
            if editor.composing(cx) {
                return;
            }
            match key {
                "escape" => self.end_gitflow_form(w, cx),
                "enter" if !e.is_held => self.preview_gitflow(w, cx),
                "tab" => {
                    let n = editor.fields.len();
                    let pos = editor
                        .fields
                        .iter()
                        .position(|f| f.focus_handle(cx).is_focused(w))
                        .unwrap_or(n - 1);
                    let delta = if e.keystroke.modifiers.shift {
                        n - 1
                    } else {
                        1
                    };
                    editor.fields[(pos + delta) % n]
                        .focus_handle(cx)
                        .focus(w, cx);
                }
                _ => {}
            }
        } else {
            match key {
                "escape" => self.close_hub(w, cx),
                "f5" => {
                    self.reload_hub();
                    cx.notify();
                }
                _ => {}
            }
        }
    }
    pub(super) fn gitflow_controls(&self, h: &Hub, p: Colors, cx: &Context<Self>) -> Div {
        let Some(state) = &h.flow else {
            return col().child("正在读取 Git Flow 配置…");
        };
        let config = &state.config;
        let mut card=col().gap_3().child(
            row().gap_2().child(glyph(Glyph::Split).text_color(rgb(p.accent)))
                .child(div().text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).child("Git Flow"))
                .child(badge(p,if state.initialized{"本仓已配置"}else{"尚未初始化"}))
                .child(cut().flex_1().child(format!("当前分支  {}",state.branch())))
        ).child(div().text_color(rgb(p.dim)).child(
            "只操作本机引用，不自动同步上游。结束仅支持快进，保留源分支和当前检出。分叉时请先在分支页审阅合并或变基。"
        ));
        if let Some(edit) = &h.flow_edit {
            let labels: &[&str] = if edit.kind.is_some() { &START } else { &NAMES };
            if let Some(kind) = edit.kind {
                let name = edit.fields[0].read(cx).content.trim();
                card = card.child(div().text_color(rgb(p.accent)).child(format!(
                    "开始{}分支  {}{}",
                    kind.label(),
                    config.prefix(kind),
                    name
                )));
            } else {
                card=card.child(div().text_color(rgb(p.dim)).child(
                    "保存时将按预览创建缺少的基线分支。生产分支从当前提交建立，开发分支从生产分支建立。不会切换当前分支。"
                ));
            }
            for pair in (0..edit.fields.len()).step_by(2) {
                let mut line = row().gap_3().w_full();
                for i in [pair, pair + 1] {
                    let key = ("flow-field", i);
                    line = line.child(
                        col()
                            .flex_1()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(p.dim))
                                    .child(labels[i]),
                            )
                            .child(
                                probe::instrument(row().id(key), &key.into())
                                    .w_full()
                                    .child(input_field(&edit.fields[i], p)),
                            ),
                    );
                }
                card = card.child(line);
            }
            return card.child(
                row()
                    .gap_2()
                    .justify_end()
                    .child(
                        btn("flow-cancel", p, false)
                            .child("取消")
                            .on_click(cx.listener(|s, _, w, cx| s.end_gitflow_form(w, cx))),
                    )
                    .child(
                        primary("flow-preview", p)
                            .child("预览操作")
                            .on_click(cx.listener(|s, _, w, cx| s.preview_gitflow(w, cx))),
                    ),
            );
        }
        let mut parameters = col().gap_2().p_3().bg(rgb(p.panel)).rounded_md();
        for (caption, text) in NAMES.into_iter().zip(config.values()) {
            parameters = parameters.child(
                row()
                    .gap_3()
                    .child(
                        div()
                            .w(px(170.))
                            .flex_shrink_0()
                            .text_color(rgb(p.dim))
                            .child(caption),
                    )
                    .child(cut().flex_1().child(if text.is_empty() {
                        "（空）".to_owned()
                    } else {
                        text.to_owned()
                    })),
            );
        }
        card = card.child(parameters);
        if self.actions.readonly {
            return card.child(
                div()
                    .text_color(rgb(p.dim))
                    .child("只读窗口可以查看本地配置。"),
            );
        }
        let mut buttons = row().gap_2().flex_wrap().child(
            btn("flow-setup", p, true)
                .child(glyph(Glyph::Settings))
                .child(if state.initialized {
                    "编辑本仓设置"
                } else {
                    "初始化 Git Flow"
                })
                .on_click(cx.listener(|s, _, w, cx| s.edit_gitflow(None, w, cx))),
        );
        if state.initialized {
            for (kind, key) in
                FlowKind::ALL
                    .into_iter()
                    .zip(["flow-feature", "flow-release", "flow-hotfix"])
            {
                buttons = buttons.child(
                    btn(key, p, true)
                        .child(glyph(Glyph::Add))
                        .child(format!("开始{}", kind.label()))
                        .on_click(
                            cx.listener(move |s, _, w, cx| s.edit_gitflow(Some(kind), w, cx)),
                        ),
                );
            }
        }
        card = card.child(buttons);
        if let Some((kind, suffix)) = state.current() {
            let note = if kind == FlowKind::Feature {
                format!("快进开发分支 {}，不创建标签。", config.develop)
            } else {
                format!(
                    "快进生产与开发分支，创建本地轻量标签 {}{suffix}。",
                    config.version_tag
                )
            };
            let ready = state.clone();
            card = card.child(
                row()
                    .gap_3()
                    .child(
                        primary("flow-finish", p)
                            .child(format!("预览结束{}分支", kind.label()))
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.start_plan(
                                    Intent::GitFlow(ready.clone(), FlowAction::Finish),
                                    w,
                                    cx,
                                )
                            })),
                    )
                    .child(div().flex_1().text_color(rgb(p.dim)).child(note)),
            );
        }
        card.child(div().text_size(px(12.)).text_color(rgb(p.dim)).child(
            "操作前请确认工作区和索引干净。如果 Git 只完成了部分步骤，请刷新核对本地引用与配置，程序不会强制回退。"
        ))
    }
}
