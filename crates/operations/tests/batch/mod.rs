use super::{Change, Operations, Path, PathBuf, Sandbox, fs};
use revgrove_operations::BatchAction::{Stage, Unstage};
mod single;

fn selected(s: &Sandbox, names: &[&str]) -> Vec<Change> {
    let all = s.open().status(&s.token).unwrap();
    names
        .iter()
        .map(|name| {
            all.iter()
                .find(|c| c.path == Path::new(name))
                .unwrap()
                .clone()
        })
        .collect()
}

#[test]
fn literal_batch_preserves_unselected_index_entries_and_all_working_bytes() {
    let s = Sandbox::new();
    s.seed("tracked", b"first\n");
    s.seed("delete", b"base");
    s.write("tracked", b"working\r\n");
    s.write("--中文 [1].txt", b"\0binary\xff");
    s.write("--中文 1.txt", b"unselected");
    s.write("already", b"prior stage");
    s.git(&["add", "already"]);
    fs::remove_file(s.root.join("delete")).unwrap();
    let names = ["tracked", "delete", "--中文 [1].txt"];
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let plan = ops.batch_preview(Stage, &selected(&s, &names)).unwrap();
    assert_eq!(plan.action(), Stage);
    assert_eq!(plan.affected().len(), 3);
    assert_eq!(s.index("tracked"), b"first\n");
    ops.batch_execute(&plan).unwrap();
    assert_eq!(s.index("tracked"), b"working\r\n");
    assert_eq!(s.index("--中文 [1].txt"), b"\0binary\xff");
    assert!(s.change("--中文 1.txt").is_untracked());
    assert_eq!(s.change("delete").index, 'D');
    let unstage = ops.batch_preview(Unstage, &selected(&s, &names)).unwrap();
    ops.batch_execute(&unstage).unwrap();
    assert_eq!(s.index("tracked"), b"first\n");
    assert_eq!(s.index("delete"), b"base");
    assert_eq!(s.index("already"), b"prior stage");
    assert_eq!(fs::read(s.root.join("tracked")).unwrap(), b"working\r\n");
    assert!(!s.root.join("delete").exists());
    assert!(s.change("--中文 [1].txt").is_untracked());
}

#[test]
fn stale_content_even_with_same_status_and_row_duplicates_are_rejected() {
    let s = Sandbox::new();
    s.seed("a", b"base");
    s.write("a", b"one");
    s.write("b", b"new");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let selection = selected(&s, &["a", "b"]);
    assert!(ops.batch_preview(Stage, &[]).is_err());
    assert!(ops.batch_preview(Unstage, &selection).is_err());
    assert!(
        ops.batch_preview(Stage, &[selection[0].clone(), selection[0].clone()])
            .is_err()
    );
    let before = ops.batch_preview(Stage, &selection).unwrap();
    s.write("a", b"two");
    assert_eq!(selection, selected(&s, &["a", "b"]));
    assert!(ops.batch_execute(&before).is_err());
    assert_eq!(s.index("a"), b"base");
    assert!(s.change("b").is_untracked());
    let old = ops.batch_preview(Stage, &selection).unwrap();
    s.write("other", b"other");
    s.git(&["add", "other"]);
    assert!(ops.batch_execute(&old).is_err());
    assert_eq!(s.index("other"), b"other");
    assert_eq!(s.index("a"), b"base");
}

#[test]
fn unborn_and_staged_rename_use_explicit_literal_paths() {
    let s = Sandbox::new();
    s.write("old", b"initial");
    s.write("second", b"second");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let names = ["old", "second"];
    let stage = ops.batch_preview(Stage, &selected(&s, &names)).unwrap();
    ops.batch_execute(&stage).unwrap();
    let unstage = ops.batch_preview(Unstage, &selected(&s, &names)).unwrap();
    ops.batch_execute(&unstage).unwrap();
    assert!(s.git(&["ls-files"]).is_empty());
    assert_eq!(fs::read(s.root.join("second")).unwrap(), b"second");
    s.git(&["add", "old"]);
    s.git(&["commit", "-m", "initial"]);
    s.git(&["mv", "old", "new name"]);
    s.write("new name", b"working only");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let unstage = ops.batch_preview(Unstage, &[s.change("new name")]).unwrap();
    assert_eq!(
        unstage.affected(),
        &[PathBuf::from("new name"), PathBuf::from("old")]
    );
    ops.batch_execute(&unstage).unwrap();
    assert_eq!(s.index("old"), b"initial");
    assert_eq!(fs::read(s.root.join("new name")).unwrap(), b"working only");
}

#[test]
fn directory_replacement_and_new_hard_links_never_expand_the_batch() {
    let s = Sandbox::new();
    s.seed("a", b"original");
    s.write("a", b"edited");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let before = ops.batch_preview(Stage, &[s.change("a")]).unwrap();
    fs::hard_link(s.root.join("a"), s.base.join("alias")).unwrap();
    assert!(ops.batch_execute(&before).is_err());
    assert!(ops.batch_preview(Stage, &[s.change("a")]).is_err());
    fs::remove_file(s.root.join("a")).unwrap();
    s.write("a", b"edited");
    assert!(ops.batch_execute(&before).is_err());
    let fresh = ops.batch_preview(Stage, &[s.change("a")]).unwrap();
    fs::remove_file(s.root.join("a")).unwrap();
    fs::create_dir(s.root.join("a")).unwrap();
    s.write("a/foreign", b"keep");
    assert!(ops.batch_execute(&fresh).is_err());
    assert!(ops.batch_preview(Stage, &[s.change("a")]).is_err());
    assert_eq!(s.index("a"), b"original");
    assert!(s.change("a/foreign").is_untracked());
}

#[test]
fn native_filter_failure_does_not_partially_stage_the_selection() {
    let s = Sandbox::new();
    s.seed(".gitattributes", b"z-blocked filter=deny\n");
    s.git(&["config", "filter.deny.required", "true"]);
    s.git(&["config", "filter.deny.clean", "exit 1"]);
    s.git(&["config", "add.ignoreErrors", "true"]);
    s.write("first", b"ok");
    s.write("z-blocked", b"reject");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let plan = ops
        .batch_preview(Stage, &selected(&s, &["first", "z-blocked"]))
        .unwrap();
    assert!(ops.batch_execute(&plan).is_err());
    assert_eq!(s.git(&["ls-files"]), b".gitattributes\n");
    assert!(!repo.git_dir.join("index.lock").exists());
}

#[test]
fn pathspec_stdin_exceeds_the_windows_command_line_limit() {
    let s = Sandbox::new();
    s.git(&["config", "core.longpaths", "true"]);
    for i in 0..520 {
        let name = format!("item-{i:04}-{}.txt", "x".repeat(55));
        s.write(&name, b"same");
    }
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let rows = repo.status(&s.token).unwrap();
    assert!(
        rows.iter()
            .map(|r| r.path.as_os_str().len() + 1)
            .sum::<usize>()
            > 32768
    );
    let plan = ops.batch_preview(Stage, &rows).unwrap();
    ops.batch_execute(&plan).unwrap();
    assert_eq!(
        s.git(&["ls-files", "-z"])
            .iter()
            .filter(|&&b| b == 0)
            .count(),
        520
    );
}
