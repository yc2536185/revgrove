use super::{Operations, Sandbox, Stage, Unstage, fs};
use revgrove_diff::DiffDocument;
use revgrove_git::{CancelToken, DiffOptions, DiffTarget, ErrorKind};
use revgrove_operations::{BatchAction, FilePlan};

fn review(s: &Sandbox, name: &str, action: BatchAction) -> FilePlan {
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let row = s.change(name);
    let view = ops.file_view(action, &row).unwrap();
    let side = match action {
        Unstage => DiffTarget::Staged,
        Stage if row.is_untracked() => DiffTarget::Untracked,
        Stage => DiffTarget::Worktree,
    };
    let doc = DiffDocument::parse(repo.diff_change(&side, &row, &s.token).unwrap());
    ops.file_preview(&view, Some((&doc, DiffOptions::default())))
        .unwrap()
}

#[test]
fn a_same_length_edit_between_display_review_and_confirmation_is_rejected() {
    let s = Sandbox::new();
    s.seed("tracked", b"base\n");
    s.write("tracked", b"first\n");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let (row, shown) = s.preview("tracked", &DiffTarget::Worktree);
    let first = ops.file_view(Stage, &row).unwrap();
    s.write("tracked", b"other\n");
    assert_eq!(s.change("tracked"), row);
    assert!(ops.file_preview(&first, None).is_err());
    let later = ops.file_view(Stage, &row).unwrap();
    assert!(
        ops.file_preview(&later, Some((&shown, DiffOptions::default())))
            .is_err()
    );
    let approved = review(&s, "tracked", Stage);
    s.write("tracked", b"third\n");
    assert_eq!(s.change("tracked"), row);
    assert!(ops.file_execute(&approved).is_err());
    assert_eq!(s.index("tracked"), b"base\n");
    assert_eq!(fs::read(s.root.join("tracked")).unwrap(), b"third\n");
}

#[test]
fn identical_replacements_and_directory_substitution_are_not_the_approved_file() {
    let s = Sandbox::new();
    s.seed("file", b"old");
    s.write("file", b"new");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let approved = review(&s, "file", Stage);
    fs::rename(s.root.join("file"), s.base.join("original")).unwrap();
    s.write("file", b"new");
    assert!(ops.file_execute(&approved).is_err());
    let next = review(&s, "file", Stage);
    fs::rename(s.root.join("file"), s.base.join("replacement")).unwrap();
    fs::create_dir(s.root.join("file")).unwrap();
    s.write("file/child", b"unreviewed");
    assert!(ops.file_execute(&next).is_err());
    assert_eq!(s.index("file"), b"old");
    assert_eq!(fs::read(s.root.join("file/child")).unwrap(), b"unreviewed");
}

#[test]
fn restaging_only_the_index_invalidates_both_sides_of_a_mixed_change() {
    let s = Sandbox::new();
    s.seed("a", b"base\n");
    s.write("a", b"index A\n");
    s.git(&["add", "a"]);
    s.write("a", b"working\n");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let stage = review(&s, "a", Stage);
    let unstage = review(&s, "a", Unstage);
    let row = s.change("a");
    assert_eq!((row.index, row.worktree), ('M', 'M'));
    assert!(stage.matches(Stage, &row));
    assert!(!unstage.matches(Stage, &row));
    s.write("source", b"index B\n");
    let oid = String::from_utf8(s.git(&["hash-object", "-w", "source"])).unwrap();
    s.git(&["update-index", "--cacheinfo", "100644", oid.trim(), "a"]);
    assert_eq!(s.change("a"), row);
    assert!(ops.file_execute(&stage).is_err());
    assert!(ops.file_execute(&unstage).is_err());
    assert_eq!(s.index("a"), b"index B\n");
    assert_eq!(fs::read(s.root.join("a")).unwrap(), b"working\n");
    ops.file_execute(&review(&s, "a", Unstage)).unwrap();
    assert_eq!(s.index("a"), b"base\n");
    assert_eq!(fs::read(s.root.join("a")).unwrap(), b"working\n");
}

#[test]
fn untracked_literal_paths_bind_the_no_index_preview_and_only_stage_the_selected_file() {
    let s = Sandbox::new();
    let name = "--中文 [1].txt";
    s.write(name, b"first\n");
    s.write("--中文 1.txt", b"not selected\n");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let approved = review(&s, name, Stage);
    s.write(name, b"other\n");
    assert!(ops.file_execute(&approved).is_err());
    assert!(s.git(&["ls-files"]).is_empty());
    ops.file_execute(&review(&s, name, Stage)).unwrap();
    assert_eq!(s.index(name), b"other\n");
    assert!(s.change("--中文 1.txt").is_untracked());
    ops.file_execute(&review(&s, name, Unstage)).unwrap();
    assert!(s.git(&["ls-files"]).is_empty());
    assert_eq!(fs::read(s.root.join(name)).unwrap(), b"other\n");
}

#[test]
fn binary_approval_is_bound_to_the_content_and_the_originating_checkout() {
    let s = Sandbox::new();
    s.seed("raw", b"\0old");
    s.write("raw", b"\0new");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let view = ops.file_view(Stage, &s.change("raw")).unwrap();
    let plan = ops.file_preview(&view, None).unwrap();
    let cancel = CancelToken::new();
    cancel.cancel();
    assert_eq!(
        Operations::new(&repo, &cancel)
            .file_execute(&plan)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    let other = Sandbox::new();
    other.seed("raw", b"\0old");
    other.write("raw", b"\0new");
    assert!(
        Operations::new(&other.open(), &other.token)
            .file_execute(&plan)
            .is_err()
    );
    s.write("raw", b"\0end");
    assert!(ops.file_execute(&plan).is_err());
    assert_eq!(s.index("raw"), b"\0old");
    let view = ops.file_view(Stage, &s.change("raw")).unwrap();
    ops.file_execute(&ops.file_preview(&view, None).unwrap())
        .unwrap();
    assert_eq!(s.index("raw"), b"\0end");
}

#[test]
fn reader_source_requires_unchanged_bytes_identity_checkout_and_side_without_reusing_approval() {
    let s = Sandbox::new();
    s.seed("file", b"base\n");
    s.write("file", b"index\n");
    s.git(&["add", "file"]);
    s.write("file", b"work\n");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let row = s.change("file");
    let displayed = ops.file_view(Stage, &row).unwrap();
    let approved = review(&s, "file", Stage);
    let current = || ops.file_view(Stage, &row).unwrap();
    s.write("other", b"other file\n");
    s.git(&["add", "other"]);
    assert!(displayed.same_reader_source(&current()));
    assert!(!displayed.same_reader_source(&ops.file_view(Unstage, &row).unwrap()));
    assert!(ops.file_execute(&approved).is_err());
    s.write("file", b"edit\n");
    assert!(!displayed.same_reader_source(&current()));
    s.write("file", b"work\n");
    assert!(displayed.same_reader_source(&current()));
    fs::rename(s.root.join("file"), s.base.join("original")).unwrap();
    s.write("file", b"work\n");
    assert!(!displayed.same_reader_source(&current()));
    let other = Sandbox::new();
    other.seed("file", b"base\n");
    other.write("file", b"index\n");
    other.git(&["add", "file"]);
    other.write("file", b"work\n");
    let copy = Operations::new(&other.open(), &other.token)
        .file_view(Stage, &other.change("file"))
        .unwrap();
    assert!(!displayed.same_reader_source(&copy));
    assert_eq!(s.index("file"), b"index\n");
}

#[test]
fn unverified_large_worktree_bytes_never_authorize_restoring_a_preview() {
    let s = Sandbox::new();
    s.seed("large", b"old\n");
    fs::File::create(s.root.join("large"))
        .unwrap()
        .set_len(revgrove_git::PREVIEW_LIMIT + 1)
        .unwrap();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let row = s.change("large");
    let first = ops.file_view(Stage, &row).unwrap();
    let later = ops.file_view(Stage, &row).unwrap();
    assert!(!first.reader_source_known());
    assert!(!first.same_reader_source(&later));
}
