use super::{Operations, StashEntry, invalid};
use crate::{IndexSnapshot, protected_path::CheckedPath};
use revgrove_git::{CancelToken, Change, FileIdentity, Repository, Result, run_operation};
use std::{collections::BTreeSet, fmt, path::PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StashScope {
    #[default]
    Tracked,
    IncludeUntracked,
    StagedOnly,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StashCreate {
    pub message: String,
    pub scope: StashScope,
    pub keep_index: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub struct StashCreatePlan {
    owner: Repository,
    ids: [FileIdentity; 3],
    request: StashCreate,
    index: IndexSnapshot,
    stack: Vec<StashEntry>,
    files: Vec<CheckedPath>,
    raw_oids: Vec<u8>,
    paths: Vec<PathBuf>,
    untracked: usize,
    summary: String,
}

impl fmt::Debug for StashCreatePlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StashCreatePlan")
            .field("scope", &self.request.scope)
            .field("paths", &self.paths.len())
            .finish_non_exhaustive()
    }
}

impl StashCreatePlan {
    pub fn summary(&self) -> &str {
        &self.summary
    }
    pub fn affected(&self) -> &[PathBuf] {
        &self.paths
    }
    pub fn request(&self) -> &StashCreate {
        &self.request
    }
}

impl Operations<'_> {
    /// Compatibility entry point. It always excludes untracked and ignored
    /// files and goes through the same preflight as a confirmed UI plan.
    pub fn stash(&self, message: &str) -> Result<String> {
        self.guarded(|| {
            let request = StashCreate {
                message: message.to_owned(),
                ..Default::default()
            };
            self.create_stash(&self.prepare_stash_create(&request)?)
        })
    }

    pub fn stash_create_preview(&self, request: StashCreate) -> Result<StashCreatePlan> {
        self.guarded(|| self.prepare_stash_create(&request))
    }

    pub fn stash_create_execute(&self, plan: &StashCreatePlan) -> Result<String> {
        self.guarded(|| {
            if plan.owner != *self.repo || self.prepare_stash_create(&plan.request)? != *plan {
                return Err(invalid("选中的文件、暂存内容或储藏顺序已变化，请重新预览"));
            }
            self.create_stash(plan)
        })
    }

    fn prepare_stash_create(&self, request: &StashCreate) -> Result<StashCreatePlan> {
        if self.repo.bare || self.repo.head.is_none() {
            return Err(invalid("创建储藏需要已提交的工作树"));
        }
        if request.message.contains('\0') || request.message.len() > 4096 {
            return Err(invalid("储藏说明无效或超过 4096 字节"));
        }
        if request.scope == StashScope::StagedOnly && request.keep_index {
            return Err(invalid(
                "仅暂存与保留暂存不能同时使用，否则工作区可能出现相反方向的改动",
            ));
        }
        if request.scope == StashScope::IncludeUntracked && request.keep_index {
            // After stashing an explicit path list, Git can fail to check out
            // untracked paths from the saved index and leave it reset.
            return Err(invalid(
                "按文件清单储藏未跟踪内容时，Git 无法可靠保留暂存状态。请先单独处理已跟踪内容。",
            ));
        }
        self.check_idle()?;
        self.require_direct_ref("refs/stash")?;
        let stack = self.stashes()?;
        let (changes, index) = self.status_snapshot()?;
        if changes.iter().any(Change::is_conflicted) {
            return Err(invalid("请先解决冲突再创建储藏"));
        }

        let mut flags = self.repo.command("ls-files");
        let cached = run_operation(flags.args(["--cached", "-v", "-z"]), None, self.cancel)?;
        if cached
            .split(|b| *b == 0)
            .any(|row| !row.is_empty() && !row.starts_with(b"H "))
        {
            return Err(invalid("当前索引存在可能隐藏改动的标记，不能安全移出文件"));
        }
        let mut paths = BTreeSet::new();
        let mut untracked = 0;
        let mut staged = 0;
        let mut working = 0;
        let mut removed = false;
        for row in &changes {
            if row.is_untracked() {
                if request.scope != StashScope::IncludeUntracked {
                    continue;
                }
                untracked += 1;
            } else {
                if request.scope == StashScope::StagedOnly {
                    if row.index == ' ' {
                        continue;
                    }
                    if row.worktree != ' ' {
                        return Err(invalid(
                            "同一文件还有未暂存内容，Git 可能先创建储藏再无法移出选区。请先分开处理该文件。",
                        ));
                    }
                }
                staged += usize::from(row.index != ' ');
                working += usize::from(row.worktree != ' ');
                // Restoring HEAD can overwrite an untracked or ignored file
                // occupying the source of a staged deletion or rename.
                let gone = match row.index {
                    'D' => Some(&row.path),
                    'R' => row.old_path.as_ref(),
                    _ => None,
                };
                if let Some(path) = gone {
                    removed = true;
                    if CheckedPath::capture(self.repo, path)?.file_id.is_some() {
                        return Err(invalid("已删除或改名文件的原位置存在新内容，请先保留"));
                    }
                    paths.insert(path.to_owned());
                }
            }
            paths.insert(row.path.clone());
        }
        if paths.is_empty() {
            return Err(invalid("所选范围内没有可储藏的修改"));
        }
        if untracked != 0 && removed {
            // With literal pathspecs Git can successfully create a partial
            // stash and then fail cleaning an already removed index path.
            return Err(invalid(
                "存在已暂存的删除或重命名。请先单独储藏已跟踪内容，再处理未跟踪文件。",
            ));
        }
        let paths: Vec<_> = paths.into_iter().collect();
        let files = paths
            .iter()
            .map(|p| CheckedPath::capture(self.repo, p))
            .collect::<Result<Vec<_>>>()?;
        let raw_oids = self.raw_file_ids(&files)?;
        let mode = match request.scope {
            StashScope::Tracked => "储藏已跟踪修改，保留未跟踪文件。",
            StashScope::IncludeUntracked => {
                "储藏已跟踪和未跟踪内容。已列入的未跟踪文件会从工作区移出。"
            }
            StashScope::StagedOnly => "只储藏暂存区，保留其他文件的未暂存修改。",
        };
        let keep = if request.keep_index {
            "保留暂存状态。"
        } else {
            "所选范围内的暂存修改也会移出。"
        };
        let mut summary = format!(
            "{mode}\n已暂存 {staged} 项 · 未暂存 {working} 项 · 未跟踪 {untracked} 项\n{keep}忽略文件保持不变。"
        );
        if !request.message.trim().is_empty() {
            summary.push_str(&format!("\n说明  {}", request.message.trim()));
        }
        Ok(StashCreatePlan {
            owner: self.repo.clone(),
            ids: self.checkout_ids()?,
            request: request.clone(),
            stack,
            index,
            files,
            raw_oids,
            paths,
            untracked,
            summary,
        })
    }

    fn create_stash(&self, plan: &StashCreatePlan) -> Result<String> {
        let mut cmd = self.repo.command("-c");
        cmd.arg("submodule.recurse=false");
        if plan.request.keep_index {
            // Git passes ":/" to its own checkout when restoring the index.
            // This path-free mode never accepts user-supplied pathspecs.
            debug_assert_eq!(plan.untracked, 0);
            cmd.arg("--no-literal-pathspecs");
        }
        cmd.args(["stash", "push", "--no-all"]);
        let mut paths = Vec::new();
        if plan.untracked != 0 {
            // Limit cleanup to the reviewed paths. Do not run an independent
            // git clean or allow a new untracked file to join the operation.
            cmd.args([
                "--include-untracked",
                "--pathspec-from-file=-",
                "--pathspec-file-nul",
            ]);
            for path in &plan.paths {
                let name = path.to_str().ok_or_else(|| invalid("储藏路径编码不适用"))?;
                paths.extend_from_slice(name.as_bytes());
                paths.push(0);
            }
        } else {
            cmd.arg("--no-include-untracked");
        }
        if plan.request.scope == StashScope::StagedOnly {
            cmd.arg("--staged");
        }
        cmd.arg(if plan.request.keep_index {
            "--keep-index"
        } else {
            "--no-keep-index"
        });
        if !plan.request.message.trim().is_empty() {
            cmd.arg(format!("--message={}", plan.request.message.trim()));
        }
        if self.index_snapshot()? != plan.index || self.stashes()? != plan.stack {
            return Err(invalid("储藏前暂存内容或列表已变化"));
        }
        self.check_idle()?;
        let input = (!paths.is_empty()).then_some(paths.as_slice());
        self.write(&mut cmd, input, "已创建储藏").map_err(|mut e| {
            if e.kind != revgrove_git::ErrorKind::Cancelled {
                e.message = format!(
                    "储藏操作未完整成功。Git 可能已经保存了快照，请先刷新储藏列表和工作区。{}",
                    e.message
                );
            }
            e
        })?;
        let after = Operations::new(self.repo, &CancelToken::new()).stashes()?;
        if after.len() != plan.stack.len() + 1
            || after[0].parents.first() != self.repo.head.as_ref()
            || !after[1..]
                .iter()
                .map(|e| &e.oid)
                .eq(plan.stack.iter().map(|e| &e.oid))
        {
            return Err(invalid("Git 已执行，但无法确认新增的唯一储藏，请刷新核对"));
        }
        Ok(format!(
            "已创建储藏 {}，涉及 {} 个路径",
            &after[0].oid[..8],
            plan.paths.len()
        ))
    }
}
