use super::{CancelToken, ErrorKind, Operations, Sandbox, fs};
use revgrove_operations::CheckoutAction as Action;
mod advance;
mod auto;
mod direct;
mod direct_guards;
mod materialized;

fn topic(s: &Sandbox) -> String {
    s.seed(".gitignore", b"generated\n");
    s.seed("unrelated", b"base");
    s.seed("tracked", b"old");
    s.git(&["switch", "-c", "source"]);
    s.seed("tracked", b"new");
    s.seed("中文 [1]", b"from branch");
    s.write("generated", b"tracked on source");
    s.git(&["add", "-f", "generated"]);
    s.git(&["commit", "-q", "-m", "extra path"]);
    let id = s.open().head.unwrap();
    s.git(&["switch", "main"]);
    // The configured remote stays offline: no server or network is needed.
    let remote = s.base.join("offline server");
    s.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    s.git(&["update-ref", "refs/remotes/origin/feature/中文", &id]);
    id
}

fn track(branch: &str, switch: bool) -> Action {
    Action::Track {
        remote: "origin/feature/中文".into(),
        branch: branch.into(),
        switch,
    }
}

#[test]
fn tracking_creation_can_leave_the_checkout_as_is_or_switch_and_set_the_exact_upstream() {
    let s = Sandbox::new();
    let target = topic(&s);
    s.write("unrelated", b"saved index");
    s.git(&["add", "unrelated"]);
    s.write("unrelated", b"local work");
    s.write("extra", b"untracked");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let create = ops.checkout_preview(track("only-create", false)).unwrap();
    assert_eq!(create.target(), target);
    assert!(create.affected().is_empty());
    assert!(!format!("{create:?}").contains("offline server"));
    assert!(s.git(&["branch", "--list", "only-create"]).is_empty());
    ops.checkout_execute(&create).unwrap();
    assert_eq!(s.open(), repo);
    assert_eq!(s.git(&["config", "branch.only-create.remote"]), b"origin\n");
    assert_eq!(
        s.git(&["config", "branch.only-create.merge"]),
        "refs/heads/feature/中文\n".as_bytes()
    );
    assert_eq!(fs::read(s.root.join("tracked")).unwrap(), b"old");
    assert!(ops.checkout_execute(&create).is_err());

    let switch = ops.checkout_preview(track("my/分支", true)).unwrap();
    assert_eq!(switch.affected().len(), 3);
    assert!(switch.summary().contains("origin/feature/中文"));
    ops.checkout_execute(&switch).unwrap();
    assert_eq!(s.open().head.as_deref(), Some(target.as_str()));
    assert_eq!(s.open().branch.as_deref(), Some("my/分支"));
    assert_eq!(
        s.git(&["rev-parse", "--symbolic-full-name", "@{u}"]),
        "refs/remotes/origin/feature/中文\n".as_bytes()
    );
    assert_eq!(s.index("unrelated"), b"saved index");
    assert_eq!(fs::read(s.root.join("unrelated")).unwrap(), b"local work");
    assert_eq!(fs::read(s.root.join("extra")).unwrap(), b"untracked");
    assert_eq!(fs::read(s.root.join("tracked")).unwrap(), b"new");
}

#[test]
fn local_switch_uses_the_branch_even_with_a_same_name_tag_and_rechecks_the_index() {
    let s = Sandbox::new();
    let target = topic(&s);
    s.git(&["tag", "source", "HEAD"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let action = Action::Local("source".into());
    let first = ops.checkout_preview(action.clone()).unwrap();
    assert_eq!(first.target(), target);
    assert_eq!(first.affected().len(), 3);
    assert_eq!(s.open(), repo);

    // The staged version is absent from both trees. It must survive a
    // switch and the original confirmation cannot approve a new index.
    s.write("unrelated", b"saved index");
    s.git(&["add", "unrelated"]);
    s.write("unrelated", b"local work");
    assert!(ops.checkout_execute(&first).is_err());
    assert_eq!(s.open(), repo);
    assert_eq!(s.index("unrelated"), b"saved index");
    let fresh = ops.checkout_preview(action).unwrap();
    ops.checkout_execute(&fresh).unwrap();
    assert_eq!(s.open().head, Some(target));
    assert_eq!(s.open().branch.as_deref(), Some("source"));
    assert_eq!(
        s.git(&["rev-parse", "refs/tags/source"]),
        s.git(&["rev-parse", "main"])
    );
    assert_eq!(fs::read(s.root.join("tracked")).unwrap(), b"new");
    assert_eq!(s.index("unrelated"), b"saved index");
    assert_eq!(fs::read(s.root.join("unrelated")).unwrap(), b"local work");
}

#[test]
fn local_switch_rechecks_checkout_occupancy_and_target_branch_identity() {
    let s = Sandbox::new();
    let target = topic(&s);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let action = Action::Local("source".into());
    let prior = ops.checkout_preview(action.clone()).unwrap();
    s.git(&["update-ref", "refs/heads/source", "HEAD", &target]);
    assert!(ops.checkout_execute(&prior).is_err());
    s.git(&["update-ref", "refs/heads/source", &target, "HEAD"]);
    let prior = ops.checkout_preview(action.clone()).unwrap();
    s.git(&["config", "branch.source.description", "external edit"]);
    assert!(ops.checkout_execute(&prior).is_err());
    let prior = ops.checkout_preview(action.clone()).unwrap();
    let path = s.base.join("占用 工作树");
    ops.worktree_add(&path, "source").unwrap();
    assert!(ops.checkout_execute(&prior).is_err());
    assert!(ops.checkout_preview(action).is_err());
    assert_eq!(s.open(), repo);
    assert_eq!(fs::read(s.root.join("tracked")).unwrap(), b"old");
}

#[test]
fn tracked_dirty_ignored_hidden_linked_or_untracked_destinations_are_not_overwritten() {
    let s = Sandbox::new();
    let id = topic(&s);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let preview = ops.checkout_preview(Action::Detach(id)).unwrap();
    s.write("generated", b"local build");
    assert!(ops.checkout_execute(&preview).is_err());
    assert!(ops.checkout_preview(track("reject", true)).is_err());
    assert_eq!(fs::read(s.root.join("generated")).unwrap(), b"local build");
    fs::remove_file(s.root.join("generated")).unwrap();
    s.write("中文 [1]", b"local bytes");
    assert!(
        ops.checkout_preview(Action::Local("source".into()))
            .is_err()
    );
    fs::remove_file(s.root.join("中文 [1]")).unwrap();
    s.write("tracked", b"local edits");
    assert!(ops.checkout_execute(&preview).is_err());
    s.git(&["update-index", "--assume-unchanged", "tracked"]);
    assert!(ops.checkout_execute(&preview).is_err());
    s.git(&["update-index", "--no-assume-unchanged", "tracked"]);
    s.write("tracked", b"old");
    let hardlink = s.base.join("hardlink");
    fs::hard_link(s.root.join("tracked"), &hardlink).unwrap();
    assert!(ops.checkout_execute(&preview).is_err());
    assert_eq!(fs::read(hardlink).unwrap(), b"old");
    assert_eq!(s.open(), repo);
    assert!(s.git(&["branch", "--list", "reject"]).is_empty());
}

#[test]
fn detached_checkout_never_leaves_an_unreferenced_commit_behind() {
    let s = Sandbox::new();
    let target = topic(&s);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    for bad in ["source", &target[..12], "HEAD~1", "--force"] {
        assert!(ops.checkout_preview(Action::Detach(bad.into())).is_err());
    }
    let plan = ops
        .checkout_preview(Action::Detach(target.clone()))
        .unwrap();
    let cancelled = CancelToken::new();
    cancelled.cancel();
    assert_eq!(
        Operations::new(&repo, &cancelled)
            .checkout_execute(&plan)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    ops.checkout_execute(&plan).unwrap();
    let current = s.open();
    assert_eq!(current.head.as_ref(), Some(&target));
    assert!(current.branch.is_none());
    assert!(
        Operations::new(&current, &s.token)
            .checkout_preview(Action::Detach(target))
            .is_err()
    );
    s.seed("detached", b"valuable work");
    let detached = s.open();
    let ops = Operations::new(&detached, &s.token);
    assert!(ops.switch_branch("main").is_err());
    assert_eq!(s.open(), detached);
    ops.create_branch("retained").unwrap();
    let plan = ops.checkout_preview(Action::Local("main".into())).unwrap();
    ops.checkout_execute(&plan).unwrap();
    assert_eq!(s.open(), repo);
    assert_eq!(
        s.git(&["cat-file", "blob", "refs/heads/retained:detached"]),
        b"valuable work"
    );
}

#[test]
fn checkout_accepts_expected_crlf_bytes_but_refuses_custom_filters_in_the_target() {
    let s = Sandbox::new();
    s.git(&["config", "core.autocrlf", "true"]);
    s.seed("line.txt", b"first\r\n");
    s.git(&["switch", "-c", "topic"]);
    s.seed("line.txt", b"second\r\n");
    s.git(&["switch", "main"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let plan = ops.checkout_preview(Action::Local("topic".into())).unwrap();
    ops.checkout_execute(&plan).unwrap();
    assert_eq!(fs::read(s.root.join("line.txt")).unwrap(), b"second\r\n");
    s.seed(".gitattributes", b"*.txt filter=custom\n");
    s.git(&["switch", "main"]);
    assert_eq!(s.open(), repo);
    assert!(ops.checkout_preview(Action::Local("topic".into())).is_err());
    assert_eq!(fs::read(s.root.join("line.txt")).unwrap(), b"first\r\n");
}

#[test]
fn tracking_setup_rejects_stale_origin_ambiguous_mappings_and_aliases() {
    let s = Sandbox::new();
    let id = topic(&s);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let action = track("candidate", true);
    let plan = ops.checkout_preview(action.clone()).unwrap();
    s.git(&["remote", "set-url", "origin", "another offline path"]);
    assert!(ops.checkout_execute(&plan).is_err());
    let plan = ops.checkout_preview(action.clone()).unwrap();
    s.git(&[
        "update-ref",
        "refs/remotes/origin/feature/中文",
        "HEAD",
        &id,
    ]);
    assert!(ops.checkout_execute(&plan).is_err());
    s.git(&[
        "config",
        "remote.other.fetch",
        "+refs/heads/*:refs/remotes/origin/*",
    ]);
    assert!(ops.checkout_preview(action.clone()).is_err());
    s.git(&["config", "--unset", "remote.other.fetch"]);
    s.git(&[
        "symbolic-ref",
        "refs/remotes/origin/feature/中文",
        "refs/heads/main",
    ]);
    assert!(ops.checkout_preview(action).is_err());
    assert!(s.git(&["branch", "--list", "candidate"]).is_empty());
    assert_eq!(s.open(), repo);
}
