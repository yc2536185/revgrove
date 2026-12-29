//! Inspect the requested root on a worker. No Git command is run while the
//! session lock is held and no file handle survives a trip through preview.
use crate::checkout_guard::{CheckoutGuard, RegistrationHold};
use revgrove_git::{CancelToken, FileIdentity, Git, Repository, watch::normalize};
use std::{
    io,
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

#[derive(PartialEq, Eq)]
struct FileStamp(FileIdentity, u64, SystemTime);

fn stamp(path: &Path) -> io::Result<Option<FileStamp>> {
    match path.symlink_metadata() {
        Ok(meta) => Ok(Some(FileStamp(
            FileIdentity::read(path)?,
            meta.len(),
            meta.modified()?,
        ))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[derive(PartialEq, Eq)]
struct Original {
    root: FileIdentity,
    dot_git: Option<FileStamp>,
}

fn original(path: &Path) -> io::Result<Option<Original>> {
    let _handles = match FileIdentity::pin_local_directories(path) {
        Ok(handles) => handles,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    Ok(Some(Original {
        root: FileIdentity::read(path)?,
        dot_git: stamp(&path.join(".git"))?,
    }))
}

// Detect a late HEAD change after Git's second read as well as a branch
// update that leaves the symbolic HEAD file untouched.
#[derive(PartialEq, Eq)]
struct Head {
    symbolic: FileStamp,
    loose: Option<FileStamp>,
    packed: Option<FileStamp>,
}

fn head(repo: &Repository) -> io::Result<Head> {
    let symbolic = stamp(&repo.git_dir.join("HEAD"))?.ok_or(io::ErrorKind::NotFound)?;
    let loose = if let Some(name) = &repo.branch {
        let branch = Path::new(name);
        if branch
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        stamp(&repo.common_dir.join("refs/heads").join(branch))?
    } else {
        None
    };
    let packed = if repo.branch.is_some() && loose.is_none() {
        stamp(&repo.common_dir.join("packed-refs"))?
    } else {
        None
    };
    Ok(Head {
        symbolic,
        loose,
        packed,
    })
}

#[derive(PartialEq, Eq)]
pub(super) struct Target {
    pub old: PathBuf,
    pub requested: PathBuf,
    pub repo: Repository,
    from: Option<Original>,
    guard: CheckoutGuard,
    head: Head,
}

impl Target {
    pub fn source_present(&self) -> bool {
        self.from.is_some()
    }

    // A closed editor can retain the physical checkout under another
    // spelling. A shared Git common directory alone is never sufficient.
    pub fn draft_matches(&self, path: &Path, owner: Option<&Repository>, source: bool) -> bool {
        let path = normalize(path);
        let root = owner
            .and_then(|repo| repo.checkout_identities())
            .map(|ids| ids[0]);
        if source {
            path == normalize(&self.old)
                || self.from.as_ref().is_some_and(|old| Some(old.root) == root)
        } else {
            path == normalize(&self.requested)
                || path == normalize(&self.repo.root)
                || self
                    .repo
                    .checkout_identities()
                    .is_some_and(|ids| Some(ids[0]) == root)
        }
    }

    pub fn recheck(&self, hold: &RegistrationHold) -> io::Result<()> {
        hold.recheck()?;
        if original(&self.old)? != self.from || head(&self.repo)? != self.head {
            return Err(io::Error::other(
                "原目录或新位置的 HEAD 已变化，请重新核对。",
            ));
        }
        Ok(())
    }
}

pub(super) fn inspect(
    git: &Git,
    old: PathBuf,
    requested: PathBuf,
    confirm: bool,
    cancel: &CancelToken,
) -> Result<(Target, Option<RegistrationHold>), String> {
    if normalize(&old) == normalize(&requested) {
        return Err("新位置与原位置相同。".into());
    }
    let _pins = FileIdentity::pin_local_directories(&requested)
        .map_err(|_| "请选择可核对身份的本机仓库根目录，不支持链接或网络路径。")?;
    let from = original(&old).map_err(|_| "无法核对原目录状态，请检查路径或权限。")?;
    let before = FileIdentity::read(&requested).map_err(|_| "无法读取目标目录身份。")?;
    if from.as_ref().is_some_and(|source| source.root == before) {
        return Err("新旧路径指向同一目录。".into());
    }
    let repo = git.open(&requested, cancel).map_err(|e| e.to_string())?;
    if repo
        .checkout_identities()
        .is_none_or(|ids| ids[0] != before)
        || normalize(&old) == normalize(&repo.root)
        || FileIdentity::read(&requested).ok() != Some(before)
    {
        return Err("请选择仓库或工作树根目录，不能选择其子目录。".into());
    }
    let guard = CheckoutGuard::capture(&repo)?;
    let held = guard.hold_for_registration()?;
    let head = head(&repo).map_err(|_| "无法核实新位置的 HEAD。")?;
    let target = Target {
        old,
        requested,
        repo,
        from,
        guard,
        head,
    };
    Ok((target, confirm.then_some(held)))
}
