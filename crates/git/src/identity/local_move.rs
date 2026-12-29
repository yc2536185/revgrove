//! Rename only the file identified by a live handle. The destination is
//! absolute, on the same local volume, and may never replace another file.

use super::{FileIdentity, local};
use std::{
    fs::{self, File, OpenOptions},
    io,
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, RawHandle},
    },
    path::Path,
};

#[repr(C)]
struct RenameInfo {
    flags: u32,
    root: RawHandle,
    length: u32,
    name: [u16; 1],
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetFileInformationByHandle(handle: RawHandle, class: i32, info: *mut u8, size: u32) -> i32;
}

impl FileIdentity {
    /// The caller holds all source directory handles. Request DELETE for
    /// renaming this exact file but do not share writes or other renames.
    pub fn lock_local_move(path: &Path) -> io::Result<(File, Self)> {
        const GENERIC_READ: u32 = 0x8000_0000;
        const DELETE: u32 = 0x0001_0000;
        if !local::local(path)
            || fs::symlink_metadata(path)?.file_attributes() & local::UNSAFE_ATTRIBUTES != 0
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let expected = Self::single_file(path)?;
        let file = OpenOptions::new()
            .access_mode(GENERIC_READ | DELETE)
            .share_mode(1)
            .custom_flags(local::CHECK_FLAGS)
            .open(path)?;
        if Self::opened_file(&file)? != expected
            || file.metadata()?.file_attributes() & local::UNSAFE_ATTRIBUTES != 0
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok((file, expected))
    }

    /// FileRenameInfo with ReplaceIfExists = FALSE has no copy/delete
    /// fallback. Retain the source handle for any subsequent rollback.
    pub fn rename_local_new(&self, file: &File, to: &Path, parent_id: Self) -> io::Result<()> {
        const FILE_RENAME_INFO: i32 = 3;
        let parent = to.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let _held = local::pin(parent)?;
        if Self::read(parent)? != parent_id
            || !self.same_volume(&parent_id)
            || Self::opened_file(file)? != *self
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let leaf = to
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.contains(':') && !n.ends_with(['.', ' ']))
            .ok_or(io::ErrorKind::InvalidInput)?;
        let path = parent.canonicalize()?.join(leaf);
        let name: Vec<u16> = path.as_os_str().encode_wide().collect();
        if name.len() >= 32767 || name.contains(&0) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let offset = std::mem::offset_of!(RenameInfo, name);
        let bytes = name.len() * size_of::<u16>();
        let size = offset + bytes + size_of::<u16>();
        let mut words = vec![0usize; size.div_ceil(size_of::<usize>())];
        let data = words.as_mut_ptr().cast::<RenameInfo>();
        // SAFETY: zeroed, pointer-aligned storage spans the complete header
        // and the UTF-16 name plus its trailing NUL. Flags and root remain
        // zero. Both the handle and buffer outlive this synchronous call.
        let ok = unsafe {
            (*data).length = bytes as u32;
            std::ptr::copy_nonoverlapping(
                name.as_ptr(),
                words.as_mut_ptr().cast::<u8>().add(offset).cast::<u16>(),
                name.len(),
            );
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FILE_RENAME_INFO,
                data.cast(),
                size as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_original_handle_can_undo_a_move_but_cannot_replace_a_late_file() {
        let root = std::env::temp_dir().join(format!(
            "sg-rename-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let dir = root.join("私有 恢复");
        fs::create_dir(&dir).unwrap();
        let original = root.join("原始内容.txt");
        let saved = dir.join("0.payload");
        fs::write(&original, b"original").unwrap();
        let (file, id) = FileIdentity::lock_local_move(&original).unwrap();
        let folder = FileIdentity::read(&root).unwrap();
        let storage = FileIdentity::read(&dir).unwrap();
        assert!(fs::write(&original, b"would replace").is_err());
        id.rename_local_new(&file, &saved, storage).unwrap();
        assert!(!original.exists());
        assert_eq!(FileIdentity::read(&saved).unwrap(), id);
        fs::write(&original, b"late user file").unwrap();
        assert!(id.rename_local_new(&file, &original, folder).is_err());
        assert_eq!(fs::read(&original).unwrap(), b"late user file");
        let alternate = root.join("returned");
        id.rename_local_new(&file, &alternate, folder).unwrap();
        drop(file);
        assert_eq!(fs::read(&alternate).unwrap(), b"original");
        assert_eq!(FileIdentity::read(&alternate).unwrap(), id);
        fs::remove_file(original).unwrap();
        fs::remove_file(alternate).unwrap();
        fs::remove_dir(dir).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
