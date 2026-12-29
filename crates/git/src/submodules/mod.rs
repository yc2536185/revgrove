//! Local-only submodule inventory. Gitlinks are parsed from NUL-terminated
//! trees and index entries, never from human-oriented submodule status lines.
//! Inspect an actual child only after proving it belongs to this checkout.
mod add;
mod edit;
mod guard;
mod inspect;
mod update;
pub use add::SubmoduleAdd;
pub use edit::SubmoduleEdit;
pub use update::{SubmoduleAction, SubmodulePlan};

use crate::{
    CancelToken, Error, ErrorKind, FileIdentity, Repository, Result,
    connect::{Address, invalid, quiet, sanitized},
    git_path, is_oid, process,
};
use std::{
    collections::{BTreeMap, HashSet},
    fmt, fs, io,
    path::{Component, Path, PathBuf},
    process::Command,
};

const MAX_DEPTH: usize = 8;
const MAX_MODULES: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmoduleState {
    Normal,
    Uninitialized,
    RevisionChanged,
    Modified,
    Conflict,
    NotIndexed,
    Occupied,
    Unavailable,
    Unsafe,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Submodule {
    /// Relative to the top-level checkout, including for nested entries.
    pub path: PathBuf,
    pub parent: Option<PathBuf>,
    pub depth: usize,
    pub name: String,
    pub branch: Option<String>,
    pub committed: Option<String>,
    pub index: Option<String>,
    pub checkout: Option<String>,
    pub checkout_branch: Option<String>,
    pub state: SubmoduleState,
    pub dirty: bool,
    pub untracked: bool,
    pub configured: bool,
    pub source_differs: bool,
    /// A safe display label, never an executable URL.
    pub source: String,
    owner: PathBuf,
    repo: Repository,
    direct: PathBuf,
    child: Option<Repository>,
    declared: Settings,
    local: Settings,
}

impl Submodule {
    pub fn can_open(&self) -> bool {
        self.child.is_some()
    }
}

impl fmt::Debug for Submodule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Submodule")
            .field("path", &self.path)
            .field("state", &self.state)
            .field("index", &self.index)
            .field("checkout", &self.checkout)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubmoduleDiff {
    pub staged: Vec<u8>,
    pub worktree: Vec<u8>,
}

#[derive(Clone, Default, PartialEq, Eq)]
struct Settings {
    path: Option<String>,
    url: Option<String>,
    branch: Option<String>,
    update: Option<String>,
    active: Option<String>,
}

#[derive(Default)]
struct Link {
    name: Option<String>,
    declared: Settings,
    committed: Option<String>,
    index: Option<String>,
    conflict: bool,
}

fn valid_path(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path.components().all(|c| {
            let Component::Normal(part) = c else {
                return false;
            };
            let value = part.to_string_lossy();
            !part.eq_ignore_ascii_case(".git")
                && !value.chars().any(char::is_control)
                && !(cfg!(windows)
                    && (value.ends_with(['.', ' '])
                        || value.contains(':')
                        || value.eq_ignore_ascii_case("git~1")))
        })
}

fn offline(repo: &Repository) -> Command {
    let mut cmd = process::command(repo.git().executable());
    quiet(&mut cmd);
    cmd.current_dir(&repo.root)
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_LFS_SKIP_SMUDGE", "1")
        .args(["-c", "submodule.recurse=false"]);
    cmd
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Manifest,
    Local,
    Effective,
}

fn settings(
    repo: &Repository,
    source: Source,
    cancel: &CancelToken,
) -> Result<BTreeMap<String, Settings>> {
    let mut cmd = offline(repo);
    cmd.args(["config", "--null"]);
    if source == Source::Manifest {
        let source = repo.root.join(".gitmodules");
        match fs::symlink_metadata(&source) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(e) => return Err(e.into()),
            Ok(_) => {
                FileIdentity::single_file(&source)
                    .map_err(|_| invalid("不能读取其他文件或链接替代的 .gitmodules"))?;
            }
        }
        cmd.args(["--file", ".gitmodules", "--no-includes"]);
    } else if source == Source::Local {
        cmd.args(["--local", "--no-includes"]);
    }
    cmd.args([
        "--get-regexp",
        r"^submodule\..*\.(path|url|branch|update|active)$",
    ]);
    let bytes = process::capture(&mut cmd, cancel, &[0, 1]).map_err(sanitized)?;
    let mut entries = BTreeMap::<String, Settings>::new();
    for raw in bytes.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let line = std::str::from_utf8(raw).map_err(|_| invalid("子模块配置不是有效的 UTF-8"))?;
        let (key, value) = line.split_once('\n').unwrap_or((line, ""));
        let Some((name, field)) = key
            .strip_prefix("submodule.")
            .and_then(|k| k.rsplit_once('.'))
        else {
            continue;
        };
        let item = entries.entry(name.into()).or_default();
        let slot = match field {
            "path" => &mut item.path,
            "url" => &mut item.url,
            "branch" => &mut item.branch,
            "update" => &mut item.update,
            "active" => &mut item.active,
            _ => continue,
        };
        if slot.replace(value.to_owned()).is_some() {
            return Err(invalid("同一子模块存在重复配置，无法确认唯一来源"));
        }
    }
    Ok(entries)
}

fn gitlinks(repo: &Repository, cancel: &CancelToken) -> Result<BTreeMap<PathBuf, Link>> {
    let mut entries = BTreeMap::<PathBuf, Link>::new();
    for index in [false, true] {
        let mut cmd = offline(repo);
        if index {
            cmd.args(["ls-files", "--stage", "-z"]);
        } else if let Some(id) = &repo.head {
            cmd.args(["ls-tree", "-r", "--full-tree", "-z", id, "--"]);
        } else {
            continue;
        }
        let bytes = process::capture(&mut cmd, cancel, &[0]).map_err(sanitized)?;
        for row in bytes
            .split(|b| *b == 0)
            .filter(|s| s.starts_with(b"160000 "))
        {
            let (meta, name) = row.split_at(
                row.iter()
                    .position(|b| *b == b'\t')
                    .ok_or_else(|| invalid("子模块记录无路径"))?,
            );
            let path = git_path(&name[1..])?;
            if !valid_path(&path) {
                return Err(invalid("子模块路径超出当前仓库"));
            }
            let fields: Vec<_> = crate::line(meta)?.split_ascii_whitespace().collect();
            let [_, value, extra] = fields.as_slice() else {
                return Err(invalid("子模块引用记录无效"));
            };
            let id = if index { *value } else { *extra };
            if !is_oid(id) {
                return Err(invalid("子模块提交 ID 无效"));
            }
            let link = entries.entry(path).or_default();
            if !index {
                link.committed = Some(id.to_owned());
            } else if *extra == "0" {
                link.index = Some(id.to_owned());
            } else {
                link.conflict = true;
            }
        }
    }
    for (name, setting) in settings(repo, Source::Manifest, cancel)? {
        let Some(path) = setting.path.as_ref().map(PathBuf::from) else {
            continue;
        };
        if !valid_path(&path) {
            return Err(invalid(".gitmodules 中存在越界路径"));
        }
        let entry = entries.entry(path).or_default();
        if entry.name.replace(name).is_some() {
            return Err(invalid("多个子模块声明指向相同路径"));
        }
        entry.declared = setting;
    }
    Ok(entries)
}

fn source_label(value: Option<&str>, repo: &Repository) -> String {
    let Some(source) = value else {
        return "未配置来源".into();
    };
    if source.starts_with("../") || source.starts_with("./") {
        return "相对来源（需核对）".into();
    }
    match Address::parse(source, &repo.root) {
        Ok(address) if address.transport == "file" => "本地路径".into(),
        Ok(_) => crate::remotes::display(source),
        Err(_) => "未验证的来源（已隐藏）".into(),
    }
}

impl Repository {
    pub fn submodules(&self, cancel: &CancelToken) -> Result<Vec<Submodule>> {
        self.require_checkout()?;
        let mut result = Vec::new();
        let mut seen = HashSet::new();
        seen.insert(FileIdentity::read(&self.git_dir)?);
        self.walk_modules(&self.git_dir, None, 0, cancel, &mut seen, &mut result)?;
        Ok(result)
    }

    fn walk_modules(
        &self,
        owner: &Path,
        parent: Option<&Path>,
        depth: usize,
        cancel: &CancelToken,
        seen: &mut HashSet<FileIdentity>,
        rows: &mut Vec<Submodule>,
    ) -> Result<()> {
        cancel.check()?;
        let links = gitlinks(self, cancel)?;
        if links.is_empty() {
            return Ok(());
        }
        let local_settings = settings(self, Source::Local, cancel)?;
        for (direct, link) in links {
            cancel.check()?;
            if rows.len() >= MAX_MODULES || depth >= MAX_DEPTH {
                return Err(Error::new(
                    ErrorKind::OutputLimit,
                    "子模块数量超过 256 或嵌套深度超过 8",
                ));
            }
            let path = parent.map_or_else(|| direct.clone(), |dir| dir.join(&direct));
            let name = link
                .name
                .unwrap_or_else(|| direct.to_string_lossy().into_owned());
            let local = local_settings.get(&name).cloned().unwrap_or_default();
            let mut entry = Submodule {
                path: path.clone(),
                parent: parent.map(Path::to_path_buf),
                depth,
                name,
                branch: link.declared.branch.clone(),
                committed: link.committed,
                index: link.index,
                checkout: None,
                checkout_branch: None,
                state: SubmoduleState::Uninitialized,
                dirty: false,
                untracked: false,
                configured: local.url.is_some(),
                source_differs: local.url.is_some() && local.url != link.declared.url,
                source: source_label(link.declared.url.as_deref(), self),
                owner: owner.to_owned(),
                repo: self.clone(),
                direct,
                child: None,
                declared: link.declared,
                local,
            };
            let inspected = if entry.index.is_some() {
                entry.inspect(cancel)
            } else {
                Ok(())
            };
            match inspected {
                Ok(()) => {}
                Err(e) if e.kind == ErrorKind::Cancelled => return Err(e),
                Err(e) => {
                    entry.state = if e.kind == ErrorKind::InvalidInput {
                        SubmoduleState::Unsafe
                    } else {
                        SubmoduleState::Unavailable
                    }
                }
            }
            if let Some(child) = &entry.child
                && !seen.insert(FileIdentity::read(&child.git_dir)?)
            {
                entry.child = None;
                entry.state = SubmoduleState::Unsafe;
            }
            if link.conflict {
                entry.state = SubmoduleState::Conflict;
            } else if entry.index.is_none() {
                entry.state = SubmoduleState::NotIndexed;
            }
            let child = entry.child.clone();
            let i = rows.len();
            rows.push(entry);
            if let Some(child) = child {
                child.walk_modules(owner, Some(&path), depth + 1, cancel, seen, rows)?;
                let dirty = rows[i + 1..].iter().any(|row| {
                    row.dirty
                        || matches!(
                            row.state,
                            SubmoduleState::RevisionChanged | SubmoduleState::Conflict
                        )
                });
                if dirty {
                    rows[i].dirty = true;
                    if rows[i].state == SubmoduleState::Normal {
                        rows[i].state = SubmoduleState::Modified;
                    }
                }
            }
        }
        Ok(())
    }

    fn current_module(&self, selected: &Submodule, cancel: &CancelToken) -> Result<Submodule> {
        if selected.owner != self.git_dir {
            return Err(invalid("子模块不属于当前工作树"));
        }
        self.submodules(cancel)?
            .into_iter()
            .find(|row| row == selected)
            .ok_or_else(|| invalid("子模块状态、来源或提交已变化，请刷新后重选"))
    }

    pub fn open_submodule(&self, selected: &Submodule, cancel: &CancelToken) -> Result<Repository> {
        self.current_module(selected, cancel)?
            .child
            .ok_or_else(|| invalid("该子模块尚无可安全打开的工作树"))
    }

    pub fn submodule_diff(
        &self,
        selected: &Submodule,
        cancel: &CancelToken,
    ) -> Result<SubmoduleDiff> {
        let item = self.current_module(selected, cancel)?;
        if matches!(
            item.state,
            SubmoduleState::Unsafe | SubmoduleState::Unavailable | SubmoduleState::Occupied
        ) {
            return Err(invalid("无法确认子模块路径归属，已停止读取差异"));
        }
        let diff = |staged: bool| {
            let mut cmd = offline(&item.repo);
            inspect::disable_filters(&item.repo, &mut cmd, cancel)?;
            cmd.args([
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--ignore-submodules=dirty",
                "--submodule=short",
            ]);
            if staged {
                cmd.arg("--cached");
            }
            cmd.arg("--").arg(&item.direct);
            process::capture(&mut cmd, cancel, &[0]).map_err(sanitized)
        };
        let staged = diff(true)?;
        let mut worktree = diff(false)?;
        if let (Some(child), Some(index)) = (&item.child, &item.index) {
            let mut exists = offline(child);
            exists
                .args(["rev-parse", "--verify", "--quiet", "--end-of-options"])
                .arg(format!("{index}^{{commit}}"));
            if !process::capture(&mut exists, cancel, &[0, 1])
                .map_err(sanitized)?
                .is_empty()
            {
                let mut cmd = offline(child);
                inspect::disable_filters(child, &mut cmd, cancel)?;
                cmd.args([
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-color",
                    "--ignore-submodules=all",
                    index,
                    "--",
                ]);
                worktree.extend(process::capture(&mut cmd, cancel, &[0]).map_err(sanitized)?);
            }
        }
        Ok(SubmoduleDiff { staged, worktree })
    }
}
