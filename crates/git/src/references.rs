use crate::{
    CancelToken, Error, Ref, RefKind, Repository, Result, Worktree, capture, git_path, is_oid,
};
use std::collections::{BTreeSet, HashMap};

impl Repository {
    pub fn refs(&self, cancel: &CancelToken) -> Result<Vec<Ref>> {
        self.read_refs(None, cancel).map(|(refs, _)| refs)
    }

    /// Check the two direct tips and Git's configured tracking relationship
    /// together. A config edit can change the upstream without moving a tip.
    /// An identically named tag or another ref at the same ID is not a match.
    pub fn matches_branch_upstream(
        &self,
        local: &Ref,
        upstream: &Ref,
        cancel: &CancelToken,
    ) -> Result<bool> {
        Ok(self.tracking_pairs_live(&[(local, upstream)], cancel)?[0])
    }

    // One bounded metadata pass for the selected branch and visible rows.
    // Use the configured full names. No short-name resolution or revision
    // expressions, and never silently accept a nested ref after deletion.
    pub(crate) fn tracking_pairs_live(
        &self,
        pairs: &[(&Ref, &Ref)],
        cancel: &CancelToken,
    ) -> Result<Vec<bool>> {
        cancel.check()?;
        let branch = |item: &Ref| {
            let prefix = match item.kind {
                RefKind::Local => "refs/heads/",
                RefKind::Remote => "refs/remotes/",
                RefKind::Tag => return false,
            };
            !item.name.is_empty()
                && item.full_name.strip_prefix(prefix) == Some(item.name.as_str())
                && !item.name.contains(['*', '?', '[', '\0', '\r', '\n'])
                && is_oid(&item.id)
        };
        let valid = |a: &Ref, b: &Ref| {
            a.kind == RefKind::Local && branch(a) && branch(b) && a.full_name != b.full_name
        };
        let mut names = BTreeSet::new();
        for &(a, b) in pairs {
            if valid(a, b) {
                names.insert(a.full_name.as_str());
                names.insert(b.full_name.as_str());
            }
        }
        if names.is_empty() {
            return Ok(vec![false; pairs.len()]);
        }
        let mut cmd = crate::merge_bases::local_history(self.command("for-each-ref"));
        cmd.arg(format!("--count={}", names.len() + 1))
            .args([
                "--format=%(refname)%00%(objectname)%00%(objecttype)%00%(symref)%00%(upstream)",
                "--",
            ])
            .args(&names);
        let bytes = capture(&mut cmd, cancel, &[0])?;
        let text = std::str::from_utf8(&bytes).map_err(|_| Error::invalid("upstream pair"))?;
        let mut seen = HashMap::new();
        for line in text.lines() {
            let fields: Vec<_> = line.split('\0').collect();
            let [name, oid, "commit", "", tracking] = fields.as_slice() else {
                continue;
            };
            if names.contains(*name) && seen.insert(*name, (*oid, *tracking)).is_some() {
                return Err(Error::invalid("duplicate tracking branch"));
            }
        }
        Ok(pairs
            .iter()
            .map(|&(a, b)| {
                valid(a, b)
                    && seen.get(a.full_name.as_str())
                        == Some(&(a.id.as_str(), b.full_name.as_str()))
                    && seen
                        .get(b.full_name.as_str())
                        .is_some_and(|(oid, _)| *oid == b.id)
            })
            .collect())
    }

    pub(crate) fn read_refs(
        &self,
        containing: Option<(&str, usize)>,
        cancel: &CancelToken,
    ) -> Result<(Vec<Ref>, bool)> {
        let mut cmd = self.command("for-each-ref");
        if let Some((oid, limit)) = containing {
            if !is_oid(oid) {
                return Err(Error::invalid("reference target"));
            }
            cmd.arg(format!("--contains={oid}"))
                .arg(format!("--count={}", limit + 1));
        }
        cmd.args([
            "--sort=refname",
            "--format=%(refname)%00%(objectname)%00%(*objectname)%00%(HEAD)%00%(upstream:short)%00%(symref)",
            "refs/heads", "refs/remotes", "refs/tags",
        ]);
        let bytes = capture(&mut cmd, cancel, &[0])?;
        let text = std::str::from_utf8(&bytes).map_err(|_| Error::invalid("non-UTF-8 refname"))?;
        let mut refs = Vec::new();
        for (i, row) in text.lines().enumerate() {
            cancel.check()?;
            if containing.is_some_and(|(_, limit)| i >= limit) {
                return Ok((refs, true));
            }
            // Git ref names cannot contain a newline or a NUL.
            let fields: Vec<_> = row.split('\0').collect();
            let [full, oid, peeled, head, upstream, symref] = fields.as_slice() else {
                return Err(Error::invalid("for-each-ref record"));
            };
            let (kind, name) = if let Some(name) = full.strip_prefix("refs/heads/") {
                (RefKind::Local, name)
            } else if let Some(name) = full.strip_prefix("refs/remotes/") {
                if !symref.is_empty() {
                    continue; // The origin/HEAD symbolic alias is not a branch.
                }
                (RefKind::Remote, name)
            } else if let Some(name) = full.strip_prefix("refs/tags/") {
                (RefKind::Tag, name)
            } else {
                return Err(Error::invalid("ref namespace"));
            };
            let id = if peeled.is_empty() { *oid } else { *peeled };
            if !is_oid(id) {
                return Err(Error::invalid("ref ID"));
            }
            refs.push(Ref {
                name: name.to_owned(),
                full_name: (*full).to_owned(),
                kind,
                id: id.to_owned(),
                current: *head == "*",
                upstream: (!upstream.is_empty()).then(|| (*upstream).to_owned()),
            });
        }
        Ok((refs, false))
    }

    pub fn worktrees(&self, cancel: &CancelToken) -> Result<Vec<Worktree>> {
        let mut cmd = self.command("worktree");
        cmd.args(["list", "--porcelain", "-z"]);
        let bytes = capture(&mut cmd, cancel, &[0])?;
        let mut fields = bytes.split(|&b| b == 0);
        let mut result = Vec::new();
        while let Some(first) = fields.next() {
            cancel.check()?;
            if first.is_empty() {
                continue;
            }
            let path = first
                .strip_prefix(b"worktree ")
                .ok_or_else(|| Error::invalid("worktree path"))?;
            let mut item = Worktree {
                path: git_path(path)?,
                head: None,
                branch: None,
                bare: false,
                detached: false,
                locked: None,
                prunable: None,
            };
            for field in fields.by_ref() {
                if field.is_empty() {
                    break;
                }
                let text = String::from_utf8_lossy(field);
                let (name, value) = text.split_once(' ').unwrap_or((&text, ""));
                match name {
                    "HEAD" if !is_oid(value) => return Err(Error::invalid("worktree HEAD")),
                    "HEAD" if value.bytes().any(|b| b != b'0') => {
                        item.head = Some(value.to_owned())
                    }
                    "branch" => {
                        item.branch = Some(value.trim_start_matches("refs/heads/").to_owned())
                    }
                    "bare" => item.bare = true,
                    "detached" => item.detached = true,
                    "locked" => item.locked = Some(value.to_owned()),
                    "prunable" => item.prunable = Some(value.to_owned()),
                    _ => {} // Newer Git versions may add attributes.
                }
            }
            result.push(item);
        }
        Ok(result)
    }
}
