//! Download into a new, explicitly reviewed checkout before asking native
//! Git to register it offline. Never adopt an existing user's directory.
use super::{
    Address, Source, guard, invalid, offline, process, sanitized, settings, update, valid_path,
};
use crate::{CancelToken, Error, FileIdentity, Repository, Result, SyncProgress, SyncStage};
use std::{
    fmt, fs, io,
    path::{Path, PathBuf},
};

type Anchors = Vec<(PathBuf, FileIdentity)>;

#[derive(Clone, PartialEq, Eq)]
pub struct SubmoduleAdd {
    owner: Repository,
    state: guard::Snapshot,
    path: String,
    url: String,
    branch: Option<String>,
    source: Anchors,
    local_tip: Option<String>,
    policy: guard::Protocol,
    parents: Anchors,
    index: Vec<u8>,
    summary: String,
}
impl fmt::Debug for SubmoduleAdd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SubmoduleAdd")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}
impl SubmoduleAdd {
    pub fn path(&self) -> &str {
        &self.path
    }
    pub fn summary(&self) -> &str {
        &self.summary
    }
}

fn destination(url: &str, input: &str) -> Result<String> {
    let value = if input.is_empty() {
        let root = url.trim_end_matches(['/', '\\']);
        let name = root
            .strip_suffix("/.git")
            .or_else(|| root.strip_suffix("\\.git"))
            .unwrap_or(root)
            .rsplit(['/', '\\', ':'])
            .next()
            .unwrap_or_default();
        name.strip_suffix(".git").unwrap_or(name).to_owned()
    } else {
        input.replace('\\', "/")
    };
    if value.starts_with('-')
        || value.contains(':')
        || !valid_path(Path::new(&value))
        || value.split('/').any(|part| {
            let stem = part
                .split('.')
                .next()
                .unwrap_or_default()
                .trim_end()
                .to_ascii_uppercase();
            matches!(part, "" | "." | "..")
                || part.eq_ignore_ascii_case(".gitmodules")
                || part.ends_with(['.', ' '])
                || part.contains(['<', '>', '"', '|', '?', '*'])
                || matches!(
                    stem.as_str(),
                    "CON" | "PRN" | "NUL" | "AUX" | "CONIN$" | "CONOUT$"
                )
                || (stem.len() == 4
                    && (stem.starts_with("COM") || stem.starts_with("LPT"))
                    && stem.as_bytes()[3].is_ascii_digit())
        })
    {
        return Err(invalid(
            "请选择仓库内的全新相对目录，不能包含跳转、管理路径或设备名",
        ));
    }
    Ok(value)
}

fn missing(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        _ => Err(invalid("目标路径或子模块管理目录已存在，不能覆盖或复用")),
    }
}

fn check_add_state(repo: &Repository, cancel: &CancelToken) -> Result<()> {
    update::idle(repo)?;
    if repo.root.join(".gitmodules.lock").try_exists()? {
        return Err(invalid(".gitmodules 已被锁定，请先核对编辑状态"));
    }
    let mut config = offline(repo);
    let flags = process::capture(
        config.args([
            "config",
            "--type=bool",
            "--null",
            "--get-regexp",
            r"^(core\.sparsecheckout|index\.sparse|core\.splitindex)$",
        ]),
        cancel,
        &[0, 1],
    )
    .map_err(sanitized)?;
    let mut shared = offline(repo);
    if flags
        .split(|b| *b == 0)
        .any(|line| line.ends_with(b"\ntrue"))
        || !process::capture(
            shared.args(["rev-parse", "--shared-index-path"]),
            cancel,
            &[0],
        )
        .map_err(sanitized)?
        .trim_ascii()
        .is_empty()
    {
        return Err(invalid("无法在稀疏检出或分裂索引下安全登记子模块"));
    }
    Ok(())
}

fn check_names(repo: &Repository, rel: &Path, manifest: bool, cancel: &CancelToken) -> Result<()> {
    let mut cmd = offline(repo);
    cmd.arg("config");
    if manifest {
        cmd.args(["--file", ".gitmodules", "--no-includes"]);
    }
    let keys = process::capture(
        cmd.args(["--name-only", "--null", "--get-regexp", r"^submodule\..+\."]),
        cancel,
        &[0, 1],
    )
    .map_err(sanitized)?;
    for key in keys.split(|b| *b == 0).filter(|s| !s.is_empty()) {
        let name = std::str::from_utf8(key)
            .ok()
            .and_then(|s| s.strip_prefix("submodule."))
            .and_then(|s| s.rsplit_once('.'))
            .map(|(name, _)| name)
            .ok_or_else(|| invalid("无法确认已有子模块配置名称"))?;
        if collides(Path::new(name), rel) {
            return Err(invalid("目标子模块名称已有本地或清单配置"));
        }
    }
    Ok(())
}

fn require_visible(repo: &Repository, path: &str, cancel: &CancelToken) -> Result<()> {
    let mut ignored = offline(repo);
    ignored.env_remove("GIT_LITERAL_PATHSPECS").args([
        "--no-literal-pathspecs",
        "check-ignore",
        "--no-index",
        "--",
        path,
    ]);
    if !process::capture(&mut ignored, cancel, &[0, 1])
        .map_err(sanitized)?
        .is_empty()
    {
        return Err(invalid(
            "子模块目标或 .gitmodules 被忽略规则排除，不会强制添加",
        ));
    }
    Ok(())
}
fn parent_ids(base: &Path, relative: &Path, create: bool) -> Result<Anchors> {
    if !valid_path(relative) {
        return Err(invalid("子模块目标路径无效"));
    }
    let mut ids = vec![];
    let mut path = base.to_owned();
    let parent = relative
        .parent()
        .ok_or_else(|| invalid("缺少子模块父目录"))?;
    for part in parent.components() {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if !create {
                    break;
                }
                fs::create_dir(&path)?;
            }
            _ => return Err(invalid("子模块上级路径不是普通目录")),
        }
        let identity =
            FileIdentity::read(&path).map_err(|_| invalid("子模块上级目录为链接或目录联接"))?;
        if path.join(".git").try_exists()?
            || (path.join("HEAD").try_exists()? && path.join("objects").is_dir())
        {
            return Err(invalid("目标位于另一个仓库或已有子模块内"));
        }
        ids.push((path.clone(), identity));
    }
    Ok(ids)
}

fn normalized(path: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(path.to_string_lossy().to_lowercase())
    } else {
        path.to_owned()
    }
}
fn collides(a: &Path, b: &Path) -> bool {
    let (a, b) = (normalized(a), normalized(b));
    a.starts_with(&b) || b.starts_with(&a)
}

fn other_records(
    repo: &Repository,
    path: &Path,
    after: bool,
    cancel: &CancelToken,
) -> Result<Vec<u8>> {
    let mut ls = offline(repo);
    ls.args(["ls-files", "--sparse", "--stage", "-v", "-z"]);
    let data = process::capture(&mut ls, cancel, &[0]).map_err(sanitized)?;
    let mut unrelated = Vec::with_capacity(data.len());
    for record in data.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        if !record.starts_with(b"H ") {
            return Err(invalid("索引含冲突、稀疏条目或隐藏标记，无法添加子模块"));
        }
        let split = record
            .iter()
            .position(|b| *b == b'\t')
            .ok_or_else(|| invalid("无法解析父仓库索引"))?;
        let name = crate::git_path(&record[split + 1..])?;
        if name == Path::new(".gitmodules") {
            if !after && !repo.root.join(".gitmodules").try_exists()? {
                return Err(invalid(".gitmodules 已从工作区移除，请先核对"));
            }
            continue;
        }
        if collides(&name, path) {
            if after && name == path && record.starts_with(b"H 160000 ") {
                continue;
            }
            return Err(invalid("此路径已在父仓库索引内，无法登记为新子模块"));
        }
        unrelated.extend_from_slice(record);
        unrelated.push(0);
    }
    Ok(unrelated)
}

fn local_tip(
    repo: &Repository,
    address: &Address,
    branch: Option<&str>,
    cancel: &CancelToken,
) -> Result<Option<String>> {
    if address.transport != "file" {
        return Ok(None);
    }
    let path = Path::new(&address.value);
    if collides(path, &repo.root) {
        return Err(invalid("本地来源不能与父仓库目录重叠"));
    }
    let marker = path.join(".git");
    match fs::symlink_metadata(&marker) {
        Ok(m) if m.is_dir() => {
            FileIdentity::read(&marker)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            FileIdentity::single_file(&path.join("HEAD"))
                .map_err(|_| invalid("本地来源未指向可核对的仓库根目录"))?;
            FileIdentity::read(&path.join("objects"))?;
        }
        _ => {
            return Err(invalid(
                "本地来源须为普通仓库或裸仓库，不能通过工作树指针跳转",
            ));
        }
    }
    let source = repo.git().open(path, cancel).map_err(sanitized)?;
    if source.root != path || source.common_dir != source.git_dir {
        return Err(invalid("本地来源不是预期的仓库根目录"));
    }
    let target = if let Some(name) = branch {
        source
            .refs(cancel)?
            .into_iter()
            .find(|r| r.kind == crate::RefKind::Local && r.name == name)
            .map(|r| r.id)
    } else {
        source.head
    };
    target
        .map(Some)
        .ok_or_else(|| invalid("本地来源缺少指定分支或默认提交"))
}

impl Repository {
    pub fn preview_submodule_add(
        &self,
        url: &str,
        relative: &str,
        branch: Option<&str>,
        cancel: &CancelToken,
    ) -> Result<SubmoduleAdd> {
        self.require_checkout()?;
        check_add_state(self, cancel)?;
        let state = guard::Snapshot::read(self)?;
        let address = guard::address(self, url, cancel)?;
        let policy = guard::Protocol::check(self, address.transport, cancel)?;
        if let Some(branch) = branch {
            guard::branch(self, branch, false, cancel)?;
        }
        let path = destination(url, relative)?;
        let rel = Path::new(&path);
        let admin = Path::new("modules").join(rel);
        let mut parents = parent_ids(&self.root, rel, false)?;
        parents.extend(parent_ids(&self.git_dir, &admin, false)?);
        missing(&self.root.join(rel))?;
        missing(&self.git_dir.join(&admin))?;
        if self.git_dir != self.common_dir {
            parents.extend(parent_ids(&self.common_dir, &admin, false)?);
            missing(&self.common_dir.join(&admin))?;
        }
        if state.has_manifest() {
            update::clean_manifest(self, cancel)?;
            check_names(self, rel, true, cancel)?;
        } else {
            require_visible(self, ".gitmodules", cancel)?;
        }
        check_names(self, rel, false, cancel)?;
        if let Some(head) = &self.head {
            let mut tree = offline(self);
            tree.args(["ls-tree", "-z", head, "--", &path]);
            if !state.has_manifest() {
                tree.arg(".gitmodules");
            }
            if !process::capture(&mut tree, cancel, &[0])
                .map_err(sanitized)?
                .is_empty()
            {
                return Err(invalid(
                    "目标或 .gitmodules 在当前提交中已有记录，请先核对删除状态",
                ));
            }
        }
        let index = other_records(self, rel, false, cancel)?;
        for source in [Source::Manifest, Source::Effective] {
            for (name, settings) in settings(self, source, cancel)? {
                if collides(Path::new(&name), rel)
                    || settings
                        .path
                        .as_deref()
                        .is_some_and(|value| collides(Path::new(value), rel))
                {
                    return Err(invalid("同名子模块、重叠路径或已有本地设置，不能覆盖"));
                }
            }
        }
        require_visible(self, &path, cancel)?;
        let source = guard::local_source(&address)?;
        let local_tip = local_tip(self, &address, branch, cancel)?;
        let display = if address.transport == "file" {
            url.to_owned()
        } else {
            crate::remotes::display(url)
        };
        let summary = format!(
            "添加子模块 {path}\n来源 {display}\n分支 {} · {}\n确认后克隆这一项，核对后登记本地配置并暂存 .gitmodules 和该 gitlink。不会递归下载、提交或推送。失败时可能留下目录或部分登记，请刷新核对。",
            branch.unwrap_or("默认"),
            local_tip.as_deref().unwrap_or("远程版本将在克隆后读取")
        );
        Ok(SubmoduleAdd {
            owner: self.clone(),
            state,
            path,
            url: url.to_owned(),
            branch: branch.map(str::to_owned),
            policy,
            source,
            local_tip,
            parents,
            index,
            summary,
        })
    }

    pub fn apply_submodule_add(
        &self,
        plan: &SubmoduleAdd,
        cancel: &CancelToken,
        mut progress: impl FnMut(SyncProgress),
    ) -> Result<String> {
        progress(SyncProgress::new(SyncStage::Checking));
        if *self != plan.owner
            || self.git().open(&self.root, cancel).map_err(sanitized)? != *self
            || self.preview_submodule_add(&plan.url, &plan.path, plan.branch.as_deref(), cancel)?
                != *plan
        {
            return Err(invalid("子模块目标、来源、父仓库或索引已变化，请重新预览"));
        }
        let rel = Path::new(&plan.path);
        let admin = Path::new("modules").join(rel);
        let root = self.root.join(rel);
        let store = self.git_dir.join(&admin);
        let mut clone = plan.policy.command(self, cancel)?;
        cancel.check()?;
        for (path, id) in plan.parents.iter().chain(&plan.source) {
            if FileIdentity::read(path)? != *id {
                return Err(invalid("来源或目标上级目录已变化，未开始克隆"));
            }
        }
        let work = parent_ids(&self.root, rel, true)?;
        let management = parent_ids(&self.git_dir, &admin, true)?;
        missing(&store)?;
        fs::create_dir(&root).map_err(|_| invalid("无法独占新子模块目录，未克隆"))?;
        let claim = FileIdentity::read(&root)?;
        clone
            .env("GIT_LFS_SKIP_SMUDGE", "1")
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "submodule.recurse=false",
                "clone",
                "--no-local",
                "--no-recurse-submodules",
                "--progress",
                "--separate-git-dir",
            ])
            .arg(&store);
        if let Some(branch) = &plan.branch {
            clone.args(["--branch", branch]);
        }
        clone.arg("--").arg(&plan.url).arg(&root);
        process::clone_progress::sync(&mut clone, cancel, false, &mut progress).map_err(
            |mut e| {
                e.message = "子模块克隆未完成，尚未登记。请检查新目录及管理目录。".into();
                e
            },
        )?;
        let mut post = || -> Result<String> {
            if FileIdentity::read(&root)? != claim
                || work != parent_ids(&self.root, rel, false)?
                || management != parent_ids(&self.git_dir, &admin, false)?
            {
                return Err(invalid("克隆期间路径或上级目录已变化"));
            }
            let admin_id = FileIdentity::read(&store)?;
            let marker = root.join(".git");
            let pointer_id = FileIdentity::single_file(&marker)?;
            let pointer = fs::read_to_string(&marker)?;
            if !pointer
                .trim_end_matches(['\n', '\r'])
                .strip_prefix("gitdir: ")
                .is_some_and(|p| Path::new(p) == store)
                || store.join("commondir").try_exists()?
            {
                return Err(invalid("新子仓的 Git 管理目录不属于当前工作树"));
            }
            let child = self.git().open(&root, cancel).map_err(sanitized)?;
            let oid = child
                .head
                .as_deref()
                .ok_or_else(|| invalid("克隆来源没有可登记的提交"))?;
            if child.root != root
                || child.git_dir != store
                || child.common_dir != store
                || child.bare
                || plan
                    .branch
                    .as_ref()
                    .is_some_and(|b| child.branch.as_ref() != Some(b))
                || plan.local_tip.as_ref().is_some_and(|t| t != oid)
            {
                return Err(invalid("克隆结果与预览的分支、提交或目录不同"));
            }
            let address = guard::address(self, &plan.url, cancel)?;
            update::validate_origin(&child, &address, false, cancel)?;
            update::require_clean_checkout(&child, oid, cancel)?;
            let child_state = guard::Snapshot::read(&child)?;
            progress(SyncProgress::new(SyncStage::Updating));
            check_add_state(self, cancel)?;
            if parent_ids(&self.root, rel, false)? != work
                || parent_ids(&self.git_dir, &admin, false)? != management
                || FileIdentity::read(&root)? != claim
                || FileIdentity::read(&store)? != admin_id
                || FileIdentity::single_file(&marker)? != pointer_id
                || fs::read_to_string(&marker)? != pointer
                || self.git().open(&root, cancel).map_err(sanitized)? != child
                || guard::Snapshot::read(&child)? != child_state
            {
                return Err(invalid("登记前子仓、上级目录或管理路径已变化"));
            }
            if self.git().open(&self.root, cancel).map_err(sanitized)? != *self
                || guard::Snapshot::read(self)? != plan.state
                || other_records(self, rel, false, cancel)? != plan.index
            {
                return Err(invalid("克隆期间父仓库、索引或 .gitmodules 已变化"));
            }
            check_names(self, rel, false, cancel)?;
            update::require_clean_checkout(&child, oid, cancel)?;
            update::validate_origin(&child, &address, false, cancel)?;
            // Native add accepts a pre-cloned child. Block all protocols so a
            // missing checkout can never silently turn this into a second clone.
            let mut cmd = offline(self);
            super::inspect::disable_filters(self, &mut cmd, cancel)?;
            cmd.env("GIT_LITERAL_PATHSPECS", "1").args([
                "-c",
                "core.hooksPath=/dev/null",
                "submodule",
                "add",
                "--name",
                &plan.path,
            ]);
            if let Some(branch) = &plan.branch {
                cmd.args(["-b", branch]);
            }
            cmd.args(["--", &plan.url, &plan.path]);
            cancel.check()?;
            let finish = CancelToken::new();
            process::capture(&mut cmd, &finish, &[0]).map_err(sanitized)?;
            let after = self
                .submodules(&finish)?
                .into_iter()
                .find(|item| item.path == rel)
                .ok_or_else(|| invalid("无法读取已登记的新子模块"))?;
            if after.index.as_deref() != Some(oid)
                || after.checkout != after.index
                || !after.configured
                || after.source_differs
                || after.branch != plan.branch
                || after.name != plan.path
                || other_records(self, rel, true, &finish)? != plan.index
                || guard::Protocol::check(self, address.transport, &finish)? != plan.policy
            {
                return Err(invalid("子模块登记或暂存结果与预览不同"));
            }
            Ok("已登记子模块并暂存 .gitmodules 和 gitlink，尚未提交".into())
        };
        let result = post().map_err(|mut err: Error| {
            err.message = format!(
                "子仓已克隆，登记可能未完成。已保留目录和文件，请刷新核对。{}",
                err.message
            );
            err
        })?;
        progress(SyncProgress::new(SyncStage::Complete));
        Ok(result)
    }
}
