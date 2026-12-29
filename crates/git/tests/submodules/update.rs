use super::{CancelToken, Fixture, Git, Repository, State, fs};
use revgrove_git::{ErrorKind, SubmoduleAction as Action, SyncStage};

#[test]
fn cached_tracking_update_pins_the_remote_ref_and_does_not_stage_the_gitlink_or_fetch() {
    let f = Fixture::new();
    let source = f.bare();
    let repo = f.superproject(&source);
    let c = CancelToken::new();
    let row = repo.submodules(&c).unwrap().remove(0);
    let child = repo.root.join(&row.path);
    let pinned = row.index.as_deref().unwrap();
    f.shell(
        &child,
        &["commit", "--allow-empty", "-qm", "cached remote tip"],
    );
    let next = f.shell(&child, &["rev-parse", "HEAD"]);
    f.shell(&child, &["update-ref", "refs/remotes/origin/main", &next]);
    f.shell(&child, &["switch", "-q", "--detach", pinned]);
    let fresh = repo.submodules(&c).unwrap().remove(0);
    let plan = repo
        .preview_submodule(&fresh, Action::UpdateTrackingLocal, &c)
        .unwrap();
    assert!(plan.summary().contains(&next));
    f.shell(&child, &["update-ref", "refs/remotes/origin/main", pinned]);
    assert!(repo.apply_submodule(&plan, &c, |_| {}).is_err());
    assert_eq!(f.shell(&child, &["rev-parse", "HEAD"]), pinned);
    f.shell(&child, &["update-ref", "refs/remotes/origin/main", &next]);
    fs::rename(&source, f.dir("offline.git")).unwrap();
    let plan = repo
        .preview_submodule(&fresh, Action::UpdateTrackingLocal, &c)
        .unwrap();
    repo.apply_submodule(&plan, &c, |p| assert_ne!(p.stage, SyncStage::Connecting))
        .unwrap();
    let current = repo.submodules(&c).unwrap().remove(0);
    assert_eq!(current.index, row.index);
    assert_eq!(current.checkout.as_ref(), Some(&next));
    assert!(current.checkout_branch.is_none());
    assert_eq!(current.state, State::RevisionChanged);
}

#[test]
fn transfer_does_not_override_an_explicit_repository_deny_policy() {
    let f = Fixture::new();
    let repo = f.uninitialized();
    let c = CancelToken::new();
    let row = repo.submodules(&c).unwrap().remove(0);
    let plan = repo.preview_submodule(&row, Action::Checkout, &c).unwrap();
    f.shell(&repo.root, &["config", "protocol.file.allow", "never"]);
    assert!(
        repo.apply_submodule(&plan, &c, |p| assert_ne!(p.stage, SyncStage::Connecting))
            .is_err()
    );
    assert!(repo.preview_submodule(&row, Action::Checkout, &c).is_err());
    assert!(!repo.root.join(&row.path).join(".git").exists());
    assert_eq!(
        f.shell(&repo.root, &["config", "protocol.file.allow"]),
        "never"
    );
}

#[test]
fn bracketed_submodule_path_does_not_match_a_second_checkout() {
    let f = Fixture::new();
    let source = f.bare();
    let root = f.dir("container");
    fs::create_dir(&root).unwrap();
    f.shell(&root, &["init", "-q", "-b", "main"]);
    for (name, path) in [("literal", "deps/[1]"), ("other", "deps/1")] {
        f.shell(
            &root,
            &[
                "--literal-pathspecs",
                "submodule",
                "add",
                "-q",
                "--name",
                name,
                "--",
                source.to_str().unwrap(),
                path,
            ],
        );
    }
    f.shell(&root, &["commit", "-qm", "both"]);
    f.shell(
        &f.0,
        &[
            "clone",
            "--bare",
            "-q",
            "--no-local",
            "container",
            "both.git",
        ],
    );
    f.shell(
        &f.0,
        &[
            "clone",
            "-q",
            "--no-local",
            "--no-recurse-submodules",
            "both.git",
            "fresh",
        ],
    );
    let c = CancelToken::new();
    let repo = Git::default().open(f.dir("fresh"), &c).unwrap();
    let row = repo
        .submodules(&c)
        .unwrap()
        .into_iter()
        .find(|m| m.name == "literal")
        .unwrap();
    let plan = repo.preview_submodule(&row, Action::Checkout, &c).unwrap();
    repo.apply_submodule(&plan, &c, |_| {}).unwrap();
    assert!(repo.root.join("deps/[1]/.git").is_file());
    assert!(!repo.root.join("deps/1/.git").exists());
    let other = repo
        .submodules(&c)
        .unwrap()
        .into_iter()
        .find(|m| m.name == "other")
        .unwrap();
    assert!(!other.configured);
}

impl Fixture {
    fn uninitialized(&self) -> Repository {
        let source = self.bare();
        self.superproject(&source);
        self.shell(
            &self.0,
            &["clone", "--bare", "--no-local", "-q", "super", "super.git"],
        );
        self.shell(
            &self.0,
            &[
                "clone",
                "--no-local",
                "--no-recurse-submodules",
                "-q",
                "super.git",
                "clean",
            ],
        );
        Git::default()
            .open(self.dir("clean"), &CancelToken::new())
            .unwrap()
    }
}

#[test]
fn init_only_configures_then_explicit_checkout_uses_the_pinned_commit() {
    let f = Fixture::new();
    let repo = f.uninitialized();
    let c = CancelToken::new();
    let row = repo.submodules(&c).unwrap().pop().unwrap();
    let path = repo.root.join(&row.path);
    assert_eq!(row.state, State::Uninitialized);
    assert!(!row.configured);
    assert!(
        repo.preview_submodule(&row, Action::UpdateLocal, &c)
            .is_err()
    );
    let plan = repo
        .preview_submodule(&row, Action::Initialize, &c)
        .unwrap();
    assert!(plan.summary().contains("不克隆"));
    assert!(!path.join(".git").exists());
    repo.apply_submodule(&plan, &c, |p| assert_ne!(p.stage, SyncStage::Connecting))
        .unwrap();
    assert!(!path.join(".git").exists());
    let configured = repo.submodules(&c).unwrap().pop().unwrap();
    assert!(configured.configured);
    assert!(repo.apply_submodule(&plan, &c, |_| {}).is_err());

    let checkout = repo
        .preview_submodule(&configured, Action::Checkout, &c)
        .unwrap();
    let mut progress = Vec::new();
    repo.apply_submodule(&checkout, &c, |p| progress.push(p.stage))
        .unwrap();
    assert!(progress.contains(&SyncStage::Connecting));
    assert_eq!(progress.last(), Some(&SyncStage::Complete));
    let result = repo.submodules(&c).unwrap().pop().unwrap();
    assert!(result.can_open());
    assert_eq!(result.state, State::Normal);
    assert_eq!(result.checkout, row.index);
    assert_eq!(fs::read(path.join("样本.txt")).unwrap(), b"local fixture\n");
}

#[test]
fn no_fetch_update_preserves_dirty_files_and_works_when_source_is_offline() {
    let f = Fixture::new();
    let source = f.bare();
    let repo = f.superproject(&source);
    let c = CancelToken::new();
    let row = repo.submodules(&c).unwrap().pop().unwrap();
    let path = repo.root.join(&row.path);
    f.shell(&path, &["commit", "--allow-empty", "-qm", "detour"]);
    let detour = f.shell(&path, &["rev-parse", "HEAD"]);
    let changed = repo.submodules(&c).unwrap().pop().unwrap();
    let old = repo
        .preview_submodule(&changed, Action::UpdateLocal, &c)
        .unwrap();
    fs::write(path.join("untracked"), b"important").unwrap();
    assert!(repo.apply_submodule(&old, &c, |_| {}).is_err());
    assert_eq!(fs::read(path.join("untracked")).unwrap(), b"important");
    fs::remove_file(path.join("untracked")).unwrap();
    fs::rename(&source, f.dir("offline")).unwrap();
    let plan = repo
        .preview_submodule(&changed, Action::UpdateLocal, &c)
        .unwrap();
    repo.apply_submodule(&plan, &c, |p| assert_ne!(p.stage, SyncStage::Connecting))
        .unwrap();
    assert_eq!(f.shell(&path, &["rev-parse", "HEAD"]), row.index.unwrap());
    assert_eq!(f.shell(&path, &["rev-parse", "main"]), detour);
}

#[test]
fn sync_url_requires_committed_source_and_never_changes_the_checked_out_version() {
    let f = Fixture::new();
    let source = f.bare();
    let repo = f.superproject(&source);
    let c = CancelToken::new();
    f.shell(
        &f.0,
        &[
            "clone",
            "--bare",
            "--no-local",
            "-q",
            "upstream.git",
            "second.git",
        ],
    );
    let new_source = f.dir("second.git");
    f.shell(
        &repo.root,
        &[
            "config",
            "--file",
            ".gitmodules",
            "submodule.alias.with.dots.url",
            new_source.to_str().unwrap(),
        ],
    );
    let dirty = repo.submodules(&c).unwrap().pop().unwrap();
    assert!(repo.preview_submodule(&dirty, Action::SyncUrl, &c).is_err());
    f.shell(&repo.root, &["commit", "-qam", "approved URL"]);
    let fresh = Git::default().open(&repo.root, &c).unwrap();
    let row = fresh.submodules(&c).unwrap().pop().unwrap();
    assert!(row.source_differs);
    assert!(fresh.preview_submodule(&row, Action::Checkout, &c).is_err());
    let plan = fresh.preview_submodule(&row, Action::SyncUrl, &c).unwrap();
    fresh
        .apply_submodule(&plan, &c, |p| assert_ne!(p.stage, SyncStage::Connecting))
        .unwrap();
    let updated = fresh.submodules(&c).unwrap().pop().unwrap();
    assert!(!updated.source_differs);
    assert_eq!(updated.checkout, row.checkout);
    assert_eq!(
        std::path::PathBuf::from(
            f.shell(&repo.root.join(&row.path), &["remote", "get-url", "origin"])
        ),
        new_source
    );
}

#[test]
fn untrusted_update_policy_and_same_named_folder_substitution_do_not_start_checkout() {
    let f = Fixture::new();
    let repo = f.uninitialized();
    let c = CancelToken::new();
    let row = repo.submodules(&c).unwrap().pop().unwrap();
    let path = repo.root.join(&row.path);
    let plan = repo.preview_submodule(&row, Action::Checkout, &c).unwrap();
    let cancelled = CancelToken::new();
    cancelled.cancel();
    assert_eq!(
        repo.apply_submodule(&plan, &cancelled, |_| {})
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    fs::rename(&path, f.dir("original-empty")).unwrap();
    fs::create_dir(&path).unwrap();
    let mut connected = false;
    assert!(
        repo.apply_submodule(&plan, &c, |p| connected |= p.stage == SyncStage::Connecting)
            .is_err()
    );
    assert!(!connected && !path.join(".git").exists());
    f.shell(
        &repo.root,
        &[
            "config",
            "submodule.alias.with.dots.update",
            "!echo unwanted",
        ],
    );
    let special = repo.submodules(&c).unwrap().pop().unwrap();
    assert!(
        repo.preview_submodule(&special, Action::Checkout, &c)
            .is_err()
    );
    fs::write(path.join("mine"), b"untouched").unwrap();
    let unavailable = repo.submodules(&c).unwrap().pop().unwrap();
    assert_eq!(unavailable.state, State::Occupied);
    assert!(
        repo.preview_submodule(&unavailable, Action::Checkout, &c)
            .is_err()
    );
    assert_eq!(fs::read(path.join("mine")).unwrap(), b"untouched");
}
