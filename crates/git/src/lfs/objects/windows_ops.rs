use super::{
    files::{Pinned, Stamp, Temp},
    *,
};
use std::{
    fs::File,
    io::{self, Seek},
    path::Component,
};

#[derive(PartialEq, Eq)]
struct Pointer {
    oid: String,
    size: u64,
    bytes: Vec<u8>,
    index: Vec<u8>,
    attrs: Vec<u8>,
    ids: Vec<FileIdentity>,
}
type Anchors = Vec<(PathBuf, FileIdentity)>;

#[derive(PartialEq, Eq)]
pub(super) struct Evidence {
    pointer: Pointer,
    original: Option<Stamp>,
    source: Stamp,
    cache_dirs: Anchors,
}
struct Binding {
    pins: Vec<File>,
    evidence: Evidence,
    source: Pinned,
    target: PathBuf,
}

fn roots(repo: &Repository, cancel: &CancelToken) -> Result<Vec<File>> {
    cancel.check()?;
    let held = windows::storage(repo, cancel)?
        .ok_or_else(|| invalid("自定义 LFS 存储、.lfsconfig 或包含文件无法安全核对"))?;
    if repo.git().open(&repo.root, cancel)? != *repo {
        return Err(invalid("仓库或工作树 HEAD 已变化，请先刷新"));
    }
    Ok(held)
}

fn attributes(repo: &Repository, path: &Path, cancel: &CancelToken) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    for marker in [
        "index.lock",
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-apply",
        "rebase-merge",
        "sequencer",
        "BISECT_LOG",
    ] {
        if repo.git_dir.join(marker).try_exists()? {
            return Err(invalid("当前工作树正在执行其他操作，请重新核对"));
        }
    }
    // An ordinary refresh after materializing a file may cause Git itself
    // to run a configured clean command. Never select a custom program here.
    let mut policy = query(repo, "config");
    let filters = process::capture(
        policy.args([
            "--no-includes",
            "--null",
            "--get-regexp",
            r"^filter\.lfs\.(clean|smudge|process)$",
        ]),
        cancel,
        &[0, 1],
    )
    .map_err(sanitized)?;
    for row in filters.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        if !matches!(
            row,
            b"filter.lfs.clean\ngit-lfs clean -- %f"
                | b"filter.lfs.smudge\ngit-lfs smudge -- %f"
                | b"filter.lfs.process\ngit-lfs filter-process"
        ) {
            return Err(invalid("仓库使用自定义 LFS 过滤程序，仅支持只读核验"));
        }
    }
    bytes.extend_from_slice(&filters);
    for cached in [true, false] {
        let mut cmd = query(repo, "check-attr");
        if cached {
            cmd.arg("--cached");
        }
        cmd.args([
            "-z",
            "filter",
            "text",
            "ident",
            "working-tree-encoding",
            "--",
        ])
        .arg(path);
        let result = process::capture(&mut cmd, cancel, &[0]).map_err(sanitized)?;
        let fields: Vec<_> = result.split(|b| *b == 0).collect();
        if fields.len() != 13
            || fields[2] != b"lfs"
            || [5, 8, 11]
                .iter()
                .any(|&i| !matches!(fields[i], b"unset" | b"unspecified"))
        {
            return Err(invalid(
                "工作区与索引均须匹配标准 LFS 属性，且不能启用文本或编码转换",
            ));
        }
        bytes.extend_from_slice(&result);
    }
    Ok(bytes)
}

fn pointer(
    repo: &Repository,
    entry: &LfsEntry,
    write: bool,
    cancel: &CancelToken,
) -> Result<Pointer> {
    file_path(&entry.path)?;
    if !entry.indexed || entry.oid.is_none() || entry.declared_size.is_none() {
        return Err(invalid("索引中需要存在 LFS 指针"));
    }
    if entry.path.iter().any(|part| {
        [".lfsconfig", ".gitignore", ".gitattributes", ".gitmodules"]
            .iter()
            .any(|s| part.eq_ignore_ascii_case(s))
    }) {
        return Err(invalid("不能操作 Git 配置或管理文件"));
    }
    let mut ls = query(repo, "ls-files");
    ls.args(["--sparse", "-v", "--stage", "-z", "--", ".lfsconfig"])
        .arg(&entry.path);
    let index = process::capture(&mut ls, cancel, &[0]).map_err(sanitized)?;
    let pos = index
        .iter()
        .position(|b| *b == b'\t')
        .ok_or_else(|| invalid("索引中没有对应的文件"))?;
    let (metadata, name) = (&index[..pos], &index[pos + 1..]);
    let metadata = std::str::from_utf8(metadata).map_err(|_| invalid("索引元数据无效"))?;
    let parts: Vec<_> = metadata.split(' ').collect();
    let ["H", "100644" | "100755", id, "0"] = parts.as_slice() else {
        return Err(invalid("索引项目含冲突、隐藏标记或特殊文件类型"));
    };
    if !is_oid(id) || name.strip_suffix(&[0]) != Some(entry.path.as_os_str().as_encoded_bytes()) {
        return Err(invalid("路径、索引记录或 .lfsconfig 已发生变化"));
    }
    let mut size = query(repo, "cat-file");
    let len = process::capture(size.args(["-s", id]), cancel, &[0]).map_err(sanitized)?;
    if std::str::from_utf8(len.trim_ascii_end())
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .is_none_or(|n| n > POINTER_MAX)
    {
        return Err(invalid("目标不再是索引中的小型指针"));
    }
    let mut cmd = query(repo, "cat-file");
    let bytes = process::capture(cmd.args(["blob", id]), cancel, &[0]).map_err(sanitized)?;
    let (oid, size) = lfs_pointer(&bytes).ok_or_else(|| invalid("索引不再保存标准 LFS 指针"))?;
    let oid = oid.to_ascii_lowercase();
    if entry.oid.as_ref() != Some(&oid) || entry.declared_size != Some(size) {
        return Err(invalid("索引指针或对象大小已变化，请刷新"));
    }
    if write
        && bytes
            != format!(
                "version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize {size}\n"
            )
            .as_bytes()
    {
        return Err(invalid("扩展或非标准指针仅可查看，不能直接展开"));
    }
    let attrs = if write {
        attributes(repo, &entry.path, cancel)?
    } else {
        vec![]
    };
    let mut ids = vec![
        FileIdentity::read(&repo.root)?,
        FileIdentity::read(&repo.git_dir)?,
        FileIdentity::read(&repo.common_dir)?,
        FileIdentity::single_file(&repo.git_dir.join("index"))?,
        FileIdentity::single_file(&repo.common_dir.join("config"))?,
    ];
    let worktree_config = repo.git_dir.join("config.worktree");
    if worktree_config.try_exists()? {
        ids.push(FileIdentity::single_file(&worktree_config)?);
    }
    Ok(Pointer {
        oid,
        size,
        bytes,
        index,
        attrs,
        ids,
    })
}
fn cache_path(repo: &Repository, oid: &str) -> PathBuf {
    repo.common_dir
        .join("lfs/objects")
        .join(&oid[..2])
        .join(&oid[2..4])
        .join(oid)
}
fn cache_dirs(repo: &Repository, oid: &str, create: bool, held: &mut Vec<File>) -> Result<Anchors> {
    let mut path = repo.common_dir.clone();
    let mut result = vec![];
    for part in ["lfs", "objects", &oid[..2], &oid[2..4]] {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if !create {
                    break;
                }
                fs::create_dir(&path)?;
            }
            Err(e) => return Err(e.into()),
            Ok(_) => {}
        }
        held.extend(windows::pin(&path).map_err(|_| invalid("LFS 存储目录包含链接或不可用路径"))?);
        result.push((path.clone(), FileIdentity::read(&path)?));
    }
    Ok(result)
}

fn inspect(
    path: &Path,
    pointer: &Pointer,
    working: bool,
    cancel: &CancelToken,
) -> Result<LfsIntegrity> {
    let mut pinned = match Pinned::open(path) {
        Ok(Some(p)) => p,
        Ok(None) => return Ok(LfsIntegrity::Missing),
        Err(_) => return Ok(LfsIntegrity::Unavailable),
    };
    if working && pinned.matches_pointer(&pointer.bytes)? {
        return Ok(LfsIntegrity::Pointer);
    }
    if pinned.stamp.len != pointer.size {
        return Ok(LfsIntegrity::SizeMismatch);
    }
    pinned.file.rewind()?;
    if stream::verified(
        &mut pinned.file,
        None,
        &pointer.oid,
        pointer.size,
        cancel,
        |_| {},
    )? {
        Ok(LfsIntegrity::Verified)
    } else {
        Ok(LfsIntegrity::DigestMismatch)
    }
}

pub(super) fn review(
    repo: &Repository,
    entry: &LfsEntry,
    cancel: &CancelToken,
) -> Result<LfsReview> {
    let _roots = roots(repo, cancel)?;
    let data = pointer(repo, entry, false, cancel)?;
    let cache = inspect(&cache_path(repo, &data.oid), &data, false, cancel)?;
    let working = inspect(&repo.root.join(&entry.path), &data, true, cancel)?;
    let mut cmd = query(repo, "config");
    let keys = process::capture(
        cmd.args([
            "--no-includes",
            "--name-only",
            "--null",
            "--get-regexp",
            r"^(remote\..*\.(url|lfsurl|lfspushurl)|lfs\.(url|pushurl))$",
        ]),
        cancel,
        &[0, 1],
    )
    .map_err(sanitized)?;
    let mut remote_urls = 0;
    let mut custom_endpoint = false;
    for row in keys.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        if row.starts_with(b"remote.") && row.ends_with(b".url") {
            remote_urls += 1;
        } else {
            custom_endpoint = true;
        }
    }
    if pointer(repo, entry, false, cancel)? != data {
        return Err(invalid("核对期间索引发生变化，请刷新"));
    }
    Ok(LfsReview {
        cache,
        working,
        remote_urls,
        custom_endpoint,
    })
}

fn source_name(path: &Path) -> Result<()> {
    if !windows::local(path) {
        return Err(invalid("请输入明确的本机文件绝对路径"));
    }
    for part in path.components() {
        if let Component::Normal(name) = part
            && !name.eq_ignore_ascii_case(".git")
        {
            file_path(Path::new(name))?;
        }
    }
    Ok(())
}
fn bind(
    repo: &Repository,
    entry: &LfsEntry,
    action: &LfsObjectAction,
    cancel: &CancelToken,
) -> Result<Binding> {
    let mut pins = roots(repo, cancel)?;
    let pointer = pointer(repo, entry, true, cancel)?;
    let cache = cache_path(repo, &pointer.oid);
    let cache_dirs = cache_dirs(repo, &pointer.oid, false, &mut pins)?;
    let (source, target, original) = match action {
        LfsObjectAction::Import(path) => {
            source_name(path)?;
            if Pinned::open(&cache)?.is_some() {
                return Err(invalid("同名缓存已存在，请先核对。不会覆盖或删除已有对象"));
            }
            (path.clone(), cache, None)
        }
        LfsObjectAction::Materialize => {
            let target = repo.root.join(&entry.path);
            pins.extend(windows::pin(
                target.parent().ok_or_else(|| invalid("缺少工作树目录"))?,
            )?);
            let mut current = Pinned::open(&target)?
                .ok_or_else(|| invalid("工作区没有原始指针，不能覆盖缺失状态"))?;
            if current.stamp.readonly || !current.matches_pointer(&pointer.bytes)? {
                return Err(invalid(
                    "工作区文件已改动、只读或与索引指针不完全一致，已保留原文件",
                ));
            }
            (cache, target, Some(current.stamp))
        }
    };
    let source = Pinned::open(&source)?
        .ok_or_else(|| invalid("本机没有可读对象，请核对来源或先补入缺失对象"))?;
    if source.stamp.len != pointer.size {
        return Err(invalid("对象长度不符，未修改任何文件"));
    }
    let evidence = Evidence {
        pointer,
        source: source.stamp,
        original,
        cache_dirs,
    };
    Ok(Binding {
        pins,
        evidence,
        source,
        target,
    })
}

pub(super) fn preview(
    repo: &Repository,
    entry: &LfsEntry,
    action: LfsObjectAction,
    cancel: &CancelToken,
) -> Result<LfsObjectPlan> {
    let mut binding = bind(repo, entry, &action, cancel)?;
    let pointer = &binding.evidence.pointer;
    if !stream::verified(
        &mut binding.source.file,
        None,
        &pointer.oid,
        pointer.size,
        cancel,
        |_| {},
    )? {
        return Err(invalid("对象 SHA-256 与指针不符，未修改任何文件"));
    }
    let effect=match &action{
        LfsObjectAction::Import(path)=>format!("从本机文件 {} 补入缺失对象。\n只在共享 LFS 缓存中新建该对象，不改工作区文件。",path.display()),
        LfsObjectAction::Materialize=>"仅将当前工作树中与索引完全一致的指针展开为本机实体，不更改其他工作树。没有可用的 LFS 清理过滤器时，Git 可能将实体显示为本地修改，请勿直接暂存。".to_owned(),
    };
    let summary = format!(
        "{}\n{effect}\n已核实 {} 字节，SHA-256 {}\n不会联网、启用过滤器、修改索引或删除缓存。",
        entry.path.display(),
        pointer.size,
        pointer.oid
    );
    Ok(LfsObjectPlan {
        owner: repo.clone(),
        entry: entry.clone(),
        evidence: binding.evidence,
        action,
        summary,
    })
}

pub(super) fn apply(
    repo: &Repository,
    plan: &LfsObjectPlan,
    cancel: &CancelToken,
    mut progress: impl FnMut(SyncProgress),
) -> Result<String> {
    progress(SyncProgress::new(SyncStage::Checking));
    if repo != &plan.owner {
        return Err(invalid("LFS 预览不属于当前工作树"));
    }
    let mut binding = bind(repo, &plan.entry, &plan.action, cancel)?;
    if binding.evidence != plan.evidence {
        return Err(invalid("对象、指针、文件或目录已变化，请重新预览"));
    }
    let expected = &plan.evidence.pointer;
    cancel.check()?;
    if matches!(plan.action, LfsObjectAction::Import(_)) {
        cache_dirs(repo, &expected.oid, true, &mut binding.pins)?;
    }
    let folder = binding
        .target
        .parent()
        .ok_or_else(|| invalid("缺少目标父目录"))?;
    let mut output = Temp::create(folder)?;
    if !stream::verified(
        &mut binding.source.file,
        Some(&mut output.file),
        &expected.oid,
        expected.size,
        cancel,
        |percent| {
            progress(SyncProgress {
                stage: SyncStage::Updating,
                percent: Some(percent),
            });
        },
    )? {
        return Err(invalid("复制时校验失败，未替换指针或缓存"));
    }
    let _roots = roots(repo, cancel)?;
    if pointer(repo, &plan.entry, true, cancel)? != *expected
        || repo.git_dir.join("index.lock").try_exists()?
    {
        return Err(invalid("复制期间索引、属性或配置已发生变化"));
    }
    cancel.check()?;
    let msg = if let Some(original) = plan.evidence.original {
        let mut file = Pinned::open(&binding.target)?.ok_or_else(|| invalid("原指针已被移除"))?;
        if file.stamp != original || !file.matches_pointer(&expected.bytes)? {
            return Err(invalid("工作区指针在复制期间已改变，保留用户文件"));
        }
        drop(file);
        output.materialize(&binding.target, original, &expected.bytes)?;
        "已从本机对象展开该文件，索引仍是指针，请核对工作区"
    } else {
        output.cache(&binding.target)?;
        "已补入并校验本机对象。工作区未变，可另行预览展开"
    };
    progress(SyncProgress::new(SyncStage::Complete));
    Ok(msg.into())
}
