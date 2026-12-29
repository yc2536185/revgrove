//! All commands that write Git state run in a fresh private test fixture.
use revgrove_git::{
    CancelToken, ErrorKind, Git, Repository,
    bisect::{Outcome, Verdict},
};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};

struct History {
    root: PathBuf,
    repo: Repository,
    ids: Vec<String>,
    token: CancelToken,
}
fn fixture_git(root: &std::path::Path, args: &[&str], input: Option<&[u8]>) -> String {
    let mut cmd = Command::new("git");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    for (key, _) in std::env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            cmd.env_remove(key);
        }
    }
    let mut child = cmd
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.join("none"))
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(bytes) = input {
        child.stdin.take().unwrap().write_all(bytes).unwrap();
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

impl History {
    fn new(format: &str, n: usize) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "sg-regression-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        fixture_git(
            &root,
            &[
                "init",
                "-q",
                "--template=",
                "--initial-branch=main",
                &format!("--object-format={format}"),
                ".",
            ],
            None,
        );
        let mut input = String::new();
        for i in 1..=n {
            let msg = format!("版本 {i}");
            let text = format!("file {i}\n");
            input.push_str(&format!("commit refs/heads/main\nmark :{i}\ncommitter Test <test@example.invalid> {} +0000\ndata {}\n{msg}\n",1700000000+i,msg.len()));
            if i > 1 {
                input.push_str(&format!("from :{}\n", i - 1));
            }
            input.push_str(&format!(
                "M 100644 inline sample.txt\ndata {}\n{text}\n\n",
                text.len()
            ));
        }
        input.push_str("done\n");
        fixture_git(
            &root,
            &["fast-import", "--quiet", "--done"],
            Some(input.as_bytes()),
        );
        fixture_git(&root, &["read-tree", "-mu", "HEAD"], None);
        let ids = fixture_git(&root, &["rev-list", "--reverse", "HEAD"], None)
            .lines()
            .map(str::to_owned)
            .collect();
        let token = CancelToken::new();
        let repo = Git::default().open(&root, &token).unwrap();
        Self {
            root,
            repo,
            ids,
            token,
        }
    }
    fn git(&self, args: &[&str]) -> String {
        fixture_git(&self.root, args, None)
    }
    fn snapshot(&self) -> Vec<Vec<u8>> {
        let mut bytes = vec![
            self.git(&["for-each-ref", "--format=%(refname) %(objectname)"])
                .into_bytes(),
        ];
        for path in [
            ".git/HEAD",
            ".git/logs/HEAD",
            ".git/index",
            ".git/BISECT_HEAD",
            ".git/BISECT_LOG",
            "sample.txt",
            "untracked.txt",
        ] {
            bytes.push(fs::read(self.root.join(path)).unwrap_or_default());
        }
        bytes
    }
}
impl Drop for History {
    fn drop(&mut self) {
        let dir = self.root.canonicalize().unwrap();
        assert_eq!(
            dir.parent(),
            Some(std::env::temp_dir().canonicalize().unwrap().as_path())
        );
        assert!(
            dir.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("sg-regression-")
        );
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn finds_breaking_change_replays_and_undoes_without_moving_dirty_checkout() {
    let h = History::new("sha1", 17);
    fs::write(h.root.join("sample.txt"), "staged bytes").unwrap();
    h.git(&["add", "--", "sample.txt"]);
    fs::write(h.root.join("sample.txt"), "not saved to index").unwrap();
    fs::write(h.root.join("untracked.txt"), "local").unwrap();
    let before = h.snapshot();
    let mut session = h
        .repo
        .bisect_start(&h.ids[0], &h.ids[16], &h.token)
        .unwrap();
    let mut previous = None;
    while let Outcome::Testing { candidate, .. } = session.outcome() {
        assert!(session.decisions().len() < 8);
        let i = h.ids.iter().position(|id| id == candidate).unwrap();
        let verdict = if i >= 10 { Verdict::Bad } else { Verdict::Good };
        previous = Some(session.outcome().clone());
        session = h.repo.bisect_mark(&session, verdict, &h.token).unwrap();
        assert_eq!(h.snapshot(), before);
    }
    assert_eq!(session.outcome(), &Outcome::FirstBad(h.ids[10].clone()));
    let replay = h.repo.bisect_replay(&session.record(), &h.token).unwrap();
    assert_eq!(replay.outcome(), session.outcome());
    let undone = h.repo.bisect_undo(&replay, &h.token).unwrap();
    assert_eq!(Some(undone.outcome()), previous.as_ref());
    assert!(
        h.repo
            .bisect_mark(&session, Verdict::Skip, &h.token)
            .is_err()
    );
    assert_eq!(h.snapshot(), before);
}

#[test]
fn skips_report_all_ambiguous_commits_and_do_not_touch_an_existing_bisect() {
    let h = History::new("sha1", 8);
    h.git(&[
        "bisect",
        "start",
        "--no-checkout",
        &h.ids[7],
        &h.ids[1],
        "--",
    ]);
    let before = h.snapshot();
    let mut session = h.repo.bisect_start(&h.ids[0], &h.ids[3], &h.token).unwrap();
    for _ in 0..2 {
        session = h
            .repo
            .bisect_mark(&session, Verdict::Skip, &h.token)
            .unwrap();
    }
    let Outcome::Inconclusive(ids) = session.outcome() else {
        panic!("expected ambiguity");
    };
    assert_eq!(ids.len(), 3);
    assert!(h.ids[1..4].iter().all(|id| ids.contains(id)));
    let replay = h.repo.bisect_replay(&session.record(), &h.token).unwrap();
    assert_eq!(replay.outcome(), session.outcome());
    assert_eq!(h.snapshot(), before);
}

#[test]
fn sha256_adjacent_versions_and_invalid_records() {
    let h = History::new("sha256", 5);
    let before = h.snapshot();
    let (first, last) = (&h.ids[0], &h.ids[1]);
    let result = h.repo.bisect_start(first, last, &h.token).unwrap();
    assert_eq!(result.outcome(), &Outcome::FirstBad(last.clone()));
    assert!(h.repo.bisect_undo(&result, &h.token).is_err());
    assert!(h.repo.bisect_start(last, first, &h.token).is_err());
    assert!(h.repo.bisect_start("--help", last, &h.token).is_err());
    assert!(
        h.repo
            .bisect_start(first, &h.git(&["rev-parse", "HEAD^{tree}"]), &h.token)
            .is_err()
    );
    for extra in [
        "exec echo forbidden\n".to_string(),
        format!("bad {first}\n"),
        format!("skip {last}\n"),
        format!("good {}\n", h.ids[4]),
        "a".repeat(25_000),
    ] {
        let journal = result.record() + &extra;
        assert!(h.repo.bisect_replay(&journal, &h.token).is_err());
    }
    let cancelled = CancelToken::new();
    cancelled.cancel();
    assert_eq!(
        h.repo
            .bisect_start(first, last, &cancelled)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    assert_eq!(h.snapshot(), before);
}

#[test]
fn reaches_a_regression_on_a_merged_side_branch_and_rejects_cross_checkout_votes() {
    let h = History::new("sha1", 6);
    h.git(&["switch", "-q", "-c", "topic", &h.ids[2]]);
    fs::write(h.root.join("issue"), "bug").unwrap();
    h.git(&["add", "issue"]);
    h.git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "commit",
        "-qm",
        "bug",
    ]);
    let bug = h.git(&["rev-parse", "HEAD"]);
    h.git(&["switch", "-q", "main"]);
    h.git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "merge",
        "--no-ff",
        "-qm",
        "merge",
        "topic",
    ]);
    let bad = h.git(&["rev-parse", "HEAD"]);
    let sibling = h.root.join("separate");
    h.git(&[
        "worktree",
        "add",
        "-q",
        "--detach",
        sibling.to_str().unwrap(),
        &h.ids[3],
    ]);
    let repo = Git::default().open(&h.root, &h.token).unwrap();
    let other = repo.git().open(&sibling, &h.token).unwrap();
    let before = h.snapshot();
    let mut session = repo.bisect_start(&h.ids[0], &bad, &h.token).unwrap();
    assert!(
        other
            .bisect_mark(&session, Verdict::Good, &h.token)
            .is_err()
    );
    while let Outcome::Testing { candidate, .. } = session.outcome() {
        let verdict = if candidate == &bug {
            Verdict::Bad
        } else {
            Verdict::Good
        };
        session = repo.bisect_mark(&session, verdict, &h.token).unwrap();
    }
    assert_eq!(session.outcome(), &Outcome::FirstBad(bug));
    assert_eq!(h.snapshot(), before);
}
