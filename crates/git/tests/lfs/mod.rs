use super::{CancelToken, Fixture, Git, Path, Repository, fs};
use revgrove_git::{LFS_LARGE_FILE, LfsEntry, LfsFileState as State, LfsLocal, LfsReport};

fn setup(f: &Fixture) -> Repository {
    let root = f.dir("lfs");
    fs::create_dir(&root).unwrap();
    f.shell(&root, &["init", "-q", "-b", "main"]);
    Git::default().open(root, &CancelToken::new()).unwrap()
}

fn pointer(oid: &str, size: u64) -> String {
    format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize {size}\n")
}

fn item<'a>(report: &'a LfsReport, name: &str) -> &'a LfsEntry {
    report
        .files
        .iter()
        .find(|entry| entry.path == Path::new(name))
        .unwrap()
}

#[test]
fn read_only_inventory_distinguishes_local_objects_pointers_and_large_worktree_files() {
    let f = Fixture::new();
    let repo = setup(&f);
    let root = &repo.root;
    let oid = "abcd".repeat(16);
    let p = pointer(&oid, 4);
    fs::write(
        root.join(".gitattributes"),
        b"*.bin filter=lfs diff=lfs merge=lfs -text\n\"quoted name.img\" filter=lfs -text\n",
    )
    .unwrap();
    fs::write(root.join("中文 空格.bin"), &p).unwrap();
    fs::write(root.join("missing.bin"), &p).unwrap();
    fs::write(root.join("materialized.bin"), &p).unwrap();
    fs::write(root.join("no-rule"), &p).unwrap();
    fs::write(root.join("malformed.bin"), pointer("too-short", 9)).unwrap();
    fs::write(root.join("quoted name.img"), b"ordinary").unwrap();
    fs::write(root.join("small.txt"), b"small").unwrap();
    f.shell(root, &["add", "-A"]);
    f.shell(root, &["commit", "-qm", "pointers"]);
    fs::write(root.join("materialized.bin"), b"data").unwrap();
    fs::remove_file(root.join("missing.bin")).unwrap();
    fs::File::create(root.join("large.new"))
        .unwrap()
        .set_len(LFS_LARGE_FILE + 1)
        .unwrap();
    f.shell(root, &["config", "alias.lfs", "!echo touched > alias-ran"]);
    f.shell(
        root,
        &[
            "config",
            "filter.lfs.clean",
            "echo touched > clean-ran; cat",
        ],
    );
    f.shell(
        root,
        &[
            "config",
            "filter.lfs.smudge",
            "echo touched > smudge-ran; cat",
        ],
    );
    let before = fs::read(repo.git_dir.join("index")).unwrap();
    let c = CancelToken::new();
    let report = repo.lfs_report(&c).unwrap();
    if std::env::var_os("REVGROVE_EXPECT_LFS_MISSING").is_some() {
        assert!(report.version.is_none());
        assert!(report.diagnostic.as_deref().unwrap().contains("git-lfs"));
    }
    assert_eq!(report.rules.len(), 2);
    assert!(report.rules[0].editable);
    assert_eq!(report.rules[1].pattern, "\"quoted name.img\"");
    assert!(!report.rules[1].editable);
    assert_eq!(report.files.len(), 7);
    assert!(!report.limited);
    let selected = item(&report, "中文 空格.bin");
    assert!(selected.indexed && selected.matched);
    assert_eq!(selected.state, State::Pointer);
    assert_eq!(selected.oid.as_deref(), Some(oid.as_str()));
    assert_eq!(selected.declared_size, Some(4));
    assert_eq!(selected.local, LfsLocal::Missing);
    assert_eq!(
        item(&report, "materialized.bin").state,
        State::MaterializedSizeMatch
    );
    assert_eq!(item(&report, "missing.bin").state, State::Missing);
    assert_eq!(item(&report, "malformed.bin").state, State::NeedsPointer);
    assert!(!item(&report, "no-rule").matched);
    assert_eq!(item(&report, "large.new").state, State::LargeFile);
    assert!(!item(&report, "large.new").indexed);
    assert!(
        report
            .files
            .iter()
            .all(|row| row.path != Path::new("small.txt"))
    );
    let object = repo.common_dir.join("lfs/objects/ab/cd").join(&oid);
    fs::create_dir_all(object.parent().unwrap()).unwrap();
    fs::write(&object, b"data").unwrap();
    let report = repo.lfs_report(&c).unwrap();
    assert_eq!(item(&report, "no-rule").local, LfsLocal::SizeMatch);
    fs::write(&object, b"shorter?").unwrap();
    let report = repo.lfs_report(&c).unwrap();
    assert_eq!(item(&report, "no-rule").local, LfsLocal::SizeMismatch);
    f.shell(root, &["config", "lfs.storage", "../not-inspected"]);
    let report = repo.lfs_report(&c).unwrap();
    assert_eq!(item(&report, "no-rule").local, LfsLocal::CustomStorage);
    assert_eq!(fs::read(repo.git_dir.join("index")).unwrap(), before);
    for forbidden in ["alias-ran", "clean-ran", "smudge-ran"] {
        assert!(!root.join(forbidden).exists(), "{forbidden}");
    }
}

#[test]
fn linked_checkouts_resolve_objects_in_the_shared_git_directory() {
    let f = Fixture::new();
    let repo = setup(&f);
    let oid = "01ef".repeat(16);
    fs::write(repo.root.join("asset"), pointer(&oid, 3)).unwrap();
    f.shell(&repo.root, &["add", "asset"]);
    f.shell(&repo.root, &["commit", "-qm", "store"]);
    let other = f.dir("linked");
    f.shell(
        &repo.root,
        &[
            "worktree",
            "add",
            "--detach",
            "--",
            other.to_str().unwrap(),
            "HEAD",
        ],
    );
    let store = repo.common_dir.join("lfs/objects/01/ef");
    fs::create_dir_all(&store).unwrap();
    fs::write(store.join(oid), b"abc").unwrap();
    let c = CancelToken::new();
    let checkout = Git::default().open(other, &c).unwrap();
    assert_ne!(checkout.common_dir, checkout.git_dir);
    let report = checkout.lfs_report(&c).unwrap();
    assert_eq!(item(&report, "asset").local, LfsLocal::SizeMatch);
    let cancelled = CancelToken::new();
    cancelled.cancel();
    assert!(checkout.lfs_report(&cancelled).is_err());
}

#[test]
fn optional_installed_tool_is_probed_by_explicit_git_path_only() {
    let Some(path) = std::env::var_os("REVGROVE_TEST_LFS_GIT") else {
        return;
    };
    let version = Git::new(path)
        .lfs_version(&CancelToken::new())
        .unwrap()
        .unwrap();
    assert!(version.starts_with(|c: char| c.is_ascii_digit()));
    println!("Explicit Git LFS version {version}");
}
