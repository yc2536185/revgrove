//! A detached-looking graph branch is still a normal branch. Its name alone
//! never authorizes a deletion. Bind a separate local tip and every checkout
//! to the review, then require both object IDs in one Git transaction.
use super::{
    FileIdentity, Operations, Result, check_storage, checkout_guard, full_oid, invalid,
    run_operation, same_name,
};
use crate::references::{DeleteBranchesPlan, ReferencePlan};
use std::{fs, path::PathBuf};

#[derive(Clone, PartialEq, Eq)]
pub(in crate::references) struct RetainedHead {
    pub(in crate::references) keeper: String,
    checkouts: Vec<RegisteredHead>,
}

// Occupancy belongs to the common repository's own HEAD files. A copied
// worktree registry may still point at the source checkout via gitdir.
// Never follow those pointers to take locks in an unrelated repository.
#[derive(Clone, PartialEq, Eq)]
struct RegisteredHead {
    admin: PathBuf,
    identity: FileIdentity,
    head: String,
}

impl RegisteredHead {
    fn lock(&self) -> Result<checkout_guard::HeadLock> {
        checkout_guard::HeadLock::acquire(&self.admin, self.identity)
    }

    fn inspect(ops: &Operations<'_>, name: &str, locked: bool) -> Result<Vec<Self>> {
        let common = &ops.repo.common_dir;
        let registry = common.join("worktrees");
        let mut dirs = vec![common.clone()];
        if FileIdentity::directory_if_present(&registry)?.is_some() {
            for entry in fs::read_dir(&registry)? {
                ops.check_cancellation()?;
                dirs.push(entry?.path());
            }
        }
        dirs.sort();
        let mut result = Vec::with_capacity(dirs.len());
        for admin in dirs {
            ops.check_cancellation()?;
            let identity = FileIdentity::directory_if_present(&admin)?
                .ok_or_else(|| invalid("工作树管理目录已失联"))?;
            Operations::check_idle_dir(&admin)?;
            if (!locked && admin.join("HEAD.lock").try_exists()?)
                || admin.join("BISECT_START").try_exists()?
                || admin.join("REBASE_HEAD").try_exists()?
            {
                return Err(invalid("其他工作树有正在进行的操作，未删除分支"));
            }
            let path = admin.join("HEAD");
            let (file, info) = FileIdentity::single_file_info(&path)?;
            if info.len() > 8192 {
                return Err(invalid("无法核实工作树 HEAD"));
            }
            let raw = fs::read_to_string(&path)?;
            let head = raw.trim_end();
            if let Some(branch) = head.strip_prefix("ref: refs/heads/") {
                if branch.is_empty()
                    || branch.contains(['\n', '\r', '\0'])
                    || same_name(name, branch)
                {
                    return Err(invalid("工作树仍在使用该分支或 HEAD 无效"));
                }
            } else if !full_oid(head) {
                return Err(invalid("无法核实工作树 HEAD"));
            }
            if FileIdentity::single_file(&path)? != file {
                return Err(invalid("工作树 HEAD 已变化，请重新预览"));
            }
            result.push(Self {
                admin,
                identity,
                head: head.to_owned(),
            });
        }
        let current = FileIdentity::read(&ops.repo.git_dir)?;
        if !result.iter().any(|r| r.identity == current) {
            return Err(invalid("当前工作树不属于本仓库的工作树记录"));
        }
        Ok(result)
    }
}

impl Operations<'_> {
    pub(in crate::references) fn review_retained_head(
        &self,
        name: &str,
        oid: &str,
        locked: bool,
    ) -> Result<RetainedHead> {
        if !full_oid(oid) || self.repo.common_dir.join("config.lock").try_exists()? {
            return Err(invalid("无法核对临时分支或仓库配置，请刷新后重试"));
        }
        let mut cmd = self.repo.command("for-each-ref");
        cmd.env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_ALLOW_PROTOCOL", "")
            .args([
                "--points-at",
                oid,
                "--sort=refname",
                "--format=%(refname)%00%(objectname)%00%(objecttype)%00%(symref)",
                "--",
                "refs/heads/",
            ]);
        let bytes = run_operation(&mut cmd, None, self.cancel)?;
        let mut keeper = None;
        let target = format!("refs/heads/{name}");
        for line in std::str::from_utf8(&bytes)
            .map_err(|_| invalid("无法读取保留分支"))?
            .lines()
        {
            let mut fields = line.split('\0');
            let (Some(full), Some(id), Some(kind), Some(alias), None) = (
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
            ) else {
                return Err(invalid("本地引用信息不完整"));
            };
            if same_name(alias, &target) {
                return Err(invalid("另有符号引用依赖此分支，无法安全删除"));
            }
            if let Some(other) = full.strip_prefix("refs/heads/")
                && !same_name(name, other)
                && !DeleteBranchesPlan::protected(other)
                && id == oid
                && kind == "commit"
                && alias.is_empty()
            {
                keeper.get_or_insert(other);
            }
        }
        let keeper = keeper.ok_or_else(|| {
            invalid("临时分支尚未合并，且没有其他本地分支指向同一提交。请先保留该提交。")
        })?;
        checkout_guard::check_retained_head_hooks(self)?;
        for short in [name, keeper] {
            let full = format!("refs/heads/{short}");
            self.require_direct_ref(&full)?;
            check_storage(self.repo, &full)?;
        }
        Ok(RetainedHead {
            keeper: keeper.to_owned(),
            checkouts: RegisteredHead::inspect(self, name, locked)?,
        })
    }

    pub(in crate::references) fn delete_retained_head(
        &self,
        shown: &ReferencePlan,
        retained: &RetainedHead,
    ) -> Result<String> {
        if shown.owner != *self.repo || shown.ids != self.checkout_ids()? {
            return Err(invalid("仓库或工作树已被替换"));
        }
        let _locks = retained
            .checkouts
            .iter()
            .map(RegisteredHead::lock)
            .collect::<Result<Vec<_>>>()?;
        if self.prepare_reference_inner(&shown.action, true)? != *shown {
            return Err(invalid("临时分支、保留分支或工作树已变化，请重新预览"));
        }
        let branch = shown
            .selected
            .as_ref()
            .ok_or_else(|| invalid("缺少删除目标"))?;
        let commands = format!(
            "start\0verify refs/heads/{}\0{}\0delete {}\0{}\0prepare\0commit\0",
            retained.keeper, branch.object, branch.name, branch.object,
        );
        self.check_snapshot()?;
        checkout_guard::check_retained_head_hooks(self)?;
        let mut cmd = self.repo.command("update-ref");
        cmd.env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_ALLOW_PROTOCOL", "")
            .args([
                "-m",
                "RevGrove: remove duplicate graph branch",
                "--no-deref",
                "--stdin",
                "-z",
            ]);
        self.write(
            &mut cmd,
            Some(commands.as_bytes()),
            "已删除临时分支，同一提交仍由其他本地分支保留",
        )
    }
}
