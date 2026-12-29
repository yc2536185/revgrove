use super::{CancelToken, ErrorKind, Operations, Sandbox, SyncStage, fs, publication};
use revgrove_operations::TargetedAction as Action;

fn text(raw: Vec<u8>) -> String {
    String::from_utf8(raw).unwrap().trim().to_owned()
}
fn oid(s: &Sandbox, name: &str) -> String {
    text(s.git(&["rev-parse", "--verify", name]))
}
fn remote_id(s: &Sandbox, name: &str) -> String {
    text(s.git(&["--git-dir=../publish.git", "rev-parse", "--verify", name]))
}
fn publish(source: &str, destination: &str) -> Action {
    Action::PublishCommit {
        remote: "publish".into(),
        commit: source.into(),
        destination: destination.into(),
    }
}
fn fetch(local: Option<&str>) -> Action {
    Action::Fetch {
        remote: "origin".into(),
        branch: "server".into(),
        local: local.map(str::to_owned),
    }
}
fn tag(name: &str) -> Action {
    Action::PublishTag {
        remote: "publish".into(),
        tag: name.into(),
    }
}

#[test]
fn existing_push_paths_resolve_the_reviewed_oid_not_a_same_named_branch() {
    let s = Sandbox::new();
    s.seed("data", b"one");
    publication(&s);
    let old = oid(&s, "HEAD");
    s.seed("data", b"two");
    let second = oid(&s, "HEAD");
    s.git(&["branch", &second, &old]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let plan = ops
        .sync_preview(super::push("publish", "regular", true))
        .unwrap();
    ops.sync_execute(&plan, |_| {}).unwrap();
    assert_eq!(remote_id(&s, "refs/heads/regular"), second);
    s.seed("data", b"three");
    let third = oid(&s, "HEAD");
    s.git(&["branch", &third, &old]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let target = ops.push_target().unwrap();
    ops.push_checked(&target).unwrap();
    assert_eq!(remote_id(&s, "refs/heads/regular"), third);
}

#[test]
fn publish_unchecked_branch_commit_and_exact_tag_without_leaking_config_effects() {
    let s = Sandbox::new();
    s.seed("file", b"base");
    publication(&s);
    let base = oid(&s, "HEAD");
    s.git(&["branch", "主题"]);
    s.git(&["tag", "-a", "主题", "-m", "annotation"]);
    let annotated = oid(&s, "refs/tags/主题");
    s.seed("file", b"new");
    // Both old object names are also legal (and deliberately misleading)
    // local branch names. The published objects must remain the reviewed IDs.
    s.git(&["branch", &base, "HEAD"]);
    s.git(&["branch", &annotated, "HEAD"]);
    s.git(&["branch", "do-not-send"]);
    s.git(&["tag", "-a", "outside", "-m", "unrelated"]);
    for (key, value) in [
        ("push.autoSetupRemote", "true"),
        ("push.followTags", "true"),
        ("push.default", "matching"),
        ("remote.publish.push", "+refs/heads/*:refs/heads/*"),
        ("push.useForceIfIncludes", "true"),
        ("push.pushOption", "no-such-option"),
    ] {
        s.git(&["config", "--local", key, value]);
    }
    let repo = s.open();
    let before = s.git(&["show-ref"]);
    let ops = Operations::new(&repo, &s.token);
    let branch = ops
        .check_targeted_sync(Action::PublishBranch {
            remote: "publish".into(),
            branch: "主题".into(),
            destination: "主题".into(),
        })
        .unwrap();
    assert!(branch.summary().contains(&base));
    assert_eq!(s.git(&["show-ref"]), before);
    assert!(
        s.git(&["--git-dir=../publish.git", "for-each-ref"])
            .is_empty()
    );
    ops.execute_targeted_sync(&branch, |_| {}).unwrap();
    let archived = ops
        .check_targeted_sync(publish(&base, "release/from-object"))
        .unwrap();
    ops.execute_targeted_sync(&archived, |_| {}).unwrap();
    let t = ops.check_targeted_sync(tag("主题")).unwrap();
    assert!(t.summary().contains(&annotated) && t.summary().contains(&base));
    ops.execute_targeted_sync(&t, |_| {}).unwrap();
    assert_eq!(remote_id(&s, "refs/heads/主题"), base);
    assert_eq!(remote_id(&s, "refs/heads/release/from-object"), base);
    assert_eq!(remote_id(&s, "refs/tags/主题"), annotated);
    assert_eq!(
        text(s.git(&[
            "--git-dir=../publish.git",
            "for-each-ref",
            "--format=%(refname)"
        ]))
        .lines()
        .count(),
        3
    );
    let conflict = ops.check_targeted_sync(tag("主题")).unwrap_err();
    assert!(conflict.message.contains("已存在") && conflict.message.contains(&annotated));
    assert!(ops.sync_options().unwrap().upstream.is_none());
    assert_eq!(s.open(), repo);
}

#[test]
fn a_competing_remote_creation_after_the_last_probe_can_never_be_updated() {
    let s = Sandbox::new();
    s.seed("file", b"root");
    publication(&s);
    let base = oid(&s, "HEAD");
    s.git(&["switch", "-qc", "other"]);
    s.seed("side", b"divergent");
    let other = oid(&s, "HEAD");
    s.git(&["switch", "-q", "main"]);
    s.seed("file", b"new");
    let tip = oid(&s, "HEAD");
    s.git(&[
        "push",
        "publish",
        "refs/heads/main:refs/heads/seed",
        "refs/heads/other:refs/heads/peer",
    ]);
    s.git(&[
        "config",
        "remote.publish.push",
        "+refs/heads/*:refs/heads/*",
    ]);
    s.git(&["config", "push.useForceIfIncludes", "true"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    for (name, value) in [
        ("ancestor", &base),
        ("diverged", &other),
        ("identical", &tip),
    ] {
        let plan = ops.check_targeted_sync(publish(&tip, name)).unwrap();
        let mut interfered = false;
        let reference = format!("refs/heads/{name}");
        let result = ops.execute_targeted_sync(&plan, |event| {
            if event.stage == SyncStage::Sending {
                assert!(!interfered);
                s.git(&["--git-dir=../publish.git", "update-ref", &reference, value]);
                interfered = true;
            }
        });
        assert!(interfered && result.is_err(), "{name}: {result:?}");
        assert_eq!(remote_id(&s, &reference), *value);
        assert!(ops.check_targeted_sync(publish(&tip, name)).is_err());
    }
    let tname = "release";
    s.git(&["tag", tname, &tip]);
    let plan = ops.check_targeted_sync(tag(tname)).unwrap();
    let result = ops.execute_targeted_sync(&plan, |event| {
        if event.stage == SyncStage::Sending {
            s.git(&[
                "--git-dir=../publish.git",
                "update-ref",
                "refs/tags/release",
                &base,
            ]);
        }
    });
    assert!(result.is_err());
    assert_eq!(remote_id(&s, "refs/tags/release"), base);
}

#[test]
fn exact_fetch_fast_forwards_only_requested_ref_and_never_writes_fetch_head() {
    let s = Sandbox::new();
    s.seed("local", b"base");
    s.local_remote();
    s.git(&["branch", "idle"]);
    let base = oid(&s, "HEAD");
    s.advance_remote();
    let server = text(s.server_id());
    s.git(&["--git-dir=../bare.git", "tag", "outside", "HEAD"]);
    s.git(&["--git-dir=../bare.git", "branch", "extra", "HEAD"]);
    s.write("local", b"dirty");
    let repo = s.open();
    let index = fs::read(repo.git_dir.join("index")).unwrap();
    let ops = Operations::new(&repo, &s.token);
    let plan = ops.check_targeted_sync(fetch(Some("idle"))).unwrap();
    assert!(plan.summary().contains(&base) && plan.summary().contains(&server));
    assert_eq!(oid(&s, "idle"), base);
    assert!(ops.check_targeted_sync(fetch(Some("main"))).is_err());
    ops.execute_targeted_sync(&plan, |_| {}).unwrap();
    assert_eq!(oid(&s, "idle"), server);
    assert_eq!(oid(&s, "origin/server"), base);
    assert!(
        !s.git(&["for-each-ref", "refs/revgrove/recovery/branches"])
            .is_empty()
    );
    let tracking = ops.check_targeted_sync(fetch(None)).unwrap();
    ops.execute_targeted_sync(&tracking, |_| {}).unwrap();
    assert_eq!(oid(&s, "origin/server"), server);
    assert!(
        s.git(&["for-each-ref", "refs/remotes/origin/extra", "refs/tags"])
            .is_empty()
    );
    assert_eq!(s.open(), repo);
    assert_eq!(fs::read(repo.git_dir.join("index")).unwrap(), index);
    assert_eq!(fs::read(s.root.join("local")).unwrap(), b"dirty");
    assert!(!repo.git_dir.join("FETCH_HEAD").exists());
}

#[test]
fn old_values_split_urls_invalid_names_and_cancellation_are_checked() {
    let s = Sandbox::new();
    s.seed("a", b"base");
    publication(&s);
    let old = oid(&s, "HEAD");
    s.git(&["branch", "idle"]);
    s.git(&["tag", "-a", "release", "-m", "one"]);
    s.seed("a", b"new");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let p = ops
        .check_targeted_sync(Action::PublishBranch {
            remote: "publish".into(),
            branch: "idle".into(),
            destination: "fresh".into(),
        })
        .unwrap();
    s.git(&["update-ref", "refs/heads/idle", "HEAD"]);
    assert!(ops.execute_targeted_sync(&p, |_| {}).is_err());
    let t = ops.check_targeted_sync(tag("release")).unwrap();
    s.git(&["tag", "-f", "-a", "release", "-m", "replaced", &old]);
    assert!(ops.execute_targeted_sync(&t, |_| {}).is_err());
    for name in ["--all", "refs/heads/new", "a:b", "*", "..", "a\nb"] {
        assert!(ops.check_targeted_sync(publish(&old, name)).is_err());
    }
    let plan = ops.check_targeted_sync(publish(&old, "from-old")).unwrap();
    let cancel = CancelToken::new();
    cancel.cancel();
    assert_eq!(
        Operations::new(&repo, &cancel)
            .execute_targeted_sync(&plan, |_| {})
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    s.git(&["config", "remote.publish.pushurl", "../not-the-same.git"]);
    assert!(ops.execute_targeted_sync(&plan, |_| {}).is_err());
    assert!(
        ops.check_targeted_sync(publish(&old, "decline-split"))
            .is_err()
    );
    assert!(
        s.git(&["--git-dir=../publish.git", "for-each-ref"])
            .is_empty()
    );
}

#[test]
fn remote_or_local_changes_and_non_fast_forwards_block_selected_fetch() {
    let s = Sandbox::new();
    s.seed("x", b"one");
    s.local_remote();
    s.advance_remote();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let before = oid(&s, "origin/server");
    let server = text(s.server_id());
    let plan = ops.check_targeted_sync(fetch(None)).unwrap();
    s.git(&[
        "--git-dir=../bare.git",
        "update-ref",
        "refs/heads/server",
        &before,
    ]);
    assert!(ops.execute_targeted_sync(&plan, |_| {}).is_err());
    assert_eq!(oid(&s, "origin/server"), before);
    s.git(&[
        "--git-dir=../bare.git",
        "update-ref",
        "refs/heads/server",
        &server,
    ]);
    s.seed("x", b"two");
    s.git(&["branch", "diverged"]);
    let fresh = s.open();
    let ops = Operations::new(&fresh, &s.token);
    let plan = ops.check_targeted_sync(fetch(Some("diverged"))).unwrap();
    let local = oid(&s, "diverged");
    assert!(ops.execute_targeted_sync(&plan, |_| {}).is_err());
    assert_eq!(oid(&s, "diverged"), local);
    assert_eq!(oid(&s, "origin/server"), before);
    let p = ops.check_targeted_sync(fetch(None)).unwrap();
    assert!(
        ops.execute_targeted_sync(&p, |step| {
            if step.stage == SyncStage::FastForwarding {
                s.git(&["update-ref", "refs/remotes/origin/server", &local]);
            }
        })
        .is_err()
    );
    assert_eq!(oid(&s, "origin/server"), local);
}
