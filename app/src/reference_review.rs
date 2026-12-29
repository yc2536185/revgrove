//! Local branch and tag maintenance under the history inspector's modal
//! routing. Every write uses a freshly checked, immutable operations plan.
use super::*;
use crate::review::{Review, ReviewId};
use revgrove_git::RefKind;
use revgrove_operations::{Operations, RefReviewAction, RefReviewPlan};
use std::collections::BTreeSet;

#[path = "reference_review_view.rs"]
mod view;

struct Item {
    name: String,
    oid: String,
    occupied: bool,
}

pub(super) struct Dialog {
    target: Option<String>,
    items: Vec<Item>,
    field: Entity<TextInput>,
    visible: Vec<usize>,
    selected: BTreeSet<usize>,
    checked: BTreeSet<usize>,
    list: UniformListScrollHandle,
    plan: Option<Review<RefReviewPlan>>,
    pending: bool,
    done: bool,
    error: String,
}

enum Job {
    Preview(RefReviewAction),
    Apply(Arc<RefReviewPlan>),
    Restore(Arc<RefReviewPlan>),
}

impl Dialog {
    fn approved(&self) -> bool {
        !self.pending
            && !self.done
            && self
                .plan
                .as_ref()
                .is_some_and(|p| !p.records().is_empty() && self.checked.len() == p.records().len())
    }

    fn request(&self, shown: Option<ReviewId>) -> Option<Job> {
        if self.pending {
            return None;
        }
        if let Some(review) = &self.plan {
            let plan = review.confirm(shown)?;
            return if self.done && !plan.restoring() {
                Some(Job::Restore(plan))
            } else if self.approved() {
                Some(Job::Apply(plan))
            } else {
                None
            };
        }
        if shown.is_some() {
            return None;
        }
        let pick = |&i: &usize| {
            self.items
                .get(i)
                .filter(|r| !r.occupied)
                .map(|item| (item.name.clone(), item.oid.clone()))
        };
        if self.selected.is_empty() {
            return None;
        }
        let action = if let Some(to) = &self.target {
            if self.selected.len() != 1 {
                return None;
            }
            let (branch, from) = pick(self.selected.first()?)?;
            RefReviewAction::Move {
                branch,
                from,
                to: to.clone(),
            }
        } else {
            RefReviewAction::DeleteTags(self.selected.iter().map(pick).collect::<Option<Vec<_>>>()?)
        };
        Some(Job::Preview(action))
    }
}

impl Shell {
    pub(crate) fn open_branch_move(
        &mut self,
        target_oid: String,
        branch: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.begin_ref_review(Some(target_oid), branch.into_iter().collect(), w, cx);
    }
    pub(crate) fn open_tag_removal(
        &mut self,
        names: Vec<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.begin_ref_review(None, names, w, cx);
    }

    fn begin_ref_review(
        &mut self,
        target: Option<String>,
        names: Vec<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.actions.readonly || self.actions.busy || self.actions.page.is_some() {
            return;
        }
        let Some(t) = self.tabs.get(self.active).filter(|t| !t.demo) else {
            return;
        };
        let Some(repo) = t.repo.as_ref().filter(|r| !r.bare) else {
            return;
        };
        let branch = target.is_some();
        let kind = if branch { RefKind::Local } else { RefKind::Tag };
        let occupied = t
            .trees
            .iter()
            .filter_map(|r| r.branch.as_deref())
            .collect::<BTreeSet<_>>();
        let items = t
            .refs
            .iter()
            .filter(|r| r.kind == kind)
            .map(|r| Item {
                name: r.name.clone(),
                oid: r.id.clone(),
                occupied: branch && (r.current || occupied.contains(r.name.as_str())),
            })
            .collect::<Vec<_>>();
        let wanted = names.into_iter().collect::<BTreeSet<_>>();
        let mut selected = items
            .iter()
            .enumerate()
            .filter_map(|(i, r)| (!r.occupied && wanted.contains(&r.name)).then_some(i))
            .collect::<BTreeSet<_>>();
        let error = if selected.len() != wanted.len() {
            selected.clear();
            "预选引用已不存在或被工作树占用，请检查当前列表。"
        } else {
            ""
        };
        let field = TextInput::create(
            if branch {
                "筛选本地分支"
            } else {
                "筛选本地标签"
            },
            cx,
        );
        let mut panel = Inspector::new(
            t.id,
            target
                .clone()
                .or_else(|| repo.head.clone())
                .unwrap_or_default(),
            VecDeque::new(),
        );
        panel.review = Some(Box::new(Dialog {
            target,
            visible: (0..items.len()).collect(),
            items,
            selected,
            field: field.clone(),
            checked: BTreeSet::new(),
            list: UniformListScrollHandle::new(),
            plan: None,
            pending: false,
            done: false,
            error: error.into(),
        }));
        self.relations = Some(panel);
        self.menu = None;
        cx.observe(&field, |s, f, cx| {
            let Some(d) = s
                .review_mut()
                .filter(|d| d.field == f && d.plan.is_none() && !d.pending)
            else {
                return;
            };
            if f.read(cx).is_composing() {
                return;
            }
            let term = f.read(cx).content.trim().to_lowercase();
            d.visible = d
                .items
                .iter()
                .enumerate()
                .filter_map(|(i, item)| item.name.to_lowercase().contains(&term).then_some(i))
                .collect();
            d.list.scroll_to_item(0, ScrollStrategy::Top);
            cx.notify();
        })
        .detach();
        field.focus_handle(cx).focus(w, cx);
        cx.notify();
    }

    fn review_mut(&mut self) -> Option<&mut Dialog> {
        self.relations.as_mut()?.review.as_deref_mut()
    }

    fn submit_ref_review(
        &mut self,
        shown: Option<ReviewId>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.actions.readonly || self.actions.busy {
            return;
        }
        let Some(panel) = &mut self.relations else {
            return;
        };
        let Some(d) = &mut panel.review else {
            return;
        };
        let Some(t) = self
            .tabs
            .get(self.active)
            .filter(|t| t.id == panel.tab && !t.demo)
        else {
            return;
        };
        let Some(repo) = t.repo.clone() else {
            return;
        };
        if d.field.read(cx).is_composing() {
            return;
        }
        let Some(job) = d.request(shown) else {
            return;
        };
        let writing = matches!(job, Job::Apply(_));
        let undo = matches!(&job,Job::Apply(p) if p.restoring());
        let label = if undo {
            "恢复本地引用"
        } else if d.target.is_some() {
            "移动未检出分支"
        } else {
            "批量删除本地标签"
        };
        d.error.clear();
        d.pending = true;
        self.actions.busy = writing;
        let tab = panel.tab;
        let token = panel.cancel.clone();
        let common = repo.common_dir.clone();
        self.focus.focus(w, cx);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let group =
                revgrove_git::journal::Request::new(tab, revgrove_git::journal::Task::Reference);
            let worker = token.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    group.run(|| {
                        let ops = Operations::new(&repo, &worker);
                        match job {
                            Job::Preview(action) => ops.ref_review_preview(action).map(Arc::new),
                            Job::Apply(plan) => ops.ref_review_execute(&plan).map(|_| plan),
                            Job::Restore(plan) => {
                                ops.ref_review_restore_preview(&plan).map(Arc::new)
                            }
                        }
                    })
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                if writing {
                    s.actions.busy = false;
                    s.activity.record_request(
                        Some(group),
                        label,
                        activity::Outcome::from_result(&result),
                    );
                    for t in &mut s.tabs {
                        if t.repo.as_ref().is_some_and(|r| r.common_dir == common) {
                            if t.id == tab {
                                t.refresh(&s.jobs);
                            } else {
                                t.stale = true;
                            }
                        }
                    }
                    s.notice = if result.is_ok() {
                        format!("{label}已完成，恢复引用已保留")
                    } else {
                        "本地引用更新未完成，请核对仓库状态".into()
                    };
                    cx.notify();
                }
                if token.is_cancelled() {
                    return;
                }
                let Some(d) = s.review_mut() else {
                    return;
                };
                d.pending = false;
                d.checked.clear();
                d.list = UniformListScrollHandle::new();
                let event = match result {
                    Ok(plan) => {
                        let restore = plan.restoring();
                        d.plan = Some(Review::new(plan));
                        d.done = writing;
                        match (writing, restore) {
                            (true, false) => "ref-review-applied",
                            (true, true) => "ref-review-restored",
                            (false, false) => "ref-review-ready",
                            (false, true) => "ref-review-restore-ready",
                        }
                    }
                    Err(err) => {
                        d.error = err.to_string();
                        if writing {
                            d.plan = None;
                            d.done = false;
                            d.selected.clear();
                        }
                        "ref-review-error"
                    }
                };
                trace(s.startup, event);
                cx.notify();
            });
        })
        .detach();
    }
}
