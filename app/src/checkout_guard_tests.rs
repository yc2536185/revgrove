//! Deliberately mutate only a synthetic layout between capture and check.
//! No scheduling delay, Git process or window is needed.
use super::{CheckoutGuard, FileIdentity, MAX_POINTER, PathBuf, fs};

fn scratch() -> PathBuf {
    use std::time::{SystemTime, UNIX_EPOCH};
    let tick = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let folder = std::env::temp_dir().join(format!("sg-guard-{}-{tick}", std::process::id()));
    fs::create_dir(&folder).unwrap();
    folder
}

fn ids(paths: &[PathBuf; 3]) -> [FileIdentity; 3] {
    paths.each_ref().map(|p| FileIdentity::read(p).unwrap())
}

#[cfg(windows)]
#[test]
fn approved_registration_protects_linked_pointers_and_releases_them_on_cancel() {
    let base = scratch();
    let paths = ["tree", "private", "common"].map(|name| base.join(name));
    for path in &paths {
        fs::create_dir(path).unwrap();
    }
    let dot = paths[0].join(".git");
    let common = paths[1].join("commondir");
    fs::write(&dot, b"gitdir: ../private\n").unwrap();
    fs::write(&common, b"../common\n").unwrap();
    let guard = CheckoutGuard::read(paths.clone(), ids(&paths), false).unwrap();
    let hold = guard.hold_for_registration().unwrap();
    for path in [&dot, &common] {
        assert!(fs::OpenOptions::new().write(true).open(path).is_err());
        assert!(fs::rename(path, base.join("other")).is_err());
    }
    hold.recheck().unwrap();
    drop(hold);
    fs::write(&dot, b"gitdir: ../private\r\n").unwrap();
    assert!(guard.hold_for_registration().is_err());
    fs::remove_file(dot).unwrap();
    fs::remove_file(common).unwrap();
    for path in paths {
        fs::remove_dir(path).unwrap();
    }
    fs::remove_dir(base).unwrap();
}

#[test]
fn late_replacement_of_any_directory_or_pointer_rejects_the_same_name_and_head() {
    let base = scratch();
    let paths = ["tree", "private", "common"].map(|name| base.join(name));
    for path in &paths {
        fs::create_dir(path).unwrap();
    }
    let dot = paths[0].join(".git");
    let head = paths[1].join("HEAD");
    let common = paths[1].join("commondir");
    fs::write(&dot, b"gitdir: ../private\n").unwrap();
    fs::write(&head, b"ref: refs/heads/main\n").unwrap();
    fs::write(&common, b"../common\n").unwrap();
    let original = ids(&paths);
    let guard = CheckoutGuard::read(paths.clone(), original, false).unwrap();
    let held = base.join("held");
    let control_files: [&[&str]; 3] = [&[".git"], &["HEAD", "commondir"], &[]];
    for (path, names) in paths.iter().zip(control_files) {
        fs::rename(path, &held).unwrap();
        fs::create_dir(path).unwrap();
        for name in names {
            fs::copy(held.join(name), path.join(name)).unwrap();
        }
        assert_eq!(fs::read(&head).unwrap(), b"ref: refs/heads/main\n");
        assert!(guard.check().is_err());
        // A capture begun with an outdated Git::open snapshot also fails.
        assert!(CheckoutGuard::read(paths.clone(), original, false).is_err());
        for name in names {
            fs::remove_file(path.join(name)).unwrap();
        }
        fs::remove_dir(path).unwrap();
        fs::rename(&held, path).unwrap();
        guard.check().unwrap();
    }
    for path in [&dot, &common] {
        let old_id = FileIdentity::read(path).unwrap();
        let bytes = fs::read(path).unwrap();
        let mut edited = bytes.clone();
        *edited.last_mut().unwrap() = b'\r';
        fs::write(path, &edited).unwrap();
        assert_eq!(FileIdentity::read(path).unwrap(), old_id);
        // Even a same-length change resolving to the same directory is stale.
        assert!(guard.check().is_err());
        fs::write(path, &bytes).unwrap();
        guard.check().unwrap();
        fs::rename(path, &held).unwrap();
        assert!(guard.check().is_err());
        fs::write(path, &bytes).unwrap();
        assert!(guard.check().is_err());
        fs::remove_file(path).unwrap();
        fs::rename(&held, path).unwrap();
        guard.check().unwrap();
    }
    fs::write(&dot, b"gitdir: ../another\n").unwrap();
    assert!(CheckoutGuard::read(paths.clone(), original, false).is_err());
    fs::write(&dot, vec![b'x'; MAX_POINTER + 1]).unwrap();
    assert!(guard.check().is_err());
    for file in [dot, head, common] {
        fs::remove_file(file).unwrap();
    }
    for folder in paths {
        fs::remove_dir(folder).unwrap();
    }
    fs::remove_dir(base).unwrap();
}

#[test]
fn new_control_files_cannot_silently_redirect_a_regular_or_bare_repository() {
    let base = scratch();
    let dot = base.join(".git");
    let bare = [base.clone(), base.clone(), base.clone()];
    let guard = CheckoutGuard::read(bare.clone(), ids(&bare), true).unwrap();
    guard.check().unwrap();
    fs::create_dir(&dot).unwrap();
    assert!(guard.check().is_err());
    let regular = [base.clone(), dot.clone(), dot.clone()];
    let guard = CheckoutGuard::read(regular.clone(), ids(&regular), false).unwrap();
    guard.check().unwrap();
    let common = dot.join("commondir");
    fs::write(&common, ".\n").unwrap();
    assert!(guard.check().is_err());
    fs::remove_file(common).unwrap();
    guard.check().unwrap();
    fs::remove_dir(dot).unwrap();
    fs::remove_dir(base).unwrap();
}
