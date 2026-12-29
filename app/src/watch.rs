//! Shared recursive watches. The backend writes to one bounded-by-tab
//! mailbox, never to the UI's general (unbounded) command-result channel.
//! All native watch setup, identity checks and reconnects run off the UI.
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher, event::ModifyKind};
use revgrove_git::{
    FileIdentity, Repository,
    watch::{Impact, Kind, Paths, Pending, normalize},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, mpsc},
    thread,
    time::{Duration, Instant, SystemTime},
};

type Tab = u64;
type Routes = BTreeMap<Tab, Paths>;

#[derive(Default)]
pub struct Delivery {
    pub changes: BTreeMap<Tab, Pending>,
    pub notice: Option<String>,
}

#[derive(Default)]
struct State {
    desired: BTreeMap<Tab, Repository>,
    routes: Arc<Routes>,
    last_native: BTreeMap<Tab, Observed>,
    outgoing: Delivery,
    shutdown: bool,
    failed: bool,
    #[cfg(test)]
    watch_count: usize,
    #[cfg(test)]
    native_events: usize,
}

type Shared = Arc<Mutex<State>>;

// A worktree file event must not mask a lost HEAD or reference notification.
#[derive(Default)]
struct Observed {
    full: Option<Instant>,
    status: Option<Instant>,
}

impl Observed {
    fn note(&mut self, impact: Impact, at: Instant) {
        if impact == Impact::Full {
            self.full = Some(at);
        }
        if impact.status() || impact == Impact::Full {
            self.status = Some(at);
        }
    }
    fn covers(&self, impact: Impact, since: Instant) -> bool {
        let observed = if impact == Impact::Full {
            self.full
        } else {
            self.status
        };
        observed.is_some_and(|at| at >= since)
    }
}

fn lock(state: &Shared) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|error| error.into_inner())
}

impl State {
    fn mark(&mut self, id: Tab, change: Pending) {
        if self.desired.contains_key(&id) {
            self.outgoing
                .changes
                .entry(id)
                .and_modify(|old| old.merge(change))
                .or_insert(change);
        }
    }
}

pub struct WatchSet {
    state: Shared,
    // Only configuration wakes the manager. A thousand concurrent changes
    // require at most one wakeup. Native callbacks have no event queue.
    wake: mpsc::SyncSender<()>,
}

impl WatchSet {
    pub fn new() -> Self {
        Self::with_period(Duration::from_secs(3))
    }

    fn with_period(period: Duration) -> Self {
        let state = Shared::default();
        let (wake, rx) = mpsc::sync_channel(1);
        let worker = state.clone();
        if let Err(error) = thread::Builder::new()
            .name("repository-watch".into())
            .spawn(move || Manager::run(worker, rx, period))
        {
            lock(&state).outgoing.notice = Some(format!("无法启动自动刷新，请使用 F5 · {error}"));
        }
        Self { state, wake }
    }

    pub fn attach(&self, id: Tab, repo: &Repository) {
        let mut state = lock(&self.state);
        if state.desired.get(&id) == Some(repo) {
            return;
        }
        state.desired.insert(id, repo.clone());
        drop(state);
        let _ = self.wake.try_send(());
    }

    pub fn retain(&self, tabs: &[Tab]) {
        let mut state = lock(&self.state);
        state.desired.retain(|id, _| tabs.contains(id));
        state.outgoing.changes.retain(|id, _| tabs.contains(id));
        state.last_native.retain(|id, _| tabs.contains(id));
        drop(state);
        let _ = self.wake.try_send(());
    }

    pub fn drain(&self) -> Delivery {
        std::mem::take(&mut lock(&self.state).outgoing)
    }

    /// A full read is already queued for this tab. Split its mailbox at
    /// that boundary so an older HEAD event cannot elevate a later edit
    /// from a status read to a second history walk. Keep every newer event.
    pub(crate) fn cover_prior(&self, id: Tab, start: Instant) {
        let mut state = lock(&self.state);
        if state
            .outgoing
            .changes
            .get(&id)
            .is_some_and(|change| change.last <= start)
        {
            state.outgoing.changes.remove(&id);
        }
    }

    /// Check one tab at the frame boundary without waiting for the periodic
    /// drain or stealing changes and notices belonging to other tabs.
    pub(crate) fn take_change(&self, id: Tab) -> Option<Pending> {
        lock(&self.state).outgoing.changes.remove(&id)
    }
}

impl Default for WatchSet {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for WatchSet {
    fn drop(&mut self) {
        lock(&self.state).shutdown = true;
        let _ = self.wake.try_send(());
        // Never join on a GUI thread. Unregistering a disconnected share
        // may block inside the host OS.
    }
}

fn observe(shared: &Shared, result: notify::Result<notify::Event>) {
    let at = Instant::now();
    let event = match result {
        Ok(event) if event.need_rescan() || event.paths.is_empty() || event.paths.len() > 32 => {
            None
        }
        Ok(event) if matches!(event.kind, EventKind::Access(_)) => return,
        Ok(event) => Some(event),
        Err(_) => {
            lock(shared).failed = true;
            None
        }
    };
    let routes = lock(shared).routes.clone();
    let mut changes = BTreeMap::new();
    if let Some(event) = event {
        let kind = match event.kind {
            EventKind::Modify(ModifyKind::Name(_))
            | EventKind::Create(_)
            | EventKind::Remove(_) => Kind::Presence,
            _ => Kind::Modify,
        };
        for path in event.paths {
            let name = normalize(&path);
            for (&id, route) in routes.iter() {
                if let Some(impact) = route.classify(&name, kind) {
                    changes
                        .entry(id)
                        .and_modify(|old: &mut Impact| *old = old.merge(impact))
                        .or_insert(impact);
                }
            }
        }
    } else {
        // A backend error or rescan request has no reliably bounded set of
        // paths. Invalidate once per live tab instead of dropping the signal.
        changes.extend(routes.keys().map(|id| (*id, Impact::Full)));
    }
    let mut state = lock(shared);
    #[cfg(test)]
    {
        state.native_events += 1;
    }
    for (id, impact) in changes {
        if state.desired.contains_key(&id) {
            state.last_native.entry(id).or_default().note(impact, at);
            state.mark(id, Pending::new(impact, at));
        }
    }
}

type Stamp = Option<(SystemTime, u64)>;

#[derive(Clone, PartialEq, Eq)]
struct Heartbeat {
    index: Stamp,
    head: Stamp,
    config: Stamp,
    packed: Stamp,
    tables: Stamp,
    tip: Stamp,
    branch: Option<String>,
}

impl Heartbeat {
    fn read(paths: &Paths, repo: &Repository) -> Self {
        fn stamp(path: &Path) -> Stamp {
            let meta = fs::metadata(path).ok()?;
            Some((meta.modified().ok()?, meta.len()))
        }
        Self {
            index: stamp(&paths.git.join("index")),
            head: stamp(&paths.git.join("HEAD")),
            config: stamp(&paths.common.join("config")),
            packed: stamp(&paths.common.join("packed-refs")),
            tables: stamp(&paths.common.join("reftable/tables.list")),
            tip: repo
                .branch
                .as_ref()
                .and_then(|name| stamp(&paths.common.join("refs/heads").join(name))),
            branch: repo.branch.clone(),
        }
    }

    fn change(&self, old: &Self) -> Option<Impact> {
        if self.head != old.head
            || self.config != old.config
            || self.packed != old.packed
            || self.tables != old.tables
            || (self.branch == old.branch && self.tip != old.tip)
        {
            Some(Impact::Full)
        } else if self.index != old.index {
            Some(Impact::Status)
        } else {
            None
        }
    }
}

#[derive(Default)]
struct Manager {
    watcher: Option<RecommendedWatcher>,
    watching: BTreeMap<PathBuf, FileIdentity>,
    probes: BTreeMap<PathBuf, Option<FileIdentity>>,
    pulses: BTreeMap<Tab, Heartbeat>,
    degraded: BTreeSet<Tab>,
    sampled: Option<Instant>,
    fallback: Option<Instant>,
}

impl Manager {
    fn run(shared: Shared, rx: mpsc::Receiver<()>, period: Duration) {
        let mut manager = Self::default();
        loop {
            if matches!(
                rx.recv_timeout(period),
                Err(mpsc::RecvTimeoutError::Disconnected)
            ) {
                break;
            }
            let (desired, prior, reset) = {
                let mut state = lock(&shared);
                if state.shutdown {
                    break;
                }
                (
                    state.desired.clone(),
                    state.routes.clone(),
                    std::mem::take(&mut state.failed),
                )
            };
            if desired.is_empty() {
                manager = Self::default();
                let mut state = lock(&shared);
                state.routes = Arc::default();
                #[cfg(test)]
                {
                    state.watch_count = 0;
                }
                continue;
            }
            manager.reconcile(&shared, desired, prior, reset);
        }
    }

    fn reconcile(
        &mut self,
        shared: &Shared,
        desired: BTreeMap<Tab, Repository>,
        prior: Arc<Routes>,
        reset: bool,
    ) {
        let at = Instant::now();
        let routes: Arc<Routes> = Arc::new(
            desired
                .iter()
                .map(|(&id, repo)| (id, Paths::resolve(repo)))
                .collect(),
        );
        let all: BTreeSet<_> = routes.values().flat_map(Paths::roots).cloned().collect();
        let probes: BTreeMap<_, _> = all
            .iter()
            .map(|root| {
                (
                    root.clone(),
                    FileIdentity::read(root).ok().filter(|_| root.is_dir()),
                )
            })
            .collect();
        lock(shared).routes = routes.clone();
        self.update_watches(shared, &probes, reset);

        let mut degraded = BTreeSet::new();
        let mut pulses = BTreeMap::new();
        for (&id, route) in routes.iter() {
            if route.roots().any(|root| {
                probes[root].is_none() || !self.watching.keys().any(|top| root.starts_with(top))
            }) {
                degraded.insert(id);
            }
            pulses.insert(id, Heartbeat::read(route, &desired[&id]));
        }

        let mut state = lock(shared);
        let fallback = self
            .fallback
            .is_none_or(|last| at.duration_since(last) >= Duration::from_secs(30));
        for (&id, route) in routes.iter() {
            let changed_root = prior.get(&id).is_some_and(|old| old != route)
                || route
                    .roots()
                    .any(|root| self.probes.get(root).is_some_and(|id| *id != probes[root]));
            let unhealthy = degraded.contains(&id);
            let resumed = self.degraded.contains(&id) != unhealthy;
            if changed_root || resumed || (unhealthy && fallback && probes[&route.root].is_some()) {
                state.mark(id, Pending::new(Impact::Full, at));
            } else if let (Some(previous), Some(stamp)) = (self.sampled, self.pulses.get(&id))
                && let Some(impact) = pulses[&id].change(stamp)
                && !state
                    .last_native
                    .get(&id)
                    .is_some_and(|seen| seen.covers(impact, previous))
            {
                // The Windows backend can silently stop reporting a removed
                // directory. Re-arm after a missed critical marker change.
                state.mark(id, Pending::new(impact, at));
                state.failed = true;
            }
        }
        if degraded != self.degraded {
            state.outgoing.notice = Some(if degraded.is_empty() {
                "仓库自动监听已恢复".into()
            } else {
                format!(
                    "{} 个仓库监听中断，后台重连中 · 可按 F5 刷新",
                    degraded.len()
                )
            });
        }
        #[cfg(test)]
        {
            state.watch_count = self.watching.len();
        }
        self.sampled = Some(at);
        if fallback {
            self.fallback = Some(at);
        }
        self.probes = probes;
        self.degraded = degraded;
        self.pulses = pulses;
    }

    fn update_watches(
        &mut self,
        shared: &Shared,
        probes: &BTreeMap<PathBuf, Option<FileIdentity>>,
        reset: bool,
    ) {
        if reset {
            self.watcher = None;
            self.watching.clear();
        }
        if self.watcher.is_none() {
            let state = shared.clone();
            self.watcher = notify::recommended_watcher(move |event| observe(&state, event)).ok();
        }
        let Some(native) = &mut self.watcher else {
            return;
        };
        // Ordered path keys put ancestors before their descendants. A single
        // recursive watch on the main checkout covers its .git and worktrees.
        let mut active = BTreeSet::<PathBuf>::new();
        for (path, &identity) in probes {
            let Some(id) = identity else { continue };
            if active.iter().any(|root| path.starts_with(root)) {
                continue;
            }
            if self.watching.get(path).is_some_and(|old| *old != id) {
                let _ = native.unwatch(path);
                self.watching.remove(path);
            }
            if self.watching.contains_key(path)
                || native.watch(path, RecursiveMode::Recursive).is_ok()
            {
                self.watching.insert(path.clone(), id);
                active.insert(path.clone());
            }
        }
        self.watching.retain(|path, _| {
            if active.contains(path) {
                return true;
            }
            let _ = native.unwatch(path);
            false
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use revgrove_git::{CancelToken, DiffTarget, Git};
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fixture {
        base: PathBuf,
        main: Repository,
        linked: PathBuf,
    }

    fn git(root: &Path, args: &[&str]) {
        let mut cmd = Command::new("git");
        for key in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
            "GIT_OBJECT_DIRECTORY",
        ] {
            cmd.env_remove(key);
        }
        let output = cmd
            .current_dir(root)
            .env("GIT_CONFIG_COUNT", "0")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_ALLOW_PROTOCOL", "file")
            .args([
                "-c",
                "user.name=Tester",
                "-c",
                "user.email=test@local.invalid",
                "-c",
                "core.hooksPath=disabled",
                "-c",
                "core.autocrlf=false",
                "-c",
                "commit.gpgSign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let name = format!(
                "sg-watch-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            let base = std::env::temp_dir().join(name);
            let main = base.join("源 repo");
            let linked = base.join("feature");
            fs::create_dir(&base).unwrap();
            fs::create_dir(&main).unwrap();
            git(&main, &["init", "-q", "-b", "main"]);
            fs::write(main.join("Cargo.lock"), b"initial\n").unwrap();
            git(&main, &["add", "Cargo.lock"]);
            git(&main, &["commit", "-q", "-m", "base"]);
            git(
                &main,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "--detach",
                    "--",
                    linked.to_str().unwrap(),
                    "HEAD",
                ],
            );
            let c = CancelToken::new();
            Self {
                base,
                main: Git::default().open(main, &c).unwrap(),
                // Keep the linked admin directory untouched until the
                // first worktree list in the startup regression.
                linked,
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let path = self.base.canonicalize().unwrap();
            assert_eq!(
                path.parent().unwrap(),
                std::env::temp_dir().canonicalize().unwrap()
            );
            assert!(
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("sg-watch-")
            );
            fs::remove_dir_all(path).unwrap();
        }
    }

    fn wait_for(predicate: impl Fn() -> bool) {
        let start = Instant::now();
        while !predicate() {
            assert!(
                start.elapsed() < Duration::from_secs(8),
                "watch event timed out"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_for_impact(pool: &WatchSet, id: Tab, impact: Impact) -> Delivery {
        wait_for(|| {
            lock(&pool.state)
                .outgoing
                .changes
                .get(&id)
                .is_some_and(|s| s.impact == impact)
        });
        thread::sleep(Duration::from_millis(120));
        let batch = pool.drain();
        assert_eq!(batch.changes[&id].impact, impact);
        batch
    }

    #[test]
    fn a_queued_full_read_only_covers_older_events_on_its_own_tab() {
        let pool = WatchSet::new();
        let start = Instant::now();
        let later = start + Duration::from_millis(1);
        {
            let mut state = lock(&pool.state);
            for (id, at) in [(1, start), (2, start), (3, later)] {
                state
                    .outgoing
                    .changes
                    .insert(id, Pending::new(Impact::Full, at));
            }
        }
        pool.cover_prior(1, start);
        pool.cover_prior(3, start);
        assert_eq!(pool.take_change(3).unwrap().last, later);
        assert!(pool.take_change(3).is_none());
        let mut state = lock(&pool.state);
        assert!(!state.outgoing.changes.contains_key(&1));
        assert_eq!(state.outgoing.changes[&2].impact, Impact::Full);
        state
            .outgoing
            .changes
            .insert(1, Pending::new(Impact::Status, later));
        assert_eq!(state.outgoing.changes[&1].impact, Impact::Status);
    }

    #[test]
    fn idle_open_read_pipeline_does_not_schedule_another_refresh() {
        let f = Fixture::new();
        let pool = WatchSet::with_period(Duration::from_millis(200));
        pool.attach(1, &f.main);
        wait_for(|| lock(&pool.state).watch_count == 1);
        let c = CancelToken::new();
        let started = Instant::now();
        f.main.status(&c).unwrap();
        f.main.refs(&c).unwrap();
        f.main.worktrees(&c).unwrap();
        f.main.history(100, &c, |_| {}).unwrap();
        let revision = DiffTarget::Commit(f.main.head.clone().unwrap());
        let files = f.main.changes(&revision, &c).unwrap();
        f.main.diff_change(&revision, &files[0], &c).unwrap();
        let read_ms = started.elapsed().as_millis();
        thread::sleep(Duration::from_millis(1100));
        let changes = pool.drain().changes;
        println!(
            "read_ms={read_ms} native={} followups={}",
            lock(&pool.state).native_events,
            changes.len()
        );
        assert!(changes.is_empty(), "{changes:?}");
    }

    #[test]
    fn native_events_share_one_common_watch_and_target_only_the_changed_index() {
        let f = Fixture::new();
        let pool = WatchSet::new();
        pool.attach(1, &f.main);
        let linked = Git::default().open(&f.linked, &CancelToken::new()).unwrap();
        pool.attach(2, &linked);
        let mut alias = f.main.clone();
        alias.root.push(".");
        pool.attach(3, &alias);
        wait_for(|| {
            let state = lock(&pool.state);
            state.watch_count == 2 && state.routes.len() == 3
        });
        fs::write(f.main.root.join("Cargo.lock"), b"new\n").unwrap();
        let host = wait_for_impact(&pool, 1, Impact::Status);
        assert_eq!(host.changes.len(), 2);
        assert_eq!(host.changes[&3].impact, Impact::Status);
        git(&f.main.root, &["add", "Cargo.lock"]);
        let index = wait_for_impact(&pool, 1, Impact::Status);
        assert!(!index.changes.contains_key(&2));
        fs::write(f.linked.join("Cargo.lock"), b"side\n").unwrap();
        wait_for_impact(&pool, 2, Impact::Status);
        git(&f.linked, &["add", "Cargo.lock"]);
        let index = wait_for_impact(&pool, 2, Impact::Status);
        assert_eq!(index.changes.len(), 1, "{:?}", index.changes);
        git(&f.linked, &["commit", "-qm", "detached"]);
        let local = wait_for_impact(&pool, 2, Impact::Full);
        assert_eq!(local.changes[&1].impact, Impact::Topology);
        git(&f.main.root, &["branch", "topic"]);
        let refs = wait_for_impact(&pool, 1, Impact::Full);
        assert_eq!(refs.changes[&2].impact, Impact::Full);
        pool.retain(&[2]);
        wait_for(|| {
            let state = lock(&pool.state);
            state.watch_count == 2 && state.routes.len() == 1
        });
        git(&f.main.root, &["pack-refs", "--all"]);
        assert_eq!(wait_for_impact(&pool, 2, Impact::Full).changes.len(), 1);
        pool.retain(&[]);
        wait_for(|| lock(&pool.state).watch_count == 0);
    }

    #[test]
    fn queue_is_bounded_by_tabs_and_backend_errors_cause_one_rescan() {
        let f = Fixture::new();
        let pool = WatchSet::new();
        pool.attach(1, &f.main);
        wait_for(|| lock(&pool.state).watch_count == 1);
        let start = Instant::now();
        for n in 0..10_000 {
            let event = notify::Event::new(EventKind::Modify(ModifyKind::Any))
                .add_path(f.main.root.join(format!("file-{n}")));
            observe(&pool.state, Ok(event));
        }
        let events = pool.drain().changes;
        assert_eq!(events.len(), 1);
        assert_eq!(events[&1].impact, Impact::Status);
        println!(
            "10000 events => {} request in {}ms",
            events.len(),
            start.elapsed().as_millis()
        );
        observe(
            &pool.state,
            Err(notify::Error::generic("backend unavailable")),
        );
        observe(
            &pool.state,
            Err(notify::Error::generic("backend unavailable")),
        );
        let errors = pool.drain().changes;
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[&1].impact, Impact::Full);
        assert!(lock(&pool.state).failed);
    }

    #[test]
    fn disconnected_directory_is_reported_then_rewatched() {
        let f = Fixture::new();
        let pool = WatchSet::with_period(Duration::from_millis(100));
        pool.attach(1, &f.main);
        wait_for(|| lock(&pool.state).watch_count == 1);
        let offline = f.base.join("offline");
        fs::rename(&f.main.root, &offline).unwrap();
        wait_for(|| lock(&pool.state).watch_count == 0);
        let down = pool.drain();
        assert!(down.notice.unwrap().contains("中断"));
        assert_eq!(down.changes[&1].impact, Impact::Full);
        fs::rename(&offline, &f.main.root).unwrap();
        wait_for(|| lock(&pool.state).watch_count == 1);
        let back = pool.drain();
        assert!(back.notice.unwrap().contains("恢复"));
        assert_eq!(back.changes[&1].impact, Impact::Full);
        fs::write(f.main.root.join("Cargo.lock"), b"after reconnect").unwrap();
        wait_for_impact(&pool, 1, Impact::Status);
    }
}
