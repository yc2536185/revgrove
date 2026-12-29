//! Inspect and review per-checkout assume-unchanged / skip-worktree bits.
//! Never edit a sparse or unmerged index. Git edits a private copy under
//! index.lock and the original is replaced only after an exact comparison.
use super::{
    Operations, invalid,
    protected_path::{CheckedPath, validate_relative},
    repository_settings::atomic::{PendingFile, Stamp},
};
use revgrove_git::{
    CancelToken, Change, ErrorKind, FileIdentity, Repository, Result, run_operation,
};
use std::{
    fmt,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexFlag {
    Assume,
    Skip,
    Both,
}
impl IndexFlag {
    pub fn label(self) -> &'static str {
        match self {
            Self::Assume => "assume-unchanged",
            Self::Skip => "skip-worktree",
            Self::Both => "assume-unchanged + skip-worktree",
        }
    }
    fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            b'h' => Some(Self::Assume),
            b'S' => Some(Self::Skip),
            b's' => Some(Self::Both),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlaggedEntry {
    pub path: PathBuf,
    pub flag: IndexFlag,
    pub object: String,
    pub mode: String,
}
impl FlaggedEntry {
    pub fn regular(&self) -> bool {
        matches!(self.mode.as_str(), "100644" | "100755")
    }
}

#[derive(Default, Debug)]
pub struct FlagList {
    pub entries: Vec<FlaggedEntry>,
    pub blocked: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FlagAction {
    /// Explicit opt-in from an unstaged tracked modification.
    Assume(Change),
    /// Remove the exact set of hidden flags shown on this entry.
    Restore(FlaggedEntry),
}
impl FlagAction {
    pub fn path(&self) -> &Path {
        match self {
            Self::Assume(change) => &change.path,
            Self::Restore(entry) => &entry.path,
        }
    }
}

#[derive(PartialEq, Eq)]
pub struct FlagPlan {
    owner: Repository,
    ids: [FileIdentity; 3],
    action: FlagAction,
    stamp: Stamp,
    records: Arc<[u8]>,
    offset: usize,
    file: CheckedPath,
    bytes: Vec<u8>,
    summary: String,
}
impl fmt::Debug for FlagPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FlagPlan")
            .field("head", &self.owner.head)
            .finish_non_exhaustive()
    }
}
impl FlagPlan {
    pub fn summary(&self) -> &str {
        &self.summary
    }
    pub fn path(&self) -> &Path {
        self.action.path()
    }
}

struct Selected {
    offset: usize,
    oid: String,
    mode: String,
    tag: u8,
}

fn inspect(records: &[u8], wanted: Option<&Path>) -> Result<(FlagList, Option<Selected>)> {
    let mut flags = FlagList::default();
    let mut selected = None;
    let mut offset = 0;
    for record in records.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let tab = record
            .iter()
            .position(|b| *b == b'\t')
            .ok_or_else(|| invalid("索引记录没有路径"))?;
        let metadata =
            std::str::from_utf8(&record[..tab]).map_err(|_| invalid("索引元数据无法解析"))?;
        let mut parts = metadata.split(' ');
        let (Some(mark), Some(mode), Some(oid), Some(stage), None) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            return Err(invalid("索引记录不完整"));
        };
        if mark.len() != 1
            || !matches!(oid.len(), 40 | 64)
            || !oid.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(invalid("索引对象或标记无效"));
        }
        let tag = mark.as_bytes()[0];
        if stage != "0" || !matches!(tag, b'H' | b'h' | b'S' | b's') {
            flags.blocked = Some("索引包含未合并项目或不支持的状态，请先解决冲突。".into());
        }
        if mode == "040000" {
            flags.blocked = Some("检测到稀疏索引，仅可查看。".into());
        }
        if wanted.is_some() || tag != b'H' {
            let path = Path::new(
                std::str::from_utf8(&record[tab + 1..])
                    .map_err(|_| invalid("索引路径无法按 UTF-8 读取"))?,
            );
            if let Some(flag) = IndexFlag::from_tag(tag)
                && stage == "0"
            {
                flags.entries.push(FlaggedEntry {
                    path: path.to_owned(),
                    flag,
                    object: oid.into(),
                    mode: mode.into(),
                });
            }
            if wanted == Some(path) {
                if selected.is_some() {
                    return Err(invalid("同一路径有多个索引记录，不能更改标记"));
                }
                selected = Some(Selected {
                    offset,
                    oid: oid.into(),
                    mode: mode.into(),
                    tag,
                });
            }
        }
        offset += record.len() + 1;
    }
    Ok((flags, selected))
}

fn evidence(file: &CheckedPath, bytes: &[u8], oid: &str) -> String {
    if file.file_id.is_none() {
        "当前文件不存在，仍保留缺失状态".to_owned()
    } else if bytes.trim_ascii() == oid.as_bytes() {
        format!("原始内容与索引一致，{} 字节", file.bytes)
    } else {
        format!(
            "工作区原始内容与索引不同，{} 字节。换行或过滤器也可能造成差异。",
            file.bytes
        )
    }
}
impl Operations<'_> {
    fn flag_records(&self, index: Option<&Path>, cancel: &CancelToken) -> Result<Vec<u8>> {
        if self.repo.bare {
            return Err(invalid("裸仓库没有工作树索引"));
        }
        let mut cmd = self.repo.command("ls-files");
        if let Some(path) = index {
            cmd.env("GIT_INDEX_FILE", path);
        }
        run_operation(cmd.args(["--sparse", "-v", "--stage", "-z"]), None, cancel)
    }
    fn protected_index(&self) -> Result<Option<String>> {
        let mut cmd = self.repo.command("config");
        cmd.args([
            "--type=bool",
            "--null",
            "--get-regexp",
            r"^(core\.sparsecheckout|index\.sparse|core\.splitindex)$",
        ]);
        let config = match run_operation(&mut cmd, None, self.cancel) {
            Ok(raw) => raw,
            Err(e) if e.kind == ErrorKind::Git && e.code == Some(1) => vec![],
            Err(e) => return Err(e),
        };
        if config
            .split(|b| *b == 0)
            .any(|line| line.ends_with(b"\ntrue"))
        {
            return Ok(Some(
                "此工作树启用了稀疏检出、稀疏索引或分裂索引，仅可查看。".into(),
            ));
        }
        let mut shared = self.repo.command("rev-parse");
        if !run_operation(shared.arg("--shared-index-path"), None, self.cancel)?
            .trim_ascii()
            .is_empty()
        {
            return Ok(Some("检测到分裂索引，仅可查看。".into()));
        }
        Ok(None)
    }
    pub fn index_flags(&self) -> Result<FlagList> {
        self.check_snapshot()?;
        let (mut flags, _) = inspect(&self.flag_records(None, self.cancel)?, None)?;
        if flags.blocked.is_none() {
            flags.blocked = self.protected_index()?;
        }
        if flags.blocked.is_none() && self.check_idle().is_err() {
            flags.blocked = Some("工作树当前忙或已有索引锁，仅可查看。".into());
        }
        self.check_snapshot()?;
        Ok(flags)
    }
    /// Explicit inspection is available even on a read-only checkout. Hash
    /// only the selected regular file, without storing an object or applying
    /// arbitrary clean filters. Do not interpret a raw mismatch as a Git diff.
    pub fn review_flag(&self, shown: &FlaggedEntry) -> Result<String> {
        if !shown.regular() || !self.index_flags()?.entries.contains(shown) {
            return Err(invalid("标记已变化或不是普通文件，请刷新"));
        }
        let file = CheckedPath::capture(self.repo, &shown.path)?;
        let bytes = self.raw_file_ids(std::slice::from_ref(&file))?;
        if CheckedPath::capture(self.repo, &shown.path)? != file
            || !self.index_flags()?.entries.contains(shown)
        {
            return Err(invalid("核对期间文件或索引已变化，请刷新"));
        }
        Ok(evidence(&file, &bytes, &shown.object))
    }
    pub fn flag_preview(&self, action: FlagAction) -> Result<FlagPlan> {
        self.guarded(|| self.prepare_flag(&action))
    }
    fn prepare_flag(&self, action: &FlagAction) -> Result<FlagPlan> {
        self.check_idle()?;
        if let Some(reason) = self.protected_index()? {
            return Err(invalid(reason));
        }
        let path = action.path();
        validate_relative(path)?;
        let index = self.repo.git_dir.join("index");
        let ids = self.checkout_ids()?;
        let stamp = Stamp::index(&index)?;
        let records = self.flag_records(None, self.cancel)?;
        let (list, selected) = inspect(&records, Some(path))?;
        if let Some(reason) = list.blocked {
            return Err(invalid(reason));
        }
        let entry = selected.ok_or_else(|| invalid("索引项目已消失，请刷新"))?;
        if !matches!(entry.mode.as_str(), "100644" | "100755") {
            return Err(invalid("只能修改普通文件的索引标记"));
        }
        let file = CheckedPath::capture(self.repo, path)?;
        let operation = match action {
            FlagAction::Assume(change) => {
                if entry.tag != b'H'
                    || change.index != ' '
                    || change.worktree != 'M'
                    || change.old_path.is_some()
                    || file.file_id.is_none()
                {
                    return Err(invalid("仅可标记未暂存且无其他索引标记的已跟踪文件修改"));
                }
                self.validate_change(change, false)?;
                "设置 assume-unchanged。Git 可能不再显示此文件的修改。这不会备份文件，切换或合并前请先还原检查。".into()
            }
            FlagAction::Restore(shown) => {
                if !list.entries.contains(shown) {
                    return Err(invalid("索引标记或暂存对象已变化，请刷新列表"));
                }
                format!(
                    "移除 {}。文件修改或删除可能重新出现在本地修改列表。",
                    shown.flag.label()
                )
            }
        };
        let bytes = self.raw_file_ids(std::slice::from_ref(&file))?;
        let data = evidence(&file, &bytes, &entry.oid);
        if Stamp::index(&index)? != stamp || CheckedPath::capture(self.repo, path)? != file {
            return Err(invalid("读取期间索引或路径已变化，请刷新"));
        }
        let summary = format!(
            "{}\n{operation}\n暂存对象 {}\n{data}\n仅改变当前工作树中此文件的索引标记，不暂存或还原文件内容。",
            path.display(),
            entry.oid
        );
        Ok(FlagPlan {
            owner: self.repo.clone(),
            ids,
            stamp,
            action: action.clone(),
            records: records.into(),
            offset: entry.offset,
            file,
            bytes,
            summary,
        })
    }

    /// A pre-existing hidden entry can have a stale stat record *older*
    /// than the index itself. When its bytes differ, allow Git's own racy
    /// check to examine the whole ambiguous second, including neighbours.
    fn flag_index_time(&self, plan: &FlagPlan) -> Result<SystemTime> {
        let original = plan.stamp.modified();
        let FlagAction::Restore(entry) = &plan.action else {
            return Ok(original);
        };
        if plan.file.file_id.is_none() || plan.bytes.trim_ascii() == entry.object.as_bytes() {
            return Ok(original);
        }
        let modified = std::fs::symlink_metadata(self.repo.root.join(plan.path()))?.modified()?;
        if modified >= original {
            return Ok(original);
        }
        let seconds = modified
            .duration_since(UNIX_EPOCH)
            .map_err(|_| invalid("无法核对文件修改时间，已保留原索引"))?
            .as_secs();
        // This single-path diagnostic is only an optimization. If Git
        // changes the debug format, fall back to the conservative bound.
        // A file with a clearly newer/different stat needs no backdating.
        let mut cmd = self.repo.command("ls-files");
        let raw = run_operation(
            cmd.args(["--debug", "-z", "--"]).arg(plan.path()),
            None,
            self.cancel,
        )?;
        if cached_second(&raw, plan.path()).is_some_and(|cached| cached != seconds) {
            return Ok(original);
        }
        if seconds == 0 {
            return Err(invalid("无法在文件时间的第一秒内核对索引，已保留原标记"));
        }
        Ok(UNIX_EPOCH + Duration::from_secs(seconds))
    }

    pub fn flag_execute(&self, plan: &FlagPlan) -> Result<String> {
        self.guarded(|| {
            if plan.owner != *self.repo || self.prepare_flag(&plan.action)? != *plan {
                return Err(invalid("工作树、索引或文件已变化，请重新预览"));
            }
            let path = plan.path();
            let mut expected = plan.records.to_vec();
            let (next, options, success): (u8, &[&str], &str) = match &plan.action {
                FlagAction::Assume(_) => (
                    b'h',
                    &["--assume-unchanged"],
                    "已设置 assume-unchanged，请在切换前还原检查",
                ),
                FlagAction::Restore(entry) => (
                    b'H',
                    match entry.flag {
                        IndexFlag::Assume => &["--no-assume-unchanged"],
                        IndexFlag::Skip => &["--no-skip-worktree"],
                        IndexFlag::Both => &["--no-assume-unchanged", "--no-skip-worktree"],
                    },
                    "已还原此文件的索引检查，工作区内容保持不变",
                ),
            };
            expected[plan.offset] = next;
            let index = self.repo.git_dir.join("index");
            // Hold the real index lock while Git serializes the candidate.
            // Never redirect the main repository's index from a linked tree.
            let mut pending = PendingFile::begin(&index, Some(&plan.stamp), true)?;
            let input_time = self.flag_index_time(plan)?;
            let commit = CancelToken::new();
            for option in options {
                // update-index replaces its input. Re-apply the boundary
                // before clearing the second bit of a doubly marked entry.
                pending.prepare_index_time(input_time)?;
                let mut cmd = self.repo.command("update-index");
                cmd.env("GIT_INDEX_FILE", pending.temporary_path())
                    .args([*option, "--"])
                    .arg(path);
                run_operation(&mut cmd, None, &commit)?;
                pending.record_replacement()?;
            }
            if self.flag_records(Some(pending.temporary_path()), &commit)? != expected {
                return Err(invalid("索引回读与预览不同，已保留原索引"));
            }
            self.check_snapshot()?;
            Self::check_sequence_markers(&self.repo.git_dir)?;
            if self.checkout_ids()? != plan.ids
                || self.protected_index()?.is_some()
                || self.flag_records(None, self.cancel)? != plan.records.as_ref()
                || CheckedPath::capture(self.repo, path)? != plan.file
                || self.raw_file_ids(std::slice::from_ref(&plan.file))? != plan.bytes
            {
                return Err(invalid("校验期间工作树、索引或文件已变化，已保留原索引"));
            }
            pending.commit()?;
            Ok(success.into())
        })
    }
}

fn cached_second(raw: &[u8], wanted: &Path) -> Option<u64> {
    let mut fields = raw.split(|b| *b == 0);
    let name = std::str::from_utf8(fields.next()?).ok()?;
    let stats = std::str::from_utf8(fields.next()?).ok()?;
    if Path::new(name) != wanted || fields.next().is_some() {
        return None;
    }
    let time = stats
        .lines()
        .find_map(|line| line.trim_start().strip_prefix("mtime: "))?;
    let (seconds, nanos) = time.split_once(':')?;
    if nanos.parse::<u32>().ok()? >= 1_000_000_000 {
        return None;
    }
    seconds.parse().ok()
}
