use super::{ARKE, Association, Route, route};
use std::path::PathBuf;

fn handler(app: Option<&str>, delegate: Option<&str>) -> Association {
    Association {
        application: app.map(Into::into),
        delegate: delegate.map(Into::into),
    }
}

#[test]
fn native_preference_never_consults_associations() {
    assert_eq!(
        route(true, |_, _| panic!("unexpected lookup")),
        Route::Windows
    );
    assert_eq!(route(false, |_, _| None), Route::Windows);
    assert_eq!(
        route(false, |_, _| Some(handler(
            Some(r"C:\Windows\Explorer.EXE"),
            None
        ))),
        Route::Windows
    );
}

#[test]
fn follows_the_registered_arke_not_a_similarly_named_program_or_anything_on_path() {
    for (app, id) in [
        (Some(r"C:\apps\others.exe"), Some(ARKE)),
        (Some(r"C:\apps\arke.exe"), None),
        (Some(r"C:\apps\arke.exe"), Some("{other}")),
        (Some("arke.exe"), Some(ARKE)),
        (Some(r"C:arke.exe"), Some(ARKE)),
        (Some(r"\\server\apps\arke.exe"), Some(ARKE)),
        (None, Some("{other}")),
    ] {
        assert_eq!(
            route(false, |_, _| Some(handler(app, id))),
            Route::Associated
        );
    }
    let path = r"D:\中文 空格\ARKE.exe";
    assert_eq!(
        route(false, |class, verb| (class == "Folder"
            && verb == Some("open"))
        .then(|| handler(Some(path), Some(&ARKE.to_ascii_lowercase())))),
        Route::Arke(PathBuf::from(path))
    );
}

#[test]
fn directory_default_precedes_the_general_folder_handler() {
    let route = route(false, |class, verb| {
        if class == "Directory" && verb.is_none() {
            Some(handler(Some(r"D:\apps\manager.exe"), None))
        } else {
            Some(handler(Some(r"D:\apps\arke.exe"), Some(ARKE)))
        }
    });
    assert_eq!(route, Route::Associated);
}
