//! Use the standard <file>.lock convention so another Git writer cannot
//! interleave. Unknown bytes travel only through a verified private copy.
use super::invalid;
use revgrove_git::{FileIdentity, Result};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

const LIMIT: u64 = 2 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Stamp {
    pub id: FileIdentity,
    pub size: u64,
    modified: SystemTime,
    readonly: bool,
    limit: u64,
}

impl Stamp {
    pub fn read(path: &Path) -> Result<Self> {
        Self::read_bounded(path, LIMIT)
    }
    pub(crate) fn index(path: &Path) -> Result<Self> {
        Self::read_bounded(path, 64 * 1024 * 1024)
    }
    pub(crate) fn modified(&self) -> SystemTime {
        self.modified
    }
    fn read_bounded(path: &Path, limit: u64) -> Result<Self> {
        let id = FileIdentity::single_file(path)
            .map_err(|_| invalid("文件缺失、硬链接或被替换，不能安全操作"))?;
        let meta = fs::symlink_metadata(path)?;
        if meta.len() > limit {
            return Err(invalid(format!(
                "文件超过 {} MiB，已停止操作",
                limit / 1024 / 1024
            )));
        }
        Ok(Self {
            id,
            size: meta.len(),
            modified: meta.modified()?,
            readonly: meta.permissions().readonly(),
            limit,
        })
    }
    fn current(path: &Path, limit: u64) -> Result<Option<Self>> {
        match fs::symlink_metadata(path) {
            Ok(_) => Self::read_bounded(path, limit).map(Some),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
}

pub(crate) struct PendingFile {
    path: PathBuf,
    temp: PathBuf,
    parent: FileIdentity,
    original: Option<Stamp>,
    owned: Option<FileIdentity>,
}

impl PendingFile {
    pub fn begin(path: &Path, expected: Option<&Stamp>, copy: bool) -> Result<Self> {
        let parent = FileIdentity::read(path.parent().ok_or_else(|| invalid("缺少父目录"))?)?;
        let original = Stamp::current(path, expected.map_or(LIMIT, |s| s.limit))?;
        if original.as_ref() != expected || original.as_ref().is_some_and(|s| s.readonly) {
            return Err(invalid("原文件已经变化或为只读"));
        }
        let mut temp = path.as_os_str().to_owned();
        temp.push(".lock");
        let temp = PathBuf::from(temp);
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut out = options
            .open(&temp)
            .map_err(|_| invalid("文件已被锁定或不可写，已保留已有锁"))?;
        let owned = Some(FileIdentity::opened_file(&out)?);
        let staging = Self {
            path: path.to_owned(),
            temp,
            original,
            parent,
            owned,
        };
        if let Some(stamp) = expected {
            let source = File::open(path)?;
            if FileIdentity::opened_file(&source)? != stamp.id {
                return Err(invalid("原文件身份已变化"));
            }
            out.set_permissions(source.metadata()?.permissions())?;
            if copy && io::copy(&mut source.take(stamp.size + 1), &mut out)? != stamp.size {
                return Err(invalid("复制期间文件发生变化"));
            }
        }
        out.sync_all()?;
        Ok(staging)
    }

    pub fn temporary_path(&self) -> &Path {
        &self.temp
    }

    /// Git uses the input index timestamp as a stat-cache trust boundary.
    /// io::copy creates a newer file. Reset only our private index *before*
    /// Git reads it; the serialized result keeps Git's own timestamp.
    pub(crate) fn prepare_index_time(&self, limit: SystemTime) -> Result<()> {
        let original = self
            .original
            .as_ref()
            .ok_or_else(|| invalid("缺少原索引时间"))?;
        if !self.path.file_name().is_some_and(|name| name == "index")
            || FileIdentity::read(self.path.parent().unwrap())? != self.parent
            || Some(FileIdentity::single_file(&self.temp)?) != self.owned
        {
            return Err(invalid("待更新索引的位置或身份已变化"));
        }
        let modified = limit.min(original.modified);
        let file = OpenOptions::new().write(true).open(&self.temp)?;
        if Some(FileIdentity::opened_file(&file)?) != self.owned {
            return Err(invalid("待更新索引已被替换"));
        }
        file.set_modified(modified)?;
        file.sync_all()?;
        drop(file);
        let actual = Stamp::index(&self.temp)?;
        if Some(actual.id) != self.owned || actual.modified > modified {
            return Err(invalid("无法保留临时索引的时间边界，已停止更新"));
        }
        Ok(())
    }

    /// git config --file updates the private copy via its own atomic rename.
    pub fn record_replacement(&mut self) -> Result<()> {
        self.owned = Some(
            Stamp::read_bounded(
                &self.temp,
                self.original.as_ref().map_or(LIMIT, |s| s.limit),
            )?
            .id,
        );
        Ok(())
    }

    pub fn overwrite_empty(&self, bytes: &[u8]) -> Result<()> {
        let mut out = OpenOptions::new().read(true).write(true).open(&self.temp)?;
        if Some(FileIdentity::opened_file(&out)?) != self.owned || out.metadata()?.len() != 0 {
            return Err(invalid("本地忽略文件的写入锁已变化"));
        }
        out.write_all(bytes)?;
        out.sync_all()?;
        Ok(())
    }

    pub fn commit(mut self) -> Result<()> {
        let parent = self.path.parent().ok_or_else(|| invalid("缺少父目录"))?;
        if FileIdentity::read(parent)? != self.parent
            || Stamp::current(
                &self.path,
                self.original.as_ref().map_or(LIMIT, |s| s.limit),
            )? != self.original
            || Some(FileIdentity::single_file(&self.temp)?) != self.owned
        {
            return Err(invalid("提交期间路径或内容已变化，请重新确认"));
        }
        let file = OpenOptions::new().write(true).open(&self.temp)?;
        if Some(FileIdentity::opened_file(&file)?) != self.owned {
            return Err(invalid("待保存文件已被替换"));
        }
        file.sync_all()?;
        drop(file);
        fs::rename(&self.temp, &self.path)?;
        self.owned = None;
        Ok(())
    }
}

impl Drop for PendingFile {
    fn drop(&mut self) {
        if let Some(id) = self.owned
            && self.temp.parent().and_then(|p| FileIdentity::read(p).ok()) == Some(self.parent)
            && FileIdentity::single_file(&self.temp).ok() == Some(id)
        {
            let _ = fs::remove_file(&self.temp);
        }
    }
}
