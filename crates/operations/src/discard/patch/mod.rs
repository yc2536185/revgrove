//! Apply immutable, bounded Git patch bytes to one destination at a time.
//! Preview, application, and reversal all use the same strict flags. A
//! truncated or decoded display document is never accepted as source data.

mod parse;
mod point;

use super::{
    CheckedPath, FILE_LIMIT, IndexSnapshot, Operations, RECORD_LIMIT, archive, checkout, invalid,
};
use revgrove_git::{CancelToken, FileIdentity, Repository, Result, run_operation};
use std::{
    collections::BTreeMap,
    fmt,
    fs::File,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PatchTarget {
    #[default]
    Worktree,
    Index,
}
impl PatchTarget {
    pub fn label(self) -> &'static str {
        match self {
            Self::Worktree => "工作区",
            Self::Index => "仅暂存区",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PatchChange {
    Create,
    Modify,
    Delete,
}
impl PatchChange {
    fn inverted(self) -> Self {
        match self {
            Self::Create => Self::Delete,
            Self::Delete => Self::Create,
            Self::Modify => Self::Modify,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PatchFile {
    pub path: PathBuf,
    pub change: PatchChange,
    /// None denotes binary data.
    pub added: Option<u64>,
    pub deleted: Option<u64>,
}

#[derive(Clone, Eq, PartialEq)]
struct State {
    repo: Repository,
    identities: [FileIdentity; 3],
    index: IndexSnapshot,
    files: Vec<CheckedPath>,
    entries: BTreeMap<PathBuf, checkout::IndexEntry>,
    raw_ids: Vec<u8>,
}

#[derive(Clone, Eq, PartialEq)]
pub struct PatchPlan {
    target: PatchTarget,
    bytes: Arc<[u8]>,
    files: Vec<PatchFile>,
    state: State,
    recovery: Option<point::Existing>,
}
impl PatchPlan {
    /// Immutable original input. A recovery reverses these same bytes.
    pub fn raw(&self) -> &[u8] {
        &self.bytes
    }

    pub fn target(&self) -> PatchTarget {
        self.target
    }
    pub fn files(&self) -> &[PatchFile] {
        &self.files
    }
    pub fn is_recovery(&self) -> bool {
        self.recovery.is_some()
    }
    pub fn summary(&self) -> String {
        let action = if self.is_recovery() {
            "恢复"
        } else {
            "应用到"
        };
        let adds: u64 = self.files.iter().filter_map(|f| f.added).sum();
        let deletes: u64 = self.files.iter().filter_map(|f| f.deleted).sum();
        let binary = self.files.iter().filter(|f| f.added.is_none()).count();
        format!(
            "{action}{} · {} 个文件 · +{adds} −{deletes} · {binary} 个二进制文件",
            self.target.label(),
            self.files.len()
        )
    }
}
impl fmt::Debug for PatchPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PatchPlan")
            .field("summary", &self.summary())
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub struct PatchReceipt {
    directory: PathBuf,
}
impl PatchReceipt {
    pub fn directory(&self) -> &Path {
        &self.directory
    }
}

fn safe_storage(path: &Path) -> Result<()> {
    if !path.is_absolute()
        || path.file_name().is_none()
        || path.components().any(|c| {
            matches!(c, Component::ParentDir | Component::CurDir)
                || c.as_os_str().eq_ignore_ascii_case(".git")
                || c.as_os_str().eq_ignore_ascii_case("git~1")
                || (cfg!(windows)
                    && matches!(c,Component::Normal(name) if name.to_string_lossy().contains(':')))
        })
    {
        return Err(invalid(
            "补丁文件必须是明确的普通文件路径，不能位于 Git 管理目录内",
        ));
    }
    for parent in path.ancestors().skip(1) {
        FileIdentity::read(parent).map_err(|_| invalid("补丁所在目录包含链接或不可访问"))?;
    }
    #[cfg(windows)]
    for component in path.components() {
        if let Component::Normal(name) = component {
            parse::safe_path(name.to_str().ok_or_else(|| invalid("无法识别的补丁路径"))?)?;
        }
    }
    Ok(())
}

pub fn read_patch(path: &Path) -> Result<Arc<[u8]>> {
    read_bounded_patch(path, FILE_LIMIT).map(|(_, bytes)| bytes)
}

pub(crate) fn read_bounded_patch(path: &Path, limit: usize) -> Result<(FileIdentity, Arc<[u8]>)> {
    safe_storage(path)?;
    let id = FileIdentity::single_file(path)?;
    let file = File::open(path)?;
    if FileIdentity::opened_file(&file)? != id || file.metadata()?.len() > limit as u64 {
        return Err(invalid(format!(
            "补丁不是普通文件或超过 {} MiB",
            limit / (1024 * 1024)
        )));
    }
    let mut data = vec![];
    file.take(limit as u64 + 1).read_to_end(&mut data)?;
    if data.is_empty() || data.len() > limit {
        return Err(invalid("补丁为空或超出大小限制"));
    }
    if FileIdentity::single_file(path)? != id {
        return Err(invalid("读取补丁期间文件已被替换"));
    }
    Ok((id, data.into()))
}

/// A save dialog can race another application. Never replace an existing
/// destination, even if it was absent when the dialog was shown.
pub fn save_patch(path: &Path, bytes: &[u8]) -> Result<()> {
    if bytes.is_empty() || bytes.len() > FILE_LIMIT {
        return Err(invalid("补丁为空或超出大小限制"));
    }
    safe_storage(path)?;
    let mut file =
        File::create_new(path).map_err(|_| invalid("请选择尚不存在且可写入的补丁文件名"))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn apply_command(
    ops: &Operations<'_>,
    data: &[u8],
    options: &[&str],
    token: &CancelToken,
) -> Result<Vec<u8>> {
    let mut cmd = ops.repo.command("-c");
    cmd.args([
        "apply.ignoreWhitespace=no",
        "-c",
        "submodule.recurse=false",
        "apply",
        "--binary",
        "--whitespace=nowarn",
        "-p1",
    ])
    .args(options)
    .arg("-");
    run_operation(&mut cmd, Some(data), token)
}

fn apply(ops: &Operations<'_>, plan: &PatchPlan, check: bool) -> Result<()> {
    let mut args = vec![];
    if check {
        args.push("--check");
    }
    if plan.target == PatchTarget::Index {
        args.push("--cached");
    }
    if plan.is_recovery() {
        args.push("--reverse");
    }
    apply_command(ops, &plan.bytes, &args, ops.cancel)?;
    Ok(())
}

impl State {
    fn capture(ops: &Operations<'_>, paths: &[PathBuf], target: PatchTarget) -> Result<Self> {
        ops.check_idle()?;
        let index = ops.index_snapshot()?;
        let files = paths
            .iter()
            .map(|p| CheckedPath::capture(ops.repo, p))
            .collect::<Result<Vec<_>>>()?;
        let mut total = 0usize;
        let mut names = vec![];
        for file in &files {
            if file.readonly && target == PatchTarget::Worktree {
                return Err(invalid("补丁目标为只读文件"));
            }
            if file.bytes > FILE_LIMIT as u64 {
                return Err(invalid("补丁目标文件超过 64 MiB"));
            }
            total += file.bytes as usize;
            if total > RECORD_LIMIT {
                return Err(invalid("目标文件总量超过 128 MiB，请拆分补丁"));
            }
            names.extend_from_slice(
                file.relative
                    .to_str()
                    .ok_or_else(|| invalid("文件名不是 UTF-8"))?
                    .as_bytes(),
            );
            names.push(0);
        }
        let entries = checkout::inspect_entries(ops, paths)?;
        // Check staged and on-disk attributes before touching either side.
        let mut attrs = ops.repo.command("check-attr");
        attrs.args([
            "--cached",
            "--stdin",
            "-z",
            "filter",
            "working-tree-encoding",
            "ident",
        ]);
        let output = run_operation(&mut attrs, Some(&names), ops.cancel)?;
        let fields = output.split(|&b| b == 0).collect::<Vec<_>>();
        if fields.len() != paths.len() * 9 + 1
            || fields
                .as_chunks::<3>()
                .0
                .iter()
                .any(|v| !matches!(v[2], b"unset" | b"unspecified"))
        {
            return Err(invalid("暂存属性启用了过滤器、编码转换或标识替换"));
        }
        let raw_ids = ops.raw_file_ids(&files)?;
        Ok(Self {
            repo: ops.repo.clone(),
            identities: ops.checkout_ids()?,
            index,
            files,
            entries,
            raw_ids,
        })
    }

    /// A recovery preview binds exact raw contents. During reversal Git may
    /// replace an inode when restoring bytes, so compare content separately.
    fn digest(&self, ops: &Operations<'_>, identities: bool) -> Result<String> {
        let mut bytes = vec![];
        for id in self.identities {
            bytes.extend(id.to_bytes());
        }
        for text in [&self.repo.head, &self.repo.branch] {
            bytes.extend(text.as_deref().unwrap_or_default().as_bytes());
            bytes.push(0);
        }
        bytes.extend((self.index.bytes().len() as u64).to_le_bytes());
        bytes.extend(self.index.bytes());
        for f in &self.files {
            bytes.extend(f.relative.as_os_str().as_encoded_bytes());
            bytes.push(0);
            bytes.push(u8::from(f.file_id.is_some()));
            if identities {
                bytes.extend(f.parent_id.to_bytes());
                if let Some(id) = f.file_id {
                    bytes.extend(id.to_bytes());
                }
            }
            if let Some(entry) = self.entries.get(&f.relative) {
                bytes.push(1);
                bytes.extend(entry.oid.as_bytes());
                bytes.push(u8::from(entry.executable));
            } else {
                bytes.push(0);
            }
        }
        bytes.extend(&self.raw_ids);
        archive::digest(ops, &bytes)
    }
}

impl Operations<'_> {
    pub fn patch_preview(&self, bytes: Arc<[u8]>, target: PatchTarget) -> Result<PatchPlan> {
        self.guarded(|| self.prepare_patch(bytes, target, None))
    }
    pub fn patch_recovery_preview(&self, directory: &Path) -> Result<PatchPlan> {
        self.guarded(|| self.prepare_reverse(directory))
    }
    fn prepare_reverse(&self, directory: &Path) -> Result<PatchPlan> {
        let (bytes, target, point) = point::load(self, directory)?;
        self.prepare_patch(bytes, target, Some(point))
    }

    fn prepare_patch(
        &self,
        bytes: Arc<[u8]>,
        target: PatchTarget,
        recovery: Option<point::Existing>,
    ) -> Result<PatchPlan> {
        if self.repo.bare {
            return Err(invalid("应用补丁需要工作树"));
        }
        self.check_idle()?;
        let files = parse::inspect(self, &bytes, recovery.is_some())?;
        let names = files.iter().map(|f| f.path.clone()).collect::<Vec<_>>();
        let state = State::capture(self, &names, target)?;
        for item in &files {
            if recovery.is_none()
                && item.change != PatchChange::Create
                && !state.entries.contains_key(&item.path)
            {
                return Err(invalid("补丁不能修改或删除未跟踪文件"));
            }
        }
        if let Some(saved) = &recovery
            && saved.after != state.digest(self, true)?
        {
            return Err(invalid("应用后文件、目录、HEAD 或索引已经变化，拒绝覆盖"));
        }
        let plan = PatchPlan {
            target,
            bytes,
            files,
            state,
            recovery,
        };
        apply(self, &plan, true)?;
        Ok(plan)
    }

    /// The caller supplies the immutable preview, after explicit user approval.
    pub fn patch_execute(&self, plan: &PatchPlan, recovery_root: &Path) -> Result<PatchReceipt> {
        self.guarded(|| {
            if plan.is_recovery()
                || self.prepare_patch(plan.bytes.clone(), plan.target, None)? != *plan
            {
                return Err(invalid("补丁、目标或暂存区已变化，请重新预览"));
            }
            let directory = point::save(self, plan, recovery_root)?;
            let result = self.write_patch(plan, Some(&directory));
            if let Err(mut error) = result {
                error.message =
                    format!("{}\n原始内容保存在 {}", error.message, directory.display());
                return Err(error);
            }
            Ok(PatchReceipt { directory })
        })
    }

    pub fn patch_restore(&self, plan: &PatchPlan) -> Result<String> {
        self.guarded(|| {
            let point = plan
                .recovery
                .as_ref()
                .ok_or_else(|| invalid("缺少已核对的补丁恢复点"))?;
            if self.prepare_reverse(&point.directory)? != *plan {
                return Err(invalid("恢复点或目标已经变化，请重新检查"));
            }
            self.write_patch(plan, None)?;
            Ok("已恢复应用补丁之前的内容".into())
        })
    }

    fn write_patch(&self, plan: &PatchPlan, directory: Option<&Path>) -> Result<()> {
        let paths = plan
            .files
            .iter()
            .map(|f| f.path.clone())
            .collect::<Vec<_>>();
        if State::capture(self, &paths, plan.target)? != plan.state {
            return Err(invalid("写入前检测到外部修改"));
        }
        if self.cancel.is_cancelled() {
            return Err(invalid("操作已取消"));
        }
        let token = CancelToken::new();
        let writing = Operations::new(self.repo, &token);
        apply(&writing, plan, false)?;
        let after = State::capture(&writing, &paths, plan.target)?;
        if (plan.target == PatchTarget::Worktree && after.index != plan.state.index)
            || (plan.target == PatchTarget::Index
                && (after.files != plan.state.files || after.raw_ids != plan.state.raw_ids))
        {
            return Err(invalid("写入后检测到其他范围的变化，请核对恢复点及仓库"));
        }
        if let Some(dir) = directory {
            point::seal(&writing, dir, &after.digest(&writing, true)?)?;
        } else if let Some(saved) = &plan.recovery
            && saved.before != after.digest(&writing, false)?
        {
            return Err(invalid(
                "反向应用完成，但字节校验不一致，请检查恢复点原始文件",
            ));
        }
        Ok(())
    }
}
