use super::{CancelToken, Operations, Sandbox, fs};
use revgrove_operations::RefReviewAction;

fn rev(s: &Sandbox, reference: &str) -> String {
    String::from_utf8(s.git(&["rev-parse", "--verify", reference]))
        .unwrap()
        .trim()
        .to_owned()
}
fn moving(s: &Sandbox, branch: &str, to: &str) -> RefReviewAction {
    RefReviewAction::Move {
        branch: branch.into(),
        from: rev(s, &format!("refs/heads/{branch}")),
        to: to.into(),
    }
}
fn tags(s: &Sandbox) -> RefReviewAction {
    RefReviewAction::DeleteTags(
        ["中文/v1", "light"]
            .iter()
            .map(|name| (name.to_string(), rev(s, &format!("refs/tags/{name}^{{}}"))))
            .collect(),
    )
}
fn tagged() -> Sandbox {
    let s = Sandbox::new();
    s.seed("file", b"base");
    s.git(&["tag", "-a", "中文/v1", "-m", "keep this message"]);
    s.seed("file", b"tip");
    s.git(&["tag", "light"]);
    s
}
fn no_backups(s: &Sandbox) {
    assert_eq!(
        s.git(&[
            "for-each-ref",
            "--format=%(refname)",
            "refs/revgrove/recovery"
        ]),
        b""
    );
    assert!(!s.root.join(".git/HEAD.lock").exists());
}

#[test]
fn move_and_reverse_preserve_both_checkouts_local_edits_and_branch_config() {
    let s = Sandbox::new();
    s.seed("a", b"old");
    let old = rev(&s, "HEAD");
    s.git(&["branch", "spare"]);
    s.git(&["config", "branch.spare.description", "retained"]);
    s.seed("a", b"next");
    let next = rev(&s, "HEAD");
    let sibling = s.base.join("关联 工作树");
    s.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "occupied",
        sibling.to_str().unwrap(),
    ]);
    let repo = s.open();
    s.write("a", b"staged");
    s.git(&["add", "a"]);
    s.write("a", b"dirty");
    fs::write(sibling.join("a"), b"other dirty").unwrap();
    let index = fs::read(repo.git_dir.join("index")).unwrap();
    let ops = Operations::new(&repo, &s.token);
    for name in ["main", "occupied"] {
        assert!(ops.ref_review_preview(moving(&s, name, &old)).is_err());
    }
    let plan = ops.ref_review_preview(moving(&s, "spare", &next)).unwrap();
    assert_eq!(plan.counts(), Some((0, 1)));
    no_backups(&s);
    ops.ref_review_execute(&plan).unwrap();
    assert_eq!(rev(&s, "spare"), next);
    assert_eq!(rev(&s, &plan.records()[0].recovery), old);
    assert!(ops.ref_review_execute(&plan).is_err());
    let undo = ops.ref_review_restore_preview(&plan).unwrap();
    ops.ref_review_execute(&undo).unwrap();
    assert_eq!(rev(&s, "spare"), old);
    assert_eq!(
        s.git(&["config", "branch.spare.description"]),
        b"retained\n"
    );
    assert_eq!(s.open(), repo);
    assert_eq!(fs::read(repo.git_dir.join("index")).unwrap(), index);
    assert_eq!(fs::read(s.root.join("a")).unwrap(), b"dirty");
    assert_eq!(fs::read(sibling.join("a")).unwrap(), b"other dirty");
    assert!(!repo.git_dir.join("HEAD.lock").exists());
}

#[test]
fn stale_move_occupied_after_review_and_in_progress_state_are_rejected() {
    let s = Sandbox::new();
    s.seed("data", b"old");
    s.git(&["branch", "spare"]);
    let old = rev(&s, "HEAD");
    s.seed("data", b"next");
    let new = rev(&s, "HEAD");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let plan = ops.ref_review_preview(moving(&s, "spare", &new)).unwrap();
    s.git(&["update-ref", "refs/heads/spare", &new, &old]);
    assert!(ops.ref_review_execute(&plan).is_err());
    assert_eq!(rev(&s, "spare"), new);
    s.git(&["update-ref", "refs/heads/spare", &old, &new]);
    let sibling = s.base.join("sibling");
    s.git(&["worktree", "add", "-q", sibling.to_str().unwrap(), "spare"]);
    assert!(ops.ref_review_execute(&plan).is_err());
    assert_eq!(rev(&s, "spare"), old);
    s.git(&["branch", "other", &old]);
    let linked = repo.git().open(&sibling, &s.token).unwrap();
    fs::write(linked.git_dir.join("MERGE_HEAD"), format!("{new}\n")).unwrap();
    assert!(ops.ref_review_preview(moving(&s, "other", &new)).is_err());
    assert!(!linked.git_dir.join("HEAD.lock").exists());
    no_backups(&s);
}

#[test]
fn atomic_tag_removal_and_guarded_restore_keep_annotated_objects() {
    let s = tagged();
    s.git(&["pack-refs", "--all"]);
    let raw = rev(&s, "refs/tags/中文/v1");
    let simple = rev(&s, "refs/tags/light");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let plan = ops.ref_review_preview(tags(&s)).unwrap();
    let annotated = plan
        .records()
        .iter()
        .find(|r| r.name.ends_with("中文/v1"))
        .unwrap();
    assert_eq!(annotated.object, raw);
    assert_ne!(annotated.peeled.as_deref(), Some(raw.as_str()));
    assert_eq!(annotated.kind, "tag");
    no_backups(&s);
    ops.ref_review_execute(&plan).unwrap();
    assert_eq!(s.git(&["tag", "--list"]), b"");
    for r in plan.records() {
        assert_eq!(rev(&s, &r.recovery), r.object);
    }
    let undo = ops.ref_review_restore_preview(&plan).unwrap();
    s.git(&["tag", "light"]);
    assert!(ops.ref_review_execute(&undo).is_err());
    assert_eq!(s.git(&["tag", "--list"]), b"light\n");
    s.git(&["tag", "-d", "light"]);
    ops.ref_review_execute(&undo).unwrap();
    assert_eq!(rev(&s, "refs/tags/light"), simple);
    assert_eq!(rev(&s, "refs/tags/中文/v1"), raw);
    assert_eq!(rev(&s, &annotated.recovery), raw);
    assert_eq!(s.open(), repo);
}

#[test]
fn reannotating_a_tag_or_locking_one_ref_cannot_partially_delete_the_others() {
    let s = tagged();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let stale = ops.ref_review_preview(tags(&s)).unwrap();
    s.git(&["tag", "-fa", "中文/v1", "-m", "a new annotation", "HEAD~1"]);
    let refs = s.git(&["show-ref"]);
    assert!(ops.ref_review_execute(&stale).is_err());
    assert_eq!(s.git(&["show-ref"]), refs);
    let plan = ops.ref_review_preview(tags(&s)).unwrap();
    let lock = s.root.join(".git/refs/tags/light.lock");
    fs::write(&lock, b"external").unwrap();
    assert!(ops.ref_review_execute(&plan).is_err());
    assert_eq!(fs::read(lock).unwrap(), b"external");
    assert_eq!(s.git(&["show-ref"]), refs);
    no_backups(&s);
}

#[test]
fn unmerged_index_configured_hook_and_tampered_recovery_block_an_entire_review() {
    let s = tagged();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let selected = tags(&s);
    s.git(&["config", "hook.example.event", "reference-transaction"]);
    assert!(
        ops.ref_review_preview(selected.clone())
            .unwrap_err()
            .message
            .contains("钩子")
    );
    s.git(&["config", "--unset", "hook.example.event"]);
    let blob = rev(&s, "HEAD:file");
    let records = format!("100644 {blob} 2\tconflict\n100644 {blob} 3\tconflict\n");
    revgrove_git::run_operation(
        repo.command("update-index").arg("--index-info"),
        Some(records.as_bytes()),
        &s.token,
    )
    .unwrap();
    assert!(
        ops.ref_review_preview(selected.clone())
            .unwrap_err()
            .message
            .contains("冲突")
    );
    s.git(&["update-index", "--force-remove", "--", "conflict"]);
    let plan = ops.ref_review_preview(selected).unwrap();
    ops.ref_review_execute(&plan).unwrap();
    let first = &plan.records()[0];
    s.git(&["update-ref", &first.recovery, "HEAD~1", &first.object]);
    assert!(ops.ref_review_restore_preview(&plan).is_err());
    assert_eq!(s.git(&["tag", "--list"]), b"");
    assert!(!s.root.join(".git/HEAD.lock").exists());
}

#[test]
fn reject_hooks_aliases_duplicate_tags_cancellation_and_preexisting_head_locks() {
    let s = tagged();
    s.git(&["symbolic-ref", "refs/tags/alias", "refs/tags/light"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let alias = ("alias".to_owned(), rev(&s, "refs/tags/light"));
    assert!(
        ops.ref_review_preview(RefReviewAction::DeleteTags(vec![alias.clone()]))
            .is_err()
    );
    assert!(
        ops.ref_review_preview(RefReviewAction::DeleteTags(vec![alias.clone(), alias]))
            .is_err()
    );
    assert!(
        ops.ref_review_preview(RefReviewAction::DeleteTags(Vec::new()))
            .is_err()
    );
    let plan = ops.ref_review_preview(tags(&s)).unwrap();
    let cancel = CancelToken::new();
    cancel.cancel();
    assert!(
        Operations::new(&repo, &cancel)
            .ref_review_execute(&plan)
            .is_err()
    );
    let hook = repo.git_dir.join("no-hooks/reference-transaction");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, b"#!/bin/sh\nexit 1\n").unwrap();
    let rejected = ops.ref_review_execute(&plan).unwrap_err();
    assert!(rejected.message.contains("reference-transaction"));
    fs::remove_file(hook).unwrap();
    no_backups(&s);
    let lock = repo.git_dir.join("HEAD.lock");
    fs::write(&lock, b"other").unwrap();
    assert!(ops.ref_review_execute(&plan).is_err());
    assert_eq!(fs::read(lock).unwrap(), b"other");
    assert_eq!(rev(&s, "refs/tags/light"), rev(&s, "HEAD"));
}
