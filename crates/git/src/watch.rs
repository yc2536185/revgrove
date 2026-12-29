//! Map filesystem events to the Git state they can invalidate. The caller
//! watches physical roots, so aliases and shared admin directories collapse
//! before any native watches are allocated.

use crate::Repository;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Impact {
    /// Working files, index, attributes or submodule state.
    Status,
    /// The branch/worktree list, without rebuilding the commit graph.
    Topology,
    StatusAndTopology,
    /// HEAD, visible references, configuration or lost native events.
    Full,
}

impl Impact {
    pub fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::Full, _) | (_, Self::Full) => Self::Full,
            (a, b) if a == b => a,
            _ => Self::StatusAndTopology,
        }
    }

    pub fn status(self) -> bool {
        matches!(self, Self::Status | Self::StatusAndTopology)
    }

    pub fn topology(self) -> bool {
        matches!(self, Self::Topology | Self::StatusAndTopology)
    }
}

/// At most one aggregate per tab. The maximum delay prevents a continuous
/// stream of saves from postponing refresh indefinitely.
#[derive(Clone, Copy, Debug)]
pub struct Pending {
    pub impact: Impact,
    pub first: Instant,
    pub last: Instant,
}

impl Pending {
    pub fn new(impact: Impact, at: Instant) -> Self {
        Self {
            impact,
            first: at,
            last: at,
        }
    }

    pub fn merge(&mut self, next: Self) {
        self.first = self.first.min(next.first);
        self.last = self.last.max(next.last);
        self.impact = self.impact.merge(next.impact);
    }

    pub fn due(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.last) >= Duration::from_millis(300)
            || now.saturating_duration_since(self.first) >= Duration::from_millis(1250)
    }
}

/// Presence includes both sides of a rename, creation and deletion. A
/// Windows Modify(Any) on a known admin directory is metadata noise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Modify,
    Presence,
}

/// Normalize a native event path without stat calls. A removed file cannot
/// be canonicalized. Windows may report either verbatim or drive syntax.
pub fn normalize(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy().replace('/', "\\").to_lowercase();
        if let Some(share) = text.strip_prefix(r"\\?\unc\") {
            return PathBuf::from(format!(r"\\{share}"));
        }
        PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text))
    }
    #[cfg(not(windows))]
    {
        path.to_owned()
    }
}

fn physical(path: &Path) -> PathBuf {
    normalize(path.canonicalize().as_deref().unwrap_or(path))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paths {
    pub root: PathBuf,
    pub git: PathBuf,
    pub common: PathBuf,
    pub bare: bool,
}

impl Paths {
    /// Resolve only existing subscription roots, never every incoming path.
    pub fn resolve(repo: &Repository) -> Self {
        Self {
            root: physical(&repo.root),
            git: physical(&repo.git_dir),
            common: physical(&repo.common_dir),
            bare: repo.bare,
        }
    }

    pub fn roots(&self) -> impl Iterator<Item = &PathBuf> {
        [&self.root, &self.git, &self.common].into_iter()
    }

    /// Pass an absolute path previously normalized with normalize().
    pub fn classify(&self, path: &Path, kind: Kind) -> Option<Impact> {
        // A submodule checkout has a separate root but its own Git admin
        // directory under the superproject's .git/modules/.
        if let Ok(rel) = path.strip_prefix(&self.common) {
            if rel.as_os_str().is_empty() {
                return presence(kind, Impact::Full);
            }
            if let Ok(tail) = rel.strip_prefix("worktrees") {
                let Some(id) = tail.iter().next() else {
                    return presence(kind, Impact::Topology);
                };
                let admin = self.common.join("worktrees").join(id);
                let local = admin == self.git;
                let entry = path.strip_prefix(&admin).ok()?;
                if entry.as_os_str().is_empty() {
                    // git worktree list on Windows can report a modification
                    // of the existing directory without changing any record.
                    return presence(
                        kind,
                        if local {
                            Impact::Full
                        } else {
                            Impact::Topology
                        },
                    );
                }
                return admin_change(entry, local, false, kind);
            }
            return admin_change(rel, self.git == self.common, true, kind);
        }
        if let Ok(rel) = path.strip_prefix(&self.git) {
            return admin_change(rel, true, false, kind);
        }
        if self.bare {
            return None;
        }
        let rel = path.strip_prefix(&self.root).ok()?;
        if rel.as_os_str().is_empty() {
            return presence(kind, Impact::Full);
        }
        if rel == Path::new(".git") || rel == Path::new(".mailmap") {
            return Some(Impact::Full);
        }
        // An ordinary lockfile, e.g. Cargo.lock, is a user file. Ignore
        // *.lock only inside a Git admin directory.
        Some(Impact::Status)
    }
}

fn presence(kind: Kind, impact: Impact) -> Option<Impact> {
    (kind == Kind::Presence).then_some(impact)
}

fn admin_change(path: &Path, local: bool, shared: bool, kind: Kind) -> Option<Impact> {
    use Impact::{Full, Status, Topology};
    if path.extension().is_some_and(|ext| ext == "lock") {
        return None;
    }
    let top = path.iter().next()?.to_str()?;
    let owner = |impact| local.then_some(impact);
    match top {
        "index" => owner(Status),
        "head" | "HEAD" => Some(if local { Full } else { Topology }),
        "gitdir" | "commondir" => Some(if local { Full } else { Topology }),
        "locked" => Some(Topology),
        "config.worktree" | "MERGE_HEAD" | "merge_head" | "CHERRY_PICK_HEAD"
        | "cherry_pick_head" | "REVERT_HEAD" | "revert_head" | "REBASE_HEAD" | "rebase_head"
        | "BISECT_LOG" | "bisect_log" | "rebase-merge" | "rebase-apply" | "sequencer" => {
            owner(Full)
        }
        "config" | "packed-refs" | "shallow" => (shared || local).then_some(Full),
        "refs"
            if path.starts_with("refs/worktree")
                || path.starts_with("refs/bisect")
                || path.starts_with("refs/rewritten") =>
        {
            owner(Full)
        }
        "refs" => {
            if !shared && !local {
                return None;
            }
            if matches!(path.iter().count(), 1 | 2)
                && (path.ends_with("heads")
                    || path.ends_with("remotes")
                    || path.ends_with("tags")
                    || path.ends_with("refs"))
            {
                return presence(kind, Full);
            }
            Some(Full)
        }
        "reftable" if shared || local => {
            if path.ends_with("tables.list")
                || path.extension().is_some_and(|s| s == "ref" || s == "log")
            {
                Some(Full)
            } else if path.ends_with("reftable") {
                presence(kind, Full)
            } else {
                None
            }
        }
        "info" if path.ends_with("exclude") || path.ends_with("attributes") => {
            (local || shared).then_some(Status)
        }
        "info" if path.ends_with("grafts") || path.ends_with("sparse-checkout") => {
            (local || shared).then_some(Full)
        }
        "modules" if local || shared => {
            if path
                .iter()
                .any(|c| matches!(c.to_str(), Some("objects" | "logs" | "lfs")))
            {
                return None;
            }
            Some(Status)
        }
        // Object pack churn, lock traffic, reflogs, FETCH_HEAD, COMMIT_EDITMSG,
        // fsmonitor caches and unrelated administrative files are not tips.
        _ => None,
    }
}
