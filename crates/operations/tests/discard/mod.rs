mod lines;

use super::{CancelToken, Git, Operations, Sandbox, fs};

#[test]
fn undoing_a_tracked_deletion_cannot_remove_an_identical_replacement() {
    let s = Sandbox::new();
    s.seed("deleted", b"tracked");
    fs::remove_file(s.root.join("deleted")).unwrap();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let plan = ops.discard_files_preview(&[s.change("deleted")]).unwrap();
    let point = ops
        .discard_execute(&plan, &s.base.join("recovery"))
        .unwrap();
    assert!(point.directory().join("created.bin").is_file());
    fs::rename(s.root.join("deleted"), s.base.join("saved")).unwrap();
    s.write("deleted", b"tracked");
    assert!(ops.recovery_preview(point.directory()).is_err());
    assert_eq!(fs::read(s.root.join("deleted")).unwrap(), b"tracked");
}

#[test]
#[cfg(windows)]
fn a_sharing_violation_on_the_second_file_leaves_the_first_untouched() {
    use std::os::windows::fs::OpenOptionsExt;
    let s = Sandbox::new();
    s.seed("a", b"base-a");
    s.seed("b", b"base-b");
    s.write("a", b"first");
    s.write("b", b"second");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let plan = ops
        .discard_files_preview(&repo.status(&s.token).unwrap())
        .unwrap();
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(s.root.join("b"))
        .unwrap();
    assert!(
        ops.discard_execute(&plan, &s.base.join("recovery"))
            .is_err()
    );
    drop(lock);
    assert_eq!(fs::read(s.root.join("a")).unwrap(), b"first");
    assert_eq!(fs::read(s.root.join("b")).unwrap(), b"second");
}

#[test]
fn multi_file_round_trip_restores_exact_bytes_and_deletions_after_reopening() {
    let s = Sandbox::new();
    let binary = "测试 文件.bin";
    s.seed("file", b"base\n");
    s.seed(binary, b"\0binary content\xff");
    s.seed("deleted", b"deleted in worktree");
    s.write("file", b"staged\r\n");
    s.git(&["add", "file"]);
    let working = b"\xffworking\r\nno final newline";
    let raw = b"binary\xff\0\x00\x02\r\n\x88";
    s.write("file", working);
    s.write(binary, raw);
    fs::remove_file(s.root.join("deleted")).unwrap();
    s.write("unrelated", b"not selected");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let before = ops.index_snapshot().unwrap();
    let selected = repo
        .status(&s.token)
        .unwrap()
        .into_iter()
        .filter(|c| !c.is_untracked())
        .collect::<Vec<_>>();
    let plan = ops.discard_files_preview(&selected).unwrap();
    assert_eq!(plan.affected().len(), 3);
    assert!(plan.summary().contains("暂存区"));
    assert_eq!(fs::read(s.root.join(binary)).unwrap(), raw);
    assert!(!s.root.join("deleted").exists());
    let root = s.base.join("本地数据/recovery");
    let point = ops.discard_execute(&plan, &root).unwrap();
    assert!(point.directory().starts_with(&root));
    assert!(point.directory().join("contents.bin").is_file());
    assert_eq!(
        fs::read(s.root.join(binary)).unwrap(),
        b"\0binary content\xff"
    );
    assert_eq!(fs::read(s.root.join("file")).unwrap(), b"staged\r\n");
    assert_eq!(
        fs::read(s.root.join("deleted")).unwrap(),
        b"deleted in worktree"
    );
    assert_eq!(ops.index_snapshot().unwrap(), before);
    assert!(ops.discard_execute(&plan, &root).is_err());

    let reopened = s.open();
    let current = Operations::new(&reopened, &s.token);
    let undo = current.recovery_preview(point.directory()).unwrap();
    assert_eq!(undo.affected(), plan.affected());
    assert!(undo.summary().contains("缺失"));
    current.recovery_execute(&undo).unwrap();
    assert_eq!(fs::read(s.root.join(binary)).unwrap(), raw);
    assert_eq!(fs::read(s.root.join("file")).unwrap(), working);
    assert!(!s.root.join("deleted").exists());
    assert_eq!(fs::read(s.root.join("unrelated")).unwrap(), b"not selected");
    assert_eq!(current.index_snapshot().unwrap(), before);
    assert!(current.recovery_execute(&undo).is_err());
}

#[test]
fn ignored_untracked_hardlinked_and_staged_only_inputs_cannot_be_discarded() {
    let s = Sandbox::new();
    s.seed(".gitignore", b"ignored\n");
    s.seed("file", b"base");
    s.write("file", b"working");
    s.write("other", b"untracked");
    s.write("ignored", b"must survive");
    s.write("staged", b"staged");
    s.git(&["add", "staged"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let change = s.change("file");
    assert!(ops.discard_files_preview(&[]).is_err());
    assert!(
        ops.discard_files_preview(&[change.clone(), s.change("other")])
            .is_err()
    );
    assert!(ops.discard_files_preview(&[s.change("staged")]).is_err());
    let mut forged = change.clone();
    for name in ["../outside", ".git/config", "ignored"] {
        forged.path = name.into();
        assert!(ops.discard_files_preview(&[forged.clone()]).is_err());
    }
    fs::hard_link(s.root.join("file"), s.base.join("alias")).unwrap();
    assert!(ops.discard_files_preview(&[change]).is_err());
    assert_eq!(fs::read(s.base.join("alias")).unwrap(), b"working");
    assert_eq!(fs::read(s.root.join("ignored")).unwrap(), b"must survive");
    assert_eq!(fs::read(s.root.join("other")).unwrap(), b"untracked");
}

#[test]
fn storage_must_be_external_and_available_before_any_file_change() {
    let s = Sandbox::new();
    s.seed("a", b"original");
    s.write("a", b"changed");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let linked = s.base.join("another");
    ops.worktree_add(&linked, "").unwrap();
    let plan = ops.discard_files_preview(&[s.change("a")]).unwrap();
    let unavailable = s.base.join("not a directory");
    fs::write(&unavailable, b"occupied").unwrap();
    for invalid in [
        s.root.join("backup"),
        repo.git_dir.join("backup"),
        linked.join("backup"),
        unavailable,
        "relative-path".into(),
    ] {
        assert!(ops.discard_execute(&plan, &invalid).is_err());
        assert_eq!(fs::read(s.root.join("a")).unwrap(), b"changed");
    }
    assert!(!s.root.join("backup").exists());
    assert!(!linked.join("backup").exists());
    let cancelled = CancelToken::new();
    cancelled.cancel();
    let root = s.base.join("recovery");
    assert!(
        Operations::new(&repo, &cancelled)
            .discard_execute(&plan, &root)
            .is_err()
    );
    s.write("a", b"altered");
    assert!(ops.discard_execute(&plan, &root).is_err());
    assert!(!root.exists());
    assert_eq!(fs::read(s.root.join("a")).unwrap(), b"altered");
}

#[test]
fn recovery_rejects_another_checkout_tampered_payloads_and_post_discard_edits() {
    let s = Sandbox::new();
    s.seed("a", b"base");
    s.write("a", b"before");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let linked = s.base.join("linked");
    ops.worktree_add(&linked, "").unwrap();
    let plan = ops.discard_files_preview(&[s.change("a")]).unwrap();
    let point = ops
        .discard_execute(&plan, &s.base.join("recovery"))
        .unwrap();
    let other = Git::default().open(&linked, &s.token).unwrap();
    assert!(
        Operations::new(&other, &s.token)
            .recovery_preview(point.directory())
            .is_err()
    );
    let restore = ops.recovery_preview(point.directory()).unwrap();
    s.write("a", b"user edit");
    assert!(ops.recovery_execute(&restore).is_err());
    assert_eq!(fs::read(s.root.join("a")).unwrap(), b"user edit");
    s.write("a", b"base");
    fs::rename(s.root.join("a"), s.base.join("replaced")).unwrap();
    s.write("a", b"base");
    assert!(
        ops.recovery_preview(point.directory()).is_err(),
        "same bytes, different file ID"
    );
    fs::remove_file(s.root.join("a")).unwrap();
    fs::rename(s.base.join("replaced"), s.root.join("a")).unwrap();
    let data = point.directory().join("contents.bin");
    let mut content = fs::read(&data).unwrap();
    *content.last_mut().unwrap() ^= 1;
    fs::write(data, content).unwrap();
    assert!(ops.recovery_preview(point.directory()).is_err());
    assert_eq!(fs::read(s.root.join("a")).unwrap(), b"base");
}

#[test]
fn whole_file_checkout_respects_git_crlf_rules_and_refuses_external_smudge_filters() {
    let s = Sandbox::new();
    s.seed(
        ".gitattributes",
        b"*.txt text eol=crlf\nprotected filter=fixture\n",
    );
    s.seed("normal.txt", b"line1\nline2\n");
    s.seed("protected", b"safe");
    s.git(&[
        "config",
        "filter.fixture.smudge",
        "echo ran > smudge-marker; cat",
    ]);
    let mixed = b"changed\nsecond\r\nlast";
    s.write("normal.txt", mixed);
    s.write("protected", b"custom");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    assert!(ops.discard_files_preview(&[s.change("protected")]).is_err());
    assert!(!s.root.join("smudge-marker").exists());
    let plan = ops
        .discard_files_preview(&[s.change("normal.txt")])
        .unwrap();
    let point = ops
        .discard_execute(&plan, &s.base.join("recovery"))
        .unwrap();
    assert_eq!(
        fs::read(s.root.join("normal.txt")).unwrap(),
        b"line1\r\nline2\r\n"
    );
    assert_eq!(s.index("normal.txt"), b"line1\nline2\n");
    let restore = ops.recovery_preview(point.directory()).unwrap();
    ops.recovery_execute(&restore).unwrap();
    assert_eq!(fs::read(s.root.join("normal.txt")).unwrap(), mixed);
    assert!(!s.root.join("smudge-marker").exists());
    assert_eq!(fs::read(s.root.join("protected")).unwrap(), b"custom");
}
