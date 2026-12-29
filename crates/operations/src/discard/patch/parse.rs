//! Independent checks on unstripped headers and on Git's own path list.
//! Never derive write paths from a lossy conversion, a display row or a
//! rename heuristic. A complete binary patch needs reverse data as well.

use super::{FILE_LIMIT, Operations, PatchChange, PatchFile, RECORD_LIMIT, invalid};
use crate::protected_path::validate_relative;
use revgrove_diff::{DiffDocument, LineKind};
use revgrove_git::Result;
use std::{collections::BTreeSet, path::PathBuf};

const MAX_LINES: usize = 500_000;
const MAX_FILES: usize = 1024;

#[derive(Default)]
struct Header {
    git: Option<usize>,
    old: Option<usize>,
    new: Option<usize>,
    action: Option<PatchChange>,
    binary_blocks: usize,
    binary: bool,
    body: bool,
}

pub(super) fn safe_path(name: &str) -> Result<PathBuf> {
    if name.is_empty()
        || name.len() > 8192
        || name.chars().any(char::is_control)
        || name.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
    {
        return Err(invalid("补丁路径含不安全的字符"));
    }
    for part in name.split('/') {
        let lower = part.to_ascii_lowercase();
        let stem = lower.split('.').next().unwrap_or_default().trim_end();
        if matches!(
            lower.as_str(),
            "" | "." | ".." | ".git" | "git~1" | ".gitmodules" | ".gitattributes"
        ) || lower.ends_with([' ', '.'])
            || matches!(stem, "con" | "prn" | "aux" | "nul" | "conin$" | "conout$")
            || stem
                .strip_prefix("com")
                .or_else(|| stem.strip_prefix("lpt"))
                .is_some_and(|suffix| {
                    matches!(
                        suffix,
                        "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                    )
                })
        {
            return Err(invalid(
                "补丁不能写入父目录、Git 管理文件、属性配置或设备名",
            ));
        }
    }
    let path = PathBuf::from(name);
    validate_relative(&path)?;
    Ok(path)
}

// C-quoted Git paths use octal byte escapes for non-ASCII names. Other
// escapes represent characters disallowed by the portable path policy.
fn quoted_path(input: &[u8]) -> Result<(Vec<u8>, &[u8])> {
    let mut value = Vec::new();
    let mut rest = input
        .strip_prefix(b"\"")
        .ok_or_else(|| invalid("补丁路径缺少引号"))?;
    while let Some((&byte, tail)) = rest.split_first() {
        rest = tail;
        match byte {
            b'"' => return Ok((value, rest)),
            b'\\' => {
                let raw = rest.get(..3).ok_or_else(|| invalid("补丁路径转义不完整"))?;
                if raw[0] > b'3' || !raw.iter().all(|b| (b'0'..=b'7').contains(b)) {
                    return Err(invalid("不支持的补丁路径转义"));
                }
                value.push((raw[0] - b'0') * 64 + (raw[1] - b'0') * 8 + (raw[2] - b'0'));
                rest = &rest[3..];
            }
            other => value.push(other),
        }
    }
    Err(invalid("引号中的路径不完整"))
}

fn name_matches(header: &[u8], expected: &[u8]) -> bool {
    let name = header.split(|&b| b == b'\t').next().unwrap_or_default();
    if name == expected {
        return true;
    }
    matches!(quoted_path(name),Ok((decoded,b"")) if decoded==expected)
}

fn git_matches(header: &[u8], old: &[u8], new: &[u8]) -> bool {
    if header == [old, b" ", new].concat() {
        return true;
    }
    if let Ok((first, tail)) = quoted_path(header)
        && let Some(second) = tail.strip_prefix(b" ")
    {
        return first == old && matches!(quoted_path(second),Ok((decoded,b"")) if decoded==new);
    }
    false
}

fn row(doc: &DiffDocument, i: usize) -> Result<&[u8]> {
    doc.display_bytes(i).ok_or_else(|| invalid("补丁行号无效"))
}

fn headers(doc: &DiffDocument) -> Result<Vec<Header>> {
    if !doc.issues().is_empty() {
        return Err(invalid("补丁不完整或不是双向 unified diff"));
    }
    let mut files: Vec<Header> = vec![];
    let mut expanded = 0usize;
    for i in 0..doc.len() {
        match doc.kind(i) {
            Some(
                LineKind::Addition | LineKind::Deletion | LineKind::Context | LineKind::NoNewline,
            ) => continue,
            Some(LineKind::Hunk) => {
                let current = files
                    .last_mut()
                    .ok_or_else(|| invalid("差异块缺少文件头"))?;
                if current.old.is_none() || current.new.is_none() {
                    return Err(invalid("文件头不完整"));
                }
                current.body = true;
                continue;
            }
            _ => {}
        }
        let line = row(doc, i)?;
        if line.is_empty() {
            continue;
        }
        if line.starts_with(b"diff --git ") {
            files.push(Header {
                git: Some(i),
                ..Default::default()
            });
            continue;
        }
        if line.starts_with(b"--- ") && files.last().is_none_or(|h| h.body) {
            files.push(Header::default());
        }
        let header = files
            .last_mut()
            .ok_or_else(|| invalid("请选择 Git 或 unified diff 补丁文件"))?;
        if line == b"GIT binary patch" {
            if header.body || header.binary {
                return Err(invalid("重复的二进制补丁头"));
            }
            header.binary = true;
        } else if header.binary {
            if let Some(size) = line
                .strip_prefix(b"literal ")
                .or_else(|| line.strip_prefix(b"delta "))
            {
                let len = std::str::from_utf8(size)
                    .ok()
                    .and_then(|s| s.parse::<usize>().ok())
                    .filter(|n| *n <= FILE_LIMIT)
                    .ok_or_else(|| invalid("二进制补丁声明的大小无效或超过限制"))?;
                expanded += len;
                header.binary_blocks += 1;
                if expanded > RECORD_LIMIT || header.binary_blocks > 2 {
                    return Err(invalid("二进制补丁超出恢复容量"));
                }
            } else if !line[0].is_ascii_alphabetic() || line.len() > 80 || line.contains(&b' ') {
                return Err(invalid("二进制补丁内容无效"));
            }
        } else if header.body {
            return Err(invalid("补丁正文之后含有额外指令"));
        } else if let Some(path) = line.strip_prefix(b"--- ") {
            if header.old.replace(i).is_some() || header.new.is_some() {
                return Err(invalid("原文件头重复"));
            }
            if path == b"/dev/null" {
                if header.action == Some(PatchChange::Delete) {
                    return Err(invalid("文件头冲突"));
                }
                header.action = Some(PatchChange::Create);
            }
        } else if let Some(path) = line.strip_prefix(b"+++ ") {
            if header.new.replace(i).is_some() || header.old.is_none() {
                return Err(invalid("新文件头无效"));
            }
            if path == b"/dev/null" {
                if header.action == Some(PatchChange::Create) {
                    return Err(invalid("文件头冲突"));
                }
                header.action = Some(PatchChange::Delete);
            }
        } else if let Some(mode) = line
            .strip_prefix(b"new file mode ")
            .or_else(|| line.strip_prefix(b"deleted file mode "))
        {
            if !matches!(mode, b"100644" | b"100755") || header.action.is_some() {
                return Err(invalid("不允许创建或移除符号链接、设备或子模块"));
            }
            header.action = Some(if line.starts_with(b"new") {
                PatchChange::Create
            } else {
                PatchChange::Delete
            });
        } else if let Some(info) = line.strip_prefix(b"index ") {
            let mut fields = info.split(|&b| b == b' ');
            let ids = fields.next().unwrap_or_default();
            if !ids.iter().all(|b| b.is_ascii_hexdigit() || *b == b'.')
                || !matches!(fields.next(), None | Some(b"100644" | b"100755"))
                || fields.next().is_some()
            {
                return Err(invalid("补丁对象 ID 或文件模式无效"));
            }
        } else {
            return Err(invalid(
                "不支持链接、模式转换、复制、重命名或额外指令。可将重命名导出为删除和新增。",
            ));
        }
    }
    if files.is_empty() || files.len() > MAX_FILES {
        return Err(invalid("每次应用需要 1 至 1024 个文件"));
    }
    Ok(files)
}

fn number(value: &[u8]) -> Result<Option<u64>> {
    if value == b"-" {
        return Ok(None);
    }
    std::str::from_utf8(value)
        .ok()
        .and_then(|s| s.parse().ok())
        .map(Some)
        .ok_or_else(|| invalid("补丁统计无效"))
}

pub(super) fn inspect(ops: &Operations<'_>, data: &[u8], reverse: bool) -> Result<Vec<PatchFile>> {
    if data.is_empty()
        || data.len() > FILE_LIMIT
        || data.contains(&0)
        || data
            .split_inclusive(|&b| b == b'\n')
            .nth(MAX_LINES)
            .is_some()
    {
        return Err(invalid(
            "补丁必须是非空的文本或 Git 二进制补丁，最大 64 MiB、50 万行",
        ));
    }
    let doc = DiffDocument::parse(data.to_vec());
    let headers = headers(&doc)?;
    let stats = super::apply_command(ops, data, &["--numstat", "-z"], ops.cancel)?;
    let records = stats
        .strip_suffix(b"\0")
        .ok_or_else(|| invalid("Git 未返回补丁路径"))?
        .split(|&b| b == 0)
        .collect::<Vec<_>>();
    if records.len() != headers.len() {
        return Err(invalid("Git 识别的文件数量与原始文件头不一致"));
    }
    let mut seen = BTreeSet::new();
    let mut result = Vec::new();
    for (header, record) in headers.into_iter().zip(records) {
        let mut columns = record.splitn(3, |&b| b == b'\t');
        let add = number(columns.next().unwrap_or_default())?;
        let remove = number(columns.next().unwrap_or_default())?;
        let bytes = columns.next().ok_or_else(|| invalid("缺少补丁路径"))?;
        let name = std::str::from_utf8(bytes).map_err(|_| invalid("不支持非 UTF-8 文件名"))?;
        let path = safe_path(name)?;
        if !seen.insert(name.to_lowercase()) {
            return Err(invalid("补丁包含重复路径或仅大小写不同的名称"));
        }
        let action = header.action.unwrap_or(PatchChange::Modify);
        let a = [b"a/".as_slice(), bytes].concat();
        let b = [b"b/".as_slice(), bytes].concat();
        if let Some(i) = header.git
            && !git_matches(&row(&doc, i)?[11..], &a, &b)
        {
            return Err(invalid("diff --git 原路径和实际写入路径不一致"));
        }
        if let (Some(i), Some(j)) = (header.old, header.new) {
            let old = if action == PatchChange::Create {
                b"/dev/null".as_slice()
            } else {
                &a
            };
            let new = if action == PatchChange::Delete {
                b"/dev/null".as_slice()
            } else {
                &b
            };
            if !name_matches(&row(&doc, i)?[4..], old) || !name_matches(&row(&doc, j)?[4..], new) {
                return Err(invalid("补丁必须使用一致的 a/ 和 b/ 相对路径"));
            }
        } else if header.old.is_some()
            || header.new.is_some()
            || header.git.is_none()
            || (!header.binary && action == PatchChange::Modify)
        {
            return Err(invalid("补丁没有完整的文件头"));
        }
        if header.binary && header.binary_blocks != 2 {
            return Err(invalid("二进制补丁缺少反向数据，无法安全恢复"));
        }
        result.push(PatchFile {
            path,
            change: if reverse { action.inverted() } else { action },
            added: if reverse { remove } else { add },
            deleted: if reverse { add } else { remove },
        });
    }
    for name in &seen {
        if name
            .match_indices('/')
            .any(|(i, _)| seen.contains(&name[..i]))
        {
            return Err(invalid("补丁同时操作同名文件和目录"));
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paths_are_validated_before_platform_normalization() {
        for name in [
            "",
            "/absolute",
            "./a",
            "a/../b",
            "c:/outside",
            "a:stream",
            "safe\\outside",
            "a//b",
            "NUL.log",
            "COM².txt",
            "a/.GiT/objects",
            ".gitmodules",
            "p/.gitattributes",
            "a/COM1.txt",
            "a/name. ",
            "a/\nfile",
            "git~1/config",
        ] {
            assert!(safe_path(name).is_err(), "{name:?}");
        }
        assert!(safe_path("用户 路径/[1]-value.txt").is_ok());
    }
    #[test]
    fn raw_headers_bind_to_the_same_literal_file() {
        assert!(git_matches(b"a/a b/a b/a b/a", b"a/a b/a", b"b/a b/a"));
        assert!(git_matches(
            b"\"a/\\344\\270\\255\" \"b/\\344\\270\\255\"",
            "a/中".as_bytes(),
            "b/中".as_bytes()
        ));
        assert!(!git_matches(b"/a/file b/file", b"a/file", b"b/file"));
    }
}
