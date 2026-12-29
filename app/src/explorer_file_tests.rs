use super::{Change, ChangeRow, Path, Scope, Source, Tab, checkout, fs, prepare};
use crate::open_location::companion_tests::{Sample, init};

#[test]
fn both_file_actions_select_the_exact_path_and_hold_it_until_dispatch_finishes() {
    let scratch = Sample::new();
    let repo = init(&scratch.0.join("源码 & (100%)"));
    let relative = Path::new("中文, 文件夹/测试 & %TEMP% (1).cmd");
    let path = repo.root.join(relative);
    fs::create_dir(path.parent().unwrap()).unwrap();
    fs::write(&path, b"never executed").unwrap();
    for source in [Source::Change, Source::Conflict] {
        let item = prepare(&repo, relative, source).unwrap();
        assert!(!item.directory);
        assert_eq!(item.path, path);
        item.protection.checkout.recheck().unwrap();
        #[cfg(windows)]
        {
            assert!(fs::rename(&path, repo.root.join("renamed")).is_err());
            assert!(fs::rename(path.parent().unwrap(), repo.root.join("other")).is_err());
        }
    }
    assert_eq!(fs::read(&path).unwrap(), b"never executed");
    fs::remove_file(&path).unwrap();
    for source in [Source::Change, Source::Conflict] {
        assert!(prepare(&repo, relative, source).is_err());
    }
}

#[test]
fn only_an_actual_change_directory_can_be_opened_as_a_folder() {
    let scratch = Sample::new();
    let repo = init(&scratch.0.join("work"));
    let name = Path::new("components/子模块");
    let path = repo.root.join(name);
    fs::create_dir_all(&path).unwrap();
    let item = prepare(&repo, name, Source::Change).unwrap();
    assert!(item.directory);
    assert_eq!(item.path, path);
    assert!(prepare(&repo, name, Source::Conflict).is_err());
    #[cfg(windows)]
    assert!(fs::rename(&path, repo.root.join("moved")).is_err());
    drop(item);
    fs::remove_dir(path).unwrap();
    assert!(prepare(&repo, name, Source::Change).is_err());
}

#[test]
fn reject_unsafe_relative_names_linked_files_and_a_same_path_checkout_swap() {
    let scratch = Sample::new();
    let root = scratch.0.join("tree");
    let repo = init(&root);
    let source = root.join("sample");
    fs::write(&source, b"original").unwrap();
    for name in [
        "",
        ".",
        "..",
        "../tree/sample",
        ".git/HEAD",
        "a/../sample",
        "sample.",
        "sample ",
        "sample:stream",
    ] {
        assert!(
            prepare(&repo, Path::new(name), Source::Change).is_err(),
            "{name}"
        );
    }
    assert!(prepare(&repo, &source, Source::Conflict).is_err());
    fs::hard_link(&source, root.join("alias")).unwrap();
    assert!(prepare(&repo, Path::new("alias"), Source::Change).is_err());
    fs::rename(&root, scratch.0.join("previous")).unwrap();
    let current = init(&root);
    fs::write(source, b"replacement").unwrap();
    assert!(prepare(&repo, Path::new("sample"), Source::Change).is_err());
    assert!(prepare(&current, Path::new("sample"), Source::Change).is_ok());
}

#[test]
fn same_count_is_not_enough_to_reuse_a_row_after_a_selection_refresh_or_visit() {
    let mut tab = Tab {
        id: 8,
        file: Some(0),
        files: ["first", "second"]
            .map(|name| Change {
                path: name.into(),
                old_path: None,
                index: ' ',
                worktree: 'M',
            })
            .into(),
        show_local: true,
        ..Default::default()
    };
    tab.change_list.reset(&tab.files);
    tab.change_list.focus_file(0);
    let row = ChangeRow::capture(&tab).unwrap();
    assert!(row.current(&tab));
    tab.change_list.focus_file(1);
    assert_eq!(tab.change_list.selected_count(), 1);
    assert!(!row.current(&tab));
    tab.change_list.focus_file(0);
    tab.files[0].path = "other".into();
    assert!(!row.current(&tab));
    tab.files[0].path = "first".into();
    assert!(row.current(&tab));
    tab.status_pending = true;
    assert!(!row.current(&tab));
    tab.status_pending = false;
    tab.requests[Scope::Status as usize].next();
    assert!(!row.current(&tab));
    let row = ChangeRow::capture(&tab).unwrap();
    tab.requests[Scope::File as usize].next();
    assert!(!row.current(&tab));
    let row = ChangeRow::capture(&tab).unwrap();
    tab.visited += 1;
    assert!(!row.current(&tab));
}

#[test]
fn a_missing_or_retired_checkout_cannot_supply_the_menu_target() {
    let scratch = Sample::new();
    let repo = init(&scratch.0.join("work"));
    let mut tab = Tab {
        path: repo.root.clone(),
        repo: Some(repo),
        ..Default::default()
    };
    assert!(checkout(&tab).is_some());
    tab.loading = true;
    assert!(checkout(&tab).is_none());
    tab.loading = false;
    tab.path = scratch.0.join("other");
    assert!(checkout(&tab).is_none());
    tab.repo = None;
    assert!(checkout(&tab).is_none());
}
