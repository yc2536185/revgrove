use super::protected_path::CheckedPath;
use super::{IndexSnapshot, Operations, invalid};
use revgrove_git::{Change, FileIdentity, Repository, Result, run_operation};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

mod single;
pub use single::{FilePlan, FileView};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchAction {
    Stage,
    Unstage,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchPlan {
    action: BatchAction,
    owner: Repository,
    ids: [FileIdentity; 3],
    index: IndexSnapshot,
    selected: Vec<Change>,
    files: Vec<CheckedPath>,
    raw_oids: Vec<u8>,
    affected: Vec<PathBuf>,
    summary: String,
}

impl BatchPlan {
    pub fn action(&self) -> BatchAction {
        self.action
    }
    pub fn summary(&self) -> &str {
        &self.summary
    }
    pub fn affected(&self) -> &[PathBuf] {
        &self.affected
    }
}

impl Operations<'_> {
    pub fn batch_preview(&self, action: BatchAction, changes: &[Change]) -> Result<BatchPlan> {
        self.guarded(|| self.prepare_batch(action, changes))
    }

    /// Exactly one path-limited Git write, regardless of selection size.
    /// The NUL-delimited input also avoids the Windows command line limit.
    pub fn batch_execute(&self, plan: &BatchPlan) -> Result<String> {
        self.guarded(|| {
            self.recheck_batch(plan)?;
            self.write_selection(plan, None)
        })
    }

    fn recheck_batch(&self, plan: &BatchPlan) -> Result<()> {
        if plan.owner != *self.repo || &self.prepare_batch(plan.action, &plan.selected)? != plan {
            return Err(invalid("文件、目录或暂存内容已变化，请重新预览"));
        }
        Ok(())
    }

    fn write_selection(
        &self,
        plan: &BatchPlan,
        observed: Option<&single::Stamp>,
    ) -> Result<String> {
        let single = observed.is_some();
        let mut input = Vec::new();
        if !single {
            for name in &plan.affected {
                let text = name.to_str().ok_or_else(|| invalid("无法编码文件路径"))?;
                input.extend_from_slice(text.as_bytes());
                input.push(0);
            }
        }
        if plan.affected.is_empty() || (single && plan.selected.len() != 1) {
            return Err(invalid("未选择任何文件"));
        }
        let (mut cmd, label) = match plan.action {
            BatchAction::Stage => {
                let mut cmd = self.repo.command("add");
                cmd.arg("--no-ignore-errors");
                (
                    cmd,
                    if single {
                        "已暂存文件"
                    } else {
                        "已暂存选中文件"
                    },
                )
            }
            BatchAction::Unstage => {
                let cmd = if let Some(head) = &self.repo.head {
                    let mut cmd = self.repo.command("restore");
                    cmd.arg("--staged").arg(format!("--source={head}"));
                    cmd
                } else {
                    // No HEAD tree exists yet. Let Git refuse to drop a
                    // unique index snapshot that differs from disk.
                    let mut cmd = self.repo.command("rm");
                    cmd.arg("--cached");
                    cmd
                };
                (
                    cmd,
                    if single {
                        "已取消暂存文件"
                    } else {
                        "已取消暂存选中文件"
                    },
                )
            }
        };
        if single {
            // Keep the existing literal one-file command (two names
            // for a rename). No batch or directory expansion.
            cmd.arg("--").args(&plan.affected);
        } else {
            cmd.args(["--pathspec-from-file=-", "--pathspec-file-nul"]);
        }
        if self.index_snapshot()? != plan.index {
            return Err(invalid("写入前暂存内容已变化"));
        }
        self.check_idle()?;
        // The final index check itself launches Git. Recheck identities
        // afterwards, immediately before spawning the path-limited write.
        if let Some(stamp) = observed
            && self.file_stamp(&plan.affected)? != *stamp
        {
            return Err(invalid("文件或暂存区已变化，请重新预览"));
        }
        self.write(&mut cmd, (!single).then_some(input.as_slice()), label)
    }

    pub(super) fn prepare_batch(
        &self,
        action: BatchAction,
        selected: &[Change],
    ) -> Result<BatchPlan> {
        if selected.is_empty() {
            return Err(invalid("请至少选择一个文件"));
        }
        self.check_idle()?;
        let (status, index) = self.status_snapshot()?;
        let affected = selected_paths(&status, selected, action)?;
        let files: Vec<_> = affected
            .iter()
            .map(|p| CheckedPath::capture(self.repo, p))
            .collect::<Result<_>>()?;
        let raw_oids = self.raw_file_ids(&files)?;
        let verb = if action == BatchAction::Stage {
            "暂存"
        } else {
            "取消暂存"
        };
        let summary = format!(
            "{verb}选中的 {} 项，涉及 {} 个路径。工作区文件保持不变。",
            selected.len(),
            affected.len()
        );
        Ok(BatchPlan {
            action,
            owner: self.repo.clone(),
            ids: self.checkout_ids()?,
            index,
            selected: selected.to_vec(),
            files,
            raw_oids,
            affected,
            summary,
        })
    }

    pub(super) fn raw_file_ids(&self, files: &[CheckedPath]) -> Result<Vec<u8>> {
        // Read the raw file bytes without storing Git objects or running
        // clean filters. Chunk the read-only argv conservatively for Win32.
        let mut result = Vec::new();
        let mut group = Vec::new();
        let mut size = 0;
        let mut hash = |names: &[&Path]| -> Result<()> {
            let mut cmd = self.repo.command("hash-object");
            cmd.args(["--no-filters", "--"]).args(names);
            let data = run_operation(&mut cmd, None, self.cancel)?;
            if data.iter().filter(|b| **b == b'\n').count() != names.len() {
                return Err(invalid("未能核对全部选中文件的字节内容"));
            }
            result.extend(data);
            Ok(())
        };
        for file in files.iter().filter(|f| f.file_id.is_some()) {
            let len = file.relative.as_os_str().len() + 3;
            if size + len > 16_000 && !group.is_empty() {
                hash(&group)?;
                group.clear();
                size = 0;
            }
            group.push(file.relative.as_path());
            size += len;
        }
        if !group.is_empty() {
            hash(&group)?;
        }
        Ok(result)
    }
}

/// Resolve against freshly returned Git rows, never caller-supplied aliases.
/// Ambiguous duplicate rows (for example a staged delete shadowed by an
/// untracked file) and path-prefix collisions are unsafe for literal pathspecs.
pub(super) fn selected_paths(
    status: &[Change],
    selected: &[Change],
    action: BatchAction,
) -> Result<Vec<PathBuf>> {
    let mut rows = BTreeMap::new();
    for (i, change) in status.iter().enumerate() {
        for path in std::iter::once(&change.path).chain(&change.old_path) {
            rows.entry(path.clone())
                .and_modify(|v| *v = None)
                .or_insert(Some(i));
        }
    }
    let mut paths = BTreeSet::new();
    for shown in selected {
        let i = rows
            .get(&shown.path)
            .copied()
            .flatten()
            .ok_or_else(|| invalid("文件状态已变化或存在同名的第二项"))?;
        let row = &status[i];
        if row != shown || row.is_conflicted() {
            return Err(invalid("选中项已变化或仍有冲突，请刷新"));
        }
        let mode = match action {
            BatchAction::Stage => row.worktree,
            BatchAction::Unstage if !row.is_untracked() => row.index,
            BatchAction::Unstage => ' ',
        };
        if mode == ' ' {
            return Err(invalid("所选侧没有可操作的修改"));
        }
        let old = row.old_path.iter().filter(|_| mode == 'R');
        for path in std::iter::once(&row.path).chain(old) {
            if !paths.insert(path.clone()) || rows.get(path) != Some(&Some(i)) {
                return Err(invalid("不能重复选择或覆盖同名的另一项"));
            }
            if path.ancestors().skip(1).any(|p| rows.contains_key(p))
                || rows
                    .range(path.clone()..)
                    .nth(1)
                    .is_some_and(|(other, _)| other.starts_with(path))
            {
                return Err(invalid("单文件路径已被目录或其他文件遮挡"));
            }
        }
    }
    Ok(paths.into_iter().collect())
}
