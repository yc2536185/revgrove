//! Read-only local activity. Reflog timestamps describe ref updates; the
//! statistics timeline uses author time and explicitly groups by UTC date.
use super::{field, limit};
use crate::{CancelToken, Error, HistoryScope, Repository, Result, is_oid, process};
use std::{
    collections::{BTreeMap, HashMap},
    io::BufRead,
    path::Path,
};

pub const REFLOG_LIMIT: usize = 5_000;
pub const STATS_LIMIT: usize = 100_000;
const MAX_ACTIVITY_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReflogEntry {
    /// Only for display. Use id when navigating, since new entries renumber the log.
    pub selector: String,
    pub id: String,
    pub timestamp: i64,
    pub timezone: String,
    pub name: String,
    pub email: String,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reflog {
    pub entries: Vec<ReflogEntry>,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthorStat {
    pub name: String,
    pub email: String,
    pub commits: usize,
    pub merges: usize,
    pub latest: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DayStat {
    /// Days since 1970-01-01 UTC.
    pub utc_day: i64,
    pub commits: usize,
    pub merges: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HistoryStats {
    pub commits: usize,
    pub merges: usize,
    pub earliest: Option<i64>,
    pub latest: Option<i64>,
    pub authors: Vec<AuthorStat>,
    pub days: Vec<DayStat>,
    /// Present only for history_activity. Entries preserve the Git walk.
    pub records: Vec<ActivityRecord>,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityRecord {
    pub oid: String,
    pub subject: String,
    pub author: usize,
    pub timestamp: i64,
    pub merge: bool,
}
fn event_date(selector: &str) -> Result<(i64, String)> {
    let date = selector
        .strip_prefix("HEAD@{")
        .and_then(|s| s.strip_suffix('}'))
        .and_then(|s| s.split_once(' '))
        .ok_or_else(|| Error::invalid("HEAD reflog selector"))?;
    let timestamp = date
        .0
        .parse()
        .map_err(|_| Error::invalid("reflog timestamp"))?;
    let zone = date.1.as_bytes();
    if zone.len() != 5
        || !matches!(zone[0], b'+' | b'-')
        || !zone[1..].iter().all(u8::is_ascii_digit)
    {
        return Err(Error::invalid("reflog time zone"));
    }
    Ok((timestamp, date.1.to_owned()))
}

impl Repository {
    /// Read this worktree's HEAD log. Never expire, delete or rewrite entries.
    pub fn head_reflog(&self, count: usize, cancel: &CancelToken) -> Result<Reflog> {
        cancel.check()?;
        if count > REFLOG_LIMIT {
            return Err(limit("HEAD 引用日志最多读取 5,000 条"));
        }
        if count == 0 || self.head.is_none() {
            return Ok(Reflog::default());
        }
        let mut cmd = self.revision_command("reflog");
        cmd.args([
            "show",
            "-z",
            "--date=raw",
            "--no-show-signature",
            "--no-color",
            "--no-notes",
            "--no-patch",
            "--encoding=UTF-8",
            "--format=%H%x00%gD%x00%gN%x00%gE%x00%gs",
        ])
        .arg(format!("--max-count={}", count + 1))
        .args(["HEAD", "--"]);
        process::run(&mut cmd, cancel, &[0], false, |reader, _| {
            let mut out = Reflog::default();
            let mut budget = MAX_ACTIVITY_BYTES;
            while !reader.fill_buf()?.is_empty() {
                let mut read = || {
                    field(reader, &mut budget, cancel)
                        .map(|b| String::from_utf8_lossy(&b).into_owned())
                };
                let id = read()?;
                if !is_oid(&id) {
                    return Err(Error::invalid("reflog commit"));
                }
                let (timestamp, timezone) = event_date(&read()?)?;
                let name = read()?;
                let email = read()?;
                let message = read()?;
                let index = out.entries.len();
                if index == count {
                    out.truncated = true;
                } else {
                    out.entries.push(ReflogEntry {
                        selector: format!("HEAD@{{{index}}}"),
                        id,
                        timestamp,
                        timezone,
                        name,
                        email,
                        message,
                    });
                }
            }
            Ok(out)
        })
    }

    /// Compute counts without loading commit bodies, patches or a commit graph.
    /// Git performs reachability de-duplication for the all-refs walk.
    pub fn history_stats(
        &self,
        scope: &HistoryScope,
        count: usize,
        cancel: &CancelToken,
    ) -> Result<HistoryStats> {
        self.activity(scope, None, count, false, cancel)
    }

    /// Retain the exact IDs used to count each bar for drill-down. A path
    /// is always a single literal argument after "--", never a revision.
    pub fn history_activity(
        &self,
        scope: &HistoryScope,
        path: Option<&Path>,
        count: usize,
        cancel: &CancelToken,
    ) -> Result<HistoryStats> {
        if let Some(path) = path {
            crate::diff::validate_file_path(path)?;
            if path.as_os_str().as_encoded_bytes().contains(&0) {
                return Err(super::invalid("无效的统计路径"));
            }
        }
        self.activity(scope, path, count, true, cancel)
    }

    fn activity(
        &self,
        scope: &HistoryScope,
        path: Option<&Path>,
        count: usize,
        retain: bool,
        cancel: &CancelToken,
    ) -> Result<HistoryStats> {
        cancel.check()?;
        if count > STATS_LIMIT {
            return Err(limit("单次统计最多读取 100,000 条提交"));
        }
        if count == 0 || (*scope == HistoryScope::Current && self.head.is_none()) {
            return Ok(HistoryStats::default());
        }
        let mut cmd = self.revision_command("log");
        cmd.args([
            "-z",
            "--date-order",
            "--no-show-signature",
            "--no-color",
            "--no-notes",
            "--no-patch",
            "--no-ext-diff",
            "--no-textconv",
            "--encoding=UTF-8",
            if retain {
                "--format=%H%x00%P%x00%aN%x00%aE%x00%at%x00%s"
            } else {
                "--format=%H%x00%P%x00%aN%x00%aE%x00%at"
            },
        ])
        .arg(format!("--max-count={}", count + 1));
        let walk = crate::history::Walk::prepare(scope, self, &mut cmd, cancel)?;
        if walk.empty() {
            return Ok(HistoryStats::default());
        }
        cmd.arg("--");
        if let Some(path) = path {
            cmd.arg(path);
        }
        process::run(
            &mut cmd,
            cancel,
            &[0],
            walk.needs_input(),
            |reader, input| {
                walk.feed(input, cancel)?;
                let mut stats = HistoryStats::default();
                let mut budget = MAX_ACTIVITY_BYTES;
                let mut authors = HashMap::new();
                let mut days = BTreeMap::new();
                while !reader.fill_buf()?.is_empty() {
                    let mut read = || {
                        field(reader, &mut budget, cancel)
                            .map(|b| String::from_utf8_lossy(&b).into_owned())
                    };
                    let id = read()?;
                    let parents = read()?;
                    let name = read()?;
                    let email = read()?;
                    let at = read()?
                        .parse::<i64>()
                        .map_err(|_| Error::invalid("author timestamp"))?;
                    let subject = if retain { read()? } else { String::new() };
                    if !is_oid(&id) || parents.split_ascii_whitespace().any(|p| !is_oid(p)) {
                        return Err(Error::invalid("statistics commit"));
                    }
                    if stats.commits == count {
                        stats.truncated = true;
                        continue;
                    }
                    let merge = usize::from(parents.split_ascii_whitespace().nth(1).is_some());
                    stats.commits += 1;
                    stats.merges += merge;
                    stats.earliest = Some(stats.earliest.map_or(at, |v| v.min(at)));
                    stats.latest = Some(stats.latest.map_or(at, |v| v.max(at)));
                    let key = if email.is_empty() {
                        (true, name.clone())
                    } else {
                        (false, email.to_lowercase())
                    };
                    let next = authors.len();
                    let (index, author) = authors.entry(key).or_insert((
                        next,
                        AuthorStat {
                            name,
                            email,
                            commits: 0,
                            merges: 0,
                            latest: at,
                        },
                    ));
                    if retain {
                        stats.records.push(ActivityRecord {
                            oid: id,
                            author: *index,
                            subject,
                            timestamp: at,
                            merge: merge != 0,
                        });
                    }
                    author.commits += 1;
                    author.merges += merge;
                    author.latest = author.latest.max(at);
                    let utc_day = at.div_euclid(86400);
                    let day = days.entry(utc_day).or_insert(DayStat {
                        utc_day,
                        commits: 0,
                        merges: 0,
                    });
                    day.commits += 1;
                    day.merges += merge;
                }
                stats.days = days.into_values().collect();
                let mut authors: Vec<_> = authors.into_values().collect();
                authors.sort_by(|(_, a), (_, b)| {
                    b.commits
                        .cmp(&a.commits)
                        .then_with(|| a.name.cmp(&b.name))
                        .then_with(|| a.email.cmp(&b.email))
                });
                let mut positions = vec![0; authors.len()];
                for (original, author) in authors {
                    positions[original] = stats.authors.len();
                    stats.authors.push(author);
                }
                for record in &mut stats.records {
                    record.author = positions[record.author];
                }
                cancel.check()?;
                Ok(stats)
            },
        )
    }
}
