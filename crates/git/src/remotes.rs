//! Local remote configuration edits and validated transfer targets.
//! Editing and previewing configuration never contacts the remote.

mod hosted;
#[path = "transfer.rs"]
mod transfer;
pub use hosted::HostedLinks;
pub use transfer::{SyncProgress, SyncStage, TransferEndpoint};

use crate::{
    CancelToken, Repository, Result,
    connect::{Address, invalid, quiet, sanitized},
    process,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    path::PathBuf,
    sync::Mutex,
};

#[derive(Clone, Eq, PartialEq)]
pub struct RemoteInfo {
    pub name: String,
    /// Display strings. User information, fragments and queries are removed.
    pub fetch_urls: Vec<String>,
    pub push_urls: Vec<String>,
}
impl fmt::Debug for RemoteInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteInfo")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Eq, PartialEq)]
pub enum RemoteEdit {
    Add {
        name: String,
        url: String,
    },
    SetUrl {
        name: String,
        url: String,
        push: bool,
    },
    Rename {
        name: String,
        new_name: String,
    },
    Remove {
        name: String,
    },
}
impl RemoteEdit {
    fn name(&self) -> &str {
        match self {
            Self::Add { name, .. }
            | Self::SetUrl { name, .. }
            | Self::Rename { name, .. }
            | Self::Remove { name } => name,
        }
    }
}
impl fmt::Debug for RemoteEdit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Add { .. } => "Add",
            Self::SetUrl { .. } => "SetUrl",
            Self::Rename { .. } => "Rename",
            Self::Remove { .. } => "Remove",
        })
    }
}

#[derive(Clone, Eq, PartialEq)]
pub struct RemotePlan {
    repository: PathBuf,
    edit: RemoteEdit,
    summary: String,
    config: Vec<u8>,
    refs: Vec<u8>,
    names: Vec<String>,
    branches: Vec<String>,
    default_push: bool,
}
impl RemotePlan {
    pub fn summary(&self) -> &str {
        &self.summary
    }
    pub fn tracking_refs(&self) -> &[String] {
        &self.names
    }
    pub fn tracking_branches(&self) -> &[String] {
        &self.branches
    }
    pub fn affects_push_default(&self) -> bool {
        self.default_push
    }
}
impl fmt::Debug for RemotePlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemotePlan")
            .field("edit", &self.edit)
            .field("tracking_refs", &self.names.len())
            .field("tracking_branches", &self.branches.len())
            .finish_non_exhaustive()
    }
}

#[derive(Default, Eq, PartialEq)]
struct Remote {
    url: Vec<String>,
    pushurl: Vec<String>,
    fetch: Vec<String>,
    special: bool,
}
#[derive(Default)]
struct Config {
    remotes: BTreeMap<String, Remote>,
    branches: Vec<(String, String)>,
    push_default: Option<String>,
    raw: Vec<u8>,
}

pub(crate) fn display(value: &str) -> String {
    if value.chars().any(char::is_control) {
        return "地址含特殊字符".into();
    }
    if let Some((scheme, rest)) = value.split_once("://") {
        if !matches!(scheme, "ssh" | "http" | "https" | "git" | "file") {
            return "自定义传输（地址已隐藏）".into();
        }
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let host = authority.rsplit('@').next().unwrap_or_default();
        if !(host.is_empty() && scheme == "file") && !crate::connect::valid_host(host) {
            return "地址格式异常，已隐藏".into();
        }
        let path = path.split(['?', '#']).next().unwrap_or_default();
        return format!("{scheme}://{host}/{path}");
    }
    let public = value.split(['?', '#']).next().unwrap_or_default();
    if public.contains("::") {
        return "自定义传输（地址已隐藏）".into();
    }
    public.rsplit('@').next().unwrap_or_default().to_owned()
}

impl Config {
    fn read(repo: &Repository, local: bool, cancel: &CancelToken) -> Result<Self> {
        let mut cmd = repo.command("config");
        quiet(&mut cmd);
        if local {
            cmd.args(["--local", "--no-includes"]);
        }
        cmd.args(["--null","--get-regexp",r"^(remote\..*|branch\..*\.(remote|pushremote|merge)|url\..*\.(insteadof|pushinsteadof)|extensions\.partialclone)$"]);
        let raw = process::capture(&mut cmd, cancel, &[0, 1]).map_err(sanitized)?;
        let mut data = Self::default();
        let input = std::str::from_utf8(&raw).map_err(|_| invalid("远程配置不是有效的 UTF-8"))?;
        for record in input.split('\0').filter(|row| !row.is_empty()) {
            let (key, value) = record.split_once('\n').unwrap_or((record, ""));
            if key == "remote.pushdefault" {
                data.push_default = Some(value.into());
            } else if key == "extensions.partialclone" {
                data.remotes.entry(value.into()).or_default().special = true;
            } else if let Some(suffix) = key.strip_prefix("remote.")
                && let Some((name, field)) = suffix.rsplit_once('.')
            {
                let remote = data.remotes.entry(name.to_owned()).or_default();
                match field {
                    "url" => remote.url.push(value.to_owned()),
                    "pushurl" => remote.pushurl.push(value.to_owned()),
                    "fetch" => remote.fetch.push(value.to_owned()),
                    "promisor" | "mirror"
                        if matches!(
                            value.to_ascii_lowercase().as_str(),
                            "false" | "no" | "off" | "0"
                        ) => {}
                    "vcs" | "promisor" | "partialclonefilter" | "mirror" | "uploadpack"
                    | "receivepack" => remote.special = true,
                    _ => {}
                }
            } else if let Some(suffix) = key.strip_prefix("branch.")
                && let Some((name, "remote" | "pushremote")) = suffix.rsplit_once('.')
            {
                data.branches.push((name.to_owned(), value.to_owned()));
            }
        }
        data.raw = raw;
        Ok(data)
    }

    fn safe_mapping(&self, name: &str) -> Result<()> {
        let target = format!("refs/remotes/{name}/");
        let standard = format!("refs/heads/*:{target}*");
        for (key, remote) in &self.remotes {
            if key == name {
                if remote.fetch.is_empty() {
                    continue;
                }
                if remote.fetch.len() != 1
                    || remote.fetch[0]
                        .strip_prefix('+')
                        .unwrap_or(&remote.fetch[0])
                        != standard
                {
                    return Err(invalid("远程使用自定义抓取映射，无法准确预览影响范围"));
                }
            } else {
                for mapping in &remote.fetch {
                    let Some((_, destination)) = mapping.split_once(':') else {
                        continue;
                    };
                    if destination.starts_with(&target)
                        || destination
                            .split_once('*')
                            .is_some_and(|(prefix, _)| target.starts_with(prefix))
                    {
                        return Err(invalid("远程跟踪引用与其他远程共享，拒绝批量修改"));
                    }
                }
            }
        }
        Ok(())
    }
}

fn validate_name(repo: &Repository, name: &str, cancel: &CancelToken) -> Result<()> {
    if name.is_empty()
        || name.starts_with('-')
        || name == "."
        || name.chars().any(char::is_control)
        || name.contains(['\\', ':'])
    {
        return Err(invalid("请输入有效的远程名称"));
    }
    let mut cmd = repo.command("check-ref-format");
    quiet(&mut cmd);
    cmd.arg(format!("refs/remotes/{name}/HEAD"));
    process::capture(&mut cmd, cancel, &[0]).map_err(|e| {
        if cancel.is_cancelled() {
            sanitized(e)
        } else {
            invalid("无效的远程名称")
        }
    })?;
    Ok(())
}

impl Repository {
    pub fn remotes(&self, cancel: &CancelToken) -> Result<Vec<RemoteInfo>> {
        let data = Config::read(self, false, cancel)?;
        let mut list = Vec::new();
        for (name, remote) in data.remotes {
            if name.chars().any(char::is_control) {
                return Err(invalid("远程名称含有无效字符"));
            }
            let fetch_urls = remote.url.iter().map(|s| display(s)).collect::<Vec<_>>();
            let push_urls = if remote.pushurl.is_empty() {
                fetch_urls.clone()
            } else {
                remote.pushurl.iter().map(|s| display(s)).collect()
            };
            list.push(RemoteInfo {
                name,
                fetch_urls,
                push_urls,
            });
        }
        Ok(list)
    }

    /// A rename or removal includes potentially affected tracking branches,
    /// the remote HEAD symref, and an exact private snapshot of ref targets.
    pub fn preview_remote(&self, mut edit: RemoteEdit, cancel: &CancelToken) -> Result<RemotePlan> {
        cancel.check()?;
        let name = edit.name().to_owned();
        validate_name(self, &name, cancel)?;
        let config = Config::read(self, false, cancel)?;
        let local = Config::read(self, true, cancel)?;
        let current = config.remotes.get(&name);
        if current != local.remotes.get(&name) {
            return Err(invalid("远程来自外部配置，无法只修改当前仓库"));
        }
        if current.is_some_and(|r| r.special) {
            return Err(invalid("特殊传输、镜像和部分克隆远程需要单独处理"));
        }
        if !matches!(edit, RemoteEdit::Add { .. }) && current.is_none() {
            return Err(invalid("远程已不存在，请刷新"));
        }
        let target = match &edit {
            RemoteEdit::Add { name, .. } => Some(name.clone()),
            RemoteEdit::Rename { new_name, .. } => Some(new_name.clone()),
            _ => None,
        };
        if let Some(dest) = &target {
            validate_name(self, dest, cancel)?;
            if config.remotes.keys().any(|n| {
                n.eq_ignore_ascii_case(dest)
                    || n.starts_with(&format!("{dest}/"))
                    || dest.starts_with(&format!("{n}/"))
            }) {
                return Err(invalid("远程名已存在或与其他远程路径冲突"));
            }
            config.safe_mapping(dest)?;
        }
        if let RemoteEdit::SetUrl { push, .. } = &edit
            && let Some(r) = current
            && (if *push { r.pushurl.len() } else { r.url.len() }) > 1
        {
            return Err(invalid("远程配置了多个地址，请逐项管理，拒绝隐式替换"));
        }
        if let RemoteEdit::Add { url, .. } | RemoteEdit::SetUrl { url, .. } = &mut edit {
            let address = Address::parse(url, &self.root)?;
            address.check_rewrites(&mut self.command("config"), cancel)?;
            *url = address.value;
        }
        let summary = match &edit {
            RemoteEdit::Add { name, url } => format!("添加远程 {name} → {}", display(url)),
            RemoteEdit::SetUrl { name, url, push } => format!(
                "更改 {name} 的{}地址 → {}",
                if *push { "推送" } else { "抓取" },
                display(url)
            ),
            RemoteEdit::Rename { name, new_name } => {
                format!("重命名本地远程配置 {name} → {new_name}")
            }
            RemoteEdit::Remove { name } => {
                format!("移除 {name} 的本地配置和跟踪引用，保留服务器仓库及本地分支")
            }
        };
        let destructive = matches!(edit, RemoteEdit::Rename { .. } | RemoteEdit::Remove { .. });
        let mut names = Vec::new();
        let mut branches = BTreeSet::new();
        let mut default_push = false;
        let mut refs = Vec::new();
        if destructive || target.is_some() {
            if destructive {
                config.safe_mapping(&name)?;
                branches.extend(
                    config
                        .branches
                        .iter()
                        .filter(|(_, r)| r == &name)
                        .map(|(b, _)| b.clone()),
                );
                default_push = config.push_default.as_ref() == Some(&name);
            }
            let mut cmd = self.command("for-each-ref");
            quiet(&mut cmd);
            cmd.args([
                "--sort=refname",
                "--format=%(refname)%00%(objectname)%00%(symref)",
            ]);
            if destructive {
                cmd.arg(format!("refs/remotes/{name}"));
            }
            if let Some(dest) = &target {
                cmd.arg(format!("refs/remotes/{dest}"));
            }
            refs = process::capture(&mut cmd, cancel, &[0]).map_err(sanitized)?;
            let raw = std::str::from_utf8(&refs).map_err(|_| invalid("无法识别远程跟踪引用"))?;
            let prefix = format!("refs/remotes/{name}/");
            for row in raw.lines() {
                let mut parts = row.split('\0');
                let key = parts.next().unwrap_or_default();
                let symref = parts.nth(1).unwrap_or_default();
                if !destructive || !key.starts_with(&prefix) {
                    return Err(invalid("目标远程名已有跟踪引用"));
                }
                if !symref.is_empty() && !symref.starts_with(&prefix) {
                    return Err(invalid("符号引用指向远程以外的命名空间"));
                }
                names.push(key.to_owned());
            }
            if !names.is_empty() && current.is_some_and(|r| r.fetch.is_empty()) {
                return Err(invalid("远程缺少抓取映射，无法确认跟踪引用的影响范围"));
            }
        }
        Ok(RemotePlan {
            repository: self.common_dir.clone(),
            edit,
            summary,
            config: config.raw,
            refs,
            names,
            branches: branches.into_iter().collect(),
            default_push,
        })
    }

    /// Call only after showing the plan and receiving explicit confirmation.
    /// Serialize local config edits and never stop Git mid-ref transaction.
    pub fn apply_remote(&self, plan: &RemotePlan, cancel: &CancelToken) -> Result<String> {
        static LOCK: Mutex<()> = Mutex::new(());
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let current = self.git().open(&self.root, cancel).map_err(sanitized)?;
        if &current != self
            || plan.repository != current.common_dir
            || self.preview_remote(plan.edit.clone(), cancel)? != *plan
        {
            return Err(invalid("仓库、远程配置或跟踪引用已变化，请重新预览"));
        }
        let mut cmd = self.command("remote");
        quiet(&mut cmd);
        match &plan.edit {
            RemoteEdit::Add { name, url } => {
                cmd.args(["add", "--", name, url]);
            }
            RemoteEdit::SetUrl { name, url, push } => {
                cmd.arg("set-url");
                if *push {
                    cmd.arg("--push");
                }
                cmd.args(["--", name, url]);
            }
            RemoteEdit::Rename { name, new_name } => {
                cmd.args(["rename", "--", name, new_name]);
            }
            RemoteEdit::Remove { name } => {
                cmd.args(["remove", "--", name]);
            }
        };
        cancel.check()?;
        process::capture(&mut cmd, &CancelToken::new(), &[0]).map_err(sanitized)?;
        Ok("已更新本地远程配置".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn public_labels_and_debug_do_not_expose_userinfo() {
        let url = "https://alice:SECRET@host/org/project.git?token=HIDDEN#part";
        assert_eq!(display(url), "https://host/org/project.git");
        assert!(
            !format!(
                "{:?}",
                RemoteEdit::Add {
                    name: "origin".into(),
                    url: url.into()
                }
            )
            .contains("SECRET")
        );
        assert_eq!(display("git@host:org/repo"), "host:org/repo");
        assert!(!display("ext::command SECRET").contains("SECRET"));
    }
}
