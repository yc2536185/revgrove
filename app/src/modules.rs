//! Local submodule and LFS inventory with explicit, separately confirmed writes.
mod object;
mod view;

use super::*;
use crate::review::{Review, ReviewId};
use revgrove_git::{
    CancelToken, LfsEntry, LfsObjectAction, LfsObjectPlan, LfsReport, LfsReview, Submodule,
    SubmoduleDiff, SyncProgress,
};
use revgrove_operations::{
    LfsAction, LfsPlan, Operations, SubmoduleAction, SubmoduleAdd, SubmoduleEdit, SubmodulePlan,
};
mod form;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    Submodules,
    Lfs,
}

enum Plan {
    Module(Box<SubmodulePlan>),
    Add(Box<SubmoduleAdd>),
    Edit(Box<SubmoduleEdit>),
    Lfs(Box<LfsPlan>),
    Object(Box<LfsObjectPlan>),
}

impl Plan {
    fn summary(&self) -> &str {
        match self {
            Self::Module(p) => p.summary(),
            Self::Add(p) => p.summary(),
            Self::Edit(p) => p.summary(),
            Self::Lfs(p) => p.summary(),
            Self::Object(p) => p.summary(),
        }
    }

    fn network(&self) -> bool {
        matches!(self, Self::Add(_))
            || matches!(self, Self::Module(p) if p.action() == SubmoduleAction::Checkout)
    }
}

struct Patch {
    staged: DiffDocument,
    working: DiffDocument,
    limited: bool,
}

impl Patch {
    fn from_diff(diff: SubmoduleDiff) -> Self {
        let mut limited = false;
        let mut parse = |mut bytes: Vec<u8>| {
            const LIMIT: usize = 2 * 1024 * 1024;
            if bytes.len() > LIMIT {
                bytes.truncate(LIMIT);
                limited = true;
            }
            DiffDocument::parse(bytes)
        };
        Self {
            staged: parse(diff.staged),
            working: parse(diff.worktree),
            limited,
        }
    }
}

enum Job {
    Load(Page),
    Diff(Arc<Submodule>),
    Open(Arc<Submodule>),
    Submodule(Arc<Submodule>, SubmoduleAction),
    Add(String, String, Option<String>),
    Edit(Arc<Submodule>, Option<String>, Option<String>),
    Lfs(LfsAction),
    Verify(LfsEntry),
    Object(LfsEntry, LfsObjectAction),
    Apply(Arc<Plan>),
}

enum Output {
    Modules(Vec<Arc<Submodule>>),
    Lfs(LfsReport),
    Verified(LfsReview),
    Open(PathBuf),
    Diff(Arc<Patch>),
    Review(Arc<Plan>),
    Applied(String),
}

impl Job {
    fn run(
        self,
        repo: Repository,
        cancel: &CancelToken,
        updates: async_channel::Sender<SyncProgress>,
    ) -> revgrove_git::Result<Output> {
        let ops = Operations::new(&repo, cancel);
        Ok(match self {
            Self::Load(Page::Submodules) => {
                Output::Modules(repo.submodules(cancel)?.into_iter().map(Arc::new).collect())
            }
            Self::Load(Page::Lfs) => Output::Lfs(repo.lfs_report(cancel)?),
            Self::Diff(entry) => Output::Diff(Arc::new(Patch::from_diff(
                repo.submodule_diff(&entry, cancel)?,
            ))),
            Self::Open(entry) => Output::Open(repo.open_submodule(&entry, cancel)?.root),
            Self::Submodule(entry, action) => Output::Review(Arc::new(Plan::Module(Box::new(
                ops.submodule_preview(&entry, action)?,
            )))),
            Self::Add(url, path, branch) => Output::Review(Arc::new(Plan::Add(Box::new(
                ops.submodule_add_preview(&url, &path, branch.as_deref())?,
            )))),
            Self::Edit(item, url, branch) => Output::Review(Arc::new(Plan::Edit(Box::new(
                ops.submodule_edit_preview(&item, url.as_deref(), branch.as_deref())?,
            )))),
            Self::Lfs(action) => {
                Output::Review(Arc::new(Plan::Lfs(Box::new(ops.lfs_preview(action)?))))
            }
            Self::Verify(item) => Output::Verified(repo.review_lfs_object(&item, cancel)?),
            Self::Object(item, action) => Output::Review(Arc::new(Plan::Object(Box::new(
                ops.lfs_object_preview(&item, action)?,
            )))),
            Self::Apply(plan) => {
                let message = match plan.as_ref() {
                    Plan::Module(p) => ops.submodule_execute(p, |event| {
                        let _ = updates.force_send(event);
                    })?,
                    Plan::Add(p) => ops.submodule_add_execute(p, |event| {
                        let _ = updates.force_send(event);
                    })?,
                    Plan::Edit(p) => ops.submodule_edit_execute(p)?,
                    Plan::Lfs(p) => ops.lfs_execute(p)?,
                    Plan::Object(p) => ops.lfs_object_execute(p, |event| {
                        let _ = updates.force_send(event);
                    })?,
                };
                Output::Applied(message)
            }
        })
    }
}

struct Running {
    token: CancelToken,
    writing: bool,
    can_cancel: bool,
}

pub(crate) struct Dialog {
    tab: u64,
    repo: Repository,
    page: Page,
    modules: Arc<Vec<Arc<Submodule>>>,
    report: Option<Arc<LfsReport>>,
    integrity: Option<LfsReview>,
    source: Option<Entity<TextInput>>,
    selected: usize,
    rules: bool,
    pattern: Entity<TextInput>,
    form: Option<form::Editor>,
    diff: Option<Arc<Patch>>,
    staged: bool,
    plan: Option<Review<Plan>>,
    pending: Option<Arc<Running>>,
    progress: Option<SyncProgress>,
    message: String,
    error: String,
}

impl Drop for Dialog {
    fn drop(&mut self) {
        if let Some(run) = self.pending.take() {
            run.token.cancel();
        }
    }
}

impl Shell {
    pub(crate) fn open_modules(&mut self, page: Page, w: &mut Window, cx: &mut Context<Self>) {
        if self.overview
            || self.actions.busy
            || self.plan.is_some()
            || self.connect.is_some()
            || self.sync.is_some()
            || self.modules.is_some()
        {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let Some(repo) = tab.repo.clone().filter(|r| !r.bare) else {
            self.notice = "请先打开一个有工作区的仓库".into();
            cx.notify();
            return;
        };
        self.menu = None;
        self.actions.page = None;
        self.modules = Some(Dialog {
            tab: tab.id,
            repo,
            page,
            modules: Arc::default(),
            report: None,
            integrity: None,
            source: None,
            selected: 0,
            rules: false,
            pattern: TextInput::create("例如 *.psd 或 assets/**/*.bin", cx),
            form: None,
            diff: None,
            staged: false,
            plan: None,
            pending: None,
            progress: None,
            message: String::new(),
            error: String::new(),
        });
        self.modules_job(Job::Load(page), w, cx);
    }

    fn modules_job(&mut self, job: Job, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = &mut self.modules else { return };
        if self.actions.busy || d.pending.is_some() {
            return;
        }
        let writing = matches!(&job, Job::Apply(_));
        if self.actions.readonly
            && matches!(
                job,
                Job::Apply(_)
                    | Job::Lfs(_)
                    | Job::Object(..)
                    | Job::Submodule(..)
                    | Job::Add(..)
                    | Job::Edit(..)
            )
        {
            return;
        }
        let Some(active) = self
            .tabs
            .get(self.active)
            .filter(|tab| tab.id == d.tab)
            .and_then(|tab| tab.repo.as_ref())
        else {
            d.error = "工作树已切换，请重新打开".into();
            cx.notify();
            return;
        };
        if active.git_dir != d.repo.git_dir || active.root != d.repo.root {
            d.error = "仓库身份已变化，请关闭后刷新".into();
            d.plan = None;
            cx.notify();
            return;
        }
        if matches!(job, Job::Load(_)) {
            d.repo = active.clone();
            d.integrity = None;
        } else {
            d.message.clear();
        }
        if matches!(job, Job::Verify(_)) {
            d.integrity = None;
        }
        let run = Arc::new(Running {
            token: CancelToken::new(),
            writing,
            can_cancel: !writing
                || matches!(&job, Job::Apply(plan) if plan.network() || matches!(plan.as_ref(),Plan::Object(_))),
        });
        d.pending = Some(run.clone());
        d.progress = None;
        d.error.clear();
        self.actions.busy = writing;
        self.focus.focus(w, cx);
        let (tx, rx) = async_channel::bounded(1);
        let repo = d.repo.clone();
        let token = run.token.clone();
        let group =
            revgrove_git::journal::Request::new(d.tab, revgrove_git::journal::Task::Modules);
        let task = cx
            .background_executor()
            .spawn(async move { group.run(|| job.run(repo, &token, tx)) });
        cx.spawn_in(w, async move |this, cx| {
            while let Ok(progress) = rx.recv().await {
                if this
                    .update_in(cx, |s, _, cx| {
                        if let Some(d) = &mut s.modules
                            && d.pending.as_ref().is_some_and(|p| Arc::ptr_eq(p, &run))
                        {
                            d.progress = Some(progress);
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    run.token.cancel();
                    return;
                }
            }
            let result = task.await;
            let _ = this.update_in(cx, |s, w, cx| {
                let Some(d) = s
                    .modules
                    .as_mut()
                    .filter(|d| d.pending.as_ref().is_some_and(|p| Arc::ptr_eq(p, &run)))
                else {
                    return;
                };
                d.pending = None;
                d.progress = None;
                if run.writing {
                    s.actions.busy = false;
                    s.activity.record_request(
                        Some(group),
                        match d.page {
                            Page::Submodules => "管理子模块",
                            Page::Lfs if matches!(d.plan.as_deref(), Some(Plan::Object(_))) => {
                                "恢复本机 LFS 对象"
                            }
                            Page::Lfs => "更新 LFS 规则",
                        },
                        activity::Outcome::from_result(&result),
                    );
                    d.plan = None;
                    for tab in &mut s.tabs {
                        if tab.id == d.tab {
                            tab.refresh(&s.jobs);
                        } else if tab
                            .repo
                            .as_ref()
                            .is_some_and(|r| r.common_dir == d.repo.common_dir)
                        {
                            tab.stale = true;
                        }
                    }
                }
                match result {
                    Err(error) => {
                        d.error = error.to_string();
                        trace(s.startup, "modules-failed");
                    }
                    Ok(Output::Modules(rows)) => {
                        let selected = d.modules.get(d.selected).map(|m| m.path.clone());
                        d.selected = rows
                            .iter()
                            .position(|m| Some(&m.path) == selected.as_ref())
                            .unwrap_or(0);
                        d.modules = Arc::new(rows);
                        trace(s.startup, "submodules-ready");
                    }
                    Ok(Output::Lfs(report)) => {
                        let previous = d.report.as_ref().and_then(|old| old.files.get(d.selected));
                        d.selected = if d.rules {
                            0
                        } else {
                            previous
                                .and_then(|file| {
                                    report.files.iter().position(|item| item.path == file.path)
                                })
                                .unwrap_or(0)
                        };
                        d.report = Some(Arc::new(report));
                        trace(s.startup, "lfs-ready");
                    }
                    Ok(Output::Verified(review)) => {
                        d.integrity = Some(review);
                        trace(s.startup, "lfs-integrity-ready");
                    }
                    Ok(Output::Review(plan)) => {
                        d.plan = Some(Review::new(plan));
                        trace(s.startup, "modules-preview-ready");
                    }
                    Ok(Output::Open(path)) => {
                        s.modules = None;
                        s.open(path);
                        s.focus.focus(w, cx);
                        trace(s.startup, "submodule-opened");
                    }
                    Ok(Output::Diff(diff)) => {
                        d.staged = diff.working.is_empty() && !diff.staged.is_empty();
                        d.diff = Some(diff);
                        trace(s.startup, "submodule-diff-ready");
                    }
                    Ok(Output::Applied(message)) => {
                        d.form = None;
                        d.source = None;
                        d.message = message;
                        let page = d.page;
                        trace(s.startup, "modules-applied");
                        s.modules_job(Job::Load(page), w, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn leave_modules(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = &mut self.modules else { return };
        if let Some(run) = &d.pending {
            if run.can_cancel {
                run.token.cancel();
            }
            if run.writing {
                cx.notify();
                return;
            }
        }
        if d.plan.take().is_none() && d.diff.take().is_none() {
            if d.form.take().is_some() || d.source.take().is_some() {
                d.error.clear();
            } else {
                self.modules = None;
            }
        }
        self.focus.focus(w, cx);
        cx.notify();
    }

    pub(crate) fn modules_keys(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(d) = &self.modules else { return false };
        if d.pattern.read(cx).is_composing() {
            return true;
        }
        if let Some(field) = &d.source
            && d.plan.is_none()
            && d.pending.is_none()
        {
            if !field.read(cx).is_composing() {
                match event.keystroke.key.as_str() {
                    "escape" => self.leave_modules(w, cx),
                    "enter" if !event.is_held => self.preview_object_source(w, cx),
                    _ => {}
                }
            }
            return true;
        }
        if d.form.is_some() && d.plan.is_none() && d.pending.is_none() {
            self.module_form_key(event, w, cx);
            return true;
        }
        if event.keystroke.key == "escape" {
            self.leave_modules(w, cx);
        }
        true
    }
}
