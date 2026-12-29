//! Move explicitly selected untracked files to a durable, same-volume
//! recovery point. Never recurse, unlink, copy over a destination, or clean.
use super::*;
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{Read, Write},
    time::{SystemTime, UNIX_EPOCH},
};
mod guard;
mod manifest;
use manifest::Entry;

const LIMIT: usize = 128;
const PREFIX: &str = "sg-recovery-untracked-";

pub fn is_untracked_point(point: &Path) -> bool {
    point
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.starts_with(PREFIX))
}

fn changed() -> revgrove_git::Error {
    invalid("所选文件、索引、工作树或恢复点已变化，请重新选择并预览")
}

fn slot(point: &Path, i: usize) -> PathBuf {
    point.join(format!("file-{i:03}.payload"))
}

#[derive(PartialEq, Eq)]
pub struct UntrackedPlan {
    repo: Repository,
    ids: [FileIdentity; 3],
    index: IndexSnapshot,
    index_id: FileIdentity,
    base: FileIdentity,
    storage: Option<FileIdentity>,
    root: PathBuf,
    point: PathBuf,
    restored_from: Option<(FileIdentity, FileIdentity)>,
    stamp: u128,
    manifest: Vec<u8>,
    paths: Vec<PathBuf>,
    summary: String,
}

impl UntrackedPlan {
    pub fn summary(&self) -> &str {
        &self.summary
    }
    pub fn affected(&self) -> &[PathBuf] {
        &self.paths
    }
    pub fn directory(&self) -> &Path {
        &self.point
    }
    pub fn restoring(&self) -> bool {
        self.restored_from.is_some()
    }
}

impl fmt::Debug for UntrackedPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UntrackedPlan")
            .field("count", &self.paths.len())
            .field("restoring", &self.restoring())
            .finish_non_exhaustive()
    }
}

struct Bound {
    ordinal: usize,
    parent: FileIdentity,
    id: FileIdentity,
    file: File,
}

struct Binding {
    plan: UntrackedPlan,
    held: Vec<File>,
    files: Vec<Bound>,
}

enum Request<'a> {
    Move(&'a [PathBuf], u128),
    Restore(&'a Path),
}

impl Operations<'_> {
    pub fn untracked_preview(&self, changes: &[Change], root: &Path) -> Result<UntrackedPlan> {
        self.guarded(|| {
            if changes
                .iter()
                .any(|c| !c.is_untracked() || c.old_path.is_some())
            {
                return Err(invalid("只能移出显式选中的未跟踪普通文件"));
            }
            let paths = changes.iter().map(|c| c.path.clone()).collect::<Vec<_>>();
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| invalid("系统时间无效"))?
                .as_nanos();
            Ok(bind(self, root, Request::Move(&paths, stamp))?.plan)
        })
    }

    pub fn restore_untracked_preview(&self, point: &Path, root: &Path) -> Result<UntrackedPlan> {
        self.guarded(|| Ok(bind(self, root, Request::Restore(point))?.plan))
    }

    pub fn untracked_execute(&self, plan: &UntrackedPlan) -> Result<String> {
        self.guarded(|| {
            let request = if plan.restoring() {
                Request::Restore(&plan.point)
            } else {
                Request::Move(&plan.paths, plan.stamp)
            };
            let mut live = bind(self, &plan.root, request)?;
            if live.plan != *plan {
                return Err(changed());
            }
            let point_id = if let Some((id, _)) = plan.restored_from {
                id
            } else {
                if plan.storage.is_none() {
                    archive::private_dir(&plan.root)?;
                    guard::pin(&mut live.held, &plan.root)?;
                    archive::storage_directory(self, &plan.root, false)?;
                }
                archive::private_dir(&plan.point)?;
                let id = guard::pin(&mut live.held, &plan.point)?;
                manifest::save(&plan.point, &plan.manifest, &mut live.held)?;
                id
            };
            // All sources and parents stay open through validation, the
            // complete group of renames, and any attempted reversal.
            guard::status(self, &plan.paths, plan.restoring())?;
            if self.checkout_ids()? != plan.ids
                || self.index_snapshot()? != plan.index
                || FileIdentity::single_file(&self.repo.git_dir.join("index"))? != plan.index_id
                || FileIdentity::read(&plan.point)? != point_id
            {
                return Err(changed());
            }
            self.check_idle()?;
            if self.cancel.is_cancelled() {
                return Err(cancelled());
            }
            transfer(&live, point_id)?;
            Ok(if plan.restoring() {
                format!(
                    "已将 {} 个未跟踪文件移回原位，索引保持不变。",
                    plan.paths.len()
                )
            } else {
                format!(
                    "已移出 {} 个未跟踪文件，恢复点保存在 {}",
                    plan.paths.len(),
                    plan.point.display()
                )
            })
        })
    }
}

fn cancelled() -> revgrove_git::Error {
    revgrove_git::Error {
        kind: revgrove_git::ErrorKind::Cancelled,
        message: "已取消，未移动文件".into(),
        code: None,
    }
}

fn bind(ops: &Operations<'_>, root: &Path, request: Request<'_>) -> Result<Binding> {
    let repo = ops.repo;
    if !cfg!(windows) || repo.bare || repo.head.is_none() {
        return Err(invalid("需要 Windows 本机已有提交的普通工作树"));
    }
    ops.check_idle()?;
    let mut held = Vec::new();
    for path in [&repo.root, &repo.git_dir, &repo.common_dir] {
        guard::pin(&mut held, path)?;
    }
    let ids = ops.checkout_ids()?;
    let (index_file, index_id) = FileIdentity::lock_local_file(&repo.git_dir.join("index"))
        .map_err(|_| invalid("无法固定当前工作树索引，请先结束其他操作"))?;
    held.push(index_file);
    let index = ops.index_snapshot()?;
    let (base, storage) = guard::storage(ops, root, &mut held)?;
    let (paths, stored, restored_from, stamp) = match request {
        Request::Move(paths, stamp) => (paths.to_owned(), vec![], None, stamp),
        Request::Restore(point) => {
            if !is_untracked_point(point) || point.parent() != Some(root) || storage.is_none() {
                return Err(invalid("只允许从当前应用的本机恢复目录还原未跟踪文件"));
            }
            let point_id = guard::pin(&mut held, point)?;
            let (stored, file_id) = manifest::load(ops, ids, point, &mut held)?;
            let paths = stored.iter().map(|r| r.relative.clone()).collect();
            (paths, stored, Some((point_id, file_id)), 0)
        }
    };
    guard::check_paths(&paths)?;
    let mut files = Vec::new();
    let mut active = Vec::new();
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    let mut total = 0u64;
    for (ordinal, relative) in paths.iter().enumerate() {
        if ops.cancel.is_cancelled() {
            return Err(cancelled());
        }
        let state = guard::source_path(ops, relative, &mut held)?;
        let source = match request {
            Request::Move(..) => {
                if state.file_id.is_none() {
                    return Err(changed());
                }
                repo.root.join(relative)
            }
            Request::Restore(point) => {
                let item = &stored[ordinal];
                if state.parent_id.to_bytes() != item.parent {
                    return Err(changed());
                }
                let payload = slot(point, ordinal);
                if !guard::present(&payload)? {
                    if state.file_id.map(FileIdentity::to_bytes) == Some(item.file) {
                        // Already restored, or never moved during an interrupted batch.
                        continue;
                    }
                    return Err(invalid(
                        "恢复点中有文件缺失或原路径已被替换，未移动其他文件",
                    ));
                }
                if state.file_id.is_some() {
                    return Err(invalid(format!(
                        "原路径已有文件，不会覆盖 {}",
                        relative.display()
                    )));
                }
                payload
            }
        };
        let (mut file, id) = FileIdentity::lock_local_move(&source)
            .map_err(|_| invalid("源文件不可独占移动，可能正在使用或含链接，未改动文件"))?;
        if !id.same_volume(&base)
            || !seen.insert(id)
            || state.file_id.is_some_and(|expected| expected != id)
        {
            return Err(changed());
        }
        let size = file.metadata()?.len();
        if size > FILE_LIMIT as u64 || total + size > RECORD_LIMIT as u64 {
            return Err(invalid("单个文件不能超过 64 MiB，一次移出不能超过 128 MiB"));
        }
        total += size;
        let mut bytes = Vec::with_capacity(size as usize);
        (&mut file).take(size + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != size {
            return Err(changed());
        }
        let item = Entry {
            relative: relative.clone(),
            parent: state.parent_id.to_bytes(),
            file: id.to_bytes(),
            bytes: size,
            digest: archive::digest(ops, &bytes)?,
        };
        if restored_from.is_some() && stored[ordinal] != item {
            return Err(invalid("恢复点内容或原文件身份不匹配，未移动文件"));
        }
        entries.push(item);
        files.push(Bound {
            ordinal,
            parent: state.parent_id,
            id,
            file,
        });
        active.push(relative.clone());
    }
    if active.is_empty() {
        return Err(invalid("没有仍需恢复的文件"));
    }
    guard::status(ops, &active, restored_from.is_some())?;
    if ops.index_snapshot()? != index || ops.checkout_ids()? != ids {
        return Err(changed());
    }
    let manifest = manifest::encode(
        ids,
        if restored_from.is_some() {
            &stored
        } else {
            &entries
        },
    )?;
    let (point, action) = match request {
        Request::Move(..) => {
            let digest = archive::digest(ops, &manifest)?;
            let point = root.join(format!("{PREFIX}{stamp}-{digest}"));
            if guard::present(&point)? {
                return Err(changed());
            }
            (point, "移出所选未跟踪文件，原文件将保存在下方本机恢复点。")
        }
        Request::Restore(point) => (
            point.to_owned(),
            "从下方恢复点将未跟踪文件移回原路径，不覆盖同名文件。",
        ),
    };
    let summary = format!(
        "{action}\n{} 个文件，共 {total} 字节。仅移动所列文件，不递归、不清理忽略项、不更改索引。\n恢复点未加密，请妥善保管。程序不会自动清理。\n{}",
        active.len(),
        point.display()
    );
    let plan = UntrackedPlan {
        repo: repo.clone(),
        ids,
        index,
        index_id,
        base,
        storage,
        root: root.to_owned(),
        point,
        restored_from,
        stamp,
        manifest,
        paths: active,
        summary,
    };
    Ok(Binding { plan, held, files })
}

fn transfer(live: &Binding, point_id: FileIdentity) -> Result<()> {
    let plan = &live.plan;
    let rename = |i: usize, restore: bool| -> Result<()> {
        let bound = &live.files[i];
        let original = plan.repo.root.join(&plan.paths[i]);
        let payload = slot(&plan.point, bound.ordinal);
        let (from, to, parent) = if restore {
            (payload, original, bound.parent)
        } else {
            (original, payload, point_id)
        };
        if FileIdentity::single_file(&from)? != bound.id || guard::present(&to)? {
            return Err(changed());
        }
        bound.id.rename_local_new(&bound.file, &to, parent)?;
        Ok(())
    };
    for i in 0..live.files.len() {
        if rename(i, plan.restoring()).is_err() {
            let mut complete = true;
            for j in (0..i).rev() {
                if rename(j, !plan.restoring()).is_err() {
                    complete = false;
                }
            }
            let state = if complete {
                "之前已移动的文件已退回。"
            } else {
                "部分文件未能退回，请同时检查原路径和恢复点。"
            };
            return Err(invalid(format!(
                "移动中断，未覆盖同名文件。{state}\n恢复点  {}",
                plan.point.display()
            )));
        }
    }
    Ok(())
}
