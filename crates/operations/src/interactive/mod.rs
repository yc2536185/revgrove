//! Reviewed linear history rewriting. The editor never accepts executable
//! todo text. No Git rebase state is installed in the source checkout.
//! A dry run generates a content-addressed pack in a disposable bare repo.
mod build;
mod replay;
pub use replay::{MAX_REPLAY, ReplayItem, ReplayKind, ReplayPlan};
mod mail;
pub use mail::MailPlan;
mod source;

use super::{Operations, ResetMode, ResetPlan, invalid};
use revgrove_git::{
    FileIdentity, Repository, Result,
    rewrite::{Identity, Pack, Trial},
    run_operation,
};
use std::{
    fmt,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

pub const MAX_COMMITS: usize = 128;
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;

#[derive(Clone, PartialEq, Eq)]
pub struct Original {
    pub id: String,
    pub parent: String,
    pub author: String,
    pub email: String,
    pub message: String,
    pub empty: bool,
    pub signed: bool,
    tree: String,
    identity: Identity,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Range {
    repo: Repository,
    identities: [FileIdentity; 3],
    base: String,
    base_tree: String,
    originals: Vec<Original>,
}

impl fmt::Debug for Range {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Range")
            .field("base", &self.base)
            .field("count", &self.originals.len())
            .finish_non_exhaustive()
    }
}
impl Range {
    pub fn base(&self) -> &str {
        &self.base
    }
    pub fn head(&self) -> &str {
        self.repo.head.as_deref().unwrap_or_default()
    }
    pub fn branch(&self) -> &str {
        self.repo.branch.as_deref().unwrap_or_default()
    }
    pub fn commits(&self) -> &[Original] {
        &self.originals
    }
    pub fn steps(&self) -> Vec<Step> {
        self.originals
            .iter()
            .map(|row| Step {
                id: row.id.clone(),
                edit: Edit::Pick,
            })
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edit {
    Pick,
    Reword(String),
    Squash,
    Fixup,
    Drop,
}

impl Edit {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Pick => "保留",
            Self::Reword(_) => "改说明",
            Self::Squash => "合并说明",
            Self::Fixup => "仅合入修改",
            Self::Drop => "删除",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub id: String,
    pub edit: Edit,
}

#[derive(Clone)]
pub struct Output {
    pub id: String,
    pub parent: String,
    pub originals: Vec<String>,
    pub author: String,
    pub message: String,
    pub empty: bool,
    parent_tree: String,
    identity: Identity,
}

#[derive(Clone)]
pub struct Preview {
    reset: ResetPlan,
    committer: Identity,
    steps: Vec<Step>,
    outputs: Vec<Output>,
    pack: Pack,
    confirmation: String,
    summary: String,
}

impl fmt::Debug for Preview {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Preview")
            .field("before", &self.reset.source())
            .field("after", &self.reset.target())
            .field("commits", &self.outputs.len())
            .finish_non_exhaustive()
    }
}

impl Preview {
    pub fn original_head(&self) -> &str {
        self.reset.source()
    }
    pub fn target(&self) -> &str {
        self.reset.target()
    }
    pub fn recovery_branch(&self) -> &str {
        self.reset.recovery_branch()
    }
    pub fn affected(&self) -> &[PathBuf] {
        self.reset.affected()
    }
    pub fn steps(&self) -> &[Step] {
        &self.steps
    }
    pub fn outputs(&self) -> &[Output] {
        &self.outputs
    }
    pub fn confirmation(&self) -> &str {
        &self.confirmation
    }
    pub fn summary(&self) -> &str {
        &self.summary
    }
}

impl Operations<'_> {
    /// Rows are ordered oldest to newest. The selected base itself is kept.
    pub fn interactive_range(&self, base: &str) -> Result<Range> {
        self.guarded(|| self.read_range(base))
    }

    pub fn interactive_preview(&self, range: &Range, steps: &[Step]) -> Result<Preview> {
        self.guarded(|| self.build_interactive_preview(range, steps))
    }

    fn build_interactive_preview(&self, range: &Range, steps: &[Step]) -> Result<Preview> {
        if range.repo != *self.repo || range.identities != self.checkout_ids()? {
            return Err(invalid("基点、分支或工作树已变化，请重新选择"));
        }
        let committer = self.rewrite_policy()?;
        let trial = Trial::new(self.repo, self.cancel)?;
        let outputs = build::simulate(&trial, range, steps, &committer, self.cancel)?;
        let target = &outputs
            .last()
            .ok_or_else(|| invalid("不允许删除全部提交"))?
            .id;
        if target == range.head() {
            return Err(invalid("历史没有变化，请先调整提交或说明"));
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| invalid("无法生成恢复分支名"))?
            .as_nanos();
        let recovery = format!("revgrove/recovery/rebase-{}-{now}", &range.head()[..10]);
        let reset =
            self.plan_reset_visible(target, ResetMode::Keep, &recovery, false, Some(&trial))?;
        let pack = trial.pack(range.base(), target, self.cancel)?;
        let dropped = steps.iter().filter(|s| s.edit == Edit::Drop).count();
        let empty = outputs.iter().filter(|row| row.empty).count();
        let confirmation = if dropped == 0 {
            target[..10].to_owned()
        } else {
            format!("DROP {dropped} {}", &target[..10])
        };
        let mut summary = format!(
            "本地分支 {} · 基点 {}\n{} 条提交将整理为 {} 条，明确删除 {} 条，结果中空提交 {} 条。\n原 HEAD  {}\n新 HEAD  {target}\n恢复分支  {recovery}\n将按预览同步干净工作区，不会自动推送。",
            range.branch(),
            range.base(),
            steps.len(),
            outputs.len(),
            dropped,
            empty,
            range.head()
        );
        if reset.has_published_refs() {
            summary.push_str("\n本地远程跟踪引用或标签包含旧提交，改写可能造成分叉。");
        }
        Ok(Preview {
            reset,
            committer,
            steps: steps.to_vec(),
            outputs,
            pack,
            confirmation,
            summary,
        })
    }

    /// Reopen the frozen pack privately, verify the exact same checked
    /// transition, reserve the recovery ref, then publish those objects only.
    pub fn interactive_execute(&self, plan: &Preview, approval: &str) -> Result<String> {
        self.guarded(|| {
            if approval != plan.confirmation() {
                return Err(invalid("请输入完整的改写确认文本"));
            }
            if self.repo.head.as_deref() != Some(plan.original_head()) {
                return Err(invalid("HEAD 已变化，请重新预览"));
            }
            self.check_rewrite_identity(&plan.committer)?;
            let trial = Trial::new(self.repo, self.cancel)?;
            trial.restore(&plan.pack, self.cancel)?;
            if self.plan_reset_visible(
                plan.target(),
                ResetMode::Keep,
                plan.recovery_branch(),
                false,
                Some(&trial),
            )? != plan.reset
            {
                return Err(invalid("提交、文件、索引或引用已经变化，未执行改写"));
            }
            self.create_recovery_branch(&plan.reset, Some(&trial))?;
            self.publish_rewrite(&trial, plan).map_err(|mut err| {
                err.message = format!(
                    "{}\n请核对原提交 {} 和本地恢复分支 {}。没有自动删除引用或重试。",
                    err.message,
                    plan.original_head(),
                    plan.recovery_branch()
                );
                err
            })
        })
    }

    fn publish_rewrite(&self, trial: &Trial, plan: &Preview) -> Result<String> {
        self.check_rewrite_identity(&plan.committer)?;
        if self.plan_reset_visible(
            plan.target(),
            ResetMode::Keep,
            plan.recovery_branch(),
            true,
            Some(trial),
        )? != plan.reset
        {
            return Err(invalid("建立恢复分支期间检测到外部变化，已停止改写"));
        }
        let mut import = self.reset_command("unpack-objects", Some(trial))?;
        import.args(["--strict", "-q"]);
        self.write(&mut import, Some(plan.pack.bytes()), "已导入预览对象")?;
        self.check_rewrite_identity(&plan.committer)?;
        self.finish_reset(&plan.reset, Some(trial))?;
        Ok(format!(
            "已在本地整理 {} 条提交，原版本保留在 {}",
            plan.outputs.len(),
            plan.recovery_branch()
        ))
    }

    fn check_rewrite_identity(&self, expected: &Identity) -> Result<()> {
        let current = self.rewrite_policy()?;
        if current.name() != expected.name() || current.email() != expected.email() {
            return Err(invalid("提交者身份已变化，请重新核对"));
        }
        Ok(())
    }
}
