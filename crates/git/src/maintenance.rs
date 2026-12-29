//! Explicit local object inventory and creation of a missing commit-graph.
//! No pruning, replacing an existing cache, or checkout is part of this path.

use crate::{
    CancelToken, FileIdentity, Repository, Result,
    connect::{invalid, quiet, sanitized},
    is_oid,
    private_repo::Sandbox,
    process,
};
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    process::Command,
};

mod publish;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObjectCounts {
    pub loose: u64,
    pub loose_kib: u64,
    pub packed: u64,
    pub packs: u64,
    pub pack_kib: u64,
    pub also_packed: u64,
    pub garbage: u64,
    pub garbage_kib: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GraphCache {
    Missing,
    Verified(u64),
    Invalid,
    Split,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectReport {
    pub counts: ObjectCounts,
    pub graph: GraphCache,
    pub blocked: Option<&'static str>,
}

#[derive(PartialEq, Eq)]
struct Snapshot {
    repo: Repository,
    identities: Vec<FileIdentity>,
    report: ObjectReport,
    refs: Vec<u8>,
    tips: Vec<u8>,
}

pub struct CommitGraphPlan {
    before: Snapshot,
    summary: String,
}
impl CommitGraphPlan {
    pub fn summary(&self) -> &str {
        &self.summary
    }
}

fn parse_counts(bytes: &[u8]) -> Result<ObjectCounts> {
    let failed = || invalid("无法识别 Git 对象统计，未启动维护");
    let text = std::str::from_utf8(bytes).map_err(|_| failed())?;
    let fields = [
        "count",
        "size",
        "in-pack",
        "packs",
        "size-pack",
        "prune-packable",
        "garbage",
        "size-garbage",
    ];
    let mut values = [None; 8];
    for line in text.lines() {
        let (name, raw) = line.split_once(": ").ok_or_else(failed)?;
        let i = fields.iter().position(|k| *k == name).ok_or_else(failed)?;
        if values[i]
            .replace(raw.parse::<u64>().map_err(|_| failed())?)
            .is_some()
        {
            return Err(failed());
        }
    }
    let [
        Some(loose),
        Some(loose_kib),
        Some(packed),
        Some(packs),
        Some(pack_kib),
        Some(also_packed),
        Some(garbage),
        Some(garbage_kib),
    ] = values
    else {
        return Err(failed());
    };
    Ok(ObjectCounts {
        loose,
        loose_kib,
        packed,
        packs,
        pack_kib,
        also_packed,
        garbage,
        garbage_kib,
    })
}

fn exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(invalid("无法核对对象库目录或锁，请检查权限")),
    }
}

fn info(repo: &Repository) -> PathBuf {
    repo.common_dir.join("objects/info")
}

fn pin(repo: &Repository) -> Result<Vec<File>> {
    let info = info(repo);
    let mut held = Vec::new();
    for path in [&repo.root, &repo.git_dir, &info] {
        held.extend(
            FileIdentity::pin_local_directories(path)
                .map_err(|_| invalid("对象统计只支持本机普通目录，路径不能经过链接或目录联接"))?,
        );
    }
    let pack = repo.common_dir.join("objects/pack");
    if exists(&pack)? {
        held.extend(
            FileIdentity::pin_local_directories(&pack)
                .map_err(|_| invalid("对象包目录不安全，未读取"))?,
        );
    }
    for name in ["alternates", "http-alternates"] {
        if exists(&info.join(name))? {
            return Err(invalid(
                "仓库引用其他对象库，无法独立核对，未读取或修改外部对象",
            ));
        }
    }
    Ok(held)
}

fn command(repo: &Repository, use_graph: bool) -> Command {
    let mut cmd = process::command(repo.git().executable());
    quiet(&mut cmd);
    cmd.current_dir(&repo.root)
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env_remove("GIT_SHALLOW_FILE")
        .env_remove("GIT_GRAFT_FILE")
        .args(["-c", "gc.auto=0", "-c", "maintenance.auto=false"]);
    if use_graph {
        cmd.args(["-c", "core.commitGraph=true"]);
    }
    cmd
}

fn read(repo: &Repository, args: &[&str], cancel: &CancelToken) -> Result<Vec<u8>> {
    let mut cmd = command(repo, false);
    cmd.args(["-c", "core.commitGraph=false"]).args(args);
    process::capture(&mut cmd, cancel, &[0]).map_err(sanitized)
}

fn graph_state(repo: &Repository, cancel: &CancelToken) -> Result<GraphCache> {
    let info = info(repo);
    if exists(&info.join("commit-graphs"))? {
        return Ok(GraphCache::Split);
    }
    let path = info.join("commit-graph");
    if !exists(&path)? {
        return Ok(GraphCache::Missing);
    }
    let Ok((file, id)) = FileIdentity::lock_local_file(&path) else {
        return Ok(GraphCache::Invalid);
    };
    let mut cmd = command(repo, true);
    let verified = process::capture(
        cmd.args(["commit-graph", "verify", "--no-progress"]),
        cancel,
        &[0],
    );
    cancel.check()?;
    if verified.is_err() || FileIdentity::single_file(&path).ok() != Some(id) {
        return Ok(GraphCache::Invalid);
    }
    Ok(GraphCache::Verified(file.metadata()?.len()))
}

fn blocked(
    repo: &Repository,
    counts: ObjectCounts,
    graph: GraphCache,
    lock: Option<FileIdentity>,
    cancel: &CancelToken,
) -> Result<Option<&'static str>> {
    let reason = match graph {
        GraphCache::Verified(_) => "已存在有效的提交图缓存，保留原文件。",
        GraphCache::Invalid => {
            "现有提交图缓存无法安全读取或未通过验证。请单独核查，不会覆盖或删除。"
        }
        GraphCache::Split => "检测到分层缓存目录。此版本不验证、合并或覆盖分层缓存。",
        GraphCache::Missing => "",
    };
    if !reason.is_empty() {
        return Ok(Some(reason));
    }
    if repo.head.is_none() {
        return Ok(Some("当前仓库没有可用的 HEAD 提交。"));
    }
    if counts.garbage != 0 {
        return Ok(Some("检测到 Git 无法识别的对象文件，保留现场，暂停构建。"));
    }
    if exists(&repo.common_dir.join("shallow"))? {
        return Ok(Some("浅克隆的历史范围不完整，仅显示对象统计。"));
    }
    if exists(&repo.common_dir.join("info/grafts"))? {
        return Ok(Some("已有自定义提交父级，未构建缓存。"));
    }
    let graph_lock = info(repo).join("commit-graph.lock");
    if exists(&graph_lock)?
        && (lock.is_none() || FileIdentity::single_file(&graph_lock).ok() != lock)
    {
        return Ok(Some("提交图缓存已锁定，请等待原操作结束后刷新。"));
    }
    for name in [
        "gc.pid",
        "maintenance.lock",
        "config.lock",
        "shallow.lock",
        "packed-refs.lock",
        "objects/pack/multi-pack-index.lock",
    ] {
        if exists(&repo.common_dir.join(name))? {
            return Ok(Some("仓库中有其他维护或引用操作，请稍后刷新。"));
        }
    }
    let mut config = command(repo, false);
    let active = process::capture(
        config.args([
            "config",
            "--type=bool",
            "--get",
            "--default=true",
            "core.commitGraph",
        ]),
        cancel,
        &[0],
    )
    .map_err(sanitized)?;
    if active.trim_ascii() != b"true" {
        return Ok(Some("Git 配置已关闭提交图缓存。"));
    }
    let mut config = command(repo, false);
    let partial = process::capture(
        config.args([
            "config",
            "--name-only",
            "--get-regexp",
            r"^(extensions\.partialclone|remote\..*\.promisor)$",
        ]),
        cancel,
        &[0, 1],
    )
    .map_err(sanitized)?;
    if !partial.is_empty() {
        return Ok(Some(
            "部分克隆或外部对象提供者仅支持统计，不会联网补取对象。",
        ));
    }
    if !read(
        repo,
        &[
            "for-each-ref",
            "--count=1",
            "--format=%(objectname)",
            "refs/replace",
        ],
        cancel,
    )?
    .is_empty()
    {
        return Ok(Some("检测到替换引用，未构建提交图缓存。"));
    }
    Ok(None)
}

fn inspect(
    repo: &Repository,
    lock: Option<FileIdentity>,
    cancel: &CancelToken,
) -> Result<ObjectReport> {
    cancel.check()?;
    // Query the common object store directly. Git for Windows 2.54 can
    // otherwise count the linked checkout's own refs directory as garbage.
    let mut query = command(repo, false);
    query.current_dir(&repo.common_dir).args([
        "--git-dir=.",
        "-c",
        "core.commitGraph=false",
        "count-objects",
        "-v",
    ]);
    let counts = parse_counts(&process::capture(&mut query, cancel, &[0]).map_err(sanitized)?)?;
    let graph = graph_state(repo, cancel)?;
    let blocked = blocked(repo, counts, graph, lock, cancel)?;
    Ok(ObjectReport {
        counts,
        graph,
        blocked,
    })
}

fn changed() -> crate::Error {
    invalid("仓库、引用、对象统计或缓存状态已变化，请刷新重新预览")
}

fn snapshot(
    repo: &Repository,
    lock: Option<FileIdentity>,
    cancel: &CancelToken,
) -> Result<Snapshot> {
    if repo.git().open(&repo.root, cancel)? != *repo {
        return Err(changed());
    }
    let report = inspect(repo, lock, cancel)?;
    if let Some(reason) = report.blocked {
        return Err(invalid(reason));
    }
    let mut identities = Vec::new();
    for dir in [
        &repo.root,
        &repo.git_dir,
        &repo.common_dir,
        &repo.common_dir.join("objects"),
        &info(repo),
    ] {
        identities.push(FileIdentity::read(dir)?);
    }
    for file in [repo.git_dir.join("HEAD"), repo.common_dir.join("config")] {
        identities.push(FileIdentity::single_file(&file)?);
    }
    let refs = read(
        repo,
        &[
            "for-each-ref",
            "--sort=refname",
            "--format=%(refname) %(objectname) %(symref)",
        ],
        cancel,
    )?;
    // rev-list dereferences tags and includes detached worktree tips.
    // Supply only validated commit IDs on stdin in the disposable bare repo.
    let output = read(repo, &["rev-list", "--all", "--no-walk=unsorted"], cancel)?;
    let mut tips = std::str::from_utf8(&output)
        .map_err(|_| changed())?
        .lines()
        .collect::<Vec<_>>();
    let width = repo.head.as_ref().ok_or_else(changed)?.len();
    if tips.is_empty() || tips.iter().any(|id| !is_oid(id) || id.len() != width) {
        return Err(changed());
    }
    tips.sort_unstable();
    tips.dedup();
    let tips = format!("{}\n", tips.join("\n")).into_bytes();
    Ok(Snapshot {
        repo: repo.clone(),
        identities,
        report,
        refs,
        tips,
    })
}

impl Repository {
    pub fn object_report(&self, cancel: &CancelToken) -> Result<ObjectReport> {
        let _held = pin(self)?;
        if self.git().open(&self.root, cancel)? != *self {
            return Err(changed());
        }
        inspect(self, None, cancel)
    }

    pub fn commit_graph_preview(
        &self,
        expected: &ObjectReport,
        cancel: &CancelToken,
    ) -> Result<CommitGraphPlan> {
        let _held = pin(self)?;
        let before = snapshot(self, None, cancel)?;
        if &before.report != expected {
            return Err(changed());
        }
        let count = before.tips.iter().filter(|c| **c == b'\n').count();
        let path = info(self).join("commit-graph");
        let summary = format!(
            "为 {count} 个不同提交起点的可达历史构建缓存。\n目标  {}\n关联工作树共用此文件。先在临时对象库中生成并验证，再仅在目标不存在时写入。\n不删除对象，不执行自动清理，不更改引用、恢复记录、索引和工作区。缓存会占用额外磁盘空间。",
            path.display()
        );
        Ok(CommitGraphPlan { before, summary })
    }

    pub fn create_commit_graph(
        &self,
        plan: &CommitGraphPlan,
        cancel: &CancelToken,
    ) -> Result<String> {
        let _held = pin(self)?;
        if snapshot(self, None, cancel)? != plan.before {
            return Err(changed());
        }
        let lab = Sandbox::commit_graph(self, self.head.as_deref().ok_or_else(changed)?, cancel)?;
        let mut cmd = lab.local()?;
        cmd.args([
            "commit-graph",
            "write",
            "--stdin-commits",
            "--no-changed-paths",
            "--no-progress",
        ]);
        process::run_operation(&mut cmd, Some(&plan.before.tips), cancel).map_err(sanitized)?;
        let folder = lab.path.join("store.git/objects/info");
        let _lab_pins = FileIdentity::pin_local_directories(&folder)?;
        let (mut file, _) = FileIdentity::lock_local_file(&folder.join("commit-graph"))?;
        lab.run(&["commit-graph", "verify", "--no-progress"], cancel)
            .map_err(sanitized)?;
        publish::install(self, &mut file, plan, cancel)?;
        match graph_state(self, &CancelToken::new()) {
            Ok(GraphCache::Verified(bytes)) => Ok(format!(
                "提交图缓存已创建并通过验证，共 {bytes} 字节。未删除对象。"
            )),
            _ => Err(invalid(
                "缓存已写入，最终验证未通过。已保留文件，请刷新核查。",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn object_inventory_requires_complete_and_unambiguous_counts() {
        let sample = "count: 5\nsize: 0\nin-pack: 30\npacks: 2\nsize-pack: 49\nprune-packable: 1\ngarbage: 2\nsize-garbage: 7\n";
        let parsed = parse_counts(sample.as_bytes()).unwrap();
        assert_eq!(parsed.packed, 30);
        assert_eq!(parsed.garbage_kib, 7);
        for bad in [
            sample.replace("count: 5\n", ""),
            sample.replace("size: 0", "size: -1"),
            format!("{sample}count: 3\n"),
            format!("{sample}alternate: private\n"),
        ] {
            assert!(parse_counts(bad.as_bytes()).is_err());
        }
    }
}
