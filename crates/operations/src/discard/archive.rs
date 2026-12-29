//! Self-contained local recovery records. No object is added to the Git
//! database. The digest in the directory name detects accidental corruption.
use super::checkout::IndexEntry;
use super::{Edits, FILE_LIMIT, Operations, RECORD_LIMIT, RecoveryPoint, invalid};
use crate::protected_path::validate_relative;
use revgrove_git::{FileIdentity, Result, run_operation};
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

const MAGIC: &[u8] = b"SGREC\0\x01";
const PAYLOAD: &str = "contents.bin";
const CREATED: &str = "created.bin";

pub(super) struct StoredImage {
    pub path: PathBuf,
    pub index: IndexEntry,
    pub expected_id: Option<[u8; 24]>,
    pub before: Option<Arc<[u8]>>,
    pub after: Arc<[u8]>,
}

pub(super) fn save(ops: &Operations<'_>, edits: &Edits, root: &Path) -> Result<RecoveryPoint> {
    storage_directory(ops, root, true)?;
    let mut data = Vec::new();
    data.extend_from_slice(MAGIC);
    for id in edits.ids {
        data.extend_from_slice(&id.to_bytes());
    }
    field(
        &mut data,
        edits.repo.head.as_deref().unwrap_or_default().as_bytes(),
    )?;
    field(
        &mut data,
        edits.repo.branch.as_deref().unwrap_or_default().as_bytes(),
    )?;
    for image in &edits.files {
        let path = image
            .state
            .relative
            .to_str()
            .ok_or_else(|| invalid("不能保存此文件路径"))?;
        field(&mut data, path.as_bytes())?;
        field(&mut data, image.index.oid.as_bytes())?;
        data.push(u8::from(image.index.executable));
        match (&image.before, image.state.file_id) {
            (Some(bytes), Some(id)) => {
                data.push(1);
                data.extend_from_slice(&id.to_bytes());
                field(&mut data, bytes)?;
            }
            (None, None) => data.push(0),
            _ => return Err(invalid("文件身份与预览内容不一致")),
        }
        field(&mut data, &image.after)?;
    }
    let id = digest(ops, &data)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| invalid("系统时间无效"))?;
    let directory = root.join(format!("sg-recovery-{}-{id}", stamp.as_nanos()));
    private_dir(&directory)?;
    let file = directory.join(PAYLOAD);
    let mut handle = File::create_new(&file)?;
    handle.write_all(&data)?;
    handle.sync_all()?;
    drop(handle);
    // A successful write alone does not prove we can read the point back.
    if read_payload(&directory, PAYLOAD)? != data {
        return Err(invalid("恢复点回读校验失败，已取消丢弃"));
    }
    Ok(RecoveryPoint {
        directory_id: FileIdentity::read(&directory)?,
        summary: format!(
            "已丢弃选中的工作区改动，恢复点保存在 {}",
            directory.display()
        ),
        directory,
    })
}

/// Previously deleted tracked files acquire identities only once recreated.
/// Record those IDs while the handles are still open. An identically named
/// copy must never be removed while trying to undo that recreation.
pub(super) fn save_created(
    ops: &Operations<'_>,
    point: &RecoveryPoint,
    ids: &[FileIdentity],
) -> Result<()> {
    if point.directory_id != FileIdentity::read(&point.directory)? {
        return Err(invalid("恢复点目录已经变化"));
    }
    if ids.is_empty() {
        return Ok(());
    }
    let mut data = Vec::with_capacity(ids.len() * 24 + 64);
    for id in ids {
        data.extend_from_slice(&id.to_bytes());
    }
    let checksum = digest(ops, &data)?;
    data.extend_from_slice(checksum.as_bytes());
    let mut file = File::create_new(point.directory.join(CREATED))?;
    file.write_all(&data)?;
    file.sync_all()?;
    drop(file);
    if read_payload(&point.directory, CREATED)? != data {
        return Err(invalid("无法核对新建文件的身份记录"));
    }
    Ok(())
}

pub(super) fn load(ops: &Operations<'_>, point: &Path) -> Result<Vec<StoredImage>> {
    storage_directory(ops, point, false)?;
    let (stamp, expected) = point
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_prefix("sg-recovery-"))
        .and_then(|s| s.split_once('-'))
        .ok_or_else(|| invalid("请选择由本应用生成的恢复点目录"))?;
    if stamp.parse::<u128>().is_err() || !matches!(expected.len(), 40 | 64) {
        return Err(invalid("恢复点名称不完整"));
    }
    let bytes = read_payload(point, PAYLOAD)?;
    if digest(ops, &bytes)? != expected {
        return Err(invalid("恢复点的完整性校验失败"));
    }
    let mut source = Decoder(&bytes);
    if source.take(MAGIC.len())? != MAGIC {
        return Err(invalid("无法识别恢复点格式"));
    }
    for id in ops.checkout_ids()? {
        if source.take(24)? != id.to_bytes() {
            return Err(invalid("恢复点属于其他工作树"));
        }
    }
    if source.text()? != ops.repo.head.as_deref().unwrap_or_default()
        || source.text()? != ops.repo.branch.as_deref().unwrap_or_default()
    {
        return Err(invalid("恢复点创建后 HEAD 或分支已经变化"));
    }
    let mut records = Vec::new();
    while !source.0.is_empty() {
        let path = PathBuf::from(source.text()?);
        validate_relative(&path)?;
        let oid = source.text()?.to_owned();
        if !matches!(oid.len(), 40 | 64) || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid("恢复点的索引对象 ID 无效"));
        }
        let executable = source.flag()?;
        let (before_id, before) = if source.flag()? {
            let id: [u8; 24] = source
                .take(24)?
                .try_into()
                .map_err(|_| invalid("文件身份无效"))?;
            (Some(id), Some(Arc::from(source.field()?)))
        } else {
            (None, None)
        };
        let after = Arc::from(source.field()?);
        records.push(StoredImage {
            path,
            index: IndexEntry { oid, executable },
            expected_id: before_id,
            before,
            after,
        });
    }
    if records.is_empty() {
        return Err(invalid("空恢复点"));
    }
    let count = records.iter().filter(|r| r.before.is_none()).count();
    if count != 0 {
        let bytes = read_payload(point, CREATED)?;
        let (ids, checksum) = bytes
            .split_at_checked(24 * count)
            .ok_or_else(|| invalid("恢复点缺少新建文件身份"))?;
        if checksum != digest(ops, ids)?.as_bytes() {
            return Err(invalid("恢复点中的文件身份校验不一致"));
        }
        for (record, id) in records
            .iter_mut()
            .filter(|r| r.before.is_none())
            .zip(ids.as_chunks::<24>().0)
        {
            record.expected_id = Some(*id);
        }
    }
    Ok(records)
}

fn read_payload(directory: &Path, name: &str) -> Result<Vec<u8>> {
    let path = directory.join(name);
    let expected = FileIdentity::single_file(&path)?;
    let file = File::open(path)?;
    if FileIdentity::opened_file(&file)? != expected {
        return Err(invalid("恢复点文件已被替换"));
    }
    let mut bytes = Vec::new();
    file.take(RECORD_LIMIT as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > RECORD_LIMIT {
        return Err(invalid("恢复点超过读取上限"));
    }
    Ok(bytes)
}

pub(super) fn digest(ops: &Operations<'_>, bytes: &[u8]) -> Result<String> {
    let mut cmd = ops.repo.command("hash-object");
    cmd.args(["--no-filters", "--stdin"]);
    let id = run_operation(&mut cmd, Some(bytes), ops.cancel)?;
    let name = id.trim_ascii_end();
    if !matches!(name.len(), 40 | 64) || !name.iter().all(u8::is_ascii_hexdigit) {
        return Err(invalid("Git 无法计算恢复点校验值"));
    }
    Ok(String::from_utf8_lossy(name).into_owned())
}

pub(super) fn private_dir(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(path)?;
    }
    #[cfg(not(unix))]
    fs::create_dir(path)?;
    Ok(())
}

/// Only a caller-provided absolute directory is allowed. Validate existing
/// ancestors before creating missing folders, including links and junctions.
pub(super) fn storage_directory(ops: &Operations<'_>, dir: &Path, create: bool) -> Result<()> {
    if !dir.is_absolute()
        || dir.components().any(|part| {
            part == Component::ParentDir || part.as_os_str().eq_ignore_ascii_case(".git")
        })
    {
        return Err(invalid("恢复目录必须是工作树和 Git 管理目录之外的绝对路径"));
    }
    let mut existing = dir;
    let mut missing = Vec::new();
    loop {
        match fs::symlink_metadata(existing) {
            Ok(meta) if meta.is_dir() => break,
            Err(e) if create && e.kind() == ErrorKind::NotFound => {
                missing.push(existing);
                existing = existing
                    .parent()
                    .ok_or_else(|| invalid("恢复目录缺少父目录"))?;
            }
            _ => return Err(invalid("恢复点目录不存在或不可用")),
        }
    }
    for ancestor in existing.ancestors() {
        FileIdentity::read(ancestor).map_err(|_| invalid("恢复目录中有链接或不可访问的路径"))?;
    }
    let resolved = existing.canonicalize()?;
    let trees = ops.repo.worktrees(ops.cancel)?;
    for root in trees
        .iter()
        .map(|t| &t.path)
        .chain([&ops.repo.common_dir, &ops.repo.git_dir])
    {
        if dir.starts_with(root)
            || (root.try_exists()? && resolved.starts_with(root.canonicalize()?))
        {
            return Err(invalid("请勿将恢复点保存在仓库或关联工作树内"));
        }
    }
    for folder in missing.into_iter().rev() {
        private_dir(folder)?;
    }
    Ok(())
}

pub(super) fn field(target: &mut Vec<u8>, bytes: &[u8]) -> Result<()> {
    if bytes.len() > FILE_LIMIT || target.len() + bytes.len() + 4 > RECORD_LIMIT {
        return Err(invalid("恢复点超过 128 MiB，请分批处理"));
    }
    target.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    target.extend_from_slice(bytes);
    Ok(())
}

pub(super) struct Decoder<'a>(pub(super) &'a [u8]);

impl<'a> Decoder<'a> {
    pub(super) fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (field, rest) = self
            .0
            .split_at_checked(n)
            .ok_or_else(|| invalid("恢复点记录被截断"))?;
        self.0 = rest;
        Ok(field)
    }

    fn field(&mut self) -> Result<&'a [u8]> {
        let size = u32::from_le_bytes(
            self.take(4)?
                .try_into()
                .map_err(|_| invalid("无效的恢复点长度"))?,
        ) as usize;
        if size > FILE_LIMIT {
            return Err(invalid("恢复点记录超过单文件上限"));
        }
        self.take(size)
    }

    pub(super) fn text(&mut self) -> Result<&'a str> {
        std::str::from_utf8(self.field()?).map_err(|_| invalid("恢复点文本不是有效的 UTF-8"))
    }

    fn flag(&mut self) -> Result<bool> {
        match self.take(1)? {
            [0] => Ok(false),
            [1] => Ok(true),
            _ => Err(invalid("恢复点标记无效")),
        }
    }
}
