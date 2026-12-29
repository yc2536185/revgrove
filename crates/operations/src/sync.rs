mod plan;
mod targeted;
pub use plan::{PullStrategy, SyncAction, SyncOptions, SyncPlan};
pub use targeted::{TargetedAction, TargetedPlan};

use super::{Operations, invalid};
use revgrove_git::{Change, Error, ErrorKind, Result, run_operation};
use std::{fmt, path::PathBuf};

/// Resolved from the active local branch. The destination on the remote may
/// have a different name from the local branch.
#[derive(Clone, Eq, PartialEq)]
struct Upstream {
    remote: String,
    destination: String,
    tracking: String,
}

/// A preview of exactly one publication. Credentials and paths in the
/// resolved push URL participate in comparison, never in logs or the UI.
#[derive(Clone, Eq, PartialEq)]
pub struct PushTarget {
    git_dir: PathBuf,
    head: String,
    branch: String,
    upstream: Upstream,
    address: String,
}

impl PushTarget {
    pub fn label(&self) -> String {
        let name = self.upstream.destination.trim_start_matches("refs/heads/");
        let remote = &self.upstream.remote;
        let host = display_host(&self.address);
        format!("{remote}/{name} · {host}")
    }
}

impl fmt::Debug for PushTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("PushTarget").field(&self.label()).finish()
    }
}

fn display_host(address: &str) -> &str {
    let host = if let Some((scheme, rest)) = address.split_once("://") {
        match scheme {
            "http" | "https" | "ssh" | "git" => {
                let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
                authority.rsplit('@').next().unwrap_or_default()
            }
            "file" => return "本地路径",
            _ => return "已配置的远程",
        }
    } else if let Some((user_host, _)) = address.split_once(':')
        && user_host.len() > 1
        && !user_host.contains(['/', '\\'])
    {
        user_host.rsplit('@').next().unwrap_or_default()
    } else {
        return "本地路径";
    };
    if host.is_empty()
        || !host
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-:[]".contains(&c))
    {
        "已配置的远程"
    } else {
        host
    }
}

// Git may repeat the entire URL or credential helper output on stderr.
fn push_error(mut error: Error) -> Error {
    if !matches!(error.kind, ErrorKind::InvalidInput | ErrorKind::Cancelled) {
        error.message = "无法验证或推送至上游，请检查远程配置、权限和分支状态".into();
    }
    error
}

impl Operations<'_> {
    fn ready_head(&self) -> Result<()> {
        if self.repo.bare || self.repo.head.is_none() {
            return Err(invalid("此操作需要已有提交的工作树"));
        }
        self.check_idle()?;
        // Fetch and push do not need working-tree content. Avoid invoking
        // clean filters from a status refresh just to check for conflicts.
        let mut cmd = self.repo.command("ls-files");
        cmd.args(["--unmerged", "-z"]);
        if !run_operation(&mut cmd, None, self.cancel)?.is_empty() {
            return Err(invalid("请先解决文件冲突"));
        }
        Ok(())
    }

    fn ready(&self, clean: bool) -> Result<Vec<Change>> {
        self.ready_head()?;
        let status = self.repo.status(self.cancel)?;
        if status.iter().any(Change::is_conflicted) {
            return Err(invalid("请先解决文件冲突"));
        }
        if clean && !status.is_empty() {
            return Err(invalid("仅允许在工作区和暂存区干净时快进拉取"));
        }
        Ok(status)
    }

    fn upstream(&self) -> Result<Option<Upstream>> {
        let Some(branch) = &self.repo.branch else {
            return Ok(None);
        };
        let mut cmd = self.repo.command("for-each-ref");
        cmd.arg("--format=%(upstream:remotename)%00%(upstream:remoteref)%00%(upstream)")
            .arg(format!("refs/heads/{branch}"));
        let bytes = run_operation(&mut cmd, None, self.cancel)?;
        let row = std::str::from_utf8(&bytes)
            .map_err(|_| invalid("无法读取上游分支名"))?
            .trim_end_matches(['\r', '\n']);
        let mut parts = row.split('\0');
        let (Some(remote), Some(destination), Some(tracking), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(invalid("无法确定当前分支的上游"));
        };
        if row == "\0\0" {
            return Ok(None);
        }
        if remote.is_empty()
            || !destination.starts_with("refs/heads/")
            || !tracking.starts_with(&format!("refs/remotes/{remote}/"))
        {
            return Err(invalid("上游必须指向已有远程的分支"));
        }
        Ok(Some(Upstream {
            remote: remote.to_owned(),
            destination: destination.to_owned(),
            tracking: tracking.to_owned(),
        }))
    }

    fn require_upstream(&self) -> Result<Upstream> {
        self.upstream()?
            .ok_or_else(|| invalid("当前分支尚未设置远程上游"))
    }

    /// Reject arbitrary URL arguments, remote groups, mirror pushes and
    /// multi-destination pushes. Do not put authenticated URLs in UI messages.
    fn check_remote(&self, remote: &str, pushing: bool) -> Result<String> {
        if remote == "." || remote.starts_with('-') || remote.is_empty() {
            return Err(invalid("无效的远程名称"));
        }
        let mut check = self.repo.command("check-ref-format");
        check.arg(format!("refs/remotes/{remote}/HEAD"));
        run_operation(&mut check, None, self.cancel)?;

        let mut url = self.repo.command("remote");
        url.args(["get-url", "--all"]);
        if pushing {
            url.arg("--push");
            let mut mirror = self.repo.command("config");
            mirror
                .args(["--type=bool", "--default=false", "--get"])
                .arg(format!("remote.{remote}.mirror"));
            let value = run_operation(&mut mirror, None, self.cancel)?;
            if value != b"false\n" {
                return Err(invalid("不允许镜像推送"));
            }
        }
        let urls = run_operation(url.arg(remote), None, self.cancel)?;
        let row = urls.strip_suffix(b"\n").unwrap_or(&urls);
        let mut list = row.split(|&b| b == b'\n');
        let first = list.next().unwrap_or_default();
        if first.is_empty() || first.contains(&b'\r') || (pushing && list.next().is_some()) {
            return Err(invalid("请选择仅有一个推送地址的远程"));
        }
        String::from_utf8(first.to_vec()).map_err(|_| invalid("无法确认远程地址"))
    }

    fn fetch_refspec(&self, remote: &str, refspec: &str) -> Result<String> {
        self.check_remote(remote, false)?;
        let mut cmd = self.repo.command("fetch");
        // Ignore configured mappings outside the selected remote's namespace.
        cmd.args([
            "--atomic",
            "--no-tags",
            "--no-prune",
            "--no-prune-tags",
            "--no-recurse-submodules",
            "--refmap=",
            "--",
            remote,
            refspec,
        ]);
        self.write(&mut cmd, None, &format!("已抓取 {remote}"))
    }

    /// Fetch branches of the configured upstream remote. Without an upstream,
    /// require an existing remote named origin. Never prune local tracking refs.
    pub fn fetch(&self) -> Result<String> {
        self.guarded(|| {
            self.ready_head()?;
            let upstream = self.upstream()?;
            let remote = upstream.as_ref().map_or("origin", |u| &u.remote);
            self.fetch_refspec(remote, &format!("refs/heads/*:refs/remotes/{remote}/*"))
        })
    }

    /// Fetch exactly the upstream branch. Recheck HEAD and status after the
    /// network step, then allow a fast-forward only. A rejected merge may
    /// leave updated remote tracking information, as with git pull.
    pub fn pull_ff_only(&self) -> Result<String> {
        self.guarded(|| {
            self.ready(true)?;
            let u = self.require_upstream()?;
            self.fetch_refspec(&u.remote, &format!("{}:{}", u.destination, u.tracking))?;
            self.check_snapshot()?;
            self.ready(true)?;
            let mut cmd = self.repo.command("merge");
            cmd.args([
                "--ff-only",
                "--no-autostash",
                "--no-overwrite-ignore",
                "--no-squash",
                "--no-edit",
                "--",
                &u.tracking,
            ]);
            self.write(&mut cmd, None, "已完成快进拉取检查")
        })
    }

    fn resolve_target(&self) -> Result<PushTarget> {
        let upstream = self.require_upstream()?;
        let address = self.check_remote(&upstream.remote, true)?;
        Ok(PushTarget {
            git_dir: self.repo.git_dir.clone(),
            head: self.repo.head.clone().ok_or_else(|| invalid("尚无提交"))?,
            branch: self
                .repo
                .branch
                .clone()
                .ok_or_else(|| invalid("当前没有本地分支"))?,
            upstream,
            address,
        })
    }

    /// Resolve the real push destination without contacting the remote.
    pub fn push_target(&self) -> Result<PushTarget> {
        self.guarded(|| {
            self.ready_head()?;
            self.resolve_target()
        })
        .map_err(push_error)
    }

    pub fn push_checked(&self, expected: &PushTarget) -> Result<String> {
        self.push_to(Some(expected))
    }

    pub fn push(&self) -> Result<String> {
        self.push_to(None)
    }

    fn push_to(&self, expected: Option<&PushTarget>) -> Result<String> {
        self.guarded(|| {
            self.ready_head()?;
            let target = self.resolve_target()?;
            if expected.is_some_and(|preview| preview != &target) {
                return Err(invalid("推送目标或当前提交已变化，请刷新后重新确认"));
            }
            let u = &target.upstream;
            let head = &target.head;
            let mut cmd = self.repo.command("push");
            cmd.args([
                "--no-force",
                "--no-mirror",
                "--no-follow-tags",
                "--no-prune",
                "--recurse-submodules=no",
                "--",
                &u.remote,
            ])
            .arg(format!("{head}^{{object}}:{}", u.destination));
            self.write(&mut cmd, None, &format!("已推送至 {}", target.label()))
        })
        .map_err(push_error)
    }
}
