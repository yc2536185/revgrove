//! A stash selector changes whenever another checkout pushes or drops an
//! entry. Retain both the reflog selector and the immutable commit ID.
mod branch;
mod create;
mod recovery;
pub use create::{StashCreate, StashCreatePlan, StashScope};

use super::{Operations, invalid};
use revgrove_git::{CancelToken, FileIdentity, Repository, Result, run_operation};
use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StashEntry {
    pub selector: String,
    pub oid: String,
    pub timestamp: i64,
    pub message: String,
    /// Base, saved index, and optionally a snapshot of untracked files.
    pub parents: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StashAction {
    Apply {
        entry: StashEntry,
        restore_index: bool,
    },
    /// Applies the snapshot and leaves the reflog intact. A subsequent
    /// deletion always requires its own preview and separate confirmation.
    ApplyThenReview {
        entry: StashEntry,
    },
    Restore {
        entry: StashEntry,
    },
    Branch {
        entry: StashEntry,
        name: String,
    },
    Drop {
        entry: StashEntry,
    },
}

impl StashAction {
    pub fn entry(&self) -> &StashEntry {
        match self {
            Self::Apply { entry, .. }
            | Self::ApplyThenReview { entry }
            | Self::Restore { entry }
            | Self::Branch { entry, .. }
            | Self::Drop { entry } => entry,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StashPlan {
    action: StashAction,
    owner: Repository,
    ids: [FileIdentity; 3],
    stack: Vec<StashEntry>,
    backed_up: bool,
    affected: Vec<PathBuf>,
    summary: String,
}

impl StashPlan {
    pub fn action(&self) -> &StashAction {
        &self.action
    }
    pub fn summary(&self) -> &str {
        &self.summary
    }
    /// Union of paths in the saved index, working copy and untracked snapshot.
    pub fn affected(&self) -> &[PathBuf] {
        &self.affected
    }
}

impl Operations<'_> {
    pub fn stashes(&self) -> Result<Vec<StashEntry>> {
        let mut cmd = self.repo.command("stash");
        cmd.args([
            "list",
            "--no-show-signature",
            "--no-color",
            "--no-patch",
            "--no-notes",
            "--encoding=UTF-8",
            "-z",
            "--format=%gD%x00%H%x00%gs%x00%ct%x00%P",
        ]);
        parse_stashes(&run_operation(&mut cmd, None, self.cancel)?)
    }

    pub fn stash_preview(&self, action: StashAction) -> Result<StashPlan> {
        self.guarded(|| self.prepare_stash(&action))
    }

    pub fn stash_execute(&self, confirmed: &StashPlan) -> Result<String> {
        self.guarded(|| {
            if confirmed.owner != *self.repo || &self.prepare_stash(&confirmed.action)? != confirmed
            {
                return Err(invalid("储藏列表或当前仓库已变化，请重新预览"));
            }
            let entry = confirmed.action.entry();
            if !matches!(confirmed.action, StashAction::Restore { .. }) {
                // Native stash drop requires a selector. Verify the slot
                // again after the potentially expensive file checks.
                let selector = format!("refs/{}", entry.selector);
                let mut check = self.repo.command("rev-parse");
                let actual = run_operation(
                    check.args(["--verify", "--end-of-options", &selector]),
                    None,
                    self.cancel,
                )?;
                if actual.trim_ascii_end() != entry.oid.as_bytes() {
                    return Err(invalid("储藏编号已变化，已停止操作"));
                }
            }
            self.check_idle()?;
            self.require_direct_ref("refs/stash")?;
            if self.stashes()? != confirmed.stack {
                return Err(invalid("其他工作树可能已更改储藏列表，请刷新后重新预览"));
            }
            match &confirmed.action {
                StashAction::Apply { restore_index, .. } => self.apply_stash(entry, *restore_index),
                StashAction::ApplyThenReview { .. } => {
                    self.keep_stash_commit(entry)?;
                    self.apply_stash(entry, true)
                }
                StashAction::Branch { name, .. } => self.create_stash_branch(confirmed, name),
                StashAction::Restore { .. } => self.store_stash(confirmed),
                StashAction::Drop { .. } => {
                    let mut cmd = self.repo.command("stash");
                    cmd.args(["drop", "--", &format!("refs/{}", entry.selector)]);
                    let message = self.write(&mut cmd, None, "已删除指定的本地储藏")?;
                    let actual = Operations::new(self.repo, &CancelToken::new()).stashes()?;
                    let remaining = confirmed
                        .stack
                        .iter()
                        .filter(|item| item.selector != entry.selector)
                        .map(|item| &item.oid);
                    if !actual.iter().map(|item| &item.oid).eq(remaining) {
                        return Err(invalid("Git 已执行删除，储藏列表另有变化，请刷新核对"));
                    }
                    Ok(message)
                }
            }
        })
    }

    fn apply_stash(&self, entry: &StashEntry, restore_index: bool) -> Result<String> {
        let mut cmd = self.repo.command("-c");
        let flag = if restore_index {
            "--index"
        } else {
            "--no-index"
        };
        cmd.args([
            "submodule.recurse=false",
            "stash",
            "apply",
            flag,
            "--",
            &entry.oid,
        ]);
        self.write(&mut cmd, None, "已应用储藏，原储藏仍然保留")
            .map_err(|mut error| {
                if error.kind != revgrove_git::ErrorKind::Cancelled {
                    error.message = format!(
                        "应用未完整成功，请刷新并检查工作区、暂存区及冲突。{}",
                        error.message
                    );
                }
                error
            })
    }

    fn prepare_stash(&self, action: &StashAction) -> Result<StashPlan> {
        self.check_idle()?;
        self.require_direct_ref("refs/stash")?;
        let entries = self.stashes()?;
        let entry = action.entry();
        if matches!(action, StashAction::Restore { .. }) {
            if self.resolve_stash_source(&entry.selector)? != *entry {
                return Err(invalid("储藏来源已变化，请重新预览"));
            }
            if entries.iter().any(|e| e.oid == entry.oid) {
                return Err(invalid("储藏列表已包含该提交"));
            }
        } else if !entries.contains(entry) {
            return Err(invalid("储藏编号、提交或描述已变化，请刷新后重新选择"));
        }
        let [base, index, rest @ ..] = entry.parents.as_slice() else {
            return Err(invalid("储藏缺少原始提交或索引快照"));
        };
        if rest.len() > 1 {
            return Err(invalid("无法识别储藏结构"));
        }
        let mut paths = self.changed_paths(base, &entry.oid)?;
        paths.extend(self.changed_paths(base, index)?);
        let mut untracked = BTreeSet::new();
        if let Some(extra) = rest.first() {
            let mut cmd = self.repo.command("ls-tree");
            let list = run_operation(
                cmd.args(["-r", "--name-only", "-z", extra, "--"]),
                None,
                self.cancel,
            )?;
            untracked = path_set(&list)?;
            paths.extend(untracked.iter().cloned());
        }
        let count = paths.len();
        let label = format!("{} · {}\n{}", entry.selector, entry.oid, entry.message);
        let backed_up = matches!(
            action,
            StashAction::ApplyThenReview { .. } | StashAction::Drop { .. }
        ) && self.has_stash_backup(entry)?;
        let summary = match action {
            StashAction::Apply { restore_index, .. } => {
                self.check_apply(base, &paths, &untracked)?;
                let method = if *restore_index {
                    "同时恢复暂存状态"
                } else {
                    "应用到工作区"
                };
                format!("应用储藏 {label}\n{method}，涉及 {count} 个路径。原储藏会保留。")
            }
            StashAction::ApplyThenReview { .. } => {
                self.check_apply(base, &paths, &untracked)?;
                format!(
                    "应用储藏 {label}\n恢复文件和暂存状态，涉及 {count} 个路径。保留原储藏和本地恢复引用。\n这不是原子 Pop。成功后可以独立预览删除，仍需再次确认。\n恢复引用  {}",
                    entry.recovery_ref()
                )
            }
            StashAction::Restore { .. } => format!(
                "从现有提交恢复储藏\n{label}\n将此提交重新加入共享储藏列表首位，涉及 {count} 个路径。\n保留来源引用，工作区和暂存区保持原样。"
            ),
            StashAction::Branch { name, .. } => {
                self.check_stash_branch(name, base, &mut paths)?;
                format!(
                    "从储藏原始提交 {base} 创建并切换到 {name}\n{label}\n恢复工作区和暂存状态。储藏涉及 {count} 个路径，含分支切换共 {} 个路径。\n保留原储藏。若应用中止，新分支和已写入的文件可能保留，请先检查工作区。",
                    paths.len()
                )
            }
            StashAction::Drop { .. } => {
                let warning = if backed_up {
                    format!("保留本地恢复引用  {}", entry.recovery_ref())
                } else {
                    "删除后无法直接撤销。".to_owned()
                };
                format!(
                    "删除本地储藏 {}？\n{}\n{}\n涉及 {count} 个路径。所有工作树共享此储藏。不会应用其中的文件。\n{warning}\n请勿同时在其他客户端修改储藏，Git 按编号删除。",
                    entry.selector, entry.oid, entry.message
                )
            }
        };
        Ok(StashPlan {
            action: action.clone(),
            owner: self.repo.clone(),
            ids: self.checkout_ids()?,
            stack: entries,
            backed_up,
            affected: paths.into_iter().collect(),
            summary,
        })
    }

    fn changed_paths(&self, base: &str, tip: &str) -> Result<BTreeSet<PathBuf>> {
        let mut cmd = self.repo.command("diff");
        cmd.args([
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--ignore-submodules=none",
            "--name-only",
            "-z",
            base,
            tip,
            "--",
        ]);
        path_set(&run_operation(&mut cmd, None, self.cancel)?)
    }

    fn check_apply(
        &self,
        base: &str,
        paths: &BTreeSet<PathBuf>,
        untracked: &BTreeSet<PathBuf>,
    ) -> Result<()> {
        if self.repo.bare {
            return Err(invalid("裸仓库不能应用储藏"));
        }
        let head = self
            .repo
            .head
            .as_deref()
            .ok_or_else(|| invalid("当前工作树没有提交"))?;
        if head != base {
            let changed = self.changed_paths(base, head)?;
            if !paths.is_disjoint(&changed) {
                return Err(invalid(
                    "当前提交已改动储藏中的同一路径，请先核对原始提交与冲突风险",
                ));
            }
        }
        self.check_stash_destinations(paths, untracked)
    }

    fn check_stash_destinations(
        &self,
        paths: &BTreeSet<PathBuf>,
        untracked: &BTreeSet<PathBuf>,
    ) -> Result<()> {
        let mut status = self.repo.command("status");
        status.args([
            "--porcelain=v2",
            "-z",
            "--untracked-files=no",
            "--ignore-submodules=none",
        ]);
        if !run_operation(&mut status, None, self.cancel)?.is_empty() {
            return Err(invalid("应用前请先保存工作区、暂存区及冲突中的修改"));
        }
        // A clean status alone does not protect an ignored destination.
        // Do not scan unrelated build directories. Inspect only touched paths
        // against the current index, including parent-directory collisions.
        let mut files = self.repo.command("ls-files");
        files.args(["-v", "--stage", "-z"]);
        let index = run_operation(&mut files, None, self.cancel)?;
        let mut tracked = HashSet::new();
        for item in index.split(|b| *b == 0).filter(|s| !s.is_empty()) {
            let (_, name) = item.split_at(
                item.iter()
                    .position(|b| *b == b'\t')
                    .ok_or_else(|| invalid("无法识别当前索引"))?
                    + 1,
            );
            let path = checked_path(name)?;
            if !paths.contains(&path) {
                continue;
            }
            if !item.starts_with(b"H ") || item.starts_with(b"H 160000 ") {
                return Err(invalid("储藏涉及子模块或隐藏了修改的索引项"));
            }
            tracked.insert(path);
        }
        for relative in paths {
            let expected = tracked.contains(relative) && !untracked.contains(relative);
            let file = crate::protected_path::CheckedPath::capture(self.repo, relative)?;
            if !expected && file.file_id.is_some() {
                return Err(invalid(format!(
                    "目标已有未跟踪或忽略内容，不能覆盖 {}",
                    relative.display()
                )));
            }
        }
        Ok(())
    }
}

fn parse_stashes(bytes: &[u8]) -> Result<Vec<StashEntry>> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let bytes = bytes
        .strip_suffix(b"\0")
        .ok_or_else(|| invalid("储藏列表不完整"))?;
    let mut fields = bytes.split(|b| *b == 0);
    let mut entries = Vec::new();
    while let Some(raw) = fields.next() {
        let selector = format!("stash@{{{}}}", entries.len());
        if raw != format!("refs/{selector}").as_bytes() {
            return Err(invalid("储藏编号不连续，请刷新后重试"));
        }
        entries.push(parse_entry(selector, &mut fields)?);
    }
    Ok(entries)
}

fn parse_entry<'a>(
    selector: String,
    fields: &mut impl Iterator<Item = &'a [u8]>,
) -> Result<StashEntry> {
    let text = |v: Option<&[u8]>| {
        v.map(|b| String::from_utf8_lossy(b).into_owned())
            .ok_or_else(|| invalid("储藏记录不完整"))
    };
    let oid = text(fields.next())?;
    let message = text(fields.next())?;
    let timestamp = text(fields.next())?
        .parse()
        .map_err(|_| invalid("储藏时间无效"))?;
    let parents: Vec<_> = text(fields.next())?
        .split_ascii_whitespace()
        .map(str::to_owned)
        .collect();
    if !matches!(oid.len(), 40 | 64)
        || std::iter::once(&oid)
            .chain(&parents)
            .any(|id| id.len() != oid.len() || !id.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(invalid("储藏对象 ID 无效"));
    }
    Ok(StashEntry {
        selector,
        oid,
        timestamp,
        message,
        parents,
    })
}

fn path_set(bytes: &[u8]) -> Result<BTreeSet<PathBuf>> {
    bytes
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(checked_path)
        .collect()
}

fn checked_path(raw: &[u8]) -> Result<PathBuf> {
    let text = std::str::from_utf8(raw).map_err(|_| invalid("储藏中含有不可解码的路径"))?;
    let path = PathBuf::from(text);
    if cfg!(windows) && text.contains('\\') {
        return Err(invalid("储藏文件路径超出工作树范围"));
    }
    crate::protected_path::validate_relative(&path)?;
    Ok(path)
}
