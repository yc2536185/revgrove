//! Every test creates a separate local scratch root outside any checkout.
//! No network endpoint is contacted. Transfers use isolated local bare repos.

#[path = "clone_options/mod.rs"]
mod clone_options;
#[path = "lfs/mod.rs"]
mod lfs;
#[path = "submodules/mod.rs"]
mod submodules;

use revgrove_git::{CancelToken, CloneStage, ErrorKind, Git, RemoteEdit, Repository};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "sg-connect-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
    fn dir(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
    fn shell(&self, dir: &Path, args: &[&str]) -> String {
        assert!(dir.starts_with(&self.0));
        let mut cmd = Command::new("git");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        for key in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        ] {
            cmd.env_remove(key);
        }
        let out = cmd
            .current_dir(dir)
            .env("GIT_ALLOW_PROTOCOL", "file")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .args([
                "-c",
                "user.name=Connect",
                "-c",
                "user.email=connect@example.invalid",
                "-c",
                "core.autocrlf=false",
                "-c",
                "core.hooksPath=.no-hooks",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "fixture Git command failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim_end().to_owned()
    }
    fn bare(&self) -> PathBuf {
        let src = self.dir("seed");
        fs::create_dir(&src).unwrap();
        self.shell(&src, &["init", "-q", "-b", "main"]);
        fs::write(src.join("样本.txt"), b"local fixture\n").unwrap();
        self.shell(&src, &["add", "--", "样本.txt"]);
        self.shell(&src, &["commit", "-qm", "first"]);
        let bare = self.dir("upstream.git");
        self.shell(
            &self.0,
            &[
                "clone",
                "--bare",
                "--no-local",
                "--quiet",
                "seed",
                "upstream.git",
            ],
        );
        bare
    }
    fn checkout(&self) -> Repository {
        let source = self.bare();
        Git::default()
            .clone_repository(
                source.to_str().unwrap(),
                &self.dir("working"),
                false,
                &CancelToken::new(),
                |_| {},
            )
            .unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let temp = std::env::temp_dir().canonicalize().unwrap();
        let root = self.0.canonicalize().unwrap();
        assert_eq!(root.parent(), Some(temp.as_path()));
        assert!(
            root.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("sg-connect-")
        );
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn transfer_endpoint_checks_configuration_target_and_progress_before_writing() {
    let f = Fixture::new();
    let repo = f.checkout();
    let cancel = CancelToken::new();
    let target = repo.transfer_endpoint("origin", true, &cancel).unwrap();
    assert_eq!(target.host(), "本地路径");
    let head = repo.head.as_deref().unwrap();
    let mut events = Vec::new();
    for invalid in ["-f", "HEAD", "topic..bad", "refs/heads/other", "x:y", "x*"] {
        assert!(
            target
                .push(&repo, head, invalid, &cancel, &mut |p| events.push(p))
                .is_err()
        );
    }
    assert!(events.is_empty());
    f.shell(
        &repo.root,
        &["config", "remote.origin.push", "+refs/heads/*:refs/heads/*"],
    );
    assert!(
        target
            .push(&repo, head, "topic", &cancel, &mut |p| events.push(p))
            .is_err()
    );
    let target = repo.transfer_endpoint("origin", true, &cancel).unwrap();
    target
        .push(&repo, head, "topic", &cancel, &mut |p| events.push(p))
        .unwrap();
    assert_eq!(events[0].stage, revgrove_git::SyncStage::Connecting);
    assert_eq!(
        f.shell(&f.dir("upstream.git"), &["rev-parse", "refs/heads/topic"]),
        head
    );
    let fetch = repo.transfer_endpoint("origin", false, &cancel).unwrap();
    assert!(
        fetch
            .push(&repo, head, "topic", &cancel, &mut |_| {})
            .is_err()
    );
    fetch
        .fetch(&repo, Some("topic"), &cancel, &mut |_| {})
        .unwrap();
    assert_eq!(
        f.shell(&repo.root, &["rev-parse", "refs/remotes/origin/topic"]),
        head
    );
}

#[test]
fn special_duplicate_and_rewritten_remotes_never_launch_a_transport() {
    let f = Fixture::new();
    let repo = f.checkout();
    let cancel = CancelToken::new();
    for value in ["mirror", "promisor", "uploadpack", "receivepack", "vcs"] {
        let key = format!("remote.origin.{value}");
        f.shell(&repo.root, &["config", &key, "true"]);
        assert!(repo.transfer_endpoint("origin", false, &cancel).is_err());
        f.shell(&repo.root, &["config", "--unset", &key]);
    }
    let path = f.dir("upstream.git");
    let path = path.to_str().unwrap();
    f.shell(&repo.root, &["config", "remote.origin.pushurl", path]);
    f.shell(
        &repo.root,
        &["config", "--add", "remote.origin.pushurl", "second.git"],
    );
    assert!(repo.transfer_endpoint("origin", true, &cancel).is_err());
    f.shell(
        &repo.root,
        &["config", "--unset-all", "remote.origin.pushurl"],
    );
    f.shell(
        &repo.root,
        &[
            "config",
            "remote.origin.url",
            "https://user:SECRET@fixture.invalid/project",
        ],
    );
    let err = repo.transfer_endpoint("origin", true, &cancel).unwrap_err();
    assert!(!format!("{err:?}").contains("SECRET"));
    f.shell(&repo.root, &["config", "remote.origin.url", "local-alias"]);
    f.shell(
        &repo.root,
        &["config", "url.ext::PRIVATE.insteadof", "local-alias"],
    );
    let err = repo
        .transfer_endpoint("origin", false, &cancel)
        .unwrap_err();
    assert!(!format!("{err:?}").contains("PRIVATE"));
}

#[test]
fn init_requires_empty_destination_and_cannot_reinitialize_or_nest() {
    let f = Fixture::new();
    let c = CancelToken::new();
    let git = Git::default();
    let normal = f.dir("本地 项目");
    fs::create_dir(&normal).unwrap();
    let repo = git
        .init_repository(&normal, "topic/初版", false, &c)
        .unwrap();
    assert_eq!(repo.branch.as_deref(), Some("topic/初版"));
    assert!(repo.head.is_none());
    assert!(git.init_repository(&normal, "main", false, &c).is_err());
    let nested = normal.join("nested");
    assert!(git.init_repository(&nested, "main", false, &c).is_err());
    assert!(!nested.exists());
    let bare = f.dir("empty.git");
    assert!(git.init_repository(&bare, "main", true, &c).unwrap().bare);
    assert!(
        git.init_repository(&bare.join("bad"), "x", false, &c)
            .is_err()
    );
    assert_eq!(
        git.open(&normal, &c).unwrap().branch.as_deref(),
        Some("topic/初版")
    );
    let invalid = f.dir("invalid");
    for branch in ["", "-x", "bad branch", "@{-1}", "a..b"] {
        assert!(git.init_repository(&invalid, branch, false, &c).is_err());
    }
    assert!(!invalid.exists());
    let busy = f.dir("busy");
    fs::create_dir(&busy).unwrap();
    fs::write(busy.join(".hidden"), b"user data").unwrap();
    assert!(git.init_repository(&busy, "main", false, &c).is_err());
    assert_eq!(fs::read(busy.join(".hidden")).unwrap(), b"user data");
}

#[test]
fn local_clone_reports_progress_and_preserves_existing_files() {
    let f = Fixture::new();
    let source = f.bare();
    let target = f.dir("新副本");
    let c = CancelToken::new();
    let git = Git::default();
    let mut stages = vec![];
    let repo = git
        .clone_repository(source.to_str().unwrap(), &target, false, &c, |event| {
            stages.push(event)
        })
        .unwrap();
    assert_eq!(stages.first().unwrap().stage, CloneStage::Preparing);
    assert_eq!(stages.last().unwrap().stage, CloneStage::Complete);
    assert!(stages.iter().any(|p| p.stage == CloneStage::Connecting));
    assert!(stages.iter().all(|p| p.percent.is_none_or(|n| n <= 100)));
    assert_eq!(repo.branch.as_deref(), Some("main"));
    assert_eq!(
        fs::read(target.join("样本.txt")).unwrap(),
        b"local fixture\n"
    );
    assert!(
        git.clone_repository(source.to_str().unwrap(), &target, false, &c, |_| {})
            .is_err()
    );
    assert_eq!(
        fs::read(target.join("样本.txt")).unwrap(),
        b"local fixture\n"
    );
    let dest = f.dir("mirror.git");
    assert!(
        git.clone_repository(source.to_str().unwrap(), &dest, true, &c, |_| {})
            .unwrap()
            .bare
    );
    assert!(!dest.join("样本.txt").exists());
}

#[test]
fn cancellation_before_and_after_start_never_cleans_destination() {
    let f = Fixture::new();
    let source = f.bare();
    let path = f.dir("interrupt");
    let git = Git::default();
    let before = CancelToken::new();
    before.cancel();
    assert_eq!(
        git.clone_repository(source.to_str().unwrap(), &path, false, &before, |_| {})
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    assert!(!path.exists());
    let c = CancelToken::new();
    let err = git
        .clone_repository(source.to_str().unwrap(), &path, false, &c, |progress| {
            if progress.stage == CloneStage::Connecting {
                c.cancel();
                fs::write(path.join("mine.txt"), b"late user file").unwrap();
            }
        })
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Cancelled);
    assert!(err.message.contains("未自动清理"));
    assert_eq!(fs::read(path.join("mine.txt")).unwrap(), b"late user file");
    let dest = f.dir("failed");
    let err = git
        .clone_repository(
            f.dir("SECRET-missing").to_str().unwrap(),
            &dest,
            false,
            &CancelToken::new(),
            |_| {},
        )
        .unwrap_err();
    assert!(dest.is_dir());
    assert!(!format!("{err:?}").contains("SECRET"));
    assert!(err.message.contains("未自动清理"));
}

#[test]
fn remote_edits_require_an_unchanged_plan_and_report_tracking_refs() {
    let f = Fixture::new();
    let repo = f.checkout();
    let c = CancelToken::new();
    let head = repo.head.clone();
    let remotes = repo.remotes(&c).unwrap();
    assert_eq!(remotes.len(), 1);
    assert_eq!(remotes[0].name, "origin");
    let rename = RemoteEdit::Rename {
        name: "origin".into(),
        new_name: "upstream".into(),
    };
    let plan = repo.preview_remote(rename.clone(), &c).unwrap();
    assert!(
        plan.tracking_refs()
            .contains(&"refs/remotes/origin/main".into())
    );
    assert_eq!(plan.tracking_branches(), ["main"]);
    f.shell(
        &repo.root,
        &["update-ref", "refs/remotes/origin/extra", "HEAD"],
    );
    assert!(repo.apply_remote(&plan, &c).is_err(), "stale tracking refs");
    assert_eq!(repo.remotes(&c).unwrap()[0].name, "origin");
    let plan = repo.preview_remote(rename, &c).unwrap();
    assert!(
        plan.tracking_refs()
            .contains(&"refs/remotes/origin/extra".into())
    );
    repo.apply_remote(&plan, &c).unwrap();
    assert_eq!(
        f.shell(&repo.root, &["config", "branch.main.remote"]),
        "upstream"
    );
    let delete = repo
        .preview_remote(
            RemoteEdit::Remove {
                name: "upstream".into(),
            },
            &c,
        )
        .unwrap();
    assert!(
        delete
            .tracking_refs()
            .contains(&"refs/remotes/upstream/main".into())
    );
    assert_eq!(delete.tracking_branches(), ["main"]);
    repo.apply_remote(&delete, &c).unwrap();
    assert!(repo.remotes(&c).unwrap().is_empty());
    assert_eq!(repo.git().open(&repo.root, &c).unwrap().head, head);
    assert_eq!(
        f.shell(&f.dir("upstream.git"), &["rev-parse", "HEAD"]),
        head.unwrap()
    );
}

#[test]
fn remote_url_add_update_and_negative_inputs_stay_local() {
    let f = Fixture::new();
    let repo = f.checkout();
    let c = CancelToken::new();
    let local = f.dir("upstream.git").to_str().unwrap().to_owned();
    let add = RemoteEdit::Add {
        name: "backup".into(),
        url: local.clone(),
    };
    let plan = repo.preview_remote(add.clone(), &c).unwrap();
    let cancelled = CancelToken::new();
    cancelled.cancel();
    assert_eq!(
        repo.apply_remote(&plan, &cancelled).unwrap_err().kind,
        ErrorKind::Cancelled
    );
    assert_eq!(repo.remotes(&c).unwrap().len(), 1);
    repo.apply_remote(&plan, &c).unwrap();
    assert!(repo.preview_remote(add, &c).is_err());
    let local2 = f.dir("seed").to_str().unwrap().to_owned();
    for push in [true, false] {
        let edit = RemoteEdit::SetUrl {
            name: "backup".into(),
            url: local2.clone(),
            push,
        };
        let plan = repo.preview_remote(edit, &c).unwrap();
        repo.apply_remote(&plan, &c).unwrap();
        let updated = repo
            .remotes(&c)
            .unwrap()
            .into_iter()
            .find(|r| r.name == "backup")
            .unwrap();
        assert_eq!(updated.push_urls.as_slice(), std::slice::from_ref(&local2));
        assert_eq!(
            updated.fetch_urls,
            [if push { local.clone() } else { local2.clone() }]
        );
    }
    for url in [
        "ext::danger",
        "custom::path",
        "https://user:SECRET@fixture.invalid/repo",
    ] {
        let err = repo
            .preview_remote(
                RemoteEdit::Add {
                    name: "bad".into(),
                    url: url.into(),
                },
                &c,
            )
            .unwrap_err();
        assert!(!format!("{err:?}").contains("SECRET"));
    }
    let mut config = fs::OpenOptions::new()
        .append(true)
        .open(repo.git_dir.join("config"))
        .unwrap();
    writeln!(config,"[url \"ext::NEVER \"]\n insteadOf = https://blocked.invalid/\n[remote \"redacted\"]\n url = https://user:SECRET@fixture.invalid/project.git?token=HIDDEN").unwrap();
    drop(config);
    let list = repo.remotes(&c).unwrap();
    let redacted = list.iter().find(|r| r.name == "redacted").unwrap();
    assert_eq!(redacted.fetch_urls, ["https://fixture.invalid/project.git"]);
    assert!(!format!("{list:?}").contains("SECRET"));
    assert!(
        repo.preview_remote(
            RemoteEdit::Add {
                name: "blocked".into(),
                url: "https://blocked.invalid/test".into()
            },
            &c
        )
        .is_err()
    );
    f.shell(
        &repo.root,
        &[
            "config",
            "remote.backup.fetch",
            "+refs/heads/*:refs/heads/*",
        ],
    );
    assert!(
        repo.preview_remote(
            RemoteEdit::Remove {
                name: "backup".into()
            },
            &c
        )
        .is_err()
    );
}
