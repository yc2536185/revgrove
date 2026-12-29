//! Bounded reads of locally present, independently verified LFS bytes.
//! No git-lfs, smudge, alternate object directory or external downloader.

use super::{CancelToken, Repository, Result};

pub enum LfsPreview {
    Verified(Vec<u8>),
    Missing,
    Mismatch,
    TooLarge,
    CustomStorage,
    Unavailable,
}

impl Repository {
    /// Use the shared administrative directory even for linked worktrees.
    /// Paths from a pointer or from lfs.storage are never followed.
    pub fn local_lfs_preview(
        &self,
        oid: &str,
        size: u64,
        cancel: &CancelToken,
    ) -> Result<LfsPreview> {
        cancel.check()?;
        if oid.len() != 64 || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(super::invalid("LFS 指针的对象 ID 无效"));
        }
        if size > crate::PREVIEW_LIMIT {
            return Ok(LfsPreview::TooLarge);
        }
        #[cfg(windows)]
        {
            let output = windows::read(self, &oid.to_ascii_lowercase(), size, cancel);
            cancel.check()?;
            Ok(output.unwrap_or(LfsPreview::Unavailable))
        }
        #[cfg(not(windows))]
        Ok(LfsPreview::Unavailable)
    }
}

#[cfg(windows)]
pub(super) mod windows {
    use super::{CancelToken, LfsPreview, Repository, Result};
    use crate::{FileIdentity, connect::invalid, process};
    use std::{
        ffi::c_void,
        fs::{File, OpenOptions},
        io::{self, Read},
        os::windows::fs::{MetadataExt, OpenOptionsExt},
    };

    pub(in crate::lfs) use crate::identity::local::{CHECK_FLAGS, UNSAFE_ATTRIBUTES, local, pin};

    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptHash(
            algorithm: *mut c_void,
            secret: *const u8,
            secret_size: u32,
            bytes: *const u8,
            size: u32,
            digest: *mut u8,
            digest_len: u32,
        ) -> i32;
    }

    fn verify(data: &[u8], oid: &str) -> bool {
        let Ok(size) = u32::try_from(data.len()) else {
            return false;
        };
        let mut digest = [0u8; 32];
        // BCRYPT_SHA256_ALG_HANDLE, the Windows 10+ built-in CNG provider.
        let algorithm = 65usize as *mut c_void;
        // SAFETY: the algorithm is a predefined pseudo-handle, no secret is
        // supplied, and all input and output spans outlive the synchronous call.
        let status = unsafe {
            BCryptHash(
                algorithm,
                std::ptr::null(),
                0,
                data.as_ptr(),
                size,
                digest.as_mut_ptr(),
                digest.len() as u32,
            )
        };
        if status < 0 || oid.len() != 64 {
            return false;
        }
        digest
            .iter()
            .zip(oid.as_bytes().as_chunks::<2>().0)
            .all(|(byte, hex)| {
                let d = |n: u8| (n as char).to_digit(16);
                d(hex[0]) == Some(u32::from(byte >> 4)) && d(hex[1]) == Some(u32::from(byte & 15))
            })
    }

    fn uses_custom_storage(repo: &Repository, cancel: &CancelToken) -> Result<bool> {
        // Never expand include paths in this check. An unresolved include
        // could define custom storage, so leave a pointer visible instead.
        let mut cmd = super::super::query(repo, "config");
        cmd.args([
            "--no-includes",
            "--name-only",
            "--get-regexp",
            r"^(lfs\.storage|include\.path|includeif\..*\.path)$",
        ]);
        process::run(&mut cmd, cancel, &[0, 1], false, |stdout, _| {
            Ok(io::copy(stdout, &mut io::sink())? > 0)
        })
    }

    pub(in crate::lfs) fn storage(
        repo: &Repository,
        cancel: &CancelToken,
    ) -> Result<Option<Vec<File>>> {
        if ![&repo.common_dir, &repo.git_dir, &repo.root]
            .into_iter()
            .all(|p| local(p))
        {
            return Err(invalid("LFS 校验只支持明确的本机仓库路径"));
        }
        let mut guards = pin(&repo.root)?;
        guards.extend(pin(&repo.common_dir)?);
        guards.extend(pin(&repo.git_dir)?);
        if !repo.bare {
            match std::fs::symlink_metadata(repo.root.join(".lfsconfig")) {
                Ok(_) => return Ok(None),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        for path in [
            repo.common_dir.join("config"),
            repo.git_dir.join("config.worktree"),
        ] {
            match std::fs::symlink_metadata(&path) {
                Ok(meta) if !meta.is_file() || meta.file_attributes() & UNSAFE_ATTRIBUTES != 0 => {
                    return Err(invalid("无法安全检查 LFS 配置文件"));
                }
                Ok(_) => {
                    FileIdentity::single_file(&path)?;
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        if uses_custom_storage(repo, cancel)? {
            return Ok(None);
        }
        Ok(Some(guards))
    }

    pub(super) fn read(
        repo: &Repository,
        oid: &str,
        size: u64,
        cancel: &CancelToken,
    ) -> Result<LfsPreview> {
        let Some(_guards) = storage(repo, cancel)? else {
            return Ok(LfsPreview::CustomStorage);
        };
        let folder = repo
            .common_dir
            .join("lfs/objects")
            .join(&oid[0..2])
            .join(&oid[2..4]);
        let _pins = match pin(&folder) {
            Ok(dirs) => dirs,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(LfsPreview::Missing),
            Err(e) => return Err(e.into()),
        };
        let path = folder.join(oid);
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(LfsPreview::Missing),
            Err(e) => return Err(e.into()),
        };
        if !meta.is_file() || meta.file_attributes() & UNSAFE_ATTRIBUTES != 0 {
            return Ok(LfsPreview::Unavailable);
        }
        if meta.len() != size {
            return Ok(LfsPreview::Mismatch);
        }
        let id = FileIdentity::single_file(&path)?;
        let mut file = OpenOptions::new()
            .read(true)
            .share_mode(1)
            .custom_flags(CHECK_FLAGS)
            .open(&path)?;
        if FileIdentity::opened_file(&file)? != id || file.metadata()?.len() != size {
            return Err(invalid("本地 LFS 对象已改变"));
        }
        let mut bytes = vec![0; size as usize];
        for chunk in bytes.chunks_mut(64 * 1024) {
            cancel.check()?;
            file.read_exact(chunk)?;
        }
        cancel.check()?;
        if file.read(&mut [0])? != 0 || !verify(&bytes, oid) {
            return Ok(LfsPreview::Mismatch);
        }
        Ok(LfsPreview::Verified(bytes))
    }

    #[test]
    fn rejects_unc_and_drive_relative_names_before_opening_anything() {
        for path in [
            r"\\host\share\cache",
            r"\\?\UNC\host\share",
            r"\\.\PIPE\arbitrary",
            r"C:cache",
            r"..\cache",
        ] {
            assert!(!local(std::path::Path::new(path)));
        }
    }
}
