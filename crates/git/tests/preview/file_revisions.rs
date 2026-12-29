use super::{
    CancelToken, ErrorKind, Fixture, Git, PREVIEW_LIMIT, PREVIEW_PREFIX, Path, PreviewContent,
};
use revgrove_git::{DiffOptions, FileRevision, FileRevisionDiff, RevisionContent};

fn patch(result: FileRevisionDiff) -> String {
    let RevisionContent::Patch(bytes) = result.content else {
        panic!("expected one text comparison")
    };
    String::from_utf8(bytes).unwrap()
}

#[test]
fn each_endpoint_owns_its_path_even_after_reuse_and_deletion() {
    let f = Fixture::new();
    let cancel = CancelToken::new();
    let first = "旧 [x].st";
    let middle = "renamed.st";
    let last = "第三个名字.st";
    f.save(first, b"header\nold\ntrailer\n");
    f.git(&["add", "-A"]);
    let root = f.commit();
    f.git(&["mv", "--", first, middle]);
    f.commit();
    f.git(&["mv", "--", middle, last]);
    f.commit();
    f.save(last, b"header\nnew\ntrailer\n");
    f.save(first, b"other occupant\n");
    f.git(&["add", "-A"]);
    let changed = f.commit();
    f.git(&["rm", "--", last]);
    let deleted = f.commit();
    f.save(last, b"staged only\n");
    f.git(&["add", "-A"]);
    f.save(last, b"disk only\n");
    let index = f.git(&["ls-files", "--stage", "-z"]);
    let repo = Git::default().open(&f.0, &cancel).unwrap();
    let rows = repo
        .file_history_page(Path::new(last), Some(&deleted), 20, &cancel)
        .unwrap();
    let versions: Vec<_> = rows.entries.iter().map(FileRevision::from).collect();
    assert_eq!(versions.len(), 5);
    let (a, b, gone) = (&versions[4], &versions[1], &versions[0]);
    assert_eq!(a.commit, root);
    assert_eq!(a.path, Path::new(first));
    assert_eq!(b.commit, changed);
    assert!(gone.deleted);
    let diff = |left, right| {
        repo.compare_file_revisions(left, right, &DiffOptions::default(), &cancel)
            .unwrap()
    };
    assert!(matches!(
        diff(a, &versions[2]).content,
        RevisionContent::Identical
    ));
    let result = diff(a, b);
    assert_eq!(result.files.old.as_ref().unwrap().path, a.path);
    assert_eq!(result.files.new.as_ref().unwrap().path, b.path);
    let forward = patch(result);
    assert_eq!(forward.matches("diff --git ").count(), 1);
    assert!(forward.contains("-old\n+new\n"));
    assert!(patch(diff(b, a)).contains("-new\n+old\n"));
    let removed = patch(diff(a, gone));
    assert!(removed.contains("deleted file mode") && removed.contains("-old\n"));
    let added = patch(diff(gone, a));
    assert!(added.contains("new file mode") && added.contains("+old\n"));
    for data in [forward, removed, added] {
        assert!(!data.contains("other occupant"));
        assert!(!data.contains("staged only") && !data.contains("disk only"));
    }
    assert_eq!(f.git(&["rev-parse", "HEAD"]), deleted);
    assert_eq!(f.git(&["ls-files", "--stage", "-z"]), index);
    assert_eq!(std::fs::read(f.0.join(last)).unwrap(), b"disk only\n");
}

#[test]
fn two_deletions_and_a_committed_recreation_keep_separate_identities() {
    let f = Fixture::new();
    let cancel = CancelToken::new();
    let name = "reused.st";
    f.save(name, b"first occupant\n");
    f.git(&["add", "--", name]);
    let first = f.commit();
    f.git(&["rm", "--", name]);
    let deleted = f.commit();
    f.save(name, b"second occupant\n");
    f.git(&["add", "--", name]);
    let recreated = f.commit();
    f.git(&["rm", "--", name]);
    let deleted_again = f.commit();
    f.save(name, b"untracked occupant\n");

    let repo = Git::default().open(&f.0, &cancel).unwrap();
    let version = |id: &str| {
        let history = repo
            .file_history_page(Path::new(name), Some(id), 1, &cancel)
            .unwrap();
        let entry = FileRevision::from(&history.entries[0]);
        assert_eq!(entry.commit, id);
        entry
    };
    let first = version(&first);
    let gone = version(&deleted);
    let next = version(&recreated);
    let gone_again = version(&deleted_again);
    assert!(gone.deleted && gone_again.deleted && !next.deleted);
    let diff = |left, right| {
        repo.compare_file_revisions(left, right, &DiffOptions::default(), &cancel)
            .unwrap()
    };
    let empty = diff(&gone, &gone_again);
    assert!(empty.files.old.is_none() && empty.files.new.is_none());
    assert!(matches!(empty.content, RevisionContent::Identical));
    let replaced = patch(diff(&first, &next));
    assert!(replaced.contains("-first occupant\n+second occupant\n"));
    for absent in [&gone, &gone_again] {
        let add = patch(diff(absent, &next));
        let remove = patch(diff(&next, absent));
        assert!(add.contains("+second occupant\n") && remove.contains("-second occupant\n"));
        for data in [add, remove] {
            assert!(!data.contains("first occupant") && !data.contains("untracked occupant"));
        }
    }
    assert_eq!(f.git(&["rev-parse", "HEAD"]), deleted_again);
    assert_eq!(
        std::fs::read(f.0.join(name)).unwrap(),
        b"untracked occupant\n"
    );
}

#[test]
fn options_and_absence_are_checked_before_treating_a_version_as_empty() {
    let f = Fixture::new();
    let cancel = CancelToken::new();
    let name = "value.c";
    f.save(name, b"before\ncount = 7;\nafter\n");
    f.git(&["add", "-A"]);
    let a = FileRevision {
        commit: f.commit(),
        path: name.into(),
        deleted: false,
    };
    f.save(name, b"before\ncount    = 7;\nafter\n");
    f.git(&["add", "-A"]);
    let b = FileRevision {
        commit: f.commit(),
        ..a.clone()
    };
    let repo = Git::default().open(&f.0, &cancel).unwrap();
    let mut options = DiffOptions {
        unified: 0,
        ..Default::default()
    };
    assert!(
        patch(
            repo.compare_file_revisions(&a, &b, &options, &cancel)
                .unwrap()
        )
        .contains("@@ -2 +2 @@")
    );
    options.ignore_whitespace = true;
    assert!(
        patch(
            repo.compare_file_revisions(&a, &b, &options, &cancel)
                .unwrap()
        )
        .is_empty()
    );
    for invalid in [
        FileRevision {
            commit: "HEAD".into(),
            ..a.clone()
        },
        FileRevision {
            path: "../outside".into(),
            ..a.clone()
        },
        FileRevision {
            path: "missing".into(),
            ..a.clone()
        },
        FileRevision {
            deleted: true,
            ..a.clone()
        },
    ] {
        assert_eq!(
            repo.compare_file_revisions(&invalid, &b, &options, &cancel)
                .unwrap_err()
                .kind,
            ErrorKind::InvalidInput
        );
    }
    cancel.cancel();
    assert_eq!(
        repo.compare_file_revisions(&a, &b, &options, &cancel)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
}

#[test]
fn selected_change_uses_the_real_parent_and_snapshot_never_borrows_another_path() {
    let f = Fixture::new();
    let cancel = CancelToken::new();
    let original = "old [x].st";
    let path = "新 名.st";
    let content = b"head\ncommon\nold line\ntail\n";
    f.save(original, content);
    f.git(&["add", "-A"]);
    let root = f.commit();
    f.save("unrelated", b"skip this commit\n");
    f.git(&["add", "-A"]);
    let parent = f.commit();
    f.git(&["mv", "--", original, path]);
    let rename = f.commit();
    f.save(original, b"new occupant\n");
    f.save(path, b"head\ncommon\nnew line\ntail\n");
    f.git(&["add", "-A"]);
    f.commit();
    f.git(&["rm", "--", path]);
    let deletion = f.commit();
    f.save(path, b"untracked occupant\n");
    let repo = Git::default().open(&f.0, &cancel).unwrap();
    let page = repo
        .file_history_page(Path::new(path), Some(&deletion), 10, &cancel)
        .unwrap();
    let [gone, edit, moved, initial] = page.entries.as_slice() else {
        panic!("expected deletion, edit, rename and initial creation");
    };
    let change = |row| {
        repo.file_revision_change(row, &DiffOptions::default(), &cancel)
            .unwrap()
    };
    let snapshot = |row: &revgrove_git::FileHistoryEntry| {
        repo.file_revision_snapshot(&FileRevision::from(row), &cancel)
            .unwrap()
    };
    assert_eq!(initial.id, root);
    assert_eq!(
        snapshot(initial).unwrap().content,
        PreviewContent::Bytes(content.to_vec())
    );
    assert!(patch(change(initial)).contains("+old line\n"));
    assert_eq!(moved.id, rename);
    let delta = change(moved);
    assert!(matches!(delta.content, RevisionContent::Identical));
    let old = delta.files.old.unwrap();
    assert_eq!(old.path, Path::new(original));
    assert_eq!(old.source, revgrove_git::PreviewSource::Tree(parent));
    assert_eq!(delta.files.new.unwrap().path, Path::new(path));
    let text = patch(change(edit));
    assert!(text.contains("-old line\n+new line\n") && !text.contains("occupant"));
    assert!(snapshot(gone).is_none());
    let removed = patch(change(gone));
    assert!(removed.contains("-new line\n") && !removed.contains("occupant"));
    let mut wrong = moved.clone();
    wrong.previous_path = Some("missing.st".into());
    assert!(
        repo.file_revision_change(&wrong, &DiffOptions::default(), &cancel)
            .is_err()
    );
    cancel.cancel();
    assert_eq!(
        repo.file_revision_snapshot(&FileRevision::from(initial), &cancel)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
}

#[test]
fn snapshot_preserves_empty_blobs_and_exact_lfs_pointer_bytes() {
    let f = Fixture::new();
    let cancel = CancelToken::new();
    let pointer = format!(
        "version https://git-lfs.github.com/spec/v1\noid sha256:{}\nsize 9876\n",
        "a".repeat(64)
    );
    f.save("pointer", pointer.as_bytes());
    f.save("empty", b"");
    f.git(&["add", "-A"]);
    let id = f.commit();
    f.save("pointer", b"uncommitted bytes");
    let repo = Git::default().open(&f.0, &cancel).unwrap();
    for (path, data) in [("empty", b"".as_slice()), ("pointer", pointer.as_bytes())] {
        let row = FileRevision {
            commit: id.clone(),
            path: path.into(),
            deleted: false,
        };
        let file = repo.file_revision_snapshot(&row, &cancel).unwrap().unwrap();
        assert_eq!(file.is_lfs_pointer(), path == "pointer");
        assert_eq!(file.content, PreviewContent::Bytes(data.to_vec()));
        assert_eq!(
            file.oid,
            Some(f.git(&["rev-parse", &format!("{id}:{path}")]))
        );
    }
}

#[test]
fn committed_blame_rejects_non_text_before_reading_line_origins() {
    let f = Fixture::new();
    let cancel = CancelToken::new();
    let mut binary = vec![b'x'; 10_000];
    binary.extend_from_slice(b"\0after prefix\n");
    f.save("binary", &binary);
    f.save("long", &vec![b'x'; 1024 * 1024 + 1]);
    f.save(
        "pointer",
        format!(
            "version https://git-lfs.github.com/spec/v1\noid sha256:{}\nsize 400\n",
            "1".repeat(64)
        )
        .as_bytes(),
    );
    f.save("ok", b"text\n");
    f.git(&["add", "-A"]);
    let base = f.commit();
    let blob = f.git(&["rev-parse", "HEAD:ok"]);
    f.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("120000,{blob},link"),
    ]);
    f.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("160000,{base},module"),
    ]);
    let special = f.commit();
    f.git(&["rm", "--", "binary"]);
    let deletion = f.commit();
    f.save("binary", b"untracked text\n");
    let repo = Git::default().open(&f.0, &cancel).unwrap();
    for name in ["binary", "long", "pointer", "link", "module"] {
        let issue = repo
            .blame(Path::new(name), Some(&special), &cancel)
            .unwrap_err();
        assert_eq!(issue.kind, ErrorKind::InvalidInput, "{name}: {issue}");
    }
    let gone = repo
        .file_history_page(Path::new("binary"), Some(&deletion), 1, &cancel)
        .unwrap();
    let issue = repo
        .blame_change(
            &revgrove_git::DiffTarget::Commit(deletion),
            &gone.entries[0].change(),
            &cancel,
        )
        .unwrap_err();
    assert!(issue.message.contains("二进制"));
    assert_eq!(
        repo.blame(Path::new("ok"), Some(&special), &cancel)
            .unwrap()[0]
            .id,
        base
    );
}

#[test]
fn historical_binary_and_prefixes_go_to_the_pager_with_original_object_ids() {
    let f = Fixture::new();
    let cancel = CancelToken::new();
    let file = "memory.bin";
    f.save(file, &[1, 0, 2]);
    f.git(&["add", "-A"]);
    let a = FileRevision {
        commit: f.commit(),
        path: file.into(),
        deleted: false,
    };
    f.save(file, &[3, 0, 4]);
    f.git(&["add", "-A"]);
    let b = FileRevision {
        commit: f.commit(),
        ..a.clone()
    };
    std::fs::File::create(f.0.join(file))
        .unwrap()
        .set_len(PREVIEW_LIMIT + 1)
        .unwrap();
    f.git(&["add", "-A"]);
    let c = FileRevision {
        commit: f.commit(),
        ..a.clone()
    };
    let repo = Git::default().open(&f.0, &cancel).unwrap();
    let pair = |left, right| {
        repo.compare_file_revisions(left, right, &DiffOptions::default(), &cancel)
            .unwrap()
    };
    let small = pair(&a, &b);
    assert!(matches!(small.content, RevisionContent::Paged(_)));
    assert_eq!(
        small.files.old.unwrap().content,
        PreviewContent::Bytes(vec![1, 0, 2])
    );
    assert_eq!(
        small.files.new.unwrap().content,
        PreviewContent::Bytes(vec![3, 0, 4])
    );
    let big = pair(&c, &b);
    assert!(matches!(big.content, RevisionContent::Paged(_)));
    let issue = repo
        .blame(Path::new(file), Some(&c.commit), &cancel)
        .unwrap_err();
    assert_eq!(issue.kind, ErrorKind::InvalidInput);
    assert!(issue.message.contains("超大文件"));
    let first = big.files.old.unwrap();
    assert_eq!(first.oid, Some(f.git(&["rev-parse", "HEAD:memory.bin"])));
    assert!(matches!(first.content,PreviewContent::Prefix(data) if data.len()==PREVIEW_PREFIX));
}
