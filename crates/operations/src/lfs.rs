//! Manage explicit root-level LFS attributes only. Native git-lfs track can
//! also touch matching files. This editor deliberately never rewrites them,
//! stages files, migrates objects, installs hooks or invokes a network helper.
use super::{Operations, invalid, protected_path::CheckedPath};
use revgrove_git::{
    FileIdentity, LfsEntry, LfsObjectAction, LfsObjectPlan, Repository, Result, SyncProgress,
    run_operation,
};
use std::{
    fmt,
    fs::{File, OpenOptions},
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
};

const ATTR: &str = ".gitattributes";
const RULE: &str = " filter=lfs diff=lfs merge=lfs -text";
const MAX_ATTRIBUTES: u64 = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LfsAction {
    /// A file extension glob, optionally under a specified directory.
    Track { pattern: String },
    /// A selected filename, rooted at this checkout and escaped literally.
    TrackFile { path: PathBuf },
    /// An exact existing pattern in a standard one-line rule.
    Untrack { pattern: String },
}

#[derive(Clone, PartialEq, Eq)]
pub struct LfsPlan {
    action: LfsAction,
    owner: Repository,
    ids: [FileIdentity; 3],
    tool: String,
    state: CheckedPath,
    selected_file: Option<CheckedPath>,
    index: Vec<u8>,
    before: Option<Vec<u8>>,
    after: Vec<u8>,
    summary: String,
}

impl fmt::Debug for LfsPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LfsPlan")
            .field("action", &self.action)
            .finish_non_exhaustive()
    }
}

impl LfsPlan {
    pub fn action(&self) -> &LfsAction {
        &self.action
    }
    pub fn summary(&self) -> &str {
        &self.summary
    }
}

impl Operations<'_> {
    fn require_plain_lfs_index(&self) -> Result<()> {
        self.check_idle()?;
        let flags = self.index_flags()?;
        if let Some(error) = flags.blocked {
            return Err(invalid(error));
        }
        if !flags.entries.is_empty() {
            return Err(invalid("索引含隐藏标记，请先核对后再操作 LFS 对象"));
        }
        Ok(())
    }
    pub fn lfs_object_preview(
        &self,
        file: &LfsEntry,
        action: LfsObjectAction,
    ) -> Result<LfsObjectPlan> {
        self.guarded(|| {
            self.require_plain_lfs_index()?;
            self.repo.preview_lfs_object(file, action, self.cancel)
        })
    }
    pub fn lfs_object_execute(
        &self,
        plan: &LfsObjectPlan,
        progress: impl FnMut(SyncProgress),
    ) -> Result<String> {
        self.guarded(|| {
            self.require_plain_lfs_index()?;
            self.repo.apply_lfs_object(plan, self.cancel, progress)
        })
    }
    pub fn lfs_preview(&self, action: LfsAction) -> Result<LfsPlan> {
        self.guarded(|| self.prepare_lfs(&action))
    }

    pub fn lfs_execute(&self, plan: &LfsPlan) -> Result<String> {
        self.guarded(|| {
            if *self.repo != plan.owner || self.prepare_lfs(&plan.action)? != *plan {
                return Err(invalid("工作树、LFS 工具或属性文件已变化，请重新预览"));
            }
            if self.cancel.is_cancelled() {
                return Err(revgrove_git::Error {
                    kind: revgrove_git::ErrorKind::Cancelled,
                    message: "已取消 LFS 规则编辑".into(),
                    code: None,
                });
            }
            let mut options = OpenOptions::new();
            options
                .read(true)
                .write(true)
                .create_new(plan.before.is_none());
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                options.share_mode(1).custom_flags(0x0020_0000);
            }
            let mut file = options.open(self.repo.root.join(ATTR))?;
            let id = FileIdentity::opened_file(&file)?;
            if let Some(before) = &plan.before
                && (Some(id) != plan.state.file_id || read(&mut file)? != *before)
            {
                return Err(invalid("属性文件已被替换或内容已改变"));
            }
            if let Err(err) = write(&mut file, &plan.after) {
                if let Some(before) = &plan.before {
                    let _ = write(&mut file, before);
                }
                return Err(invalid(format!(
                    "属性写入未完成，请核对 .gitattributes。{err}"
                )));
            }
            Ok("已更新根目录 .gitattributes，请核对后手动暂存。未迁移文件或传输对象。".into())
        })
    }

    fn prepare_lfs(&self, action: &LfsAction) -> Result<LfsPlan> {
        if self.repo.bare {
            return Err(invalid("裸仓库不能编辑工作树属性"));
        }
        self.check_idle()?;
        let tool = self
            .repo
            .git()
            .lfs_version(self.cancel)?
            .ok_or_else(|| invalid("当前 Git 未配备 git-lfs，不能编辑跟踪规则"))?;
        let state = CheckedPath::capture(self.repo, Path::new(ATTR))?;
        if state.readonly || state.bytes > MAX_ATTRIBUTES {
            return Err(invalid("属性文件为只读或超过 1 MiB，无法安全编辑"));
        }
        let mut files = self.repo.command("ls-files");
        files.args(["--stage", "-v", "-z", "--", ATTR]);
        let index = run_operation(&mut files, None, self.cancel)?;
        if !index.is_empty()
            && (state.file_id.is_none()
                || !index.starts_with(b"H 100644 ")
                || !index.ends_with(b" 0\t.gitattributes\0")
                || index.iter().filter(|b| **b == 0).count() != 1)
        {
            return Err(invalid("属性文件已删除、处于冲突或带有特殊索引标记"));
        }
        let before = if let Some(expected) = state.file_id {
            let mut file = File::open(self.repo.root.join(ATTR))?;
            if FileIdentity::opened_file(&file)? != expected {
                return Err(invalid("属性文件身份已变化"));
            }
            Some(read(&mut file)?)
        } else {
            None
        };
        let mut selected_file = None;
        let pattern = match action {
            LfsAction::Track { pattern } => checked_pattern(pattern)?,
            LfsAction::TrackFile { path } => {
                let selected = CheckedPath::capture(self.repo, path)?;
                if selected.file_id.is_none() {
                    return Err(invalid("请选择实际存在的普通文件"));
                }
                selected_file = Some(selected);
                literal(path)?
            }
            LfsAction::Untrack { pattern } => {
                if pattern.is_empty()
                    || pattern.chars().any(char::is_whitespace)
                    || pattern.chars().any(char::is_control)
                {
                    return Err(invalid("请选择现有的标准 LFS 规则"));
                }
                pattern.clone()
            }
        };
        let line = format!("{pattern}{RULE}");
        let removing = matches!(action, LfsAction::Untrack { .. });
        let after = edited(
            before.as_deref().unwrap_or_default(),
            &pattern,
            &line,
            removing,
        )?;
        let effect = if removing { "移除" } else { "添加" };
        let summary = format!(
            "{effect}根目录 .gitattributes 规则？\n{line}\n只编辑此规则，不修改匹配文件、不自动暂存或迁移历史。"
        );
        Ok(LfsPlan {
            action: action.clone(),
            owner: self.repo.clone(),
            ids: self.checkout_ids()?,
            tool,
            state,
            selected_file,
            index,
            before,
            after,
            summary,
        })
    }
}

fn protected(name: &str) -> bool {
    [".gitattributes", ".gitmodules", ".gitignore", ".lfsconfig"]
        .iter()
        .any(|n| n.eq_ignore_ascii_case(name))
}

fn checked_pattern(pattern: &str) -> Result<String> {
    let mut pieces = pattern.rsplit('/');
    let ext = pieces
        .next()
        .and_then(|name| name.strip_prefix("*."))
        .ok_or_else(|| invalid("请使用扩展名规则，例如 *.psd 或 assets/**/*.bin"))?;
    if ext.is_empty()
        || ext.ends_with('.')
        || ext.contains("..")
        || protected(&format!(".{ext}"))
        || !ext
            .chars()
            .all(|c| c.is_alphanumeric() || "._-".contains(c))
        || pattern.starts_with(['#', '!', '-'])
        || pieces.any(|part| {
            part != "**"
                && (part.is_empty()
                    || part.starts_with('.')
                    || part.trim() != part
                    || !part
                        .chars()
                        .all(|c| c.is_alphanumeric() || " ._-".contains(c)))
        })
    {
        return Err(invalid("规则不能包含路径跳转、管理文件或额外属性"));
    }
    Ok(pattern.replace(' ', "[[:space:]]"))
}

fn literal(path: &Path) -> Result<String> {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| invalid("文件名无法表示"))?;
    if protected(name) {
        return Err(invalid("不能为 Git 管理文件添加 LFS 规则"));
    }
    let mut result = String::from("/");
    for (i, part) in path.iter().enumerate() {
        if i != 0 {
            result.push('/');
        }
        for ch in part
            .to_str()
            .ok_or_else(|| invalid("文件路径编码无效"))?
            .chars()
        {
            match ch {
                ' ' => result.push_str("[[:space:]]"),
                '[' | ']' | '*' | '?' => {
                    result.push('\\');
                    result.push(ch);
                }
                '\\' | '"' => return Err(invalid("文件名含特殊转义符")),
                c if c.is_control() => return Err(invalid("文件名含控制字符")),
                c => result.push(c),
            }
        }
    }
    Ok(result)
}

fn edited(before: &[u8], pattern: &str, line: &str, removing: bool) -> Result<Vec<u8>> {
    let original = std::str::from_utf8(before).map_err(|_| invalid("属性文件不是有效的 UTF-8"))?;
    if original.contains('\0') {
        return Err(invalid("不能编辑含 NUL 的属性文件"));
    }
    let mut after = String::new();
    let mut found = false;
    for existing in original.split_inclusive('\n') {
        let row = existing.trim_end_matches(['\r', '\n']);
        if row.split_ascii_whitespace().next() == Some(pattern) {
            if !removing || found || row != line {
                return Err(invalid(
                    "存在同名、重复或自定义规则，已停止以免覆盖其他属性",
                ));
            }
            found = true;
        } else {
            after.push_str(existing);
        }
    }
    if !removing {
        let eol = if original.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        if !after.is_empty() && !after.ends_with('\n') {
            after.push_str(eol);
        }
        after.push_str(line);
        after.push_str(eol);
    } else if !found {
        return Err(invalid("指定规则已变化或不属于根目录"));
    }
    if after.len() as u64 > MAX_ATTRIBUTES {
        return Err(invalid("属性文件超过 1 MiB"));
    }
    Ok(after.into_bytes())
}

fn read(file: &mut File) -> Result<Vec<u8>> {
    file.rewind()?;
    let mut data = Vec::new();
    file.take(MAX_ATTRIBUTES + 1).read_to_end(&mut data)?;
    if data.len() as u64 > MAX_ATTRIBUTES {
        return Err(invalid("属性文件过大"));
    }
    Ok(data)
}

fn write(file: &mut File, data: &[u8]) -> Result<()> {
    file.rewind()?;
    file.write_all(data)?;
    file.set_len(data.len() as u64)?;
    file.sync_all()?;
    if read(file)? != data {
        return Err(invalid("属性文件回读不一致"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_standard_rules_are_removed_and_original_byte_sequences_are_retained() {
        let old = b"# header\r\n*.rs text eol=lf\n";
        let pattern = checked_pattern("assets/**/*.psd").unwrap();
        let line = format!("{pattern}{RULE}");
        let added = edited(old, &pattern, &line, false).unwrap();
        assert!(added.starts_with(old));
        assert_eq!(edited(&added, &pattern, &line, true).unwrap(), old);
        assert!(
            edited(
                b"*.psd filter=lfs lockable\n",
                "*.psd",
                &format!("*.psd{RULE}"),
                true
            )
            .is_err()
        );
        for unsafe_rule in [
            "*",
            "*.gitattributes",
            "../*.zip",
            ".git/*.bin",
            "*.zip\n*.txt",
            "--all",
        ] {
            assert!(checked_pattern(unsafe_rule).is_err());
        }
    }
}
