//! Default folder handlers are a Windows user preference. Resolve the effective
//! verb on every request; the installed handler may change while a tab is open.
use super::{
    CHANGED, Failure, Item, Kind, arke, browser, check, identity, remote, shell_path, wide,
};
use std::{
    ffi::{OsStr, OsString},
    fs::{File, OpenOptions},
    mem::size_of,
    os::windows::{ffi::OsStringExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Storage::FileSystem::{
        FILE_SHARE_READ, GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FIXEDFILEINFO,
        VerQueryValueW,
    },
    UI::{
        Shell::{
            ASSOCF_NOTRUNCATE, ASSOCSTR, ASSOCSTR_DELEGATEEXECUTE, ASSOCSTR_EXECUTABLE,
            AssocQueryStringW, SEE_MASK_FLAG_NO_UI, SEE_MASK_IDLIST, SEE_MASK_NOASYNC,
            SHELLEXECUTEINFOW, SHOpenFolderAndSelectItems, ShellExecuteExW,
        },
        WindowsAndMessaging::SW_SHOWNORMAL,
    },
};

// Arke's documented folder-open COM registration. This identifies the
// integration, not an installation path or an executable on PATH.
const ARKE: &str = "{8F3B6C21-4E7A-4D2B-9C5E-A1D04F7E3340}";

#[derive(Debug, PartialEq, Eq)]
enum Route {
    Windows,
    Associated,
    Arke(PathBuf),
}

struct Association {
    application: Option<PathBuf>,
    delegate: Option<OsString>,
}

fn query(class: &str, verb: Option<&str>, field: ASSOCSTR) -> Option<OsString> {
    let name = wide(OsStr::new(class));
    let extra = verb.map(|v| wide(OsStr::new(v)));
    let mut result = vec![0u16; super::LIMIT];
    let mut count = result.len() as u32;
    // SAFETY: the association and optional verb are terminated UTF-16.
    // The call writes at most count code units and includes the trailing NUL.
    let hr = unsafe {
        AssocQueryStringW(
            ASSOCF_NOTRUNCATE,
            field,
            name.as_ptr(),
            extra.as_ref().map_or(null(), |v| v.as_ptr()),
            result.as_mut_ptr(),
            &mut count,
        )
    };
    if hr != 0 || count < 2 || count as usize > result.len() {
        return None;
    }
    let raw = result.get(..count as usize)?.strip_suffix(&[0])?;
    (!raw.contains(&0)).then(|| OsString::from_wide(raw))
}

fn association(class: &str, verb: Option<&str>) -> Option<Association> {
    let application = query(class, verb, ASSOCSTR_EXECUTABLE).map(PathBuf::from);
    let delegate = query(class, verb, ASSOCSTR_DELEGATEEXECUTE);
    (application.is_some() || delegate.is_some()).then_some(Association {
        application,
        delegate,
    })
}

fn route(native: bool, lookup: impl Fn(&str, Option<&str>) -> Option<Association>) -> Route {
    if native {
        return Route::Windows;
    }
    // A more specific directory verb wins over Folder. A machine can have
    // no registered default verb yet have an explicit Folder\open delegate.
    let Some(handler) = ["Directory", "Folder"]
        .into_iter()
        .find_map(|name| lookup(name, None).or_else(|| lookup(name, Some("open"))))
    else {
        return Route::Windows;
    };
    let Some(exe) = handler.application else {
        return Route::Associated;
    };
    let Some(name) = exe.file_name() else {
        return Route::Associated;
    };
    if name.eq_ignore_ascii_case("explorer.exe") {
        return Route::Windows;
    }
    if name.eq_ignore_ascii_case("arke.exe")
        && handler
            .delegate
            .is_some_and(|value| value.eq_ignore_ascii_case(ARKE))
        && let Ok(local) = shell_path(&exe)
        && local.is_absolute()
        && !local.as_os_str().as_encoded_bytes().starts_with(br"\\")
    {
        return Route::Arke(local);
    }
    Route::Associated
}

fn has_json_api(path: &Path) -> bool {
    let path = wide(path.as_os_str());
    let mut block = null_mut();
    let mut len = 0;
    // SAFETY: the version resource is bounded. Query the root fixed block
    // only while its backing storage remains live. No DLL code is loaded.
    unsafe {
        let size = GetFileVersionInfoSizeW(path.as_ptr(), null_mut());
        if size == 0 || size > 4 * 1024 * 1024 {
            return false;
        }
        let mut data = vec![0u8; size as usize];
        if GetFileVersionInfoW(path.as_ptr(), 0, size, data.as_mut_ptr().cast()) == 0
            || VerQueryValueW(
                data.as_ptr().cast(),
                [92u16, 0].as_ptr(),
                &mut block,
                &mut len,
            ) == 0
            || block.is_null()
            || (len as usize) < size_of::<VS_FIXEDFILEINFO>()
        {
            return false;
        }
        let version = block.cast::<VS_FIXEDFILEINFO>().read_unaligned();
        version.dwSignature == 0xfeef04bd
            && (version.dwFileVersionMS, version.dwFileVersionLS) >= (15, 2 << 16)
    }
}

fn arke_installation(path: &Path) -> Option<File> {
    if remote(path) || !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let held = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)
        .ok()?;
    has_json_api(path).then_some(held)
}

fn hand_off(item: &Item, kind: Kind) -> Result<(), Failure> {
    match kind {
        Kind::Folder => {
            // SAFETY: only a directory PIDL reaches this verb. Windows
            // resolves the command itself. Never expand a command template.
            let mut info = SHELLEXECUTEINFOW {
                cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
                fMask: SEE_MASK_IDLIST | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
                lpIDList: item.0.cast(),
                nShow: SW_SHOWNORMAL,
                ..Default::default()
            };
            if unsafe { ShellExecuteExW(&mut info) } == 0 {
                return Err(Failure::io(
                    "folder-handler",
                    "无法通知系统文件管理器打开该目录",
                    std::io::Error::last_os_error(),
                ));
            }
            Ok(())
        }
        // SAFETY: cidl == 0 takes the full item PIDL. This is a selection
        // request to the shell; the file must never receive the open verb.
        Kind::File => check(
            unsafe { SHOpenFolderAndSelectItems(item.0, 0, null(), 0) },
            "file-handler",
            "无法通知系统文件管理器定位该文件",
        ),
    }
}

pub(super) fn dispatch(item: &Item, kind: Kind, native: bool) -> Result<&'static str, Failure> {
    let target = item.path()?;
    let before = identity(&target, kind)?;
    let mode = route(native, association);
    let arke = match &mode {
        Route::Windows => {
            browser::send(item, kind)?;
            return Ok("manager-windows-confirmed");
        }
        Route::Arke(path) => arke_installation(path).map(|handle| (path, handle)),
        Route::Associated => None,
    };
    if identity(&target, kind)? != before {
        return Err(Failure::new("mismatch", CHANGED));
    }
    if let Some((exe, _held)) = arke {
        // Failure after sending open is ambiguous. Never issue a second open.
        arke::deliver(exe, &target, kind)?;
        Ok("manager-arke-confirmed")
    } else {
        hand_off(item, kind)?;
        Ok("manager-system-requested")
    }
}

#[cfg(test)]
mod tests;
