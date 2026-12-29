//! Private per-repository excludes are shared by all its worktrees. Do not
//! alter .gitignore, global excludes or the index. Keep unrecognized lines
//! byte-for-byte, without displaying comments or arbitrary file content.
use super::{
    Operations,
    atomic::{PendingFile, Stamp},
    invalid, safe_error,
};
use crate::protected_path::validate_relative;
use revgrove_git::{FileIdentity, Repository, Result};
use std::{
    fmt,
    fs::{self, File},
    io::{ErrorKind, Read},
    path::Path,
};

const LIMIT: u64 = 256 * 1024;
const MAX_ROWS: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IgnoreRule {
    /// One-based line in the original file, including hidden rows.
    pub line: usize,
    pub pattern: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IgnoreRules {
    pub rules: Vec<IgnoreRule>,
    pub hidden: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IgnoreAction {
    Add(String),
    Remove(IgnoreRule),
}

#[derive(Clone, PartialEq, Eq)]
pub struct IgnorePlan {
    repo: Repository,
    ids: [FileIdentity; 3],
    before: Snapshot,
    after: Vec<u8>,
    action: IgnoreAction,
    summary: String,
}
impl IgnorePlan {
    pub fn action(&self) -> &IgnoreAction {
        &self.action
    }
    pub fn summary(&self) -> &str {
        &self.summary
    }
}
impl fmt::Debug for IgnorePlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IgnorePlan")
            .field("action", &self.action)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Snapshot {
    info: Option<FileIdentity>,
    file: Option<Stamp>,
    bytes: Vec<u8>,
}

fn read(repo: &Repository) -> Result<Snapshot> {
    let folder = repo.common_dir.join("info");
    let info = match fs::symlink_metadata(&folder) {
        Ok(meta) if meta.is_dir() => {
            Some(FileIdentity::read(&folder).map_err(|_| invalid("info 目录不能是链接或联接点"))?)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        _ => return Err(invalid("无法安全读取 info 目录")),
    };
    let path = folder.join("exclude");
    let file = match fs::symlink_metadata(&path) {
        Ok(_) => Some(Stamp::read(&path)?),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let mut bytes = Vec::new();
    if let Some(stamp) = &file {
        let handle = File::open(&path)?;
        if stamp.size > LIMIT || FileIdentity::opened_file(&handle)? != stamp.id {
            return Err(invalid("本地忽略文件超过 256 KiB 或路径已变化"));
        }
        handle.take(LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != stamp.size || bytes.contains(&0) || Stamp::read(&path)? != *stamp {
            return Err(invalid("本地忽略文件含 NUL 或读取期间已变化"));
        }
    }
    Ok(Snapshot { info, file, bytes })
}

fn safe_pattern(text: &str) -> bool {
    if text.is_empty()
        || text.len() > 512
        || text.trim() != text
        || text.starts_with(['#', '!'])
        || (!text.starts_with('/') && text.chars().any(char::is_whitespace))
        || text.contains("//")
        || matches!(text, "*" | "**" | "/*" | "/**" | "/")
    {
        return false;
    }
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if !chars.next().is_some_and(|x| "\\*?[]#! ".contains(x)) {
                return false;
            }
        } else if !c.is_alphanumeric() && !" _./-*?[]+@()#!".contains(c) {
            return false;
        }
    }
    !text.split('/').any(|s| {
        matches!(s, "." | "..") || s.eq_ignore_ascii_case(".git") || s.eq_ignore_ascii_case("git~1")
    })
}

pub fn literal_ignore_rule(path: &Path) -> Result<String> {
    validate_relative(path)?;
    let mut rule = String::from("/");
    for (i, part) in path.iter().enumerate() {
        if i != 0 {
            rule.push('/');
        }
        for ch in part
            .to_str()
            .ok_or_else(|| invalid("路径编码不适用"))?
            .chars()
        {
            if "\\*?[]#!".contains(ch) {
                rule.push('\\');
            }
            rule.push(ch);
        }
    }
    if !safe_pattern(&rule) {
        return Err(invalid("文件路径不适用于本地字面忽略规则"));
    }
    Ok(rule)
}

fn rules(bytes: &[u8]) -> IgnoreRules {
    let mut result = IgnoreRules::default();
    for (i, row) in bytes.split(|b| *b == b'\n').enumerate() {
        let row = row.strip_suffix(b"\r").unwrap_or(row);
        if row.is_empty() || row.starts_with(b"#") {
            continue;
        }
        let Some(text) = std::str::from_utf8(row).ok().filter(|s| safe_pattern(s)) else {
            result.hidden += 1;
            continue;
        };
        if result.rules.len() >= MAX_ROWS {
            result.hidden += 1;
            continue;
        }
        result.rules.push(IgnoreRule {
            line: i + 1,
            pattern: text.to_owned(),
        });
    }
    result
}

impl Operations<'_> {
    pub fn local_ignore_rules(&self) -> Result<IgnoreRules> {
        self.check_snapshot().map_err(safe_error)?;
        read(self.repo)
            .map(|snapshot| rules(&snapshot.bytes))
            .map_err(safe_error)
    }

    pub fn ignore_preview(&self, action: IgnoreAction) -> Result<IgnorePlan> {
        self.guarded(|| self.prepare_ignore(&action))
            .map_err(safe_error)
    }

    fn prepare_ignore(&self, action: &IgnoreAction) -> Result<IgnorePlan> {
        let ids = self.checkout_ids()?;
        let before = read(self.repo)?;
        let (verb, pattern, after) = match action {
            IgnoreAction::Add(pattern) => {
                if !safe_pattern(pattern) {
                    return Err(invalid("请输入有效的本地忽略规则，例如 /build/ 或 *.tmp"));
                }
                if before
                    .bytes
                    .split(|b| *b == b'\n')
                    .any(|row| row.strip_suffix(b"\r").unwrap_or(row) == pattern.as_bytes())
                {
                    return Err(invalid("相同忽略规则已存在"));
                }
                let mut after = before.bytes.clone();
                let eol = if after.windows(2).any(|w| w == b"\r\n") {
                    b"\r\n".as_slice()
                } else {
                    b"\n".as_slice()
                };
                if !after.is_empty() && !after.ends_with(b"\n") {
                    after.extend_from_slice(eol);
                }
                after.extend_from_slice(pattern.as_bytes());
                after.extend_from_slice(eol);
                if after.len() as u64 > LIMIT {
                    return Err(invalid("本地忽略文件不能超过 256 KiB"));
                }
                ("添加", pattern, after)
            }
            IgnoreAction::Remove(rule) => {
                if !rules(&before.bytes).rules.contains(rule) {
                    return Err(invalid("忽略规则位置或内容已变化，请重新选择"));
                }
                let mut after = Vec::new();
                for (i, line) in before.bytes.split_inclusive(|b| *b == b'\n').enumerate() {
                    if i + 1 != rule.line {
                        after.extend_from_slice(line);
                    }
                }
                ("移除", &rule.pattern, after)
            }
        };
        let summary = format!(
            "{verb}本地忽略规则 {pattern}\n写入公共 Git 目录下的 info/exclude，本仓所有工作树共享。\n保留项目 .gitignore 和现有文件，不改变已跟踪内容。"
        );
        Ok(IgnorePlan {
            repo: self.repo.clone(),
            ids,
            before,
            after,
            action: action.clone(),
            summary,
        })
    }

    pub fn ignore_execute(&self, plan: &IgnorePlan) -> Result<String> {
        self.guarded(|| {
            if self.prepare_ignore(&plan.action)? != *plan {
                return Err(invalid("忽略文件或工作树已经变化，请重新预览"));
            }
            let folder = self.repo.common_dir.join("info");
            if plan.before.info.is_none() {
                fs::create_dir(&folder)?;
            }
            let path = folder.join("exclude");
            let pending = PendingFile::begin(&path, plan.before.file.as_ref(), false)?;
            pending.overwrite_empty(&plan.after)?;
            let fresh = read(self.repo)?;
            if fresh.file != plan.before.file
                || fresh.bytes != plan.before.bytes
                || self.checkout_ids()? != plan.ids
            {
                return Err(invalid("写入前本地忽略文件已变化"));
            }
            self.check_snapshot()?;
            pending.commit()?;
            Ok("已更新本仓共享的 info/exclude，文件和索引保持不变".into())
        })
        .map_err(safe_error)
    }
}
