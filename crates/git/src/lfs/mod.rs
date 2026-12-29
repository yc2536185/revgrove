//! Read only the index, effective attributes, pointer blobs and local file
//! metadata. Never run LFS fetch, smudge, clean, locks or fsck to build a list.
mod blobs;
mod local_preview;
mod objects;
pub use local_preview::LfsPreview;
pub use objects::{LfsIntegrity, LfsObjectAction, LfsObjectPlan, LfsReview};

use crate::{
    CancelToken, FileIdentity, Git, Repository, Result,
    connect::{invalid, quiet, sanitized},
    git_path, is_oid,
    preview::{file_path, lfs_pointer, worktree_meta},
    process, run_operation,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::Command,
};

pub const LFS_LARGE_FILE: u64 = 10 * 1024 * 1024;
const MAX_FILES: usize = 50_000;
const POINTER_MAX: u64 = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LfsFileState {
    Pointer,
    MaterializedSizeMatch,
    SizeMismatch,
    Missing,
    NeedsPointer,
    LargeFile,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LfsLocal {
    SizeMatch,
    SizeMismatch,
    Missing,
    CustomStorage,
    Unavailable,
    NotApplicable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LfsEntry {
    pub path: PathBuf,
    pub indexed: bool,
    pub matched: bool,
    pub oid: Option<String>,
    pub declared_size: Option<u64>,
    pub index_size: Option<u64>,
    pub worktree_size: Option<u64>,
    pub state: LfsFileState,
    pub local: LfsLocal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LfsRule {
    pub file: PathBuf,
    pub pattern: String,
    pub editable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LfsReport {
    pub version: Option<String>,
    pub diagnostic: Option<String>,
    pub rules: Vec<LfsRule>,
    pub files: Vec<LfsEntry>,
    pub scanned: usize,
    pub limited: bool,
}

impl Git {
    /// Probe only the selected Git installation. A repository's alias.lfs,
    /// worktree executable, or unrelated system installation is not a tool.
    pub fn lfs_version(&self, cancel: &CancelToken) -> Result<Option<String>> {
        let mut query = process::command(self.executable());
        quiet(&mut query);
        query.env_remove("GIT_EXEC_PATH").arg("--exec-path");
        let data = process::capture(&mut query, cancel, &[0]).map_err(sanitized)?;
        let exec = PathBuf::from(crate::line(&data)?);
        if !exec.is_absolute() {
            return Err(invalid("无法定位当前 Git 的程序目录"));
        }
        let binary = if cfg!(windows) {
            "git-lfs.exe"
        } else {
            "git-lfs"
        };
        let mut choices = vec![exec.join(binary)];
        if let Some(prefix) = exec.parent().and_then(Path::parent) {
            choices.push(prefix.join("bin").join(binary));
            if let Some(base) = prefix.parent() {
                choices.push(base.join("cmd").join(binary));
            }
        }
        if self.executable().is_absolute()
            && let Some(folder) = self.executable().parent()
        {
            choices.push(folder.join(binary));
        }
        let Some(path) = choices.into_iter().find(|candidate| candidate.is_file()) else {
            return Ok(None);
        };
        let mut version = process::tool_command(&path);
        quiet(&mut version);
        version
            .current_dir(
                path.parent()
                    .ok_or_else(|| invalid("Git LFS 安装路径无效"))?,
            )
            .env("GIT_ALLOW_PROTOCOL", "")
            .env("GIT_LFS_SKIP_SMUDGE", "1")
            .arg("version");
        let bytes = process::capture(&mut version, cancel, &[0]).map_err(sanitized)?;
        let value = crate::line(&bytes)?
            .split_ascii_whitespace()
            .next()
            .and_then(|word| word.strip_prefix("git-lfs/"))
            .filter(|s| {
                !s.is_empty()
                    && s.len() < 48
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b))
            })
            .ok_or_else(|| invalid("Git LFS 版本输出无效"))?;
        Ok(Some(value.to_owned()))
    }
}

fn query(repo: &Repository, name: &str) -> Command {
    let mut cmd = repo.command(name);
    quiet(&mut cmd);
    cmd.env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_LFS_SKIP_SMUDGE", "1");
    cmd
}

impl Repository {
    pub fn lfs_report(&self, cancel: &CancelToken) -> Result<LfsReport> {
        self.require_checkout()?;
        let (version, diagnostic) = match self.git().lfs_version(cancel) {
            Ok(Some(v)) => (Some(v), None),
            Ok(None) => (
                None,
                Some(
                    "当前 Git 安装不含 git-lfs。仍可检查属性、指针及本机对象，跟踪编辑不可用。"
                        .into(),
                ),
            ),
            Err(e) if cancel.is_cancelled() => return Err(e),
            Err(_) => (
                None,
                Some(
                    "发现 Git LFS 但无法运行，不能编辑跟踪规则。请检查与当前 Git 配套的工具。"
                        .into(),
                ),
            ),
        };
        let (candidates, mut limited) = paths(self, cancel)?;
        let matched = attributes(self, &candidates, cancel)?;
        let ids = candidates
            .values()
            .filter_map(Option::as_deref)
            .collect::<BTreeSet<_>>();
        let result = blobs::read(self, ids, cancel)?;
        let mut config = query(self, "config");
        config.args(["--get", "lfs.storage"]);
        let custom_storage = !process::capture(&mut config, cancel, &[0, 1])
            .map_err(sanitized)?
            .is_empty();
        let mut files = Vec::new();
        let mut rules = Vec::new();
        let scanned = candidates.len();
        for (path, git_id) in candidates {
            cancel.check()?;
            let matched = matched.contains(&path);
            let index_size = git_id.as_ref().and_then(|id| result.sizes.get(id)).copied();
            if git_id.is_some() && index_size.is_none() {
                limited = true;
            }
            let pointer = git_id.as_ref().and_then(|id| result.pointers.get(id));
            let meta = worktree_meta(&self.root, &path);
            let size = meta
                .as_ref()
                .ok()
                .and_then(|m| m.as_ref())
                .map(fs::Metadata::len);
            if path.ends_with(".gitattributes")
                && let Some(n) = size
            {
                if n > 1024 * 1024 {
                    limited = true;
                } else {
                    collect_rules(&self.root, &path, &mut rules)?;
                }
            }
            if pointer.is_none()
                && !matched
                && index_size.unwrap_or(0).max(size.unwrap_or(0)) < LFS_LARGE_FILE
            {
                continue;
            }
            let local = match pointer {
                None => LfsLocal::NotApplicable,
                Some(_) if custom_storage => LfsLocal::CustomStorage,
                Some((oid, bytes)) => local_object(&self.common_dir, oid, *bytes),
            };
            let state = match (&meta, pointer) {
                (Err(_), _) => LfsFileState::Unavailable,
                (Ok(None), _) => LfsFileState::Missing,
                (Ok(Some(meta)), Some((oid, bytes))) => {
                    let is_pointer = meta.len() <= POINTER_MAX
                        && small_file(&self.root.join(&path), POINTER_MAX).is_ok_and(|value| {
                            lfs_pointer(&value)
                                .is_some_and(|(id, n)| id.eq_ignore_ascii_case(oid) && n == *bytes)
                        });
                    if is_pointer {
                        LfsFileState::Pointer
                    } else if meta.len() == *bytes {
                        LfsFileState::MaterializedSizeMatch
                    } else {
                        LfsFileState::SizeMismatch
                    }
                }
                _ if matched => LfsFileState::NeedsPointer,
                _ => LfsFileState::LargeFile,
            };
            files.push(LfsEntry {
                path,
                indexed: git_id.is_some(),
                matched,
                oid: pointer.map(|(oid, _)| oid.clone()),
                declared_size: pointer.map(|(_, v)| *v),
                index_size,
                worktree_size: size,
                state,
                local,
            });
        }
        Ok(LfsReport {
            version,
            diagnostic,
            files,
            rules,
            scanned,
            limited,
        })
    }
}

type Candidates = BTreeMap<PathBuf, Option<String>>;

fn paths(repo: &Repository, cancel: &CancelToken) -> Result<(Candidates, bool)> {
    let mut paths = Candidates::new();
    for tracked in [true, false] {
        let mut cmd = query(repo, "ls-files");
        if tracked {
            cmd.args(["--stage", "-z"]);
        } else {
            cmd.args(["--others", "--exclude-standard", "-z"]);
        }
        let bytes = process::capture(&mut cmd, cancel, &[0]).map_err(sanitized)?;
        for row in bytes.split(|b| *b == 0).filter(|s| !s.is_empty()) {
            if paths.len() >= MAX_FILES {
                return Ok((paths, true));
            }
            let (path, id) = if tracked {
                let (record, name) = row.split_at(
                    row.iter()
                        .position(|b| *b == b'\t')
                        .ok_or_else(|| invalid("索引格式无效"))?,
                );
                let fields: Vec<_> = crate::line(record)?.split_ascii_whitespace().collect();
                let ["100644" | "100755", id, "0"] = fields.as_slice() else {
                    continue;
                };
                if !is_oid(id) {
                    return Err(invalid("索引对象 ID 无效"));
                }
                (git_path(&name[1..])?, Some((*id).to_owned()))
            } else {
                (git_path(row)?, None)
            };
            if file_path(&path).is_ok() {
                paths.entry(path).or_insert(id);
            }
        }
    }
    Ok((paths, false))
}

fn attributes(
    repo: &Repository,
    files: &Candidates,
    cancel: &CancelToken,
) -> Result<BTreeSet<PathBuf>> {
    if files.is_empty() {
        return Ok(BTreeSet::new());
    }
    let mut names = Vec::new();
    for path in files.keys() {
        names.extend_from_slice(
            path.to_str()
                .ok_or_else(|| invalid("文件名编码无效"))?
                .as_bytes(),
        );
        names.push(0);
    }
    let mut cmd = query(repo, "check-attr");
    cmd.args(["--stdin", "-z", "filter"]);
    let output = run_operation(&mut cmd, Some(&names), cancel).map_err(sanitized)?;
    let mut fields = output.split(|b| *b == 0);
    let mut matched = BTreeSet::new();
    for path in files.keys() {
        if fields.next().map(git_path).transpose()?.as_ref() != Some(path)
            || fields.next() != Some(b"filter".as_slice())
        {
            return Err(invalid("无法对应 Git 属性和文件路径"));
        }
        if fields.next() == Some(b"lfs".as_slice()) {
            matched.insert(path.clone());
        }
    }
    Ok(matched)
}

fn local_object(common: &Path, oid: &str, expected: u64) -> LfsLocal {
    let relative = Path::new("lfs/objects")
        .join(&oid[0..2])
        .join(&oid[2..4])
        .join(oid);
    match worktree_meta(common, &relative) {
        Ok(Some(meta)) if meta.len() == expected => LfsLocal::SizeMatch,
        Ok(Some(_)) => LfsLocal::SizeMismatch,
        Ok(None) => LfsLocal::Missing,
        Err(_) => LfsLocal::Unavailable,
    }
}

fn small_file(path: &Path, max: u64) -> Result<Vec<u8>> {
    let id = FileIdentity::single_file(path)?;
    let file = fs::File::open(path)?;
    if FileIdentity::opened_file(&file)? != id {
        return Err(invalid("文件身份已变化"));
    }
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(invalid("文件大小超过读取上限"));
    }
    Ok(bytes)
}

fn collect_rules(root: &Path, path: &Path, rules: &mut Vec<LfsRule>) -> Result<()> {
    let data = small_file(&root.join(path), 1024 * 1024)?;
    for line in String::from_utf8_lossy(&data).lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        let end = if line.starts_with('"') {
            let mut escaped = false;
            line.char_indices().skip(1).find_map(|(i, ch)| {
                if escaped {
                    escaped = false;
                    None
                } else if ch == '\\' {
                    escaped = true;
                    None
                } else if ch == '"' {
                    Some(i + 1)
                } else {
                    None
                }
            })
        } else {
            line.find(char::is_whitespace)
        };
        let Some(end) = end else { continue };
        let (pattern, attrs) = line.split_at(end);
        if !attrs
            .split_ascii_whitespace()
            .any(|word| word == "filter=lfs")
        {
            continue;
        }
        let editable = path == Path::new(".gitattributes")
            && !pattern.starts_with('"')
            && line.strip_prefix(pattern) == Some(" filter=lfs diff=lfs merge=lfs -text");
        rules.push(LfsRule {
            file: path.to_owned(),
            pattern: pattern.to_owned(),
            editable,
        });
    }
    Ok(())
}
