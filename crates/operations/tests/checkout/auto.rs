use super::{CancelToken, ErrorKind, Operations, Sandbox, fs, topic};
use revgrove_operations::{AutoBranch, CheckoutStage};
use std::sync::atomic::{AtomicBool, Ordering};

const BRANCH: &str = "feature/中文";
const REMOTE: &str = "refs/remotes/origin/feature/中文";

fn remote(reference: &str, oid: &str) -> AutoBranch {
    AutoBranch::Remote {
        reference: reference.into(),
        oid: oid.into(),
    }
}

fn commit(oid: &str) -> AutoBranch {
    AutoBranch::Commit { oid: oid.into() }
}

fn without_local_tip(s: &Sandbox) -> String {
    let oid = topic(s);
    // Keep the object reachable via the remote ref. The graph action only
    // creates a name for commits that have no existing local branch.
    s.git(&["update-ref", "-d", "refs/heads/source", &oid]);
    oid
}

#[test]
fn newly_arrived_local_tip_prevents_stale_graph_creation_without_switching() {
    let s = Sandbox::new();
    let oid = without_local_tip(&s);
    let repo = s.open();
    let arrived = AtomicBool::new(false);
    let result = Operations::new(&repo, &s.token)
        .with_checkout_progress(&|p| {
            if p.stage == CheckoutStage::Recheck && !arrived.swap(true, Ordering::SeqCst) {
                s.git(&["branch", "new/local", &oid]);
            }
        })
        .auto_branch(commit(&oid));
    assert!(arrived.into_inner());
    assert!(result.unwrap_err().message.contains("已有本地分支"));
    assert!(s.git(&["branch", "--list", "head-*"]).is_empty());
    assert_eq!(tip(&s, "new/local"), oid);
    assert_eq!(s.open(), repo);
}

fn tip(s: &Sandbox, name: &str) -> String {
    String::from_utf8(s.git(&["rev-parse", "--verify", &format!("refs/heads/{name}")]))
        .unwrap()
        .trim()
        .to_owned()
}

#[test]
fn slash_remote_and_branch_are_resolved_from_a_unique_fetch_mapping_offline() {
    let s = Sandbox::new();
    let id = topic(&s);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let full = "refs/remotes/team/my.origin/feature/中文";
    s.git(&["remote", "add", "team/my.origin", "offline-only"]);
    s.git(&["update-ref", full, &id]);
    s.git(&["tag", BRANCH, "main"]);
    let message = ops.auto_branch(remote(full, &id)).unwrap();
    assert!(message.contains("已创建并切换") && message.contains("team/my.origin/feature/中文"));
    assert_eq!(s.open().branch.as_deref(), Some(BRANCH));
    assert_eq!(s.open().head.as_ref(), Some(&id));
    assert_eq!(
        s.git(&["config", "branch.feature/中文.remote"]),
        b"team/my.origin\n"
    );
    assert_eq!(
        s.git(&["config", "branch.feature/中文.merge"]),
        "refs/heads/feature/中文\n".as_bytes()
    );
    assert_eq!(
        s.git(&["rev-parse", "--symbolic-full-name", "@{u}"]),
        format!("{full}\n").as_bytes()
    );
    assert_eq!(fs::read(s.root.join("tracked")).unwrap(), b"new");
    assert_eq!(tip(&s, "main"), repo.head.unwrap());
}

#[test]
fn graph_switch_checks_the_affected_files_once_and_reports_progress() {
    let s = Sandbox::new();
    let oid = without_local_tip(&s);
    let repo = s.open();
    let progress = std::sync::Mutex::new(Vec::new());
    Operations::new(&repo, &s.token)
        .with_checkout_progress(&|p| progress.lock().unwrap().push(p))
        .auto_branch(commit(&oid))
        .unwrap();
    let events = progress.into_inner().unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|p| p.stage == CheckoutStage::Scope)
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|p| p.stage == CheckoutStage::Switching)
            .count(),
        1
    );
    let end = events.last().unwrap();
    assert_eq!(end.stage, CheckoutStage::Finished);
    assert_eq!(end.counts.affected, 3);
    assert_eq!(end.counts.verified_paths, 3);
    assert_eq!(end.counts.file_checks, 9);
    assert_eq!(end.counts.hashed_files, 1);
    assert_eq!(s.open().head, Some(oid));
}

#[test]
fn graph_checkout_cancellation_before_git_leaves_both_heads_and_the_index_unchanged() {
    let s = Sandbox::new();
    let oid = without_local_tip(&s);
    let repo = s.open();
    let token = CancelToken::new();
    let error = Operations::new(&repo, &token)
        .with_checkout_progress(&|p| {
            if p.stage == CheckoutStage::Switching {
                token.cancel();
            }
        })
        .auto_branch(commit(&oid))
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Cancelled);
    assert_eq!(s.open(), repo);
    assert!(s.git(&["branch", "--list", "head-*"]).is_empty());
    assert_eq!(s.index("tracked"), b"old");
}

#[test]
fn graph_checkout_rechecks_the_index_even_at_the_write_boundary() {
    let s = Sandbox::new();
    let oid = without_local_tip(&s);
    let repo = s.open();
    let changed = AtomicBool::new(false);
    let result = Operations::new(&repo, &s.token)
        .with_checkout_progress(&|p| {
            if p.stage == CheckoutStage::Switching && !changed.swap(true, Ordering::SeqCst) {
                s.git(&["update-index", "--assume-unchanged", "tracked"]);
                s.write("tracked", b"late edit");
            }
        })
        .auto_branch(commit(&oid));
    assert!(changed.into_inner() && result.is_err());
    assert_eq!(s.open(), repo);
    assert!(s.git(&["branch", "--list", "head-*"]).is_empty());
    assert_eq!(fs::read(s.root.join("tracked")).unwrap(), b"late edit");
}

#[test]
fn late_untracked_tree_still_vetoes_switch_and_is_never_stashed() {
    let s = Sandbox::new();
    let oid = without_local_tip(&s);
    let repo = s.open();
    let changed = AtomicBool::new(false);
    let message = Operations::new(&repo, &s.token)
        .with_checkout_progress(&|p| {
            if p.stage == CheckoutStage::Recheck
                && p.done == 0
                && !changed.swap(true, Ordering::SeqCst)
            {
                fs::create_dir(s.root.join("folder")).unwrap();
                s.write("folder/loose", b"untracked");
            }
        })
        .auto_branch(commit(&oid))
        .unwrap();
    assert!(changed.into_inner() && message.contains("未切换"));
    assert_eq!(s.open(), repo);
    assert_eq!(tip(&s, &format!("head-{}", &oid[..12])), oid);
    assert_eq!(fs::read(s.root.join("folder/loose")).unwrap(), b"untracked");
    assert!(s.git(&["stash", "list"]).is_empty());
}

#[test]
fn a_graph_commit_creates_a_lowercase_twelve_digit_branch_without_tracking() {
    let s = Sandbox::new();
    s.seed("tracked", b"old");
    let id = s.open().head.unwrap();
    s.seed("tracked", b"new");
    let repo = s.open();
    s.git(&["config", "branch.autoSetupMerge", "always"]);
    let name = format!("head-{}", &id[..12]);
    let message = Operations::new(&repo, &s.token)
        .auto_branch(commit(&id.to_uppercase()))
        .unwrap();
    assert!(message.contains(&name) && message.contains("已创建并切换"));
    assert_eq!(s.open().branch.as_ref(), Some(&name));
    assert_eq!(s.open().head.as_ref(), Some(&id));
    assert_eq!(tip(&s, "main"), repo.head.unwrap());
    assert_eq!(fs::read(s.root.join("tracked")).unwrap(), b"old");
    assert_eq!(
        s.git(&[
            "for-each-ref",
            "--format=%(upstream)",
            &format!("refs/heads/{name}")
        ]),
        b"\n"
    );
}

#[test]
fn hidden_untracked_and_then_staged_edits_create_only_and_preserve_both_trees() {
    let s = Sandbox::new();
    let id = topic(&s);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    s.git(&["config", "status.showUntrackedFiles", "no"]);
    s.write("中文 [1]", b"my untracked bytes");
    let message = ops.auto_branch(remote(REMOTE, &id)).unwrap();
    assert!(message.contains("未切换"));
    assert_eq!(s.open(), repo);
    assert_eq!(tip(&s, BRANCH), id);
    assert_eq!(
        s.git(&["config", "branch.feature/中文.remote"]),
        b"origin\n"
    );
    assert_eq!(
        s.git(&["config", "branch.feature/中文.merge"]),
        "refs/heads/feature/中文\n".as_bytes()
    );
    assert_eq!(
        fs::read(s.root.join("中文 [1]")).unwrap(),
        b"my untracked bytes"
    );
    fs::remove_file(s.root.join("中文 [1]")).unwrap();
    s.write("unrelated", b"staged");
    s.git(&["add", "unrelated"]);
    let id = String::from_utf8(s.git(&["rev-parse", "source^"]))
        .unwrap()
        .trim()
        .to_owned();
    let message = ops.auto_branch(commit(&id)).unwrap();
    assert!(message.contains("未切换"));
    assert_eq!(tip(&s, &format!("head-{}", &id[..12])), id);
    assert_eq!(s.open(), repo);
    assert_eq!(s.index("unrelated"), b"staged");
    assert_eq!(fs::read(s.root.join("tracked")).unwrap(), b"old");
    assert!(s.git(&["stash", "list"]).is_empty());
}

#[test]
fn an_unstaged_edit_vetoes_switch_even_when_git_could_carry_it() {
    let s = Sandbox::new();
    let id = topic(&s);
    let repo = s.open();
    s.write("unrelated", b"pending");
    let message = Operations::new(&repo, &s.token)
        .auto_branch(remote(REMOTE, &id))
        .unwrap();
    assert!(message.contains("未切换"));
    assert_eq!(s.open(), repo);
    assert_eq!(tip(&s, BRANCH), id);
    assert_eq!(fs::read(s.root.join("unrelated")).unwrap(), b"pending");
    assert_eq!(s.index("unrelated"), b"base");
    assert!(s.git(&["stash", "list"]).is_empty());
}

#[test]
fn a_live_merge_blocks_writes_and_an_unmerged_index_alone_vetoes_switching() {
    let s = Sandbox::new();
    let id = topic(&s);
    s.seed("tracked", b"other side");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    s.git(&["read-tree", "-m", "HEAD^", "HEAD", &id]);
    let stages = s.git(&["ls-files", "-u"]);
    assert!(!stages.is_empty());
    let marker = repo.git_dir.join("MERGE_HEAD");
    fs::write(&marker, format!("{id}\n")).unwrap();
    assert!(ops.auto_branch(remote(REMOTE, &id)).is_err());
    assert!(s.git(&["branch", "--list", BRANCH]).is_empty());
    fs::remove_file(marker).unwrap();
    let message = ops.auto_branch(remote(REMOTE, &id)).unwrap();
    assert!(message.contains("未切换"));
    assert_eq!(s.open(), repo);
    assert_eq!(s.git(&["ls-files", "-u"]), stages);
    assert_eq!(fs::read(s.root.join("tracked")).unwrap(), b"other side");
    assert_eq!(tip(&s, BRANCH), id);
}

#[test]
fn stale_invalid_symbolic_ambiguous_and_protected_sources_never_create_a_branch() {
    let s = Sandbox::new();
    let id = topic(&s);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let before = s.git(&["branch", "--list"]);
    let alias = "refs/remotes/origin/alias";
    let head = "refs/remotes/origin/HEAD";
    let protected = "refs/remotes/origin/RevGrove/recovery/test";
    s.git(&["symbolic-ref", alias, REMOTE]);
    s.git(&["symbolic-ref", head, REMOTE]);
    s.git(&["update-ref", protected, &id]);
    for bad in [
        remote("origin/feature/中文", &id),
        remote(REMOTE, repo.head.as_deref().unwrap()),
        remote(REMOTE, &id[..12]),
        remote(alias, &id),
        remote(head, &id),
        remote(protected, &id),
        commit(&id[..12]),
        commit("HEAD~1"),
    ] {
        assert!(ops.auto_branch(bad).is_err());
    }
    // Current Git refuses overlapping names at "remote add", but existing
    // configs can still contain two mappings for the same destination.
    s.git(&["config", "remote.origin/feature.url", "offline-only"]);
    s.git(&[
        "config",
        "remote.origin/feature.fetch",
        "+refs/heads/*:refs/remotes/origin/feature/*",
    ]);
    assert!(
        ops.auto_branch(remote(REMOTE, &id))
            .unwrap_err()
            .message
            .contains("不唯一")
    );
    assert_eq!(s.git(&["branch", "--list"]), before);
    assert_eq!(s.open(), repo);
}

#[test]
fn collisions_never_reuse_or_reset_an_existing_branch_or_overwrite_its_config() {
    let s = Sandbox::new();
    let id = topic(&s);
    let name = format!("head-{}", &id[..12]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    s.git(&["branch", &name, "HEAD"]);
    s.git(&["branch", BRANCH, &id]);
    s.git(&["config", "branch.feature/中文.description", "keep me"]);
    assert!(ops.auto_branch(commit(&id)).is_err());
    assert!(ops.auto_branch(remote(REMOTE, &id)).is_err());
    assert_eq!(tip(&s, &name), *repo.head.as_ref().unwrap());
    assert_eq!(tip(&s, BRANCH), id);
    assert_eq!(
        s.git(&["config", "branch.feature/中文.description"]),
        b"keep me\n"
    );
    ops.worktree_add(&s.base.join("另一个 工作树"), BRANCH)
        .unwrap();
    assert!(
        ops.auto_branch(remote(REMOTE, &id))
            .unwrap_err()
            .message
            .contains("占用")
    );
    assert_eq!(s.open(), repo);
    assert_eq!(fs::read(s.root.join("tracked")).unwrap(), b"old");
}

#[test]
fn clean_status_cannot_override_ignored_destinations_or_hidden_index_flags() {
    let s = Sandbox::new();
    let id = without_local_tip(&s);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    s.write("generated", b"ignored");
    assert!(ops.auto_branch(remote(REMOTE, &id)).is_err());
    assert_eq!(fs::read(s.root.join("generated")).unwrap(), b"ignored");
    fs::remove_file(s.root.join("generated")).unwrap();
    s.git(&["update-index", "--assume-unchanged", "tracked"]);
    s.write("tracked", b"invisible");
    assert!(ops.auto_branch(commit(&id)).is_err());
    assert_eq!(fs::read(s.root.join("tracked")).unwrap(), b"invisible");
    assert!(s.git(&["branch", "--list", BRANCH, "head-*"]).is_empty());
    assert_eq!(s.open(), repo);
}

#[test]
fn cancellation_locks_stale_head_and_same_path_replacement_reject_the_request() {
    let s = Sandbox::new();
    s.seed("tracked", b"old");
    let repo = s.open();
    let id = repo.head.as_deref().unwrap();
    let cancelled = CancelToken::new();
    cancelled.cancel();
    assert_eq!(
        Operations::new(&repo, &cancelled)
            .auto_branch(commit(id))
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    let ops = Operations::new(&repo, &s.token);
    let lock = repo.git_dir.join("HEAD.lock");
    fs::write(&lock, b"external").unwrap();
    assert!(ops.auto_branch(commit(id)).is_err());
    assert_eq!(fs::read(&lock).unwrap(), b"external");
    fs::remove_file(lock).unwrap();
    s.seed("tracked", b"new");
    assert!(ops.auto_branch(commit(id)).is_err());
    let fresh = s.open();
    let former = s.base.join("former");
    fs::rename(&s.root, &former).unwrap();
    fs::create_dir(&s.root).unwrap();
    fs::rename(former.join(".git"), s.root.join(".git")).unwrap();
    assert_eq!(s.open().head, fresh.head);
    assert!(
        Operations::new(&fresh, &s.token)
            .auto_branch(commit(id))
            .is_err()
    );
    assert!(s.git(&["branch", "--list", "head-*"]).is_empty());
}

#[test]
fn post_checkout_failure_reports_partial_state_and_never_rolls_back() {
    let s = Sandbox::new();
    s.seed("tracked", b"old");
    let id = s.open().head.unwrap();
    s.seed("tracked", b"new");
    let repo = s.open();
    let hooks = repo.git_dir.join("no-hooks");
    fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("post-checkout");
    fs::write(&hook, b"#!/bin/sh\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let err = Operations::new(&repo, &s.token)
        .auto_branch(commit(&id))
        .unwrap_err();
    let name = format!("head-{}", &id[..12]);
    assert!(err.message.contains("刷新核对") && err.message.contains(&name));
    assert_eq!(s.open().branch.as_ref(), Some(&name));
    assert_eq!(s.open().head.as_ref(), Some(&id));
    assert_eq!(tip(&s, "main"), repo.head.unwrap());
}
