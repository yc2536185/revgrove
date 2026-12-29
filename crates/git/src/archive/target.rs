//! Stage in the chosen directory, then add the final name without replacement.
use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(PartialEq, Eq)]
pub(crate) struct Target {
    path: PathBuf,
    parent_id: FileIdentity,
}

fn local(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::Prefix;
        matches!(path.components().next(), Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    }
    #[cfg(not(windows))]
    {
        path.is_absolute()
    }
}

fn conflict() -> Error {
    invalid("目标已存在，请选择新的文件名")
}

impl Target {
    pub(crate) fn mail(
        repo: &Repository,
        destination: &Path,
        cancel: &CancelToken,
    ) -> Result<Self> {
        if !destination.extension().is_some_and(|ext| {
            ext.eq_ignore_ascii_case("patch") || ext.eq_ignore_ascii_case("mbox")
        }) {
            return Err(invalid("请选择仓库外的新文件，扩展名为 .patch 或 .mbox"));
        }
        let (path, parent_id) = repo.inspect_export_destination(destination, cancel)?;
        Ok(Self { path, parent_id })
    }
    pub(super) fn inspect(
        repo: &Repository,
        destination: &Path,
        cancel: &CancelToken,
    ) -> Result<Self> {
        cancel.check()?;
        if !destination
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
        {
            return Err(invalid(
                "请选择仓库外的新文件，使用本地绝对路径和 .zip 扩展名",
            ));
        }
        let (path, parent_id) = repo.inspect_export_destination(destination, cancel)?;
        Ok(Self { path, parent_id })
    }
}

impl Repository {
    /// Shared by ZIP and single-blob exports. Return the resolved path and
    /// directory identity together so callers can recheck both before I/O.
    pub(crate) fn inspect_export_destination(
        &self,
        destination: &Path,
        cancel: &CancelToken,
    ) -> Result<(PathBuf, FileIdentity)> {
        cancel.check()?;
        if !destination.is_absolute()
            || !local(destination)
            || destination.components().any(|part| match part {
                Component::ParentDir | Component::CurDir => true,
                Component::Normal(name) => !name.to_str().is_some_and(safe_component),
                _ => false,
            })
            || !destination
                .to_str()
                .is_some_and(|s| !s.ends_with(['.', ' ', '/', '\\']))
        {
            return Err(invalid("请选择仓库外的新文件，使用有效的本地绝对路径"));
        }
        let requested = destination
            .parent()
            .ok_or_else(|| invalid("请选择已有的保存目录"))?;
        // Check each component before canonicalization can erase evidence
        // of a directory link or junction. On Windows use the same local
        // drive and sharing rules as publication, before preparing a blob
        // or archive. These handles do not outlive this preflight.
        #[cfg(windows)]
        let _directories = FileIdentity::pin_local_directories(requested)
            .map_err(|_| invalid("请使用可访问且未被占用的本机普通目录"))?;
        #[cfg(not(windows))]
        for ancestor in requested.ancestors().collect::<Vec<_>>().into_iter().rev() {
            cancel.check()?;
            FileIdentity::read(ancestor)
                .map_err(|_| invalid("保存目录不存在、不可访问或包含目录链接"))?;
        }
        let parent = requested.canonicalize()?;
        if !local(&parent)
            || !parent.is_dir()
            || parent
                .components()
                .any(|p| p.as_os_str().eq_ignore_ascii_case(".git"))
        {
            return Err(invalid("保存目录不可用或位于 Git 管理目录内"));
        }
        let path = parent.join(
            destination
                .file_name()
                .ok_or_else(|| invalid("缺少文件名"))?,
        );
        match fs::symlink_metadata(&path) {
            Ok(_) => return Err(conflict()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
        // Check actual directory identities, including alternate casing,
        // junctions and worktrees outside the main checkout.
        let ancestors = parent
            .ancestors()
            .map(FileIdentity::read)
            .collect::<io::Result<Vec<_>>>()?;
        let worktrees = self.worktrees(cancel)?;
        for root in [&self.root, &self.git_dir, &self.common_dir]
            .into_iter()
            .chain(worktrees.iter().map(|w| &w.path))
        {
            cancel.check()?;
            let dir = match root.canonicalize() {
                Ok(path) => path,
                Err(err) if err.kind() == io::ErrorKind::NotFound && !parent.starts_with(root) => {
                    continue;
                }
                Err(err) => return Err(err.into()),
            };
            if ancestors.contains(&FileIdentity::read(&dir)?) {
                return Err(invalid("请将文件保存在当前仓库和所有关联工作树之外"));
            }
        }
        Ok((path, ancestors[0]))
    }
}

impl Target {
    pub(crate) fn publish(
        &self,
        input: &mut impl Read,
        expected: u64,
        cancel: &CancelToken,
        recheck: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        cancel.check()?;
        let parent = self.path.parent().ok_or_else(|| invalid("缺少保存目录"))?;
        #[cfg(windows)]
        let _directories = FileIdentity::pin_local_directories(parent)?;
        // A preflight on the same name cannot protect the subsequent open.
        // Refuse a changed destination before writing even a temporary file.
        if FileIdentity::read(parent)? != self.parent_id {
            return Err(invalid("保存目录已变化，请重新选择"));
        }
        let temp = self.path.with_file_name(format!(
            ".sg-archive-{}-{}.tmp",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(1 | 4); // FILE_SHARE_READ | FILE_SHARE_DELETE
        }
        let mut file = options.open(&temp)?;
        let staged = Staged {
            identity: FileIdentity::opened_file(&file)?,
            path: temp,
        };
        if copy_checked(input, &mut file, cancel)? != expected {
            return Err(Error::invalid("导出长度发生变化"));
        }
        file.sync_all()?;
        recheck()?;
        if FileIdentity::single_file(&staged.path)? != staged.identity {
            return Err(invalid("临时文件已变化，请重新预览"));
        }
        // The link operation is the commit point. A target created after the
        // last check wins. Never fall back to rename (which may overwrite).
        cancel.check()?;
        fs::hard_link(&staged.path, &self.path).map_err(|err| {
            if err.kind() == io::ErrorKind::AlreadyExists {
                conflict()
            } else {
                Error::new(
                    ErrorKind::Io,
                    format!("无法发布文件，请选择支持硬链接的本地目录。{err}"),
                )
            }
        })
    }
}

struct Staged {
    identity: FileIdentity,
    path: PathBuf,
}

impl Drop for Staged {
    fn drop(&mut self) {
        if FileIdentity::read(&self.path).is_ok_and(|id| id == self.identity) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_parent_never_receives_even_a_temporary_archive() {
        struct Unread;
        impl Read for Unread {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                panic!("must reject before copying")
            }
        }
        let dir = std::env::temp_dir().join(format!("sg-archive-parent-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let old = dir.join("out");
        let parked = dir.join("parked");
        fs::create_dir(&old).unwrap();
        let target = Target {
            path: old.join("target.zip"),
            parent_id: FileIdentity::read(&old).unwrap(),
        };
        fs::rename(&old, &parked).unwrap();
        fs::create_dir(&old).unwrap();
        let result = target.publish(&mut Unread, 8, &CancelToken::new(), || {
            panic!("not published")
        });
        assert!(result.is_err());
        for path in [&old, &parked, &dir] {
            fs::remove_dir(path).unwrap();
        }
    }

    #[test]
    fn last_moment_cancellation_or_conflict_keeps_staged_bytes_private() {
        let dir = std::env::temp_dir().join(format!("sg-archive-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let target = Target {
            path: dir.join("target.zip"),
            parent_id: FileIdentity::read(&dir).unwrap(),
        };
        let source = dir.join("source");
        fs::write(&source, b"prepared").unwrap();
        let signal = CancelToken::new();
        let err = target
            .publish(&mut File::open(&source).unwrap(), 8, &signal, || {
                signal.cancel();
                Ok(())
            })
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::Cancelled);
        assert!(!target.path.exists());
        let token = CancelToken::new();
        let result = target.publish(&mut File::open(&source).unwrap(), 8, &token, || {
            fs::write(&target.path, b"competing writer")?;
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&target.path).unwrap(), b"competing writer");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        fs::remove_file(&target.path).unwrap();
        fs::remove_file(&source).unwrap();
        fs::remove_dir(&dir).unwrap();
    }
}
