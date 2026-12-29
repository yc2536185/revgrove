use std::path::{Path, PathBuf};

use crate::diff::validate_file_path;
use crate::{CancelToken, Error, Repository, Result, capture, git_path, is_oid, line};
use crate::{
    Change, DiffTarget, ErrorKind, FileRevision, PreviewContent, PreviewSource, run_operation,
};

const MAX_BLAME_LINES: usize = 250_000;

fn blame_bytes(content: PreviewContent) -> Result<Vec<u8>> {
    let invalid = |msg: &str| Error::new(ErrorKind::InvalidInput, msg);
    let PreviewContent::Bytes(bytes) = content else {
        return Err(invalid("超大文件或 LFS 指针不支持行追溯"));
    };
    if bytes.contains(&0) {
        return Err(invalid("二进制文件没有可追溯的文本行"));
    }
    for (i, row) in bytes.split_inclusive(|&b| b == b'\n').enumerate() {
        if i >= MAX_BLAME_LINES {
            return Err(Error::new(
                ErrorKind::OutputLimit,
                "追溯超过 25 万行，请使用分页阅读",
            ));
        }
        if row.strip_suffix(b"\n").unwrap_or(row).len() > 1024 * 1024 {
            return Err(invalid("单行超过 1 MiB，请使用分页阅读"));
        }
    }
    Ok(bytes)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlamePage {
    /// A deletion uses the last existing source, not a nonexistent tip path.
    pub source: PreviewSource,
    /// Spelling of the displayed file. Individual origins can have other names.
    pub path: PathBuf,
    /// Exact content identity. For worktree bytes this is computed without
    /// filters or writing any object to the repository.
    pub oid: String,
    pub lines: Vec<BlameLine>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlameLine {
    /// All zeroes for a line modified in the working tree.
    pub id: String,
    pub author: String,
    pub email: String,
    pub timestamp: i64,
    pub subject: String,
    /// Both line numbers are one-based.
    pub original_line: usize,
    pub line: usize,
    /// Path at the time the line was last changed, possibly before a rename.
    pub path: PathBuf,
    pub text: String,
    // Store raw bytes separately only if the UTF-8 presentation was lossy.
    undecoded: Option<Vec<u8>>,
}

impl BlameLine {
    pub fn raw_text(&self) -> &[u8] {
        self.undecoded.as_deref().unwrap_or(self.text.as_bytes())
    }
    pub fn is_uncommitted(&self) -> bool {
        self.id.bytes().all(|b| b == b'0')
    }
}

impl Repository {
    /// Attribute the selected side. A partially staged file must show its
    /// index bytes in the staged pane even when the working file has changed.
    pub fn blame_change(
        &self,
        target: &DiffTarget,
        change: &Change,
        cancel: &CancelToken,
    ) -> Result<BlamePage> {
        self.blame_change_with_whitespace(target, change, false, cancel)
    }

    pub fn blame_change_with_whitespace(
        &self,
        target: &DiffTarget,
        change: &Change,
        ignore_whitespace: bool,
        cancel: &CancelToken,
    ) -> Result<BlamePage> {
        cancel.check()?;
        let invalid = |msg: &str| Error::new(ErrorKind::InvalidInput, msg);
        if change.is_untracked() || change.is_conflicted() {
            return Err(invalid("当前文件没有可追溯的已提交基线"));
        }
        let old = change.old_path.as_deref().unwrap_or(&change.path);
        let committed = match target {
            DiffTarget::Commit(tip) if change.index == 'D' => {
                let tip = self.commit_id(tip, cancel)?;
                let mut rev = self.preview_command("rev-parse");
                rev.args(["--verify", "--end-of-options", &format!("{tip}^1")]);
                let parent = capture(&mut rev, cancel, &[0])?;
                Some((old, line(&parent)?.to_owned()))
            }
            DiffTarget::Range(base, _) if change.index == 'D' => {
                Some((old, self.commit_id(base, cancel)?))
            }
            DiffTarget::Commit(tip) | DiffTarget::Range(_, tip) => {
                Some((change.path.as_path(), self.commit_id(tip, cancel)?))
            }
            DiffTarget::Staged if change.index == 'D' => Some((
                old,
                self.head
                    .clone()
                    .ok_or_else(|| invalid("当前仓库尚无提交"))?,
            )),
            DiffTarget::Untracked => return Err(invalid("未跟踪文件没有提交来源")),
            _ => None,
        };
        if let Some((path, id)) = committed {
            return self.blame_revision(
                &FileRevision {
                    commit: id,
                    path: path.to_owned(),
                    deleted: false,
                },
                ignore_whitespace,
                cancel,
            );
        }
        if self.head.is_none() || change.index == 'A' {
            return Err(invalid("新增文件没有已提交的基线"));
        }
        let pair = self.preview_change(target, change, cancel)?;
        let file = pair
            .new
            .or(pair.old)
            .ok_or_else(|| invalid("未找到追溯所需的文件版本"))?;
        let data = blame_bytes(file.content)?;
        let mut cmd = self.command("check-attr");
        cmd.args(["-z", "filter", "working-tree-encoding", "ident", "--"])
            .arg(old);
        let attrs = capture(&mut cmd, cancel, &[0])?;
        let values = attrs.split(|&b| b == 0).collect::<Vec<_>>();
        if values.len() != 10
            || values
                .as_chunks::<3>()
                .0
                .iter()
                .any(|v| !matches!(v[2], b"unset" | b"unspecified"))
        {
            return Err(invalid("此文件使用外部过滤或编码转换，无法确认本地行来源"));
        }
        if self.git().open(&self.root, cancel)? != *self {
            return Err(invalid("HEAD 已变化，请刷新后重新追溯"));
        }
        let oid = if let Some(oid) = file.oid {
            oid
        } else {
            let mut hash = self.preview_command("hash-object");
            hash.args(["--no-filters", "--stdin"]);
            let bytes = run_operation(&mut hash, Some(&data), cancel)?;
            let oid = line(&bytes)?;
            if !is_oid(oid) {
                return Err(Error::invalid("worktree blob ID"));
            }
            oid.to_owned()
        };
        let lines = self.read_blame(old, None, Some(&data), ignore_whitespace, cancel)?;
        Ok(BlamePage {
            source: file.source,
            path: file.path,
            oid,
            lines,
        })
    }

    /// Attribute the worktree file, or the exact snapshot at the given revision.
    pub fn blame(
        &self,
        path: &Path,
        rev: Option<&str>,
        cancel: &CancelToken,
    ) -> Result<Vec<BlameLine>> {
        let Some(rev) = rev else {
            return self.read_blame(path, None, None, false, cancel);
        };
        // Check the exact commit and path before asking Git to expand a
        // porcelain record for every line. Never inspect a newer occupant.
        let entry = FileRevision {
            commit: self.commit_id(rev, cancel)?,
            path: path.to_owned(),
            deleted: false,
        };
        Ok(self.blame_revision(&entry, false, cancel)?.lines)
    }

    /// Read an immutable, non-deleted commit and path, even when the active
    /// worktree now holds a different file with the same name.
    pub fn blame_revision(
        &self,
        entry: &FileRevision,
        ignore_whitespace: bool,
        cancel: &CancelToken,
    ) -> Result<BlamePage> {
        cancel.check()?;
        if entry.deleted {
            return Err(Error::new(ErrorKind::InvalidInput, "删除版本没有可追溯行"));
        }
        let file = self
            .history_file(entry, cancel)?
            .ok_or_else(|| Error::invalid("所选提交中没有可追溯文件"))?;
        drop(blame_bytes(file.content)?);
        Ok(BlamePage {
            source: file.source,
            path: file.path,
            oid: file.oid.ok_or_else(|| Error::invalid("blame blob ID"))?,
            lines: self.read_blame(
                &entry.path,
                Some(&entry.commit),
                None,
                ignore_whitespace,
                cancel,
            )?,
        })
    }

    /// The first log entry describes the current file, even when unrelated
    /// commits follow that change. Never cross a creation/deletion boundary.
    pub fn previous_blame_revision(
        &self,
        current: &FileRevision,
        cancel: &CancelToken,
    ) -> Result<Option<FileRevision>> {
        cancel.check()?;
        let invalid = |s: &str| Error::new(ErrorKind::InvalidInput, s);
        if current.deleted || !is_oid(&current.commit) {
            return Err(invalid("上一版需要完整的文件提交 ID"));
        }
        crate::preview::file_path(&current.path)?;
        let page = self.file_history_page(&current.path, Some(&current.commit), 2, cancel)?;
        let first = page
            .entries
            .first()
            .ok_or_else(|| invalid("无法核对当前文件历史"))?;
        if first.path != current.path || first.kind == 'D' {
            return Err(invalid("当前文件与历史记录不一致"));
        }
        if first.kind == 'A' {
            return Ok(None);
        }
        let Some(previous) = page.entries.get(1) else {
            return Ok(None);
        };
        let expected = first.previous_path.as_ref().unwrap_or(&first.path);
        if &previous.path != expected || previous.kind == 'D' || previous.id == current.commit {
            return Err(invalid("上一版文件路径或提交不明确"));
        }
        Ok(Some(FileRevision::from(previous)))
    }

    fn read_blame(
        &self,
        path: &Path,
        rev: Option<&str>,
        contents: Option<&[u8]>,
        ignore_whitespace: bool,
        cancel: &CancelToken,
    ) -> Result<Vec<BlameLine>> {
        cancel.check()?;
        validate_file_path(path)?;
        let mut cmd = self.preview_command("blame");
        cmd.args([
            "--line-porcelain",
            "--no-progress",
            "--no-textconv",
            "--encoding=UTF-8",
        ]);
        if ignore_whitespace {
            cmd.arg("-w");
        }
        if let Some(rev) = rev {
            cmd.arg(rev);
        } else {
            self.require_checkout()?;
        }
        if contents.is_some() {
            cmd.args(["--contents", "-"]);
        }
        cmd.arg("--").arg(path);
        let bytes = run_operation(&mut cmd, contents, cancel)?;
        let mut rows = bytes.split(|&b| b == b'\n');
        let mut result = Vec::new();
        while let Some(header) = rows.next() {
            cancel.check()?;
            if header.is_empty() {
                continue;
            }
            let mut fields = line(header)?.split_ascii_whitespace();
            let id = fields
                .next()
                .filter(|id| is_oid(id))
                .ok_or_else(|| Error::invalid("blame ID"))?;
            let number = |field: Option<&str>| {
                field
                    .and_then(|n| n.parse().ok())
                    .ok_or_else(|| Error::invalid("blame line number"))
            };
            let original_line = number(fields.next())?;
            let final_line = number(fields.next())?;
            if original_line == 0 || final_line != result.len() + 1 {
                return Err(Error::invalid("blame source line"));
            }
            if final_line > MAX_BLAME_LINES {
                return Err(Error::new(ErrorKind::OutputLimit, "追溯超过 25 万行"));
            }
            let mut author = String::new();
            let mut email = String::new();
            let mut timestamp = None;
            let mut subject = String::new();
            let mut path = None;
            let raw = loop {
                let field = rows.next().ok_or_else(|| Error::invalid("blame text"))?;
                if let Some(text) = field.strip_prefix(b"\t") {
                    break text.strip_suffix(b"\r").unwrap_or(text);
                }
                if let Some(name) = field.strip_prefix(b"filename ") {
                    path = Some(blame_path(name)?);
                } else if let Some(value) = field.strip_prefix(b"author ") {
                    author = String::from_utf8_lossy(value).into_owned();
                } else if let Some(value) = field.strip_prefix(b"author-mail ") {
                    email = String::from_utf8_lossy(value)
                        .trim_matches(['<', '>'])
                        .to_owned();
                } else if let Some(value) = field.strip_prefix(b"author-time ") {
                    timestamp = line(value)?.parse().ok();
                } else if let Some(value) = field.strip_prefix(b"summary ") {
                    subject = String::from_utf8_lossy(value).into_owned();
                }
            };
            let text = String::from_utf8_lossy(raw);
            let undecoded = matches!(text, std::borrow::Cow::Owned(_)).then(|| raw.to_vec());
            result.push(BlameLine {
                id: id.to_owned(),
                author,
                email,
                timestamp: timestamp.ok_or_else(|| Error::invalid("blame timestamp"))?,
                subject,
                original_line,
                line: final_line,
                path: path.ok_or_else(|| Error::invalid("blame filename"))?,
                text: text.into_owned(),
                undecoded,
            });
        }
        Ok(result)
    }
}

// Unlike porcelain status -z, the blame protocol always C-quotes special bytes.
fn blame_path(raw: &[u8]) -> Result<PathBuf> {
    let [b'"', escaped @ .., b'"'] = raw else {
        return git_path(raw);
    };
    let mut name = Vec::with_capacity(escaped.len());
    let mut bytes = escaped.iter().copied();
    while let Some(b) = bytes.next() {
        if b != b'\\' {
            name.push(b);
            continue;
        }
        let decoded = match bytes.next() {
            Some(b'"') => b'"',
            Some(b'\\') => b'\\',
            Some(b'a') => 7,
            Some(b'b') => 8,
            Some(b't') => b'\t',
            Some(b'n') => b'\n',
            Some(b'v') => 11,
            Some(b'f') => 12,
            Some(b'r') => b'\r',
            Some(first @ b'0'..=b'3') => {
                let mut octal = || {
                    bytes
                        .next()
                        .filter(|b| (b'0'..=b'7').contains(b))
                        .map(|b| b - b'0')
                        .ok_or_else(|| Error::invalid("blame path octal"))
                };
                (first - b'0') * 64 + octal()? * 8 + octal()?
            }
            _ => return Err(Error::invalid("blame path escape")),
        };
        name.push(decoded);
    }
    git_path(&name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn countless_empty_lines_are_bounded_before_porcelain_expansion() {
        assert!(blame_bytes(PreviewContent::Bytes(vec![b'\n'; MAX_BLAME_LINES])).is_ok());
        assert_eq!(
            blame_bytes(PreviewContent::Bytes(vec![b'\n'; MAX_BLAME_LINES + 1]))
                .unwrap_err()
                .kind,
            ErrorKind::OutputLimit
        );
    }

    #[test]
    fn blame_decodes_quoted_paths() {
        assert_eq!(
            blame_path(br#""a\tb\012\143""#).unwrap(),
            Path::new("a\tb\nc")
        );
        assert!(blame_path(br#""broken\78""#).is_err());
    }
}
