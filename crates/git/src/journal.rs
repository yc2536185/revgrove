//! Optional process-local observations. The command line is never formatted,
//! retained or passed to the GUI. Entries are deliberately Copy and contain
//! only a fixed verb, timestamps and a result category.
use crate::{Error, ErrorKind, Result};
use std::{
    collections::VecDeque,
    process::Command,
    sync::{Mutex, MutexGuard, OnceLock},
    time::{Duration, Instant, SystemTime},
};

pub const CAPACITY: usize = 400;

/// Short-lived request metadata. The identifiers are allocated by this
/// process, not derived from a repository, file name, author or remote.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Task {
    Load,
    History,
    Status,
    Diff,
    Details,
    Metadata,
    Overview,
    Write,
    Transfer,
    Modules,
    Settings,
    Patch,
    Revisions,
    Reference,
    Replay,
    Preview,
    Clone,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub id: u64,
    pub tab: Option<u64>,
    pub task: Task,
}
thread_local! {
    static CURRENT:std::cell::Cell<Option<Request>>=const{std::cell::Cell::new(None)};
}
impl Request {
    pub fn new(tab: u64, task: Task) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            tab: (tab != 0).then_some(tab),
            task,
        }
    }
    /// Only the synchronous portion on this worker is associated. Never hold
    /// a thread-local marker across an async suspension or between two jobs.
    pub fn run<T>(self, work: impl FnOnce() -> T) -> T {
        struct Restore(Option<Request>);
        impl Drop for Restore {
            fn drop(&mut self) {
                CURRENT.set(self.0)
            }
        }
        let _guard = Restore(CURRENT.replace(Some(self)));
        work()
    }
}

/// Overlap two independent, read-only queries in the same synchronous
/// request. Both must share the caller's cancellation token. Always join
/// before returning either error or allowing a subsequent write. Record
/// launched commands on the caller even if there is no GUI session.
pub fn parallel_reads<A: Send, B>(
    first: impl FnOnce() -> Result<A> + Send,
    second: impl FnOnce() -> Result<B>,
) -> Result<(A, B)> {
    let request = CURRENT.get();
    std::thread::scope(|scope| {
        let reader = std::thread::Builder::new()
            .name("git-read".into())
            .spawn_scoped(scope, move || {
                let result = match request {
                    Some(request) => request.run(first),
                    None => first(),
                };
                (result, crate::launched_commands())
            })?;
        let b = second();
        let (a, count) = reader
            .join()
            .map_err(|_| Error::new(ErrorKind::Io, "Git read worker failed"))?;
        crate::process::add_launches(count);
        Ok((a?, b?))
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Running,
    Completed,
    Cancelled,
    Failed(ErrorKind, Option<i32>),
}

#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub id: u64,
    pub request: Option<Request>,
    pub verb: &'static str,
    pub time: SystemTime,
    pub start: Instant,
    pub duration: Option<Duration>,
    pub status: Status,
}

impl Entry {
    pub fn elapsed(&self) -> Duration {
        self.duration.unwrap_or_else(|| self.start.elapsed())
    }
}

#[derive(Default)]
struct State {
    revision: u64,
    active: Vec<Entry>,
    finished: VecDeque<Entry>,
}

#[derive(Default)]
pub struct Journal(Mutex<State>);

static SESSION: OnceLock<Journal> = OnceLock::new();

/// Call once before starting the GUI workers. Other users of the library
/// have no recording overhead beyond checking whether it has been enabled.
pub fn session() -> &'static Journal {
    SESSION.get_or_init(Journal::default)
}

impl Journal {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|err| err.into_inner())
    }

    pub fn revision(&self) -> u64 {
        self.state().revision
    }

    /// Running commands first. In each section, show most recently started first.
    /// The lock is released before any sorting, localization or GUI work.
    pub fn snapshot(&self) -> (u64, Vec<Entry>) {
        let (revision, mut entries) = {
            let state = self.state();
            (
                state.revision,
                state
                    .active
                    .iter()
                    .chain(&state.finished)
                    .copied()
                    .collect::<Vec<_>>(),
            )
        };
        entries.sort_unstable_by_key(|e| (e.status != Status::Running, std::cmp::Reverse(e.id)));
        (revision, entries)
    }

    /// Never cancel or lose an active child when the user clears history.
    pub fn clear_finished(&self) {
        let mut state = self.state();
        state.finished.clear();
        state.revision += 1;
    }

    fn begin(&self, cmd: &Command) -> Observation<'_> {
        let verb = verb(cmd);
        let mut state = self.state();
        state.revision += 1;
        let entry = Entry {
            id: state.revision,
            request: CURRENT.get(),
            verb,
            time: SystemTime::now(),
            start: Instant::now(),
            duration: None,
            status: Status::Running,
        };
        state.active.push(entry);
        Observation {
            journal: self,
            id: entry.id,
            outcome: Status::Cancelled,
        }
    }
}

struct Observation<'a> {
    journal: &'a Journal,
    id: u64,
    outcome: Status,
}
impl Observation<'_> {
    fn finish(&mut self, error: Option<&Error>) {
        self.outcome = match error {
            None => Status::Completed,
            Some(err) if err.kind == ErrorKind::Cancelled => Status::Cancelled,
            Some(err) => Status::Failed(err.kind, err.code),
        };
    }
}

impl Drop for Observation<'_> {
    fn drop(&mut self) {
        let mut state = self.journal.state();
        let Some(i) = state.active.iter().position(|item| item.id == self.id) else {
            return;
        };
        let mut entry = state.active.swap_remove(i);
        entry.duration = Some(entry.start.elapsed());
        entry.status = self.outcome;
        if state.finished.len() == CAPACITY {
            state.finished.pop_front();
        }
        state.finished.push_back(entry);
        state.revision += 1;
    }
}

pub(crate) fn observe<T>(
    cmd: &mut Command,
    execute: impl FnOnce(&mut Command) -> Result<T>,
) -> Result<T> {
    let Some(log) = SESSION.get() else {
        return execute(cmd);
    };
    let mut observation = log.begin(cmd);
    let result = execute(cmd);
    observation.finish(result.as_ref().err());
    result
}

pub(crate) fn verb(cmd: &Command) -> &'static str {
    const VERBS: &[&str] = &[
        "add",
        "am",
        "apply",
        "archive",
        "bisect",
        "blame",
        "branch",
        "cat-file",
        "check-attr",
        "check-ignore",
        "check-ref-format",
        "checkout",
        "cherry-pick",
        "clean",
        "clone",
        "commit",
        "commit-tree",
        "config",
        "describe",
        "diff",
        "diff-files",
        "diff-index",
        "diff-tree",
        "fetch",
        "for-each-ref",
        "format-patch",
        "fsck",
        "grep",
        "hash-object",
        "init",
        "lfs",
        "log",
        "ls-files",
        "ls-remote",
        "ls-tree",
        "merge",
        "merge-base",
        "merge-tree",
        "mv",
        "pack-objects",
        "pull",
        "push",
        "read-tree",
        "rebase",
        "reflog",
        "remote",
        "reset",
        "restore",
        "rev-list",
        "rev-parse",
        "revert",
        "rm",
        "show",
        "show-ref",
        "sparse-checkout",
        "stash",
        "status",
        "submodule",
        "switch",
        "symbolic-ref",
        "tag",
        "unpack-objects",
        "update-index",
        "update-ref",
        "var",
        "version",
        "worktree",
        "write-tree",
    ];
    if std::path::Path::new(cmd.get_program())
        .file_stem()
        .is_some_and(|stem| stem.eq_ignore_ascii_case("git-lfs"))
    {
        return "lfs";
    }
    let mut args = cmd.get_args();
    while let Some(arg) = args.next() {
        let Some(arg) = arg.to_str() else { break };
        match arg {
            "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" | "--config-env" => {
                args.next();
            }
            "--version" | "-v" => return "version",
            "--no-pager"
            | "--no-optional-locks"
            | "--literal-pathspecs"
            | "--no-literal-pathspecs"
            | "--no-replace-objects"
            | "--no-lazy-fetch"
            | "--bare"
            | "-P"
            | "--no-advice" => {}
            option
                if option.starts_with("--git-dir=")
                    || option.starts_with("--work-tree=")
                    || option.starts_with("--config-env=")
                    || option.starts_with("--namespace=") => {}
            _ => return VERBS.iter().copied().find(|&v| v == arg).unwrap_or("other"),
        }
    }
    "other"
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn scoped_parallel_reads_inherit_the_request_and_join_even_after_an_error() {
        let request = Request::new(3, Task::Write);
        let completed = std::sync::atomic::AtomicBool::new(false);
        request.run(|| {
            let result = parallel_reads(
                || {
                    assert_eq!(CURRENT.get(), Some(request));
                    completed.store(true, std::sync::atomic::Ordering::SeqCst);
                    Ok(())
                },
                || Err::<(), _>(Error::new(ErrorKind::Cancelled, "cancelled")),
            );
            assert_eq!(result.unwrap_err().kind, ErrorKind::Cancelled);
            assert!(completed.load(std::sync::atomic::Ordering::SeqCst));
            assert_eq!(CURRENT.get(), Some(request));
        });
        assert_eq!(CURRENT.get(), None);
    }

    #[test]
    fn nested_scopes_restore_after_panics_and_do_not_leak_to_other_workers() {
        let outer = super::Request::new(4, super::Task::Details);
        let inner = super::Request::new(0, super::Task::Overview);
        assert_ne!(outer.id, inner.id);
        assert_eq!(inner.tab, None);
        let journal = super::Journal::default();
        let cmd = std::process::Command::new("git");
        outer.run(|| {
            assert_eq!(super::CURRENT.get(), Some(outer));
            assert!(
                std::thread::spawn(|| super::CURRENT.get())
                    .join()
                    .unwrap()
                    .is_none()
            );
            let caught = std::panic::catch_unwind(|| {
                inner.run(|| {
                    drop(journal.begin(&cmd));
                    panic!("simulated worker exit")
                })
            });
            assert!(caught.is_err());
            drop(journal.begin(&cmd));
            assert_eq!(super::CURRENT.get(), Some(outer));
        });
        drop(journal.begin(&cmd));
        let (_, rows) = journal.snapshot();
        assert_eq!(
            rows.iter().map(|r| r.request).collect::<Vec<_>>(),
            [None, Some(outer), Some(inner)]
        );
    }

    #[test]
    fn names_are_constant_even_with_secrets_in_every_argument_source() {
        let mut cmd = crate::process::command(Path::new("SECRET/git.exe"));
        cmd.current_dir("SECRET").env("SECRET", "SECRET").args([
            "-C",
            "SECRET",
            "-c",
            "http.extraHeader=SECRET",
            "--config-env=x=SECRET",
            "--git-dir=SECRET",
            "--bare",
            "fetch",
            "https://SECRET@",
            "SECRET",
        ]);
        assert_eq!(verb(&cmd), "fetch");
        let log = Journal::default();
        let mut running = log.begin(&cmd);
        let error = Error::new(ErrorKind::Git, "SECRET");
        running.finish(Some(&error));
        drop(running);
        let (_, entries) = log.snapshot();
        assert_eq!(entries[0].status, Status::Failed(ErrorKind::Git, None));
        assert!(!format!("{entries:?}").contains("SECRET"));
        assert_eq!(
            verb(Command::new("git").args(["-c", "status", "SECRET", "clone"])),
            "other"
        );
        assert_eq!(
            verb(Command::new("git").args(["--unknown", "clone"])),
            "other"
        );
        assert_eq!(verb(Command::new("git-lfs.exe").arg("version")), "lfs");
        assert_eq!(verb(Command::new("git").arg("--version")), "version");
    }

    #[test]
    fn active_operations_survive_clear_and_out_of_order_completion() {
        let log = Journal::default();
        let mut first = log.begin(Command::new("git").arg("clone"));
        let mut second = log.begin(Command::new("git").arg("log"));
        assert_eq!(log.snapshot().1[0].verb, "log");
        second.finish(None);
        drop(second);
        let (rev, entries) = log.snapshot();
        assert_eq!(entries[0].verb, "clone");
        assert_eq!(entries[1].status, Status::Completed);
        log.clear_finished();
        assert!(log.revision() > rev);
        assert_eq!(log.snapshot().1.len(), 1);
        first.finish(Some(&Error::new(ErrorKind::Cancelled, "SECRET")));
        drop(first);
        assert_eq!(log.snapshot().1[0].status, Status::Cancelled);
    }

    #[test]
    fn bounded_history_keeps_latest_and_reports_nonzero_exit() {
        let log = Journal::default();
        let mut cmd = Command::new("git");
        cmd.arg("status");
        let mut error = Error::new(ErrorKind::Git, "SECRET");
        error.code = Some(128);
        for _ in 0..CAPACITY + 10 {
            log.begin(&cmd).finish(Some(&error));
        }
        let entries = log.snapshot().1;
        assert_eq!(entries.len(), CAPACITY);
        assert_eq!(entries[0].status, Status::Failed(ErrorKind::Git, Some(128)));
        assert_eq!(entries.last().unwrap().id, 21);
        assert!(entries.iter().all(|entry| entry.duration.is_some()));
    }
}
