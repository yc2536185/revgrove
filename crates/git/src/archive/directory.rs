//! Read just the central directory of the ZIP we generated. Counting ls-tree
//! entries would include files excluded by committed export-ignore rules.
use super::*;
use std::collections::HashSet;

fn malformed() -> Error {
    Error::invalid("ZIP 目录或固定提交 ID 不匹配")
}

fn u16_at(bytes: &[u8], offset: usize) -> usize {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap()) as usize
}

fn u32_at(bytes: &[u8], offset: usize) -> u64 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) as u64
}

pub(super) fn inspect(
    file: &mut (impl Read + Seek),
    bytes: u64,
    commit: &str,
    scope: &str,
    cancel: &CancelToken,
) -> Result<ArchiveStats> {
    let tail_size = 22 + commit.len();
    let end = bytes.checked_sub(tail_size as u64).ok_or_else(malformed)?;
    let mut tail = vec![0; tail_size];
    file.seek(SeekFrom::Start(end))?;
    file.read_exact(&mut tail)?;
    let count = u16_at(&tail, 10);
    if tail[..8] != *b"PK\x05\x06\0\0\0\0"
        || u16_at(&tail, 8) != count
        || u16_at(&tail, 20) != commit.len()
        || &tail[22..] != commit.as_bytes()
    {
        return Err(malformed());
    }
    let size = u32_at(&tail, 12);
    let offset = u32_at(&tail, 16);
    if size > 16 * 1024 * 1024 || count >= 65535 {
        return Err(Error::new(
            ErrorKind::OutputLimit,
            "ZIP 超过 65,534 项或目录记录超过 16 MiB，请缩小范围",
        ));
    }
    if offset + size != end {
        return Err(malformed());
    }
    let mut raw = vec![0; size as usize];
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(&mut raw)?;
    let mut rest = raw.as_slice();
    let mut stats = ArchiveStats {
        bytes,
        ..Default::default()
    };
    let mut names = HashSet::new();
    let prefix = format!("{scope}/");
    for _ in 0..count {
        cancel.check()?;
        // A classic central directory record has a 46-byte fixed part,
        // followed by variable-length name, extra data and comment.
        let header = rest.get(..46).ok_or_else(malformed)?;
        if header[..4] != *b"PK\x01\x02" || u32_at(header, 42) >= offset {
            return Err(malformed());
        }
        let name_end = 46 + u16_at(header, 28);
        let next = name_end + u16_at(header, 30) + u16_at(header, 32);
        let name = std::str::from_utf8(rest.get(46..name_end).ok_or_else(malformed)?)
            .map_err(|_| invalid("ZIP 包含非 UTF-8 路径"))?;
        rest = rest.get(next..).ok_or_else(malformed)?;
        let folder = name.ends_with('/');
        if !scope.is_empty() && !name.starts_with(&prefix) && !(folder && prefix.starts_with(name))
        {
            return Err(malformed());
        }
        let path = name.strip_suffix('/').unwrap_or(name);
        if !path.split('/').all(safe_component) || !names.insert(path.to_lowercase()) {
            return Err(invalid(
                "归档包含不兼容的 Windows 路径或重名条目，请缩小范围",
            ));
        }
        if folder {
            stats.directories += 1;
        } else if u32_at(header, 38) >> 28 == 0xa {
            stats.symlinks += 1;
        } else {
            stats.files += 1;
        }
    }
    if !rest.is_empty() {
        return Err(malformed());
    }
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_short_or_corrupt_directory_before_counting_entries() {
        let id = "a".repeat(40);
        let cancel = CancelToken::new();
        for len in 0..=80 {
            let mut data = io::Cursor::new(vec![0; len]);
            assert!(inspect(&mut data, len as u64, &id, "", &cancel).is_err());
        }
        let mut zip = b"PK\x05\x06".to_vec();
        zip.resize(22, 0);
        zip[20] = 40;
        zip.extend_from_slice(id.as_bytes());
        let mut data = io::Cursor::new(zip.clone());
        assert!(inspect(&mut data, 62, &id, "", &cancel).is_ok());
        assert!(inspect(&mut data, 62, &"b".repeat(40), "", &cancel).is_err());
        zip[8] = 1;
        zip[10] = 1;
        assert!(inspect(&mut io::Cursor::new(zip), 62, &id, "", &cancel).is_err());
    }
}
