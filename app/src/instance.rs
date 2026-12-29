//! Forward an explicit open request to the running window for this local
//! profile. A process-held OS lock selects the owner. The exchange directory
//! is inside the private profile, not a checkout or a system-wide location.
//! Only absolute paths are accepted. There is no command or write-operation
//! channel. Old messages never address a new process generation.
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
const MAX_BYTES: u64 = 512 * 1024;
const MAX_PATHS: usize = 128;
const COMPANION_CHECKOUT: &str = "--companion-checkout";

#[derive(Default)]
pub struct Launch {
    pub paths: Vec<PathBuf>,
    pub demo: bool,
    pub readonly: bool,
    pub separate: bool,
    pub view: Option<crate::snapshot::Request>,
    pub companion: Option<String>,
}
impl Launch {
    pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Self, &'static str> {
        use crate::snapshot::{
            Request, Target, VIEW_BASE, VIEW_CHECKOUT, VIEW_COMMIT, VIEW_COMPARE,
        };
        let mut out = Self::default();
        let mut flags = true;
        let mut args = args.into_iter();
        let mut target = None;
        let mut checkout = None;
        let mut relative = false;
        while let Some(arg) = args.next() {
            let flag = if flags { arg.to_str() } else { None };
            match flag {
                Some("--") => flags = false,
                Some("--demo") => out.demo = true,
                Some("--read-only") => out.readonly = true,
                Some("--new-window") => out.separate = true,
                Some(name @ (VIEW_COMMIT | VIEW_COMPARE | VIEW_BASE)) => {
                    if target.is_some() {
                        return Err("每个窗口只能指定一个版本或一组比较");
                    }
                    target = Some(Target::parse(name, &mut args)?);
                }
                Some(flag @ (VIEW_CHECKOUT | COMPANION_CHECKOUT)) => {
                    let destination = if flag == COMPANION_CHECKOUT {
                        &mut out.companion
                    } else {
                        &mut checkout
                    };
                    let value = args.next().and_then(|v| v.into_string().ok());
                    if destination.is_some()
                        || !value.as_ref().is_some_and(|s| {
                            s.len() == 145
                                && matches!(s.as_bytes()[0], b'0' | b'1')
                                && s.bytes().all(|b| b.is_ascii_hexdigit())
                        })
                    {
                        return Err("工作树标识无效");
                    }
                    *destination = value;
                }
                _ if !arg.is_empty() => {
                    let path = PathBuf::from(arg);
                    relative |= !path.is_absolute();
                    out.paths.push(std::path::absolute(&path).unwrap_or(path));
                }
                _ => {}
            }
        }
        if out.companion.is_some() {
            if !out.separate
                || out.demo
                || target.is_some()
                || checkout.is_some()
                || relative
                || out.paths.len() != 1
                || !valid(&out.paths)
            {
                return Err("标签窗口需要独立窗口和一个仓库绝对根目录");
            }
        } else if let Some(target) = target {
            if out.demo || out.paths.len() != 1 || !valid(&out.paths) {
                return Err("版本窗口需要一个仓库根目录");
            }
            out.separate = true;
            out.readonly = true;
            out.view = Some(Request { target, checkout });
        } else if checkout.is_some() {
            return Err("不能单独使用工作树标识");
        }
        Ok(out)
    }
}
// A companion only receives the requested checkout, never the owner's set of
// tabs, selection, unsaved edits or window probes. Keep the profile readable
// so the preferred Git and appearance persist in a detached process.
enum WindowTarget<'a> {
    Checkout(&'a str),
    Snapshot(&'a crate::snapshot::Request),
}

fn local_window(
    executable: &Path,
    path: &Path,
    readonly: bool,
    target: WindowTarget<'_>,
) -> io::Result<std::process::Command> {
    if !executable.is_absolute() || !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "需要仓库绝对路径",
        ));
    }
    let mut command = std::process::Command::new(executable);
    command.arg("--new-window");
    if readonly || matches!(target, WindowTarget::Snapshot(_)) {
        command.arg("--read-only");
    }
    match target {
        WindowTarget::Checkout(stamp) => {
            command.arg(COMPANION_CHECKOUT).arg(stamp);
        }
        WindowTarget::Snapshot(request) => request.add_args(&mut command),
    }
    command.arg("--").arg(path);
    for key in [
        "REVGROVE_UI_LAYOUT",
        "REVGROVE_TIMINGS",
        "REVGROVE_DIAGNOSTICS_DIR",
        "REVGROVE_HISTORY_TRACE",
        "REVGROVE_RELATIONS_TRACE",
        "REVGROVE_BASE_TRACE",
        "REVGROVE_BISECT_TRACE",
        "REVGROVE_REPLAY_TRACE",
        "REVGROVE_REVISION_TRACE",
        "REVGROVE_REWRITE_TRACE",
        "REVGROVE_SCROLL_TRACE",
    ] {
        command.env_remove(key);
    }
    Ok(command)
}

pub fn companion(path: &Path, stamp: &str, readonly: bool) -> io::Result<()> {
    spawn_companion(local_window(
        &std::env::current_exe()?,
        path,
        readonly,
        WindowTarget::Checkout(stamp),
    )?)
}

pub(crate) fn snapshot(path: &Path, view: &crate::snapshot::Request) -> io::Result<()> {
    spawn_companion(local_window(
        &std::env::current_exe()?,
        path,
        true,
        WindowTarget::Snapshot(view),
    )?)
}

fn spawn_companion(mut command: std::process::Command) -> io::Result<()> {
    let mut child = command.spawn()?;
    #[cfg(not(windows))]
    thread::spawn(move || {
        let _ = child.wait();
    });
    #[cfg(windows)]
    let _ = child.try_wait()?;
    Ok(())
}
pub enum Start {
    Owner(Box<Owner>),
    Forwarded,
    Separate,
}
pub struct Owner {
    pub pending: async_channel::Receiver<Vec<PathBuf>>,
    address: PathBuf,
    _watcher: RecommendedWatcher,
    _lock: File,
}
impl Drop for Owner {
    fn drop(&mut self) {
        self.pending.close();
        let _ = fs::remove_file(&self.address);
    }
}

fn tag() -> String {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("{}-{stamp}", std::process::id())
}
fn read_record(path: &Path, max: u64) -> io::Result<Vec<u8>> {
    let info = path.symlink_metadata()?;
    if !info.is_file() || info.len() > max {
        return Err(io::Error::other("invalid message"));
    }
    let mut bytes = Vec::with_capacity(info.len() as usize);
    File::open(path)?.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(io::Error::other("oversized message"));
    }
    Ok(bytes)
}
fn valid(paths: &[PathBuf]) -> bool {
    paths.len() <= MAX_PATHS
        && paths.iter().all(|p| {
            p.is_absolute()
                && p.to_str()
                    .is_some_and(|s| s.len() <= 98_304 && !s.contains('\0'))
        })
}
fn deliver(file: &Path, root: &Path, owner: &str, tx: &async_channel::Sender<Vec<PathBuf>>) {
    let Some(name) = file.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    let Some(id) = name
        .strip_suffix(".open")
        .and_then(|s| s.strip_prefix(owner))
        .and_then(|s| s.strip_prefix('-'))
    else {
        return;
    };
    if id.len() > 64 || id.is_empty() || !id.bytes().all(|v| v.is_ascii_digit() || v == b'-') {
        return;
    }
    // Use only the checked basename, never a directory supplied by a notification.
    let file = root.join(name);
    let Ok(data) = read_record(&file, MAX_BYTES) else {
        return;
    };
    let Ok(paths) = serde_json::from_slice::<Vec<PathBuf>>(&data) else {
        return;
    };
    if !valid(&paths) || tx.is_full() {
        return;
    }
    let ack = file.with_extension("accepted");
    if fs::rename(&file, &ack).is_ok() {
        let _ = tx.try_send(paths);
    }
}
fn owner(root: &Path, lock: File, address: PathBuf) -> io::Result<Start> {
    let name = tag();
    let (send, receive) = async_channel::bounded(32);
    let user = root.to_path_buf();
    let generation = name.clone();
    let channel = Mutex::new(send);
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
        if let Ok(event) = event
            && !event.kind.is_access()
        {
            let target = channel.lock().unwrap_or_else(|e| e.into_inner());
            for path in event.paths {
                deliver(&path, &user, &generation, &target)
            }
        }
    })
    .map_err(io::Error::other)?;
    watcher
        .watch(root, RecursiveMode::NonRecursive)
        .map_err(io::Error::other)?;
    let tmp = root.join(format!("{name}.init"));
    let mut dest = File::create_new(&tmp)?;
    dest.write_all(name.as_bytes())?;
    drop(dest);
    fs::rename(tmp, &address)?;
    Ok(Start::Owner(Box::new(Owner {
        pending: receive,
        address,
        _watcher: watcher,
        _lock: lock,
    })))
}
fn send(root: &Path, address: &Path, paths: &[PathBuf]) -> io::Result<Start> {
    if !valid(paths) {
        return Ok(Start::Separate);
    }
    let bytes = serde_json::to_vec(paths)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Ok(Start::Separate);
    }
    let until = Instant::now() + Duration::from_millis(1750);
    let (name, pid) = loop {
        if let Ok(data) = read_record(address, 64)
            && let Ok(name) = String::from_utf8(data)
            && let Some((process, stamp)) = name.split_once('-')
            && let Ok(pid) = process.parse::<u32>()
            && pid > 0
            && pid != u32::MAX
            && stamp.bytes().all(|v| v.is_ascii_digit())
        {
            break (name, pid);
        }
        if Instant::now() >= until {
            return Ok(Start::Separate);
        }
        thread::sleep(Duration::from_millis(18));
    };
    let dest = root.join(format!("{name}-{}.open", tag()));
    let ack = dest.with_extension("accepted");
    let temp = dest.with_extension("partial");
    let mut request = File::create_new(&temp)?;
    let result = request.write_all(&bytes);
    drop(request);
    if let Err(e) = result.and_then(|()| fs::rename(&temp, &dest)) {
        let _ = fs::remove_file(temp);
        return Err(e);
    }
    #[cfg(windows)]
    if pid != std::process::id() {
        // The receiver still follows the normal foreground activation policy.
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(pid);
        }
    }
    #[cfg(not(windows))]
    let _ = pid;
    while Instant::now() < until {
        if ack.try_exists()? {
            let _ = fs::remove_file(&ack);
            return Ok(Start::Forwarded);
        }
        thread::sleep(Duration::from_millis(15))
    }
    // On timeout revoke only our own request. Do not overwrite the active
    // profile if the window is unable to acknowledge an open request.
    if fs::remove_file(&dest).is_err() && ack.try_exists()? {
        let _ = fs::remove_file(ack);
        return Ok(Start::Forwarded);
    }
    Ok(Start::Separate)
}
fn enter(root: &Path, paths: &[PathBuf]) -> io::Result<Start> {
    fs::create_dir_all(root)?;
    let info = fs::symlink_metadata(root)?;
    if !info.is_dir() || info.is_symlink() {
        return Err(io::Error::other("invalid profile IPC directory"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if info.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other("profile IPC directory is redirected"));
        }
    }
    let address = root.join("current");
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("owner.lock"))?;
    match lock.try_lock() {
        Ok(()) => owner(root, lock, address),
        Err(std::fs::TryLockError::WouldBlock) => send(root, &address, paths),
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    }
}
pub fn start(launch: &Launch) -> Start {
    if launch.separate || launch.demo {
        return Start::Separate;
    }
    let Some(mut root) =
        crate::settings::settings_path().and_then(|p| p.parent().map(Path::to_owned))
    else {
        return Start::Separate;
    };
    root.push(if launch.readonly {
        "windows-readonly"
    } else {
        "windows"
    });
    enter(&root, &launch.paths).unwrap_or(Start::Separate)
}

#[cfg(test)]
mod tests {
    #[test]
    fn companions_keep_paths_as_single_arguments_and_disable_profile_writes() {
        let root = std::env::temp_dir().join("目录 with & [brackets]");
        let stamp = format!("0{}", "ab".repeat(72));
        for readonly in [false, true] {
            let cmd = local_window(
                &std::env::current_exe().unwrap(),
                &root,
                readonly,
                WindowTarget::Checkout(&stamp),
            )
            .unwrap();
            let flags = super::Launch::parse(cmd.get_args().map(|a| a.to_owned())).unwrap();
            assert_eq!(flags.paths, std::slice::from_ref(&root));
            assert_eq!(flags.readonly, readonly);
            assert!(flags.separate && !flags.demo);
            assert_eq!(flags.companion.as_ref(), Some(&stamp));
            assert!(flags.view.is_none());
            assert!(matches!(start(&flags), Start::Separate));
            assert!(
                cmd.get_envs()
                    .any(|(k, v)| k == "REVGROVE_UI_LAYOUT" && v.is_none())
            );
        }
        assert!(
            local_window(
                &root,
                Path::new("relative"),
                true,
                WindowTarget::Checkout(&stamp)
            )
            .is_err()
        );
    }
    use super::*;
    #[test]
    fn companion_identity_cannot_be_dropped_by_a_different_launch_mode() {
        let root = std::env::temp_dir().join("sample");
        let path = root.to_str().unwrap();
        let flag = COMPANION_CHECKOUT;
        let stamp = "0".repeat(145);
        let wrong = "f".repeat(145);
        let commit = "a".repeat(40);
        for args in [
            vec![flag, &stamp, path],
            vec!["--new-window", flag],
            vec!["--new-window", flag, &wrong, path],
            vec!["--new-window", flag, &stamp[..144], path],
            vec!["--new-window", flag, &stamp, "."],
            vec!["--new-window", flag, &stamp],
            vec!["--new-window", flag, &stamp, path, path],
            vec!["--new-window", flag, &stamp, flag, &stamp, path],
            vec!["--new-window", flag, &stamp, "--demo", path],
            vec![
                "--new-window",
                flag,
                &stamp,
                "--view-checkout",
                &stamp,
                path,
            ],
            vec!["--new-window", flag, &stamp, "--view-commit", &commit, path],
        ] {
            assert!(Launch::parse(args.into_iter().map(OsString::from)).is_err());
        }
        let normal = Launch::parse(["--new-window", "--", flag].map(OsString::from)).unwrap();
        assert!(normal.separate && normal.companion.is_none());
        assert!(normal.paths[0].ends_with(flag));
    }

    #[test]
    fn version_windows_require_exact_ids_and_a_single_local_root() {
        use crate::snapshot::{Request, Target};
        let root = std::env::temp_dir().join("工作区 with & spaces");
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        let base = "0".repeat(40);
        for target in [
            Target::Commit(a.clone()),
            Target::Compare {
                a: a.clone(),
                b: b.clone(),
                base: None,
            },
            Target::Compare {
                a: a.clone(),
                b: b.clone(),
                base: Some(base),
            },
        ] {
            let view = Request {
                target,
                checkout: Some("1".repeat(145)),
            };
            let cmd = local_window(
                &std::env::current_exe().unwrap(),
                &root,
                false,
                WindowTarget::Snapshot(&view),
            )
            .unwrap();
            let args = Launch::parse(cmd.get_args().map(OsString::from)).unwrap();
            assert!(args.separate && args.readonly && !args.demo);
            assert_eq!(args.paths, std::slice::from_ref(&root));
            assert_eq!(args.view.as_ref(), Some(&view));
            assert!(args.companion.is_none());
            assert!(matches!(start(&args), Start::Separate));
        }
        let sha256 = "F".repeat(64);
        let parsed = Launch::parse(["--view-commit", &sha256, "."].map(OsString::from)).unwrap();
        assert!(parsed.readonly && parsed.separate);
        assert_eq!(parsed.view.unwrap().target, Target::Commit("f".repeat(64)));
        for v in [
            vec!["--view-commit", "HEAD", "."],
            vec!["--view-commit", "main~1", "."],
            vec!["--view-commit", "1234567", "."],
            vec!["--view-commit", &a, ".", "other"],
            vec!["--view-compare", &a, &sha256, "."],
            vec!["--view-compare", &a, &b],
            vec!["--view-base", &a, &b, "."],
            vec!["--view-commit", &a, "--demo", "."],
            vec!["--view-commit", &a, "--view-commit", &b, "."],
            vec!["--view-checkout", "malformed", "."],
            vec!["--view-commit", &a, "--view-checkout", &b, "."],
        ] {
            assert!(Launch::parse(v.into_iter().map(OsString::from)).is_err());
        }
        let escaped = Launch::parse(["--", "--view-compare"].map(OsString::from)).unwrap();
        assert!(escaped.view.is_none() && !escaped.readonly);
    }
    #[test]
    fn flags_are_separate_from_repository_paths_and_empty_args() {
        let launch =
            Launch::parse(["--read-only", "", r"src folder", "--", "--demo"].map(OsString::from))
                .unwrap();
        assert!(!launch.demo && launch.readonly && !launch.separate);
        assert_eq!(launch.paths.len(), 2);
        assert!(launch.paths.iter().all(|p| p.is_absolute()));
        assert!(launch.paths[1].ends_with("--demo"));
        assert!(!valid(&["relative".into()]));
        assert!(!valid(&vec![launch.paths[0].clone(); MAX_PATHS + 1]));
    }
    #[test]
    fn forward_only_once_and_release_owner_after_close() {
        let root = std::env::temp_dir().join(format!("revgrove-window-{}", tag()));
        let first = enter(&root, &[]).unwrap();
        let Start::Owner(handle) = first else {
            panic!()
        };
        let path = root.join("资料 and spaces");
        assert!(matches!(
            enter(&root, std::slice::from_ref(&path)).unwrap(),
            Start::Forwarded
        ));
        assert_eq!(handle.pending.try_recv().unwrap(), [path]);
        assert!(matches!(enter(&root, &[]).unwrap(), Start::Forwarded));
        assert!(handle.pending.try_recv().unwrap().is_empty());
        assert!(handle.pending.try_recv().is_err());
        drop(handle);
        assert!(matches!(enter(&root, &[]).unwrap(), Start::Owner(_)));
        let _ = fs::remove_file(root.join("owner.lock"));
        let _ = fs::remove_dir(root);
    }
    #[test]
    fn stale_profiles_and_malformed_files_are_not_requests() {
        let root = std::env::temp_dir().join(format!("revgrove-invalid-{}", tag()));
        fs::create_dir(&root).unwrap();
        let (tx, rx) = async_channel::bounded(1);
        for (name, body) in [
            ("old-2-1.open", "[]"),
            ("owner-2-1.open", "[\"../other\"]"),
            ("owner-2-3.open", "not a request"),
            ("owner-2-4.partial", "[]"),
        ] {
            let file = root.join(name);
            fs::write(&file, body).unwrap();
            deliver(&file, &root, "owner", &tx);
            assert!(rx.is_empty());
            fs::remove_file(&file).unwrap();
        }
        fs::remove_dir(&root).unwrap();
    }
}
