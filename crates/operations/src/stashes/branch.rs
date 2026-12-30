use super::{Operations, StashAction, StashPlan, invalid};
use crate::{ReferenceAction, worktree_for_branch};
use revgrove_git::{CancelToken, Result};
use std::{collections::BTreeSet, path::PathBuf};

impl Operations<'_> {
    pub(super) fn check_stash_branch(
        &self,
        name: &str,
        base: &str,
        paths: &mut BTreeSet<PathBuf>,
    ) -> Result<()> {
        let Some(head) = self.repo.head.as_deref() else {
            return Err(invalid("当前工作树没有提交"));
        };
        if self.repo.bare || self.repo.branch.is_none() {
            return Err(invalid("请先将当前提交保存在本地分支上，再恢复到新分支"));
        }
        // Reuse the local branch checks, including lingering settings,
        // aliases, case-folded name collisions and complete commit identity.
        self.prepare_reference(&ReferenceAction::CreateBranch {
            name: name.into(),
            target: base.into(),
        })?;
        if worktree_for_branch(&self.repo.worktrees(self.cancel)?, name).is_some() {
            return Err(invalid("其他工作树占用了该分支名"));
        }
        if head != base {
            paths.extend(self.changed_paths(head, base)?);
        }
        // A file currently tracked by HEAD can become untracked on the
        // original base. Check the real destination a second time there.
        self.check_stash_destinations(paths, &BTreeSet::new())
    }

    pub(super) fn create_stash_branch(&self, plan: &StashPlan, name: &str) -> Result<String> {
        let entry = plan.action.entry();
        let base = &entry.parents[0];
        let head = self
            .repo
            .head
            .as_deref()
            .ok_or_else(|| invalid("当前工作树没有提交"))?;
        let files = crate::reset::inspect_checkout(self, head, base)?;
        let mut cmd = self.repo.command("switch");
        cmd.args([
            "--no-guess",
            "--no-overwrite-ignore",
            "--no-recurse-submodules",
            "--no-track",
            "-c",
            name,
            "--",
            base,
        ]);
        // Do not use stash branch: it drops the original on success. Avoid
        // any automatic rollback of a branch or partial application.
        self.check_snapshot()?;
        files.verify_checkout_index(self)?;
        self.write_checkout(&mut cmd)?;
        let cancel = CancelToken::new();
        let apply = || {
            let fresh = self.repo.git().open(&self.repo.root, &cancel)?;
            let next = Operations::new(&fresh, &cancel);
            if fresh.branch.as_deref() != Some(name)
                || fresh.head.as_ref() != Some(base)
                || next.checkout_ids()? != plan.ids
            {
                return Err(invalid("切换后的仓库、分支或提交与预览不符"));
            }
            files.verify_materialized(self)?;
            let current = next.prepare_stash(&StashAction::Apply {
                entry: entry.clone(),
                restore_index: true,
            })?;
            if current.stack != plan.stack {
                return Err(invalid("储藏列表在切换期间发生变化"));
            }
            next.apply_stash(entry, true)
        };
        apply().map_err(|mut e| {
            e.message = format!(
                "分支 {name} 已创建。未删除原储藏，请先检查分支和工作区。{}",
                e.message
            );
            e
        })?;
        Ok(format!("已在新分支 {name} 恢复文件和暂存状态，保留原储藏"))
    }
}
