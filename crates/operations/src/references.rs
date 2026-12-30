//! Local references are always addressed in their full namespace. Branch
//! operations normally use git branch for config and reflog maintenance.
//! An unconfigured head-<id> with a duplicate local tip can instead be
//! removed in a transaction that verifies both full object IDs.
use super::{Operations, invalid};
use revgrove_git::{ErrorKind, FileIdentity, Repository, Result, run_operation};
use std::{fmt, path::PathBuf};

#[path = "references/batch.rs"]
mod batch;
pub use batch::{BranchObservation, DeleteBranchesPlan, DeleteBranchesReport};
#[path = "references/review.rs"]
mod review;
pub use review::{RefReviewAction, RefReviewPlan, ReviewedRef};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReferenceAction {
    CreateBranch {
        name: String,
        target: String,
    },
    RenameBranch {
        from: String,
        to: String,
    },
    DeleteBranch {
        name: String,
    },
    /// None creates a lightweight tag. A message creates an annotated tag.
    CreateTag {
        name: String,
        target: String,
        message: Option<String>,
    },
    DeleteTag {
        name: String,
    },
}

#[derive(Clone, PartialEq, Eq)]
struct Record {
    name: String,
    object: String,
    kind: String,
    peeled: String,
    upstream: String,
    checkout: Option<PathBuf>,
}

fn graph_branch_at(name: &str, oid: &str) -> bool {
    matches!(oid.len(), 40 | 64)
        && oid.bytes().all(|b| b.is_ascii_hexdigit())
        && name.strip_prefix("head-") == oid.get(..12)
}

#[derive(Clone, PartialEq, Eq)]
pub struct ReferencePlan {
    action: ReferenceAction,
    owner: Repository,
    ids: [FileIdentity; 3],
    selected: Option<Record>,
    upstream: Option<Record>,
    retained: Option<review::RetainedHead>,
    // May contain personal descriptions. Compare without logging the values.
    branch_settings: Vec<Vec<u8>>,
    summary: String,
}

impl fmt::Debug for ReferencePlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReferencePlan")
            .field("summary", &self.summary)
            .finish_non_exhaustive()
    }
}

impl ReferencePlan {
    pub fn action(&self) -> &ReferenceAction {
        &self.action
    }
    pub fn summary(&self) -> &str {
        &self.summary
    }
}

impl Operations<'_> {
    pub fn reference_preview(&self, action: ReferenceAction) -> Result<ReferencePlan> {
        self.guarded(|| self.prepare_reference(&action))
    }

    pub fn reference_execute(&self, shown: &ReferencePlan) -> Result<String> {
        self.guarded(|| {
            if let Some(retained) = &shown.retained {
                return self.delete_retained_head(shown, retained);
            }
            if shown.owner != *self.repo || &self.prepare_reference(&shown.action)? != shown {
                return Err(invalid("仓库、引用或合并状态已变化，请重新预览"));
            }
            match &shown.action {
                ReferenceAction::CreateBranch { name, target } => {
                    let mut cmd = self.repo.command("branch");
                    self.write(
                        cmd.args(["--no-track", "--", name, target]),
                        None,
                        "已在指定提交创建本地分支",
                    )
                }
                ReferenceAction::RenameBranch { from, to } => {
                    let mut cmd = self.repo.command("branch");
                    self.write(
                        cmd.args(["--move", "--", from, to]),
                        None,
                        "已重命名本地分支",
                    )
                }
                ReferenceAction::DeleteBranch { name } => {
                    let mut cmd = self.repo.command("branch");
                    self.write(
                        cmd.args(["--delete", "--", name]),
                        None,
                        "已删除已合并的本地分支",
                    )
                }
                ReferenceAction::CreateTag {
                    name,
                    target,
                    message,
                } => {
                    let mut cmd = self.repo.command("tag");
                    if message.is_some() {
                        cmd.args(["--annotate", "--file=-", "--cleanup=whitespace"]);
                    }
                    cmd.args(["--", name, target]);
                    self.write(
                        &mut cmd,
                        message.as_ref().map(|s| s.as_bytes()),
                        "已创建本地标签",
                    )
                }
                ReferenceAction::DeleteTag { .. } => {
                    let selected = shown
                        .selected
                        .as_ref()
                        .ok_or_else(|| invalid("缺少标签预览"))?;
                    let mut cmd = self.repo.command("update-ref");
                    self.write(
                        cmd.args(["--no-deref", "-d", &selected.name, &selected.object]),
                        None,
                        "已删除本地标签",
                    )
                }
            }
        })
    }

    pub(super) fn prepare_reference(&self, action: &ReferenceAction) -> Result<ReferencePlan> {
        self.prepare_reference_inner(action, false)
    }

    fn prepare_reference_inner(
        &self,
        action: &ReferenceAction,
        heads_locked: bool,
    ) -> Result<ReferencePlan> {
        self.check_idle()?;
        let mut plan = ReferencePlan {
            action: action.clone(),
            owner: self.repo.clone(),
            ids: self.checkout_ids()?,
            selected: None,
            upstream: None,
            retained: None,
            branch_settings: Vec::new(),
            summary: String::new(),
        };
        match action {
            ReferenceAction::CreateBranch { name, target } => {
                self.checked_short_name(name)?;
                self.ensure_vacant(&format!("refs/heads/{name}"))?;
                if !self.branch_settings(name)?.is_empty() {
                    return Err(invalid("该分支名已有遗留配置，请选择其他名称"));
                }
                self.require_commit(target)?;
                plan.summary = format!(
                    "创建本地分支 {name}\n起始提交 {target}\n保留当前分支和工作区，不设置上游。"
                );
            }
            ReferenceAction::RenameBranch { from, to } => {
                let branch = self.mutable_branch(from, true)?;
                self.checked_short_name(to)?;
                self.ensure_vacant(&format!("refs/heads/{to}"))?;
                if !self.branch_settings(to)?.is_empty() {
                    return Err(invalid("目标分支名已有遗留配置，不能覆盖"));
                }
                plan.branch_settings = self.branch_settings(from)?;
                plan.summary = format!(
                    "重命名本地分支 {from} → {to}\n保留提交 {}\n不修改远程分支",
                    branch.object
                );
                plan.selected = Some(branch);
            }
            ReferenceAction::DeleteBranch { name } => {
                let branch = self.mutable_branch(name, false)?;
                let head = self
                    .repo
                    .head
                    .as_deref()
                    .ok_or_else(|| invalid("没有当前提交可用于合并检查"))?;
                if !self.merged_into(&branch.object, head)? {
                    if !branch.upstream.is_empty()
                        || !graph_branch_at(name, &branch.object)
                        || !self.branch_settings(name)?.is_empty()
                    {
                        return Err(invalid(
                            "分支尚未合并至当前提交，不能安全删除。请先确认并合并需要保留的提交。",
                        ));
                    }
                    let retained = self.review_retained_head(name, &branch.object, heads_locked)?;
                    plan.summary = format!(
                        "删除临时分支 {name}？\n{}\n此提交未合入当前分支，但本地分支 {} 也指向同一提交。\n仅删除临时分支和它的引用日志，保留该提交和其他工作树。",
                        branch.object, retained.keeper
                    );
                    plan.selected = Some(branch);
                    plan.retained = Some(retained);
                    return Ok(plan);
                }
                if !branch.upstream.is_empty() {
                    let upstream = self
                        .record(&branch.upstream)?
                        .ok_or_else(|| invalid("上游引用不存在，无法验证是否已合并"))?;
                    self.require_merged(&branch.object, &upstream.object)?;
                    plan.upstream = Some(upstream);
                }
                plan.branch_settings = self.branch_settings(name)?;
                plan.summary = format!(
                    "删除本地分支 {name}？\n{}\n已合并至当前提交 {head}。\n将移除分支名、分支配置和引用日志，无法直接撤销。不会删除远程分支。",
                    branch.object
                );
                plan.selected = Some(branch);
            }
            ReferenceAction::CreateTag {
                name,
                target,
                message,
            } => {
                self.check_tag_name(name)?;
                self.ensure_vacant(&format!("refs/tags/{name}"))?;
                self.require_commit(target)?;
                let signed = self.signing_required("tag.gpgSign")?
                    || (message.is_some() && self.signing_required("tag.forceSignAnnotated")?);
                let kind = match message {
                    Some(text) if text.contains('\0') || text.trim().is_empty() => {
                        return Err(invalid("请输入有效的附注标签说明"));
                    }
                    Some(_) if signed => "签名附注标签（使用 Git 配置的签名程序）",
                    Some(_) => "附注标签",
                    None if signed => {
                        return Err(invalid("已启用标签签名，请改为附注标签并填写说明"));
                    }
                    None => "轻量标签",
                };
                plan.summary = format!("创建本地{kind} {name}\n目标提交 {target}\n不会发布到远程");
            }
            ReferenceAction::DeleteTag { name } => {
                self.check_tag_name(name)?;
                let tag = self
                    .record(&format!("refs/tags/{name}"))?
                    .ok_or_else(|| invalid("找不到指定的本地标签"))?;
                let target = if tag.peeled.is_empty() {
                    String::new()
                } else {
                    format!("\n指向 {}", tag.peeled)
                };
                plan.summary = format!(
                    "删除本地标签 {name}？\n对象 {} {}{target}\n将移除本地引用，附注或签名可能无法找回。无法直接撤销，不会删除远程标签。",
                    tag.kind, tag.object
                );
                plan.selected = Some(tag);
            }
        }
        Ok(plan)
    }

    pub(super) fn checkout_ids(&self) -> Result<[FileIdentity; 3]> {
        Ok([
            FileIdentity::read(&self.repo.root)?,
            FileIdentity::read(&self.repo.git_dir)?,
            FileIdentity::read(&self.repo.common_dir)?,
        ])
    }

    /// Require full IDs, including for SHA-256 repos. A tag object, prefix or
    /// revision expression must never be substituted for a selected commit.
    pub(super) fn require_commit(&self, id: &str) -> Result<()> {
        self.require_visible_commit(id, None)
    }

    pub(super) fn require_visible_commit(
        &self,
        id: &str,
        trial: Option<&revgrove_git::rewrite::Trial>,
    ) -> Result<()> {
        if !matches!(id.len(), 40 | 64) || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid("请指定完整提交 ID"));
        }
        let mut check = self.repo.command("rev-parse");
        if let Some(trial) = trial {
            trial.expose_to(&mut check)?;
        }
        check
            .args(["--verify", "--end-of-options"])
            .arg(format!("{id}^{{commit}}"));
        let bytes = run_operation(&mut check, None, self.cancel)?;
        if !bytes.trim_ascii_end().eq_ignore_ascii_case(id.as_bytes()) {
            return Err(invalid("请选择仓库中实际存在的完整提交 ID"));
        }
        Ok(())
    }

    pub(super) fn checked_short_name(&self, name: &str) -> Result<()> {
        if name.starts_with("refs/") || matches!(name, "@" | "HEAD") {
            return Err(invalid("请指定明确的本地短分支名"));
        }
        self.check_branch(name)
    }

    fn check_tag_name(&self, name: &str) -> Result<()> {
        if name.is_empty()
            || name.starts_with('-')
            || name.starts_with("refs/")
            || matches!(name, "HEAD" | "@")
            || name.contains('\0')
        {
            return Err(invalid("无效的标签名称"));
        }
        let mut check = self.repo.command("check-ref-format");
        run_operation(check.arg(format!("refs/tags/{name}")), None, self.cancel)?;
        self.require_direct_ref(&format!("refs/tags/{name}"))
    }

    /// for-each-ref omits dangling aliases. Creating a tag or branch under
    /// such a name can otherwise create the alias target in another namespace.
    pub(super) fn require_direct_ref(&self, name: &str) -> Result<()> {
        let mut cmd = self.repo.command("symbolic-ref");
        match run_operation(
            cmd.args(["--quiet", "--no-recurse", "--", name]),
            None,
            self.cancel,
        ) {
            Ok(_) => Err(invalid("不能通过符号引用间接修改其他引用")),
            Err(e) if e.kind == ErrorKind::Git && e.code == Some(1) => Ok(()),
            Err(e) => Err(e),
        }
    }

    fn signing_required(&self, name: &str) -> Result<bool> {
        let mut cmd = self.repo.command("config");
        match run_operation(
            cmd.args(["--type=bool", "--default=false", "--get", name]),
            None,
            self.cancel,
        )?
        .as_slice()
        {
            b"true\n" => Ok(true),
            b"false\n" => Ok(false),
            _ => Err(invalid("无法读取 Git 标签签名配置")),
        }
    }

    fn mutable_branch(&self, name: &str, rename: bool) -> Result<Record> {
        self.checked_short_name(name)?;
        let selected = self
            .record(&format!("refs/heads/{name}"))?
            .ok_or_else(|| invalid("找不到指定的本地分支"))?;
        if selected.kind != "commit" {
            return Err(invalid("本地分支没有指向提交"));
        }
        let current = self.repo.branch.as_deref() == Some(name);
        if current && !rename {
            return Err(invalid("不能删除当前分支，请先切换到其他本地分支"));
        }
        let trees = self.repo.worktrees(self.cancel)?;
        if let Some(tree) = trees.iter().find(|tree| {
            tree.branch.as_deref() == Some(name) && (!current || tree.path != self.repo.root)
        }) {
            return Err(invalid(format!(
                "分支由其他工作树占用 {}",
                tree.path.display()
            )));
        }
        if selected
            .checkout
            .as_ref()
            .is_some_and(|path| !current || *path != self.repo.root)
        {
            return Err(invalid("其他工作树正在使用该分支"));
        }
        Ok(selected)
    }

    fn require_merged(&self, object: &str, target: &str) -> Result<()> {
        if !self.merged_into(object, target)? {
            return Err(invalid(
                "分支尚未合并至当前提交或已配置的上游，禁止强制删除",
            ));
        }
        Ok(())
    }

    fn merged_into(&self, object: &str, target: &str) -> Result<bool> {
        let mut cmd = self.repo.command("merge-base");
        cmd.env("GIT_NO_REPLACE_OBJECTS", "1");
        match run_operation(
            cmd.args(["--is-ancestor", object, target]),
            None,
            self.cancel,
        ) {
            Ok(_) => Ok(true),
            Err(e) if e.kind == ErrorKind::Git && e.code == Some(1) => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn ensure_vacant(&self, full: &str) -> Result<()> {
        self.check_ref_availability(full, None)
    }

    pub(super) fn check_ref_availability(&self, full: &str, graph_oid: Option<&str>) -> Result<()> {
        let namespace = if full.starts_with("refs/heads/") {
            "refs/heads/"
        } else {
            "refs/tags/"
        };
        let mut cmd = self.repo.command("for-each-ref");
        let data = run_operation(
            cmd.args(["--format=%(refname)%00%(objectname)", "--", namespace]),
            None,
            self.cancel,
        )?;
        let names = std::str::from_utf8(&data).map_err(|_| invalid("无法确认引用名"))?;
        let normalized = |name: &str| {
            if cfg!(windows) {
                name.to_lowercase()
            } else {
                name.to_owned()
            }
        };
        let wanted = normalized(full);
        for line in names.lines() {
            let (other, id) = line
                .split_once('\0')
                .ok_or_else(|| invalid("无法确认引用内容"))?;
            if graph_oid == Some(id) {
                return Err(invalid(
                    "该提交已有本地分支，请刷新后双击该分支。未创建临时分支。",
                ));
            }
            let other = normalized(other);
            if PathBuf::from(&other).starts_with(&wanted)
                || PathBuf::from(&wanted).starts_with(&other)
            {
                return Err(invalid("本地引用名已存在或与现有引用路径冲突"));
            }
        }
        Ok(())
    }

    fn record(&self, full_name: &str) -> Result<Option<Record>> {
        let mut cmd = self.repo.command("for-each-ref");
        cmd.args(["--format=%(refname)%00%(objectname)%00%(objecttype)%00%(*objectname)%00%(symref)%00%(upstream)%00%(worktreepath)", "--", full_name]);
        let data = run_operation(&mut cmd, None, self.cancel)?;
        let text = std::str::from_utf8(&data).map_err(|_| invalid("无法确认引用内容"))?;
        for line in text.lines() {
            let fields: Vec<_> = line.split('\0').collect();
            let [name, object, kind, peeled, symbolic, upstream, path] = fields.as_slice() else {
                return Err(invalid("引用信息不完整"));
            };
            if *name != full_name {
                continue;
            }
            if !symbolic.is_empty() {
                return Err(invalid("不能通过符号引用间接修改其他引用"));
            }
            return Ok(Some(Record {
                name: name.to_string(),
                object: object.to_string(),
                kind: kind.to_string(),
                peeled: peeled.to_string(),
                upstream: upstream.to_string(),
                checkout: (!path.is_empty()).then(|| PathBuf::from(path)),
            }));
        }
        Ok(None)
    }

    pub(super) fn checkout_ref(&self, full: &str) -> Result<(String, String)> {
        self.checkout_record(full, false)
    }

    /// Switching to an existing branch is unlike creating one. Require a
    /// byte-exact refs/heads/... record from Git, including its type, symref
    /// and worktree fields. A dangling alias or a shorthand cannot supply
    /// that record. Creation still checks even names Git omits from listings.
    pub(super) fn existing_checkout_ref(&self, name: &str) -> Result<(String, String)> {
        if name.is_empty()
            || name.starts_with('-')
            || name.starts_with("refs/")
            || matches!(name, "@" | "HEAD")
            || name.contains(['\0', '\n', '\r', '*', '?', '['])
            || name.contains("@{")
        {
            return Err(invalid("请指定明确的本地短分支名"));
        }
        self.checkout_record(&format!("refs/heads/{name}"), true)
    }

    fn checkout_record(&self, full: &str, unoccupied: bool) -> Result<(String, String)> {
        let reference = self
            .record(full)?
            .ok_or_else(|| invalid("找不到指定的分支"))?;
        if unoccupied && reference.checkout.is_some() {
            return Err(invalid("该分支已由工作树占用，请刷新"));
        }
        if reference.kind != "commit" {
            return Err(invalid("分支必须直接指向提交"));
        }
        Ok((reference.object, reference.upstream))
    }

    /// Bind the tag object as well as its commit. Replacing an annotated
    /// tag with a different message must invalidate a worktree preview.
    pub(super) fn worktree_tag(&self, name: &str) -> Result<(String, String)> {
        self.check_tag_name(name)?;
        let tag = self
            .record(&format!("refs/tags/{name}"))?
            .ok_or_else(|| invalid("找不到指定的本地标签"))?;
        let target = if tag.peeled.is_empty() {
            tag.object.clone()
        } else {
            tag.peeled
        };
        self.require_commit(&target)?;
        Ok((tag.object, target))
    }

    pub(super) fn branch_settings(&self, name: &str) -> Result<Vec<Vec<u8>>> {
        self.selected_settings(|branch| branch == name)
    }

    fn selected_settings(&self, keep: impl Fn(&str) -> bool) -> Result<Vec<Vec<u8>>> {
        let mut cmd = self.repo.command("config");
        let bytes = match run_operation(
            cmd.args(["--null", "--get-regexp", r"^branch\."]),
            None,
            self.cancel,
        ) {
            Ok(raw) => raw,
            Err(err) if err.kind == ErrorKind::Git && err.code == Some(1) => return Ok(Vec::new()),
            Err(err) => return Err(err),
        };
        Ok(bytes
            .split(|b| *b == 0)
            .filter(|record| {
                let key = record.split(|b| *b == b'\n').next().unwrap_or_default();
                key.strip_prefix(b"branch.")
                    .and_then(|k| k.rsplitn(2, |b| *b == b'.').nth(1))
                    .and_then(|name| std::str::from_utf8(name).ok())
                    .is_some_and(&keep)
            })
            .map(<[u8]>::to_vec)
            .collect())
    }
}
