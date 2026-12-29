//! A separately confirmed, local suggestion can only replace the draft.
//! Checking the index before read, send and apply prevents accidental reuse
//! after an external change. The actual commit still uses its own approval.
use super::*;
use revgrove_git::{CancelToken, Repository};
use revgrove_operations::IndexSnapshot;
#[path = "local_inference.rs"]
mod inference;
#[path = "model_draft_view.rs"]
mod view;
use inference::{Prompt, Target};

pub(super) struct Panel {
    fields: [Entity<TextInput>; 3],
    owner: u64,
    expected: IndexSnapshot,
    include_patch: bool,
    pending: Option<CancelToken>,
    prompt: Option<Prompt>,
    reply: Option<String>,
    error: String,
    scroll: ScrollHandle,
}
impl Panel {
    fn composing(&self, cx: &App) -> bool {
        self.fields.iter().any(|f| f.read(cx).is_composing())
    }
    fn idle(&self) -> bool {
        self.pending.is_none() && self.prompt.is_none()
    }
}
impl DialogState {
    // Do not expose the staged patch in the draft shelf. Only the author's
    // notes and an as-yet unaccepted answer are unsaved editor content.
    pub(crate) fn model_text(&self, cx: &App) -> Option<SharedString> {
        let d = self
            .assistant
            .as_ref()
            .filter(|_| self.page == Some(Commit))?;
        let notes = &d.fields[2].read(cx).content;
        match (notes.trim().is_empty(), d.reply.as_ref()) {
            (true, None) => None,
            (false, None) => Some(notes.clone()),
            (true, Some(reply)) => Some(reply.clone().into()),
            (false, Some(reply)) => {
                Some(format!("补充说明\n{notes}\n\n待采用的草稿\n{reply}").into())
            }
        }
    }
    pub(crate) fn model_focus(&self, cx: &App) -> Option<FocusHandle> {
        self.assistant
            .as_ref()
            .filter(|a| a.idle())
            .map(|a| a.fields[2].focus_handle(cx))
    }
}
impl Drop for Panel {
    fn drop(&mut self) {
        if let Some(t) = self.pending.take() {
            t.cancel()
        }
    }
}

enum Job {
    Preview(Target, String, bool),
    Generate(Prompt),
    Apply(String),
}
enum ResultPage {
    Preview(Prompt),
    Generated(String),
    Draft(String),
}
fn perform(
    job: Job,
    repo: &Repository,
    expected: &IndexSnapshot,
    token: &CancelToken,
) -> Result<ResultPage, String> {
    let ops = Operations::new(repo, token);
    let check = || -> Result<(), String> {
        if token.is_cancelled() {
            return Err("已取消".into());
        }
        if ops.index_snapshot().as_ref() != Ok(expected) {
            return Err("HEAD 或暂存区已改变。关闭提交窗口、刷新后再试。".into());
        }
        Ok(())
    };
    check()?;
    let value = match job {
        Job::Preview(target, notes, patch) => {
            let text = repo.draft_input(patch, token).map_err(|e| match e.kind {
                revgrove_git::ErrorKind::InvalidInput => e.message,
                _ => "读取暂存内容失败，未准备请求".into(),
            })?;
            ResultPage::Preview(Prompt::new(target, &text, &notes, patch)?)
        }
        Job::Generate(prompt) => ResultPage::Generated(prompt.request(token)?),
        Job::Apply(draft) => ResultPage::Draft(draft),
    };
    check()?;
    Ok(value)
}

impl Shell {
    pub(crate) fn open_model_draft(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let a = &mut self.actions;
        if a.busy
            || a.readonly
            || a.input.read(cx).is_composing()
            || a.page != Some(Op::Commit)
            || a.composer.is_some()
            || a.assistant.is_some()
        {
            return;
        }
        let Some(tab) = self
            .tabs
            .get(self.active)
            .filter(|t| !t.demo && t.repo.is_some())
        else {
            return;
        };
        let Some(expected) = a.approval.clone() else {
            return;
        };
        let (port, model) = a.last_local_model.clone().unwrap_or_default();
        let fields = [
            TextInput::prefilled("端口", &port, 1, cx),
            TextInput::prefilled("服务中的本地模型名称", &model, 1, cx),
            TextInput::with_rows("可选。简述此次变更原因，不要填入密码、密钥或令牌", 2, cx),
        ];
        fields[0].focus_handle(cx).focus(w, cx);
        a.assistant = Some(Panel {
            fields,
            owner: tab.id,
            expected,
            include_patch: false,
            pending: None,
            prompt: None,
            reply: None,
            error: String::new(),
            scroll: Default::default(),
        });
        trace(self.startup, "draft-local-open");
        cx.notify()
    }
    fn close_model_draft(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.actions.assistant = None;
        self.actions.input.focus_handle(cx).focus(w, cx);
        cx.notify();
    }
    fn revise_model_draft(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.actions.assistant.as_mut() else {
            return;
        };
        if p.pending.is_some() {
            return;
        }
        p.prompt = None;
        p.reply = None;
        p.error.clear();
        p.scroll = Default::default();
        p.fields[1].focus_handle(cx).focus(w, cx);
        cx.notify()
    }
    pub(super) fn model_draft_keys(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(panel) = &self.actions.assistant else {
            return false;
        };
        if panel.composing(cx) {
            return true;
        }
        match event.keystroke.key.as_str() {
            "escape" if !event.is_held => self.close_model_draft(w, cx),
            "tab" if panel.idle() => {
                let fields = &panel.fields;
                let previous = fields.iter().position(|f| f.focus_handle(cx).is_focused(w));
                let next = if event.keystroke.modifiers.shift {
                    (previous.unwrap_or(0) + 2) % 3
                } else {
                    (previous.unwrap_or(2) + 1) % 3
                };
                fields[next].focus_handle(cx).focus(w, cx);
            }
            _ => {}
        }
        true
    }
    fn model_work(&mut self, stage: Step, w: &mut Window, cx: &mut Context<Self>) {
        let a = &mut self.actions;
        let Some(panel) = a.assistant.as_mut() else {
            return;
        };
        if panel.pending.is_some()
            || panel.composing(cx)
            || a.busy
            || a.readonly
            || a.page != Some(Op::Commit)
            || a.approval.as_ref() != Some(&panel.expected)
        {
            return;
        }
        let Some(repo) = self
            .tabs
            .get(self.active)
            .filter(|t| t.id == panel.owner)
            .and_then(|t| t.repo.clone())
        else {
            return;
        };
        let job = match stage {
            Step::Prepare if panel.idle() => {
                let port = &panel.fields[0].read(cx).content;
                let model = &panel.fields[1].read(cx).content;
                match Target::parse(port, model) {
                    Ok(target) => Job::Preview(
                        target,
                        panel.fields[2].read(cx).content.to_string(),
                        panel.include_patch,
                    ),
                    Err(e) => {
                        panel.error = e;
                        cx.notify();
                        return;
                    }
                }
            }
            Step::Send if panel.reply.is_none() => {
                let Some(prompt) = panel.prompt.clone() else {
                    return;
                };
                a.last_local_model =
                    Some((prompt.target.port.to_string(), prompt.target.model.clone()));
                Job::Generate(prompt)
            }
            Step::Apply => {
                let Some(reply) = panel.reply.clone() else {
                    return;
                };
                Job::Apply(reply)
            }
            _ => return,
        };
        panel.error.clear();
        let cancel = CancelToken::new();
        let token = cancel.clone();
        let expected = panel.expected.clone();
        let owner = panel.owner;
        let group =
            revgrove_git::journal::Request::new(owner, revgrove_git::journal::Task::Preview);
        let (tx, rx) = async_channel::bounded(1);
        if std::thread::Builder::new()
            .name("local-commit-draft".into())
            .spawn(move || {
                let result = group.run(|| perform(job, &repo, &expected, &token));
                let _ = tx.try_send(result);
            })
            .is_err()
        {
            panel.error = "无法启动本机请求线程".into();
            cx.notify();
            return;
        }
        panel.pending = Some(cancel.clone());
        if matches!(stage, Step::Send) {
            trace(self.startup, "draft-local-request")
        }
        self.focus.focus(w, cx);
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let result = rx
                .recv()
                .await
                .unwrap_or_else(|_| Err("本机请求已终止".into()));
            if cancel.is_cancelled() {
                return;
            }
            let _ = this.update_in(cx, |s, w, cx| {
                let Some(p) = s.actions.assistant.as_mut() else {
                    return;
                };
                if p.owner != owner
                    || s.tabs.get(s.active).is_none_or(|t| t.id != owner)
                    || cancel.is_cancelled()
                {
                    return;
                }
                p.pending = None;
                p.scroll = Default::default();
                match result {
                    Ok(ResultPage::Preview(prompt)) => {
                        p.prompt = Some(prompt);
                        trace(s.startup, "draft-local-preview");
                    }
                    Ok(ResultPage::Generated(text)) => {
                        p.reply = Some(text);
                        trace(s.startup, "draft-local-ready");
                    }
                    Ok(ResultPage::Draft(text)) => {
                        s.close_model_draft(w, cx);
                        s.actions
                            .input
                            .update(cx, |e, cx| e.replace_draft(&text, w, cx));
                        trace(s.startup, "draft-local-applied");
                    }
                    Err(e) => {
                        p.error = e;
                        trace(s.startup, "draft-local-refused");
                    }
                }
                cx.notify()
            });
        })
        .detach()
    }
}

#[derive(Clone, Copy)]
enum Step {
    Prepare,
    Send,
    Apply,
}
