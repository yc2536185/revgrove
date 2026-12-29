use super::{CancelToken, CloneStage, ErrorKind, Fixture, Git, fs};
use revgrove_git::CloneOptions;
use std::path::Path;

const RELEASE: &str = "release/中文";

fn upstream(f: &Fixture) -> String {
    let source = f.dir("seed");
    fs::create_dir(&source).unwrap();
    let run = |args: &[&str]| f.shell(&source, args);
    run(&["init", "-q", "-b", "main"]);
    for i in 0..6 {
        fs::write(source.join("data"), i.to_string()).unwrap();
        run(&["add", "--", "data"]);
        run(&["commit", "-qm", &format!("commit {i}")]);
    }
    run(&["branch", RELEASE]);
    run(&["tag", "release-tip"]);
    run(&["tag", "old", "HEAD~3"]);
    run(&["branch", "other", "HEAD~2"]);
    run(&["commit", "--allow-empty", "-qm", "main only"]);
    f.shell(
        &f.0,
        &[
            "clone",
            "--bare",
            "--no-local",
            "--quiet",
            "seed",
            "remote source.git",
        ],
    );
    let path = f
        .dir("remote source.git")
        .to_str()
        .unwrap()
        .replace('\\', "/")
        .replace('%', "%25")
        .replace(' ', "%20")
        .replace('#', "%23")
        .replace('?', "%3F");
    format!("file:///{}", path.trim_start_matches('/'))
}

fn selected() -> CloneOptions {
    CloneOptions {
        branch: Some(RELEASE.into()),
        ..Default::default()
    }
}

fn run(
    source: &str,
    path: &Path,
    options: &CloneOptions,
) -> revgrove_git::Result<revgrove_git::Repository> {
    Git::default().clone_repository_with_options(source, path, options, &CancelToken::new(), |_| {})
}

#[test]
fn branch_selection_does_not_implicitly_limit_history_tags_or_tracking_refs() {
    let f = Fixture::new();
    let source = upstream(&f);
    let target = f.dir("full");
    let repo = run(&source, &target, &selected()).unwrap();
    assert_eq!(repo.branch.as_deref(), Some(RELEASE));
    assert_eq!(f.shell(&target, &["rev-list", "--count", "HEAD"]), "6");
    assert_eq!(
        f.shell(&target, &["rev-parse", "--is-shallow-repository"]),
        "false"
    );
    assert_eq!(
        f.shell(&target, &["tag", "--list", "--sort=refname"]),
        "old\nrelease-tip"
    );
    assert_eq!(
        f.shell(&target, &["rev-parse", "origin/other"]),
        f.shell(&target, &["rev-parse", "HEAD~2"])
    );
    assert_eq!(
        f.shell(&target, &["rev-parse", "origin/main~1"]),
        repo.head.unwrap()
    );
}

#[test]
fn single_branch_depth_and_no_tags_are_observable_on_a_real_file_transfer() {
    let f = Fixture::new();
    let source = upstream(&f);
    let target = f.dir("浅克隆");
    let mut stages = vec![];
    let options = CloneOptions {
        depth: Some(2),
        single_branch: true,
        no_tags: true,
        ..selected()
    };
    let repo = Git::default()
        .clone_repository_with_options(&source, &target, &options, &CancelToken::new(), |event| {
            stages.push(event.stage)
        })
        .unwrap();
    assert_eq!(stages.first(), Some(&CloneStage::Preparing));
    assert!(stages.contains(&CloneStage::Connecting));
    assert_eq!(stages.last(), Some(&CloneStage::Complete));
    assert_eq!(repo.branch.as_deref(), Some(RELEASE));
    assert_eq!(fs::read(target.join("data")).unwrap(), b"5");
    assert_eq!(
        f.shell(&target, &["rev-parse", "--is-shallow-repository"]),
        "true"
    );
    assert_eq!(f.shell(&target, &["rev-list", "--count", "HEAD"]), "2");
    assert_eq!(
        f.shell(
            &target,
            &[
                "for-each-ref",
                "--format=%(refname)",
                "refs/remotes/origin/main",
                "refs/remotes/origin/other",
                "refs/tags"
            ]
        ),
        ""
    );
    assert_eq!(
        f.shell(&target, &["config", "--get", "remote.origin.fetch"]),
        format!("+refs/heads/{RELEASE}:refs/remotes/origin/{RELEASE}")
    );
    assert_eq!(
        f.shell(&target, &["config", "--get", "remote.origin.tagOpt"]),
        "--no-tags"
    );
}

#[test]
fn depth_without_single_branch_keeps_all_heads_and_leaves_tag_policy_unchanged() {
    let f = Fixture::new();
    let source = upstream(&f);
    let target = f.dir("all");
    let options = CloneOptions {
        depth: Some(1),
        ..Default::default()
    };
    let repo = run(&source, &target, &options).unwrap();
    assert_eq!(repo.branch.as_deref(), Some("main"));
    assert_eq!(f.shell(&target, &["rev-list", "--count", "HEAD"]), "1");
    for name in ["main", "other", RELEASE] {
        assert_eq!(
            f.shell(&target, &["rev-parse", &format!("origin/{name}")]),
            f.shell(&f.dir("seed"), &["rev-parse", name])
        );
    }
    assert_eq!(
        f.shell(&target, &["config", "--get", "remote.origin.fetch"]),
        "+refs/heads/*:refs/remotes/origin/*"
    );
    assert_eq!(
        f.shell(&target, &["tag", "--list", "release-tip"]),
        "release-tip"
    );
}

#[test]
fn bare_single_branch_creates_heads_without_a_worktree() {
    let f = Fixture::new();
    let source = upstream(&f);
    let target = f.dir("mirror.git");
    let options = CloneOptions {
        bare: true,
        depth: Some(3),
        single_branch: true,
        no_tags: true,
        ..selected()
    };
    let repo = run(&source, &target, &options).unwrap();
    assert!(repo.bare);
    assert_eq!(repo.branch.as_deref(), Some(RELEASE));
    assert_eq!(
        f.shell(&target, &["for-each-ref", "--format=%(refname)"]),
        format!("refs/heads/{RELEASE}")
    );
    assert_eq!(f.shell(&target, &["rev-list", "--count", "HEAD"]), "3");
    assert!(!target.join("data").exists());
    assert!(!target.join(".git").exists());
}

#[test]
fn invalid_options_credentials_or_occupied_targets_cannot_start_the_transfer() {
    let f = Fixture::new();
    let target = f.dir("new");
    let source = upstream(&f);
    for value in [
        "",
        "HEAD",
        "@",
        "--upload-pack=unexpected",
        "@{-1}",
        "refs/heads/main",
        "bad..ref",
        "bad\nname",
        "with space",
    ] {
        let options = CloneOptions {
            branch: Some(value.into()),
            ..Default::default()
        };
        assert_eq!(
            run(&source, &target, &options).unwrap_err().kind,
            ErrorKind::InvalidInput
        );
        assert!(!target.exists());
    }
    for value in [0, u32::MAX] {
        let options = CloneOptions {
            depth: Some(value),
            ..selected()
        };
        assert_eq!(
            run(&source, &target, &options).unwrap_err().kind,
            ErrorKind::InvalidInput
        );
        assert!(!target.exists());
    }
    let denied = run(
        "https://user:SECRET@example.invalid/repo",
        &target,
        &selected(),
    )
    .unwrap_err();
    assert_eq!(denied.kind, ErrorKind::InvalidInput);
    assert!(!format!("{denied:?}").contains("SECRET"));
    assert!(!target.exists());
    fs::create_dir(&target).unwrap();
    fs::write(target.join("mine"), b"mine").unwrap();
    assert!(run(&source, &target, &selected()).is_err());
    assert_eq!(fs::read(target.join("mine")).unwrap(), b"mine");
}

#[test]
fn a_tag_or_missing_branch_cannot_be_reported_as_a_successful_checkout() {
    let f = Fixture::new();
    let source = upstream(&f);
    for (name, bare) in [("release-tip", false), ("old", true), ("missing", false)] {
        let target = f.dir(name);
        let options = CloneOptions {
            branch: Some(name.into()),
            bare,
            ..Default::default()
        };
        let error = run(&source, &target, &options).unwrap_err();
        assert!(error.message.contains("未自动清理"));
        assert!(target.is_dir());
    }
}

#[test]
fn cancellation_and_destination_replacement_keep_both_original_and_late_files() {
    let f = Fixture::new();
    let source = upstream(&f);
    let target = f.dir("cancelled");
    let c = CancelToken::new();
    let error = Git::default()
        .clone_repository_with_options(&source, &target, &selected(), &c, |event| {
            if event.stage == CloneStage::Connecting {
                c.cancel();
                fs::write(target.join("mine"), b"mine").unwrap();
            }
        })
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Cancelled);
    assert_eq!(fs::read(target.join("mine")).unwrap(), b"mine");

    let replacement = f.dir("swapped");
    let saved = f.dir("saved");
    let error = Git::default()
        .clone_repository_with_options(
            &source,
            &replacement,
            &selected(),
            &CancelToken::new(),
            |event| {
                if event.stage == CloneStage::Opening {
                    fs::rename(&replacement, &saved).unwrap();
                    fs::create_dir(&replacement).unwrap();
                    f.shell(&replacement, &["init", "-q", "-b", RELEASE]);
                    fs::write(replacement.join("mine"), b"mine").unwrap();
                }
            },
        )
        .unwrap_err();
    assert!(error.message.contains("目录已变化"));
    assert_eq!(fs::read(saved.join("data")).unwrap(), b"5");
    assert_eq!(fs::read(replacement.join("mine")).unwrap(), b"mine");
}
