//! Single-target updates only. A local update must never fall through to a
//! clone. Initializing configuration and synchronizing URLs are local edits.
use super::{
    Address, Source, Submodule, SubmoduleState, guard, inspect, invalid, offline, process,
    sanitized, settings,
};
use crate::{
    CancelToken, FileIdentity, Repository, Result, SyncProgress, SyncStage, TransferEndpoint,
};
use std::{
    fmt,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmoduleAction {
    Initialize,
    UpdateLocal,
    UpdateTrackingLocal,
    Checkout,
    SyncUrl,
}

#[derive(Clone, PartialEq, Eq)]
pub struct SubmodulePlan {
    actor: Repository,
    entry: Submodule,
    action: SubmoduleAction,
    protocol: Option<guard::Protocol>,
    parent: guard::Snapshot,
    child: Option<guard::Snapshot>,
    tracking: Option<(String, String)>,
    ids: Vec<(PathBuf, FileIdentity)>,
    origin: Option<TransferEndpoint>,
    summary: String,
}

impl fmt::Debug for SubmodulePlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SubmodulePlan")
            .field("action", &self.action)
            .field("path", &self.entry.path)
            .finish_non_exhaustive()
    }
}

impl SubmodulePlan {
    pub fn action(&self) -> SubmoduleAction {
        self.action
    }
    pub fn path(&self) -> &Path {
        &self.entry.path
    }
    pub fn summary(&self) -> &str {
        &self.summary
    }
}

pub(super) fn idle(repo: &Repository) -> Result<()> {
    if repo.common_dir.join("config.lock").try_exists()? {
        return Err(invalid("仓库共享配置正在写入，请稍后重新预览"));
    }
    for file in [
        "index.lock",
        "config.lock",
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-apply",
        "rebase-merge",
        "sequencer",
        "BISECT_LOG",
    ] {
        if repo.git_dir.join(file).try_exists()? {
            return Err(invalid("请先完成子模块或父仓库中正在进行的操作"));
        }
    }
    Ok(())
}

pub(super) fn clean_manifest(repo: &Repository, cancel: &CancelToken) -> Result<()> {
    let mut files = offline(repo);
    files.args(["ls-files", "-v", "--stage", "-z", "--", ".gitmodules"]);
    let record = process::capture(&mut files, cancel, &[0]).map_err(sanitized)?;
    if !record.starts_with(b"H 100644 ") || !record.ends_with(b" 0\t.gitmodules\0") {
        return Err(invalid(".gitmodules 必须是受跟踪的普通文件"));
    }
    let oid = std::str::from_utf8(&record[9..])
        .ok()
        .and_then(|row| row.split_once(' '))
        .map(|(id, _)| id)
        .filter(|id| crate::is_oid(id))
        .ok_or_else(|| invalid(".gitmodules 索引对象不完整"))?;
    let raw = std::fs::read(repo.root.join(".gitmodules"))?;
    let mut cat = offline(repo);
    let stored =
        process::capture(cat.args(["cat-file", "blob", oid]), cancel, &[0]).map_err(sanitized)?;
    if raw != stored {
        let mut checkout = offline(repo);
        inspect::disable_filters(repo, &mut checkout, cancel)?;
        let converted = process::capture(
            checkout.args(["cat-file", "--filters", "--path=.gitmodules", oid]),
            cancel,
            &[0],
        )
        .map_err(sanitized)?;
        if raw != converted {
            return Err(invalid(
                ".gitmodules 文件内容与暂存记录不一致，请先保存修改",
            ));
        }
    }
    let mut status = offline(repo);
    inspect::disable_filters(repo, &mut status, cancel)?;
    status.args([
        "status",
        "--porcelain=v2",
        "-z",
        "--ignore-submodules=all",
        "--",
        ".gitmodules",
    ]);
    if !process::capture(&mut status, cancel, &[0])
        .map_err(sanitized)?
        .is_empty()
    {
        return Err(invalid("请先核对并提交 .gitmodules 中的修改"));
    }
    Ok(())
}

pub(super) fn require_clean_checkout(
    child: &Repository,
    next: &str,
    cancel: &CancelToken,
) -> Result<()> {
    let mut status = offline(child);
    inspect::disable_filters(child, &mut status, cancel)?;
    status.args([
        "status",
        "--porcelain=v2",
        "-z",
        "--ignored=matching",
        "--untracked-files=normal",
        "--ignore-submodules=all",
    ]);
    if !process::capture(&mut status, cancel, &[0])
        .map_err(sanitized)?
        .is_empty()
    {
        return Err(invalid(
            "子模块仍有修改、忽略或未跟踪内容，请先保留这些文件",
        ));
    }
    let mut cmd = offline(child);
    cmd.args(["ls-files", "-v", "-z"]);
    if process::capture(&mut cmd, cancel, &[0])
        .map_err(sanitized)?
        .split(|b| *b == 0)
        .any(|row| !row.is_empty() && !row.starts_with(b"H "))
    {
        return Err(invalid("子模块存在可能隐藏改动的索引标记"));
    }
    let current = child
        .head
        .as_ref()
        .ok_or_else(|| invalid("子模块缺少当前提交"))?;
    if child.branch.is_none() && current != next {
        let mut refs = offline(child);
        refs.args(["for-each-ref", "--count=1", "--format=%(refname)"])
            .arg(format!("--contains={current}"))
            .args(["refs/heads", "refs/remotes", "refs/tags"]);
        if process::capture(&mut refs, cancel, &[0])
            .map_err(sanitized)?
            .is_empty()
        {
            return Err(invalid("请先用分支或标签保留子模块的分离提交"));
        }
    }
    Ok(())
}

pub(super) fn validate_origin(
    child: &Repository,
    expected: &Address,
    sync: bool,
    cancel: &CancelToken,
) -> Result<TransferEndpoint> {
    let remotes = child.remotes(cancel)?;
    if remotes.len() != 1 || remotes[0].name != "origin" {
        return Err(invalid("请先核对子模块的实际来源，仅支持单一 origin"));
    }
    let endpoint = child.transfer_endpoint("origin", false, cancel)?;
    if let Some(branch) = &child.branch {
        let mut cmd = offline(child);
        cmd.args(["config", "--default=origin", "--get"])
            .arg(format!("branch.{branch}.remote"));
        if process::capture(&mut cmd, cancel, &[0]).map_err(sanitized)? != b"origin\n" {
            return Err(invalid("子模块分支未使用标准 origin 来源"));
        }
    }
    let mut get = offline(child);
    get.args(["remote", "get-url", "--all", "origin"]);
    let data = process::capture(&mut get, cancel, &[0]).map_err(sanitized)?;
    let actual = std::str::from_utf8(&data)
        .map_err(|_| invalid("无法读取子模块地址"))?
        .trim_end_matches(['\r', '\n']);
    if !sync
        && actual != expected.value
        && !(expected.transport == "file" && Path::new(actual) == Path::new(&expected.value))
    {
        return Err(invalid(
            "子模块 origin 与声明来源不一致，请先核对并同步 URL",
        ));
    }
    expected.check_rewrites(&mut child.command("config"), cancel)?;
    Ok(endpoint)
}

fn tracking_tip(item: &Submodule, cancel: &CancelToken) -> Result<(String, String)> {
    let child = item
        .child
        .as_ref()
        .ok_or_else(|| invalid("跟踪更新需要已检出的子仓"))?;
    if item.local.branch.is_some() && item.local.branch != item.declared.branch {
        return Err(invalid("本地配置覆盖了声明的跟踪分支，请先核对"));
    }
    let full = match item.declared.branch.as_deref() {
        Some(".") => format!(
            "refs/remotes/origin/{}",
            item.repo
                .branch
                .as_deref()
                .ok_or_else(|| invalid("父仓库处于分离 HEAD，无法跟随同名分支"))?
        ),
        Some(name) => {
            guard::branch(child, name, false, cancel)?;
            format!("refs/remotes/origin/{name}")
        }
        None => {
            let mut cmd = offline(child);
            let value = process::capture(
                cmd.args([
                    "symbolic-ref",
                    "--quiet",
                    "--no-recurse",
                    "refs/remotes/origin/HEAD",
                ]),
                cancel,
                &[0],
            )
            .map_err(|_| invalid("子仓没有本地 origin/HEAD，请先核对默认分支"))?;
            std::str::from_utf8(value.trim_ascii_end())
                .map_err(|_| invalid("默认远程引用无效"))?
                .to_owned()
        }
    };
    if !full.starts_with("refs/remotes/origin/") {
        return Err(invalid("子仓默认分支未指向 origin"));
    }
    let reference = child
        .refs(cancel)?
        .into_iter()
        .find(|r| r.full_name == full)
        .ok_or_else(|| invalid("找不到本地远程跟踪记录，请先打开子仓并核对抓取范围"))?;
    let mut verify = offline(child);
    if process::capture(
        verify.args([
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{}^{{commit}}", reference.id),
        ]),
        cancel,
        &[0],
    )
    .map_err(sanitized)?
    .trim_ascii_end()
        != reference.id.as_bytes()
    {
        return Err(invalid("本机没有对应的跟踪提交"));
    }
    Ok((full, reference.id))
}

impl Repository {
    pub fn preview_submodule(
        &self,
        selected: &Submodule,
        action: SubmoduleAction,
        cancel: &CancelToken,
    ) -> Result<SubmodulePlan> {
        use SubmoduleAction::*;
        let entry = self.current_module(selected, cancel)?;
        let parent = &entry.repo;
        idle(parent)?;
        if !matches!(
            entry.state,
            SubmoduleState::Normal
                | SubmoduleState::Uninitialized
                | SubmoduleState::RevisionChanged
                | SubmoduleState::Modified
        ) {
            return Err(invalid("子模块未正常登记、路径被占用或仍有冲突"));
        }
        let parent_snapshot = guard::Snapshot::read(parent)?;
        if !parent_snapshot.has_manifest() {
            return Err(invalid("请先恢复受跟踪的 .gitmodules 声明"));
        }
        let child_snapshot = entry
            .child
            .as_ref()
            .map(guard::Snapshot::read)
            .transpose()?;
        let tracking = if action == UpdateTrackingLocal {
            Some(tracking_tip(&entry, cancel)?)
        } else {
            None
        };
        let pinned = entry
            .index
            .as_deref()
            .ok_or_else(|| invalid("缺少父仓库指定的提交"))?;
        let raw = entry
            .declared
            .url
            .as_deref()
            .ok_or_else(|| invalid("子模块未声明来源"))?;
        let tip = tracking.as_ref().map_or(pinned, |(_, oid)| oid.as_str());
        let address = guard::address(parent, raw, cancel)?;
        let protocol = if action == Checkout {
            Some(guard::Protocol::check(parent, address.transport, cancel)?)
        } else {
            None
        };
        clean_manifest(parent, cancel)?;
        if settings(parent, Source::Effective, cancel)?
            .remove(&entry.name)
            .unwrap_or_default()
            != entry.local
        {
            return Err(invalid("外部配置覆盖了子模块设置，请先核对实际来源"));
        }
        if [&entry.declared, &entry.local]
            .iter()
            .any(|s| s.update.as_deref().is_some_and(|u| u != "checkout"))
        {
            return Err(invalid("存在自定义更新策略，不能自动执行"));
        }
        if action != SyncUrl && entry.source_differs {
            return Err(invalid("子模块来源与当前配置不符，请先核对并同步 URL"));
        }
        if action == Initialize && entry.configured {
            return Err(invalid("子模块已初始化"));
        }
        if action == SyncUrl && !entry.configured {
            return Err(invalid("请先初始化子模块配置"));
        }
        let mut ids = Vec::new();
        let mut bind = |path: &Path| -> Result<()> {
            ids.push((
                path.to_owned(),
                FileIdentity::read(path)
                    .map_err(|_| invalid("子模块相关目录不可访问或存在链接"))?,
            ));
            Ok(())
        };
        for dir in [&self.root, &self.git_dir, &parent.root, &parent.git_dir] {
            bind(dir)?;
        }
        bind(&parent.root.join(".gitmodules"))?;
        let target = parent.root.join(&entry.direct);
        let mut existing = target.as_path();
        while !existing.try_exists()? {
            existing = existing
                .parent()
                .ok_or_else(|| invalid("无法确认子模块父目录"))?;
        }
        bind(existing)?;
        let origin = if let Some(child) = &entry.child {
            idle(child)?;
            bind(&child.git_dir)?;
            bind(&child.root.join(".git"))?;
            if matches!(action, Checkout | UpdateLocal | UpdateTrackingLocal) {
                if entry.dirty {
                    return Err(invalid("子模块或下级子模块有未提交改动"));
                }
                require_clean_checkout(child, tip, cancel)?;
            }
            if action == UpdateLocal {
                let mut verify = offline(child);
                verify
                    .args(["rev-parse", "--verify", "--quiet", "--end-of-options"])
                    .arg(format!("{tip}^{{commit}}"));
                if process::capture(&mut verify, cancel, &[0, 1])
                    .map_err(sanitized)?
                    .trim_ascii_end()
                    != tip.as_bytes()
                {
                    return Err(invalid("本机没有指定提交，请核对来源后使用允许获取的检出"));
                }
            }
            if action == Checkout {
                guard::Protocol::check(child, address.transport, cancel)?;
            }
            if matches!(action, Checkout | SyncUrl | UpdateTrackingLocal) {
                Some(validate_origin(child, &address, action == SyncUrl, cancel)?)
            } else {
                None
            }
        } else {
            if action == UpdateLocal {
                return Err(invalid("本地更新需要已检出的子模块"));
            }
            let admin = Path::new("modules").join(&entry.name);
            if action == Checkout
                && (inspect::directory(&parent.git_dir, &admin)?
                    || inspect::directory(&parent.common_dir, &admin)?)
            {
                return Err(invalid("存在旧的子模块管理目录，无法安全复用"));
            }
            None
        };
        if action == Checkout {
            ids.extend(guard::local_source(&address)?);
        }
        let effect = match action {
            Initialize => "只将选定来源登记到本地配置，不克隆、不检出。",
            UpdateLocal => "仅用本地已有提交更新，切换版本时会分离 HEAD。不抓取、不递归。",
            UpdateTrackingLocal => {
                "按本机已有的远程跟踪提交分离检出，不抓取。父仓索引保持原样，请另行核对并暂存 gitlink。"
            }
            Checkout => "允许从指定来源克隆或抓取并检出父仓库锁定的提交，不强制覆盖、不递归。",
            SyncUrl => "把 .gitmodules 中的来源同步至父仓库配置及已检出子模块的 origin，不抓取。",
        };
        let display = if address.transport == "file" {
            raw
        } else {
            &entry.source
        };
        let target = tracking.as_ref().map_or(String::new(), |(name, id)| {
            format!("\n跟踪记录 {name}\n目标提交 {id}")
        });
        let summary = format!(
            "{}\n来源 {display}\n索引提交 {pinned}{target}\n{effect}",
            entry.path.display()
        );
        Ok(SubmodulePlan {
            actor: self.clone(),
            entry,
            action,
            protocol,
            tracking,
            parent: parent_snapshot,
            child: child_snapshot,
            ids,
            origin,
            summary,
        })
    }

    pub fn apply_submodule(
        &self,
        plan: &SubmodulePlan,
        cancel: &CancelToken,
        mut progress: impl FnMut(SyncProgress),
    ) -> Result<String> {
        use SubmoduleAction::*;
        progress(SyncProgress::new(SyncStage::Checking));
        if plan.actor != *self
            || self.git().open(&self.root, cancel).map_err(sanitized)? != *self
            || self.preview_submodule(&plan.entry, plan.action, cancel)? != *plan
        {
            return Err(invalid(
                "仓库、子模块路径、来源或目标版本已变化，请重新预览",
            ));
        }
        let item = &plan.entry;
        if let Some((_, target)) = &plan.tracking {
            let child = item
                .child
                .as_ref()
                .ok_or_else(|| invalid("子模块检出目录不可用"))?;
            let mut cmd = offline(child);
            inspect::disable_filters(child, &mut cmd, cancel)?;
            cmd.args([
                "-c",
                "core.hooksPath=/dev/null",
                "switch",
                "--detach",
                "--no-guess",
                "--no-recurse-submodules",
                "--no-overwrite-ignore",
                "--",
                target,
            ]);
            progress(SyncProgress::new(SyncStage::Updating));
            cancel.check()?;
            process::capture(&mut cmd, &CancelToken::new(), &[0]).map_err(sanitized)?;
            let fresh = child
                .git()
                .open(&child.root, &CancelToken::new())
                .map_err(sanitized)?;
            if fresh.git_dir != child.git_dir
                || fresh.head.as_ref() != Some(target)
                || fresh.branch.is_some()
                || guard::Snapshot::read(&item.repo)? != plan.parent
            {
                return Err(invalid("Git 已执行，请刷新核对子模块提交和父仓库索引"));
            }
            progress(SyncProgress::new(SyncStage::Complete));
            return Ok("已按本地跟踪记录更新子模块，父仓库的 gitlink 尚未暂存".into());
        }
        let mut cmd = if plan.action == Checkout {
            plan.protocol
                .as_ref()
                .ok_or_else(|| invalid("缺少协议预览"))?
                .command(&item.repo, cancel)?
        } else {
            offline(&item.repo)
        };
        // In Git for Windows the submodule frontend can parse paths twice.
        // A plain path like deps/[1] can match deps/1 in the second pass
        // despite the outer --literal-pathspecs. Carry the literal marker in
        // the argument itself, with matching Git defaults for both passes.
        cmd.env_remove("GIT_GLOB_PATHSPECS")
            .env_remove("GIT_NOGLOB_PATHSPECS")
            .env_remove("GIT_ICASE_PATHSPECS")
            .arg("--no-literal-pathspecs")
            .env("GIT_LFS_SKIP_SMUDGE", "1")
            .args([
                "-c",
                "submodule.recurse=false",
                "-c",
                "fetch.recurseSubmodules=false",
                "-c",
                "core.hooksPath=/dev/null",
                "submodule",
            ]);
        let message = match plan.action {
            UpdateTrackingLocal => return Err(invalid("缺少跟踪分支预览")),
            Initialize => {
                cmd.arg("init");
                "已初始化指定子模块的本地配置"
            }
            SyncUrl => {
                cmd.arg("sync");
                "已同步指定子模块的 URL"
            }
            UpdateLocal => {
                cmd.args(["update", "--checkout", "--no-fetch"]);
                "已用本地对象更新子模块"
            }
            Checkout => {
                cmd.args(["update", "--init", "--checkout", "--jobs=1", "--progress"]);
                "已检出指定子模块"
            }
        };
        let relative = item
            .direct
            .to_str()
            .ok_or_else(|| invalid("子模块路径编码不适用"))?;
        cmd.arg("--").arg(format!(":(top,literal){relative}"));
        cancel.check()?;
        if plan.action == Checkout {
            process::clone_progress::sync(&mut cmd, cancel, false, &mut progress).map_err(
                |mut e| {
                    e.message = format!(
                        "子模块检出未完成，已保留现场，请检查目录和配置。{}",
                        e.message
                    );
                    e
                },
            )?;
        } else {
            progress(SyncProgress::new(SyncStage::Updating));
            cancel.check()?;
            process::capture(&mut cmd, &CancelToken::new(), &[0]).map_err(sanitized)?;
        }
        let after = self
            .submodules(&CancelToken::new())?
            .into_iter()
            .find(|e| e.path == item.path)
            .ok_or_else(|| invalid("操作后无法确认指定子模块，请刷新核对"))?;
        if !after.configured
            || after.source_differs
            || (matches!(plan.action, UpdateLocal | Checkout) && after.checkout != item.index)
        {
            return Err(invalid(
                "Git 已执行，但来源或检出版本与预览不一致，请刷新核对",
            ));
        }
        progress(SyncProgress::new(SyncStage::Complete));
        Ok(message.into())
    }
}
