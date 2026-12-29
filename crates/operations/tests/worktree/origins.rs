use super::{Operations, Path, Sandbox, Source, add, fs};
use revgrove_operations::WorktreePlan;

#[test]
fn relative_sibling_from_linked_checkout_binds_the_absolute_destination() {
    let s = Sandbox::new();
    s.seed("seed", b"start");
    let source = s.base.join("checkout").join("linked");
    s.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "linked",
        "--",
        source.to_str().unwrap(),
        "HEAD",
    ]);
    let repo = s.checkout(&source);
    let ops = Operations::new(&repo, &s.token);
    // Keep the exact displayed path assertion independent of the input separators.
    let target = s.base.join("checkout").join("并列目录").join("修复");
    let entry = Path::new("../并列目录/./修复");
    let request = Source::New {
        branch: "修复".into(),
        start: repo.head.clone().unwrap(),
    };
    let plan = ops.worktree_preview(add(entry, request.clone())).unwrap();
    assert_eq!(plan.action(), &add(&target, request.clone()));
    assert_eq!(plan.affected(), std::slice::from_ref(&target));
    assert!(plan.summary().contains(target.to_str().unwrap()));
    assert!(!target.parent().unwrap().exists());
    fs::create_dir(target.parent().unwrap()).unwrap();
    assert!(ops.worktree_execute(&plan).is_err());
    assert!(!target.exists());
    assert!(s.git(&["branch", "--list", "修复"]).is_empty());
    let fresh = ops.worktree_preview(add(entry, request)).unwrap();
    ops.worktree_execute(&fresh).unwrap();
    let created = s.checkout(&target);
    assert_eq!(created.branch.as_deref(), Some("修复"));
    assert_eq!(created.common_dir, repo.common_dir);
    assert_eq!(created.head, repo.head);
    assert_eq!(s.checkout(&source), repo);
}

#[test]
fn invalid_locations_cannot_be_normalized_into_valid_paths() {
    let root = std::env::temp_dir().join("worktree");
    let resolve = |text: &str| WorktreePlan::resolve_path(&root, Path::new(text));
    assert_eq!(resolve("子目录/目标").unwrap(), root.join("子目录/目标"));
    assert_eq!(
        resolve("../兄弟").unwrap(),
        root.parent().unwrap().join("兄弟")
    );
    assert!(WorktreePlan::resolve_path(Path::new("relative"), Path::new("target")).is_err());
    for text in [
        "",
        ".GiT/../shadow",
        "foo/.git/links",
        "a\tb",
        "bad\0folder",
    ] {
        assert!(resolve(text).is_err(), "{text}");
    }
    let above_volume = "../".repeat(root.components().count() + 1);
    assert!(resolve(&format!("{above_volume}outside")).is_err());
    #[cfg(windows)]
    for text in [
        r"C:topic",
        r"\topic",
        r"/topic",
        r"new:stream",
        r"dir\file:stream",
        r"C:\target\name:stream",
        r"\\.\device",
        r"..\Nul.txt",
        r"dir\COM4 .log",
        r"dir\LPT²",
        r".git.\..\hidden",
        r"folder \name",
    ] {
        assert!(resolve(text).is_err(), "{text}");
    }
}

#[test]
fn annotated_tag_is_pinned_by_object_even_when_the_same_commit_is_retagged() {
    let s = Sandbox::new();
    s.seed("file", b"start");
    let original = s.open().head.unwrap();
    s.git(&["tag", "-a", "-m", "first annotation", "版本/一"]);
    s.git(&["branch", "版本/一"]);
    s.seed("file", b"second");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let dest = s.base.join("标签 工作树");
    let tag = |branch| Source::Tag {
        name: "版本/一".into(),
        branch,
    };
    let stale = ops.worktree_preview(add(&dest, tag(None))).unwrap();
    assert!(!dest.exists());
    s.git(&["tag", "-f", "-a", "-m", "replacement", "版本/一", &original]);
    assert!(ops.worktree_execute(&stale).is_err());
    assert!(!dest.exists());
    let plan = ops.worktree_preview(add(&dest, tag(None))).unwrap();
    assert!(plan.summary().contains("版本/一"));
    assert!(plan.summary().contains(&original));
    ops.worktree_execute(&plan).unwrap();
    let detached = s.checkout(&dest);
    assert!(detached.branch.is_none());
    assert_eq!(detached.head.as_ref(), Some(&original));
    assert_eq!(fs::read(dest.join("file")).unwrap(), b"start");
    let copy = s.base.join("with branch");
    let plan = ops
        .worktree_preview(add(&copy, tag(Some("修复/版本一".into()))))
        .unwrap();
    ops.worktree_execute(&plan).unwrap();
    assert_eq!(s.checkout(&copy).branch.as_deref(), Some("修复/版本一"));
    assert_eq!(s.checkout(&copy).head.as_ref(), Some(&original));
    assert_eq!(s.open(), repo);
}

#[test]
fn tracking_rechecks_private_config_and_can_copy_a_remote_tip_without_an_upstream() {
    let s = Sandbox::new();
    s.seed("base", b"x");
    s.tracked_remote();
    s.git(&["remote", "set-url", "origin", "offline-private-path"]);
    let old = s.open().head.unwrap();
    s.seed("file", b"later");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let dest = s.base.join("copy");
    let request = add(
        &dest,
        Source::Track {
            remote: "origin/topic".into(),
            branch: "topic".into(),
        },
    );
    let plan = ops.worktree_preview(request.clone()).unwrap();
    assert!(!format!("{plan:?}").contains("offline-private-path"));
    s.git(&["remote", "set-url", "origin", "moved-private-path"]);
    assert!(ops.worktree_execute(&plan).is_err());
    s.git(&[
        "config",
        "remote.other.fetch",
        "+refs/heads/*:refs/remotes/origin/*",
    ]);
    assert!(ops.worktree_preview(request.clone()).is_err());
    s.git(&["config", "--unset", "remote.other.fetch"]);
    s.git(&["config", "branch.topic.description", "previous copy"]);
    assert!(ops.worktree_preview(request).is_err());
    assert!(!dest.exists());
    assert!(s.git(&["branch", "--list", "topic"]).is_empty());
    for (n, branch) in [None, Some("other".to_owned())].into_iter().enumerate() {
        let path = s.base.join(format!("copy-{n}"));
        let source = Source::Remote {
            remote: "origin/topic".into(),
            branch: branch.clone(),
        };
        let plan = ops.worktree_preview(add(&path, source)).unwrap();
        ops.worktree_execute(&plan).unwrap();
        let target = s.checkout(&path);
        assert_eq!(target.head.as_ref(), Some(&old));
        assert_eq!(target.branch, branch);
    }
    assert_eq!(
        s.git(&["for-each-ref", "--format=%(upstream)", "refs/heads/other"]),
        b"\n"
    );
    assert_eq!(s.open(), repo);
}

#[test]
fn local_source_rechecks_branch_settings_and_rejects_indirect_tags() {
    let s = Sandbox::new();
    s.seed("base", b"start");
    s.git(&["branch", "test"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let path = s.base.join("target");
    let plan = ops
        .worktree_preview(add(&path, Source::Local("test".into())))
        .unwrap();
    s.git(&["config", "branch.test.description", "new settings"]);
    assert!(ops.worktree_execute(&plan).is_err());
    s.git(&["symbolic-ref", "refs/tags/alias", "refs/heads/test"]);
    for name in ["alias", "refs/tags/alias", "missing", "../test"] {
        assert!(
            ops.worktree_preview(add(
                &path,
                Source::Tag {
                    name: name.into(),
                    branch: None
                }
            ))
            .is_err()
        );
    }
    assert!(!path.exists());
    assert_eq!(s.open(), repo);
}
