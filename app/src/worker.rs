//! Blocking Git reads live on a bounded number of worker threads. No GPUI handles
//! cross the boundary. A tab's query generations are independent of its index.
pub(crate) use crate::history::History;
use crate::history::{Load, Page, default_query};
use async_channel::{Receiver, Sender};
use revgrove_diff::DiffDocument;
use revgrove_git::{
    CancelToken, Change, Commit, DiffTarget, Repository,
    journal::{Request as SessionRequest, Task},
};
use std::{path::PathBuf, sync::Arc, time::Instant};

pub enum Payload {
    Open(Repository, Option<PathBuf>),
    OpenedEarly(Repository, Option<PathBuf>),
    Unavailable(String),
    History(Arc<History>, bool),
    HistoryPage(Box<Page>),
    HistoryMatches(Vec<usize>),
    Branches(
        crate::sidebar::TopologyRead,
        revgrove_git::Result<crate::sidebar::Topology>,
    ),
    Outline(Vec<crate::sidebar::OutlineRow>),
    Inspect(crate::file_inspect::Rows),
    FileRevision(Box<crate::file_inspect::RevisionResult>),
    Status {
        changes: Arc<[Change]>,
        operation: crate::conflict::Indicator,
        read_started: Instant,
    },
    Files(Vec<Change>),
    CommitInfo(Result<Arc<revgrove_git::CommitDetails>, String>),
    Patch(Arc<DiffDocument>),
    Media(Box<crate::image_diff::ImageDiff>),
    Paged(crate::paged_view::Loaded),
    Error(String),
    Written(SessionRequest, revgrove_git::Result<String>),
    LocalCheckout(Box<crate::plans::CheckoutReply>),
    Checked(u64, Result<revgrove_operations::IndexSnapshot, String>),
    Dashboard(crate::dashboard::Update),
    Recovery(crate::recovery::Record),
    Conflict(u64, Result<Arc<crate::conflict::Inspection>, String>),
    Hub(u64, Result<Box<crate::hub::Data>, String>),
    Plan(u64, Result<Arc<crate::plans::Plan>, String>),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Load,
    Detail,
    File,
    Status,
    Summary,
    History,
    HistoryFilter,
    Metadata,
}
impl Scope {
    fn task(self) -> Task {
        match self {
            Self::Load => Task::Load,
            Self::Detail => Task::Details,
            Self::File => Task::Diff,
            Self::Status => Task::Status,
            Self::Summary => Task::Overview,
            Self::History | Self::HistoryFilter => Task::History,
            Self::Metadata => Task::Metadata,
        }
    }
}
pub type Key = (u64, Scope, u64);
pub struct Event(pub Key, pub Payload);
type Job = Box<dyn FnOnce() + Send>;
#[path = "commit_store.rs"]
mod commit_store;
#[derive(Clone)]
pub struct Jobs {
    shared: Arc<commit_store::Store>,
    queue: Sender<Job>,
    background: Sender<Job>,
    pub tx: Sender<Event>,
}
impl Jobs {
    pub fn new() -> (Self, Receiver<Event>) {
        let (tx, rx) = async_channel::unbounded();
        let (queue, jobs) = async_channel::unbounded::<Job>();
        for i in 0..4 {
            let stream = jobs.clone();
            std::thread::Builder::new()
                .name(format!("git-{i}"))
                .spawn(move || {
                    while let Ok(job) = stream.recv_blocking() {
                        job()
                    }
                })
                .expect("worker");
        }
        let (background, scan) = async_channel::unbounded::<Job>();
        for _ in 0..2 {
            let worker = scan.clone();
            std::thread::spawn(move || {
                while let Ok(job) = worker.recv_blocking() {
                    job()
                }
            });
        }
        (
            Self {
                queue,
                background,
                tx,
                shared: Default::default(),
            },
            rx,
        )
    }
    /// Release large vectors, graphs and images away from GPUI event handling.
    pub fn retire<T: Send + 'static>(&self, value: T) {
        let _ = self.background.try_send(Box::new(move || drop(value)));
    }
    pub fn retire_checkout<T: Send + 'static>(&self, owner: Option<PathBuf>, value: T) {
        let store = self.shared.clone();
        let _ = self.background.try_send(Box::new(move || {
            drop(value);
            if let Some(path) = owner {
                store.prune(&path)
            }
        }));
    }
    pub fn run<F>(&self, key: Key, cancel: CancelToken, op: F)
    where
        F: FnOnce(&CancelToken) -> revgrove_git::Result<Payload> + Send + 'static,
    {
        self.run_as(key, cancel, key.1.task(), op)
    }
    pub(crate) fn run_as<F>(&self, key: Key, cancel: CancelToken, task: Task, op: F)
    where
        F: FnOnce(&CancelToken) -> revgrove_git::Result<Payload> + Send + 'static,
    {
        let tx = self.tx.clone();
        let queue = if key.1 == Scope::Summary {
            &self.background
        } else {
            &self.queue
        };
        let _ = queue.try_send(Box::new(move || {
            if cancel.is_cancelled() {
                return;
            }
            let response = SessionRequest::new(key.0, task)
                .run(|| op(&cancel))
                .unwrap_or_else(|e| Payload::Error(e.to_string()));
            if !cancel.is_cancelled() {
                let _ = tx.try_send(Event(key, response));
            }
        }));
    }
    pub fn preload(
        &self,
        key: Key,
        cancel: CancelToken,
        path: PathBuf,
        topo: bool,
        location: crate::open_location::Location,
        previous: Option<crate::open_location::Binding>,
    ) {
        let jobs = self.clone();
        let _ = self.queue.try_send(Box::new(move || {
            match SessionRequest::new(key.0, Task::Load)
                .run(|| location.resolve(crate::runtime::git(), path, previous.as_ref(), &cancel))
            {
                Ok((repo, file)) => {
                    let _ = jobs
                        .tx
                        .try_send(Event(key, Payload::OpenedEarly(repo.clone(), file)));
                    jobs.history(key, cancel, repo, topo, 20_000);
                }
                Err(e) => {
                    let _ = jobs
                        .tx
                        .try_send(Event(key, Payload::Unavailable(e.to_string())));
                }
            }
        }));
    }
    pub fn open(
        &self,
        key: Key,
        cancel: CancelToken,
        path: PathBuf,
        location: crate::open_location::Location,
        previous: Option<crate::open_location::Binding>,
    ) {
        self.run(key, cancel, move |c| {
            Ok(
                match location.resolve(crate::runtime::git(), path, previous.as_ref(), c) {
                    Ok((r, file)) => Payload::Open(r, file),
                    Err(e) => Payload::Unavailable(e.to_string()),
                },
            )
        });
    }
    pub fn history(
        &self,
        key: Key,
        cancel: CancelToken,
        repo: Repository,
        topo: bool,
        limit: usize,
    ) {
        self.load_history(key, cancel, repo, Load::initial(default_query(topo), limit));
    }
    pub(crate) fn load_history(&self, key: Key, cancel: CancelToken, repo: Repository, load: Load) {
        let tx = self.tx.clone();
        let shared = self.shared.clone();
        self.run_as(key, cancel, Task::History, move |c| {
            let pool = shared.pool(&repo.common_dir);
            let result = load.read(
                &repo,
                c,
                |record| pool.intern(record),
                |preview| {
                    let _ = tx.try_send(Event(key, Payload::History(Arc::new(preview), false)));
                },
            );
            drop(pool);
            if result.is_err() || c.is_cancelled() {
                shared.prune(&repo.common_dir)
            }
            result
        })
    }
    pub fn files(&self, key: Key, cancel: CancelToken, repo: Repository, target: DiffTarget) {
        self.run(key, cancel, move |c| {
            repo.changes(&target, c).map(Payload::Files)
        });
    }
    pub fn patch(
        &self,
        key: Key,
        cancel: CancelToken,
        repo: Repository,
        target: DiffTarget,
        file: Change,
        options: revgrove_git::DiffOptions,
    ) -> Option<crate::actions::FileRead> {
        let action = match target {
            DiffTarget::Worktree | DiffTarget::Untracked => {
                Some(revgrove_operations::BatchAction::Stage)
            }
            DiffTarget::Staged => Some(revgrove_operations::BatchAction::Unstage),
            _ => None,
        };
        // Tie the evidence to this exact file generation. A failed safety
        // check cannot hide the diff, but must not authorize a later write.
        let capture = action
            .filter(|_| !file.is_conflicted())
            .map(|action| (action, crate::actions::FileRead::default()));
        let view = capture.as_ref().map(|(_, view)| view.clone());
        self.run(key, cancel, move |c| {
            if let Some((action, cell)) = capture {
                let result = revgrove_operations::Operations::new(&repo, c)
                    .file_view(action, &file)
                    .map_err(|e| e.to_string());
                let _ = cell.set(result);
            }
            crate::image_diff::load(&repo, &target, &file, &options, c)
        });
        view
    }

    pub fn write<F: FnOnce() -> revgrove_git::Result<String> + Send + 'static>(
        &self,
        key: Key,
        work: F,
    ) {
        let request = SessionRequest::new(key.0, Task::Write);
        self.submit(key, request, move || Payload::Written(request, work()));
    }
    /// Potential writes always return a result. A cancelled read must never
    /// swallow the completion of a write that has already passed its gate.
    pub(crate) fn submit(
        &self,
        key: Key,
        request: SessionRequest,
        work: impl FnOnce() -> Payload + Send + 'static,
    ) {
        let tx = self.tx.clone();
        let _ = self.queue.try_send(Box::new(move || {
            let result = request.run(work);
            let _ = tx.try_send(Event(key, result));
        }));
    }
    pub fn demo(&self, key: Key, cancel: CancelToken) {
        self.run(key, cancel, move |c| {
            let mut history = History::default();
            let id = |i: usize| format!("{:08x}{i:032x}", i.wrapping_mul(2654435761) as u32);
            for i in 0..100_000 {
                if c.is_cancelled() {
                    break;
                }
                let parents = match i % 10 {
                    0 => vec![id(i + 1), id(i + 2)],
                    1..=5 => vec![id(i + 2)],
                    _ if i == 99_999 => vec![],
                    _ => vec![id(i + 1)],
                };
                history.push(Arc::new(Commit {
                    id: id(i),
                    parents,
                    author: "RevGrove".into(),
                    email: String::new(),
                    timestamp: 1770000000 - i as i64 * 60,
                    committer_timestamp: 1770000300 - i as i64 * 60,
                    subject: format!(
                        "{}  ·  渲染压力测试   {:06}",
                        if i % 10 == 0 {
                            "Merge topic branch"
                        } else {
                            "Update history view"
                        },
                        i + 1
                    ),
                    body: String::new(),
                    decorations: vec![],
                }));
            }
            Ok(Payload::History(Arc::new(history), true))
        });
    }
}

pub fn demo_patch() -> DiffDocument {
    use std::fmt::Write;
    let mut data = String::from(
        "diff --git a/render.rs b/render.rs\n--- a/render.rs\n+++ b/render.rs\n@@ -1,50000 +1,50000 @@\n",
    );
    for i in 1..=50_000 {
        if i % 5 == 1 {
            let _ = writeln!(
                data,
                "-    let id = row({i});\n+    let id = visible_row({i});"
            );
        } else {
            let _ = writeln!(data, "     draw_row({i});");
        }
    }
    let doc = DiffDocument::parse(data.into_bytes());
    doc.split_len();
    doc
}

#[derive(Clone, Default)]
pub struct Request {
    pub generation: u64,
    pub token: CancelToken,
}
impl Request {
    pub fn next(&mut self) {
        self.token.cancel();
        self.token = CancelToken::default();
        self.generation += 1;
    }
}
/// The timings log may accompany a bug report. Never include the repository
/// path, command arguments, or arbitrary output from Git and hooks.
pub(super) fn write_failure_event(error: &revgrove_git::Error) -> String {
    let code = error.code.map_or_else(|| "none".into(), |v| v.to_string());
    format!("write-failure kind={:?} code={code}", error.kind)
}

pub fn trace(start: Instant, msg: &str) {
    if let Some(file) = std::env::var_os("REVGROVE_TIMINGS") {
        use std::io::Write;
        if let Ok(mut log) = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(file)
        {
            // Worker and UI events can overlap. Append each record in a
            // single write, including the newline and any JSON counters.
            let line = format!("{:.2}\t{msg}\n", start.elapsed().as_secs_f64() * 1000.);
            let _ = log.write_all(line.as_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn write_diagnostics_keep_only_the_category_and_optional_exit_code() {
        let mut failure = revgrove_git::Error {
            kind: revgrove_git::ErrorKind::Git,
            message: "private/path\nwrite-ok\ttoken".into(),
            code: Some(-1),
        };
        assert_eq!(
            super::write_failure_event(&failure),
            "write-failure kind=Git code=-1"
        );
        failure.kind = revgrove_git::ErrorKind::InvalidInput;
        failure.code = None;
        assert_eq!(
            super::write_failure_event(&failure),
            "write-failure kind=InvalidInput code=none"
        );
    }
}
