use super::{Operations, Sandbox, fs};
use revgrove_diff::{DiffDocument, LineKind};
use revgrove_git::{DiffOptions, DiffTarget};

#[test]
fn hunk_and_line_selections_keep_raw_invalid_utf8_crlf_and_unterminated_tail() {
    let s = Sandbox::new();
    let name = "选中 行.txt";
    let middle = b"constant\r\n".repeat(15);
    let make = |first: &[u8], last: &[u8]| [b"top\r\n".as_slice(), first, &middle, last].concat();
    let staged = make(b"old\xff\r\n", b"old tail");
    let working = make(b"new\xfe\r\nextra\r\n", b"new tail");
    s.seed(name, b"committed\n");
    s.write(name, &staged);
    s.git(&["add", "--", name]);
    s.write(name, &working);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let root = s.base.join("recovery");
    let (change, doc) = s.preview(name, &DiffTarget::Worktree);
    assert_eq!(doc.hunks().len(), 2);

    let last = ops.discard_hunk_preview(&change, &doc, 1).unwrap();
    assert!(last.summary().contains("第 2 个差异块"));
    let point = ops.discard_execute(&last, &root).unwrap();
    assert_eq!(
        fs::read(s.root.join(name)).unwrap(),
        make(b"new\xfe\r\nextra\r\n", b"old tail")
    );
    assert_eq!(s.index(name), staged);
    ops.recovery_execute(&ops.recovery_preview(point.directory()).unwrap())
        .unwrap();
    assert_eq!(fs::read(s.root.join(name)).unwrap(), working);

    let first = (0..doc.len())
        .find(|i| doc.kind(*i) == Some(LineKind::Deletion))
        .unwrap();
    let selected = ops
        .discard_lines_preview(&change, &doc, first..first + 2)
        .unwrap();
    let point = ops.discard_execute(&selected, &root).unwrap();
    assert_eq!(
        fs::read(s.root.join(name)).unwrap(),
        make(b"old\xff\r\nextra\r\n", b"new tail")
    );
    assert_eq!(s.index(name), staged);
    ops.recovery_execute(&ops.recovery_preview(point.directory()).unwrap())
        .unwrap();
    assert_eq!(fs::read(s.root.join(name)).unwrap(), working);
}

#[test]
fn mixed_line_endings_outside_the_selection_are_never_normalized() {
    let s = Sandbox::new();
    s.seed(".gitattributes", b"*.txt text eol=crlf\n");
    let name = "mixed.txt";
    s.seed(name, b"top\nold\nmiddle\nlast\nbottom\n");
    let working = b"top\nchanged\r\nmiddle\nother\r\nbottom\n";
    s.write(name, working);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let (change, doc) = s.preview(name, &DiffTarget::Worktree);
    let first = (0..doc.len())
        .find(|i| doc.kind(*i) == Some(LineKind::Deletion))
        .unwrap();
    let plan = ops
        .discard_lines_preview(&change, &doc, first..first + 2)
        .unwrap();
    let point = ops
        .discard_execute(&plan, &s.base.join("recovery"))
        .unwrap();
    assert_eq!(
        fs::read(s.root.join(name)).unwrap(),
        b"top\nold\r\nmiddle\nother\r\nbottom\n"
    );
    ops.recovery_execute(&ops.recovery_preview(point.directory()).unwrap())
        .unwrap();
    assert_eq!(fs::read(s.root.join(name)).unwrap(), working);

    // The normalized Git patch is still identical after a physical EOL edit.
    let plan = ops
        .discard_lines_preview(&change, &doc, first..first + 2)
        .unwrap();
    let eol_edit = b"top\r\nchanged\r\nmiddle\nother\r\nbottom\n";
    s.write(name, eol_edit);
    assert_eq!(s.preview(name, &DiffTarget::Worktree).1.raw(), doc.raw());
    assert!(
        ops.discard_execute(&plan, &s.base.join("recovery"))
            .is_err()
    );
    assert_eq!(fs::read(s.root.join(name)).unwrap(), eol_edit);
}

#[test]
fn empty_file_boundaries_round_trip_without_inventing_a_line_ending() {
    let s = Sandbox::new();
    s.seed("empty", b"");
    s.seed("nonempty", b"single line");
    s.write("empty", b"new line");
    s.write("nonempty", b"");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    for (name, expected, original) in [
        ("empty", b"".as_slice(), b"new line".as_slice()),
        ("nonempty", b"single line".as_slice(), b"".as_slice()),
    ] {
        let (change, doc) = s.preview(name, &DiffTarget::Worktree);
        let plan = ops.discard_hunk_preview(&change, &doc, 0).unwrap();
        let point = ops
            .discard_execute(&plan, &s.base.join("recovery"))
            .unwrap();
        assert_eq!(fs::read(s.root.join(name)).unwrap(), expected);
        ops.recovery_execute(&ops.recovery_preview(point.directory()).unwrap())
            .unwrap();
        assert_eq!(fs::read(s.root.join(name)).unwrap(), original);
    }
}

#[test]
fn filtered_eof_and_even_unchanged_display_bytes_do_not_authorize_writes() {
    let s = Sandbox::new();
    s.seed("last.txt", b"before\nlast\n\n");
    let new = b"after\nlast";
    s.write("last.txt", new);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let (change, strict) = s.preview("last.txt", &DiffTarget::Worktree);
    let original = s.git(&["show", ":last.txt"]);
    assert_eq!(original, b"before\nlast\n\n");
    assert!(ops.discard_hunk_preview(&change, &strict, 0).is_ok());
    let options = DiffOptions {
        ignore_cr_at_eol: true,
        ..DiffOptions::default()
    };
    let bytes = repo
        .diff_change_with_options(&DiffTarget::Worktree, &change, &options, &s.token)
        .unwrap();
    assert_ne!(bytes, strict.raw());
    let filtered = DiffDocument::parse_for_display(bytes.clone());
    assert!(filtered.issues().is_empty());
    assert_eq!((filtered.additions(), filtered.deletions()), (1, 2));
    assert!(!DiffDocument::parse(bytes.clone()).issues().is_empty());
    let rejection = ops
        .patch_preview(bytes.into(), revgrove_operations::PatchTarget::Worktree)
        .expect_err("display patch accepted for writing");
    assert!(rejection.message.contains("补丁不完整"), "{rejection}");
    let index_file = s.root.join(".git/index");
    let index = fs::read(&index_file).unwrap();
    let head = s.git(&["rev-parse", "HEAD"]);
    for doc in [
        &filtered,
        &DiffDocument::parse_for_display(strict.raw().to_vec()),
    ] {
        assert!(ops.discard_hunk_preview(&change, doc, 0).is_err());
        assert!(
            ops.discard_lines_preview(&change, doc, 0..doc.len())
                .is_err()
        );
        assert!(
            ops.apply_hunk(&change, &DiffTarget::Worktree, doc, 0)
                .is_err()
        );
        assert!(
            ops.apply_lines(&change, &DiffTarget::Staged, doc, 0..doc.len())
                .is_err()
        );
        assert_eq!(s.git(&["show", ":last.txt"]), original);
        assert_eq!(fs::read(s.root.join("last.txt")).unwrap(), new);
        assert_eq!(fs::read(&index_file).unwrap(), index);
        assert_eq!(s.git(&["rev-parse", "HEAD"]), head);
    }
}

#[test]
fn stale_filtered_context_only_and_binary_selections_cannot_be_written() {
    let s = Sandbox::new();
    s.seed("f", b"before\nold tail");
    s.seed("bin", b"binary\0a");
    s.write("f", b"before\nnew tail");
    s.write("bin", b"binary\0b");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let (change, doc) = s.preview("f", &DiffTarget::Worktree);
    let (binary, binary_doc) = s.preview("bin", &DiffTarget::Worktree);
    assert!(
        ops.discard_lines_preview(&binary, &binary_doc, 0..1)
            .is_err()
    );
    assert!(ops.discard_hunk_preview(&change, &doc, 42).is_err());
    assert!(ops.discard_lines_preview(&change, &doc, 0..1).is_err());
    assert!(
        ops.discard_lines_preview(&change, &doc, 0..doc.len() + 1)
            .is_err()
    );
    let deletion = (0..doc.len())
        .find(|i| doc.kind(*i) == Some(LineKind::Deletion))
        .unwrap();
    assert!(
        ops.discard_lines_preview(&change, &doc, deletion..deletion + 1)
            .is_err()
    );
    let options = DiffOptions {
        unified: 0,
        ..DiffOptions::default()
    };
    let filtered = DiffDocument::parse(
        repo.diff_change_with_options(&DiffTarget::Worktree, &change, &options, &s.token)
            .unwrap(),
    );
    assert!(ops.discard_hunk_preview(&change, &filtered, 0).is_err());
    s.write("f", b"before\nmore recent");
    assert!(ops.discard_hunk_preview(&change, &doc, 0).is_err());
    assert_eq!(fs::read(s.root.join("f")).unwrap(), b"before\nmore recent");
}
