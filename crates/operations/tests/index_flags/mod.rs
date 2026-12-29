use super::{CancelToken, ErrorKind, Git, Operations, Sandbox, fs};
use revgrove_operations::{FlagAction, IndexFlag};
mod timing;
fn index(s: &Sandbox) -> Vec<u8> {
    fs::read(s.open().git_dir.join("index")).unwrap()
}

#[test]
fn assume_and_restore_a_literal_file_never_write_its_contents_or_stage_it() {
    let s = Sandbox::new();
    let file = "中文 [1].txt";
    s.seed(file, b"base");
    s.seed("中文 1.txt", b"other");
    s.write(file, b"edit");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let initial = index(&s);
    let action = FlagAction::Assume(s.change(file));
    let proposal = ops.flag_preview(action.clone()).unwrap();
    assert_eq!(initial, index(&s));
    assert!(proposal.summary().contains("原始内容与索引不同"));
    s.write(file, b"late");
    assert!(ops.flag_execute(&proposal).is_err());
    assert_eq!(initial, index(&s));
    let next = ops.flag_preview(action).unwrap();
    ops.flag_execute(&next).unwrap();
    assert_eq!(s.index(file), b"base");
    assert_eq!(fs::read(s.root.join(file)).unwrap(), b"late");
    let list = ops.index_flags().unwrap();
    assert_eq!(list.entries.len(), 1);
    assert_eq!(list.entries[0].flag, IndexFlag::Assume);
    let hidden = index(&s);
    assert!(
        ops.review_flag(&list.entries[0])
            .unwrap()
            .contains("原始内容与索引不同")
    );
    assert_eq!(hidden, index(&s));
    assert_eq!(list.entries[0].path.to_str(), Some(file));
    assert!(repo.status(&s.token).unwrap().is_empty());
    let proposal = ops
        .flag_preview(FlagAction::Restore(list.entries[0].clone()))
        .unwrap();
    ops.flag_execute(&proposal).unwrap();
    assert!(ops.index_flags().unwrap().entries.is_empty());
    assert_eq!(s.change(file).worktree, 'M');
    assert_eq!(s.index(file), b"base");
    assert_eq!(fs::read(s.root.join(file)).unwrap(), b"late");
    assert!(ops.flag_execute(&proposal).is_err());
    assert!(ops.review_flag(&list.entries[0]).is_err());
}

#[test]
fn restore_both_or_skip_preserves_missing_files_unrelated_flags_and_staged_edits() {
    let s = Sandbox::new();
    for path in ["first", "missing", "staged"] {
        s.seed(path, b"base");
    }
    s.write("staged", b"kept index");
    s.git(&["add", "--", "staged"]);
    s.write("staged", b"working");
    s.git(&["update-index", "--assume-unchanged", "--", "first"]);
    s.git(&["update-index", "--skip-worktree", "--", "first", "missing"]);
    fs::remove_file(s.root.join("missing")).unwrap();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let rows = ops.index_flags().unwrap().entries;
    assert_eq!(rows[0].flag, IndexFlag::Both);
    assert_eq!(rows[1].flag, IndexFlag::Skip);
    let plan = ops
        .flag_preview(FlagAction::Restore(rows[0].clone()))
        .unwrap();
    ops.flag_execute(&plan).unwrap();
    assert_eq!(ops.index_flags().unwrap().entries, &rows[1..]);
    let missing = ops
        .flag_preview(FlagAction::Restore(rows[1].clone()))
        .unwrap();
    assert!(missing.summary().contains("不存在"));
    ops.flag_execute(&missing).unwrap();
    assert!(!s.root.join("missing").exists());
    assert_eq!(s.change("missing").worktree, 'D');
    assert_eq!(s.index("staged"), b"kept index");
    assert_eq!(fs::read(s.root.join("staged")).unwrap(), b"working");
    assert!(
        ops.flag_preview(FlagAction::Assume(s.change("staged")))
            .is_err()
    );
}

#[test]
fn linked_indexes_locks_replacements_and_cancelled_plans_are_isolated() {
    let s = Sandbox::new();
    s.seed("item", b"base");
    let linked = s.base.join("linked");
    s.git(&[
        "worktree",
        "add",
        "--quiet",
        "--detach",
        "--",
        linked.to_str().unwrap(),
        "HEAD",
    ]);
    s.git(&[
        "-C",
        linked.to_str().unwrap(),
        "update-index",
        "--assume-unchanged",
        "--",
        "item",
    ]);
    let main = s.open();
    let primary = Operations::new(&main, &s.token);
    let repo = Git::default().open(&linked, &s.token).unwrap();
    let ops = Operations::new(&repo, &s.token);
    let primary_index = index(&s);
    assert!(primary.index_flags().unwrap().entries.is_empty());
    let action = FlagAction::Restore(ops.index_flags().unwrap().entries.remove(0));
    let proposal = ops.flag_preview(action.clone()).unwrap();
    assert!(primary.flag_execute(&proposal).is_err());
    let cancelled = CancelToken::new();
    cancelled.cancel();
    assert_eq!(
        Operations::new(&repo, &cancelled)
            .flag_execute(&proposal)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    let file = repo.git_dir.join("index");
    let old = repo.git_dir.join("index.moved");
    fs::rename(&file, &old).unwrap();
    fs::copy(&old, &file).unwrap();
    assert!(ops.flag_execute(&proposal).is_err());
    let proposal = ops.flag_preview(action).unwrap();
    let lock = repo.git_dir.join("index.lock");
    fs::write(&lock, b"held lock").unwrap();
    assert!(ops.flag_execute(&proposal).is_err());
    assert_eq!(fs::read(&lock).unwrap(), b"held lock");
    fs::remove_file(&lock).unwrap();
    ops.flag_execute(&proposal).unwrap();
    assert!(ops.index_flags().unwrap().entries.is_empty());
    assert_eq!(primary_index, index(&s));
    assert!(!lock.exists());
    assert!(!repo.git_dir.join("index.lock.lock").exists());
}

#[test]
fn actual_sparse_checkout_and_split_index_are_inspectable_but_not_writable() {
    let s = Sandbox::new();
    for dir in ["inside", "outside"] {
        fs::create_dir(s.root.join(dir)).unwrap();
        s.seed(&format!("{dir}/data"), b"data");
    }
    s.git(&["sparse-checkout", "set", "--cone", "inside"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let initial = index(&s);
    let flags = ops.index_flags().unwrap();
    assert!(flags.blocked.is_some());
    assert!(!flags.entries.is_empty());
    assert!(
        ops.flag_preview(FlagAction::Restore(flags.entries[0].clone()))
            .is_err()
    );
    assert_eq!(initial, index(&s));
    s.git(&["sparse-checkout", "disable"]);
    s.git(&["update-index", "--assume-unchanged", "--", "inside/data"]);
    s.git(&["update-index", "--split-index"]);
    let initial = index(&s);
    let flags = ops.index_flags().unwrap();
    assert!(flags.blocked.is_some());
    assert!(
        ops.flag_preview(FlagAction::Restore(flags.entries[0].clone()))
            .is_err()
    );
    assert_eq!(initial, index(&s));
}

#[test]
fn unrelated_unmerged_stages_and_late_index_changes_block_writes() {
    let s = Sandbox::new();
    s.seed("protected", b"kept");
    s.seed("shared", b"base");
    let base = s.open().head.unwrap();
    s.git(&["switch", "-c", "topic"]);
    s.seed("shared", b"theirs");
    s.git(&["switch", "main"]);
    s.seed("shared", b"ours");
    s.git(&["update-index", "--assume-unchanged", "--", "protected"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let action = FlagAction::Restore(ops.index_flags().unwrap().entries.remove(0));
    let proposal = ops.flag_preview(action.clone()).unwrap();
    s.git(&["update-index", "--assume-unchanged", "--", "shared"]);
    let changed = index(&s);
    assert!(ops.flag_execute(&proposal).is_err());
    assert_eq!(changed, index(&s));
    s.git(&["update-index", "--no-assume-unchanged", "--", "shared"]);
    s.git(&["read-tree", "-m", &base, "main", "topic"]);
    let conflicted = index(&s);
    assert!(ops.index_flags().unwrap().blocked.is_some());
    assert!(ops.flag_preview(action).is_err());
    assert_eq!(conflicted, index(&s));
}

#[test]
fn changed_hidden_file_hardlinks_and_external_locks_fail_closed() {
    let s = Sandbox::new();
    s.seed("a", b"base");
    s.git(&["update-index", "--assume-unchanged", "--", "a"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let row = ops.index_flags().unwrap().entries.remove(0);
    let action = FlagAction::Restore(row.clone());
    let before = index(&s);
    let plan = ops.flag_preview(action.clone()).unwrap();
    s.write("a", b"same");
    assert!(ops.flag_execute(&plan).is_err());
    let alias = s.base.join("hardlink");
    fs::hard_link(s.root.join("a"), &alias).unwrap();
    assert!(ops.review_flag(&row).is_err());
    assert!(ops.flag_preview(action.clone()).is_err());
    fs::remove_file(&alias).unwrap();
    let plan = ops.flag_preview(action.clone()).unwrap();
    let lock = repo.git_dir.join("index.lock.lock");
    fs::write(&lock, b"external").unwrap();
    assert!(ops.flag_execute(&plan).is_err());
    assert_eq!(fs::read(&lock).unwrap(), b"external");
    assert!(!repo.git_dir.join("index.lock").exists());
    assert_eq!(before, index(&s));
}
