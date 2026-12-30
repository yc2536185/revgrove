//! Exercise the real worker on disposable nested repositories, without a
//! profile, a window, or commands that change the user's checkout.
use super::{
    Binding, Boundary, CancelToken, Event, Git, Jobs, Location, Path, PathBuf, Payload, Repository,
    Scope, Tab, resolve,
};
use std::{fs, process::Command, time::SystemTime};

pub(crate) struct Sample(pub(crate) PathBuf);

impl Sample {
    pub(crate) fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        // Several test workers can receive the same Windows clock tick.
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let serial = NEXT.fetch_add(1, Ordering::Relaxed);
        let tick = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "sg-companion-{}-{tick}-{serial}",
            std::process::id()
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
}

impl Drop for Sample {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn init(root: &Path) -> Repository {
    fs::create_dir_all(root).unwrap();
    let mut git = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            git.env_remove(name);
        }
    }
    git.current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_ALLOW_PROTOCOL", "file");
    crate::fixture_git::run(&mut git, &["init", "-q", "--template=", "-b", "main"]);
    Git::default().open(root, &CancelToken::new()).unwrap()
}

#[test]
fn fixture_process_errors_identify_the_failure_without_arguments_or_output() {
    let message = std::panic::catch_unwind(|| {
        let mut git = Command::new("git");
        git.env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            );
        crate::fixture_git::run(&mut git, &["--private-fixture-argument"]);
    })
    .unwrap_err();
    let text = message.downcast_ref::<String>().unwrap();
    for field in [
        "fixture git other exit",
        "pid=",
        "code=",
        "0x",
        "elapsed_us=",
        "stderr_bytes=",
    ] {
        assert!(text.contains(field), "{field}");
    }
    assert!(!text.contains("private-fixture-argument"));
    assert!(!text.contains("usage:"));
}

#[test]
fn discovery_never_leaves_an_offline_checkout_from_another_workspace() {
    let sample = Sample::new();
    let outer = init(&sample.0.join("outer"));
    let inner = init(&outer.root.join("内层 仓库"));
    let dir = inner.root.join("目录");
    fs::create_dir(&dir).unwrap();
    let file = dir.join("内容.txt");
    fs::write(&file, "inside").unwrap();
    let mut settings = crate::settings::Settings::default();
    settings
        .library
        .active_mut()
        .collect_roots([outer.root.clone()], "")
        .unwrap();
    let queued = Boundary::for_path(&file, &settings.registration_boundaries());
    let other = settings.library.add("已登记未打开", false).unwrap();
    settings.library.spaces[other]
        .collect_roots([inner.root.clone()], "")
        .unwrap();
    assert!(settings.library.active().get(&inner.root).is_none());
    let roots = settings.registration_boundaries();
    // An earlier job could have discovered the parent before registration.
    // The UI checks the current boundary again before merging a duplicate.
    let current = Boundary::for_path(&file, &roots);
    let mut tabs = vec![Tab::new(18, file.clone(), false)];
    let space = settings.library.active();
    assert_eq!(
        super::receiving_tab(&tabs, 0, &outer, space, &queued).unwrap(),
        None
    );
    assert!(super::receiving_tab(&tabs, 0, &outer, space, &current).is_err());
    let mut opened = Tab::new(19, outer.root.clone(), false);
    opened.repo = Some(outer.clone());
    tabs.push(opened);
    assert_eq!(
        super::receiving_tab(&tabs, 0, &outer, space, &queued).unwrap(),
        Some(1)
    );
    assert!(super::receiving_tab(&tabs, 0, &outer, space, &current).is_err());

    let parked = sample.0.join("inner.git");
    fs::rename(&inner.git_dir, &parked).unwrap();
    let (jobs, events) = Jobs::new();
    let mut tab = Tab::new(20, file.clone(), false);
    tab.open_boundary = Boundary::for_path(&tab.path, &roots);
    let key = tab.key(Scope::Load);
    jobs.preload(
        key,
        CancelToken::new(),
        file.clone(),
        false,
        Location::Discover(tab.open_boundary.clone()),
        None,
    );
    let Event(reply, Payload::Unavailable(error)) = events.recv_blocking().unwrap() else {
        panic!("preload must reject the outer checkout before starting history")
    };
    assert_eq!(reply, key);
    tab.suspend_checkout(&jobs, error);
    for path in [&inner.root, &dir, &file] {
        let mut pending = Tab::new(21, path.clone(), false);
        pending.open_boundary = Boundary::for_path(path, &roots);
        pending.refresh(&jobs);
        let Event(reply, Payload::Unavailable(message)) = events.recv_blocking().unwrap() else {
            panic!("a pending path inside an offline checkout must not open its parent")
        };
        assert_eq!(reply, pending.key(Scope::Load));
        assert!(message.contains("上级仓库"));
    }

    // Preserve legitimate discovery of a more deeply nested checkout and
    // of a sibling with a similar name. Compare path components, not strings.
    let deep = init(&inner.root.join("tools"));
    let sibling = outer.root.join("内层 仓库2");
    fs::create_dir(&sibling).unwrap();
    for (path, owner) in [(&deep.root, &deep), (&sibling, &outer)] {
        let (found, _) = Location::Discover(Boundary::for_path(path, &roots))
            .resolve(outer.git(), path.clone(), None, &CancelToken::new())
            .unwrap();
        assert!(owner.same_checkout(&found));
    }
    fs::rename(&parked, &inner.git_dir).unwrap();
    tab.refresh(&jobs);
    let Event(reply, Payload::Open(found, Some(hint))) = events.recv_blocking().unwrap() else {
        panic!("restoring the checkout must allow F5 on the original file")
    };
    assert_eq!(reply, tab.key(Scope::Load));
    assert!(inner.same_checkout(&found));
    assert_eq!(hint, Path::new("目录").join("内容.txt"));
}

#[test]
fn a_file_hint_cannot_be_routed_to_an_open_tab_for_another_checkout_at_the_same_path() {
    let sample = Sample::new();
    let original = init(&sample.0.join("repo"));
    let file = original.root.join("file.txt");
    fs::write(&file, "inside").unwrap();
    let mut opened = Tab::new(1, original.root.clone(), false);
    opened.repo = Some(original.clone());
    let tabs = [opened, Tab::new(2, file.clone(), false)];
    let space = crate::catalog::Workspace::default();
    let route = |repo| super::receiving_tab(&tabs, 1, repo, &space, &Boundary::default());
    assert_eq!(route(&original).unwrap(), Some(0));
    fs::rename(&original.git_dir, sample.0.join("old.git")).unwrap();
    let replacement = init(&original.root);
    let (found, hint) = super::discover(original.git(), file, &CancelToken::new()).unwrap();
    assert!(found.same_checkout(&replacement) && hint.is_some());
    assert!(route(&found).is_err());
    assert!(tabs[0].open_file.is_none());
}

#[test]
fn companion_worker_rejects_parent_and_replacement_across_retries_then_recovers() {
    let sample = Sample::new();
    let parent = init(&sample.0.join("parent"));
    let original = init(&parent.root.join("内层 working tree"));
    let path = original.root.clone();
    let (jobs, events) = Jobs::new();
    let mut source = Tab::new(1, path.clone(), false);
    assert!(source.companion_stamp().is_none());
    source.repo = Some(original.clone());
    source.suspend_checkout(&jobs, "offline".into());
    let stamp = source.companion_stamp().unwrap();
    assert_eq!(original.checkout_stamp().as_ref(), Some(&stamp));

    let mut child = Tab::new(2, path.clone(), false);
    child.root_only = true;
    child.offline = Some(Binding::Stamp(stamp.clone()));
    let refresh = |tab: &mut Tab| {
        tab.refresh(&jobs);
        let Event(key, result) = events.recv_blocking().unwrap();
        assert_eq!(key, tab.key(Scope::Load));
        result
    };
    let reject = |tab: &mut Tab| {
        let Payload::Unavailable(message) = refresh(tab) else {
            panic!("a different checkout must not be opened")
        };
        tab.suspend_checkout(&jobs, message);
        assert_eq!(tab.companion_stamp().as_ref(), Some(&stamp));
        assert!(tab.repo.is_none());
    };
    let saved = sample.0.join("saved-git");
    fs::rename(path.join(".git"), &saved).unwrap();
    reject(&mut child);

    // Explicit paths remain discoverable, including a named file.
    let file = path.join("target.txt");
    fs::write(&file, "example").unwrap();
    let c = CancelToken::new();
    let (discovered, hint) = resolve(parent.git(), file, false, None, &c).unwrap();
    assert!(parent.same_checkout(&discovered));
    assert!(hint.unwrap().ends_with("target.txt"));
    assert!(
        resolve(
            parent.git(),
            path.clone(),
            false,
            child.offline.as_ref(),
            &c
        )
        .is_err()
    );

    let replacement = init(&path);
    assert!(child.rejects(&replacement));
    assert!(!child.rejects(&original));
    reject(&mut child);
    fs::rename(path.join(".git"), sample.0.join("other-git")).unwrap();
    fs::rename(&saved, path.join(".git")).unwrap();
    let Payload::Open(restored, None) = refresh(&mut child) else {
        panic!("the original checkout should be accepted again")
    };
    assert!(restored.same_checkout(&original));
    child.repo = Some(restored);
    child.offline = None;
    fs::rename(path.join(".git"), &saved).unwrap();
    reject(&mut child);
}

#[cfg(windows)]
#[test]
fn saved_checkout_guards_startup_preload_and_retry_until_the_tab_is_closed() {
    let sample = Sample::new();
    let original = init(&sample.0.join("opened"));
    let root = original.root.clone();
    let mut space = crate::catalog::Workspace::default();
    space.set_tabs(vec![root.clone()], 0);
    space.checkouts.remember(&original);
    let binding = space.checkouts.binding(&root).unwrap();
    assert!(binding.matches(&original));
    let private = sample.0.join("original-git");
    fs::rename(root.join(".git"), &private).unwrap();
    let replacement = init(&root);
    assert!(!binding.matches(&replacement));

    let (jobs, events) = Jobs::new();
    let mut tab = Tab::new(7, root.clone(), false);
    tab.offline = Some(binding.clone());
    let key = tab.key(Scope::Load);
    jobs.preload(
        key,
        CancelToken::new(),
        root.clone(),
        false,
        super::Location::Exact,
        space.checkouts.binding(&root),
    );
    let Event(preload, Payload::Unavailable(error)) = events.recv_blocking().unwrap() else {
        panic!("preload must reject the substituted checkout before history begins")
    };
    assert_eq!(preload, key);
    tab.suspend_checkout(&jobs, error);
    assert_eq!(tab.binding().as_ref(), Some(&binding));
    tab.refresh(&jobs);
    let Event(_, Payload::Unavailable(error)) = events.recv_blocking().unwrap() else {
        panic!("F5 must still reject the replacement")
    };
    tab.suspend_checkout(&jobs, error);
    fs::rename(root.join(".git"), sample.0.join("replacement-git")).unwrap();
    fs::rename(&private, root.join(".git")).unwrap();
    tab.refresh(&jobs);
    let Event(_, Payload::Open(repo, None)) = events.recv_blocking().unwrap() else {
        panic!("restoring the original directory must recover the tab")
    };
    assert!(original.same_checkout(&repo));

    space.set_tabs(vec![], 0);
    fs::rename(root.join(".git"), &private).unwrap();
    fs::rename(sample.0.join("replacement-git"), root.join(".git")).unwrap();
    let (opened, _) = resolve(
        original.git(),
        root.clone(),
        true,
        space.checkouts.binding(&root).as_ref(),
        &CancelToken::new(),
    )
    .unwrap();
    assert!(opened.same_checkout(&replacement));
}
