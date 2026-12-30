//! A separate opt-in path. Ordinary checkout never fetches or advances a
//! branch. Both the intermediate checkout and final commit are reviewed.
use super::*;
use crate::{gitflow::guard::CheckoutGuard, repository_settings::atomic::Stamp};
use std::{
    collections::BTreeSet,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(PartialEq, Eq)]
struct Tracking {
    local: String,
    upstream: String,
    tip: String,
    // Mapping and branch values may contain private URLs or notes.
    mapping: Vec<u8>,
    branch_config: Vec<Vec<u8>>,
    config: Stamp,
}

#[derive(PartialEq, Eq)]
pub struct CheckoutAdvance {
    first: CheckoutPlan,
    guard: CheckoutGuard,
    name: String,
    refs: Tracking,
    final_files: CheckoutFiles,
    orig_head: Option<(FileIdentity, Vec<u8>)>,
    recovery: String,
    affected: Vec<PathBuf>,
    summary: String,
}
impl fmt::Debug for CheckoutAdvance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CheckoutAdvance")
            .field("branch", &self.name)
            .field("tip", &self.refs.tip)
            .field("paths", &self.affected.len())
            .finish_non_exhaustive()
    }
}
impl CheckoutAdvance {
    pub fn summary(&self) -> &str {
        &self.summary
    }
    pub fn affected(&self) -> &[PathBuf] {
        &self.affected
    }
    pub fn recovery_branch(&self) -> &str {
        &self.recovery
    }
    pub fn upstream(&self) -> &str {
        &self.refs.upstream
    }
    pub fn target(&self) -> &str {
        &self.refs.tip
    }
}

impl Operations<'_> {
    fn checked_tracking(&self, name: &str) -> Result<Tracking> {
        let (local, upstream) = self.checkout_ref(&format!("refs/heads/{name}"))?;
        let short = upstream
            .strip_prefix("refs/remotes/")
            .ok_or_else(|| invalid("该本地分支没有可核对的远程跟踪上游"))?;
        let (remote, branch) = short
            .split_once('/')
            .ok_or_else(|| invalid("远程跟踪引用不完整"))?;
        let branch_config = self.branch_settings(name)?;
        let values = |field: &str| {
            let key = format!("branch.{name}.{field}\n");
            branch_config
                .iter()
                .filter_map(|row| row.strip_prefix(key.as_bytes()))
                .collect::<Vec<_>>()
        };
        if values("remote") != [remote.as_bytes()]
            || values("merge") != [format!("refs/heads/{branch}").as_bytes()]
        {
            return Err(invalid("上游目标不唯一或存在自定义分支映射，无法安全快进"));
        }
        if !values("mergeoptions").is_empty() {
            return Err(invalid("分支有自定义合并参数，请单独核对后再操作"));
        }
        let mut sign = self.repo.command("config");
        if run_operation(
            sign.args([
                "--type=bool",
                "--default=false",
                "--get",
                "merge.verifysignatures",
            ]),
            None,
            self.cancel,
        )?
        .trim_ascii()
            != b"false"
        {
            return Err(invalid(
                "该仓库要求合并签名验证，请使用既有签名工具完成快进",
            ));
        }
        let mapping = self.checkout_tracking_config(short)?;
        let (tip, _) = self.checkout_ref(&upstream)?;
        Ok(Tracking {
            local,
            upstream,
            tip,
            mapping,
            branch_config,
            config: Stamp::read(&self.repo.common_dir.join("config"))?,
        })
    }

    pub fn checkout_advance_preview(&self, name: &str) -> Result<CheckoutAdvance> {
        self.guarded(|| {
            let suffix = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| invalid("无法生成恢复分支名"))?
                .as_nanos();
            self.prepare_advance(name, &format!("revgrove/recovery/checkout-{suffix}"))
        })
    }

    fn prepare_advance(&self, name: &str, recovery: &str) -> Result<CheckoutAdvance> {
        self.reset_idle()?;
        let guard = self.branch_move_guard(true)?;
        let first = self.prepare_checkout(&CheckoutAction::Local(name.to_owned()))?;
        let refs = self.checked_tracking(name)?;
        if refs.local != first.target {
            return Err(invalid("目标分支在预览期间已移动"));
        }
        if refs.tip == refs.local {
            return Err(invalid("目标分支已经与上游一致，请使用普通切换"));
        }
        let mut ancestry = self.repo.command("merge-base");
        ancestry.env("GIT_NO_REPLACE_OBJECTS", "1");
        match run_operation(
            ancestry.args(["--is-ancestor", &refs.local, &refs.tip]),
            None,
            self.cancel,
        ) {
            Ok(_) => {}
            Err(e) if e.kind == revgrove_git::ErrorKind::Git && e.code == Some(1) => {
                return Err(invalid(
                    "本地分支领先或已分叉，不能快进。可改用普通切换后单独审阅合并或变基。",
                ));
            }
            Err(e) => return Err(e),
        }
        self.require_direct_ref("ORIG_HEAD")?;
        let orig_head = self.reset_original_head(refs.local.len())?;
        self.prepare_reference(&ReferenceAction::CreateBranch {
            name: recovery.to_owned(),
            target: refs.local.clone(),
        })?;
        let head = first
            .owner
            .head
            .as_deref()
            .ok_or_else(|| invalid("当前工作树还没有提交"))?;
        let final_files = inspect_checkout(self, head, &refs.tip)?;
        let affected = first
            .affected()
            .iter()
            .chain(&final_files.affected)
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        let summary = format!(
            "从 {} 切换到本地分支 {name} · {}\n仅快进至本机已有的 {} · {}\n涉及 {} 个路径。不会联网、自动储藏、递归更新子模块或强制覆盖。\n快进前创建恢复分支 {recovery}，并由 Git 更新 ORIG_HEAD。\n两步执行。若快进未完成，可能已切换分支，请刷新核对，不会自动回退。",
            first.owner.branch.as_deref().unwrap_or_default(),
            refs.local,
            refs.upstream,
            refs.tip,
            affected.len()
        );
        self.check_snapshot()?;
        Ok(CheckoutAdvance {
            first,
            guard,
            name: name.into(),
            refs,
            final_files,
            orig_head,
            recovery: recovery.into(),
            affected,
            summary,
        })
    }

    pub fn checkout_advance_execute(&self, plan: &CheckoutAdvance) -> Result<String> {
        self.guarded(|| {
            if *self.repo != plan.first.owner
                || self.prepare_advance(&plan.name, &plan.recovery)? != *plan
            {
                return Err(invalid(
                    "检出目标、已获取的上游、配置或工作区已变化，请重新预览",
                ));
            }
            self.perform_scoped_checkout(&plan.first, true)?;
            // Cancellation cannot interrupt the second half of an accepted write.
            let cancel = CancelToken::new();
            let fresh = self
                .repo
                .git()
                .open(&self.repo.root, &cancel)
                .map_err(|_| {
                    invalid("切换步骤已执行，无法重新打开工作树，未继续快进。请先刷新。")
                })?;
            let ops = Operations::new(&fresh, &cancel);
            let mut saved = false;
            ops.advance_checked(plan, &mut saved).map_err(|mut e| {
                let recovery = if saved {
                    format!(
                        "已创建恢复分支 {}，请核对其提交为 {}。",
                        plan.recovery, plan.refs.local
                    )
                } else {
                    format!("快进前的目标提交为 {}。", plan.refs.local)
                };
                e.message = format!(
                    "切换步骤已执行，快进未完整确认。请先刷新核对，原检出分支为 {}。{recovery} {}",
                    plan.first.owner.branch.as_deref().unwrap_or_default(),
                    e.message
                );
                e
            })
        })
    }

    fn after_switch(&self, plan: &CheckoutAdvance, completed: bool) -> Result<()> {
        self.reset_idle()?;
        self.check_snapshot()?;
        let expected = if completed {
            &plan.refs.tip
        } else {
            &plan.refs.local
        };
        if self.checkout_ids()? != plan.first.ids
            || self.repo.head.as_ref() != Some(expected)
            || self.repo.branch.as_deref() != Some(&plan.name)
        {
            return Err(invalid("工作树身份、HEAD 或当前分支与预览不符"));
        }
        let guard = self.branch_move_guard(true)?;
        if guard.linked != plan.guard.linked
            || !guard
                .trees
                .iter()
                .filter(|t| t.path != self.repo.root)
                .eq(plan.guard.trees.iter().filter(|t| t.path != self.repo.root))
        {
            return Err(invalid("其他工作树的登记或占用情况已变化"));
        }
        let current = self.checked_tracking(&plan.name)?;
        if current.local != *expected
            || current.upstream != plan.refs.upstream
            || current.tip != plan.refs.tip
            || current.branch_config != plan.refs.branch_config
            || current.config != plan.refs.config
            || current.mapping != plan.refs.mapping
        {
            return Err(invalid("已获取的上游或本地分支配置已变化"));
        }
        self.require_direct_ref("ORIG_HEAD")?;
        let orig = self.reset_original_head(plan.refs.local.len())?;
        if completed {
            if orig
                .as_ref()
                .is_none_or(|(_, bytes)| bytes.trim_ascii() != plan.refs.local.as_bytes())
            {
                return Err(invalid("快进后的 ORIG_HEAD 与原本地分支不符"));
            }
        } else if orig != plan.orig_head {
            return Err(invalid("ORIG_HEAD 在切换过程中发生变化"));
        }
        Ok(())
    }

    fn advance_checked(&self, plan: &CheckoutAdvance, saved: &mut bool) -> Result<String> {
        self.after_switch(plan, false)?;
        let next = inspect_checkout(self, &plan.refs.local, &plan.refs.tip)?;
        if next
            .affected
            .iter()
            .any(|path| plan.affected.binary_search(path).is_err())
        {
            return Err(invalid("快进涉及未预览的路径"));
        }
        let start = plan
            .first
            .owner
            .branch
            .as_deref()
            .ok_or_else(|| invalid("缺少检出前的本地分支"))?;
        let original = plan
            .first
            .owner
            .head
            .as_deref()
            .ok_or_else(|| invalid("缺少检出前的提交"))?;
        let request = format!(
            "start\0verify refs/heads/{start}\0{original}\0verify refs/heads/{}\0{}\0verify {}\0{}\0create refs/heads/{}\0{}\0prepare\0commit\0",
            plan.name,
            plan.refs.local,
            plan.refs.upstream,
            plan.refs.tip,
            plan.recovery,
            plan.refs.local
        );
        let mut create = self.repo.command("update-ref");
        create.env("GIT_ALLOW_PROTOCOL", "").args([
            "--no-deref",
            "-m",
            "RevGrove checkout recovery",
            "--stdin",
            "-z",
        ]);
        self.write(&mut create, Some(request.as_bytes()), "")?;
        *saved = true;
        self.after_switch(plan, false)?;
        if self
            .checkout_ref(&format!("refs/heads/{}", plan.recovery))?
            .0
            != plan.refs.local
            || inspect_checkout(self, &plan.refs.local, &plan.refs.tip)? != next
        {
            return Err(invalid("创建恢复分支后引用或工作区发生变化，已停止快进"));
        }
        self.check_snapshot()?;
        self.reset_idle()?;
        let mut cmd = self.repo.command("-c");
        cmd.env("GIT_ALLOW_PROTOCOL", "")
            .env("GIT_LFS_SKIP_SMUDGE", "1")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .args([
                "submodule.recurse=false",
                "merge",
                "--ff-only",
                "--no-autostash",
                "--no-overwrite-ignore",
                "--no-squash",
                "--no-edit",
                "--",
                &plan.refs.tip,
            ]);
        self.write_checkout(&mut cmd)?;
        next.verify_materialized(self)?;
        let final_repo = self.repo.git().open(&self.repo.root, self.cancel)?;
        let end = Operations::new(&final_repo, self.cancel);
        end.after_switch(plan, true)?;
        if end
            .checkout_ref(&format!("refs/heads/{}", plan.recovery))?
            .0
            != plan.refs.local
        {
            return Err(invalid("恢复分支已变化，请核对原提交"));
        }
        Ok(format!(
            "已切换并快进 {}，原提交保存在 {}",
            plan.name, plan.recovery
        ))
    }
}
