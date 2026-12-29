use super::{CancelToken, DiffTarget, ErrorKind, Fixture, Git, Path, PreviewSource};
use revgrove_git::FileRevision;

fn revision(commit: &str, name: &str) -> FileRevision {
    FileRevision {
        commit: commit.to_owned(),
        path: name.into(),
        deleted: false,
    }
}

#[test]
fn original_line_and_previous_revision_cross_a_rename_without_crossing_recreation() {
    let f = Fixture::new();
    let cancel = CancelToken::new();
    let old = "旧 [x].st";
    let new = "新 name.st";
    f.save(old, b"open\nvalue = 1;\nstop\n");
    f.git(&["add", "-A"]);
    let initial = f.commit();
    f.git(&["mv", "--", old, new]);
    let renamed = f.commit();
    f.save(new, b"header\nopen\nvalue = 1;\nstop\n");
    f.git(&["add", "-A"]);
    let inserted = f.commit();
    f.save(new, b"header\nopen\nvalue    = 1;\nstop\n");
    f.git(&["add", "-A"]);
    let spaced = f.commit();
    f.save(old, b"unrelated occupant\n");
    f.git(&["add", "-A"]);
    let unrelated = f.commit();
    f.git(&["rm", "--", new]);
    let deleted = f.commit();
    f.save(new, b"recreated file\n");
    f.git(&["add", "-A"]);
    let recreated = f.commit();
    let repo = Git::default().open(&f.0, &cancel).unwrap();
    let history = repo
        .file_history_page(Path::new(new), Some(&deleted), 1, &cancel)
        .unwrap();
    let selected = history.entries[0].change();
    let target = DiffTarget::Commit(deleted);
    let normal = repo.blame_change(&target, &selected, &cancel).unwrap();
    assert_eq!(normal.source, PreviewSource::Tree(unrelated.clone()));
    assert_eq!(normal.path, Path::new(new));
    assert_eq!(normal.lines[2].id, spaced);
    let ignored = repo
        .blame_change_with_whitespace(&target, &selected, true, &cancel)
        .unwrap();
    assert_eq!(ignored.oid, normal.oid);
    let line = &ignored.lines[2];
    assert_eq!(line.path, Path::new(old));
    assert_eq!(line.id, initial);
    assert_eq!((line.original_line, line.line), (2, 3));
    assert_eq!(line.text, "value    = 1;");
    let original = repo
        .blame_revision(&revision(&line.id, old), true, &cancel)
        .unwrap();
    assert_eq!(original.lines[line.original_line - 1].text, "value = 1;");
    let previous = |current: &FileRevision| repo.previous_blame_revision(current, &cancel).unwrap();
    assert_eq!(
        previous(&revision(&unrelated, new)),
        Some(revision(&inserted, new))
    );
    assert_eq!(
        previous(&revision(&inserted, new)),
        Some(revision(&renamed, new))
    );
    assert_eq!(
        previous(&revision(&renamed, new)),
        Some(revision(&initial, old))
    );
    assert!(previous(&revision(&initial, old)).is_none());
    assert!(previous(&revision(&recreated, new)).is_none());
    assert!(
        repo.blame_revision(&revision(&initial, new), false, &cancel)
            .is_err()
    );
    assert!(
        repo.previous_blame_revision(&revision("HEAD", new), &cancel)
            .is_err()
    );
    cancel.cancel();
    assert_eq!(
        repo.previous_blame_revision(&revision(&renamed, new), &cancel)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
}

#[test]
fn local_identity_is_bound_to_the_exact_bytes_and_whitespace_only_changes_are_optional() {
    let f = Fixture::new();
    let cancel = CancelToken::new();
    f.save("local.st", b"key = 2;\nold\n");
    f.git(&["add", "-A"]);
    let base = f.commit();
    f.save("local.st", b"key = 2;\nstaged\n");
    f.git(&["add", "-A"]);
    f.save("local.st", b"key  = 2;\nlocal\n");
    let index = f.git(&["ls-files", "--stage", "-z"]);
    let repo = Git::default().open(&f.0, &cancel).unwrap();
    let file = repo.status(&cancel).unwrap().remove(0);
    let staged = repo
        .blame_change(&DiffTarget::Staged, &file, &cancel)
        .unwrap();
    let local = |ignore| {
        repo.blame_change_with_whitespace(&DiffTarget::Worktree, &file, ignore, &cancel)
            .unwrap()
    };
    let ordinary = local(false);
    let ignored = local(true);
    assert_ne!(staged.oid, ordinary.oid);
    assert_eq!(ordinary.oid, ignored.oid);
    assert_eq!(
        ordinary.oid,
        f.git(&["hash-object", "--no-filters", "local.st"])
    );
    assert!(ordinary.lines[0].is_uncommitted());
    assert_eq!(ignored.lines[0].id, base);
    assert!(ignored.lines[1].is_uncommitted());
    f.save("local.st", b"key  = 2;\nother\n");
    assert_ne!(local(true).oid, ignored.oid);
    assert_eq!(f.git(&["ls-files", "--stage", "-z"]), index);
    assert_eq!(f.git(&["rev-parse", "HEAD"]), base);
}
