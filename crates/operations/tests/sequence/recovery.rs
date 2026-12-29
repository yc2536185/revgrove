use super::fixture::{FILE, Fixture};
use revgrove_operations::{
    Operations,
    sequence::{Action, Kind},
};
use std::{fs, path::Path};

pub fn pause(kind: Kind) -> Fixture {
    let s = Fixture::divergent();
    let topic = s.oid("topic");
    let action = match kind {
        Kind::Merge => Action::Merge(topic),
        Kind::CherryPick => Action::CherryPick(topic),
        Kind::Revert => Action::Revert(topic),
        Kind::Rebase => Action::Rebase(topic),
        Kind::Am => unreachable!(),
    };
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let preview = ops.preview_sequence(action).unwrap();
    assert!(ops.execute_sequence(&preview).is_err());
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let state = ops.sequence_state().unwrap();
    assert_eq!(state.kind, Some(kind), "{state:?}");
    assert_eq!(state.conflicts.len(), 1);
    assert!(!state.can_continue);
    assert!(
        state.can_abort,
        "expected safe {kind:?} recovery: {state:?}"
    );
    assert!(ops.preview_sequence(Action::Continue).is_err());
    s
}

#[test]
fn abort_restores_untouched_conflicts_for_each_owned_sequence() {
    for kind in [Kind::Merge, Kind::CherryPick, Kind::Revert, Kind::Rebase] {
        let s = pause(kind);
        let before = s.oid("main");
        let repo = s.open();
        let ops = Operations::new(&repo, &s.cancel);
        let preview = ops.preview_sequence(Action::Abort).unwrap();
        assert_eq!(preview.kind(), kind);
        assert_eq!(preview.files(), [Path::new(FILE)]);
        assert_eq!(preview.target(), Some(before.as_str()));
        ops.execute_sequence(&preview).unwrap();
        assert_eq!(s.oid("HEAD"), before);
        assert_eq!(s.open().branch.as_deref(), Some("main"));
        assert_eq!(fs::read_to_string(s.root.join(FILE)).unwrap(), "mine\n");
        assert_eq!(s.git(&["status", "--porcelain"]), "");
        assert_eq!(
            Operations::new(&s.open(), &s.cancel)
                .sequence_state()
                .unwrap()
                .kind,
            None
        );
    }
}

#[test]
fn unresolved_edits_and_replaced_index_are_never_discarded_or_silently_committed() {
    let s = pause(Kind::Merge);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let abort = ops.preview_sequence(Action::Abort).unwrap();
    assert!(ops.preview_sequence(Action::Skip).is_err());
    fs::write(s.root.join(FILE), "manual edits\n").unwrap();
    assert!(ops.execute_sequence(&abort).is_err());
    assert!(ops.preview_sequence(Action::Abort).is_err());
    assert_eq!(
        fs::read_to_string(s.root.join(FILE)).unwrap(),
        "manual edits\n"
    );
    assert!(!ops.sequence_state().unwrap().can_abort);
    s.resolve("first resolution\n");
    let stale = ops.preview_sequence(Action::Continue).unwrap();
    s.resolve("different resolution\n");
    assert!(ops.execute_sequence(&stale).is_err());
    assert!(ops.preview_sequence(Action::Abort).is_err());
    let newer = ops.preview_sequence(Action::Continue).unwrap();
    fs::write(
        repo.git_dir.join("MERGE_MSG"),
        "externally edited message\n",
    )
    .unwrap();
    assert!(ops.execute_sequence(&newer).is_err());
    assert_eq!(s.open().head, repo.head);
    let fresh = ops.preview_sequence(Action::Continue).unwrap();
    ops.execute_sequence(&fresh).unwrap();
    assert_eq!(
        s.git(&["show", "-s", "--format=%s"]),
        "externally edited message"
    );
    assert_eq!(
        s.git(&["show", &format!("HEAD:{FILE}")]),
        "different resolution"
    );
}

#[test]
fn skip_is_native_and_merge_never_offers_it() {
    for kind in [Kind::CherryPick, Kind::Revert, Kind::Rebase] {
        let s = pause(kind);
        let expected = if kind == Kind::Rebase {
            s.oid("topic")
        } else {
            s.oid("main")
        };
        let repo = s.open();
        let ops = Operations::new(&repo, &s.cancel);
        let preview = ops.preview_sequence(Action::Skip).unwrap();
        assert!(preview.state().can_skip);
        ops.execute_sequence(&preview).unwrap();
        assert_eq!(s.oid("HEAD"), expected);
        assert_eq!(s.git(&["status", "--porcelain"]), "");
    }
}

#[test]
fn resolved_changes_continue_without_invoking_the_configured_editor() {
    for kind in [Kind::CherryPick, Kind::Revert, Kind::Rebase] {
        let s = pause(kind);
        s.git(&["config", "core.editor", "false"]);
        s.git(&["config", "sequence.editor", "false"]);
        s.resolve("reviewed resolution\n");
        let repo = s.open();
        let ops = Operations::new(&repo, &s.cancel);
        let preview = ops.preview_sequence(Action::Continue).unwrap();
        assert!(preview.state().can_continue);
        assert!(!preview.state().can_abort);
        ops.execute_sequence(&preview).unwrap();
        assert_eq!(
            s.git(&["show", &format!("HEAD:{FILE}")]),
            "reviewed resolution"
        );
        assert_eq!(s.open().branch.as_deref(), Some("main"));
        assert_eq!(s.git(&["status", "--porcelain"]), "");
    }
}

#[test]
fn changing_the_original_branch_or_the_replay_plan_invalidates_confirmation() {
    let s = pause(Kind::Rebase);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let preview = ops.preview_sequence(Action::Abort).unwrap();
    let earlier = s.oid("main");
    let other = s.oid("topic");
    s.git(&["update-ref", "refs/heads/main", &other, &earlier]);
    assert!(ops.execute_sequence(&preview).is_err());
    assert_eq!(s.oid("main"), other);
    s.git(&["update-ref", "refs/heads/main", &earlier, &other]);
    s.resolve("manual\n");
    let ready = ops.preview_sequence(Action::Continue).unwrap();
    fs::write(
        repo.git_dir.join("rebase-merge/git-rebase-todo"),
        "exec echo unexpected >.git/ran\n",
    )
    .unwrap();
    assert!(ops.execute_sequence(&ready).is_err());
    assert!(!repo.git_dir.join("ran").exists());
    assert_eq!(s.oid("main"), earlier);
}

#[test]
fn external_mailbox_supports_reviewed_continue_and_clean_failure_abort() {
    for threeway in [true, false] {
        let s = Fixture::divergent();
        let original = s.oid("HEAD");
        let patch = s.run(&["format-patch", "--stdout", "-1", "topic"]);
        let mail = s.path("mail.patch");
        fs::write(&mail, patch.stdout).unwrap();
        assert!(
            !s.run(&[
                "am",
                if threeway { "--3way" } else { "--no-3way" },
                mail.to_str().unwrap()
            ])
            .status
            .success()
        );
        let repo = s.open();
        let ops = Operations::new(&repo, &s.cancel);
        let state = ops.sequence_state().unwrap();
        assert_eq!(state.kind, Some(Kind::Am));
        if threeway {
            assert!(!state.can_abort);
            s.resolve("patched\n");
            let preview = ops.preview_sequence(Action::Continue).unwrap();
            ops.execute_sequence(&preview).unwrap();
            assert_eq!(s.git(&["show", &format!("HEAD:{FILE}")]), "patched");
        } else {
            assert!(state.can_abort && state.can_skip, "{state:?}");
            let preview = ops.preview_sequence(Action::Abort).unwrap();
            ops.execute_sequence(&preview).unwrap();
            assert_eq!(s.oid("HEAD"), original);
        }
    }
}

#[test]
fn unrelated_staging_after_a_failed_step_blocks_continue() {
    let s = pause(Kind::CherryPick);
    s.resolve("resolution\n");
    fs::write(s.root.join("unrelated"), "not part of this operation\n").unwrap();
    s.git(&["add", "--", "unrelated"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    assert!(!ops.sequence_state().unwrap().can_continue);
    assert!(ops.preview_sequence(Action::Continue).is_err());
    assert_eq!(s.git(&["show", ":unrelated"]), "not part of this operation");
}
