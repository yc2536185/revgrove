//! Mail import is an append-only history operation. No source-side git-am,
//! patch script, shell command or user-controlled arguments are executed.
//! Only a previously checked private pack can enter the publication path.
use super::{
    FileIdentity, Identity, Operations, Pack, ResetMode, ResetPlan, Result, Trial, invalid,
    run_operation,
};
use crate::discard::patch::read_bounded_patch;
use revgrove_git::{
    CancelToken, ErrorKind,
    rewrite::{MAILBOX_LIMIT, MailReplay},
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

pub struct MailPlan {
    source: PathBuf,
    file: FileIdentity,
    bytes: Arc<[u8]>,
    reset: ResetPlan,
    committer: Identity,
    outputs: Vec<MailReplay>,
    pack: Pack,
    confirmation: String,
}

impl MailPlan {
    pub fn source(&self) -> &Path {
        &self.source
    }
    pub fn byte_len(&self) -> usize {
        self.bytes.len()
    }
    pub fn commits(&self) -> &[MailReplay] {
        &self.outputs
    }
    pub fn branch(&self) -> &str {
        self.reset.branch()
    }
    pub fn original_head(&self) -> &str {
        self.reset.source()
    }
    pub fn target(&self) -> &str {
        self.reset.target()
    }
    pub fn recovery_branch(&self) -> &str {
        self.reset.recovery_branch()
    }
    pub fn committer(&self) -> &Identity {
        &self.committer
    }
    pub fn confirmation(&self) -> &str {
        &self.confirmation
    }
    pub fn affected(&self) -> &[PathBuf] {
        self.reset.affected()
    }
    fn verify_mail(&self) -> Result<()> {
        let (file, bytes) = read_bounded_patch(&self.source, MAILBOX_LIMIT)?;
        if file != self.file || bytes != self.bytes {
            return Err(invalid("邮件文件或文件身份已变化，请重新预演"));
        }
        Ok(())
    }
}

fn mailbox(path: &Path) -> Result<(FileIdentity, Arc<[u8]>)> {
    #[cfg(windows)]
    if !matches!(path.components().next(),Some(std::path::Component::Prefix(p))
        if matches!(p.kind(),std::path::Prefix::Disk(_)|std::path::Prefix::VerbatimDisk(_)))
    {
        return Err(invalid("邮件导入需要本地盘符上的绝对路径"));
    }
    if !path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("patch") || e.eq_ignore_ascii_case("mbox"))
    {
        return Err(invalid("请选择 .patch 或 .mbox 邮件文件"));
    }
    read_bounded_patch(path, MAILBOX_LIMIT)
}

impl Operations<'_> {
    pub(super) fn append_policy(&self, mail: bool) -> Result<Identity> {
        self.check_idle()?;
        if self.repo.bare || self.repo.head.is_none() || self.repo.branch.is_none() {
            return Err(invalid("请先检出已有提交的本地分支"));
        }
        let admin = &self.repo.common_dir;
        if admin.join("shallow").try_exists()?
            || admin.join("objects/info/alternates").try_exists()?
        {
            return Err(invalid("暂不支持浅克隆或共享的外部对象库"));
        }
        let mut config = self.repo.command("config");
        let policy = if mail {
            r"^(extensions\.partialclone|remote\..*\.promisor|core\.hookspath|core\.sparsecheckout|core\.splitindex|am\.gpgsign|core\.fsmonitorhookversion)$"
        } else {
            r"^(extensions\.partialclone|remote\..*\.promisor|core\.hookspath|core\.sparsecheckout|core\.splitindex|core\.fsmonitorhookversion)$"
        };
        config.args(["--name-only", "--get-regexp", policy]);
        match run_operation(&mut config, None, self.cancel) {
            Err(error) if error.kind == ErrorKind::Git && error.code == Some(1) => {}
            Err(error) => return Err(error),
            Ok(_) => {
                return Err(invalid(
                    "仓库配置含外部钩子、签名或部分检出策略，不能安全地批量重放",
                ));
            }
        }
        let hooks = admin.join("hooks");
        match fs::symlink_metadata(&hooks) {
            Ok(meta) if !meta.is_dir() || FileIdentity::read(&hooks).is_err() => {
                return Err(invalid("无法安全核实 Git 钩子目录"));
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        let hooks_to_check: &[&str] = if mail {
            &["applypatch-msg", "pre-applypatch", "post-applypatch"]
        } else {
            &["pre-merge-commit"]
        };
        for name in hooks_to_check {
            match fs::symlink_metadata(hooks.join(name)) {
                Ok(_) => return Err(invalid(format!("存在 {name} 钩子，请使用原生 Git 处理"))),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        let who = self.rewrite_policy()?;
        // A real developer identity must be explicit; do not substitute the
        // local machine's auto-detected username or invoke signing software.
        for (key, expected) in [("user.name", who.name()), ("user.email", who.email())] {
            let mut cmd = self.repo.command("config");
            cmd.args(["--get", key]);
            if run_operation(&mut cmd, None, self.cancel)
                .map_err(|_| invalid("请先配置本地开发者姓名和邮箱"))?
                .trim_ascii_end()
                != expected.as_bytes()
            {
                return Err(invalid("当前提交者与明确配置的 Git 身份不一致"));
            }
        }
        Ok(who)
    }

    pub fn preview_mail_import(&self, path: &Path) -> Result<MailPlan> {
        self.guarded(|| {
            let committer = self.append_policy(true)?;
            if !self.repo.status(self.cancel)?.is_empty() {
                return Err(invalid("导入前需要干净的暂存区和工作区"));
            }
            let (file, bytes) = mailbox(path)?;
            let base = self
                .repo
                .head
                .as_deref()
                .ok_or_else(|| invalid("当前分支没有提交"))?;
            let trial = Trial::new(self.repo, self.cancel)?;
            let outputs = trial.rehearse_mail(base, &bytes, &committer, self.cancel)?;
            let target = &outputs.last().ok_or_else(|| invalid("邮件中没有提交"))?.id;
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| invalid("无法生成恢复分支名"))?
                .as_nanos();
            let recovery = format!("revgrove/recovery/mail-{}-{now}", &base[..10]);
            let reset =
                self.plan_reset_visible(target, ResetMode::Keep, &recovery, false, Some(&trial))?;
            let pack = trial.pack(base, target, self.cancel)?;
            let confirmation = format!("AM {} {}", outputs.len(), &target[..10]);
            let plan = MailPlan {
                source: path.to_owned(),
                file,
                bytes,
                reset,
                committer,
                outputs,
                pack,
                confirmation,
            };
            plan.verify_mail()?;
            self.verify_mail_identity(&plan)?;
            Ok(plan)
        })
    }

    fn verify_mail_identity(&self, plan: &MailPlan) -> Result<()> {
        let now = self.append_policy(true)?;
        if plan.committer.name() != now.name() || plan.committer.email() != now.email() {
            return Err(invalid("本地开发者身份已变化，必须重新预演"));
        }
        Ok(())
    }

    pub fn confirm_mail_import(&self, plan: &MailPlan, approval: &str) -> Result<String> {
        self.guarded(|| {
            if approval != plan.confirmation() {
                return Err(invalid("请输入完整的邮件导入确认文本"));
            }
            self.publish_append(&plan.reset, &plan.pack, || {
                self.verify_mail_identity(plan)?;
                plan.verify_mail()
            })?;
            Ok(format!(
                "已在 {} 导入 {} 条提交。原版本保留在 {}。",
                plan.branch(),
                plan.outputs.len(),
                plan.recovery_branch()
            ))
        })
    }

    /// Shared by mail import and multi-selection replay. The source sees
    /// only the approved endpoint, never any partial sequence of commits.
    pub(super) fn publish_append(
        &self,
        reset: &ResetPlan,
        pack: &Pack,
        verify: impl Fn() -> Result<()>,
    ) -> Result<()> {
        if self.repo.head.as_deref() != Some(reset.source())
            || self.repo.branch.as_deref() != Some(reset.branch())
        {
            return Err(invalid("目标分支或 HEAD 已变化，请重新预演"));
        }
        let trial = Trial::new(self.repo, self.cancel)?;
        trial.restore(pack, self.cancel)?;
        let check = |created| {
            verify()?;
            if self.plan_reset_visible(
                reset.target(),
                ResetMode::Keep,
                reset.recovery_branch(),
                created,
                Some(&trial),
            )? != *reset
            {
                return Err(invalid("分支、暂存区、文件或引用已变化，未发布预演结果"));
            }
            Ok(())
        };
        check(false)?;
        self.create_recovery_branch(reset, Some(&trial))?;
        let publish = || {
            check(true)?;
            let mut import = self.reset_command("unpack-objects", Some(&trial))?;
            import.args(["--strict", "-q"]);
            self.write(&mut import, Some(pack.bytes()), "已导入预演对象")?;
            verify()?;
            self.finish_reset(reset, Some(&trial))?;
            let token = CancelToken::new();
            let after = self.repo.git().open(&self.repo.root, &token)?;
            if after.head.as_deref() != Some(reset.target())
                || after.branch.as_deref() != Some(reset.branch())
                || !after.status(&token)?.is_empty()
            {
                return Err(invalid("发布后检测到外部变化，请核对工作树和分支"));
            }
            Ok(())
        };
        publish().map_err(|mut error| {
            error.message = format!(
                "{}\n请核对原提交 {} 和恢复分支 {}。未自动清理恢复引用或覆盖其他改动。",
                error.message,
                reset.source(),
                reset.recovery_branch()
            );
            error
        })
    }
}
