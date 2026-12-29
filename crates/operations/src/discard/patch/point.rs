//! App-local plaintext recovery points. The manifest names the original
//! paths; numbered files make raw backups accessible even without the app.
//! Never use an archive path as a write destination. Reverse targets come
//! exclusively from the newly revalidated original patch.

use super::{
    FILE_LIMIT, Operations, PatchPlan, PatchTarget, RECORD_LIMIT, archive, invalid, read_patch,
    save_patch,
};
use crate::discard::write;
use revgrove_git::{FileIdentity, Result, run_operation};
use std::{
    fmt::Write,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Existing {
    pub directory: PathBuf,
    pub before: String,
    pub after: String,
    identity: FileIdentity,
}

fn small_file(path: &Path, limit: usize) -> Result<String> {
    let id = FileIdentity::single_file(path)?;
    let file = File::open(path)?;
    if FileIdentity::opened_file(&file)? != id {
        return Err(invalid("补丁恢复记录已被替换"));
    }
    let mut text = String::new();
    file.take(limit as u64 + 1).read_to_string(&mut text)?;
    if text.len() > limit {
        return Err(invalid("补丁恢复记录过大"));
    }
    Ok(text)
}

fn verify_files(ops: &Operations<'_>, dir: &Path, records: &str, bytes: usize) -> Result<()> {
    let mut total = bytes;
    let mut paths = Vec::<PathBuf>::new();
    let mut expected = String::new();
    let mut budget = 0;
    let verify = |paths: &[PathBuf], expected: &str| -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let mut command = ops.repo.command("hash-object");
        command.args(["--no-filters", "--"]).args(paths);
        let ids = run_operation(&mut command, None, ops.cancel)?;
        if ids != expected.as_bytes() {
            return Err(invalid("补丁原始内容备份校验失败"));
        }
        Ok(())
    };
    for (i, row) in records.lines().enumerate() {
        if i >= 1024 {
            return Err(invalid("补丁恢复记录包含过多文件"));
        }
        let hash = row
            .split('\t')
            .nth(1)
            .ok_or_else(|| invalid("补丁备份字段缺失"))?;
        if hash == "-" {
            continue;
        }
        let file = dir.join(format!("{i:04}.orig"));
        FileIdentity::single_file(&file)?;
        let size = file.metadata()?.len();
        if size > FILE_LIMIT as u64 {
            return Err(invalid("单项补丁备份过大"));
        }
        total += size as usize;
        if total > RECORD_LIMIT {
            return Err(invalid("补丁和备份总量超过 128 MiB"));
        }
        let cost = file.as_os_str().len() + 3;
        if !paths.is_empty() && budget + cost > 16000 {
            verify(&paths, &expected)?;
            paths.clear();
            expected.clear();
            budget = 0;
        }
        budget += cost;
        paths.push(file);
        expected.push_str(hash);
        expected.push('\n');
    }
    verify(&paths, &expected)
}

pub(super) fn save(ops: &Operations<'_>, plan: &PatchPlan, root: &Path) -> Result<PathBuf> {
    archive::storage_directory(ops, root, true)?;
    let original = archive::digest(ops, &plan.bytes)?;
    let before = plan.state.digest(ops, false)?;
    let target = match plan.target {
        PatchTarget::Worktree => "worktree",
        PatchTarget::Index => "index",
    };
    let mut meta = format!("SGPATCH1\n{target}\n{original}\n{before}\n");
    let mut previous = vec![];
    let mut total = plan.bytes.len();
    let mut disk = std::str::from_utf8(&plan.state.raw_ids)
        .map_err(|_| invalid("文件校验值无效"))?
        .lines();
    let mut entries = vec![];
    for (i, file) in plan.state.files.iter().enumerate() {
        let indexed = plan.state.entries.get(&file.relative);
        let (id, mode) = if plan.target == PatchTarget::Index {
            match indexed {
                Some(entry) => {
                    entries.push(entry.oid.as_str());
                    (
                        entry.oid.as_str(),
                        if entry.executable { "100755" } else { "100644" },
                    )
                }
                None => ("-", "missing"),
            }
        } else if file.file_id.is_some() {
            (
                disk.next().ok_or_else(|| invalid("缺少原文件校验值"))?,
                "worktree",
            )
        } else {
            ("-", "missing")
        };
        let name = if id == "-" {
            "-".to_owned()
        } else {
            format!("{i:04}.orig")
        };
        let _ = writeln!(meta, "{name}\t{id}\t{mode}\t{}", file.relative.display());
    }
    if meta.len() > 1024 * 1024 {
        return Err(invalid("补丁路径清单过大"));
    }
    total += meta.len();
    if plan.target == PatchTarget::Index && !entries.is_empty() {
        previous = ops.repo.objects(&entries, ops.cancel)?;
    }
    let mut blobs = previous.into_iter();
    let id = archive::digest(ops, meta.as_bytes())?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| invalid("系统时间无效"))?
        .as_nanos();
    let dir = root.join(format!("sg-patch-{stamp}-{id}"));
    archive::private_dir(&dir)?;
    save_patch(&dir.join("original.patch"), &plan.bytes)?;
    for (i, file) in plan.state.files.iter().enumerate() {
        let data = if plan.target == PatchTarget::Worktree {
            write::read_current(ops.repo, file)?
        } else if let Some(entry) = plan.state.entries.get(&file.relative) {
            let object = blobs
                .next()
                .flatten()
                .filter(|obj| obj.id == entry.oid && obj.kind == "blob")
                .ok_or_else(|| invalid("暂存对象无法读取"))?;
            Some(Arc::<[u8]>::from(object.data))
        } else {
            None
        };
        if let Some(data) = data {
            total += data.len();
            if total > RECORD_LIMIT {
                return Err(invalid("补丁和原始内容超过 128 MiB，请分批应用"));
            }
            let mut handle = File::create_new(dir.join(format!("{i:04}.orig")))?;
            std::io::Write::write_all(&mut handle, &data)?;
            handle.sync_all()?;
        }
    }
    let manifest = dir.join("manifest.tsv");
    save_patch(&manifest, meta.as_bytes())?;
    if small_file(&manifest, 1024 * 1024)? != meta
        || read_patch(&dir.join("original.patch"))? != plan.bytes
    {
        return Err(invalid("补丁恢复点回读校验失败，未写入仓库"));
    }
    let records = meta.splitn(5, '\n').nth(4).unwrap_or_default();
    verify_files(ops, &dir, records, plan.bytes.len() + meta.len())?;
    Ok(dir)
}

pub(super) fn seal(ops: &Operations<'_>, dir: &Path, after: &str) -> Result<()> {
    let checksum = archive::digest(ops, format!("{}\n{after}", dir.display()).as_bytes())?;
    save_patch(
        &dir.join("applied.check"),
        format!("{after}\n{checksum}\n").as_bytes(),
    )
}

pub(super) fn load(
    ops: &Operations<'_>,
    directory: &Path,
) -> Result<(Arc<[u8]>, PatchTarget, Existing)> {
    archive::storage_directory(ops, directory, false)?;
    let identity = FileIdentity::read(directory)?;
    let name = directory
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| n.starts_with("sg-patch-"))
        .ok_or_else(|| invalid("请打开本应用创建的补丁恢复点"))?;
    let meta = small_file(&directory.join("manifest.tsv"), 1024 * 1024)?;
    if !name.ends_with(&format!("-{}", archive::digest(ops, meta.as_bytes())?)) {
        return Err(invalid("补丁恢复清单已被修改"));
    }
    let mut fields = meta.splitn(5, '\n');
    if fields.next() != Some("SGPATCH1") {
        return Err(invalid("不支持的补丁恢复点版本"));
    }
    let target = match fields.next() {
        Some("index") => PatchTarget::Index,
        Some("worktree") => PatchTarget::Worktree,
        _ => return Err(invalid("补丁目标无效")),
    };
    let bytes = read_patch(&directory.join("original.patch"))?;
    if fields.next() != Some(archive::digest(ops, &bytes)?.as_str()) {
        return Err(invalid("原始补丁已被修改"));
    }
    let before = fields
        .next()
        .ok_or_else(|| invalid("缺少原始内容校验值"))?
        .to_owned();
    verify_files(
        ops,
        directory,
        fields.next().ok_or_else(|| invalid("缺少备份清单"))?,
        bytes.len() + meta.len(),
    )?;
    let completed = small_file(&directory.join("applied.check"), 256)?;
    let mut lines = completed.lines();
    let after = lines
        .next()
        .ok_or_else(|| invalid("没有成功写入的恢复记录"))?
        .to_owned();
    let proof = archive::digest(ops, format!("{}\n{after}", directory.display()).as_bytes())?;
    if lines.next() != Some(&proof) || lines.next().is_some() {
        return Err(invalid("恢复状态校验失败"));
    }
    Ok((
        bytes,
        target,
        Existing {
            directory: directory.to_owned(),
            identity,
            before,
            after,
        },
    ))
}
