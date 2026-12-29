use super::Sample;
use revgrove_git::{CancelToken, ErrorKind, run_operation};
use std::{fs, path::Path};

#[test]
fn actual_zip_honors_committed_attributes_scope_and_pinned_id_without_filters() {
    let s = Sample::new();
    let folder = "--output=别人 [x]";
    let file = format!("{folder}/中文.txt");
    s.commit(&file, b"$Format:%H$\n", "seed");
    s.commit(&format!("{folder}/other.bin"), &[0, 255, 1, 3], "binary");
    s.commit(&format!("{folder}/omit"), b"not exported", "secret");
    let commit = s.commit(
        ".gitattributes",
        b"omit export-ignore\n*.txt export-subst\n*.bin filter=blocked\n",
        "rules",
    );
    let repo = s.open();
    // Establish the reference ZIP before installing local-only filter rules.
    let expected = run_operation(
        repo.command("archive")
            .args(["--format=zip", &commit, "--", folder]),
        None,
        &s.token,
    )
    .unwrap();
    fs::write(s.root.join(&file), b"unsaved bytes").unwrap();
    fs::write(s.root.join(".gitattributes"), b"* export-ignore\n").unwrap();
    fs::create_dir_all(s.root.join(".git/info")).unwrap();
    fs::write(s.root.join(".git/info/attributes"), b"* export-ignore\n").unwrap();
    s.git(&["config", "--local", "filter.blocked.required", "true"]);
    s.git(&[
        "config",
        "--local",
        "filter.blocked.smudge",
        "must-never-be-launched",
    ]);
    s.git(&[
        "config",
        "--local",
        "tar.zip.command",
        "must-never-be-launched",
    ]);
    let index = fs::read(s.root.join(".git/index")).unwrap();
    let mut parent = s.dir.join("export");
    while parent.to_string_lossy().encode_utf16().count() < 330 {
        parent.push("中文长目录-123456789");
    }
    fs::create_dir_all(&parent).unwrap();
    let path = parent.join("中 文 [v1].zip");
    let plan = repo
        .preview_archive(&commit.to_uppercase(), Path::new(folder), &path, &s.token)
        .unwrap();
    assert_eq!(plan.commit(), commit);
    assert_eq!(plan.folder(), Path::new(folder));
    assert_eq!(plan.destination(), path);
    assert_eq!(plan.stats().files, 2);
    assert_eq!(plan.stats().directories, 1);
    assert_eq!(plan.stats().bytes, expected.len() as u64);
    assert!(!path.exists());
    // Simulate HEAD moving while the confirmation stays open.
    s.git(&["update-ref", "refs/heads/main", "HEAD~1"]);
    let changed = s.git(&["rev-parse", "HEAD"]);
    let exported = plan.publish(&s.token).unwrap();
    assert_eq!(fs::read(&path).unwrap(), expected);
    assert_eq!(fs::metadata(&path).unwrap().len(), exported.bytes);
    assert_eq!(s.git(&["rev-parse", "HEAD"]), changed);
    assert_eq!(fs::read(s.root.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read(s.root.join(file)).unwrap(), b"unsaved bytes");
}

#[test]
fn links_and_gitlinks_do_not_fetch_or_copy_worktree_content() {
    let s = Sample::new();
    let seed = s.commit("seed", b"raw-link-target", "base");
    let oid = s.git(&["rev-parse", "HEAD:seed"]);
    s.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("160000,{seed},module"),
    ]);
    s.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("120000,{oid},link"),
    ]);
    s.git(&["commit", "-qm", "links"]);
    let id = s.git(&["rev-parse", "HEAD"]);
    let repo = s.open();
    let file = s.dir.join("graph.zip");
    let plan = repo
        .preview_archive(&id, Path::new(""), &file, &s.token)
        .unwrap();
    assert_eq!(plan.stats().files, 1);
    assert_eq!(plan.stats().symlinks, 1);
    assert_eq!(plan.stats().directories, 1);
    let token = CancelToken::new();
    token.cancel();
    assert_eq!(plan.publish(&token).unwrap_err().kind, ErrorKind::Cancelled);
    assert!(!file.exists());
    assert!(
        repo.preview_archive(&id, Path::new(""), &file, &token)
            .is_err()
    );
}

#[test]
fn invalid_arguments_non_commit_objects_and_protected_destinations_fail_closed() {
    let s = Sample::new();
    let id = s.commit("data", b"original", "base");
    let linked = s.dir.join("linked");
    s.git(&[
        "worktree",
        "add",
        "--detach",
        "-q",
        linked.to_str().unwrap(),
        "HEAD",
    ]);
    s.git(&["tag", "-a", "v1", "-m", "test"]);
    let repo = s.open();
    let output = s.dir.join("out.zip");
    for bogus in [
        "--remote=bad",
        "HEAD",
        &id[..12],
        &s.git(&["rev-parse", "v1"]),
        &s.git(&["rev-parse", "HEAD:data"]),
    ] {
        assert!(
            repo.preview_archive(bogus, Path::new(""), &output, &s.token)
                .is_err()
        );
    }
    for scope in ["../", ":(glob)*", "data", "not-a-tree", "a/.git/b"] {
        assert!(
            repo.preview_archive(&id, Path::new(scope), &output, &s.token)
                .is_err()
        );
    }
    for path in [
        Path::new("not-absolute.zip").to_owned(),
        s.dir.join("out.tar"),
        s.dir.join("NUL.zip"),
        s.dir.join("x:y.zip"),
        s.root.join("new.zip"),
        s.root.join(".git/archive.zip"),
        linked.join("abc.zip"),
    ] {
        assert!(
            repo.preview_archive(&id, Path::new(""), &path, &s.token)
                .is_err(),
            "{path:?}"
        );
    }
    assert!(!output.exists());
}

#[test]
fn destination_appearing_or_parent_changing_after_preview_preserves_existing_data() {
    let s = Sample::new();
    let id = s.commit("data", b"hello", "base");
    let repo = s.open();
    let dir = s.dir.join("exports");
    fs::create_dir(&dir).unwrap();
    let destination = dir.join("archive.zip");
    let preview = || repo.preview_archive(&id, Path::new(""), &destination, &s.token);
    let plan = preview().unwrap();
    fs::rename(&dir, s.dir.join("previous")).unwrap();
    fs::create_dir(&dir).unwrap();
    assert!(plan.publish(&s.token).is_err());
    assert!(!destination.exists());
    let plan = preview().unwrap();
    fs::write(&destination, b"mine").unwrap();
    assert!(plan.publish(&s.token).is_err());
    assert!(preview().is_err());
    assert_eq!(fs::read(&destination).unwrap(), b"mine");
    assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
}
