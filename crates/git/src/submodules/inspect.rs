use super::{Submodule, SubmoduleState, invalid, offline, process, sanitized, valid_path};
use crate::{CancelToken, FileIdentity, Repository, Result};
use std::{collections::BTreeSet, fs, io, path::Path, process::Command};

/// Disable configured content programs for inspection. Checking status in a
/// nested checkout must not launch LFS or another repository's clean filter.
pub(super) fn disable_filters(
    repo: &Repository,
    cmd: &mut Command,
    cancel: &CancelToken,
) -> Result<()> {
    let mut config = offline(repo);
    config.args([
        "config",
        "--null",
        "--name-only",
        "--get-regexp",
        r"^filter\..*\.(clean|smudge|process|required)$",
    ]);
    let raw = process::capture(&mut config, cancel, &[0, 1]).map_err(sanitized)?;
    let mut names = BTreeSet::new();
    for row in raw.split(|b| *b == 0).filter(|s| !s.is_empty()) {
        let key = std::str::from_utf8(row).map_err(|_| invalid("过滤器名称无效"))?;
        let (prefix, _) = key
            .rsplit_once('.')
            .ok_or_else(|| invalid("过滤器配置无效"))?;
        if prefix.contains('=') || prefix.chars().any(char::is_control) || names.len() > 128 {
            return Err(invalid("无法安全停用自定义过滤器"));
        }
        names.insert(prefix);
    }
    for name in names {
        for value in ["clean=", "smudge=", "process=", "required=false"] {
            cmd.arg("-c").arg(format!("{name}.{value}"));
        }
    }
    Ok(())
}

/// Return false at the first absent component, never following a symlink,
/// junction, file or containing checkout in its place.
pub(super) fn directory(root: &Path, rel: &Path) -> Result<bool> {
    if !valid_path(rel) {
        return Err(invalid("子模块路径无效"));
    }
    let mut path = root.to_owned();
    for component in rel.components() {
        path.push(component);
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e.into()),
            Ok(meta) if !meta.is_dir() => return Err(invalid("子模块目录已被普通文件或链接替换")),
            Ok(_) => {
                FileIdentity::read(&path)
                    .map_err(|_| invalid("子模块路径包含目录联接或不可访问的目录"))?;
            }
        }
    }
    Ok(true)
}

fn allowed_admin(owner: &Repository, name: &str, target: &Path) -> Result<bool> {
    // Compare lexically before any stat of an untrusted pointer. A forged
    // UNC target must not make even a read-only preview open a network share.
    let mut normalized = std::path::PathBuf::new();
    for part in target.components() {
        if part == std::path::Component::ParentDir {
            if !normalized.pop() {
                return Ok(false);
            }
        } else {
            normalized.push(part);
        }
    }
    let rel = Path::new("modules").join(name);
    for root in [&owner.git_dir, &owner.common_dir] {
        if crate::watch::normalize(&root.join(&rel)) == crate::watch::normalize(&normalized)
            && directory(root, &rel)?
            && root.join(&rel).canonicalize()? == target.canonicalize()?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

impl Submodule {
    pub(super) fn inspect(&mut self, cancel: &CancelToken) -> Result<()> {
        if !valid_path(Path::new(&self.name)) {
            return Err(invalid("子模块名称包含路径跳转"));
        }
        if !directory(&self.repo.root, &self.direct)? {
            return Ok(());
        }
        let root = self.repo.root.join(&self.direct);
        let marker = root.join(".git");
        let expected = match fs::symlink_metadata(&marker) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if fs::read_dir(&root)?.next().is_some() {
                    self.state = SubmoduleState::Occupied;
                }
                return Ok(());
            }
            Err(e) => return Err(e.into()),
            Ok(m) if m.is_dir() => {
                FileIdentity::read(&marker).map_err(|_| invalid("子模块管理目录不能是链接"))?;
                marker.canonicalize()?
            }
            Ok(m) => {
                if m.len() > 65536 {
                    return Err(invalid("子模块指针过长"));
                }
                FileIdentity::single_file(&marker)
                    .map_err(|_| invalid("子模块指针不是普通文件"))?;
                let data = fs::read_to_string(&marker)?;
                let path = data
                    .trim_end_matches(['\r', '\n'])
                    .strip_prefix("gitdir: ")
                    .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
                    .ok_or_else(|| invalid("子模块 .git 指针无效"))?;
                let actual = root.join(path);
                if !allowed_admin(&self.repo, &self.name, &actual)? {
                    return Err(invalid("子模块指针指向仓库外的管理目录"));
                }
                actual.canonicalize()?
            }
        };
        if expected.join("commondir").try_exists()? {
            return Err(invalid("子模块存在独立的外部公共目录"));
        }
        let child = self.repo.git().open(&root, cancel)?;
        if child.bare
            || child.root.canonicalize()? != root.canonicalize()?
            || child.git_dir.canonicalize()? != expected
            || child.common_dir.canonicalize()? != expected
        {
            return Err(invalid("子模块检出目录或仓库身份与父仓库不符"));
        }
        let mut status = offline(&child);
        disable_filters(&child, &mut status, cancel)?;
        status.args([
            "status",
            "--porcelain=v2",
            "-z",
            "--no-renames",
            "--ignore-submodules=all",
            "--untracked-files=normal",
        ]);
        let changes = process::capture(&mut status, cancel, &[0]).map_err(sanitized)?;
        self.dirty = !changes.is_empty();
        self.untracked = changes.split(|b| *b == 0).any(|row| row.starts_with(b"? "));
        self.checkout = child.head.clone();
        self.checkout_branch = child.branch.clone();
        self.state = if self.checkout != self.index {
            SubmoduleState::RevisionChanged
        } else if self.dirty {
            SubmoduleState::Modified
        } else {
            SubmoduleState::Normal
        };
        self.child = Some(child);
        Ok(())
    }
}
