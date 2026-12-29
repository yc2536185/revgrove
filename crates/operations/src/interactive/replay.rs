//! Append a reviewed linear group without installing a sequencer in the
//! source repository. Ordering comes from the original commit objects.
use super::{
    Identity, MAX_MESSAGE_BYTES, Operations, Original, Pack, ResetMode, ResetPlan, Result, Trial,
    invalid, run_operation, source,
};
use revgrove_git::ErrorKind;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

pub const MAX_REPLAY: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayKind {
    Pick,
    Revert,
}

impl ReplayKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pick => "批量拣选",
            Self::Revert => "批量还原",
        }
    }
    fn code(self) -> &'static str {
        match self {
            Self::Pick => "PICK",
            Self::Revert => "REVERT",
        }
    }
}

pub struct ReplayItem {
    pub source: String,
    pub result: String,
    pub author: String,
    pub message: String,
}

pub struct ReplayPlan {
    kind: ReplayKind,
    reset: ResetPlan,
    committer: Identity,
    outputs: Vec<ReplayItem>,
    duplicates: usize,
    pack: Pack,
    confirmation: String,
}

impl ReplayPlan {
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
    pub fn affected(&self) -> &[PathBuf] {
        self.reset.affected()
    }
    pub fn commits(&self) -> &[ReplayItem] {
        &self.outputs
    }
    pub fn confirmation(&self) -> &str {
        &self.confirmation
    }
    pub fn duplicates(&self) -> usize {
        self.duplicates
    }
    pub fn kind(&self) -> ReplayKind {
        self.kind
    }
}

impl Operations<'_> {
    fn linear_selection(&self, ids: &[String], width: usize) -> Result<Vec<Original>> {
        let mut distinct = BTreeSet::new();
        for id in ids {
            if id.len() != width || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(invalid("请使用同一仓库中的完整提交 ID"));
            }
            distinct.insert(id.to_ascii_lowercase());
            if distinct.len() > MAX_REPLAY {
                return Err(invalid("单次最多选择 64 条提交"));
            }
        }
        if distinct.len() < 2 {
            return Err(invalid("去重后不足两条提交，请使用单项操作"));
        }
        let keys = distinct.iter().map(String::as_str).collect::<Vec<_>>();
        let objects = self.repo.objects(&keys, self.cancel)?;
        let mut entries = BTreeMap::new();
        for (id, object) in keys.into_iter().zip(objects) {
            let object = object
                .filter(|o| o.kind == "commit" && o.id == id)
                .ok_or_else(|| invalid("选择中有本地缺失的提交或非提交对象"))?;
            let row = source::decode_original(object).map_err(|mut error| {
                error.message = format!("来源 {} · {}", &id[..10], error.message);
                error
            })?;
            if row.signed {
                return Err(invalid(format!(
                    "提交 {} 已签名，不会静默移除签名",
                    &id[..10]
                )));
            }
            if row.parent.len() != width || !row.parent.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(invalid("无法核实原提交的父链"));
            }
            entries.insert(id, row);
        }
        let parents = entries
            .values()
            .map(|c| c.parent.as_str())
            .collect::<BTreeSet<_>>();
        let tips = entries
            .keys()
            .copied()
            .filter(|oid| !parents.contains(oid))
            .collect::<Vec<_>>();
        let [tip] = tips.as_slice() else {
            return Err(invalid(
                "请选择一段连续的单父提交，不能跨越分叉或缺少中间提交",
            ));
        };
        let mut next = tip.to_string();
        let mut ordered = Vec::new();
        while let Some(row) = entries.remove(next.as_str()) {
            next = row.parent.clone();
            ordered.push(row);
        }
        if !entries.is_empty() || ordered.len() != distinct.len() {
            return Err(invalid("所选提交不在同一段连续的父链上"));
        }
        ordered.reverse();
        Ok(ordered)
    }

    fn selection_identity(&self) -> Result<Identity> {
        let identity = self.append_policy(false)?;
        if !self.repo.status(self.cancel)?.is_empty() {
            return Err(invalid("批量重放要求干净的工作区和暂存区，请先保存修改"));
        }
        Ok(identity)
    }

    fn validate_selection_head(
        &self,
        kind: ReplayKind,
        rows: &[Original],
        head: &str,
    ) -> Result<()> {
        let id = match kind {
            ReplayKind::Pick => &rows[0].id,
            ReplayKind::Revert => &rows[rows.len() - 1].id,
        };
        let mut cmd = self.repo.command("merge-base");
        cmd.env("GIT_NO_REPLACE_OBJECTS", "1")
            .args(["--is-ancestor", id, head]);
        let included = match run_operation(&mut cmd, None, self.cancel) {
            Ok(_) => true,
            Err(e) if e.kind == ErrorKind::Git && e.code == Some(1) => false,
            Err(e) => return Err(e),
        };
        match (kind, included) {
            (ReplayKind::Pick, true) => Err(invalid(format!(
                "来源 {} 已在当前分支历史中，请移除已包含的提交",
                &id[..10]
            ))),
            (ReplayKind::Revert, false) => Err(invalid(format!(
                "来源 {} 不在当前分支历史中，不能批量还原",
                &id[..10]
            ))),
            _ => Ok(()),
        }
    }

    pub fn preview_replay(&self, kind: ReplayKind, ids: &[String]) -> Result<ReplayPlan> {
        self.guarded(|| {
            let committer = self.selection_identity()?;
            let head = self
                .repo
                .head
                .as_deref()
                .ok_or_else(|| invalid("需要已有提交的当前分支"))?;
            let mut rows = self.linear_selection(ids, head.len())?;
            self.validate_selection_head(kind, &rows, head)?;
            if kind == ReplayKind::Revert {
                rows.reverse();
            }
            let mut current = head.to_owned();
            let tree = run_operation(
                self.repo.command("rev-parse").args([
                    "--verify",
                    "--end-of-options",
                    &format!("{head}^{{tree}}"),
                ]),
                None,
                self.cancel,
            )?;
            let mut current_tree = std::str::from_utf8(tree.trim_ascii_end())
                .map_err(|_| invalid("无法核对起始树"))?
                .to_owned();
            let trial = Trial::new(self.repo, self.cancel)?;
            let mut outputs = Vec::with_capacity(rows.len());
            for (index, row) in rows.iter().enumerate() {
                let step = format!("第 {} 步 · 来源 {}", index + 1, &row.id[..10]);
                let subject = row.message.lines().next().unwrap_or_default();
                let (base, theirs, author, message) = match kind {
                    ReplayKind::Pick => (
                        &row.parent,
                        &row.id,
                        &row.identity,
                        format!(
                            "{}\n\n(cherry picked from commit {})\n",
                            row.message.trim_end_matches(['\n', '\r']),
                            row.id
                        ),
                    ),
                    ReplayKind::Revert => (
                        &row.id,
                        &row.parent,
                        &committer,
                        format!("Revert \"{subject}\"\n\nThis reverts commit {}.\n", row.id),
                    ),
                };
                if message.len() > MAX_MESSAGE_BYTES {
                    return Err(invalid(format!("{step} · 新提交说明超过 64 KiB")));
                }
                let tree = trial
                    .replay_tree(base, &current, theirs, self.cancel)
                    .map_err(|mut e| {
                        e.message = format!("{step} · {}", e.message);
                        e
                    })?;
                if tree == current_tree {
                    return Err(invalid(format!(
                        "{step} · 修改已存在或重放结果为空，整组未发布"
                    )));
                }
                let result =
                    trial.commit(&tree, &current, author, &committer, &message, self.cancel)?;
                current = result.clone();
                current_tree = tree;
                outputs.push(ReplayItem {
                    source: row.id.clone(),
                    result,
                    author: format!("{} <{}>", author.name(), author.email()),
                    message,
                });
            }
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| invalid("不能生成恢复分支名称"))?
                .as_nanos();
            let recovery = format!(
                "revgrove/recovery/{}-{}-{now}",
                kind.code().to_lowercase(),
                &head[..10]
            );
            let reset =
                self.plan_reset_visible(&current, ResetMode::Keep, &recovery, false, Some(&trial))?;
            let pack = trial.pack(head, &current, self.cancel)?;
            let confirmation = format!("{} {} {}", kind.code(), outputs.len(), &current[..10]);
            let duplicates = ids.len() - outputs.len();
            Ok(ReplayPlan {
                kind,
                reset,
                committer,
                outputs,
                duplicates,
                pack,
                confirmation,
            })
        })
    }

    pub fn confirm_replay(&self, plan: &ReplayPlan, approval: &str) -> Result<String> {
        self.guarded(|| {
            if approval != plan.confirmation() {
                return Err(invalid("确认文本与预演结果不一致"));
            }
            self.publish_append(&plan.reset, &plan.pack, || {
                let identity = self.selection_identity()?;
                if identity.name() != plan.committer.name()
                    || identity.email() != plan.committer.email()
                {
                    return Err(invalid("提交者身份已变化，请重新预演"));
                }
                Ok(())
            })?;
            Ok(format!(
                "已{} {} 条提交。原版本保留在 {}。",
                plan.kind.label(),
                plan.outputs.len(),
                plan.recovery_branch()
            ))
        })
    }
}
