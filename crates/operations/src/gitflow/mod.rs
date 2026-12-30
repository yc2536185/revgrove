//! Local classic Git Flow. No git-flow executable, network operation,
//! force delete, automatic merge, rebase, or branch cleanup.
mod config;
pub(crate) mod guard;
use super::{
    Operations, ReferenceAction, invalid,
    repository_settings::atomic::Stamp,
    reset::{CheckoutFiles, inspect_checkout},
};
pub use config::FlowConfig;
use revgrove_git::{CancelToken, FileIdentity, Repository, Result, Worktree, run_operation};
use std::{collections::BTreeMap, fmt, path::PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlowKind {
    Feature,
    Release,
    Hotfix,
}
impl FlowKind {
    pub const ALL: [Self; 3] = [Self::Feature, Self::Release, Self::Hotfix];
    pub fn label(self) -> &'static str {
        match self {
            Self::Feature => "功能",
            Self::Release => "发布",
            Self::Hotfix => "热修复",
        }
    }
}
#[derive(Clone, PartialEq, Eq)]
pub struct FlowState {
    owner: Repository,
    ids: [FileIdentity; 3],
    stamp: Stamp,
    pub config: FlowConfig,
    pub initialized: bool,
}
impl FlowState {
    pub fn current(&self) -> Option<(FlowKind, &str)> {
        if !self.initialized {
            return None;
        }
        self.config.identify(self.owner.branch.as_deref()?)
    }
    pub fn branch(&self) -> &str {
        self.owner.branch.as_deref().unwrap_or_default()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum FlowAction {
    Configure(FlowConfig),
    Start {
        kind: FlowKind,
        name: String,
        base: String,
    },
    Finish,
}

#[derive(PartialEq, Eq)]
struct Change {
    old: Option<String>,
    new: String,
}
impl Change {
    fn verify(id: &str) -> Self {
        Self {
            old: Some(id.into()),
            new: id.into(),
        }
    }
    fn create(id: &str) -> Self {
        Self {
            old: None,
            new: id.into(),
        }
    }
    fn moves(&self) -> bool {
        self.old.as_ref() != Some(&self.new)
    }
}
#[derive(PartialEq, Eq)]
pub struct FlowPlan {
    state: FlowState,
    action: FlowAction,
    guard: guard::CheckoutGuard,
    refs: BTreeMap<String, Change>,
    files: Option<CheckoutFiles>,
    switch: Option<(String, String)>,
    summary: String,
}
impl fmt::Debug for FlowPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FlowPlan")
            .field("ref_count", &self.refs.len())
            .finish_non_exhaustive()
    }
}
impl FlowPlan {
    pub fn summary(&self) -> &str {
        &self.summary
    }
    pub fn affected(&self) -> &[PathBuf] {
        self.files.as_ref().map_or(&[], |f| f.affected.as_slice())
    }

    fn vacant(&self, branch: &str) -> Result<()> {
        if let Some(owner) = self.guard.trees.iter().find(|t| {
            t.branch.as_deref().is_some_and(|b| {
                b == branch || cfg!(windows) && b.to_lowercase() == branch.to_lowercase()
            })
        }) {
            return Err(invalid(format!(
                "分支 {branch} 被工作树 {} 占用，请先核对使用位置",
                owner.path.display()
            )));
        }
        Ok(())
    }

    fn create_branch(&mut self, ops: &Operations<'_>, name: &str, target: &str) -> Result<()> {
        self.vacant(name)?;
        ops.prepare_reference(&ReferenceAction::CreateBranch {
            name: name.to_owned(),
            target: target.to_owned(),
        })?;
        self.refs
            .insert(format!("refs/heads/{name}"), Change::create(target));
        Ok(())
    }

    fn configure(&mut self, ops: &Operations<'_>, config: &FlowConfig, head: &str) -> Result<()> {
        config.validate(ops)?;
        let refs = ops.repo.refs(ops.cancel)?;
        let mut base = head.to_owned();
        let mut summary = String::from("仅写入当前仓库的共享 Git Flow 配置。");
        for (label, name) in [("生产", &config.production), ("开发", &config.develop)] {
            let full = format!("refs/heads/{name}");
            if refs.iter().any(|r| r.full_name == full) {
                base = ops.checkout_ref(&full)?.0;
                self.refs.insert(full, Change::verify(&base));
                summary.push_str(&format!("\n保留{label}分支 {name} · {base}"));
            } else {
                self.create_branch(ops, name, &base)?;
                summary.push_str(&format!("\n新建{label}分支 {name} · {base}"));
            }
        }
        if self.state.initialized
            && config == &self.state.config
            && !self.refs.values().any(Change::moves)
        {
            return Err(invalid("本地 Git Flow 设置和基线分支没有变化"));
        }
        let tag = if config.version_tag.is_empty() {
            "（空）"
        } else {
            &config.version_tag
        };
        summary.push_str(&format!(
            "\n功能 {}   发布 {}   热修复 {}   标签前缀 {tag}",
            config.feature, config.release, config.hotfix
        ));
        if self.state.initialized {
            for ((label, before), after) in [
                "生产分支",
                "开发分支",
                "功能前缀",
                "发布前缀",
                "热修复前缀",
                "标签前缀",
            ]
            .into_iter()
            .zip(self.state.config.values())
            .zip(config.values())
            {
                if before != after {
                    summary.push_str(&format!("\n{label}  「{before}」→「{after}」"));
                }
            }
        }
        summary.push_str("\n不会移动已有分支。若创建分支后配置写入失败，请刷新核对已创建的分支。");
        self.summary = summary;
        Ok(())
    }

    fn start(
        &mut self,
        ops: &Operations<'_>,
        kind: FlowKind,
        name: &str,
        base: &str,
        head: &str,
    ) -> Result<()> {
        if !self.state.initialized {
            return Err(invalid("请先初始化 Git Flow"));
        }
        let config = &self.state.config;
        config.validate(ops)?;
        let base = if base.is_empty() {
            config.base(kind)
        } else {
            base
        };
        if name.is_empty() || name.starts_with(['-', '/']) {
            return Err(invalid("请填写有效的工作分支短名称"));
        }
        let new_name = format!("{}{name}", config.prefix(kind));
        ops.checked_short_name(base)?;
        let full = format!("refs/heads/{base}");
        let target = ops.checkout_ref(&full)?.0;
        self.summary = format!(
            "开始{}分支 {new_name}\n从本地分支 {base} · {target} 创建并切换，不设置上游。",
            kind.label()
        );
        self.refs.insert(full, Change::verify(&target));
        self.create_branch(ops, &new_name, &target)?;
        self.files = Some(inspect_checkout(ops, head, &target)?);
        self.switch = Some((new_name, target));
        Ok(())
    }

    fn finish(&mut self, ops: &Operations<'_>, head: &str) -> Result<()> {
        let config = &self.state.config;
        config.validate(ops)?;
        let (kind, suffix) = self
            .state
            .current()
            .ok_or_else(|| invalid("请先检出符合本仓 Git Flow 前缀的工作分支"))?;
        let mut summary = format!(
            "仅快进结束{}分支 {} · {head}",
            kind.label(),
            self.state.branch()
        );
        let names = if kind == FlowKind::Feature {
            vec![&config.develop]
        } else {
            vec![&config.production, &config.develop]
        };
        for name in names {
            self.vacant(name)?;
            let full = format!("refs/heads/{name}");
            let old = ops.checkout_ref(&full)?.0;
            ops.flow_fast_forward(&old, head, name)?;
            if old == head {
                summary.push_str(&format!("\n{name} 已指向当前提交"));
            } else {
                summary.push_str(&format!("\n快进 {name} · {old} → {head}"));
            }
            self.refs.insert(
                full,
                Change {
                    old: Some(old),
                    new: head.into(),
                },
            );
        }
        if kind != FlowKind::Feature {
            let name = format!("{}{suffix}", config.version_tag);
            ops.prepare_reference(&ReferenceAction::CreateTag {
                name: name.clone(),
                target: head.into(),
                message: None,
            })?;
            self.refs
                .insert(format!("refs/tags/{name}"), Change::create(head));
            summary.push_str(&format!("\n创建本地轻量标签 {name}"));
        }
        if !self.refs.values().any(Change::moves) {
            return Err(invalid("目标基线已经包含当前提交，无需快进"));
        }
        summary.push_str("\n保留源分支，当前工作树仍停留在源分支。不会创建合并提交。");
        self.summary = summary;
        Ok(())
    }

    fn transaction(&self) -> Vec<u8> {
        let mut input = String::from("start\0");
        for (full, change) in &self.refs {
            match &change.old {
                Some(old) if old == &change.new => {
                    input.push_str(&format!("verify {full}\0{old}\0"))
                }
                Some(old) => input.push_str(&format!("update {full}\0{}\0{old}\0", change.new)),
                None => input.push_str(&format!("create {full}\0{}\0", change.new)),
            }
        }
        input.push_str("prepare\0commit\0");
        input.into_bytes()
    }
}

impl Operations<'_> {
    pub fn gitflow_preview(&self, state: &FlowState, action: FlowAction) -> Result<FlowPlan> {
        self.guarded(|| self.prepare_flow(state, &action))
    }
    fn prepare_flow(&self, state: &FlowState, action: &FlowAction) -> Result<FlowPlan> {
        if &state.owner != self.repo || self.gitflow_state()? != *state {
            return Err(invalid("Git Flow 配置或仓库归属已变化，请刷新后重新预览"));
        }
        let head = self
            .repo
            .head
            .as_deref()
            .ok_or_else(|| invalid("需要已有提交"))?;
        let guard = self.flow_guard()?;
        let mut plan = FlowPlan {
            state: state.clone(),
            action: action.clone(),
            guard,
            refs: BTreeMap::new(),
            files: None,
            switch: None,
            summary: String::new(),
        };
        plan.refs.insert(
            format!("refs/heads/{}", state.branch()),
            Change::verify(head),
        );
        match action {
            FlowAction::Configure(config) => plan.configure(self, config, head)?,
            FlowAction::Start { kind, name, base } => plan.start(self, *kind, name, base, head)?,
            FlowAction::Finish => plan.finish(self, head)?,
        }
        plan.summary
            .push_str("\n仅操作本地引用，不抓取、不推送，不自动同步上游。");
        self.check_snapshot()?;
        Ok(plan)
    }
    pub fn gitflow_execute(&self, expected: &FlowPlan) -> Result<String> {
        self.guarded(|| {
            if self.prepare_flow(&expected.state, &expected.action)? != *expected {
                return Err(invalid(
                    "引用、工作树或索引已变化，请重新预览 Git Flow 操作",
                ));
            }
            let pending = if let FlowAction::Configure(config) = &expected.action {
                Some(self.pending_flow_settings(&expected.state, config)?)
            } else {
                None
            };
            if self.flow_guard()? != expected.guard
                || self.checkout_ids()? != expected.state.ids
                || self.gitflow_state()? != expected.state
            {
                return Err(invalid("执行前工作树或本地设置发生变化"));
            }
            self.check_idle()?;
            if let Some((name, id)) = &expected.switch {
                for (full, change) in &expected.refs {
                    if let Some(before) = &change.old
                        && &self.checkout_ref(full)?.0 != before
                    {
                        return Err(invalid("检出前起点或当前分支已移动，请重新预览"));
                    }
                }
                let mut cmd = self.repo.command("switch");
                cmd.env("GIT_NO_REPLACE_OBJECTS", "1").args([
                    "--no-guess",
                    "--no-track",
                    "--no-recurse-submodules",
                    "--no-overwrite-ignore",
                    "--create",
                    name,
                    "--",
                    id,
                ]);
                self.write_checkout(&mut cmd).map_err(|e| {
                    if e.kind == revgrove_git::ErrorKind::Cancelled {
                        e
                    } else {
                        invalid(format!(
                            "创建或切换未完整成功，请刷新核对分支及文件。{}",
                            e.message
                        ))
                    }
                })?;
                let fresh = self
                    .repo
                    .git()
                    .open(&self.repo.root, &CancelToken::new())
                    .map_err(|_| invalid("Git 已执行，无法核实检出结果，请刷新核对"))?;
                if fresh.branch.as_ref() != Some(name)
                    || fresh.head.as_ref() != Some(id)
                    || fresh.git_dir != self.repo.git_dir
                {
                    return Err(invalid(
                        "Git 已执行，检出结果与预览不同，请刷新核对分支和工作树",
                    ));
                }
                if let Some(files) = &expected.files {
                    files.verify_materialized(self)?;
                }
                return Ok(format!("已创建并切换到本地分支 {name}"));
            }
            let mut cmd = self.repo.command("update-ref");
            cmd.args([
                "--no-deref",
                "-m",
                "RevGrove local Git Flow",
                "--stdin",
                "-z",
            ]);
            self.write(&mut cmd, Some(&expected.transaction()), "")
                .map_err(|mut err| {
                    if err.kind != revgrove_git::ErrorKind::Cancelled {
                        err.message =
                            format!("本地引用事务未完成，请刷新核对分支和标签。{}", err.message);
                    }
                    err
                })?;
            if let Some(file) = pending {
                file.commit().map_err(|_| {
                    invalid("引用步骤已执行，但配置未完整保存。请刷新核对基线分支与本地设置。")
                })?;
            }
            let cancel = CancelToken::new();
            let verify = Operations::new(self.repo, &cancel);
            for (full, change) in &expected.refs {
                let result = if let Some(tag) = full.strip_prefix("refs/tags/") {
                    verify.worktree_tag(tag)
                } else {
                    verify.checkout_ref(full)
                };
                if !result.is_ok_and(|(oid, _)| oid == change.new) {
                    return Err(invalid("Git 已执行，部分引用与预览不符，请刷新核对"));
                }
            }
            if let FlowAction::Configure(config) = &expected.action {
                if !Operations::new(self.repo, &cancel)
                    .gitflow_state()
                    .is_ok_and(|s| s.initialized && &s.config == config)
                {
                    return Err(invalid(
                        "已执行配置写入，但回读不一致。请刷新核对基线分支及本地设置。",
                    ));
                }
                Ok("已保存本仓 Git Flow 配置，未切换分支".into())
            } else {
                Ok("已结束本地 Git Flow 流程，源分支和当前工作树已保留".into())
            }
        })
    }
}
