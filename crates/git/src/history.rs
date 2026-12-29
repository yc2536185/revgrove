use std::io::{BufRead, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
#[path = "history_upstream.rs"]
mod upstream;
#[path = "history_walk.rs"]
mod walk;
pub use upstream::HistoryUpstream;
pub(crate) use walk::Walk;

use crate::diff::validate_file_path;
use crate::{
    CancelToken, Commit, Error, ErrorKind, HistoryOrder, Repository, Result, is_oid, process,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum HistoryScope {
    /// Local and remote branches, tags, plus HEAD even when detached.
    #[default]
    All,
    /// The checked-out commit at the time the repository was opened.
    Current,
    /// The current checkout and its actual locally resolved upstream.
    CurrentWithUpstream,
    /// A full object ID supplied by the reference list or another view.
    Tip(String),
    /// Exact, fully qualified names. Exclusion affects traversal roots only.
    References {
        exclude: bool,
        names: std::sync::Arc<[String]>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HistorySearch {
    Message(String),
    /// Every whitespace-separated literal occurs in the subject or body.
    MessageWords(String),
    Author(String),
    Committer(String),
    /// A literal repository-relative file or directory, without rename following.
    Path(PathBuf),
    /// Commits changing the number of occurrences of this literal (-S).
    Changes(String),
    /// Commits adding or removing a line containing this literal (-G).
    ChangedLines(String),
    /// Commits with added or deleted lines matching a Git extended regex (-G).
    ChangedLinesRegex(String),
    /// Lookup a unique 7–64 digit object ID across the repository. No branch
    /// or parent filtering is applied to this single-object lookup.
    Id(String),
}

impl HistorySearch {
    /// Validate the argument boundary only. Git owns the expression syntax.
    pub fn validate_changed_lines_regex(pattern: &str) -> Result<()> {
        if pattern.len() > 4096 || pattern.trim().is_empty() || pattern.contains(['\0', '\n', '\r'])
        {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "改动行正则需要非空的单行表达式，最多 4096 字节，不能包含 NUL。",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HistoryQuery {
    pub order: HistoryOrder,
    pub scope: HistoryScope,
    pub first_parent: bool,
    pub search: Option<HistorySearch>,
}

/// The first excluded ID lets callers reject a continuation if refs changed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HistoryPage {
    pub emitted: usize,
    pub next: Option<String>,
    pub upstream: Option<HistoryUpstream>,
}

impl HistoryQuery {
    fn apply(&self, cmd: &mut Command, repo: &Repository, cancel: &CancelToken) -> Result<Walk> {
        if self.first_parent {
            cmd.arg("--first-parent");
        }
        if let Some(search) = &self.search {
            let pattern = match search {
                HistorySearch::Message(text) => Some(("--grep", text)),
                HistorySearch::MessageWords(text) => {
                    if text.len() > 4096 || text.contains(['\0', '\n', '\r']) {
                        return Err(Error::new(
                            ErrorKind::InvalidInput,
                            "多词搜索仅支持 4096 字节以内的单行文字",
                        ));
                    }
                    let words = text.split_whitespace().collect::<Vec<_>>();
                    if !(1..=32).contains(&words.len()) {
                        return Err(Error::new(
                            ErrorKind::InvalidInput,
                            "请输入 1 至 32 个以空格分隔的词",
                        ));
                    }
                    cmd.args(["--fixed-strings", "--regexp-ignore-case", "--all-match"]);
                    for word in words {
                        cmd.arg(format!("--grep={word}"));
                    }
                    None
                }
                HistorySearch::Author(text) => Some(("--author", text)),
                HistorySearch::Committer(text) => Some(("--committer", text)),
                HistorySearch::Path(path) => {
                    validate_file_path(path)?;
                    if path.as_os_str().as_encoded_bytes().contains(&0) {
                        return Err(Error::new(ErrorKind::InvalidInput, "NUL in history path"));
                    }
                    None
                }
                HistorySearch::Changes(text) | HistorySearch::ChangedLines(text) => {
                    if text.is_empty() || text.len() > 4096 || text.contains(['\0', '\n', '\r']) {
                        return Err(Error::new(
                            ErrorKind::InvalidInput,
                            "请输入 1 至 4096 字节的单行变更内容",
                        ));
                    }
                    if matches!(search, HistorySearch::ChangedLines(_)) {
                        // -G consumes an extended regular expression. Keep the
                        // input literal, including brackets and backslashes.
                        let mut arg = String::from("-G");
                        for ch in text.chars() {
                            if r"\.^$[](){}*+?|".contains(ch) {
                                arg.push('\\');
                            }
                            arg.push(ch);
                        }
                        cmd.arg(arg);
                    } else {
                        cmd.arg(format!("-S{text}"));
                    }
                    None
                }
                HistorySearch::ChangedLinesRegex(pattern) => {
                    // Attached option value, including leading dashes, spaces
                    // and backslashes. No shell, literal escaping or trimming.
                    HistorySearch::validate_changed_lines_regex(pattern)?;
                    cmd.arg(format!("-G{pattern}"))
                        .env("GIT_NO_LAZY_FETCH", "1")
                        .env("GIT_ALLOW_PROTOCOL", "");
                    None
                }
                HistorySearch::Id(_) => unreachable!("ID lookups do not walk history"),
            };
            if let Some((flag, text)) = pattern {
                if text.is_empty() || text.contains(['\0', '\n', '\r']) {
                    return Err(Error::new(
                        ErrorKind::InvalidInput,
                        "Expected one search term",
                    ));
                }
                cmd.args(["--fixed-strings", "--regexp-ignore-case"])
                    .arg(format!("{flag}={text}"));
            }
        }
        let walk = Walk::prepare(&self.scope, repo, cmd, cancel)?;
        cmd.arg("--");
        if let Some(HistorySearch::Path(path)) = &self.search {
            cmd.arg(path);
        }
        Ok(walk)
    }
}

impl Repository {
    pub fn history(
        &self,
        limit: usize,
        cancel: &CancelToken,
        on_commit: impl FnMut(Commit),
    ) -> Result<()> {
        self.history_with_order(limit, HistoryOrder::Date, cancel, on_commit)
    }

    /// Streams one commit at a time on the calling thread. No all-history buffer
    /// is retained. HEAD includes detached commits outside named branches or tags.
    pub fn history_with_order(
        &self,
        limit: usize,
        order: HistoryOrder,
        cancel: &CancelToken,
        on_commit: impl FnMut(Commit),
    ) -> Result<()> {
        cancel.check()?;
        if limit == 0 {
            return Ok(());
        }
        let query = HistoryQuery {
            order,
            ..HistoryQuery::default()
        };
        // A bounded legacy read must not parse (or reject) an additional
        // commit outside its requested range.
        let mut cmd = self.history_command(limit, order);
        let walk = query.apply(&mut cmd, self, cancel)?;
        stream(&mut cmd, walk, cancel, on_commit)
    }

    /// Stream a slice of the filtered walk with one row of lookahead. The
    /// callback sees the original parents, also for first-parent walks and
    /// sparse search results. For -S/-G we stream past earlier matches
    /// one record at a time. All other walks skip them inside Git.
    pub fn history_page(
        &self,
        query: &HistoryQuery,
        offset: usize,
        limit: usize,
        cancel: &CancelToken,
        mut on_commit: impl FnMut(Commit),
    ) -> Result<HistoryPage> {
        cancel.check()?;
        if limit == 0 {
            return Ok(HistoryPage::default());
        }
        if let Some(HistorySearch::Id(id)) = &query.search {
            if offset > 0 {
                return Ok(HistoryPage::default());
            }
            let mut page = HistoryPage::default();
            if let Some(full) = self.resolve_history_id(id, cancel)? {
                let mut cmd = self.history_command(1, query.order);
                cmd.args(["--no-walk=unsorted", &full, "--"]);
                stream(&mut cmd, Walk::default(), cancel, |entry| {
                    // A tag object can peel to a different commit. A commit
                    // lookup must not silently return that different ID.
                    if entry.id == full {
                        on_commit(entry);
                        page.emitted = 1;
                    }
                })?;
            }
            return Ok(page);
        }
        if self.head.is_none() && query.scope == HistoryScope::Current {
            if let Some(HistorySearch::ChangedLinesRegex(pattern)) = &query.search {
                HistorySearch::validate_changed_lines_regex(pattern)?;
            }
            return Ok(HistoryPage::default());
        }
        // Git applies --skip before the diff pickaxe (-S/-G), whereas
        // --max-count counts matches. Keep offsets in the same units as
        // HistoryPage::emitted, including when the newest changes miss.
        let mut prefix = match query.search {
            Some(
                HistorySearch::Changes(_)
                | HistorySearch::ChangedLines(_)
                | HistorySearch::ChangedLinesRegex(_),
            ) => offset,
            _ => 0,
        };
        // Git's signed count includes the prefix and one lookahead row.
        let max = i32::MAX as usize;
        if offset > max || limit >= max - prefix {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "History page is out of range",
            ));
        }
        let mut cmd = self.history_command(prefix + limit + 1, query.order);
        if offset != 0 && prefix == 0 {
            cmd.arg(format!("--skip={offset}"));
        }
        let walk = query.apply(&mut cmd, self, cancel)?;
        let mut page = HistoryPage {
            upstream: walk.upstream.clone(),
            ..Default::default()
        };
        stream(&mut cmd, walk, cancel, |commit| {
            if prefix != 0 {
                // stream validates field boundaries and polls cancellation
                // for skipped records too. Do not intern or retain them.
                prefix -= 1;
            } else if page.emitted < limit {
                page.emitted += 1;
                on_commit(commit);
            } else {
                page.next = Some(commit.id);
            }
        })?;
        Ok(page)
    }

    fn resolve_history_id(&self, id: &str, cancel: &CancelToken) -> Result<Option<String>> {
        if !(7..=64).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "请输入至少 7 位的十六进制提交 ID",
            ));
        }
        let id = id.to_ascii_lowercase();
        let mut cmd = self.command("rev-parse");
        cmd.arg(format!("--disambiguate={id}"));
        let output = process::capture(&mut cmd, cancel, &[0])?;
        let mut matches = crate::line(&output)?.lines();
        let Some(full) = matches.next() else {
            return Ok(None);
        };
        if !is_oid(full) || !full.starts_with(&id) {
            return Err(Error::invalid("commit ID lookup"));
        }
        if matches.next().is_some() {
            return Err(Error::new(
                ErrorKind::InvalidRevision,
                "对象 ID 不唯一，请输入更多字符",
            ));
        }
        Ok(Some(full.to_owned()))
    }

    /// Follow the named file across renames, starting at rev (HEAD by default).
    pub fn file_history(
        &self,
        path: &Path,
        rev: Option<&str>,
        limit: usize,
        cancel: &CancelToken,
        on_commit: impl FnMut(Commit),
    ) -> Result<()> {
        cancel.check()?;
        validate_file_path(path)?;
        if limit == 0 || (rev.is_none() && self.head.is_none()) {
            return Ok(());
        }
        let mut cmd = self.history_command(limit, HistoryOrder::Date);
        cmd.arg("--follow");
        if let Some(rev) = rev {
            cmd.arg(self.commit_id(rev, cancel)?);
        } else {
            cmd.arg("HEAD");
        }
        cmd.arg("--").arg(path);
        stream(&mut cmd, Walk::default(), cancel, on_commit)
    }

    fn history_command(&self, limit: usize, order: HistoryOrder) -> Command {
        let mut cmd = self.command("log");
        cmd.args([
            "--no-show-signature",
            "--no-notes",
            "--no-patch",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--decorate=short",
            "--encoding=UTF-8",
            "-z",
            "--format=%H%x00%P%x00%aN%x00%aE%x00%at%x00%ct%x00%s%x00%b%x00%D",
            match order {
                HistoryOrder::Date => "--date-order",
                HistoryOrder::Topo => "--topo-order",
            },
        ]);
        cmd.arg(format!("--max-count={limit}"));
        cmd
    }
}

fn stream(
    cmd: &mut Command,
    mut walk: Walk,
    cancel: &CancelToken,
    mut on_commit: impl FnMut(Commit),
) -> Result<()> {
    if walk.empty() {
        return Ok(());
    }
    process::run(cmd, cancel, &[0], walk.needs_input(), |reader, input| {
        walk.feed(input, cancel)?;
        let mut buf = Vec::new();
        while !reader.fill_buf()?.is_empty() {
            cancel.check()?;
            let mut commit = parse_commit(reader, &mut buf)?;
            walk.decorate(&mut commit);
            on_commit(commit);
            cancel.check()?;
        }
        Ok(())
    })
}

fn parse_commit(reader: &mut impl BufRead, buf: &mut Vec<u8>) -> Result<Commit> {
    let mut read = || -> Result<String> {
        buf.clear();
        const MAX_FIELD: u64 = 16 * 1024 * 1024;
        let n = reader.by_ref().take(MAX_FIELD + 1).read_until(0, buf)?;
        if n as u64 > MAX_FIELD {
            return Err(Error::new(
                ErrorKind::OutputLimit,
                "Commit field exceeds 16 MiB",
            ));
        }
        if buf.pop() != Some(0) {
            return Err(Error::invalid("truncated commit"));
        }
        Ok(String::from_utf8_lossy(buf).into_owned())
    };

    let id = read()?;
    let parents: Vec<_> = read()?
        .split_ascii_whitespace()
        .map(str::to_owned)
        .collect();
    if !is_oid(&id) || parents.iter().any(|id| !is_oid(id)) {
        return Err(Error::invalid("commit or parent ID"));
    }
    let author = read()?;
    let email = read()?;
    let timestamp = read()?
        .parse()
        .map_err(|_| Error::invalid("author timestamp"))?;
    let committer_timestamp = read()?
        .parse()
        .map_err(|_| Error::invalid("committer timestamp"))?;
    let subject = read()?;
    let body = read()?;
    let decorations = read()?
        .split(", ")
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    Ok(Commit {
        id,
        parents,
        author,
        email,
        timestamp,
        committer_timestamp,
        subject,
        body,
        decorations,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_timestamps_are_signed_64_bit_fields_and_leave_following_records_intact() {
        let row = |width: usize, at: &str, ct: &str| {
            format!(
                "{}\0\0作者\0a@example.invalid\0{at}\0{ct}\0subject\0body\nextra\n\0main, tag: v1\0",
                "a".repeat(width)
            )
        };
        let mut raw = row(40, "-2208988800", "4294967321");
        raw.push_str(&row(64, "4102444800", "7"));
        let mut input = raw.as_bytes();
        let mut buf = Vec::new();
        let first = parse_commit(&mut input, &mut buf).unwrap();
        assert_eq!(
            (first.timestamp, first.committer_timestamp),
            (-2_208_988_800_i64, 4_294_967_321_i64)
        );
        assert_eq!(first.author, "作者");
        assert_eq!(first.subject, "subject");
        assert_eq!(first.body, "body\nextra\n");
        assert_eq!(first.decorations, ["main", "tag: v1"]);
        let second = parse_commit(&mut input, &mut buf).unwrap();
        assert_eq!(
            (second.timestamp, second.committer_timestamp),
            (4_102_444_800_i64, 7)
        );
        assert_eq!(second.id.len(), 64);
        assert!(input.is_empty());
        for bad in ["", "time", "9223372036854775808", "-9223372036854775809"] {
            for raw in [row(40, bad, "0"), row(40, "0", bad)] {
                assert_eq!(
                    parse_commit(&mut raw.as_bytes(), &mut buf)
                        .unwrap_err()
                        .kind,
                    ErrorKind::InvalidOutput
                );
            }
        }
        let mut truncated = row(40, "1", "2");
        truncated.pop();
        assert!(parse_commit(&mut truncated.as_bytes(), &mut buf).is_err());
    }

    #[test]
    fn rejects_incomplete_history_record() {
        let mut truncated = &b"abc\0missing"[..];
        assert_eq!(
            parse_commit(&mut truncated, &mut Vec::new())
                .unwrap_err()
                .kind,
            ErrorKind::InvalidOutput
        );
    }
}
