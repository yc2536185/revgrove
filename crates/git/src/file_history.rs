//! A --follow walk with the path and rename source of each historical
//! version. The active worktree spelling is never substituted for an older
//! file name. Names are NUL framed to preserve spaces, tabs and newlines.

use crate::{
    CancelToken, Change, Error, Repository, Result, capture, diff::validate_file_path, git_path,
    is_oid, line,
};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileHistoryEntry {
    pub id: String,
    pub parents: Vec<String>,
    pub author: String,
    pub email: String,
    pub timestamp: i64,
    pub subject: String,
    /// Current path in this commit, or the deleted path in its parent.
    pub path: PathBuf,
    pub previous_path: Option<PathBuf>,
    pub kind: char,
    pub similarity: Option<u8>,
}
impl FileHistoryEntry {
    pub fn change(&self) -> Change {
        Change {
            path: self.path.clone(),
            old_path: self.previous_path.clone(),
            index: self.kind,
            worktree: ' ',
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FileHistoryPage {
    pub entries: Vec<FileHistoryEntry>,
    pub has_more: bool,
}

impl Repository {
    pub fn file_history_page(
        &self,
        path: &Path,
        revision: Option<&str>,
        limit: usize,
        cancel: &CancelToken,
    ) -> Result<FileHistoryPage> {
        cancel.check()?;
        validate_file_path(path)?;
        if limit == 0 {
            return Ok(FileHistoryPage::default());
        }
        let Some(revision) = revision.or(self.head.as_deref()) else {
            return Ok(FileHistoryPage::default());
        };
        let id = self.commit_id(revision, cancel)?;
        let mut cmd = self.preview_command("log");
        cmd.args([
            "--follow",
            "--find-renames",
            "--name-status",
            "-z",
            "--no-notes",
            "--no-show-signature",
            "--no-color",
            "--no-textconv",
            "--no-ext-diff",
            "--no-relative",
            "--encoding=UTF-8",
            "--date-order",
            "--format=REVGROVE_FILE%x00%H%x00%P%x00%aN%x00%aE%x00%at%x00%s",
        ])
        .arg(format!("--max-count={}", limit.saturating_add(1)))
        .arg(id)
        .arg("--")
        .arg(path);
        parse_page(&capture(&mut cmd, cancel, &[0])?, path, limit, cancel)
    }
}

fn parse_page(
    data: &[u8],
    path: &Path,
    limit: usize,
    cancel: &CancelToken,
) -> Result<FileHistoryPage> {
    if data.is_empty() {
        return Ok(FileHistoryPage::default());
    }
    let bytes = data
        .strip_suffix(b"\0")
        .ok_or_else(|| Error::invalid("truncated file history"))?;
    let mut fields = bytes.split(|&b| b == 0).peekable();
    let mut current = path.to_owned();
    let mut page = FileHistoryPage::default();
    while let Some(marker) = fields.next() {
        cancel.check()?;
        if marker != b"REVGROVE_FILE" {
            return Err(Error::invalid("file log boundary"));
        }
        if page.entries.len() == limit {
            page.has_more = true;
            break;
        }
        let mut take = || {
            fields
                .next()
                .ok_or_else(|| Error::invalid("file history field"))
        };
        let id = line(take()?)?.to_owned();
        let parents: Vec<_> = line(take()?)?
            .split_ascii_whitespace()
            .map(str::to_owned)
            .collect();
        if !is_oid(&id) || parents.iter().any(|s| !is_oid(s)) {
            return Err(Error::invalid("file commit ID"));
        }
        let author = String::from_utf8_lossy(take()?).into_owned();
        let email = String::from_utf8_lossy(take()?).into_owned();
        let timestamp = line(take()?)?
            .parse()
            .map_err(|_| Error::invalid("file commit timestamp"))?;
        let subject = String::from_utf8_lossy(take()?).into_owned();
        let mut chosen = None;
        let mut count = 0;
        while fields
            .peek()
            .is_some_and(|field| *field != b"REVGROVE_FILE")
        {
            let raw = fields.next().unwrap().trim_ascii();
            if raw.is_empty() {
                continue;
            }
            let status = line(raw)?;
            let kind = char::from(raw[0]);
            if !matches!(kind, 'A' | 'D' | 'T' | 'M' | 'R' | 'C' | 'U')
                || (!matches!(kind, 'R' | 'C') && raw.len() != 1)
            {
                return Err(Error::invalid("file history status"));
            }
            count += 1;
            let mut name = || -> Result<PathBuf> {
                let path = git_path(
                    fields
                        .next()
                        .ok_or_else(|| Error::invalid("file history path"))?,
                )?;
                validate_file_path(&path)?;
                Ok(path)
            };
            let (previous_path, path, similarity) = if matches!(kind, 'R' | 'C') {
                let similarity = status[1..]
                    .parse::<u8>()
                    .ok()
                    .filter(|&s| s <= 100)
                    .ok_or_else(|| Error::invalid("rename score"))?;
                (Some(name()?), name()?, Some(similarity))
            } else {
                (None, name()?, None)
            };
            // A merge can report other paths. A single path produced by
            // --follow is authoritative when crossing rename histories.
            if chosen.is_none() || current == path {
                chosen = Some((previous_path, path, kind, similarity));
            }
        }
        let (previous_path, path, kind, similarity) = match chosen {
            Some((_, ref path, _, _)) if count > 1 && path != &current => {
                return Err(Error::invalid("ambiguous file history paths"));
            }
            Some(record) => record,
            // A simplified merge may not include a per-file status.
            None if parents.len() > 1 => (None, current.clone(), ' ', None),
            None => return Err(Error::invalid("missing file status")),
        };
        current = previous_path.clone().unwrap_or_else(|| path.clone());
        page.entries.push(FileHistoryEntry {
            id,
            parents,
            author,
            email,
            timestamp,
            subject,
            path,
            previous_path,
            kind,
            similarity,
        });
    }
    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framing_keeps_control_characters_but_rejects_truncation() {
        let c = CancelToken::new();
        let row = format!(
            "REVGROVE_FILE\0{}\0\0author\0mail\x0012\0REVGROVE_FILE\0\nR087\0old\tpath\0new\nname\0",
            "a".repeat(40)
        );
        let parsed = parse_page(row.as_bytes(), Path::new("new\nname"), 10, &c).unwrap();
        assert_eq!(
            parsed.entries[0].previous_path.as_deref(),
            Some(Path::new("old\tpath"))
        );
        assert_eq!(parsed.entries[0].path, Path::new("new\nname"));
        assert_eq!(parsed.entries[0].subject, "REVGROVE_FILE");
        assert_eq!(parsed.entries[0].similarity, Some(87));
        assert!(parse_page(&row.as_bytes()[..row.len() - 1], Path::new("x"), 10, &c).is_err());
        let ambiguous = format!("{row}M\0extra\0");
        assert!(parse_page(ambiguous.as_bytes(), Path::new("unrelated"), 10, &c).is_err());
    }
}
