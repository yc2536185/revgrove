use super::{CancelToken, Change, ErrorKind, Git, Operations, Path, Sandbox, fs};
use revgrove_git::FileIdentity;

fn fixture() -> Sandbox {
    let s = Sandbox::new();
    s.seed(".gitignore", b"ignored.txt\n");
    s.seed("tracked", b"base");
    s.write("ignored.txt", b"ignored");
    s.write("one.txt", b"first");
    fs::create_dir(s.root.join("目录")).unwrap();
    s.write("目录/二[2].bin", b"\0foo\xff\r\n");
    s.write("extra", b"outside");
    s
}

fn untracked(name: &str) -> Change {
    Change {
        path: name.into(),
        old_path: None,
        index: '?',
        worktree: '?',
    }
}

#[test]
fn move_selected_files_and_restore_their_original_ids_without_touching_siblings_or_index() {
    let s = fixture();
    s.write("tracked", b"staged");
    s.git(&["add", "--", "tracked"]);
    s.write("tracked", b"dirty");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let root = s.base.join("recovery");
    let one = s.root.join("one.txt");
    let two = s.root.join("目录/二[2].bin");
    let ids = [
        FileIdentity::read(&one).unwrap(),
        FileIdentity::read(&two).unwrap(),
    ];
    let index = fs::read(repo.git_dir.join("index")).unwrap();
    let selected = [s.change("one.txt"), s.change("目录/二[2].bin")];
    let plan = ops.untracked_preview(&selected, &root).unwrap();
    assert_eq!(plan.affected().len(), 2);
    assert!(!plan.restoring());
    assert!(!root.exists());
    assert!(plan.summary().contains("不递归"));
    let point = plan.directory().to_owned();
    ops.untracked_execute(&plan).unwrap();
    assert!(!one.exists() && !two.exists());
    assert!(s.root.join("目录").is_dir());
    assert!(point.join("untracked.bin").is_file());
    assert_eq!(
        FileIdentity::read(&point.join("file-000.payload")).unwrap(),
        ids[0]
    );
    assert_eq!(
        FileIdentity::read(&point.join("file-001.payload")).unwrap(),
        ids[1]
    );
    assert!(ops.untracked_execute(&plan).is_err());
    assert_eq!(fs::read(s.root.join("ignored.txt")).unwrap(), b"ignored");
    assert_eq!(fs::read(s.root.join("extra")).unwrap(), b"outside");
    assert_eq!(fs::read(s.root.join("tracked")).unwrap(), b"dirty");
    assert_eq!(fs::read(repo.git_dir.join("index")).unwrap(), index);
    let reopened = s.open();
    let ops = Operations::new(&reopened, &s.token);
    let restore = ops.restore_untracked_preview(&point, &root).unwrap();
    assert!(restore.restoring());
    ops.untracked_execute(&restore).unwrap();
    assert_eq!(FileIdentity::read(&one).unwrap(), ids[0]);
    assert_eq!(FileIdentity::read(&two).unwrap(), ids[1]);
    assert_eq!(fs::read(&one).unwrap(), b"first");
    assert_eq!(fs::read(&two).unwrap(), b"\0foo\xff\r\n");
    assert_eq!(fs::read(repo.git_dir.join("index")).unwrap(), index);
    assert!(ops.restore_untracked_preview(&point, &root).is_err());
    assert!(point.join("untracked.bin").exists());
}

#[test]
fn directories_ignored_nested_duplicate_tracked_and_linked_files_are_never_selected() {
    let s = fixture();
    let root = s.base.join("recovery");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let nested = s.root.join("nested");
    fs::create_dir(&nested).unwrap();
    s.git(&["-C", "nested", "init", "-q", "-b", "main"]);
    s.write("nested/local", b"other repo");
    fs::hard_link(s.root.join("extra"), s.root.join("alias")).unwrap();
    for name in [
        "目录",
        "ignored.txt",
        "tracked",
        ".git/config",
        "../outside",
        "nested/local",
        "alias",
        "missing",
        ".gitattributes",
    ] {
        assert!(
            ops.untracked_preview(&[untracked(name)], &root).is_err(),
            "{name}"
        );
    }
    let actual = s.change("one.txt");
    assert!(ops.untracked_preview(&[], &root).is_err());
    assert!(
        ops.untracked_preview(&[actual.clone(), actual.clone()], &root)
            .is_err()
    );
    assert!(
        ops.untracked_preview(&[actual], &s.root.join("private"))
            .is_err()
    );
    assert!(!root.exists());
    assert_eq!(
        fs::read(s.root.join("nested/local")).unwrap(),
        b"other repo"
    );
    assert_eq!(fs::read(s.root.join("extra")).unwrap(), b"outside");
}

#[test]
fn ignored_after_review_staged_same_bytes_or_replaced_file_cannot_be_moved() {
    let s = fixture();
    let repo = s.open();
    let root = s.base.join("recovery");
    let ops = Operations::new(&repo, &s.token);
    let plan = ops
        .untracked_preview(&[s.change("one.txt")], &root)
        .unwrap();
    s.write("one.txt", b"other");
    assert!(ops.untracked_execute(&plan).is_err());
    s.write("one.txt", b"first");
    s.write(".gitignore", b"one.txt\n");
    assert!(ops.untracked_execute(&plan).is_err());
    s.write(".gitignore", b"ignored.txt\n");
    fs::rename(s.root.join("one.txt"), s.base.join("saved")).unwrap();
    s.write("one.txt", b"first");
    assert!(ops.untracked_execute(&plan).is_err());
    let plan = ops
        .untracked_preview(&[s.change("one.txt")], &root)
        .unwrap();
    s.git(&["add", "--", "extra"]);
    assert!(ops.untracked_execute(&plan).is_err());
    let plan = ops
        .untracked_preview(&[s.change("one.txt")], &root)
        .unwrap();
    s.git(&["add", "--", "one.txt"]);
    assert!(ops.untracked_execute(&plan).is_err());
    assert_eq!(fs::read(s.root.join("one.txt")).unwrap(), b"first");
    assert_eq!(s.index("one.txt"), b"first");
    assert!(!root.exists());
}

#[test]
fn ignore_changes_recreated_name_and_tampered_payload_do_not_allow_a_restore() {
    let s = fixture();
    let root = s.base.join("recovery");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let plan = ops
        .untracked_preview(&[s.change("one.txt")], &root)
        .unwrap();
    ops.untracked_execute(&plan).unwrap();
    let point = plan.directory();
    let restore = ops.restore_untracked_preview(point, &root).unwrap();
    s.write("one.txt", b"late");
    assert!(ops.untracked_execute(&restore).is_err());
    assert_eq!(fs::read(s.root.join("one.txt")).unwrap(), b"late");
    let payload = point.join("file-000.payload");
    assert_eq!(fs::read(&payload).unwrap(), b"first");
    fs::rename(s.root.join("one.txt"), s.base.join("late")).unwrap();
    s.write(".gitignore", b"one.txt\n");
    assert!(ops.restore_untracked_preview(point, &root).is_err());
    s.write(".gitignore", b"ignored.txt\n");
    fs::write(&payload, b"other").unwrap();
    assert!(ops.untracked_execute(&restore).is_err());
    assert!(ops.restore_untracked_preview(point, &root).is_err());
    fs::write(&payload, b"first").unwrap();
    fs::write(point.join("untracked.bin"), b"changed").unwrap();
    assert!(ops.restore_untracked_preview(point, &root).is_err());
    assert!(!s.root.join("one.txt").exists());
    assert_eq!(fs::read(&payload).unwrap(), b"first");
}

#[test]
fn restore_skips_already_returned_files_and_refuses_the_wrong_worktree_or_parent() {
    let s = fixture();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let root = s.base.join("recovery");
    let plan = ops
        .untracked_preview(&[s.change("one.txt"), s.change("目录/二[2].bin")], &root)
        .unwrap();
    ops.untracked_execute(&plan).unwrap();
    let point = plan.directory();
    let linked = s.base.join("linked");
    s.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "linked",
        linked.to_str().unwrap(),
    ]);
    let other = Git::default().open(&linked, &s.token).unwrap();
    assert!(
        Operations::new(&other, &s.token)
            .restore_untracked_preview(point, &root)
            .is_err()
    );
    assert!(ops.restore_untracked_preview(point, &s.base).is_err());
    fs::rename(point.join("file-000.payload"), s.root.join("one.txt")).unwrap();
    let restore = ops.restore_untracked_preview(point, &root).unwrap();
    assert_eq!(restore.affected(), [Path::new("目录/二[2].bin")]);
    fs::rename(s.root.join("目录"), s.base.join("old-dir")).unwrap();
    fs::create_dir(s.root.join("目录")).unwrap();
    assert!(ops.untracked_execute(&restore).is_err());
    assert!(point.join("file-001.payload").is_file());
    assert_eq!(fs::read(s.root.join("one.txt")).unwrap(), b"first");
}

#[test]
fn cancellation_operation_markers_sparse_mode_and_staged_deletions_are_protected() {
    let s = fixture();
    let repo = s.open();
    let root = s.base.join("recovery");
    let ops = Operations::new(&repo, &s.token);
    let plan = ops
        .untracked_preview(&[s.change("one.txt")], &root)
        .unwrap();
    let token = CancelToken::new();
    token.cancel();
    assert_eq!(
        Operations::new(&repo, &token)
            .untracked_execute(&plan)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    for name in ["MERGE_HEAD", "index.lock", "CHERRY_PICK_HEAD"] {
        let marker = repo.git_dir.join(name);
        fs::write(&marker, b"active").unwrap();
        assert!(ops.untracked_execute(&plan).is_err());
        fs::remove_file(marker).unwrap();
    }
    s.git(&["config", "core.sparseCheckout", "true"]);
    assert!(ops.untracked_execute(&plan).is_err());
    s.git(&["config", "--unset", "core.sparseCheckout"]);
    s.git(&["rm", "--cached", "--", "tracked"]);
    assert!(
        ops.untracked_preview(&[untracked("tracked")], &root)
            .is_err()
    );
    assert_eq!(fs::read(s.root.join("one.txt")).unwrap(), b"first");
    assert!(!root.exists());
}

#[test]
fn gitlink_paths_are_refused_even_without_an_initialized_child_checkout() {
    let s = fixture();
    let oid = s.open().head.unwrap();
    s.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        "160000",
        &oid,
        "vendor",
    ]);
    s.git(&["commit", "-qm", "child gitlink"]);
    fs::create_dir(s.root.join("vendor")).unwrap();
    s.write("vendor/local.txt", b"uninitialized child");
    let root = s.base.join("recovery");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    assert!(
        ops.untracked_preview(&[untracked("vendor/local.txt")], &root)
            .is_err()
    );
    assert_eq!(
        fs::read(s.root.join("vendor/local.txt")).unwrap(),
        b"uninitialized child"
    );
    assert!(!root.exists());
}

#[test]
fn replacing_the_recovery_folder_or_index_even_with_the_same_bytes_invalidates_the_plan() {
    let s = fixture();
    let repo = s.open();
    let root = s.base.join("recovery");
    fs::create_dir(&root).unwrap();
    let ops = Operations::new(&repo, &s.token);
    let first = ops
        .untracked_preview(&[s.change("one.txt")], &root)
        .unwrap();
    fs::rename(&root, s.base.join("preserved")).unwrap();
    fs::create_dir(&root).unwrap();
    assert!(ops.untracked_execute(&first).is_err());
    let next = ops
        .untracked_preview(&[s.change("one.txt")], &root)
        .unwrap();
    let index = repo.git_dir.join("index");
    let backup = s.base.join("original-index");
    fs::rename(&index, &backup).unwrap();
    fs::copy(&backup, &index).unwrap();
    assert!(ops.untracked_execute(&next).is_err());
    assert_eq!(fs::read(s.root.join("one.txt")).unwrap(), b"first");
    assert_eq!(fs::read(&index).unwrap(), fs::read(&backup).unwrap());
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
}
