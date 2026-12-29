use super::{Kind, State, invalid, valid_id};
use revgrove_git::Result;
use std::{
    collections::BTreeMap,
    fs,
    io::{ErrorKind, Read},
    path::Path,
    sync::Arc,
    time::SystemTime,
};

const NAMES: &[&str] = &[
    "MERGE_HEAD",
    "MERGE_MSG",
    "MERGE_MODE",
    "MERGE_AUTOSTASH",
    "AUTO_MERGE",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "REBASE_HEAD",
    "ORIG_HEAD",
    "rebase-merge",
    "rebase-apply",
    "sequencer",
    "index.lock",
    "HEAD.lock",
    "BISECT_LOG",
];

#[derive(Clone, PartialEq, Eq)]
struct Entry {
    bytes: Arc<[u8]>,
    modified: Option<SystemTime>,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Markers(BTreeMap<String, Entry>);

pub(super) fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

impl Markers {
    pub(super) fn read(dir: &Path) -> Result<Self> {
        let mut result = Self::default();
        let mut budget = 32 * 1024 * 1024;
        for &name in NAMES {
            result.collect(dir, name, &mut budget)?;
        }
        Ok(result)
    }

    fn collect(&mut self, dir: &Path, name: &str, budget: &mut u64) -> Result<()> {
        let path = dir.join(name);
        let meta = match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            other => other?,
        };
        if is_link(&meta) || self.0.len() >= 4096 || name.split('/').count() > 4 {
            return Err(invalid("Git 操作目录包含链接或超出预览上限"));
        }
        let mut bytes = Vec::new();
        if meta.is_dir() {
            for child in fs::read_dir(&path)? {
                let key = child?.file_name();
                let key = key
                    .to_str()
                    .ok_or_else(|| invalid("无法解析 Git 状态文件名"))?;
                self.collect(dir, &format!("{name}/{key}"), budget)?;
            }
        } else if meta.is_file() {
            fs::File::open(&path)?
                .take(*budget + 1)
                .read_to_end(&mut bytes)?;
            *budget = budget
                .checked_sub(bytes.len() as u64)
                .ok_or_else(|| invalid("Git 操作状态超过 32 MiB，请在命令行检查"))?;
        } else {
            return Err(invalid("不支持此 Git 状态文件类型"));
        }
        self.0.insert(
            name.to_owned(),
            Entry {
                bytes: bytes.into(),
                modified: meta.modified().ok(),
            },
        );
        Ok(())
    }

    pub(super) fn has(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }

    pub(super) fn byte_len(&self) -> usize {
        self.0.values().map(|entry| entry.bytes.len()).sum()
    }

    pub(super) fn active(&self) -> bool {
        [
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "REBASE_HEAD",
            "rebase-merge",
            "rebase-apply",
            "sequencer",
            "index.lock",
            "HEAD.lock",
            "BISECT_LOG",
            "MERGE_AUTOSTASH",
        ]
        .iter()
        .any(|name| self.has(name))
    }

    fn text(&self, name: &str) -> Option<&str> {
        std::str::from_utf8(&self.0.get(name)?.bytes)
            .ok()
            .map(str::trim)
    }

    pub(super) fn oid(&self, name: &str) -> Option<String> {
        self.text(name)?
            .lines()
            .next()
            .filter(|id| valid_id(id))
            .map(str::to_owned)
    }

    fn todo(&self) -> Option<&str> {
        self.text("sequencer/todo")?
            .lines()
            .find(|s| !s.is_empty() && !s.starts_with('#'))
    }

    pub(super) fn describe(&self, head: Option<&str>) -> State {
        use Kind::*;
        let kind = if self.has("rebase-merge") || self.has("rebase-apply/rebasing") {
            Some(Rebase)
        } else if self.has("rebase-apply") {
            Some(Am)
        } else if self.has("MERGE_HEAD") {
            Some(Merge)
        } else if self.has("CHERRY_PICK_HEAD") {
            Some(CherryPick)
        } else if self.has("REVERT_HEAD") {
            Some(Revert)
        } else if self.has("REBASE_HEAD") {
            Some(Rebase)
        } else {
            match self.todo().and_then(|line| line.split_whitespace().next()) {
                Some("pick") => Some(CherryPick),
                Some("revert") => Some(Revert),
                _ => None,
            }
        };
        let current = match kind {
            Some(Merge) => self.oid("MERGE_HEAD"),
            Some(CherryPick) => self.oid("CHERRY_PICK_HEAD"),
            Some(Revert) => self.oid("REVERT_HEAD"),
            Some(Rebase) => self
                .oid("REBASE_HEAD")
                .or_else(|| self.oid("rebase-merge/stopped-sha"))
                .or_else(|| self.oid("rebase-apply/original-commit")),
            Some(Am) => self.oid("rebase-apply/original-commit"),
            None => None,
        };
        let original_head = match kind {
            Some(Rebase) => self
                .oid("rebase-merge/orig-head")
                .or_else(|| self.oid("rebase-apply/orig-head")),
            Some(CherryPick | Revert) => self
                .oid("sequencer/head")
                .or_else(|| head.map(str::to_owned)),
            Some(Merge | Am) => self.oid("ORIG_HEAD"),
            None => None,
        };
        let original_branch = self
            .text("rebase-merge/head-name")
            .or_else(|| self.text("rebase-apply/head-name"))
            .and_then(|s| s.strip_prefix("refs/heads/"))
            .map(str::to_owned);
        let reason = self.blocked(kind, current.as_deref()).map(str::to_owned);
        State {
            kind,
            current,
            original_head,
            original_branch,
            reason,
            ..State::default()
        }
    }

    fn blocked(&self, kind: Option<Kind>, current: Option<&str>) -> Option<&'static str> {
        if self.has("index.lock") || self.has("HEAD.lock") || self.has("BISECT_LOG") {
            return Some("仓库正在执行其他操作，或存在 Git 锁");
        }
        if self.has("MERGE_AUTOSTASH")
            || self.has("rebase-merge/autostash")
            || self.has("rebase-apply/autostash")
            || self.has("rebase-merge/update-refs")
        {
            return Some("操作包含自动储藏或其他分支更新，请使用 Git 命令行处理");
        }
        if (self.has("rebase-merge") && self.has("rebase-apply"))
            || (self.has("MERGE_HEAD") && kind != Some(Kind::Merge))
            || (self.has("CHERRY_PICK_HEAD") && kind != Some(Kind::CherryPick))
            || (self.has("REVERT_HEAD") && kind != Some(Kind::Revert))
            || (self.has("REBASE_HEAD") && kind != Some(Kind::Rebase))
            || (self.has("sequencer") && !matches!(kind, Some(Kind::CherryPick | Kind::Revert)))
        {
            return Some("存在重叠或不完整的 Git 操作，请使用命令行检查");
        }
        if kind == Some(Kind::Merge) && self.text("MERGE_HEAD").is_none_or(|s| !valid_id(s)) {
            return Some("不支持多个合并目标或无法识别的合并提交");
        }
        if self.has("rebase-apply")
            && !self.has("rebase-apply/rebasing")
            && !self.has("rebase-apply/applying")
        {
            return Some("无法确认正在应用邮件补丁还是变基");
        }
        if kind == Some(Kind::Rebase) && !self.has("rebase-merge") && !self.has("rebase-apply") {
            return Some("缺少变基操作目录");
        }
        if matches!(kind, Some(Kind::CherryPick | Kind::Revert))
            && current.is_none()
            && self.todo().is_none()
        {
            return Some("缺少待处理提交");
        }
        // Do not run exec commands, edit other refs or continue an interactive
        // plan that needs a human editor.
        for name in ["sequencer/todo", "rebase-merge/git-rebase-todo"] {
            let verb = if kind == Some(Kind::Revert) {
                "revert"
            } else {
                "pick"
            };
            if self.has(name)
                && self.text(name).is_none_or(|text| {
                    text.lines()
                        .map(str::trim)
                        .filter(|line| !line.is_empty() && !line.starts_with('#'))
                        .any(|line| {
                            let mut parts = line.split_whitespace();
                            parts.next() != Some(verb)
                                || parts.next().is_none_or(|id| {
                                    !(4..=64).contains(&id.len())
                                        || !id.bytes().all(|b| b.is_ascii_hexdigit())
                                })
                        })
                })
            {
                return Some("仅支持普通线性操作，请在 Git 命令行处理交互式计划");
            }
        }
        None
    }
}
