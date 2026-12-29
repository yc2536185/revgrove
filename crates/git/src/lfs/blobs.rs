//! Query all index object sizes in one process, then read
//! only blobs small enough to be LFS pointers, without filters or fetching.
use super::{
    BTreeMap, BTreeSet, CancelToken, POINTER_MAX, Repository, Result, invalid, lfs_pointer, query,
    run_operation, sanitized,
};

#[derive(Default)]
pub(super) struct Metadata {
    pub sizes: BTreeMap<String, u64>,
    pub pointers: BTreeMap<String, (String, u64)>,
}

fn batch(repo: &Repository, option: &str, ids: &[&str], cancel: &CancelToken) -> Result<Vec<u8>> {
    let mut input = ids.join("\n").into_bytes();
    input.push(b'\n');
    let mut cmd = query(repo, "cat-file");
    cmd.arg(option);
    run_operation(&mut cmd, Some(&input), cancel).map_err(sanitized)
}

fn header(input: &mut &[u8], expected: &str) -> Result<Option<u64>> {
    let index = input
        .iter()
        .position(|b| *b == b'\n')
        .ok_or_else(|| invalid("对象头不完整"))?;
    let text = crate::line(&input[..index])?;
    *input = &input[index + 1..];
    let mut parts = text.split_ascii_whitespace();
    if parts.next() != Some(expected) {
        return Err(invalid("对象顺序已变化"));
    }
    match parts.next() {
        Some("missing") => Ok(None),
        Some("blob") => parts
            .next()
            .and_then(|n| n.parse().ok())
            .map(Some)
            .ok_or_else(|| invalid("对象大小无效")),
        _ => Err(invalid("索引引用的对象不是普通文件")),
    }
}

pub(super) fn read(
    repo: &Repository,
    input: BTreeSet<&str>,
    cancel: &CancelToken,
) -> Result<Metadata> {
    let mut result = Metadata::default();
    if input.is_empty() {
        return Ok(result);
    }
    let all: Vec<_> = input.into_iter().collect();
    let check = batch(repo, "--batch-check", &all, cancel)?;
    let mut remaining = check.as_slice();
    let mut small = Vec::new();
    for oid in all {
        cancel.check()?;
        if let Some(n) = header(&mut remaining, oid)? {
            result.sizes.insert(oid.to_owned(), n);
            if (120..=POINTER_MAX).contains(&n) {
                small.push(oid);
            }
        }
    }
    if !remaining.is_empty() {
        return Err(invalid("对象大小列表有多余记录"));
    }
    for group in small.chunks(4096) {
        let data = batch(repo, "--batch", group, cancel)?;
        let mut remaining = data.as_slice();
        for &oid in group {
            cancel.check()?;
            let Some(size) = header(&mut remaining, oid)? else {
                result.sizes.remove(oid);
                continue;
            };
            if size > POINTER_MAX || size != result.sizes[oid] {
                return Err(invalid("读取时对象大小发生变化"));
            }
            let (raw, rest) = remaining
                .split_at_checked(size as usize)
                .ok_or_else(|| invalid("LFS 指针已截断"))?;
            remaining = rest
                .strip_prefix(b"\n")
                .ok_or_else(|| invalid("对象结束标记缺失"))?;
            if let Some((sha, len)) = lfs_pointer(raw) {
                result
                    .pointers
                    .insert(oid.to_owned(), (sha.to_ascii_lowercase(), len));
            }
        }
        if !remaining.is_empty() {
            return Err(invalid("对象数据有多余内容"));
        }
    }
    Ok(result)
}
