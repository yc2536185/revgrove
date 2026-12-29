//! All commits, refs and worktree edits are confined to fresh local fixtures.
#[path = "sequence/fixture.rs"]
#[allow(dead_code)]
mod fixture;
use fixture::{FILE, Fixture};
use revgrove_git::{CancelToken, ErrorKind};
use revgrove_operations::{Operations, interactive::ReplayKind};
use std::fs;

fn series() -> (Fixture, String, String) {
    let s = Fixture::new();
    s.git(&["switch", "-qc", "topic"]);
    fs::write(s.root.join("目录 [x].txt"), "first\n").unwrap();
    s.git(&["add", "--", "目录 [x].txt"]);
    s.git(&[
        "commit",
        "-qm",
        "第一步\n\n详细说明",
        "--author=Test Author <author@example.invalid>",
    ]);
    let first = s.oid("HEAD");
    s.commit("second\n", "第二步");
    let second = s.oid("HEAD");
    s.git(&["switch", "-q", "main"]);
    (s, first, second)
}

fn assert_idle(s: &Fixture) {
    let admin = s.root.join(".git");
    for name in [
        "sequencer",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "MERGE_HEAD",
        "rebase-merge",
        "rebase-apply",
        "index.lock",
        "HEAD.lock",
    ] {
        assert!(!admin.join(name).exists(), "unexpected {name}");
    }
}

#[test]
fn reversed_mixed_case_selection_is_deduplicated_then_published_in_parent_order() {
    let (s, first, second) = series();
    fs::write(s.root.join("target-only"), "keep").unwrap();
    s.git(&["add", "target-only"]);
    s.git(&["commit", "-qm", "local"]);
    let repo = s.open();
    let original = s.oid("HEAD");
    let index = fs::read(repo.git_dir.join("index")).unwrap();
    let refs = s.git(&["show-ref"]);
    let ops = Operations::new(&repo, &s.cancel);
    let plan = ops
        .preview_replay(
            ReplayKind::Pick,
            &[second.clone(), first.to_uppercase(), first.clone()],
        )
        .unwrap();
    assert_eq!(plan.duplicates(), 1);
    assert_eq!(plan.commits().len(), 2);
    assert_eq!(plan.commits()[0].source, first);
    assert_eq!(plan.commits()[1].source, second);
    assert_eq!(plan.commits()[1].result, plan.target());
    assert!(plan.commits()[0].message.contains("详细说明"));
    assert!(plan.commits()[0].author.contains("Test Author"));
    assert!(plan.confirmation().starts_with("PICK 2 "));
    assert!(!s.run(&["cat-file", "-e", plan.target()]).status.success());
    assert!(ops.confirm_replay(&plan, "PICK 2").is_err());
    assert_eq!(s.git(&["show-ref"]), refs);
    assert_eq!(fs::read(repo.git_dir.join("index")).unwrap(), index);
    assert!(!s.root.join("目录 [x].txt").exists());
    ops.confirm_replay(&plan, plan.confirmation()).unwrap();
    assert_eq!(s.oid("HEAD"), plan.target());
    assert_eq!(s.oid("HEAD~1"), plan.commits()[0].result);
    assert_eq!(s.oid("HEAD~2"), original);
    assert_eq!(s.oid(plan.recovery_branch()), original);
    assert_eq!(s.oid("topic"), second);
    assert_eq!(
        s.git(&["log", "-1", "--format=%ae", "HEAD~1"]),
        "author@example.invalid"
    );
    assert!(
        s.git(&["log", "-1", "--format=%B", "HEAD"])
            .contains(&second)
    );
    assert_eq!(fs::read_to_string(s.root.join(FILE)).unwrap(), "second\n");
    assert_eq!(
        fs::read_to_string(s.root.join("target-only")).unwrap(),
        "keep"
    );
    assert!(s.git(&["status", "--porcelain"]).is_empty());
    assert!(ops.confirm_replay(&plan, plan.confirmation()).is_err());
    assert_idle(&s);
}

#[test]
fn revert_applies_inverse_deltas_newest_first_and_keeps_the_original_history() {
    let (s, first, second) = series();
    s.git(&["switch", "-q", "topic"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let base_tree = s.oid("main^{tree}");
    let plan = ops
        .preview_replay(ReplayKind::Revert, &[first.clone(), second.clone()])
        .unwrap();
    assert_eq!(plan.commits()[0].source, second);
    assert_eq!(plan.commits()[1].source, first);
    assert!(plan.confirmation().starts_with("REVERT 2 "));
    ops.confirm_replay(&plan, plan.confirmation()).unwrap();
    assert_eq!(s.oid("HEAD^{tree}"), base_tree);
    assert_eq!(s.oid("HEAD~2"), second);
    assert_eq!(s.oid(plan.recovery_branch()), second);
    assert!(s.git(&["log", "-1", "--format=%B"]).contains(&first));
    assert_eq!(s.oid("HEAD"), plan.target());
    assert_idle(&s);
}

#[test]
fn second_step_conflict_cannot_leave_the_first_step_in_the_source() {
    let (s, first, second) = series();
    s.commit("different\n", "local conflicting edit");
    let repo = s.open();
    let index = fs::read(repo.git_dir.join("index")).unwrap();
    let before = s.git(&["show-ref"]);
    let objects = s.git(&["count-objects", "-v"]);
    let err = Operations::new(&repo, &s.cancel)
        .preview_replay(ReplayKind::Pick, &[first, second.clone()])
        .err()
        .unwrap();
    assert!(
        err.message.contains("第 2 步")
            && err.message.contains(&second[..10])
            && err.message.contains("冲突"),
        "{err}"
    );
    assert_eq!(s.git(&["count-objects", "-v"]), objects);
    assert_eq!(s.git(&["show-ref"]), before);
    assert_eq!(fs::read(repo.git_dir.join("index")).unwrap(), index);
    assert!(!s.root.join("目录 [x].txt").exists());
    assert_eq!(
        fs::read_to_string(s.root.join(FILE)).unwrap(),
        "different\n"
    );
    assert_idle(&s);
}

#[test]
fn already_applied_equal_tree_missing_parent_merge_and_root_never_produce_a_batch() {
    let (s, first, second) = series();
    let root = s.oid("HEAD");
    let rows = vec![first.clone(), second.clone()];
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    for invalid in [
        vec![root, first.clone()],
        vec![first.clone(), first.clone()],
        vec![first.clone(), "--all".into()],
    ] {
        assert!(ops.preview_replay(ReplayKind::Pick, &invalid).is_err());
    }
    assert!(ops.preview_replay(ReplayKind::Revert, &rows).is_err());
    s.git(&["cherry-pick", "-x", &first]);
    let current = s.open();
    let err = Operations::new(&current, &s.cancel)
        .preview_replay(ReplayKind::Pick, &rows)
        .err()
        .unwrap();
    assert!(err.message.contains("为空"), "{err}");
    s.git(&["switch", "-q", "topic"]);
    s.commit("third\n", "third");
    let third = s.oid("HEAD");
    let current = s.open();
    let ops = Operations::new(&current, &s.cancel);
    assert!(ops.preview_replay(ReplayKind::Pick, &rows).is_err());
    assert!(
        ops.preview_replay(ReplayKind::Revert, &[first, third.clone()])
            .is_err()
    );
    s.git(&["switch", "-q", "main"]);
    s.git(&["merge", "--no-ff", "-qm", "merge", "topic"]);
    let current = s.open();
    assert!(
        Operations::new(&current, &s.cancel)
            .preview_replay(ReplayKind::Revert, &[third, s.oid("HEAD")])
            .is_err()
    );
    assert_idle(&s);
}

#[test]
fn late_dirty_files_signing_policy_identity_and_cancellation_keep_the_plan_unpublished() {
    let (s, first, second) = series();
    let before = s.git(&["show-ref"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let plan = ops
        .preview_replay(ReplayKind::Pick, &[first, second])
        .unwrap();
    let apply = || ops.confirm_replay(&plan, plan.confirmation());
    let cancel = CancelToken::new();
    cancel.cancel();
    assert_eq!(
        Operations::new(&repo, &cancel)
            .confirm_replay(&plan, plan.confirmation())
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    fs::write(s.root.join(FILE), "dirty\n").unwrap();
    assert!(apply().is_err());
    assert_eq!(fs::read_to_string(s.root.join(FILE)).unwrap(), "dirty\n");
    fs::write(s.root.join(FILE), "base\n").unwrap();
    s.git(&["config", "commit.gpgsign", "true"]);
    assert!(apply().is_err());
    s.git(&["config", "commit.gpgsign", "false"]);
    s.git(&["config", "user.email", "changed@example.invalid"]);
    assert!(apply().is_err());
    assert_eq!(s.git(&["show-ref"]), before);
    assert!(!s.run(&["cat-file", "-e", plan.target()]).status.success());
    assert_idle(&s);
}
