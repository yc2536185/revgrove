use super::{
    Conflict, Image, Kind, Markers, Operations, Resolution, ResolutionPreview, Snapshot, Stage,
    invalid, recovery,
};
use crate::protected_path::CheckedPath;
use revgrove_git::{CancelToken, FileIdentity, Repository, Result, run_operation};
use std::{
    fs::{self, File},
    io::Write,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

#[derive(Clone, PartialEq, Eq)]
pub(super) struct ResolutionRecord {
    pub repo: Repository,
    pub markers: Markers,
    pub kind: Option<Kind>,
    pub conflict: Conflict,
    pub choice: Resolution,
    pub before: Image,
    pub after: Image,
    stage: Option<Stage>,
    checked: Option<CheckedPath>,
}

impl ResolutionRecord {
    pub fn new(preview: &ResolutionPreview) -> Self {
        Self {
            repo: preview.snapshot.repo.clone(),
            markers: preview.snapshot.markers.clone(),
            kind: preview.kind(),
            conflict: preview.conflict().clone(),
            choice: preview.choice,
            before: preview.view.current.clone(),
            after: preview.after.clone(),
            stage: preview.stage.clone(),
            checked: preview.checked.clone(),
        }
    }

    pub fn bind_result(&mut self, id: Option<FileIdentity>) {
        if let Some(file) = &mut self.checked {
            file.file_id = id;
            file.bytes = self.after.as_ref().map_or(0, |v| v.len() as u64);
        }
    }

    fn same_file(&self) -> bool {
        self.checked.as_ref().is_none_or(|expected| {
            CheckedPath::capture(&self.repo, &self.conflict.path)
                .is_ok_and(|live| live == *expected)
        })
    }

    /// Raw index-info uses NUL delimiters. A path starting with '-' or ':'
    /// cannot become an option or a pathspec. Removal comes before stages 1–3.
    fn entries(&self, resolved: bool) -> Vec<u8> {
        let mut output = Vec::new();
        let mut add = |stage: &Stage, number: u8| {
            output.extend_from_slice(format!("{} {} {number}\t", stage.mode, stage.oid).as_bytes());
            output.extend_from_slice(self.conflict.path.as_os_str().as_encoded_bytes());
            output.push(0);
        };
        if resolved {
            if let Some(stage) = &self.stage {
                add(stage, 0);
            }
        } else {
            let c = &self.conflict;
            for (number, side) in [(1, &c.base), (2, &c.ours), (3, &c.theirs)] {
                if let Some(stage) = side {
                    add(stage, number);
                }
            }
        }
        output
    }

    pub fn matches(&self, snapshot: &Snapshot) -> bool {
        if self.repo != snapshot.repo
            || self.markers != snapshot.markers
            || snapshot.state.reason.is_some()
            || !self.same_file()
        {
            return false;
        }
        let name = self.conflict.path.as_os_str().as_encoded_bytes();
        let mut actual = Vec::new();
        for row in snapshot.index.split(|b| *b == 0).filter(|r| !r.is_empty()) {
            let Some(tab) = row.iter().position(|b| *b == b'\t') else {
                return false;
            };
            if &row[tab + 1..] == name {
                actual.extend_from_slice(&row[2..]);
                actual.push(0);
            }
        }
        actual == self.entries(true)
            && recovery::image(&self.repo.root, &self.conflict.path, recovery::MAX_BYTES)
                .is_ok_and(|image| image == self.after)
    }

    fn path_index(&self, token: &CancelToken) -> Result<Vec<u8>> {
        let mut cmd = self.repo.command("ls-files");
        cmd.args(["--stage", "-z", "--"]).arg(&self.conflict.path);
        run_operation(&mut cmd, None, token)
    }

    fn set_index(&self, resolved: bool, token: &CancelToken) -> Result<()> {
        let width = self
            .conflict
            .ours
            .as_ref()
            .or(self.conflict.theirs.as_ref())
            .or(self.conflict.base.as_ref())
            .ok_or_else(|| invalid("无法确定索引对象长度"))?
            .oid
            .len();
        let mut data = format!("0 {}\t", "0".repeat(width)).into_bytes();
        data.extend_from_slice(self.conflict.path.as_os_str().as_encoded_bytes());
        data.push(0);
        data.extend(self.entries(resolved));
        let mut cmd = self.repo.command("update-index");
        cmd.args(["-z", "--index-info"]);
        run_operation(&mut cmd, Some(&data), token)?;
        Ok(())
    }

    fn same_operation(&self, token: &CancelToken) -> bool {
        self.repo
            .git()
            .open(&self.repo.root, token)
            .is_ok_and(|r| r == self.repo)
            && Markers::read(&self.repo.git_dir).is_ok_and(|m| m == self.markers)
    }

    pub fn apply(
        &self,
        ops: &Operations<'_>,
        snapshot: &Snapshot,
        undo: bool,
    ) -> Result<Option<FileIdentity>> {
        let path = &self.conflict.path;
        let (old, new) = if undo {
            (&self.after, &self.before)
        } else {
            (&self.before, &self.after)
        };
        if self.path_index(ops.cancel)? != self.entries(undo)
            || &ops.resolution_snapshot()? != snapshot
            || !self.same_file()
            || recovery::image(&self.repo.root, path, recovery::MAX_BYTES)? != *old
        {
            return Err(invalid("工作区、索引或操作状态已变化，未执行文件写入"));
        }
        // Like Operations::write, don't interrupt an index transaction.
        let token = CancelToken::new();
        self.set_index(!undo, &token)?;
        if self.path_index(&token)? != self.entries(!undo) || !self.same_operation(&token) {
            return Err(invalid("更新后索引又发生了变化，已停止工作区写入，请刷新"));
        }
        // A post-index-change hook can edit the file, update HEAD or move
        // the index. Never overwrite such an edit, even during rollback.
        let identity = self.checked.as_ref().and_then(|file| file.file_id);
        let result = if !self.same_file() {
            Err(invalid("暂存时工作区文件已被替换，不覆盖外部内容"))
        } else {
            match (old.as_deref(), new.as_deref()) {
                (from, to) if from == to => {
                    if recovery::image(&self.repo.root, path, recovery::MAX_BYTES)
                        .is_ok_and(|image| image.as_deref() == from)
                    {
                        Ok(identity)
                    } else {
                        Err(invalid("暂存时工作区文件发生变化，未覆盖新内容"))
                    }
                }
                (Some(previous), Some(next)) => {
                    replace(&self.repo.root, path, previous, next, identity)
                }
                _ => Err(invalid("不自动创建或删除冲突文件")),
            }
        };
        if let Err(err) = result {
            // Never roll back over somebody else's index entry. Only this
            // literal path is restored, leaving other paths entirely alone.
            let rolled_back = self
                .path_index(&token)
                .is_ok_and(|raw| raw == self.entries(!undo))
                && self.same_operation(&token)
                && self.set_index(undo, &token).is_ok();
            if !rolled_back {
                return Err(invalid(format!(
                    "{}。索引未恢复，请检查该文件的暂存状态",
                    err.message
                )));
            }
            return Err(err);
        }
        result
    }
}

/// Preserve the old inode while publishing the new content. Linking into an
/// occupied destination fails without replacing an editor's newer file. Both
/// paths are on the same volume. Unsupported filesystems fail before the move.
fn replace(
    root: &Path,
    path: &Path,
    expected: &[u8],
    replacement: &[u8],
    identity: Option<FileIdentity>,
) -> Result<Option<FileIdentity>> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    if recovery::image(root, path, recovery::MAX_BYTES)?.as_deref() != Some(expected) {
        return Err(invalid("工作区文件已变化，未覆盖新内容"));
    }
    let target = root.join(path);
    let permissions = fs::symlink_metadata(&target)?.permissions();
    if permissions.readonly() {
        return Err(invalid("不能替换只读文件"));
    }
    let parent = target
        .parent()
        .ok_or_else(|| invalid("找不到冲突文件的父目录"))?;
    let temp = parent.join(format!(
        ".sg-resolution-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&temp)?;
    let incoming = temp.join("next");
    let backup = temp.join("previous");
    let check = temp.join("link-check");
    let result = (|| -> Result<Option<FileIdentity>> {
        let mut writer = File::create_new(&incoming)?;
        writer.write_all(replacement)?;
        writer.sync_all()?;
        let created = if identity.is_some() {
            Some(FileIdentity::opened_file(&writer)?)
        } else {
            None
        };
        drop(writer);
        fs::set_permissions(&incoming, permissions)?;
        fs::hard_link(&incoming, &check)?;
        fs::remove_file(&check)?;
        fs::rename(&target, &backup)?;
        let valid = identity.is_none_or(|id| FileIdentity::single_file(&backup).ok() == Some(id))
            && recovery::image(&temp, Path::new("previous"), recovery::MAX_BYTES)
                .is_ok_and(|image| image.as_deref() == Some(expected));
        if !valid || fs::hard_link(&incoming, &target).is_err() {
            if fs::hard_link(&backup, &target).is_err() {
                return Err(invalid(format!(
                    "目标路径已变化，未覆盖新文件，原文件保留在 {}",
                    backup.display()
                )));
            }
            let _ = fs::remove_file(&backup);
            return Err(invalid("文件在替换时发生变化，已保留原内容"));
        }
        let _ = fs::remove_file(&backup);
        Ok(created)
    })();
    let _ = fs::remove_file(incoming);
    let _ = fs::remove_dir(temp);
    result
}
