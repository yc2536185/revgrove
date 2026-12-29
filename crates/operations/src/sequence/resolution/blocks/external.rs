//! External tools only see four detached copies. No repository lock is held
//! while a person edits the result, so revalidate the entire snapshot at
//! launch, collection, review and final approval.
use super::{
    ConflictBlocks, EditableResult, MAX_EDIT_BYTES, Operations, Resolution, ResolutionPreview,
    Stage, ending, invalid,
};
use revgrove_git::{FileIdentity, Result};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::SystemTime,
};

const BOM: &[u8] = b"\xef\xbb\xbf";
const NAMES: [&str; 4] = ["base.txt", "ours.txt", "theirs.txt", "result.txt"];

impl ConflictBlocks {
    fn external_inputs(&self) -> Result<[&[u8]; 4]> {
        let files = [
            self.view
                .stage_bytes(1)
                .ok_or_else(|| invalid("缺少共同祖先，无法启动三方合并"))?,
            self.view.stage_bytes(2).unwrap(),
            self.view.stage_bytes(3).unwrap(),
            self.view.current_bytes().unwrap(),
        ];
        for data in files {
            if data.len() > MAX_EDIT_BYTES {
                return Err(invalid(
                    "外部合并要求祖先、双方、工作区和结果分别不超过 64 KiB",
                ));
            }
            if (data.contains(&b'\n') && ending(data).is_none())
                || data
                    .strip_prefix(BOM)
                    .unwrap_or(data)
                    .windows(BOM.len())
                    .any(|w| w == BOM)
            {
                return Err(invalid("不能将混合行尾或包含多处 BOM 的内容交给外部工具"));
            }
        }
        if files[1..3]
            .iter()
            .any(|side| side.starts_with(BOM) != files[3].starts_with(BOM))
        {
            return Err(invalid("双方与工作区的 BOM 不一致，请使用内置逐块处理"));
        }
        Ok(files)
    }

    pub fn external_sizes(&self) -> Result<[usize; 4]> {
        Ok(self.external_inputs()?.map(<[u8]>::len))
    }
}

pub struct MergeCopies {
    source: Arc<ConflictBlocks>,
    scratch: Scratch,
}

// Own the cleanup guard before pinning or writing. A failed preparation
// releases its own handles and must never clean up a replacement directory.
struct Scratch {
    dir: PathBuf,
    owner: FileIdentity,
    paths: [PathBuf; 4],
    files: Vec<FileIdentity>,
    inputs: Vec<File>,
    pins: Vec<File>,
}

impl MergeCopies {
    pub fn directory(&self) -> &Path {
        &self.scratch.dir
    }

    /// Common ancestor, stage 2, stage 3, editable copy of the worktree.
    pub fn paths(&self) -> [&Path; 4] {
        self.scratch.paths.each_ref().map(PathBuf::as_path)
    }

    fn verify_inputs(&self) -> Result<()> {
        self.scratch.check_owner()?;
        let expected = self.source.external_inputs()?;
        for (i, data) in expected[..3].iter().enumerate() {
            let (mut held, id) = FileIdentity::lock_local_file(&self.scratch.paths[i])?;
            if id != self.scratch.files[i] || bounded(&mut held)? != *data {
                return Err(invalid("外部程序修改了输入副本，已丢弃结果"));
            }
        }
        Ok(())
    }
}

impl Scratch {
    fn capture(dir: PathBuf) -> Result<Self> {
        Ok(Self {
            owner: FileIdentity::read(&dir)?,
            paths: NAMES.map(|name| dir.join(name)),
            dir,
            files: vec![],
            inputs: vec![],
            pins: vec![],
        })
    }

    fn check_owner(&self) -> Result<()> {
        if FileIdentity::read(&self.dir)? != self.owner {
            return Err(invalid("外部合并临时目录已变化"));
        }
        Ok(())
    }

    fn write(mut self, data: [&[u8]; 4]) -> Result<Self> {
        self.pins = FileIdentity::pin_local_directories(&self.dir)?;
        // The handles may have pinned a different directory under the same
        // name. Check its identity before creating even the first input.
        self.check_owner()?;
        for (index, bytes) in data.into_iter().enumerate() {
            let path = &self.paths[index];
            let mut file = File::create_new(path)?;
            self.files.push(FileIdentity::opened_file(&file)?);
            file.write_all(bytes)?;
            drop(file);
            let (mut held, id) = FileIdentity::lock_local_file(path)?;
            if id != self.files[index] || bounded(&mut held)? != bytes {
                return Err(invalid("临时文件已变化，未启动合并"));
            }
            if index < 3 {
                self.inputs.push(held);
            }
        }
        Ok(self)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        self.inputs.clear();
        // Never follow a replaced directory or recursively remove tool-created
        // files. A backup or a replaced path stays for manual inspection.
        if self.check_owner().is_err() {
            return;
        }
        for (path, id) in self.paths.iter().zip(&self.files) {
            if FileIdentity::single_file(path).ok() == Some(*id) {
                let _ = fs::remove_file(path);
            }
        }
        self.pins.clear();
        if self.check_owner().is_ok() {
            let _ = fs::remove_dir(&self.dir);
        }
    }
}

fn bounded(file: &mut File) -> Result<Vec<u8>> {
    let size = file.metadata()?.len();
    if size > MAX_EDIT_BYTES as u64 {
        return Err(invalid("外部合并文件超过 64 KiB，未读取结果"));
    }
    let mut bytes = Vec::with_capacity(size as usize);
    file.take(MAX_EDIT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 != size {
        return Err(invalid("读取期间外部合并副本已变化"));
    }
    Ok(bytes)
}

/// One immutable, reviewed run. Identical bytes from another invocation are
/// not interchangeable. Re-open the result for both subsequent approvals.
pub struct MergeOutput {
    copies: MergeCopies,
    bytes: Arc<[u8]>,
    modified: SystemTime,
}

impl PartialEq for MergeOutput {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}
impl Eq for MergeOutput {}

impl MergeOutput {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn path(&self) -> &Path {
        self.copies.source.path()
    }

    pub(in crate::sequence::resolution) fn pin_result(&self) -> Result<File> {
        self.copies.verify_inputs()?;
        let (mut held, id) = FileIdentity::lock_local_file(&self.copies.scratch.paths[3])?;
        if self.copies.scratch.files[3] != id
            || held.metadata()?.modified()? != self.modified
            || bounded(&mut held)? != self.bytes.as_ref()
        {
            return Err(invalid("复核后外部结果已变化，请重新合并"));
        }
        Ok(held)
    }
}

impl Operations<'_> {
    /// Compare directory IDs, not just spellings (drive aliases, case, 8.3).
    /// The caller keeps the candidate pinned through use.
    pub fn check_merge_location(&self, folder: &Path) -> Result<()> {
        let dirs = folder
            .ancestors()
            .map(FileIdentity::read)
            .collect::<std::io::Result<Vec<_>>>()?;
        let trees = self.repo.worktrees(self.cancel)?;
        for root in trees.iter().map(|v| &v.path).chain([
            &self.repo.root,
            &self.repo.git_dir,
            &self.repo.common_dir,
        ]) {
            if folder.starts_with(root)
                || (root.try_exists()? && dirs.contains(&FileIdentity::read(root)?))
            {
                return Err(invalid(
                    "外部合并程序和临时目录必须在仓库、管理目录和关联工作树之外",
                ));
            }
        }
        Ok(())
    }

    fn recheck_external(&self, source: &ConflictBlocks) -> Result<ConflictBlocks> {
        let fresh = self.prepare_blocks(source.path())?;
        if fresh != *source {
            return Err(invalid(
                "合并期间工作区、索引或操作状态已变化，请刷新。未写入结果。",
            ));
        }
        Ok(fresh)
    }

    pub fn prepare_merge_copies(&self, source: Arc<ConflictBlocks>) -> Result<MergeCopies> {
        self.guarded(|| {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let data = source.external_inputs()?;
            self.recheck_external(&source)?;
            let root = std::env::temp_dir();
            let _parent = FileIdentity::pin_local_directories(&root)?;
            self.check_merge_location(&root)?;
            let stamp = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let dir = root.join(format!(
                "sg-merge-{}-{stamp}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                fs::DirBuilder::new().mode(0o700).create(&dir)?;
            }
            #[cfg(not(unix))]
            fs::create_dir(&dir)?;
            let scratch = Scratch::capture(dir)?.write(data)?;
            Ok(MergeCopies { source, scratch })
        })
    }

    pub fn collect_merge_output(&self, mut copies: MergeCopies) -> Result<Arc<MergeOutput>> {
        self.guarded(|| {
            copies.verify_inputs()?;
            // Editors may save by atomic replacement. Only adopt a new
            // regular, single-link result before showing the first review.
            let (mut held, id) = FileIdentity::lock_local_file(&copies.scratch.paths[3])?;
            copies.scratch.files[3] = id;
            let modified = held.metadata()?.modified()?;
            let bytes = bounded(&mut held)?;
            let source = self.recheck_external(&copies.source)?;
            let original = source.view.current_bytes().unwrap();
            let parsed = EditableResult::capture(&bytes, source.rules, ending(original))?;
            if parsed.text().is_empty() {
                return Err(invalid("外部合并结果为空，请用内置编辑器确认清空文件"));
            }
            if parsed.has_bom() != original.starts_with(BOM)
                || Some(parsed.line_ending()) != ending(original)
            {
                return Err(invalid("外部合并改变了 BOM 或行尾，请按原格式保存"));
            }
            Ok(Arc::new(MergeOutput {
                copies,
                bytes: bytes.into(),
                modified,
            }))
        })
    }

    pub fn preview_external_resolution(
        &self,
        output: Arc<MergeOutput>,
    ) -> Result<ResolutionPreview> {
        self.guarded(|| {
            let _held = output.pin_result()?;
            self.refresh_external(&output)
        })
    }

    pub(in crate::sequence::resolution) fn refresh_external(
        &self,
        output: &Arc<MergeOutput>,
    ) -> Result<ResolutionPreview> {
        let source = self.recheck_external(&output.copies.source)?;
        source.rules.check(&output.bytes)?;
        let stage = Stage {
            mode: source.view.conflict.ours.as_ref().unwrap().mode.clone(),
            oid: self.resolution_oid(source.path(), &output.bytes, false)?,
        };
        Ok(ResolutionPreview {
            view: source.view,
            snapshot: source.snapshot,
            choice: Resolution::Blocks,
            after: Some(Arc::clone(&output.bytes)),
            stage: Some(stage),
            block_choices: None,
            result_edit: None,
            external: Some(Arc::clone(output)),
            checked: Some(source.file),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{FileIdentity, NAMES, PathBuf, Scratch, SystemTime, fs};
    use revgrove_git::ErrorKind;

    const DATA: [&[u8]; 4] = [b"base", b"ours", b"theirs", b"result"];

    fn folder(case: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("sg-external-{case}-{}-{stamp}", std::process::id()));
        fs::create_dir(&path).unwrap();
        path
    }

    #[test]
    fn replaced_merge_directory_is_rejected_before_the_first_copy() {
        let root = folder("replaced");
        let dir = root.join("selected");
        let original = root.join("original");
        fs::create_dir(&dir).unwrap();
        let scratch = Scratch::capture(dir.clone()).unwrap();
        let expected = scratch.owner;
        // Substitute an ordinary, empty directory at the exact boundary
        // between the initial identity read and acquisition of the handles.
        fs::rename(&dir, &original).unwrap();
        fs::create_dir(&dir).unwrap();
        let replacement = FileIdentity::read(&dir).unwrap();
        assert_ne!(expected, replacement);
        assert!(matches!(scratch.write(DATA), Err(e) if e.kind == ErrorKind::InvalidInput));
        assert_eq!(FileIdentity::read(&dir).unwrap(), replacement);
        assert_eq!(FileIdentity::read(&original).unwrap(), expected);
        // Nonrecursive removal also proves neither directory received a
        // copy and that failure released any handles on the replacement.
        fs::remove_dir(dir).unwrap();
        fs::remove_dir(original).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn partial_merge_copy_failure_preserves_the_existing_file() {
        let dir = folder("partial");
        let scratch = Scratch::capture(dir.clone()).unwrap();
        let existing = dir.join(NAMES[2]);
        fs::write(&existing, b"untouched").unwrap();
        assert!(matches!(scratch.write(DATA), Err(e) if e.kind == ErrorKind::Io));
        assert_eq!(fs::read(&existing).unwrap(), b"untouched");
        fs::remove_file(existing).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn dropping_merge_copies_releases_the_directory_before_removal() {
        let dir = folder("complete");
        let scratch = Scratch::capture(dir.clone()).unwrap().write(DATA).unwrap();
        assert_eq!(scratch.inputs.len(), 3);
        for (path, bytes) in scratch.paths.iter().zip(DATA) {
            assert_eq!(fs::read(path).unwrap(), bytes);
        }
        drop(scratch);
        assert!(!dir.try_exists().unwrap());
    }
}
