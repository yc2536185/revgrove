//! Local actions are opt-in. A catalog file cannot register an executable.
//! The preview is data. Never pass a command line through a shell.
use serde::{Deserialize, Serialize};
#[cfg(test)]
#[path = "custom_action_tests.rs"]
mod tests;

use revgrove_git::{CancelToken, FileIdentity, Git, Ref, RefKind, Repository};
use std::{
    fs,
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

pub const LIMIT: usize = 24;
pub const TOKENS: &[&str] = &[
    "${REPO}",
    "${FILE}",
    "${SHA}",
    "${BRANCH}",
    "${TAG}",
    "${REMOTE}",
];

#[derive(Default, Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct Definition {
    pub name: String,
    pub program: PathBuf,
    pub args: Vec<String>,
}
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Target {
    #[default]
    Current,
    Commit(String),
    Reference(Ref),
    File(PathBuf),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub tab: u64,
    pub repo: Repository,
    pub target: Target,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Stamp {
    id: FileIdentity,
    size: u64,
    modified: SystemTime,
}
fn stamp(path: &Path) -> Result<Stamp, String> {
    let metadata = fs::symlink_metadata(path).map_err(|_| "无法读取本地文件")?;
    if !metadata.is_file() || metadata.is_symlink() {
        return Err("需要非链接的普通文件".into());
    }
    Ok(Stamp {
        id: FileIdentity::read(path).map_err(|_| "无法确认本机文件身份")?,
        size: metadata.len(),
        modified: metadata.modified().map_err(|_| "文件没有修改时间")?,
    })
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub source: Source,
    pub definition: Definition,
    pub values: Vec<String>,
    exe: Stamp,
    input: Option<Stamp>,
    checkout: [FileIdentity; 3],
}
fn local_exe(path: &Path) -> Result<(), String> {
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("请选择本机程序的绝对路径".into());
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if !matches!(path.components().next(),Some(Component::Prefix(v)) if matches!(v.kind(),Prefix::Disk(_)|Prefix::VerbatimDisk(_)))
        {
            return Err("程序必须在本机磁盘上".into());
        }
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("程序文件名无效")?
        .to_ascii_lowercase();
    if !name.ends_with(".exe")
        || name.contains(':')
        || matches!(
            name.as_str(),
            "cmd.exe"
                | "pwsh.exe"
                | "powershell.exe"
                | "powershell_ise.exe"
                | "bash.exe"
                | "sh.exe"
                | "wsl.exe"
                | "mshta.exe"
                | "cscript.exe"
                | "wscript.exe"
                | "rundll32.exe"
                | "regsvr32.exe"
                | "wt.exe"
                | "conhost.exe"
                | "python.exe"
                | "pythonw.exe"
                | "py.exe"
                | "node.exe"
                | "perl.exe"
                | "ruby.exe"
        )
    {
        return Err("仅支持直接调用可信的 .exe，不使用命令解释器".into());
    }
    Ok(())
}
fn plain(value: &str) -> bool {
    !value.is_empty()
        && !value.chars().any(|c| {
            c.is_control()
                || matches!(c,
        '\u{061c}'|'\u{200e}'|'\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
        })
}
impl Definition {
    pub fn validate(&self) -> Result<(), String> {
        if !plain(&self.name) || self.name.trim() != self.name || self.name.chars().count() > 48 {
            return Err("输入不超过 48 个字的动作名称".into());
        }
        local_exe(&self.program)?;
        if !plain(self.program.to_str().unwrap_or_default()) {
            return Err("程序路径包含不可显示的字符".into());
        }
        if self.args.len() > 32 || self.args.iter().map(String::len).sum::<usize>() > 8192 {
            return Err("最多 32 个参数，共 8192 字节".into());
        }
        for arg in &self.args {
            if !plain(arg) || arg.trim() != arg {
                return Err("每行一个参数，移除空行、首尾空白和控制字符".into());
            }
            if arg.contains("${") && !TOKENS.contains(&arg.as_str()) {
                return Err("变量须单独占一行，且必须是支持的变量".into());
            }
        }
        Ok(())
    }
    pub fn check_path(&self) -> Result<(), String> {
        self.validate()?;
        let _ = stamp(&self.program)?;
        local_exe(&self.program.canonicalize().map_err(|_| "找不到应用程序")?)
    }
}
fn inside(root: &Path, relative: &Path) -> Result<PathBuf, String> {
    if !relative
        .components()
        .all(|c| matches!(c, Component::Normal(n) if !n.eq_ignore_ascii_case(".git")))
    {
        return Err("不能展开非工作树文件".into());
    }
    let path = root.join(relative);
    let base = root.canonicalize().map_err(|_| "工作树已不可用")?;
    let real = path.canonicalize().map_err(|_| "当前工作树中没有此文件")?;
    let rest = real
        .strip_prefix(&base)
        .map_err(|_| "不能打开工作树外的文件")?;
    if rest
        .components()
        .any(|c| c.as_os_str().eq_ignore_ascii_case(".git"))
    {
        return Err("不能打开 Git 管理文件".into());
    }
    stamp(&path)?;
    Ok(path)
}
fn argument(token: &str, source: &Source, remote: Option<&str>) -> Result<String, String> {
    let repo = &source.repo;
    let selected = match &source.target {
        Target::Reference(r) => Some(r),
        _ => None,
    };
    let value = match token {
        "${REPO}" => repo.root.to_str().ok_or("仓库路径不可显示")?.to_owned(),
        "${FILE}" => {
            let Target::File(p) = &source.target else {
                return Err("从工作区文件右键菜单运行此动作".into());
            };
            inside(&repo.root, p)?
                .to_str()
                .ok_or("文件路径不可显示")?
                .to_owned()
        }
        "${SHA}" => match &source.target {
            Target::Commit(oid) => oid.clone(),
            Target::Reference(r) => r.id.clone(),
            _ => repo.head.clone().ok_or("仓库没有当前提交")?,
        },
        "${BRANCH}" => selected
            .filter(|r| r.kind == RefKind::Local)
            .map(|r| r.name.clone())
            .or_else(|| repo.branch.clone())
            .ok_or("未选择本地分支且当前检出已分离")?,
        "${TAG}" => selected
            .filter(|r| r.kind == RefKind::Tag)
            .map(|r| r.name.clone())
            .ok_or("从标签管理页选择一个标签")?,
        "${REMOTE}" => remote
            .ok_or("从跟踪分支选择一个可唯一识别的远程")?
            .to_owned(),
        _ => return Ok(token.to_owned()),
    };
    if !plain(&value) || value.starts_with(['-', '@']) {
        return Err(format!("{token} 展开为不安全或不可显示的参数"));
    }
    Ok(value)
}

impl Plan {
    pub fn review(
        git: &Git,
        definition: Definition,
        source: Source,
        token: &CancelToken,
    ) -> Result<Self, String> {
        if token.is_cancelled() {
            return Err("已取消".into());
        }
        definition.validate()?;
        let repo = &source.repo;
        if repo.bare || git.open(&repo.root, token).as_ref() != Ok(repo) {
            return Err("工作树或 HEAD 已变化，请刷新仓库".into());
        }
        let dirs = [&repo.root, &repo.git_dir, &repo.common_dir];
        let real = definition
            .program
            .canonicalize()
            .map_err(|_| "找不到应用程序")?;
        local_exe(&real)?;
        let mut identities = Vec::new();
        for directory in dirs {
            let resolved = directory.canonicalize().map_err(|_| "工作树目录已不可用")?;
            if real.starts_with(&resolved) {
                return Err("程序必须在工作树和 Git 管理目录之外".into());
            }
            identities.push(FileIdentity::read(directory).map_err(|_| "无法确认工作树身份")?);
        }
        let mut remote = None;
        if let Target::Reference(r) = &source.target {
            if !repo
                .refs(token)
                .map_err(|_| "无法核对所选引用")?
                .contains(r)
            {
                return Err("所选引用已发生变化，请刷新后重试".into());
            }
            if r.kind == RefKind::Remote && definition.args.iter().any(|v| v == "${REMOTE}") {
                let mut found = repo
                    .remotes(token)
                    .map_err(|_| "无法读取远程列表")?
                    .into_iter()
                    .filter(|m| {
                        r.name
                            .strip_prefix(&m.name)
                            .is_some_and(|tail| tail.starts_with('/'))
                    });
                remote = found.next().map(|m| m.name);
                if found.next().is_some() {
                    return Err("多个远程可匹配同一跟踪分支，无法安全展开".into());
                }
            }
        }
        let input = if let Target::File(p) = &source.target {
            Some(stamp(&inside(&repo.root, p)?)?)
        } else {
            None
        };
        let values = definition
            .args
            .iter()
            .map(|v| argument(v, &source, remote.as_deref()))
            .collect::<Result<Vec<_>, _>>()?;
        if values
            .iter()
            .map(|arg| arg.encode_utf16().count())
            .sum::<usize>()
            + definition.program.as_os_str().len()
            > 15000
        {
            return Err("展开后的命令过长".into());
        }
        let exe = stamp(&definition.program)?;
        Ok(Self {
            source,
            definition,
            values,
            exe,
            input,
            checkout: identities.try_into().unwrap(),
        })
    }
    pub fn run(self, git: &Git, token: &CancelToken) -> Result<String, String> {
        let fresh = Self::review(git, self.definition.clone(), self.source.clone(), token)?;
        if self != fresh {
            return Err("程序、工作树或输入文件已变化，请重新预览".into());
        }
        revgrove_git::run_local_tool(
            &self.definition.program,
            &self.source.repo.root,
            &self.values,
            token,
        )
        .map_err(|e| {
            if token.is_cancelled() {
                "动作已停止，已完成的修改不会自动撤销".into()
            } else if let Some(code) = e.code {
                format!("程序退出码 {code}\n{}", e.message)
            } else {
                format!("无法启动或等待程序 · {}", e.message)
            }
        })
    }
}
