//! Streaming Windows CNG verification. A copy and its integrity check always
//! read the same open handle. A filename is never used as proof of content.
use super::{CancelToken, Result, invalid};
use std::{
    ffi::c_void,
    fs::File,
    io::{Read, Write},
    ptr::null_mut,
};

#[link(name = "bcrypt")]
unsafe extern "system" {
    fn BCryptCreateHash(
        algorithm: *mut c_void,
        handle: *mut *mut c_void,
        memory: *mut u8,
        length: u32,
        secret: *mut u8,
        secret_length: u32,
        flags: u32,
    ) -> i32;
    fn BCryptHashData(handle: *mut c_void, data: *const u8, length: u32, flags: u32) -> i32;
    fn BCryptFinishHash(handle: *mut c_void, output: *mut u8, length: u32, flags: u32) -> i32;
    fn BCryptDestroyHash(handle: *mut c_void) -> i32;
}
struct Sha256(*mut c_void);
impl Sha256 {
    fn new() -> Result<Self> {
        let mut handle = null_mut();
        // SAFETY: BCRYPT_SHA256_ALG_HANDLE is the documented Windows 10+
        // pseudo-handle. CNG allocates the state and writes one owned handle.
        let status = unsafe {
            BCryptCreateHash(
                0x41usize as *mut c_void,
                &mut handle,
                null_mut(),
                0,
                null_mut(),
                0,
                0,
            )
        };
        if status < 0 || handle.is_null() {
            return Err(invalid("系统 SHA-256 校验不可用"));
        }
        Ok(Self(handle))
    }
    fn update(&mut self, data: &[u8]) -> Result<()> {
        // SAFETY: data is bounded by the 256 KiB read buffer and lives until
        // this synchronous call returns. The hash handle is owned by self.
        if unsafe { BCryptHashData(self.0, data.as_ptr(), data.len() as u32, 0) } < 0 {
            return Err(invalid("系统 SHA-256 读取失败"));
        }
        Ok(())
    }
    fn matches(self, oid: &str) -> Result<bool> {
        let mut bytes = [0u8; 32];
        // SAFETY: the SHA-256 output buffer has exactly 32 writable bytes.
        if unsafe { BCryptFinishHash(self.0, bytes.as_mut_ptr(), 32, 0) } < 0 {
            return Err(invalid("系统 SHA-256 校验失败"));
        }
        Ok(oid.len() == 64
            && bytes
                .iter()
                .zip(oid.as_bytes().as_chunks::<2>().0)
                .all(|(byte, pair)| {
                    let digit = |n: u8| (n as char).to_digit(16);
                    digit(pair[0]) == Some(u32::from(byte >> 4))
                        && digit(pair[1]) == Some(u32::from(byte & 15))
                }))
    }
}
impl Drop for Sha256 {
    fn drop(&mut self) {
        // SAFETY: this handle is destroyed exactly once, including on cancel.
        unsafe {
            BCryptDestroyHash(self.0);
        }
    }
}

pub(super) fn verified(
    source: &mut File,
    mut output: Option<&mut File>,
    oid: &str,
    size: u64,
    cancel: &CancelToken,
    mut progress: impl FnMut(u8),
) -> Result<bool> {
    let mut sha = Sha256::new()?;
    let mut buffer = vec![0; 256 * 1024];
    let mut done = 0u64;
    let mut last = 0u8;
    while done < size {
        cancel.check()?;
        let n = (size - done).min(buffer.len() as u64) as usize;
        source.read_exact(&mut buffer[..n])?;
        sha.update(&buffer[..n])?;
        if let Some(file) = output.as_mut() {
            file.write_all(&buffer[..n])?;
        }
        done += n as u64;
        let percent = ((u128::from(done) * 100) / u128::from(size)) as u8;
        if percent != last {
            progress(percent);
            last = percent;
        }
    }
    cancel.check()?;
    if source.read(&mut [0])? != 0 {
        return Ok(false);
    }
    sha.matches(oid)
}
