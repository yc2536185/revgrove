use super::{Action, CancelToken, ErrorKind, Operations, Sandbox, fs};

fn tracking(s: &Sandbox) -> (String, String) {
    s.seed(".gitignore", b"generated\n");
    s.seed("tracked", b"old");
    let start = s.open().head.unwrap();
    s.git(&["branch", "topic"]);
    s.git(&["switch", "-q", "-c", "remote-source"]);
    s.seed("tracked", b"new");
    s.write("generated", b"upstream");
    s.git(&["add", "-f", "generated"]);
    s.git(&["commit", "-qm", "extra path"]);
    let tip = s.open().head.unwrap();
    s.git(&["switch", "-q", "main"]);
    s.seed("only-main", b"current checkout");
    s.git(&[
        "remote",
        "add",
        "origin",
        s.base.join("offline-private").to_str().unwrap(),
    ]);
    s.git(&["update-ref", "refs/remotes/origin/team/topic", &tip]);
    s.git(&["branch", "--set-upstream-to=origin/team/topic", "topic"]);
    (start, tip)
}

fn id(s: &Sandbox, reference: &str) -> String {
    String::from_utf8(s.git(&["rev-parse", reference]))
        .unwrap()
        .trim()
        .into()
}

#[test]
fn reviewed_switch_fast_forwards_only_the_free_branch_and_preserves_a_recovery_point() {
    let s = Sandbox::new();
    let (old, tip) = tracking(&s);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let plain = ops.checkout_preview(Action::Local("topic".into())).unwrap();
    assert_eq!(plain.target(), old);
    let plan = ops.checkout_advance_preview("topic").unwrap();
    assert_eq!(plan.upstream(), "refs/remotes/origin/team/topic");
    assert_eq!(plan.target(), tip);
    assert!(plan.summary().contains(&old));
    assert!(!plan.summary().contains("offline-private"));
    assert!(!format!("{plan:?}").contains("offline-private"));
    assert_eq!(plan.affected().len(), 3);
    assert!(
        s.git(&["branch", "--list", plan.recovery_branch()])
            .is_empty()
    );
    assert_eq!(s.open(), repo);
    ops.checkout_advance_execute(&plan).unwrap();
    assert_eq!(s.open().branch.as_deref(), Some("topic"));
    assert_eq!(id(&s, "HEAD"), tip);
    assert_eq!(id(&s, "@{u}"), tip);
    assert_eq!(id(&s, "main"), repo.head.unwrap());
    assert_eq!(id(&s, plan.recovery_branch()), old);
    assert_eq!(id(&s, "ORIG_HEAD"), old);
    assert_eq!(fs::read(s.root.join("tracked")).unwrap(), b"new");
    assert!(!s.root.join("only-main").exists());
    assert_eq!(s.git(&["status", "--porcelain"]), b"");
    assert!(s.git(&["stash", "list"]).is_empty());
}

#[test]
fn stale_upstream_mapping_and_late_occupancy_prevent_the_initial_checkout() {
    let s = Sandbox::new();
    let (old, tip) = tracking(&s);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let plan = ops.checkout_advance_preview("topic").unwrap();
    s.git(&["update-ref", "refs/remotes/origin/team/topic", &old, &tip]);
    assert!(ops.checkout_advance_execute(&plan).is_err());
    assert!(ops.checkout_advance_preview("topic").is_err());
    s.git(&["update-ref", "refs/remotes/origin/team/topic", &tip, &old]);
    s.git(&["remote", "set-url", "origin", "replacement"]);
    assert!(ops.checkout_advance_execute(&plan).is_err());
    let plan = ops.checkout_advance_preview("topic").unwrap();
    ops.worktree_add(&s.base.join("another tree"), "topic")
        .unwrap();
    assert!(ops.checkout_advance_execute(&plan).is_err());
    assert!(ops.checkout_advance_preview("topic").is_err());
    assert_eq!(s.open(), repo);
    assert_eq!(id(&s, "topic"), old);
    assert!(
        s.git(&["branch", "--list", plan.recovery_branch()])
            .is_empty()
    );
}

#[test]
fn dirty_ignored_hidden_cancelled_or_divergent_checkout_never_forces_a_write() {
    let s = Sandbox::new();
    let (old, tip) = tracking(&s);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let plan = ops.checkout_advance_preview("topic").unwrap();
    let token = CancelToken::new();
    token.cancel();
    assert_eq!(
        Operations::new(&repo, &token)
            .checkout_advance_execute(&plan)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    s.write("generated", b"ignored local output");
    assert!(ops.checkout_advance_execute(&plan).is_err());
    assert_eq!(
        fs::read(s.root.join("generated")).unwrap(),
        b"ignored local output"
    );
    fs::remove_file(s.root.join("generated")).unwrap();
    s.write("tracked", b"local edits");
    assert!(ops.checkout_advance_execute(&plan).is_err());
    s.git(&["update-index", "--assume-unchanged", "--", "tracked"]);
    assert!(ops.checkout_advance_preview("topic").is_err());
    assert_eq!(fs::read(s.root.join("tracked")).unwrap(), b"local edits");
    s.git(&["update-index", "--no-assume-unchanged", "--", "tracked"]);
    s.write("tracked", b"old");
    s.git(&["update-ref", "refs/heads/topic", "HEAD", &old]);
    assert!(
        ops.checkout_advance_preview("topic")
            .unwrap_err()
            .message
            .contains("分叉")
    );
    assert_eq!(s.open(), repo);
    assert_eq!(id(&s, "refs/remotes/origin/team/topic"), tip);
    assert!(s.git(&["stash", "list"]).is_empty());
}

#[test]
fn a_recovery_lock_after_review_stops_the_second_step_and_keeps_the_old_tip() {
    let s = Sandbox::new();
    let (old, tip) = tracking(&s);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let plan = ops.checkout_advance_preview("topic").unwrap();
    let blocked = repo
        .common_dir
        .join(format!("refs/heads/{}.lock", plan.recovery_branch()));
    fs::create_dir_all(blocked.parent().unwrap()).unwrap();
    fs::write(&blocked, b"external lock").unwrap();
    let err = ops.checkout_advance_execute(&plan).unwrap_err();
    assert!(err.message.contains("切换步骤已执行"), "{}", err.message);
    assert!(err.message.contains(&old));
    assert_eq!(s.open().branch.as_deref(), Some("topic"));
    assert_eq!(id(&s, "topic"), old);
    assert_eq!(id(&s, "refs/remotes/origin/team/topic"), tip);
    assert_eq!(fs::read(&blocked).unwrap(), b"external lock");
    assert_eq!(fs::read(s.root.join("tracked")).unwrap(), b"old");
}

#[test]
fn no_upstream_alias_duplicate_merge_targets_and_custom_merge_options_are_rejected() {
    let s = Sandbox::new();
    let (old, _) = tracking(&s);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    assert!(ops.checkout_advance_preview("remote-source").is_err());
    s.git(&["config", "branch.topic.mergeOptions", "--squash"]);
    assert!(ops.checkout_advance_preview("topic").is_err());
    s.git(&["config", "--unset", "branch.topic.mergeOptions"]);
    s.git(&["config", "--add", "branch.topic.merge", "refs/heads/other"]);
    assert!(ops.checkout_advance_preview("topic").is_err());
    s.git(&[
        "config",
        "--replace-all",
        "branch.topic.merge",
        "refs/heads/team/topic",
    ]);
    s.git(&[
        "symbolic-ref",
        "refs/remotes/origin/team/topic",
        "refs/heads/remote-source",
    ]);
    assert!(ops.checkout_advance_preview("topic").is_err());
    assert_eq!(id(&s, "topic"), old);
    assert_eq!(s.open(), repo);
}
