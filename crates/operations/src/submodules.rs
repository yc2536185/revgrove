use super::{
    Operations, SubmoduleAction, SubmoduleEdit, SubmodulePlan, invalid,
    repository_settings::{
        atomic::{PendingFile, Stamp},
        config_command,
    },
};
use revgrove_git::{CancelToken, ErrorKind, Result, Submodule, SyncProgress, run_operation};

impl Operations<'_> {
    pub fn submodule_add_preview(
        &self,
        url: &str,
        relative: &str,
        branch: Option<&str>,
    ) -> Result<revgrove_git::SubmoduleAdd> {
        self.guarded(|| {
            self.check_idle()?;
            self.repo
                .preview_submodule_add(url, relative, branch, self.cancel)
        })
    }
    pub fn submodule_add_execute(
        &self,
        plan: &revgrove_git::SubmoduleAdd,
        progress: impl FnMut(SyncProgress),
    ) -> Result<String> {
        self.guarded(|| {
            self.check_idle()?;
            self.repo.apply_submodule_add(plan, self.cancel, progress)
        })
    }
    pub fn submodule_edit_preview(
        &self,
        item: &Submodule,
        url: Option<&str>,
        branch: Option<&str>,
    ) -> Result<SubmoduleEdit> {
        self.guarded(|| {
            self.check_idle()?;
            self.repo
                .preview_submodule_edit(item, url, branch, self.cancel)
        })
    }
    pub fn submodule_edit_execute(&self, plan: &SubmoduleEdit) -> Result<String> {
        self.guarded(|| {
            self.check_idle()?;
            plan.recheck(self.repo, self.cancel)?;
            let path = self.repo.root.join(".gitmodules");
            let stamp = Stamp::read(&path)?;
            let mut pending = PendingFile::begin(&path, Some(&stamp), true)?;
            let commit = CancelToken::new();
            for (key, value) in plan.edits() {
                let mut cmd = config_command(self);
                cmd.arg("--file")
                    .arg(pending.temporary_path())
                    .arg("--no-includes");
                if let Some(v) = value {
                    cmd.args(["--replace-all", "--", key, v]);
                } else {
                    cmd.args(["--unset-all", "--", key]);
                }
                run_operation(&mut cmd, None, &commit)
                    .map_err(|_| invalid("Git 未能生成新的子模块声明，已保留原文件"))?;
                pending.record_replacement()?;
            }
            for (key, value) in plan.edits() {
                let mut read = config_command(self);
                read.arg("--file").arg(pending.temporary_path()).args([
                    "--no-includes",
                    "--null",
                    "--get-all",
                    "--",
                    key,
                ]);
                let correct = match run_operation(&mut read, None, &commit) {
                    Ok(raw) => value
                        .as_deref()
                        .is_some_and(|v| raw.strip_suffix(&[0]) == Some(v.as_bytes())),
                    Err(e) => value.is_none() && e.kind == ErrorKind::Git && e.code == Some(1),
                };
                if !correct {
                    return Err(invalid("待提交的子模块声明与预览不同，已保留原文件"));
                }
            }
            self.check_snapshot()?;
            plan.recheck(self.repo, self.cancel)?;
            pending.commit()?;
            Ok("已更新 .gitmodules，尚未暂存。提交后可按需另行同步 URL。".into())
        })
    }
    pub fn submodule_preview(
        &self,
        item: &Submodule,
        action: SubmoduleAction,
    ) -> Result<SubmodulePlan> {
        self.guarded(|| {
            self.check_idle()?;
            self.repo.preview_submodule(item, action, self.cancel)
        })
    }

    pub fn submodule_execute(
        &self,
        plan: &SubmodulePlan,
        progress: impl FnMut(SyncProgress),
    ) -> Result<String> {
        self.guarded(|| {
            self.check_idle()?;
            self.repo.apply_submodule(plan, self.cancel, progress)
        })
    }
}
