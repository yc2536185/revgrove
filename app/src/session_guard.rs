//! Avoid losing workspaces when a close races a second profile writer.
//! A copy never becomes the source for an automatic profile replacement.
use super::*;
use ui::*;

pub(crate) struct Warning {
    previous: Option<FocusHandle>,
    error: String,
    approved: Vec<draft_guard::Row>,
    copy: Option<PathBuf>,
}

impl Shell {
    pub(crate) fn warn_session_exit(
        &mut self,
        error: std::io::Error,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.input_menu = None;
        self.drag = 0;
        self.scroll_drag = None;
        self.session_warning = Some(Warning {
            previous: w.focused(cx),
            error: error.to_string(),
            approved: self.all_drafts(cx),
            copy: None,
        });
        self.focus.focus(w, cx);
        trace(self.startup, "session-save-blocked");
        cx.notify();
    }
    pub(crate) fn cancel_session_exit(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(warning) = self.session_warning.take() {
            self.notice = if warning.copy.is_some() {
                "已另存副本，当前会话仍未写入原文件".into()
            } else {
                "已取消关闭，当前会话尚未保存".into()
            };
            warning
                .previous
                .as_ref()
                .unwrap_or(&self.focus)
                .focus(w, cx);
            trace(self.startup, "session-exit-cancelled");
            cx.notify();
        }
    }
    fn copy_session(&mut self, cx: &mut Context<Self>) {
        let Some(warning) = self.session_warning.as_mut() else {
            return;
        };
        if warning.copy.is_some() {
            return;
        }
        match self.settings.save_copy() {
            Ok(path) => {
                warning.copy = Some(path);
                trace(self.startup, "session-copy-saved");
            }
            Err(error) => {
                warning.error = format!("副本保存失败 · {error}");
                trace(self.startup, "session-copy-failed");
            }
        }
        cx.notify();
    }
    fn finish_session(&mut self, retry: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(warning) = self.session_warning.take() else {
            return;
        };
        if let Some(focus) = warning.previous {
            focus.focus(w, cx)
        }
        // A late result must never be discarded on an earlier approval.
        if !self.pre_exit_checks(w, cx)
            || (self.all_drafts(cx) != warning.approved && self.show_drafts(true, w, cx))
        {
            cx.notify();
            return;
        }
        if retry {
            if !self.persist_on_exit(w, cx) {
                if let Some(new) = &mut self.session_warning {
                    new.copy = warning.copy;
                }
                return;
            }
            trace(self.startup, "session-save-retried");
        } else {
            self.cancel_tabs();
            trace(self.startup, "session-original-kept");
        }
        w.remove_window()
    }
    pub(crate) fn session_warning_view(&self, p: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        let warning = self.session_warning.as_ref()?;
        let copied = warning.copy.is_some();
        let title = if copied {
            "已保留本次会话的副本"
        } else {
            "会话未保存，已暂停关闭窗口"
        };
        let actions = row()
            .flex_wrap()
            .gap_2()
            .justify_end()
            .child(
                btn("session-exit-unsaved", p, false)
                    .text_color(rgb(if copied { p.accent } else { p.red }))
                    .child(if copied {
                        "保留副本并退出"
                    } else {
                        "不保存会话并退出"
                    })
                    .on_click(cx.listener(|s, _, w, cx| s.finish_session(false, w, cx))),
            )
            .child(div().flex_1())
            .child(
                btn("session-exit-cancel", p, false)
                    .child("取消关闭  Esc")
                    .on_click(cx.listener(|s, _, w, cx| s.cancel_session_exit(w, cx))),
            )
            .when(!copied, |r| {
                r.child(
                    btn("session-save-copy", p, false)
                        .child("另存副本")
                        .on_click(cx.listener(|s, _, _, cx| s.copy_session(cx))),
                )
            })
            .child(
                primary("session-exit-retry", p)
                    .child("重试保存并退出")
                    .on_click(cx.listener(|s, _, w, cx| s.finish_session(true, w, cx))),
            );
        let mut panel = col()
            .w(px(650.))
            .max_w(relative(0.92))
            .max_h(relative(0.9))
            .rounded_lg()
            .shadow_lg()
            .bg(rgb(p.panel))
            .border_1()
            .border_color(rgb(p.line))
            .gap_3()
            .p_5()
            .child(div().text_size(px(17.)).font_weight(FontWeight::SEMIBOLD).child(title))
            .child(
                cut().id("session-exit-error")
                    .text_color(rgb(p.red))
                    .child(warning.error.clone())
                    .tooltip(tip(warning.error.clone(),p)),
            )
            .child(div().child(
                "副本保存工作空间、标签页、偏好和恢复记录等会话信息。提交草稿和恢复点中的原文件不会写入副本。"
            ));
        if let Some(path) = &warning.copy {
            let value = path.display().to_string();
            let details = row()
                .gap_1()
                .child(
                    cut()
                        .id("session-copy-location")
                        .flex_1()
                        .min_w_0()
                        .text_color(rgb(p.dim))
                        .child(value.clone())
                        .tooltip(tip(value.clone(), p)),
                )
                .child(
                    btn("session-copy-path", p, false)
                        .child("复制路径")
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(value.clone()));
                        })),
                );
            panel = panel.child(
                col()
                    .bg(rgb(p.top))
                    .rounded_md()
                    .p_2()
                    .gap_1()
                    .child(cut().text_color(rgb(p.green)).child(label(path)))
                    .child(details),
            );
        } else {
            panel = panel.child(div().text_color(rgb(p.dim)).child(
                "可在原配置目录另存副本，或解除占用后重试。直接退出会丢失未保存的会话改动。",
            ));
        }
        Some(overlay(panel.child(actions)))
    }
}
