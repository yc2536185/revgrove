//! Repository creation. The caller supplies an explicit, empty destination.
//! No cleanup code runs on failure: a user or another Git process can create
//! files in that directory while a long-running clone is in progress.
use crate::{CancelToken, Error, ErrorKind, FileIdentity, Git, Repository, Result, process};
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Component, Path, PathBuf},
    process::Command,
    sync::Mutex,
};

/// Keep the branch scope independent of the history limit. Empty options
/// preserve Git's default branch, remote heads, complete history and tags.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CloneOptions {
    pub bare: bool,
    pub branch: Option<String>,
    pub single_branch: bool,
    pub depth: Option<u32>,
    pub no_tags: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CloneStage {
    Preparing,
    Connecting,
    Enumerating,
    Counting,
    Compressing,
    Receiving,
    Resolving,
    Checkout,
    Opening,
    Complete,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CloneProgress {
    pub stage: CloneStage,
    pub percent: Option<u8>,
}

impl CloneProgress {
    pub(crate) fn new(stage: CloneStage) -> Self {
        Self {
            stage,
            percent: None,
        }
    }
}

pub(crate) fn invalid(msg: &'static str) -> Error {
    Error::new(ErrorKind::InvalidInput, msg)
}

pub(crate) fn sanitized(mut err: Error) -> Error {
    err.message = match err.kind {
        ErrorKind::Cancelled => "已取消操作",
        ErrorKind::GitNotFound => "未能启动 Git",
        ErrorKind::OutputLimit => "Git 配置输出超过读取上限",
        ErrorKind::NotRepository => "未找到预期的 Git 仓库",
        ErrorKind::UnsafeRepository => "仓库所有者校验失败",
        _ => "Git 操作失败，请检查仓库状态、权限和配置",
    }
    .into();
    err
}

/// A destination may be a missing final component of an existing path or
/// an already existing empty directory. Never follow junctions or symlinks.
fn inspect_destination(path: &Path) -> Result<bool> {
    if !path.is_absolute()
        || path.file_name().is_none()
        || path.components().any(|p| {
            matches!(p, Component::ParentDir | Component::CurDir)
                || p.as_os_str().eq_ignore_ascii_case(".git")
        })
    {
        return Err(invalid(
            "请选择明确的绝对路径，不能包含上级路径或 Git 管理目录",
        ));
    }
    let mut exists = false;
    for parent in path.ancestors() {
        let info = match fs::symlink_metadata(parent) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound && parent == path => continue,
            Err(_) => return Err(invalid("上级目录不存在或无法访问")),
        };
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if info.file_attributes() & 0x400 != 0 {
                return Err(invalid("目标路径不能经过联接点或重解析点"));
            }
        }
        if !info.is_dir() || info.is_symlink() {
            return Err(invalid("目标及上级路径必须是普通目录"));
        }
        if parent == path {
            exists = true;
            if fs::read_dir(parent)?.next().is_some() {
                return Err(invalid("目标目录已有内容，请选择空目录"));
            }
        }
        match fs::symlink_metadata(parent.join(".git")) {
            Ok(_) => return Err(invalid("不能在已有 Git 仓库中创建新仓库")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err(invalid("无法检查上级 Git 仓库")),
        }
        if parent.join("HEAD").try_exists()?
            && parent.join("objects").is_dir()
            && (parent.join("refs").is_dir() || parent.join("packed-refs").is_file())
        {
            return Err(invalid("不能在裸仓库内创建新仓库"));
        }
    }
    Ok(exists)
}

static ACTIVE: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
struct Destination(PathBuf);
impl Destination {
    fn claim(path: &Path, cancel: &CancelToken) -> Result<Self> {
        cancel.check()?;
        let exists = inspect_destination(path)?;
        // Canonicalize only after link and ownership checks, before creating
        // anything. Keep the original path for Git for Windows.
        let mut key = path
            .parent()
            .ok_or_else(|| invalid("不能使用卷根目录"))?
            .canonicalize()?
            .join(path.file_name().unwrap());
        if cfg!(windows) {
            key = PathBuf::from(key.to_string_lossy().to_lowercase());
        }
        if !ACTIVE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone())
        {
            return Err(invalid("此目录正在创建仓库"));
        }
        let guard = Self(key);
        cancel.check()?;
        if !exists {
            fs::create_dir(path)?;
        }
        if !inspect_destination(path)? {
            return Err(invalid("目标目录已变化"));
        }
        Ok(guard)
    }
}
impl Drop for Destination {
    fn drop(&mut self) {
        ACTIVE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

/// Remove debugging channels that might copy transport messages or command
/// arguments into user-provided log files. Keep credential helpers enabled.
pub(crate) fn quiet(cmd: &mut Command) {
    for (name, _) in std::env::vars_os() {
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_TRACE")
        {
            cmd.env_remove(name);
        }
    }
    cmd.env_remove("GIT_CURL_VERBOSE")
        .env("GIT_TRACE_REDACT", "1");
}

pub(crate) struct Address {
    pub value: String,
    pub(crate) transport: &'static str,
}

pub(crate) fn valid_host(host: &str) -> bool {
    if host.is_empty() || host.starts_with('-') || host.contains(['\\', '/', '@', '?', '#']) {
        return false;
    }
    if let Some(ipv6) = host.strip_prefix('[') {
        let Some((addr, tail)) = ipv6.split_once(']') else {
            return false;
        };
        addr.parse::<std::net::Ipv6Addr>().is_ok()
            && (tail.is_empty()
                || tail
                    .strip_prefix(':')
                    .is_some_and(|port| port.parse::<u16>().is_ok()))
    } else {
        let (name, port) = host
            .split_once(':')
            .map_or((host, None), |(n, p)| (n, Some(p)));
        !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-'))
            && port.is_none_or(|value| value.parse::<u16>().is_ok())
    }
}

fn authority(text: &str, ssh: bool) -> Result<()> {
    let host = if let Some((user, host)) = text.split_once('@') {
        if !ssh
            || user.is_empty()
            || user.starts_with('-')
            || !user
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        {
            return Err(invalid(
                "请通过 Git 凭据助手认证，不要在地址内填写口令或令牌",
            ));
        }
        host
    } else {
        text
    };
    if !valid_host(host) {
        return Err(invalid("远程主机或端口无效"));
    }
    Ok(())
}

impl Address {
    pub(crate) fn parse(source: &str, base: &Path) -> Result<Self> {
        let unsupported = || invalid("请输入 HTTPS、HTTP、SSH、Git 地址或明确的本地路径");
        if source.is_empty()
            || source.starts_with('-')
            || source.trim() != source
            || source.chars().any(char::is_control)
        {
            return Err(unsupported());
        }
        let path = Path::new(source);
        if path.is_absolute() || !source.contains(':') {
            let absolute = if path.is_absolute() {
                path.to_owned()
            } else {
                base.join(path)
            };
            if !absolute.is_absolute() {
                return Err(unsupported());
            }
            let value = absolute.to_str().ok_or_else(unsupported)?.to_owned();
            return Ok(Self {
                value,
                transport: "file",
            });
        }
        if source.contains(['?', '#']) {
            return Err(invalid("请移除地址中的查询参数、锚点和凭据"));
        }
        let transport = if let Some((scheme, rest)) = source.split_once("://") {
            let (domain, repo) = rest.split_once('/').ok_or_else(unsupported)?;
            if repo.is_empty() {
                return Err(unsupported());
            }
            match scheme {
                "file" if domain.is_empty() || domain.eq_ignore_ascii_case("localhost") => "file",
                "https" | "http" | "ssh" | "git" => {
                    authority(domain, scheme == "ssh")?;
                    match scheme {
                        "https" => "https",
                        "http" => "http",
                        "ssh" => "ssh",
                        _ => "git",
                    }
                }
                _ => return Err(unsupported()),
            }
        } else {
            // Git's scp-like syntax. In particular helper::address is never
            // an SSH endpoint and cannot be enabled via protocol.*.allow.
            let (host, repo) = source.split_once(':').ok_or_else(unsupported)?;
            if repo.is_empty() || repo.starts_with([':', '-']) || host.len() == 1 {
                return Err(unsupported());
            }
            authority(host, true)?;
            "ssh"
        };
        Ok(Self {
            value: source.to_owned(),
            transport,
        })
    }

    pub(crate) fn check_rewrites(&self, cmd: &mut Command, cancel: &CancelToken) -> Result<()> {
        quiet(cmd);
        cmd.args([
            "--null",
            "--get-regexp",
            r"^url\..*\.(insteadof|pushinsteadof)$",
        ]);
        let data = process::capture(cmd, cancel, &[0, 1]).map_err(sanitized)?;
        for record in data.split(|&b| b == 0).filter(|r| !r.is_empty()) {
            let prefix = record
                .splitn(2, |&b| b == b'\n')
                .nth(1)
                .ok_or_else(|| invalid("URL 重写配置无效"))?;
            if self.value.as_bytes().starts_with(prefix) {
                return Err(invalid("Git 配置会改写此地址，请先核对真实目标"));
            }
        }
        Ok(())
    }
}

impl Git {
    fn connect_command(&self, dir: &Path) -> Command {
        let mut cmd = process::command(self.executable());
        quiet(&mut cmd);
        cmd.current_dir(dir);
        cmd
    }

    fn valid_branch(&self, parent: &Path, branch: &str, cancel: &CancelToken) -> Result<bool> {
        if branch.is_empty()
            || branch.starts_with('-')
            || branch.contains("@{")
            || branch.chars().any(char::is_control)
            || matches!(branch, "HEAD" | "@")
        {
            return Ok(false);
        }
        let mut check = self.connect_command(parent);
        check.args(["check-ref-format", "--branch", branch]);
        let data = process::capture(&mut check, cancel, &[0, 1, 128]).map_err(sanitized)?;
        Ok(data.strip_suffix(b"\n") == Some(branch.as_bytes()))
    }

    pub fn init_repository(
        &self,
        path: &Path,
        branch: &str,
        bare: bool,
        cancel: &CancelToken,
    ) -> Result<Repository> {
        cancel.check()?;
        inspect_destination(path)?;
        let parent = path.parent().ok_or_else(|| invalid("请选择具体目录"))?;
        if !self.valid_branch(parent, branch, cancel)? {
            return Err(invalid("无效的初始分支名"));
        }
        let _claimed = Destination::claim(path, cancel)?;
        let mut cmd = self.connect_command(path);
        cmd.args(["init", "--quiet", "--template=", "--initial-branch", branch]);
        if bare {
            cmd.arg("--bare");
        }
        cmd.args(["--", "."]);
        // Once a short init has started let Git finish its own ref transaction.
        cancel.check()?;
        process::capture(&mut cmd, &CancelToken::new(), &[0])
            .map_err(|e| creation_failure(sanitized(e)))?;
        self.open(path, &CancelToken::new())
            .map_err(|e| creation_failure(sanitized(e)))
    }

    /// Progress events contain stage labels and numeric percentages only.
    /// Cancellation uses the existing child registry and Windows job owner.
    pub fn clone_repository(
        &self,
        source: &str,
        path: &Path,
        bare: bool,
        cancel: &CancelToken,
        progress: impl FnMut(CloneProgress),
    ) -> Result<Repository> {
        self.clone_repository_with_options(
            source,
            path,
            &CloneOptions {
                bare,
                ..Default::default()
            },
            cancel,
            progress,
        )
    }

    pub fn clone_repository_with_options(
        &self,
        source: &str,
        path: &Path,
        options: &CloneOptions,
        cancel: &CancelToken,
        mut progress: impl FnMut(CloneProgress),
    ) -> Result<Repository> {
        cancel.check()?;
        progress(CloneProgress::new(CloneStage::Preparing));
        let endpoint = Address::parse(source, &std::env::current_dir()?)?;
        inspect_destination(path)?;
        let parent = path.parent().ok_or_else(|| invalid("请选择具体目录"))?;
        if let Some(branch) = &options.branch
            && (branch.starts_with("refs/") || !self.valid_branch(parent, branch, cancel)?)
        {
            return Err(invalid("请输入有效的远端分支名，例如 main 或 release/1.0"));
        }
        if options.depth.is_some_and(|n| n == 0 || n > i32::MAX as u32) {
            return Err(invalid("浅克隆深度必须是 1 到 2147483647 之间的整数"));
        }
        let mut config = self.connect_command(parent);
        endpoint.check_rewrites(config.arg("config"), cancel)?;
        let mut cmd = self.connect_command(parent);
        // Narrow an inherited list only. Injecting a list unconditionally
        // would override Git's own protocol.<scheme>.allow policy.
        if let Some(allowed) = std::env::var_os("GIT_ALLOW_PROTOCOL") {
            if !allowed
                .to_string_lossy()
                .split(':')
                .any(|p| p == endpoint.transport)
            {
                return Err(invalid("当前进程的 Git 协议限制不允许此地址"));
            }
            cmd.env("GIT_ALLOW_PROTOCOL", endpoint.transport);
        }
        let _claimed = Destination::claim(path, cancel)?;
        let changed = || creation_failure(invalid("克隆目标目录已变化，请检查实际仓库"));
        let identity = FileIdentity::read(path).map_err(|_| changed())?;
        cmd.env("GIT_LFS_SKIP_SMUDGE", "1")
            .env_remove("GIT_SSH_COMMAND")
            .env_remove("GIT_SSH");
        if let Some(prompt) = std::env::var_os("GIT_TERMINAL_PROMPT") {
            cmd.env("GIT_TERMINAL_PROMPT", prompt);
        } else {
            cmd.env_remove("GIT_TERMINAL_PROMPT");
        }
        if endpoint.transport == "ssh" {
            cmd.args(["-c", "core.sshCommand=ssh", "-c", "ssh.variant=ssh"]);
        }
        cmd.args([
            "clone",
            "--template=",
            "--no-local",
            "--no-recurse-submodules",
            "--progress",
        ]);
        if options.bare {
            cmd.arg("--bare");
        }
        if let Some(branch) = &options.branch {
            cmd.arg(format!("--branch={branch}"));
        }
        if let Some(depth) = options.depth {
            cmd.arg(format!("--depth={depth}"));
        }
        if options.single_branch {
            cmd.arg("--single-branch");
        } else if options.depth.is_some() {
            // Git otherwise infers --single-branch from --depth.
            cmd.arg("--no-single-branch");
        }
        if options.no_tags {
            cmd.arg("--no-tags");
        }
        cmd.arg("--").arg(&endpoint.value).arg(path);
        process::clone_progress::run(&mut cmd, cancel, &mut progress).map_err(creation_failure)?;
        progress(CloneProgress::new(CloneStage::Opening));
        if FileIdentity::read(path).ok() != Some(identity) {
            return Err(changed());
        }
        let admin = if options.bare {
            path.to_owned()
        } else {
            path.join(".git")
        };
        let admin_id = FileIdentity::read(&admin).map_err(|_| changed())?;
        let repo = self
            .open(path, cancel)
            .map_err(|e| creation_failure(sanitized(e)))?;
        if repo.bare != options.bare
            || FileIdentity::read(&repo.root).ok() != Some(identity)
            || FileIdentity::read(&repo.git_dir).ok() != Some(admin_id)
            || FileIdentity::read(&repo.common_dir).ok() != Some(admin_id)
        {
            return Err(changed());
        }
        // Git accepts tags for --branch and can return a detached HEAD.
        // Do not treat that as submission of the requested branch.
        if let Some(branch) = &options.branch
            && (repo.head.is_none() || repo.branch.as_ref() != Some(branch))
        {
            return Err(creation_failure(invalid(
                "未检出指定的远端分支，请确认该名称对应分支而非标签",
            )));
        }
        progress(CloneProgress {
            stage: CloneStage::Complete,
            percent: Some(100),
        });
        Ok(repo)
    }
}

fn creation_failure(mut err: Error) -> Error {
    if err.kind == ErrorKind::Cancelled {
        err.message = "已取消操作".into();
    }
    err.message
        .push_str("。未自动清理目标目录，请检查并保留所需文件。");
    err
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_options_embedded_credentials_and_executable_transports() {
        let base = std::env::current_dir().unwrap();
        for input in [
            "-u",
            "ext::foo",
            "custom::path",
            "fd://host/repo",
            "https://a:SECRET@host/repo",
            "https://token@host/repo",
            "https://host/project?token=SECRET",
            "ssh://-bad/repo",
            "ssh://host:99999/path",
            "git@host:-option",
            "one\nline",
        ] {
            let Err(error) = Address::parse(input, &base) else {
                panic!("unsafe address accepted")
            };
            assert!(!error.to_string().contains("SECRET"));
        }
        for input in [
            "https://host/group/repo.git",
            "ssh://git@host:22/path",
            "git@host:owner/name",
            "git://host/project",
            "ssh://[::1]/project",
            "本地 仓库",
        ] {
            assert!(Address::parse(input, &base).is_ok(), "{input}");
        }
    }
}
