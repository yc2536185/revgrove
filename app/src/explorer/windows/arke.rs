//! Arke v1, https://github.com/Koimsurai/Arke/blob/v0.15.2/docs/integration.md
//! Only the short-lived --api client is ours. The resident process, its
//! windows and all existing tabs belong to the user, including on failure.
use super::{Failure, Kind, identity, shell_path};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    os::windows::process::CommandExt,
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    sync::{Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

const STATE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REPLY: u64 = 4 * 1024 * 1024;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn invalid_reply() -> Failure {
    Failure::new("arke-reply", "Arke 未返回有效的 v1 响应，无法确认操作结果")
}

fn timeout() -> Failure {
    Failure::new("arke-timeout", "Arke 响应超时，请检查文件管理器窗口")
}

fn pipe_error(e: std::io::Error) -> Failure {
    Failure::io("arke-io", "与 Arke 通信失败，无法确认操作结果", e)
}

fn command(exe: &Path) -> Result<Command, Failure> {
    if !exe.is_absolute()
        || !exe
            .file_name()
            .is_some_and(|s| s.eq_ignore_ascii_case("arke.exe"))
    {
        return Err(Failure::new("arke-program", "无法核对 Arke 程序路径"));
    }
    let mut cmd = Command::new(exe);
    cmd.args(["--api", "-"])
        .current_dir(exe.parent().ok_or_else(super::invalid_name)?)
        .creation_flags(CREATE_NO_WINDOW)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for name in [
        "SystemRoot",
        "WINDIR",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "ProgramData",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "TEMP",
        "TMP",
        "USERNAME",
        "USERDOMAIN",
    ] {
        if let Some(value) = std::env::var_os(name) {
            cmd.env(name, value);
        }
    }
    Ok(cmd)
}

fn transfer(mut input: impl Write, output: impl Read, request: &[u8]) -> Result<Vec<u8>, Failure> {
    input.write_all(request).map_err(pipe_error)?;
    drop(input); // --api - reads UTF-8 to EOF.
    let mut bytes = Vec::new();
    output
        .take(MAX_REPLY + 1)
        .read_to_end(&mut bytes)
        .map_err(pipe_error)?;
    if bytes.len() > MAX_REPLY as usize {
        return Err(Failure::new(
            "arke-limit",
            "Arke 返回的状态过大，请减少选中项后重试",
        ));
    }
    Ok(bytes)
}

struct Client(Child);

impl Drop for Client {
    fn drop(&mut self) {
        // This handle refers only to our --api invocation. Never use a PID,
        // job, process tree or --quit; a cold start can spawn --background.
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
        }
    }
}

fn remaining(deadline: Instant) -> Result<Duration, Failure> {
    deadline
        .checked_duration_since(Instant::now())
        .ok_or_else(timeout)
}

fn finish(status: ExitStatus, bytes: Vec<u8>) -> Result<Vec<u8>, Failure> {
    if !status.success() {
        return Err(Failure {
            stage: "arke-exit",
            message: "Arke 接口调用失败，请检查文件管理器窗口",
            code: status.code().map(|v| v as u32),
        });
    }
    Ok(bytes)
}

fn exchange(exe: &Path, request: Value, deadline: Instant) -> Result<Vec<u8>, Failure> {
    let request = serde_json::to_vec(&request).map_err(|_| super::invalid_name())?;
    if request.len() > 128 * 1024 {
        return Err(super::invalid_name());
    }
    remaining(deadline)?;
    let mut client = Client(
        command(exe)?
            .spawn()
            .map_err(|e| Failure::io("arke-launch", "无法启动 Arke 接口程序", e))?,
    );
    let input = client.0.stdin.take().ok_or_else(invalid_reply)?;
    let output = client.0.stdout.take().ok_or_else(invalid_reply)?;
    // A stalled write, a missing EOF and a client hanging after closing
    // stdout all share the same deadline. Never wait indefinitely on a join.
    let (tx, rx) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("arke-io".into())
        .spawn(move || {
            let _ = tx.send(transfer(input, output, &request));
        })
        .map_err(pipe_error)?;
    let bytes = rx
        .recv_timeout(remaining(deadline)?)
        .map_err(|e| match e {
            mpsc::RecvTimeoutError::Timeout => timeout(),
            mpsc::RecvTimeoutError::Disconnected => invalid_reply(),
        })??;
    loop {
        let left = remaining(deadline)?;
        if let Some(status) = client.0.try_wait().map_err(pipe_error)? {
            return finish(status, bytes);
        }
        thread::sleep(left.min(Duration::from_millis(8)));
    }
}

struct Target<'a> {
    folder: &'a Path,
    file: Option<&'a Path>,
}

impl<'a> Target<'a> {
    fn new(target: &'a Path, kind: Kind) -> Result<Self, Failure> {
        let folder = match kind {
            Kind::Folder => target,
            Kind::File => target.parent().ok_or_else(super::invalid_name)?,
        };
        if !folder.is_absolute() || target.to_str().is_none() {
            return Err(Failure::new(
                "arke-path",
                "Arke 接口需要可无损转换为 UTF-8 的完整路径",
            ));
        }
        Ok(Self {
            folder,
            file: (kind == Kind::File).then_some(target),
        })
    }

    fn open(&self) -> Result<Value, Failure> {
        let mut request = json!({"v": 1, "cmd": "open", "path": self.folder, "new_tab": true});
        if let Some(file) = self.file {
            let leaf = file
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(super::invalid_name)?;
            request["select"] = json!([leaf]);
        }
        Ok(request)
    }
}

// Consume only documented v1 fields. Never put state, selections or Arke's
// free-form error text (which can contain paths) into a trace or notice.
#[derive(Deserialize)]
struct Reply {
    v: u32,
    #[serde(default, deserialize_with = "present")]
    error: Option<serde::de::IgnoredAny>,
    #[serde(default, deserialize_with = "present")]
    ok: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    windows: Option<Vec<Window>>,
}

// A null field on a malformed reply must not count as absent.
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Deserialize)]
struct Window {
    hwnd: String,
    active: bool,
    tabs: Vec<Tab>,
}

impl Window {
    fn handle(&self) -> Result<usize, Failure> {
        self.hwnd
            .strip_prefix("0x")
            .and_then(|s| usize::from_str_radix(s, 16).ok())
            .filter(|&h| h != 0)
            .ok_or_else(invalid_reply)
    }
}

#[derive(Deserialize)]
struct Tab {
    active: bool,
    panes: Vec<Pane>,
}

#[derive(Deserialize)]
struct Pane {
    active: bool,
    location: Location,
    selection: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct Location {
    kind: String,
    path: Option<String>,
}

fn parse(bytes: &[u8]) -> Result<Reply, Failure> {
    let reply: Reply = serde_json::from_slice(bytes).map_err(|_| invalid_reply())?;
    if reply.v != 1 || reply.error.is_some() {
        return Err(invalid_reply());
    }
    Ok(reply)
}

fn active(flags: impl Iterator<Item = bool>) -> Result<usize, Failure> {
    let mut positions = flags.enumerate().filter(|(_, b)| *b);
    let (index, _) = positions.next().ok_or_else(invalid_reply)?;
    if positions.next().is_some() {
        return Err(invalid_reply());
    }
    Ok(index)
}

fn same(actual: &str, expected: &Path) -> bool {
    shell_path(Path::new(actual)).is_ok_and(|p| p == expected)
}

// Keep only the target matches, never the user's other locations.
#[derive(PartialEq, Eq)]
struct View {
    hwnd: usize,
    tab: usize,
    pane: usize,
    folders: Vec<Vec<bool>>,
    selected: bool,
}

impl View {
    fn read(bytes: &[u8], target: &Target<'_>) -> Result<Option<Self>, Failure> {
        let Reply {
            windows: Some(windows),
            ok: None,
            ..
        } = parse(bytes)?
        else {
            return Err(invalid_reply());
        };
        let Some(window) = windows.first() else {
            return Ok(None);
        };
        if active(windows.iter().map(|w| w.active))? != 0 {
            return Err(invalid_reply());
        }
        let mut handles = std::collections::HashSet::new();
        for w in &windows {
            if !handles.insert(w.handle()?) {
                return Err(invalid_reply());
            }
            active(w.tabs.iter().map(|t| t.active))?;
            for t in &w.tabs {
                active(t.panes.iter().map(|p| p.active))?;
                if t.panes.iter().any(|p| {
                    p.location.kind.is_empty()
                        || (p.location.kind == "folder"
                            && p.location.path.as_deref().is_none_or(str::is_empty))
                        || (target.file.is_some() && p.selection.is_none())
                }) {
                    return Err(invalid_reply());
                }
            }
        }
        let hwnd = window.handle()?;
        let tab = active(window.tabs.iter().map(|t| t.active))?;
        let pane = active(window.tabs[tab].panes.iter().map(|p| p.active))?;
        let mut folders = Vec::new();
        for t in &window.tabs {
            folders.push(
                t.panes
                    .iter()
                    .map(|p| {
                        p.location.kind == "folder"
                            && p.location
                                .path
                                .as_deref()
                                .is_some_and(|s| same(s, target.folder))
                    })
                    .collect(),
            );
        }
        let selected = if let Some(file) = target.file {
            let items = window.tabs[tab].panes[pane]
                .selection
                .as_deref()
                .ok_or_else(invalid_reply)?;
            matches!(items, [item] if same(item, file))
        } else {
            true
        };
        Ok(Some(Self {
            hwnd,
            tab,
            pane,
            folders,
            selected,
        }))
    }

    fn confirms(&self, before: Option<&Self>) -> bool {
        if !self.folders[self.tab][self.pane] || !self.selected {
            return false;
        }
        let Some(old) = before else {
            return true;
        };
        if self.hwnd != old.hwnd {
            return false;
        }
        // Arke's one-tab-per-folder setting can activate an existing tab
        // even with new_tab=true. Require an observable change in that case.
        if self.folders == old.folders {
            return (self.tab, self.pane) != (old.tab, old.pane) || !old.selected;
        }
        // No tab IDs in v1. Removing the active tab must restore the old
        // layout; an unrelated insertion next to an old target is not proof.
        self.folders.len() == old.folders.len() + 1
            && self.folders[..self.tab] == old.folders[..self.tab]
            && self.folders[self.tab + 1..] == old.folders[self.tab..]
    }
}

fn navigate(
    target: &Target<'_>,
    mut send: impl FnMut(Value, Instant) -> Result<Vec<u8>, Failure>,
    verify: impl Fn() -> Result<(), Failure>,
) -> Result<(), Failure> {
    let state = || json!({"v": 1, "cmd": "state", "selection": target.file.is_some()});
    let before = View::read(&send(state(), Instant::now() + STATE_TIMEOUT)?, target)?;
    // A cold open may start the resident Arke and wait for its pipe.
    let budget = if before.is_none() {
        Duration::from_secs(30)
    } else {
        STATE_TIMEOUT
    };
    verify()?;
    let ack = send(target.open()?, Instant::now() + budget)?;
    if !matches!(
        parse(&ack)?,
        Reply {
            ok: Some(true),
            windows: None,
            ..
        }
    ) {
        return Err(invalid_reply());
    }

    // The acknowledgement precedes navigation and asynchronous file
    // selection. Only state is retried. A changed view after success fails.
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut observed = None;
    while Instant::now() < deadline {
        let next = View::read(&send(state(), deadline)?, target)?;
        remaining(deadline)?;
        if observed.is_some() {
            if next == observed {
                return verify();
            }
            break;
        }
        observed = next.filter(|v| v.confirms(before.as_ref()));
        let delay = if observed.is_some() { 200 } else { 120 };
        thread::sleep(
            Duration::from_millis(delay).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
    Err(Failure::new(
        "arke-view",
        "无法确认 Arke 已切换到目标位置，请检查活动标签和选中项",
    ))
}

pub(super) fn deliver(exe: &Path, target: &Path, kind: Kind) -> Result<(), Failure> {
    // Two concurrent opens could otherwise confirm each other's new tab.
    static ACTIVE: Mutex<()> = Mutex::new(());
    let _permit = ACTIVE
        .try_lock()
        .map_err(|_| Failure::new("arke-busy", "正在核对上一次 Arke 定位，请稍后重试"))?;
    let native = shell_path(target)?;
    let goal = Target::new(&native, kind)?;
    let current = || {
        Ok((
            identity(goal.folder, Kind::Folder)?,
            identity(&native, kind)?,
        ))
    };
    let original = current()?;
    navigate(
        &goal,
        |request, deadline| exchange(exe, request, deadline),
        || {
            if current()? != original {
                return Err(Failure::new("arke-changed", super::CHANGED));
            }
            Ok(())
        },
    )
}

#[cfg(test)]
mod tests;
