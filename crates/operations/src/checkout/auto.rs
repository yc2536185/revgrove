//! A double click authorizes creating one new branch at the displayed commit.
//! Never turn it into a switch to, or a reset of, an existing branch.
use super::{
    CheckoutFiles, CheckoutStage, Operations, ReferenceAction, inspect_direct_checkout, invalid,
    parallel_reads, tracking::Mapping,
};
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
        self.measured_checkout("auto", |ops| ops.auto_branch_locked(&target))
    }

    fn auto_branch_locked(&self, target: &AutoBranch) -> Result<String> {
        if self.repo.bare {
            return Err(invalid("自动创建分支需要可用的工作树"));
        }
        let head = self
            .repo
            .head
            .as_deref()
            .ok_or_else(|| invalid("当前工作树还没有提交"))?;
        self.checkout_stage(CheckoutStage::References);
        self.reset_idle()?;
        let (plan, dirty) =
            parallel_reads(|| self.prepare_auto(target), || self.has_local_changes())?;
        self.checkout_stage(CheckoutStage::Status);
        // A dirty first observation always vetoes a switch. There is no
        // preview/confirmation gap here: use the same checked file pass as
        // a direct local switch, including the second path/identity capture.
        let files = if dirty {
            None
        } else if self.repo.branch.is_none() {
            // A detached HEAD must still be retained by a local ref.
            Some(self.inspect_switch(head, &plan.oid)?)
        } else {
            Some(inspect_direct_checkout(self, head, &plan.oid)?)
        };
        self.checkout_stage(CheckoutStage::Recheck);
        // Revalidate the name, config, occupancy and selected commit while
        // checking the attributes and file identities around the byte pass.
        // Neither read may authorize the write on its own.
        let ((current, parallel), ()) = parallel_reads(
            || {
                parallel_reads(
                    || self.prepare_auto(target),
                    || {
                        self.network_checkout_default(
                            files.as_ref().map_or(0, |s| s.affected.len()),
                        )
                    },
                )
            },
            || match &files {
                Some(snapshot) => snapshot.verify_auto_metadata(self, &plan.oid),
                None => Ok(()),
            },
        )?;
        if current != plan {
            return Err(invalid("工作树、远程跟踪分支或映射已变化，请刷新后重试"));
        }
        let ((), switching) = parallel_reads(
            || self.check_snapshot(),
            || {
                if let Some((reference, _)) = &plan.upstream
                    && self.checkout_ref(reference)?.0 != plan.oid
                {
                    return Err(invalid("远程跟踪分支的提交已变化，请刷新后重试"));
                }
                Ok(files.as_ref().is_some_and(|f| !f.checkout_dirty)
                    && !self.has_local_changes()?)
            },
        )?;
        self.checkout_stage(CheckoutStage::Switching);
        self.check_cancellation()?;
        self.reset_idle()?;
        if self.checkout_ids()? != plan.ids {
            return Err(invalid("工作树已被替换，请刷新"));
        }
        let checkout = files.as_ref().filter(|_| switching);
        if let Some(files) = checkout {
            files.verify_checkout_index(self)?;
        }
        self.create_auto(&plan, checkout, parallel)
    }

    fn has_local_changes(&self) -> Result<bool> {
        // Do not inherit status.showUntrackedFiles or submodule.*.ignore.
        let mut status = self.repo.command("status");
        status.env("GIT_ALLOW_PROTOCOL", "").args([
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=normal",
            "--ignore-submodules=none",
        ]);
        Ok(!run_operation(&mut status, None, self.cancel)?.is_empty())
    }

    fn check_auto_head(&self) -> Result<()> {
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
        Ok(())
    }

    fn prepare_auto(&self, target: &AutoBranch) -> Result<Creation> {
        self.reset_idle()?;
        let ids = self.switch_ids()?;
        if self.repo.checkout_identities() != Some(ids) {
            return Err(invalid("工作树已被替换，请刷新"));
        }
        let (reference, oid) = match target {
            AutoBranch::Remote { reference, oid } => (reference, oid),
            AutoBranch::Commit { oid } => {
                // No free-form branch name here: the entire input must be hex
                // and must resolve to this exact commit, not a tag or abbreviation.
                if !matches!(oid.len(), 40 | 64) || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(invalid("请指定完整提交 ID"));
                }
                let oid = oid.to_ascii_lowercase();
                let name = format!("head-{}", &oid[..12]);
                let full = format!("refs/heads/{name}");
                parallel_reads(
                    || self.check_auto_head(),
                    || {
                        parallel_reads(
                            || self.require_unoccupied(&name),
                            || self.require_commit(&oid),
                        )
                    },
                )?;
                let ((), ((), settings)) = parallel_reads(
                    || self.require_direct_ref(&full),
                    || {
                        parallel_reads(
                            || self.check_ref_availability(&full, Some(&oid)),
                            || self.branch_settings(&name),
                        )
                    },
                )?;
                if !settings.is_empty() {
                    return Err(invalid("临时分支名已有遗留配置，未创建分支"));
                }
                return Ok(Creation {
                    ids,
                    name,
                    oid,
                    upstream: None,
                });
            }
        };
        self.check_auto_head()?;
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
        let name = mapping.branch.clone();
        let oid = oid.to_ascii_lowercase();
        if DeleteBranchesPlan::protected(&name) {
            return Err(invalid("不能在本机恢复分支目录内自动创建分支"));
        }
        parallel_reads(
            || self.require_unoccupied(&name),
            || {
                self.prepare_reference(&ReferenceAction::CreateBranch {
                    name: name.clone(),
                    target: oid.clone(),
                })
            },
        )?;
        Ok(Creation {
            ids,
            name,
            oid,
            upstream: Some((reference.clone(), mapping)),
        })
    }

    fn create_auto(
        &self,
        plan: &Creation,
        checkout: Option<&CheckoutFiles>,
        parallel: bool,
    ) -> Result<String> {
        let switching = checkout.is_some();
        // A single non-force Git command. In particular, a late collision
        // cannot fall through to checking out an existing local branch.
        let mut cmd = self.checkout_command(switching, true, parallel);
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
        self.write_checkout(&mut cmd)
            .and_then(|_| {
                self.checkout_stage(CheckoutStage::Verify);
                parallel_reads(
                    || self.verify_auto(plan, switching),
                    || checkout.map_or(Ok(()), |f| f.verify_materialized(self)),
                ).map(|_| ())
            })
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
