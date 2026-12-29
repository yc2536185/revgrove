//! Resolve explicit file locations on the repository worker. Only a checkout
//! directory is retained in the catalog. No file path becomes a Git command.
use super::*;
use revgrove_git::{CancelToken, Error, ErrorKind, FileIdentity, Git};
use std::{collections::HashSet, path::Component};

/// A companion receives the original directory IDs before it can open the
/// checkout. Once verified, keep the full owner for normal refreshes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Binding {
    Known(Repository),
    Stamp(String),
    Fingerprint(String),
}

impl Binding {
    pub(crate) fn matches(&self, repo: &Repository) -> bool {
        match self {
            Self::Known(previous) => previous.same_checkout(repo),
            Self::Stamp(stamp) => repo.checkout_stamp().as_ref() == Some(stamp),
            Self::Fingerprint(expected) => {
                crate::settings::Checkouts::fingerprint(repo).as_ref() == Some(expected)
            }
        }
    }
}

impl Tab {
    pub(crate) fn binding(&self) -> Option<Binding> {
        self.repo
            .clone()
            .map(Binding::Known)
            .or_else(|| self.offline.clone())
    }

    pub(crate) fn bound_repo(&self) -> Option<&Repository> {
        self.repo.as_ref().or(match &self.offline {
            Some(Binding::Known(repo)) => Some(repo),
            _ => None,
        })
    }

    pub(crate) fn companion_stamp(&self) -> Option<String> {
        if let Some(repo) = self.bound_repo() {
            return repo.checkout_stamp();
        }
        match &self.offline {
            Some(Binding::Stamp(stamp)) => Some(stamp.clone()),
            _ => None,
        }
    }

    pub(crate) fn rejects(&self, repo: &Repository) -> bool {
        if let Some(current) = &self.repo {
            return !current.same_checkout(repo);
        }
        self.offline
            .as_ref()
            .map_or(self.commit_draft.is_some(), |owner| !owner.matches(repo))
    }
}

fn administrative(path: &Path) -> bool {
    path.components()
        .any(|p| matches!(p,Component::Normal(n) if n.eq_ignore_ascii_case(".git")))
}

fn rejected() -> Error {
    Error {
        kind: ErrorKind::InvalidInput,
        code: None,
        message: "请选择工作树中的文件或仓库目录，不能直接打开 Git 管理文件".into(),
    }
}

pub(crate) fn identity_error() -> Error {
    Error{kind:ErrorKind::NotRepository,code:None,message:"工作树或 Git 目录已更换，未自动改绑。请检查原目录，恢复后刷新，或关闭标签再打开确认过的仓库。".into()}
}

/// Explicit files and folders may discover a nested checkout but must never
/// climb out of a known one. Keep just the nearest root for a pending tab,
/// not an entire snapshot of every workspace. No filesystem access here.
#[derive(Clone, Default)]
pub(crate) struct Boundary(Option<PathBuf>);

impl Boundary {
    pub(crate) fn for_path(path: &Path, roots: &HashSet<PathBuf>) -> Self {
        if roots.is_empty() {
            return Self::default();
        }
        let path = revgrove_git::watch::normalize(path);
        Self(
            path.ancestors()
                .find(|p| roots.contains(*p))
                .map(Path::to_owned),
        )
    }

    pub(crate) fn check(&self, discovered: &Path) -> revgrove_git::Result<()> {
        if self
            .0
            .as_ref()
            .is_some_and(|root| !revgrove_git::watch::normalize(discovered).starts_with(root))
        {
            return Err(Error {
                kind: ErrorKind::NotRepository,
                code: None,
                message: "原工作树失联，未打开上级仓库。请恢复原位置后刷新。".into(),
            });
        }
        Ok(())
    }
}

/// Exact roots (including restored checkouts) retain the stronger directory
/// identity check in resolve. Discovery accepts files below a surviving root.
pub(crate) enum Location {
    Exact,
    Discover(Boundary),
}

impl Location {
    pub(crate) fn resolve(
        self,
        client: &Git,
        path: PathBuf,
        previous: Option<&Binding>,
        token: &CancelToken,
    ) -> revgrove_git::Result<(Repository, Option<PathBuf>)> {
        let result = resolve(client, path, matches!(self, Self::Exact), previous, token)?;
        if let Self::Discover(boundary) = self
            && previous.is_none()
        {
            boundary.check(&result.0.root)?;
        }
        Ok(result)
    }
}

/// Check discovery against the *current* catalog before modifying a tab,
/// merging an alias, or delivering a file hint to an already open checkout.
/// A detached window may retain an owner without having the tab itself.
pub(crate) fn receiving_tab(
    tabs: &[Tab],
    incoming: usize,
    repo: &Repository,
    space: &catalog::Workspace,
    boundary: &Boundary,
) -> revgrove_git::Result<Option<usize>> {
    let tab = &tabs[incoming];
    if !tab.root_only && tab.path != repo.root {
        boundary.check(&repo.root)?;
    }
    let existing = tabs.iter().position(|t| {
        t.id != tab.id
            && !t.demo
            && (t.path == repo.root
                || t.repo
                    .as_ref()
                    .is_some_and(|old| old.git_dir == repo.git_dir))
    });
    if existing.is_some_and(|i| tabs[i].rejects(repo))
        || (tab.path != repo.root
            && tab.offline.is_none()
            && tab.repo.is_none()
            && space
                .checkouts
                .binding(&repo.root)
                .is_some_and(|owner| !owner.matches(repo)))
    {
        return Err(identity_error());
    }
    Ok(existing)
}

pub(crate) fn resolve(
    client: &Git,
    path: PathBuf,
    root_only: bool,
    previous: Option<&Binding>,
    token: &CancelToken,
) -> revgrove_git::Result<(Repository, Option<PathBuf>)> {
    if !root_only && previous.is_none() {
        return discover(client, path, token);
    }
    let repo = client.open(&path, token)?;
    // Git may canonicalize a drive letter, path separators or long names.
    // A lexical mismatch is acceptable only for the exact same directory.
    // Never accept a mere prefix (e.g. a surviving parent repository).
    if previous.is_some_and(|p| !p.matches(&repo)) || !same_root(&path, &repo.root) {
        return Err(identity_error());
    }
    Ok((repo, None))
}

fn same_root(requested: &Path, discovered: &Path) -> bool {
    requested == discovered
        || FileIdentity::read(requested)
            .is_ok_and(|actual| FileIdentity::read(discovered).is_ok_and(|root| root == actual))
}

pub(crate) fn discover(
    client: &Git,
    path: PathBuf,
    token: &CancelToken,
) -> revgrove_git::Result<(Repository, Option<PathBuf>)> {
    if token.is_cancelled() {
        return Err(Error {
            kind: ErrorKind::Cancelled,
            code: None,
            message: "已取消定位".into(),
        });
    }
    if path.ends_with(".git") || !path.is_file() {
        return client.open(path, token).map(|repo| (repo, None));
    }
    if administrative(&path) {
        return Err(rejected());
    }
    let parent = path.parent().ok_or_else(rejected)?;
    let repo = client.open(parent, token)?;
    if repo.bare {
        return Err(rejected());
    }
    let folder = parent.canonicalize()?;
    let root = repo.root.canonicalize()?;
    let relative = folder
        .strip_prefix(&root)
        .map_err(|_| rejected())?
        .join(path.file_name().ok_or_else(rejected)?);
    if administrative(&relative)
        || folder.starts_with(repo.git_dir.canonicalize()?)
        || folder.starts_with(repo.common_dir.canonicalize()?)
    {
        return Err(rejected());
    }
    Ok((repo, Some(relative)))
}

enum Destination {
    History,
    Local(bool),
}
fn destination<'a>(changes: &'a [Change], file: &Path) -> (Destination, Option<&'a Path>) {
    // A path may have XY = MM. Show disk changes first, keeping the other
    // side selectable using the staging pane.
    let find = |change: &Change| change.path == file;
    let exact = changes.iter().find(|c| find(c));
    #[cfg(windows)]
    let exact = exact.or_else(|| {
        let mut candidates = changes
            .iter()
            .filter(|c| c.path.as_os_str().eq_ignore_ascii_case(file.as_os_str()));
        let first = candidates.next()?;
        candidates.next().is_none().then_some(first)
    });
    let Some(change) = exact else {
        return (Destination::History, None);
    };
    (
        Destination::Local(!change_list::included(change, false)),
        Some(&change.path),
    )
}
impl Shell {
    pub(crate) fn follow_file_launch(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.overview || !self.can_open() {
            return;
        }
        let Some(t) = self
            .tabs
            .get_mut(self.active)
            .filter(|t| t.open_file.is_some() && !t.status_pending && !t.loading)
        else {
            return;
        };
        let Some(status) = t.status.as_ref() else {
            return;
        };
        let Some(file) = t.open_file.take() else {
            return;
        };
        match destination(status, &file) {
            (Destination::Local(staged), exact) => {
                let selected = exact.map(Path::to_owned).unwrap_or(file);
                t.change_list.reveal_opened_file();
                t.local_path(staged, Some(selected), &self.jobs);
                self.nav.zen = false;
                self.focus.focus(w, cx);
                trace(
                    self.startup,
                    if staged {
                        "launch-index-file"
                    } else {
                        "launch-worktree-file"
                    },
                );
                cx.notify()
            }
            (Destination::History, _) => {
                if let Some(head) = t.repo.as_ref().and_then(|r| r.head.clone()) {
                    self.path_history(head, file, false, w, cx);
                    trace(self.startup, "launch-file-history");
                } else {
                    self.notice = "当前工作树尚无可查看的文件历史".into();
                }
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::{Change, Destination, Path, administrative, destination};
    #[test]
    fn file_location_prefers_worktree_changes_then_index_then_history() {
        let file = Path::new("中文/name.txt");
        for (a, b, staged) in [
            ('M', 'M', false),
            ('M', ' ', true),
            ('?', '?', false),
            ('U', 'U', false),
        ] {
            let change = Change {
                path: file.into(),
                old_path: None,
                index: a,
                worktree: b,
            };
            assert!(
                matches!(destination(&[change],file),(Destination::Local(index),Some(path)) if index==staged&&path==file)
            );
        }
        assert!(matches!(destination(&[], file).0, Destination::History));
        assert!(administrative(Path::new("foo/.GIT/config")));
        assert!(!administrative(Path::new("foo/.gitignore")));
    }
}

#[cfg(test)]
#[path = "companion_tests.rs"]
pub(crate) mod companion_tests;
