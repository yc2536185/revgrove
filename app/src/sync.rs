//! Remote operations use a local preview, explicit confirmation and a
//! bounded stream of typed progress. No raw URL or transport output is logged.
use super::*;
use crate::glyph::{Glyph, glyph};
use crate::review::{Review, ReviewId};
use revgrove_git::{CancelToken, SyncProgress, SyncStage};
use revgrove_operations::{
    Operations, PullStrategy, SyncAction, SyncOptions, SyncPlan, TargetedAction, TargetedPlan,
};
use ui::*;
#[path = "sync_targeted.rs"]
mod targeted;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    Fetch,
    Pull,
    Push,
    Upstream,
}

impl Page {
    fn heading(self) -> (&'static str, Glyph) {
        match self {
            Self::Fetch => ("抓取远程分支", Glyph::Fetch),
            Self::Pull => ("拉取到当前分支", Glyph::Pull),
            Self::Push => ("推送当前分支", Glyph::Push),
            Self::Upstream => ("管理分支上游", Glyph::Branch),
        }
    }
}

// In particular, "核对远端" may contact a server. A stale local
// preview button must not get upgraded to that action either.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Submit {
    Reload,
    Preview,
    CheckTarget,
    Confirm(ReviewId),
}

impl Submit {
    fn approval(self) -> Option<ReviewId> {
        match self {
            Self::Confirm(id) => Some(id),
            _ => None,
        }
    }
}

enum Job {
    Options,
    Preview(SyncAction),
    Execute(Arc<SyncPlan>),
    CheckTarget(TargetedAction),
    ConfirmTarget(Arc<TargetedPlan>),
}

enum Outcome {
    Options(Box<(Repository, SyncOptions)>),
    Preview(Arc<SyncPlan>),
    Target(Arc<TargetedPlan>),
    Applied(String),
}

impl Job {
    fn run(
        self,
        repo: Repository,
        cancel: &CancelToken,
        send: async_channel::Sender<SyncProgress>,
    ) -> revgrove_git::Result<Outcome> {
        let ops = Operations::new(&repo, cancel);
        match self {
            Self::CheckTarget(action) => {
                let _ = send.force_send(SyncProgress::new(SyncStage::Checking));
                ops.check_targeted_sync(action)
                    .map(|p| Outcome::Target(Arc::new(p)))
            }
            Self::ConfirmTarget(plan) => ops
                .execute_targeted_sync(&plan, |e| {
                    let _ = send.force_send(e);
                })
                .map(Outcome::Applied),
            Self::Options => {
                let latest = repo.git().open(&repo.root, cancel)?;
                if latest.git_dir != repo.git_dir || latest.common_dir != repo.common_dir {
                    return Err(revgrove_git::Error {
                        kind: revgrove_git::ErrorKind::InvalidInput,
                        message: "工作树身份已变化，请重新打开仓库".into(),
                        code: None,
                    });
                }
                let options = Operations::new(&latest, cancel).sync_options()?;
                Ok(Outcome::Options(Box::new((latest, options))))
            }
            Self::Preview(action) => ops
                .sync_preview(action)
                .map(|plan| Outcome::Preview(Arc::new(plan))),
            Self::Execute(plan) => ops
                .sync_execute(&plan, |event| {
                    // Replace stale progress rather than blocking the Git pipe.
                    let _ = send.force_send(event);
                })
                .map(Outcome::Applied),
        }
    }
}

struct Run {
    token: CancelToken,
    writing: bool,
    transfer: bool,
}

pub(crate) struct SyncDialog {
    page: Page,
    tab: u64,
    repo: Repository,
    options: Option<Arc<SyncOptions>>,
    selected: usize,
    candidates: Arc<Vec<String>>,
    input: Entity<TextInput>,
    strategy: PullStrategy,
    set_upstream: bool,
    untrack: bool,
    plan: Option<Review<SyncPlan>>,
    directed: Option<targeted::Form>,
    checked: Option<Review<TargetedPlan>>,
    run: Option<Arc<Run>>,
    progress: Option<SyncProgress>,
    problem: String,
    reload: bool,
}

impl Drop for SyncDialog {
    fn drop(&mut self) {
        if let Some(run) = self.run.take() {
            run.token.cancel();
        }
    }
}

impl SyncDialog {
    fn remote(&self) -> Option<&str> {
        self.options
            .as_ref()?
            .remotes
            .get(self.selected)
            .map(String::as_str)
    }

    fn pick_remote(&mut self, i: usize, w: &mut Window, cx: &mut Context<Shell>) {
        let Some(options) = &self.options else { return };
        let Some(remote) = options.remotes.get(i) else {
            return;
        };
        self.selected = i;
        if let Some(form) = self.directed.as_mut() {
            form.remote = Some(remote.clone());
        }
        self.problem.clear();
        let prefix = format!("{remote}/");
        self.candidates = Arc::new(
            options
                .tracking
                .iter()
                .filter_map(|name| name.strip_prefix(&prefix).map(str::to_owned))
                .collect(),
        );
        let upstream = options.upstream.as_ref().filter(|(name, _)| name == remote);
        let default = upstream
            .map(|(_, name)| name.clone())
            .or_else(|| self.repo.branch.clone())
            .unwrap_or_default();
        self.input.update(cx, |f, c| f.set_value(default, w, c));
    }

    fn requested(&self, cx: &App) -> Result<SyncAction, &'static str> {
        if self.page == Page::Upstream && self.untrack {
            return Ok(SyncAction::Untrack);
        }
        let remote = self.remote().ok_or("请选择已有的远程")?.to_owned();
        let branch = self.input.read(cx).content.trim().to_owned();
        if self.page != Page::Fetch && branch.is_empty() {
            return Err("请填写远端短分支名");
        }
        Ok(match self.page {
            Page::Fetch => SyncAction::Fetch { remote },
            Page::Pull => SyncAction::Pull {
                remote,
                branch,
                strategy: self.strategy,
            },
            Page::Push => SyncAction::Push {
                remote,
                branch,
                set_upstream: self.set_upstream,
            },
            Page::Upstream => SyncAction::Track { remote, branch },
        })
    }

    fn can_stop(&self) -> bool {
        self.run
            .as_ref()
            .is_some_and(|r| r.transfer && !r.token.is_cancelled())
            && !self.progress.is_some_and(|p| {
                matches!(
                    p.stage,
                    SyncStage::Tracking | SyncStage::FastForwarding | SyncStage::Complete
                )
            })
    }
}

impl Shell {
    pub(crate) fn open_sync(&mut self, page: Page, w: &mut Window, cx: &mut Context<Self>) {
        if self.overview
            || self.actions.busy
            || self.actions.page.is_some()
            || self.connect.is_some()
            || self.sync.is_some()
            || self.plan.is_some()
            || self.actions.readonly
        {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let Some(repo) = tab.repo.clone() else { return };
        self.menu = None;
        self.sync = Some(SyncDialog {
            page,
            tab: tab.id,
            repo,
            options: None,
            selected: 0,
            candidates: Arc::default(),
            input: TextInput::create("远端短分支名，例如 main", cx),
            strategy: PullStrategy::default(),
            set_upstream: false,
            untrack: false,
            plan: None,
            directed: None,
            checked: None,
            run: None,
            progress: None,
            problem: String::new(),
            reload: false,
        });
        trace(self.startup, "sync-open");
        self.start_sync(Job::Options, w, cx);
    }

    fn start_sync(&mut self, job: Job, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.sync.as_mut() else { return };
        if self.actions.busy || self.actions.readonly || d.run.is_some() {
            return;
        }
        if !self.tabs.get(self.active).is_some_and(|t| {
            t.id == d.tab
                && t.repo
                    .as_ref()
                    .is_some_and(|r| r.git_dir == d.repo.git_dir && r.root == d.repo.root)
        }) {
            d.problem = "活动工作树已变化，请关闭后重试".into();
            d.plan = None;
            d.checked = None;
            cx.notify();
            return;
        }
        let run = Arc::new(Run {
            token: CancelToken::new(),
            writing: matches!(&job, Job::Execute(_) | Job::ConfirmTarget(_)),
            transfer: matches!(&job, Job::Execute(p) if p.action().transfers())
                || matches!(&job, Job::CheckTarget(_) | Job::ConfirmTarget(_)),
        });
        self.actions.busy = run.writing;
        d.run = Some(run.clone());
        d.progress = None;
        d.problem.clear();
        self.focus.focus(w, cx);
        let (tx, rx) = async_channel::bounded(1);
        let repo = d.repo.clone();
        let token = run.token.clone();
        let group =
            revgrove_git::journal::Request::new(d.tab, revgrove_git::journal::Task::Transfer);
        let task = cx
            .background_executor()
            .spawn(async move { group.run(|| job.run(repo, &token, tx)) });
        cx.spawn_in(w, async move |this, cx| {
            while let Ok(progress) = rx.recv().await {
                if this
                    .update_in(cx, |s, _, cx| {
                        if let Some(d) = &mut s.sync
                            && d.run
                                .as_ref()
                                .is_some_and(|active| Arc::ptr_eq(active, &run))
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
                let Some(d) = s.sync.as_mut().filter(|d| {
                    d.run
                        .as_ref()
                        .is_some_and(|active| Arc::ptr_eq(active, &run))
                }) else {
                    return;
                };
                d.run = None;
                d.progress = None;
                if run.writing {
                    // Fetch can succeed before fast-forward is refused, and
                    // a push can finish before upstream configuration fails.
                    s.actions.busy = false;
                    s.activity.record_request(
                        Some(group),
                        d.title(),
                        activity::Outcome::from_result(&result),
                    );
                    for tab in &mut s.tabs {
                        if tab.id == d.tab {
                            tab.refresh(&s.jobs);
                        } else if tab
                            .repo
                            .as_ref()
                            .is_some_and(|other| other.common_dir == d.repo.common_dir)
                        {
                            tab.stale = true;
                        }
                    }
                }
                match result {
                    Err(err) => {
                        d.problem = err.to_string();
                        d.plan = None;
                        d.checked = None;
                        d.reload = run.writing || d.options.is_none();
                        trace(
                            s.startup,
                            if run.writing {
                                "sync-failed"
                            } else {
                                "sync-rejected"
                            },
                        );
                    }
                    Ok(Outcome::Options(data)) => {
                        let (repo, options) = *data;
                        d.repo = repo;
                        d.selected = options
                            .upstream
                            .as_ref()
                            .and_then(|(remote, _)| {
                                options.remotes.iter().position(|name| name == remote)
                            })
                            .or_else(|| options.remotes.iter().position(|name| name == "origin"))
                            .unwrap_or(0);
                        let matched = d
                            .directed
                            .as_mut()
                            .is_none_or(|f| f.bind_tracking(&options, w, cx));
                        if let Some(wanted) = d.directed.as_ref().and_then(|f| f.remote.as_ref()) {
                            d.selected = options
                                .remotes
                                .iter()
                                .position(|n| n == wanted)
                                .unwrap_or(usize::MAX);
                        }
                        d.options = Some(Arc::new(options));
                        d.reload = false;
                        d.untrack = false;
                        d.set_upstream = false;
                        d.pick_remote(d.selected, w, cx);
                        if !matched {
                            d.problem =
                                "跟踪分支已变化或远程名称有歧义。请明确选择远程并输入分支。".into();
                        } else if d.selected == usize::MAX {
                            d.problem = "原目标远程已消失，请明确重新选择".into();
                        }
                        trace(s.startup, "sync-loaded");
                    }
                    Ok(Outcome::Preview(plan)) => {
                        d.plan = Some(Review::new(plan));
                        trace(s.startup, "sync-preview-ready");
                    }
                    Ok(Outcome::Target(plan)) => {
                        d.checked = Some(Review::new(plan));
                        trace(s.startup, "sync-target-ready");
                    }
                    Ok(Outcome::Applied(message)) => {
                        s.sync = None;
                        s.notice = message;
                        s.focus.focus(w, cx);
                        trace(s.startup, "sync-complete");
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn submit_sync(&mut self, shown: Submit, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = &mut self.sync else { return };
        if d.run.is_some()
            || d.input.read(cx).is_composing()
            || d.directed.as_ref().is_some_and(|f| f.composing(cx))
        {
            return;
        }
        let job = if d.reload {
            if shown != Submit::Reload {
                return;
            }
            Job::Options
        } else if let Some(checked) = &d.checked {
            let Some(plan) = checked.confirm(shown.approval()) else {
                return;
            };
            Job::ConfirmTarget(plan)
        } else if let Some(form) = &d.directed {
            if shown != Submit::CheckTarget {
                return;
            }
            match form.action(d.remote(), cx) {
                Ok(request) => Job::CheckTarget(request),
                Err(issue) => {
                    d.problem = issue.into();
                    cx.notify();
                    return;
                }
            }
        } else if let Some(plan) = &d.plan {
            let Some(plan) = plan.confirm(shown.approval()) else {
                return;
            };
            Job::Execute(plan)
        } else {
            if shown != Submit::Preview {
                return;
            }
            match d.requested(cx) {
                Ok(request) => Job::Preview(request),
                Err(message) => {
                    d.problem = message.into();
                    cx.notify();
                    return;
                }
            }
        };
        self.start_sync(job, w, cx);
    }

    fn leave_sync(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = &mut self.sync else { return };
        if let Some(run) = &d.run {
            if d.can_stop() {
                run.token.cancel();
                trace(self.startup, "sync-cancel-requested");
                cx.notify();
                return;
            }
            if run.writing {
                return;
            }
            run.token.cancel();
        }
        if d.plan.take().is_none() && d.checked.take().is_none() {
            self.sync = None;
        }
        self.focus.focus(w, cx);
        cx.notify();
    }

    pub(crate) fn sync_keys(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(d) = &self.sync else { return false };
        if d.input.read(cx).is_composing() || d.directed.as_ref().is_some_and(|f| f.composing(cx)) {
            return true;
        }
        match event.keystroke.key.as_str() {
            "escape" => self.leave_sync(w, cx),
            // Confirming an external write always requires the visible
            // confirmation button. A repeated Enter cannot publish.
            "enter" if d.directed.is_none() && d.plan.is_none() && !d.reload => {
                self.submit_sync(Submit::Preview, w, cx)
            }
            "tab" if d.directed.is_some() && d.checked.is_none() && d.run.is_none() => {
                if let Some(f) = &d.directed {
                    f.cycle(w, cx);
                }
            }
            "tab" if d.page != Page::Fetch && d.plan.is_none() && d.run.is_none() && !d.untrack => {
                d.input.focus_handle(cx).focus(w, cx);
            }
            _ => {}
        }
        true
    }
}

fn progress_label(stage: SyncStage) -> &'static str {
    match stage {
        SyncStage::Checking => "重新核对仓库和目标",
        SyncStage::Connecting => "正在连接远程",
        SyncStage::Enumerating => "枚举对象",
        SyncStage::Counting => "统计对象",
        SyncStage::Compressing => "压缩对象",
        SyncStage::Sending => "发送对象",
        SyncStage::Receiving => "接收对象",
        SyncStage::Resolving => "解析增量",
        SyncStage::Updating => "更新引用",
        SyncStage::FastForwarding => "检查并快进本地分支",
        SyncStage::Tracking => "更新本地上游关联",
        SyncStage::Complete => "同步完成",
    }
}

impl Shell {
    pub(crate) fn sync_view(&self, p: Colors, cx: &Context<Self>) -> AnyElement {
        let d = self.sync.as_ref().expect("active sync dialog");
        let (_, icon) = d.page.heading();
        let title = d.title();
        let current = d.repo.branch.as_deref().unwrap_or("分离 HEAD");
        let dim = |s: &str| {
            div()
                .text_size(px(12.))
                .text_color(rgb(p.dim))
                .child(s.to_owned())
        };
        let mut panel = col()
            .id("sync-panel")
            .w(px(610.))
            .max_w(relative(0.94))
            .max_h(relative(0.92))
            .overflow_y_scroll()
            .p_5()
            .gap_3()
            .rounded_lg()
            .border_1()
            .border_color(rgb(p.line))
            .bg(rgb(p.panel))
            .text_color(rgb(p.text))
            .shadow_lg()
            .child(
                row()
                    .gap_2()
                    .text_size(px(17.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(glyph(icon))
                    .child(title)
                    .child(div().flex_1())
                    .child(badge(p, current.to_owned())),
            )
            .child(
                cut()
                    .text_color(rgb(p.dim))
                    .text_size(px(12.))
                    .child(d.repo.root.display().to_string()),
            );
        let mut previous = Some(("sync-cancel", "关闭"));
        let mut submit = None;
        if let Some(run) = &d.run {
            let status = if run.token.is_cancelled() {
                "等待 Git 停止传输"
            } else if let Some(progress) = d.progress {
                progress_label(progress.stage)
            } else {
                "读取本地配置和引用"
            };
            let mut detail = row().gap_2().child(glyph(Glyph::Clock)).child(status);
            if let Some(percent) = d.progress.and_then(|event| event.percent) {
                detail = detail.child(div().flex_1()).child(format!("{percent}%"));
                panel = panel.child(detail).child(
                    div().w_full().h(px(5.)).bg(rgb(p.line)).rounded_md().child(
                        div()
                            .w(relative(f32::from(percent) / 100.))
                            .h_full()
                            .bg(rgb(p.accent))
                            .rounded_md(),
                    ),
                );
            } else {
                panel = panel.child(detail);
            }
            if run.transfer {
                panel = panel.child(dim(
                    "使用已有凭据或 SSH Agent。取消后请先核对远程和本地状态。",
                ));
            }
            if run.writing || run.transfer {
                previous = d.can_stop().then_some(("sync-stop", "取消传输"));
            }
        } else if d.reload {
            submit = Some(("sync-reload", "重新读取", Submit::Reload));
        } else if let Some(plan) = &d.checked {
            panel = panel
                .child(
                    col().bg(rgb(p.bg)).rounded_md().p_3().gap_2().children(
                        plan.summary()
                            .lines()
                            .map(|line| div().child(line.to_owned())),
                    ),
                )
                .child(dim("已只读核对远端。点击确认时重新验证本地和远端对象。"));
            previous = Some(("sync-back", "返回修改"));
            submit = Some((
                "sync-confirm",
                if plan.publishing() {
                    "确认新建远端引用"
                } else {
                    "确认抓取"
                },
                Submit::Confirm(plan.id()),
            ));
        } else if let Some(plan) = &d.plan {
            let push = d.page == Page::Push;
            if plan.is_first_push() {
                panel = panel.child(
                    row()
                        .gap_2()
                        .text_color(rgb(p.accent))
                        .child(glyph(Glyph::Warning))
                        .child("首次推送或本地尚未记录该目标，请核对远程和分支名。"),
                );
            }
            panel = panel.child(
                col().bg(rgb(p.bg)).rounded_md().p_3().gap_2().children(
                    plan.summary()
                        .lines()
                        .map(|line| div().child(line.to_owned())),
                ),
            );
            if plan.action().transfers() {
                panel = panel.child(dim(
                    "此预览只读取本地状态。确认后才会连接远程，传输过程中不会弹出登录窗口。",
                ));
            }
            previous = Some(("sync-back", "返回修改"));
            submit = Some((
                "sync-confirm",
                if push { "确认推送" } else { "确认执行" },
                Submit::Confirm(plan.id()),
            ));
        } else if let Some(options) = &d.options {
            if let Some((remote, branch)) = &options.upstream {
                panel = panel.child(
                    row()
                        .gap_2()
                        .child(dim("当前上游"))
                        .child(cut().flex_1().child(format!("{remote}/{branch}"))),
                );
                if d.page == Page::Upstream {
                    panel = panel.child(
                        btn("sync-untrack", p, d.untrack)
                            .child(glyph(if d.untrack {
                                Glyph::Check
                            } else {
                                Glyph::Branch
                            }))
                            .child("取消此上游关联")
                            .on_click(cx.listener(|s, _, _, cx| {
                                if let Some(d) = &mut s.sync {
                                    d.untrack = !d.untrack;
                                    d.problem.clear();
                                    cx.notify();
                                }
                            })),
                    );
                }
            }
            if d.untrack {
                panel = panel.child(dim(
                    "将仅移除当前本地分支的上游设置，不删除本地或远程分支。",
                ));
                submit = Some(("sync-preview", "预览修改", Submit::Preview));
            } else if options.remotes.is_empty() {
                panel = panel
                    .child(dim("该仓库尚未配置远程。请先添加一个远程目标。"))
                    .child(
                        btn("sync-manage-remotes", p, true)
                            .child(glyph(Glyph::Remote))
                            .child("远程管理")
                            .on_click(cx.listener(|s, _, w, cx| {
                                s.sync = None;
                                s.open_connect(connect::Page::Remotes, w, cx);
                            })),
                    );
            } else {
                let names = options.clone();
                let selected = d.selected;
                panel = panel.child(dim("选择远程")).child(
                    uniform_list(
                        "sync-remotes",
                        names.remotes.len(),
                        cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                            range
                                .map(|i| {
                                    let active = selected == i;
                                    btn(("sync-remote", i), p, active)
                                        .w_full()
                                        .h(px(30.))
                                        .child(glyph(Glyph::Remote))
                                        .child(cut().flex_1().child(names.remotes[i].clone()))
                                        .when(active, |row| row.child(glyph(Glyph::Check)))
                                        .on_click(cx.listener(move |s, _, w, cx| {
                                            if let Some(d) = &mut s.sync {
                                                d.pick_remote(i, w, cx);
                                                cx.notify();
                                            }
                                        }))
                                })
                                .collect()
                        }),
                    )
                    .w_full()
                    .h(px(options.remotes.len().min(3) as f32 * 30.))
                    .flex_shrink_0(),
                );
                if matches!(d.page, Page::Fetch | Page::Push) {
                    panel = panel.child(self.target_modes(d, p, cx));
                }
                if let Some(form) = &d.directed {
                    panel = panel.child(form.view(p, cx));
                    submit = Some(("sync-check-target", "核对远端", Submit::CheckTarget));
                } else if d.page == Page::Fetch {
                    panel = panel.child(dim(
                        "更新所选远程的分支记录，不清理、不抓取标签，不改动工作区。",
                    ));
                } else {
                    panel = panel.child(
                        row().gap_2().child("远端分支").child(
                            crate::probe::instrument(
                                div().id("sync-branch"),
                                &"sync-branch".into(),
                            )
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .child(input_field(&d.input, p)),
                        ),
                    );
                    if !d.candidates.is_empty() {
                        let choices = d.candidates.clone();
                        panel = panel.child(dim("本地已知的远程分支，可点击填入")).child(
                            uniform_list(
                                "sync-branches",
                                choices.len(),
                                cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                                    range
                                        .map(|i| {
                                            let value = choices[i].clone();
                                            btn(("sync-choice", i), p, false)
                                                .w_full()
                                                .child(glyph(Glyph::Branch))
                                                .child(cut().child(value.clone()))
                                                .on_click(cx.listener(move |s, _, w, cx| {
                                                    if let Some(d) = &mut s.sync {
                                                        d.input.update(cx, |f, c| {
                                                            f.set_value(value.clone(), w, c)
                                                        });
                                                        d.problem.clear();
                                                        cx.notify();
                                                    }
                                                }))
                                        })
                                        .collect()
                                }),
                            )
                            .w_full()
                            .h(px(d.candidates.len().min(3) as f32 * 27.))
                            .flex_shrink_0(),
                        );
                    }
                    match d.page {
                        Page::Pull => {
                            panel = panel
                                .child(
                                    row().gap_2().children(
                                        [
                                            (
                                                "sync-ff",
                                                PullStrategy::FastForwardOnly,
                                                "仅允许快进",
                                            ),
                                            ("sync-fetch-only", PullStrategy::FetchOnly, "仅抓取"),
                                        ]
                                        .into_iter()
                                        .map(
                                            |(id, mode, label)| {
                                                btn(id, p, d.strategy == mode)
                                                    .child(label)
                                                    .on_click(cx.listener(move |s, _, _, cx| {
                                                        if let Some(d) = &mut s.sync {
                                                            d.strategy = mode;
                                                            d.problem.clear();
                                                            cx.notify();
                                                        }
                                                    }))
                                            },
                                        ),
                                    ),
                                )
                                .child(dim(if d.strategy == PullStrategy::FastForwardOnly {
                                    "工作区须干净。出现历史分叉时停止，不自动合并、储藏或变基。"
                                } else {
                                    "只更新跟踪引用，保留本地分支和工作区。"
                                }));
                        }
                        Page::Push => {
                            panel = panel
                                .child(
                                    btn("sync-set-upstream", p, d.set_upstream)
                                        .child(glyph(if d.set_upstream {
                                            Glyph::Check
                                        } else {
                                            Glyph::Branch
                                        }))
                                        .child("推送成功后设为上游")
                                        .on_click(cx.listener(|s, _, _, cx| {
                                            if let Some(d) = &mut s.sync {
                                                d.set_upstream = !d.set_upstream;
                                                cx.notify();
                                            }
                                        })),
                                )
                                .child(dim("只推送当前提交到指定分支，不强制覆盖远程历史。"));
                        }
                        Page::Upstream => {
                            panel = panel.child(dim(
                                "选择本地已有的远程跟踪分支。若没有所需分支，请先抓取。",
                            ));
                        }
                        Page::Fetch => {}
                    }
                }
                if d.directed.is_none() {
                    submit = Some(("sync-preview", "预览操作", Submit::Preview));
                }
            }
        }
        if !d.problem.is_empty() {
            panel = panel.child(
                div()
                    .bg(rgb(p.del))
                    .text_color(rgb(p.red))
                    .rounded_md()
                    .p_2()
                    .child(d.problem.clone()),
            );
        }
        let mut footer = row().gap_2().justify_end();
        if !d.problem.is_empty() && !d.reload && d.run.is_none() {
            footer = footer.child(
                btn("sync-refresh-options", p, false)
                    .child(glyph(Glyph::Refresh))
                    .child("重新读取本地配置")
                    .on_click(cx.listener(|s, _, w, cx| s.start_sync(Job::Options, w, cx))),
            );
        }
        if let Some((id, label)) = previous {
            footer = footer.child(
                btn(id, p, false)
                    .child(label)
                    .on_click(cx.listener(|s, _, w, cx| s.leave_sync(w, cx))),
            );
        }
        if let Some((id, label, shown)) = submit {
            let owner = d.input.clone();
            footer = footer.child(
                primary(id, p)
                    .id(ReviewId::button(id, shown.approval()))
                    .when(
                        d.page == Page::Push && (d.plan.is_some() || d.checked.is_some()),
                        |button| {
                            button
                                .bg(rgb(0xa72f40))
                                .hover(|button| button.bg(rgb(0x92283b)))
                        },
                    )
                    .child(label)
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if s.sync.as_ref().is_some_and(|dialog| dialog.input == owner) {
                            s.submit_sync(shown, w, cx)
                        }
                    })),
            );
        }
        overlay(panel.child(footer))
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, Review, Submit};

    #[test]
    fn neither_preview_nor_checking_the_remote_can_authorize_a_transfer() {
        let current = Review::new(Arc::new("refs/heads/main"));
        let old = Review::new(Arc::new("refs/heads/main"));
        for button in [
            Submit::Preview,
            Submit::Reload,
            Submit::CheckTarget,
            Submit::Confirm(old.id()),
        ] {
            assert!(current.confirm(button.approval()).is_none());
        }
        let confirm = Submit::Confirm(current.id());
        assert!(current.confirm(confirm.approval()).is_some());
    }
}
