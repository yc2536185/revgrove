use super::model::{Origin, Placement};
use crate::{Tab, catalog::Catalog, open_location::Binding};

fn fixture() -> (Catalog, Vec<Tab>) {
    let mut book = Catalog::default();
    let other = book.add("评审", false).unwrap();
    let mut tabs = Vec::new();
    for id in [41_u64, 73, 19] {
        let path = std::env::temp_dir().join(format!("workspace-{id}"));
        let mut tab = Tab::new(id, path.clone(), false);
        tab.offline = Some(Binding::Stamp(format!("id-{id}")));
        let item = book.active_mut().ensure(&path);
        item.alias = format!("检出 {id}");
        item.verified_root = true;
        tabs.push(tab);
    }
    book.active_mut().remember_open_tabs(&tabs, 0);
    let first = std::env::temp_dir().join("existing");
    let second = std::env::temp_dir().join("already-selected");
    let dest = &mut book.spaces[other];
    dest.set_tabs(vec![first.clone(), second], 1);
    dest.fixed.push(first);
    (book, tabs)
}

fn plan(book: &Catalog, tabs: &[Tab], active: usize, id: u64) -> Result<Placement, String> {
    Placement::plan(book, Origin::read(book, tabs, active, id, None)?, 1)
}

#[test]
fn moving_background_tab_uses_its_owner_and_keeps_both_selections() {
    let (mut book, tabs) = fixture();
    let path = &tabs[1].path;
    let source = book.active_mut();
    source.file(path, "测试", "工程 / 甲").unwrap();
    source.ensure(path).pinned = true;
    source.ensure(path).bookmark = 5;
    let before = book.clone();
    let transfer = plan(&book, &tabs, 0, 73).unwrap();
    assert!(!transfer.from.active());
    let after = transfer.candidate(&book, &tabs).unwrap();
    assert_eq!(book, before);
    assert_eq!(after.current, 0);
    assert_eq!(after.active().repos, before.active().repos);
    assert_eq!(
        after.active().tabs,
        [tabs[0].path.clone(), tabs[2].path.clone()]
    );
    assert_eq!(after.active().selected, 0);
    assert!(!after.active().resume_owners.contains_key(path));
    let dest = &after.spaces[1];
    assert_eq!(dest.tabs.last(), Some(path));
    assert_eq!(dest.selected, 1);
    assert_eq!(dest.fixed, before.spaces[1].fixed);
    assert_eq!(dest.get(path), before.active().get(path));
    assert_eq!(dest.resume_owners.get(path), tabs[1].binding().as_ref());
    assert!(dest.groups.iter().any(|g| g == "工程"));
    assert!(dest.groups.iter().any(|g| g == "工程 / 甲"));
}

#[test]
fn existing_catalog_metadata_survives_and_an_equal_title_does_not_select_another_worktree() {
    let (mut book, tabs) = fixture();
    let path = &tabs[0].path;
    let dest = &mut book.spaces[1];
    dest.file(path, "目标别名", "目标组").unwrap();
    dest.ensure(path).bookmark = 2;
    dest.ensure(path).pinned = true;
    dest.ensure(&tabs[2].path).alias = "目标别名".into();
    let transfer = plan(&book, &tabs, 0, 41).unwrap();
    assert!(transfer.same_title && transfer.existing.is_some());
    let next = transfer.candidate(&book, &tabs).unwrap();
    let item = next.spaces[1].get(path).unwrap();
    assert_eq!(item.alias, "目标别名");
    assert_eq!(item.group, "目标组");
    assert!(item.pinned && item.verified_root);
    assert_eq!(item.bookmark, 2);
    assert_eq!(next.spaces[1].repos.len(), book.spaces[1].repos.len());
    assert_eq!(next.spaces[1].tabs.last(), Some(path));
    assert_eq!(next.active().tabs[next.active().selected], tabs[1].path);
    assert_eq!(next.active().get(path).unwrap().alias, "检出 41");
}

#[test]
fn source_position_and_last_tab_follow_normal_close_semantics() {
    let (mut book, mut tabs) = fixture();
    for (active, moved, left) in [(1, 41, 73), (2, 19, 73), (1, 73, 19), (0, 19, 41)] {
        let next = plan(&book, &tabs, active, moved)
            .unwrap()
            .candidate(&book, &tabs)
            .unwrap();
        assert_eq!(
            next.active().tabs[next.active().selected],
            tabs.iter().find(|t| t.id == left).unwrap().path
        );
    }
    tabs.truncate(1);
    book.spaces[1].start_empty = true;
    book.spaces[1].set_tabs(Vec::new(), 0);
    let mut next = plan(&book, &tabs, 0, 41)
        .unwrap()
        .candidate(&book, &tabs)
        .unwrap();
    assert!(next.active().tabs.is_empty());
    assert_eq!(next.spaces[1].tabs, [tabs[0].path.clone()]);
    next.start_session();
    assert!(next.spaces[1].tabs.is_empty());
    assert!(next.spaces[1].get(&tabs[0].path).is_some());
}

#[test]
fn never_merge_existing_tabs_or_repurpose_stale_choices() {
    let (mut book, mut tabs) = fixture();
    let x = tabs[1].path.clone();
    assert!(plan(&book, &tabs, 0, 1).is_err());
    let old = plan(&book, &tabs, 0, 73).unwrap();
    let with_draft = |field: u64, text: &'static str| {
        let draft = Some((field.into(), text.into()));
        Placement::plan(&book, Origin::read(&book, &tabs, 0, 73, draft).unwrap(), 1).unwrap()
    };
    let shown = with_draft(1, "draft");
    assert!(old != shown);
    assert!(shown == with_draft(1, "draft"));
    assert!(shown != with_draft(1, "changed"));
    assert!(shown != with_draft(2, "draft"));
    assert!(Placement::plan(&book, old.from.clone(), 0).is_err());
    book.spaces[1].name = "另一空间".into();
    assert!(old != plan(&book, &tabs, 0, 73).unwrap());
    book.active_mut().fixed.push(x.clone());
    assert!(plan(&book, &tabs, 0, 73).is_err());
    book.active_mut().fixed.clear();
    tabs[1].loading = true;
    assert!(plan(&book, &tabs, 0, 73).is_err());
    tabs[1].loading = false;
    tabs[1].stale = true;
    assert!(plan(&book, &tabs, 0, 73).is_err());
    tabs[1].parked = true;
    assert!(plan(&book, &tabs, 0, 73).is_ok());
    tabs[1].dirty = Some(revgrove_git::watch::Pending::new(
        revgrove_git::watch::Impact::Full,
        std::time::Instant::now(),
    ));
    assert!(plan(&book, &tabs, 0, 73).is_err());
    tabs[1].dirty = None;
    tabs[1].stale = false;
    tabs[1].parked = false;
    book.spaces[1].tabs.push(x.clone());
    assert!(plan(&book, &tabs, 0, 73).is_err());
    book.spaces[1].tabs.pop();
    book.spaces[1]
        .resume_owners
        .insert(x.clone(), Binding::Stamp("stale".into()));
    assert!(plan(&book, &tabs, 0, 73).is_err());
    book.spaces[1].resume_owners.clear();
    #[cfg(windows)]
    {
        let alternate = std::path::PathBuf::from(x.to_string_lossy().to_uppercase());
        book.spaces[1].ensure(&alternate);
        assert!(plan(&book, &tabs, 0, 73).is_err());
    }
    tabs[1].offline = None;
    assert!(Origin::read(&book, &tabs, 0, 73, None).is_err());
}

#[test]
fn evicted_linked_tab_rechecks_an_unmerged_index_without_operation_markers() {
    use crate::open_location::companion_tests::{Sample, init};
    use revgrove_git::{CancelToken, run_operation};
    use std::fs;

    // A private linked index and an unborn branch need no commits or hooks.
    let sample = Sample::new();
    let main = init(&sample.0.join("main"));
    let root = sample.0.join("linked");
    let admin = main.git_dir.join("worktrees/topic");
    fs::create_dir(&root).unwrap();
    fs::create_dir_all(&admin).unwrap();
    fs::write(root.join(".git"), b"gitdir: ../main/.git/worktrees/topic\n").unwrap();
    fs::write(admin.join("commondir"), b"../..\n").unwrap();
    fs::write(admin.join("HEAD"), b"ref: refs/heads/topic\n").unwrap();
    fs::write(
        admin.join("gitdir"),
        format!("{}\n", root.join(".git").display()),
    )
    .unwrap();
    let token = CancelToken::new();
    let repo = main.git().open(&root, &token).unwrap();
    assert_eq!(repo.common_dir, main.common_dir);
    assert_ne!(repo.git_dir, main.git_dir);
    let (mut book, mut tabs) = fixture();
    let tab = &mut tabs[1];
    tab.path = repo.root.clone();
    tab.repo = Some(repo.clone());
    tab.offline = None;
    tab.parked = true;
    tab.stale = true;
    assert!(tab.status.is_none());
    book.active_mut().ensure(&tab.path);
    book.active_mut().remember_open_tabs(&tabs, 0);
    let origin = plan(&book, &tabs, 0, 73).unwrap().from;
    let inspect = || super::model::inspect(origin.path(), &origin.binding, &token);
    let (_, empty) = inspect().unwrap();

    let fixture_git = |cmd: &str, args: &[&str], input: &[u8]| {
        run_operation(
            repo.command(cmd)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env(
                    "GIT_CONFIG_GLOBAL",
                    if cfg!(windows) { "NUL" } else { "/dev/null" },
                )
                .args(args),
            Some(input),
            &token,
        )
        .unwrap()
    };
    let blob = String::from_utf8(fixture_git("hash-object", &["-w", "--stdin"], b"base")).unwrap();
    let oid = blob.trim();
    fixture_git(
        "update-index",
        &["--index-info"],
        format!("100644 {oid} 0\tstaged\n").as_bytes(),
    );
    assert!(empty.check(&repo).is_err());
    let (_, reviewed) = inspect().unwrap();
    reviewed.check(&repo).unwrap();

    // Same HEAD, same checkout and no MERGE_HEAD. Simulate a change both
    // after a successful background read and before the next fresh read.
    let conflict = format!("100644 {oid} 2\tconflict\n100644 {oid} 3\tconflict\n");
    fixture_git("update-index", &["--index-info"], conflict.as_bytes());
    let bytes = fs::read(admin.join("index")).unwrap();
    revgrove_operations::Operations::new(&repo, &token)
        .check_idle()
        .unwrap();
    assert!(reviewed.check(&repo).is_err());
    assert!(matches!(inspect(), Err(error) if error.contains("冲突")));
    assert_eq!(fs::read(admin.join("index")).unwrap(), bytes);
    assert!(!main.git_dir.join("index").exists());
}
