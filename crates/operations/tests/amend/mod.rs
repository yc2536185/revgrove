use super::{CancelToken, ErrorKind, Operations, Sandbox, fs};

#[test]
fn amend_preserves_parents_author_and_worktree_and_uses_only_the_previewed_index() {
    let s = Sandbox::new();
    s.seed("file", b"first\n");
    s.write("file", b"second\n");
    s.git(&["add", "file"]);
    s.git(&[
        "commit",
        "--author=Primary Author <primary@example.invalid>",
        "-m",
        "原文",
        "-m",
        "多行\n说明",
    ]);
    let parent = s.git(&["rev-parse", "HEAD^"]);
    let author = s.git(&["log", "-1", "--format=%an <%ae> %at"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    s.write("file", b"stage only\n");
    s.git(&["add", "file"]);
    s.write("file", b"still working\n");
    let plan = ops.amend_preview().unwrap();
    assert_eq!(plan.head(), repo.head.as_deref().unwrap());
    assert_eq!(plan.original_message(), "原文\n\n多行\n说明\n");
    assert!(plan.summary().contains("不会自动推送"));
    assert_eq!(s.open(), repo);
    ops.amend_execute(&plan, "--新说明\n\n#正文\n").unwrap();
    assert_eq!(s.git(&["show", "HEAD:file"]), b"stage only\n");
    assert_eq!(
        s.git(&["show", "--format=%B", "--no-patch", "-z"]),
        "--新说明\n\n#正文\n\0".as_bytes()
    );
    assert_eq!(fs::read(s.root.join("file")).unwrap(), b"still working\n");
    assert_eq!(s.git(&["rev-parse", "HEAD^"]), parent);
    assert_eq!(s.git(&["log", "-1", "--format=%an <%ae> %at"]), author);
    assert!(ops.amend_execute(&plan, "duplicate").is_err());
}

#[test]
fn message_only_rewrite_warns_about_published_commits_and_never_pushes() {
    let s = Sandbox::new();
    s.seed("a", b"base");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let stale = ops.amend_preview().unwrap();
    s.local_remote();
    let remote = s.server_id();
    assert!(ops.amend_execute(&stale, "stale").is_err());
    let plan = ops.amend_preview().unwrap();
    assert!(plan.summary().contains("历史分叉"));
    ops.amend_execute(&plan, "local only\n").unwrap();
    assert_ne!(s.git(&["rev-parse", "HEAD"]), remote);
    assert_eq!(s.server_id(), remote);
    assert_eq!(s.git(&["rev-list", "--count", "HEAD"]), b"1\n");
}

#[test]
fn amend_rejects_unborn_busy_cancelled_and_stale_staged_state() {
    let s = Sandbox::new();
    assert!(
        Operations::new(&s.open(), &s.token)
            .amend_preview()
            .is_err()
    );
    s.seed("a", b"base");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    s.write("a", b"one");
    s.git(&["add", "a"]);
    let plan = ops.amend_preview().unwrap();
    assert!(ops.amend_execute(&plan, " \n").is_err());
    assert!(ops.amend_execute(&plan, "a\0b").is_err());
    let cancel = CancelToken::new();
    cancel.cancel();
    assert_eq!(
        Operations::new(&repo, &cancel)
            .amend_execute(&plan, "bad")
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    let busy = repo.git_dir.join("MERGE_HEAD");
    fs::write(&busy, repo.head.as_deref().unwrap()).unwrap();
    assert!(ops.amend_execute(&plan, "merge").is_err());
    fs::remove_file(&busy).unwrap();
    s.write("a", b"two");
    s.git(&["add", "a"]);
    assert!(ops.amend_execute(&plan, "changed same status").is_err());
    assert_eq!(s.index("a"), b"two");
    assert_eq!(s.open(), repo);
}
