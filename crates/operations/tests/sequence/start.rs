use super::fixture::{FILE, Fixture};
use revgrove_git::{CancelToken, ErrorKind};
use revgrove_operations::{
    Operations,
    sequence::{Action, Kind},
};
use std::{fs, path::Path};

fn independent_changes() -> Fixture {
    let s = Fixture::new();
    s.git(&["switch", "-q", "-c", "topic"]);
    fs::write(s.root.join("delta.txt"), "incoming\n").unwrap();
    s.git(&["add", "--", "delta.txt"]);
    s.git(&["commit", "-qm", "add delta"]);
    s.git(&["switch", "-q", "main"]);
    s.commit("local\n", "local work");
    s
}

#[test]
fn preview_is_read_only_and_merge_is_a_native_two_parent_commit() {
    let s = independent_changes();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let topic = s.oid("topic");
    let local = s.oid("HEAD");
    let refs = s.git(&["show-ref"]);
    let index = fs::read(repo.git_dir.join("index")).unwrap();
    s.git(&["config", "core.editor", "no-such-auto-editor"]);
    let preview = ops.preview_sequence(Action::Merge(topic.clone())).unwrap();
    assert_eq!(preview.kind(), Kind::Merge);
    assert_eq!(preview.target(), Some(topic.as_str()));
    assert_eq!(preview.subject(), Some("add delta"));
    assert_eq!(preview.files(), [Path::new("delta.txt")]);
    assert!(!preview.summary().is_empty());
    assert_eq!(refs, s.git(&["show-ref"]));
    assert_eq!(index, fs::read(repo.git_dir.join("index")).unwrap());
    assert!(!s.root.join("delta.txt").exists());
    ops.execute_sequence(&preview).unwrap();
    assert_eq!(s.oid("HEAD^1"), local);
    assert_eq!(s.oid("HEAD^2"), topic);
    assert_eq!(s.git(&["status", "--porcelain"]), "");
    assert!(ops.execute_sequence(&preview).is_err());
    let current = s.open();
    let ops = Operations::new(&current, &s.cancel);
    let merge = s.oid("HEAD");
    for action in [Action::CherryPick(merge.clone()), Action::Revert(merge)] {
        assert!(ops.preview_sequence(action).is_err());
    }
}

#[test]
fn cherry_pick_then_revert_restores_tree_without_moving_other_refs() {
    let s = independent_changes();
    let previous = s.oid("HEAD^{tree}");
    let topic = s.oid("topic");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let preview = ops
        .preview_sequence(Action::CherryPick(topic.clone()))
        .unwrap();
    ops.execute_sequence(&preview).unwrap();
    assert_eq!(
        fs::read_to_string(s.root.join("delta.txt")).unwrap(),
        "incoming\n"
    );
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let preview = ops.preview_sequence(Action::Revert(s.oid("HEAD"))).unwrap();
    ops.execute_sequence(&preview).unwrap();
    assert_eq!(s.oid("HEAD^{tree}"), previous);
    assert_eq!(s.oid("topic"), topic);
    assert_eq!(s.git(&["status", "--porcelain"]), "");
}

#[test]
fn linear_rebase_ignores_auto_update_refs_and_does_not_touch_a_sibling() {
    let s = independent_changes();
    let backup = s.oid("HEAD");
    let topic = s.oid("topic");
    s.git(&["branch", "backup"]);
    s.git(&["config", "rebase.updateRefs", "true"]);
    s.git(&["config", "rebase.autoStash", "true"]);
    let sibling = s.path("sibling");
    s.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "other",
        sibling.to_str().unwrap(),
        "HEAD",
    ]);
    fs::write(sibling.join(FILE), "sibling unsaved\n").unwrap();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let preview = ops.preview_sequence(Action::Rebase(topic.clone())).unwrap();
    assert!(preview.files().contains(&"delta.txt".into()));
    assert!(preview.files().contains(&FILE.into()));
    ops.execute_sequence(&preview).unwrap();
    assert_eq!(s.oid("HEAD^"), topic);
    assert_eq!(s.oid("backup"), backup);
    assert_eq!(s.oid("other"), backup);
    assert_eq!(
        fs::read_to_string(sibling.join(FILE)).unwrap(),
        "sibling unsaved\n"
    );
    assert_eq!(s.git(&["status", "--porcelain"]), "");
}

#[test]
fn refuses_options_noncommit_ids_hidden_edits_and_every_dirty_index() {
    let s = independent_changes();
    let topic = s.oid("topic");
    let head = s.oid("HEAD");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    for id in [
        "--help".to_string(),
        "HEAD~1".into(),
        "topic".into(),
        topic[..9].into(),
        s.oid("HEAD^{tree}"),
        s.oid(&format!("HEAD:{FILE}")),
    ] {
        assert!(ops.preview_sequence(Action::Merge(id)).is_err());
    }
    let preview = ops.preview_sequence(Action::Merge(topic.clone())).unwrap();
    fs::write(s.root.join("untracked"), "do not replace").unwrap();
    assert!(ops.execute_sequence(&preview).is_err());
    fs::remove_file(s.root.join("untracked")).unwrap();
    fs::write(s.root.join(FILE), "unstaged\n").unwrap();
    for action in [
        Action::Merge(topic.clone()),
        Action::CherryPick(topic.clone()),
        Action::Revert(topic.clone()),
        Action::Rebase(topic.clone()),
    ] {
        assert!(ops.preview_sequence(action).is_err());
    }
    s.git(&["update-index", "--assume-unchanged", "--", FILE]);
    assert!(ops.preview_sequence(Action::Merge(topic.clone())).is_err());
    s.git(&["update-index", "--no-assume-unchanged", "--", FILE]);
    s.resolve("staged\n");
    assert!(ops.execute_sequence(&preview).is_err());
    assert_eq!(s.oid("HEAD"), head);
    assert_eq!(s.git(&["show", &format!(":{FILE}")]), "staged");
    let cancel = CancelToken::new();
    cancel.cancel();
    assert_eq!(
        Operations::new(&repo, &cancel)
            .execute_sequence(&preview)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
}

#[test]
fn refuses_ignored_collisions_even_after_preview_and_preserves_contents() {
    let s = independent_changes();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let topic = s.oid("topic");
    fs::create_dir_all(repo.git_dir.join("info")).unwrap();
    fs::write(repo.git_dir.join("info/exclude"), "delta.txt\ncache/\n").unwrap();
    fs::create_dir(s.root.join("cache")).unwrap();
    fs::write(s.root.join("cache/generated"), "ok").unwrap();
    let preview = ops.preview_sequence(Action::Rebase(topic.clone())).unwrap();
    fs::write(s.root.join("delta.txt"), "private ignored bytes").unwrap();
    assert!(ops.execute_sequence(&preview).is_err());
    assert!(
        ops.preview_sequence(Action::CherryPick(topic.clone()))
            .is_err()
    );
    assert!(ops.preview_sequence(Action::Merge(topic)).is_err());
    assert_eq!(
        fs::read_to_string(s.root.join("delta.txt")).unwrap(),
        "private ignored bytes"
    );
    assert_eq!(s.open().head, repo.head);
}

#[test]
fn native_pre_merge_commit_hook_can_still_refuse_the_operation() {
    let s = independent_changes();
    let repo = s.open();
    let hooks = repo.git_dir.join("hooks");
    fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("pre-merge-commit");
    fs::write(
        &hook,
        "#!/bin/sh\necho invoked >.git/sequence-hook\nexit 1\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let ops = Operations::new(&repo, &s.cancel);
    let preview = ops.preview_sequence(Action::Merge(s.oid("topic"))).unwrap();
    assert!(ops.execute_sequence(&preview).is_err());
    assert_eq!(s.open().head, repo.head);
    assert!(repo.git_dir.join("sequence-hook").is_file());
}

#[test]
fn signing_policy_and_worktree_identity_are_not_bypassed() {
    let s = independent_changes();
    let repo = s.open();
    let sibling = s.path("separate");
    s.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "alt",
        sibling.to_str().unwrap(),
        "HEAD",
    ]);
    let other = repo.git().open(&sibling, &s.cancel).unwrap();
    let ops = Operations::new(&repo, &s.cancel);
    let preview = ops
        .preview_sequence(Action::CherryPick(s.oid("topic")))
        .unwrap();
    assert!(
        Operations::new(&other, &s.cancel)
            .execute_sequence(&preview)
            .is_err()
    );
    assert!(!sibling.join("delta.txt").exists());
    // Never invoke a real signer. The missing executable must cause Git to
    // reject its own commit when signing is required.
    s.git(&["config", "commit.gpgSign", "true"]);
    s.git(&[
        "config",
        "gpg.program",
        "sg-sequence-test-no-such-signing-program",
    ]);
    let signed = ops
        .preview_sequence(Action::CherryPick(s.oid("topic")))
        .unwrap();
    let err = ops.execute_sequence(&signed).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Git, "{err:?}");
    assert_eq!(s.open().head, repo.head);
    assert_eq!(s.oid("alt"), other.head.unwrap());
}
