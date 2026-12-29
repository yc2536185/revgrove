//! Explicit, profile-owner-only commit message copy. The commit operation
//! and in-memory exit guard do not consume or update this file.
use super::*;
use revgrove_git::CancelToken;
#[path = "commit_copy/store.rs"]
mod store;
#[path = "commit_copy/view.rs"]
mod view;
use store::{Action, Done, Part, Preview};

const CHANGED: &str = "本次提交窗口或输入已经变化。请返回后重新查看副本。";

enum Stage {
    Reading,
    Ready(Arc<Preview>),
    Applying(Action),
    Finished(&'static str),
    Failed(&'static str),
}

enum Job {
    Inspect,
    Apply(Arc<Preview>, Action),
}

enum Reply {
    Inspected(Arc<Preview>),
    Applied(Done),
}

pub(super) struct Panel {
    tab: u64,
    dialog: u64,
    field: Entity<TextInput>,
    raw: SharedString,
    profile: PathBuf,
    repo: Repository,
    token: CancelToken,
    stage: Stage,
    part: Part,
    confirm: Option<Action>,
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.token.cancel();
    }
}

impl Panel {
    fn writing(&self) -> bool {
        matches!(
            self.stage,
            Stage::Applying(Action::Save | Action::Remove(_) | Action::Reinstate)
        )
    }

    fn belongs_to(&self, shell: &Shell, cx: &App) -> bool {
        let a = &shell.actions;
        shell.commit_copy_available()
            && shell.settings.commit_copy_parent() == Some(self.profile.as_path())
            && self.dialog == a.check_id
            && self.field == a.input
            && self.raw == a.input.read(cx).content
            && !a.input.read(cx).is_composing()
            && shell.tabs.get(shell.active).is_some_and(|tab| {
                tab.id == self.tab
                    && tab
                        .repo
                        .as_ref()
                        .is_some_and(|r| r.same_checkout(&self.repo))
            })
    }

    fn permits(&self, action: Action) -> bool {
        let chosen = match action {
            Action::Fill(side) | Action::Remove(side) => side == self.part,
            Action::Save => self.part == Part::Current,
            Action::Reinstate => self.part == Part::Retained,
        };
        chosen && matches!(&self.stage, Stage::Ready(seen) if seen.allows(action, &self.raw))
    }
}

impl Shell {
    // Only checks live UI state. Do not even stat the storage path until
    // the user has clicked the entry point in the commit dialog.
    pub(super) fn commit_copy_available(&self) -> bool {
        let a = &self.actions;
        !self.transient
            && self._owner.is_some()
            && !a.readonly
            && !a.busy
            && a.page == Some(Op::Commit)
            && a.composer.is_none()
            && a.assistant.is_none()
            && self.settings.commit_copy_parent().is_some()
            && self.tabs.get(self.active).is_some_and(|t| {
                !t.demo
                    && t.repo.as_ref().is_some_and(|r| !r.bare)
                    && a.snapshot.is_some_and(|(id, _)| id == t.id)
                    && t.commit_draft.as_ref() == Some(&a.input)
            })
    }

    pub(super) fn open_commit_copy(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.commit_copy_available()
            || self.actions.copy_open()
            || self.actions.input.read(cx).is_composing()
        {
            return;
        }
        let tab = &self.tabs[self.active];
        let Some(repo) = tab.repo.clone() else { return };
        let Some(profile) = self.settings.commit_copy_parent() else {
            return;
        };
        self.actions.copy = Some(Panel {
            tab: tab.id,
            dialog: self.actions.check_id,
            field: self.actions.input.clone(),
            raw: self.actions.input.read(cx).content.clone(),
            repo,
            profile: profile.to_owned(),
            token: CancelToken::new(),
            stage: Stage::Reading,
            part: Part::Current,
            confirm: None,
        });
        self.input_menu = None;
        self.run_copy_job(Job::Inspect, w, cx);
    }

    fn back_from_copy(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = self.actions.copy.as_mut() else {
            return;
        };
        if panel.writing() {
            return;
        }
        if panel.confirm.take().is_none() {
            self.actions.copy = None;
            self.actions.input.focus_handle(cx).focus(w, cx);
        }
        cx.notify();
    }

    pub(super) fn commit_copy_keys(
        &mut self,
        key: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.actions.copy_open() {
            return false;
        }
        if key.keystroke.key == "escape" && !key.is_held {
            self.back_from_copy(w, cx);
        }
        // Neither accepting a disk change nor filling the editor may be
        // combined with Ctrl+Enter or an auto-repeated keyboard event.
        true
    }

    pub(super) fn guard_commit_copy(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.actions.copy.as_ref().is_some_and(Panel::writing) {
            trace(self.startup, "commit-copy-close-blocked");
            return true;
        }
        self.actions.copy = None;
        self.actions.input.focus_handle(cx).focus(w, cx);
        // Continue the existing draft / session guards. Saving a copy is
        // never an approval to discard the in-memory editor.
        false
    }

    fn switch_copy_part(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = &mut self.actions.copy
            && matches!(&p.stage, Stage::Ready(seen) if seen.retained())
            && p.confirm.is_none()
        {
            p.part = match p.part {
                Part::Current => Part::Retained,
                Part::Retained => Part::Current,
            };
            cx.notify();
        }
    }

    fn choose_copy_action(&mut self, action: Action, cx: &mut Context<Self>) {
        if let Some(p) = &mut self.actions.copy
            && p.confirm.is_none()
            && p.permits(action)
        {
            p.confirm = Some(action);
            cx.notify();
        }
    }

    fn confirm_copy_action(&mut self, action: Action, w: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = &self.actions.copy else { return };
        let Stage::Ready(seen) = &p.stage else { return };
        if p.confirm != Some(action) || !p.permits(action) {
            return;
        }
        self.run_copy_job(Job::Apply(seen.clone(), action), w, cx);
    }

    fn run_copy_job(&mut self, job: Job, w: &mut Window, cx: &mut Context<Self>) {
        let valid = self
            .actions
            .copy
            .as_ref()
            .is_some_and(|p| p.belongs_to(self, cx));
        let Some(p) = &mut self.actions.copy else {
            return;
        };
        p.confirm = None;
        if !valid {
            p.stage = Stage::Failed(CHANGED);
            cx.notify();
            return;
        }
        p.stage = match &job {
            Job::Inspect => Stage::Reading,
            Job::Apply(_, action) => Stage::Applying(*action),
        };
        let profile = p.profile.clone();
        let repo = p.repo.clone();
        let raw = p.raw.clone();
        let token = p.token.clone();
        self.focus.focus(w, cx);
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let cancel = token.clone();
            let answer = cx
                .background_executor()
                .spawn(async move {
                    match job {
                        Job::Inspect => store::inspect(&repo, &profile, &cancel)
                            .map(|v| Reply::Inspected(Arc::new(v))),
                        Job::Apply(seen, action) => {
                            store::apply(&repo, &profile, &seen, action, &raw, &cancel)
                                .map(Reply::Applied)
                        }
                    }
                })
                .await;
            if token.is_cancelled() {
                return;
            }
            let _ = this.update_in(cx, |s, w, cx| {
                if token.is_cancelled() {
                    return;
                }
                let valid = s.actions.copy.as_ref().is_some_and(|p| p.belongs_to(s, cx));
                let Some(p) = &mut s.actions.copy else { return };
                let (stage, event) = match answer {
                    Ok(Reply::Applied(Done::Changed(message))) => {
                        (Stage::Finished(message), "commit-copy-changed")
                    }
                    _ if !valid => (Stage::Failed(CHANGED), "commit-copy-refused"),
                    Err(message) => (Stage::Failed(message), "commit-copy-refused"),
                    Ok(Reply::Inspected(seen)) => (Stage::Ready(seen), "commit-copy-ready"),
                    Ok(Reply::Applied(Done::Filled(text))) => {
                        s.actions
                            .input
                            .update(cx, |e, cx| e.replace_draft(&text, w, cx));
                        s.actions.copy = None;
                        s.actions.input.focus_handle(cx).focus(w, cx);
                        trace(s.startup, "commit-copy-filled");
                        cx.notify();
                        return;
                    }
                };
                p.stage = stage;
                trace(s.startup, event);
                cx.notify();
            });
        })
        .detach();
    }
}
