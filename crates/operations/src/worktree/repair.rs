use super::paths::reject_redirects;
use super::{Operations, WorktreePlan, invalid};
use revgrove_git::{CancelToken, Result};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

impl WorktreePlan {
    /// There must be one intact direction of the link: either the checkout
    /// points to our admin directory, or our admin points to this checkout.
    /// Matching just the last path component would also match foreign repos.
    pub(super) fn repair(&mut self, ops: &Operations<'_>, path: &Path) -> Result<()> {
        let root = self.absolute(path)?;
        reject_redirects(&root)?;
        self.bind(&root)?;
        let marker = root.join(".git");
        let (forward, relative) = self.pointer(&marker, "gitdir: ")?;
        let name = forward
            .file_name()
            .filter(|_| {
                forward
                    .parent()
                    .is_some_and(|parent| parent.ends_with("worktrees"))
            })
            .ok_or_else(|| invalid("请选择带有工作树指针的实际检出目录"))?;
        let admin = self.owner.common_dir.join("worktrees").join(name);
        self.require_admin(&admin)?;
        Operations::check_idle_dir(&admin)?;
        self.bind(&admin.join("HEAD"))?;
        let forward_valid = match fs::symlink_metadata(&forward) {
            Ok(_) => {
                reject_redirects(&forward)?;
                if forward.canonicalize()? != admin.canonicalize()? {
                    return Err(invalid("目录指向另一个仓库，不能接管其工作树"));
                }
                true
            }
            Err(e) if e.kind() == ErrorKind::NotFound => false,
            Err(e) => return Err(e.into()),
        };
        let (back, back_relative) = self.pointer(&admin.join("gitdir"), "")?;
        let previous = checkout_root(&back)?;
        let old = self.linked(previous)?;
        if old.locked.is_some() {
            return Err(invalid("请先确认工作树锁定原因并解锁"));
        }
        if root == previous && forward_valid {
            self.summary = format!("工作树指针一致，无需修复 {}", root.display());
            return Ok(());
        }
        if root != previous {
            if !forward_valid {
                return Err(invalid("工作树两个方向的指针均失效，无法确认原仓库"));
            }
            if !matches!(fs::symlink_metadata(previous), Err(e) if e.kind() == ErrorKind::NotFound)
                || self.trees.iter().any(|w| w.path == root)
            {
                return Err(invalid(
                    "原目录仍存在或新目录已登记，不能把副本当成移动后的工作树",
                ));
            }
            let parent = previous
                .parent()
                .filter(|p| p.is_dir())
                .ok_or_else(|| invalid("工作树原位置的磁盘或上级目录不可用"))?;
            reject_redirects(parent)?;
            self.bind(parent)?;
        }

        // Even with an explicit path, Git makes a second, repository-wide
        // repair pass. Fail closed unless the other checkouts are healthy.
        self.check_siblings(ops, &admin)?;
        let keep_relative = (relative || back_relative) && self.trees.len() == 2;
        let mode = if keep_relative {
            "--relative-paths"
        } else {
            "--no-relative-paths"
        };
        let style = if keep_relative {
            "相对路径"
        } else {
            "绝对路径"
        };
        self.args.extend([
            "repair".into(),
            mode.into(),
            "--".into(),
            root.as_os_str().to_owned(),
        ]);
        self.summary = format!(
            "修复工作树关联（{style}）\n登记位置 {}\n实际目录 {}\n管理目录 {}\n只修复指针，保留工作区和暂存内容",
            previous.display(),
            root.display(),
            admin.display()
        );
        self.affected.push(root);
        self.success = "已修复指定工作树的关联";
        Ok(())
    }

    fn check_siblings(&mut self, ops: &Operations<'_>, selected: &Path) -> Result<()> {
        let mut admins = fs::read_dir(self.owner.common_dir.join("worktrees"))?
            .map(|entry| entry.map(|e| e.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        if admins.len() + 1 != self.trees.len() {
            return Err(invalid("存在未识别的工作树记录，无法保证只修复所选目录"));
        }
        admins.sort();
        for other in admins {
            if selected == other {
                continue;
            }
            self.require_admin(&other)?;
            let (marker, relative) = self.pointer(&other.join("gitdir"), "")?;
            let path = checkout_root(&marker)?;
            self.linked(path)?;
            if relative || !path.is_dir() {
                return Err(invalid("另有相对路径或离线工作树，无法保证只修复所选目录"));
            }
            reject_redirects(path)?;
            self.bind(path)?;
            let (pointed, relative) = self.pointer(&marker, "gitdir: ")?;
            if relative || pointed.canonicalize()? != other.canonicalize()? {
                return Err(invalid("其他工作树的关联也需修复，已停止以免同时改写"));
            }
            let sibling = self.owner.git().open(path, ops.cancel)?;
            if sibling.git_dir.canonicalize()? != other.canonicalize()? {
                return Err(invalid("其他工作树身份不一致，无法只修复所选目录"));
            }
        }
        Ok(())
    }

    pub(super) fn verify_repair(&self) -> Result<()> {
        let [path] = self.affected.as_slice() else {
            return Err(invalid("修复目标无效"));
        };
        let token = CancelToken::new();
        let repaired = self.owner.git().open(path, &token)?;
        let trees = repaired.worktrees(&token)?;
        if repaired.common_dir.canonicalize()? != self.owner.common_dir.canonicalize()?
            || !trees
                .iter()
                .any(|tree| tree.path == *path && tree.prunable.is_none())
        {
            return Err(invalid("Git 已运行，工作树关联仍需核对，请刷新"));
        }
        Ok(())
    }
}

fn checkout_root(marker: &Path) -> Result<&Path> {
    marker
        .parent()
        .filter(|_| marker.ends_with(".git"))
        .ok_or_else(|| invalid("工作树记录未指向 .git 文件"))
}
