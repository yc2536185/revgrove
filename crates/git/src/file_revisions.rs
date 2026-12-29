//! Compare two immutable entries from one --follow walk. Both paths may
//! have been reused by unrelated files between the two selected commits.
use crate::{
    CancelToken, DiffOptions, Error, ErrorKind, FileHistoryEntry, PREVIEW_LIMIT, PreviewContent,
    PreviewFile, PreviewPair, PreviewSource, Repository, Result, capture, is_oid, line, preview,
};
use std::path::PathBuf;

mod patch;
pub use patch::{FilePairEndpoint, FilePairPatch};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileRevision {
    pub commit: String,
    pub path: PathBuf,
    pub deleted: bool,
}

impl From<&FileHistoryEntry> for FileRevision {
    fn from(entry: &FileHistoryEntry) -> Self {
        Self {
            commit: entry.id.clone(),
            path: entry.path.clone(),
            deleted: entry.kind == 'D',
        }
    }
}

#[derive(Debug)]
pub struct FileRevisionDiff {
    pub files: PreviewPair,
    pub content: RevisionContent,
}

#[derive(Debug)]
pub enum RevisionContent {
    Identical,
    /// For reading only. Blob-to-blob headers contain object IDs, not paths.
    Patch(Vec<u8>),
    Paged(&'static str),
}

fn invalid(message: &'static str) -> Error {
    Error::new(ErrorKind::InvalidInput, message)
}

impl Repository {
    pub(crate) fn history_file(
        &self,
        entry: &FileRevision,
        cancel: &CancelToken,
    ) -> Result<Option<PreviewFile>> {
        preview::file_path(&entry.path)?;
        if !is_oid(&entry.commit) {
            return Err(invalid("文件历史需要完整提交 ID"));
        }
        let mut resolve = self.preview_command("rev-parse");
        resolve
            .args(["--verify", "--end-of-options"])
            .arg(format!("{}^{{commit}}", entry.commit));
        let resolved = capture(&mut resolve, cancel, &[0])?;
        if !line(&resolved)?.eq_ignore_ascii_case(&entry.commit) {
            return Err(invalid("所选提交 ID 与实际对象不一致"));
        }
        let file = self.read_preview(
            PreviewSource::Tree(entry.commit.clone()),
            &entry.path,
            cancel,
        )?;
        if file.is_none() != entry.deleted {
            return Err(invalid("历史文件与所选版本不一致，请重新加载文件历史"));
        }
        Ok(file)
    }

    /// Read the selected tree entry only. A deletion has no snapshot. LFS
    /// pointers are ordinary, byte-exact historical text in this reader.
    pub fn file_revision_snapshot(
        &self,
        entry: &FileRevision,
        cancel: &CancelToken,
    ) -> Result<Option<PreviewFile>> {
        cancel.check()?;
        let Some(mut file) = self.history_file(entry, cancel)? else {
            return Ok(None);
        };
        if matches!(&file.content, PreviewContent::Lfs { .. }) {
            // Classification keeps only OID/size. Re-read the tiny original
            // pointer rather than synthesizing text or opening the LFS store.
            let oid = file
                .oid
                .as_deref()
                .ok_or_else(|| invalid("历史文件缺少对象 ID"))?;
            let (size, bytes) = self.preview_blob(oid, cancel)?;
            if size != file.size || size > 1024 {
                return Err(invalid("LFS 指针大小不一致"));
            }
            file.content = PreviewContent::Bytes(bytes);
        }
        Ok(Some(file))
    }

    /// A single change uses its real first parent, including the spelling
    /// before a rename. The preceding visible history row can be unrelated.
    pub fn file_revision_change(
        &self,
        entry: &FileHistoryEntry,
        options: &DiffOptions,
        cancel: &CancelToken,
    ) -> Result<FileRevisionDiff> {
        cancel.check()?;
        let new = self.history_file(&FileRevision::from(entry), cancel)?;
        // Read the raw parent header so a shallow boundary cannot look like
        // a root commit. A missing parent is an error, never an empty tree.
        let mut cmd = self.preview_command("cat-file");
        cmd.args(["commit", &entry.id]);
        let raw = capture(&mut cmd, cancel, &[0])?;
        let mut headers = raw.split(|&b| b == b'\n');
        let tree = headers
            .next()
            .and_then(|v| v.strip_prefix(b"tree "))
            .ok_or_else(|| invalid("所选提交缺少文件树"))?;
        if !is_oid(line(tree)?) {
            return Err(invalid("所选提交的文件树 ID 无效"));
        }
        let parent = headers
            .next()
            .and_then(|v| v.strip_prefix(b"parent "))
            .map(line)
            .transpose()?
            .map(str::to_owned);
        drop(raw);
        let old = if let Some(id) = parent {
            let path = match (entry.kind, &entry.previous_path) {
                ('R' | 'C', Some(from)) => from,
                ('A' | 'M' | 'D' | 'T' | ' ', None) => &entry.path,
                _ => return Err(invalid("文件历史的改名信息无效")),
            };
            self.history_file(
                &FileRevision {
                    commit: id,
                    path: path.clone(),
                    deleted: entry.kind == 'A',
                },
                cancel,
            )?
        } else if entry.kind == 'A' && entry.previous_path.is_none() {
            None
        } else {
            return Err(invalid("此项变更没有可用的父提交"));
        };
        let files = PreviewPair { old, new };
        let content = self.file_revision_content(&files, options, cancel)?;
        Ok(FileRevisionDiff { files, content })
    }

    pub fn compare_file_revisions(
        &self,
        a: &FileRevision,
        b: &FileRevision,
        options: &DiffOptions,
        cancel: &CancelToken,
    ) -> Result<FileRevisionDiff> {
        cancel.check()?;
        let files = PreviewPair {
            old: self.history_file(a, cancel)?,
            new: self.history_file(b, cancel)?,
        };
        let content = self.file_revision_content(&files, options, cancel)?;
        Ok(FileRevisionDiff { files, content })
    }

    fn file_revision_content(
        &self,
        files: &PreviewPair,
        options: &DiffOptions,
        cancel: &CancelToken,
    ) -> Result<RevisionContent> {
        cancel.check()?;
        let pair = (files.old.as_ref(), files.new.as_ref());
        if pair.0.and_then(|f| f.oid.as_ref()) == pair.1.and_then(|f| f.oid.as_ref()) {
            return Ok(RevisionContent::Identical);
        }
        for file in files.old.iter().chain(&files.new) {
            if file.size > PREVIEW_LIMIT {
                return Ok(RevisionContent::Paged("单侧历史文件超过 16 MiB"));
            }
            if let PreviewContent::Bytes(bytes) = &file.content
                && bytes[..bytes.len().min(8192)].contains(&0)
            {
                return Ok(RevisionContent::Paged("历史文件二进制对照"));
            }
        }
        let mut cmd = self.preview_command("diff");
        cmd.args([
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-relative",
            "--no-renames",
        ]);
        options.patch_args(&mut cmd);
        match pair {
            (Some(left), Some(right)) => {
                // Passing both filenames after '--' would compare two trees
                // and could disclose the other occupants of either path.
                for file in [left, right] {
                    cmd.arg(
                        file.oid
                            .as_ref()
                            .ok_or_else(|| invalid("历史文件缺少对象 ID"))?,
                    );
                }
                cmd.arg("--");
            }
            (Some(file), None) | (None, Some(file)) => {
                // Git understands its empty tree even in a fresh repository.
                // hash-object without -w and with null stdin writes no object
                // and uses the repository's actual object format.
                let mut hash = self.preview_command("hash-object");
                hash.args(["-t", "tree", "--stdin"]);
                let bytes = capture(&mut hash, cancel, &[0])?;
                let empty = line(&bytes)?;
                let PreviewSource::Tree(id) = &file.source else {
                    return Err(invalid("文件版本不属于提交"));
                };
                if !is_oid(empty) || empty.len() != id.len() {
                    return Err(invalid("空树 ID 与仓库格式不匹配"));
                }
                if files.old.is_some() {
                    cmd.arg(id).arg(empty);
                } else {
                    cmd.arg(empty).arg(id);
                }
                cmd.arg("--").arg(&file.path);
            }
            (None, None) => return Ok(RevisionContent::Identical),
        }
        match capture(&mut cmd, cancel, &[0]) {
            Ok(bytes) => Ok(RevisionContent::Patch(bytes)),
            Err(e) if e.kind == ErrorKind::OutputLimit => {
                Ok(RevisionContent::Paged("差异超过 64 MiB"))
            }
            Err(e) => Err(e),
        }
    }
}
