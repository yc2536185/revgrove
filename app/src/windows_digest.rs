//! Shared Windows SHA-256 for checkout identity and local commit copies.
use std::{fmt::Write as _, ptr};
use windows_sys::Win32::Security::Cryptography::{BCRYPT_SHA256_ALGORITHM, CryptHashCertificate2};

pub(crate) fn sha256(data: &[u8]) -> Result<[u8; 32], &'static str> {
    let mut hash = [0u8; 32];
    let mut len = hash.len() as u32;
    let size = data.len().try_into().map_err(|_| "校验数据过长。")?;
    // SAFETY: the algorithm identifier is a static wide string, the buffers
    // remain live and the lengths describe the actual slices.
    let ok = unsafe {
        CryptHashCertificate2(
            BCRYPT_SHA256_ALGORITHM,
            0,
            ptr::null(),
            data.as_ptr(),
            size,
            hash.as_mut_ptr(),
            &mut len,
        )
    };
    if ok == 0 || len as usize != hash.len() {
        return Err("Windows 无法计算校验值。");
    }
    Ok(hash)
}

pub(crate) fn checkout_hash(stamp: &str) -> Result<String, &'static str> {
    let hash = sha256(stamp.as_bytes())?;
    let mut s = String::with_capacity(64);
    for byte in hash {
        write!(&mut s, "{byte:02x}").unwrap();
    }
    Ok(s)
}
