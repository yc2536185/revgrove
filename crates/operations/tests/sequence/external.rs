use super::{
    fixture::{FILE, Fixture},
    recovery::pause,
};
use revgrove_operations::{
    Operations,
    sequence::{ConflictBlocks, Kind, MAX_EDIT_BYTES},
};
use std::{fs, path::Path, sync::Arc};

fn source(ops: &Operations<'_>) -> Arc<ConflictBlocks> {
    let view = ops.inspect_conflict(Path::new(FILE)).unwrap();
    Arc::new(ops.conflict_blocks(&view).unwrap())
}

#[test]
fn private_inputs_and_review_leave_real_file_untouched_until_approval_and_support_exact_undo() {
    let s = pause(Kind::Merge);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let original = fs::read(s.root.join(FILE)).unwrap();
    let stages = s.git(&["ls-files", "-u", "-z"]);
    let copies = ops.prepare_merge_copies(source(&ops)).unwrap();
    let folder = copies.directory().to_owned();
    assert!(!folder.starts_with(&s.root));
    assert!(ops.check_merge_location(&s.root).is_err());
    assert!(ops.check_merge_location(&s.root.join(".git")).is_err());
    let [base, ours, theirs, result] = copies.paths();
    assert_eq!(fs::read(base).unwrap(), b"base\n");
    assert_eq!(fs::read(ours).unwrap(), b"mine\n");
    assert_eq!(fs::read(theirs).unwrap(), b"incoming\n");
    assert_eq!(fs::read(result).unwrap(), original);
    #[cfg(windows)]
    assert!(fs::write(ours, b"outside\n").is_err());
    let bytes = "外部\n结果".as_bytes();
    fs::remove_file(result).unwrap();
    fs::write(result, bytes).unwrap();
    let output = ops.collect_merge_output(copies).unwrap();
    assert_eq!(output.bytes(), bytes);
    let review = ops.preview_external_resolution(output).unwrap();
    assert!(review.summary().contains("外部工具"));
    assert_eq!(fs::read(s.root.join(FILE)).unwrap(), original);
    assert_eq!(s.git(&["ls-files", "-u", "-z"]), stages);
    ops.resolve_checked(&review).unwrap();
    drop(review);
    assert!(!folder.exists());
    assert_eq!(fs::read(s.root.join(FILE)).unwrap(), bytes);
    assert_eq!(
        s.run(&["cat-file", "blob", &format!(":{FILE}")]).stdout,
        bytes
    );
    let undo = ops.preview_undo_resolution(Path::new(FILE)).unwrap();
    ops.undo_resolution_checked(&undo).unwrap();
    assert_eq!(fs::read(s.root.join(FILE)).unwrap(), original);
    assert_eq!(s.git(&["ls-files", "-u", "-z"]), stages);
}

#[test]
fn changed_result_or_replaced_same_content_is_never_approved() {
    let s = pause(Kind::Merge);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let draft = source(&ops);
    let original = fs::read(s.root.join(FILE)).unwrap();
    let stages = s.git(&["ls-files", "-u", "-z"]);
    for replaced in [false, true] {
        let copies = ops.prepare_merge_copies(draft.clone()).unwrap();
        let file = copies.paths()[3].to_owned();
        fs::write(&file, b"one\n").unwrap();
        let output = ops.collect_merge_output(copies).unwrap();
        let review = ops.preview_external_resolution(output.clone()).unwrap();
        if replaced {
            fs::rename(&file, s.path("saved")).unwrap();
            fs::write(&file, b"one\n").unwrap();
        } else {
            fs::write(&file, b"two\n").unwrap();
        }
        assert!(ops.preview_external_resolution(output).is_err());
        assert!(ops.resolve_checked(&review).is_err());
        drop(review);
        if replaced {
            assert_eq!(fs::read(&file).unwrap(), b"one\n");
            fs::remove_file(&file).unwrap();
            fs::remove_dir(file.parent().unwrap()).unwrap();
        }
        assert_eq!(fs::read(s.root.join(FILE)).unwrap(), original);
        assert_eq!(s.git(&["ls-files", "-u", "-z"]), stages);
    }
}

#[test]
fn outside_edits_during_processing_and_after_review_survive() {
    let s = pause(Kind::Merge);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let draft = source(&ops);
    let stages = s.git(&["ls-files", "-u", "-z"]);
    let pending = ops.prepare_merge_copies(draft.clone()).unwrap();
    let ready = ops.prepare_merge_copies(draft.clone()).unwrap();
    fs::write(pending.paths()[3], b"edited\n").unwrap();
    fs::write(ready.paths()[3], b"edited\n").unwrap();
    let output = ops.collect_merge_output(ready).unwrap();
    let review = ops.preview_external_resolution(output.clone()).unwrap();
    fs::write(s.root.join(FILE), b"preserve\n").unwrap();
    assert!(ops.prepare_merge_copies(draft).is_err());
    assert!(ops.collect_merge_output(pending).is_err());
    assert!(ops.preview_external_resolution(output).is_err());
    assert!(ops.resolve_checked(&review).is_err());
    assert_eq!(fs::read(s.root.join(FILE)).unwrap(), b"preserve\n");
    assert_eq!(s.git(&["ls-files", "-u", "-z"]), stages);
}

#[test]
fn rejected_outputs_never_enter_review_or_leave_ordinary_files() {
    let s = pause(Kind::Merge);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let draft = source(&ops);
    let large = vec![b'a'; MAX_EDIT_BYTES + 1];
    for data in [
        b"".as_slice(),
        b"x\0y",
        b"\xff",
        b"\xef\xbb\xbfnew\n",
        b"bad\r\n",
        b"one\r\ntwo\n",
        b"<<<<<<< left\n",
        &large,
    ] {
        let copies = ops.prepare_merge_copies(draft.clone()).unwrap();
        let folder = copies.directory().to_owned();
        fs::write(copies.paths()[3], data).unwrap();
        assert!(ops.collect_merge_output(copies).is_err());
        assert!(!folder.exists());
    }
    let copies = ops.prepare_merge_copies(draft).unwrap();
    let file = copies.paths()[3].to_owned();
    let target = s.path("original");
    fs::write(&target, b"untouched\n").unwrap();
    fs::remove_file(&file).unwrap();
    fs::hard_link(&target, &file).unwrap();
    assert!(ops.collect_merge_output(copies).is_err());
    assert_eq!(fs::read(&target).unwrap(), b"untouched\n");
    fs::remove_file(&file).unwrap();
    fs::remove_dir(file.parent().unwrap()).unwrap();
}

#[test]
fn large_input_and_unrelated_index_changes_block_external_merge() {
    let large = Fixture::new();
    large.git(&["switch", "-q", "-c", "topic"]);
    large.commit("incoming\n", "topic");
    large.git(&["switch", "-q", "main"]);
    large.commit(&format!("{}\n", "m".repeat(MAX_EDIT_BYTES)), "large");
    assert!(!large.run(&["merge", "--no-edit", "topic"]).status.success());
    let repo = large.open();
    let ops = Operations::new(&repo, &large.cancel);
    let draft = source(&ops);
    assert!(draft.external_sizes().is_err());
    assert!(ops.prepare_merge_copies(draft).is_err());

    let s = pause(Kind::Merge);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let original = fs::read(s.root.join(FILE)).unwrap();
    let copies = ops.prepare_merge_copies(source(&ops)).unwrap();
    fs::write(copies.paths()[3], b"approved\n").unwrap();
    let output = ops.collect_merge_output(copies).unwrap();
    let review = ops.preview_external_resolution(output).unwrap();
    fs::write(s.root.join("other"), b"other\n").unwrap();
    s.git(&["add", "--", "other"]);
    let current = s.git(&["ls-files", "-s", "-z"]);
    assert!(ops.resolve_checked(&review).is_err());
    assert_eq!(s.git(&["ls-files", "-s", "-z"]), current);
    assert_eq!(fs::read(s.root.join(FILE)).unwrap(), original);
}
