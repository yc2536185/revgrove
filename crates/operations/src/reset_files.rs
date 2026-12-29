use super::{Operations, ResetMode, invalid};
use crate::{
    CheckoutStage,
    protected_path::{CheckedPath, CheckoutPass, validate_relative},
};
use revgrove_git::{Change, FileIdentity, Result, run_operation};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub affected: Vec<PathBuf>,
    pub checkout_dirty: bool,
    status: Vec<Change>,
    index: Arc<[u8]>,
    index_id: Option<FileIdentity>,
    index_stamp: Option<(u64, SystemTime)>,
    checkout_pass: Option<CheckoutPass>,
    files: Vec<CheckedPath>,
    hashes: Vec<u8>,
    attrs: Vec<u8>,
}

fn index_file(path: &Path) -> Result<Option<(FileIdentity, u64, SystemTime)>> {
    match FileIdentity::single_file_info(path) {
        Ok((id, info)) => Ok(Some((id, info.len(), info.modified()?))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

impl Snapshot {
    pub(crate) fn verify_checkout_index(&self, ops: &Operations<'_>) -> Result<()> {
        let saved = self
            .index_id
            .zip(self.index_stamp)
            .map(|(id, (len, time))| (id, len, time));
        if index_file(&ops.repo.git_dir.join("index"))? != saved {
            return Err(invalid("核对期间暂存区已变化，请刷新后重试"));
        }
        Ok(())
    }
}

struct Delta {
    old_mode: String,
    old_oid: String,
    new_mode: String,
    new_oid: String,
}

#[derive(PartialEq, Eq)]
enum Inspection {
    Reset,
    Checkout,
    Direct,
}

fn full_index(ops: &Operations<'_>) -> Result<Vec<u8>> {
    let mut index_cmd = ops.repo.command("ls-files");
    index_cmd.args(["--stage", "-v", "-z"]);
    let index = run_operation(&mut index_cmd, None, ops.cancel)?;
    ops.checkout_count(|c| c.index_entries = index.iter().filter(|&&b| b == 0).count());
    if index
        .split(|b| *b == 0)
        .filter(|r| !r.is_empty())
        .any(|row| !row.starts_with(b"H "))
    {
        return Err(invalid(
            "存在冲突或隐藏修改的索引标识，不能可靠核对文件范围",
        ));
    }
    Ok(index)
}

pub(super) fn inspect(
    ops: &Operations<'_>,
    mode: ResetMode,
    head: &str,
    target: &str,
    trial: Option<&revgrove_git::rewrite::Trial>,
) -> Result<Snapshot> {
    inspect_paths(ops, mode, head, target, trial, Inspection::Reset)
}

/// Git switch may carry local edits outside the changed tree paths. Use
/// the same byte, attribute and identity checks as reset --keep for files it
/// might replace, without requiring unrelated local edits to be stashed.
pub(crate) fn inspect_checkout(ops: &Operations<'_>, head: &str, target: &str) -> Result<Snapshot> {
    inspect_paths(
        ops,
        ResetMode::Keep,
        head,
        target,
        None,
        Inspection::Checkout,
    )
}

pub(crate) fn inspect_direct_checkout(
    ops: &Operations<'_>,
    head: &str,
    target: &str,
) -> Result<Snapshot> {
    inspect_paths(ops, ResetMode::Keep, head, target, None, Inspection::Direct)
}

fn inspect_paths(
    ops: &Operations<'_>,
    mode: ResetMode,
    head: &str,
    target: &str,
    trial: Option<&revgrove_git::rewrite::Trial>,
    inspection: Inspection,
) -> Result<Snapshot> {
    let checkout = inspection != Inspection::Reset;
    let direct = inspection == Inspection::Direct;
    ops.checkout_stage(CheckoutStage::Scope);
    let tree = if checkout && head == target {
        BTreeMap::new()
    } else {
        delta(ops, head, Some(target), trial)?
    };
    let staged = if mode == ResetMode::Mixed {
        delta(ops, head, None, None)?
    } else {
        BTreeMap::new()
    };
    let affected = tree
        .keys()
        .chain(staged.keys())
        .cloned()
        .collect::<BTreeSet<_>>();
    ops.checkout_count(|c| c.affected = affected.len());
    ops.checkout_stage(CheckoutStage::Index);
    let index_path = ops.repo.git_dir.join("index");
    let before = if checkout {
        index_file(&index_path)?
    } else {
        None
    };
    let mut index = if direct {
        let count = ops.repo.checkout_index_count(ops.cancel)?;
        ops.checkout_count(|c| c.index_entries = count);
        Vec::new()
    } else {
        full_index(ops)?
    };
    let index_id = if checkout {
        before.map(|(id, _, _)| id)
    } else {
        match fs::symlink_metadata(&index_path) {
            Ok(_) => Some(FileIdentity::single_file(&index_path)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        }
    };
    ops.checkout_stage(CheckoutStage::Attributes);
    let mut attrs = Vec::new();
    if checkout && !tree.is_empty() {
        let (current, next) = revgrove_git::journal::parallel_reads(
            || attributes(ops, tree.keys(), None, None),
            || attributes(ops, tree.keys(), Some(target), None),
        )?;
        attrs = current;
        attrs.extend(next);
    } else if mode == ResetMode::Keep {
        // Verify both checkouts before Git status could run a configured filter.
        attrs = attributes(ops, tree.keys(), None, None)?;
        attrs.extend(attributes(ops, tree.keys(), Some(target), trial)?);
    } else if mode == ResetMode::Mixed {
        attrs = attributes(ops, staged.keys(), None, None)?;
    }
    ops.checkout_stage(CheckoutStage::Status);
    let mut status = if checkout {
        ops.repo.checkout_status(ops.cancel)?
    } else {
        ops.repo.status(ops.cancel)?
    };
    let checkout_dirty = checkout && !status.is_empty();
    if status.iter().any(Change::is_conflicted) {
        return Err(invalid("请先处理冲突"));
    }
    if checkout {
        status.retain(|entry| {
            std::iter::once(&entry.path)
                .chain(&entry.old_path)
                .any(|p| affected.contains(p))
        });
        if !status.is_empty() {
            return Err(invalid("检出会覆盖现有修改，请先提交或储藏相关文件"));
        }
        if direct && checkout_dirty {
            // The stale clean UI must fall back to a fully bound preview.
            // Never expose the compact direct-switch evidence as approval.
            ops.checkout_stage(CheckoutStage::Index);
            index = full_index(ops)?;
        }
    } else if mode == ResetMode::Keep {
        let mut check = ops.repo.command("status");
        check.args([
            "--porcelain=v1",
            "-z",
            "--ignore-submodules=none",
            "--no-renames",
            "--untracked-files=normal",
        ]);
        if !status.is_empty() || !run_operation(&mut check, None, ops.cancel)?.is_empty() {
            return Err(invalid(
                "同步文件需要干净的暂存区和工作区，请先提交、储藏或备份修改",
            ));
        }
    }
    if mode == ResetMode::Mixed
        && status
            .iter()
            .any(|c| !c.is_untracked() && c.index != ' ' && c.worktree != ' ')
    {
        return Err(invalid(
            "同一路径同时有暂存和工作区修改，请先保留仅存在暂存区的版本",
        ));
    }
    let observed = affected
        .iter()
        .chain(
            status
                .iter()
                .flat_map(|c| std::iter::once(&c.path).chain(&c.old_path)),
        )
        .collect::<BTreeSet<_>>();
    let mut checkout_pass = checkout.then(CheckoutPass::default);
    let count = observed.len();
    ops.checkout_progress(CheckoutStage::Paths, 0, count);
    let mut files = Vec::with_capacity(observed.len());
    #[cfg(windows)]
    let mut windows_names = BTreeSet::new();
    for path in observed {
        #[cfg(windows)]
        {
            if !windows_names.insert(path.to_string_lossy().to_lowercase()) {
                return Err(invalid("存在仅大小写不同的路径，无法保证 Windows 文件安全"));
            }
            for part in path.iter() {
                let text = part.to_string_lossy();
                let stem = text
                    .split('.')
                    .next()
                    .unwrap_or_default()
                    .trim_end()
                    .to_ascii_uppercase();
                if matches!(
                    stem.as_str(),
                    "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
                ) || (stem.len() == 4
                    && (stem.starts_with("COM") || stem.starts_with("LPT"))
                    && stem.as_bytes()[3].is_ascii_digit())
                {
                    return Err(invalid("目标包含 Windows 设备名，不能安全写入"));
                }
            }
        }
        let file = if let Some(pass) = &mut checkout_pass {
            ops.check_cancellation()?;
            let file = pass.capture(ops.repo, path)?;
            ops.checkout_progress(CheckoutStage::Paths, files.len() + 1, count);
            file
        } else {
            CheckedPath::capture(ops.repo, path)?
        };
        if mode == ResetMode::Keep && file.readonly {
            return Err(invalid(format!("只读文件不能覆盖 {}", path.display())));
        }
        files.push(file);
    }
    if let Some(pass) = &checkout_pass {
        ops.checkout_count(|c| {
            c.file_checks += files.len();
            c.directory_checks += pass.directory_count();
        });
    }
    let hashes = if checkout {
        ops.checkout_hashes(&files)?
    } else {
        ops.raw_file_ids(&files)?
    };
    let mut converted = Vec::new();
    let mut ids = hashes.split(|&b| b == b'\n');
    for file in &files {
        let raw = if file.file_id.is_some() {
            ids.next()
        } else {
            None
        };
        let path = &file.relative;
        match mode {
            ResetMode::Keep => {
                let entry = tree.get(path).ok_or_else(|| invalid("工作区已变化"))?;
                require_regular(entry)?;
                if checkout
                    && entry.old_mode != "000000"
                    && raw.is_some_and(|id| id != entry.old_oid.as_bytes())
                {
                    converted.push((file, entry.old_oid.as_str()));
                } else {
                    check_exact(ops, file, raw, &entry.old_mode, &entry.old_oid)?;
                }
            }
            ResetMode::Mixed => {
                if let Some(entry) = staged.get(path) {
                    require_regular(entry)?;
                    if (entry.old_mode != "000000" || entry.new_mode == "100755")
                        && entry.new_mode != "000000"
                        && entry.old_mode != entry.new_mode
                    {
                        return Err(invalid("暂存区包含文件模式修改，请先保留该修改"));
                    }
                    // Mixed may unstage a copy already present on disk. Never
                    // throw away a unique, partially staged version.
                    check_exact(ops, file, raw, &entry.new_mode, &entry.new_oid)?;
                }
            }
            ResetMode::Soft => {}
        }
    }
    if let Some(pass) = &checkout_pass {
        ops.verify_conversions(&converted)?;
        ops.checkout_progress(CheckoutStage::Recheck, 0, files.len());
        let mut after = CheckoutPass::default();
        for (n, file) in files.iter().enumerate() {
            ops.check_cancellation()?;
            if &after.capture(ops.repo, &file.relative)? != file {
                return Err(invalid("读取期间文件或父目录已被替换，请刷新"));
            }
            ops.checkout_progress(CheckoutStage::Recheck, n + 1, files.len());
        }
        ops.checkout_count(|c| {
            c.file_checks += files.len();
            c.directory_checks += after.directory_count();
        });
        if &after != pass || before != index_file(&index_path)? {
            return Err(invalid("读取期间文件、父目录或暂存区已变化，请刷新"));
        }
    } else if files
        .iter()
        .any(|f| CheckedPath::capture(ops.repo, &f.relative).as_ref() != Ok(f))
    {
        return Err(invalid("读取期间文件或父目录已被替换，请刷新"));
    }
    Ok(Snapshot {
        affected: affected.into_iter().collect(),
        checkout_dirty,
        status,
        index: index.into(),
        index_id,
        index_stamp: before.map(|(_, len, time)| (len, time)),
        checkout_pass,
        files,
        hashes,
        attrs,
    })
}

fn require_regular(entry: &Delta) -> Result<()> {
    if [&entry.old_mode, &entry.new_mode]
        .iter()
        .any(|m| !matches!(m.as_str(), "000000" | "100644" | "100755"))
    {
        return Err(invalid("涉及链接、子模块或特殊文件，不能安全写入"));
    }
    Ok(())
}

fn check_exact(
    ops: &Operations<'_>,
    file: &CheckedPath,
    raw: Option<&[u8]>,
    mode: &str,
    oid: &str,
) -> Result<()> {
    let path = &file.relative;
    if mode == "000000" {
        if raw.is_some() {
            return Err(invalid(format!(
                "路径被未跟踪或忽略文件占用 {}",
                path.display()
            )));
        }
        return Ok(());
    }
    let Some(raw) = raw else {
        return Err(invalid(format!("工作区缺少预期文件 {}", path.display())));
    };
    if raw == oid.as_bytes() {
        return Ok(());
    }
    // The on-disk bytes may legitimately have CRLF checkout conversion.
    // The attribute checks reject arbitrary filters and encoding conversion.
    let mut cmd = ops.repo.command("cat-file");
    cmd.env("GIT_NO_REPLACE_OBJECTS", "1")
        .arg("--filters")
        .arg(format!("--path={}", path.display()))
        .arg(oid);
    let expected = run_operation(&mut cmd, None, ops.cancel)?;
    let mut actual = Vec::new();
    File::open(ops.repo.root.join(path))?
        .take(expected.len() as u64 + 1)
        .read_to_end(&mut actual)?;
    if actual != expected {
        return Err(invalid(format!(
            "内容与核对版本不一致，保留现有文件 {}",
            path.display()
        )));
    }
    Ok(())
}

fn attributes<'a>(
    ops: &Operations<'_>,
    paths: impl Iterator<Item = &'a PathBuf>,
    source: Option<&str>,
    trial: Option<&revgrove_git::rewrite::Trial>,
) -> Result<Vec<u8>> {
    let mut names = Vec::new();
    let mut count = 0;
    for path in paths {
        names.extend_from_slice(path.as_os_str().as_encoded_bytes());
        names.push(0);
        count += 1;
    }
    if count == 0 {
        return Ok(Vec::new());
    }
    let mut cmd = ops.repo.command("check-attr");
    if let Some(trial) = trial {
        trial.expose_to(&mut cmd)?;
    }
    if let Some(id) = source {
        cmd.arg(format!("--source={id}"));
    }
    cmd.args(["--stdin", "-z", "filter", "working-tree-encoding", "ident"]);
    let output = run_operation(&mut cmd, Some(&names), ops.cancel)?;
    let fields = output.split(|&b| b == 0).collect::<Vec<_>>();
    if fields.len() != count * 9 + 1
        || fields
            .as_chunks::<3>()
            .0
            .iter()
            .any(|row| !matches!(row[2], b"unspecified" | b"unset"))
    {
        return Err(invalid(
            "目标使用自定义过滤器、工作区编码或标识替换，请先核对原始内容",
        ));
    }
    Ok(output)
}

fn delta(
    ops: &Operations<'_>,
    head: &str,
    target: Option<&str>,
    trial: Option<&revgrove_git::rewrite::Trial>,
) -> Result<BTreeMap<PathBuf, Delta>> {
    let mut cmd = ops.repo.command("diff");
    if let Some(trial) = trial {
        trial.expose_to(&mut cmd)?;
    }
    cmd.env("GIT_NO_REPLACE_OBJECTS", "1").args([
        "--raw",
        "--no-abbrev",
        "--no-color",
        "--no-renames",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=none",
        "-z",
    ]);
    if target.is_none() {
        cmd.arg("--cached");
    }
    cmd.arg(head).args(target).arg("--");
    let raw = run_operation(&mut cmd, None, ops.cancel)?;
    let mut fields = raw.split(|b| *b == 0);
    let mut entries = BTreeMap::new();
    while let Some(header) = fields.next().filter(|s| !s.is_empty()) {
        let meta = std::str::from_utf8(header)
            .map_err(|_| invalid("无法解析 Git 文件范围"))?
            .strip_prefix(':')
            .ok_or_else(|| invalid("无效的文件差异记录"))?;
        let mut values = meta.split(' ');
        let (Some(before), Some(after), Some(a), Some(b), Some("M" | "A" | "D" | "T"), None) = (
            values.next(),
            values.next(),
            values.next(),
            values.next(),
            values.next(),
            values.next(),
        ) else {
            return Err(invalid("包含无法安全核对的文件差异"));
        };
        let name = fields
            .next()
            .and_then(|f| std::str::from_utf8(f).ok())
            .ok_or_else(|| invalid("无法解析文件路径"))?;
        let path = Path::new(name);
        validate_relative(path)?;
        let entry = Delta {
            old_mode: before.into(),
            new_mode: after.into(),
            old_oid: a.into(),
            new_oid: b.into(),
        };
        if entries.insert(path.to_owned(), entry).is_some() {
            return Err(invalid("文件路径重复"));
        }
    }
    Ok(entries)
}
