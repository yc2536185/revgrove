//! Move one open tab between saved workspaces. No checkout files, references
//! or index entries are moved. An unsuccessful save leaves the live tab intact.
use super::*;
use model::{Origin, Placement, TransferGuard};
use revgrove_git::journal::{Request as JournalRequest, Task};
mod model;
#[cfg(test)]
mod tests;
mod view;

struct Review {
    placement: Placement,
    repo: Repository,
    guard: TransferGuard,
}

pub(super) struct Dialog {
    from: Origin,
    choices: Vec<(usize, String)>,
    selected: usize,
    scroll: UniformListScrollHandle,
    review: Option<Review>,
    pending: bool,
    request: Request,
    error: String,
}

impl Drop for Dialog {
    fn drop(&mut self) {
        self.request.token.cancel();
    }
}

impl Shell {
    pub(crate) fn offers_tab_transfer(&self, tab: &Tab) -> bool {
        !self.actions.busy && self.has_tab_transfer_slot(tab)
    }

    pub(crate) fn has_tab_transfer_slot(&self, tab: &Tab) -> bool {
        !self.transient
            && !self.actions.readonly
            && !self.demo_only
            && !tab.demo
            && !self.pinned(tab)
            && self.settings.library.spaces.len() > 1
    }

    fn transfer_origin(&self, id: u64, cx: &App) -> Result<Origin, String> {
        let tab = self
            .tabs
            .iter()
            .find(|t| t.id == id)
            .ok_or("标签已关闭。")?;
        if !self.offers_tab_transfer(tab) {
            return Err("请在可保存的主窗口选择未固定的标签，等待当前操作完成。".into());
        }
        if let Some(error) = &self.settings.error {
            return Err(format!("当前会话无法保存。{error}"));
        }
        let field = tab
            .commit_draft
            .as_ref()
            .or_else(|| self.dashboard.drafts.peek_for(tab));
        let draft = if let Some(input) = field {
            let editor = input.read(cx);
            if editor.is_composing() || (tab.commit_draft.is_some() && tab.bound_repo().is_none()) {
                return Err("草稿仍在输入或尚未核对归属，请先返回原标签。".into());
            }
            Some((input.entity_id(), editor.content.clone()))
        } else {
            None
        };
        Origin::read(&self.settings.library, &self.tabs, self.active, id, draft)
    }

    pub(crate) fn begin_tab_transfer(&mut self, id: u64, w: &mut Window, cx: &mut Context<Self>) {
        if !self.can_open() {
            return;
        }
        let from = match self.transfer_origin(id, cx) {
            Ok(from) => from,
            Err(error) => {
                self.notice = error;
                trace(self.startup, "tab-transfer-blocked");
                cx.notify();
                return;
            }
        };
        let book = &self.settings.library;
        let choices = book
            .spaces
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != book.current)
            .map(|(i, space)| (i, space.name.clone()))
            .collect();
        self.next += 1;
        self.dashboard.transfer = Some(Dialog {
            from,
            choices,
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            review: None,
            pending: false,
            request: Request {
                generation: self.next,
                token: CancelToken::new(),
            },
            error: String::new(),
        });
        self.focus.focus(w, cx);
        trace(self.startup, "tab-transfer-opened");
        cx.notify();
    }

    fn current_placement(&self, d: &Dialog, cx: &App) -> Result<Placement, String> {
        let from = self.transfer_origin(d.from.id, cx)?;
        let (to, name) = d.choices.get(d.selected).ok_or("请选择目标工作空间。")?;
        if from != d.from
            || self
                .settings
                .library
                .spaces
                .get(*to)
                .is_none_or(|target| target.name != *name)
        {
            return Err("标签、草稿或工作空间已变化，请取消并重新打开。".into());
        }
        Placement::plan(&self.settings.library, from, *to)
    }

    fn check_transfer(
        &mut self,
        generation: u64,
        confirm: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(d) = self.dashboard.transfer.as_ref().filter(|d| {
            !d.pending && d.request.generation == generation && d.review.is_some() == confirm
        }) else {
            return;
        };
        let placement = self.current_placement(d, cx).and_then(|current| {
            if d.review
                .as_ref()
                .is_some_and(|old| old.placement != current)
            {
                Err("目标空间已变化，请重新核对。".to_owned())
            } else {
                Ok(current)
            }
        });
        let d = self.dashboard.transfer.as_mut().unwrap();
        self.next += 1;
        let ticket = self.next;
        d.request.generation = ticket;
        let placement = match placement {
            Ok(p) => p,
            Err(error) => {
                d.error = error;
                d.review = None;
                trace(self.startup, "tab-transfer-blocked");
                cx.notify();
                return;
            }
        };
        d.pending = true;
        d.error.clear();
        let token = d.request.token.clone();
        let path = placement.from.item.path.clone();
        let binding = placement.from.binding.clone();
        let id = placement.from.id;
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    JournalRequest::new(id, Task::Metadata)
                        .run(|| model::inspect(&path, &binding, &token))
                })
                .await;
            let _ = this.update_in(cx, |s, w, cx| {
                s.finish_transfer(ticket, placement, result, w, cx);
            });
        })
        .detach();
    }

    fn finish_transfer(
        &mut self,
        ticket: u64,
        placement: Placement,
        result: Result<(Repository, TransferGuard), String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .dashboard
            .transfer
            .as_ref()
            .is_none_or(|d| !d.pending || d.request.generation != ticket)
        {
            return;
        }
        let mut d = self.dashboard.transfer.take().unwrap();
        d.pending = false;
        let checked = result.and_then(|(repo, guard)| {
            if !self.can_open() || self.current_placement(&d, cx)? != placement {
                return Err("标签或工作空间已变化，未移动。请重新核对。".into());
            }
            placement.verify(&self.settings.library, &repo)?;
            if let Some(previous) = &d.review {
                if previous.repo != repo
                    || previous.placement != placement
                    || previous.guard != guard
                {
                    return Err("预览后工作树、索引、分支、HEAD 或目标空间已变化，未移动。".into());
                }
                let mut next = placement.candidate(&self.settings.library, &self.tabs)?;
                let dest = &mut next.spaces[placement.to];
                dest.checkouts.remember(&repo);
                if dest.checkouts.binding(&repo.root).is_none() {
                    return Err("无法保留工作树身份，未移动标签。".into());
                }
                dest.resume_owners
                    .insert(repo.root.clone(), Binding::Known(repo.clone()));
                self.settings
                    .save_catalog_checked(next, || {
                        revgrove_operations::Operations::new(&repo, &d.request.token)
                            .check_idle()
                            .map_err(|e| std::io::Error::other(e.to_string()))?;
                        guard.check(&repo).map_err(std::io::Error::other)
                    })
                    .map_err(|e| format!("会话保存失败，来源标签与草稿已保留。{e}"))?;
            } else {
                guard.check(&repo)?;
            }
            Ok((repo, guard))
        });
        match checked {
            Ok(_) if d.review.is_some() => {
                // Retire the source and its watches only after persistence.
                // Normal close keeps the draft in the identity-checked Bank.
                self.close(placement.from.slot());
                self.notice = format!("已将标签移至「{}」，来源目录项仍保留", placement.name);
                trace(self.startup, "tab-transfer-complete");
                self.focus.focus(w, cx);
            }
            Ok((repo, guard)) => {
                d.review = Some(Review {
                    placement,
                    repo,
                    guard,
                });
                self.dashboard.transfer = Some(d);
                trace(self.startup, "tab-transfer-reviewed");
            }
            Err(error) => {
                d.error = error;
                d.review = None;
                self.dashboard.transfer = Some(d);
                trace(self.startup, "tab-transfer-blocked");
            }
        }
        cx.notify();
    }
}
