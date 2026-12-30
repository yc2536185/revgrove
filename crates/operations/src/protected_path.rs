//! Validate paths independently of Git's pathspec parsing. Even a literal
//! pathspec may select an entire directory if the original file was replaced.
use super::invalid;
use revgrove_git::{CancelToken, FileIdentity, Repository, Result, journal::parallel_reads};
use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CheckedPath {
    pub relative: PathBuf,
    pub parent: PathBuf,
    pub parent_id: FileIdentity,
    pub file_id: Option<FileIdentity>,
    pub bytes: u64,
    pub readonly: bool,
}

pub(super) fn validate_relative(path: &Path) -> Result<()> {
    if path.as_os_str().is_empty() || path.to_str().is_none() {
        return Err(invalid("文件名为空或无法按 UTF-8 传给 Git"));
    }
    for component in path.components() {
        let Component::Normal(name) = component else {
            return Err(invalid("请选择仓库内的普通文件"));
        };
        let text = name.to_string_lossy();
        if text.eq_ignore_ascii_case(".git")
            || text.contains('\0')
            || (cfg!(windows)
                && (text.contains(':')
                    || text.ends_with(['.', ' '])
                    || text.eq_ignore_ascii_case("git~1")))
        {
            return Err(invalid("不能操作 Git 管理路径或 Windows 备用数据流"));
        }
    }
    Ok(())
}

impl CheckedPath {
    pub fn capture(repo: &Repository, relative: &Path) -> Result<Self> {
        validate_relative(relative)?;
        let full = repo.root.join(relative);
        let mut path = repo.root.clone();
        let mut state = Self {
            relative: relative.to_owned(),
            parent: path.clone(),
            parent_id: FileIdentity::read(&path)?,
            file_id: None,
            bytes: 0,
            readonly: false,
        };
        for part in relative.components() {
            path.push(part);
            let meta = match fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(e) if e.kind() == ErrorKind::NotFound => break,
                Err(e) => return Err(e.into()),
            };
            if path == full {
                state.file_id =
                    Some(FileIdentity::single_file(&path).map_err(|_| {
                        invalid(format!("不能选择目录或链接 {}", relative.display()))
                    })?);
                state.bytes = meta.len();
                state.readonly = meta.permissions().readonly();
            } else {
                let id = FileIdentity::read(&path).map_err(|_| {
                    invalid(format!("上级路径包含链接或无法访问 {}", path.display()))
                })?;
                if !meta.is_dir() || path.join(".git").try_exists()? {
                    return Err(invalid("父目录被文件替换或包含嵌套仓库"));
                }
                state.parent = path.clone();
                state.parent_id = id;
            }
        }
        Ok(state)
    }
}

/// One pass only. A second, independent pass compares all existing and
/// absent ancestors as well as each file and its last-write timestamp.
/// Never reuse this state between a preview and a confirmed operation.
#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct CheckoutPass {
    directories: BTreeMap<PathBuf, Option<FileIdentity>>,
    modified: Vec<Option<SystemTime>>,
}

impl CheckoutPass {
    /// Each observation owns a fresh directory map. On a share, overlap a
    /// bounded number of metadata reads. Two partitions which observed
    /// different identities for the same ancestor invalidate the whole pass.
    pub fn observe(
        repo: &Repository,
        paths: &[PathBuf],
        cancel: &CancelToken,
    ) -> Result<(Self, Vec<CheckedPath>)> {
        let lanes = if crate::checkout::unc_checkout(&repo.root) {
            crate::checkout::NETWORK_WORKERS
        } else {
            1
        };
        Self::read_chunk(repo, paths, cancel, lanes)
    }

    fn read_chunk(
        repo: &Repository,
        paths: &[PathBuf],
        cancel: &CancelToken,
        lanes: usize,
    ) -> Result<(Self, Vec<CheckedPath>)> {
        if lanes > 1 && paths.len() >= 48 {
            let (left, right) = paths.split_at(paths.len() / 2);
            let ((mut pass, mut first), (last, second)) = parallel_reads(
                || Self::read_chunk(repo, left, cancel, lanes / 2),
                || Self::read_chunk(repo, right, cancel, lanes / 2),
            )?;
            for (path, id) in last.directories {
                if pass
                    .directories
                    .insert(path, id)
                    .is_some_and(|seen| seen != id)
                {
                    return Err(invalid("检查期间父目录发生变化，请刷新核对"));
                }
            }
            pass.modified.extend(last.modified);
            first.extend(second);
            return Ok((pass, first));
        }
        let mut pass = Self::default();
        let files = paths
            .iter()
            .map(|path| {
                if cancel.is_cancelled() {
                    return Err(revgrove_git::Error {
                        kind: revgrove_git::ErrorKind::Cancelled,
                        code: None,
                        message: "已取消检出检查".into(),
                    });
                }
                pass.capture(repo, path)
            })
            .collect::<Result<_>>()?;
        Ok((pass, files))
    }

    pub fn directory_count(&self) -> usize {
        self.directories.len()
    }

    fn directory(&mut self, path: &Path, root: bool) -> Result<Option<FileIdentity>> {
        if let Some(id) = self.directories.get(path) {
            return Ok(*id);
        }
        let id = FileIdentity::directory_if_present(path).map_err(|_| {
            invalid(format!(
                "上级目录被替换、包含链接或无法访问 {}",
                path.display()
            ))
        })?;
        if id.is_some() && !root {
            match fs::symlink_metadata(path.join(".git")) {
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
                Ok(_) => return Err(invalid("父目录包含嵌套仓库")),
            }
        }
        self.directories.insert(path.to_owned(), id);
        Ok(id)
    }

    pub fn capture(&mut self, repo: &Repository, relative: &Path) -> Result<CheckedPath> {
        validate_relative(relative)?;
        let mut path = repo.root.clone();
        let mut state = CheckedPath {
            relative: relative.to_owned(),
            parent: path.clone(),
            parent_id: self
                .directory(&path, true)?
                .ok_or_else(|| invalid("工作树不存在"))?,
            file_id: None,
            bytes: 0,
            readonly: false,
        };
        for part in relative
            .parent()
            .ok_or_else(|| invalid("缺少文件路径"))?
            .components()
        {
            path.push(part);
            let Some(id) = self.directory(&path, false)? else {
                path.pop();
                state.parent = path;
                self.modified.push(None);
                return Ok(state);
            };
            state.parent_id = id;
        }
        state.parent = path;
        match FileIdentity::single_file_info(&repo.root.join(relative)) {
            Ok((id, meta)) => {
                state.file_id = Some(id);
                state.bytes = meta.len();
                state.readonly = meta.permissions().readonly();
                self.modified.push(Some(meta.modified()?));
            }
            Err(e) if e.kind() == ErrorKind::NotFound => self.modified.push(None),
            Err(_) => {
                return Err(invalid(format!(
                    "无法核对普通文件或路径包含链接 {}",
                    relative.display()
                )));
            }
        }
        Ok(state)
    }
}
