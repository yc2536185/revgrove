//! Checked branch movement. A local recovery branch is created before moving
//! HEAD. The worktree-changing variant uses Git's --keep so that Git can
//! still reject a late local edit. This API deliberately has no --hard mode.
#[path = "reset_files.rs"]
mod files;
pub(super) use files::{Snapshot as CheckoutFiles, inspect_checkout, inspect_direct_checkout};

use super::{Operations, invalid};
use revgrove_git::rewrite::Trial;
use revgrove_git::{ErrorKind, FileIdentity, Repository, Result, run_operation};
use std::{
    fmt, fs,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ResetMode {
    #[default]
    Soft,
    Mixed,
    Keep,
}

impl ResetMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Soft => "仅移动分支（--soft）",
            Self::Mixed => "重置暂存区（--mixed）",
            Self::Keep => "还原干净工作区（--keep）",
        }
    }

    pub fn warning(self) -> &'static str {
        match self {
            Self::Soft => "保留暂存区和工作区的内容。相对新提交的暂存差异会变化。",
            Self::Mixed => {
                "将暂存区改为目标提交，工作区文件不变。若有仅保存在暂存区的内容，将拒绝执行。"
            }
            Self::Keep => {
                "同步暂存区和工作区到目标提交。Git --hard 可能覆盖本地内容。这里仅允许干净工作树，并使用 --keep 保护新编辑。"
            }
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct ResetPlan {
    owner: Repository,
    identity: [FileIdentity; 3],
    head_file: FileIdentity,
    orig_head: Option<(FileIdentity, Vec<u8>)>,
    mode: ResetMode,
    source: String,
    target: String,
    branch: String,
    recovery: String,
    files: files::Snapshot,
    published: Vec<u8>,
    summary: String,
}

impl fmt::Debug for ResetPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResetPlan")
            .field("mode", &self.mode)
            .field("source", &self.source)
            .field("target", &self.target)
            .field("paths", &self.affected().len())
            .finish_non_exhaustive()
    }
}

impl ResetPlan {
    pub(super) fn has_published_refs(&self) -> bool {
        !self.published.is_empty()
    }

    pub fn mode(&self) -> ResetMode {
        self.mode
    }
    pub fn source(&self) -> &str {
        &self.source
    }
    pub fn target(&self) -> &str {
        &self.target
    }
    pub fn branch(&self) -> &str {
        &self.branch
    }
    pub fn recovery_branch(&self) -> &str {
        &self.recovery
    }
    pub fn affected(&self) -> &[PathBuf] {
        &self.files.affected
    }
    pub fn summary(&self) -> &str {
        &self.summary
    }
    pub fn confirmation(&self) -> Option<&str> {
        (self.mode == ResetMode::Keep).then(|| &self.target[..10])
    }
}

impl Operations<'_> {
    pub fn reset_preview(&self, target: &str, mode: ResetMode) -> Result<ResetPlan> {
        self.guarded(|| {
            let head = self
                .repo
                .head
                .as_deref()
                .ok_or_else(|| invalid("当前分支尚无提交"))?;
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| invalid("无法生成恢复分支名"))?
                .as_nanos();
            let recovery = format!("revgrove/recovery/reset-{}-{now}", &head[..10]);
            self.plan_reset(target, mode, &recovery, false)
        })
    }

    /// The only writable entry point takes the exact proposal shown to the
    /// user. --keep additionally requires the user-entered target prefix.
    pub fn reset_execute(&self, plan: &ResetPlan, confirmation: &str) -> Result<String> {
        self.guarded(|| {
            if plan.owner != *self.repo {
                return Err(invalid("重置预览属于另一工作树或提交"));
            }
            if plan
                .confirmation()
                .is_some_and(|expected| confirmation != expected)
            {
                return Err(invalid("请输入目标提交 ID 的前 10 位以确认文件还原"));
            }
            if self.plan_reset(&plan.target, plan.mode, &plan.recovery, false)? != *plan {
                return Err(invalid("预览后分支、路径、文件或索引已变化，请重新核对"));
            }
            self.create_recovery_branch(plan, None)?;
            self.finish_reset(plan, None).map_err(|mut err| {
                err.message = format!(
                    "{}\n请核对本地恢复分支 {} 和原提交 {}。未自动删除恢复引用。",
                    err.message, plan.recovery, plan.source
                );
                err
            })
        })
    }

    pub(super) fn reset_command(
        &self,
        name: &str,
        trial: Option<&Trial>,
    ) -> Result<std::process::Command> {
        let Some(trial) = trial else {
            return Ok(self.repo.command(name));
        };
        // The isolated rewriter refuses repositories with active hooks.
        // An external process must not be able to install a new script
        // between the final policy check and the reference transaction.
        let mut command = self.repo.command("-c");
        command
            .arg(format!("core.hooksPath={}", trial.empty_hooks()?.display()))
            .arg(name)
            .env("GIT_EDITOR", ":")
            .env("GIT_SEQUENCE_EDITOR", ":")
            .env("GIT_NO_REPLACE_OBJECTS", "1");
        Ok(command)
    }

    pub(super) fn create_recovery_branch(
        &self,
        plan: &ResetPlan,
        trial: Option<&Trial>,
    ) -> Result<()> {
        // Git rejects a transaction that verifies both HEAD and its referent.
        // Check the symbolic destination immediately before and after this
        // transaction. Bind creation atomically to the direct branch's ID.
        let mut backup = self.reset_command("update-ref", trial)?;
        backup.args([
            "--stdin",
            "--no-deref",
            "--create-reflog",
            "-m",
            "RevGrove: before checked reset",
        ]);
        let commands = format!(
            "start\nverify refs/heads/{} {}\ncreate refs/heads/{} {}\nprepare\ncommit\n",
            plan.branch, plan.source, plan.recovery, plan.source
        );
        self.write(&mut backup, Some(commands.as_bytes()), "已建立恢复分支")?;
        Ok(())
    }

    pub(super) fn finish_reset(&self, plan: &ResetPlan, trial: Option<&Trial>) -> Result<String> {
        // The reference transaction may itself have run a hook. Repeat
        // the preflight before touching the branch, index or working tree.
        if self.plan_reset(&plan.target, plan.mode, &plan.recovery, true)? != *plan {
            return Err(invalid("建立恢复分支期间检测到外部修改，未重置"));
        }
        let mut reset = self.reset_command("reset", trial)?;
        reset
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .args(["--quiet", "--no-recurse-submodules"]);
        match plan.mode {
            ResetMode::Soft => reset.arg("--soft"),
            ResetMode::Mixed => reset.args(["--mixed", "--no-refresh"]),
            ResetMode::Keep => reset.arg("--keep"),
        };
        reset.arg(&plan.target).arg("--");
        self.write(
            &mut reset,
            None,
            &format!(
                "已重置 {}，原提交保留在本地分支 {}",
                plan.branch, plan.recovery
            ),
        )
    }

    fn plan_reset(
        &self,
        target: &str,
        mode: ResetMode,
        recovery: &str,
        created: bool,
    ) -> Result<ResetPlan> {
        self.plan_reset_visible(target, mode, recovery, created, None)
    }

    pub(super) fn plan_reset_visible(
        &self,
        target: &str,
        mode: ResetMode,
        recovery: &str,
        created: bool,
        trial: Option<&Trial>,
    ) -> Result<ResetPlan> {
        self.reset_idle()?;
        let repo = self.repo;
        let head = repo
            .head
            .as_ref()
            .ok_or_else(|| invalid("当前分支尚无提交"))?;
        let branch = repo
            .branch
            .as_ref()
            .ok_or_else(|| invalid("请先检出需要移动的本地分支"))?;
        if target.eq_ignore_ascii_case(head) {
            return Err(invalid("目标已经是当前 HEAD"));
        }
        if target.len() != head.len() {
            return Err(invalid("请选择完整的目标提交 ID"));
        }
        self.require_visible_commit(target, trial)?;
        let id = target.to_ascii_lowercase();
        let reference = format!("refs/heads/{branch}");
        let mut symbolic = repo.command("symbolic-ref");
        symbolic.args(["--quiet", "--no-recurse", "--", "HEAD"]);
        if run_operation(&mut symbolic, None, self.cancel)?.trim_ascii_end() != reference.as_bytes()
        {
            return Err(invalid("HEAD 未直接指向预览中的本地分支"));
        }
        self.require_direct_ref(&reference)?;
        self.require_direct_ref("ORIG_HEAD")?;
        let head_file = FileIdentity::single_file(&repo.git_dir.join("HEAD"))?;
        let orig_head = self.reset_original_head(head.len())?;
        if repo
            .worktrees(self.cancel)?
            .iter()
            .any(|t| t.branch.as_ref() == Some(branch) && t.path != repo.root)
        {
            return Err(invalid("同一分支正被另一工作树使用"));
        }
        let identity = self.checkout_ids()?;
        let files = files::inspect(self, mode, head, &id, trial)?;
        let mut refs = repo.command("for-each-ref");
        refs.arg(format!("--contains={head}")).args([
            "--sort=refname",
            "--format=%(refname)%00%(objectname)",
            "--",
            "refs/remotes",
            "refs/tags",
        ]);
        let published = run_operation(&mut refs, None, self.cancel)?;
        let known = published.iter().filter(|b| **b == b'\n').count();
        let mut summary = format!(
            "{}\n原提交  {head}\n目标提交  {id}\n{}\n将先创建本地恢复分支 {recovery}。该分支只保存原提交，不包含未提交的内容。",
            mode.label(),
            mode.warning()
        );
        if known > 0 {
            summary.push_str(&format!(
                "\n{known} 个本地远程跟踪引用或标签包含原提交。重置可能造成历史分叉，不会自动推送。"
            ));
        }
        self.check_recovery_ref(recovery, head, created)?;
        self.reset_idle()?;
        self.check_snapshot()?;
        if self.checkout_ids()? != identity {
            return Err(invalid("工作树目录已被替换，请重新预览"));
        }
        Ok(ResetPlan {
            owner: repo.clone(),
            identity,
            head_file,
            orig_head,
            mode,
            source: head.clone(),
            target: id,
            branch: branch.clone(),
            recovery: recovery.to_owned(),
            files,
            published,
            summary,
        })
    }

    // reset also replaces the checkout-local ORIG_HEAD. Refuse aliases,
    // non-reference contents, and a previous value changed after review.
    pub(super) fn reset_original_head(
        &self,
        width: usize,
    ) -> Result<Option<(FileIdentity, Vec<u8>)>> {
        let path = self.repo.git_dir.join("ORIG_HEAD");
        let meta = match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            result => result?,
        };
        if meta.permissions().readonly() || meta.len() > 128 {
            return Err(invalid("ORIG_HEAD 受保护或内容异常"));
        }
        let id = FileIdentity::single_file(&path)?;
        let bytes = fs::read(path)?;
        let value = bytes.trim_ascii_end();
        if value.len() != width || !value.iter().all(u8::is_ascii_hexdigit) {
            return Err(invalid("ORIG_HEAD 不是可验证的直接提交 ID"));
        }
        Ok(Some((id, bytes)))
    }

    pub(super) fn reset_idle(&self) -> Result<()> {
        if self.repo.bare {
            return Err(invalid("裸仓库不支持工作树重置"));
        }
        self.check_idle()?;
        for name in [
            "HEAD.lock",
            "ORIG_HEAD.lock",
            "REBASE_HEAD",
            "MERGE_AUTOSTASH",
            "BISECT_START",
            "SQUASH_MSG",
        ] {
            match fs::symlink_metadata(self.repo.git_dir.join(name)) {
                Ok(_) => return Err(invalid("存在进行中的 Git 操作或引用锁，请先处理")),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    fn check_recovery_ref(&self, name: &str, head: &str, created: bool) -> Result<()> {
        let full = format!("refs/heads/{name}");
        self.require_direct_ref(&full)?;
        let mut cmd = self.repo.command("show-ref");
        cmd.args([
            "--verify",
            if created { "--hash" } else { "--quiet" },
            "--",
            &full,
        ]);
        match run_operation(&mut cmd, None, self.cancel) {
            Ok(data) if created && data.trim_ascii_end() == head.as_bytes() => Ok(()),
            Err(e) if !created && e.kind == ErrorKind::Git && e.code == Some(1) => Ok(()),
            Ok(_) if !created => Err(invalid("恢复分支已存在，请重新预览")),
            _ => Err(invalid("无法核实本地恢复引用，请检查 Git 分支")),
        }
    }
}
