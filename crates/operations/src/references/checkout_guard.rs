//! A checked-out branch must never move behind a worktree. Inspect each
//! directory on preview. Hold short-lived HEAD locks during the final recheck
//! and transaction so existing checkouts cannot switch branches under us.
use super::*;
use std::fs::{self, File, OpenOptions};
use std::path::Path;
#[cfg(not(windows))]
use std::path::PathBuf;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Checkout {
    repo: Repository,
    identity: [FileIdentity; 3],
}

pub(super) struct HeadLock {
    _file: File,
    #[cfg(not(windows))]
    name: PathBuf,
    #[cfg(not(windows))]
    identity: FileIdentity,
}

#[cfg(not(windows))]
impl Drop for HeadLock {
    fn drop(&mut self) {
        if FileIdentity::single_file(&self.name).is_ok_and(|id| id == self.identity) {
            let _ = fs::remove_file(&self.name);
        }
    }
}

impl Checkout {
    pub(super) fn lock(&self) -> Result<HeadLock> {
        HeadLock::acquire(&self.repo.git_dir, self.identity[1])
    }
}

impl HeadLock {
    pub(super) fn acquire(admin: &Path, expected: FileIdentity) -> Result<Self> {
        if FileIdentity::directory_if_present(admin)? != Some(expected) {
            return Err(invalid("工作树管理目录已被替换"));
        }
        let name = admin.join("HEAD.lock");
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const DELETE_ON_CLOSE: u32 = 0x04000000;
            const OPEN_REPARSE_POINT: u32 = 0x00200000;
            options
                .share_mode(0)
                .custom_flags(DELETE_ON_CLOSE | OPEN_REPARSE_POINT);
        }
        let file = options
            .open(&name)
            .map_err(|_| invalid("无法保留工作树 HEAD，可能有其他 Git 操作，未更改引用"))?;
        Ok(HeadLock {
            #[cfg(not(windows))]
            identity: FileIdentity::opened_file(&file)?,
            #[cfg(not(windows))]
            name,
            _file: file,
        })
    }
}

pub(super) fn inspect(
    ops: &Operations<'_>,
    moving: Option<&str>,
    locked: bool,
) -> Result<Vec<Checkout>> {
    let mut trees = ops.repo.worktrees(ops.cancel)?;
    if ops.repo.bare || trees.is_empty() {
        return Err(invalid("需要可核实的本地工作树"));
    }
    trees.sort_by(|a, b| a.path.cmp(&b.path));
    let mut states = Vec::new();
    for tree in trees {
        if tree.bare || tree.prunable.is_some() || !tree.path.is_dir() {
            return Err(invalid("存在不可访问或待清理的工作树，请先检查工作树列表"));
        }
        let repo = ops.repo.git().open(&tree.path, ops.cancel)?;
        let local = Operations::new(&repo, ops.cancel);
        let identity = local.checkout_ids()?;
        // A damaged linked-worktree pointer must not redirect HEAD.lock to
        // an unrelated administration directory with a copied commondir.
        if identity[1] != identity[2] {
            let container = repo
                .git_dir
                .parent()
                .ok_or_else(|| invalid("无法确认关联工作树管理目录"))?;
            if FileIdentity::read(container)?
                != FileIdentity::read(&ops.repo.common_dir.join("worktrees"))?
            {
                return Err(invalid("关联工作树管理目录不在当前仓库中"));
            }
        }
        FileIdentity::single_file(&repo.git_dir.join("HEAD"))?;
        if identity[2] != FileIdentity::read(&ops.repo.common_dir)?
            || FileIdentity::read(&tree.path)? != identity[0]
            || tree.head != repo.head
            || tree.branch != repo.branch
        {
            return Err(invalid("工作树记录与实际检出不一致，请先刷新或修复"));
        }
        if moving
            .zip(repo.branch.as_deref())
            .is_some_and(|(name, used)| same_name(name, used))
        {
            return Err(invalid(format!(
                "不能移动在工作树中检出的分支：{}",
                tree.path.display()
            )));
        }
        local.check_idle()?;
        for marker in ["BISECT_START", "REBASE_HEAD"] {
            if repo.git_dir.join(marker).try_exists()? {
                return Err(invalid("请先完成其他工作树上的二分或变基"));
            }
        }
        if !locked && repo.git_dir.join("HEAD.lock").try_exists()? {
            return Err(invalid("其他 Git 操作正在使用工作树 HEAD"));
        }
        // Never use status here: a configured clean filter may run when
        // reading changed worktree files. Unmerged entries are in the index.
        if !run_operation(
            repo.command("ls-files").args(["-u", "-z", "--"]),
            None,
            ops.cancel,
        )?
        .is_empty()
        {
            return Err(invalid("工作树存在未解决的索引冲突，请先处理冲突"));
        }
        states.push(Checkout { repo, identity });
    }
    if !states.iter().any(|s| s.repo == *ops.repo) {
        return Err(invalid("当前工作树记录已变化"));
    }
    Ok(states)
}

pub(super) fn reject_hooks(ops: &Operations<'_>) -> Result<()> {
    inspect_hooks(ops, false)
}

/// A duplicate graph branch can be reviewed on a share. Never follow an
/// arbitrary network hooks path supplied by configuration (including links).
pub(super) fn check_retained_head_hooks(ops: &Operations<'_>) -> Result<()> {
    inspect_hooks(ops, true)
}

fn inspect_hooks(ops: &Operations<'_>, allow_own_share: bool) -> Result<()> {
    // The checkout guards below use HEAD.lock on the files backend.
    let storage = run_operation(
        ops.repo
            .command("config")
            .args(["--default=files", "--get", "extensions.refStorage"]),
        None,
        ops.cancel,
    )?;
    if storage.trim_ascii_end() != b"files" {
        return Err(invalid("无法核实该引用存储格式的工作树锁，未更改引用"));
    }
    let mut config = ops.repo.command("config");
    match run_operation(
        config.args(["--name-only", "--get-regexp", r"^hook\."]),
        None,
        ops.cancel,
    ) {
        Err(err) if err.kind == ErrorKind::Git && err.code == Some(1) => {}
        Err(err) => return Err(err),
        Ok(_) => {
            return Err(invalid(
                "存在配置式钩子，无法保证批量引用事务的策略，请使用原生 Git",
            ));
        }
    }
    let path = run_operation(
        ops.repo
            .command("rev-parse")
            .args(["--path-format=absolute", "--git-path", "hooks"]),
        None,
        ops.cancel,
    )?;
    let name = std::str::from_utf8(&path).map_err(|_| invalid("不能核实引用钩子路径"))?;
    let name = name.strip_suffix('\n').unwrap_or(name);
    if name.contains(['\n', '\r']) {
        return Err(invalid("不能核实本地引用钩子目录"));
    }
    let dir = std::path::Path::new(name);
    if !dir.is_absolute() {
        return Err(invalid("不能核实引用钩子目录"));
    }
    if name.starts_with("//") || name.starts_with("\\\\") {
        let expected = ops.repo.common_dir.join("hooks");
        if !allow_own_share || dir != expected {
            return Err(invalid("无法核实网络共享上的自定义引用钩子目录"));
        }
        FileIdentity::read(&ops.repo.common_dir)?;
        FileIdentity::directory_if_present(&expected)?;
    }
    for suffix in ["", ".exe", ".com", ".bat", ".cmd"] {
        match fs::symlink_metadata(dir.join(format!("reference-transaction{suffix}"))) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
            Ok(_) => {
                return Err(invalid(
                    "检测到 reference-transaction 钩子。已拒绝批量更新，请使用原生 Git 确保仓库策略生效。",
                ));
            }
        }
    }
    Ok(())
}
