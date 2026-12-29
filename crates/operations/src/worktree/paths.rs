use super::{WorktreePlan, invalid};
use revgrove_git::{FileIdentity, Result, Worktree};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

/// Use physical identities for comparisons, but pass native, non-verbatim
/// absolute paths to Git for Windows. A suffix alone must never select a tree.
impl WorktreePlan {
    pub(super) fn bind(&mut self, path: &Path) -> Result<()> {
        let id = FileIdentity::read(path)
            .map_err(|e| invalid(format!("无法确认路径身份 {} ({e})", path.display())))?;
        self.identities.push((path.to_owned(), id));
        Ok(())
    }

    pub(super) fn absolute(&self, path: &Path) -> Result<PathBuf> {
        Self::resolve_path(&self.owner.root, path)
    }

    /// Check before Windows can translate e.g. "NUL.txt" into a device.
    /// Suggestions use the same rule even when displaying a non-local path.
    pub fn is_device_name(name: &str) -> bool {
        let stem = name
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_ascii_uppercase();
        matches!(
            stem.as_str(),
            "CON" | "NUL" | "PRN" | "AUX" | "CONIN$" | "CONOUT$"
        ) || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|n| {
                (n.len() == 1 && n.as_bytes()[0].is_ascii_digit()) || matches!(n, "¹" | "²" | "³")
            })
    }

    /// Resolve the entered location for display and the plan's preflight.
    /// This never probes directories. The worker still binds and rechecks
    /// physical identities before applying a change.
    pub fn resolve_path(root: &Path, path: &Path) -> Result<PathBuf> {
        if !root.is_absolute()
            || path.as_os_str().is_empty()
            || (!path.is_absolute()
                && (path.has_root()
                    || matches!(path.components().next(), Some(Component::Prefix(_)))))
        {
            return Err(invalid("请输入完整路径或相对仓库的路径"));
        }
        if path.components().any(|part| match part {
            Component::Normal(name) => {
                let text = name.to_string_lossy();
                name.eq_ignore_ascii_case(".git")
                    || text.chars().any(char::is_control)
                    || (cfg!(windows)
                        && (text.ends_with([' ', '.'])
                            || text.contains([':', '"', '<', '>', '|', '?', '*'])
                            || Self::is_device_name(&text)))
            }
            #[cfg(windows)]
            Component::Prefix(prefix) => matches!(
                prefix.kind(),
                std::path::Prefix::DeviceNS(_) | std::path::Prefix::Verbatim(_)
            ),
            _ => false,
        }) {
            return Err(invalid("工作树路径包含 Git 管理目录、设备名或无效字符"));
        }
        // Validate every component before collapsing parent references.
        // Never consult the process CWD or a drive's current directory.
        let path = if path.is_absolute() {
            std::path::absolute(path)?
        } else {
            let mut target = root.to_owned();
            for part in path.components() {
                match part {
                    Component::Normal(name) => target.push(name),
                    Component::CurDir => {}
                    Component::ParentDir if target.pop() => {}
                    _ => return Err(invalid("相对路径超过了当前磁盘或共享目录的根目录")),
                }
            }
            // Git for Windows returns forward slashes. Normalize once more
            // so a recheck of the absolute action yields byte-identical args.
            std::path::absolute(target)?
        };
        if path.file_name().is_none() {
            return Err(invalid("请选择工作树目录，不能使用磁盘根目录"));
        }
        Ok(path)
    }

    pub(super) fn linked(&self, path: &Path) -> Result<Worktree> {
        let path = self.absolute(path)?;
        let mut found = self
            .trees
            .iter()
            .enumerate()
            .filter(|(_, w)| w.path == path);
        let Some((index, tree)) = found.next() else {
            return Err(invalid("未找到完整路径匹配的工作树，请刷新列表"));
        };
        // git worktree list always returns the main checkout (or bare repo) first.
        if index == 0 || tree.bare || found.next().is_some() {
            return Err(invalid("不能操作主工作树或重复的工作树记录"));
        }
        Ok(tree.clone())
    }

    /// Read either half of a worktree link. Relative links are resolved
    /// from the parent directory of the file containing the pointer.
    pub(super) fn pointer(&mut self, file: &Path, prefix: &str) -> Result<(PathBuf, bool)> {
        self.bind(file)?;
        let meta = fs::symlink_metadata(file)?;
        if !meta.is_file() || meta.len() > 64 * 1024 {
            return Err(invalid("工作树指针不是有效的普通文件"));
        }
        let contents = fs::read_to_string(file)?;
        let value = contents
            .trim_end_matches(['\r', '\n'])
            .strip_prefix(prefix)
            .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
            .ok_or_else(|| invalid("工作树指针格式无效"))?;
        let relative = Path::new(value).is_relative();
        let parent = file.parent().ok_or_else(|| invalid("缺少指针上级目录"))?;
        Ok((std::path::absolute(parent.join(value))?, relative))
    }

    /// The admin directory must be a direct child of this repository's own
    /// worktrees directory. Validate commondir before opening any checkout.
    pub(super) fn require_admin(&mut self, admin: &Path) -> Result<()> {
        let common = &self.owner.common_dir;
        let store = common.join("worktrees");
        reject_redirects(admin)?;
        if !admin.is_dir()
            || admin.canonicalize()?.parent() != Some(store.canonicalize()?.as_path())
        {
            return Err(invalid("工作树管理目录不属于此仓库"));
        }
        self.bind(admin)?;
        let (pointer, _) = self.pointer(&admin.join("commondir"), "")?;
        if pointer.canonicalize()? != self.owner.common_dir.canonicalize()? {
            return Err(invalid("工作树与公共 Git 目录不一致"));
        }
        Ok(())
    }

    pub(super) fn linked_admin(&mut self, root: &Path) -> Result<PathBuf> {
        reject_redirects(root)?;
        self.bind(root)?;
        let gitfile = root.join(".git");
        let (admin, _) = self.pointer(&gitfile, "gitdir: ")?;
        self.require_admin(&admin)?;
        let (back, _) = self.pointer(&admin.join("gitdir"), "")?;
        if back.canonicalize()? != gitfile.canonicalize()? {
            return Err(invalid("工作树的双向指针不一致，请先修复工作树"));
        }
        Ok(admin)
    }

    /// A new location can depend on an existing ancestor several levels up.
    /// Remember that ancestor and reject a different one on confirmation.
    pub(super) fn destination(&mut self, path: &Path, accept_empty: bool) -> Result<PathBuf> {
        let destination = self.absolute(path)?;
        if self.trees.iter().any(|t| t.path == destination) {
            return Err(invalid("工作树路径已登记，不能覆盖现有或离线工作树"));
        }
        let mut parent = destination.as_path();
        loop {
            match fs::symlink_metadata(parent) {
                Ok(meta) if meta.is_dir() => break,
                Ok(_) => return Err(invalid("目标路径已被文件或链接占用")),
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    parent = parent
                        .parent()
                        .ok_or_else(|| invalid("找不到目标的上级目录"))?;
                }
                Err(e) => return Err(e.into()),
            }
        }
        if parent == destination && (!accept_empty || fs::read_dir(parent)?.next().is_some()) {
            return Err(invalid("目标目录已存在且不能用作工作树"));
        }
        if !destination
            .strip_prefix(parent)
            .is_ok_and(|tail| tail.components().all(|c| matches!(c, Component::Normal(_))))
        {
            return Err(invalid("无法确认新工作树的上级目录"));
        }
        reject_redirects(parent)?;
        self.bind(parent)?;
        let resolved = parent.canonicalize()?;
        if resolved.starts_with(self.owner.common_dir.canonicalize()?)
            || resolved.starts_with(self.owner.git_dir.canonicalize()?)
            || resolved
                .components()
                .any(|c| c.as_os_str().eq_ignore_ascii_case(".git"))
        {
            return Err(invalid("无法在 Git 管理目录内建立工作树"));
        }
        Ok(destination)
    }
}

pub(super) fn reject_redirects(path: &Path) -> Result<()> {
    for dir in path.ancestors().filter(|p| p.file_name().is_some()) {
        let metadata = fs::symlink_metadata(dir)?;
        if is_redirect(&metadata) {
            return Err(invalid(format!(
                "工作树路径包含符号链接或目录联接 {}",
                dir.display()
            )));
        }
    }
    Ok(())
}

pub(super) fn is_redirect(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}
