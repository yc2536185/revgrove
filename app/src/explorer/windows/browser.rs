//! Create Explorer's own folder view. Both a generic "open" verb and
//! SHOpenFolderAndSelectItems may be redirected to another file manager
//! and succeed without an Explorer window. Never navigate to a file.
use super::{Failure, Item, Kind, identity, invalid_name, shell_path};
use ::windows::{
    Win32::{
        Foundation::VARIANT_TRUE,
        System::{
            Com::{CLSCTX_LOCAL_SERVER, CoCreateInstance, IDispatch},
            Variant::{InitVariantFromBuffer, VARIANT},
        },
        UI::Shell::{
            Folder2, ILGetSize, IShellFolderViewDual, IWebBrowser2, SVSI_DESELECTOTHERS,
            SVSI_ENSUREVISIBLE, SVSI_FOCUSED, SVSI_SELECT, ShellBrowserWindow,
        },
    },
    core::{BSTR, Error, Interface},
};
use std::{
    ffi::OsString,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(super) fn failure(e: Error, stage: &'static str, message: &'static str) -> Failure {
    Failure {
        stage,
        message,
        code: Some(e.code().0 as u32),
    }
}

fn directory_error(e: Error) -> Failure {
    failure(e, "open", "无法打开 Windows 资源管理器")
}

fn selection_error(e: Error) -> Failure {
    failure(e, "select", "无法在资源管理器中选中此文件")
}

const WINDOW_LOST: &str = "资源管理器窗口已隐藏或关闭，请检查目标是否由其他文件管理器接管";

fn visible_window(browser: &IWebBrowser2) -> Result<isize, Failure> {
    // Query the same Automation object on its STA. The caller can be on
    // another desktop, where a process-local HWND lookup is insufficient.
    let unavailable = |error| failure(error, "window", WINDOW_LOST);
    let (hwnd, visible) = unsafe {
        (
            browser.HWND().map_err(unavailable)?.0,
            browser.Visible().map_err(unavailable)?.0,
        )
    };
    if hwnd == 0 || visible == 0 {
        return Err(Failure::new("window", WINDOW_LOST));
    }
    Ok(hwnd)
}

// The Shell can briefly expose a valid Document before another file manager
// takes over. Once delivered, only observe. Never navigate or select twice.
fn confirm_delivery(
    mut read: impl FnMut() -> Result<isize, Failure>,
    await_selection: bool,
    settle: impl FnOnce(),
) -> Result<(), Failure> {
    let first = if await_selection {
        wait(&mut read)?
    } else {
        read()?
    };
    settle();
    let second = read()?;
    if first == 0 || first != second {
        return Err(Failure::new("window", WINDOW_LOST));
    }
    Ok(())
}

fn native(s: BSTR) -> Result<PathBuf, Failure> {
    super::full_name(shell_path(Path::new(&OsString::from_wide(&s)))?)
}

fn same(a: &Path, b: &Path) -> bool {
    a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
}

// Query this new window only. Do not navigate or change selection in any
// existing window, including after the user switches away from the target.
fn view(browser: &IWebBrowser2) -> Result<(IShellFolderViewDual, Folder2, PathBuf), Failure> {
    // SAFETY: these are strong COM references in the worker's STA.
    let (view, folder, path) = unsafe {
        let doc = browser.Document().map_err(directory_error)?;
        let view = doc
            .cast::<IShellFolderViewDual>()
            .map_err(directory_error)?;
        let folder = view
            .Folder()
            .and_then(|f| f.cast::<Folder2>())
            .map_err(directory_error)?;
        let path = folder
            .Self_()
            .and_then(|f| f.Path())
            .map_err(directory_error)?;
        (view, folder, native(path)?)
    };
    Ok((view, folder, path))
}

fn wait<T>(mut read: impl FnMut() -> Result<T, Failure>) -> Result<T, Failure> {
    let start = Instant::now();
    loop {
        let result = read();
        if result.is_ok() || start.elapsed() >= Duration::from_secs(8) {
            return result;
        }
        std::thread::sleep(Duration::from_millis(60));
    }
}

pub(super) fn send(item: &Item, kind: Kind) -> Result<(), Failure> {
    let target = item.path()?;
    let file = kind == Kind::File;
    let parent;
    let (folder_item, path) = if file {
        let path = target.parent().ok_or_else(invalid_name)?;
        parent = Item::parse(path)?;
        (&parent, path)
    } else {
        (item, target.as_path())
    };
    let mismatch = || Failure::new("location", "资源管理器未到达预期目录，请检查路径和访问权限");
    let wrong_file = || {
        Failure::new(
            "selection",
            "资源管理器未能选中目标文件，请检查文件是否存在或被隐藏",
        )
    };
    let owner = identity(path, Kind::Folder)?;
    let expected = identity(&target, kind)?;
    if !same(&folder_item.path()?, path) {
        return Err(mismatch());
    }
    // SAFETY: initialized STA, valid absolute folder PIDL. InitVariantFromBuffer
    // copies the bytes into a VT_ARRAY | VT_UI1 owned by the VARIANT. No URL
    // parsing, argument quoting, environment expansion or file association.
    let browser: IWebBrowser2 = unsafe {
        let len = ILGetSize(Some(folder_item.0.cast()));
        if len < 2 {
            return Err(invalid_name());
        }
        let pidl = InitVariantFromBuffer(folder_item.0.cast(), len).map_err(directory_error)?;
        let window: IWebBrowser2 = CoCreateInstance(&ShellBrowserWindow, None, CLSCTX_LOCAL_SERVER)
            .map_err(directory_error)?;
        // Out-of-process Automation proxies require non-null VARIANT
        // pointers even for optional arguments (RPC_X_NULL_REF_POINTER).
        let empty = VARIANT::default();
        let none = Some(&empty as *const VARIANT);
        if let Err(e) = window.Navigate2(&pidl, none, none, none, none) {
            let _ = window.Quit();
            return Err(failure(e, "navigate", "无法进入目标文件夹"));
        }
        if let Err(e) = window.SetVisible(VARIANT_TRUE) {
            let _ = window.Quit();
            return Err(failure(e, "show", "无法显示资源管理器窗口"));
        }
        window
    };
    // Navigation completes asynchronously. Require a real filesystem view
    // before resolving a child. Never repeat Navigate2 or SelectItem on timeout.
    let (display, folder) = wait(|| {
        let (display, folder, actual) = view(&browser)?;
        if !same(&actual, path) {
            return Err(mismatch());
        }
        Ok((display, folder))
    })?;
    if identity(path, Kind::Folder)? != owner {
        return Err(mismatch());
    }
    let check = || {
        let hwnd = visible_window(&browser)?;
        let (display, _, live) = view(&browser)?;
        if !same(&live, path) || identity(path, Kind::Folder)? != owner {
            return Err(mismatch());
        }
        if file {
            // SAFETY: read the sole selected item from this window's current view.
            unsafe {
                let selected = display.SelectedItems().map_err(selection_error)?;
                if selected.Count().map_err(selection_error)? != 1 {
                    return Err(wrong_file());
                }
                let child = selected
                    .Item(&VARIANT::from(0i32))
                    .map_err(selection_error)?;
                if !same(&native(child.Path().map_err(selection_error)?)?, &target)
                    || identity(&target, kind)? != expected
                {
                    return Err(wrong_file());
                }
            }
        }
        Ok(hwnd)
    };
    let confirm = || {
        confirm_delivery(check, file, || {
            std::thread::sleep(Duration::from_millis(320))
        })
    };
    if !file {
        return confirm();
    }
    let leaf: Vec<_> = target
        .file_name()
        .ok_or_else(invalid_name)?
        .encode_wide()
        .collect();
    // SAFETY: the file is a direct child of the already verified Folder2.
    // Keep the FolderItem alive in a dispatch variant through SelectItem.
    unsafe {
        let child = folder
            .ParseName(&BSTR::from_wide(&leaf))
            .map_err(selection_error)?;
        if !same(&native(child.Path().map_err(selection_error)?)?, &target)
            || identity(&target, kind)? != expected
            || !same(&view(&browser)?.2, path)
        {
            return Err(wrong_file());
        }
        let object = VARIANT::from(child.cast::<IDispatch>().map_err(selection_error)?);
        let flags = SVSI_SELECT.0 | SVSI_DESELECTOTHERS.0 | SVSI_ENSUREVISIBLE.0 | SVSI_FOCUSED.0;
        display
            .SelectItem(&object, flags)
            .map_err(selection_error)?;
    }
    // Wait only for the initial asynchronous selection. A subsequent loss
    // of the window, directory or selection must not be silently retried.
    confirm()
}

#[cfg(test)]
mod tests {
    use super::{Failure, confirm_delivery};

    #[test]
    fn success_requires_the_same_visible_view_after_the_delivery_interval() {
        for (first, second, accepted) in [
            (41, 41, true),
            (0, 0, false),
            (41, 0, false),
            (41, 42, false),
        ] {
            let mut samples = [first, second].into_iter();
            let settled = std::cell::Cell::new(false);
            let result = confirm_delivery(
                || {
                    assert_eq!(settled.get(), samples.len() == 1);
                    Ok(samples.next().unwrap())
                },
                false,
                || settled.set(true),
            );
            assert_eq!(result.is_ok(), accepted);
            assert_eq!(samples.len(), 0);
        }
    }

    #[test]
    fn a_pending_selection_can_settle_but_a_failed_folder_never_schedules_another_read() {
        let mut calls = 0;
        let missing = confirm_delivery(
            || {
                calls += 1;
                Err(Failure::new("location", "路径失联"))
            },
            false,
            || panic!("failed directory should stop immediately"),
        );
        assert_eq!(missing.unwrap_err().stage, "location");
        assert_eq!(calls, 1);

        let mut samples = [Err(Failure::new("selection", "尚未选中")), Ok(31), Ok(31)].into_iter();
        confirm_delivery(|| samples.next().unwrap(), true, || {}).unwrap();
        assert!(samples.next().is_none());
    }

    #[test]
    fn a_late_disconnect_or_changed_selection_keeps_the_original_failure() {
        for stage in ["window", "location", "selection"] {
            let mut reads = 0;
            let failure = confirm_delivery(
                || {
                    reads += 1;
                    if reads == 1 {
                        return Ok(32);
                    }
                    Err(Failure {
                        stage,
                        message: "目标已变化",
                        code: Some(0x80010108),
                    })
                },
                true,
                || {},
            )
            .unwrap_err();
            assert_eq!(failure.stage, stage);
            assert_eq!(failure.code, Some(0x80010108));
            assert_eq!(reads, 2);
        }
    }
}
