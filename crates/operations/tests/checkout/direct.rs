use super::{Action, CancelToken, ErrorKind, Operations, Sandbox, fs, topic};
use revgrove_operations::{CheckoutOutcome, CheckoutProgress, CheckoutStage};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

fn deep_topic(s: &Sandbox, count: usize) -> String {
    fs::create_dir_all(s.root.join("中文 目录/a/b/c")).unwrap();
    for branch in ["main", "next"] {
        if branch == "next" {
            s.git(&["switch", "-c", "next"]);
        }
        for index in 0..count {
            s.write(
                &format!("中文 目录/a/b/c/{index:04}.txt"),
                format!("{branch} {index}\r\n").as_bytes(),
            );
        }
        s.git(&["add", "."]);
        s.git(&["commit", "-qm", branch]);
    }
    let head = s.open().head.unwrap();
    s.git(&["switch", "main"]);
    head
}

#[test]
fn batch_conversion_preserves_every_crlf_byte_with_one_shared_git_process() {
    let s = Sandbox::new();
    s.git(&["config", "core.autocrlf", "true"]);
    const COUNT: usize = 640;
    let target = deep_topic(&s, COUNT);
    let repo = s.open();
    let events = Mutex::new(Vec::new());
    let result = Operations::new(&repo, &s.token)
        .with_checkout_progress(&|p| events.lock().unwrap().push(p))
        .checkout_local_direct("next", &target)
        .unwrap();
    assert!(matches!(result, CheckoutOutcome::Switched(_)));
    let end = *events.lock().unwrap().last().unwrap();
    println!("{}", end.diagnostics());
    assert_eq!(end.counts.directory_checks, 10);
    assert_eq!(end.counts.hashed_files, COUNT);
    assert_eq!(end.counts.converted_files, COUNT);
    assert_eq!(end.counts.conversion_batches, 1);
    assert_eq!(end.counts.hashed_bytes, end.counts.compared_bytes);
    assert!(end.counts.commands <= 16);
    for i in 0..COUNT {
        assert_eq!(
            fs::read(s.root.join(format!("中文 目录/a/b/c/{i:04}.txt"))).unwrap(),
            format!("next {i}\r\n").as_bytes()
        );
    }
    assert_eq!(s.open().head.as_ref(), Some(&target));
    assert_eq!(s.git(&["status", "--porcelain"]), b"");
}

#[test]
fn nul_and_leading_whitespace_do_not_shift_batch_boundaries() {
    let s = Sandbox::new();
    s.seed(".gitattributes", b"*.txt text eol=crlf\n");
    for branch in ["main", "next"] {
        if branch == "next" {
            s.git(&["switch", "-c", "next"]);
        }
        s.write(" with space.txt", format!("{branch}\r\n").as_bytes());
        s.write("binary.txt", format!("{branch}\0blob\r\n").as_bytes());
        s.write("plain.txt", format!("{branch}\r\ntext\r\n").as_bytes());
        s.git(&["add", "."]);
        s.git(&["commit", "-qm", branch]);
    }
    let target = s.open().head.unwrap();
    s.git(&["switch", "main"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    // This normalizes to the same staged LF but is neither the old blob
    // nor the exact bytes of an expected checkout.
    s.write("plain.txt", b"main\ntext\r\n");
    s.git(&["add", "--", "plain.txt"]);
    assert_eq!(s.index("plain.txt"), b"main\ntext\n");
    assert_eq!(s.git(&["status", "--porcelain"]), b"");
    assert!(ops.checkout_local_direct("next", &target).is_err());
    assert_eq!(s.open(), repo);
    assert_eq!(
        fs::read(s.root.join("plain.txt")).unwrap(),
        b"main\ntext\r\n"
    );
    s.write("plain.txt", b"main\r\ntext\r\n");
    s.git(&["add", "--", "plain.txt"]);
    assert!(matches!(
        ops.checkout_local_direct("next", &target).unwrap(),
        CheckoutOutcome::Switched(_)
    ));
    assert_eq!(
        fs::read(s.root.join("binary.txt")).unwrap(),
        b"next\0blob\r\n"
    );
    assert_eq!(
        fs::read(s.root.join(" with space.txt")).unwrap(),
        b"next\r\n"
    );
}

#[test]
fn each_shared_parent_is_independently_checked_once_per_pass() {
    let s = Sandbox::new();
    let target = deep_topic(&s, 64);
    let repo = s.open();
    let events = Mutex::new(Vec::new());
    let result = Operations::new(&repo, &s.token)
        .with_checkout_progress(&|p| events.lock().unwrap().push(p))
        .checkout_local_direct("next", &target)
        .unwrap();
    assert!(matches!(result, CheckoutOutcome::Switched(_)));
    let end = *events.lock().unwrap().last().unwrap();
    println!("{}", end.diagnostics());
    assert_eq!(end.counts.directory_checks, 2 * 5);
    assert_eq!(end.counts.file_checks, 2 * 64);
    assert_eq!(end.counts.affected, 64);
    assert_eq!(end.counts.verified_paths, 64);
    assert_eq!(end.counts.verified_removals, 0);
    assert_eq!(end.counts.index_entries, 64);
    assert_eq!(end.counts.hashed_files, 64);
    assert_eq!(end.counts.converted_files, 0);
    assert!(end.counts.commands <= 15);
    assert_eq!(s.open().head.as_ref(), Some(&target));
    assert_eq!(s.git(&["status", "--porcelain"]), b"");
}

#[test]
fn independent_passes_detect_a_new_nested_repository_and_changed_index() {
    let s = Sandbox::new();
    let target = deep_topic(&s, 3);
    let repo = s.open();
    let marker = s.root.join("中文 目录/a/.git");
    for change_index in [false, true] {
        let injected = AtomicBool::new(false);
        let result = Operations::new(&repo, &s.token)
            .with_checkout_progress(&|p| {
                if p.stage == CheckoutStage::Hashing && !injected.swap(true, Ordering::SeqCst) {
                    if change_index {
                        s.git(&[
                            "update-index",
                            "--assume-unchanged",
                            "--",
                            "中文 目录/a/b/c/0002.txt",
                        ]);
                    } else {
                        fs::create_dir(&marker).unwrap();
                    }
                }
            })
            .checkout_local_direct("next", &target);
        assert!(result.is_err());
        assert!(injected.into_inner());
        assert_eq!(s.open(), repo);
        assert_eq!(
            fs::read(s.root.join("中文 目录/a/b/c/0002.txt")).unwrap(),
            b"main 2\r\n"
        );
        if !change_index {
            fs::remove_dir(&marker).unwrap();
        }
    }
}

#[test]
fn recheck_rejects_late_ref_move_and_new_edits_before_writing() {
    let s = Sandbox::new();
    let target = topic(&s);
    let repo = s.open();
    for move_ref in [true, false] {
        let injected = AtomicBool::new(false);
        let result = Operations::new(&repo, &s.token)
            .with_checkout_progress(&|p| {
                if p.stage == CheckoutStage::Recheck && !injected.swap(true, Ordering::SeqCst) {
                    if move_ref {
                        s.git(&["update-ref", "refs/heads/source", "HEAD", &target]);
                    } else {
                        s.write("tracked", b"local bytes");
                    }
                }
            })
            .checkout_local_direct("source", &target);
        assert!(result.is_err());
        assert!(injected.into_inner());
        assert_eq!(s.open(), repo);
        if move_ref {
            s.git(&["update-ref", "refs/heads/source", &target, "HEAD"]);
        } else {
            assert_eq!(fs::read(s.root.join("tracked")).unwrap(), b"local bytes");
        }
    }
}

#[test]
fn a_single_request_switches_the_exact_displayed_branch_and_commit_offline() {
    use revgrove_git::journal::{Request, Task, session};
    let s = Sandbox::new();
    let target = topic(&s);
    s.git(&["tag", "source", "HEAD"]);
    let repo = s.open();
    let seen = Mutex::new(Vec::new());
    let journal = session();
    let request = Request::new(123, Task::Write);
    let result = request.run(|| {
        Operations::new(&repo, &s.token)
            .with_checkout_progress(&|p| seen.lock().unwrap().push(p))
            .checkout_local_direct("source", &target)
            .unwrap()
    });
    let commands = journal
        .snapshot()
        .1
        .into_iter()
        .filter(|e| e.request == Some(request))
        .collect::<Vec<_>>();
    assert!(matches!(result, CheckoutOutcome::Switched(_)));
    let current = s.open();
    assert_eq!(current.branch.as_deref(), Some("source"));
    assert_eq!(current.head.as_deref(), Some(target.as_str()));
    assert_eq!(s.index("tracked"), b"new");
    assert_eq!(fs::read(s.root.join("tracked")).unwrap(), b"new");
    assert_eq!(s.git(&["status", "--porcelain"]), b"");
    assert!(s.git(&["stash", "list"]).is_empty());
    let events = seen.into_inner().unwrap();
    assert_eq!(events[0].stage, CheckoutStage::Waiting);
    assert_eq!(
        events
            .iter()
            .filter(|p| p.stage == CheckoutStage::Switching)
            .count(),
        1
    );
    assert_eq!(events[events.len() - 2].stage, CheckoutStage::Verify);
    let end = events.last().unwrap();
    assert_eq!(end.stage, CheckoutStage::Finished);
    assert_eq!(end.counts.affected, 3);
    assert_eq!(end.counts.commands, commands.len() as u64);
    for (verb, count) in [
        ("switch", 1),
        ("worktree", 1),
        ("config", 2),
        ("for-each-ref", 2),
        ("check-attr", 2),
        ("hash-object", 1),
    ] {
        assert_eq!(
            commands.iter().filter(|e| e.verb == verb).count(),
            count,
            "{verb}"
        );
    }
    assert!(end.diagnostics().contains(r#""outcome":"switched""#));
    assert!(!end.diagnostics().contains(&target));
    assert!(!end.diagnostics().contains("source"));
}

#[test]
fn stale_clean_ui_can_only_produce_a_preview_after_an_unrelated_local_edit() {
    let s = Sandbox::new();
    let target = topic(&s);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    s.git(&["config", "status.showUntrackedFiles", "no"]);
    fs::create_dir(s.root.join("artifacts")).unwrap();
    s.write("artifacts/output", b"untracked");
    let result = ops.checkout_local_direct("source", &target).unwrap();
    let CheckoutOutcome::Preview(shown) = result else {
        panic!("unexpected write")
    };
    assert_eq!(s.open(), repo);
    assert_eq!(shown.target(), target);
    assert!(shown.has_local_changes());
    s.write("unrelated", b"staged");
    s.git(&["add", "unrelated"]);
    s.write("unrelated", b"unstaged");
    assert!(ops.checkout_execute(&shown).is_err());
    assert_eq!(s.open(), repo);
    let result = ops.checkout_local_direct("source", &target).unwrap();
    let CheckoutOutcome::Preview(shown) = result else {
        panic!("unexpected write")
    };
    assert_eq!(s.open(), repo);
    ops.checkout_execute(&shown).unwrap();
    assert_eq!(s.open().head.as_ref(), Some(&target));
    assert_eq!(s.index("unrelated"), b"staged");
    assert_eq!(fs::read(s.root.join("unrelated")).unwrap(), b"unstaged");
    assert_eq!(
        fs::read(s.root.join("artifacts/output")).unwrap(),
        b"untracked"
    );
}

#[test]
fn the_last_cancellation_check_precedes_any_write_in_both_flows() {
    let s = Sandbox::new();
    let target = topic(&s);
    let repo = s.open();
    let plan = Operations::new(&repo, &s.token)
        .checkout_preview(Action::Local("source".into()))
        .unwrap();
    for direct in [true, false] {
        let token = CancelToken::new();
        let callback = |p: CheckoutProgress| {
            if p.stage == CheckoutStage::Switching {
                token.cancel();
            }
        };
        let ops = Operations::new(&repo, &token).with_checkout_progress(&callback);
        let error = if direct {
            ops.checkout_local_direct("source", &target).unwrap_err()
        } else {
            ops.checkout_execute(&plan).unwrap_err()
        };
        assert_eq!(error.kind, ErrorKind::Cancelled);
        assert_eq!(s.open(), repo);
        assert_eq!(s.index("tracked"), b"old");
        assert_eq!(fs::read(s.root.join("tracked")).unwrap(), b"old");
    }
}

#[test]
fn reject_wrong_target_head_alias_and_same_path_replacement_before_switching() {
    let s = Sandbox::new();
    let target = topic(&s);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    for name in ["@{-1}", "-f", "HEAD", "refs/heads/source"] {
        assert!(ops.checkout_local_direct(name, &target).is_err());
    }
    s.git(&["symbolic-ref", "refs/heads/alias", "refs/heads/source"]);
    assert!(ops.checkout_local_direct("alias", &target).is_err());
    assert!(ops.checkout_local_direct("source", &target[..12]).is_err());
    s.git(&["update-ref", "refs/heads/source", "HEAD", &target]);
    assert!(ops.checkout_local_direct("source", &target).is_err());
    s.git(&["update-ref", "refs/heads/source", &target, "HEAD"]);
    assert_eq!(s.open(), repo);
    s.seed("another", b"edited head");
    assert!(ops.checkout_local_direct("source", &target).is_err());
    let shown = s.open();
    let moved = s.base.join("old root");
    fs::rename(&s.root, &moved).unwrap();
    fs::create_dir(&s.root).unwrap();
    for entry in fs::read_dir(&moved).unwrap() {
        let entry = entry.unwrap();
        fs::rename(entry.path(), s.root.join(entry.file_name())).unwrap();
    }
    assert_eq!(s.open().head, shown.head);
    assert!(
        Operations::new(&shown, &s.token)
            .checkout_local_direct("source", &target)
            .is_err()
    );
    assert_eq!(s.open().branch.as_deref(), Some("main"));
    assert_eq!(s.index("tracked"), b"old");
}
