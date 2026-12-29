//! A double click authorizes creating one new branch at the displayed commit.
//! Never turn it into a switch to, or a reset of, an existing branch.
use super::{Operations, ReferenceAction, invalid, tracking::Mapping};
use crate::DeleteBranchesPlan;
use revgrove_git::{CancelToken, ErrorKind, FileIdentity, Result, run_operation};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutoBranch {
    /// A full refs/remotes/... name and its tip in the displayed snapshot.
    Remote { reference: String, oid: String },
    /// A full SHA-1 or SHA-256 commit ID from the graph.
    Commit { oid: String },
}

#[derive(PartialEq, Eq)]
struct Creation {
    ids: [FileIdentity; 3],
    name: String,
    oid: String,
    // Effective config may contain credentials. Do not log this plan.
    upstream: Option<(String, Mapping)>,
}

impl Operations<'_> {
    /// No confirmation or automatic stash. Only a clean checkout may switch.
    pub fn auto_branch(&self, target: AutoBranch) -> Result<String> {
        self.guarded(|| {
            if self.repo.bare {
                return Err(invalid("自动创建分支需要可用的工作树"));
            }
            let head = self
                .repo
                .head
                .as_deref()
                .ok_or_else(|| invalid("当前工作树还没有提交"))?;
            let plan = self.prepare_auto(&target)?;
            // A dirty first observation vetoes switching even if another tool
            // clears it while the reference checks are running.
            let files = if self.has_local_changes()? {
                None
            } else {
                Some(self.inspect_switch(head, &plan.oid)?)
            };
            if self.prepare_auto(&target)? != plan {
                return Err(invalid("工作树、远程跟踪分支或映射已变化，请刷新后重试"));
            }
            let mut switching = false;
            if let Some(files) = files
                && !self.has_local_changes()?
            {
                if self.inspect_switch(head, &plan.oid)? != files {
                    return Err(invalid("工作区文件或索引已变化，请刷新后重试"));
                }
                switching = !self.has_local_changes()?;
            }
            if let Some((reference, _)) = &plan.upstream
                && self.checkout_ref(reference)?.0 != plan.oid
            {
                return Err(invalid("远程跟踪分支的提交已变化，请刷新后重试"));
            }
            self.check_snapshot()?;
            self.reset_idle()?;
            if self.checkout_ids()? != plan.ids {
                return Err(invalid("工作树已被替换，请刷新"));
            }
            self.create_auto(&plan, switching)
        })
    }

    fn has_local_changes(&self) -> Result<bool> {
        // Do not inherit status.showUntrackedFiles or submodule.*.ignore.
        let mut status = self.repo.command("status");
        status.env("GIT_ALLOW_PROTOCOL", "").args([
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ]);
        Ok(!run_operation(&mut status, None, self.cancel)?.is_empty())
    }

    fn prepare_auto(&self, target: &AutoBranch) -> Result<Creation> {
        self.reset_idle()?;
        let ids = self.checkout_ids()?;
        if let Some(branch) = &self.repo.branch {
            let mut cmd = self.repo.command("symbolic-ref");
            if run_operation(
                cmd.args(["--quiet", "--no-recurse", "HEAD"]),
                None,
                self.cancel,
            )?
            .trim_ascii_end()
                != format!("refs/heads/{branch}").as_bytes()
            {
                return Err(invalid("HEAD 未直接指向当前本地分支"));
            }
        } else {
            self.require_direct_ref("HEAD")?;
        }
        let (name, oid, upstream) = match target {
            AutoBranch::Remote { reference, oid } => {
                let remote = reference
                    .strip_prefix("refs/remotes/")
                    .filter(|s| !s.contains(['\0', '\r', '\n']))
                    .ok_or_else(|| invalid("请选择完整的远程跟踪分支引用"))?;
                let mut check = self.repo.command("check-ref-format");
                run_operation(check.arg(reference), None, self.cancel)?;
                if self.repo.common_dir.join("config.lock").try_exists()? {
                    return Err(invalid("仓库配置已锁定，无法设置上游"));
                }
                let mapping = self.tracking_mapping(remote)?;
                if !self.checkout_ref(reference)?.0.eq_ignore_ascii_case(oid) {
                    return Err(invalid("远程跟踪分支的提交已变化，请刷新后重试"));
                }
                (
                    mapping.branch.clone(),
                    oid.to_ascii_lowercase(),
                    Some((reference.clone(), mapping)),
                )
            }
            AutoBranch::Commit { oid } => {
                let oid = oid.to_ascii_lowercase();
                let prefix = oid.get(..12).ok_or_else(|| invalid("请指定完整提交 ID"))?;
                (format!("head-{prefix}"), oid, None)
            }
        };
        if DeleteBranchesPlan::protected(&name) {
            return Err(invalid("不能在本机恢复分支目录内自动创建分支"));
        }
        self.require_unoccupied(&name)?;
        self.prepare_reference(&ReferenceAction::CreateBranch {
            name: name.clone(),
            target: oid.clone(),
        })?;
        Ok(Creation {
            ids,
            name,
            oid,
            upstream,
        })
    }

    fn create_auto(&self, plan: &Creation, switching: bool) -> Result<String> {
        // A single non-force Git command. In particular, a late collision
        // cannot fall through to checking out an existing local branch.
        let mut cmd = self.checkout_command(switching, true);
        let start = if let Some((reference, _)) = &plan.upstream {
            cmd.arg("--track=direct");
            reference
        } else {
            cmd.arg("--no-track");
            &plan.oid
        };
        if switching {
            cmd.args(["--create", &plan.name, "--", start]);
        } else {
            cmd.args(["--", &plan.name, start]);
        }
        self.write(&mut cmd, None, "")
            .and_then(|_| self.verify_auto(plan, switching))
            .map_err(|mut error| {
                if error.kind != ErrorKind::Cancelled {
                    error.message = format!(
                        "Git 操作未完整成功。可能已创建本地分支 {} 或切换工作树，请刷新核对，未自动回退。{}",
                        plan.name, error.message
                    );
                }
                error
            })?;
        let mut message = if switching {
            format!("已创建并切换到本地分支 {}", plan.name)
        } else {
            format!(
                "已创建本地分支 {}，工作区有未提交改动，未切换分支",
                plan.name
            )
        };
        if let Some((_, mapping)) = &plan.upstream {
            message.push_str(&format!("。上游为 {}/{}", mapping.origin, plan.name));
        }
        Ok(message)
    }

    fn verify_auto(&self, plan: &Creation, switching: bool) -> Result<()> {
        let cancel = CancelToken::new();
        let fresh = self.repo.git().open(&self.repo.root, &cancel)?;
        let ops = Operations::new(&fresh, &cancel);
        if !fresh.same_checkout(self.repo)
            || ops.checkout_ids()? != plan.ids
            || (switching
                && (fresh.head.as_ref() != Some(&plan.oid)
                    || fresh.branch.as_ref() != Some(&plan.name)))
            || (!switching && fresh != *self.repo)
        {
            return Err(invalid("当前工作树、分支或提交与预期不同"));
        }
        let (id, upstream) = ops.checkout_ref(&format!("refs/heads/{}", plan.name))?;
        if id != plan.oid {
            return Err(invalid("新分支未指向所选提交"));
        }
        if let Some((reference, mapping)) = &plan.upstream {
            let settings = ops.branch_settings(&plan.name)?;
            let matches = |field: &str, expected: &str| {
                let key = format!("branch.{}.{field}\n", plan.name);
                settings
                    .iter()
                    .filter_map(|row| row.strip_prefix(key.as_bytes()))
                    .eq([expected.as_bytes()])
            };
            if upstream != *reference
                || ops.checkout_ref(reference)?.0 != plan.oid
                || !matches("remote", &mapping.origin)
                || !matches("merge", &format!("refs/heads/{}", plan.name))
            {
                return Err(invalid("新分支的上游与所选远程跟踪分支不一致"));
            }
        } else if !upstream.is_empty() {
            return Err(invalid("新分支存在意外的上游配置"));
        }
        Ok(())
    }
}
