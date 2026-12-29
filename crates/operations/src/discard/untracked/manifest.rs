use super::*;

const MAGIC: &[u8] = b"SG-MOVED-1\0";
const NAME: &str = "untracked.bin";
const MAX: usize = 2 * 1024 * 1024;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Entry {
    pub relative: PathBuf,
    pub parent: [u8; 24],
    pub file: [u8; 24],
    pub bytes: u64,
    pub digest: String,
}

pub(super) fn encode(ids: [FileIdentity; 3], entries: &[Entry]) -> Result<Vec<u8>> {
    let mut bytes = MAGIC.to_vec();
    for id in ids {
        bytes.extend_from_slice(&id.to_bytes());
    }
    for item in entries {
        archive::field(&mut bytes, guard::file_name(&item.relative)?.as_bytes())?;
        bytes.extend_from_slice(&item.parent);
        bytes.extend_from_slice(&item.file);
        bytes.extend_from_slice(&item.bytes.to_le_bytes());
        archive::field(&mut bytes, item.digest.as_bytes())?;
    }
    if bytes.len() > MAX {
        return Err(invalid("移出清单过大，请分批处理"));
    }
    Ok(bytes)
}

fn read(point: &Path, held: &mut Vec<File>) -> Result<(Vec<u8>, FileIdentity)> {
    let (mut file, id) = FileIdentity::lock_local_file(&point.join(NAME))
        .map_err(|_| invalid("无法安全读取移出清单，已保留所有文件"))?;
    let mut bytes = vec![];
    (&mut file).take(MAX as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > MAX {
        return Err(invalid("恢复点清单超过读取上限"));
    }
    held.push(file);
    Ok((bytes, id))
}

pub(super) fn save(point: &Path, bytes: &[u8], held: &mut Vec<File>) -> Result<()> {
    let mut file = File::create_new(point.join(NAME))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    if read(point, held)?.0 != bytes {
        return Err(invalid("恢复点清单回读不符，未移出文件"));
    }
    Ok(())
}

pub(super) fn load(
    ops: &Operations<'_>,
    ids: [FileIdentity; 3],
    point: &Path,
    held: &mut Vec<File>,
) -> Result<(Vec<Entry>, FileIdentity)> {
    let (stamp, expected) = point
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_prefix(PREFIX))
        .and_then(|value| value.split_once('-'))
        .ok_or_else(changed)?;
    if stamp.parse::<u128>().is_err() || !matches!(expected.len(), 40 | 64) {
        return Err(invalid("未跟踪文件恢复点名称无效"));
    }
    let (bytes, id) = read(point, held)?;
    if archive::digest(ops, &bytes)? != expected {
        return Err(invalid("恢复点清单校验失败，请核对保留的文件"));
    }
    let mut decoder = archive::Decoder(&bytes);
    if decoder.take(MAGIC.len())? != MAGIC {
        return Err(invalid("不是未跟踪文件恢复点"));
    }
    for current in ids {
        if decoder.take(24)? != current.to_bytes() {
            return Err(invalid("该恢复点属于另一工作树或原工作树身份已变化"));
        }
    }
    let mut entries = Vec::new();
    while !decoder.0.is_empty() {
        if entries.len() >= LIMIT {
            return Err(invalid("恢复点包含过多文件"));
        }
        let relative = PathBuf::from(decoder.text()?);
        guard::file_name(&relative)?;
        let parent = decoder.take(24)?.try_into().map_err(|_| changed())?;
        let file = decoder.take(24)?.try_into().map_err(|_| changed())?;
        let bytes = u64::from_le_bytes(decoder.take(8)?.try_into().map_err(|_| changed())?);
        let digest = decoder.text()?.to_owned();
        entries.push(Entry {
            relative,
            parent,
            file,
            bytes,
            digest,
        });
    }
    if encode(ids, &entries)? != bytes {
        return Err(changed());
    }
    Ok((entries, id))
}
