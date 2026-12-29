use super::{
    fixture::{FILE, Fixture},
    recovery::pause,
};
use revgrove_operations::{
    Operations,
    sequence::{Action, Kind, Resolution},
};
use std::{fs, path::Path};

#[test]
fn compare_all_stages_select_theirs_and_restore_exact_conflict() {
    let s = pause(Kind::Merge);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let path = Path::new(FILE);
    let raw = fs::read(s.root.join(path)).unwrap();
    let stages = s.git(&["ls-files", "-u", "-z"]);
    let view = ops.inspect_conflict(path).unwrap();
    assert_eq!(view.stage_bytes(1), Some(b"base\n".as_slice()));
    assert_eq!(view.stage_bytes(2), Some(b"mine\n".as_slice()));
    assert_eq!(view.stage_bytes(3), Some(b"incoming\n".as_slice()));
    assert_eq!(view.stage_bytes(0), None);
    assert_eq!(view.current_bytes(), Some(raw.as_slice()));
    assert!(
        ops.preview_resolution(path, Resolution::MarkResolved)
            .is_err()
    );
    let preview = ops.preview_resolution(path, Resolution::Theirs).unwrap();
    assert_eq!(preview.kind(), Some(Kind::Merge));
    assert_eq!(preview.resolved_bytes(), preview.stage_bytes(3));
    assert_eq!(s.git(&["ls-files", "-u", "-z"]), stages);
    ops.resolve_checked(&preview).unwrap();
    assert_eq!(fs::read(s.root.join(path)).unwrap(), b"incoming\n");
    assert_eq!(
        s.oid(&format!(":{FILE}")),
        preview.conflict().theirs.as_ref().unwrap().oid
    );
    assert_eq!(ops.undoable_resolutions().unwrap(), [path]);
    let undo = ops.preview_undo_resolution(path).unwrap();
    assert_eq!(undo.choice(), Resolution::Theirs);
    assert_eq!(undo.restored_bytes(), Some(raw.as_slice()));
    assert!(ops.resolve_checked(&preview).is_err());
    ops.undo_resolution_checked(&undo).unwrap();
    assert_eq!(fs::read(s.root.join(path)).unwrap(), raw);
    assert_eq!(s.git(&["ls-files", "-u", "-z"]), stages);
    assert!(ops.undoable_resolutions().unwrap().is_empty());
    assert!(ops.undo_resolution_checked(&undo).is_err());
    assert!(ops.sequence_state().unwrap().can_abort);
}

#[test]
fn resolved_manual_edit_survives_undo_and_blocks_discard() {
    let s = pause(Kind::CherryPick);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let path = Path::new(FILE);
    let old = ops.preview_resolution(path, Resolution::Ours).unwrap();
    fs::write(s.root.join(path), "reviewed A\n").unwrap();
    assert!(ops.resolve_checked(&old).is_err());
    assert!(ops.preview_resolution(path, Resolution::Theirs).is_err());
    let stale = ops
        .preview_resolution(path, Resolution::MarkResolved)
        .unwrap();
    fs::write(s.root.join(path), "reviewed B\n").unwrap();
    assert!(ops.resolve_checked(&stale).is_err());
    let approved = ops
        .preview_resolution(path, Resolution::MarkResolved)
        .unwrap();
    ops.resolve_checked(&approved).unwrap();
    assert_eq!(s.git(&["show", &format!(":{FILE}")]), "reviewed B");
    let undo = ops.preview_undo_resolution(path).unwrap();
    ops.undo_resolution_checked(&undo).unwrap();
    assert_eq!(
        fs::read_to_string(s.root.join(path)).unwrap(),
        "reviewed B\n"
    );
    assert_eq!(ops.sequence_state().unwrap().conflicts.len(), 1);
    assert!(ops.preview_sequence(Action::Abort).is_err());
    let approved = ops
        .preview_resolution(path, Resolution::MarkResolved)
        .unwrap();
    ops.resolve_checked(&approved).unwrap();
    let next = ops.preview_sequence(Action::Continue).unwrap();
    ops.execute_sequence(&next).unwrap();
    assert_eq!(s.git(&["show", &format!("HEAD:{FILE}")]), "reviewed B");
    assert!(ops.undoable_resolutions().unwrap().is_empty());
}

#[test]
fn rebase_stage_roles_and_ours_are_the_upstream_version() {
    let s = pause(Kind::Rebase);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let preview = ops
        .preview_resolution(Path::new(FILE), Resolution::Ours)
        .unwrap();
    assert!(preview.ours_label().contains("变基目标"));
    assert!(preview.theirs_label().contains("重放"));
    assert_eq!(preview.stage_bytes(2), Some(b"incoming\n".as_slice()));
    assert_eq!(preview.stage_bytes(3), Some(b"mine\n".as_slice()));
    ops.resolve_checked(&preview).unwrap();
    assert_eq!(fs::read_to_string(s.root.join(FILE)).unwrap(), "incoming\n");
    let undo = ops.preview_undo_resolution(Path::new(FILE)).unwrap();
    fs::write(s.root.join(FILE), "new unsaved edit\n").unwrap();
    assert!(ops.undo_resolution_checked(&undo).is_err());
    assert!(ops.undoable_resolutions().unwrap().is_empty());
    assert_eq!(
        fs::read_to_string(s.root.join(FILE)).unwrap(),
        "new unsaved edit\n"
    );
}

#[test]
fn native_conflict_handles_absent_side_and_explicit_deletion_without_recursive_add() {
    let s = Fixture::new();
    s.git(&["switch", "-q", "-c", "remove"]);
    s.git(&["--literal-pathspecs", "rm", "-q", "--", FILE]);
    s.git(&["commit", "-qm", "remove"]);
    s.git(&["switch", "-q", "main"]);
    s.commit("modified\n", "edit");
    assert!(!s.run(&["merge", "--no-edit", "remove"]).status.success());
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let path = Path::new(FILE);
    assert!(ops.preview_resolution(path, Resolution::Theirs).is_err());
    assert!(
        ops.preview_resolution(Path::new("../outside"), Resolution::MarkResolved)
            .is_err()
    );
    assert!(
        ops.preview_resolution(Path::new("."), Resolution::MarkResolved)
            .is_err()
    );
    fs::remove_file(s.root.join(path)).unwrap();
    let preview = ops
        .preview_resolution(path, Resolution::MarkResolved)
        .unwrap();
    assert_eq!(preview.resolved_bytes(), None);
    ops.resolve_checked(&preview).unwrap();
    assert!(s.git(&["ls-files", "-u"]).is_empty());
    let undo = ops.preview_undo_resolution(path).unwrap();
    ops.undo_resolution_checked(&undo).unwrap();
    assert_eq!(ops.sequence_state().unwrap().conflicts.len(), 1);
    assert!(!s.root.join(path).exists());
}

#[test]
fn external_conflict_without_a_receipt_uses_native_auto_merge_and_preserves_other_hardlinks() {
    let s = Fixture::divergent();
    assert!(!s.run(&["merge", "--no-edit", "topic"]).status.success());
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let path = Path::new(FILE);
    let other = s.path("other-link");
    fs::hard_link(s.root.join(path), &other).unwrap();
    let expected = fs::read(&other).unwrap();
    let preview = ops.preview_resolution(path, Resolution::Ours).unwrap();
    ops.resolve_checked(&preview).unwrap();
    assert_eq!(fs::read_to_string(s.root.join(path)).unwrap(), "mine\n");
    assert_eq!(fs::read(other).unwrap(), expected);
    assert!(ops.sequence_state().unwrap().can_continue);
    let undo = ops.preview_undo_resolution(path).unwrap();
    s.resolve("changed by another operation\n");
    assert!(ops.undo_resolution_checked(&undo).is_err());
    assert_eq!(
        s.git(&["show", &format!(":{FILE}")]),
        "changed by another operation"
    );
}

#[test]
fn refusal_to_replace_a_readonly_conflict_rolls_back_the_exact_unmerged_index() {
    let s = pause(Kind::Revert);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let path = Path::new(FILE);
    let file = s.root.join(path);
    let index = s.git(&["ls-files", "--stage", "-z"]);
    let original = fs::read(&file).unwrap();
    let preview = ops.preview_resolution(path, Resolution::Theirs).unwrap();
    let perm = fs::metadata(&file).unwrap().permissions();
    let mut readonly = perm.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&file, readonly).unwrap();
    let result = ops.resolve_checked(&preview);
    fs::set_permissions(&file, perm).unwrap();
    assert!(result.is_err());
    assert_eq!(s.git(&["ls-files", "--stage", "-z"]), index);
    assert_eq!(fs::read(&file).unwrap(), original);
    assert!(ops.undoable_resolutions().unwrap().is_empty());
}

#[test]
fn post_index_edit_is_preserved_and_index_restored() {
    let s = pause(Kind::Merge);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let index = s.git(&["ls-files", "--stage", "-z"]);
    let preview = ops
        .preview_resolution(Path::new(FILE), Resolution::Theirs)
        .unwrap();
    let hooks = repo.git_dir.join("hooks");
    fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("post-index-change");
    fs::write(
        &hook,
        format!("#!/bin/sh\nprintf 'editor saved\\n' >'./{FILE}'\n"),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert!(ops.resolve_checked(&preview).is_err());
    assert_eq!(
        fs::read_to_string(s.root.join(FILE)).unwrap(),
        "editor saved\n"
    );
    assert_eq!(s.git(&["ls-files", "--stage", "-z"]), index);
}

#[test]
fn custom_conflict_marker_size_is_checked_for_manual_resolution() {
    let s = pause(Kind::Merge);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    fs::create_dir_all(repo.git_dir.join("info")).unwrap();
    fs::write(
        repo.git_dir.join("info/attributes"),
        "*.txt conflict-marker-size=4\n",
    )
    .unwrap();
    fs::write(
        s.root.join(FILE),
        "<<<< HEAD\nmine\n====\nother\n>>>> branch\n",
    )
    .unwrap();
    assert!(
        ops.preview_resolution(Path::new(FILE), Resolution::MarkResolved)
            .is_err()
    );
}
