use super::fixture::{FILE, Fixture};
use revgrove_operations::{Operations, sequence::Kind};
use std::{fs, path::Path};

#[test]
fn real_merge_conflicts_report_each_index_stage_and_are_worktree_local() {
    let s = Fixture::divergent();
    let linked = s.path("sibling");
    s.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "sibling",
        linked.to_str().unwrap(),
        "HEAD",
    ]);
    assert!(!s.run(&["merge", "--no-edit", "topic"]).status.success());
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let state = ops.sequence_state().unwrap();
    assert_eq!(state.kind, Some(Kind::Merge));
    assert_eq!(state.current, Some(s.oid("topic")));
    assert_eq!(state.original_head, repo.head);
    assert!(!state.can_continue && !state.can_skip && !state.can_abort);
    assert_eq!(state.conflicts.len(), 1);
    let file = &state.conflicts[0];
    assert_eq!(file.path, Path::new(FILE));
    for (stage, value) in [(1, &file.base), (2, &file.ours), (3, &file.theirs)] {
        let entry = value.as_ref().unwrap();
        assert_eq!(entry.mode, "100644");
        assert_eq!(entry.oid, s.oid(&format!(":{stage}:{FILE}")));
    }
    let sibling = repo.git().open(&linked, &s.cancel).unwrap();
    assert_eq!(sibling.common_dir, repo.common_dir);
    assert_ne!(sibling.git_dir, repo.git_dir);
    let other = Operations::new(&sibling, &s.cancel)
        .sequence_state()
        .unwrap();
    assert_eq!(other.kind, None);
    assert!(other.conflicts.is_empty());
    s.resolve("resolved\n");
    let state = ops.sequence_state().unwrap();
    assert!(state.conflicts.is_empty());
    assert!(state.can_continue);
    assert_eq!(state.staged, [Path::new(FILE)]);
}

#[test]
fn detects_native_cherry_pick_revert_and_rebase() {
    for (op, expected) in [
        ("cherry-pick", Kind::CherryPick),
        ("revert", Kind::Revert),
        ("rebase", Kind::Rebase),
    ] {
        let s = Fixture::divergent();
        let local = s.oid("HEAD");
        let topic = s.oid("topic");
        assert!(!s.run(&[op, "topic"]).status.success());
        let repo = s.open();
        let state = Operations::new(&repo, &s.cancel).sequence_state().unwrap();
        assert_eq!(state.kind, Some(expected), "{state:?}");
        assert_eq!(state.conflicts.len(), 1);
        assert!(!state.can_continue);
        assert_eq!(state.original_head, Some(local.clone()));
        if expected == Kind::Rebase {
            assert_eq!(state.current, Some(local));
            assert_eq!(state.original_branch.as_deref(), Some("main"));
        } else {
            assert_eq!(state.current, Some(topic));
        }
    }
}

#[test]
fn mailbox_conflict_is_not_mistaken_for_an_apply_backend_rebase() {
    let s = Fixture::divergent();
    let patch = s.run(&["format-patch", "--stdout", "-1", "topic"]);
    assert!(patch.status.success());
    let mail = s.path("change.mbox");
    fs::write(&mail, patch.stdout).unwrap();
    assert!(
        !s.run(&["am", "--3way", mail.to_str().unwrap()])
            .status
            .success()
    );
    let repo = s.open();
    let state = Operations::new(&repo, &s.cancel).sequence_state().unwrap();
    assert_eq!(state.kind, Some(Kind::Am), "{state:?}");
    assert!(!state.can_continue);
    assert_eq!(state.conflicts.len(), 1);
}

#[test]
fn modify_delete_conflict_keeps_missing_stage_and_survives_native_quit() {
    let s = Fixture::new();
    s.git(&["switch", "-q", "-c", "remove"]);
    s.git(&["--literal-pathspecs", "rm", "-q", "--", FILE]);
    s.git(&["commit", "-qm", "remove"]);
    s.git(&["switch", "-q", "main"]);
    s.commit("kept\n", "modify");
    assert!(!s.run(&["merge", "--no-edit", "remove"]).status.success());
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let before = ops.sequence_state().unwrap();
    let file = &before.conflicts[0];
    assert!(file.base.is_some() && file.ours.is_some() && file.theirs.is_none());
    s.git(&["merge", "--quit"]);
    let after = ops.sequence_state().unwrap();
    assert_eq!(after.kind, None);
    assert_eq!(after.conflicts, before.conflicts);
    assert!(!after.can_abort && !after.can_continue);
}

#[test]
fn apply_backend_rebase_uses_its_own_marker() {
    let s = Fixture::divergent();
    assert!(!s.run(&["rebase", "--apply", "topic"]).status.success());
    let repo = s.open();
    let state = Operations::new(&repo, &s.cancel).sequence_state().unwrap();
    assert_eq!(state.kind, Some(Kind::Rebase), "{state:?}");
    assert_eq!(state.conflicts.len(), 1);
}
