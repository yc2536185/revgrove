//! Run through scripts/multi-repo.ps1. The script provides a new, isolated
//! working directory, a private Git config, and a ceiling for repo discovery.

use revgrove_git::{CancelToken, Git, Repository, Summary};
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::Barrier;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

const REPOS: usize = 24;
const LINKED: usize = 6;
const WORKERS: usize = 4;
const INPUT: &str = "source.txt";

fn external(git: &Git, dir: &Path, args: &[&str]) -> Output {
    let mut cmd = Command::new(git.executable());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd.current_dir(dir).args(args).output().unwrap()
}

fn fixture_git(git: &Git, dir: &Path, args: &[&str]) {
    let result = external(git, dir, args);
    assert!(
        result.status.success(),
        "{dir:?} {args:?} {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

fn setup(git: &Git, base: &Path) -> Vec<Repository> {
    let cancel = CancelToken::new();
    let mut repos = Vec::new();
    for i in 0..REPOS {
        let path = base.join(format!("repo {i:02}"));
        fs::create_dir(&path).unwrap();
        fixture_git(
            git,
            &path,
            &[
                "init",
                "-q",
                "--initial-branch=main",
                "--object-format=sha1",
            ],
        );
        fs::write(path.join(INPUT), format!("original {i}\n")).unwrap();
        fixture_git(git, &path, &["add", "--", INPUT]);
        fixture_git(git, &path, &["commit", "-qm", "initial"]);
        let repo = git.open(&path, &cancel).unwrap();
        assert_eq!(
            repo.root.canonicalize().unwrap(),
            path.canonicalize().unwrap()
        );
        assert_eq!(repo.branch.as_deref(), Some("main"));
        repos.push(repo);
    }
    for i in 0..LINKED {
        let branch = format!("topic-{i:02}");
        let path = base.join(format!("linked {i:02}"));
        let main = &repos[i];
        fixture_git(
            git,
            &main.root,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                &branch,
                path.to_str().unwrap(),
                "HEAD",
            ],
        );
        if i == 0 {
            fixture_git(
                git,
                &main.root,
                &[
                    "worktree",
                    "lock",
                    "--reason",
                    "bench lock",
                    path.to_str().unwrap(),
                ],
            );
        }
        let linked = git.open(&path, &cancel).unwrap();
        assert_eq!(main.common_dir, linked.common_dir);
        assert_ne!(main.git_dir, linked.git_dir);
        assert_eq!(main.head, linked.head);
        assert_eq!(linked.branch.as_ref(), Some(&branch));
        let trees = main.worktrees(&cancel).unwrap();
        assert_eq!(trees, linked.worktrees(&cancel).unwrap());
        assert_eq!(trees.len(), 2);
        let target = trees.iter().find(|t| t.path == linked.root).unwrap();
        assert_eq!(target.branch, linked.branch);
        assert_eq!(target.locked.as_deref(), (i == 0).then_some("bench lock"));
        assert!(
            trees
                .iter()
                .any(|t| t.path == main.root && t.branch == main.branch)
        );

        // Independently challenge the listed occupancy with the real Git CLI.
        let occupied = external(git, &main.root, &["switch", "--quiet", &branch]);
        let reason = String::from_utf8_lossy(&occupied.stderr);
        assert!(
            !occupied.status.success() && reason.contains(&branch) && reason.contains("already"),
            "{reason}"
        );
        assert_eq!(git.open(&main.root, &cancel).unwrap(), *main);
        repos.push(linked);
    }
    repos
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Clean,
    Dirty,
    Failed,
}

fn expected(phase: &str, i: usize) -> State {
    if phase == "fault" && matches!(i, 8 | 16) {
        State::Failed
    } else if phase != "clean" && ((6..15).contains(&i) || i >= REPOS) {
        State::Dirty
    } else {
        State::Clean
    }
}

fn modify(repos: &[Repository]) {
    let cancel = CancelToken::new();
    for (i, repo) in repos.iter().enumerate() {
        if (6..9).contains(&i) || i >= REPOS {
            fs::write(repo.root.join(INPUT), "staged externally\n").unwrap();
            fixture_git(repo.git(), &repo.root, &["add", "--", INPUT]);
            let status = repo.status(&cancel).unwrap();
            assert_eq!(status.len(), 1);
            assert_eq!(status[0].path, Path::new(INPUT));
            assert_eq!((status[0].index, status[0].worktree), ('M', ' '));
            if i >= REPOS {
                assert!(repos[i - REPOS].status(&cancel).unwrap().is_empty());
            }
        } else if (9..12).contains(&i) {
            fs::write(repo.root.join(INPUT), "unstaged\n").unwrap();
        } else if (12..15).contains(&i) {
            fs::write(repo.root.join("untracked.txt"), "untracked\n").unwrap();
        }
    }
}

// Reproduce the two read paths without depending on GPUI or a file watcher.
fn query(i: usize, prior: &Repository, overview: bool) -> revgrove_git::Result<Summary> {
    let c = CancelToken::new();
    if !overview {
        return prior.summary(&c);
    }
    let current = prior.git().open(&prior.root, &c)?;
    let summary = current.summary(&c)?;
    let trees = current.worktrees(&c)?;
    assert_eq!(
        trees.len(),
        if (LINKED..REPOS).contains(&i) { 1 } else { 2 }
    );
    assert!(
        trees
            .iter()
            .any(|w| w.path == current.root && w.branch == current.branch)
    );
    Ok(summary)
}

struct Report {
    samples: File,
    totals: File,
}

impl Report {
    fn new() -> Self {
        let mut samples = File::create_new("samples.csv").unwrap();
        let mut totals = File::create_new("summary.csv").unwrap();
        writeln!(samples, "phase,run,mode,worker,slot,latency_ms,state,error").unwrap();
        writeln!(
            totals,
            "phase,run,mode,peak,clean,dirty,errors,wall_ms,p50_ms,p95_ms,max_ms"
        )
        .unwrap();
        Self { samples, totals }
    }

    fn run(&mut self, repos: &[Repository], phase: &str, run: usize, overview: bool) {
        let mode = if overview { "overview" } else { "cached" };
        let queue = AtomicUsize::new(0);
        let active = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let gate = Barrier::new(WORKERS);
        let start = Instant::now();
        let results = thread::scope(|scope| {
            let mut jobs = Vec::new();
            for worker in 0..WORKERS {
                let run_worker = |worker| {
                    let mut out = Vec::new();
                    gate.wait();
                    loop {
                        let i = queue.fetch_add(1, Ordering::Relaxed);
                        if i >= repos.len() {
                            break;
                        }
                        let concurrent = active.fetch_add(1, Ordering::SeqCst) + 1;
                        peak.fetch_max(concurrent, Ordering::SeqCst);
                        let timer = Instant::now();
                        let result = query(i, &repos[i], overview);
                        let latency = timer.elapsed();
                        active.fetch_sub(1, Ordering::SeqCst);
                        out.push((worker, i, latency, result));
                    }
                    out
                };
                jobs.push(scope.spawn(move || run_worker(worker)));
            }
            jobs.into_iter()
                .flat_map(|job| job.join().unwrap())
                .collect::<Vec<_>>()
        });
        let wall = start.elapsed();
        let peak = peak.load(Ordering::Relaxed);
        assert_eq!(peak, WORKERS);
        assert_eq!(results.len(), repos.len());
        let mut timings = Vec::new();
        let (mut clean, mut dirty, mut errors) = (0, 0, 0);
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        for (worker, i, latency, result) in results {
            let (state, error) = match result {
                Ok(s) => {
                    assert_eq!(s.head, repos[i].head);
                    assert_eq!(s.branch, repos[i].branch);
                    assert_eq!((s.conflicts, s.ahead, s.behind), (0, 0, 0));
                    if s.dirty {
                        dirty += 1;
                        (State::Dirty, String::new())
                    } else {
                        clean += 1;
                        (State::Clean, String::new())
                    }
                }
                Err(e) => {
                    assert!(
                        e.message.contains("bad config"),
                        "Unexpected Git error in slot {i}: {e}"
                    );
                    errors += 1;
                    (State::Failed, format!("{:?}", e.kind))
                }
            };
            assert_eq!(state, expected(phase, i), "{phase} {mode} slot {i}");
            timings.push(latency);
            writeln!(
                self.samples,
                "{phase},{run},{mode},{worker},{i},{:.3},{state:?},{error}",
                ms(latency)
            )
            .unwrap();
        }
        timings.sort_unstable();
        let pct = |p: usize| ms(timings[(p * timings.len()).div_ceil(100) - 1]);
        writeln!(
            self.totals,
            "{phase},{run},{mode},{peak},{clean},{dirty},{errors},{:.3},{:.3},{:.3},{:.3}",
            ms(wall),
            pct(50),
            pct(95),
            pct(100)
        )
        .unwrap();
    }

    fn pair(&mut self, repos: &[Repository], phase: &str, run: usize) {
        // Alternate the first query type to reduce order effects.
        self.run(repos, phase, run, run.is_multiple_of(2));
        self.run(repos, phase, run, !run.is_multiple_of(2));
    }
}

fn main() {
    let runs = std::env::args()
        .nth(1)
        .expect("Use scripts/multi-repo.ps1")
        .parse::<usize>()
        .unwrap();
    assert!((1..=20).contains(&runs));
    let git = Git::new(std::env::var_os("REVGROVE_BENCH_GIT").expect("Use scripts/multi-repo.ps1"));
    let run_dir = std::env::current_dir().unwrap();
    assert!(run_dir.parent().unwrap().ends_with(".local/multi-repo"));
    assert_eq!(
        std::env::var_os("GIT_CEILING_DIRECTORIES").unwrap(),
        run_dir.as_os_str()
    );
    let base = run_dir.join("fixtures");
    fs::create_dir(&base).unwrap();
    let repos = setup(&git, &base);
    let mut report = Report::new();
    report.pair(&repos, "clean", 0);
    modify(&repos);
    for run in 1..=runs {
        report.pair(&repos, "external", run);
    }

    // Two disposable configs only. One slot used to be dirty, one clean.
    let mut originals = Vec::new();
    for i in [8, 16] {
        let config = base.join(format!("repo {i:02}")).join(".git/config");
        let bytes = fs::read(&config).unwrap();
        fs::write(&config, b"[invalid config\n").unwrap();
        originals.push((config, bytes));
    }
    report.pair(&repos, "fault", 0);
    for (config, bytes) in originals {
        fs::write(config, bytes).unwrap();
    }
    report.pair(&repos, "recovery", 0);

    let exact = base.canonicalize().unwrap();
    assert_eq!(exact, run_dir.canonicalize().unwrap().join("fixtures"));
    fs::remove_dir_all(exact).unwrap();
    println!(
        "PASS: {REPOS} independent repos + {LINKED} linked checkouts; {WORKERS} workers; 9 staged externally; 6 occupied branches; 2 faults recovered."
    );
}
