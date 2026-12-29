use super::{CancelToken, Operations, Sandbox, fs};
use revgrove_operations::{BranchObservation, DeleteBranchesPlan};

#[test]
fn delete_many_reports_actual_ref_lock_failure_and_never_retries_or_unlocks() {
    let s = Sandbox::new();
    s.seed("file", b"base");
    for name in ["one", "two", "three", "other", "revgrove/recovery/check"] {
        s.git(&["branch", name]);
    }
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let id = repo.head.as_ref().unwrap();
    let targets = ["one", "three", "two"].map(|n| (n.to_owned(), id.clone()));
    let preview = ops.delete_branches_preview(&targets).unwrap();
    let lock = repo.common_dir.join("refs/heads/two.lock");
    fs::write(&lock, b"external owner").unwrap();
    let (result, report) = ops.delete_branches_with_report(&preview);
    assert!(result.is_err());
    let report = report.unwrap();
    assert!(report.attempted);
    assert_eq!(report.states.len(), targets.len());
    assert_eq!(fs::read(&lock).unwrap(), b"external owner");
    for ((name, _), state) in preview.targets().iter().zip(&report.states) {
        let actual = s.git(&[
            "for-each-ref",
            "--format=%(objectname)",
            &format!("refs/heads/{name}"),
        ]);
        if actual.is_empty() {
            assert_eq!(*state, BranchObservation::Missing);
        } else {
            assert_eq!(actual.trim_ascii_end(), id.as_bytes());
            assert_eq!(*state, BranchObservation::Unchanged);
        }
    }
    assert_eq!(report.states[2], BranchObservation::Unchanged);
    for n in ["other", "revgrove/recovery/check"] {
        assert_eq!(s.git(&["rev-parse", n]).trim_ascii_end(), id.as_bytes());
    }
}

#[test]
fn delete_many_shows_moved_missing_and_residual_settings_only_for_approved_local_branches() {
    let s = Sandbox::new();
    s.seed("f", b"one");
    let initial = s.open().head.unwrap();
    for name in ["a", "b", "c", "d", "outside"] {
        s.git(&["branch", name]);
    }
    s.git(&["config", "branch.d.description", "PRIVATE DESCRIPTION"]);
    s.git(&["tag", "a"]);
    s.seed("f", b"two");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let selection = ["d", "c", "a", "b"].map(|n| (n.to_owned(), initial.clone()));
    let plan = ops.delete_branches_preview(&selection).unwrap();
    s.git(&["update-ref", "-d", "refs/heads/a", &initial]);
    s.git(&["update-ref", "refs/heads/b", "HEAD", &initial]);
    s.git(&["update-ref", "-d", "refs/heads/d", &initial]);
    s.git(&["branch", "a/child"]);
    let (result, report) = ops.delete_branches_with_report(&plan);
    assert!(result.is_err());
    let report = report.unwrap();
    assert!(!report.attempted && !report.can_preview_again());
    assert_eq!(
        report.states,
        [
            BranchObservation::Missing,
            BranchObservation::Moved(repo.head.as_ref().unwrap().clone()),
            BranchObservation::Unchanged,
            BranchObservation::MissingWithSettings,
        ]
    );
    assert!(!report.summary().contains("PRIVATE"));
    assert_eq!(
        s.git(&["config", "branch.d.description"]),
        b"PRIVATE DESCRIPTION\n"
    );
    assert_eq!(
        s.git(&["rev-parse", "refs/heads/c"]).trim_ascii_end(),
        initial.as_bytes()
    );
    assert_eq!(
        s.git(&["rev-parse", "refs/tags/a"]).trim_ascii_end(),
        initial.as_bytes()
    );
}

#[test]
fn delete_many_refuses_recovery_branches_oversize_batches_and_config_locks() {
    let s = Sandbox::new();
    s.seed("file", b"base");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let id = repo.head.as_ref().unwrap();
    s.git(&["branch", "sourcegit/recovery/old"]);
    assert!(DeleteBranchesPlan::protected("SourceGit/ReCoVeRy/old"));
    assert!(
        ops.delete_branches_preview(&[("sourcegit/recovery/old".into(), id.clone())])
            .is_err()
    );
    s.git(&["branch", "revgrove/recovery/kept"]);
    s.git(&["branch", "ordinary"]);
    assert!(
        ops.delete_branches_preview(&[("revgrove/recovery/kept".into(), id.clone())])
            .is_err()
    );
    let over = (0..=DeleteBranchesPlan::MAX_TARGETS)
        .map(|i| (format!("b{i}"), id.clone()))
        .collect::<Vec<_>>();
    assert!(
        ops.delete_branches_preview(&over)
            .unwrap_err()
            .message
            .contains("256")
    );
    let selection = [("ordinary".to_owned(), id.clone())];
    let preview = ops.delete_branches_preview(&selection).unwrap();
    let lock = repo.common_dir.join("config.lock");
    fs::write(&lock, b"other").unwrap();
    assert!(ops.delete_branches_preview(&selection).is_err());
    let (result, report) = ops.delete_branches_with_report(&preview);
    assert!(result.is_err());
    let report = report.unwrap();
    assert!(!report.attempted && report.can_preview_again());
    assert_eq!(report.states, [BranchObservation::Unchanged]);
    assert_eq!(fs::read(lock).unwrap(), b"other");
    let other = Sandbox::new();
    other.seed("file", b"other");
    let (_, foreign) =
        Operations::new(&other.open(), &other.token).delete_branches_with_report(&preview);
    assert_eq!(foreign.unwrap().states, [BranchObservation::Unknown]);
}

#[test]
fn branch_notes_preserve_multiline_text_and_other_config_and_can_be_cleared() {
    let s = Sandbox::new();
    s.seed("tracked", b"base");
    s.git(&["branch", "feature/中文.v1"]);
    s.git(&["config", "credential.helper", "PRIVATE_FIXTURE"]);
    let sibling = s.base.join("sibling");
    s.git(&[
        "worktree",
        "add",
        "-q",
        "--",
        sibling.to_str().unwrap(),
        "feature/中文.v1",
    ]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let target = repo.head.as_deref().unwrap();
    let desc = "第一行\n第二行 = \"限定\"";
    let config = repo.common_dir.join("config");
    let before = fs::read(&config).unwrap();
    let plan = ops
        .description_preview("feature/中文.v1", target, None, desc)
        .unwrap();
    assert_eq!(fs::read(&config).unwrap(), before);
    assert!(!plan.summary().contains("PRIVATE_FIXTURE"));
    assert!(!format!("{plan:?}").contains("第一行"));
    ops.description_execute(&plan).unwrap();
    assert_eq!(
        ops.branch_directory()
            .unwrap()
            .description("feature/中文.v1"),
        Some(desc)
    );
    assert_eq!(
        s.git(&[
            "-C",
            sibling.to_str().unwrap(),
            "config",
            "--local",
            "--get",
            "branch.feature/中文.v1.description"
        ]),
        format!("{desc}\n").as_bytes()
    );
    assert_eq!(
        s.git(&["config", "credential.helper"]),
        b"PRIVATE_FIXTURE\n"
    );
    assert!(ops.description_execute(&plan).is_err());
    let clear = ops
        .description_preview("feature/中文.v1", target, Some(desc), " ")
        .unwrap();
    ops.description_execute(&clear).unwrap();
    assert!(
        ops.branch_directory()
            .unwrap()
            .description("feature/中文.v1")
            .is_none()
    );
    assert_eq!(s.open(), repo);
    assert_eq!(
        s.git(&["-C", sibling.to_str().unwrap(), "status", "--porcelain"]),
        b""
    );
}

#[test]
fn stale_locked_duplicate_oversize_or_indirect_notes_do_not_touch_config() {
    let s = Sandbox::new();
    s.seed("a", b"1");
    s.git(&["branch", "topic"]);
    s.seed("a", b"2");
    let repo = s.open();
    let id = String::from_utf8(s.git(&["rev-parse", "topic"])).unwrap();
    let ops = Operations::new(&repo, &s.token);
    let preview = || ops.description_preview("topic", id.trim(), None, "note");
    let old = preview().unwrap();
    s.git(&["config", "branch.other.description", "another change"]);
    let file = repo.common_dir.join("config");
    let bytes = fs::read(&file).unwrap();
    assert!(ops.description_execute(&old).is_err());
    let fresh = preview().unwrap();
    let lock = repo.common_dir.join("config.lock");
    fs::write(&lock, b"held").unwrap();
    assert!(ops.description_execute(&fresh).is_err());
    assert_eq!(fs::read(&lock).unwrap(), b"held");
    fs::remove_file(&lock).unwrap();
    assert!(
        ops.description_preview("topic", id.trim(), None, &"x".repeat(8193))
            .is_err()
    );
    s.git(&["symbolic-ref", "refs/heads/alias", "refs/heads/topic"]);
    assert!(
        ops.description_preview("alias", id.trim(), None, "bad")
            .is_err()
    );
    s.git(&["update-ref", "refs/heads/topic", "HEAD", id.trim()]);
    assert!(ops.description_execute(&fresh).is_err());
    assert_eq!(fs::read(&file).unwrap(), bytes);
    s.git(&["config", "--add", "branch.topic.description", "one"]);
    s.git(&["config", "--add", "branch.topic.description", "two"]);
    assert!(!ops.branch_directory().unwrap().editable("topic"));
    assert!(
        ops.description_preview("topic", repo.head.as_deref().unwrap(), Some("one"), "bad")
            .is_err()
    );
    assert_eq!(
        s.git(&["config", "--get-all", "branch.topic.description"]),
        b"one\ntwo\n"
    );
}

#[test]
fn delete_many_rechecks_every_ref_setting_and_checkout_before_any_delete() {
    let s = Sandbox::new();
    s.seed("file", b"base");
    let first = s.open().head.unwrap();
    for name in ["first", "分支/第二", "keep"] {
        s.git(&["branch", name]);
    }
    s.git(&["tag", "first"]);
    s.seed("file", b"tip");
    s.write("file", b"uncommitted");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let set = [
        ("first".into(), first.clone()),
        ("分支/第二".into(), first.clone()),
    ];
    let preview = || ops.delete_branches_preview(&set);
    let plan = preview().unwrap();
    assert_eq!(plan.targets(), set);
    s.git(&["update-ref", "refs/heads/分支/第二", "HEAD", &first]);
    assert!(ops.delete_branches_execute(&plan).is_err());
    assert!(preview().is_err());
    s.git(&["update-ref", "refs/heads/分支/第二", &first, "HEAD"]);
    let plan = preview().unwrap();
    s.git(&[
        "config",
        "branch.分支/第二.description",
        "PRIVATE_DESCRIPTION",
    ]);
    assert!(ops.delete_branches_execute(&plan).is_err());
    let plan = preview().unwrap();
    assert!(!format!("{plan:?}").contains("PRIVATE_DESCRIPTION"));
    let sibling = s.base.join("占用");
    ops.worktree_add(&sibling, "分支/第二").unwrap();
    assert!(ops.delete_branches_execute(&plan).is_err());
    assert!(preview().is_err());
    assert_eq!(s.git(&["branch", "--list", "first"]), b"  first\n");
    s.git(&["worktree", "remove", "--", sibling.to_str().unwrap()]);
    let cancelled = CancelToken::new();
    cancelled.cancel();
    assert!(
        Operations::new(&repo, &cancelled)
            .delete_branches_execute(&preview().unwrap())
            .is_err()
    );
    ops.delete_branches_execute(&preview().unwrap()).unwrap();
    assert!(
        s.git(&["branch", "--list", "first", "分支/第二"])
            .is_empty()
    );
    assert_eq!(s.git(&["tag", "--list", "first"]), b"first\n");
    assert_eq!(s.git(&["branch", "--list", "keep"]), b"  keep\n");
    assert_eq!(fs::read(s.root.join("file")).unwrap(), b"uncommitted");
    assert_eq!(s.open(), repo);
}

#[test]
fn delete_many_rejects_the_current_branch_unmerged_work_aliases_and_unmerged_upstreams() {
    let s = Sandbox::new();
    s.seed("a", b"base");
    s.git(&["branch", "base"]);
    s.git(&["switch", "-c", "private"]);
    s.seed("a", b"private");
    let exclusive = s.open().head.unwrap();
    s.git(&["switch", "main"]);
    s.seed("a", b"main");
    s.git(&["branch", "--track", "review", "base"]);
    s.git(&["update-ref", "refs/heads/review", "HEAD"]);
    s.git(&["symbolic-ref", "refs/heads/alias", "refs/heads/review"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let head = repo.head.clone().unwrap();
    for bad in ["review", "main", "alias", "refs/heads/main", "missing"] {
        assert!(
            ops.delete_branches_preview(&[(bad.into(), head.clone())])
                .is_err()
        );
    }
    assert!(
        ops.delete_branches_preview(&[("private".into(), exclusive)])
            .is_err()
    );
    assert!(ops.delete_branches_preview(&[]).is_err());
    assert_eq!(s.git(&["branch", "--list", "review"]), b"  review\n");
}

#[test]
fn directory_upstreams_do_not_confuse_remote_local_and_tag_names() {
    let s = Sandbox::new();
    s.seed("a", b"data");
    s.git(&["remote", "add", "origin", "."]);
    s.git(&["update-ref", "refs/remotes/origin/topic", "HEAD"]);
    s.git(&["branch", "--track", "local", "refs/remotes/origin/topic"]);
    s.git(&["branch", "origin/topic"]);
    s.git(&["tag", "origin/topic"]);
    s.git(&["branch", "--track", "other", "refs/heads/origin/topic"]);
    let repo = s.open();
    let directory = Operations::new(&repo, &s.token).branch_directory().unwrap();
    assert_eq!(
        directory.upstream("local"),
        Some("refs/remotes/origin/topic")
    );
    assert_eq!(directory.upstream("other"), Some("refs/heads/origin/topic"));
}
