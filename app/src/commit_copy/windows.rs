//! Only Windows owns the key. Each DPAPI call is non-interactive and uses
//! the current account. No application secret or machine-wide protection.
use super::{MAX_FILE, Result};
pub(super) use crate::windows_digest::{checkout_hash as name, sha256};
use revgrove_git::FileIdentity;
use std::{
    fs::{File, OpenOptions},
    io,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
    ptr,
};
use windows_sys::Win32::{
    Foundation::{GENERIC_READ, GENERIC_WRITE, LocalFree},
    Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    },
    Storage::FileSystem::{
        DELETE, FILE_DISPOSITION_INFO, FILE_FLAG_OPEN_NO_RECALL, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_READ, FileDispositionInfo, SetFileInformationByHandle,
    },
};

pub(super) fn protect(input: &[u8], binding: &[u8], encrypt: bool) -> Result<Vec<u8>> {
    let blob = |bytes: &[u8]| -> Result<CRYPT_INTEGER_BLOB> {
        Ok(CRYPT_INTEGER_BLOB {
            cbData: bytes.len().try_into().map_err(|_| "副本过大。")?,
            pbData: bytes.as_ptr().cast_mut(),
        })
    };
    let data = blob(input)?;
    let entropy = blob(binding)?;
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    // SAFETY: DPAPI borrows both inputs for the duration of the call. The
    // reserved, description and prompt parameters are all intentionally NULL.
    let ok = unsafe {
        if encrypt {
            CryptProtectData(
                &data,
                ptr::null(),
                &entropy,
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &data,
                ptr::null_mut(),
                &entropy,
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        }
    };
    if ok == 0 || out.pbData.is_null() {
        return Err(if encrypt {
            "Windows 无法保护本机副本，原副本未改变。"
        } else {
            "本机副本已损坏，或不属于当前 Windows 用户、目录和检出。"
        });
    }
    // SAFETY: a successful call returns a LocalAlloc buffer of cbData bytes.
    // Wipe the decrypted OS buffer before releasing that same allocation.
    unsafe {
        let source = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
        let result = if source.is_empty() || source.len() > MAX_FILE {
            Err("Windows 返回的副本长度无效。")
        } else {
            Ok(source.to_vec())
        };
        if !encrypt {
            for byte in source {
                ptr::write_volatile(byte, 0);
            }
        }
        LocalFree(out.pbData.cast());
        result
    }
}

/// A temporary file is created exclusively. The open handle denies other
/// writers and renames, and is used through publication or abandonment.
pub(super) fn create(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(GENERIC_READ | GENERIC_WRITE | DELETE)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL)
        .write(true)
        .create_new(true)
        .open(path)
}

pub(super) fn remove(file: &File, id: FileIdentity) -> io::Result<()> {
    if FileIdentity::opened_file(file)? != id {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: this exact regular file was opened with DELETE access. The
    // disposition is an immutable, correctly sized input to the system call.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            ptr::from_ref(&disposition).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
