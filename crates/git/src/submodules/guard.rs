//! Evidence shared by checkout, registration and declaration edits.
use super::{Address, FileIdentity, Repository, Result, invalid, offline, process, sanitized};
use crate::{CancelToken, TransferEndpoint};
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
    process::Command,
    time::SystemTime,
};

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Snapshot {
    ids: Vec<FileIdentity>,
    index: Option<File>,
    config: File,
    local: Option<File>,
    manifest: Option<File>,
    manifest_bytes: Option<Vec<u8>>,
}

#[derive(Clone, PartialEq, Eq)]
struct File {
    id: FileIdentity,
    size: u64,
    modified: SystemTime,
}
fn file(path: &Path) -> Result<Option<File>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(value) => value,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let id = FileIdentity::single_file(path)
        .map_err(|_| invalid("子模块相关文件已被替换、硬链接或不可读"))?;
    Ok(Some(File {
        id,
        size: metadata.len(),
        modified: metadata.modified()?,
    }))
}
impl Snapshot {
    pub fn read(repo: &Repository) -> Result<Self> {
        let path = repo.root.join(".gitmodules");
        let manifest = file(&path)?;
        let manifest_bytes = if let Some(meta) = &manifest {
            if meta.size > 2 * 1024 * 1024 {
                return Err(invalid(".gitmodules 超过 2 MiB，无法核对声明"));
            }
            let data = fs::read(&path)?;
            if data.len() as u64 != meta.size || file(&path)? != manifest {
                return Err(invalid("读取期间 .gitmodules 已变化"));
            }
            Some(data)
        } else {
            None
        };
        Ok(Self {
            ids: [&repo.root, &repo.git_dir, &repo.common_dir]
                .into_iter()
                .map(|path| FileIdentity::read(path))
                .collect::<io::Result<_>>()?,
            index: file(&repo.git_dir.join("index"))?,
            config: file(&repo.common_dir.join("config"))?
                .ok_or_else(|| invalid("仓库共享配置不存在"))?,
            local: file(&repo.git_dir.join("config.worktree"))?,
            manifest,
            manifest_bytes,
        })
    }
    pub fn has_manifest(&self) -> bool {
        self.manifest.is_some()
    }
}

pub(super) fn address(repo: &Repository, value: &str, cancel: &CancelToken) -> Result<Address> {
    let address = Address::parse(value, &repo.root)?;
    if address.transport == "file"
        && (!Path::new(value).is_absolute()
            || value.starts_with("\\\\")
            || value.starts_with("//")
            || Path::new(value)
                .components()
                .any(|c| matches!(c, Component::ParentDir)))
    {
        return Err(invalid(
            "本地来源须为本机绝对路径，不接受相对地址、共享路径或路径跳转",
        ));
    }
    address.check_rewrites(&mut repo.command("config"), cancel)?;
    Ok(address)
}

pub(super) fn branch(
    repo: &Repository,
    name: &str,
    allow_same: bool,
    cancel: &CancelToken,
) -> Result<()> {
    if allow_same && name == "." {
        return Ok(());
    }
    if name.is_empty()
        || name.starts_with('-')
        || name.starts_with("refs/")
        || matches!(name, "@" | "HEAD")
        || name.chars().any(char::is_control)
    {
        return Err(invalid("请填写明确的子模块分支短名称"));
    }
    let mut cmd = offline(repo);
    let data = process::capture(
        cmd.args(["check-ref-format", "--branch", name]),
        cancel,
        &[0],
    )
    .map_err(|_| invalid("子模块分支名无效"))?;
    if data.trim_ascii_end() != name.as_bytes() {
        return Err(invalid("不能使用分支检出简写"));
    }
    Ok(())
}

fn validate_policy(protocol: &str, env: Option<&str>, configured: Option<&str>) -> Result<()> {
    if env.is_some_and(|names| !names.split(':').any(|name| name == protocol))
        || configured.is_some_and(|v| v != "always")
    {
        return Err(invalid("当前环境或 Git 配置禁止此子模块传输协议"));
    }
    // The default for file is user-only, which is not an authorization for
    // a nested transfer. A user's explicit allow-list may only be narrowed.
    if env.is_none() && configured != Some("always") && protocol == "file" {
        return Err(invalid("当前 Git 策略没有明确允许此子模块传输协议"));
    }
    Ok(())
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Protocol {
    name: &'static str,
    inherited: Option<String>,
    configured: Option<String>,
}
impl Protocol {
    pub fn check(repo: &Repository, name: &'static str, cancel: &CancelToken) -> Result<Self> {
        let mut configured = None;
        for key in [format!("protocol.{name}.allow"), "protocol.allow".into()] {
            let mut cmd = offline(repo);
            let raw = process::capture(cmd.args(["config", "--get", &key]), cancel, &[0, 1])
                .map_err(sanitized)?;
            if !raw.is_empty() {
                configured = Some(String::from_utf8_lossy(raw.trim_ascii_end()).to_lowercase());
                break;
            }
        }
        let inherited =
            std::env::var_os("GIT_ALLOW_PROTOCOL").map(|v| v.to_string_lossy().into_owned());
        validate_policy(name, inherited.as_deref(), configured.as_deref())?;
        Ok(Self {
            name,
            inherited,
            configured,
        })
    }
    pub fn command(&self, repo: &Repository, cancel: &CancelToken) -> Result<Command> {
        if Self::check(repo, self.name, cancel)? != *self {
            return Err(invalid("传输策略已变化，请重新预览"));
        }
        let mut cmd = TransferEndpoint::for_protocol(repo, self.name)?;
        if self.inherited.is_none() {
            cmd.env_remove("GIT_ALLOW_PROTOCOL");
        }
        cmd.env("GIT_PROTOCOL_FROM_USER", "0");
        Ok(cmd)
    }
}

/// Reject every redirect before using a source from a versioned manifest.
/// Capture each ancestor in order, including its filesystem identity.
pub(super) fn local_source(address: &Address) -> Result<Vec<(PathBuf, FileIdentity)>> {
    let mut result = Vec::new();
    if address.transport == "file" {
        let mut current = PathBuf::new();
        for component in Path::new(&address.value).components() {
            current.push(component);
            if !current.is_absolute() {
                continue;
            }
            let id = FileIdentity::read(&current)
                .map_err(|_| invalid("本地子模块来源不存在或包含目录联接"))?;
            if !current.is_dir() {
                return Err(invalid("本地子模块来源必须是仓库目录"));
            }
            result.push((current.clone(), id));
        }
    }
    Ok(result)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_transfers_cannot_expand_git_protocol_policy() {
        assert!(validate_policy("file", None, None).is_err());
        assert!(validate_policy("file", None, Some("user")).is_err());
        assert!(validate_policy("file", None, Some("always")).is_ok());
        assert!(validate_policy("file", Some("https:ssh"), Some("always")).is_err());
        assert!(validate_policy("file", Some("file"), Some("never")).is_err());
        assert!(validate_policy("file", Some("file"), Some("user")).is_err());
        assert!(validate_policy("file", Some("file"), None).is_ok());
        assert!(validate_policy("https", None, None).is_ok());
        assert!(validate_policy("https", None, Some("never")).is_err());
        assert!(validate_policy("https", Some("file"), None).is_err());
    }
}
