use super::{CheckedPath, FILE_LIMIT, Image, invalid};
use revgrove_git::{FileIdentity, Repository, Result};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, Write};
use std::path::Path;
use std::sync::Arc;

pub(super) fn read_current(repo: &Repository, state: &CheckedPath) -> Result<Option<Arc<[u8]>>> {
    let Some(id) = state.file_id else {
        return Ok(None);
    };
    let file = File::open(repo.root.join(&state.relative))?;
    if FileIdentity::opened_file(&file)? != id {
        return Err(invalid("读取前文件已被替换"));
    }
    let mut data = Vec::new();
    file.take(FILE_LIMIT as u64 + 1).read_to_end(&mut data)?;
    if data.len() as u64 != state.bytes || data.len() > FILE_LIMIT {
        return Err(invalid("读取期间文件长度发生变化"));
    }
    Ok(Some(data.into()))
}

fn open(path: &Path, create: bool, executable: bool) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(create);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Deny concurrent writes and replacement while keeping readers alive.
        const FILE_SHARE_READ: u32 = 1;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(if executable { 0o755 } else { 0o644 });
    }
    #[cfg(not(unix))]
    let _ = executable;
    Ok(options.open(path)?)
}

pub(super) struct Slot {
    file: Option<File>,
    id: Option<FileIdentity>,
}

pub(super) fn open_all(repo: &Repository, images: &[Image], restore: bool) -> Result<Vec<Slot>> {
    let mut slots = Vec::with_capacity(images.len());
    for image in images {
        let state = &image.state;
        if CheckedPath::capture(repo, &state.relative)? != *state {
            return Err(invalid("准备写入时文件或所在目录已变化"));
        }
        let mut slot = Slot {
            file: None,
            id: state.file_id,
        };
        if let Some(id) = slot.id {
            let mut file = open(
                &repo.root.join(&state.relative),
                false,
                image.index.executable,
            )?;
            if FileIdentity::opened_file(&file)? != id {
                return Err(invalid("实际打开的文件与预览身份不一致"));
            }
            verify(
                &mut file,
                desired(image, !restore).ok_or_else(|| invalid("原路径已被其他文件占用"))?,
            )?;
            slot.file = Some(file);
        }
        slots.push(slot);
    }
    Ok(slots)
}

fn desired(image: &Image, restore: bool) -> Option<&[u8]> {
    if restore {
        image.before.as_deref()
    } else {
        Some(&image.after)
    }
}

fn verify(file: &mut File, expected: &[u8]) -> Result<()> {
    if file.metadata()?.len() != expected.len() as u64 {
        return Err(invalid("文件长度与预览不一致"));
    }
    file.rewind()?;
    let mut buf = [0u8; 32 * 1024];
    for chunk in expected.chunks(buf.len()) {
        file.read_exact(&mut buf[..chunk.len()])?;
        if chunk != &buf[..chunk.len()] {
            return Err(invalid("实际文件内容与预览不一致"));
        }
    }
    Ok(())
}

fn overwrite(file: &mut File, bytes: &[u8]) -> Result<()> {
    file.rewind()?;
    file.write_all(bytes)?;
    file.set_len(bytes.len() as u64)?;
    file.sync_all()?;
    verify(file, bytes)
}

impl Slot {
    fn update(&mut self, repo: &Repository, image: &Image, restore: bool) -> Result<()> {
        let state = CheckedPath::capture(repo, &image.state.relative)?;
        if state.parent_id != image.state.parent_id || state.file_id != self.id || state.readonly {
            return Err(invalid("目标路径或文件身份已变化"));
        }
        let path = repo.root.join(&state.relative);
        let source = desired(image, !restore);
        let target = desired(image, restore);
        if let Some(file) = &mut self.file {
            if Some(FileIdentity::opened_file(file)?) != self.id {
                return Err(invalid("文件出现新的硬链接或身份变化"));
            }
            verify(
                file,
                source.ok_or_else(|| invalid("原本删除的文件已重新出现"))?,
            )?;
        } else if source.is_some() {
            return Err(invalid("文件已不在原路径"));
        }

        if let Some(bytes) = target {
            if self.file.is_none() {
                let file = open(&path, true, image.index.executable)?;
                self.id = Some(FileIdentity::opened_file(&file)?);
                self.file = Some(file);
            }
            let file = self
                .file
                .as_mut()
                .ok_or_else(|| invalid("无法取得文件句柄"))?;
            if let Err(error) = overwrite(file, bytes) {
                if let Some(original) = source {
                    let _ = overwrite(file, original);
                }
                return Err(error);
            }
        } else {
            // Only undo restoration of an already tracked deletion. Never
            // remove a directory, an untracked file, or an edited post-image.
            drop(self.file.take());
            if self.id != Some(FileIdentity::single_file(&path)?) {
                return Err(invalid("待恢复删除状态的文件已变化"));
            }
            fs::remove_file(path)?;
            self.id = None;
        }
        Ok(())
    }
}

pub(super) fn apply(
    repo: &Repository,
    images: &[Image],
    mut slots: Vec<Slot>,
    restore: bool,
    finish: impl FnOnce(&[FileIdentity]) -> Result<()>,
) -> Result<()> {
    let mut created = Vec::new();
    for i in 0..images.len() {
        if let Err(error) = slots[i].update(repo, &images[i], restore) {
            // Best-effort rollback only through the original handles and
            // only while the already-written bytes still match our result.
            for j in (0..i).rev() {
                let _ = slots[j].update(repo, &images[j], !restore);
            }
            return Err(invalid(format!(
                "未能完成写入，请核对文件 {} 与恢复点。{error}",
                images[i].state.relative.display()
            )));
        }
        if images[i].before.is_none()
            && let Some(id) = slots[i].id
        {
            created.push(id);
        }
    }
    if let Err(error) = finish(&created) {
        for i in (0..images.len()).rev() {
            let _ = slots[i].update(repo, &images[i], !restore);
        }
        return Err(invalid(format!(
            "无法完成恢复点记录，已尝试回退写入。{error}"
        )));
    }
    Ok(())
}
