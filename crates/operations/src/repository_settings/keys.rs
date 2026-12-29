use super::invalid;
use revgrove_git::Result;
use std::{collections::BTreeMap, fmt};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ConfigKey {
    UserName,
    UserEmail,
    AutoCrlf,
    Eol,
    SafeCrlf,
    PullFf,
    PullRebase,
    BranchAutoSetupMerge,
    BranchAutoSetupRebase,
    CurrentBranchRebase,
}

impl ConfigKey {
    pub const ALL: [Self; 10] = [
        Self::UserName,
        Self::UserEmail,
        Self::AutoCrlf,
        Self::Eol,
        Self::SafeCrlf,
        Self::PullFf,
        Self::PullRebase,
        Self::BranchAutoSetupMerge,
        Self::BranchAutoSetupRebase,
        Self::CurrentBranchRebase,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::UserName => "提交姓名",
            Self::UserEmail => "提交邮箱",
            Self::AutoCrlf => "自动转换换行",
            Self::Eol => "检出换行符",
            Self::SafeCrlf => "不可逆转换检查",
            Self::PullFf => "拉取快进策略",
            Self::PullRebase => "拉取时变基",
            Self::BranchAutoSetupMerge => "新分支自动跟踪",
            Self::BranchAutoSetupRebase => "新分支自动变基",
            Self::CurrentBranchRebase => "当前分支变基",
        }
    }

    pub fn identifier(self) -> &'static str {
        match self {
            Self::UserName => "user.name",
            Self::UserEmail => "user.email",
            Self::AutoCrlf => "core.autocrlf",
            Self::Eol => "core.eol",
            Self::SafeCrlf => "core.safecrlf",
            Self::PullFf => "pull.ff",
            Self::PullRebase => "pull.rebase",
            Self::BranchAutoSetupMerge => "branch.autosetupmerge",
            Self::BranchAutoSetupRebase => "branch.autosetuprebase",
            Self::CurrentBranchRebase => "branch.<当前分支>.rebase",
        }
    }

    pub fn choices(self) -> &'static [&'static str] {
        match self {
            Self::UserName | Self::UserEmail => &[],
            Self::AutoCrlf => &["true", "input", "false"],
            Self::Eol => &["native", "lf", "crlf"],
            Self::SafeCrlf => &["true", "warn", "false"],
            Self::PullFf => &["only", "true", "false"],
            Self::PullRebase | Self::CurrentBranchRebase => &["false", "true", "merges"],
            Self::BranchAutoSetupMerge => &["true", "false", "always", "inherit", "simple"],
            Self::BranchAutoSetupRebase => &["never", "local", "remote", "always"],
        }
    }

    pub(super) fn name(self, branch: Option<&str>) -> Result<String> {
        if self == Self::CurrentBranchRebase {
            let branch = branch
                .filter(|n| !n.is_empty() && n.len() <= 512 && !n.chars().any(char::is_control))
                .ok_or_else(|| invalid("请先检出一个有效的本地分支"))?;
            Ok(format!("branch.{branch}.rebase"))
        } else {
            Ok(self.identifier().to_owned())
        }
    }

    pub(super) fn validate(self, text: &str) -> Result<String> {
        if text.is_empty()
            || text.trim() != text
            || text.len() > 320
            || text.chars().any(char::is_control)
        {
            return Err(invalid("配置中有空值、控制字符、首尾空格或内容过长"));
        }
        match self {
            Self::UserName => {
                if !text.chars().any(char::is_alphanumeric)
                    || text.chars().count() > 100
                    || !text
                        .chars()
                        .all(|c| c.is_alphanumeric() || " ._-'’·・,()（）".contains(c))
                {
                    return Err(invalid("请填写普通提交姓名，不要加入命令、换行或地址"));
                }
            }
            Self::UserEmail => {
                let (local, host) = text
                    .split_once('@')
                    .ok_or_else(|| invalid("请填写完整的提交邮箱"))?;
                if text.len() > 254
                    || local.is_empty()
                    || local.len() > 64
                    || host.is_empty()
                    || !local
                        .chars()
                        .all(|c| c.is_alphanumeric() || "._+-'".contains(c))
                    || local.starts_with('.')
                    || local.ends_with('.')
                    || text.contains("..")
                    || host.split('.').any(|n| {
                        n.is_empty()
                            || n.starts_with('-')
                            || n.ends_with('-')
                            || !n.chars().all(|c| c.is_alphanumeric() || c == '-')
                    })
                {
                    return Err(invalid("请填写有效的提交邮箱，不要包含凭据或其他内容"));
                }
            }
            _ => {
                if !self.choices().contains(&text) {
                    return Err(invalid("该策略值不在允许范围内"));
                }
            }
        }
        Ok(text.to_owned())
    }

    fn display(self, value: &[u8]) -> Option<String> {
        let text = std::str::from_utf8(value).ok()?;
        if self.choices().is_empty() {
            return self.validate(text).ok();
        }
        let lower = text.to_ascii_lowercase();
        let normalized = match lower.as_str() {
            "yes" | "on" | "1" => "true",
            "no" | "off" | "0" => "false",
            other => other,
        };
        self.validate(normalized).ok()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigScope {
    System,
    Global,
    Local,
    Worktree,
    Command,
}

impl ConfigScope {
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "系统",
            Self::Global => "用户全局",
            Self::Local => "仓库",
            Self::Worktree => "工作树",
            Self::Command => "命令级",
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct ConfigValue {
    pub key: ConfigKey,
    pub local: Option<String>,
    pub local_hidden: bool,
    pub effective: Option<String>,
    pub effective_hidden: bool,
    pub source: Option<ConfigScope>,
    pub duplicate: bool,
}

impl fmt::Debug for ConfigValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConfigValue")
            .field("key", &self.key)
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

impl ConfigValue {
    pub fn overridden(&self) -> bool {
        matches!(
            self.source,
            Some(ConfigScope::Worktree | ConfigScope::Command)
        ) || (self.source == Some(ConfigScope::Local) && self.effective != self.local)
    }
}

pub(super) fn rows(branch: Option<&str>) -> BTreeMap<String, ConfigValue> {
    ConfigKey::ALL
        .into_iter()
        .filter_map(|key| {
            let name = key.name(branch).ok()?;
            Some((
                name,
                ConfigValue {
                    key,
                    local: None,
                    local_hidden: false,
                    effective: None,
                    effective_hidden: false,
                    source: None,
                    duplicate: false,
                },
            ))
        })
        .collect()
}

const WORKTREE: &str = "extensions.worktreeconfig";

pub(super) fn expression(rows: &BTreeMap<String, ConfigValue>) -> String {
    let mut parts = Vec::new();
    for key in rows.keys().map(String::as_str).chain([WORKTREE]) {
        let mut out = String::new();
        for c in key.chars() {
            if r".^$[](){}*+?|\".contains(c) {
                out.push('\\');
            }
            out.push(c);
        }
        parts.push(out);
    }
    format!("^({})$", parts.join("|"))
}

pub(super) fn parse(
    rows: &mut BTreeMap<String, ConfigValue>,
    raw: &[u8],
    scoped: bool,
) -> Result<bool> {
    if raw.len() > 64 * 1024 {
        return Err(invalid("白名单配置超过 64 KiB，已停止显示"));
    }
    let payload = raw
        .strip_suffix(b"\0")
        .ok_or_else(|| invalid("配置记录不完整"))?;
    let mut fields = payload.split(|b| *b == 0);
    let mut worktree = false;
    while let Some(first) = fields.next() {
        let (scope, record) = if scoped {
            let scope = match first {
                b"local" => ConfigScope::Local,
                b"global" => ConfigScope::Global,
                b"system" => ConfigScope::System,
                b"worktree" => ConfigScope::Worktree,
                b"command" => ConfigScope::Command,
                _ => return Err(invalid("未知配置作用域")),
            };
            (scope, fields.next().ok_or_else(|| invalid("配置值缺失"))?)
        } else {
            (ConfigScope::Local, first)
        };
        let mut pair = record.splitn(2, |b| *b == b'\n');
        let key = std::str::from_utf8(pair.next().unwrap_or_default())
            .map_err(|_| invalid("配置键编码错误"))?;
        let value = pair.next().unwrap_or(b"true");
        if key == WORKTREE {
            worktree = matches!(
                value.to_ascii_lowercase().as_slice(),
                b"true" | b"1" | b"yes" | b"on"
            );
            continue;
        }
        let row = rows
            .get_mut(key)
            .ok_or_else(|| invalid("Git 返回了未请求的配置项"))?;
        let displayed = row.key.display(value);
        if scoped {
            row.source = Some(scope);
            row.effective_hidden = displayed.is_none();
            row.effective = displayed;
        } else {
            row.duplicate = row.local.is_some() || row.local_hidden;
            row.local_hidden = displayed.is_none();
            row.local = displayed;
        }
    }
    Ok(worktree)
}
