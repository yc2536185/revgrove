use super::{
    CancelToken, CommitGraphPlan, File, FileIdentity, Repository, Result, changed, fs, info,
    invalid, snapshot,
};
use std::{
    fs::OpenOptions,
    io::{Read, Write},
    path::{Path, PathBuf},
};

/// Claim Git's conventional lock without touching any existing file. Its
/// parent stays pinned in create_commit_graph until after verification.
struct GraphLock {
    file: File,
    path: PathBuf,
    id: FileIdentity,
    parent: FileIdentity,
}

impl GraphLock {
    fn claim(folder: &Path) -> Result<Self> {
        let parent = FileIdentity::read(folder)?;
        let path = folder.join("commit-graph.lock");
        let mut options = OpenOptions::new();
        options.create_new(true).read(true).write(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options
                .share_mode(1 | 4)
                .custom_flags(crate::identity::local::CHECK_FLAGS);
        }
        let file = options
            .open(&path)
            .map_err(|_| invalid("无法独占提交图缓存锁，未覆盖现有文件"))?;
        let id = FileIdentity::opened_file(&file)?;
        Ok(Self {
            file,
            path,
            id,
            parent,
        })
    }

    fn owns_path(&self) -> bool {
        self.path
            .parent()
            .and_then(|dir| FileIdentity::read(dir).ok())
            == Some(self.parent)
            && FileIdentity::read(&self.path).ok() == Some(self.id)
    }
}

impl Drop for GraphLock {
    fn drop(&mut self) {
        if self.owns_path() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub(super) fn install(
    repo: &Repository,
    source: &mut File,
    plan: &CommitGraphPlan,
    cancel: &CancelToken,
) -> Result<()> {
    let folder = info(repo);
    let target = folder.join("commit-graph");
    if snapshot(repo, None, cancel)? != plan.before {
        return Err(changed());
    }
    let mut lock = GraphLock::claim(&folder)?;
    let mut buf = vec![0u8; 128 * 1024];
    loop {
        cancel.check()?;
        let count = source.read(&mut buf)?;
        if count == 0 {
            break;
        }
        lock.file.write_all(&buf[..count])?;
    }
    lock.file.sync_all()?;
    if snapshot(repo, Some(lock.id), cancel)? != plan.before
        || !lock.owns_path()
        || FileIdentity::single_file(&lock.path)? != lock.id
        || FileIdentity::opened_file(&lock.file)? != lock.id
        || lock.file.metadata()?.len() != source.metadata()?.len()
    {
        return Err(changed());
    }
    cancel.check()?;
    #[cfg(windows)]
    crate::identity::local::move_new(&lock.path, &target).map_err(|_| changed())?;
    #[cfg(not(windows))]
    fs::hard_link(&lock.path, &target).map_err(|_| changed())?;
    Ok(())
}
