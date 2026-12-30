mod management;
mod retained;
mod review;
use super::{CancelToken, ErrorKind, Operations, Sandbox, fs};
use revgrove_operations::ReferenceAction as Action;

fn rename(from: &str, to: &str) -> Action {
    Action::RenameBranch {
        from: from.into(),
        to: to.into(),
    }
}

fn delete(name: &str) -> Action {
    Action::DeleteBranch { name: name.into() }
}

fn tag(name: &str, target: &str, message: Option<&str>) -> Action {
    Action::CreateTag {
        name: name.into(),
        target: target.into(),
        message: message.map(str::to_owned),
    }
}

fn remove_tag(name: &str) -> Action {
    Action::DeleteTag { name: name.into() }
}

#[test]
fn create_at_an_exact_commit_does_not_checkout_or_reuse_a_racing_name() {
    let s = Sandbox::new();
    s.seed("my file", b"version one");
    let first = s.open().head.unwrap();
    s.seed("my file", b"version two");
    s.write("my file", b"uncommitted");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let create = |name: &str, target: &str| Action::CreateBranch {
        name: name.into(),
        target: target.into(),
    };
    for action in [
        create("main", &first),
        create("refs/heads/trap", &first),
        create("-f", &first),
        create("bad", "HEAD~1"),
        create("bad", &first[..12]),
    ] {
        assert!(ops.reference_preview(action).is_err());
    }
    let plan = ops.reference_preview(create("topic/race", &first)).unwrap();
    s.git(&["branch", "topic/race"]);
    assert!(ops.reference_execute(&plan).is_err());
    assert_eq!(
        s.git(&["rev-parse", "topic/race"]),
        s.git(&["rev-parse", "HEAD"])
    );
    let plan = ops.reference_preview(create("topic/原版", &first)).unwrap();
    assert!(plan.summary().contains(&first));
    ops.reference_execute(&plan).unwrap();
    assert_eq!(
        s.git(&["rev-parse", "refs/heads/topic/原版"]),
        format!("{first}\n").as_bytes()
    );
    assert_eq!(s.open(), repo);
    assert_eq!(fs::read(s.root.join("my file")).unwrap(), b"uncommitted");
}

#[test]
fn dangling_symbolic_ref_cannot_redirect_a_new_branch_or_tag() {
    let s = Sandbox::new();
    s.seed("a", b"base");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let tag_action = tag("pending", repo.head.as_deref().unwrap(), None);
    let plan = ops.reference_preview(tag_action.clone()).unwrap();
    s.git(&["symbolic-ref", "refs/tags/pending", "refs/heads/unrelated"]);
    s.git(&["symbolic-ref", "refs/heads/alias", "refs/heads/unrelated"]);
    assert!(ops.reference_execute(&plan).is_err());
    assert!(ops.reference_preview(tag_action).is_err());
    assert!(ops.create_branch("alias").is_err());
    assert!(s.git(&["branch", "--list", "unrelated"]).is_empty());
}

#[test]
fn rename_current_preserves_config_and_dirty_files_and_binds_settings() {
    let s = Sandbox::new();
    s.seed("a", b"original");
    s.write("a", b"working");
    s.git(&["config", "branch.main.description", "private setting"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let request = rename("main", "开发/新名");
    let plan = ops.reference_preview(request.clone()).unwrap();
    assert_eq!(plan.action(), &request);
    assert!(!format!("{plan:?}").contains("private setting"));
    assert!(plan.summary().contains("开发/新名"));
    assert_eq!(repo, s.open());
    s.git(&["config", "branch.main.description", "new setting"]);
    assert!(ops.reference_execute(&plan).is_err());
    let fresh = ops.reference_preview(request).unwrap();
    ops.reference_execute(&fresh).unwrap();
    assert_eq!(s.open().branch.as_deref(), Some("开发/新名"));
    assert_eq!(s.open().head, repo.head);
    assert_eq!(
        s.git(&["config", "branch.开发/新名.description"]),
        b"new setting\n"
    );
    assert_eq!(fs::read(s.root.join("a")).unwrap(), b"working");
    assert!(ops.reference_execute(&fresh).is_err());
}

#[test]
fn branches_must_be_unoccupied_unambiguous_and_merged_before_deletion() {
    let s = Sandbox::new();
    s.seed("a", b"base");
    s.git(&["branch", "behind"]);
    s.seed("a", b"next");
    s.git(&["branch", "merged"]);
    s.git(&["branch", "--set-upstream-to=behind", "merged"]);
    s.git(&["switch", "-q", "-c", "only-here"]);
    s.seed("b", b"not merged");
    s.git(&["switch", "-q", "main"]);
    let other = s.base.join("other");
    s.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "occupied",
        "--",
        other.to_str().unwrap(),
        "HEAD",
    ]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    for blocked in [
        delete("main"),
        delete("occupied"),
        delete("only-here"),
        delete("merged"),
        rename("main", "merged"),
        rename("main", "merged/child"),
        rename("occupied", "new"),
        rename("@{-1}", "new"),
        rename("behind", "-f"),
    ] {
        assert!(
            ops.reference_preview(blocked.clone()).is_err(),
            "{blocked:?}"
        );
    }
    s.git(&["branch", "--unset-upstream", "merged"]);
    let plan = ops.reference_preview(delete("merged")).unwrap();
    assert!(plan.summary().contains("无法直接撤销"));
    ops.reference_execute(&plan).unwrap();
    assert!(s.git(&["branch", "--list", "merged"]).is_empty());
    assert_eq!(s.checkout_for_ref_test(&other), "occupied");
    assert_eq!(s.open(), repo);
}

#[test]
fn another_worktree_acquiring_a_branch_or_a_changed_oid_invalidates_the_preview() {
    let s = Sandbox::new();
    s.seed("a", b"base");
    let base = s.open().head.unwrap();
    s.seed("a", b"next");
    s.git(&["branch", "topic", &base]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let deleting = ops.reference_preview(delete("topic")).unwrap();
    s.git(&["update-ref", "refs/heads/topic", "HEAD", &base]);
    assert!(ops.reference_execute(&deleting).is_err());
    let moving = ops.reference_preview(rename("topic", "renamed")).unwrap();
    let path = s.base.join("another");
    ops.worktree_add(&path, "topic").unwrap();
    assert!(ops.reference_execute(&moving).is_err());
    assert_eq!(s.checkout_for_ref_test(&path), "topic");
    assert!(s.git(&["branch", "--list", "renamed"]).is_empty());
}

impl Sandbox {
    fn checkout_for_ref_test(&self, path: &std::path::Path) -> String {
        String::from_utf8(self.git(&["-C", path.to_str().unwrap(), "branch", "--show-current"]))
            .unwrap()
            .trim()
            .to_owned()
    }
}

#[test]
fn lightweight_and_annotated_tags_bind_the_exact_tag_object_and_keep_same_named_branch() {
    let s = Sandbox::new();
    s.seed("a", b"base");
    let repo = s.open();
    let id = repo.head.as_deref().unwrap();
    let ops = Operations::new(&repo, &s.token);
    s.git(&["branch", "v1"]);
    for request in [
        tag("v1", id, None),
        tag("版本/一", id, Some("--选项\n\n说明")),
    ] {
        let plan = ops.reference_preview(request.clone()).unwrap();
        ops.reference_execute(&plan).unwrap();
        assert!(ops.reference_preview(request).is_err());
    }
    assert_eq!(s.git(&["cat-file", "-t", "refs/tags/v1"]), b"commit\n");
    let name = "refs/tags/版本/一";
    assert_eq!(s.git(&["cat-file", "-t", name]), b"tag\n");
    assert!(
        s.git(&["cat-file", "-p", name])
            .ends_with("--选项\n\n说明\n".as_bytes())
    );
    let plan = ops.reference_preview(remove_tag("版本/一")).unwrap();
    let raw = String::from_utf8(s.git(&["rev-parse", name])).unwrap();
    assert!(plan.summary().contains(raw.trim()));
    assert!(plan.summary().contains(id));
    s.git(&["tag", "-d", "版本/一"]);
    s.git(&["tag", "-a", "-m", "different annotation", "版本/一", id]);
    assert!(ops.reference_execute(&plan).is_err());
    assert_ne!(s.git(&["rev-parse", name]), raw.as_bytes());
    for name in ["版本/一", "v1"] {
        let known = ops.reference_preview(remove_tag(name)).unwrap();
        assert!(known.summary().contains("无法直接撤销"));
        ops.reference_execute(&known).unwrap();
    }
    assert!(s.git(&["tag", "--list"]).is_empty());
    assert_eq!(
        s.git(&["rev-parse", "refs/heads/v1"]),
        s.git(&["rev-parse", "HEAD"])
    );
}

#[test]
fn malicious_names_symbolic_refs_cancelled_or_cross_repo_plans_and_signing_policy() {
    let s = Sandbox::new();
    s.seed("a", b"base");
    s.git(&["tag", "v1"]);
    s.git(&["symbolic-ref", "refs/tags/alias", "refs/tags/v1"]);
    let repo = s.open();
    let id = repo.head.as_deref().unwrap();
    let ops = Operations::new(&repo, &s.token);
    for invalid in [
        tag("-d", id, None),
        tag("v1/child", id, None),
        tag("new", "HEAD", None),
        tag("bad..tag", id, None),
        tag("empty", id, Some("  ")),
        remove_tag("alias"),
    ] {
        assert!(
            ops.reference_preview(invalid.clone()).is_err(),
            "{invalid:?}"
        );
    }
    let plan = ops.reference_preview(remove_tag("v1")).unwrap();
    let token = CancelToken::new();
    token.cancel();
    assert_eq!(
        Operations::new(&repo, &token)
            .reference_execute(&plan)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    let other = Sandbox::new();
    other.seed("a", b"base");
    let other_repo = other.open();
    assert!(
        Operations::new(&other_repo, &other.token)
            .reference_execute(&plan)
            .is_err()
    );
    s.git(&["config", "tag.gpgSign", "true"]);
    assert!(ops.reference_preview(tag("unsigned", id, None)).is_err());
    assert_eq!(
        s.git(&["rev-parse", "refs/tags/v1"]),
        s.git(&["rev-parse", "HEAD"])
    );
}
