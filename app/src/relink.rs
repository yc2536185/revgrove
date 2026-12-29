//! Relink saved catalog entries. No worktree repair, move or Git write.
use super::*;
use crate::checkout_guard::RegistrationHold;
use model::{Plan, Range, STALE};
use revgrove_git::journal::{Request as JournalRequest, Task};
use target::Target;

#[path = "relink/model.rs"]
mod model;
#[path = "relink/target.rs"]
mod target;
#[cfg(test)]
#[path = "relink/tests.rs"]
mod tests;
#[path = "relink/view.rs"]
mod view;

struct Review {
    target: Target,
    plan: Plan,
}

#[derive(Default)]
pub(super) struct Dialog {
    range: Range,
    review: Option<Review>,
}

impl Dialog {
    pub(super) fn blocked(&self) -> bool {
        self.review.as_ref().is_some_and(|r| r.plan.blocked())
    }
}

impl Shell {
    pub(super) fn begin_relink(&mut self, old: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        self.prompt(Form::Relocate(old), w, cx)
    }

    fn relink_all_available(&self) -> bool {
        !self.transient
            && !self.demo_only
            && !self.actions.readonly
            && self.settings.error.is_none()
    }

    fn edit_relink(&mut self, ticket: u64, range: Range, w: &mut Window, cx: &mut Context<Self>) {
        if range == Range::All && !self.relink_all_available() {
            return;
        }
        let Some(p) = self.dashboard.prompt.as_mut().filter(|p| {
            matches!(p.form, Form::Relocate(_))
                && p.request.generation == ticket
                && p.progress.is_none()
                && !p.primary.read(cx).is_composing()
        }) else {
            return;
        };
        self.next += 1;
        p.request.next();
        p.request.generation = self.next;
        p.relink = Dialog {
            range,
            review: None,
        };
        p.finished = false;
        p.error.clear();
        p.primary.focus_handle(cx).focus(w, cx);
        p.primary.update(cx, |field, cx| field.select_all(w, cx));
        cx.notify();
    }

    pub(super) fn check_relink(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let available = self.relink_all_available();
        let Some(p) = self.dashboard.prompt.as_mut() else {
            return;
        };
        let Form::Relocate(old) = p.form.clone() else {
            return;
        };
        let range = p.relink.range;
        if p.progress.is_some()
            || p.relink.blocked()
            || p.primary.read(cx).is_composing()
            || (range == Range::All && !available)
        {
            return;
        }
        let path = match catalog::profile::folder(&p.primary.read(cx).content) {
            Ok(Some(path)) => path,
            _ => {
                p.error = "请选择新的仓库根目录（绝对路径）".into();
                cx.notify();
                return;
            }
        };
        let book = &self.settings.library;
        let source = (
            book.current,
            book.active().name.clone(),
            book.active().get(&old).cloned(),
            self.dashboard.request.generation,
        );
        let confirm = p.relink.review.is_some();
        p.progress = Some((0, 0));
        p.error.clear();
        self.next += 1;
        p.request.next();
        let ticket = self.next;
        p.request.generation = ticket;
        let cancel = p.request.token.clone();
        self.focus.focus(w, cx);
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    JournalRequest::new(0, Task::Overview)
                        .run(|| target::inspect(crate::runtime::git(), old, path, confirm, &cancel))
                })
                .await;
            let _ = this.update_in(cx, |s, w, cx| {
                let Some(p) = s.dashboard.prompt.as_mut().filter(|p| {
                    p.request.generation == ticket
                        && p.progress.is_some()
                        && matches!(p.form, Form::Relocate(_))
                }) else {
                    return;
                };
                p.progress = None;
                let book = &s.settings.library;
                let result = result.and_then(|(target, hold)| {
                    if source.0 != book.current
                        || source.1 != book.active().name
                        || source.2.as_ref() != book.active().get(&target.old)
                        || source.3 != s.dashboard.request.generation
                        || !matches!(&p.form,Form::Relocate(old) if old == &target.old)
                        || p.relink.range != range
                        || p.relink.review.is_some() != confirm
                        || catalog::profile::folder(&p.primary.read(cx).content)?.as_ref()
                            != Some(&target.requested)
                    {
                        return Err(STALE.into());
                    }
                    Ok((target, hold))
                });
                if let Err(error) =
                    result.and_then(|(target, hold)| s.finish_relink(target, hold, w, cx))
                {
                    if let Some(p) = s.dashboard.prompt.as_mut() {
                        p.finished = false;
                        p.relink.review = None;
                        p.error = error;
                        p.primary.focus_handle(cx).focus(w, cx);
                        p.primary.update(cx, |field, cx| field.select_all(w, cx));
                    }
                    trace(s.startup, "relink-rejected");
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn finish_relink(
        &mut self,
        target: Target,
        hold: Option<RegistrationHold>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let available = self.relink_all_available();
        let drafts = [true, false].map(|source| {
            self.has_draft_at(|path, owner| target.draft_matches(path, owner, source), cx)
        });
        let p = self.dashboard.prompt.as_mut().ok_or(STALE)?;
        let range = p.relink.range;
        if self.actions.busy
            || self.session_warning.is_some()
            || self.draft_review.is_some()
            || (range == Range::All && !available)
        {
            return Err(STALE.into());
        }
        let Some(previous) = p.relink.review.take() else {
            let plan = Plan::read(&self.settings, &self.tabs, &target, range, drafts)?;
            let blocked = plan.blocked();
            if blocked && range == Range::Current {
                return Err(plan
                    .rows
                    .iter()
                    .flat_map(|r| r.issues.iter().copied())
                    .collect::<Vec<_>>()
                    .join("。"));
            }
            p.relink.review = Some(Review { target, plan });
            p.finished = true;
            trace(
                self.startup,
                if blocked {
                    "relink-rejected"
                } else {
                    "relink-reviewed"
                },
            );
            return Ok(());
        };
        if previous.target != target {
            return Err(
                "预览后原目录、目标身份、分支、HEAD 或 Git 指针已变化，请重新核对。".into(),
            );
        }
        let hold = hold.ok_or(STALE)?;
        previous.plan.publish(
            &mut self.settings,
            &self.tabs,
            drafts,
            &target,
            &hold,
            self.transient,
        )?;
        drop(hold);
        let count = previous.plan.rows.len();
        self.dismiss_prompt(w, cx);
        if let Some((slot, _)) = previous.plan.cold {
            self.next += 1;
            let mut next = Tab::new(self.next, target.repo.root.clone(), false);
            next.diff.use_defaults(&self.settings.choices);
            next.root_only = true;
            next.offline = Some(Binding::Known(target.repo));
            let prior = std::mem::replace(&mut self.tabs[slot], next);
            self.retire_tab(prior);
            self.watch
                .retain(&self.tabs.iter().map(|t| t.id).collect::<Vec<_>>());
            if slot == self.active && self.overview {
                self.dashboard.pending_tab = Some(self.next);
            }
        }
        self.dashboard.picks.clear();
        self.dashboard.filter = Filter::All;
        self.dashboard.selected_group = None;
        self.dashboard.input.update(cx, |e, cx| e.reset(w, cx));
        self.dashboard.query.clear();
        self.dashboard.scroll_to_start();
        self.reload_dashboard();
        self.notice = format!("已更新 {count} 个工作空间中的仓库位置，磁盘文件保持原样");
        trace(self.startup, "relink-complete");
        Ok(())
    }
}
