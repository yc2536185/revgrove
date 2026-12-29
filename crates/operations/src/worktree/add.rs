use super::{
    Operations, WorktreeAction, WorktreePlan, WorktreeSource, invalid, worktree_for_branch,
};
use crate::ReferenceAction;
use revgrove_git::{CancelToken, RefKind, Result};
use std::{
    fmt,
    path::{Path, PathBuf},
};

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Addition {
    path: PathBuf,
    target: String,
    branch: Option<String>,
    upstream: Option<String>,
    tag_object: Option<String>,
    // Effective settings may contain credentials or private descriptions.
    settings: Vec<u8>,
}

impl fmt::Debug for Addition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Addition")
            .field("target", &self.target)
            .field("branch", &self.branch)
            .finish_non_exhaustive()
    }
}

impl Addition {
    pub(super) fn verify(&self, ops: &Operations<'_>) -> Result<()> {
        let cancel = CancelToken::new();
        let repo = ops
            .repo
            .git()
            .open(&self.path, &cancel)
            .map_err(|_| invalid("Git 已执行，但无法打开新工作树，请刷新核对"))?;
        if repo.root != self.path
            || repo.common_dir != ops.repo.common_dir
            || repo.bare
            || repo.head.as_ref() != Some(&self.target)
            || repo.branch != self.branch
        {
            return Err(invalid("新工作树的路径、分支或提交与预览不同，请刷新核对"));
        }
        if let Some(name) = &self.branch {
            let (id, upstream) =
                Operations::new(&repo, &cancel).checkout_ref(&format!("refs/heads/{name}"))?;
            if id != self.target || self.upstream.as_deref().unwrap_or_default() != upstream {
                return Err(invalid("新工作树已创建，请刷新核对本地分支和上游设置"));
            }
        }
        Ok(())
    }
}

impl WorktreePlan {
    pub(super) fn add(
        &mut self,
        ops: &Operations<'_>,
        path: &Path,
        source: &WorktreeSource,
    ) -> Result<()> {
        let destination = self.destination(path, true)?;
        // The UI records and optionally opens action.path on success.
        // Carry exactly the absolute path shown to the user and sent to Git.
        if let WorktreeAction::Add { path, .. } = &mut self.action {
            path.clone_from(&destination);
        }
        self.args.extend(["add".into(), "--no-guess-remote".into()]);
        let mut settings = Vec::new();
        let mut tag_object = None;
        let mut upstream = None;
        let (target, branch, description) = match source {
            WorktreeSource::Local(name) => {
                ops.checked_short_name(name)?;
                let (id, tracking) = ops.checkout_ref(&format!("refs/heads/{name}"))?;
                // worktree add needs a short branch name to stay attached.
                if self
                    .owner
                    .refs(ops.cancel)?
                    .iter()
                    .any(|r| r.kind != RefKind::Local && r.name == *name)
                {
                    return Err(invalid("存在同名标签或远程引用，请先处理名称歧义"));
                }
                settings = ops.branch_settings(name)?.join(&0);
                upstream = (!tracking.is_empty()).then_some(tracking);
                (id, Some(name.clone()), format!("检出本地分支 {name}"))
            }
            WorktreeSource::Track { remote, branch } => {
                let full = format!("refs/remotes/{remote}");
                let (id, _) = ops.checkout_ref(&full)?;
                settings = ops.checkout_tracking_config(remote)?;
                upstream = Some(full);
                (id, Some(branch.clone()), format!("远程跟踪记录 {remote}"))
            }
            WorktreeSource::Remote { remote, branch } => {
                let (id, _) = ops.checkout_ref(&format!("refs/remotes/{remote}"))?;
                (id, branch.clone(), format!("远程跟踪记录 {remote}"))
            }
            WorktreeSource::Tag { name, branch } => {
                let (object, id) = ops.worktree_tag(name)?;
                tag_object = Some(object);
                (id, branch.clone(), format!("本地标签 {name}"))
            }
            WorktreeSource::New { branch, start } => {
                (start.clone(), Some(branch.clone()), "指定提交".into())
            }
            WorktreeSource::Detached(id) => {
                ops.require_commit(id)?;
                (id.clone(), None, "指定提交".into())
            }
        };
        let target = target.to_ascii_lowercase();
        let (revision, mode) = if let Some(name) = &branch {
            if let Some(tree) = worktree_for_branch(&self.trees, name) {
                return Err(invalid(format!(
                    "分支 {name} 已由工作树 {} 占用",
                    tree.path.display()
                )));
            }
            if matches!(source, WorktreeSource::Local(_)) {
                (name.clone(), String::new())
            } else {
                // Shared validation rejects stale branch settings, symbolic
                // aliases and names that would collide on Windows.
                ops.prepare_reference(&ReferenceAction::CreateBranch {
                    name: name.clone(),
                    target: target.clone(),
                })?;
                if let Some(full) = upstream.as_ref() {
                    self.args
                        .extend(["--track".into(), "-b".into(), name.into()]);
                    (full.clone(), format!("\n新建本地分支 {name}，上游 {full}"))
                } else {
                    self.args
                        .extend(["--no-track".into(), "-b".into(), name.into()]);
                    (target.clone(), format!("\n新建本地分支 {name}，不设置上游"))
                }
            }
        } else {
            self.args.push("--detach".into());
            (target.clone(), "\n以分离 HEAD 检出，不创建本地分支".into())
        };
        self.args.extend([
            "--".into(),
            destination.clone().into_os_string(),
            revision.into(),
        ]);
        self.summary = format!(
            "添加工作树 {}\n{description}{mode}\n目标提交 {target}",
            destination.display()
        );
        self.affected.push(destination.clone());
        self.addition = Some(Box::new(Addition {
            path: destination,
            target,
            branch,
            upstream,
            tag_object,
            settings,
        }));
        self.success = "已添加工作树";
        Ok(())
    }
}
