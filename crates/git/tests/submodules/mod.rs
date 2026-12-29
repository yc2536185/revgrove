mod add;
mod update;
use super::{CancelToken, Fixture, Git, Path, PathBuf, Repository, fs};
use revgrove_git::{SubmoduleState as State, run_operation};

impl Fixture {
    fn superproject(&self, source: &Path) -> Repository {
        let root = self.dir("super");
        fs::create_dir(&root).unwrap();
        self.shell(&root, &["init", "-q", "-b", "main"]);
        self.shell(
            &root,
            &[
                "submodule",
                "add",
                "-q",
                "--name",
                "alias.with.dots",
                "-b",
                "main",
                "--",
                source.to_str().unwrap(),
                "deps/中文 project",
            ],
        );
        self.shell(&root, &["commit", "-qm", "pin module"]);
        Git::default().open(&root, &CancelToken::new()).unwrap()
    }
}

#[test]
fn inventory_preserves_gitlink_stages_child_state_and_raw_diffs() {
    let f = Fixture::new();
    let source = f.bare();
    let repo = f.superproject(&source);
    let c = CancelToken::new();
    let first = repo.submodules(&c).unwrap().pop().unwrap();
    assert_eq!(first.name, "alias.with.dots");
    assert_eq!(first.path, Path::new("deps/中文 project"));
    assert_eq!(first.branch.as_deref(), Some("main"));
    assert_eq!(first.state, State::Normal);
    assert_eq!(first.committed, first.index);
    assert_eq!(first.checkout, first.index);
    assert!(first.configured && first.can_open());
    let child = repo.open_submodule(&first, &c).unwrap();
    assert_eq!(child.root, repo.root.join(&first.path));
    fs::write(child.root.join("样本.txt"), b"edited\n").unwrap();
    fs::write(child.root.join("other"), b"untracked").unwrap();
    let dirty = repo.submodules(&c).unwrap().pop().unwrap();
    assert!(dirty.dirty && dirty.untracked);
    assert_eq!(dirty.state, State::Modified);
    assert!(repo.open_submodule(&first, &c).is_err());
    let diff = repo.submodule_diff(&dirty, &c).unwrap();
    assert!(diff.staged.is_empty());
    assert!(String::from_utf8_lossy(&diff.worktree).contains("+edited"));
    f.shell(&child.root, &["add", "-A"]);
    f.shell(&child.root, &["commit", "-qm", "next"]);
    let changed = repo.submodules(&c).unwrap().pop().unwrap();
    assert_eq!(changed.state, State::RevisionChanged);
    assert_ne!(changed.checkout, changed.index);
    f.shell(&repo.root, &["add", "--", "deps/中文 project"]);
    let staged = repo.submodules(&c).unwrap().pop().unwrap();
    assert_ne!(staged.index, staged.committed);
    assert_eq!(staged.index, staged.checkout);
    assert!(
        String::from_utf8_lossy(&repo.submodule_diff(&staged, &c).unwrap().staged)
            .contains("Subproject commit")
    );
}

#[test]
fn nested_modules_are_not_confused_with_their_containing_repository() {
    let f = Fixture::new();
    let inner = f.bare();
    let intermediate = f.dir("container");
    fs::create_dir(&intermediate).unwrap();
    f.shell(&intermediate, &["init", "-q", "-b", "main"]);
    f.shell(
        &intermediate,
        &[
            "submodule",
            "add",
            "-q",
            "--",
            inner.to_str().unwrap(),
            "nested",
        ],
    );
    f.shell(&intermediate, &["commit", "-qm", "nested"]);
    let parent = f.dir("container.git");
    f.shell(
        &f.0,
        &[
            "clone",
            "-q",
            "--bare",
            "--no-local",
            "container",
            "container.git",
        ],
    );
    let repo = f.superproject(&parent);
    let c = CancelToken::new();
    let rows = repo.submodules(&c).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1].depth, 1);
    assert_eq!(rows[1].parent.as_deref(), Some(rows[0].path.as_path()));
    assert_eq!(rows[1].path, rows[0].path.join("nested"));
    assert_eq!(rows[1].state, State::Uninitialized);
    assert!(repo.open_submodule(&rows[1], &c).is_err());
    let outer = repo.open_submodule(&rows[0], &c).unwrap();
    f.shell(
        &outer.root,
        &["submodule", "update", "--init", "--", "nested"],
    );
    let rows = repo.submodules(&c).unwrap();
    let nested = repo.open_submodule(&rows[1], &c).unwrap();
    fs::write(nested.root.join("new"), b"local").unwrap();
    let dirty = repo.submodules(&c).unwrap();
    assert!(dirty[0].dirty && dirty[1].dirty);
    assert_eq!(nested.root, repo.root.join(&rows[1].path));
}

#[test]
fn unsafe_markers_private_urls_and_filters_do_not_escape_during_inspection() {
    let f = Fixture::new();
    let source = f.bare();
    let repo = f.superproject(&source);
    let c = CancelToken::new();
    let child = repo.root.join("deps/中文 project");
    fs::write(child.join(".gitattributes"), b"*.txt filter=test\n").unwrap();
    fs::write(child.join("样本.txt"), b"edited").unwrap();
    f.shell(
        &child,
        &[
            "config",
            "filter.test.clean",
            "echo leaked > helper-ran; cat",
        ],
    );
    f.shell(
        &repo.root,
        &[
            "config",
            "--file",
            ".gitmodules",
            "submodule.alias.with.dots.url",
            "https://alice:SECRET@host.invalid/p?token=HIDDEN",
        ],
    );
    let item = repo.submodules(&c).unwrap().pop().unwrap();
    assert!(item.source_differs);
    assert!(!format!("{item:?} {}", item.source).contains("SECRET"));
    assert!(!child.join("helper-ran").exists());
    fs::write(
        child.join(".git"),
        format!("gitdir: {}\n", f.dir("seed/.git").display()),
    )
    .unwrap();
    let changed = repo.submodules(&c).unwrap().pop().unwrap();
    assert_eq!(changed.state, State::Unsafe);
    assert!(!changed.can_open());
    assert!(repo.submodule_diff(&changed, &c).is_err());
    assert!(repo.open_submodule(&changed, &c).is_err());
    f.shell(
        &repo.root,
        &[
            "config",
            "--file",
            ".gitmodules",
            "submodule.alias.with.dots.path",
            "../foreign",
        ],
    );
    assert!(repo.submodules(&c).is_err());
}

#[test]
fn conflicting_gitlinks_are_not_offered_as_checkouts() {
    let f = Fixture::new();
    let source = f.bare();
    let repo = f.superproject(&source);
    let c = CancelToken::new();
    let id = repo.submodules(&c).unwrap().pop().unwrap().index.unwrap();
    let mut data = format!("0 {}\tdeps/中文 project\0", "0".repeat(id.len()));
    for stage in 1..=3 {
        data.push_str(&format!("160000 {id} {stage}\tdeps/中文 project\0"));
    }
    let mut cmd = repo.command("update-index");
    run_operation(cmd.args(["-z", "--index-info"]), Some(data.as_bytes()), &c).unwrap();
    let entry = repo.submodules(&c).unwrap().pop().unwrap();
    assert_eq!(entry.state, State::Conflict);
    assert_eq!(entry.path, PathBuf::from("deps/中文 project"));
    assert!(!entry.can_open());
}
