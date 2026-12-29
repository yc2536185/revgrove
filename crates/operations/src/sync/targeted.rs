//! Explicit remote inspection and one-target operations. The ordinary sync
//! preview is still local-only. Checking a target requires a separate click.
use super::{Operations, invalid, plan::local_error};
use crate::RefReviewAction;
use revgrove_git::{
    ErrorKind, FileIdentity, Repository, Result, SyncProgress, SyncStage, TransferEndpoint,
    run_operation,
};
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TargetedAction {
    Fetch {
        remote: String,
        branch: String,
        local: Option<String>,
    },
    PublishBranch {
        remote: String,
        branch: String,
        destination: String,
    },
    PublishCommit {
        remote: String,
        commit: String,
        destination: String,
    },
    PublishTag {
        remote: String,
        tag: String,
    },
}

impl TargetedAction {
    fn target(&self) -> (&str, &str, bool) {
        match self {
            Self::Fetch { remote, branch, .. } => (remote, branch, false),
            Self::PublishBranch {
                remote,
                destination,
                ..
            }
            | Self::PublishCommit {
                remote,
                destination,
                ..
            } => (remote, destination, true),
            Self::PublishTag { remote, tag } => (remote, tag, true),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Local {
    owner: Repository,
    ids: [FileIdentity; 3],
    endpoint: TransferEndpoint,
    remote_ref: String,
    local_ref: String,
    local_oid: Option<String>,
    peeled: String,
    tracking: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct TargetedPlan {
    action: TargetedAction,
    local: Local,
    remote_oid: Option<String>,
    summary: String,
}

impl fmt::Debug for TargetedPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TargetedPlan")
            .field("publishing", &self.publishing())
            .finish_non_exhaustive()
    }
}

impl TargetedPlan {
    pub fn summary(&self) -> &str {
        &self.summary
    }
    pub fn publishing(&self) -> bool {
        self.action.target().2
    }
}

impl Operations<'_> {
    fn selected_local(&self, action: &TargetedAction) -> Result<Local> {
        self.check_snapshot()?;
        self.ready_head()?;
        let (remote, branch, pushing) = action.target();
        let endpoint = self.repo.transfer_endpoint(remote, pushing, self.cancel)?;
        endpoint.validate_branch(self.repo, branch, self.cancel)?;
        let tag = matches!(action, TargetedAction::PublishTag { .. });
        let remote_ref = if tag {
            format!("refs/tags/{branch}")
        } else {
            format!("refs/heads/{branch}")
        };
        let tracking_ref = format!("refs/remotes/{remote}/{branch}");
        let tracking = if tag {
            None
        } else {
            self.require_direct_ref(&tracking_ref)?;
            self.tracking_refs(remote, Some(branch))?
                .into_iter()
                .next()
                .map(|(_, id)| id)
        };
        let mut peeled = String::new();
        let (local_ref, local_oid) = match action {
            TargetedAction::Fetch { local, .. } => {
                let idle = self.reviewed_fetch_target(local.as_deref())?;
                if let Some(name) = local {
                    (format!("refs/heads/{name}"), idle)
                } else {
                    (tracking_ref, tracking.clone())
                }
            }
            TargetedAction::PublishBranch { branch, .. } => {
                self.checked_short_name(branch)?;
                let full = format!("refs/heads/{branch}");
                let (id, _) = self.checkout_ref(&full)?;
                (full, Some(id))
            }
            TargetedAction::PublishCommit { commit, .. } => {
                self.require_commit(commit)?;
                ("指定历史提交".to_owned(), Some(commit.to_ascii_lowercase()))
            }
            TargetedAction::PublishTag { tag, .. } => {
                let (id, target) = self.publication_tag(tag)?;
                peeled = target;
                (format!("refs/tags/{tag}"), Some(id))
            }
        };
        Ok(Local {
            owner: self.repo.clone(),
            ids: self.checkout_ids()?,
            endpoint,
            remote_ref,
            local_ref,
            local_oid,
            peeled,
            tracking,
        })
    }

    /// Explicit read-only network step. Never called by opening a dialog or
    /// by pressing Enter. No fetch, remote mutation or local tracking update.
    pub fn check_targeted_sync(&self, action: TargetedAction) -> Result<TargetedPlan> {
        let local = self
            .guarded(|| self.selected_local(&action))
            .map_err(local_error)?;
        let remote_oid =
            local
                .endpoint
                .advertised_ref(self.repo, &local.remote_ref, self.cancel)?;
        let (remote, _, pushing) = action.target();
        let peer = local.endpoint.host();
        let local_id = local.local_oid.as_deref().unwrap_or("不存在");
        let remote_name = &local.remote_ref;
        let local_name = &local.local_ref;
        let mut summary = format!("远程 {remote} · {peer}");
        if pushing {
            if let Some(existing) = &remote_oid {
                return Err(invalid(format!(
                    "远端已存在 {remote_name}，不会覆盖。\n远端对象 {existing}\n本地对象 {local_id}"
                )));
            }
            if local.tracking.as_deref().is_some_and(|old| old != local_id) {
                return Err(invalid(
                    "同名跟踪引用仍指向其他提交，请核对后选择新的远端分支名",
                ));
            }
            summary.push_str(&format!("\n来源 {local_name}\n对象 {local_id}"));
            if !local.peeled.is_empty() {
                summary.push_str(&format!("\n标签指向 {}", local.peeled));
            }
            summary.push_str(&format!(
                "\n新目标 {remote_name} · 已核对不存在\n仅创建此引用，不覆盖已有目标，不设置上游。"
            ));
        } else {
            let tip = remote_oid
                .as_deref()
                .ok_or_else(|| invalid("找不到指定的远端分支"))?;
            let local_branch = matches!(action, TargetedAction::Fetch { local: Some(_), .. });
            let note = if local_branch {
                "只快进未检出的本地分支，保留原提交的恢复引用。"
            } else {
                "只更新此跟踪引用，其他引用保持不变。"
            };
            summary.push_str(&format!("\n来源 {remote_name}\n远端提交 {tip}\n目标 {local_name}\n本地原值 {local_id}\n{note}下载后核实祖先关系，分叉时停止。"));
        }
        let plan = TargetedPlan {
            action,
            local,
            remote_oid,
            summary,
        };
        self.guarded(|| self.recheck_directed(&plan))
            .map_err(local_error)?;
        Ok(plan)
    }

    fn recheck_directed(&self, plan: &TargetedPlan) -> Result<()> {
        if self.selected_local(&plan.action)? != plan.local {
            return Err(invalid(
                "来源、本地旧值、工作树或远程配置已变化，请重新核对",
            ));
        }
        Ok(())
    }

    fn verify_peer(&self, plan: &TargetedPlan) -> Result<()> {
        let current =
            plan.local
                .endpoint
                .advertised_ref(self.repo, &plan.local.remote_ref, self.cancel)?;
        if current != plan.remote_oid {
            return Err(invalid("远端目标已变化，请刷新并重新核对。未发布引用。"));
        }
        Ok(())
    }

    pub fn execute_targeted_sync(
        &self,
        plan: &TargetedPlan,
        mut progress: impl FnMut(SyncProgress),
    ) -> Result<String> {
        progress(SyncProgress::new(SyncStage::Checking));
        let mut idle = None;
        let mut message = self.guarded(|| {
            self.recheck_directed(plan).map_err(local_error)?;
            progress(SyncProgress::new(SyncStage::Connecting));
            self.verify_peer(plan)?;
            let local = &plan.local;
            if plan.publishing() {
                let source = local
                    .local_oid
                    .as_deref()
                    .ok_or_else(|| invalid("缺少发布对象"))?;
                progress(SyncProgress::new(SyncStage::Sending));
                self.recheck_directed(plan).map_err(local_error)?;
                local.endpoint.create_remote_ref(
                    self.repo,
                    source,
                    &local.remote_ref,
                    self.cancel,
                )?;
                return Ok(format!("已新建远端引用 {}", local.remote_ref));
            }
            let tip = plan
                .remote_oid
                .as_deref()
                .ok_or_else(|| invalid("缺少远端提交"))?;
            local
                .endpoint
                .fetch_reviewed_object(self.repo, tip, self.cancel, &mut progress)?;
            self.verify_peer(plan)?;
            progress(SyncProgress::new(SyncStage::FastForwarding));
            self.recheck_directed(plan).map_err(local_error)?;
            self.require_commit(tip).map_err(local_error)?;
            let old = local.local_oid.as_deref();
            if let Some(before) = old {
                if before == tip {
                    return Ok("本地已是该提交，未更新引用".into());
                }
                let mut cmd = self.repo.command("merge-base");
                cmd.env("GIT_NO_REPLACE_OBJECTS", "1")
                    .args(["--is-ancestor", before, tip]);
                if let Err(e) = run_operation(&mut cmd, None, self.cancel) {
                    if e.kind == ErrorKind::Git && e.code == Some(1) {
                        return Err(invalid("已接收对象，但目标无法快进。未修改本地引用。"));
                    }
                    return Err(local_error(e));
                }
            }
            if let TargetedAction::Fetch {
                local: Some(name), ..
            } = &plan.action
            {
                idle = Some(RefReviewAction::Move {
                    branch: name.clone(),
                    from: old.ok_or_else(|| invalid("本地分支已经消失"))?.into(),
                    to: tip.into(),
                });
                return Ok(String::new());
            }
            let zero = "0".repeat(tip.len());
            let mut update = self.repo.command("update-ref");
            update.args([
                "--no-deref",
                "-m",
                "RevGrove: reviewed single fetch",
                &local.local_ref,
                tip,
                old.unwrap_or(&zero),
            ]);
            self.write(&mut update, None, "已按核对的提交更新跟踪分支")
                .map_err(local_error)
        })?;
        if let Some(action) = idle {
            // Re-enter the ordinary guarded movement path (including HEAD
            // locks and recovery creation) without recursively locking it.
            let ready = self.ref_review_preview(action).map_err(local_error)?;
            if ready.counts().is_none_or(|(lost, _)| lost != 0)
                || self.checkout_ids().map_err(local_error)? != plan.local.ids
            {
                return Err(invalid("抓取后本地目标无法安全快进，请重新核对"));
            }
            self.ref_review_execute(&ready).map_err(local_error)?;
            message = format!("已快进本地分支，恢复引用 {}", ready.records()[0].recovery);
        }
        progress(SyncProgress::new(SyncStage::Complete));
        Ok(message)
    }
}
