//! Never replace a draft or a tool result via a generic close/refresh.
//! Pending alternatives still require a separate, fresh Git write approval.
use super::*;

pub(super) enum Pending {
    Close,
    Reload(PathBuf),
    Window,
    CancelEdit,
    UndoResult,
    Tool,
    Alternative(Intent),
}

impl Pending {
    fn message(&self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            Self::Close => (
                "close",
                "放弃当前冲突草稿？",
                "关闭检查窗口会清除这个文件的逐块选择和自定义内容，工作区与暂存区保持不变。",
                "放弃并关闭",
            ),
            Self::Reload(_) => (
                "reload",
                "重新读取文件？",
                "重新读取会清除尚未写入的选择和编辑。工作区与暂存区保持不变。",
                "放弃并重读",
            ),
            Self::Window => (
                "window",
                "退出前放弃冲突草稿？",
                "本窗口中的选择、编辑和待复核结果尚未写入。退出后将无法恢复这些内容。",
                "放弃并退出",
            ),
            Self::CancelEdit => (
                "edit",
                "取消本次编辑？",
                "放弃输入框中的修改，恢复进入编辑前的选择或结果。",
                "放弃本次编辑",
            ),
            Self::UndoResult => (
                "result",
                "撤销整份编辑？",
                "将恢复逐块选择生成的初始结果，整份文件的手工修改会被清除。",
                "撤销整份编辑",
            ),
            Self::Tool => (
                "tool",
                "放弃外部合并结果？",
                "返回后将释放工具的临时副本，未写入的外部结果无法恢复。此前的逐块选择会保留。",
                "放弃外部结果",
            ),
            Self::Alternative(_) => (
                "other",
                "使用其他解决方式？",
                "已有逐块草稿。下一步仅检查新方案，取消确认仍可返回草稿。确认写入后将不再保留此前的逐块选择和自定义内容。",
                "检查其他方案",
            ),
        }
    }
}

impl Shell {
    pub(super) fn has_conflict_draft(&self) -> bool {
        self.conflict.as_ref().is_some_and(|i| {
            i.blocks.as_ref().is_some_and(block_tools::Draft::unsaved)
                || i.tool.as_ref().is_some_and(tool::Dialog::reviewing)
        })
    }

    pub(crate) fn guard_conflict_window(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.has_conflict_draft() {
            return false;
        }
        // A failed or cancellable proposal is not an approved write.
        // The window's busy check runs first and never cancels a write.
        if self.resolving_conflict() {
            self.plan = None;
        }
        self.ask_conflict(Pending::Window, w, cx);
        true
    }

    pub(super) fn ask_conflict(&mut self, next: Pending, w: &mut Window, cx: &mut Context<Self>) {
        let Some(i) = &mut self.conflict else { return };
        if self.actions.busy || self.plan.is_some() {
            return;
        }
        trace(
            self.startup,
            &format!("conflict-protect {}", next.message().0),
        );
        i.pending = Some(next);
        self.focus.focus(w, cx);
        cx.notify();
    }

    pub(super) fn close_conflict(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.has_conflict_draft() {
            self.ask_conflict(Pending::Close, w, cx);
        } else {
            self.conflict = None;
            self.focus.focus(w, cx);
            cx.notify();
        }
    }

    pub(super) fn drop_tool_result(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = &mut self.conflict {
            i.tool = None;
        }
        self.focus.focus(w, cx);
        trace(self.startup, "merge-tool-back");
        cx.notify();
    }

    pub(super) fn review_alternative(
        &mut self,
        intent: Intent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .conflict
            .as_ref()
            .and_then(|i| i.blocks.as_ref())
            .is_some_and(block_tools::Draft::unsaved)
        {
            self.ask_conflict(Pending::Alternative(intent), w, cx);
        } else {
            self.start_plan(intent, w, cx)
        }
    }

    pub(super) fn keep_conflict(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(i) = &mut self.conflict else { return };
        i.pending = None;
        if let Some(editor) = i.blocks.as_ref().and_then(block_tools::Draft::editor) {
            editor.focus_handle(cx).focus(w, cx);
        } else {
            self.focus.focus(w, cx);
        }
        trace(self.startup, "conflict-keep");
        cx.notify();
    }

    fn approve_conflict_action(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.actions.busy || self.external_merge_running() || self.plan.is_some() {
            return;
        }
        let Some(action) = self.conflict.as_mut().and_then(|i| i.pending.take()) else {
            return;
        };
        trace(
            self.startup,
            &format!("conflict-accept {}", action.message().0),
        );
        match action {
            Pending::Close => {
                self.conflict = None;
                self.focus.focus(w, cx);
            }
            Pending::Window => {
                self.conflict = None;
                if self.allow_close(w, cx) {
                    w.remove_window();
                }
                return;
            }
            Pending::Reload(path) => {
                self.conflict = None;
                self.inspect_conflict(path, w, cx);
            }
            Pending::CancelEdit | Pending::UndoResult => self.cancel_block_step(w, cx),
            Pending::Tool => self.drop_tool_result(w, cx),
            Pending::Alternative(intent) => self.start_plan(intent, w, cx),
        }
        cx.notify();
    }

    pub(super) fn conflict_warning(
        &self,
        pending: &Pending,
        p: Colors,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (_, title, info, button) = pending.message();
        let path = self
            .conflict
            .as_ref()
            .map(|ins| ins.path.display().to_string())
            .unwrap_or_default();
        overlay(
            col()
                .w(px(500.))
                .max_w(relative(0.9))
                .rounded_lg()
                .shadow_lg()
                .border_1()
                .border_color(rgb(p.line))
                .bg(rgb(p.panel))
                .p_4()
                .gap_3()
                .child(
                    div()
                        .text_size(px(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(cut().text_color(rgb(p.accent)).child(path))
                .child(div().text_color(rgb(p.dim)).child(info))
                .child(
                    row()
                        .justify_end()
                        .gap_2()
                        .child(
                            btn("conflict-discard", p, false)
                                .text_color(rgb(if matches!(pending, Pending::Alternative(_)) {
                                    p.accent
                                } else {
                                    p.red
                                }))
                                .child(button)
                                .on_click(
                                    cx.listener(|s, _, w, cx| s.approve_conflict_action(w, cx)),
                                ),
                        )
                        .child(
                            primary("conflict-keep", p)
                                .child("保留草稿   Esc")
                                .on_click(cx.listener(|s, _, w, cx| s.keep_conflict(w, cx))),
                        ),
                ),
        )
    }
}
