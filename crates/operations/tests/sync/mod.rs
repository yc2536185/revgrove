//! Only temporary bare repositories and the file protocol are used.
mod targeted;
use super::{CancelToken, ErrorKind, Operations, Sandbox, fs};
use revgrove_git::SyncStage;
use revgrove_operations::{PullStrategy, SyncAction as Action};

fn push(remote: &str, branch: &str, set_upstream: bool) -> Action {
    Action::Push {
        remote: remote.into(),
        branch: branch.into(),
        set_upstream,
    }
}
fn pull(strategy: PullStrategy) -> Action {
    Action::Pull {
        remote: "origin".into(),
        branch: "server".into(),
        strategy,
    }
}
fn fetch(remote: &str) -> Action {
    Action::Fetch {
        remote: remote.into(),
    }
}

fn publication(s: &Sandbox) {
    s.git(&["config", "protocol.allow", "never"]);
    s.git(&["config", "protocol.file.allow", "always"]);
    s.git(&[
        "init",
        "--bare",
        "-q",
        "-b",
        "review/topic",
        "../publish.git",
    ]);
    s.git(&["remote", "add", "publish", "../publish.git"]);
}

#[test]
fn first_publish_uses_one_reviewed_oid_and_an_explicit_upstream() {
    let s = Sandbox::new();
    s.seed("file", b"data");
    publication(&s);
    s.git(&["branch", "unrelated"]);
    s.git(&["tag", "-a", "-m", "not published", "local-tag"]);
    s.git(&["config", "push.followTags", "true"]);
    s.git(&["config", "push.autoSetupRemote", "true"]);
    s.git(&[
        "config",
        "remote.publish.push",
        "+refs/heads/*:refs/heads/*",
    ]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let plan = ops
        .sync_preview(push("publish", "review/topic", true))
        .unwrap();
    assert!(plan.is_first_push());
    assert!(plan.summary().contains("publish/review/topic"));
    assert!(plan.summary().contains(repo.head.as_deref().unwrap()));
    assert!(
        s.git(&["--git-dir=../publish.git", "for-each-ref"])
            .is_empty()
    );
    let mut stages = Vec::new();
    ops.sync_execute(&plan, |p| stages.push(p.stage)).unwrap();
    assert_eq!(stages.first(), Some(&SyncStage::Checking));
    assert!(stages.contains(&SyncStage::Connecting));
    assert!(stages.contains(&SyncStage::Tracking));
    assert_eq!(stages.last(), Some(&SyncStage::Complete));
    assert_eq!(
        s.git(&[
            "--git-dir=../publish.git",
            "for-each-ref",
            "--format=%(refname)"
        ]),
        b"refs/heads/review/topic\n"
    );
    assert_eq!(
        s.git(&["--git-dir=../publish.git", "rev-parse", "HEAD"]),
        s.git(&["rev-parse", "HEAD"])
    );
    assert_eq!(
        ops.sync_options().unwrap().upstream,
        Some(("publish".into(), "review/topic".into()))
    );
    assert!(
        !ops.sync_preview(push("publish", "review/topic", false))
            .unwrap()
            .is_first_push()
    );
    assert!(
        ops.sync_execute(&plan, |_| {}).is_err(),
        "the source no longer has the same upstream"
    );
}

#[test]
fn tracking_is_local_and_rechecked_even_when_the_server_is_offline() {
    let s = Sandbox::new();
    s.seed("file", b"data");
    s.local_remote();
    fs::rename(s.base.join("bare.git"), s.base.join("offline")).unwrap();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let options = ops.sync_options().unwrap();
    assert_eq!(options.remotes, vec!["origin"]);
    assert_eq!(options.tracking, vec!["origin/server"]);
    assert!(options.upstream.is_none());
    let track = Action::Track {
        remote: "origin".into(),
        branch: "server".into(),
    };
    let plan = ops.sync_preview(track).unwrap();
    ops.sync_execute(&plan, |p| assert_ne!(p.stage, SyncStage::Connecting))
        .unwrap();
    assert_eq!(
        s.git(&["rev-parse", "--abbrev-ref", "@{u}"]),
        b"origin/server\n"
    );
    let old = ops.sync_preview(Action::Untrack).unwrap();
    s.git(&["update-ref", "refs/remotes/origin/other", "HEAD"]);
    s.git(&["branch", "-u", "origin/other"]);
    assert!(ops.sync_execute(&old, |_| {}).is_err());
    assert_eq!(
        s.git(&["rev-parse", "--abbrev-ref", "@{u}"]),
        b"origin/other\n"
    );
    let fresh = ops.sync_preview(Action::Untrack).unwrap();
    ops.sync_execute(&fresh, |_| {}).unwrap();
    assert!(ops.sync_options().unwrap().upstream.is_none());
    assert!(ops.sync_preview(Action::Untrack).is_err());
}

#[test]
fn selected_fetch_keeps_other_remotes_and_tags_untouched_and_fast_forward_is_explicit() {
    let s = Sandbox::new();
    s.seed("file", b"local");
    s.local_remote();
    s.git(&["remote", "add", "alternate", "../bare.git"]);
    s.advance_remote();
    s.git(&["--git-dir=../bare.git", "tag", "remote-only", "HEAD"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let original = s.git(&["rev-parse", "origin/server"]);
    s.write("file", b"modified");
    let other = ops.sync_preview(fetch("alternate")).unwrap();
    ops.sync_execute(&other, |_| {}).unwrap();
    assert_eq!(s.git(&["rev-parse", "origin/server"]), original);
    assert_eq!(s.git(&["rev-parse", "alternate/server"]), s.server_id());
    assert!(s.git(&["tag", "--list"]).is_empty());
    assert!(ops.sync_preview(pull(PullStrategy::default())).is_err());
    let fetch_only = ops.sync_preview(pull(PullStrategy::FetchOnly)).unwrap();
    ops.sync_execute(&fetch_only, |_| {}).unwrap();
    assert_eq!(s.git(&["rev-parse", "origin/server"]), s.server_id());
    assert_eq!(s.git(&["rev-parse", "HEAD"]), original);
    assert_eq!(fs::read(s.root.join("file")).unwrap(), b"modified");
    s.write("file", b"local");
    s.git(&["config", "pull.rebase", "true"]);
    s.git(&["config", "merge.ff", "false"]);
    let ff = ops.sync_preview(pull(PullStrategy::default())).unwrap();
    ops.sync_execute(&ff, |_| {}).unwrap();
    assert_eq!(s.git(&["rev-parse", "HEAD"]), s.server_id());
    assert_eq!(fs::read(s.root.join("remote.txt")).unwrap(), b"peer\n");
    assert!(
        s.open()
            .refs(&s.token)
            .unwrap()
            .iter()
            .all(|r| !r.current || r.upstream.is_none())
    );
}

#[test]
fn post_fetch_changes_and_divergence_never_modify_local_history_or_force_push() {
    let s = Sandbox::new();
    s.seed("file", b"base");
    s.local_remote();
    s.advance_remote();
    let server = s.server_id();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let plan = ops.sync_preview(pull(PullStrategy::default())).unwrap();
    let error = ops
        .sync_execute(&plan, |event| {
            if event.stage == SyncStage::FastForwarding {
                s.write("file", b"appeared during fetch");
            }
        })
        .unwrap_err();
    assert!(error.message.contains("抓取已完成"));
    assert_eq!(repo, s.open());
    assert_eq!(s.git(&["rev-parse", "origin/server"]), server);
    assert_eq!(
        fs::read(s.root.join("file")).unwrap(),
        b"appeared during fetch"
    );
    s.seed("file", b"diverged");
    let fresh = s.open();
    let ops = Operations::new(&fresh, &s.token);
    let ff = ops.sync_preview(pull(PullStrategy::default())).unwrap();
    let error = ops.sync_execute(&ff, |_| {}).unwrap_err();
    assert!(error.message.contains("分叉"), "{error}");
    let outgoing = ops.sync_preview(push("origin", "server", false)).unwrap();
    assert!(ops.sync_execute(&outgoing, |_| {}).is_err());
    assert_eq!(s.server_id(), server);
    assert_eq!(s.open(), fresh);
    assert!(!fresh.git_dir.join("MERGE_HEAD").exists());
}

#[test]
fn cancelled_transfers_and_interrupted_post_push_tracking_have_distinct_results() {
    let s = Sandbox::new();
    s.seed("file", b"base");
    publication(&s);
    let repo = s.open();
    let token = CancelToken::new();
    let ops = Operations::new(&repo, &token);
    let plan = ops
        .sync_preview(push("publish", "review/topic", true))
        .unwrap();
    let before = ops
        .sync_execute(&plan, |p| {
            if p.stage == SyncStage::Checking {
                token.cancel();
            }
        })
        .unwrap_err();
    assert_eq!(before.kind, ErrorKind::Cancelled);
    assert!(
        s.git(&["--git-dir=../publish.git", "for-each-ref"])
            .is_empty()
    );
    let token = CancelToken::new();
    let ops = Operations::new(&repo, &token);
    let partial = ops
        .sync_execute(&plan, |p| {
            if p.stage == SyncStage::Tracking {
                token.cancel();
            }
        })
        .unwrap_err();
    assert_eq!(partial.kind, ErrorKind::Cancelled);
    assert!(partial.message.contains("推送已成功"));
    assert_eq!(
        s.git(&["--git-dir=../publish.git", "rev-parse", "HEAD"]),
        s.git(&["rev-parse", "HEAD"])
    );
    let token = CancelToken::new();
    let ops = Operations::new(&repo, &token);
    assert!(ops.sync_options().unwrap().upstream.is_none());
    let selected = ops.sync_preview(fetch("publish")).unwrap();
    let cancelled = ops
        .sync_execute(&selected, |p| {
            if p.stage == SyncStage::Connecting {
                token.cancel();
            }
        })
        .unwrap_err();
    assert_eq!(cancelled.kind, ErrorKind::Cancelled);
    assert!(cancelled.message.contains("取消"));
}

#[test]
fn stale_or_alias_targets_never_write_or_leak_secret_configuration() {
    let s = Sandbox::new();
    s.seed("file", b"base");
    s.local_remote();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let server = s.server_id();
    let plan = ops.sync_preview(push("origin", "server", false)).unwrap();
    s.git(&["config", "remote.origin.pushurl", "../PRIVATE-OTHER.git"]);
    let mut connected = false;
    let err = ops
        .sync_execute(&plan, |p| connected |= p.stage == SyncStage::Connecting)
        .unwrap_err();
    assert!(!connected);
    assert!(!format!("{plan:?} {err}").contains("PRIVATE"));
    s.git(&[
        "config",
        "remote.origin.pushurl",
        "https://alice:SECRET@fixture.invalid/project.git",
    ]);
    let err = ops
        .sync_preview(push("origin", "server", false))
        .unwrap_err();
    assert!(!format!("{err:?}").contains("SECRET"));
    s.git(&["config", "--unset", "remote.origin.pushurl"]);
    s.git(&[
        "symbolic-ref",
        "refs/remotes/origin/redirect",
        "refs/heads/main",
    ]);
    assert!(ops.sync_preview(fetch("origin")).is_err());
    assert!(ops.sync_preview(push("origin", "redirect", false)).is_err());
    assert_eq!(s.server_id(), server);
    assert_eq!(repo, s.open());
}
