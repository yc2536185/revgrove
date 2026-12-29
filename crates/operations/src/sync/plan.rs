//! Explicit remote and branch selection. Previews inspect local state only;
//! the first possible network contact is the confirmed fetch or push.
use super::{Operations, Upstream, invalid};
use revgrove_git::{
    Error, ErrorKind, FileIdentity, RefKind, Repository, Result, SyncProgress, SyncStage,
    TransferEndpoint, run_operation,
};
use std::fmt;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PullStrategy {
    #[default]
    FastForwardOnly,
    FetchOnly,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncAction {
    Fetch {
        remote: String,
    },
    Track {
        remote: String,
        branch: String,
    },
    Untrack,
    Pull {
        remote: String,
        branch: String,
        strategy: PullStrategy,
    },
    Push {
        remote: String,
        branch: String,
        set_upstream: bool,
    },
}

impl SyncAction {
    fn target(&self) -> Option<(&str, Option<&str>)> {
        match self {
            Self::Fetch { remote } => Some((remote, None)),
            Self::Pull { remote, branch, .. }
            | Self::Push { remote, branch, .. }
            | Self::Track { remote, branch } => Some((remote, Some(branch))),
            Self::Untrack => None,
        }
    }

    pub fn transfers(&self) -> bool {
        !matches!(self, Self::Track { .. } | Self::Untrack)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncOptions {
    pub remotes: Vec<String>,
    /// Short names of the locally known remote-tracking branches.
    pub tracking: Vec<String>,
    /// Remote name and remote branch name of the current checkout.
    pub upstream: Option<(String, String)>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct SyncPlan {
    action: SyncAction,
    owner: Repository,
    ids: [FileIdentity; 3],
    endpoint: Option<TransferEndpoint>,
    previous: Option<Upstream>,
    tracking: Vec<(String, String)>,
    summary: String,
}

impl fmt::Debug for SyncPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SyncPlan")
            .field("action", &self.action)
            .finish_non_exhaustive()
    }
}

impl SyncPlan {
    pub fn action(&self) -> &SyncAction {
        &self.action
    }
    pub fn summary(&self) -> &str {
        &self.summary
    }

    /// This describes cached state only. It is never a claim that the
    /// branch does not already exist on the server.
    pub fn is_first_push(&self) -> bool {
        matches!(self.action, SyncAction::Push { .. })
            && (self.previous.is_none() || self.tracking.is_empty())
    }

    fn endpoint(&self) -> Result<&TransferEndpoint> {
        self.endpoint
            .as_ref()
            .ok_or_else(|| invalid("缺少已验证的远程目标"))
    }
}

pub(super) fn local_error(mut e: Error) -> Error {
    match e.kind {
        ErrorKind::InvalidInput => {}
        ErrorKind::Cancelled => e.message = "已取消同步检查".into(),
        _ => e.message = "无法核对本地仓库、跟踪引用或远程配置，请刷新后重试".into(),
    }
    e
}

impl Operations<'_> {
    pub fn sync_options(&self) -> Result<SyncOptions> {
        self.check_snapshot().map_err(local_error)?;
        let remotes = self
            .repo
            .remotes(self.cancel)?
            .into_iter()
            .map(|r| r.name)
            .collect();
        let tracking = self
            .repo
            .refs(self.cancel)
            .map_err(local_error)?
            .into_iter()
            .filter(|r| r.kind == RefKind::Remote)
            .map(|r| r.name)
            .collect();
        let upstream = self.upstream().map_err(local_error)?.map(|u| {
            (
                u.remote,
                u.destination.trim_start_matches("refs/heads/").to_owned(),
            )
        });
        Ok(SyncOptions {
            remotes,
            tracking,
            upstream,
        })
    }

    pub fn sync_preview(&self, action: SyncAction) -> Result<SyncPlan> {
        self.guarded(|| self.prepare_sync(&action))
            .map_err(local_error)
    }

    fn prepare_sync(&self, action: &SyncAction) -> Result<SyncPlan> {
        let fast_forward = matches!(
            action,
            SyncAction::Pull {
                strategy: PullStrategy::FastForwardOnly,
                ..
            }
        );
        if fast_forward {
            self.ready_for_fast_forward()?;
        } else {
            self.ready_head()?;
        }
        let local = self.repo.branch.as_deref();
        if !matches!(
            action,
            SyncAction::Fetch { .. }
                | SyncAction::Pull {
                    strategy: PullStrategy::FetchOnly,
                    ..
                }
        ) && local.is_none()
        {
            return Err(invalid("此操作需要当前工作树检出一个本地分支"));
        }
        let previous = self.upstream()?;
        let mut summary = String::new();
        let mut tracking = Vec::new();
        let endpoint = if let Some((name, branch)) = action.target() {
            let pushing = matches!(action, SyncAction::Push { .. });
            let target = self.repo.transfer_endpoint(name, pushing, self.cancel)?;
            if let Some(branch) = branch {
                target.validate_branch(self.repo, branch, self.cancel)?;
                self.require_direct_ref(&format!("refs/remotes/{name}/{branch}"))?;
            }
            tracking = self.tracking_refs(name, branch)?;
            let peer = target.host();
            let local = local.unwrap_or("分离 HEAD");
            let tip = self
                .repo
                .head
                .as_deref()
                .ok_or_else(|| invalid("当前分支尚无提交"))?;
            match action {
                SyncAction::Fetch { .. } => {
                    summary = format!(
                        "抓取 {name} 的全部分支 · {peer}\n只更新该远程的跟踪引用，不删除引用、不抓取标签、不修改工作区。"
                    );
                }
                SyncAction::Track { branch, .. } => {
                    let (_, oid) = tracking
                        .first()
                        .ok_or_else(|| invalid("本地尚无该远程跟踪分支，请先抓取"))?;
                    summary = format!(
                        "将本地分支 {local} 的上游设为 {name}/{branch}\n跟踪提交 {oid}\n只修改本地配置，不抓取或推送。"
                    );
                }
                SyncAction::Pull {
                    branch, strategy, ..
                } => {
                    let effect = match strategy {
                        PullStrategy::FastForwardOnly => {
                            "只允许快进，不创建合并提交，不自动储藏或变基。"
                        }
                        PullStrategy::FetchOnly => "只更新所选远程跟踪引用，保留本地分支和工作区。",
                    };
                    summary =
                        format!("从 {name}/{branch} 抓取 · {peer}\n当前 {local} · {tip}\n{effect}");
                }
                SyncAction::Push {
                    branch,
                    set_upstream,
                    ..
                } => {
                    let cached = tracking.first().map_or_else(
                        || "本地没有目标分支记录，远端可能已存在同名分支。".into(),
                        |(_, id)| format!("本地缓存的远程提交 {id}"),
                    );
                    let setup = if *set_upstream {
                        // Verify the future fetch address as well as the push URL.
                        self.repo.transfer_endpoint(name, false, self.cancel)?;
                        "推送成功后将此目标设为当前分支的上游。"
                    } else {
                        "不修改上游配置。"
                    };
                    summary = format!(
                        "确认将本地分支 {local} 推送到 {name}/{branch}？\n主机 {peer} · 提交 {tip}\n{cached}\n只推送这个提交到指定分支，不强制覆盖、不发布标签。{setup}"
                    );
                }
                SyncAction::Untrack => unreachable!(),
            }
            Some(target)
        } else {
            if previous.is_none() {
                return Err(invalid("当前分支未设置上游"));
            }
            None
        };
        if matches!(action, SyncAction::Untrack) {
            summary = format!(
                "取消本地分支 {} 的上游关联，不删除本地或远程分支。",
                local.unwrap_or_default()
            );
        }
        if matches!(
            action,
            SyncAction::Track { .. }
                | SyncAction::Untrack
                | SyncAction::Push {
                    set_upstream: true,
                    ..
                }
        ) && let Some(prior) = &previous
        {
            summary.push_str(&format!(
                "\n当前上游 {}/{}",
                prior.remote,
                prior.destination.trim_start_matches("refs/heads/")
            ));
        }
        Ok(SyncPlan {
            action: action.clone(),
            owner: self.repo.clone(),
            ids: self.checkout_ids()?,
            endpoint,
            previous,
            tracking,
            summary,
        })
    }

    pub(super) fn tracking_refs(
        &self,
        remote: &str,
        branch: Option<&str>,
    ) -> Result<Vec<(String, String)>> {
        let namespace = format!("refs/remotes/{remote}/");
        let mut cmd = self.repo.command("for-each-ref");
        cmd.args([
            "--sort=refname",
            "--format=%(refname)%00%(objectname)%00%(symref)%00%(objecttype)",
            "--",
            &namespace,
        ]);
        let raw = run_operation(&mut cmd, None, self.cancel)?;
        let text = std::str::from_utf8(&raw).map_err(|_| invalid("无法解码跟踪分支名"))?;
        let mut entries = Vec::new();
        for row in text.lines() {
            let fields: Vec<_> = row.split('\0').collect();
            let [full, id, symbolic, kind] = fields.as_slice() else {
                return Err(invalid("跟踪引用信息不完整"));
            };
            let short = full
                .strip_prefix(&namespace)
                .ok_or_else(|| invalid("跟踪引用不在所选远程中"))?;
            if !symbolic.is_empty() {
                if short == "HEAD" && symbolic.starts_with(&namespace) {
                    continue;
                }
                return Err(invalid("跟踪引用包含不安全的符号链接，无法确认目标"));
            }
            if *kind != "commit" {
                return Err(invalid("跟踪引用没有指向提交"));
            }
            if branch.is_none_or(|requested| requested == short) {
                entries.push((short.to_owned(), (*id).to_owned()));
            }
        }
        Ok(entries)
    }

    pub fn sync_execute(
        &self,
        plan: &SyncPlan,
        mut progress: impl FnMut(SyncProgress),
    ) -> Result<String> {
        progress(SyncProgress::new(SyncStage::Checking));
        self.guarded(|| {
            if plan.owner != *self.repo
                || &self.prepare_sync(&plan.action).map_err(local_error)? != plan
            {
                return Err(invalid("本地提交、远程配置或跟踪目标已变化，请重新预览"));
            }
            let result = match &plan.action {
                SyncAction::Fetch { remote } => {
                    plan.endpoint()?
                        .fetch(self.repo, None, self.cancel, &mut progress)?;
                    format!("已抓取 {remote} 的分支")
                }
                SyncAction::Track { remote, branch } => {
                    progress(SyncProgress::new(SyncStage::Tracking));
                    self.recheck_tracking(plan)?;
                    self.update_tracking(Some((remote, branch)))?
                }
                SyncAction::Untrack => {
                    progress(SyncProgress::new(SyncStage::Tracking));
                    self.recheck_tracking(plan)?;
                    self.update_tracking(None)?
                }
                SyncAction::Pull {
                    remote,
                    branch,
                    strategy,
                } => {
                    plan.endpoint()?
                        .fetch(self.repo, Some(branch), self.cancel, &mut progress)?;
                    if *strategy == PullStrategy::FetchOnly {
                        format!("已抓取 {remote}/{branch}，未改动本地分支")
                    } else {
                        let fetched = self
                            .tracking_refs(remote, Some(branch))
                            .map_err(local_error)?;
                        progress(SyncProgress::new(SyncStage::FastForwarding));
                        self.fast_forward(plan, remote, branch, &fetched)
                            .map_err(|mut e| {
                                e.message = format!("抓取已完成。{}", e.message);
                                e
                            })?
                    }
                }
                SyncAction::Push {
                    remote,
                    branch,
                    set_upstream,
                } => {
                    let head = self
                        .repo
                        .head
                        .as_deref()
                        .ok_or_else(|| invalid("没有可推送的提交"))?;
                    plan.endpoint()?
                        .push(self.repo, head, branch, self.cancel, &mut progress)?;
                    if *set_upstream {
                        progress(SyncProgress::new(SyncStage::Tracking));
                        let update = || {
                            self.check_after_transfer(plan, remote, true)?;
                            let known = self
                                .tracking_refs(remote, Some(branch))
                                .map_err(local_error)?;
                            if known.first().is_none_or(|(_, id)| id != head) {
                                return Err(invalid("跟踪引用与已推送提交不一致"));
                            }
                            self.update_tracking(Some((remote, branch)))
                        };
                        update().map_err(|mut e| {
                            e.message = format!("推送已成功，上游设置未完成。{}", e.message);
                            e
                        })?;
                        format!("已推送到 {remote}/{branch} 并设置上游")
                    } else {
                        format!("已推送到 {remote}/{branch}")
                    }
                }
            };
            progress(SyncProgress::new(SyncStage::Complete));
            Ok(result)
        })
    }

    fn check_after_transfer(&self, plan: &SyncPlan, name: &str, pushing: bool) -> Result<()> {
        self.check_snapshot().map_err(local_error)?;
        if self.checkout_ids()? != plan.ids
            || self.upstream().map_err(local_error)? != plan.previous
            || self.repo.transfer_endpoint(name, pushing, self.cancel)? != *plan.endpoint()?
        {
            return Err(invalid("传输期间仓库或远程配置已变化，请刷新核对"));
        }
        self.check_idle()
    }

    fn update_tracking(&self, target: Option<(&str, &str)>) -> Result<String> {
        let local = self
            .repo
            .branch
            .as_deref()
            .ok_or_else(|| invalid("缺少本地分支"))?;
        let mut cmd = self.repo.command("branch");
        let label = if let Some((remote, branch)) = target {
            cmd.arg(format!("--set-upstream-to=refs/remotes/{remote}/{branch}"));
            format!("已将 {local} 的上游设为 {remote}/{branch}")
        } else {
            cmd.arg("--unset-upstream");
            format!("已取消 {local} 的上游关联")
        };
        self.write(cmd.args(["--", local]), None, &label)
            .map_err(local_error)
    }

    fn recheck_tracking(&self, shown: &SyncPlan) -> Result<()> {
        self.check_snapshot().map_err(local_error)?;
        if self.prepare_sync(&shown.action).map_err(local_error)? != *shown {
            return Err(invalid("上游目标或本地配置已变化"));
        }
        Ok(())
    }

    fn ready_for_fast_forward(&self) -> Result<()> {
        self.ready_head()?;
        let mut cmd = self.repo.command("status");
        cmd.args([
            "--porcelain=v2",
            "-z",
            "--untracked-files=normal",
            "--ignore-submodules=none",
        ]);
        if !run_operation(&mut cmd, None, self.cancel)?.is_empty() {
            return Err(invalid("请先保存工作区及暂存区中的修改，再执行快进拉取"));
        }
        let mut files = self.repo.command("ls-files");
        let entries = run_operation(files.args(["--cached", "-v", "-z"]), None, self.cancel)?;
        if entries
            .split(|b| *b == 0)
            .any(|row| !row.is_empty() && !row.starts_with(b"H "))
        {
            return Err(invalid("索引标记可能隐藏本地改动，请先核对或选择仅抓取"));
        }
        Ok(())
    }

    fn fast_forward(
        &self,
        plan: &SyncPlan,
        remote: &str,
        branch: &str,
        fetched: &[(String, String)],
    ) -> Result<String> {
        self.check_after_transfer(plan, remote, false)?;
        self.ready_for_fast_forward().map_err(local_error)?;
        let known = self
            .tracking_refs(remote, Some(branch))
            .map_err(local_error)?;
        if known != fetched {
            return Err(invalid("抓取后的跟踪引用已再次变化，未改动本地分支"));
        }
        let (_, tip) = known
            .first()
            .ok_or_else(|| invalid("未找到已抓取的跟踪提交"))?;
        let head = self
            .repo
            .head
            .as_deref()
            .ok_or_else(|| invalid("当前没有提交"))?;
        let ancestor = |a: &str, b: &str| {
            let mut cmd = self.repo.command("merge-base");
            match run_operation(cmd.args(["--is-ancestor", a, b]), None, self.cancel) {
                Ok(_) => Ok(true),
                Err(e) if e.code == Some(1) => Ok(false),
                Err(e) => Err(local_error(e)),
            }
        };
        if head == tip || ancestor(tip, head)? {
            return Ok("当前分支已包含抓取的提交，无需快进".into());
        }
        if !ancestor(head, tip)? {
            return Err(invalid("本地和远程分支已分叉，未执行合并或变基"));
        }
        self.check_snapshot().map_err(local_error)?;
        let mut cmd = self.repo.command("-c");
        cmd.args([
            "submodule.recurse=false",
            "merge",
            "--ff-only",
            "--no-autostash",
            "--no-overwrite-ignore",
            "--no-squash",
            "--no-edit",
            "--",
            tip,
        ]);
        self.write(&mut cmd, None, "已快进到抓取的提交")
            .map_err(local_error)
    }
}
