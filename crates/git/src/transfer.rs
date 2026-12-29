//! A sealed, revalidated transport descriptor. This is intentionally kept
//! separate from RemoteInfo, whose URLs are sanitized for display.
use super::{Address, Config, invalid, quiet, sanitized, validate_name};
use crate::{CancelToken, Repository, Result, process};
use std::{fmt, path::PathBuf, process::Command};

#[path = "transfer_target.rs"]
mod selected;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncStage {
    Checking,
    Connecting,
    Enumerating,
    Counting,
    Compressing,
    Sending,
    Receiving,
    Resolving,
    Updating,
    FastForwarding,
    Tracking,
    Complete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyncProgress {
    pub stage: SyncStage,
    pub percent: Option<u8>,
}

impl SyncProgress {
    pub fn new(stage: SyncStage) -> Self {
        Self {
            stage,
            percent: (stage == SyncStage::Complete).then_some(100),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct TransferEndpoint {
    owner: PathBuf,
    name: String,
    host: String,
    pushing: bool,
    protocol: &'static str,
    // Private raw configuration includes URLs. Never expose it as Debug,
    // a progress string, a command-line argument, or a UI message.
    config: Vec<u8>,
}

impl fmt::Debug for TransferEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TransferEndpoint")
            .field("name", &self.name)
            .field("host", &self.host)
            .finish_non_exhaustive()
    }
}

impl Repository {
    /// Local configuration reads only. Never probe the network in a preview.
    pub fn transfer_endpoint(
        &self,
        name: &str,
        pushing: bool,
        cancel: &CancelToken,
    ) -> Result<TransferEndpoint> {
        validate_name(self, name, cancel)?;
        let config = Config::read(self, false, cancel)?;
        config.safe_mapping(name)?;
        let remote = config
            .remotes
            .get(name)
            .ok_or_else(|| invalid("所选远程不存在，请刷新"))?;
        if remote.special {
            return Err(invalid("不支持镜像、部分克隆或使用自定义传输程序的远程"));
        }
        if remote.fetch.is_empty() {
            return Err(invalid("远程缺少明确的分支抓取映射"));
        }
        if remote.url.len() != 1 || (pushing && remote.pushurl.len() > 1) {
            return Err(invalid("所选远程必须只有一个有效的传输地址"));
        }
        let source = if pushing && !remote.pushurl.is_empty() {
            &remote.pushurl[0]
        } else {
            &remote.url[0]
        };
        let address = Address::parse(source, &self.root)?;
        let mut check = self.command("remote");
        quiet(&mut check);
        check.args(["get-url", "--all"]);
        if pushing {
            check.arg("--push");
        }
        let urls = process::capture(check.arg(name), cancel, &[0]).map_err(sanitized)?;
        if urls.strip_suffix(b"\n") != Some(source.as_bytes()) {
            return Err(invalid("远程地址存在重写或多个目标，已停止传输"));
        }
        let mut group = self.command("config");
        quiet(&mut group);
        group.args(["--get-all", &format!("remotes.{name}")]);
        if !process::capture(&mut group, cancel, &[0, 1])
            .map_err(sanitized)?
            .is_empty()
        {
            return Err(invalid("远程名称与远程组冲突，请先核对配置"));
        }
        let host = match address.transport {
            "file" => "本地路径",
            _ => source
                .split_once("://")
                .map_or_else(
                    || source.split_once(':').map_or("", |(host, _)| host),
                    |(_, rest)| rest.split('/').next().unwrap_or_default(),
                )
                .rsplit('@')
                .next()
                .unwrap_or_default(),
        };
        Ok(TransferEndpoint {
            owner: self.common_dir.clone(),
            name: name.to_owned(),
            host: host.to_owned(),
            pushing,
            protocol: address.transport,
            config: config.raw,
        })
    }
}

impl TransferEndpoint {
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn host(&self) -> &str {
        &self.host
    }

    fn command(&self, repo: &Repository, pushing: bool, cancel: &CancelToken) -> Result<Command> {
        if self.owner != repo.common_dir
            || pushing != self.pushing
            || repo.transfer_endpoint(&self.name, pushing, cancel)? != *self
        {
            return Err(invalid("远程配置或目标已变化，请重新预览"));
        }
        Self::for_protocol(repo, self.protocol)
    }

    pub(crate) fn for_protocol(repo: &Repository, protocol: &'static str) -> Result<Command> {
        if let Some(allowed) = std::env::var_os("GIT_ALLOW_PROTOCOL")
            && !allowed
                .to_string_lossy()
                .split(':')
                .any(|name| name == protocol)
        {
            return Err(invalid("当前 Git 协议限制不允许该远程"));
        }
        let mut cmd = process::command(repo.git().executable());
        quiet(&mut cmd);
        for key in [
            "GIT_ASKPASS",
            "SSH_ASKPASS",
            "GIT_SSH",
            "GIT_SSH_COMMAND",
            "GIT_SSH_VARIANT",
            "GCM_TRACE",
            "GCM_TRACE_SECRETS",
            "GCM_DEBUG",
        ] {
            cmd.env_remove(key);
        }
        // Respect existing credential helpers and ssh-agent. Never collect
        // credentials, start an interactive sign-in, or auto-trust a host key.
        cmd.current_dir(&repo.root)
            .env("GIT_ALLOW_PROTOCOL", protocol)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GCM_INTERACTIVE", "never")
            .env("GCM_GUI_PROMPT", "0")
            .env("SSH_ASKPASS_REQUIRE", "never")
            .args(["-c", "credential.interactive=false", "-c", "core.askPass="]);
        if protocol == "ssh" {
            cmd.args([
                "-c",
                "core.sshCommand=ssh -o BatchMode=yes -o StrictHostKeyChecking=yes",
                "-c",
                "ssh.variant=ssh",
            ]);
        }
        Ok(cmd)
    }

    pub fn validate_branch(
        &self,
        repo: &Repository,
        name: &str,
        cancel: &CancelToken,
    ) -> Result<()> {
        if name.is_empty()
            || name.starts_with('-')
            || name.starts_with("refs/")
            || matches!(name, "@" | "HEAD")
            || name.chars().any(char::is_control)
        {
            return Err(invalid("请使用明确的远端短分支名"));
        }
        let mut cmd = repo.command("check-ref-format");
        quiet(&mut cmd);
        process::capture(cmd.arg(format!("refs/heads/{name}")), cancel, &[0]).map_err(|error| {
            if cancel.is_cancelled() {
                sanitized(error)
            } else {
                invalid("远程分支名无效")
            }
        })?;
        Ok(())
    }

    /// Only the selected remote's tracking namespace may change. No tags,
    /// implicit ref mappings, submodule transfers, or remote-tracking pruning.
    pub fn fetch(
        &self,
        repo: &Repository,
        branch: Option<&str>,
        cancel: &CancelToken,
        progress: &mut impl FnMut(SyncProgress),
    ) -> Result<()> {
        if let Some(name) = branch {
            self.validate_branch(repo, name, cancel)?;
        }
        let name = branch.unwrap_or("*");
        let mut cmd = self.command(repo, false, cancel)?;
        cmd.args([
            "fetch",
            "--progress",
            "--atomic",
            "--no-tags",
            "--no-prune",
            "--no-prune-tags",
            "--no-recurse-submodules",
            "--no-auto-maintenance",
            "--no-write-fetch-head",
            "--refmap=",
            "--",
            &self.name,
        ])
        .arg(format!(
            "refs/heads/{name}:refs/remotes/{}/{name}",
            self.name
        ));
        process::clone_progress::sync(&mut cmd, cancel, false, progress)
    }

    /// Always publish the exact reviewed commit to one named branch.
    pub fn push(
        &self,
        repo: &Repository,
        head: &str,
        branch: &str,
        cancel: &CancelToken,
        progress: &mut impl FnMut(SyncProgress),
    ) -> Result<()> {
        if !crate::is_oid(head) || repo.head.as_deref() != Some(head) {
            return Err(invalid("当前提交与推送预览不符"));
        }
        self.validate_branch(repo, branch, cancel)?;
        let mut cmd = self.command(repo, true, cancel)?;
        cmd.args([
            "-c",
            "push.autoSetupRemote=false",
            "-c",
            "push.pushOption=",
            "push",
            "--progress",
            "--no-force",
            "--no-mirror",
            "--no-follow-tags",
            "--no-prune",
            "--no-set-upstream",
            "--recurse-submodules=no",
            "--",
            &self.name,
        ])
        .arg(format!("{head}^{{object}}:refs/heads/{branch}"));
        process::clone_progress::sync(&mut cmd, cancel, true, progress)
    }
}
