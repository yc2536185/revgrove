use std::fmt;
use std::io::{self, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::thread;
use std::time::Duration;

#[path = "clone_progress.rs"]
pub(crate) mod clone_progress;

#[path = "process_trace.rs"]
mod diagnostics_log;
use diagnostics_log::Trace;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    GitNotFound,
    NotRepository,
    UnsafeRepository,
    BareRepository,
    InvalidInput,
    InvalidRevision,
    InvalidOutput,
    OutputLimit,
    Cancelled,
    Io,
    Git,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub kind: ErrorKind,
    pub message: String,
    pub code: Option<i32>,
}

impl Error {
    pub(crate) fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            code: None,
        }
    }

    pub(crate) fn invalid(field: &str) -> Self {
        Self::new(
            ErrorKind::InvalidOutput,
            format!("Invalid Git output: {field}"),
        )
    }

    fn git(status: ExitStatus, stderr: &[u8]) -> Self {
        let mut message = String::from_utf8_lossy(stderr).trim().to_owned();
        if message.is_empty() {
            message = format!("Git exited with {status}");
        }
        let kind = if message.contains("dubious ownership") {
            ErrorKind::UnsafeRepository
        } else if message.contains("not a git repository") {
            ErrorKind::NotRepository
        } else if message.contains("must be run in a work tree") {
            ErrorKind::BareRepository
        } else if [
            "bad revision",
            "bad object",
            "unknown revision",
            "not a tree object",
            "Needed a single revision",
            "invalid object name",
            "not a valid object",
        ]
        .iter()
        .any(|s| message.contains(s))
        {
            ErrorKind::InvalidRevision
        } else {
            ErrorKind::Git
        };
        Self {
            kind,
            message,
            code: status.code(),
        }
    }
}

impl From<io::Error> for Error {
    fn from(value: io::Error) -> Self {
        diagnostics_log::io_error(&value);
        Self::new(ErrorKind::Io, value.to_string())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

#[derive(Debug, Default)]
struct Cancellation {
    cancelled: AtomicBool,
    running: Mutex<Vec<Weak<Process>>>,
}

/// A one-shot cancellation signal. Clones share cancellation and active children.
/// Cancelling interrupts blocked pipe reads, even before Git emits its first row.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<Cancellation>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Acquire)
    }

    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Release);
        let children = std::mem::take(&mut *self.0.running.lock().unwrap());
        for child in children.into_iter().filter_map(|p| p.upgrade()) {
            child.kill("cancel-token");
        }
    }

    pub(crate) fn check(&self) -> Result<()> {
        if self.is_cancelled() {
            Err(Error::new(ErrorKind::Cancelled, "Git operation cancelled"))
        } else {
            Ok(())
        }
    }

    fn register(&self, process: &Arc<Process>) -> Result<()> {
        let mut running = self.0.running.lock().unwrap();
        self.check()?;
        running.retain(|old| old.strong_count() != 0);
        running.push(Arc::downgrade(process));
        Ok(())
    }
}

#[derive(Debug)]
struct Process {
    child: Mutex<Child>,
    trace: Option<Trace>,
    #[cfg(windows)]
    job: Option<win::Job>,
}

impl Process {
    fn track(child: Child, mut trace: Option<Trace>) -> Arc<Self> {
        if let Some(t) = &mut trace {
            t.spawned(child.id());
        }
        #[cfg(windows)]
        let job = match win::Job::attach(&child) {
            Ok(job) => {
                if let Some(t) = &trace {
                    t.event("job-assigned", None);
                }
                Some(job)
            }
            Err(e) => {
                if let Some(t) = &trace {
                    t.event("job-unavailable", e.raw_os_error());
                }
                None
            }
        };
        Arc::new(Self {
            #[cfg(windows)]
            job,
            trace,
            child: Mutex::new(child),
        })
    }

    fn kill(&self, cause: &'static str) {
        if let Some(trace) = &self.trace {
            trace.event(cause, None);
        }
        #[cfg(windows)]
        if let Some(job) = &self.job {
            let error = job.terminate();
            if let Some(trace) = &self.trace {
                trace.event("terminate-job", error);
            }
        }
        let result = self.child.lock().unwrap().kill();
        if let Some(trace) = &self.trace {
            trace.event(
                "terminate-child",
                result.err().and_then(|e| e.raw_os_error()),
            );
        }
    }

    fn wait(&self) -> io::Result<ExitStatus> {
        // Leave the handle available to cancel() while waiting for process exit.
        loop {
            if let Some(status) = self.child.lock().unwrap().try_wait()? {
                if let Some(t) = &self.trace {
                    t.event("exit", status.code());
                }
                return Ok(status);
            }
            thread::sleep(Duration::from_millis(2));
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let child = self.child.get_mut().unwrap();
        if !matches!(child.try_wait(), Ok(Some(_))) {
            self.kill("drop-unfinished");
            let _ = self.child.get_mut().unwrap().wait();
        }
        if let Some(trace) = &self.trace {
            trace.event("release", None);
        }
    }
}

// Git for Windows may start a second git.exe behind cmd/git.exe. Killing just
// the launcher leaves the real Git process holding the stdout/stderr pipes.
#[cfg(windows)]
mod win {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
    use std::process::Child;
    use std::ptr::null;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attributes: *const (), name: *const u16) -> RawHandle;
        fn AssignProcessToJobObject(job: RawHandle, process: RawHandle) -> i32;
        fn TerminateJobObject(job: RawHandle, exit_code: u32) -> i32;
    }

    #[derive(Debug)]
    pub(super) struct Job(OwnedHandle);

    impl Job {
        pub(super) fn attach(child: &Child) -> std::io::Result<Self> {
            // SAFETY: null requests an unnamed job with default security.
            let raw = unsafe { CreateJobObjectW(null(), null()) };
            if raw.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            // SAFETY: the non-null result is an owned kernel handle. Both
            // handles stay open throughout the assignment. Some host jobs
            // prohibit nesting, in which case cancellation uses Child::kill.
            let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
            let ok = unsafe { AssignProcessToJobObject(raw, child.as_raw_handle()) };
            if ok == 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(Self(handle))
        }

        pub(super) fn terminate(&self) -> Option<i32> {
            // SAFETY: self owns this handle and keeps it live through the call.
            let ok = unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) };
            if ok == 0 {
                std::io::Error::last_os_error().raw_os_error()
            } else {
                None
            }
        }
    }
}

pub(crate) fn tool_command(executable: &Path) -> Command {
    let mut cmd = Command::new(executable);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    for key in [
        "GIT_DIR",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_WORK_TREE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_NAMESPACE",
        "GIT_PREFIX",
        "GIT_EXTERNAL_DIFF",
        "GIT_DIFF_OPTS",
    ] {
        cmd.env_remove(key);
    }
    cmd.env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1");
    cmd
}

pub(crate) fn command(executable: &Path) -> Command {
    let mut cmd = tool_command(executable);
    // Otherwise status may silently omit deeply nested untracked files.
    // Apply only to the Git process launched by this client.
    #[cfg(windows)]
    cmd.args(["-c", "core.longpaths=true"]);
    cmd.args([
        "--no-pager",
        "--no-optional-locks",
        "--literal-pathspecs",
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.quotepath=false",
        "-c",
        "color.ui=false",
    ]);
    cmd
}

pub(crate) const MAX_CAPTURE: usize = 64 * 1024 * 1024;
const MAX_DIAGNOSTICS: usize = 32 * 1024;

thread_local! {
    static LAUNCHES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Processes started by this runner on the current synchronous worker,
/// including joined journal::parallel_reads work.
/// Subtract two readings to count one request, even without a GUI journal.
pub fn launched_commands() -> u64 {
    LAUNCHES.get()
}

pub(crate) fn add_launches(count: u64) {
    LAUNCHES.set(LAUNCHES.get().wrapping_add(count));
}

pub(crate) fn capture(cmd: &mut Command, cancel: &CancelToken, codes: &[i32]) -> Result<Vec<u8>> {
    run(cmd, cancel, codes, false, |stdout, _| read_output(stdout))
}

fn read_output(stdout: &mut impl Read) -> Result<Vec<u8>> {
    let mut output = Vec::new();
    stdout
        .take(MAX_CAPTURE as u64 + 1)
        .read_to_end(&mut output)?;
    if output.len() > MAX_CAPTURE {
        return Err(Error::new(
            ErrorKind::OutputLimit,
            "Git output exceeds 64 MiB",
        ));
    }
    Ok(output)
}

/// An interactive, user-approved local program. Reuse the cancellation and
/// child job handling but keep user programs and their output out of Git's
/// command journal. Drain both pipes even after the display limit is reached.
pub fn run_local_tool(
    program: &Path,
    directory: &Path,
    args: &[String],
    cancel: &CancelToken,
) -> Result<String> {
    if !program.is_absolute() || !directory.is_absolute() {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "Absolute paths required",
        ));
    }
    let mut cmd = tool_command(program);
    cmd.current_dir(directory).args(args);
    let ((mut data, truncated), stderr) = run_child(&mut cmd, cancel, &[0], false, |reader, _| {
        let mut prefix = Vec::new();
        reader
            .take(MAX_DIAGNOSTICS as u64)
            .read_to_end(&mut prefix)?;
        let more = io::copy(reader, &mut io::sink())?;
        Ok((prefix, more > 0))
    })?;
    if truncated {
        data.extend(b"\n[...]");
    }
    if !stderr.is_empty() {
        if !data.is_empty() {
            data.push(b'\n');
        }
        data.extend(b"stderr\n");
        data.extend(&stderr);
    }
    Ok(String::from_utf8_lossy(&data).into_owned())
}

/// Run a command built with Repository::command. A caller performing a write
/// should supply a separate token from the cancellable UI refresh generation.
pub fn run_operation(
    cmd: &mut Command,
    input: Option<&[u8]>,
    cancel: &CancelToken,
) -> Result<Vec<u8>> {
    let Some(input) = input else {
        return capture(cmd, cancel, &[0]);
    };
    thread::scope(|scope| {
        let mut writer = None;
        let output = run(cmd, cancel, &[0], true, |stdout, stdin| {
            let mut pipe = stdin.ok_or_else(|| Error::invalid("stdin pipe"))?;
            writer = Some(scope.spawn(move || pipe.write_all(input)));
            read_output(stdout)
        })?;
        if let Some(task) = writer {
            task.join().map_err(|_| Error::invalid("stdin worker"))??;
        }
        Ok(output)
    })
}

/// Git for Windows can report an unpack error on stderr, update HEAD and
/// still exit successfully. Keep the original process, journal and pipe
/// handling. Never resubmit a write or print hook output in the error.
pub fn run_checkout_write(cmd: &mut Command) -> Result<()> {
    let (_, messages) = run_with_diagnostics(cmd, &CancelToken::new(), &[0], false, |pipe, _| {
        read_output(pipe)
    })?;
    check_checkout_messages(&messages)
}

fn check_checkout_messages(messages: &[u8]) -> Result<()> {
    // LC_ALL=C for repository commands. Normal Git notices and warnings
    // (e.g. the untracked cache on SMB) are not checkout failures.
    let truncated = messages.len() >= MAX_DIAGNOSTICS;
    let failed = messages.split(|b| matches!(b, b'\n' | b'\r')).any(|line| {
        let line = line.trim_ascii_start();
        [
            b"error:".as_slice(),
            b"fatal:",
            b"unable to create file ",
            b"unable to unlink ",
        ]
        .iter()
        .any(|prefix| {
            line.get(..prefix.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
        })
    });
    if failed || truncated {
        return Err(Error::new(
            ErrorKind::Git,
            if failed {
                "Git 返回成功但报告检出错误，文件可能未写入。请检查工作区，未自动重试。"
            } else {
                "Git 检出诊断过长，无法确认写入完整。请检查工作区，未自动重试。"
            },
        ));
    }
    Ok(())
}

pub(crate) fn run<T>(
    cmd: &mut Command,
    cancel: &CancelToken,
    codes: &[i32],
    input: bool,
    read: impl FnOnce(&mut BufReader<ChildStdout>, Option<ChildStdin>) -> Result<T>,
) -> Result<T> {
    run_with_diagnostics(cmd, cancel, codes, input, read).map(|(value, _)| value)
}

/// Git prints successful worktree prune previews on stderr. Never pass a
/// truncated diagnostic list to code that authorizes a subsequent write.
pub(crate) fn diagnostics(cmd: &mut Command, cancel: &CancelToken) -> Result<Vec<u8>> {
    let (stdout, messages) =
        run_with_diagnostics(cmd, cancel, &[0], false, |pipe, _| read_output(pipe))?;
    if !stdout.is_empty() || messages.len() >= MAX_DIAGNOSTICS {
        return Err(Error::invalid("unexpected or incomplete worktree preview"));
    }
    Ok(messages)
}

fn run_with_diagnostics<T>(
    cmd: &mut Command,
    cancel: &CancelToken,
    codes: &[i32],
    input: bool,
    read: impl FnOnce(&mut BufReader<ChildStdout>, Option<ChildStdin>) -> Result<T>,
) -> Result<(T, Vec<u8>)> {
    crate::journal::observe(cmd, |cmd| run_child(cmd, cancel, codes, input, read))
}

fn run_child<T>(
    cmd: &mut Command,
    cancel: &CancelToken,
    codes: &[i32],
    input: bool,
    read: impl FnOnce(&mut BufReader<ChildStdout>, Option<ChildStdin>) -> Result<T>,
) -> Result<(T, Vec<u8>)> {
    cancel.check()?;
    let trace = Trace::begin(cmd);
    let mut child = cmd
        .stdin(if input { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            if let Some(t) = &trace {
                t.event("start-failed", e.raw_os_error());
            }
            if e.kind() == io::ErrorKind::NotFound {
                Error::new(
                    ErrorKind::GitNotFound,
                    format!("{}: {e}", cmd.get_program().to_string_lossy()),
                )
            } else {
                e.into()
            }
        })?;
    add_launches(1);
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut stderr = child.stderr.take().unwrap();
    let stdin = child.stdin.take();
    let process = Process::track(child, trace);
    cancel.register(&process)?;
    let errors = thread::Builder::new()
        .name("git-stderr".into())
        .spawn(move || {
            // Drain the entire stream even when only retaining the first 32 KiB.
            let mut bytes = Vec::new();
            stderr
                .by_ref()
                .take(MAX_DIAGNOSTICS as u64)
                .read_to_end(&mut bytes)?;
            io::copy(&mut stderr, &mut io::sink())?;
            Ok::<_, io::Error>(bytes)
        })?;
    let result = read(&mut stdout, stdin);
    if result.is_err() {
        process.kill("reader-stopped");
    }
    drop(stdout);
    let status = process.wait()?;
    let stderr = errors.join().map_err(|_| Error::invalid("stderr worker"))?;
    if let Some(t) = &process.trace
        && !status.success()
        && stderr.as_ref().is_ok_and(|data| data.is_empty())
    {
        t.event("no-stderr", status.code());
    }
    cancel.check()?;
    let value = result?;
    if status.code().is_some_and(|code| codes.contains(&code)) {
        Ok((value, stderr?))
    } else {
        Err(Error::git(status, &stderr?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;
    use std::sync::mpsc;

    #[test]
    fn zero_exit_checkout_rejects_partial_writes_without_echoing_private_messages() {
        for diagnostic in [
            b"warning: cache disabled\r\nerror: unable to create file private: File exists\nSwitched to branch 'next'\n".as_slice(),
            b"Updating files: 50%\r fatal: private",
            b"unable to create file private: File exists",
            &vec![b'x'; MAX_DIAGNOSTICS],
        ] {
            let error = check_checkout_messages(diagnostic).unwrap_err();
            assert_eq!(error.kind, ErrorKind::Git);
            assert!(!error.message.contains("private"));
        }
        check_checkout_messages(b"warning: untracked cache is disabled on this system or location\nSwitched to branch 'error:example'\n").unwrap();
    }

    #[test]
    fn process_failure_marker_wins_over_zero_exit_status() {
        #[cfg(windows)]
        let mut cmd = {
            let mut cmd = Command::new("cmd.exe");
            cmd.args([
                "/d",
                "/c",
                "echo error: unable to create file private: File exists 1>&2 & exit /b 0",
            ]);
            cmd
        };
        #[cfg(not(windows))]
        let mut cmd = {
            let mut cmd = Command::new("sh");
            cmd.args([
                "-c",
                "echo 'error: unable to create file private: File exists' >&2; exit 0",
            ]);
            cmd
        };
        let err = run_checkout_write(&mut cmd).unwrap_err();
        assert!(err.message.contains("检出错误"));
        assert!(!err.message.contains("private"));
    }

    #[test]
    fn cancellation_interrupts_a_blocked_read_before_any_output() {
        let mut cmd = command(Path::new("git"));
        cmd.current_dir(std::env::temp_dir())
            .args(["hash-object", "--stdin"]);
        let token = CancelToken::new();
        let signal = token.clone();
        let result = run(&mut cmd, &token, &[0], true, |reader, input| {
            thread::scope(|scope| {
                let (tx, rx) = mpsc::channel();
                scope.spawn(move || {
                    thread::sleep(Duration::from_millis(100));
                    signal.cancel();
                    // Keeping stdin open forces Git to wait. The timeout makes
                    // a regression fail the test instead of hanging the suite.
                    let interrupted = rx.recv_timeout(Duration::from_secs(4)).is_ok();
                    drop(input);
                    assert!(
                        interrupted,
                        "cancellation left a Git process holding the pipe"
                    );
                });
                let read = reader.fill_buf().map(|_| ());
                let _ = tx.send(());
                read?;
                Ok(())
            })
        });
        assert_eq!(result.unwrap_err().kind, ErrorKind::Cancelled);
    }
}
