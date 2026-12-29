use crate::{CancelToken, Error, ErrorKind, FileIdentity, Git, Repository, Result, process};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

fn invalid(message: &str) -> Error {
    Error::new(ErrorKind::InvalidInput, message)
}

/// Isolated local object store. Every command explicitly addresses its
/// private Git directory. No checkout, inherited hooks or remote protocols.
pub(crate) struct Sandbox {
    prefix: &'static str,
    git: Git,
    pub(crate) path: PathBuf,
    parent: PathBuf,
    identity: FileIdentity,
}

impl Sandbox {
    pub(crate) fn new(repo: &Repository, seed: &str, cancel: &CancelToken) -> Result<Self> {
        Self::open(repo, seed, cancel, "sg-bisect-", true)
    }
    pub(crate) fn rewrite(repo: &Repository, seed: &str, cancel: &CancelToken) -> Result<Self> {
        Self::open(repo, seed, cancel, "sg-rewrite-", true)
    }
    pub(crate) fn archive(repo: &Repository, oid: &str, cancel: &CancelToken) -> Result<Self> {
        // No synthetic branch name in export-subst expansions.
        Self::open(repo, oid, cancel, "sg-archive-", false)
    }
    pub(crate) fn mail(repo: &Repository, oid: &str, cancel: &CancelToken) -> Result<Self> {
        Self::open(repo, oid, cancel, "sg-mail-", false)
    }
    pub(crate) fn commit_graph(repo: &Repository, oid: &str, cancel: &CancelToken) -> Result<Self> {
        Self::open(repo, oid, cancel, "sg-commit-graph-", false)
    }
    pub(crate) fn signature(repo: &Repository, cancel: &CancelToken) -> Result<Self> {
        Self::temporary(repo, cancel, "sg-verify-")
    }
    /// A patch replay must not resolve the expected blob through an alternate.
    pub(crate) fn file_pair(repo: &Repository, oid: &str, cancel: &CancelToken) -> Result<Self> {
        let lab = Self::temporary(repo, cancel, "sg-file-patch-")?;
        lab.init(oid, cancel)?;
        Ok(lab)
    }
    fn temporary(repo: &Repository, cancel: &CancelToken, prefix: &'static str) -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        cancel.check()?;
        let base = std::path::absolute(std::env::temp_dir())?;
        let parent = base.canonicalize()?;
        for root in [&repo.root, &repo.git_dir, &repo.common_dir] {
            if parent.starts_with(root.canonicalize()?) {
                return Err(invalid(
                    "临时目录位于当前工作树或 Git 管理目录内，请改用独立临时目录",
                ));
            }
        }
        if repo.worktrees(cancel)?.iter().any(|wt| {
            base.starts_with(&wt.path)
                || wt
                    .path
                    .canonicalize()
                    .is_ok_and(|path| parent.starts_with(path))
        }) {
            return Err(invalid("临时目录位于关联工作树内，请选择独立目录"));
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| invalid("无法创建独立临时目录"))?
            .as_nanos();
        let path = base.join(format!(
            "{prefix}{}-{now}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path)?;
        let lab = Self {
            prefix,
            git: repo.git().clone(),
            identity: FileIdentity::read(&path)?,
            path,
            parent,
        };
        fs::create_dir(lab.path.join("empty"))?;
        Ok(lab)
    }
    fn init(&self, oid: &str, cancel: &CancelToken) -> Result<()> {
        let algorithm = if oid.len() == 64 { "sha256" } else { "sha1" };
        let mut init = self.command()?;
        init.args(["init", "--bare", "--quiet", "--initial-branch=trial-seed"])
            .arg(format!("--object-format={algorithm}"))
            .arg("store.git");
        process::capture(&mut init, cancel, &[0])?;
        Ok(())
    }
    fn open(
        repo: &Repository,
        bad: &str,
        cancel: &CancelToken,
        prefix: &'static str,
        seed_head: bool,
    ) -> Result<Self> {
        let lab = Self::temporary(repo, cancel, prefix)?;
        lab.init(bad, cancel)?;
        let objects = repo.common_dir.join("objects");
        let location = objects
            .to_str()
            .filter(|s| !s.contains(['\n', '\r', '"']) && objects.is_absolute())
            .ok_or_else(|| invalid("无法引用本地对象库路径"))?;
        #[cfg(windows)]
        let location = location.replace('\\', "/");
        fs::write(
            lab.path.join("store.git/objects/info/alternates"),
            format!("{location}\n"),
        )?;
        let shallow = repo.common_dir.join("shallow");
        if shallow.try_exists()? {
            FileIdentity::single_file(&shallow)?;
            if fs::metadata(&shallow)?.len() > 1024 * 1024 {
                return Err(invalid("浅克隆边界超过 1 MiB，无法安全读取"));
            }
            let boundary = fs::read_to_string(&shallow)?;
            if !boundary
                .lines()
                .all(|id| id.len() == bad.len() && crate::is_oid(id))
            {
                return Err(invalid("无法核实浅克隆边界"));
            }
            fs::write(lab.path.join("store.git/shallow"), boundary)?;
        }
        // The disposable HEAD is only a seed for private Git bookkeeping.
        if seed_head {
            lab.run(&["update-ref", "refs/heads/trial-seed", bad], cancel)?;
        }
        Ok(lab)
    }

    fn command(&self) -> Result<Command> {
        if FileIdentity::read(&self.path)? != self.identity {
            return Err(invalid("临时对象目录已被替换"));
        }
        let mut cmd = process::command(self.git.executable());
        for (key, _) in std::env::vars_os() {
            if key
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("GIT_")
            {
                cmd.env_remove(key);
            }
        }
        let empty = self.path.join("empty");
        cmd.current_dir(&self.path)
            .env("HOME", &empty)
            .env("XDG_CONFIG_HOME", &empty)
            .env("GIT_CONFIG_GLOBAL", empty.join("empty-config"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_ALLOW_PROTOCOL", "")
            .env("GIT_TEMPLATE_DIR", &empty)
            .env("GIT_CEILING_DIRECTORIES", &self.path)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_EDITOR", ":")
            .env("GIT_SEQUENCE_EDITOR", ":")
            .arg("-c")
            .arg(format!("core.hooksPath={}", empty.display()))
            .args(["-c", "gc.auto=0"]);
        Ok(cmd)
    }

    pub(crate) fn local(&self) -> Result<Command> {
        let mut cmd = self.command()?;
        cmd.args(["--git-dir=store.git", "--bare"]);
        Ok(cmd)
    }

    /// A checkout is only permitted in the fixed sibling of this trial's
    /// object store, after its entire tree has passed the mail safety checks.
    pub(crate) fn mail_checkout(&self) -> Result<Command> {
        let work = self.path.join("checkout");
        FileIdentity::read(&work)?;
        let mut command = self.command()?;
        command
            .current_dir(&work)
            .arg("--git-dir=../store.git")
            .arg("--work-tree=.")
            .args([
                "-c",
                "core.bare=false",
                "-c",
                "core.autocrlf=false",
                "-c",
                "core.symlinks=false",
                "-c",
                "core.protectNTFS=true",
                "-c",
                "submodule.recurse=false",
                "-c",
                "rerere.enabled=false",
                "-c",
                "commit.gpgSign=false",
                "-c",
                "commit.verbose=false",
                "-c",
                "maintenance.auto=false",
            ]);
        Ok(command)
    }

    pub(crate) fn run(&self, args: &[&str], cancel: &CancelToken) -> Result<Vec<u8>> {
        process::capture(self.local()?.args(args), cancel, &[0])
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        // Delete only the unique directory we created, never an alternate,
        // a linked source checkout, or a substituted directory.
        if let Ok(full) = self.path.canonicalize()
            && full.parent() == Some(self.parent.as_path())
            && full
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with(self.prefix))
            && FileIdentity::read(&self.path).is_ok_and(|id| id == self.identity)
        {
            let _ = fs::remove_dir_all(full);
        }
    }
}
