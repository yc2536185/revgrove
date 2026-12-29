//! Build a positive set of traversal tips. Excluding a branch removes
//! a starting point, not the ancestors it shares with other branches.
use super::*;
use crate::RefKind;
use std::{
    collections::{HashMap, HashSet},
    io::{BufWriter, Write},
    process::ChildStdin,
};

#[derive(Default)]
pub(crate) struct Walk {
    // None uses Git's ordinary all / HEAD / single tip arguments. Some(empty)
    // explicitly means no commits and must never default to HEAD.
    tips: Option<Vec<String>>,
    labels: HashMap<String, Vec<String>>,
    pub(super) upstream: Option<HistoryUpstream>,
}

impl Walk {
    pub(crate) fn prepare(
        scope: &HistoryScope,
        repo: &Repository,
        cmd: &mut Command,
        cancel: &CancelToken,
    ) -> Result<Self> {
        let mut walk = Self::default();
        let id = match scope {
            HistoryScope::All => {
                cmd.args(["--branches", "--remotes", "--tags"]);
                repo.head.as_deref()
            }
            HistoryScope::Current => repo.head.as_deref(),
            HistoryScope::CurrentWithUpstream => {
                let pair = repo.history_upstream(cancel)?;
                cmd.arg(&pair.head);
                if pair.id != pair.head {
                    cmd.arg(&pair.id);
                }
                walk.upstream = Some(pair);
                None
            }
            HistoryScope::Tip(id) => Some(id.as_str()),
            HistoryScope::References { exclude, names } => {
                let chosen = names.iter().map(String::as_str).collect::<HashSet<_>>();
                if chosen.is_empty()
                    || chosen.iter().any(|name| {
                        name.contains(['\n', '\r', '\0'])
                            || !["refs/heads/", "refs/remotes/", "refs/tags/"].iter().any(
                                |prefix| name.strip_prefix(prefix).is_some_and(|n| !n.is_empty()),
                            )
                    })
                {
                    return Err(Error::new(
                        ErrorKind::InvalidInput,
                        "请选择完整的分支或标签名称",
                    ));
                }
                let mut tips = Vec::new();
                for r in repo.refs(cancel)? {
                    cancel.check()?;
                    if chosen.contains(r.full_name.as_str()) == *exclude {
                        continue;
                    }
                    let label = match r.kind {
                        RefKind::Tag => format!("tag: {}", r.name),
                        RefKind::Local if r.current => format!("HEAD -> {}", r.name),
                        _ => r.name,
                    };
                    let names = walk.labels.entry(r.id.clone()).or_default();
                    if names.is_empty() {
                        tips.push(r.id);
                    }
                    names.push(label);
                }
                if *exclude
                    && repo.branch.is_none()
                    && let Some(head) = &repo.head
                {
                    let labels = walk.labels.entry(head.clone()).or_default();
                    if labels.is_empty() {
                        tips.push(head.clone());
                    }
                    labels.insert(0, "HEAD".into());
                }
                walk.tips = Some(tips);
                cmd.args(["--stdin", "--no-decorate"]);
                None
            }
        };
        if let Some(id) = id {
            if !is_oid(id) {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    "Expected a full history tip ID",
                ));
            }
            cmd.arg(id);
        }
        Ok(walk)
    }

    pub(crate) fn empty(&self) -> bool {
        self.tips.as_ref().is_some_and(Vec::is_empty)
    }
    pub(crate) fn needs_input(&self) -> bool {
        self.tips.is_some()
    }

    // Git consumes all --stdin revisions before producing the first log row.
    // Only validated full OIDs go over the pipe. The number of matching
    // references is independent of the Win32 command line length.
    pub(crate) fn feed(&self, input: Option<ChildStdin>, cancel: &CancelToken) -> Result<()> {
        if let Some(tips) = &self.tips {
            let mut out =
                BufWriter::new(input.ok_or_else(|| Error::invalid("missing revision pipe"))?);
            for id in tips {
                cancel.check()?;
                if !is_oid(id) {
                    return Err(Error::invalid("invalid history tip"));
                }
                writeln!(out, "{id}")?;
            }
            out.flush()?;
        }
        Ok(())
    }

    pub(super) fn decorate(&mut self, commit: &mut Commit) {
        if self.needs_input() {
            commit.decorations = self.labels.remove(&commit.id).unwrap_or_default();
        }
    }
}
