//! Every mutating fixture command runs inside a newly created temporary root.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use revgrove_git::{
    CancelToken, DiffOptions, DiffTarget, ErrorKind, Git, HistoryOrder, RefKind, Repository,
    run_operation,
};

struct Fixture {
    temp: PathBuf,
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        Self::with_format("sha1")
    }

    fn with_format(format: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let name = format!(
            "revgrove-git-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let temp = std::env::temp_dir().join(name);
        fs::create_dir(&temp).unwrap();
        let root = temp.join("测试 repo");
        let repo = Self { temp, root };
        fs::create_dir(&repo.root).unwrap();
        repo.git(&[
            "init",
            "-q",
            "--initial-branch=main",
            &format!("--object-format={format}"),
        ]);
        for (key, value) in [
            ("user.name", "Git Reader"),
            ("user.email", "git@example.invalid"),
            ("core.autocrlf", "false"),
            ("core.filemode", "false"),
            ("core.hooksPath", ".disabled-hooks"),
            ("commit.gpgsign", "false"),
            ("tag.gpgsign", "false"),
        ] {
            repo.git(&["config", "--local", key, value]);
        }
        repo
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new("git");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        for key in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_AUTHOR_NAME",
            "GIT_AUTHOR_EMAIL",
            "GIT_COMMITTER_NAME",
            "GIT_COMMITTER_EMAIL",
        ] {
            cmd.env_remove(key);
        }
        cmd.current_dir(&self.root)
            .env("GIT_CONFIG_COUNT", "0")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .args(["--no-pager", "--literal-pathspecs"]);
        cmd
    }

    fn git(&self, args: &[&str]) -> String {
        let output = self.command().args(args).output().unwrap();
        assert!(
            output.status.success(),
            "{args:?} {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .unwrap()
            .trim_end()
            .to_owned()
    }

    fn write(&self, file: &str, content: impl AsRef<[u8]>) {
        let path = self.root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn commit(&self, subject: &str) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", subject]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn open(&self) -> Repository {
        Git::default()
            .open(&self.root, &CancelToken::new())
            .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let Some(temp) = self.temp.canonicalize().ok() else {
            return;
        };
        if temp.parent() == std::env::temp_dir().canonicalize().ok().as_deref()
            && temp
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("revgrove-git-")
        {
            fs::remove_dir_all(temp).unwrap();
        }
    }
}

#[test]
fn detached_nested_metadata_cannot_redirect_commands_into_the_outer_checkout() {
    let f = Fixture::new();
    f.write("outer", "untouched");
    f.commit("parent");
    f.git(&["init", "-q", "--initial-branch=nested", "nested"]);
    let path = f.root.join("nested");
    let client = Git::default();
    let cancel = CancelToken::new();
    let initial = client.open(&path, &cancel).unwrap();
    assert!(initial.same_standard_worktree_dirs());
    assert!(initial.same_checkout(&client.open(&path, &cancel).unwrap()));
    let backup = f.temp.join("metadata-storage");
    fs::rename(path.join(".git"), &backup).unwrap();
    assert!(!initial.same_standard_worktree_dirs());
    assert!(
        client
            .open(&path, &cancel)
            .unwrap()
            .same_checkout(&f.open())
    );
    assert!(initial.status(&cancel).is_err());
    assert!(initial.summary(&cancel).is_err());
    assert!(initial.refs(&cancel).is_err());
    f.git(&["init", "-q", "--initial-branch=nested", "nested"]);
    let changed = client.open(&path, &cancel).unwrap();
    assert_eq!(initial.root, changed.root);
    assert_eq!(initial.head, changed.head);
    assert_eq!(initial.branch, changed.branch);
    assert!(!initial.same_checkout(&changed));
    assert!(!initial.same_standard_worktree_dirs());
    assert!(changed.same_standard_worktree_dirs());
    fs::rename(path.join(".git"), f.temp.join("replaced-metadata")).unwrap();
    fs::rename(backup, path.join(".git")).unwrap();
    assert!(initial.same_standard_worktree_dirs());
    assert!(initial.same_checkout(&client.open(&path, &cancel).unwrap()));
    assert_eq!(f.git(&["show", "HEAD:outer"]), "untouched");
}

#[test]
fn unborn_and_bare_and_error_kinds() {
    let f = Fixture::new();
    let cancel = CancelToken::new();
    let git = Git::default();
    assert!(git.version(&cancel).unwrap().starts_with("git version "));
    let repo = f.open();
    assert!(!repo.bare);
    assert_eq!(repo.head, None);
    assert_eq!(repo.branch.as_deref(), Some("main"));
    assert_eq!(repo.git_dir, repo.common_dir);
    assert_eq!(repo.worktrees(&cancel).unwrap()[0].head, None);
    let summary = repo.summary(&cancel).unwrap();
    assert_eq!(summary.branch.as_deref(), Some("main"));
    assert_eq!(summary.head, None);
    assert!(!summary.dirty);
    repo.history(20, &cancel, |_| panic!("expected no rows"))
        .unwrap();
    assert!(repo.refs(&cancel).unwrap().is_empty());
    f.write("new", b"initial\n");
    f.git(&["add", "new"]);
    assert_eq!(repo.status(&cancel).unwrap()[0].index, 'A');
    assert!(
        repo.diff(&DiffTarget::Staged, None, &cancel)
            .unwrap()
            .ends_with(b"+initial\n")
    );

    let bare = f.temp.join("bare.git");
    f.git(&[
        "init",
        "--bare",
        "--initial-branch=main",
        bare.to_str().unwrap(),
    ]);
    let repo = git.open(&bare, &cancel).unwrap();
    assert!(repo.bare);
    assert_eq!(repo.root, repo.git_dir);
    assert!(repo.worktrees(&cancel).unwrap()[0].bare);
    assert!(!repo.summary(&cancel).unwrap().dirty);
    assert_eq!(
        repo.status(&cancel).unwrap_err().kind,
        ErrorKind::BareRepository
    );
    assert_eq!(
        git.open(&f.temp, &cancel).unwrap_err().kind,
        ErrorKind::NotRepository
    );
    let missing = Git::new(f.temp.join("does-not-exist.exe"));
    assert_eq!(
        missing.version(&cancel).unwrap_err().kind,
        ErrorKind::GitNotFound
    );
}

#[test]
fn status_rename_literal_paths_index_and_untracked_diffs() {
    let f = Fixture::new();
    let token = CancelToken::new();
    let typed = "目录/ [a].txt";
    f.write(typed, "first\n");
    f.write("目录/ a.txt", "other\n");
    f.write("old.txt", "rename me\n");
    let first = f.commit("initial");

    f.git(&["mv", "old.txt", " -new 中文.txt"]);
    f.write(typed, "second\n");
    f.git(&["add", "--", typed]);
    f.write(typed, "third\n");
    f.write("目录/ a.txt", "not selected\n");
    f.write("-option.txt", "untracked\n");
    f.write("-", "dash\n");

    let repo = Git::default().open(f.root.join("目录"), &token).unwrap();
    assert_eq!(
        repo.root.canonicalize().unwrap(),
        f.root.canonicalize().unwrap()
    );
    let index = repo.git_dir.join("index");
    let before = (
        fs::read(&index).unwrap(),
        fs::metadata(&index).unwrap().modified().unwrap(),
    );
    let files = repo.status(&token).unwrap();
    assert_eq!(files.len(), 5, "{files:?}");
    let mixed = files.iter().find(|v| v.path == Path::new(typed)).unwrap();
    assert_eq!((mixed.index, mixed.worktree), ('M', 'M'));
    let renamed = files.iter().find(|v| v.index == 'R').unwrap();
    assert_eq!(renamed.path, Path::new(" -new 中文.txt"));
    assert_eq!(renamed.old_path.as_deref(), Some(Path::new("old.txt")));
    let patch = repo
        .diff_change(&DiffTarget::Staged, renamed, &token)
        .unwrap();
    assert!(String::from_utf8_lossy(&patch).contains("rename from old.txt"));
    let staged = repo
        .diff_change(&DiffTarget::Staged, mixed, &token)
        .unwrap();
    assert!(staged.ends_with(b"-first\n+second\n"));
    let unstaged = repo
        .diff_change(&DiffTarget::Worktree, mixed, &token)
        .unwrap();
    assert!(unstaged.ends_with(b"-second\n+third\n"));
    assert!(!String::from_utf8_lossy(&unstaged).contains("not selected"));
    let untracked = repo.changes(&DiffTarget::Untracked, &token).unwrap();
    assert_eq!(untracked.len(), 2);
    for file in untracked {
        let patch = repo
            .diff_change(&DiffTarget::Untracked, &file, &token)
            .unwrap();
        assert!(patch.ends_with(b"+untracked\n") || patch.ends_with(b"+dash\n"));
    }
    assert_eq!(repo.changes(&DiffTarget::Staged, &token).unwrap().len(), 2);
    assert_eq!(
        repo.changes(&DiffTarget::Worktree, &token).unwrap().len(),
        2
    );
    assert_eq!(
        before,
        (
            fs::read(&index).unwrap(),
            fs::metadata(&index).unwrap().modified().unwrap()
        )
    );
    assert!(!repo.git_dir.join("index.lock").exists());

    let second = f.commit("rename");
    let range = DiffTarget::Range(first, second.clone());
    let changes = repo.changes(&range, &token).unwrap();
    assert!(changes.contains(renamed));
    let single = DiffTarget::Commit(second);
    assert_eq!(changes, repo.changes(&single, &token).unwrap());
    let range_patch = repo.diff_change(&range, renamed, &token).unwrap();
    assert_eq!(
        range_patch,
        repo.diff_change(&single, renamed, &token).unwrap()
    );
    assert!(String::from_utf8_lossy(&range_patch).contains("rename to  -new 中文.txt"));
}

#[test]
fn first_parent_merge_graph_refs_and_cancellation() {
    let f = Fixture::new();
    f.write("base", "root\n");
    let first = f.commit("base subject\n\nbody 1\nbody 2");
    f.git(&["checkout", "-qb", "feature"]);
    f.write("topic", "feature\n");
    let topic = f.commit("feature subject");
    f.git(&["checkout", "-q", "main"]);
    f.write("main", "main\n");
    let primary = f.commit("main subject");
    f.git(&["merge", "--no-ff", "-m", "merged", "feature"]);
    let merged = f.git(&["rev-parse", "HEAD"]);
    f.git(&["tag", "-a", "v1", "-m", "annotated", &first]);
    f.git(&["tag", "light", &topic]);
    f.git(&["remote", "add", "origin", "."]);
    f.git(&["update-ref", "refs/remotes/origin/main", &merged]);
    f.git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
    ]);
    f.git(&["branch", "--set-upstream-to=origin/main", "main"]);

    let repo = f.open();
    assert_eq!(repo.head.as_deref(), Some(merged.as_str()));
    let c = CancelToken::new();
    let mut all = Vec::new();
    repo.history_with_order(50, HistoryOrder::Topo, &c, |commit| all.push(commit))
        .unwrap();
    assert_eq!(all.len(), 4);
    assert_eq!(all[0].parents, vec![primary.clone(), topic.clone()]);
    assert!(all[0].decorations.iter().any(|d| d.contains("HEAD")));
    assert_eq!(all[3].author, "Git Reader");
    assert_eq!(all[3].email, "git@example.invalid");
    assert_eq!(all[3].subject, "base subject");
    assert_eq!(all[3].body, "body 1\nbody 2\n");
    assert!(all[3].parents.is_empty());
    let refs = repo.refs(&c).unwrap();
    assert_eq!(refs.len(), 5, "{refs:?}");
    assert_eq!(
        refs.iter().find(|r| r.current).unwrap().upstream.as_deref(),
        Some("origin/main")
    );
    assert!(
        refs.iter()
            .any(|r| r.kind == RefKind::Tag && r.name == "v1" && r.id == first)
    );
    assert!(
        refs.iter()
            .any(|r| r.kind == RefKind::Tag && r.name == "light" && r.id == topic)
    );
    assert!(
        refs.iter()
            .any(|r| r.kind == RefKind::Remote && r.name == "origin/main")
    );
    let initial = DiffTarget::Commit(first);
    assert_eq!(repo.changes(&initial, &c).unwrap()[0].index, 'A');
    assert!(repo.diff(&initial, None, &c).unwrap().ends_with(b"+root\n"));
    let change = DiffTarget::Commit(merged.clone());
    let diff = repo.diff(&change, None, &c).unwrap();
    assert_eq!(repo.changes(&change, &c).unwrap().len(), 1);
    assert_eq!(
        repo.changes(&change, &c).unwrap()[0].path,
        Path::new("topic")
    );
    assert_eq!(
        diff,
        repo.diff(&DiffTarget::Range(primary, merged), None, &c)
            .unwrap()
    );
    assert_eq!(
        diff,
        repo.diff(&DiffTarget::Commit("HEAD".into()), None, &c)
            .unwrap()
    );

    let mut count = 0;
    repo.history(2, &c, |_| count += 1).unwrap();
    assert_eq!(count, 2);
    let signal = c.clone();
    let err = repo
        .history(100, &c, |_| {
            count += 1;
            signal.cancel();
        })
        .unwrap_err();
    assert_eq!(count, 3);
    assert_eq!(err.kind, ErrorKind::Cancelled);
    assert_eq!(repo.refs(&c).unwrap_err().kind, ErrorKind::Cancelled);
}

#[test]
fn linked_worktree_separate_head_and_shared_history() {
    let f = Fixture::new();
    f.write("base", b"root");
    let tip = f.commit("initial");
    let path = f.temp.join("linked copy");
    f.git(&[
        "worktree",
        "add",
        "--detach",
        path.to_str().unwrap(),
        "HEAD",
    ]);
    f.git(&[
        "worktree",
        "lock",
        "--reason",
        "test lock",
        path.to_str().unwrap(),
    ]);
    let cancel = CancelToken::new();
    let main = f.open();
    let linked = Git::default().open(path.join(".git"), &cancel).unwrap();
    assert_eq!(
        linked.root.canonicalize().unwrap(),
        path.canonicalize().unwrap()
    );
    assert_eq!(linked.common_dir, main.common_dir);
    assert_ne!(linked.git_dir, main.git_dir);
    assert_eq!(linked.head.as_deref(), Some(tip.as_str()));
    assert!(linked.branch.is_none());
    assert!(!linked.same_standard_worktree_dirs());
    assert!(linked.summary(&cancel).unwrap().branch.is_none());
    let list = main.worktrees(&cancel).unwrap();
    assert_eq!(list.len(), 2);
    let detached = list.iter().find(|w| w.detached).unwrap();
    assert_eq!(detached.head, linked.head);
    assert_eq!(detached.locked.as_deref(), Some("test lock"));
    assert_eq!(detached.path, linked.root);
    assert_eq!(
        Git::default().open(main.git_dir.clone(), &cancel).unwrap(),
        main
    );
}

#[test]
fn archive_pins_complete_sha256_id_and_nested_relative_paths() {
    let f = Fixture::with_format("sha256");
    f.write("目录/--scope [x]/a.bin", b"committed");
    f.write("other.txt", b"outside");
    let oid = f.commit("nested");
    let repo = f.open();
    let output = f.temp.join("快照.zip");
    let scope = Path::new("目录/--scope [x]");
    let cancel = CancelToken::new();
    let plan = repo.preview_archive(&oid, scope, &output, &cancel).unwrap();
    assert_eq!(plan.commit().len(), 64);
    assert_eq!(plan.stats().files, 1);
    assert_eq!(plan.stats().directories, 2);
    let expected = run_operation(
        repo.command("archive")
            .args(["--format=zip", &oid, "--", "目录/--scope [x]"]),
        None,
        &cancel,
    )
    .unwrap();
    plan.publish(&cancel).unwrap();
    assert_eq!(fs::read(output).unwrap(), expected);
}

#[test]
fn binary_objects_sha256_and_invalid_inputs() {
    let f = Fixture::with_format("sha256");
    let bytes = b"\0blob\n\xFF\0";
    f.write("a b.bin", bytes);
    f.write("empty", "");
    let tip = f.commit("blob");
    assert_eq!(tip.len(), 64);
    let repo = f.open();
    let cancel = CancelToken::new();
    let result = repo
        .objects(
            &["HEAD:a b.bin", "HEAD:missing", "HEAD:empty", &tip],
            &cancel,
        )
        .unwrap();
    assert_eq!(result.len(), 4);
    assert_eq!(result[0].as_ref().unwrap().data, bytes);
    assert!(result[1].is_none());
    assert!(result[2].as_ref().unwrap().data.is_empty());
    assert_eq!(result[3].as_ref().unwrap().kind, "commit");
    let mut commits = Vec::new();
    repo.history(1, &cancel, |item| commits.push(item)).unwrap();
    assert_eq!(commits[0].id, tip);
    let single = DiffTarget::Commit(tip);
    assert!(
        String::from_utf8_lossy(&repo.diff(&single, None, &cancel).unwrap())
            .contains("Binary files")
    );
    assert_eq!(
        repo.objects(&["HEAD\nHEAD"], &cancel).unwrap_err().kind,
        ErrorKind::InvalidInput
    );
    for path in [None, Some(Path::new("../outside")), Some(f.root.as_path())] {
        assert_eq!(
            repo.diff(&DiffTarget::Untracked, path, &cancel)
                .unwrap_err()
                .kind,
            ErrorKind::InvalidInput
        );
    }
    for (rev, kind) in [
        ("--output=file", ErrorKind::InvalidInput),
        ("unknown", ErrorKind::InvalidRevision),
    ] {
        assert_eq!(
            repo.changes(&DiffTarget::Commit(rev.into()), &cancel)
                .unwrap_err()
                .kind,
            kind
        );
    }
    let mut cmd = repo.command("hash-object");
    let hash = run_operation(cmd.arg("--stdin"), Some(&vec![b'x'; 1024 * 1024]), &cancel).unwrap();
    assert_eq!(hash.len(), 65);
}

#[test]
fn unmerged_status_flags_are_not_lost() {
    let f = Fixture::new();
    f.write("both", "initial\n");
    f.commit("common");
    f.git(&["checkout", "-qb", "other"]);
    f.write("both", "other\n");
    f.commit("on other");
    f.git(&["checkout", "-q", "main"]);
    f.write("both", "main\n");
    f.commit("on main");
    let output = f.command().args(["merge", "other"]).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let files = f.open().status(&CancelToken::new()).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!((files[0].index, files[0].worktree), ('U', 'U'));
    assert!(files[0].is_conflicted());
    assert_eq!(files[0].path, Path::new("both"));
    let summary = f.open().summary(&CancelToken::new()).unwrap();
    assert!(summary.dirty);
    assert_eq!(summary.conflicts, 1);
}

#[test]
fn summary_tracks_divergence_new_commits_and_untracked_directories() {
    let f = Fixture::new();
    f.write("base", "initial\n");
    f.commit("base");
    let repo = f.open();
    f.git(&["checkout", "-qb", "upstream"]);
    f.write("their", "upstream\n");
    f.commit("their change");
    f.git(&["checkout", "-q", "main"]);
    f.git(&["branch", "--set-upstream-to=upstream", "main"]);
    f.write("ours", "local\n");
    let tip = f.commit("our change");
    let c = CancelToken::new();
    let summary = repo.summary(&c).unwrap();
    assert_eq!(summary.branch.as_deref(), Some("main"));
    assert_eq!(summary.head.as_deref(), Some(tip.as_str()));
    assert_eq!(summary.upstream.as_deref(), Some("upstream"));
    assert_eq!((summary.ahead, summary.behind), (1, 1));
    assert!(!summary.dirty);
    assert_eq!(summary.conflicts, 0);
    f.write("nested/directory/file", "new\n");
    assert!(repo.summary(&c).unwrap().dirty);
}

#[test]
fn diff_display_options_control_context_whitespace_and_cr() {
    let f = Fixture::new();
    let name = "context.txt";
    f.write(name, "first\nmiddle line\nlast\n");
    f.commit("initial");
    let c = CancelToken::new();
    let repo = f.open();
    f.write(name, "first\nmiddle   line\nlast\n");
    let change = repo.status(&c).unwrap().pop().unwrap();
    let mut opts = DiffOptions {
        unified: 0,
        ..DiffOptions::default()
    };
    let target = DiffTarget::Worktree;
    let patch = repo
        .diff_change_with_options(&target, &change, &opts, &c)
        .unwrap();
    let text = String::from_utf8(patch).unwrap();
    assert!(text.contains("@@ -2 +2 @@"));
    assert!(!text.contains("\n last\n"));
    opts.ignore_whitespace = true;
    assert!(
        repo.diff_change_with_options(&target, &change, &opts, &c)
            .unwrap()
            .is_empty()
    );
    f.write(name, "first\r\nmiddle line\r\nlast\r\n");
    opts.ignore_whitespace = false;
    opts.ignore_cr_at_eol = true;
    assert!(
        repo.diff_with_options(&target, Some(Path::new(name)), &opts, &c)
            .unwrap()
            .is_empty()
    );
    assert!(!repo.diff_change(&target, &change, &c).unwrap().is_empty());
}

#[test]
fn filtered_context_uses_new_bytes_and_cannot_prove_the_old_eof() {
    let f = Fixture::new();
    let name = "mixed.txt";
    let old = "lead\r\nbefore\nmid\nold\ntail\n";
    let new = "lead\nafter\nmid\r\nnew\ntail";
    f.write(name, old);
    let base = f.commit("old endings");
    f.write(name, new);
    let token = CancelToken::new();
    let repo = f.open();
    let read = |target: &DiffTarget, options: &DiffOptions| {
        let bytes = repo
            .diff_with_options(target, Some(Path::new(name)), options, &token)
            .unwrap();
        let patch = String::from_utf8(bytes).unwrap();
        patch[patch.find("@@ ").unwrap()..].to_owned()
    };
    let verify = |target: DiffTarget| {
        for (ignore_cr_at_eol, ignore_whitespace) in [(true, false), (false, true), (true, true)] {
            let options = DiffOptions {
                ignore_cr_at_eol,
                ignore_whitespace,
                ..Default::default()
            };
            let body = read(&target, &options);
            // Leading, internal and trailing context all come from the new side.
            assert!(
                body.starts_with(
                    "@@ -1,5 +1,5 @@\n lead\n-before\n+after\n mid\r\n-old\n+new\n tail\n\\ "
                ),
                "{body:?}"
            );
        }
    };
    verify(DiffTarget::Worktree);
    f.git(&["add", "--", name]);
    verify(DiffTarget::Staged);
    let tip = f.commit("new endings");
    verify(DiffTarget::Range(base.clone(), tip.clone()));
    let options = DiffOptions {
        ignore_cr_at_eol: true,
        ..Default::default()
    };
    let reverse = read(&DiffTarget::Range(tip, base), &options);
    assert!(
        reverse.ends_with(" tail\n") && !reverse.contains("\n\\ "),
        "{reverse:?}"
    );
}

#[test]
fn history_query_pages_scope_first_parent_and_literal_search() {
    use revgrove_git::{HistoryQuery, HistoryScope, HistorySearch};

    let f = Fixture::new();
    let token = CancelToken::new();
    let mut query = HistoryQuery {
        scope: HistoryScope::Current,
        ..Default::default()
    };
    assert_eq!(
        f.open()
            .history_page(&query, 0, 10, &token, |_| panic!("unborn HEAD"))
            .unwrap()
            .emitted,
        0
    );
    f.write("-a b.txt", "base\n");
    let root = f.commit("initial");
    f.git(&["switch", "-q", "-c", "topic"]);
    f.write("-a [b].txt", "topic\n");
    f.git(&["add", "--", "-a [b].txt"]);
    f.git(&[
        "commit",
        "-qm",
        "topic subject\n\nbody-only [needle].*",
        "--author=Alice [qa] <alice@example.invalid>",
    ]);
    let topic = f.git(&["rev-parse", "HEAD"]);
    f.git(&["switch", "-q", "main"]);
    f.write("目录/main.txt", "on main\n");
    let main = f.commit("body-only needle");
    f.git(&["merge", "--no-ff", "-qm", "merge topic", "topic"]);
    let merged = f.git(&["rev-parse", "HEAD"]);
    f.git(&["switch", "-q", "-c", "other"]);
    f.write("extra", "unmerged\n");
    let extra = f.commit("other branch");
    f.git(&["switch", "-q", "main"]);
    let repo = f.open();
    let page = |query: &HistoryQuery, offset, limit| {
        let mut entries = Vec::new();
        let result = repo
            .history_page(query, offset, limit, &token, |commit| entries.push(commit))
            .unwrap();
        assert_eq!(entries.len(), result.emitted);
        (entries, result.next)
    };
    let ids = |query: &HistoryQuery| {
        page(query, 0, 20)
            .0
            .into_iter()
            .map(|c| c.id)
            .collect::<Vec<_>>()
    };
    assert!(!ids(&query).contains(&extra));
    query.first_parent = true;
    let (first, next) = page(&query, 0, 2);
    assert_eq!(first[0].id, merged);
    assert_eq!(first[0].parents, [main.clone(), topic.clone()]);
    assert_eq!(first[1].id, main);
    assert_eq!(next.as_ref(), Some(&root));
    assert_eq!(page(&query, 2, 1).1, None);
    query.scope = HistoryScope::Tip(topic.clone());
    assert_eq!(ids(&query), [topic.clone(), root]);
    query.scope = HistoryScope::All;
    query.first_parent = false;
    for order in [HistoryOrder::Date, HistoryOrder::Topo] {
        query.order = order;
        let all = ids(&query);
        assert_eq!(all.len(), 5);
        assert!(all.contains(&extra));
        let mut loaded = Vec::new();
        for start in [0, 2, 4] {
            let (batch, next) = page(&query, start, 2);
            loaded.extend(batch.into_iter().map(|c| c.id));
            assert_eq!(next.as_ref(), all.get(loaded.len()));
        }
        assert_eq!(loaded, all);
    }
    for term in [
        HistorySearch::Message("BODY-ONLY [needle].*".into()),
        HistorySearch::Author("alICE [qa]".into()),
        HistorySearch::Path("-a [b].txt".into()),
    ] {
        query.search = Some(term);
        assert_eq!(ids(&query), std::slice::from_ref(&topic));
    }
    query.search = Some(HistorySearch::Path("目录".into()));
    assert_eq!(ids(&query), [main]);
    query.search = Some(HistorySearch::Committer("Git Reader".into()));
    assert_eq!(ids(&query).len(), 5);
    query.search = Some(HistorySearch::Message("--all".into()));
    assert!(ids(&query).is_empty());
    for search in [
        HistorySearch::Path("../outside".into()),
        HistorySearch::Path("bad\0path".into()),
        HistorySearch::Author("a\nb".into()),
        HistorySearch::Message("".into()),
    ] {
        query.search = Some(search);
        assert_eq!(
            repo.history_page(&query, 0, 1, &token, |_| unreachable!())
                .unwrap_err()
                .kind,
            ErrorKind::InvalidInput
        );
    }
    query.search = None;
    query.scope = HistoryScope::Tip("--all".into());
    assert_eq!(
        repo.history_page(&query, 0, 1, &token, |_| unreachable!())
            .unwrap_err()
            .kind,
        ErrorKind::InvalidInput
    );
    token.cancel();
    assert_eq!(
        repo.history_page(&query, 0, 1, &token, |_| unreachable!())
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
}

#[test]
fn file_history_and_blame_follow_renames_and_working_lines() {
    let f = Fixture::new();
    f.write("源 文件.txt", "first\nsecond\n");
    let original = f.commit("created");
    f.write("unrelated", "irrelevant\n");
    f.commit("other");
    f.git(&["mv", "--", "源 文件.txt", "-new [file].txt"]);
    let renamed = f.commit("renamed");
    f.write("-new [file].txt", "first\nmodified");
    let c = CancelToken::new();
    let repo = f.open();
    let path = Path::new("-new [file].txt");
    let mut history = Vec::new();
    repo.file_history(path, None, 10, &c, |item| history.push(item.id))
        .unwrap();
    assert_eq!(history, vec![renamed.clone(), original.clone()]);
    let lines = repo.blame(path, Some(&renamed), &c).unwrap();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].path, Path::new("源 文件.txt"));
    assert_eq!(lines[0].id, original);
    assert_eq!(lines[0].author, "Git Reader");
    assert_eq!(lines[0].email, "git@example.invalid");
    assert_eq!(lines[0].subject, "created");
    assert_eq!(lines[1].line, 2);
    assert_eq!(lines[1].original_line, 2);
    assert_eq!(lines[1].text, "second");
    let work = repo.blame(path, None, &c).unwrap();
    assert_eq!(work[0].id, original);
    assert_eq!(work[1].id, "0".repeat(40));
    assert_eq!(work[1].text, "modified");
    assert_eq!(work[1].path, path);
}
