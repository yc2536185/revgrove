use super::{Operations, invalid};
use crate::protected_path::validate_relative;
use revgrove_git::{Result, run_operation};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct IndexEntry {
    pub oid: String,
    pub executable: bool,
}

impl IndexEntry {
    /// Reproduce Git's checkout-side line endings. Arbitrary external
    /// smudge filters are excluded by the attribute check below.
    pub(super) fn checkout_bytes(&self, ops: &Operations<'_>, path: &Path) -> Result<Vec<u8>> {
        let mut cmd = ops.repo.command("cat-file");
        let name = path
            .to_str()
            .ok_or_else(|| invalid("路径无法按 UTF-8 表达"))?;
        cmd.arg("--filters")
            .arg(format!("--path={name}"))
            .arg(&self.oid);
        run_operation(&mut cmd, None, ops.cancel)
    }
}

pub(super) fn entries(
    ops: &Operations<'_>,
    paths: &[PathBuf],
) -> Result<BTreeMap<PathBuf, IndexEntry>> {
    let result = inspect_entries(ops, paths)?;
    if result.len() != paths.len() {
        return Err(invalid("索引中缺少选定文件，不能丢弃未跟踪文件"));
    }
    Ok(result)
}

/// Patches may create ordinary files that do not exist in the index yet.
pub(super) fn inspect_entries(
    ops: &Operations<'_>,
    paths: &[PathBuf],
) -> Result<BTreeMap<PathBuf, IndexEntry>> {
    let mut input = Vec::new();
    let mut requested = BTreeSet::new();
    for path in paths {
        validate_relative(path)?;
        let name = path.to_str().ok_or_else(|| invalid("无效的文件路径"))?;
        if !requested.insert(name.as_bytes()) {
            return Err(invalid("恢复点中存在重复的路径"));
        }
        input.extend_from_slice(name.as_bytes());
        input.push(0);
    }
    let mut attrs = ops.repo.command("check-attr");
    attrs.args(["--stdin", "-z", "filter", "working-tree-encoding", "ident"]);
    let raw = run_operation(&mut attrs, Some(&input), ops.cancel)?;
    let fields: Vec<_> = raw.split(|b| *b == 0).collect();
    if fields.len() != paths.len() * 9 + 1
        || !fields
            .as_chunks::<3>()
            .0
            .iter()
            .all(|row| matches!(row[2], b"unset" | b"unspecified"))
    {
        return Err(invalid(
            "文件使用过滤器、编码转换或标识替换，无法安全保证原始字节",
        ));
    }

    let mut cmd = ops.repo.command("ls-files");
    cmd.args(["--stage", "-v", "-z"]);
    let raw = run_operation(&mut cmd, None, ops.cancel)?;
    let mut result = BTreeMap::new();
    for row in raw.split(|b| *b == 0).filter(|s| !s.is_empty()) {
        let tab = row
            .iter()
            .position(|b| *b == b'\t')
            .ok_or_else(|| invalid("索引记录不完整"))?;
        let name = &row[tab + 1..];
        if !requested.contains(name) {
            continue;
        }
        let fields: Vec<_> = row[..tab].split(|b| *b == b' ').collect();
        let [b"H", mode @ (b"100644" | b"100755"), oid, b"0"] = fields.as_slice() else {
            return Err(invalid("目标不是普通文件或其修改可能被索引标记隐藏"));
        };
        if !matches!(oid.len(), 40 | 64) || !oid.iter().all(u8::is_ascii_hexdigit) {
            return Err(invalid("暂存对象 ID 无效"));
        }
        let name = std::str::from_utf8(name).map_err(|_| invalid("未知文件名编码"))?;
        result.insert(
            PathBuf::from(name),
            IndexEntry {
                oid: String::from_utf8_lossy(oid).into_owned(),
                executable: *mode == b"100755",
            },
        );
    }
    Ok(result)
}
