//! Test-only relay, compiled in a private measurement folder. Delay each
//! attempted Git invocation including read operations, not arbitrary file I/O.
use std::{env, process, thread, time::Duration};

fn main() {
    thread::sleep(Duration::from_millis(
        env!("REVGROVE_BENCH_DELAY").parse().unwrap(),
    ));
    let mut git = process::Command::new(env!("REVGROVE_BENCH_REAL_GIT"));
    git.args(env::args_os().skip(1));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        git.creation_flags(0x08000000);
    }
    process::exit(git.status().ok().and_then(|s| s.code()).unwrap_or(127));
}
