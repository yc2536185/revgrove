use super::{Git, Operations, PathBuf, Sandbox, fs};
const URL: &str = "submodule.alias.with.dots.url";
const BRANCH: &str = "submodule.alias.with.dots.branch";

fn fixture(s: &Sandbox) -> PathBuf {
    let source = s.base.join("源 仓库");
    fs::create_dir(&source).unwrap();
    let p = source.to_str().unwrap();
    s.git(&["-C", p, "init", "-q", "-b", "main"]);
    s.git(&[
        "-C",
        p,
        "-c",
        "user.name=Submodule",
        "-c",
        "user.email=module@example.invalid",
        "commit",
        "--allow-empty",
        "-qm",
        "seed",
    ]);
    s.seed("parent", b"main");
    s.git(&[
        "submodule",
        "add",
        "-q",
        "-b",
        "main",
        "--name",
        "alias.with.dots",
        "--",
        p,
        "deps/子项目",
    ]);
    let manifest = s.root.join(".gitmodules");
    let mut data = fs::read(&manifest).unwrap();
    data.extend_from_slice(b"# unrelated comment\n");
    fs::write(&manifest, data).unwrap();
    s.git(&["add", "--", ".gitmodules"]);
    s.git(&["commit", "-qm", "submodule"]);
    source
}

#[test]
fn declaration_edits_remain_unstaged_and_never_sync_or_fetch_implicitly() {
    let s = Sandbox::new();
    fixture(&s);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let item = repo.submodules(&s.token).unwrap().remove(0);
    let config = s.git(&["config", "--local", "--get", URL]);
    let origin = s.git(&["-C", "deps/子项目", "remote", "get-url", "origin"]);
    let destination = s.base.join("new offline path");
    let url = destination.to_str().unwrap();
    let plan = ops
        .submodule_edit_preview(&item, Some(url), Some("topic/中文"))
        .unwrap();
    assert!(!format!("{plan:?}").contains(url));
    let before = s.index(".gitmodules");
    assert_eq!(fs::read(s.root.join(".gitmodules")).unwrap(), before);
    ops.submodule_edit_execute(&plan).unwrap();
    assert_eq!(s.index(".gitmodules"), before);
    assert_eq!(s.git(&["config", "--local", "--get", URL]), config);
    assert_eq!(
        s.git(&["-C", "deps/子项目", "remote", "get-url", "origin"]),
        origin
    );
    assert_eq!(
        s.git(&["config", "--file", ".gitmodules", "--get", BRANCH]),
        "topic/中文\n".as_bytes()
    );
    assert_eq!(
        s.git(&["config", "--file", ".gitmodules", "--get", URL]),
        format!("{url}\n").as_bytes()
    );
    assert!(
        fs::read_to_string(s.root.join(".gitmodules"))
            .unwrap()
            .contains("# unrelated comment")
    );
    assert!(!destination.exists());
    assert!(ops.submodule_edit_execute(&plan).is_err());
    assert_eq!(s.open(), repo);
    s.git(&["commit", "-qam", "new declaration"]);
    let repo = s.open();
    let row = repo.submodules(&s.token).unwrap().remove(0);
    assert!(row.source_differs);
    let ops = Operations::new(&repo, &s.token);
    let plan = ops.submodule_edit_preview(&row, None, None).unwrap();
    ops.submodule_edit_execute(&plan).unwrap();
    assert!(repo.submodules(&s.token).unwrap()[0].branch.is_none());
}

#[test]
fn stale_manifest_hidden_and_staged_changes_locks_and_url_rewrites_reject_confirmation() {
    let s = Sandbox::new();
    fixture(&s);
    let repo = s.open();
    let row = repo.submodules(&s.token).unwrap().remove(0);
    let ops = Operations::new(&repo, &s.token);
    let preview = || ops.submodule_edit_preview(&row, None, Some("."));
    let file = s.root.join(".gitmodules");
    let prior = fs::read(&file).unwrap();
    assert!(ops.submodule_edit_preview(&row, None, Some("-d")).is_err());
    for url in [
        "../other.git",
        "https://credential:SECRET@host/repo",
        "external::unsafe",
        "//server/location",
    ] {
        let error = ops
            .submodule_edit_preview(&row, Some(url), Some("main"))
            .unwrap_err();
        assert!(!error.message.contains("SECRET"));
    }
    s.git(&[
        "config",
        "url.https://mirror.invalid/.insteadof",
        "https://example.invalid/",
    ]);
    assert!(
        ops.submodule_edit_preview(&row, Some("https://example.invalid/test"), Some("main"))
            .is_err()
    );
    let plan = preview().unwrap();
    let lock = s.root.join(".gitmodules.lock");
    fs::write(&lock, b"user lock").unwrap();
    assert!(ops.submodule_edit_execute(&plan).is_err());
    assert_eq!(fs::read(&lock).unwrap(), b"user lock");
    fs::remove_file(lock).unwrap();
    let mut changed = prior.clone();
    changed.extend_from_slice(b"# external edit\n");
    fs::write(&file, &changed).unwrap();
    assert!(ops.submodule_edit_execute(&plan).is_err());
    assert!(preview().is_err());
    assert_eq!(fs::read(&file).unwrap(), changed);
    s.git(&["add", "--", ".gitmodules"]);
    assert!(preview().is_err());
    s.git(&["restore", "--staged", "--", ".gitmodules"]);
    s.git(&["update-index", "--assume-unchanged", "--", ".gitmodules"]);
    assert!(preview().is_err());
    assert_eq!(s.index(".gitmodules"), prior);
}

#[test]
fn uninitialized_linked_edition_does_not_touch_the_primary_manifest_or_child() {
    let s = Sandbox::new();
    fixture(&s);
    let repo = s.open();
    let primary = Operations::new(&repo, &s.token);
    let row = repo.submodules(&s.token).unwrap().remove(0);
    let path = s.base.join("sibling");
    primary.worktree_add(&path, "").unwrap();
    let other = Git::default().open(&path, &s.token).unwrap();
    let linked = Operations::new(&other, &s.token);
    let item = other.submodules(&s.token).unwrap().remove(0);
    assert!(!item.can_open());
    assert!(
        linked
            .submodule_edit_preview(&row, None, Some("."))
            .is_err()
    );
    let plan = linked
        .submodule_edit_preview(&item, None, Some("."))
        .unwrap();
    assert!(primary.submodule_edit_execute(&plan).is_err());
    linked.submodule_edit_execute(&plan).unwrap();
    assert_eq!(
        repo.submodules(&s.token).unwrap()[0].branch.as_deref(),
        Some("main")
    );
    assert_eq!(
        other.submodules(&s.token).unwrap()[0].branch.as_deref(),
        Some(".")
    );
    assert!(!path.join("deps/子项目/.git").exists());
    assert!(repo.status(&s.token).unwrap().is_empty());
}
