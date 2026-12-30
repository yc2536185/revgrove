//! Synchronous, cancellable Git CLI queries. Run these on worker threads.
//! Each Repository describes the checkout at the time of Git::open.
//! Refresh it after changing HEAD or switching worktrees.

mod archive;
pub mod bisect;
mod blame;
mod branch_distance;
mod commit_details;
mod commit_signature;
mod connect;
mod diff;
mod draft_input;
mod file_history;
mod file_revisions;
mod history;
mod history_relations;
mod identity;
pub mod journal;
mod lfs;
mod mail_patch;
mod maintenance;
mod merge_bases;
mod objects;
mod paged;
mod patch_export;
mod preview;
mod private_repo;
mod process;
mod references;
mod remotes;
mod revision;
pub mod rewrite;
mod submodules;
mod summary;
pub mod watch;

use std::path::{Path, PathBuf};
use std::process::Command;

pub use archive::{ArchivePlan, ArchiveStats};
pub use blame::{BlameLine, BlamePage};
pub use branch_distance::{BRANCH_DISTANCE_BATCH, BranchDistance, BranchDistanceCache};
pub use commit_details::{CommitDetails, NumStat, Person};
pub use commit_signature::{CommitSignature, SshVerification};
pub use connect::{CloneOptions, CloneProgress, CloneStage};
pub use diff::DiffOptions;
pub use file_history::{FileHistoryEntry, FileHistoryPage};
pub use file_revisions::{
    FilePairEndpoint, FilePairPatch, FileRevision, FileRevisionDiff, RevisionContent,
};
pub use history::{HistoryPage, HistoryQuery, HistoryScope, HistorySearch, HistoryUpstream};
pub use history_relations::{
    HISTORY_DESCENDANT_LIMIT, HISTORY_LINK_LIMIT, HistoryRelations, RelatedCommit,
};
pub use identity::FileIdentity;
pub use lfs::{
    LFS_LARGE_FILE, LfsEntry, LfsFileState, LfsIntegrity, LfsLocal, LfsObjectAction, LfsObjectPlan,
    LfsPreview, LfsReport, LfsReview, LfsRule,
};
pub use mail_patch::{MAIL_COMMIT_LIMIT, MailCommit, MailPatchPlan};
pub use maintenance::{CommitGraphPlan, GraphCache, ObjectCounts, ObjectReport};
pub use merge_bases::{ComparisonBases, ComparisonSide};
pub use objects::GitObject;
pub use paged::{PAGE_READ_LIMIT, PagedFile, PreviewStorage};
pub use preview::{
    PREVIEW_LIMIT, PREVIEW_PREFIX, PreviewContent, PreviewFile, PreviewPair, PreviewSource,
};
use process::capture;
pub use process::{
    CancelToken, Error, ErrorKind, Result, launched_commands, run_checkout_write, run_local_tool,
    run_operation,
};
pub use remotes::{
    HostedLinks, RemoteEdit, RemoteInfo, RemotePlan, SyncProgress, SyncStage, TransferEndpoint,
};
pub use revision::{
    ActivityRecord, AuthorStat, DayStat, HistoryStats, REFLOG_LIMIT, REVISION_EXPORT_LIMIT,
    REVISION_PREVIEW_LIMIT, Reflog, ReflogEntry, RevisionFile, STATS_LIMIT, TREE_ENTRY_LIMIT,
    TreeCatalog, TreeEntry, TreeKind,
};
pub use submodules::{
    Submodule, SubmoduleAction, SubmoduleAdd, SubmoduleDiff, SubmoduleEdit, SubmodulePlan,
    SubmoduleState,
};
pub use summary::Summary;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Git {
    executable: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repository {
    git: Git,
    // Stable identities distinguish a replaced directory from an ordinary
    // branch change. Some filesystems do not expose stable IDs.
    folders: Option<std::sync::Arc<[FileIdentity; 3]>>,
    /// Checkout root, or the Git directory for a bare repository.
    pub root: PathBuf,
    /// Worktree-specific administrative directory.
    pub git_dir: PathBuf,
    /// Shared among worktrees of this repository.
    pub common_dir: PathBuf,
    pub bare: bool,
    /// Short branch name, including on an unborn branch. None for detached HEAD.
    pub branch: Option<String>,
    /// Full object ID, or None for an unborn branch.
    pub head: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub bare: bool,
    pub detached: bool,
    /// Some("") means locked with no reason supplied.
    pub locked: Option<String>,
    pub prunable: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefKind {
    Local,
    Remote,
    Tag,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ref {
    pub name: String,
    pub full_name: String,
    pub kind: RefKind,
    /// Annotated tags point at their target instead of the tag object.
    pub id: String,
    pub current: bool,
    pub upstream: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HistoryOrder {
    #[default]
    Date,
    Topo,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub id: String,
    pub parents: Vec<String>,
    pub author: String,
    pub email: String,
    /// Author time in Unix seconds.
    pub timestamp: i64,
    /// Committer time in Unix seconds. A rebase may change only this date.
    pub committer_timestamp: i64,
    pub subject: String,
    pub body: String,
    pub decorations: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub path: PathBuf,
    pub old_path: Option<PathBuf>,
    /// Porcelain XY status, with a space for unchanged and ?? for untracked.
    /// For a revision comparison, the change code is in index.
    pub index: char,
    pub worktree: char,
}

impl Change {
    pub fn is_untracked(&self) -> bool {
        self.index == '?' && self.worktree == '?'
    }

    pub fn is_conflicted(&self) -> bool {
        matches!(
            (self.index, self.worktree),
            ('U', _) | (_, 'U') | ('A', 'A') | ('D', 'D')
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffTarget {
    /// Compare a commit to its first parent, or the empty tree for a root.
    Commit(String),
    /// Compare two snapshots in the given order, without a merge base.
    Range(String, String),
    Worktree,
    Staged,
    /// A patch for this target requires a file path.
    Untracked,
}

impl Default for Git {
    fn default() -> Self {
        Self::new("git")
    }
}

impl Git {
    pub fn new(executable: impl Into<PathBuf>) -> Self {
        Self {
            executable: executable.into(),
        }
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    pub fn version(&self, cancel: &CancelToken) -> Result<String> {
        let mut cmd = process::command(&self.executable);
        let bytes = capture(cmd.arg("--version"), cancel, &[0])?;
        Ok(line(&bytes)?.to_owned())
    }

    pub fn open(&self, path: impl AsRef<Path>, cancel: &CancelToken) -> Result<Repository> {
        cancel.check()?;
        let path = path.as_ref();
        let cwd = if path.ends_with(".git") && (path.is_file() || path.is_dir()) {
            path.parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."))
        } else {
            path
        };
        if !cwd.is_dir() {
            return Err(Error::new(
                ErrorKind::NotRepository,
                format!("Directory not found: {}", cwd.display()),
            ));
        }

        let query = |dir: &Path, args: &[&str], codes: &[i32]| {
            let mut cmd = process::command(&self.executable);
            capture(cmd.current_dir(dir).args(args), cancel, codes)
        };
        // The common case needs one Git process, including from a subdirectory.
        // --revs-only suppresses the ambiguous "HEAD" argument on unborn branches.
        let identity = |with_root: bool| {
            let mut args = vec![
                "rev-parse",
                "--path-format=absolute",
                "--absolute-git-dir",
                "--git-common-dir",
                "--is-bare-repository",
            ];
            if with_root {
                args.push("--show-toplevel");
            }
            args.extend(["--revs-only", "HEAD", "--symbolic-full-name", "HEAD"]);
            query(cwd, &args, &[0])
        };
        let bytes = match identity(true) {
            Err(err) if err.kind == ErrorKind::BareRepository => identity(false)?,
            result => result?,
        };
        let mut fields = bytes
            .strip_suffix(b"\n")
            .unwrap_or(&bytes)
            .split(|&b| b == b'\n');
        let git_dir = git_path(fields.next().ok_or_else(|| Error::invalid("git dir"))?)?;
        let common_dir = git_path(fields.next().ok_or_else(|| Error::invalid("common dir"))?)?;
        let (bare, root) = match fields.next() {
            Some(b"true") => (true, git_dir.clone()),
            Some(b"false") => (
                false,
                git_path(
                    fields
                        .next()
                        .ok_or_else(|| Error::invalid("worktree root"))?,
                )?,
            ),
            _ => return Err(Error::invalid("rev-parse bare flag")),
        };
        let (head, branch) = if let Some(oid) = fields.next() {
            let id = line(oid)?;
            if !is_oid(id) {
                return Err(Error::invalid("HEAD"));
            }
            let reference = line(fields.next().ok_or_else(|| Error::invalid("HEAD ref"))?)?;
            (
                Some(id.to_owned()),
                reference.strip_prefix("refs/heads/").map(str::to_owned),
            )
        } else {
            let name = query(&root, &["symbolic-ref", "--quiet", "HEAD"], &[0, 1])?;
            (
                None,
                line(&name)?.strip_prefix("refs/heads/").map(str::to_owned),
            )
        };
        let folders = (|| {
            let base = FileIdentity::read(&root).ok()?;
            let private = if git_dir == root {
                base
            } else {
                FileIdentity::read(&git_dir).ok()?
            };
            let shared = if common_dir == git_dir {
                private
            } else {
                FileIdentity::read(&common_dir).ok()?
            };
            Some(std::sync::Arc::new([base, private, shared]))
        })();
        Ok(Repository {
            git: self.clone(),
            folders,
            root,
            git_dir,
            common_dir,
            bare,
            branch,
            head,
        })
    }
}

impl Repository {
    /// Branch and HEAD can change without changing checkout ownership.
    pub fn same_checkout(&self, other: &Self) -> bool {
        self.root == other.root
            && self.bare == other.bare
            && self.git_dir == other.git_dir
            && self.common_dir == other.common_dir
            && self.folders == other.folders
    }
    pub fn git(&self) -> &Git {
        &self.git
    }

    /// Git's candidate list for this exact expiry, including its reasons.
    pub fn worktree_prune_preview(&self, expiry: &str, cancel: &CancelToken) -> Result<Vec<u8>> {
        let mut cmd = self.command("worktree");
        cmd.args(["prune", "--dry-run", "--verbose"])
            .arg(format!("--expire={expiry}"));
        process::diagnostics(&mut cmd, cancel)
    }

    /// A command preconfigured for this checkout. Callers must pass arguments
    /// individually and take responsibility for any mutating operation.
    pub fn command(&self, subcommand: &str) -> Command {
        let mut cmd = process::command(&self.git.executable);
        // If a nested checkout loses its .git entry, never let a later
        // command silently discover the outer repository.
        if let Some(parent) = self.root.parent() {
            cmd.env("GIT_CEILING_DIRECTORIES", parent);
        }
        cmd.current_dir(&self.root).arg(subcommand);
        cmd
    }

    fn require_checkout(&self) -> Result<()> {
        if self.bare {
            Err(Error::new(
                ErrorKind::BareRepository,
                "This query requires a working tree",
            ))
        } else {
            Ok(())
        }
    }
}

fn line(bytes: &[u8]) -> Result<&str> {
    let text = std::str::from_utf8(bytes).map_err(|_| Error::invalid("non-UTF-8 Git output"))?;
    Ok(text.trim_end_matches(['\r', '\n']))
}

fn git_path(bytes: &[u8]) -> Result<PathBuf> {
    if bytes.is_empty() {
        return Err(Error::invalid("empty path"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
    }
    #[cfg(not(unix))]
    {
        // Never replace bad path bytes: the resulting name could point to another file.
        let name = std::str::from_utf8(bytes).map_err(|_| Error::invalid("non-UTF-8 path"))?;
        Ok(PathBuf::from(name))
    }
}

fn is_oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}
