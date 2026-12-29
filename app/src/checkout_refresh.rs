//! The Git worker finishing is not a usable repository view. Wait for the
//! complete history and freshly loaded status, refs and worktree outline.
//! Check the rendered generation once more on the following GPUI frame.
use super::*;

pub(crate) struct CheckoutRefresh {
    visit: history::HistoryVisit,
    expected: Repository,
    started: Instant,
    history: Option<worker::Key>,
    status: Option<worker::Key>,
    outline: Option<worker::Key>,
    queued: bool,
}

impl CheckoutRefresh {
    pub(super) fn new(
        tab: &Tab,
        mut expected: Repository,
        branch: &str,
        oid: &str,
        started: Instant,
    ) -> Self {
        expected.branch = Some(branch.to_owned());
        expected.head = Some(oid.to_owned());
        Self {
            visit: tab.history_visit(),
            expected,
            started,
            history: None,
            status: None,
            outline: None,
            queued: false,
        }
    }

    fn target(&self, tab: &Tab) -> bool {
        !tab.stale
            && !tab.parked
            && tab.offline.is_none()
            && tab.path == self.expected.root
            && tab.repo.as_ref() == Some(&self.expected)
    }

    // Called synchronously around a watcher reload only. Do not adopt a
    // manual F5, a different tab visit or an already changed checkout. The
    // next Open must still match the original physical checkout and new HEAD.
    pub(crate) fn follow_watch(
        &mut self,
        before: history::HistoryVisit,
        tab: &Tab,
        startup: Instant,
    ) {
        if before == self.visit && before != tab.history_visit() && self.target(tab) {
            self.visit = tab.history_visit();
            self.history = None;
            self.status = None;
            self.outline = None;
            self.queued = false;
            trace(startup, "checkout-refresh-watch");
        }
    }

    pub(crate) fn installed(&mut self, tab: &Tab, startup: Instant, scope: Scope) {
        if self.visit != tab.history_visit() || !self.target(tab) {
            return;
        }
        let (slot, event) = match scope {
            Scope::History => (&mut self.history, "checkout-view-history"),
            Scope::Status => (&mut self.status, "checkout-view-status"),
            Scope::Summary => (&mut self.outline, "checkout-view-refs"),
            _ => return,
        };
        *slot = Some(tab.key(scope));
        trace(startup, event);
    }

    fn pending(&self, tab: &Tab) -> bool {
        tab.loading
            || tab.status_pending
            || tab.topology_pending
            || tab.sidebar.rebuilding()
            || tab.dirty.is_some()
    }

    fn ready(&self, tab: &Tab) -> bool {
        self.visit == tab.history_visit()
            && self.history == Some(tab.key(Scope::History))
            && self.status == Some(tab.key(Scope::Status))
            && self.outline == Some(tab.key(Scope::Summary))
            && !self.pending(tab)
            && tab.history_settled()
            && self.target(tab)
            && tab.status.is_some()
            && tab.current_branch_index().is_some()
    }
}

impl Shell {
    pub(crate) fn checkout_refresh_label(&self) -> Option<String> {
        let refresh = self.checkout_refresh.as_ref()?;
        let tab = self.tabs.get(self.active)?;
        let message = if tab.loading {
            "正在刷新提交历史"
        } else if tab.status_pending {
            "正在刷新工作区"
        } else if tab.topology_pending || tab.sidebar.rebuilding() {
            "正在刷新分支和工作树"
        } else {
            "正在更新视图"
        };
        Some(format!(
            "{message}  ·  {:.1} 秒",
            refresh.started.elapsed().as_secs_f32()
        ))
    }

    pub(crate) fn observe_checkout_refresh(&mut self, w: &mut Window, cx: &Context<Self>) {
        let Some(refresh) = &self.checkout_refresh else {
            return;
        };
        let Some(tab) = self
            .tabs
            .get(self.active)
            .filter(|t| !self.overview && self.can_open() && refresh.visit == t.history_visit())
        else {
            self.checkout_refresh = None;
            trace(self.startup, "checkout-refresh-stale");
            return;
        };
        if refresh.queued || refresh.pending(tab) {
            return;
        }
        if !refresh.ready(tab) {
            if refresh.history.is_none() || !tab.problem.is_empty() || tab.history_settled() {
                self.checkout_refresh = None;
                trace(self.startup, "checkout-refresh-incomplete");
            }
            return;
        }
        let visit = refresh.visit;
        let frame = tab.history_frame();
        let outline = tab.key(Scope::Summary);
        let status = tab.key(Scope::Status);
        self.checkout_refresh.as_mut().unwrap().queued = true;
        let weak = cx.weak_entity();
        w.on_next_frame(move |_, cx| {
            let _ = weak.update(cx, |s, cx| {
                let Some(refresh) = s.checkout_refresh.as_mut().filter(|r| r.visit == visit) else {
                    return;
                };
                refresh.queued = false;
                // A HEAD notification may be waiting for the next 250 ms
                // drain. Never label the old frame ready ahead of that read.
                if let Some(t) = s
                    .tabs
                    .get_mut(s.active)
                    .filter(|t| t.history_visit() == visit)
                    && let Some(change) = s.watch.take_change(t.id)
                {
                    t.changed(change);
                }
                if !s.overview
                    && s.can_open()
                    && s.tabs.get(s.active).is_some_and(|t| {
                        t.history_frame() == frame
                            && t.key(Scope::Summary) == outline
                            && t.key(Scope::Status) == status
                            && s.checkout_refresh.as_ref().is_some_and(|r| r.ready(t))
                    })
                {
                    s.checkout_refresh = None;
                    trace(s.startup, "checkout-ready");
                }
                cx.notify();
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, CheckoutRefresh, Impact, Instant, Pending, Ref, RefKind, Scope, Tab};
    use crate::open_location::companion_tests::{Sample, init};

    fn fixture() -> (Sample, Tab, CheckoutRefresh) {
        let path = Sample::new();
        let mut repo = init(&path.0);
        let oid = "a".repeat(40);
        repo.branch = Some("expected".into());
        repo.head = Some(oid.clone());
        let mut t = Tab::new(11, repo.root.clone(), false);
        t.repo = Some(repo);
        t.refs = Arc::new(vec![Ref {
            kind: RefKind::Local,
            name: "expected".into(),
            full_name: "refs/heads/expected".into(),
            id: oid.clone(),
            current: true,
            upstream: None,
        }]);
        let start = Instant::now();
        let refresh = CheckoutRefresh::new(&t, t.repo.clone().unwrap(), "expected", &oid, start);
        (path, t, refresh)
    }

    #[test]
    fn one_successful_git_command_or_an_old_history_is_not_a_ready_frame() {
        let (_path, mut t, mut refresh) = fixture();
        let start = Instant::now();
        assert!(!refresh.ready(&t));
        t.status = Some(Arc::default());
        refresh.installed(&t, start, Scope::Status);
        refresh.installed(&t, start, Scope::Summary);
        refresh.installed(&Tab::new(12, t.path.clone(), false), start, Scope::History);
        assert!(!refresh.ready(&t));
        refresh.installed(&t, start, Scope::History);
        assert!(refresh.ready(&t));
        t.status_pending = true;
        assert!(!refresh.ready(&t));
        t.status_pending = false;
        t.topology_pending = true;
        assert!(!refresh.ready(&t));
        t.topology_pending = false;
        t.panel.request.next();
        assert!(!refresh.ready(&t));
        refresh.installed(&t, start, Scope::History);
        assert!(refresh.ready(&t));
        Arc::make_mut(&mut t.refs)[0].id = "b".repeat(40);
        assert!(!refresh.ready(&t));
        Arc::make_mut(&mut t.refs)[0].id = "a".repeat(40);
        t.repo.as_mut().unwrap().branch = Some("same-tip".into());
        assert!(!refresh.ready(&t));
        t.repo.as_mut().unwrap().branch = Some("expected".into());
        t.visited += 1;
        assert!(!refresh.ready(&t));
    }

    #[test]
    fn watcher_before_next_frame_discards_all_old_evidence_and_follows_only_this_visit() {
        let (_path, mut t, mut refresh) = fixture();
        let now = Instant::now();
        t.status = Some(Arc::default());
        for scope in [Scope::History, Scope::Status, Scope::Summary] {
            refresh.installed(&t, now, scope);
        }
        assert!(refresh.ready(&t));
        refresh.queued = true;
        let before = t.history_visit();
        t.dirty = Some(Pending::new(Impact::Full, now));
        assert!(!refresh.ready(&t));
        t.dirty = None;
        t.requests[Scope::Load as usize].next();
        refresh.follow_watch(before, &t, now);
        assert_ne!(refresh.visit, before);
        assert!(!refresh.queued && !refresh.ready(&t));
        for scope in [Scope::History, Scope::Summary] {
            refresh.installed(&t, now, scope);
            assert!(!refresh.ready(&t));
        }
        refresh.installed(&t, now, Scope::Status);
        assert!(refresh.ready(&t));
        let accepted = refresh.visit;
        t.visited += 1;
        let next_visit = t.history_visit();
        t.requests[Scope::Load as usize].next();
        refresh.follow_watch(next_visit, &t, now);
        assert_eq!(refresh.visit, accepted);
        assert!(!refresh.ready(&t));
    }

    #[test]
    fn watcher_cannot_accept_a_manual_reload_new_head_or_same_path_replacement() {
        let (path, mut t, mut refresh) = fixture();
        let start = Instant::now();
        let before = t.history_visit();
        let expected = t.repo.clone().unwrap();
        t.requests[Scope::Load as usize].next();
        let manual = t.history_visit();
        t.requests[Scope::Load as usize].next();
        refresh.follow_watch(manual, &t, start);
        assert_eq!(refresh.visit, before);
        t.repo.as_mut().unwrap().head = Some("b".repeat(40));
        refresh.follow_watch(before, &t, start);
        assert_eq!(refresh.visit, before);
        t.repo = Some(expected.clone());
        t.repo.as_mut().unwrap().branch = Some("same-tip".into());
        refresh.follow_watch(before, &t, start);
        assert_eq!(refresh.visit, before);
        std::fs::rename(path.0.join(".git"), path.0.join("saved.git")).unwrap();
        let mut replacement = init(&path.0);
        replacement.branch = expected.branch;
        replacement.head = expected.head;
        t.repo = Some(replacement);
        refresh.follow_watch(before, &t, start);
        assert_eq!(refresh.visit, before);
        assert!(!refresh.target(&t));
    }
}
