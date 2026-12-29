//! Only ordinary absolute filesystem names enter the Shell namespace.
//! Keep the native UTF-16 spelling (including non-Unicode NTFS names).
use super::{CheckoutGuard, Failure, Kind};
use ::windows::Win32::UI::Shell::{SHGetNameFromIDList, SIGDN_FILESYSPATH};
use revgrove_git::FileIdentity;
use std::{
    ffi::{OsStr, OsString},
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Storage::FileSystem::{GetDriveTypeW, GetLongPathNameW},
    System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree,
        CoUninitialize,
    },
    UI::Shell::{Common::ITEMIDLIST, SHParseDisplayName},
};

mod arke;
mod browser;
mod manager;

const SEP: u16 = b'\\' as u16;
const LIMIT: usize = 32768;
const BAD_NAME: &str = "路径无法无损转换为 Windows 目录或文件名";
const CHANGED: &str = "目标已变化或无法核对，请刷新后重试";

fn invalid_name() -> Failure {
    Failure::new("path", BAD_NAME)
}

fn ascii_prefix(wide: &[u16], prefix: &[u8]) -> bool {
    wide.len() >= prefix.len()
        && wide
            .iter()
            .zip(prefix)
            .all(|(&w, c)| u8::try_from(w).is_ok_and(|b| b.eq_ignore_ascii_case(c)))
}

fn ordinary(part: &[u16]) -> bool {
    if part.is_empty()
        || matches!(part.last(), Some(32 | 46))
        || part
            .iter()
            .any(|c| matches!(*c, 0..=31 | 34 | 42 | 58 | 60 | 62 | 63 | 124))
    {
        return false;
    }
    // A device name can redirect an existing extended path under ordinary
    // Win32 parsing. Spaces before the extension don't disarm a device.
    let mut stem = part.split(|&v| v == 46).next().unwrap_or_default();
    while stem.last() == Some(&32) {
        stem = &stem[..stem.len() - 1];
    }
    !([
        b"CON".as_slice(),
        b"PRN",
        b"NUL",
        b"AUX",
        b"CONIN$",
        b"CONOUT$",
    ]
    .iter()
    .any(|s| s.len() == stem.len() && ascii_prefix(stem, s))
        || (stem.len() == 4
            && (ascii_prefix(stem, b"COM") || ascii_prefix(stem, b"LPT"))
            && matches!(stem[3], 49..=57 | 0xb9 | 0xb2 | 0xb3)))
}

fn shell_path(path: &Path) -> Result<PathBuf, Failure> {
    let mut v: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .map(|c| if c == 47 { SEP } else { c })
        .collect();
    if v.len() >= LIMIT || ascii_prefix(&v, br"\\.\") {
        return Err(invalid_name());
    }
    if ascii_prefix(&v, br"\\?\UNC\") {
        v.drain(2..8);
    } else if ascii_prefix(&v, br"\\?\") {
        // Extended volume GUIDs and device namespaces are not DOS drives.
        if v.get(5) != Some(&58) {
            return Err(invalid_name());
        }
        v.drain(..4);
    }
    let unc = v.starts_with(&[SEP, SEP]);
    let start = if unc {
        2
    } else if v.get(1..3) == Some(&[58, SEP])
        && u8::try_from(v[0]).is_ok_and(|c| c.is_ascii_alphabetic())
    {
        3
    } else {
        return Err(invalid_name());
    };
    if v.len() > start && v.last() == Some(&SEP) {
        v.pop();
    }
    let mut count = 0;
    if v.len() > start {
        for part in v[start..].split(|&c| c == SEP) {
            if !ordinary(part) {
                return Err(invalid_name());
            }
            count += 1;
        }
    }
    if unc && count < 2 {
        return Err(invalid_name());
    }
    Ok(PathBuf::from(OsString::from_wide(&v)))
}

// Long Shell paths can be returned as 8.3 aliases. Expand only existing
// names supplied by the filesystem. Never compare by file ID alone, because
// a different hard link has the same ID and is not the requested selection.
fn full_name(path: PathBuf) -> Result<PathBuf, Failure> {
    if !path.as_os_str().encode_wide().any(|c| c == b'~' as u16) {
        return Ok(path);
    }
    let name = wide(path.as_os_str());
    let mut out = vec![0u16; LIMIT];
    // SAFETY: nul-terminated input, capacity in UTF-16 code units.
    let len = unsafe { GetLongPathNameW(name.as_ptr(), out.as_mut_ptr(), LIMIT as u32) } as usize;
    if len == 0 || len >= out.len() {
        // A literal tilde is valid. A failed expansion never authorizes
        // a mismatch: the caller still requires matching names and IDs.
        return Ok(path);
    }
    shell_path(Path::new(&OsString::from_wide(&out[..len])))
}

struct Apartment;

impl Apartment {
    fn init() -> Result<Self, Failure> {
        // SAFETY: a dedicated thread with no previous COM initialization.
        let hr = unsafe {
            CoInitializeEx(
                null(),
                (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
            )
        };
        check(hr, "com", "无法初始化 Windows Shell")?;
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: exactly one matching successful CoInitializeEx, including S_FALSE.
        unsafe { CoUninitialize() }
    }
}

fn check(hr: i32, stage: &'static str, message: &'static str) -> Result<(), Failure> {
    if hr < 0 {
        return Err(Failure {
            stage,
            message,
            code: Some(hr as u32),
        });
    }
    Ok(())
}

struct Item(*mut ITEMIDLIST);

impl Drop for Item {
    fn drop(&mut self) {
        // SAFETY: SHParseDisplayName returns a caller-owned task-allocated PIDL.
        unsafe { CoTaskMemFree(self.0.cast()) }
    }
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

impl Item {
    fn parse(path: &Path) -> Result<Self, Failure> {
        let name = wide(path.as_os_str());
        let mut item = Self(null_mut());
        // SAFETY: null-terminated path and valid output, COM active on this thread.
        let hr =
            unsafe { SHParseDisplayName(name.as_ptr(), null_mut(), &mut item.0, 0, null_mut()) };
        check(hr, "parse", "Windows 无法识别此路径，请检查目录和路径长度")?;
        if item.0.is_null() {
            return Err(Failure::new("pidl", "Windows 没有返回目标位置"));
        }
        Ok(item)
    }

    fn path(&self) -> Result<PathBuf, Failure> {
        // SAFETY: the PIDL is valid for this call. The returned task-allocated
        // nul-terminated name is copied before being released.
        let name = unsafe { SHGetNameFromIDList(self.0.cast(), SIGDN_FILESYSPATH) }
            .map_err(|e| browser::failure(e, "read-back", "无法核对资源管理器返回的位置"))?;
        if name.is_null() {
            return Err(invalid_name());
        }
        let os = OsString::from_wide(unsafe { name.as_wide() });
        unsafe { CoTaskMemFree(name.0.cast()) };
        full_name(shell_path(Path::new(&os))?)
    }
}

fn identity(path: &Path, kind: Kind) -> Result<FileIdentity, Failure> {
    let meta = path
        .symlink_metadata()
        .map_err(|e| Failure::io("metadata", "找不到目标或无权访问，请刷新后重试", e))?;
    if !match kind {
        Kind::Folder => meta.is_dir(),
        Kind::File => meta.is_file(),
    } {
        return Err(Failure::new("type", "目标类型已改变，请刷新后重试"));
    }
    FileIdentity::read(path).map_err(|e| Failure::io("identity", CHANGED, e))
}

fn remote(path: &Path) -> bool {
    let name = wide(path.as_os_str());
    if name.starts_with(&[SEP, SEP]) {
        return true;
    }
    let root = [name[0], 58, SEP, 0];
    // SAFETY: shell_path only accepts absolute drive and UNC paths.
    unsafe { GetDriveTypeW(root.as_ptr()) == 4 }
}

fn with_item<T>(
    path: &Path,
    kind: Kind,
    checkout: Option<&CheckoutGuard>,
    send: impl FnOnce(&Item, Kind) -> Result<T, Failure>,
) -> Result<T, Failure> {
    let native = shell_path(path)?;
    let original = identity(path, kind)?;
    let changed = || Failure::new("mismatch", CHANGED);
    if original != identity(&native, kind)? {
        return Err(changed());
    }
    let _com = Apartment::init()?;
    let item = Item::parse(&native)?;
    let resolved = item.path()?;
    // A matching ID alone cannot distinguish a hard-linked sibling.
    if !full_name(native.clone())?
        .as_os_str()
        .eq_ignore_ascii_case(resolved.as_os_str())
    {
        return Err(changed());
    }
    let hold = if let Some(guard) = checkout.filter(|_| !remote(&native)) {
        Some(guard.hold_for_registration().map_err(|_| changed())?)
    } else {
        None
    };
    if let Some(guard) = checkout {
        guard.check().map_err(|_| changed())?;
    }
    if let Some(h) = hold.as_ref() {
        h.recheck().map_err(|_| changed())?;
    }
    if original != identity(&resolved, kind)? || original != identity(path, kind)? {
        return Err(changed());
    }
    send(&item, kind)
}

pub(super) fn show(
    path: &Path,
    kind: Kind,
    checkout: Option<&CheckoutGuard>,
    windows_explorer: bool,
) -> Result<&'static str, Failure> {
    with_item(path, kind, checkout, |item, kind| {
        manager::dispatch(item, kind, windows_explorer)
    })
}

#[cfg(test)]
mod tests;
