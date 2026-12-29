use super::{FileIdentity, Result, invalid, windows};
use crate::identity::local::move_new;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::SystemTime,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Stamp {
    id: FileIdentity,
    parent: FileIdentity,
    pub len: u64,
    pub readonly: bool,
    modified: SystemTime,
}
pub(super) struct Pinned {
    _dirs: Vec<File>,
    pub file: File,
    pub stamp: Stamp,
}
impl Pinned {
    pub fn open(path: &Path) -> Result<Option<Self>> {
        if !windows::local(path) {
            return Err(invalid("请选择本机磁盘上的普通文件"));
        }
        let parent = path.parent().ok_or_else(|| invalid("缺少本地父目录"))?;
        let dirs = match windows::pin(parent) {
            Ok(dirs) => dirs,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(invalid("本地文件经过链接、云端占位符或不可用目录")),
        };
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if !meta.is_file() || meta.file_attributes() & windows::UNSAFE_ATTRIBUTES != 0 {
            return Err(invalid("文件不是普通的本机文件，已停止读取"));
        }
        let id =
            FileIdentity::single_file(path).map_err(|_| invalid("文件包含硬链接或路径已变化"))?;
        let file = OpenOptions::new()
            .read(true)
            .share_mode(1)
            .custom_flags(windows::CHECK_FLAGS)
            .open(path)?;
        let meta = file.metadata()?;
        if FileIdentity::opened_file(&file)? != id
            || meta.file_attributes() & windows::UNSAFE_ATTRIBUTES != 0
        {
            return Err(invalid("打开文件时路径或文件属性已变化"));
        }
        let stamp = Stamp {
            id,
            parent: FileIdentity::read(parent)?,
            len: meta.len(),
            modified: meta.modified()?,
            readonly: meta.permissions().readonly(),
        };
        Ok(Some(Self {
            _dirs: dirs,
            file,
            stamp,
        }))
    }
    pub fn matches_pointer(&mut self, bytes: &[u8]) -> Result<bool> {
        if self.stamp.len != bytes.len() as u64 {
            return Ok(false);
        }
        let mut data = vec![0; bytes.len()];
        self.file.read_exact(&mut data)?;
        Ok(data == bytes)
    }
}

pub(super) struct Temp {
    path: PathBuf,
    id: FileIdentity,
    parent: FileIdentity,
    published: bool,
    pub file: File,
}
impl Temp {
    pub fn create(folder: &Path) -> Result<Self> {
        static N: AtomicU64 = AtomicU64::new(0);
        let path = folder.join(format!(
            ".revgrove-lfs-{}-{}.tmp",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let parent = FileIdentity::read(folder)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .custom_flags(windows::CHECK_FLAGS)
            .share_mode(1 | 4)
            .open(&path)?;
        let id = FileIdentity::opened_file(&file)?;
        Ok(Self {
            path,
            file,
            id,
            parent,
            published: false,
        })
    }
    fn publish(&mut self, target: &Path) -> Result<()> {
        self.file.sync_all()?;
        if self.path.parent().and_then(|p| FileIdentity::read(p).ok()) != Some(self.parent)
            || FileIdentity::single_file(&self.path)? != self.id
            || FileIdentity::opened_file(&self.file)? != self.id
        {
            return Err(invalid("临时文件或上级目录被替换，停止写入"));
        }
        move_new(&self.path, target).map_err(|_| invalid("目标已存在或不可写，没有覆盖目标"))?;
        self.published = true;
        Ok(())
    }
    pub fn cache(mut self, target: &Path) -> Result<()> {
        self.publish(target)
    }
    pub fn materialize(mut self, target: &Path, original: Stamp, pointer: &[u8]) -> Result<()> {
        self.file.sync_all()?;
        let backup = self.path.with_extension("pointer");
        // Claim the original by rename. Verify what actually moved before
        // publishing. Neither a restore nor the new file may clobber a late
        // editor save, even if it appears between the two operations.
        move_new(target, &backup).map_err(|_| invalid("原指针已被占用或无法安全移出，未展开"))?;
        let same_pointer = || -> Result<bool> {
            let Some(mut file) = Pinned::open(&backup)? else {
                return Ok(false);
            };
            Ok(file.stamp == original && file.matches_pointer(pointer)?)
        };
        let outcome = if same_pointer().unwrap_or(false) {
            self.publish(target)
        } else {
            Err(invalid("工作区指针已变化，未展开"))
        };
        if let Err(err) = outcome {
            if move_new(&backup, target).is_err() {
                return Err(invalid(
                    "目标已变化，未覆盖新文件。原文件保留在同目录 .revgrove-lfs-*.pointer，请先核对",
                ));
            }
            return Err(err);
        }
        if !same_pointer().unwrap_or(false) || fs::remove_file(&backup).is_err() {
            return Err(invalid(
                "实体已展开。另有同目录 .revgrove-lfs-*.pointer 文件，请先核对",
            ));
        }
        Ok(())
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        if !self.published
            && self
                .path
                .parent()
                .and_then(|dir| FileIdentity::read(dir).ok())
                == Some(self.parent)
            && FileIdentity::single_file(&self.path).ok() == Some(self.id)
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}
