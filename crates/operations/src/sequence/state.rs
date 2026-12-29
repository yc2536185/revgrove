use super::{Conflict, Kind, Markers, Operations, Stage, State, invalid, run_operation, valid_id};
use revgrove_git::{ErrorKind, Repository, Result};
use std::{
    collections::BTreeMap,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Snapshot {
    pub repo: Repository,
    pub markers: Markers,
    pub index: Arc<[u8]>,
    pub ignored: Vec<PathBuf>,
    pub state: State,
}

impl Snapshot {
    pub fn read(ops: &Operations<'_>, markers: Markers) -> Result<Self> {
        let repo = ops.repo;
        let mut state = markers.describe(repo.head.as_deref());
        // Capture staged content IDs and modes as well as unmerged stages.
        // -v also exposes skip-worktree and assume-unchanged entries.
        let mut index_cmd = repo.command("ls-files");
        index_cmd.args(["-v", "--stage", "-z"]);
        let index = run_operation(&mut index_cmd, None, ops.cancel)?;
        let (conflicts, hidden) = read_index(&index)?;
        state.conflicts = conflicts;
        let mut status_cmd = repo.command("status");
        status_cmd.env("GIT_NO_REPLACE_OBJECTS", "1").args([
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=normal",
            "--ignore-submodules=none",
            "--ignored=matching",
        ]);
        let status = run_operation(&mut status_cmd, None, ops.cancel)?;
        let mut ignored = Vec::new();
        for row in status.split(|b| *b == 0).filter(|r| !r.is_empty()) {
            if row.len() < 4 || row[2] != b' ' {
                return Err(invalid("无法解析 Git 工作区状态"));
            }
            let path = path_name(&row[3..])?;
            if row.starts_with(b"!! ") {
                ignored.push(path);
            } else if state
                .conflicts
                .binary_search_by(|c| c.path.cmp(&path))
                .is_err()
            {
                if row[0] != b' ' && row[0] != b'?' {
                    state.staged.push(path.clone());
                }
                if row[1] != b' ' {
                    state.unstaged.push(path);
                }
            }
        }
        if hidden {
            state.reason = Some("存在跳过工作区或假定未更改的索引项，无法核实全部文件".into());
        } else if !state.unstaged.is_empty() {
            state.reason = Some("工作区有未暂存、未跟踪文件或脏子模块，请先处理".into());
        }
        // A paused rebase leaves HEAD detached. The original branch can
        // move independently without changing this checkout's identity.
        if state.kind == Some(Kind::Rebase) && state.reason.is_none() {
            let check = match (&state.original_branch, &state.original_head) {
                (Some(branch), Some(original)) => ops.guard_branch(Some(branch), Some(original)),
                _ => Err(invalid("无法核实变基前的本地分支和提交")),
            };
            if let Err(err) = check {
                if err.kind == ErrorKind::Cancelled {
                    return Err(err);
                }
                state.reason = Some("原始变基分支已移动、被其他工作树占用或无法核实".into());
            }
        }
        let mut snapshot = Self {
            repo: repo.clone(),
            markers,
            index: index.into(),
            ignored,
            state,
        };
        super::recovery::permissions(&mut snapshot);
        if snapshot.markers != Markers::read(&repo.git_dir)? {
            return Err(invalid("读取期间 Git 操作状态已变化，请刷新"));
        }
        ops.check_snapshot()?;
        Ok(snapshot)
    }
}

pub(super) fn path_name(bytes: &[u8]) -> Result<PathBuf> {
    #[cfg(unix)]
    let path = {
        use std::os::unix::ffi::OsStrExt;
        Path::new(std::ffi::OsStr::from_bytes(bytes))
    };
    #[cfg(not(unix))]
    let path = Path::new(std::str::from_utf8(bytes).map_err(|_| invalid("无法识别文件名编码"))?);
    if bytes.is_empty()
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(name) if !name.eq_ignore_ascii_case(".git")))
    {
        return Err(invalid("Git 返回了非仓库相对路径"));
    }
    Ok(path.to_owned())
}

pub(super) fn read_index(data: &[u8]) -> Result<(Vec<Conflict>, bool)> {
    let mut rows = BTreeMap::new();
    let mut hidden = false;
    for entry in data.split(|b| *b == 0).filter(|e| !e.is_empty()) {
        let Some(tab) = entry.iter().position(|b| *b == b'\t') else {
            return Err(invalid("无法解析 Git 索引项"));
        };
        let fields =
            std::str::from_utf8(&entry[..tab]).map_err(|_| invalid("无法解析索引元数据"))?;
        let mut parts = fields.split(' ');
        let (Some(tag), Some(mode), Some(oid), Some(stage), None) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            return Err(invalid("索引记录不完整"));
        };
        if tag.len() != 1
            || !valid_id(oid)
            || mode.len() != 6
            || !mode.bytes().all(|c| matches!(c, b'0'..=b'7'))
        {
            return Err(invalid("无效的索引类型或对象 ID"));
        }
        hidden |= tag == "S" || tag.as_bytes()[0].is_ascii_lowercase();
        if stage == "0" {
            continue;
        }
        let path = path_name(&entry[tab + 1..])?;
        let conflict = rows.entry(path.clone()).or_insert(Conflict {
            path,
            base: None,
            ours: None,
            theirs: None,
        });
        let slot = match stage {
            "1" => &mut conflict.base,
            "2" => &mut conflict.ours,
            "3" => &mut conflict.theirs,
            _ => return Err(invalid("无效的冲突阶段")),
        };
        if slot.is_some() {
            return Err(invalid("冲突阶段重复"));
        }
        *slot = Some(Stage {
            oid: oid.into(),
            mode: mode.into(),
        });
    }
    Ok((rows.into_values().collect(), hidden))
}
