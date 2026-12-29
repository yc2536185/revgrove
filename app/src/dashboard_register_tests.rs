use super::CatalogPaths;
use super::{
    CancelToken, Git, HashSet, LIMIT, PathBuf, Preview, Target, catalog, input_paths, normalize,
};
use crate::open_location::companion_tests::{Sample, init};
use crate::settings::Settings;
use std::fs;

#[test]
fn repeated_control_enter_is_never_an_approval_and_plain_enter_needs_a_visible_selection() {
    let mut seen = super::Approval::default();
    for shown in [false, true] {
        seen.painted.set(shown);
        for mask in 0..32 {
            let modifiers = gpui::Modifiers {
                control: mask & 1 != 0,
                alt: mask & 2 != 0,
                shift: mask & 4 != 0,
                platform: mask & 8 != 0,
                function: mask & 16 != 0,
            };
            assert_eq!(seen.accepts_enter(false, modifiers), mask == 1);
            assert_eq!(seen.accepts_enter(true, modifiers), shown && mask == 0);
        }
    }
    let old = seen.clone();
    assert!(seen.same(&old));
    seen = Default::default();
    assert!(!old.same(&seen));
    assert!(!seen.accepts_enter(true, Default::default()));
}

#[test]
fn quoted_multiline_paths_are_independent_and_finishing_is_bounded() {
    let fixture = Sample::new();
    let folder = fixture.0.join("示例 & 路径 [2]");
    let file = folder.join("a b.txt");
    let lines = format!("\"{}\"\r\n\n{}  \n", folder.display(), file.display());
    assert_eq!(input_paths(&lines).unwrap(), [folder.clone(), file]);
    for invalid in [
        "",
        "\n ",
        "folder",
        "\"",
        "file://localhost/repo",
        ">history",
    ] {
        assert!(input_paths(invalid).is_err(), "{invalid:?}");
    }
    let one = format!("{}\n", folder.display());
    assert_eq!(input_paths(&one.repeat(LIMIT)).unwrap().len(), LIMIT);
    assert!(input_paths(&one.repeat(LIMIT + 1)).is_err());
}

#[test]
fn a_drop_belongs_to_the_painted_workspace_group_and_row() {
    let mut book = catalog::Catalog::default();
    let path = PathBuf::from("device");
    book.active_mut().file(&path, "设备", "固件").unwrap();
    let dest = Target {
        workspace: 0,
        name: book.active().name.clone(),
        generation: 3,
        group: "固件".into(),
        row: Some(path.clone()),
    };
    assert!(dest.current(&book, 3));
    assert!(!dest.current(&book, 4));
    let copy = book.add("Copy", true).unwrap();
    book.current = copy;
    assert!(!dest.current(&book, 3));
    book.current = 0;
    book.active_mut().file(&path, "设备", "联调").unwrap();
    assert!(!dest.current(&book, 3));
    let group = Target { row: None, ..dest };
    assert!(group.current(&book, 3));
    book.rename("Other").unwrap();
    assert!(!group.current(&book, 3));
}

#[test]
fn folders_and_files_offer_exact_new_roots_without_reassigning_existing_catalog_entries() {
    let fixture = Sample::new();
    let one = init(&fixture.0.join("one"));
    let two = init(&fixture.0.join("two"));
    let dir = two.root.join("子目录");
    fs::create_dir(&dir).unwrap();
    let file = dir.join("记录.txt");
    fs::write(&file, b"unchanged").unwrap();
    let mut book = catalog::Catalog::default();
    book.active_mut().file(&one.root, "主目录", "已有").unwrap();
    let first = book.active().repos[0].clone();
    let token = CancelToken::new();
    let preview = Preview::discover(
        &Git::default(),
        vec![
            one.root.clone(),
            file.clone(),
            dir,
            two.root.clone(),
            fixture.0.join("missing"),
            two.root.join(".git/config"),
        ],
        CatalogPaths {
            existing: HashSet::from([normalize(&one.root)]),
            ..Default::default()
        },
        &token,
    )
    .unwrap();
    assert_eq!(preview.rows.len(), 1);
    assert_eq!(preview.rows[0].root, two.root);
    assert_eq!(preview.duplicates, 3);
    assert_eq!(preview.skipped, 2);
    assert_eq!(book.active().repos.len(), 1);
    assert!(preview.checked(&HashSet::new(), &token).is_err());
    assert!(
        preview
            .checked(&HashSet::from([one.root.clone()]), &token)
            .is_err()
    );
    let selected = HashSet::from([two.root.clone()]);
    let ready = preview.checked(&selected, &token).unwrap();
    assert_eq!(
        book.active_mut()
            .collect_roots(ready.roots, "新组")
            .unwrap(),
        1
    );
    assert_eq!(book.active().repos[0], first);
    assert_eq!(book.active().repos[1].group, "新组");
    assert!(book.active().repos[1].verified_root);
    assert!(book.active().tabs.is_empty());
    assert_eq!(fs::read(file).unwrap(), b"unchanged");
    token.cancel();
    assert!(preview.checked(&selected, &token).is_err());
    assert!(
        Preview::discover(
            &Git::default(),
            vec![one.root.clone()],
            CatalogPaths::default(),
            &token
        )
        .is_err()
    );
}

#[test]
fn registration_holds_the_entire_selected_batch_and_rechecks_new_control_files_before_save() {
    let sample = Sample::new();
    let first = init(&sample.0.join("first"));
    let second = init(&sample.0.join("second"));
    let spare = init(&sample.0.join("spare"));
    let selected = HashSet::from([first.root.clone(), second.root.clone()]);
    let token = CancelToken::new();
    let preview = Preview::discover(
        &Git::default(),
        vec![first.root.clone(), second.root.clone(), spare.root.clone()],
        CatalogPaths::default(),
        &token,
    )
    .unwrap();
    let file = sample.0.join("session.json");
    let mut settings = Settings::for_fixture(&file).unwrap();
    settings.save().unwrap();
    let before = settings.library.clone();
    let bytes = fs::read(&file).unwrap();
    let batch = preview.checked(&selected, &token).unwrap();
    assert_eq!(batch.holds.len(), 2);
    assert_eq!(batch.roots, [first.root.clone(), second.root.clone()]);
    #[cfg(windows)]
    for old in [&first.root, &second.root, &first.git_dir, &second.git_dir] {
        assert!(fs::rename(old, sample.0.join("moved")).is_err());
    }
    fs::rename(&spare.root, sample.0.join("other")).unwrap();
    let control = first.git_dir.join("commondir");
    fs::write(&control, b".\n").unwrap();
    for transient in [false, true] {
        assert!(
            settings
                .register_roots(batch.roots.clone(), "new", transient, || batch
                    .holds
                    .iter()
                    .try_for_each(super::RegistrationHold::recheck))
                .is_err()
        );
        assert_eq!(settings.library, before);
        assert!(!settings.requires_root(&first.root, None));
        assert_eq!(fs::read(&file).unwrap(), bytes);
    }
    fs::remove_file(control).unwrap();
    drop(batch);
    // A retry acquires fresh handles and preserves the two original choices.
    let retry = preview.checked(&selected, &token).unwrap();
    let n = settings
        .register_roots(retry.roots, "new", false, || {
            retry
                .holds
                .iter()
                .try_for_each(super::RegistrationHold::recheck)
        })
        .unwrap();
    assert_eq!(n, 2);
    assert!(settings.requires_root(&first.root, None));
    assert!(settings.requires_root(&second.root, None));
    drop(retry.holds);
    fs::rename(&first.root, sample.0.join("after")).unwrap();
}

#[test]
fn duplicate_inputs_share_a_folder_probe_but_each_file_still_has_to_exist() {
    let fixture = Sample::new();
    let root = init(&fixture.0.join("batch")).root;
    let a = root.join("one.txt");
    let b = root.join("two.txt");
    fs::write(&a, b"a").unwrap();
    fs::write(&b, b"b").unwrap();
    let mut folders = HashSet::new();
    let probe = |p: &std::path::Path, known: &mut HashSet<_>| {
        super::resolve(
            &Git::default(),
            p,
            &HashSet::new(),
            known,
            &CancelToken::new(),
        )
    };
    assert!(probe(&a, &mut folders).unwrap().is_some());
    assert!(probe(&b, &mut folders).unwrap().is_none());
    assert!(probe(&root.join("missing.txt"), &mut folders).is_err());
    assert_eq!(folders.len(), 1);
}

#[test]
fn replacing_a_root_between_preview_and_confirm_or_losing_an_inner_repo_stops_registration() {
    let fixture = Sample::new();
    let parent = init(&fixture.0.join("parent"));
    let child = init(&parent.root.join("inner"));
    let file = child.root.join("file.txt");
    fs::write(&file, b"one").unwrap();
    let git = Git::default();
    let token = CancelToken::new();
    let mut saved = Settings::default();
    let other = saved.library.add("另一空间", false).unwrap();
    saved.library.spaces[other]
        .collect_roots([child.root.clone()], "")
        .unwrap();
    // Its true root is permitted here. The other workspace is a discovery
    // boundary, not a reason to suppress a genuine local registration.
    let picked =
        Preview::discover(&git, vec![file.clone()], CatalogPaths::read(&saved), &token).unwrap();
    assert_eq!(picked.rows[0].root, child.root);
    fs::rename(&child.git_dir, fixture.0.join("parked")).unwrap();
    let next =
        Preview::discover(&git, vec![file.clone()], CatalogPaths::read(&saved), &token).unwrap();
    assert!(next.rows.is_empty());
    assert_eq!(next.skipped, 1);
    saved.library.spaces[other].forget(&child.root);
    saved.recent.push(child.root.clone());
    let next = Preview::discover(&git, vec![file], CatalogPaths::read(&saved), &token).unwrap();
    assert!(next.rows.is_empty());
    assert_eq!(next.skipped, 1);
    let _replacement = init(&child.root);
    assert!(
        picked
            .checked(&HashSet::from([child.root]), &token)
            .is_err()
    );
}
