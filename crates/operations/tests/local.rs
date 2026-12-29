//! All mutations happen below a fresh per-test directory, never in the
//! source checkout or an existing worktree.
#[path = "amend/mod.rs"]
mod amend;
#[path = "batch/mod.rs"]
mod batch;
#[path = "discard/mod.rs"]
mod discard;
#[path = "index_flags/mod.rs"]
mod index_flags;
#[path = "patch/mod.rs"]
mod patch;
#[cfg(windows)]
#[path = "untracked/mod.rs"]
mod untracked;

#[path = "support/fixture.rs"]
pub mod fixture;
use fixture::Sandbox;
use revgrove_diff::LineKind;
use revgrove_git::{CancelToken, Change, DiffTarget, ErrorKind, Git};
use revgrove_operations::Operations;
use std::{
    fs,
    path::{Path, PathBuf},
};

#[test]
fn stage_unstage_and_commit_use_one_literal_path_and_only_the_index() {
    let s = Sandbox::new();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let file = "--选项 [1].txt";
    s.write(file, b"one\n");
    s.write("--选项 1.txt", b"must not be included\n");
    ops.stage(&s.change(file)).unwrap();
    assert_eq!(s.index(file), b"one\n");
    assert!(s.change("--选项 1.txt").is_untracked());
    ops.unstage(&s.change(file)).unwrap();
    assert!(s.change(file).is_untracked());
    assert_eq!(fs::read(s.root.join(file)).unwrap(), b"one\n");
    ops.stage(&s.change(file)).unwrap();
    s.write(file, b"two\n");
    assert!(ops.commit("  \n").is_err());
    ops.commit("--amend\n\n中文说明").unwrap();
    assert_eq!(
        s.git(&["cat-file", "blob", &format!("HEAD:{file}")]),
        b"one\n"
    );
    assert_eq!(s.git(&["log", "-1", "--format=%s"]), b"--amend\n");
    assert_eq!(fs::read(s.root.join(file)).unwrap(), b"two\n");
    assert!(ops.stage(&s.change(file)).is_err(), "stale HEAD");
    let fresh = s.open();
    let ops = Operations::new(&fresh, &s.token);
    ops.stage(&s.change(file)).unwrap();
    ops.unstage(&s.change(file)).unwrap();
    assert_eq!(s.index(file), b"one\n");
    fs::remove_file(s.root.join(file)).unwrap();
    ops.stage(&s.change(file)).unwrap();
    assert_eq!(s.change(file).index, 'D');
    ops.unstage(&s.change(file)).unwrap();
    assert_eq!(s.index(file), b"one\n");
    assert!(!s.root.join(file).exists());
}

#[test]
fn actual_index_round_trip_with_two_hunks_invalid_utf8_crlf_and_no_final_newline() {
    let s = Sandbox::new();
    let file = "测试 文件.txt";
    let middle = b"unchanged\r\n".repeat(15);
    let data = |first: &[u8], last: &[u8]| [b"top\r\n".as_slice(), first, &middle, last].concat();
    let original = data(b"old\xff\r\n", b"old tail");
    let edited = data(b"new\xfe\r\nextra\r\n", b"new tail");
    s.seed(file, &original);
    s.write(file, &edited);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let (work, staged) = (DiffTarget::Worktree, DiffTarget::Staged);

    let (file_change, doc) = s.preview(file, &work);
    assert_eq!(doc.hunks().len(), 2);
    ops.apply_hunk(&file_change, &work, &doc, 1).unwrap();
    assert_eq!(s.index(file), data(b"old\xff\r\n", b"new tail"));

    let (file_change, doc) = s.preview(file, &work);
    let selection = (0..doc.len())
        .filter(|&i| doc.kind(i).unwrap().is_change())
        .take(2);
    ops.apply_lines(&file_change, &work, &doc, selection)
        .unwrap();
    assert_eq!(s.index(file), data(b"new\xfe\r\n", b"new tail"));

    let (file_change, doc) = s.preview(file, &staged);
    ops.apply_hunk(&file_change, &staged, &doc, 1).unwrap();
    assert_eq!(s.index(file), data(b"new\xfe\r\n", b"old tail"));

    let (file_change, doc) = s.preview(file, &staged);
    ops.apply_lines(&file_change, &staged, &doc, 0..doc.len())
        .unwrap();
    assert_eq!(s.index(file), original);
    assert_eq!(fs::read(s.root.join(file)).unwrap(), edited);
}

#[test]
fn rejects_stale_cross_file_cancelled_and_invalid_writes() {
    let s = Sandbox::new();
    s.seed("a", b"old\n");
    s.seed("b", b"old\n");
    s.write("a", b"new\n");
    s.write("b", b"new\n");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let target = DiffTarget::Worktree;
    let (change, doc) = s.preview("a", &target);
    assert!(ops.apply_hunk(&s.change("b"), &target, &doc, 0).is_err());
    assert!(ops.apply_hunk(&change, &target, &doc, 1).is_err());
    assert!(
        ops.apply_hunk(&change, &DiffTarget::Commit("HEAD".into()), &doc, 0)
            .is_err()
    );
    assert!(ops.apply_lines(&change, &target, &doc, [0]).is_err());
    s.write("a", b"other edit\n");
    assert!(ops.apply_hunk(&change, &target, &doc, 0).is_err());
    let mut forged = change.clone();
    forged.path = PathBuf::from("../outside");
    assert!(ops.stage(&forged).is_err());
    let cancelled = CancelToken::new();
    cancelled.cancel();
    assert_eq!(
        Operations::new(&repo, &cancelled)
            .stage(&change)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    assert_eq!(s.index("a"), b"old\n");
    assert_eq!(s.index("b"), b"old\n");
    assert!(!repo.git_dir.join("index.lock").exists());
}

#[test]
fn branches_and_linked_worktrees_never_guess_or_force() {
    let s = Sandbox::new();
    s.seed("a", b"old\n");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let topic = "试验/分支";
    for name in ["-D", "@{-1}", "foo bar", "ref..name", "a\nb"] {
        assert!(ops.create_branch(name).is_err(), "{name}");
    }
    ops.create_branch(topic).unwrap();
    assert_eq!(s.open().branch.as_deref(), Some("main"));
    assert!(ops.create_branch(topic).is_err());
    assert!(ops.switch_branch("missing").is_err());
    let tree = s.base.join("第二 工作树");
    ops.worktree_add(&tree, topic).unwrap();
    assert_eq!(
        Git::default()
            .open(&tree, &s.token)
            .unwrap()
            .branch
            .as_deref(),
        Some(topic)
    );
    assert!(
        ops.switch_branch(topic).is_err(),
        "branch is already checked out"
    );
    let linked = || {
        repo.worktrees(&s.token)
            .unwrap()
            .into_iter()
            .find(|t| t.branch.as_deref() == Some(topic))
            .unwrap()
    };
    ops.worktree_lock(&linked().path, "测试锁").unwrap();
    assert_eq!(linked().locked.as_deref(), Some("测试锁"));
    ops.worktree_unlock(&linked().path).unwrap();
    assert_eq!(linked().locked, None);
    let detached = s.base.join("detached");
    ops.worktree_add(&detached, "").unwrap();
    assert!(
        Git::default()
            .open(&detached, &s.token)
            .unwrap()
            .branch
            .is_none()
    );
    ops.create_branch("local").unwrap();
    ops.switch_branch("local").unwrap();
    assert_eq!(s.open().branch.as_deref(), Some("local"));
    assert!(ops.switch_branch("main").is_err(), "stale branch");
}

#[test]
fn undo_a_staged_rename_restores_both_index_paths_only() {
    let s = Sandbox::new();
    s.seed("old.txt", b"old\n");
    s.git(&["mv", "old.txt", "new.txt"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let change = s.change("new.txt");
    assert_eq!(change.index, 'R');
    ops.unstage(&change).unwrap();
    assert_eq!(s.index("old.txt"), b"old\n");
    assert!(s.change("new.txt").is_untracked());
    assert_eq!(s.change("old.txt").worktree, 'D');
    assert!(s.root.join("new.txt").exists());
    assert!(!s.root.join("old.txt").exists());
}

#[test]
fn binary_files_are_whole_file_only() {
    let s = Sandbox::new();
    s.seed("bin", b"a\0b");
    s.write("bin", b"a\0c");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let (change, doc) = s.preview("bin", &DiffTarget::Worktree);
    assert!(doc.is_binary());
    assert_eq!(doc.kind(doc.len() - 1), Some(LineKind::Binary));
    assert!(
        ops.apply_lines(&change, &DiffTarget::Worktree, &doc, 0..doc.len())
            .is_err()
    );
    ops.stage(&change).unwrap();
    assert_eq!(s.index("bin"), b"a\0c");
}

#[test]
fn concurrent_writes_recheck_status_after_the_first_write() {
    let s = Sandbox::new();
    s.seed("file", b"first");
    s.write("file", b"second");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let change = s.change("file");
    let (a, b) = std::thread::scope(|scope| {
        let a = scope.spawn(|| ops.stage(&change));
        let b = scope.spawn(|| ops.stage(&change));
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_ne!(a.is_ok(), b.is_ok());
    assert_eq!(a.err().or(b.err()).unwrap().kind, ErrorKind::InvalidInput);
    assert_eq!(s.index("file"), b"second");
    assert!(!repo.git_dir.join("index.lock").exists());
}

#[test]
fn switching_preserves_uncommitted_and_ignored_files() {
    let s = Sandbox::new();
    s.seed("tracked", b"base");
    s.git(&["switch", "-q", "-c", "topic"]);
    s.seed("tracked", b"other");
    s.seed("generated", b"tracked on topic");
    s.git(&["switch", "-q", "main"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    s.write("tracked", b"pending edits");
    assert!(ops.switch_branch("topic").is_err());
    assert_eq!(fs::read(s.root.join("tracked")).unwrap(), b"pending edits");

    s.write("tracked", b"base");
    s.write(".gitignore", b"generated\n");
    s.write("generated", b"local build");
    assert!(ops.switch_branch("topic").is_err());
    assert_eq!(fs::read(s.root.join("generated")).unwrap(), b"local build");
    assert_eq!(s.open().branch.as_deref(), Some("main"));
}

#[test]
fn stash_only_tracked_changes_and_preserve_the_staged_snapshot() {
    let s = Sandbox::new();
    s.seed("tracked", b"base");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    s.write("tracked", b"staged");
    ops.stage(&s.change("tracked")).unwrap();
    s.write("tracked", b"new edits");
    s.write("unknown", b"outside stash");
    ops.stash("--all 中文").unwrap();
    assert_eq!(s.index("tracked"), b"base");
    assert_eq!(fs::read(s.root.join("tracked")).unwrap(), b"base");
    assert_eq!(fs::read(s.root.join("unknown")).unwrap(), b"outside stash");
    assert_eq!(s.git(&["cat-file", "blob", "stash:tracked"]), b"new edits");
    assert_eq!(s.git(&["cat-file", "blob", "stash^2:tracked"]), b"staged");
    assert!(ops.stash("").is_err());
}

#[test]
fn local_bare_fetch_push_and_pull_respect_the_differently_named_upstream() {
    let s = Sandbox::new();
    s.seed("base", b"base\n");
    let old = s.open();
    let ops = Operations::new(&old, &s.token);
    assert!(ops.fetch().is_err(), "no configured remote");
    s.local_remote();
    ops.fetch().unwrap();
    assert!(ops.push().is_err(), "no upstream");
    assert!(ops.pull_ff_only().is_err(), "no upstream");
    s.git(&["branch", "--set-upstream-to=origin/server", "main"]);
    s.seed("local", b"local\n");
    assert!(ops.push().is_err(), "stale HEAD");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    s.git(&[
        "config",
        "--local",
        "remote.origin.push",
        "+refs/heads/*:refs/heads/*",
    ]);
    ops.push().unwrap();
    assert_eq!(s.server_id(), s.git(&["rev-parse", "HEAD"]));
    assert_eq!(
        s.git(&[
            "--git-dir=../bare.git",
            "for-each-ref",
            "--format=%(refname)",
            "refs/heads/"
        ]),
        b"refs/heads/server\n"
    );
    s.advance_remote();
    ops.fetch().unwrap();
    assert_eq!(
        s.server_id(),
        s.git(&["rev-parse", "refs/remotes/origin/server"])
    );
    assert_ne!(s.server_id(), s.git(&["rev-parse", "HEAD"]));
    s.write("local", b"dirty\n");
    assert!(ops.pull_ff_only().is_err());
    assert_eq!(fs::read(s.root.join("local")).unwrap(), b"dirty\n");
    s.write("local", b"local\n");
    ops.pull_ff_only().unwrap();
    assert_eq!(s.server_id(), s.git(&["rev-parse", "HEAD"]));
    assert_eq!(fs::read(s.root.join("remote.txt")).unwrap(), b"peer\n");
}

#[test]
fn divergence_mirror_and_multiple_destinations_fail_without_publishing() {
    let s = Sandbox::new();
    s.seed("base", b"base\n");
    s.local_remote();
    s.git(&["branch", "--set-upstream-to=origin/server", "main"]);
    s.advance_remote();
    s.seed("local", b"local\n");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let server = s.server_id();
    let local = s.git(&["rev-parse", "HEAD"]);
    assert_ne!(local, server);
    assert!(ops.push().is_err());
    assert_eq!(s.server_id(), server);
    assert!(ops.pull_ff_only().is_err());
    assert_eq!(s.git(&["rev-parse", "HEAD"]), local);
    assert!(!repo.git_dir.join("MERGE_HEAD").exists());
    assert!(repo.status(&s.token).unwrap().is_empty());

    s.git(&["config", "--local", "remote.origin.mirror", "true"]);
    assert_eq!(ops.push().unwrap_err().kind, ErrorKind::InvalidInput);
    s.git(&["config", "--local", "remote.origin.mirror", "false"]);
    s.git(&[
        "remote",
        "set-url",
        "--add",
        "--push",
        "origin",
        "../bare.git",
    ]);
    s.git(&[
        "remote",
        "set-url",
        "--add",
        "--push",
        "origin",
        "../second.git",
    ]);
    assert_eq!(ops.push().unwrap_err().kind, ErrorKind::InvalidInput);
    assert_eq!(s.server_id(), server);
}

#[test]
fn signoff_requires_the_reviewed_index_and_is_not_used_by_the_next_commit() {
    let s = Sandbox::new();
    s.seed("a", b"base\n");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    s.write("a", b"first\n");
    s.git(&["add", "a"]);
    let before = ops.index_snapshot().unwrap();
    s.write("a", b"other\n");
    s.git(&["add", "a"]);
    assert_eq!(
        ops.commit_with_signoff("stale", &before).unwrap_err().kind,
        ErrorKind::InvalidInput
    );
    assert_eq!(s.open().head, repo.head);
    let approved = ops.index_snapshot().unwrap();
    s.write("a", b"editor\n");
    ops.commit_with_signoff("feat: 中文\n\n说明", &approved)
        .unwrap();
    let message = String::from_utf8(s.git(&["show", "-s", "--format=%B", "HEAD"])).unwrap();
    assert_eq!(
        message.trim_end(),
        "feat: 中文\n\n说明\n\nSigned-off-by: RevGrove test <test@example.invalid>"
    );
    assert_eq!(s.git(&["cat-file", "blob", "HEAD:a"]), b"other\n");
    assert_eq!(fs::read(s.root.join("a")).unwrap(), b"editor\n");
    s.git(&["add", "a"]);
    let current = s.open();
    let ops = Operations::new(&current, &s.token);
    ops.commit_checked("ordinary", &ops.index_snapshot().unwrap())
        .unwrap();
    assert_eq!(
        String::from_utf8(s.git(&["show", "-s", "--format=%B", "HEAD"]))
            .unwrap()
            .trim_end(),
        "ordinary"
    );
}

#[test]
fn preview_rejects_same_status_with_different_staged_bytes() {
    let s = Sandbox::new();
    s.seed("a", b"base\n");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    s.write("a", b"first\n");
    s.git(&["add", "--", "a"]);
    let (shown, snapshot) = ops.status_snapshot().unwrap();
    s.write("a", b"second\n");
    s.git(&["add", "--", "a"]);
    let (current, next) = ops.status_snapshot().unwrap();
    assert_eq!(shown, current);
    assert_ne!(snapshot, next);
    assert_eq!(
        ops.commit_checked("stale", &snapshot).unwrap_err().kind,
        ErrorKind::InvalidInput
    );
    assert_eq!(s.open().head, repo.head);
    s.write("a", b"working tree only\n");
    assert_eq!(ops.index_snapshot().unwrap(), next);
    ops.commit_checked("confirmed", &next).unwrap();
    assert_eq!(s.git(&["cat-file", "blob", "HEAD:a"]), b"second\n");
    assert_eq!(fs::read(s.root.join("a")).unwrap(), b"working tree only\n");
}

#[test]
fn normal_commit_does_not_finish_in_progress_git_operations() {
    let s = Sandbox::new();
    s.seed("a", b"base\n");
    s.write("a", b"ready\n");
    s.git(&["add", "a"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let snapshot = ops.index_snapshot().unwrap();
    for name in [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "index.lock",
    ] {
        let path = repo.git_dir.join(name);
        fs::write(&path, format!("{}\n", repo.head.as_deref().unwrap())).unwrap();
        assert_eq!(
            ops.commit("ordinary").unwrap_err().kind,
            ErrorKind::InvalidInput
        );
        fs::remove_file(path).unwrap();
    }
    for name in ["rebase-merge", "rebase-apply", "sequencer"] {
        let path = repo.git_dir.join(name);
        fs::create_dir(&path).unwrap();
        assert_eq!(
            ops.commit_checked("ordinary", &snapshot).unwrap_err().kind,
            ErrorKind::InvalidInput
        );
        fs::remove_dir(path).unwrap();
    }
    assert_eq!(s.open().head, repo.head);
    assert_eq!(ops.index_snapshot().unwrap(), snapshot);
}

#[test]
fn reject_replaced_directories_and_shadowed_untracked_paths() {
    let s = Sandbox::new();
    s.seed("a", b"base\n");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    assert!(ops.worktree_add(&repo.git_dir.join("another"), "").is_err());
    assert!(!repo.git_dir.join("another").exists());
    s.git(&["rm", "--cached", "--", "a"]);
    s.write("a", b"untracked replacement\n");
    assert!(ops.stash("must not overwrite").is_err());
    assert_eq!(
        fs::read(s.root.join("a")).unwrap(),
        b"untracked replacement\n"
    );
    fs::remove_file(s.root.join("a")).unwrap();
    fs::create_dir(s.root.join("a")).unwrap();
    s.write("a/child", b"keep separate\n");
    s.git(&["add", "--", "a/child"]);
    let selected = s.change("a");
    assert_eq!(selected.index, 'D');
    assert!(ops.unstage(&selected).is_err());
    assert_eq!(s.index("a/child"), b"keep separate\n");
    assert!(ops.stash("also unsafe").is_err());
}

#[test]
fn checked_push_binds_remote_branch_and_url_and_does_not_leak_secrets() {
    let s = Sandbox::new();
    s.seed("a", b"base\n");
    s.local_remote();
    s.git(&["branch", "--set-upstream-to=origin/server", "main"]);
    s.seed("b", b"second\n");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let target = ops.push_target().unwrap();
    assert!(target.label().contains("origin/server"));
    let before = s.server_id();
    s.git(&["config", "--local", "branch.main.merge", "refs/heads/other"]);
    assert_eq!(
        ops.push_checked(&target).unwrap_err().kind,
        ErrorKind::InvalidInput
    );
    s.git(&[
        "config",
        "--local",
        "branch.main.merge",
        "refs/heads/server",
    ]);
    // This URL is only used for a local config read. The fixture permits
    // file transport only, and stale targets must fail before running push.
    s.git(&[
        "config",
        "--local",
        "remote.origin.pushurl",
        "https://user:SECRET@example.invalid/private/repo?token=HIDDEN",
    ]);
    let other = ops.push_target().unwrap();
    let label = format!("{} {other:?}", other.label());
    assert!(label.contains("example.invalid"));
    for secret in ["user", "SECRET", "private", "HIDDEN"] {
        assert!(!label.contains(secret));
    }
    let error = ops.push_checked(&target).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidInput);
    assert!(!error.message.contains("SECRET"));
    assert_eq!(s.server_id(), before);
    s.git(&[
        "config",
        "--local",
        "remote.origin.pushurl",
        "../no-such-SECRET.git",
    ]);
    let unavailable = ops.push_target().unwrap();
    let error = ops.push_checked(&unavailable).unwrap_err();
    assert!(!format!("{error:?}").contains("SECRET"));
    s.git(&["config", "--local", "--unset", "remote.origin.pushurl"]);
    ops.push_checked(&target).unwrap();
    assert_eq!(s.server_id(), s.git(&["rev-parse", "HEAD"]));
}

#[test]
fn previews_do_not_run_clean_filters_and_commits_obey_native_hooks() {
    let s = Sandbox::new();
    s.seed("a", b"base\n");
    s.local_remote();
    s.git(&["branch", "--set-upstream-to=origin/server", "main"]);
    s.write("a", b"stage\n");
    s.git(&["add", "a"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    s.write(".gitattributes", b"a filter=fixture\n");
    s.git(&[
        "config",
        "--local",
        "filter.fixture.clean",
        "echo ran > clean-marker; cat",
    ]);
    s.write("a", b"worktree\n");
    let _ = ops.push_target().unwrap();
    let _ = ops.index_snapshot().unwrap();
    assert!(!s.root.join("clean-marker").exists());
    // Status can conclude the size changed without reading file content.
    // Use a command that must actually pass the file through its filter.
    s.git(&["hash-object", "--path=a", "--", "a"]);
    assert!(
        s.root.join("clean-marker").exists(),
        "fixture filter was not active"
    );

    fs::create_dir(s.root.join("hooks")).unwrap();
    s.write("hooks/pre-commit", b"#!/bin/sh\necho stopped >&2\nexit 1\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            s.root.join("hooks/pre-commit"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }
    s.git(&["config", "--local", "core.hooksPath", "hooks"]);
    assert!(ops.commit("blocked by local policy").is_err());
    assert_eq!(s.open().head, repo.head);
}

#[cfg(windows)]
#[test]
fn long_windows_path_is_read_and_staged_without_setting_user_or_repo_config() {
    let s = Sandbox::new();
    let path = format!(
        "{}中文 [1] 文件.txt",
        "long-working-copy-directory/".repeat(12)
    );
    let full = s.root.join(&path);
    assert!(full.as_os_str().len() > 300);
    fs::create_dir_all(full.parent().unwrap()).unwrap();
    let config = fs::read(s.root.join(".git/config")).unwrap();
    s.write(&path, b"first\n");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let file = s.change(&path);
    assert!(file.is_untracked());
    assert!(
        !repo
            .diff_change(&DiffTarget::Untracked, &file, &s.token)
            .unwrap()
            .is_empty()
    );
    ops.stage(&file).unwrap();
    assert_eq!(s.index(&path), b"first\n");
    ops.commit("long pathname").unwrap();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    s.write(&path, b"second\n");
    let change = s.change(&path);
    let patch = repo
        .diff_change(&DiffTarget::Worktree, &change, &s.token)
        .unwrap();
    assert!(patch.windows(7).any(|v| v == b"+second"));
    ops.stage(&change).unwrap();
    ops.unstage(&s.change(&path)).unwrap();
    assert_eq!(s.index(&path), b"first\n");
    assert_eq!(fs::read(full).unwrap(), b"second\n");
    assert_eq!(fs::read(s.root.join(".git/config")).unwrap(), config);
}
