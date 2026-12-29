//! Bounded history queries for the relationship inspector. No ref resolution
//! through the shell, no patch output and no checkout or index access.
use crate::{
    CancelToken, ComparisonSide, Error, ErrorKind, Ref, Repository, Result, is_oid, process,
};
use std::{
    collections::HashMap,
    io::{BufRead, Read},
    process::Command,
};

/// Per column. The inspector always discloses partial results.
pub const HISTORY_LINK_LIMIT: usize = 512;
pub const HISTORY_DESCENDANT_LIMIT: usize = 250_000;
const FIELD_LIMIT: usize = 256 * 1024;
const METADATA_LIMIT: usize = 16 * 1024 * 1024;
const ARG_CHUNK: usize = 160; // Fits even 64-character OIDs on Windows.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelatedCommit {
    pub id: String,
    pub author: String,
    pub timestamp: i64,
    pub subject: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryRelations {
    pub commit: RelatedCommit,
    /// Always in Git parent order, independent of the active history filter.
    pub parents: Vec<RelatedCommit>,
    pub parents_truncated: bool,
    pub children: Vec<RelatedCommit>,
    pub children_truncated: bool,
    /// Branches and tags containing this commit. Direct tips come first.
    pub refs: Vec<Ref>,
    pub refs_truncated: bool,
}

fn command(repo: &Repository) -> Command {
    let mut cmd = repo.command("log");
    cmd.args([
        "--no-show-signature",
        "--no-notes",
        "--no-patch",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-decorate",
        "--encoding=UTF-8",
    ]);
    cmd
}

struct Metadata {
    item: RelatedCommit,
    parents: Vec<String>,
}

fn materialize(ids: Vec<String>, map: &HashMap<String, Metadata>) -> Result<Vec<RelatedCommit>> {
    ids.into_iter()
        .map(|id| {
            map.get(&id)
                .map(|entry| entry.item.clone())
                .ok_or_else(|| Error::invalid("missing relative commit"))
        })
        .collect()
}

fn read_field(
    reader: &mut impl BufRead,
    remaining: &mut usize,
    cancel: &CancelToken,
) -> Result<String> {
    cancel.check()?;
    let cap = FIELD_LIMIT.min(*remaining);
    let mut buf = Vec::new();
    let n = reader
        .by_ref()
        .take(cap as u64 + 1)
        .read_until(0, &mut buf)?;
    if n > cap {
        return Err(Error::new(
            ErrorKind::OutputLimit,
            "提交关系元数据超过读取上限",
        ));
    }
    if buf.pop() != Some(0) {
        return Err(Error::invalid("history metadata"));
    }
    *remaining -= n;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

impl Repository {
    /// Use a separate right-only walk per side. A shared max-count would
    /// let a long branch crowd out every commit on the other branch.
    pub(super) fn comparison_side(
        &self,
        other: &str,
        tip: &str,
        total: usize,
        offset: usize,
        cancel: &CancelToken,
    ) -> Result<ComparisonSide> {
        cancel.check()?;
        if !offset.is_multiple_of(HISTORY_LINK_LIMIT)
            || offset > i32::MAX as usize
            || (offset > 0 && offset >= total)
        {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "无效的分叉提交页起点。",
            ));
        }
        let mut cmd = crate::merge_bases::local_history(command(self));
        cmd.args([
            "--topo-order",
            "--cherry-pick",
            "--right-only",
            "--no-merges",
            "-z",
            "--format=%H%x00%aN%x00%at%x00%s",
            &format!("--max-count={}", HISTORY_LINK_LIMIT + 1),
        ]);
        if offset != 0 {
            cmd.arg(format!("--skip={offset}"));
        }
        cmd.arg(format!("{other}...{tip}")).arg("--");
        process::run(&mut cmd, cancel, &[0], false, |reader, _| {
            let mut remaining = METADATA_LIMIT;
            let mut commits = Vec::new();
            while !reader.fill_buf()?.is_empty() {
                let mut field = || read_field(reader, &mut remaining, cancel);
                let id = field()?;
                if !is_oid(&id)
                    || id.len() != tip.len()
                    || commits.len() >= (total - offset).min(HISTORY_LINK_LIMIT + 1)
                {
                    return Err(Error::invalid("comparison candidate"));
                }
                commits.push(RelatedCommit {
                    id,
                    author: field()?,
                    timestamp: field()?
                        .parse()
                        .map_err(|_| Error::invalid("author date"))?,
                    subject: field()?,
                });
            }
            if commits.is_empty() && offset != 0 {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    "此页已无分叉提交，请从第一页重新查看。",
                ));
            }
            let next = if commits.len() > HISTORY_LINK_LIMIT {
                commits.pop().map(|c| c.id)
            } else {
                None
            };
            Ok(ComparisonSide {
                total,
                offset,
                commits,
                truncated: next.is_some(),
                next,
            })
        })
    }

    /// Keyboard navigation only needs one direction. In particular, stepping
    /// to a parent must not scan descendants or enumerate containing refs.
    /// The second return value means the candidate list may be incomplete.
    pub fn history_neighbours(
        &self,
        oid: &str,
        children: bool,
        cancel: &CancelToken,
    ) -> Result<(Vec<RelatedCommit>, bool)> {
        cancel.check()?;
        if !is_oid(oid) {
            return Err(Error::new(ErrorKind::InvalidInput, "请选择完整的提交 ID"));
        }
        let oid = oid.to_ascii_lowercase();
        let mut remaining = METADATA_LIMIT;
        let mut metadata = self
            .relation_summaries(std::slice::from_ref(&oid), &mut remaining, cancel)?
            .remove(&oid)
            .ok_or_else(|| Error::new(ErrorKind::InvalidRevision, "找不到对应的提交对象"))?;
        let (ids, partial) = if children {
            self.direct_children(&oid, cancel)?
        } else {
            let partial = metadata.parents.len() > HISTORY_LINK_LIMIT;
            metadata.parents.truncate(HISTORY_LINK_LIMIT);
            (metadata.parents, partial)
        };
        let map = self.relation_summaries(&ids, &mut remaining, cancel)?;
        Ok((materialize(ids, &map)?, partial))
    }

    pub fn history_relations(&self, oid: &str, cancel: &CancelToken) -> Result<HistoryRelations> {
        cancel.check()?;
        if !is_oid(oid) {
            return Err(Error::new(ErrorKind::InvalidInput, "请选择完整的提交 ID"));
        }
        let oid = oid.to_ascii_lowercase();
        let mut remaining = METADATA_LIMIT;
        let Metadata { item, mut parents } = self
            .relation_summaries(std::slice::from_ref(&oid), &mut remaining, cancel)?
            .remove(&oid)
            .ok_or_else(|| Error::new(ErrorKind::InvalidRevision, "找不到对应的提交对象"))?;
        let parents_truncated = parents.len() > HISTORY_LINK_LIMIT;
        parents.truncate(HISTORY_LINK_LIMIT);
        let (children, children_truncated) = self.direct_children(&oid, cancel)?;
        let ids = parents.iter().chain(&children).cloned().collect::<Vec<_>>();
        let map = self.relation_summaries(&ids, &mut remaining, cancel)?;
        let (mut refs, refs_truncated) =
            self.read_refs(Some((&oid, HISTORY_LINK_LIMIT)), cancel)?;
        refs.sort_by_key(|r| (r.id != oid, !r.current));
        Ok(HistoryRelations {
            commit: item,
            parents: materialize(parents, &map)?,
            parents_truncated,
            children: materialize(children, &map)?,
            children_truncated,
            refs,
            refs_truncated,
        })
    }

    fn relation_summaries(
        &self,
        ids: &[String],
        remaining: &mut usize,
        cancel: &CancelToken,
    ) -> Result<HashMap<String, Metadata>> {
        let mut out = HashMap::new();
        for chunk in ids.chunks(ARG_CHUNK) {
            let mut cmd = command(self);
            cmd.args([
                "--no-walk=unsorted",
                "-z",
                "--format=%H%x00%P%x00%aN%x00%at%x00%s",
            ])
            .args(chunk)
            .arg("--");
            process::run(&mut cmd, cancel, &[0], false, |reader, _| {
                while !reader.fill_buf()?.is_empty() {
                    let mut field = || read_field(reader, remaining, cancel);
                    let id = field()?;
                    let parents = field()?
                        .split_ascii_whitespace()
                        .map(str::to_owned)
                        .collect::<Vec<_>>();
                    if !is_oid(&id) || parents.iter().any(|p| !is_oid(p)) {
                        return Err(Error::invalid("relative commit ID"));
                    }
                    let item = RelatedCommit {
                        id: id.clone(),
                        author: field()?,
                        timestamp: field()?
                            .parse()
                            .map_err(|_| Error::invalid("author date"))?,
                        subject: field()?,
                    };
                    out.insert(id, Metadata { item, parents });
                }
                Ok(())
            })?;
        }
        Ok(out)
    }

    fn direct_children(&self, oid: &str, cancel: &CancelToken) -> Result<(Vec<String>, bool)> {
        // Excluding the selected commit also excludes all of its ancestors.
        // The ancestry-path filter prunes unrelated tips. The original %P
        // fields distinguish direct children from more distant descendants.
        let mut cmd = command(self);
        cmd.args([
            "--format=%H %P",
            "--ancestry-path",
            "--topo-order",
            "--branches",
            "--remotes",
            "--tags",
        ])
        .arg(format!("--max-count={}", HISTORY_DESCENDANT_LIMIT + 1));
        if let Some(head) = &self.head {
            cmd.arg(head);
        }
        cmd.arg(format!("^{oid}")).arg("--");
        process::run(&mut cmd, cancel, &[0], false, |reader, _| {
            let mut buf = Vec::new();
            let mut children = Vec::new();
            let mut truncated = false;
            let mut rows = 0;
            loop {
                cancel.check()?;
                buf.clear();
                let n = reader
                    .by_ref()
                    .take(FIELD_LIMIT as u64 + 1)
                    .read_until(b'\n', &mut buf)?;
                if n == 0 {
                    break;
                }
                if n > FIELD_LIMIT {
                    return Err(Error::new(
                        ErrorKind::OutputLimit,
                        "单个提交的父提交列表过长",
                    ));
                }
                rows += 1;
                if rows > HISTORY_DESCENDANT_LIMIT {
                    truncated = true;
                    continue;
                }
                let mut fields = crate::line(&buf)?.split_ascii_whitespace();
                let child = fields
                    .next()
                    .filter(|id| is_oid(id))
                    .ok_or_else(|| Error::invalid("descendant commit"))?;
                if fields.any(|id| id == oid) {
                    if children.len() == HISTORY_LINK_LIMIT {
                        truncated = true;
                    } else {
                        children.push(child.to_owned());
                    }
                }
            }
            Ok((children, truncated))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_metadata_fails_closed_on_truncation() {
        let mut budget = 4;
        let token = CancelToken::new();
        let mut data = &b"a\0bc\0"[..];
        assert_eq!(read_field(&mut data, &mut budget, &token).unwrap(), "a");
        assert_eq!(
            read_field(&mut data, &mut budget, &token).unwrap_err().kind,
            ErrorKind::OutputLimit
        );
        let mut partial = &b"abc"[..];
        assert_eq!(
            read_field(&mut partial, &mut 7, &token).unwrap_err().kind,
            ErrorKind::InvalidOutput
        );
    }
}
