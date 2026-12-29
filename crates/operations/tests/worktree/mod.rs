mod lifecycle;
mod origins;
mod prune;
mod repair;
mod selection;

use super::{Git, Operations, Path, Sandbox, fs};
use revgrove_operations::{
    WorktreeAction as Action, WorktreeSource as Source, worktree_for_branch,
};
use std::path::PathBuf;

fn add(path: &Path, source: Source) -> Action {
    Action::Add {
        path: path.to_owned(),
        source,
    }
}

impl Sandbox {
    fn checkout(&self, path: &Path) -> revgrove_git::Repository {
        Git::default().open(path, &self.token).unwrap()
    }

    fn tracked_remote(&self) {
        self.git(&["remote", "add", "origin", "."]);
        self.git(&["update-ref", "refs/remotes/origin/topic", "HEAD"]);
        self.git(&[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/topic",
        ]);
    }

    fn linked(&self, name: &str) -> PathBuf {
        let path = self.base.join(name);
        self.git(&[
            "worktree",
            "add",
            "-q",
            "-b",
            name,
            "--",
            path.to_str().unwrap(),
            "HEAD",
        ]);
        path
    }
}

#[test]
fn all_checkout_sources_resolve_only_the_selected_ref_or_commit() {
    let s = Sandbox::new();
    s.seed("文件", b"base\n");
    let base = s.open().head.unwrap();
    s.seed("later", b"tip\n");
    s.git(&["branch", "local-only", &base]);
    s.tracked_remote();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);

    let cases = [
        (
            "本地 文件夹",
            Source::Local("local-only".into()),
            Some("local-only"),
        ),
        (
            "独立 分支",
            Source::New {
                branch: "新分支".into(),
                start: base.clone(),
            },
            Some("新分支"),
        ),
        ("分离 视图", Source::Detached(base.clone()), None),
        (
            "跟踪 视图",
            Source::Track {
                remote: "origin/topic".into(),
                branch: "follow".into(),
            },
            Some("follow"),
        ),
    ];
    for (dir, source, branch) in cases {
        let path = s.base.join(dir);
        let request = add(&path, source);
        let plan = ops.worktree_preview(request.clone()).unwrap();
        assert_eq!(plan.action(), &request);
        assert_eq!(plan.affected(), std::slice::from_ref(&path));
        assert!(!plan.is_empty());
        assert!(plan.summary().contains(dir));
        assert!(!path.exists());
        ops.worktree_execute(&plan).unwrap();
        let target = s.checkout(&path);
        assert_eq!(target.branch.as_deref(), branch);
        assert_eq!(target.common_dir, repo.common_dir);
        if branch == Some("follow") {
            assert_eq!(target.head, repo.head);
            assert_eq!(
                s.git(&[
                    "-C",
                    path.to_str().unwrap(),
                    "rev-parse",
                    "--abbrev-ref",
                    "@{upstream}"
                ]),
                b"origin/topic\n"
            );
        } else {
            assert_eq!(target.head.as_ref(), Some(&base));
        }
    }
    let trees = repo.worktrees(&s.token).unwrap();
    assert_eq!(
        worktree_for_branch(&trees, "新分支").unwrap().path,
        s.base.join("独立 分支")
    );
    assert!(worktree_for_branch(&trees, "missing").is_none());
    assert!(
        ops.worktree_preview(add(&s.base.join("taken"), Source::Local("新分支".into())))
            .is_err()
    );
    assert_eq!(s.open(), repo);
}

#[test]
fn reject_ambiguous_or_changed_references_without_creating_a_branch() {
    let s = Sandbox::new();
    s.seed("f", b"base\n");
    let base = s.open().head.unwrap();
    s.tracked_remote();
    s.seed("f", b"next\n");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let path = s.base.join("空 路径");
    let track = |remote: &str| Source::Track {
        remote: remote.into(),
        branch: "follow".into(),
    };
    let planned = ops
        .worktree_preview(add(&path, track("origin/topic")))
        .unwrap();
    s.git(&["update-ref", "refs/remotes/origin/topic", "HEAD"]);
    assert!(ops.worktree_execute(&planned).is_err());
    assert!(!path.exists());
    assert!(s.git(&["branch", "--list", "follow"]).is_empty());

    s.git(&["branch", "ambiguous"]);
    s.git(&["tag", "ambiguous"]);
    for invalid in [
        Source::Local("ambiguous".into()),
        Source::Local("@{-1}".into()),
        Source::Local("main".into()),
        Source::New {
            branch: "main".into(),
            start: base.clone(),
        },
        Source::New {
            branch: "-B".into(),
            start: base.clone(),
        },
        Source::Detached("HEAD".into()),
        Source::Detached(base[..12].into()),
        track("origin/HEAD"),
        track("missing"),
    ] {
        assert!(ops.worktree_preview(add(&path, invalid)).is_err());
    }
    assert!(!path.exists());
    assert_eq!(s.open(), repo);
}

#[test]
fn same_name_replacements_changed_ancestors_and_occupied_destinations_are_rejected() {
    let s = Sandbox::new();
    s.seed("base", b"file");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let source = Source::Detached(repo.head.clone().unwrap());
    let dir = s.base.join("空 文件夹");
    fs::create_dir(&dir).unwrap();
    let plan = ops.worktree_preview(add(&dir, source.clone())).unwrap();
    fs::rename(&dir, s.base.join("original")).unwrap();
    fs::create_dir(&dir).unwrap();
    assert!(ops.worktree_execute(&plan).is_err());
    assert!(fs::read_dir(&dir).unwrap().next().is_none());

    let nested = dir.join("parent/leaf");
    let plan = ops.worktree_preview(add(&nested, source.clone())).unwrap();
    fs::create_dir(dir.join("parent")).unwrap();
    assert!(ops.worktree_execute(&plan).is_err());
    assert!(!nested.exists());
    for blocked in [
        dir,
        repo.git_dir.join("foreign"),
        s.root.clone(),
        PathBuf::new(),
    ] {
        assert!(ops.worktree_preview(add(&blocked, source.clone())).is_err());
    }
    assert_eq!(repo.worktrees(&s.token).unwrap().len(), 1);
}

#[test]
fn lock_previews_bind_the_checkout_and_the_previous_lock_reason() {
    let s = Sandbox::new();
    s.seed("a", b"fixture");
    let path = s.linked("topic");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let lock = Action::Lock {
        path: path.clone(),
        reason: "暂停清理".into(),
    };
    let plan = ops.worktree_preview(lock).unwrap();
    assert!(plan.summary().contains("暂停清理"));
    ops.worktree_execute(&plan).unwrap();
    let unlock = ops
        .worktree_preview(Action::Unlock { path: path.clone() })
        .unwrap();
    assert!(unlock.summary().contains("暂停清理"));
    s.git(&["worktree", "unlock", "--", path.to_str().unwrap()]);
    s.git(&[
        "worktree",
        "lock",
        "--reason",
        "new lock",
        "--",
        path.to_str().unwrap(),
    ]);
    assert!(ops.worktree_execute(&unlock).is_err());
    let trees = repo.worktrees(&s.token).unwrap();
    assert_eq!(
        worktree_for_branch(&trees, "topic")
            .unwrap()
            .locked
            .as_deref(),
        Some("new lock")
    );
    assert!(
        ops.worktree_preview(Action::Unlock {
            path: s.root.clone()
        })
        .is_err()
    );
}
