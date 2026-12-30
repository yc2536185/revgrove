//! Raw Git calls used to set up local test repositories. These calls happen
//! before the application owns the process, so its journal cannot see them.
use std::{
    process::{Command, Stdio},
    time::Instant,
};

/// Run exactly once, including on empty stderr or abnormal termination.
/// Never put arguments, paths, environment values or tool output in a panic.
#[track_caller]
pub fn run(cmd: &mut Command, args: &[&str]) -> Vec<u8> {
    // GPUI tests use the Windows GUI subsystem. Match the production
    // launcher: do not open or attach a console for a fixture Git command.
    // An interrupted child still fails the test. Never retry a fixture write.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    const SAFE_VERBS: &[&str] = &[
        "init",
        "config",
        "add",
        "commit",
        "worktree",
        "branch",
        "switch",
        "checkout",
        "merge",
        "update-index",
        "update-ref",
        "rev-parse",
        "status",
        "ls-files",
        "cat-file",
        "stash",
        "reset",
        "tag",
    ];
    let verb = args
        .first()
        .copied()
        .filter(|name| SAFE_VERBS.contains(name))
        .unwrap_or("other");
    let start = Instant::now();
    let io_failure = |phase: &str, pid, error: std::io::Error| -> ! {
        panic!(
            "fixture git {verb} {phase} pid={pid} elapsed_us={} io={:?} os_code={:?}",
            start.elapsed().as_micros(),
            error.kind(),
            error.raw_os_error()
        )
    };
    let child = match cmd
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(e) => io_failure("spawn", 0, e),
    };
    let pid = child.id();
    let output = match child.wait_with_output() {
        Ok(output) => output,
        Err(e) => io_failure("wait", pid, e),
    };
    if !output.status.success() {
        let code = output.status.code().map_or_else(
            || "no-exit-code".to_owned(),
            |n| format!("{n} (0x{:08X})", n as u32),
        );
        panic!(
            "fixture git {verb} exit pid={pid} code={code} elapsed_us={} stdout_bytes={} stderr_bytes={}",
            start.elapsed().as_micros(),
            output.stdout.len(),
            output.stderr.len()
        );
    }
    output.stdout
}
