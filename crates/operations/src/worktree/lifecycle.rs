use super::paths::is_redirect;
use super::{Operations, WorktreePlan, invalid};
use revgrove_git::{FileIdentity, Result, Worktree, run_operation};
use std::fs;
use std::path::Path;

impl WorktreePlan {
    pub(super) fn relocate(
        &mut self,
        ops: &Operations<'_>,
        path: &Path,
        destination: Option<&Path>,
    ) -> Result<()> {
        let tree = self.linked(path)?;
        if tree.locked.is_some() || tree.prunable.is_some() || !tree.path.try_exists()? {
            return Err(invalid("请先解锁、恢复连接或修复工作树"));
        }
        if FileIdentity::read(&tree.path)? == FileIdentity::read(&self.owner.root)? {
            return Err(invalid("不能移动或移除当前工作树"));
        }
        if self
            .trees
            .iter()
            .any(|other| other.path != tree.path && other.path.starts_with(&tree.path))
        {
            return Err(invalid("目标中还有其他登记的工作树"));
        }
        let admin = self.linked_admin(&tree.path)?;
        let target = self.owner.git().open(&tree.path, ops.cancel)?;
        if target.bare
            || target.root.canonicalize()? != tree.path.canonicalize()?
            || target.git_dir.canonicalize()? != admin.canonicalize()?
            || target.common_dir.canonicalize()? != self.owner.common_dir.canonicalize()?
            || target.head != tree.head
            || target.branch != tree.branch
        {
            return Err(invalid("工作树路径或提交身份与登记记录不一致"));
        }
        let target_ops = Operations::new(&target, ops.cancel);
        target_ops.check_idle()?;
        self.bind(&admin.join("index"))?;
        self.bind(&admin.join("HEAD"))?;
        require_clean(&target_ops)?;
        let label = tree.branch.as_deref().unwrap_or("分离 HEAD");
        let head = tree
            .head
            .as_deref()
            .ok_or_else(|| invalid("工作树尚无提交"))?;
        self.affected.push(tree.path.clone());

        if let Some(to) = destination {
            // Git interprets an existing directory as a request to move
            // *inside* it. Require the exact missing leaf shown in the plan.
            let to = self.destination(to, false)?;
            if to.starts_with(&tree.path) || !to.parent().is_some_and(Path::is_dir) {
                return Err(invalid("请选择工作树外已存在的父目录和全新的目标名称"));
            }
            self.summary = format!(
                "移动工作树 {label}\n原位置 {}\n新位置 {}\n{head}",
                tree.path.display(),
                to.display()
            );
            self.affected.push(to.clone());
            self.args.extend([
                "move".into(),
                "--".into(),
                tree.path.into_os_string(),
                to.into_os_string(),
            ]);
            self.success = "已移动工作树";
        } else {
            require_reachable(ops, &tree)?;
            self.summary = format!(
                "移除工作树 {label}\n将删除目录及其中的检出文件 {}\n保留分支和提交 {head}",
                tree.path.display()
            );
            self.args
                .extend(["remove".into(), "--".into(), tree.path.into_os_string()]);
            self.success = "已移除工作树";
        }
        self.source = Some(Box::new(target));
        Ok(())
    }
}

pub(super) fn require_reachable(ops: &Operations<'_>, tree: &Worktree) -> Result<()> {
    let head = tree
        .head
        .as_deref()
        .ok_or_else(|| invalid("无法确认工作树提交"))?;
    if tree.detached {
        let mut cmd = ops.repo.command("for-each-ref");
        cmd.args(["--count=1", "--format=%(refname)"])
            .arg(format!("--contains={head}"))
            .args(["refs/heads", "refs/tags", "refs/remotes"]);
        if run_operation(&mut cmd, None, ops.cancel)?.is_empty() {
            return Err(invalid(
                "分离 HEAD 的提交没有其他分支或标签保留，请先创建引用",
            ));
        }
    } else if tree.branch.is_none() {
        return Err(invalid("无法确认工作树分支"));
    }
    Ok(())
}

fn require_clean(ops: &Operations<'_>) -> Result<()> {
    let repo = ops.repo;
    if repo.git_dir.join("modules").try_exists()? || repo.root.join(".gitmodules").try_exists()? {
        return Err(invalid("含子模块的工作树需要单独处理"));
    }
    // The ordinary UI status intentionally omits ignored files and dirty
    // submodules. Neither omission is appropriate before deleting a checkout.
    let mut status = repo.command("status");
    status.args([
        "--porcelain=v2",
        "-z",
        "--no-renames",
        "--untracked-files=normal",
        "--ignored=matching",
        "--ignore-submodules=none",
    ]);
    if !run_operation(&mut status, None, ops.cancel)?.is_empty() {
        return Err(invalid(
            "工作树包含暂存、未暂存、未跟踪、忽略或冲突文件，请先保留这些内容",
        ));
    }
    let mut files = repo.command("ls-files");
    files.args(["--stage", "-v", "--others", "-z"]);
    check_entries(&run_operation(&mut files, None, ops.cancel)?)?;
    reject_nested_links(ops)?;
    Ok(())
}

/// -v lowercases tags for assume-unchanged. S denotes skip-worktree. Never
/// treat a clean status as authoritative when index flags can hide edits.
pub(super) fn check_entries(data: &[u8]) -> Result<()> {
    for entry in data.split(|b| *b == 0).filter(|s| !s.is_empty()) {
        if !entry.starts_with(b"H ") || entry.starts_with(b"H 160000 ") {
            return Err(invalid("存在子模块、未跟踪文件或可能隐藏修改的索引标记"));
        }
    }
    Ok(())
}

fn reject_nested_links(ops: &Operations<'_>) -> Result<()> {
    let root = &ops.repo.root;
    let mut pending = vec![root.clone()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir)? {
            if ops.cancel.is_cancelled() {
                return Err(revgrove_git::Error {
                    kind: revgrove_git::ErrorKind::Cancelled,
                    message: "已取消工作树检查".into(),
                    code: None,
                });
            }
            let entry = entry?;
            let meta = entry.metadata()?;
            if is_redirect(&meta)
                || (dir != *root && entry.file_name().eq_ignore_ascii_case(".git"))
            {
                return Err(invalid(
                    "工作树中存在链接、目录联接或嵌套仓库，请先单独处理",
                ));
            }
            if meta.is_dir() {
                pending.push(entry.path());
            }
        }
    }
    Ok(())
}
