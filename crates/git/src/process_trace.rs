//! Opt-in validation diagnostics. No argv, environment values, working
//! directories, user names, file names, URLs, refs or stderr contents.
use std::{
    fs::{File, OpenOptions},
    io::{self, Write},
    path::PathBuf,
    process::{self, Command},
    sync::{Mutex, OnceLock},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

fn sink() -> Option<&'static Mutex<File>> {
    static FILE: OnceLock<Option<Mutex<File>>> = OnceLock::new();
    FILE.get_or_init(|| {
        let path = PathBuf::from(std::env::var_os("REVGROVE_PROCESS_TRACE")?);
        if !path.is_absolute() || path.file_name()? != "git-process.ndjson" {
            return None;
        }
        // The test owner creates this file. Never create it, truncate it or
        // follow a symlink/reparse point at the leaf.
        let mut open = OpenOptions::new();
        open.append(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            open.custom_flags(0x0020_0000);
        }
        if !std::fs::symlink_metadata(&path).ok()?.is_file() {
            return None;
        }
        let file = open.open(path).ok()?;
        crate::FileIdentity::opened_file(&file).ok()?;
        Some(Mutex::new(file))
    })
    .as_ref()
}

fn record(verb: &'static str, pid: u32, event: &'static str, micros: u128, code: Option<i32>) {
    let Some(target) = sink() else { return };
    let value = code.map_or_else(|| "null".to_owned(), |v| v.to_string());
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros();
    let line = format!(
        "{{\"utc_us\":{at},\"host\":{},\"pid\":{pid},\"verb\":\"{verb}\",\"event\":\"{event}\",\"elapsed_us\":{micros},\"code\":{value}}}\n",
        process::id()
    );
    // Diagnostic failures must not affect command outcomes or cause retries.
    if let Ok(mut writer) = target.lock() {
        let _ = writer.write_all(line.as_bytes());
    }
}

pub(super) fn io_error(error: &io::Error) {
    if let Some(code @ (32 | 33)) = error.raw_os_error() {
        record("io", 0, "sharing-violation", 0, Some(code));
    }
}

#[derive(Debug)]
pub(super) struct Trace {
    verb: &'static str,
    started: Instant,
    pid: u32,
}

impl Trace {
    pub(super) fn begin(cmd: &Command) -> Option<Self> {
        sink()?;
        Some(Self {
            verb: crate::journal::verb(cmd),
            started: Instant::now(),
            pid: 0,
        })
    }
    pub(super) fn spawned(&mut self, pid: u32) {
        self.pid = pid;
        self.event("start", None);
    }
    pub(super) fn event(&self, event: &'static str, code: Option<i32>) {
        record(
            self.verb,
            self.pid,
            event,
            self.started.elapsed().as_micros(),
            code,
        );
    }
}
