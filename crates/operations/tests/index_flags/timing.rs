//! Repeat the ambiguous stat window without sleeping or depending on the
//! machine's speed. Only the disposable fixture changes filesystem times.
use super::{FlagAction, Git, IndexFlag, Operations, Sandbox, fs};
use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

const MARKED: &str = "中文 [1].txt";
const OTHER: &str = "中文 1.txt";

fn at(ms: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_711_111_111) + Duration::from_millis(ms)
}

fn stamp(path: &Path, ms: u64) {
    fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(at(ms))
        .unwrap();
    assert_eq!(fs::metadata(path).unwrap().modified().unwrap(), at(ms));
}

fn write(path: &Path, data: &[u8]) {
    fs::write(path, data).unwrap();
    stamp(path, 150);
}

fn setup(s: &Sandbox, linked: bool) -> (PathBuf, revgrove_git::Repository) {
    let root = if linked {
        s.seed("anchor", b"unrelated");
        let path = s.base.join("separate checkout");
        s.git(&[
            "worktree",
            "add",
            "-q",
            "-b",
            "linked",
            "--",
            path.to_str().unwrap(),
            "HEAD",
        ]);
        path
    } else {
        s.root.clone()
    };
    let dir = root.to_str().unwrap();
    // Unix ctime cannot be set explicitly. Test the mtime+size condition
    // there as well, without altering the real user's Git configuration.
    s.git(&["-C", dir, "config", "--local", "core.trustctime", "false"]);
    write(&root.join(MARKED), b"base");
    write(&root.join(OTHER), b"keep");
    s.git(&["-C", dir, "--literal-pathspecs", "add", "--", MARKED, OTHER]);
    s.git(&["-C", dir, "commit", "-qm", "seed exact timestamps"]);
    let repo = Git::default().open(&root, &s.token).unwrap();
    (root, repo)
}

fn assert_state(s: &Sandbox, repo: &revgrove_git::Repository, marked_visible: bool) {
    let rows = repo.status(&s.token).unwrap();
    let dir = repo.root.to_str().unwrap();
    for (name, data, index_data, visible) in [
        (MARKED, b"late", b"base", marked_visible),
        (OTHER, b"side", b"keep", true),
    ] {
        let actual = repo.root.join(name);
        let debug = s.git(&[
            "-C",
            dir,
            "--literal-pathspecs",
            "ls-files",
            "--debug",
            "--",
            name,
        ]);
        assert_eq!(
            rows.iter()
                .any(|c| c.path == Path::new(name) && c.worktree == 'M' && c.index == ' '),
            visible,
            "wrong visible state for {name}, index debug {} rows {rows:?}",
            String::from_utf8_lossy(&debug)
        );
        assert_eq!(
            s.git(&["-C", dir, "cat-file", "blob", &format!(":{name}")]),
            index_data
        );
        assert_eq!(fs::read(&actual).unwrap(), data);
        assert_eq!(fs::metadata(&actual).unwrap().modified().unwrap(), at(150));
    }
    assert!(
        s.git(&["-C", dir, "diff", "--cached", "--name-only"])
            .is_empty()
    );
}

#[test]
fn same_second_assume_and_restore_preserve_both_dirty_files() {
    let s = Sandbox::new();
    let (root, repo) = setup(&s, false);
    stamp(&repo.git_dir.join("index"), 100);
    write(&root.join(MARKED), b"late");
    write(&root.join(OTHER), b"side");
    assert_state(&s, &repo, true);
    let ops = Operations::new(&repo, &s.token);
    let plan = ops
        .flag_preview(FlagAction::Assume(s.change(MARKED)))
        .unwrap();
    ops.flag_execute(&plan).unwrap();
    assert_state(&s, &repo, false);
    let row = ops.index_flags().unwrap().entries.remove(0);
    let restore = ops.flag_preview(FlagAction::Restore(row)).unwrap();
    ops.flag_execute(&restore).unwrap();
    assert_state(&s, &repo, true);
}

fn restore_older_marked_file(linked: bool, flag: IndexFlag) {
    let s = Sandbox::new();
    let (root, repo) = setup(&s, linked);
    let other_index = linked.then(|| fs::read(s.open().git_dir.join("index")).unwrap());
    let dir = root.to_str().unwrap();
    if matches!(flag, IndexFlag::Assume | IndexFlag::Both) {
        s.git(&[
            "-C",
            dir,
            "update-index",
            "--assume-unchanged",
            "--",
            MARKED,
        ]);
    }
    if matches!(flag, IndexFlag::Skip | IndexFlag::Both) {
        s.git(&["-C", dir, "update-index", "--skip-worktree", "--", MARKED]);
    }
    write(&root.join(MARKED), b"late");
    write(&root.join(OTHER), b"side");
    let idx = repo.git_dir.join("index");
    stamp(&idx, 2500);
    let original = fs::read(&idx).unwrap();
    let ops = Operations::new(&repo, &s.token);
    let row = ops.index_flags().unwrap().entries.remove(0);
    assert_eq!(row.flag, flag);
    let plan = ops.flag_preview(FlagAction::Restore(row)).unwrap();
    assert!(plan.summary().contains("原始内容与索引不同"));
    assert_eq!(fs::read(&idx).unwrap(), original);
    ops.flag_execute(&plan).unwrap();
    assert!(ops.index_flags().unwrap().entries.is_empty());
    assert_state(&s, &repo, true);
    if let Some(bytes) = other_index {
        assert_eq!(fs::read(s.open().git_dir.join("index")).unwrap(), bytes);
    }
    assert!(!repo.git_dir.join("index.lock").exists());
    assert!(!repo.git_dir.join("index.lock.lock").exists());
}

#[test]
fn older_assume_entry_with_a_newer_index_is_rechecked_on_restore() {
    restore_older_marked_file(false, IndexFlag::Assume)
}

#[test]
fn older_skip_entry_with_a_newer_index_is_rechecked_on_restore() {
    restore_older_marked_file(false, IndexFlag::Skip)
}

#[test]
fn both_flags_in_a_linked_checkout_preserve_the_unmarked_neighbor() {
    restore_older_marked_file(true, IndexFlag::Both)
}

#[test]
fn restoring_an_intent_to_add_does_not_stage_an_empty_blob() {
    let s = Sandbox::new();
    s.seed("tracked", b"base");
    s.write("intent", b"not staged");
    s.git(&["add", "--intent-to-add", "--", "intent"]);
    let shown = s.git(&["--no-optional-locks", "status", "--porcelain=v1", "-z"]);
    assert_eq!(shown, b" A intent\0");
    s.git(&["update-index", "--assume-unchanged", "--", "intent"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let row = ops.index_flags().unwrap().entries.remove(0);
    let preview = ops.flag_preview(FlagAction::Restore(row)).unwrap();
    ops.flag_execute(&preview).unwrap();
    assert_eq!(
        s.git(&["--no-optional-locks", "status", "--porcelain=v1", "-z"]),
        shown
    );
    assert!(s.git(&["diff", "--cached", "--name-only"]).is_empty());
    assert_eq!(fs::read(s.root.join("intent")).unwrap(), b"not staged");
}
