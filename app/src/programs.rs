//! Windows tool integrations. Never concatenate an executable path and user
//! arguments into a command line. Use explicit local binaries and fixed modes.
mod folder;
pub(crate) use folder::FolderRequests;

use crate::{
    Change, DiffTarget, Repository, Shell,
    worker::{Scope, trace},
};
use gpui::Window;
use revgrove_git::{CancelToken, FileIdentity, PreviewContent, PreviewFile, PreviewPair};
use serde::{Deserialize, Serialize};
use std::{
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{self, Write},
    path::{Component, Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    time::SystemTime,
};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) enum Terminal {
    Modern,
    Command,
    Windows,
    GitBash,
    #[default]
    #[serde(other)]
    PowerShell,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Programs {
    pub terminal: Terminal,
    pub editor: Option<PathBuf>,
    pub folder_editor: Option<PathBuf>,
    pub compare: Option<PathBuf>,
    pub merge: Option<PathBuf>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Kind {
    Editor,
    Folder,
    Compare,
}

fn system_dir(key: &str) -> Result<PathBuf, String> {
    std::env::var_os(key)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| format!("找不到 {key} 目录"))
}

pub(crate) fn program_name(p: &Path) -> Result<String, String> {
    if !p.is_absolute() || p.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("请选择程序的本机绝对路径".into());
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if !matches!(p.components().next(),Some(Component::Prefix(prefix)) if matches!(prefix.kind(),Prefix::Disk(_)|Prefix::VerbatimDisk(_)))
        {
            return Err("请选择本机磁盘上的程序".into());
        }
    }
    let name = p
        .file_name()
        .and_then(|f| f.to_str())
        .ok_or("无法识别程序文件名")?;
    Ok(name.to_ascii_lowercase())
}
pub(crate) fn validate(p: &Path, kind: Kind) -> Result<(), String> {
    let name = program_name(p)?;
    let allowed = match name.as_str() {
        name if kind == Kind::Folder => folder::accepts(name),
        "code.exe" | "code - insiders.exe" | "vscodium.exe" | "cursor.exe" => true,
        "notepad.exe" | "notepad++.exe" | "sublime_text.exe" | "zed.exe" | "gvim.exe" => {
            kind == Kind::Editor
        }
        "winmergeu.exe"
        | "bcomp.exe"
        | "bcompare.exe"
        | "kdiff3.exe"
        | "meld.exe"
        | "tortoisegitmerge.exe"
        | "tortoisemerge.exe" => kind == Kind::Compare,
        _ => false,
    };
    if !allowed {
        return Err("不支持该程序，请选择列表中兼容的 .exe".into());
    }
    if !p.is_file() {
        return Err("找不到所选程序，请检查安装位置".into());
    }
    Ok(())
}

/// The UI can explain the error. Timings may only contain a fixed stage,
/// error category and OS code, never a username, path or command line.
#[derive(Debug)]
pub(crate) struct ToolFailure {
    pub message: String,
    stage: &'static str,
    kind: Option<io::ErrorKind>,
    code: Option<i32>,
}

impl ToolFailure {
    pub(crate) fn at(stage: &'static str, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            stage,
            kind: None,
            code: None,
        }
    }

    pub(crate) fn io(stage: &'static str, message: &str, err: io::Error) -> Self {
        Self {
            stage,
            message: format!("{message} · {err}"),
            kind: Some(err.kind()),
            code: err.raw_os_error(),
        }
    }

    pub(crate) fn diagnostic(&self) -> String {
        format!(
            "tool-failure stage={} kind={} os={}",
            self.stage,
            self.kind
                .map_or_else(|| "none".into(), |kind| format!("{kind:?}")),
            self.code
                .map_or_else(|| "none".into(), |code| code.to_string())
        )
    }
}

const RECORDER_HASH: &str = "REVGROVE_CATALOG_RECORDER_SHA256";

pub(crate) fn recorder_only() -> bool {
    std::env::var_os(RECORDER_HASH).is_some()
}

fn modern_executable(base: &Path) -> PathBuf {
    base.join("PowerShell").join("7").join("pwsh.exe")
}

#[cfg(windows)]
fn verify_recorder(
    kind: Terminal,
    path: &Path,
    app: &Path,
    digest: &OsStr,
) -> Result<Vec<File>, ToolFailure> {
    use std::fmt::Write as _;
    use std::io::Read as _;
    let invalid = |stage| ToolFailure::at(stage, "测试仅允许本次运行目录中的终端记录程序");
    if kind != Terminal::Modern {
        return Err(invalid("recorder-preset"));
    }
    let root = app
        .parent()
        .filter(|p| p.is_absolute())
        .ok_or_else(|| invalid("recorder-root"))?;
    let folder = root
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| invalid("recorder-session"))?;
    if folder.len() != 32 || !folder.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid("recorder-session"));
    }
    if root.parent().and_then(Path::file_name) != Some(OsStr::new("checkout-smoke")) {
        return Err(invalid("recorder-tree"));
    }
    let expected = modern_executable(&root.join("private-programs"));
    if revgrove_git::watch::normalize(path) != revgrove_git::watch::normalize(&expected) {
        return Err(invalid("recorder-path"));
    }
    let mut pins = FileIdentity::pin_local_directories(
        expected.parent().ok_or_else(|| invalid("recorder-root"))?,
    )
    .map_err(|e| ToolFailure::io("recorder-directory", "无法锁定记录程序目录", e))?;
    let (file, id) = FileIdentity::lock_local_file(&expected)
        .map_err(|e| ToolFailure::io("recorder-file", "无法锁定记录程序", e))?;
    let observed = FileIdentity::single_file(path)
        .map_err(|e| ToolFailure::io("recorder-reopen", "无法复核记录程序文件", e))?;
    if observed != id {
        return Err(invalid("recorder-identity"));
    }
    const MAX_BYTES: u64 = 4 * 1024 * 1024;
    let mut bytes = Vec::new();
    (&file)
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| ToolFailure::io("recorder-read", "无法读取记录程序", e))?;
    let mismatch = || ToolFailure::at("recorder-hash", "终端记录程序摘要不一致");
    if bytes.is_empty() || bytes.len() as u64 > MAX_BYTES {
        return Err(mismatch());
    }
    let mut actual = String::with_capacity(64);
    for b in crate::windows_digest::sha256(&bytes).map_err(|_| mismatch())? {
        write!(&mut actual, "{b:02x}").unwrap();
    }
    if !digest
        .to_str()
        .is_some_and(|s| s.eq_ignore_ascii_case(&actual))
    {
        return Err(mismatch());
    }
    pins.push(file);
    Ok(pins)
}

impl Terminal {
    pub fn name(self) -> &'static str {
        match self {
            Self::PowerShell => "Windows PowerShell",
            Self::Modern => "PowerShell 7",
            Self::Command => "命令提示符",
            Self::Windows => "Windows Terminal",
            Self::GitBash => "Git Bash",
        }
    }
    fn executable(self) -> Result<PathBuf, String> {
        Ok(match self {
            Self::PowerShell => {
                system_dir("SystemRoot")?.join("System32/WindowsPowerShell/v1.0/powershell.exe")
            }
            Self::Modern => modern_executable(&system_dir("ProgramFiles")?),
            Self::Command => system_dir("SystemRoot")?.join("System32/cmd.exe"),
            Self::Windows => system_dir("LOCALAPPDATA")?.join("Microsoft/WindowsApps/wt.exe"),
            Self::GitBash => {
                let git = crate::runtime::git().executable();
                let configured = git
                    .parent()
                    .and_then(Path::parent)
                    .filter(|base| base.is_absolute())
                    .map(|base| base.join("git-bash.exe"));
                if let Some(found) = configured.filter(|p| p.is_file()) {
                    found
                } else {
                    system_dir("ProgramFiles")?.join("Git/git-bash.exe")
                }
            }
        })
    }
    fn launch(self, exe: &Path, dir: &Path) -> Result<Command, String> {
        if !dir.is_absolute() {
            return Err("需要仓库的绝对目录".into());
        }
        let mut cmd = Command::new(exe);
        cmd.current_dir(dir);
        match self {
            Self::PowerShell | Self::Modern => {
                cmd.args(["-NoLogo", "-NoProfile", "-NoExit"]);
            }
            Self::Command => {
                if dir.to_string_lossy().starts_with(r"\\") {
                    return Err("命令提示符不能以共享路径为工作目录".into());
                }
                cmd.args(["/D", "/K"]);
            }
            Self::Windows => {
                if dir.to_string_lossy().contains(';') {
                    return Err("当前路径包含分号，请使用 PowerShell 打开".into());
                }
                cmd.arg("-d").arg(dir);
            }
            Self::GitBash => {}
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            if !matches!(self, Self::GitBash | Self::Windows) {
                cmd.creation_flags(0x10);
            }
        }
        Ok(cmd)
    }
    pub fn open(self, dir: &Path) -> Result<u32, ToolFailure> {
        let path = self
            .executable()
            .map_err(|e| ToolFailure::at("terminal-preset", e))?;
        // This switch can only restrict existing presets. It never supplies
        // an executable or redirects to a fallback. Keep the proof through spawn.
        let _pins: Option<Vec<File>> = if let Some(hash) = std::env::var_os(RECORDER_HASH) {
            #[cfg(windows)]
            {
                let app = std::env::current_exe()
                    .map_err(|e| ToolFailure::io("recorder-root", "无法核对测试目录", e))?;
                Some(verify_recorder(self, &path, &app, &hash)?)
            }
            #[cfg(not(windows))]
            {
                let _ = hash;
                return Err(ToolFailure::at("recorder-platform", "该测试只支持 Windows"));
            }
        } else {
            None
        };
        let info = fs::metadata(&path).map_err(|e| {
            ToolFailure::io(
                "terminal-file",
                &format!("未找到 {}，请在设置中切换终端", self.name()),
                e,
            )
        })?;
        if !info.is_file() {
            return Err(ToolFailure::at("terminal-file", "终端路径不是普通文件"));
        }
        let mut cmd = self
            .launch(&path, dir)
            .map_err(|e| ToolFailure::at("terminal-command", e))?;
        cmd.spawn()
            .map(|child| child.id())
            .map_err(|e| ToolFailure::io("terminal-spawn", &format!("无法启动 {}", self.name()), e))
    }
}

fn compare_command(program: &Path, old: &Path, new: &Path) -> Result<Command, String> {
    let mut cmd = Command::new(program);
    match program_name(program)?.as_str() {
        "code.exe" | "code - insiders.exe" | "cursor.exe" | "vscodium.exe" => {
            cmd.args(["-n", "--wait", "--diff"]);
        }
        "winmergeu.exe" => {
            cmd.args(["-u", "-e", "-sw"]);
        }
        "tortoisegitmerge.exe" | "tortoisemerge.exe" => {
            let mut left = OsString::from("-base:");
            left.push(old);
            let mut right = OsString::from("-theirs:");
            right.push(new);
            cmd.arg(left).arg(right);
            return Ok(cmd);
        }
        "bcomp.exe" | "bcompare.exe" | "kdiff3.exe" | "meld.exe" => {}
        _ => return Err("不支持的差异程序".into()),
    }
    cmd.arg(old).arg(new);
    Ok(cmd)
}

struct Scratch {
    path: PathBuf,
    owner: FileIdentity,
    files: Vec<(PathBuf, FileIdentity)>,
}
impl Scratch {
    fn new() -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "sg-view-{}-{stamp}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).map_err(|_| "无法创建对照临时目录")?;
        let owner = FileIdentity::read(&path).map_err(|_| "无法核对对照目录")?;
        Ok(Self {
            path,
            owner,
            files: Vec::new(),
        })
    }
    fn put(&mut self, leaf: &str, file: Option<PreviewFile>) -> Result<PathBuf, String> {
        let data = match file {
            None => vec![],
            Some(PreviewFile {
                content: PreviewContent::Bytes(data),
                size,
                ..
            }) if data.len() as u64 == size => data,
            Some(PreviewFile {
                content: PreviewContent::Lfs { .. },
                ..
            }) => return Err("LFS 文件请使用内置本地预览".into()),
            _ => return Err("快照不完整或过大，不能用于外部对照".into()),
        };
        let path = self.path.join(leaf);
        let mut out = File::create_new(&path).map_err(|_| "无法创建快照文件")?;
        self.files.push((
            path.clone(),
            FileIdentity::opened_file(&out).map_err(|_| "无法核对临时文件")?,
        ));
        out.write_all(&data).map_err(|_| "快照写入失败")?;
        Ok(path)
    }
    fn snapshots(pair: PreviewPair, path: &Path) -> Result<Self, String> {
        if pair.old.is_none() && pair.new.is_none() {
            return Err("没有可比较的快照".into());
        }
        let mut s = Self::new()?;
        let ext = path
            .extension()
            .and_then(OsStr::to_str)
            .filter(|s| {
                s.len() <= 16 && !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric())
            })
            .unwrap_or("txt");
        s.put(&format!("before.{ext}"), pair.old)?;
        s.put(&format!("after.{ext}"), pair.new)?;
        Ok(s)
    }
    fn open(self, exe: &Path) -> Result<Comparison, String> {
        validate(exe, Kind::Compare)?;
        if self.files.len() != 2
            || FileIdentity::read(&self.path).ok() != Some(self.owner)
            || self
                .files
                .iter()
                .any(|(path, identity)| FileIdentity::single_file(path).ok() != Some(*identity))
        {
            return Err("临时文件已变化，取消打开".into());
        }
        let mut cmd = compare_command(exe, &self.files[0].0, &self.files[1].0)?;
        let child = cmd
            .current_dir(&self.path)
            .stdin(Stdio::null())
            .spawn()
            .map_err(|e| format!("无法启动差异程序 · {e}"))?;
        Ok(Comparison { child, _temp: self })
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        if FileIdentity::read(&self.path).ok() != Some(self.owner) {
            return;
        }
        for (path, identity) in &self.files {
            if FileIdentity::single_file(path).ok() == Some(*identity) {
                let _ = fs::remove_file(path);
            }
        }
        let _ = fs::remove_dir(&self.path);
    }
}
pub(crate) struct Comparison {
    child: Child,
    _temp: Scratch,
}
impl Comparison {
    pub fn active(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

fn prepare(
    repo: Repository,
    target: DiffTarget,
    file: Change,
    cancel: &CancelToken,
) -> Result<Scratch, String> {
    let pair = repo
        .preview_change(&target, &file, cancel)
        .map_err(|e| e.to_string())?;
    if cancel.is_cancelled() {
        return Err("对照已取消".into());
    }
    Scratch::snapshots(pair, &file.path)
}

fn editor_command(program: &Path, root: &Path, file: &Path) -> Result<Command, String> {
    if !file
        .components()
        .all(|c| matches!(c,Component::Normal(name) if !name.eq_ignore_ascii_case(".git")))
    {
        return Err("无法打开非工作树路径".into());
    }
    let path = root.join(file);
    let base = root.canonicalize().map_err(|_| "工作树不可用")?;
    let real = path.canonicalize().map_err(|_| "工作区中没有该文件")?;
    if !real.starts_with(&base)
        || real.strip_prefix(&base).ok().is_some_and(|rest| {
            rest.components()
                .any(|c| c.as_os_str().eq_ignore_ascii_case(".git"))
        })
        || !real.is_file()
    {
        return Err("请选择工作树内存在的普通文件".into());
    }
    validate(program, Kind::Editor)?;
    let mut cmd = Command::new(program);
    cmd.arg(path);
    Ok(cmd)
}

impl Programs {
    pub(crate) fn edit(&self, root: &Path, file: &Path) -> Result<(), String> {
        let program =
            self.editor.clone().map(Ok).unwrap_or_else(|| {
                system_dir("SystemRoot").map(|p| p.join("System32/notepad.exe"))
            })?;
        editor_command(&program, root, file)?
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("无法打开编辑器 · {e}"))
    }
}

impl Shell {
    pub(crate) fn external_file(
        &mut self,
        kind: Kind,
        w: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) {
        if self.actions.busy || self.overview || self.actions.readonly || !self.can_open() {
            return;
        }
        let Some(t) = self.tabs.get(self.active) else {
            return;
        };
        let Some(repo) = t.repo.clone() else { return };
        let Some(file) = t.file.and_then(|i| t.files.get(i)).cloned() else {
            return;
        };
        let programs = &self.settings.choices.programs;
        match kind {
            Kind::Editor if t.show_local && !repo.bare => {
                self.notice = programs
                    .edit(&repo.root, &file.path)
                    .err()
                    .unwrap_or_else(|| "已在编辑器打开工作区文件".into());
                cx.notify()
            }
            Kind::Compare if !file.is_conflicted() => {
                let Some(exe) = programs.compare.clone() else {
                    self.preferences(crate::preferences::Page::Programs, w, cx);
                    return;
                };
                if self.comparisons.len() >= 6 {
                    self.notice = "请先关闭不再使用的外部对照窗口".into();
                    cx.notify();
                    return;
                }
                let Some(mut target) = t.target.clone() else {
                    return;
                };
                if file.is_untracked() {
                    target = DiffTarget::Untracked;
                }
                let key = t.key(Scope::File);
                let token = t.requests[2].token.clone();
                self.notice = "正在准备外部对照的两个临时副本…".into();
                cx.notify();
                cx.spawn(async move |this, cx| {
                    let worker = token.clone();
                    let result = cx
                        .background_executor()
                        .spawn(async move { prepare(repo, target, file, &worker) })
                        .await;
                    if token.is_cancelled() {
                        return;
                    }
                    let _ = this.update(cx, |s, cx| {
                        if !s.can_open()
                            || s.overview
                            || s.actions.readonly
                            || s.comparisons.len() >= 6
                            || s.tabs
                                .get(s.active)
                                .is_none_or(|t| t.key(Scope::File) != key)
                            || s.settings.choices.programs.compare.as_ref() != Some(&exe)
                        {
                            return;
                        }
                        match result.and_then(|temp| temp.open(&exe)) {
                            Ok(job) => {
                                s.comparisons.push(job);
                                trace(s.startup, "external-diff-started");
                                s.notice = "外部对照使用的是两个临时副本".into()
                            }
                            Err(e) => s.notice = e,
                        }
                        cx.notify()
                    });
                })
                .detach();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use revgrove_git::PreviewSource;

    #[test]
    fn catalog_error_traces_keep_the_stage_and_code_without_private_details() {
        let err = ToolFailure::io(
            "terminal-spawn",
            "username/private-path",
            io::Error::from_raw_os_error(5),
        );
        let event = err.diagnostic();
        assert!(event.starts_with("tool-failure stage=terminal-spawn kind="));
        assert!(event.ends_with(" os=5"));
        assert!(!event.contains("username") && !event.contains("private-path"));
        let err = ToolFailure::at("terminal-preset", "user-specific detail");
        assert_eq!(
            err.diagnostic(),
            "tool-failure stage=terminal-preset kind=none os=none"
        );
    }

    #[cfg(windows)]
    #[test]
    fn catalog_verbatim_program_files_and_working_directory_are_separate() {
        for root in [r"D:\私有 目录", r"\\?\D:\私有 目录"] {
            let dir = Path::new(root).join("用户主目录");
            let exe = modern_executable(&Path::new(root).join("ProgramFiles"));
            assert!(!exe.to_string_lossy().contains('/'));
            let cmd = Terminal::Modern.launch(&exe, &dir).unwrap();
            assert_eq!(cmd.get_program(), exe.as_os_str());
            assert_eq!(cmd.get_current_dir(), Some(dir.as_path()));
            assert_eq!(
                cmd.get_args().collect::<Vec<_>>(),
                ["-NoLogo", "-NoProfile", "-NoExit"].map(OsStr::new)
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn catalog_recorder_rejects_wrong_presets_outside_files_and_late_substitutes() {
        use crate::open_location::companion_tests::Sample;
        use std::fmt::Write as _;
        let temp = Sample::new();
        let root = temp.0.join("checkout-smoke").join("a".repeat(32));
        let app = root.join("revgrove.exe");
        let exe = modern_executable(&root.join("private-programs"));
        let outside = modern_executable(&temp.0);
        let mut hash = String::new();
        // Not an executable. Test only the pre-spawn verifier.
        let sample = b"isolated verifier test";
        for byte in crate::windows_digest::sha256(sample).unwrap() {
            write!(&mut hash, "{byte:02X}").unwrap();
        }
        let digest = OsStr::new(&hash);
        for path in [&exe, &outside] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, sample).unwrap();
        }
        let check = |kind, path: &Path| verify_recorder(kind, path, &app, digest);
        assert_eq!(
            check(Terminal::Modern, &outside).unwrap_err().stage,
            "recorder-path"
        );
        assert_eq!(
            check(Terminal::PowerShell, &exe).unwrap_err().stage,
            "recorder-preset"
        );
        assert_eq!(
            verify_recorder(Terminal::Modern, &exe, &app, OsStr::new("bad"))
                .unwrap_err()
                .stage,
            "recorder-hash"
        );
        let pins = check(Terminal::Modern, &exe).unwrap();
        assert!(fs::write(&exe, b"changed").is_err());
        drop(pins);
        fs::write(&exe, b"changed").unwrap();
        assert_eq!(
            check(Terminal::Modern, &exe).unwrap_err().stage,
            "recorder-hash"
        );
        fs::remove_file(&exe).unwrap();
        assert_eq!(
            check(Terminal::Modern, &exe).unwrap_err().stage,
            "recorder-file"
        );
    }
    fn preview(bytes: &[u8]) -> PreviewFile {
        PreviewFile {
            source: PreviewSource::Index,
            path: "file.rs".into(),
            oid: None,
            mode: None,
            size: bytes.len() as u64,
            content: PreviewContent::Bytes(bytes.to_vec()),
        }
    }
    #[test]
    fn command_arguments_keep_unicode_paths_separate_and_never_use_a_shell() {
        let dir = std::env::temp_dir().join("目录 &(example) [2]");
        let exe = dir.join("Code.exe");
        let args = compare_command(&exe, &dir.join("old.rs"), &dir.join("new.rs")).unwrap();
        assert_eq!(args.get_program(), exe.as_os_str());
        let args = args.get_args().collect::<Vec<_>>();
        assert_eq!(args.len(), 5);
        assert_eq!(args[3], dir.join("old.rs"));
        assert_eq!(args[4], dir.join("new.rs"));
        assert!(compare_command(&dir.join("cmd.exe"), &dir, &dir).is_err());
        for kind in [
            Terminal::PowerShell,
            Terminal::Modern,
            Terminal::GitBash,
            Terminal::Command,
        ] {
            let prepared = kind.launch(&exe, &dir).unwrap();
            assert_eq!(prepared.get_current_dir(), Some(dir.as_path()));
            assert!(prepared.get_args().all(|arg| arg != dir.as_os_str()));
        }
        assert!(Terminal::Windows.launch(&exe, &dir.join("a;b")).is_err());
    }
    #[test]
    fn compare_uses_exact_bytes_and_leaves_replaced_files_untouched() {
        let cmp = Scratch::snapshots(
            PreviewPair {
                old: Some(preview(b"old\r\n")),
                new: Some(preview("中文".as_bytes())),
            },
            Path::new("file.rs"),
        )
        .unwrap();
        let dir = cmp.path.clone();
        let a = dir.join("before.rs");
        let b = dir.join("after.rs");
        assert_eq!(fs::read(&a).unwrap(), b"old\r\n");
        assert_eq!(fs::read(&b).unwrap(), "中文".as_bytes());
        let keep = dir.join("kept");
        fs::rename(&a, &keep).unwrap();
        fs::write(&a, b"replacement").unwrap();
        drop(cmp);
        assert!(!b.exists());
        assert_eq!(fs::read(&a).unwrap(), b"replacement");
        fs::remove_file(a).unwrap();
        fs::remove_file(keep).unwrap();
        fs::remove_dir(dir).unwrap();
        let mut partial = preview(b"big");
        partial.content = PreviewContent::Prefix(vec![0]);
        assert!(
            Scratch::snapshots(
                PreviewPair {
                    old: None,
                    new: Some(partial)
                },
                Path::new("test")
            )
            .is_err()
        );
    }
}
