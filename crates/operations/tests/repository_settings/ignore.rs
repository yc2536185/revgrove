use super::{Git, Operations, Sandbox, fs};
use revgrove_operations::{IgnoreAction, IgnoreRule, literal_ignore_rule};
use std::path::Path;

#[test]
fn literal_brackets_and_unicode_are_root_anchored_and_only_affect_untracked_files() {
    let s = Sandbox::new();
    s.seed(".gitignore", b"tracked-ignore\n");
    s.seed("in-index.tmp", b"tracked\n");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let name = "中文 目录/[1] #test!.tmp";
    let pattern = literal_ignore_rule(Path::new(name)).unwrap();
    assert!(pattern.starts_with('/'));
    fs::create_dir_all(s.root.join("中文 目录")).unwrap();
    fs::create_dir_all(s.root.join("nested/中文 目录")).unwrap();
    s.write(name, b"private");
    s.write("中文 目录/1 #test!.tmp", b"unrelated");
    s.write(&format!("nested/{name}"), b"also unrelated");
    let index = fs::read(repo.git_dir.join("index")).unwrap();
    let plan = ops
        .ignore_preview(IgnoreAction::Add(pattern.clone()))
        .unwrap();
    assert!(plan.summary().contains("所有工作树"));
    assert!(s.change(name).is_untracked());
    ops.ignore_execute(&plan).unwrap();
    assert!(
        repo.status(&s.token)
            .unwrap()
            .iter()
            .all(|c| c.path != Path::new(name))
    );
    assert!(s.change("中文 目录/1 #test!.tmp").is_untracked());
    assert!(s.change(&format!("nested/{name}")).is_untracked());
    assert!(!s.root.join(".gitignore").is_symlink());
    assert_eq!(
        fs::read(s.root.join(".gitignore")).unwrap(),
        b"tracked-ignore\n"
    );
    assert_eq!(fs::read(s.root.join(name)).unwrap(), b"private");
    let rows = ops.local_ignore_rules().unwrap();
    let line = rows
        .rules
        .into_iter()
        .find(|item| item.pattern == pattern)
        .unwrap();
    let removal = ops.ignore_preview(IgnoreAction::Remove(line)).unwrap();
    ops.ignore_execute(&removal).unwrap();
    assert!(s.change(name).is_untracked());
    ops.ignore_execute(
        &ops.ignore_preview(IgnoreAction::Add("*.tmp".into()))
            .unwrap(),
    )
    .unwrap();
    s.write("in-index.tmp", b"still tracked");
    assert_eq!(s.change("in-index.tmp").worktree, 'M');
    assert_eq!(fs::read(repo.git_dir.join("index")).unwrap(), index);
}

#[test]
fn linked_worktrees_share_exclude_while_preserving_comments_and_mixed_newlines() {
    let s = Sandbox::new();
    s.seed("file", b"base");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let linked = s.base.join("other");
    ops.worktree_add(&linked, "").unwrap();
    let other = Git::default().open(&linked, &s.token).unwrap();
    let from_linked = Operations::new(&other, &s.token);
    let dir = repo.common_dir.join("info");
    fs::create_dir_all(&dir).unwrap();
    let exclude = dir.join("exclude");
    let raw = b"# PRIVATE comment\r\n!unsafe\ncustom/\r\n\xffinvalid\nshell -argument here\n";
    fs::write(&exclude, raw).unwrap();
    s.write("cache.log", b"host");
    fs::write(linked.join("cache.log"), b"linked").unwrap();
    let incoming = from_linked.local_ignore_rules().unwrap();
    assert_eq!(incoming.rules.len(), 1);
    assert_eq!(incoming.hidden, 3);
    assert!(!format!("{incoming:?}").contains("PRIVATE"));
    let add = from_linked
        .ignore_preview(IgnoreAction::Add("*.log".into()))
        .unwrap();
    from_linked.ignore_execute(&add).unwrap();
    assert_eq!(
        fs::read(&exclude).unwrap(),
        [raw.as_slice(), b"*.log\r\n"].concat()
    );
    assert!(repo.status(&s.token).unwrap().is_empty());
    assert!(other.status(&s.token).unwrap().is_empty());
    assert!(!other.git_dir.join("info/exclude").exists());
    let last = ops.local_ignore_rules().unwrap().rules.pop().unwrap();
    ops.ignore_execute(&ops.ignore_preview(IgnoreAction::Remove(last)).unwrap())
        .unwrap();
    assert_eq!(fs::read(&exclude).unwrap(), raw);
    assert!(s.change("cache.log").is_untracked());
    assert_eq!(fs::read(linked.join("cache.log")).unwrap(), b"linked");
}

#[test]
fn missing_info_is_created_only_after_confirmation_and_existing_locks_are_respected() {
    let s = Sandbox::new();
    let empty = s.base.join("no-template");
    s.git(&[
        "init",
        "--template=",
        "-q",
        "-b",
        "main",
        empty.to_str().unwrap(),
    ]);
    let repo = Git::default().open(empty, &s.token).unwrap();
    let ops = Operations::new(&repo, &s.token);
    let info = repo.common_dir.join("info");
    let target = info.join("exclude");
    let action = IgnoreAction::Add("/private/".into());
    assert!(!info.exists());
    let first = ops.ignore_preview(action.clone()).unwrap();
    assert!(!info.exists());
    ops.ignore_execute(&first).unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"/private/\n");
    assert!(ops.ignore_preview(action).is_err());
    let removal = ops
        .ignore_preview(IgnoreAction::Remove(IgnoreRule {
            line: 1,
            pattern: "/private/".into(),
        }))
        .unwrap();
    let lock = info.join("exclude.lock");
    fs::write(&lock, b"owned by another operation").unwrap();
    assert!(ops.ignore_execute(&removal).is_err());
    assert_eq!(fs::read(&lock).unwrap(), b"owned by another operation");
    fs::remove_file(&lock).unwrap();
    fs::write(&target, b"# changed\n/private/\n").unwrap();
    assert!(ops.ignore_execute(&removal).is_err());
    assert_eq!(fs::read(&target).unwrap(), b"# changed\n/private/\n");
    fs::hard_link(&target, s.base.join("alias")).unwrap();
    assert!(ops.local_ignore_rules().is_err());
    assert!(
        ops.ignore_preview(IgnoreAction::Add("*.tmp".into()))
            .is_err()
    );
}

#[test]
fn reject_traversal_commands_and_hidden_line_removals() {
    let s = Sandbox::new();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    for path in ["../escape", ".git/config", "./.git/HEAD"] {
        assert!(literal_ignore_rule(Path::new(path)).is_err());
    }
    for rule in [
        "*",
        "../outside",
        "/.git/",
        "!rm -fr",
        "echo hidden",
        "*.a\n*.b",
        "https://private@example.invalid",
    ] {
        assert!(
            ops.ignore_preview(IgnoreAction::Add(rule.into())).is_err(),
            "{rule}"
        );
    }
    let info = repo.common_dir.join("info");
    fs::create_dir_all(&info).unwrap();
    let file = info.join("exclude");
    fs::write(&file, b"# confidential\n!keep\n").unwrap();
    assert!(ops.local_ignore_rules().unwrap().rules.is_empty());
    assert!(
        ops.ignore_preview(IgnoreAction::Remove(IgnoreRule {
            line: 2,
            pattern: "!keep".into()
        }))
        .is_err()
    );
    assert_eq!(fs::read(file).unwrap(), b"# confidential\n!keep\n");
}
