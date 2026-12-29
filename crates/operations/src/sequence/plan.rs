use super::recovery;
use super::state::{Snapshot, path_name};
use super::{Action, Kind, Markers, Operations, State, invalid, run_operation, valid_id};
use revgrove_git::Result;
use std::{
    collections::BTreeSet,
    fmt,
    path::{Path, PathBuf},
    process::Command,
};

/// An opaque confirmation bound to a particular checkout. The path list is
/// the proposed input scope, not a prediction of Git's conflict resolution.
#[derive(Clone, PartialEq, Eq)]
pub struct Preview {
    action: Action,
    snapshot: Snapshot,
    kind: Kind,
    subject: Option<String>,
    files: Vec<PathBuf>,
}

impl fmt::Debug for Preview {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Preview")
            .field("action", &self.action)
            .field("file_count", &self.files.len())
            .finish_non_exhaustive()
    }
}

impl Preview {
    pub fn action(&self) -> &Action {
        &self.action
    }
    pub fn kind(&self) -> Kind {
        self.kind
    }
    pub fn state(&self) -> &State {
        &self.snapshot.state
    }
    pub fn files(&self) -> &[PathBuf] {
        &self.files
    }
    pub fn subject(&self) -> Option<&str> {
        self.subject.as_deref()
    }

    pub fn target(&self) -> Option<&str> {
        match &self.action {
            Action::Merge(id)
            | Action::Rebase(id)
            | Action::CherryPick(id)
            | Action::Revert(id) => Some(id),
            Action::Abort => self.state().original_head.as_deref(),
            _ => self.state().current.as_deref(),
        }
    }

    pub fn summary(&self) -> String {
        let branch = self
            .snapshot
            .repo
            .branch
            .as_deref()
            .or(self.state().original_branch.as_deref())
            .unwrap_or("分离 HEAD");
        let prompt = match self.action {
            Action::Merge(_) => "将所选提交合并到当前分支，允许快进。",
            Action::Rebase(_) => "在所选提交上重放当前分支的线性提交，提交 ID 可能改变。",
            Action::CherryPick(_) => "把所选提交引入的修改应用到当前分支并创建提交。",
            Action::Revert(_) => "创建一个新提交，撤销所选提交引入的修改。",
            Action::Continue => "使用当前暂存内容继续操作，可能创建提交或产生下一处冲突。",
            Action::Skip => "丢弃当前步骤的结果，跳过这条提交或补丁并继续。",
            Action::Abort => "中止操作并尝试恢复开始前的状态，当前操作产生的修改将被丢弃。",
        };
        format!(
            "{branch} · {} · {} 个相关路径。{prompt}",
            self.kind.label(),
            self.files.len()
        )
    }
}

impl Operations<'_> {
    /// Read-only preflight. No index/tree/temp ref is created by the planner.
    pub fn preview_sequence(&self, action: Action) -> Result<Preview> {
        self.guarded(|| self.plan_sequence(action))
    }

    /// Rebuild the complete preflight while holding the common-directory
    /// write lock. Git owns the transaction once its child process starts.
    pub fn execute_sequence(&self, preview: &Preview) -> Result<String> {
        self.guarded(|| {
            if &preview.snapshot.repo != self.repo {
                return Err(invalid("操作预览属于另一工作树或 HEAD 已变化"));
            }
            let fresh = self.plan_sequence(preview.action.clone())?;
            if *preview != fresh {
                return Err(invalid("预览后的 Git 状态已变化，请重新确认"));
            }
            let scope = match preview.action {
                Action::Continue | Action::Skip => recovery::scope(&preview.snapshot),
                Action::Abort => None,
                _ => {
                    recovery::forget(&self.repo.git_dir);
                    Some(preview.files.clone().into())
                }
            };
            let mut cmd = self.sequence_command(preview);
            let outcome = self.write(&mut cmd, None, &format!("{}操作完成", preview.kind.label()));
            if outcome.is_ok() {
                recovery::forget(&self.repo.git_dir);
            } else if let Some(paths) = scope
                && !self.cancel.is_cancelled()
            {
                // Preserve Git's original error even if a large/binary conflict
                // cannot be safely captured for subsequent skip or abort.
                let _ = recovery::remember(
                    self.repo,
                    preview.kind,
                    paths,
                    preview.state().current.as_deref(),
                );
            }
            outcome
        })
    }

    fn plan_sequence(&self, action: Action) -> Result<Preview> {
        if self.repo.bare {
            return Err(invalid("裸仓库没有可操作的工作树"));
        }
        let head = self
            .repo
            .head
            .as_deref()
            .ok_or_else(|| invalid("当前工作树尚无提交"))?;
        let markers = Markers::read(&self.repo.git_dir)?;
        let (kind, id) = match &action {
            Action::Merge(id) => (Kind::Merge, id),
            Action::Rebase(id) => (Kind::Rebase, id),
            Action::CherryPick(id) => (Kind::CherryPick, id),
            Action::Revert(id) => (Kind::Revert, id),
            _ => return self.plan_control(action, markers),
        };
        if markers.active() {
            return Err(invalid("工作树已有 Git 操作或锁，请先完成并刷新"));
        }
        if self.repo.branch.is_none() {
            return Err(invalid("请先切换到需要更新的本地分支"));
        }
        if !valid_id(id) || id.len() != head.len() {
            return Err(invalid("请选择完整的本地提交 ID"));
        }
        let (subject, parents) = self.inspect_target(id)?;
        if matches!(kind, Kind::CherryPick | Kind::Revert) && parents > 1 {
            return Err(invalid("拣选或还原合并提交需要指定主线父提交，暂不支持"));
        }
        let files = self.affected(kind, head, id)?;
        self.guard_branch(self.repo.branch.as_deref(), None)?;
        let snapshot = Snapshot::read(self, markers)?;
        if let Some(reason) = &snapshot.state.reason {
            return Err(invalid(reason));
        }
        if !snapshot.state.conflicts.is_empty() || !snapshot.state.staged.is_empty() {
            return Err(invalid(
                "操作需要干净的工作区和暂存区，请先处理冲突或已暂存修改",
            ));
        }
        protect_ignored(&files, &snapshot.ignored)?;
        Ok(Preview {
            action,
            snapshot,
            kind,
            subject: Some(subject),
            files,
        })
    }

    fn plan_control(&self, action: Action, markers: Markers) -> Result<Preview> {
        let snapshot = Snapshot::read(self, markers)?;
        let state = &snapshot.state;
        let kind = state
            .kind
            .ok_or_else(|| invalid("当前工作树没有可恢复的操作"))?;
        if let Some(reason) = &state.reason {
            return Err(invalid(reason));
        }
        match action {
            Action::Continue if !state.can_continue => {
                return Err(invalid("请解决冲突并暂存需要继续的修改"));
            }
            Action::Skip if kind == Kind::Merge => return Err(invalid("合并不支持跳过")),
            Action::Skip | Action::Abort if !state.can_abort => {
                return Err(invalid(
                    state
                        .discard_reason
                        .as_deref()
                        .unwrap_or("无法核实原始冲突状态"),
                ));
            }
            _ => {}
        }
        if kind != Kind::Rebase {
            self.guard_branch(self.repo.branch.as_deref(), None)?;
        }
        if let Some(paths) = recovery::scope(&snapshot) {
            protect_ignored(&paths, &snapshot.ignored)?;
        } else if !snapshot.ignored.is_empty()
            && (matches!(kind, Kind::Rebase | Kind::Am) || snapshot.markers.has("sequencer"))
        {
            return Err(invalid(
                "无法核实后续步骤是否覆盖忽略文件，请使用 Git 命令行检查",
            ));
        }
        let files = state
            .staged
            .iter()
            .cloned()
            .chain(state.conflicts.iter().map(|c| c.path.clone()))
            .collect();
        Ok(Preview {
            action,
            snapshot,
            kind,
            subject: None,
            files,
        })
    }

    /// Verify the literal object itself. A tag pointing to a commit is not
    /// accepted by passing its tag object ID in place of the peeled ID.
    fn inspect_target(&self, id: &str) -> Result<(String, usize)> {
        let mut cmd = self.repo.command("log");
        cmd.env("GIT_NO_REPLACE_OBJECTS", "1").args([
            "-1",
            "--no-walk",
            "--no-show-signature",
            "--no-color",
            "--no-notes",
            "--no-ext-diff",
            "--no-textconv",
            "--no-patch",
            "--encoding=UTF-8",
            "--format=%H%x00%P%x00%s",
            id,
            "--",
        ]);
        let data = run_operation(&mut cmd, None, self.cancel)?;
        let mut fields = data.splitn(3, |b| *b == 0);
        let (Some(oid), Some(parents), Some(subject)) =
            (fields.next(), fields.next(), fields.next())
        else {
            return Err(invalid("目标不是可读的本地提交"));
        };
        if !oid.eq_ignore_ascii_case(id.as_bytes()) {
            return Err(invalid("目标必须是提交本身的完整 ID"));
        }
        let count = parents
            .split(|b| *b == b' ')
            .filter(|p| !p.is_empty())
            .count();
        Ok((
            String::from_utf8_lossy(subject)
                .trim_end()
                .chars()
                .take(256)
                .collect(),
            count,
        ))
    }

    fn affected(&self, kind: Kind, head: &str, id: &str) -> Result<Vec<PathBuf>> {
        let mut cmd = match kind {
            Kind::Merge | Kind::Rebase => {
                let mut base = self.repo.command("merge-base");
                base.env("GIT_NO_REPLACE_OBJECTS", "1")
                    .args(["--all", head, id]);
                let output = run_operation(&mut base, None, self.cancel)?;
                let ancestor = std::str::from_utf8(&output)
                    .ok()
                    .map(str::trim)
                    .filter(|value| valid_id(value))
                    .ok_or_else(|| invalid("操作需要唯一的共同祖先"))?;
                if ancestor.eq_ignore_ascii_case(id) {
                    return Err(invalid("当前分支已包含所选提交"));
                }
                if kind == Kind::Merge {
                    let mut cmd = self.repo.command("diff");
                    cmd.args(["--name-only", "--ignore-submodules=none", ancestor, id]);
                    cmd
                } else {
                    let mut merges = self.repo.command("rev-list");
                    merges.env("GIT_NO_REPLACE_OBJECTS", "1").args([
                        "--min-parents=2",
                        "--max-count=1",
                        &format!("{id}..{head}"),
                        "--",
                    ]);
                    if !run_operation(&mut merges, None, self.cancel)?.is_empty() {
                        return Err(invalid("待重放的历史包含合并提交，仅支持线性变基"));
                    }
                    // Include intermediate paths even when a later replayed
                    // commit deletes them again.
                    let mut cmd = self.repo.command("log");
                    cmd.args([
                        "--name-only",
                        "--format=",
                        "--root",
                        "--no-notes",
                        "--no-show-signature",
                        "--diff-merges=first-parent",
                        &format!("{head}...{id}"),
                    ]);
                    cmd
                }
            }
            Kind::CherryPick | Kind::Revert => {
                let mut cmd = self.repo.command("diff-tree");
                cmd.args(["--name-only", "--root", "--no-commit-id", "-r", id]);
                cmd
            }
            Kind::Am => return Err(invalid("只能检查已开始的邮件补丁操作")),
        };
        cmd.env("GIT_NO_REPLACE_OBJECTS", "1").args([
            "-z",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--",
        ]);
        let data = run_operation(&mut cmd, None, self.cancel)?;
        let files = data
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .map(path_name)
            .collect::<Result<BTreeSet<_>>>()?;
        Ok(files.into_iter().collect())
    }

    pub(super) fn guard_branch(&self, branch: Option<&str>, original: Option<&str>) -> Result<()> {
        let Some(branch) = branch else { return Ok(()) };
        if let Some(original) = original {
            let mut cmd = self.repo.command("show-ref");
            cmd.args(["--verify", "--hash", &format!("refs/heads/{branch}")]);
            let current = run_operation(&mut cmd, None, self.cancel)?;
            if current.strip_suffix(b"\n").unwrap_or(&current) != original.as_bytes() {
                return Err(invalid("正在变基的原分支已被其他操作移动"));
            }
        }
        if self
            .repo
            .worktrees(self.cancel)?
            .iter()
            .any(|tree| tree.branch.as_deref() == Some(branch) && tree.path != self.repo.root)
        {
            return Err(invalid("同一分支已被其他工作树检出，请先检查"));
        }
        Ok(())
    }

    fn sequence_command(&self, preview: &Preview) -> Command {
        let mut cmd = self.repo.command("-c");
        cmd.args([
            "submodule.recurse=false",
            "-c",
            "rebase.updateRefs=false",
            "-c",
            "rebase.autostash=false",
            "-c",
            "merge.autostash=false",
            preview.kind.command(),
        ])
        .env("GIT_EDITOR", ":")
        .env("GIT_SEQUENCE_EDITOR", ":")
        .env("GIT_MERGE_AUTOEDIT", "no")
        .env("GIT_NO_REPLACE_OBJECTS", "1");
        match &preview.action {
            Action::Merge(id) => cmd.args([
                "--ff",
                "--no-squash",
                "--commit",
                "--no-edit",
                "--no-autostash",
                "--no-overwrite-ignore",
                "--no-rerere-autoupdate",
                id,
            ]),
            Action::Rebase(id) => cmd.args([
                "--merge",
                "--no-autostash",
                "--no-update-refs",
                "--no-autosquash",
                "--no-rebase-merges",
                "--no-fork-point",
                "--no-rerere-autoupdate",
                id,
            ]),
            Action::CherryPick(id) | Action::Revert(id) => {
                cmd.args(["--no-edit", "--no-rerere-autoupdate", id])
            }
            Action::Continue => cmd.arg("--continue"),
            Action::Skip => cmd.arg("--skip"),
            Action::Abort => cmd.arg("--abort"),
        };
        cmd
    }
}

fn protect_ignored(files: &[PathBuf], ignored: &[PathBuf]) -> Result<()> {
    if ignored.is_empty() {
        return Ok(());
    }
    fn key(path: &Path) -> PathBuf {
        #[cfg(windows)]
        {
            PathBuf::from(path.to_string_lossy().to_lowercase())
        }
        #[cfg(not(windows))]
        path.to_owned()
    }
    let touched = files.iter().map(|p| key(p)).collect::<BTreeSet<_>>();
    for path in ignored {
        let path = key(path);
        if path.ancestors().any(|p| touched.contains(p))
            || touched
                .range(path.clone()..)
                .next()
                .is_some_and(|p| p.starts_with(&path))
        {
            return Err(invalid(
                "切换或重放路径与被忽略的文件重叠，请先备份并移走该文件",
            ));
        }
    }
    Ok(())
}
