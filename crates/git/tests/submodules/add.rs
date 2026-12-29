use super::{CancelToken, Fixture, Git, Repository, fs};
use revgrove_git::SyncStage;

fn parent(f: &Fixture) -> Repository {
    let root = f.dir("parent");
    fs::create_dir(&root).unwrap();
    f.shell(&root, &["init", "-q", "-b", "main"]);
    fs::write(root.join("tracked"), b"original").unwrap();
    f.shell(&root, &["add", "tracked"]);
    f.shell(&root, &["commit", "-qm", "base"]);
    Git::default().open(root, &CancelToken::new()).unwrap()
}

#[test]
fn add_downloads_once_then_registers_a_literal_checkout_without_touching_other_staged_files() {
    let f = Fixture::new();
    let source = f.bare();
    let repo = parent(&f);
    let token = CancelToken::new();
    fs::write(repo.root.join("tracked"), b"already staged").unwrap();
    f.shell(&repo.root, &["add", "tracked"]);
    fs::write(repo.root.join("tracked"), b"working version").unwrap();
    let target = "deps/中文 [1]";
    fs::create_dir(repo.root.join("deps")).unwrap();
    fs::write(repo.root.join("deps/中文 1"), b"not selected").unwrap();
    let plan = repo
        .preview_submodule_add(source.to_str().unwrap(), target, Some("main"), &token)
        .unwrap();
    assert!(!repo.root.join(target).exists());
    assert!(!repo.root.join(".gitmodules").exists());
    assert!(!format!("{plan:?}").contains("upstream.git"));
    let mut events = Vec::new();
    repo.apply_submodule_add(&plan, &token, |p| events.push(p.stage))
        .unwrap();
    assert!(events.contains(&SyncStage::Connecting));
    assert_eq!(events.last(), Some(&SyncStage::Complete));
    let rows = repo.submodules(&token).unwrap();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.path, std::path::Path::new(target));
    assert_eq!(row.branch.as_deref(), Some("main"));
    assert!(row.committed.is_none() && row.checkout == row.index && row.configured);
    assert_eq!(
        f.shell(&repo.root, &["cat-file", "blob", ":tracked"]),
        "already staged"
    );
    assert_eq!(
        fs::read(repo.root.join("tracked")).unwrap(),
        b"working version"
    );
    assert!(
        f.shell(&repo.root, &["ls-files", "--", "deps/中文 1"])
            .is_empty()
    );
    assert!(repo.apply_submodule_add(&plan, &token, |_| {}).is_err());
    assert_eq!(repo.git().open(&repo.root, &token).unwrap(), repo);
}

#[test]
fn add_checks_parent_and_source_identity_policy_existing_metadata_and_branch_before_transfer() {
    let f = Fixture::new();
    let source = f.bare();
    let url = source.to_str().unwrap();
    let repo = parent(&f);
    let c = CancelToken::new();
    assert_eq!(
        repo.preview_submodule_add(url, "", None, &c)
            .unwrap()
            .path(),
        "upstream"
    );
    for bad in [
        "../escape",
        "/rooted",
        ".git/modules/test",
        "deps/.git",
        "deps/..",
        "deps//name",
        "NUL",
        "tracked",
        ".gitmodules",
        "-flag",
        "a:b",
    ] {
        assert!(
            repo.preview_submodule_add(url, bad, None, &c).is_err(),
            "{bad}"
        );
    }
    for bad in [
        "../relative",
        "//host/repo",
        "https://user:SECRET@bad.invalid/test",
        "transport::danger",
    ] {
        let err = repo
            .preview_submodule_add(bad, "test", None, &c)
            .unwrap_err();
        assert!(!err.message.contains("SECRET"));
    }
    assert!(
        repo.preview_submodule_add(url, "test", Some("missing"), &c)
            .is_err()
    );
    fs::create_dir(repo.root.join("deps")).unwrap();
    let preview = || repo.preview_submodule_add(url, "deps/new", None, &c);
    let plan = preview().unwrap();
    fs::rename(repo.root.join("deps"), repo.root.join("old")).unwrap();
    fs::create_dir(repo.root.join("deps")).unwrap();
    assert!(
        repo.apply_submodule_add(&plan, &c, |p| assert_ne!(p.stage, SyncStage::Connecting))
            .is_err()
    );
    let plan = preview().unwrap();
    fs::create_dir(repo.root.join("deps/new")).unwrap();
    fs::write(repo.root.join("deps/new/mine"), b"private").unwrap();
    assert!(repo.apply_submodule_add(&plan, &c, |_| {}).is_err());
    assert_eq!(
        fs::read(repo.root.join("deps/new/mine")).unwrap(),
        b"private"
    );
    let plan = repo
        .preview_submodule_add(url, "elsewhere", None, &c)
        .unwrap();
    fs::rename(&source, f.dir("old-source")).unwrap();
    f.shell(
        &f.0,
        &[
            "clone",
            "--bare",
            "--no-local",
            "-q",
            "seed",
            "upstream.git",
        ],
    );
    assert!(repo.apply_submodule_add(&plan, &c, |_| {}).is_err());
    f.shell(
        &repo.root,
        &["config", "--local", "protocol.file.allow", "never"],
    );
    assert!(
        repo.preview_submodule_add(url, "elsewhere", None, &c)
            .is_err()
    );
    assert!(!repo.root.join("elsewhere").exists());
    assert!(!repo.root.join(".gitmodules").exists());
}

#[test]
fn editing_the_manifest_during_download_preserves_the_child_and_declines_registration() {
    let f = Fixture::new();
    let source = f.bare();
    let repo = parent(&f);
    let c = CancelToken::new();
    let plan = repo
        .preview_submodule_add(source.to_str().unwrap(), "review", None, &c)
        .unwrap();
    let manifest = repo.root.join(".gitmodules");
    let index = repo.git_dir.join("index");
    let before = fs::read(&index).unwrap();
    let mut injected = false;
    let result = repo.apply_submodule_add(&plan, &c, |p| {
        if !injected && p.stage == SyncStage::Connecting {
            fs::write(&manifest, b"# saved in editor\n").unwrap();
            injected = true;
        }
    });
    assert!(injected && result.is_err());
    assert_eq!(fs::read(&manifest).unwrap(), b"# saved in editor\n");
    assert_eq!(fs::read(index).unwrap(), before);
    assert_eq!(
        fs::read(repo.root.join("review/样本.txt")).unwrap(),
        b"local fixture\n"
    );
    assert!(repo.submodules(&c).unwrap().is_empty());
}

#[test]
fn existing_module_comments_are_preserved_and_uncommitted_declarations_block_add() {
    let f = Fixture::new();
    let source = f.bare();
    let repo = f.superproject(&source);
    let c = CancelToken::new();
    let manifest = repo.root.join(".gitmodules");
    let text = fs::read_to_string(&manifest).unwrap() + "# do not discard\n";
    fs::write(&manifest, &text).unwrap();
    assert!(
        repo.preview_submodule_add(source.to_str().unwrap(), "another", None, &c)
            .is_err()
    );
    f.shell(&repo.root, &["commit", "-qam", "save declaration"]);
    let repo = Git::default().open(&repo.root, &c).unwrap();
    let plan = repo
        .preview_submodule_add(source.to_str().unwrap(), "another", None, &c)
        .unwrap();
    repo.apply_submodule_add(&plan, &c, |_| {}).unwrap();
    assert_eq!(repo.submodules(&c).unwrap().len(), 2);
    assert!(
        fs::read_to_string(manifest)
            .unwrap()
            .contains("# do not discard")
    );
}

#[test]
fn swapping_the_new_directory_before_registration_does_not_adopt_or_remove_replacement_files() {
    let f = Fixture::new();
    let source = f.bare();
    let repo = parent(&f);
    let c = CancelToken::new();
    let plan = repo
        .preview_submodule_add(source.to_str().unwrap(), "module", None, &c)
        .unwrap();
    let target = repo.root.join("module");
    let saved = f.dir("saved");
    let previous = fs::read(repo.git_dir.join("index")).unwrap();
    let mut swapped = false;
    let result = repo.apply_submodule_add(&plan, &c, |p| {
        if !swapped
            && p.stage == SyncStage::Updating
            && p.percent.is_none()
            && target.join(".git").is_file()
        {
            fs::rename(&target, &saved).unwrap();
            fs::create_dir(&target).unwrap();
            fs::write(target.join("mine"), b"keep me").unwrap();
            swapped = true;
        }
    });
    assert!(swapped && result.is_err());
    assert_eq!(fs::read(target.join("mine")).unwrap(), b"keep me");
    assert!(saved.join(".git").is_file());
    assert_eq!(fs::read(repo.git_dir.join("index")).unwrap(), previous);
    assert!(!repo.root.join(".gitmodules").exists());
}

#[test]
fn saved_child_work_between_clone_and_registration_is_never_staged_or_cleaned() {
    let f = Fixture::new();
    let source = f.bare();
    let repo = parent(&f);
    let c = CancelToken::new();
    let plan = repo
        .preview_submodule_add(source.to_str().unwrap(), "edited", None, &c)
        .unwrap();
    let target = repo.root.join("edited");
    let config = fs::read(repo.common_dir.join("config")).unwrap();
    let mut saved = false;
    let result = repo.apply_submodule_add(&plan, &c, |p| {
        if !saved
            && p.stage == SyncStage::Updating
            && p.percent.is_none()
            && target.join(".git").is_file()
        {
            fs::write(target.join("user-note"), b"save during clone").unwrap();
            saved = true;
        }
    });
    assert!(saved && result.is_err());
    assert_eq!(
        fs::read(target.join("user-note")).unwrap(),
        b"save during clone"
    );
    assert!(target.join(".git").is_file());
    assert_eq!(fs::read(repo.common_dir.join("config")).unwrap(), config);
    assert!(
        f.shell(&repo.root, &["ls-files", "--", "edited"])
            .is_empty()
    );
    assert!(!repo.root.join(".gitmodules").exists());
}
