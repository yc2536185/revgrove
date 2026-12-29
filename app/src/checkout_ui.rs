//! Local branch gestures and explicit previews use the same checkout API.
//! Each worker owns an independent progress slot. The UI reads only the
//! current slot, so a slow network read never floods the event queue.
use super::*;
use revgrove_git::journal::{Request as SessionRequest, Task};
use revgrove_operations::{CheckoutOutcome, CheckoutProgress, CheckoutStage};
use std::sync::Mutex;

#[path = "checkout_refresh.rs"]
mod refresh;
pub(crate) use refresh::CheckoutRefresh;
#[cfg(test)]
#[path = "checkout_ui_tests.rs"]
mod tests;

pub(super) enum CheckoutRequest {
    Direct(String, String),
    Preview(String),
    Confirmed(String, Arc<CheckoutPlan>),
}

impl CheckoutRequest {
    fn mode(&self) -> &'static str {
        match self {
            Self::Direct(..) => "direct",
            Self::Preview(_) => "preview",
            Self::Confirmed(..) => "execute",
        }
    }

    fn target(&self) -> (&str, Option<&str>) {
        match self {
            Self::Direct(name, oid) => (name, Some(oid)),
            Self::Preview(name) => (name, None),
            Self::Confirmed(name, plan) => (name, Some(plan.target())),
        }
    }

    fn execute(&self, ops: &Operations<'_>) -> revgrove_git::Result<CheckoutOutcome> {
        match self {
            Self::Direct(name, oid) => ops.checkout_local_direct(name, oid),
            Self::Preview(name) => ops
                .checkout_preview(CheckoutAction::Local(name.clone()))
                .map(Box::new)
                .map(CheckoutOutcome::Preview),
            Self::Confirmed(_, plan) => ops.checkout_execute(plan).map(CheckoutOutcome::Switched),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Checking,
    Cancelled,
    Writing,
    Verifying,
}

#[derive(Clone, Copy)]
struct State {
    phase: Phase,
    label: &'static str,
    done: usize,
    total: usize,
}

impl Default for State {
    fn default() -> Self {
        Self {
            phase: Phase::Checking,
            label: "正在等待后台任务",
            done: 0,
            total: 0,
        }
    }
}

pub(super) struct Progress {
    request: CheckoutRequest,
    session: SessionRequest,
    visit: history::HistoryVisit,
    startup: Instant,
    started: Instant,
    token: CancelToken,
    state: Mutex<State>,
}

impl Progress {
    fn new(request: CheckoutRequest, tab: &Tab, startup: Instant) -> Arc<Self> {
        let task = if matches!(request, CheckoutRequest::Preview(_)) {
            Task::Preview
        } else {
            Task::Write
        };
        Arc::new(Self {
            request,
            session: SessionRequest::new(tab.id, task),
            visit: tab.history_visit(),
            startup,
            started: Instant::now(),
            token: CancelToken::new(),
            state: Mutex::default(),
        })
    }

    // The worker reports Switching synchronously, then checks this token
    // one final time. Publish cancellation under the very same lock. A
    // stale button can never kill a running switch or its verification.
    pub(super) fn cancel(&self) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.phase != Phase::Checking {
            return false;
        }
        state.phase = Phase::Cancelled;
        self.token.cancel();
        true
    }

    fn advance(&self, stage: CheckoutStage, done: usize, total: usize) -> Option<&'static str> {
        let mut state = self.state.lock().unwrap();
        if state.phase == Phase::Cancelled {
            return None;
        }
        state.label = stage.label();
        state.done = done;
        state.total = total;
        match stage {
            CheckoutStage::Switching if state.phase == Phase::Checking => {
                state.phase = Phase::Writing;
                Some("checkout-switching")
            }
            CheckoutStage::Verify if state.phase == Phase::Writing => {
                state.phase = Phase::Verifying;
                Some("checkout-git-done")
            }
            _ => None,
        }
    }

    fn report(&self, progress: CheckoutProgress, queue_us: u64) {
        if matches!(progress.stage, CheckoutStage::Finished) {
            if std::env::var_os("REVGROVE_TIMINGS").is_some()
                && let Ok(mut metrics) =
                    serde_json::from_str::<serde_json::Value>(&progress.diagnostics())
            {
                metrics["id"] = self.session.id.into();
                metrics["queue_us"] = queue_us.into();
                trace(self.startup, &format!("checkout-metrics={metrics}"));
            }
        } else if let Some(event) = self.advance(progress.stage, progress.done, progress.total) {
            trace(self.startup, event);
        }
    }

    fn current(&self, key: worker::Key, tab: &Tab, before: &Repository) -> bool {
        key == tab.key(Scope::Load)
            && self.visit == tab.history_visit()
            && tab.repo.as_ref() == Some(before)
            && !self.token.is_cancelled()
    }

    pub(super) fn view(self: &Arc<Self>, p: Colors, cx: &Context<Shell>) -> AnyElement {
        let state = *self.state.lock().unwrap();
        let preview = matches!(self.request, CheckoutRequest::Preview(_));
        let (branch, oid) = self.request.target();
        let mut body =
            probe::instrument(col().id("checkout-progress"), &"checkout-progress".into())
                .w(px(500.))
                .max_w(relative(0.94))
                .p_4()
                .gap_3()
                .bg(rgb(p.panel))
                .border_1()
                .border_color(rgb(p.line))
                .rounded_lg()
                .shadow_lg()
                .child(
                    row()
                        .gap_2()
                        .child(glyph(Glyph::Branch).text_color(rgb(p.accent)))
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(if preview {
                            "预览切换"
                        } else {
                            "切换本地分支"
                        }))
                        .child(cut().flex_1().child(branch.to_owned()))
                        .when_some(oid, |row, id| row.child(badge(p, short(id).to_owned()))),
                )
                .child(
                    row()
                        .gap_2()
                        .child(cut().flex_1().text_color(rgb(p.accent)).child(state.label))
                        .when(state.total > 0, |row| {
                            row.child(format!("{} / {}", state.done, state.total))
                        })
                        .child(
                            div()
                                .text_color(rgb(p.dim))
                                .child(format!("{:.1} 秒", self.started.elapsed().as_secs_f32())),
                        ),
                );
        if state.total > 0 {
            let ratio = state.done.min(state.total) as f32 / state.total as f32;
            body = body.child(
                div().h(px(4.)).w_full().rounded_sm().bg(rgb(p.line)).child(
                    div()
                        .h_full()
                        .w(relative(ratio))
                        .rounded_sm()
                        .bg(rgb(p.accent)),
                ),
            );
        }
        let mut footer = row().gap_2().text_size(p.font(12.)).text_color(rgb(p.dim));
        if state.phase == Phase::Checking {
            let progress = self.clone();
            let id = if preview {
                "plan-cancel"
            } else {
                "checkout-cancel"
            };
            footer =
                footer
                    .child(div().flex_1().child(if preview {
                        "预览不会修改工作树。"
                    } else {
                        "核对通过后将切换分支。Git 开始写入前可取消。"
                    }))
                    .child(btn(id, p, false).child("取消   Esc").on_click(
                        cx.listener(move |s, _, w, cx| s.cancel_checkout(&progress, w, cx)),
                    ));
        } else {
            footer = footer.child("Git 已开始切换，请等待写入和核验完成。");
        }
        overlay(body.child(footer))
    }
}

pub(crate) struct CheckoutReply {
    progress: Arc<Progress>,
    result: revgrove_git::Result<CheckoutOutcome>,
}

impl Flow {
    pub(super) fn begin_checkout(
        &mut self,
        request: CheckoutRequest,
        tab: &Tab,
        startup: Instant,
        jobs: &Jobs,
    ) {
        if matches!(request, CheckoutRequest::Preview(_)) {
            trace(startup, "checkout-trigger");
        }
        let progress = Progress::new(request, tab, startup);
        self.checkout = Some(progress.clone());
        self.pending = true;
        let repo = self.repo.clone();
        if std::env::var_os("REVGROVE_TIMINGS").is_some() {
            let scheduled =
                serde_json::json!({"id": progress.session.id, "mode": progress.request.mode()});
            trace(startup, &format!("checkout-scheduled={scheduled}"));
        }
        let enqueued = Instant::now();
        jobs.submit(tab.key(Scope::Load), progress.session, move || {
            let queue_us = enqueued.elapsed().as_micros() as u64;
            trace(startup, "checkout-dispatch");
            let report = |p| progress.report(p, queue_us);
            let ops = Operations::new(&repo, &progress.token).with_checkout_progress(&report);
            let result = progress.request.execute(&ops);
            Payload::LocalCheckout(Box::new(CheckoutReply { progress, result }))
        });
    }

    fn owns(&self, progress: &Arc<Progress>) -> bool {
        self.checkout
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, progress))
    }
}

// Check the exact rendered ref again before queuing any work. A first click
// may have begun a history jump, which leaves this topology unchanged.
fn displays_target(tab: &Tab, branch: &str, oid: &str) -> bool {
    if tab.demo
        || tab.parked
        || tab.stale
        || tab.offline.is_some()
        || tab.opening_view.is_some()
        || tab.topology_pending
        || branch.is_empty()
        || !matches!(oid.len(), 40 | 64)
        || !oid.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return false;
    }
    let full = format!("refs/heads/{branch}");
    tab.refs
        .binary_search_by(|r| r.full_name.cmp(&full))
        .ok()
        .is_some_and(|i| {
            let r = &tab.refs[i];
            r.kind == RefKind::Local && !r.current && r.name == branch && r.id == oid
        })
}

impl Shell {
    pub(crate) fn switch_local_branch(
        &mut self,
        branch: &str,
        oid: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.branch_gesture_source(cx).is_none() {
            return;
        }
        trace(self.startup, "checkout-trigger");
        if !displays_target(&self.tabs[self.active], branch, oid) {
            trace(self.startup, "checkout-rejected");
            self.notice = "当前分支列表已变化，请刷新后重试。".into();
            cx.notify();
            return;
        }
        self.start_bound_plan(
            Intent::Checkout(CheckoutAction::Local(branch.to_owned())),
            None,
            Some(oid.to_owned()),
            w,
            cx,
        );
    }

    pub(super) fn cancel_checkout(
        &mut self,
        progress: &Arc<Progress>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.plan.as_ref().is_some_and(|f| f.owns(progress)) && progress.cancel() {
            self.plan = None;
            self.actions.busy = false;
            self.activity.record_request(
                Some(progress.session),
                "切换本地分支",
                activity::Outcome::Cancelled,
            );
            self.notice = "已取消切换，未执行 Git 写入。".into();
            trace(self.startup, "checkout-cancelled");
            self.focus.focus(w, cx);
            cx.notify();
        }
    }

    pub(crate) fn checkout_in_progress(&self) -> bool {
        self.plan.as_ref().is_some_and(|f| f.checkout.is_some()) || self.checkout_refresh.is_some()
    }

    pub(crate) fn accept_checkout(
        &mut self,
        key: worker::Key,
        reply: CheckoutReply,
        cx: &mut Context<Self>,
    ) -> bool {
        let CheckoutReply { progress, result } = reply;
        let request = progress.session;
        let Some(flow) = self.plan.as_mut().filter(|f| f.owns(&progress)) else {
            return false;
        };
        flow.checkout = None;
        flow.pending = false;
        let generation = flow.generation;
        let active = !self.overview
            && !self.actions.readonly
            && self
                .tabs
                .get(self.active)
                .is_some_and(|tab| progress.current(key, tab, &flow.repo));
        if !active {
            self.actions.busy = false;
            self.plan = None;
            trace(self.startup, "checkout-stale");
            if let Some(tab) = self.tabs.iter_mut().find(|t| t.key(Scope::Load) == key) {
                tab.stale = true;
            }
            return true;
        }

        let result = match result {
            Ok(CheckoutOutcome::Preview(plan)) => {
                self.actions.busy = false;
                trace(self.startup, "checkout-preview");
                self.accept_plan(generation, Ok(Arc::new(Plan::Checkout(plan.into()))), cx);
                return true;
            }
            Err(error)
                if !matches!(progress.request, CheckoutRequest::Confirmed(..))
                    && progress.state.lock().unwrap().phase == Phase::Checking =>
            {
                self.actions.busy = false;
                trace(self.startup, "checkout-rejected");
                if matches!(progress.request, CheckoutRequest::Direct(..)) {
                    self.activity.record_request(
                        Some(request),
                        flow.title(),
                        activity::Outcome::Incomplete,
                    );
                }
                self.accept_plan(generation, Err(error.to_string()), cx);
                return true;
            }
            Err(error) => Err(error),
            Ok(CheckoutOutcome::Switched(message)) => Ok(message),
        };
        // Keep the existing write journal, modal cleanup and invalidation
        // of sibling checkouts for both direct and explicitly approved writes.
        let success = result.is_ok();
        let source = flow.repo.clone();
        let changed = self.event(Event(key, Payload::Written(request, result)), cx);
        if success {
            let (branch, oid) = progress.request.target();
            if let Some(oid) = oid {
                trace(self.startup, "checkout-refresh");
                let tab = &self.tabs[self.active];
                if let Some(started) = tab.refresh_started {
                    self.watch.cover_prior(tab.id, started);
                }
                self.checkout_refresh = Some(CheckoutRefresh::new(
                    tab,
                    source,
                    branch,
                    oid,
                    progress.started,
                ));
            }
        }
        changed
    }
}
