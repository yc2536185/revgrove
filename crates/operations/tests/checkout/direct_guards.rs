use super::{CancelToken, ErrorKind, Operations, Sandbox, fs, topic};
use revgrove_operations::{CheckoutOutcome, CheckoutStage};
use std::sync::atomic::{AtomicBool, Ordering};

#[test]
fn a_failed_post_checkout_hook_never_returns_a_preview_or_triggers_another_write() {
    let s = Sandbox::new();
    let target = topic(&s);
    let repo = s.open();
    let hooks = repo.git_dir.join("no-hooks");
    fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("post-checkout");
    fs::write(
        &hook,
        b"#!/bin/sh\necho called >> .git/hook-calls\nexit 1\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let error = Operations::new(&repo, &s.token)
        .checkout_local_direct("source", &target)
        .unwrap_err();
    assert!(error.message.contains("刷新核对"));
    assert_eq!(s.open().branch.as_deref(), Some("source"));
    assert_eq!(s.open().head.as_deref(), Some(target.as_str()));
    assert_eq!(s.index("tracked"), b"new");
    assert_eq!(
        fs::read_to_string(repo.git_dir.join("hook-calls"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

#[test]
fn compact_index_stream_must_reject_hidden_flags_anywhere_and_unmerged_rows() {
    let s = Sandbox::new();
    let target = topic(&s);
    let repo = s.open();
    for flag in ["assume-unchanged", "skip-worktree"] {
        s.git(&["update-index", &format!("--{flag}"), "--", "unrelated"]);
        assert!(repo.checkout_index_count(&s.token).is_err());
        assert!(
            Operations::new(&repo, &s.token)
                .checkout_local_direct("source", &target)
                .is_err()
        );
        s.git(&["update-index", &format!("--no-{flag}"), "--", "unrelated"]);
        assert_eq!(s.open(), repo);
    }
    s.seed("tracked", b"conflicting change");
    let now = s.open();
    s.git(&["read-tree", "-m", "HEAD^", "HEAD", &target]);
    let conflicts = s.git(&["ls-files", "-u"]);
    assert!(!conflicts.is_empty());
    assert!(now.checkout_index_count(&s.token).is_err());
    assert!(
        Operations::new(&now, &s.token)
            .checkout_local_direct("source", &target)
            .is_err()
    );
    assert_eq!(s.git(&["ls-files", "-u"]), conflicts);
    assert_eq!(s.open(), now);
}

#[test]
fn late_ignored_files_are_not_replaced_even_after_preflight() {
    let s = Sandbox::new();
    let target = topic(&s);
    let repo = s.open();
    for when in [CheckoutStage::Recheck, CheckoutStage::Switching] {
        let injected = AtomicBool::new(false);
        let result = Operations::new(&repo, &s.token)
            .with_checkout_progress(&|p| {
                if p.stage == when && !injected.swap(true, Ordering::SeqCst) {
                    s.write("generated", b"my ignored file");
                }
            })
            .checkout_local_direct("source", &target);
        assert!(injected.into_inner());
        assert!(result.is_err(), "{when:?}: {result:?}");
        assert_eq!(s.open(), repo);
        assert_eq!(s.index("tracked"), b"old");
        assert_eq!(
            fs::read(s.root.join("generated")).unwrap(),
            b"my ignored file"
        );
        fs::remove_file(s.root.join("generated")).unwrap();
    }
}

#[test]
fn checkout_never_accepts_an_index_replaced_after_the_two_parallel_queries() {
    let s = Sandbox::new();
    let target = topic(&s);
    let repo = s.open();
    let index = repo.git_dir.join("index");
    let saved = s.base.join("saved-index");
    let replaced = AtomicBool::new(false);
    let result = Operations::new(&repo, &s.token)
        .with_checkout_progress(&|p| {
            if p.stage == CheckoutStage::Index && !replaced.swap(true, Ordering::SeqCst) {
                fs::rename(&index, &saved).unwrap();
                fs::copy(&saved, &index).unwrap();
            }
        })
        .checkout_local_direct("source", &target);
    assert!(replaced.into_inner());
    assert!(result.is_err());
    assert_eq!(s.open(), repo);
    assert_eq!(fs::read(saved).unwrap(), fs::read(index).unwrap());
    assert_eq!(fs::read(s.root.join("tracked")).unwrap(), b"old");
}

#[test]
fn cancel_after_parallel_inspection_does_not_start_a_switch() {
    let s = Sandbox::new();
    let target = topic(&s);
    let repo = s.open();
    let token = CancelToken::new();
    let started_write = AtomicBool::new(false);
    let result = Operations::new(&repo, &token)
        .with_checkout_progress(&|progress| match progress.stage {
            CheckoutStage::Index => token.cancel(),
            CheckoutStage::Switching => started_write.store(true, Ordering::SeqCst),
            _ => {}
        })
        .checkout_local_direct("source", &target);
    assert_eq!(result.unwrap_err().kind, ErrorKind::Cancelled);
    assert!(!started_write.into_inner());
    assert_eq!(s.open(), repo);
    assert_eq!(s.index("tracked"), b"old");
}

#[test]
fn recheck_file_identity_after_hash_and_index_identity_at_the_cancellation_boundary() {
    let s = Sandbox::new();
    let target = topic(&s);
    let repo = s.open();
    let tracked = s.root.join("tracked");
    let result = Operations::new(&repo, &s.token)
        .with_checkout_progress(&|p| {
            if p.stage == CheckoutStage::Hashing && p.done == p.total {
                fs::rename(&tracked, s.base.join("saved")).unwrap();
                s.write("tracked", b"old");
            }
        })
        .checkout_local_direct("source", &target);
    assert!(result.is_err());
    assert_eq!(s.open(), repo);
    assert_eq!(fs::read(s.base.join("saved")).unwrap(), b"old");
    for flag in ["assume-unchanged", "skip-worktree"] {
        let result = Operations::new(&repo, &s.token)
            .with_checkout_progress(&|p| {
                if p.stage == CheckoutStage::Switching {
                    s.git(&["update-index", &format!("--{flag}"), "--", "tracked"]);
                    s.write("tracked", b"changed");
                }
            })
            .checkout_local_direct("source", &target);
        assert!(result.is_err());
        assert_eq!(s.open(), repo);
        assert_eq!(fs::read(&tracked).unwrap(), b"changed");
        s.git(&["update-index", &format!("--no-{flag}"), "--", "tracked"]);
        s.write("tracked", b"old");
    }
}

#[test]
fn same_commit_switch_still_checks_occupancy_idle_markers_and_current_branch() {
    let s = Sandbox::new();
    s.seed("tracked", b"old");
    let repo = s.open();
    let target = repo.head.as_deref().unwrap();
    s.git(&["branch", "same"]);
    let ops = Operations::new(&repo, &s.token);
    assert!(ops.checkout_local_direct("main", target).is_err());
    let other = s.base.join("linked");
    s.git(&["worktree", "add", other.to_str().unwrap(), "same"]);
    assert!(ops.checkout_local_direct("same", target).is_err());
    s.git(&["worktree", "remove", other.to_str().unwrap()]);
    for marker in ["index.lock", "MERGE_HEAD", "CHERRY_PICK_HEAD", "BISECT_LOG"] {
        let path = repo.git_dir.join(marker);
        fs::write(&path, target).unwrap();
        assert!(ops.checkout_local_direct("same", target).is_err());
        fs::remove_file(&path).unwrap();
    }
    let result = ops
        .with_checkout_progress(&|p| {
            if p.stage == CheckoutStage::Finished {
                assert_eq!(p.counts.affected, 0);
                assert_eq!(p.counts.hashed_files, 0);
                assert!(p.counts.commands <= 11);
            }
        })
        .checkout_local_direct("same", target)
        .unwrap();
    assert!(matches!(result, CheckoutOutcome::Switched(_)));
    assert_eq!(s.open().branch.as_deref(), Some("same"));
    assert_eq!(s.open().head.as_deref(), Some(target));
}

#[test]
fn detached_head_needs_review_and_an_unretained_commit_is_refused() {
    let s = Sandbox::new();
    let target = topic(&s);
    s.git(&["switch", "--detach"]);
    let repo = s.open();
    assert!(matches!(
        Operations::new(&repo, &s.token)
            .checkout_local_direct("source", &target)
            .unwrap(),
        CheckoutOutcome::Preview(_)
    ));
    assert_eq!(s.open(), repo);
    s.seed("detached", b"keep this commit");
    let detached = s.open();
    assert!(
        Operations::new(&detached, &s.token)
            .checkout_local_direct("source", &target)
            .is_err()
    );
    assert_eq!(s.open(), detached);
    assert_eq!(s.index("detached"), b"keep this commit");
}

#[test]
fn cancelling_a_queued_checkout_does_not_wait_for_the_writer() {
    let s = Sandbox::new();
    s.seed("tracked", b"old");
    let repo = s.open();
    let target = repo.head.as_deref().unwrap();
    s.git(&["branch", "same"]);
    let (locked, ready) = std::sync::mpsc::channel();
    let (release, finished) = std::sync::mpsc::channel();
    let finished = std::sync::Mutex::new(finished);
    let first = CancelToken::new();
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            Operations::new(&repo, &first)
                .with_checkout_progress(&|p| {
                    if p.stage == CheckoutStage::Identity {
                        locked.send(()).unwrap();
                        finished
                            .lock()
                            .unwrap()
                            .recv_timeout(std::time::Duration::from_secs(10))
                            .unwrap();
                        first.cancel();
                    }
                })
                .checkout_local_direct("same", target)
        });
        ready
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        let queued = CancelToken::new();
        queued.cancel();
        let result = Operations::new(&repo, &queued).checkout_local_direct("same", target);
        release.send(()).unwrap();
        assert_eq!(result.unwrap_err().kind, ErrorKind::Cancelled);
        assert_eq!(
            writer.join().unwrap().unwrap_err().kind,
            ErrorKind::Cancelled
        );
    });
    assert_eq!(s.open(), repo);
}
