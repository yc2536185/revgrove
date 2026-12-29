//! Bounded, read-only previews. Never ask Git to textconv, smudge, follow a
//! symbolic link, or fetch an object missing from a partial clone.

use crate::{
    CancelToken, Change, DiffTarget, Error, ErrorKind, Repository, Result,
    diff::validate_file_path, git_path, is_oid, line, process,
};
use std::{
    fs::{self, Metadata, OpenOptions},
    io::{self, BufRead, Read, Write},
    path::{Path, PathBuf},
    process::Command,
};

/// Maximum bytes retained per side before image decoding.
pub const PREVIEW_LIMIT: u64 = 16 * 1024 * 1024;
/// Upper bound when only the beginning of the file can be displayed.
pub const PREVIEW_PREFIX: usize = 64 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PreviewSource {
    /// A resolved commit ID, not a moving branch name.
    Tree(String),
    Index,
    WorkingTree,
}

#[derive(Debug, Eq, PartialEq)]
pub enum PreviewContent {
    Bytes(Vec<u8>),
    /// Never pass incomplete bytes to a decoder or stage them.
    Prefix(Vec<u8>),
    /// The OID and size refer to LFS content, not the pointer blob.
    Lfs {
        oid: String,
        size: u64,
    },
}

#[derive(Debug, Eq, PartialEq)]
pub struct PreviewFile {
    pub source: PreviewSource,
    pub path: PathBuf,
    /// Only the tree/index sides have authoritative Git object IDs.
    pub oid: Option<String>,
    pub mode: Option<String>,
    pub size: u64,
    pub content: PreviewContent,
}

impl PreviewFile {
    /// A historical file view can retain the exact pointer bytes for reading.
    pub fn is_lfs_pointer(&self) -> bool {
        match &self.content {
            PreviewContent::Lfs { .. } => true,
            PreviewContent::Bytes(data) => data.len() <= 1024 && lfs_pointer(data).is_some(),
            PreviewContent::Prefix(_) => false,
        }
    }
}

#[derive(Debug, Default, Eq, PartialEq)]
pub struct PreviewPair {
    pub old: Option<PreviewFile>,
    pub new: Option<PreviewFile>,
}

fn invalid(msg: &'static str) -> Error {
    Error::new(ErrorKind::InvalidInput, msg)
}

pub(crate) fn file_path(path: &Path) -> Result<()> {
    validate_file_path(path)?;
    for part in path.iter() {
        if part.eq_ignore_ascii_case(".git") {
            return Err(invalid("无法预览 Git 管理目录"));
        }
        #[cfg(windows)]
        {
            let name = part.to_string_lossy();
            let stem = name
                .split('.')
                .next()
                .unwrap_or_default()
                .trim_end()
                .to_ascii_uppercase();
            if name.ends_with([' ', '.'])
                || name.contains(':')
                || matches!(
                    stem.as_str(),
                    "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
                )
                || (stem.len() == 4
                    && (stem.starts_with("LPT") || stem.starts_with("COM"))
                    && stem.as_bytes()[3].is_ascii_digit())
            {
                return Err(invalid("Windows 文件名无效或指向设备"));
            }
        }
    }
    Ok(())
}

fn classify(data: Vec<u8>, size: u64) -> PreviewContent {
    if size > PREVIEW_LIMIT {
        return PreviewContent::Prefix(data);
    }
    if data.len() <= 1024
        && let Some((oid, size)) = lfs_pointer(&data)
    {
        return PreviewContent::Lfs {
            oid: oid.to_owned(),
            size,
        };
    }
    PreviewContent::Bytes(data)
}

pub(crate) fn lfs_pointer(data: &[u8]) -> Option<(&str, u64)> {
    let mut lines = std::str::from_utf8(data).ok()?.lines();
    if lines.next()? != "version https://git-lfs.github.com/spec/v1" {
        return None;
    }
    let mut oid = None;
    let mut size = None;
    for line in lines {
        if let Some(value) = line.strip_prefix("oid sha256:")
            && oid.is_none()
            && value.len() == 64
            && value.bytes().all(|b| b.is_ascii_hexdigit())
        {
            oid = Some(value);
        } else if let Some(value) = line.strip_prefix("size ")
            && size.is_none()
            && value.bytes().all(|b| b.is_ascii_digit())
        {
            size = Some(value.parse().ok()?);
        } else if !line.starts_with("ext-") {
            return None;
        }
    }
    Some((oid?, size?))
}

fn read_body(reader: &mut impl Read, size: u64, cancel: &CancelToken) -> Result<Vec<u8>> {
    let count = if size > PREVIEW_LIMIT {
        PREVIEW_PREFIX
    } else {
        size as usize
    };
    let mut bytes = vec![0; count];
    for chunk in bytes.chunks_mut(PREVIEW_PREFIX) {
        cancel.check()?;
        reader.read_exact(chunk)?;
    }
    Ok(bytes)
}

fn is_link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    meta.is_symlink()
}

/// Check every path component, including junctions on Windows. A deleted
/// directory is an absent side, not an instruction to read an ancestor.
pub(crate) fn worktree_meta(root: &Path, path: &Path) -> Result<Option<Metadata>> {
    let mut current = root.to_path_buf();
    let mut components = path.iter().peekable();
    while let Some(part) = components.next() {
        current.push(part);
        let meta = match fs::symlink_metadata(&current) {
            Ok(value) => value,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if is_link(&meta) {
            return Err(invalid("不预览符号链接、联接点或重解析点"));
        }
        if components.peek().is_none() {
            if !meta.is_file() {
                return Err(invalid("只能预览普通文件"));
            }
            return Ok(Some(meta));
        }
        if !meta.is_dir() {
            return Err(invalid("父路径不是目录"));
        }
    }
    Err(invalid("缺少文件路径"))
}

impl Repository {
    /// Match the same old/new sources as `diff_change`, including a first
    /// parent, unborn HEAD, staged rename with unstaged edits, and deletion.
    pub fn preview_change(
        &self,
        target: &DiffTarget,
        change: &Change,
        cancel: &CancelToken,
    ) -> Result<PreviewPair> {
        use PreviewSource::*;
        cancel.check()?;
        let path = change.path.as_path();
        let old = change.old_path.as_deref().unwrap_or(path);
        file_path(path)?;
        file_path(old)?;
        if matches!(
            target,
            DiffTarget::Worktree | DiffTarget::Staged | DiffTarget::Untracked
        ) {
            self.require_checkout()?;
            if change.is_conflicted() {
                return Err(invalid("冲突文件没有唯一的暂存版本"));
            }
        }
        let (left, right) = match target {
            DiffTarget::Untracked => (None, WorkingTree),
            DiffTarget::Worktree => (Some(Index), WorkingTree),
            DiffTarget::Staged => (self.head.clone().map(Tree), Index),
            DiffTarget::Range(a, b) => (
                Some(Tree(self.commit_id(a, cancel)?)),
                Tree(self.commit_id(b, cancel)?),
            ),
            DiffTarget::Commit(rev) => {
                let id = self.commit_id(rev, cancel)?;
                let mut cmd = self.preview_command("rev-list");
                cmd.args([
                    "--parents",
                    "--max-count=1",
                    "--no-abbrev-commit",
                    &id,
                    "--",
                ]);
                let data = metadata_output(&mut cmd, cancel)?;
                let mut ids = line(&data)?.split_ascii_whitespace();
                let resolved = ids
                    .next()
                    .filter(|oid| oid.eq_ignore_ascii_case(&id))
                    .ok_or_else(|| Error::invalid("preview commit"))?;
                let parent = ids.next();
                if parent.is_some_and(|oid| !is_oid(oid)) {
                    return Err(Error::invalid("preview parent"));
                }
                (
                    parent.map(|oid| Tree(oid.to_owned())),
                    Tree(resolved.to_owned()),
                )
            }
        };
        let left_path = if *target == DiffTarget::Worktree && !matches!(change.worktree, 'R' | 'C')
        {
            path
        } else {
            old
        };
        let old = match left {
            None => None,
            Some(source) => self.read_preview(source, left_path, cancel)?,
        };
        let new = self.read_preview(right, path, cancel)?;
        if old.is_none() && new.is_none() {
            return Err(invalid("当前版本中没有该文件，请刷新"));
        }
        Ok(PreviewPair { old, new })
    }

    pub(crate) fn preview_command(&self, subcommand: &str) -> Command {
        let mut cmd = self.command(subcommand);
        cmd.env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_LFS_SKIP_SMUDGE", "1")
            .env("GIT_NO_REPLACE_OBJECTS", "1");
        cmd
    }

    pub(crate) fn read_preview(
        &self,
        source: PreviewSource,
        path: &Path,
        cancel: &CancelToken,
    ) -> Result<Option<PreviewFile>> {
        cancel.check()?;
        let mut cmd = match &source {
            PreviewSource::Tree(id) => {
                let mut c = self.preview_command("ls-tree");
                c.args(["--full-tree", "-z", id, "--"]);
                c
            }
            PreviewSource::Index => {
                let mut c = self.preview_command("ls-files");
                c.args(["--stage", "-z", "--"]);
                c
            }
            PreviewSource::WorkingTree => return self.preview_worktree(path, cancel),
        };
        let output = metadata_output(cmd.arg(path), cancel)?;
        if output.is_empty() {
            return Ok(None);
        }
        let record = output
            .strip_suffix(b"\0")
            .ok_or_else(|| Error::invalid("unterminated file record"))?;
        if record.contains(&0) {
            return Err(invalid("仅支持预览单个已解决的文件"));
        }
        let mut row = record.splitn(2, |&b| b == b'\t');
        let info = line(
            row.next()
                .ok_or_else(|| Error::invalid("missing blob attributes"))?,
        )?;
        let name = git_path(
            row.next()
                .ok_or_else(|| Error::invalid("missing blob path"))?,
        )?;
        if name != path {
            return Err(invalid("预览路径与选择的文件不匹配"));
        }
        let fields = info.split_ascii_whitespace().collect::<Vec<_>>();
        let (mode, oid) = match (&source, fields.as_slice()) {
            (PreviewSource::Tree(_), [mode, "blob", id]) => (*mode, *id),
            (PreviewSource::Index, [mode, id, "0"]) => (*mode, *id),
            _ => return Err(invalid("目录、子模块和未解决的索引项不支持预览")),
        };
        if !matches!(mode, "100644" | "100755") || !is_oid(oid) {
            return Err(invalid("仅预览普通 Git 文件，拒绝符号链接"));
        }
        let (size, data) = self.preview_blob(oid, cancel)?;
        Ok(Some(PreviewFile {
            source,
            path: name,
            oid: Some(oid.to_owned()),
            mode: Some(mode.to_owned()),
            size,
            content: classify(data, size),
        }))
    }

    pub(crate) fn preview_blob(&self, oid: &str, cancel: &CancelToken) -> Result<(u64, Vec<u8>)> {
        let mut cmd = self.preview_command("cat-file");
        cmd.arg("--batch");
        let mut prefix = None;
        let output = process::run(&mut cmd, cancel, &[0], true, |reader, input| {
            let mut stdin = input.ok_or_else(|| Error::invalid("preview stdin"))?;
            writeln!(stdin, "{oid}")?;
            drop(stdin);
            let mut header = String::new();
            reader.by_ref().take(256).read_line(&mut header)?;
            let parts = header
                .trim_end()
                .split_ascii_whitespace()
                .collect::<Vec<_>>();
            let [id, "blob", size] = parts.as_slice() else {
                return Err(invalid("本地缺少此文件对象，预览不会下载远程对象"));
            };
            if *id != oid {
                return Err(Error::invalid("unexpected preview object"));
            }
            let size = size
                .parse::<u64>()
                .map_err(|_| Error::invalid("preview blob size"))?;
            let data = read_body(reader, size, cancel)?;
            if size > PREVIEW_LIMIT {
                // Returning an error makes process::run stop the producer
                // instead of waiting for an unbounded object on a full pipe.
                prefix = Some((size, data));
                return Err(Error::new(
                    ErrorKind::OutputLimit,
                    "Preview prefix complete",
                ));
            }
            let mut separator = [0];
            reader.read_exact(&mut separator)?;
            if separator != *b"\n" {
                return Err(Error::invalid("preview blob terminator"));
            }
            Ok((size, data))
        });
        match (output, prefix) {
            (Err(e), Some(value)) if e.kind == ErrorKind::OutputLimit => Ok(value),
            (result, _) => result,
        }
    }

    fn preview_worktree(&self, path: &Path, cancel: &CancelToken) -> Result<Option<PreviewFile>> {
        let Some(initial) = worktree_meta(&self.root, path)? else {
            return Ok(None);
        };
        let full = self.root.join(path);
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x00200000;
            options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let mut file = options.open(&full)?;
        let meta = file.metadata()?;
        let resolved = full.canonicalize()?;
        if !meta.is_file()
            || is_link(&meta)
            || initial.len() != meta.len()
            || !resolved.starts_with(self.root.canonicalize()?)
            || resolved.starts_with(self.git_dir.canonicalize()?)
            || resolved.starts_with(self.common_dir.canonicalize()?)
            || worktree_meta(&self.root, path)?.is_none()
        {
            return Err(invalid("工作区文件已变化，请刷新后再试"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.dev() != initial.dev() || meta.ino() != initial.ino() {
                return Err(invalid("读取期间文件已被替换"));
            }
        }
        let size = meta.len();
        let data = read_body(&mut file, size, cancel)?;
        let after = file.metadata()?;
        if after.len() != size || meta.modified().ok() != after.modified().ok() {
            return Err(invalid("读取期间文件已变化，请刷新后再试"));
        }
        Ok(Some(PreviewFile {
            source: PreviewSource::WorkingTree,
            path: path.to_owned(),
            oid: None,
            mode: None,
            size,
            content: classify(data, size),
        }))
    }
}

// A selected file should produce one short record. Refuse directory-shaped
// selections before buffering an entire repository listing.
fn metadata_output(cmd: &mut Command, cancel: &CancelToken) -> Result<Vec<u8>> {
    process::run(cmd, cancel, &[0], false, |reader, _| {
        let mut output = vec![];
        reader
            .take(PREVIEW_PREFIX as u64 + 1)
            .read_to_end(&mut output)?;
        if output.len() > PREVIEW_PREFIX {
            return Err(invalid("预览需要唯一的文件记录"));
        }
        Ok(output)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointers_require_valid_header_oid_and_size() {
        let title = "version https://git-lfs.github.com/spec/v1";
        let oid = "a".repeat(64);
        let data = format!("{title}\r\noid sha256:{oid}\r\nsize 4000000000\r\n");
        assert_eq!(
            lfs_pointer(data.as_bytes()),
            Some((oid.as_str(), 4_000_000_000))
        );
        for invalid in [
            data.replace("sha256:", "sha1:"),
            data.replace("size 4", "size -4"),
            data.replace("aaaa", "gggg"),
            format!("{data}size 9\n"),
            format!("looks like\n{data}"),
        ] {
            assert_eq!(lfs_pointer(invalid.as_bytes()), None);
        }
    }
}
