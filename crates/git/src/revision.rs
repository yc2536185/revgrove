//! Immutable tree browsing. All paths inside Git come from NUL-framed tree
//! entries, not from a checkout. No smudge, textconv, LFS or submodule fetch.
#[path = "revision_activity.rs"]
mod activity;
#[path = "revision_catalog.rs"]
mod catalog;

pub use activity::{
    ActivityRecord, AuthorStat, DayStat, HistoryStats, REFLOG_LIMIT, Reflog, ReflogEntry,
    STATS_LIMIT,
};

use crate::{
    CancelToken, Error, ErrorKind, FileIdentity, Repository, Result, git_path, is_oid, process,
};
use std::{
    ffi::OsString,
    fs::{self, OpenOptions},
    io::{BufRead, Read, Write},
    path::{Component, Path, PathBuf},
    process::Command,
};

pub const TREE_ENTRY_LIMIT: usize = 50_000;
pub const REVISION_PREVIEW_LIMIT: usize = 1024 * 1024;
pub const REVISION_EXPORT_LIMIT: u64 = 64 * 1024 * 1024;
const TREE_BYTES: usize = 16 * 1024 * 1024;
const FIELD_BYTES: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeKind {
    Directory,
    File,
    Symlink,
    Submodule,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeEntry {
    pub path: PathBuf,
    pub oid: String,
    pub mode: String,
    pub kind: TreeKind,
    pub size: Option<u64>,
}

/// One immutable revision, in Git tree order. Search catalogs only need
/// names and object IDs. Blob sizes and contents are read on selection.
#[derive(Clone, Debug)]
pub struct TreeCatalog {
    pub commit: String,
    pub entries: std::sync::Arc<[TreeEntry]>,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevisionFile {
    pub oid: String,
    pub size: u64,
    pub bytes: Vec<u8>,
}

impl RevisionFile {
    pub fn truncated(&self) -> bool {
        (self.bytes.len() as u64) < self.size
    }
    pub fn binary(&self) -> bool {
        self.bytes.contains(&0)
    }
    pub fn complete_text(&self) -> Option<&str> {
        if self.truncated() || self.binary() {
            return None;
        }
        std::str::from_utf8(&self.bytes).ok()
    }
}

fn invalid(msg: &str) -> Error {
    Error::new(ErrorKind::InvalidInput, msg)
}
fn limit(msg: &str) -> Error {
    Error::new(ErrorKind::OutputLimit, msg)
}

fn field(
    reader: &mut impl BufRead,
    remaining: &mut usize,
    cancel: &CancelToken,
) -> Result<Vec<u8>> {
    cancel.check()?;
    let cap = FIELD_BYTES.min(*remaining);
    let mut data = Vec::new();
    let n = reader
        .by_ref()
        .take(cap as u64 + 1)
        .read_until(0, &mut data)?;
    if n > cap {
        return Err(limit("历史元数据超出预览上限"));
    }
    if data.pop() != Some(0) {
        return Err(Error::invalid("truncated history metadata"));
    }
    *remaining -= n;
    Ok(data)
}

fn tree_path(commit: &str, folder: &Path) -> Result<OsString> {
    if !is_oid(commit) {
        return Err(invalid("请选择完整提交 ID"));
    }
    let mut revision = OsString::from(format!("{commit}^{{commit}}"));
    for (i, part) in folder.components().enumerate() {
        let Component::Normal(name) = part else {
            return Err(invalid("请选择提交中的仓库相对目录"));
        };
        if name.eq_ignore_ascii_case(".git") || name.as_encoded_bytes().contains(&0) {
            return Err(invalid("无效的仓库相对目录"));
        }
        revision.push(if i == 0 { ":" } else { "/" });
        revision.push(name);
    }
    Ok(revision)
}

fn entry(row: &[u8], folder: &Path, recursive: bool) -> Result<TreeEntry> {
    let tab = row
        .iter()
        .position(|b| *b == b'\t')
        .ok_or_else(|| Error::invalid("tree entry"))?;
    let meta = std::str::from_utf8(&row[..tab]).map_err(|_| Error::invalid("tree metadata"))?;
    let mut parts = meta.split_ascii_whitespace();
    let (Some(mode), Some(kind), Some(oid)) = (parts.next(), parts.next(), parts.next()) else {
        return Err(Error::invalid("tree fields"));
    };
    let size = if recursive {
        "-"
    } else {
        parts.next().ok_or_else(|| Error::invalid("tree size"))?
    };
    if parts.next().is_some() {
        return Err(Error::invalid("tree fields"));
    }
    let kind = match (mode, kind) {
        ("040000", "tree") => TreeKind::Directory,
        ("100644" | "100755", "blob") => TreeKind::File,
        ("120000", "blob") => TreeKind::Symlink,
        ("160000", "commit") => TreeKind::Submodule,
        _ => return Err(Error::invalid("tree mode or type")),
    };
    if !is_oid(oid) {
        return Err(Error::invalid("tree object ID"));
    }
    let size = if size == "-" {
        None
    } else {
        Some(
            size.parse::<u64>()
                .map_err(|_| Error::invalid("tree size"))?,
        )
    };
    let name = git_path(&row[tab + 1..])?;
    let mut parts = name.components();
    let valid = if recursive {
        let bytes = name.as_os_str().as_encoded_bytes();
        !(cfg!(windows) && bytes.contains(&b'\\'))
            && bytes.split(|&b| b == b'/').all(|part| {
                !part.is_empty()
                    && part != b"."
                    && part != b".."
                    && !part.eq_ignore_ascii_case(b".git")
            })
            && parts.all(|p| matches!(p, Component::Normal(_)))
    } else {
        matches!((parts.next(),parts.next()),(Some(Component::Normal(n)),None) if !n.eq_ignore_ascii_case(".git") && n==name.as_os_str())
    };
    if !valid {
        return Err(Error::invalid("tree entry name"));
    }
    Ok(TreeEntry {
        path: folder.join(name),
        oid: oid.into(),
        mode: mode.into(),
        kind,
        size,
    })
}

impl Repository {
    fn revision_command(&self, subcommand: &str) -> Command {
        let mut cmd = self.command(subcommand);
        cmd.env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_ALLOW_PROTOCOL", "");
        cmd
    }

    /// List only the immediate children. An empty path denotes the root.
    /// Symbolic links and gitlinks are metadata, never navigation targets.
    pub fn tree_entries(
        &self,
        commit: &str,
        folder: &Path,
        cancel: &CancelToken,
    ) -> Result<Vec<TreeEntry>> {
        cancel.check()?;
        let mut cmd = self.revision_command("ls-tree");
        cmd.args(["-z", "--full-tree", "--long"])
            .arg(tree_path(commit, folder)?)
            .arg("--");
        process::run(&mut cmd, cancel, &[0], false, |reader, _| {
            let mut budget = TREE_BYTES;
            let mut entries = Vec::new();
            while !reader.fill_buf()?.is_empty() {
                if entries.len() >= TREE_ENTRY_LIMIT {
                    return Err(limit("单层目录超过 50,000 项"));
                }
                let row = field(reader, &mut budget, cancel)?;
                entries.push(entry(&row, folder, false)?);
            }
            // Git sorts names within each class. Keep that order within
            // folders and files, without Unicode-normalizing the raw names.
            entries.sort_by_key(|entry| entry.kind != TreeKind::Directory);
            cancel.check()?;
            Ok(entries)
        })
    }

    /// Stop the producer at the byte or entry limit. Do not drain a huge
    /// repository to populate a short list of suggestions.
    pub fn tree_catalog(&self, commit: &str, cancel: &CancelToken) -> Result<TreeCatalog> {
        cancel.check()?;
        let mut cmd = self.revision_command("ls-tree");
        cmd.args(["-r", "-t", "-z", "--full-tree"])
            .arg(tree_path(commit, Path::new(""))?)
            .arg("--");
        let mut entries = Vec::new();
        let result = process::run(&mut cmd, cancel, &[0], false, |reader, _| {
            let mut budget = TREE_BYTES;
            while !reader.fill_buf()?.is_empty() {
                if entries.len() >= TREE_ENTRY_LIMIT {
                    return Err(limit("历史树搜索上限"));
                }
                let row = field(reader, &mut budget, cancel)?;
                entries.push(entry(&row, Path::new(""), true)?);
            }
            Ok(())
        });
        cancel.check()?;
        let truncated = match result {
            Ok(()) => false,
            Err(e) if e.kind == ErrorKind::OutputLimit => true,
            Err(e) => return Err(e),
        };
        Ok(TreeCatalog {
            commit: commit.to_owned(),
            entries: entries.into(),
            truncated,
        })
    }

    /// A tree browser shows one selected blob, independently of commit diffs.
    /// Read at most the first MiB even for a very large local object.
    pub fn revision_file(&self, entry: &TreeEntry, cancel: &CancelToken) -> Result<RevisionFile> {
        self.read_revision_file(entry, REVISION_PREVIEW_LIMIT as u64, true, cancel)
    }

    fn read_revision_file(
        &self,
        entry: &TreeEntry,
        max: u64,
        prefix: bool,
        cancel: &CancelToken,
    ) -> Result<RevisionFile> {
        cancel.check()?;
        if !is_oid(&entry.oid)
            || entry.kind != TreeKind::File
            || !matches!(entry.mode.as_str(), "100644" | "100755")
        {
            return Err(invalid("只支持读取历史中的普通文件"));
        }
        let mut cmd = self.revision_command("cat-file");
        cmd.arg("--batch");
        let mut truncated = None;
        let result = process::run(&mut cmd, cancel, &[0], true, |reader, input| {
            let mut stdin = input.ok_or_else(|| Error::invalid("blob stdin"))?;
            writeln!(stdin, "{}", entry.oid)?;
            drop(stdin);
            let mut line = String::new();
            reader.by_ref().take(256).read_line(&mut line)?;
            let mut header = line.split_ascii_whitespace();
            let (Some(id), Some("blob"), Some(size), None) =
                (header.next(), header.next(), header.next(), header.next())
            else {
                return Err(invalid("本地没有可读的文件对象，未请求远程下载"));
            };
            let size = size
                .parse::<u64>()
                .map_err(|_| Error::invalid("blob size"))?;
            if id != entry.oid || entry.size.is_some_and(|expected| expected != size) {
                return Err(Error::invalid("unexpected revision object"));
            }
            if !prefix && size > max {
                return Err(limit("单文件另存上限为 64 MiB"));
            }
            let mut bytes = vec![0; size.min(max) as usize];
            for chunk in bytes.chunks_mut(64 * 1024) {
                cancel.check()?;
                reader.read_exact(chunk)?;
            }
            let file = RevisionFile {
                oid: id.into(),
                size,
                bytes,
            };
            if file.truncated() {
                // Stop the producer rather than draining the rest of the blob.
                truncated = Some(file);
                return Err(limit("Revision prefix complete"));
            }
            let mut newline = [0];
            reader.read_exact(&mut newline)?;
            if newline != *b"\n" {
                return Err(Error::invalid("blob terminator"));
            }
            Ok(file)
        });
        match (result, truncated) {
            (Err(e), Some(file)) if e.kind == ErrorKind::OutputLimit => Ok(file),
            (result, _) => result,
        }
    }

    /// Export exactly the stored blob, with no checkout conversion or remote
    /// downloads. The explicit destination must be new and outside the checkout.
    pub fn export_revision_file(
        &self,
        entry: &TreeEntry,
        destination: &Path,
        cancel: &CancelToken,
    ) -> Result<u64> {
        let target = self.inspect_export_destination(destination, cancel)?;
        let file = self.read_revision_file(entry, REVISION_EXPORT_LIMIT, false, cancel)?;
        if target != self.inspect_export_destination(destination, cancel)? {
            return Err(invalid("另存目录已变化，请重新选择保存位置"));
        }
        save_new(&target.0, target.1, cancel, |out| {
            for chunk in file.bytes.chunks(64 * 1024) {
                cancel.check()?;
                out.write_all(chunk)?;
            }
            Ok(())
        })?;
        Ok(file.size)
    }
}

// A single file needs no hard links or temporary sibling. Never open a
// pre-existing object, including an entry created after the last check.
fn save_new(
    path: &Path,
    parent_id: FileIdentity,
    cancel: &CancelToken,
    write: impl FnOnce(&mut fs::File) -> Result<()>,
) -> Result<()> {
    let parent = path.parent().ok_or_else(|| invalid("缺少保存目录"))?;
    let check_parent = || {
        cancel.check()?;
        if FileIdentity::read(parent)? != parent_id {
            return Err(invalid("保存目录已变化"));
        }
        Ok(())
    };
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(windows)]
    let _directory = {
        use std::os::windows::fs::OpenOptionsExt;
        const DELETE: u32 = 0x0001_0000;
        const GENERIC_WRITE: u32 = 0x4000_0000;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options
            .access_mode(GENERIC_WRITE | DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .share_mode(0);
        // Keep the checked path in place until the file is closed.
        FileIdentity::pin_local_directories(parent)?
    };
    check_parent()?;
    let mut out = options.open(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            invalid("目标文件已经存在，请选择其他名称")
        } else {
            e.into()
        }
    })?;
    #[cfg(not(windows))]
    let opened = FileIdentity::opened_file(&out)?;
    let result = (|| {
        check_parent()?;
        write(&mut out)?;
        cancel.check()?;
        out.sync_all()?;
        check_parent()
    })();
    if result.is_err() {
        #[cfg(windows)]
        discard_created_file(&out)?;
        #[cfg(not(windows))]
        if FileIdentity::single_file(path).is_ok_and(|id| id == opened) {
            fs::remove_file(path)?;
        }
    }
    result
}

// Delete on closing exactly this handle. A pathname lookup after dropping
// the handle could remove a different file created by a concurrent writer.
#[cfg(windows)]
fn discard_created_file(file: &fs::File) -> Result<()> {
    use std::os::windows::io::{AsRawHandle, RawHandle};
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetFileInformationByHandle(file: RawHandle, class: i32, info: *mut u8, size: u32)
        -> i32;
    }
    const FILE_DISPOSITION_INFO: i32 = 4;
    let mut delete = 1u8;
    // SAFETY: FILE_DISPOSITION_INFO holds a single BOOLEAN. The new file's
    // exclusive handle stays valid and was opened with DELETE access.
    if unsafe {
        SetFileInformationByHandle(file.as_raw_handle(), FILE_DISPOSITION_INFO, &mut delete, 1)
    } == 0
    {
        return Err(Error::new(
            ErrorKind::Io,
            format!(
                "写入未完成，系统无法清理新文件。{}",
                std::io::Error::last_os_error()
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod save_tests {
    use super::*;

    #[test]
    fn rollback_only_the_new_file_on_cancellation_failure_or_collision() {
        let parent = std::env::temp_dir().join(format!("sg-blob-rollback-{}", std::process::id()));
        fs::create_dir(&parent).unwrap();
        let id = FileIdentity::read(&parent).unwrap();
        let path = parent.join("new-file");
        let cancel = CancelToken::new();
        let err = save_new(&path, id, &cancel, |file| {
            file.write_all(b"partial")?;
            cancel.cancel();
            Ok(())
        })
        .unwrap_err();
        assert_eq!(err.kind, ErrorKind::Cancelled);
        assert!(!path.exists());
        let token = CancelToken::new();
        let err = save_new(&path, id, &token, |file| {
            file.write_all(b"partial")?;
            Err(std::io::Error::from(std::io::ErrorKind::WriteZero).into())
        })
        .unwrap_err();
        assert_eq!(
            err.message,
            std::io::Error::from(std::io::ErrorKind::WriteZero).to_string()
        );
        assert!(!path.exists());
        let wrong_parent = FileIdentity::read(parent.parent().unwrap()).unwrap();
        assert!(save_new(&path, wrong_parent, &token, |_| panic!("stale destination")).is_err());
        assert!(!path.exists());
        fs::write(&path, b"mine").unwrap();
        assert!(save_new(&path, id, &token, |_| panic!("overwrote a competitor")).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"mine");
        fs::remove_file(path).unwrap();
        fs::remove_dir(parent).unwrap();
    }
}
