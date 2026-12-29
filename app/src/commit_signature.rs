//! Signature status belongs to a single metadata request. Never retain a
//! supplied SSH key in repository settings, navigation history or logs.
use super::*;
use revgrove_git::{CancelToken, CommitSignature, SshVerification};

#[derive(Default)]
pub(super) struct Panel {
    input: Option<Entity<TextInput>>,
    pending: Option<CancelToken>,
    submitted: Option<SharedString>,
    outcome: Option<Result<SshVerification, ()>>,
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Panel {
    fn stop(&mut self) {
        if let Some(cancel) = self.pending.take() {
            cancel.cancel();
        }
        self.submitted = None;
    }

    fn status(&self) -> (&'static str, &'static str, &'static str) {
        use SshVerification::*;
        if self.pending.is_some() {
            return (
                "signature-pending",
                "SSH · 正在核验",
                "正在使用系统 OpenSSH 核验指定提交…",
            );
        }
        match self.outcome {
            Some(Ok(Matched)) => (
                "signature-matched",
                "SSH · 签名匹配",
                "签名与本次提供的公钥匹配。未核实签名者身份、邮箱、密钥归属或吊销状态。",
            ),
            Some(Ok(Failed)) => (
                "signature-failed",
                "SSH · 核验失败",
                "签名核验失败。请检查公钥是否正确、签名是否完整。",
            ),
            Some(Ok(ToolUnavailable)) => (
                "signature-unavailable",
                "SSH · 尚未核验",
                "系统 OpenSSH 不可用或不支持签名核验，未调用其他程序。",
            ),
            Some(Ok(InvalidKey)) => (
                "signature-invalid",
                "SSH · 尚未核验",
                "请输入单条 OpenSSH 公钥，支持 Ed25519、ECDSA 或 RSA。不要输入私钥或允许签名者规则。",
            ),
            Some(Ok(Unsupported)) => (
                "signature-unsupported",
                "SSH · 尚未核验",
                "该签名头与对象格式不匹配，或签名超出支持的范围。",
            ),
            Some(Err(())) => (
                "signature-error",
                "SSH · 尚未核验",
                "无法核对原始提交对象或准备独立临时目录。",
            ),
            None => (
                "signature-prompt",
                "SSH · 尚未核验",
                "核验只检查此提交与所提供公钥是否匹配。请自行确认公钥来源和身份。",
            ),
        }
    }

    pub(super) fn badge(&self, info: &CommitDetails, p: Colors, cx: &Context<Shell>) -> AnyElement {
        use CommitSignature::*;
        let (id, caption) = match info.signature {
            Unsigned => ("signature-unsigned", "未签名"),
            OpenPgp => ("signature-openpgp", "OpenPGP · 尚未核验"),
            X509 => ("signature-x509", "X.509 · 尚未核验"),
            Unknown => ("signature-unknown", "有签名头 · 格式未知"),
            Multiple => ("signature-multiple", "多个签名头 · 尚未核验"),
            Unavailable => ("signature-unreadable", "无法读取签名状态"),
            Ssh => {
                let (_, caption, help) = self.status();
                let id = info.oid.clone();
                return btn("signature-open", p, false)
                    .px_1()
                    .gap_1()
                    .tooltip(tip(help, p))
                    .child(badge(p, caption))
                    .child("核验…")
                    .on_click(cx.listener(move |s, _, w, cx| s.open_signature(&id, w, cx)))
                    .into_any_element();
            }
        };
        let id: ElementId = id.into();
        probe::instrument(badge(p, caption).id(id.clone()), &id)
            .tooltip(tip("仅检查原始提交头。不会调用仓库设置中的签名程序。", p))
            .into_any_element()
    }

    pub(super) fn view(&self, info: &CommitDetails, p: Colors, cx: &Context<Shell>) -> Option<Div> {
        let field = self.input.as_ref()?;
        let (status, _, message) = self.status();
        let id: ElementId = status.into();
        let key_id: ElementId = "signature-key".into();
        let ready = self.pending.is_none()
            && !field.read(cx).is_composing()
            && !field.read(cx).content.trim().is_empty();
        let title = bar(p)
            .gap_2()
            .child(
                btn("signature-back", p, false)
                    .child("返回详情")
                    .on_click(cx.listener(|s, _, w, cx| s.close_signature(w, cx))),
            )
            .child("SSH 提交签名")
            .child(badge(p, "仅本地核验"));
        let mut body = col()
            .id("signature-review")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_3()
            .gap_2()
            .child(cut().font_family("Consolas").child(info.oid.clone()))
            .child("填写已知的单条 OpenSSH 公钥。请勿输入私钥。")
            .child(
                row()
                    .gap_2()
                    .child(
                        probe::instrument(div().id(key_id.clone()), &key_id)
                            .flex()
                            .min_w_0()
                            .flex_1()
                            .child(input_field(field, p))
                            .on_key_down(cx.listener(|s, e: &KeyDownEvent, w, cx| {
                                if e.keystroke.key == "escape"
                                    && s.signature_panel()
                                        .and_then(|v| v.input.as_ref())
                                        .is_some_and(|f| !f.read(cx).is_composing())
                                {
                                    s.close_signature(w, cx)
                                }
                                cx.stop_propagation();
                            })),
                    )
                    .child(
                        primary(
                            if ready {
                                "signature-verify"
                            } else {
                                "signature-disabled"
                            },
                            p,
                        )
                        .child("核验签名")
                        .when(ready, |d| {
                            d.on_click(cx.listener(|s, _, w, cx| s.check_signature(w, cx)))
                        })
                        .when(!ready, |d| d.opacity(0.45)),
                    ),
            )
            .child(
                probe::instrument(div().id(id.clone()), &id)
                    .child(message)
                    .when(status == "signature-failed", |d| d.text_color(rgb(p.red))),
            );
        if self.pending.is_none() {
            body =
                body.child(div().text_color(rgb(p.dim)).text_size(px(12.)).child(
                    "不联网、不导入密钥，不使用仓库提供的程序或信任名单。关闭后清除所填公钥。",
                ));
        }
        Some(
            col()
                .flex_1()
                .min_h_0()
                .bg(rgb(p.bg))
                .child(title)
                .child(body),
        )
    }
}

impl Shell {
    fn signature_panel(&mut self) -> Option<&mut Panel> {
        Some(&mut self.tabs.get_mut(self.active)?.metadata.signature)
    }
    fn open_signature(&mut self, oid: &str, w: &mut Window, cx: &mut Context<Self>) {
        if !self.can_open() {
            return;
        }
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        if tab
            .details()
            .is_none_or(|info| info.oid != oid || info.signature != CommitSignature::Ssh)
        {
            return;
        }
        let input = TextInput::create("ssh-ed25519 AAAA…", cx);
        cx.observe(&input, |s, field, cx| {
            let Some(panel) = s
                .signature_panel()
                .filter(|p| p.input.as_ref() == Some(&field))
            else {
                return;
            };
            if panel
                .submitted
                .as_ref()
                .is_some_and(|old| old.as_ref() != field.read(cx).content.as_ref())
            {
                panel.stop();
                panel.outcome = None;
            }
            cx.notify();
        })
        .detach();
        input.focus_handle(cx).focus(w, cx);
        tab.metadata.signature = Default::default();
        tab.metadata.signature.input = Some(input);
        cx.notify();
    }
    fn close_signature(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(panel) = self.signature_panel() {
            panel.stop();
            panel.input = None;
        }
        self.focus.focus(w, cx);
        cx.notify();
    }
    fn check_signature(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        let Some(repo) = t.repo.clone() else { return };
        let Some(info) = t
            .details()
            .filter(|info| info.signature == CommitSignature::Ssh)
        else {
            return;
        };
        let oid = info.oid.clone();
        let tab = t.id;
        let panel = &mut t.metadata.signature;
        let Some(field) = panel.input.as_ref().map(|f| f.read(cx)) else {
            return;
        };
        if panel.pending.is_some() || field.is_composing() || field.content.trim().is_empty() {
            return;
        }
        let key = field.content.clone();
        let cancel = CancelToken::new();
        panel.pending = Some(cancel.clone());
        panel.outcome = None;
        panel.submitted = Some(key.clone());
        self.focus.focus(w, cx);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let id = oid.clone();
            let worker = cancel.clone();
            let outcome = cx
                .background_executor()
                .spawn(async move { repo.verify_ssh_commit(&id, &key, &worker).map_err(|_| ()) })
                .await;
            if cancel.is_cancelled() {
                return;
            }
            let _ = this.update(cx, |s, cx| {
                if let Some(t) = s
                    .tabs
                    .iter_mut()
                    .find(|t| t.id == tab && t.metadata.id == oid)
                    && !cancel.is_cancelled()
                {
                    let panel = &mut t.metadata.signature;
                    panel.pending = None;
                    panel.outcome = Some(outcome);
                    cx.notify();
                }
            });
        })
        .detach();
    }
}
