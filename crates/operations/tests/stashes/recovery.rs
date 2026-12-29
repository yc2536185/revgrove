use super::{Action, Operations, Sandbox, StashEntry, apply, drop_entry, fs, push};

fn review(entry: &StashEntry) -> Action {
    Action::ApplyThenReview {
        entry: entry.clone(),
    }
}

fn backup(entry: &StashEntry) -> String {
    format!("refs/revgrove/stash-recovery/{}", entry.oid)
}

#[test]
fn apply_then_review_keeps_the_slot_until_a_second_confirmation_and_can_restore_it() {
    let s = Sandbox::new();
    s.seed("file", b"base");
    s.write("file", b"index");
    s.git(&["add", "file"]);
    s.write("file", b"work");
    s.write("额外 [1]", b"extra\0content");
    s.git(&["stash", "push", "-u", "-m", "saved message"]);
    push(&s, "unrelated");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let stack = ops.stashes().unwrap();
    let entry = &stack[1];
    let plan = ops.stash_preview(review(entry)).unwrap();
    assert!(plan.summary().contains("再次确认"));
    assert!(ops.stash_drop_after_apply_preview(&plan).is_err());
    assert!(s.git(&["for-each-ref", "refs/revgrove/"]).is_empty());
    assert!(s.git(&["for-each-ref", "refs/sourcegit/"]).is_empty());
    ops.stash_execute(&plan).unwrap();
    assert_eq!(ops.stashes_with_recovery().unwrap(), stack);
    assert_eq!(s.index("file"), b"index");
    assert_eq!(fs::read(s.root.join("file")).unwrap(), b"work");
    assert_eq!(
        fs::read(s.root.join("额外 [1]")).unwrap(),
        b"extra\0content"
    );

    let delete = ops.stash_drop_after_apply_preview(&plan).unwrap();
    assert!(delete.summary().contains(&backup(entry)));
    assert_eq!(ops.stashes().unwrap(), stack);
    ops.stash_execute(&delete).unwrap();
    assert_eq!(ops.stashes().unwrap(), vec![stack[0].clone()]);
    let history = ops.stashes_with_recovery().unwrap();
    assert_eq!(history.len(), 2);
    assert!(history[1].is_recovery());
    assert_eq!(history[1].selector, backup(entry));
    assert_eq!(history[1].oid, entry.oid);
    assert!(ops.stash_preview(drop_entry(&history[1])).is_err());

    let restore = ops.stash_restore_preview(&history[1].selector).unwrap();
    assert!(restore.summary().contains(&entry.oid));
    assert_eq!(restore.affected(), plan.affected());
    ops.stash_execute(&restore).unwrap();
    let restored = ops.stashes().unwrap();
    assert_eq!(restored.len(), 2);
    assert_eq!(restored[0].oid, entry.oid);
    assert_eq!(restored[1].oid, stack[0].oid);
    assert_eq!(restored, ops.stashes_with_recovery().unwrap());
    assert!(ops.stash_restore_preview(&entry.oid).is_err());
    assert_eq!(s.index("file"), b"index");
    assert_eq!(fs::read(s.root.join("file")).unwrap(), b"work");
}

#[test]
fn stack_changes_below_the_same_slot_or_in_a_linked_checkout_revoke_delete_previews() {
    let s = Sandbox::new();
    s.seed("file", b"base");
    push(&s, "old");
    push(&s, "top");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let path = s.base.join("其他 工作树");
    ops.worktree_add(&path, "").unwrap();
    let stack = ops.stashes().unwrap();
    let plan = ops.stash_preview(review(&stack[0])).unwrap();
    ops.stash_execute(&plan).unwrap();
    let delete = ops.stash_drop_after_apply_preview(&plan).unwrap();
    let linked = path.to_str().unwrap();

    // Selected selector, commit, message and HEAD all still match. Another
    // checkout edited a lower entry, so neither preview may be used.
    s.git(&["-C", linked, "stash", "drop", "stash@{1}"]);
    assert!(ops.stash_drop_after_apply_preview(&plan).is_err());
    assert!(ops.stash_execute(&delete).is_err());
    assert_eq!(ops.stashes().unwrap(), vec![stack[0].clone()]);

    fs::write(path.join("file"), b"another user").unwrap();
    s.git(&["-C", linked, "stash", "push", "-m", "another user"]);
    let shifted = ops.stashes().unwrap();
    assert_eq!(shifted[1].oid, stack[0].oid);
    assert!(ops.stash_execute(&delete).is_err());
    assert!(ops.stash_drop_after_apply_preview(&plan).is_err());
    assert_eq!(ops.stashes().unwrap(), shifted);
    assert_eq!(fs::read(s.root.join("file")).unwrap(), b"top");
}

#[test]
fn replacing_a_recovery_ref_never_redirects_a_write_or_unlocks_deletion() {
    let s = Sandbox::new();
    s.seed("file", b"base");
    push(&s, "important");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let entry = ops.stashes().unwrap().pop().unwrap();
    let name = backup(&entry);
    s.git(&["symbolic-ref", &name, "refs/heads/main"]);
    assert!(ops.stash_preview(review(&entry)).is_err());
    assert_eq!(s.open(), repo);
    s.git(&["symbolic-ref", "--delete", &name]);
    let normal = ops.stash_preview(apply(&entry, true)).unwrap();
    assert!(ops.stash_drop_after_apply_preview(&normal).is_err());

    let plan = ops.stash_preview(review(&entry)).unwrap();
    ops.stash_execute(&plan).unwrap();
    let delete = ops.stash_drop_after_apply_preview(&plan).unwrap();
    s.git(&["update-ref", &name, "HEAD", &entry.oid]);
    assert!(ops.stash_execute(&delete).is_err());
    assert!(ops.stash_drop_after_apply_preview(&plan).is_err());
    assert!(ops.stash_restore_preview(&name).is_err());
    assert_eq!(ops.stashes().unwrap(), vec![entry]);
    assert_eq!(s.open(), repo);
}

#[test]
fn ordinary_merge_commit_is_not_a_saved_index() {
    let s = Sandbox::new();
    s.seed("base", b"base");
    s.git(&["switch", "-c", "topic"]);
    s.seed("feature", b"feature");
    s.git(&["switch", "main"]);
    s.seed("other", b"other");
    s.git(&["merge", "--no-edit", "topic"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    assert!(
        ops.stash_restore_preview(repo.head.as_deref().unwrap())
            .is_err()
    );
    assert!(ops.stashes().unwrap().is_empty());
    assert_eq!(s.open(), repo);
}

#[test]
fn restore_accepts_exact_commit_or_direct_ref_and_rejects_unrelated_or_changed_objects() {
    let s = Sandbox::new();
    s.seed("file", b"base");
    push(&s, "detached stash");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let entry = ops.stashes().unwrap().pop().unwrap();
    s.git(&["tag", "saved", &entry.oid]);
    s.git(&["stash", "drop"]);
    for invalid in [
        "HEAD",
        "--all",
        "saved",
        &entry.oid[..8],
        "refs/tags/saved^1",
        "refs/heads/main",
        repo.head.as_deref().unwrap(),
    ] {
        assert!(ops.stash_restore_preview(invalid).is_err(), "{invalid}");
    }
    let tag = ops.stash_restore_preview("refs/tags/saved").unwrap();
    s.git(&["update-ref", "refs/tags/saved", "HEAD", &entry.oid]);
    assert!(ops.stash_execute(&tag).is_err());
    assert!(ops.stashes().unwrap().is_empty());

    let direct = ops.stash_restore_preview(&entry.oid).unwrap();
    let mut forged = direct.action().entry().clone();
    forged.parents.clear();
    assert!(
        ops.stash_preview(Action::Restore { entry: forged })
            .is_err()
    );
    ops.stash_execute(&direct).unwrap();
    assert_eq!(ops.stashes().unwrap(), vec![entry]);
    assert_eq!(fs::read(s.root.join("file")).unwrap(), b"base");
}
