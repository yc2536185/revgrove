#![windows_subsystem = "windows"]
mod actions;
mod activity;
mod auto_branch;
mod bisect;
mod cache;
mod catalog;
mod change_list;
mod checkout_guard;
mod commit_info;
mod commit_menu;
mod conflict;
mod dashboard;
mod draft_guard;
mod glyph;
mod history_focus;
mod session_guard;
mod settings;
mod snapshot;
use settings::Settings;
mod connect;
mod custom_action;
mod diff_view;
mod editor;
mod exchange;
mod explorer;
mod file_inspect;
#[cfg(test)]
#[path = "../../crates/operations/tests/support/fixture_git.rs"]
mod fixture_git;
mod history;
mod hub;
mod image_diff;
mod input;
mod instance;
mod interactive;
mod layout;
mod modules;
mod native;
mod navigation;
mod open_location;
mod paged_view;
mod patch_dialog;
mod plans;
mod preferences;
mod probe;
mod programs;
mod recovery;
mod repository_settings;
mod review;
mod revision;
mod runtime;
mod scroll;
mod sidebar;
mod sync;
mod toolbar;
mod ui;
mod viewer;
mod watch;
#[cfg(windows)]
mod windows_digest;
mod worker;
use gpui::{prelude::*, *};
use input::TextInput;
use revgrove_diff::DiffDocument;
use revgrove_git::watch::{Impact, Pending};
use revgrove_git::{Change, DiffTarget, Ref, Repository, Worktree};
use revgrove_graph::Highlight;
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use watch::WatchSet;
use worker::{Event, History, Jobs, Payload, Request, Scope, trace};

#[derive(Default)]
struct Tab {
    id: u64,
    path: PathBuf,
    repo: Option<Repository>,
    offline: Option<open_location::Binding>,
    root_only: bool,
    open_boundary: open_location::Boundary,
    opening_view: Option<snapshot::Request>,
    demo: bool,
    loading: bool,
    stale: bool,
    visited: u64,
    parked: bool,
    saved: Option<cache::SavedView>,
    resume_file: Option<PathBuf>,
    open_file: Option<PathBuf>,
    refs: Arc<Vec<Ref>>,
    trees: Arc<hub::TreeList>,
    sidebar: sidebar::Sidebar,
    status: Option<Arc<[Change]>>,
    operation: conflict::Indicator,
    history: Arc<History>,
    panel: history::Panel,
    visible: Vec<usize>,
    selected: Option<usize>,
    base: Option<usize>,
    target: Option<DiffTarget>,
    custom_compare: Option<String>,
    files: Vec<Change>,
    detail_reads: viewer::DetailReads,
    file: Option<usize>,
    patch: Option<Arc<DiffDocument>>,
    file_view: Option<actions::FileRead>,
    commit_draft: Option<Entity<TextInput>>,
    history_search: Option<Entity<TextInput>>,
    query: String,
    media: Option<Box<image_diff::ImageDiff>>,
    resume_image: Option<image_diff::ViewState>,
    paged: Option<paged_view::State>,
    show_local: bool,
    staged: bool,
    high: Option<Highlight>,
    problem: String,
    requests: [Request; 5],
    limit: usize,
    dirty: Option<Pending>,
    refresh_started: Option<Instant>,
    status_pending: bool,
    topology_pending: bool,
    list_scroll: UniformListScrollHandle,
    change_list: change_list::ChangeListState,
    inspect_scroll: UniformListScrollHandle,
    diff_scroll: UniformListScrollHandle,
    diff: diff_view::DiffState,
    line: Option<usize>,
    anchor: Option<usize>,
    offset: f32,
    options: revgrove_git::DiffOptions,
    detail_open: bool,
    history_only: bool,
    metadata: commit_info::Inspector,
    preview: bool,
    inspecting: Option<bool>,
    inspected: file_inspect::Rows,
    inspector: file_inspect::State,
    inspect_target: Option<file_inspect::Location>,
    encoding: revgrove_diff::DiffEncoding,
}
impl Tab {
    fn new(id: u64, path: PathBuf, demo: bool) -> Self {
        Self {
            id,
            path,
            demo,
            limit: history::PAGE,
            ..Default::default()
        }
    }
    fn suspend_checkout(&mut self, jobs: &Jobs, message: String) {
        // Keep the path, draft and previous identity for explicit recovery,
        // while dropping anything that could target a no-longer-present repo.
        self.retire_data(jobs);
        if let Some(bound) = self.repo.take() {
            self.offline = Some(open_location::Binding::Known(bound))
        }
        self.requests.iter_mut().for_each(Request::next);
        self.panel.reset_requests();
        self.selected = None;
        self.base = None;
        self.high = None;
        self.saved = None;
        self.target = None;
        self.open_file = None;
        self.resume_file = None;
        self.custom_compare = None;
        self.operation = Default::default();
        self.clear_patch();
        self.change_list.unload(jobs);
        self.dirty = None;
        self.stale = false;
        self.loading = false;
        self.preview = false;
        self.parked = false;
        self.status_pending = false;
        self.topology_pending = false;
        self.problem = message;
    }
    fn refresh(&mut self, jobs: &Jobs) {
        self.exit_revisions_for_reload();
        self.parked = false;
        self.refresh_started = Some(Instant::now());
        self.status_pending = false;
        self.topology_pending = false;
        self.requests.iter_mut().for_each(Request::next);
        self.panel.reset_requests();
        self.loading = true;
        self.preview = false;
        self.stale = false;
        self.dirty = None;
        self.problem.clear();
        let key = self.key(Scope::Load);
        let token = self.requests[0].token.clone();
        if let Some(view) = &self.opening_view {
            view.load(self, jobs, token);
        } else if self.demo {
            jobs.demo(key, token.clone());
            jobs.run(
                self.key(Scope::File),
                self.requests[2].token.clone(),
                |_| Ok(Payload::Patch(Arc::new(worker::demo_patch()))),
            );
        } else {
            jobs.open(
                key,
                token,
                self.path.clone(),
                if self.root_only {
                    open_location::Location::Exact
                } else {
                    open_location::Location::Discover(self.open_boundary.clone())
                },
                self.binding(),
            );
        }
    }
    fn key(&self, s: Scope) -> worker::Key {
        let request = match s {
            Scope::History => &self.panel.request,
            Scope::HistoryFilter => &self.panel.filter,
            Scope::Metadata => &self.metadata.request,
            _ => &self.requests[s as usize],
        };
        (self.id, s, request.generation)
    }
    fn choose(&mut self, index: usize, compare: bool, jobs: &Jobs) {
        let Some(commit) = self.history.commits.get(index).cloned() else {
            return;
        };
        self.base = if compare {
            self.selected.filter(|&i| i != index)
        } else {
            None
        };
        self.selected = Some(index);
        if compare {
            self.history_only = false;
        }
        if self.base.is_some() {
            self.detail_open = false;
            self.metadata.clear();
        }
        self.custom_compare = None;
        self.show_local = false;
        self.highlight_selection();
        if self.demo {
            return;
        }
        let Some(repo) = self.repo.clone() else {
            return;
        };
        let target = match self.base {
            Some(b) => DiffTarget::Range(self.history.commits[b].id.clone(), commit.id.clone()),
            None => DiffTarget::Commit(commit.id.clone()),
        };
        self.requests[1].next();
        self.requests[2].next();
        self.target = Some(target.clone());
        self.files.clear();
        self.change_list.reset(&self.files);
        self.clear_patch();
        if self.history_only {
            // A quick walk across the graph must not start hidden Git reads.
            // The last selected OID is loaded when the lower pane returns.
            self.metadata.clear();
            self.metadata.deferred_files = true;
            return;
        }
        if self.detail_open {
            self.metadata.deferred_files = true;
            self.show_details(true, jobs);
            return;
        }
        jobs.files(
            self.key(Scope::Detail),
            self.requests[1].token.clone(),
            repo,
            target,
        );
    }
    fn clear_patch(&mut self) {
        if self.comparing_file_revisions() {
            self.diff.close_revision_fields();
        }
        self.diff.reset();
        self.media = None;
        self.resume_image = None;
        self.paged = None;
        self.file = None;
        self.inspect_scroll = UniformListScrollHandle::new();
        self.inspected.clear();
        self.inspecting = None;
        self.inspector = Default::default();
        self.offset = 0.;
        self.patch = None;
        self.file_view = None;
        self.line = None;
        self.anchor = None;
        self.diff_scroll = UniformListScrollHandle::new();
    }
    fn select_file(&mut self, index: usize, jobs: &Jobs) {
        let (Some(repo), Some(mut target), Some(file)) = (
            self.repo.clone(),
            self.target.clone(),
            self.files.get(index).cloned(),
        ) else {
            return;
        };
        if file.is_untracked() {
            target = DiffTarget::Untracked
        }
        self.requests[2].next();
        self.clear_patch();
        self.file = Some(index);
        self.change_list.focus_file(index);
        self.file_view = jobs.patch(
            self.key(Scope::File),
            self.requests[2].token.clone(),
            repo,
            target,
            file,
            self.options,
        );
    }
    fn local(&mut self, staged: bool, jobs: &Jobs) {
        let previous = self
            .file
            .and_then(|i| self.files.get(i))
            .map(|c| c.path.clone())
            .or_else(|| self.resume_file.take());
        self.local_path(staged, previous, jobs)
    }
    fn local_path(&mut self, staged: bool, previous: Option<PathBuf>, jobs: &Jobs) {
        self.history_only = false;
        self.detail_open = false;
        self.metadata.clear();
        self.requests[1].next();
        self.requests[2].next();
        self.clear_patch();
        self.custom_compare = None;
        self.show_local = true;
        self.staged = staged;
        self.base = None;
        self.target = Some(if staged {
            DiffTarget::Staged
        } else {
            DiffTarget::Worktree
        });
        self.files = self
            .status
            .as_deref()
            .unwrap_or_default()
            .iter()
            .filter(|c| change_list::included(c, staged))
            .cloned()
            .collect();
        self.change_list.reset(&self.files);
        self.change_list
            .set_other(self.status.as_deref().unwrap_or_default(), staged);
        let index = self
            .files
            .iter()
            .position(|c| Some(&c.path) == previous.as_ref())
            .unwrap_or(0);
        self.select_file(index, jobs);
    }

    fn status(&mut self, jobs: &Jobs) {
        if let Some(repo) = self.repo.clone().filter(|r| !r.bare) {
            self.status_pending = true;
            self.requests[3].next();
            jobs.run(
                self.key(Scope::Status),
                self.requests[3].token.clone(),
                move |c| {
                    let read_started = Instant::now();
                    repo.status(c).map(|changes| Payload::Status {
                        operation: conflict::Indicator::read(&repo, &changes),
                        changes: changes.into(),
                        read_started,
                    })
                },
            );
        }
    }
    fn topology(&mut self, jobs: &Jobs) {
        if let Some(repo) = self.repo.clone() {
            let read = self.background_topology_read();
            jobs.run(
                self.key(Scope::Load),
                self.requests[0].token.clone(),
                move |c| Ok(Payload::Branches(read, sidebar::Topology::load(&repo, c))),
            );
        }
    }

    fn changed(&mut self, change: Pending) {
        // A completed write already schedules a full read. Cover only
        // notifications that precede that read, never later external edits.
        if self
            .refresh_started
            .is_some_and(|start| change.last <= start)
        {
            return;
        }
        if let Some(pending) = &mut self.dirty {
            pending.merge(change);
        } else {
            self.dirty = Some(change);
        }
    }

    fn refresh_due(&mut self, active: bool, jobs: &Jobs, startup: Instant) -> bool {
        let Some(pending) = self.dirty else {
            return false;
        };
        if self.loading || !pending.due(Instant::now()) {
            return false;
        }
        if !active {
            self.dirty = None;
            self.stale = true;
            return true;
        }
        let impact = pending.impact;
        if (impact.status() && self.status_pending) || (impact.topology() && self.topology_pending)
        {
            return false;
        }
        self.dirty = None;
        if impact == Impact::Full || self.repo.is_none() {
            trace(startup, "watch-full");
            self.refresh(jobs);
        } else {
            if impact.status() {
                self.status(jobs);
            }
            if impact.topology() {
                self.topology(jobs);
            }
        }
        true
    }

    fn title(&self) -> String {
        if self.demo {
            "压力测试".into()
        } else {
            label(&self.path)
        }
    }
}
impl Tab {
    fn cancel(&mut self) {
        self.panel.cancel();
        self.metadata.clear();
        if let Some(page) = &mut self.paged {
            page.cancel();
        }
        for r in &self.requests {
            r.token.cancel();
        }
    }
}
fn label(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}
fn short(s: &str) -> &str {
    s.get(..8).unwrap_or(s)
}

struct Shell {
    activity: activity::Activity,
    input_menu: Option<input::Menu>,
    draft_review: Option<draft_guard::Review>,
    session_warning: Option<session_guard::Warning>,
    comparisons: Vec<programs::Comparison>,
    interactive: Option<interactive::Dialog>,
    bisection: Option<bisect::Dialog>,
    revisions: Option<revision::Browser>,
    relations: Option<history::Inspector>,
    tabs: Vec<Tab>,
    demo_only: bool,
    version_window: bool,
    transient: bool,
    _owner: Option<Box<instance::Owner>>,
    active: usize,
    next: u64,
    jobs: Jobs,
    watch: WatchSet,
    settings: Settings,
    dashboard: dashboard::Dashboard,
    focus: FocusHandle,
    search: Entity<TextInput>,
    startup: Instant,
    frame_theme: Option<bool>,
    frame_title: String,
    notice: String,
    #[cfg(windows)]
    explorer_request: u64,
    drag: u8,
    scroll_drag: Option<scroll::Drag>,
    overview: bool,
    menu: Option<commit_menu::Menu>,
    file_menu: Option<change_list::FileMenu>,
    tab_strip: navigation::Strip,
    nav: navigation::Navigation,
    preferences: Option<preferences::Panel>,
    exchange: Option<exchange::Dialog>,
    actions: actions::DialogState,
    auto_branch_write: Option<auto_branch::PendingBranch>,
    checkout_refresh: Option<plans::CheckoutRefresh>,
    plan: Option<plans::Flow>,
    recovery_open: bool,
    conflict: Option<conflict::Inspector>,
    hub: Option<hub::Hub>,
    connect: Option<connect::ConnectDialog>,
    sync: Option<sync::SyncDialog>,
    patch_dialog: Option<patch_dialog::PatchDialog>,
    modules: Option<modules::Dialog>,
    repository_settings: Option<repository_settings::Dialog>,
}
impl Shell {
    fn new(
        prepared: Prepared,
        startup: Instant,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let Prepared {
            jobs,
            events,
            paths,
            demo,
            owner,
            readonly,
            mut settings,
            preload,
            view,
            companion,
        } = prepared;
        #[cfg(feature = "ui-diagnostics")]
        probe::observe(window, cx);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let search = TextInput::create("搜索历史", cx);

        if settings.sidebar < 150. {
            settings.sidebar = 228.;
        }
        if settings.split < 120. {
            settings.split = 320.;
        }
        if settings.files < 120. {
            settings.files = 254.;
        }
        if settings.choices.system_contrast {
            settings.windows_contrast = native::system_contrast();
        }
        if settings.choices.system_theme {
            settings.light = preferences::system_light(window)
        }
        cx.observe_window_appearance(window, |s, w, cx| {
            if s.settings.choices.system_theme {
                s.settings.light = preferences::system_light(w);
                cx.notify()
            }
        })
        .detach();
        let warning = settings.error.clone().unwrap_or_default();
        let mut app = Self {
            activity: Default::default(),
            input_menu: None,
            draft_review: None,
            session_warning: None,
            comparisons: Vec::new(),
            interactive: None,
            bisection: None,
            revisions: None,
            relations: None,
            tabs: vec![],
            demo_only: demo,
            version_window: view.is_some(),
            transient: owner.is_none() || readonly,
            _owner: owner,
            active: 0,
            next: 0,
            watch: WatchSet::new(),
            jobs,
            settings,
            dashboard: dashboard::Dashboard::new(cx),
            focus,
            search,
            startup,
            frame_theme: None,
            frame_title: String::new(),
            notice: warning,
            #[cfg(windows)]
            explorer_request: 0,
            drag: 0,
            scroll_drag: None,
            overview: false,
            menu: None,
            file_menu: None,
            tab_strip: Default::default(),
            nav: Default::default(),
            preferences: None,
            exchange: None,
            actions: actions::DialogState::new(readonly || demo, cx),
            auto_branch_write: None,
            checkout_refresh: None,
            plan: None,
            recovery_open: false,
            conflict: None,
            hub: None,
            connect: None,
            sync: None,
            patch_dialog: None,
            modules: None,
            repository_settings: None,
        };
        app.dashboard.observe(cx);
        if let Some(owner) = &app._owner {
            Self::receive_opens(owner.pending.clone(), window, cx);
            trace(startup, "dispatch-ready");
        }
        let restore = paths.is_empty() && !demo;
        let open = if restore {
            app.settings.library.active().tabs.clone()
        } else {
            paths
        };
        app.insert_paths(open);
        if demo {
            app.insert("demo".into(), true);
        }
        if !app.tabs.is_empty() {
            let index = if restore {
                app.settings
                    .library
                    .active()
                    .selected
                    .min(app.tabs.len() - 1)
            } else {
                0
            };
            if let Some(request) = preload {
                app.tabs[index].requests[0] = request;
                app.tabs[index].loading = true;
            }
            if let Some(view) = view {
                app.tabs[index].opening_view = Some(view);
                app.tabs[index].root_only = true;
                app.settings.collapse_sidebar = true;
                app.settings.collapse_files = false;
                app.settings.choices.horizontal_history = false;
                app.settings.split = 150.;
            }
            if let Some(stamp) = companion {
                app.tabs[index].root_only = true;
                app.tabs[index].offline = Some(open_location::Binding::Stamp(stamp));
            }
            app.switch(index);
        }
        if app.tabs.is_empty() || (restore && app.settings.choices.home) {
            app.overview = true;
            app.reload_dashboard();
        }
        cx.observe_window_activation(window, |s, w, cx| {
            if !w.is_window_active() {
                if let Some(t) = s.tabs.get_mut(s.active) {
                    t.panel.cancel_commit_click();
                    t.sidebar.cancel_first_click();
                }
                if let Some(h) = s.hub.as_mut() {
                    h.cancel_branch_click();
                }
                let had_flyout = s.input_menu.take().is_some()
                    | s.nav.palette.take().is_some()
                    | s.menu.take().is_some()
                    | s.file_menu.take().is_some()
                    | s.nav.tab_menu.take().is_some();
                s.drag = 0;
                s.scroll_drag = None;
                if had_flyout {
                    s.focus.focus(w, cx);
                    cx.notify();
                }
            }
        })
        .detach();
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |w, cx| {
            weak.upgrade()
                .is_none_or(|e| e.update(cx, |s, cx| s.allow_close(w, cx)))
        });
        cx.spawn(async move |this, cx| {
            while let Ok(ev) = events.recv().await {
                if this
                    .update(cx, |app, cx| {
                        let mut redraw = app.event(ev, cx);
                        for ev in std::iter::from_fn(|| events.try_recv().ok()).take(256) {
                            redraw |= app.event(ev, cx);
                        }
                        if redraw {
                            app.trim_cache();
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let mut contrast_checked = Instant::now();
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                if this
                    .update(cx, |s, cx| {
                        // WM_SETTINGCHANGE does not always change GPUI's light/dark appearance.
                        // Only query Windows when the user opted into system contrast.
                        if s.settings.choices.system_contrast
                            && contrast_checked.elapsed() >= Duration::from_secs(2)
                        {
                            contrast_checked = Instant::now();
                            let current = native::system_contrast();
                            if current != s.settings.windows_contrast {
                                s.settings.windows_contrast = current;
                                s.frame_theme = None;
                                cx.notify();
                            }
                        }
                        if let Err(error) = s.settings.flush_selection(Instant::now()) {
                            s.notice = format!("配置保存失败 · {error}");
                            cx.notify();
                        }
                        s.comparisons.retain_mut(programs::Comparison::active);
                        if s.activity.tick()
                            || s.checkout_in_progress()
                            || s.auto_branch_write.is_some()
                        {
                            cx.notify()
                        }
                        let mut incoming = s.watch.drain();
                        if let Some(notice) = incoming.notice {
                            s.notice = notice;
                            cx.notify();
                        }
                        for (i, t) in s.tabs.iter_mut().enumerate() {
                            if let Some(change) = incoming.changes.remove(&t.id) {
                                t.changed(change);
                            }
                            if i == s.active
                                && !s.actions.busy
                                && s.actions.page.is_none()
                                && s.plan.is_none()
                                && t.history_due(&s.jobs)
                            {
                                cx.notify();
                            }
                            let before = t.history_visit();
                            if !s.actions.busy
                                && s.actions.page.is_none()
                                && s.plan.is_none()
                                && t.refresh_due(i == s.active, &s.jobs, s.startup)
                            {
                                if i == s.active
                                    && !s.overview
                                    && let Some(refresh) = &mut s.checkout_refresh
                                {
                                    refresh.follow_watch(before, t, s.startup);
                                }
                                cx.notify();
                            }
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        trace(startup, "window-created");
        app
    }
    fn allow_close(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        self.session_warning.is_none()
            && self.pre_exit_checks(w, cx)
            && !self.show_drafts(true, w, cx)
            && self.persist_on_exit(w, cx)
    }
    fn window_can_finish(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        self.session_warning.is_none() && self.pre_exit_checks(w, cx) && self.persist_on_exit(w, cx)
    }
    fn pre_exit_checks(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.external_merge_running() {
            self.notice = "请先关闭外部合并程序，或在冲突界面放弃接收结果".into();
            trace(self.startup, "merge-tool-close-blocked");
            cx.notify();
            return false;
        }
        if self
            .revisions
            .as_mut()
            .is_some_and(revision::Browser::cancel_pending_save)
        {
            cx.notify();
            return false;
        }
        if self.actions.busy {
            self.notice = "Git 正在写入，请等待操作完成".to_owned();
            cx.notify();
            return false;
        }
        !self.guard_conflict_window(w, cx) && !self.guard_composer(true, w, cx)
    }
    fn persist_on_exit(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(bounds) = native::Placement::capture(w.window_bounds()) {
            self.settings.window = Some(bounds);
        }
        if let Err(e) = self.try_save() {
            self.warn_session_exit(e, w, cx);
            return false;
        }
        self.cancel_tabs();
        true
    }
    fn cancel_tabs(&mut self) {
        for tab in &mut self.tabs {
            tab.cancel();
        }
    }
    fn save(&mut self) {
        if let Err(e) = self.try_save() {
            self.notice = format!("配置保存失败 · {e}");
        }
    }
    fn try_save(&mut self) -> std::io::Result<()> {
        // Tab order, groups, pins and recency also change in transient windows.
        self.dashboard.catalog_changed();
        if self.transient || self.tabs.get(self.active).is_some_and(|t| t.demo) {
            return Ok(());
        }
        let tabs = self
            .tabs
            .iter()
            .filter(|t| !t.demo)
            .map(|t| t.path.clone())
            .collect();
        let selected = self
            .tabs
            .iter()
            .take(self.active)
            .filter(|t| !t.demo)
            .count();
        self.settings.library.active_mut().set_tabs(tabs, selected);
        self.settings.save()
    }
    fn insert(&mut self, path: PathBuf, demo: bool) -> usize {
        if let Some(i) = self
            .tabs
            .iter()
            .position(|t| t.path == path && t.demo == demo)
        {
            return i;
        }
        if !demo {
            self.settings.library.active_mut().ensure(&path);
        }
        self.push_new_tab(path, demo)
    }
    fn push_new_tab(&mut self, path: PathBuf, demo: bool) -> usize {
        self.next += 1;
        let mut tab = Tab::new(self.next, path, demo);
        if !demo {
            self.settings.library.active_mut().forget_closed(&tab.path);
            tab.diff.use_defaults(&self.settings.choices);
            tab.offline = self.settings.library.active().checkouts.binding(&tab.path);
            tab.root_only = tab.offline.is_some()
                || self
                    .settings
                    .requires_root(&tab.path, self.item_for_tab(&tab));
            if !tab.root_only {
                tab.open_boundary = self.open_boundary(&tab.path);
            }
        }
        self.tabs.push(tab);
        self.tabs.len() - 1
    }
    fn switch(&mut self, index: usize) {
        self.show_tab(index, false)
    }
    fn activate_tab(&mut self, index: usize) {
        self.show_tab(index, true)
    }
    fn show_tab(&mut self, index: usize, selection_only: bool) {
        self.file_menu = None;
        self.interactive = None;
        self.bisection = None;
        self.hub = None;
        self.recovery_open = false;
        self.conflict = None;
        self.revisions = None;
        self.relations = None;
        let Some(t) = self.tabs.get_mut(index) else {
            return;
        };
        self.dashboard.cancel();
        self.next += 1;
        t.visited = self.next;
        if t.parked {
            trace(self.startup, "tab-resumed");
        }
        self.active = index;
        self.tab_strip.reveal(index);
        self.nav.tab_menu = None;
        self.nav.zen = false;
        self.notice = self.settings.error.clone().unwrap_or_default();
        self.overview = false;
        self.menu = None;
        if (t.stale || (t.repo.is_none() && t.history.commits.is_empty())) && !t.loading {
            t.refresh(&self.jobs);
        } else {
            t.reload_image(&self.jobs);
        }
        t.history_input(&t.query.clone(), self.settings.topo, &self.jobs, false);
        let selected = selection_only
            && !t.demo
            && (self.transient
                || self
                    .settings
                    .select_existing(index, &t.path, Instant::now()));
        self.trim_cache();
        if !selected {
            self.save();
        }
    }
    fn retire_tab(&mut self, mut closed: Tab) {
        let space = self.settings.library.active_mut();
        if self.transient {
            // A detached session skips set_tabs in try_save. Retire the
            // restored slot too so relink cannot see a phantom open tab.
            // Do not drop bindings for unrelated entries in the private copy.
            space.remove_tab(&closed.path);
        } else {
            space.checkouts.forget(&closed.path);
        }
        closed.retire_data(&self.jobs);
        self.dashboard.drafts.keep(&mut closed);
    }
    fn close(&mut self, i: usize) {
        if self.actions.busy || i >= self.tabs.len() {
            return;
        }
        let selected = i == self.active;
        self.remove_tab_at(i);
        if self.tabs.is_empty() {
            self.overview = true;
            self.reload_dashboard();
            self.save();
        } else if selected && !self.overview {
            self.switch(self.active)
        } else {
            self.save();
        }
    }
    fn remove_tab_at(&mut self, i: usize) {
        let replaced_in_overview = self.overview && i == self.active;
        let closed = self.tabs.remove(i);
        if self.nav.tab_menu.is_some_and(|(id, _)| closed.id == id) {
            self.nav.tab_menu = None;
        }
        self.retire_tab(closed);
        self.active = self
            .active
            .saturating_sub(usize::from(i < self.active))
            .min(self.tabs.len().saturating_sub(1));
        if replaced_in_overview {
            // Keep the overview visible. Selection moved, but the successor
            // hasn't been visited yet and may not even have a repository.
            self.dashboard.pending_tab = self.tabs.get(self.active).map(|tab| tab.id);
        }
        let keep: Vec<_> = self.tabs.iter().map(|t| t.id).collect();
        self.watch.retain(&keep);
        if !self.tabs.is_empty() {
            self.tab_strip.reveal(self.active)
        }
        self.dashboard.catalog_changed();
    }
    fn can_open(&self) -> bool {
        self.nav.palette.is_none() && self.can_use_palette()
    }
    // Switching modes inside the open palette still respects every other
    // modal surface, including a late session warning or text menu.
    fn can_use_palette(&self) -> bool {
        self.input_menu.is_none()
            && self.draft_review.is_none()
            && self.session_warning.is_none()
            && !self.activity.is_open()
            && self.actions.page.is_none()
            && self.file_menu.is_none()
            && self.menu.is_none()
            && self.nav.tab_menu.is_none()
            && self.preferences.is_none()
            && self.exchange.is_none()
            && self.revisions.is_none()
            && self.relations.is_none()
            && self.bisection.is_none()
            && self.interactive.is_none()
            && self.connect.is_none()
            && self.sync.is_none()
            && self.modules.is_none()
            && self.repository_settings.is_none()
            && self.patch_dialog.is_none()
            && !self.actions.busy
            && self.plan.is_none()
            && !self.recovery_open
            && self.hub.is_none()
            && self.conflict.is_none()
            && !self.dashboard.has_modal()
    }
    /// Batch insertion performs one catalog pass even for a whole workspace.
    /// Only the first selected tab is activated and starts loading its history.
    fn insert_paths(&mut self, paths: Vec<PathBuf>) -> Option<usize> {
        let paths = catalog::distinct(paths);
        let first = paths.first()?;
        let index = self
            .tabs
            .iter()
            .position(|t| !t.demo && t.path == *first)
            .unwrap_or(self.tabs.len());
        let existing: std::collections::HashSet<_> = self
            .tabs
            .iter()
            .filter(|t| !t.demo)
            .map(|t| t.path.clone())
            .collect();
        if let Err(err) = self
            .settings
            .library
            .active_mut()
            .collect(paths.iter().cloned(), "")
        {
            self.notice = err;
            return None;
        }
        for path in paths {
            if !existing.contains(&path) {
                self.push_new_tab(path, false);
            }
        }
        Some(index)
    }
    fn open_paths(&mut self, paths: Vec<PathBuf>) {
        if let Some(index) = self.insert_paths(paths) {
            self.switch(index)
        }
    }
    fn receive_opens(
        pending: async_channel::Receiver<Vec<PathBuf>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(paths) = pending.recv().await {
                let mut batch = Some(paths);
                loop {
                    let received = cx.update(|w, cx| {
                        this.update(cx, |s, cx| {
                            if !s.can_open() {
                                return false;
                            }
                            if let Some(paths) = batch.take()
                                && !paths.is_empty()
                            {
                                s.open_paths(paths);
                                s.focus.focus(w, cx);
                            }
                            w.activate_window();
                            trace(s.startup, "dispatch-open");
                            cx.notify();
                            true
                        })
                    });
                    match received {
                        Ok(Ok(true)) => break,
                        Ok(Ok(false)) => {
                            cx.background_executor()
                                .timer(Duration::from_millis(150))
                                .await
                        }
                        _ => return,
                    }
                }
            }
        })
        .detach();
    }
    fn open(&mut self, p: PathBuf) {
        let index = self.insert(p, false);
        self.switch(index)
    }
    fn event(&mut self, ev: Event, cx: &mut Context<Self>) -> bool {
        let Event(key, payload) = ev;
        if let Payload::Conflict(ticket, data) = payload {
            return self.receive_conflict(ticket, data);
        }
        if let Payload::Recovery(record) = payload {
            self.settings.recovery.insert(0, record);
            self.save();
            return true;
        }
        if let Payload::Hub(id, data) = payload {
            return self.hub_event(key, id, data);
        }
        if let Payload::Plan(id, result) = payload {
            self.accept_plan(id, result, cx);
            return true;
        }
        if let Payload::LocalCheckout(reply) = payload {
            return self.accept_checkout(key, *reply, cx);
        }
        if let Payload::Dashboard(event) = payload {
            if !self.dashboard.apply(key.2, event) {
                return false;
            }
            self.pump_dashboard();
            return true;
        }
        if let Payload::Checked(id, check) = payload {
            if self.actions.check_id == id && self.actions.page.is_some() {
                match check {
                    Ok(value) => self.actions.approval = Some(value),
                    Err(err) => self.actions.error = err,
                }
                return true;
            }
            return false;
        }
        if let Payload::Written(request, result) = payload {
            let result = result.map_err(|error| {
                trace(self.startup, &worker::write_failure_event(&error));
                error.to_string()
            });
            let gesture = self
                .auto_branch_write
                .take_if(|pending| pending.owner == key);
            let label = if let Some(action) = gesture.as_ref() {
                action.label
            } else if let Some(flow) = &self.plan {
                flow.title()
            } else if self.interactive.is_some() {
                "交互式变基"
            } else if self.resolving_conflict() {
                "解决冲突"
            } else if let Some(op) = self.actions.page {
                op.name(
                    self.tabs
                        .iter()
                        .find(|t| t.id == key.0)
                        .is_some_and(|t| t.staged),
                )
            } else if self.recovery_open {
                "恢复操作"
            } else {
                "本地操作"
            };
            self.activity.record_request(
                Some(request),
                label,
                if result.is_ok() {
                    activity::Outcome::Done
                } else {
                    activity::Outcome::Incomplete
                },
            );
            self.actions.busy = false;
            if let Some(action) = gesture {
                trace(
                    self.startup,
                    if result.is_ok() {
                        "write-ok"
                    } else {
                        "write-error"
                    },
                );
                if !self.overview && action.current(self.tabs.get(self.active)) {
                    self.notice = result.unwrap_or_else(|msg| format!("{label}未完成 · {msg}"));
                }
                self.refresh_written_checkout(key);
                return true;
            }
            self.finish_interactive_rebase(&result);
            let resolving = self.resolving_conflict();
            self.finish_plan(&result);
            self.recovery_open = false;
            if result.is_ok() {
                self.conflict = None;
                if resolving {
                    self.reload_hub()
                } else {
                    self.hub = None;
                }
            }
            trace(
                self.startup,
                if result.is_ok() {
                    "write-ok"
                } else {
                    "write-error"
                },
            );
            match result {
                Ok(msg) => {
                    if self.actions.page == Some(actions::Op::Commit)
                        && let Some(tab) = self.tabs.iter_mut().find(|t| t.id == key.0)
                    {
                        if tab
                            .commit_draft
                            .as_ref()
                            .is_some_and(|field| self.actions.submitted(field, cx))
                        {
                            tab.commit_draft = None;
                        } else if tab.commit_draft.is_some() {
                            trace(self.startup, "commit-kept-newer-draft");
                        }
                    }
                    self.notice = msg;
                    self.actions.page = None;
                }
                Err(msg) => {
                    self.actions.error = msg;
                    self.notice = "操作未完成".into();
                }
            }
            self.refresh_written_checkout(key);
            return true;
        }
        let Some(i) = self.tabs.iter().position(|t| t.id == key.0) else {
            return false;
        };
        if self.tabs[i].key(key.1) != key {
            return false;
        }
        let early = matches!(payload, Payload::OpenedEarly(..));
        let duplicate = match &payload {
            Payload::Open(repo, hint) | Payload::OpenedEarly(repo, hint) => {
                // A verified root may have appeared while discovery was queued.
                let tab = &self.tabs[i];
                let boundary = if !tab.root_only && tab.path != repo.root {
                    self.open_boundary(&tab.path)
                } else {
                    Default::default()
                };
                match open_location::receiving_tab(
                    &self.tabs,
                    i,
                    repo,
                    self.settings.library.active(),
                    &boundary,
                ) {
                    Ok(index) => index.map(|existing| (existing, repo, hint)),
                    Err(error) => {
                        self.tabs[i].open_boundary = boundary;
                        self.tabs[i].suspend_checkout(&self.jobs, error.to_string());
                        trace(self.startup, "checkout-unavailable");
                        return true;
                    }
                }
            }
            _ => None,
        };
        if let Some((existing, r, hint)) = duplicate {
            let was_active = i == self.active && !self.overview;
            if was_active && !self.can_open() {
                self.tabs[i].suspend_checkout(
                    &self.jobs,
                    "已有该工作树的标签，请关闭对话框后刷新或切换到原标签".into(),
                );
                return true;
            }
            let old_path = self.tabs[i].path.clone();
            if old_path != r.root {
                self.settings
                    .library
                    .active_mut()
                    .replace(&old_path, &r.root);
            }
            // Background discovery must not re-activate the already active
            // tab: doing that would destroy its open panels and selection.
            self.remove_tab_at(i);
            if !was_active {
                self.save();
                trace(self.startup, "duplicate-retired");
                return true;
            }
            {
                let active = existing - usize::from(existing > i);
                self.switch(active);
                if let Some(file) = hint {
                    let t = &mut self.tabs[active];
                    t.open_file = Some(file.clone());
                    if !t.loading && t.repo.is_some() {
                        t.status(&self.jobs)
                    }
                }
            }
            return true;
        }
        let t = &mut self.tabs[i];
        match payload {
            Payload::Open(repo, hint) | Payload::OpenedEarly(repo, hint) => {
                if hint.is_some() {
                    t.open_file = hint
                }
                trace(self.startup, "repository-open");
                if t.path != repo.root {
                    self.settings
                        .library
                        .active_mut()
                        .replace(&t.path, &repo.root);
                }
                t.path = repo.root.clone();
                t.root_only = true;
                t.open_boundary = Default::default();
                t.offline = None;
                self.settings.remember_opened(&t.path, i == self.active);
                self.settings.library.active_mut().checkouts.remember(&repo);
                t.sidebar.bind_pins(&self.settings, &repo);
                t.bind_diff_profile(&self.settings, &repo);
                self.watch.attach(t.id, &repo);
                if t.commit_draft.is_none() {
                    t.commit_draft = self.dashboard.drafts.take_for(&repo);
                }
                t.repo = Some(repo);
                t.status(&self.jobs);
                if let Some(view) = t.opening_view.take() {
                    t.queue_window_view(view.target, self.settings.topo);
                    trace(self.startup, "snapshot-validated");
                }
                t.history_opened(&self.jobs, early, self.settings.topo);
                t.topology(&self.jobs);
                self.save();
            }
            Payload::History(history, done) => {
                if !t.install_history(history, done, key.1 == Scope::Load, &self.jobs) {
                    return false;
                }
                if done && let Some(refresh) = &mut self.checkout_refresh {
                    refresh.installed(t, self.startup, Scope::History);
                }
                if self.active == i {
                    self.menu = None;
                }
                trace(
                    self.startup,
                    if done {
                        "history-complete"
                    } else {
                        "history-preview"
                    },
                );
            }
            Payload::HistoryPage(page) => {
                trace(
                    self.startup,
                    if t.append_history(*page, &self.jobs) {
                        "history-appended"
                    } else {
                        "history-restarted"
                    },
                );
            }
            Payload::HistoryMatches(matches) => {
                t.accept_matches(matches, &self.jobs);
                trace(self.startup, "history-filtered");
            }
            Payload::Status {
                changes,
                operation,
                read_started,
            } => {
                t.operation = operation;
                t.status_pending = false;
                t.status = Some(changes);
                if let Some(refresh) = &mut self.checkout_refresh {
                    refresh.status_installed(t, &self.watch, read_started, self.startup);
                }
                if t.show_local {
                    t.refresh_local_reading(&self.jobs)
                }
            }
            Payload::Branches(read, result) => {
                if !t.finish_background_topology(&read) {
                    trace(self.startup, "topology-stale");
                    return true;
                }
                match result {
                    Ok(snapshot) => {
                        self.publish_topology(i, read, snapshot);
                        if let Some(refresh) = &mut self.checkout_refresh {
                            refresh.installed(&self.tabs[i], self.startup, Scope::Summary);
                        }
                    }
                    Err(error) => {
                        t.problem = error.to_string();
                        trace(self.startup, "error Load");
                    }
                }
            }
            Payload::Outline(rows) => {
                t.set_outline(rows);
                trace(self.startup, "refs-filtered");
            }
            Payload::CommitInfo(result) => {
                if !t.receive_details(result) {
                    return false;
                }
                trace(self.startup, "commit-info-ready");
            }
            Payload::Files(files) => {
                let had_files = !files.is_empty();
                t.files = files;
                t.scope_history_files();
                t.detail_reads
                    .files(key, t.files.is_empty(), had_files && t.files.is_empty());
                t.change_list.reset(&t.files);
                let previous = t
                    .resume_file
                    .take()
                    .and_then(|p| t.files.iter().position(|f| f.path == p));
                match t.preferred_inspected_file() {
                    Ok(selection) => t.select_file(selection.or(previous).unwrap_or(0), &self.jobs),
                    Err(message) => {
                        t.clear_patch();
                        t.problem = message;
                    }
                }
            }
            Payload::FileRevision(response) => {
                return t.receive_revision(key, *response, self.settings.unified, self.startup);
            }
            Payload::Inspect(rows) => {
                trace(
                    self.startup,
                    &format!(
                        "inspect-ready rows={} blame={}",
                        rows.len(),
                        t.inspecting == Some(true)
                    ),
                );
                t.receive_inspection(rows, cx);
            }
            Payload::Patch(patch) => {
                t.media = None;
                t.paged = None;
                t.install_local_patch(patch, self.settings.unified, self.startup);
                if t.position_inspected_line() {
                    trace(self.startup, "inspect-positioned");
                }
                trace(self.startup, "diff-ready");
            }
            Payload::Media(mut media) => {
                t.inspect_target = None;
                t.paged = None;
                if let Some(state) = t.resume_image.take() {
                    media.restore(state);
                }
                media.trace(self.startup);
                if media.read_only() {
                    trace(self.startup, "large-file-preview");
                }
                t.diff.reset();
                t.patch = None;
                t.line = None;
                t.anchor = None;
                t.media = Some(media);
                trace(self.startup, "media-ready");
                trace(self.startup, "diff-ready");
            }
            Payload::Paged(data) => {
                t.inspect_target = None;
                t.patch = None;
                t.media = None;
                t.line = None;
                t.anchor = None;
                let page = t.install_local_page(data, self.startup);
                if page.read_only() {
                    trace(self.startup, "large-file-preview");
                }
                page.trace(self.startup);
                t.paged = Some(page);
                trace(self.startup, "media-ready");
                trace(self.startup, "diff-ready");
            }
            Payload::Unavailable(err) => {
                t.suspend_checkout(&self.jobs, err);
                trace(self.startup, "checkout-unavailable");
            }
            Payload::Error(err) => {
                t.detail_reads.failed(key);
                t.history_error(key.1, &self.jobs);
                if key.1 == Scope::Load {
                    t.loading = false;
                    t.topology_pending = false;
                }
                if key.1 == Scope::Status {
                    t.status_pending = false;
                    t.status = None;
                    if t.show_local {
                        t.local(t.staged, &self.jobs)
                    }
                }
                if key.1 == Scope::File {
                    t.forget_local_reading();
                }
                t.problem = err;
                trace(self.startup, &format!("error {:?}", key.1));
            }
            Payload::Written(..) | Payload::Checked(..) => unreachable!(),
            Payload::Conflict(..)
            | Payload::LocalCheckout(..)
            | Payload::Recovery(_)
            | Payload::Hub(..)
            | Payload::Plan(..)
            | Payload::Dashboard(_) => {
                unreachable!()
            }
        }
        true
    }
}
struct Prepared {
    owner: Option<Box<instance::Owner>>,
    readonly: bool,
    paths: Vec<PathBuf>,
    demo: bool,
    settings: Settings,
    jobs: Jobs,
    events: async_channel::Receiver<Event>,
    preload: Option<Request>,
    view: Option<snapshot::Request>,
    companion: Option<String>,
}
impl Prepared {
    // Begin discovery and history while Win32 and D3D11 initialize.
    fn start(launch: instance::Launch, owner: Option<Box<instance::Owner>>) -> Self {
        let instance::Launch {
            paths,
            demo,
            readonly,
            separate,
            view,
            companion,
        } = launch;
        revgrove_git::journal::session();
        let mut settings = Settings::read();
        settings.library.start_session();
        if owner.is_none() || readonly {
            settings.detach();
        }
        runtime::configure(settings.choices.git.as_deref());
        let (jobs, events) = Jobs::new();
        let paths = if demo {
            vec![]
        } else if paths.is_empty() || separate {
            paths
        } else {
            catalog::distinct(
                paths
                    .into_iter()
                    .chain(settings.library.active().tabs.iter().cloned())
                    .collect(),
            )
        };
        let restored = paths.is_empty();
        let tabs = if restored {
            &settings.library.active().tabs
        } else {
            &paths
        };
        let index = if restored {
            settings
                .library
                .active()
                .selected
                .min(tabs.len().saturating_sub(1))
        } else {
            0
        };
        let preload = tabs
            .get(index)
            // A companion must install its original identity before any
            // Git discovery, including the asynchronous startup path.
            .filter(|_| !demo && view.is_none() && companion.is_none())
            .map(|path| {
                let mut req = Request::default();
                req.next();
                let location = if settings.requires_root(path, settings.library.active().get(path))
                {
                    open_location::Location::Exact
                } else {
                    open_location::Location::Discover(open_location::Boundary::for_path(
                        path,
                        &settings.registration_boundaries(),
                    ))
                };
                jobs.preload(
                    (index as u64 + 1, Scope::Load, req.generation),
                    req.token.clone(),
                    path.clone(),
                    settings.topo,
                    location,
                    settings.library.active().checkouts.binding(path),
                );
                req
            });
        Self {
            paths,
            owner,
            readonly,
            demo,
            settings,
            jobs,
            events,
            preload,
            view,
            companion,
        }
    }
}
fn main() {
    let start = Instant::now();
    let launch = instance::Launch::parse(std::env::args_os().skip(1)).unwrap_or_else(|err| {
        eprintln!("{err}");
        std::process::exit(2)
    });
    let owner = match instance::start(&launch) {
        instance::Start::Owner(handle) => Some(handle),
        instance::Start::Forwarded => return,
        instance::Start::Separate => None,
    };
    let prepared = Prepared::start(launch, owner);
    gpui_platform::application().run(move |cx: &mut App| {
        cx.set_app_identity("RevGrove.Desktop", "RevGrove");
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit()
            }
        })
        .detach();
        let bounds = native::restore(prepared.settings.window, cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(bounds),
                window_min_size: Some(size(px(850.), px(520.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("RevGrove".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |window, cx| cx.new(|cx| Shell::new(prepared, start, window, cx)),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
