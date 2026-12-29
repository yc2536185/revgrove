//! Skip and abort can discard conflict edits even when Git's XY status still
//! says UU. Keep short-lived, exact evidence only for conflicts we created.
use super::{Kind, Markers, Operations, invalid, markers::is_link, state::Snapshot};
use revgrove_git::{CancelToken, Repository, Result, run_operation};
use std::{
    collections::{BTreeSet, VecDeque},
    fs,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex},
};

pub(super) const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_PAUSES: usize = 4;

struct Pause {
    repo: Repository,
    markers: Markers,
    index: Arc<[u8]>,
    paths: Arc<[PathBuf]>,
    expected_staged: BTreeSet<PathBuf>,
    images: Vec<(PathBuf, Option<Arc<[u8]>>)>,
}

static PAUSES: LazyLock<Mutex<VecDeque<Arc<Pause>>>> = LazyLock::new(Mutex::default);

pub(super) fn forget(git_dir: &Path) {
    super::resolution::forget(git_dir);
    PAUSES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|p| p.repo.git_dir != git_dir);
}

fn lookup(snapshot: &Snapshot) -> Option<Arc<Pause>> {
    PAUSES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|p| p.repo == snapshot.repo && p.markers == snapshot.markers)
        .cloned()
}

pub(super) fn scope(snapshot: &Snapshot) -> Option<Arc<[PathBuf]>> {
    lookup(snapshot).map(|pause| pause.paths.clone())
}

pub(super) fn original_matches(snapshot: &Snapshot, path: &Path, contents: &[u8]) -> Option<bool> {
    let pause = lookup(snapshot)?;
    let (_, original) = pause.images.iter().find(|(name, _)| name == path)?;
    Some(original.as_deref() == Some(contents))
}

/// Read exactly one regular file. Never follow a conflict through a link or
/// junction outside the checkout. A missing side has no content.
pub(super) fn image(root: &Path, path: &Path, limit: usize) -> Result<Option<Arc<[u8]>>> {
    let mut full = root.to_owned();
    for part in path.components() {
        if !matches!(part, std::path::Component::Normal(_)) {
            return Err(invalid("文件不在当前工作树内"));
        }
        full.push(part);
        match fs::symlink_metadata(&full) {
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
            Ok(meta) if is_link(&meta) || (!meta.is_file() && !meta.is_dir()) => {
                return Err(invalid("不自动覆盖链接或特殊文件"));
            }
            _ => {}
        }
    }
    if !full.is_file() {
        return Err(invalid("冲突路径不是普通文件"));
    }
    let mut data = Vec::new();
    fs::File::open(full)?
        .take(limit as u64 + 1)
        .read_to_end(&mut data)?;
    if data.len() > limit {
        return Err(invalid("冲突内容超过安全预览上限"));
    }
    Ok(Some(data.into()))
}

pub(super) fn permissions(snapshot: &mut Snapshot) {
    let Some(kind) = snapshot.state.kind else {
        return;
    };
    if snapshot.state.reason.is_some() {
        return;
    }
    let pause = lookup(snapshot);
    if pause.as_ref().is_some_and(|p| {
        snapshot
            .state
            .staged
            .iter()
            .any(|file| !p.expected_staged.contains(file))
    }) {
        snapshot.state.reason = Some("暂存区包含本次操作之外的新路径，请先处理这些修改".into());
        return;
    }
    let unchanged = pause.as_ref().is_some_and(|p| {
        p.index == snapshot.index
            && p.images.iter().all(|(path, old)| {
                image(
                    &snapshot.repo.root,
                    path,
                    old.as_ref().map_or(0, |b| b.len()),
                )
                .is_ok_and(|current| current == *old)
            })
    });
    // A failed non-three-way git am often leaves no changes at all. Git's
    // own abort-safety ID must still identify the checked-out commit.
    let clean_mail = kind == Kind::Am
        && snapshot.state.conflicts.is_empty()
        && snapshot.state.staged.is_empty()
        && snapshot.repo.head.is_some()
        && snapshot.markers.oid("rebase-apply/abort-safety") == snapshot.repo.head;
    let state = &mut snapshot.state;
    state.can_continue = state.conflicts.is_empty()
        && (!state.staged.is_empty() || matches!(kind, Kind::Merge | Kind::Rebase));
    state.can_abort = unchanged || clean_mail;
    state.can_skip = state.can_abort && kind != Kind::Merge;
    if !state.can_abort {
        state.discard_reason = Some(
            "无法核实冲突原文，或工作区和暂存内容已被修改。为保留编辑，不执行跳过或中止。".into(),
        );
    }
}

/// Called while the enclosing write still holds the shared-repository lock.
/// Reopen because a failed rebase usually switched to a detached HEAD.
pub(super) fn remember(
    original: &Repository,
    kind: Kind,
    paths: Arc<[PathBuf]>,
    previous: Option<&str>,
) -> Result<bool> {
    let token = CancelToken::new();
    let repo = original.git().open(&original.root, &token)?;
    if repo.git_dir != original.git_dir || repo.common_dir != original.common_dir {
        return Ok(false);
    }
    let markers = Markers::read(&repo.git_dir)?;
    let Some(tree) = markers.oid("AUTO_MERGE") else {
        return Ok(false);
    };
    let ops = Operations::new(&repo, &token);
    let snapshot = Snapshot::read(&ops, markers)?;
    if snapshot.state.kind != Some(kind)
        || snapshot.state.conflicts.is_empty()
        || snapshot.state.reason.is_some()
        || snapshot.state.current.as_deref() == previous
    {
        return Ok(false);
    }
    let mut budget = MAX_BYTES
        .checked_sub(snapshot.index.len() + snapshot.markers.byte_len())
        .ok_or_else(|| invalid("冲突索引超过恢复检查点上限"))?;
    let mut images = Vec::new();
    for conflict in &snapshot.state.conflicts {
        let bytes = image(&repo.root, &conflict.path, budget)?;
        budget -= bytes.as_ref().map_or(0, |b| b.len());
        images.push((conflict.path.clone(), bytes));
    }
    // Only accept Git's original automatic merge output. A hook or another
    // editor may have changed conflict files before control returned to us.
    let mut cmd = repo.command("diff");
    cmd.env("GIT_NO_REPLACE_OBJECTS", "1").args([
        "--quiet",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=none",
        &tree,
        "--",
    ]);
    run_operation(&mut cmd, None, &token)?;
    if Markers::read(&repo.git_dir)? != snapshot.markers {
        return Ok(false);
    }
    let mut pauses = PAUSES.lock().unwrap_or_else(|e| e.into_inner());
    pauses.retain(|p| p.repo.git_dir != repo.git_dir);
    while pauses.len() >= MAX_PAUSES {
        pauses.pop_front();
    }
    pauses.push_back(Arc::new(Pause {
        repo,
        markers: snapshot.markers,
        index: snapshot.index,
        paths,
        expected_staged: snapshot
            .state
            .staged
            .into_iter()
            .chain(snapshot.state.conflicts.into_iter().map(|c| c.path))
            .collect(),
        images,
    }));
    Ok(true)
}
