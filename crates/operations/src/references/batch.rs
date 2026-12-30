//! Preflight all selected local branches together. One native non-force
//! command lets Git handle per-branch configuration and reflog cleanup.
use super::{Operations, Record, ReferenceAction, ReferencePlan, graph_branch_at, invalid};
use revgrove_git::{CancelToken, ErrorKind, FileIdentity, Repository, Result, run_operation};
#[path = "batch/outcome.rs"]
mod outcome;
pub use outcome::{BranchObservation, DeleteBranchesReport};
use std::{
    collections::{BTreeMap, HashSet},
    fmt,
};

#[derive(PartialEq, Eq)]
pub struct DeleteBranchesPlan {
    single: Option<Box<ReferencePlan>>,
    owner: Repository,
    ids: [FileIdentity; 3],
    targets: Vec<(String, String)>,
    upstreams: Vec<(String, Record)>,
    settings: Vec<Vec<u8>>,
    summary: String,
}
impl DeleteBranchesPlan {
    pub const MAX_TARGETS: usize = 256;
    pub fn protected(name: &str) -> bool {
        // Never offer a backup branch from either application for bulk deletion.
        ["revgrove/recovery/", "sourcegit/recovery/"]
            .iter()
            .any(|prefix| {
                name.get(..prefix.len())
                    .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
            })
    }
    pub fn summary(&self) -> &str {
        &self.summary
    }
    pub fn targets(&self) -> &[(String, String)] {
        &self.targets
    }
}
impl fmt::Debug for DeleteBranchesPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeleteBranchesPlan")
            .field("count", &self.targets.len())
            .finish_non_exhaustive()
    }
}

impl Operations<'_> {
    pub fn delete_branches_preview(
        &self,
        targets: &[(String, String)],
    ) -> Result<DeleteBranchesPlan> {
        self.guarded(|| self.prepare_branches(targets))
    }

    fn prepare_branches(&self, targets: &[(String, String)]) -> Result<DeleteBranchesPlan> {
        self.check_idle()?;
        let head = self
            .repo
            .head
            .as_deref()
            .ok_or_else(|| invalid("当前没有可用于合并检查的提交"))?;
        if targets.is_empty() {
            return Err(invalid("请先选择本地分支"));
        }
        if targets.len() > DeleteBranchesPlan::MAX_TARGETS
            || targets
                .iter()
                .map(|(name, _)| name.encode_utf16().count() + 3)
                .sum::<usize>()
                > 24_000
        {
            return Err(invalid(
                "一次最多核对 256 个本地分支，名称总长度过大时请分批处理",
            ));
        }
        if self.repo.common_dir.join("config.lock").try_exists()? {
            return Err(invalid("本地配置已锁定，请等待其他 Git 操作完成后重新预览"));
        }
        if targets
            .iter()
            .any(|(name, _)| DeleteBranchesPlan::protected(name))
        {
            return Err(invalid("本机恢复分支不参与批量删除"));
        }
        // Selecting a single graph branch in the manager must give the same
        // review as the row action. Never use an anchor another target in
        // the batch could delete, and bind the exact tip the user selected.
        if let [(name, oid)] = targets
            && graph_branch_at(name, oid)
        {
            let single =
                self.prepare_reference(&ReferenceAction::DeleteBranch { name: name.clone() })?;
            if single.selected.as_ref().is_none_or(|r| &r.object != oid) {
                return Err(invalid("临时分支已变化，请重新选择"));
            }
            if single.retained.is_some() {
                return Ok(DeleteBranchesPlan {
                    owner: self.repo.clone(),
                    ids: single.ids,
                    targets: targets.to_vec(),
                    upstreams: Vec::new(),
                    settings: Vec::new(),
                    summary: single.summary.clone(),
                    single: Some(Box::new(single)),
                });
            }
        }
        let mut requested = BTreeMap::new();
        for (name, oid) in targets {
            if name.is_empty()
                || name.starts_with('-')
                || name.starts_with("refs/")
                || matches!(name.as_str(), "HEAD" | "@")
                || requested.insert(name.as_str(), oid.as_str()).is_some()
            {
                return Err(invalid("存在重复或无效的本地分支名"));
            }
        }
        let normalize = |name: &str| {
            if cfg!(windows) {
                name.to_lowercase()
            } else {
                name.to_owned()
            }
        };
        let mut occupied = self
            .repo
            .worktrees(self.cancel)?
            .into_iter()
            .filter_map(|tree| tree.branch.map(|b| normalize(&b)))
            .collect::<HashSet<_>>();
        if let Some(name) = &self.repo.branch {
            occupied.insert(normalize(name));
        }
        if requested
            .keys()
            .any(|name| occupied.contains(&normalize(name)))
        {
            return Err(invalid("当前分支或其他工作树已占用所选分支，未执行删除"));
        }

        let mut refs = self.repo.command("for-each-ref");
        refs.env("GIT_NO_REPLACE_OBJECTS", "1")
            .arg(format!("--merged={head}"))
            .args(["--sort=refname","--format=%(refname)%00%(objectname)%00%(objecttype)%00%(symref)%00%(upstream)%00%(worktreepath)", "--","refs/heads/"]);
        let data = run_operation(&mut refs, None, self.cancel)?;
        let text = std::str::from_utf8(&data).map_err(|_| invalid("无法核对分支合并信息"))?;
        let mut confirmed = Vec::with_capacity(requested.len());
        let mut upstreams = Vec::new();
        for row in text.lines() {
            let fields: Vec<_> = row.split('\0').collect();
            let [full, oid, kind, alias, upstream, path] = fields.as_slice() else {
                return Err(invalid("本地分支记录不完整"));
            };
            let Some(name) = full.strip_prefix("refs/heads/") else {
                continue;
            };
            let Some(expected) = requested.get(name) else {
                continue;
            };
            if oid != expected || *kind != "commit" || !alias.is_empty() || !path.is_empty() {
                return Err(invalid(format!(
                    "分支 {name} 已改变、被占用或为符号引用，请重新选择"
                )));
            }
            if !upstream.is_empty() {
                let record = self.record(upstream)?.ok_or_else(|| {
                    invalid(format!("分支 {name} 的上游不存在，无法核实合并状态"))
                })?;
                self.require_merged(oid, &record.object)?;
                upstreams.push((name.to_owned(), record));
            }
            confirmed.push((name.to_owned(), oid.to_string()));
        }
        if confirmed.len() != requested.len() {
            return Err(invalid(
                "部分分支已消失或未合并至当前 HEAD，请先核对所选范围",
            ));
        }
        let settings = self.selected_settings(|name| requested.contains_key(name))?;
        let summary = format!(
            "删除 {} 个已合并的本地分支？\n已核实当前提交 {head} 和已设置的上游。\n将删除分支名、分支配置和引用日志，不会删除远程分支。\nGit 会逐项执行，失败时可能部分完成，无法自动撤销。",
            confirmed.len()
        );
        Ok(DeleteBranchesPlan {
            single: None,
            owner: self.repo.clone(),
            ids: self.checkout_ids()?,
            targets: confirmed,
            upstreams,
            settings,
            summary,
        })
    }

    pub fn delete_branches_execute(&self, plan: &DeleteBranchesPlan) -> Result<String> {
        self.delete_branches_with_report(plan).0
    }

    /// Keep the confirmation immutable. The report is a separate read of
    /// just the approved branch names, never a new list of delete targets.
    pub fn delete_branches_with_report(
        &self,
        plan: &DeleteBranchesPlan,
    ) -> (Result<String>, Option<DeleteBranchesReport>) {
        if let Some(single) = &plan.single {
            // reference_execute acquires the same common-directory guard.
            return (self.reference_execute(single), None);
        }
        let mut attempted = false;
        let mut report = None;
        let result = self.guarded(|| {
            if *self.repo != plan.owner || self.prepare_branches(&plan.targets)? != *plan {
                return Err(invalid("所选分支、上游或本地配置已变化，请重新预览"));
            }
            self.check_snapshot()?;
            self.check_idle()?;
            let mut cmd = self.repo.command("branch");
            cmd.env("GIT_NO_REPLACE_OBJECTS", "1")
                .args(["--delete", "--"])
                .args(plan.targets.iter().map(|(name, _)| name));
            let message = format!("已删除 {} 个已合并的本地分支", plan.targets.len());
            let result = self.write(&mut cmd, None, &message);
            if result
                .as_ref()
                .is_err_and(|e| e.kind == ErrorKind::Cancelled)
            {
                return result;
            }
            attempted = true;
            let after = self.observe_deletion(plan, &CancelToken::new(), true);
            if result.is_err() || !after.all_removed() {
                report = Some(after);
                return Err(invalid("无法确认全部删除操作已完成。请核对分支和本地配置，勿自动移除其他操作的锁文件。"));
            }
            Ok(message)
        });
        if !attempted
            && result
                .as_ref()
                .is_err_and(|err| err.kind != ErrorKind::Cancelled)
        {
            report = Some(self.observe_deletion(plan, self.cancel, false));
        }
        (result, report)
    }
}
