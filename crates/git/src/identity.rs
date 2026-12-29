//! Stable filesystem identity for destructive-operation previews. A canonical
//! pathname alone cannot detect a directory replaced by a same-named copy.

use std::{fs, io, path::Path};

#[cfg(windows)]
mod local_move;

#[cfg(not(windows))]
impl FileIdentity {
    pub fn lock_local_move(_: &Path) -> io::Result<(fs::File, Self)> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn rename_local_new(&self, _: &fs::File, _: &Path, _: Self) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileIdentity {
    volume: u64,
    id: [u8; 16],
}

impl crate::Repository {
    /// Snapshot captured by Git::open, in root, private and common directory
    /// order. Callers must compare against fresh reads to detect replacements.
    pub fn checkout_identities(&self) -> Option<[FileIdentity; 3]> {
        self.folders.as_deref().copied()
    }

    /// Compare the checkout opened by two processes without serializing a
    /// Repository or its Git executable. This is an identity hint, not a
    /// secret or an authorization token. The receiver still opens the root
    /// and resolves every commit locally.
    pub fn checkout_stamp(&self) -> Option<String> {
        use std::fmt::Write;
        let mut stamp = String::with_capacity(145);
        stamp.push(if self.bare { '1' } else { '0' });
        for folder in self.folders.as_deref()? {
            write!(
                &mut stamp,
                "{:016x}{:032x}",
                folder.volume,
                u128::from_le_bytes(folder.id)
            )
            .unwrap();
        }
        Some(stamp)
    }
}

impl FileIdentity {
    pub fn same_volume(&self, other: &Self) -> bool {
        self.volume == other.volume
    }
    /// Reject non-local paths and directory links. Keep the handles alive for
    /// the complete operation to prevent replacement on Windows.
    pub fn pin_local_directories(path: &Path) -> io::Result<Vec<fs::File>> {
        #[cfg(windows)]
        {
            local::pin(path)
        }
        #[cfg(not(windows))]
        {
            if !path.is_absolute() {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            path.ancestors()
                .map(|dir| {
                    if !fs::symlink_metadata(dir)?.is_dir() {
                        return Err(io::ErrorKind::InvalidInput.into());
                    }
                    fs::File::open(dir)
                })
                .collect()
        }
    }

    /// Open a single local regular file under an already pinned directory.
    /// The Windows handle denies writes and renames until it is dropped.
    pub fn lock_local_file(path: &Path) -> io::Result<(fs::File, Self)> {
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
            if !local::local(path)
                || fs::symlink_metadata(path)?.file_attributes() & local::UNSAFE_ATTRIBUTES != 0
            {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            options.share_mode(1).custom_flags(local::CHECK_FLAGS);
        }
        let expected = Self::single_file(path)?;
        let file = options.open(path)?;
        if Self::opened_file(&file)? != expected {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok((file, expected))
    }

    /// Open the final path component itself. Never follow a link in its place.
    /// A volume that cannot supply stable IDs fails closed.
    pub fn read(path: &Path) -> io::Result<Self> {
        let meta = fs::symlink_metadata(path)?;
        if meta.is_symlink() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "Symbolic link"));
        }
        read_platform(path, &meta, false)
    }

    /// Only a missing first lookup means an absent parent. If the entry
    /// disappears while opening its identity handle, fail this observation.
    pub fn directory_if_present(path: &Path) -> io::Result<Option<Self>> {
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        if !meta.is_dir() || meta.is_symlink() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        #[cfg(windows)]
        {
            let file = open_identity(path)?;
            let opened = file.metadata()?;
            if !opened.is_dir() {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            inspect_info(&file, &opened, false).map(Some)
        }
        #[cfg(not(windows))]
        read_platform(path, &meta, false).map(Some)
    }

    /// A file selected for replacement must not be a directory, symbolic
    /// link, reparse point or a hard link with another name.
    pub fn single_file(path: &Path) -> io::Result<Self> {
        let meta = fs::symlink_metadata(path)?;
        if !meta.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Not a regular file",
            ));
        }
        read_platform(path, &meta, true)
    }

    /// The checkout inspector needs both attributes and an identity for
    /// every affected file. On Windows obtain them from the same no-follow
    /// handle instead of querying the path twice before opening it.
    pub fn single_file_info(path: &Path) -> io::Result<(Self, fs::Metadata)> {
        #[cfg(windows)]
        let file = open_identity(path)?;
        #[cfg(windows)]
        let meta = file.metadata()?;
        #[cfg(not(windows))]
        let meta = fs::symlink_metadata(path)?;
        if !meta.is_file() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        #[cfg(windows)]
        let id = inspect_info(&file, &meta, true)?;
        #[cfg(not(windows))]
        let id = read_platform(path, &meta, true)?;
        Ok((id, meta))
    }

    /// Compare the actual open handle before writing through it. Looking up
    /// the path a second time is not sufficient to identify that handle.
    pub fn opened_file(file: &fs::File) -> io::Result<Self> {
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Not a regular file",
            ));
        }
        #[cfg(windows)]
        {
            inspect_info(file, &metadata, true)
        }
        #[cfg(not(windows))]
        {
            read_platform(Path::new(""), &metadata, true)
        }
    }

    /// Stable binary representation for comparing recovery manifests.
    pub fn to_bytes(self) -> [u8; 24] {
        let mut bytes = [0; 24];
        bytes[..8].copy_from_slice(&self.volume.to_le_bytes());
        bytes[8..].copy_from_slice(&self.id);
        bytes
    }
}

#[cfg(unix)]
fn read_platform(_: &Path, meta: &fs::Metadata, single: bool) -> io::Result<FileIdentity> {
    use std::os::unix::fs::MetadataExt;
    if single && meta.nlink() != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Hard-linked file",
        ));
    }
    Ok(FileIdentity {
        volume: meta.dev(),
        id: u128::from(meta.ino()).to_le_bytes(),
    })
}

#[cfg(windows)]
fn read_platform(path: &Path, _: &fs::Metadata, single: bool) -> io::Result<FileIdentity> {
    inspect_handle(&open_identity(path)?, single)
}

#[cfg(windows)]
fn open_identity(path: &Path) -> io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

#[cfg(windows)]
fn inspect_handle(handle: &fs::File, single: bool) -> io::Result<FileIdentity> {
    inspect_info(handle, &handle.metadata()?, single)
}

#[cfg(windows)]
fn inspect_info(
    handle: &fs::File,
    metadata: &fs::Metadata,
    single: bool,
) -> io::Result<FileIdentity> {
    use std::ffi::c_void;
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::io::{AsRawHandle, RawHandle};

    // Win32 FILE_ID_INFO. Stable Rust does not expose MetadataExt::file_index.
    #[repr(C)]
    #[derive(Default)]
    struct FileIdInfo {
        volume: u64,
        id: [u8; 16],
    }

    #[repr(C)]
    #[derive(Default)]
    struct FileStandardInfo {
        allocation_size: i64,
        end_of_file: i64,
        links: u32,
        delete_pending: u8,
        directory: u8,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandleEx(
            file: RawHandle,
            class: i32,
            info: *mut c_void,
            size: u32,
        ) -> i32;
    }

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    const FILE_ID_INFO_CLASS: i32 = 18;
    const FILE_STANDARD_INFO_CLASS: i32 = 1;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Reparse point"));
    }
    if single {
        let mut standard = FileStandardInfo::default();
        // SAFETY: FILE_STANDARD_INFO is written into an aligned, sized,
        // exclusive output buffer. The same handle is used for identity.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                handle.as_raw_handle(),
                FILE_STANDARD_INFO_CLASS,
                std::ptr::from_mut(&mut standard).cast(),
                size_of::<FileStandardInfo>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        if standard.links != 1 || standard.directory != 0 || standard.delete_pending != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Not a single regular file",
            ));
        }
    }
    let mut info = FileIdInfo::default();
    // SAFETY: the handle remains open, and the output pointer and byte count
    // describe a writable FILE_ID_INFO for this synchronous call.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle.as_raw_handle(),
            FILE_ID_INFO_CLASS,
            std::ptr::from_mut(&mut info).cast(),
            size_of::<FileIdInfo>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.id == [0; 16] {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Missing file ID",
        ));
    }
    Ok(FileIdentity {
        volume: info.volume,
        id: info.id,
    })
}

#[cfg(not(any(unix, windows)))]
fn read_platform(_: &Path, _: &fs::Metadata, _: bool) -> io::Result<FileIdentity> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "No file identity support",
    ))
}

#[cfg(windows)]
pub(crate) mod local {
    use std::os::windows::ffi::OsStrExt;
    use std::{
        fs::{File, OpenOptions},
        io,
        os::windows::fs::{MetadataExt, OpenOptionsExt},
        path::{Component, Path, PathBuf, Prefix},
    };
    const FILE_TRAVERSE: u32 = 0x20;
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const FILE_FLAG_OPEN_NO_RECALL: u32 = 0x0010_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    pub(crate) const CHECK_FLAGS: u32 = FILE_FLAG_OPEN_NO_RECALL | FILE_FLAG_OPEN_REPARSE_POINT;
    // Reparse points, offline files and cloud-provider recall attributes.
    pub(crate) const UNSAFE_ATTRIBUTES: u32 = 0x400 | 0x1000 | 0x0004_0000 | 0x0040_0000;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDriveTypeW(root: *const u16) -> u32;
        fn MoveFileW(from: *const u16, to: *const u16) -> i32;
    }

    /// Both paths belong to the same pinned directory. MoveFileW fails if the
    /// destination exists. Never let a late cache object or editor save be lost.
    pub(crate) fn move_new(from: &Path, to: &Path) -> io::Result<()> {
        let parent = from.parent().ok_or(io::ErrorKind::InvalidInput)?;
        if to.parent() != Some(parent) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let parent = parent.canonicalize()?;
        let wide = |p: &Path| -> io::Result<Vec<u16>> {
            let path = parent.join(p.file_name().ok_or(io::ErrorKind::InvalidInput)?);
            let mut value = path.as_os_str().encode_wide().collect::<Vec<_>>();
            if value.contains(&0) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            value.push(0);
            Ok(value)
        };
        let from = wide(from)?;
        let to = wide(to)?;
        // SAFETY: both zero-terminated UTF-16 strings remain alive through the
        // call. The API has no overwrite flag and both names are siblings.
        if unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(crate) fn local(path: &Path) -> bool {
        let Some(Component::Prefix(prefix)) = path.components().next() else {
            return false;
        };
        let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
            return false;
        };
        if !path.is_absolute()
            || !letter.is_ascii_alphabetic()
            || path
                .components()
                .any(|p| matches!(p, Component::ParentDir | Component::CurDir))
        {
            return false;
        }
        let root = [letter as u16, b':' as u16, b'\\' as u16, 0];
        // SAFETY: the drive root is a live, zero-terminated UTF-16 array.
        matches!(unsafe { GetDriveTypeW(root.as_ptr()) }, 2 | 3 | 6)
    }

    /// Pin every directory without FILE_SHARE_DELETE while opening its
    /// child. Reject links, mount points, remote drives and offline recall.
    pub(crate) fn pin(path: &Path) -> io::Result<Vec<File>> {
        if !local(path) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut held = Vec::new();
        let mut prefix = PathBuf::new();
        for part in path.components() {
            prefix.push(part.as_os_str());
            if !matches!(part, Component::Normal(_)) {
                continue;
            }
            let file = OpenOptions::new()
                // An attributes-only handle does not participate in normal
                // share checks. Request directory traversal so omitting
                // FILE_SHARE_DELETE also protects an otherwise empty leaf.
                .access_mode(FILE_TRAVERSE | FILE_READ_ATTRIBUTES)
                .share_mode(3)
                .custom_flags(CHECK_FLAGS | FILE_FLAG_BACKUP_SEMANTICS)
                .open(&prefix)?;
            let meta = file.metadata()?;
            if !meta.is_dir() || meta.file_attributes() & UNSAFE_ATTRIBUTES != 0 {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            held.push(file);
        }
        Ok(held)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::{FileIdentity, fs};

    #[test]
    fn directory_and_open_handle_checks_detect_wrong_types_and_new_hard_links() {
        let base = std::env::temp_dir().join(format!("sg-checkout-meta-{}", std::process::id()));
        fs::create_dir(&base).unwrap();
        let file = base.join("file");
        let alias = base.join("alias");
        let first = FileIdentity::directory_if_present(&base).unwrap().unwrap();
        assert_eq!(first, FileIdentity::read(&base).unwrap());
        assert_eq!(FileIdentity::directory_if_present(&file).unwrap(), None);
        fs::write(&file, b"original").unwrap();
        assert!(FileIdentity::directory_if_present(&file).is_err());
        let opened = fs::File::open(&file).unwrap();
        assert_eq!(
            FileIdentity::opened_file(&opened).unwrap(),
            FileIdentity::single_file(&file).unwrap()
        );
        fs::hard_link(&file, &alias).unwrap();
        assert!(FileIdentity::opened_file(&opened).is_err());
        drop(opened);
        fs::remove_file(alias).unwrap();
        fs::remove_file(file).unwrap();
        fs::remove_dir(base).unwrap();
    }

    #[test]
    fn windows_pins_deny_renaming_the_leaf_until_the_final_handle_is_released() {
        let base = std::env::temp_dir().join(format!("sg-identity-pins-{}", std::process::id()));
        fs::create_dir(&base).unwrap();
        let dir = base.join("选中 目录");
        let moved = base.join("renamed");
        fs::create_dir(&dir).unwrap();
        let id = FileIdentity::read(&dir).unwrap();
        // No open file underneath the leaf can inadvertently protect it.
        let one = FileIdentity::pin_local_directories(&dir).unwrap();
        let two = FileIdentity::pin_local_directories(&dir.canonicalize().unwrap()).unwrap();
        for held in [one, two] {
            let error = fs::rename(&dir, &moved).unwrap_err();
            assert!(matches!(error.raw_os_error(), Some(5 | 32)), "{error}");
            assert_eq!(FileIdentity::read(&dir).unwrap(), id);
            assert!(!moved.exists());
            // Publishing an ordinary child must continue to work.
            fs::write(dir.join("stage"), b"one").unwrap();
            fs::rename(dir.join("stage"), dir.join("final")).unwrap();
            fs::remove_file(dir.join("final")).unwrap();
            drop(held);
        }
        fs::rename(&dir, &moved).unwrap();
        assert_eq!(FileIdentity::read(&moved).unwrap(), id);
        fs::remove_dir(moved).unwrap();
        fs::remove_dir(base).unwrap();
    }
}
