mod branch;
mod create;
mod recovery;

use super::{CancelToken, ErrorKind, Git, Operations, PathBuf, Sandbox, fs};
use revgrove_operations::{StashAction as Action, StashEntry};

fn apply(entry: &StashEntry, restore_index: bool) -> Action {
    Action::Apply {
        entry: entry.clone(),
        restore_index,
    }
}

fn drop_entry(entry: &StashEntry) -> Action {
    Action::Drop {
        entry: entry.clone(),
    }
}

fn push(s: &Sandbox, text: &str) {
    s.write("file", text.as_bytes());
    s.git(&["stash", "push", "-m", text]);
}

#[test]
fn apply_with_saved_index_and_untracked_unicode_paths_preserves_the_original_stash() {
    let s = Sandbox::new();
    let extra = "--额外 [file].txt";
    s.seed("file", b"base\n");
    s.write("file", b"index\n");
    s.git(&["add", "file"]);
    s.write("file", b"working\n");
    s.write(extra, b"extra\n");
    s.git(&["stash", "push", "--include-untracked", "-m", "中文 储藏"]);
    s.write("unrelated", b"keep me");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let entries = ops.stashes().unwrap();
    let entry = &entries[0];
    assert_eq!(entry.selector, "stash@{0}");
    assert!(entry.timestamp > 0);
    assert!(entry.message.contains("中文 储藏"));
    assert_eq!(entry.parents.len(), 3);
    assert_eq!(entry.parents[0], repo.head.as_deref().unwrap());
    let plan = ops.stash_preview(apply(entry, true)).unwrap();
    assert_eq!(plan.action().entry(), entry);
    assert!(plan.summary().contains("恢复暂存"));
    assert_eq!(
        plan.affected(),
        &[PathBuf::from(extra), PathBuf::from("file")]
    );
    assert_eq!(s.index("file"), b"base\n");
    assert!(!s.root.join(extra).exists());
    ops.stash_execute(&plan).unwrap();
    assert_eq!(s.index("file"), b"index\n");
    assert_eq!(fs::read(s.root.join("file")).unwrap(), b"working\n");
    assert_eq!(fs::read(s.root.join(extra)).unwrap(), b"extra\n");
    assert_eq!(fs::read(s.root.join("unrelated")).unwrap(), b"keep me");
    assert_eq!(ops.stashes().unwrap(), entries);

    let drop = ops.stash_preview(drop_entry(entry)).unwrap();
    assert!(drop.summary().contains("无法直接撤销"));
    ops.stash_execute(&drop).unwrap();
    assert!(ops.stashes().unwrap().is_empty());
    assert_eq!(s.index("file"), b"index\n");
    assert_eq!(fs::read(s.root.join("file")).unwrap(), b"working\n");
}

#[test]
fn explicit_worktree_only_application_keeps_the_clean_index_even_with_configured_index() {
    let s = Sandbox::new();
    s.seed("file", b"original");
    s.write("file", b"saved index");
    s.git(&["add", "file"]);
    s.write("file", b"saved worktree");
    s.git(&["stash", "push", "-m", "two snapshots"]);
    s.git(&["config", "stash.index", "true"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let entry = ops.stashes().unwrap().pop().unwrap();
    let plan = ops.stash_preview(apply(&entry, false)).unwrap();
    ops.stash_execute(&plan).unwrap();
    assert_eq!(s.index("file"), b"original");
    assert_eq!(fs::read(s.root.join("file")).unwrap(), b"saved worktree");
    assert_eq!(ops.stashes().unwrap(), vec![entry]);
}

#[test]
fn changed_selectors_forged_entries_and_non_tip_deletes_never_select_another_stash() {
    let s = Sandbox::new();
    s.seed("file", b"base");
    s.git(&["branch", "stash"]);
    push(&s, "old");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let old = ops.stashes().unwrap().pop().unwrap();
    let apply_old = ops.stash_preview(apply(&old, false)).unwrap();
    let drop_old = ops.stash_preview(drop_entry(&old)).unwrap();
    push(&s, "new");
    let entries = ops.stashes().unwrap();
    assert_eq!(entries[1].selector, "stash@{1}");
    assert_eq!(entries[1].oid, old.oid);
    assert!(ops.stash_execute(&apply_old).is_err());
    assert!(ops.stash_execute(&drop_old).is_err());
    assert!(ops.stash_preview(drop_entry(&old)).is_err());
    let mut forged = entries[0].clone();
    forged.selector = "--all".into();
    assert!(ops.stash_preview(drop_entry(&forged)).is_err());
    assert_eq!(ops.stashes().unwrap(), entries);
    assert_eq!(fs::read(s.root.join("file")).unwrap(), b"base");

    let keep = ops.stash_preview(drop_entry(&entries[0])).unwrap();
    let specific = ops.stash_preview(drop_entry(&entries[1])).unwrap();
    ops.stash_execute(&specific).unwrap();
    assert_eq!(ops.stashes().unwrap(), vec![entries[0].clone()]);
    assert!(
        ops.stash_execute(&keep).is_err(),
        "stack changed below the same selector"
    );
    assert_eq!(
        s.git(&["rev-parse", "refs/heads/stash"]),
        s.git(&["rev-parse", "HEAD"])
    );
}

#[test]
fn ignored_collisions_directory_replacements_and_hidden_edits_are_caught_before_apply() {
    let s = Sandbox::new();
    s.seed(".gitignore", b"*.generated\n");
    s.seed("file", b"base");
    s.write("file", b"from stash");
    s.write("data.generated", b"important");
    s.git(&["stash", "push", "--all", "-m", "with ignored files"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let entry = ops.stashes().unwrap().pop().unwrap();
    let initial = ops.stash_preview(apply(&entry, false)).unwrap();
    s.write("data.generated", b"user data");
    assert!(repo.status(&s.token).unwrap().is_empty());
    assert!(ops.stash_execute(&initial).is_err());
    assert_eq!(
        fs::read(s.root.join("data.generated")).unwrap(),
        b"user data"
    );
    assert_eq!(fs::read(s.root.join("file")).unwrap(), b"base");
    fs::remove_file(s.root.join("data.generated")).unwrap();
    fs::create_dir(s.root.join("data.generated")).unwrap();
    assert!(ops.stash_preview(apply(&entry, true)).is_err());
    fs::remove_dir(s.root.join("data.generated")).unwrap();
    s.write("file", b"current edits");
    assert!(ops.stash_execute(&initial).is_err());
    s.git(&["update-index", "--assume-unchanged", "file"]);
    assert!(repo.status(&s.token).unwrap().is_empty());
    assert!(ops.stash_execute(&initial).is_err());
    assert_eq!(fs::read(s.root.join("file")).unwrap(), b"current edits");
    assert_eq!(ops.stashes().unwrap(), vec![entry]);
}

#[test]
fn linked_checkouts_share_the_stack_but_not_the_confirmation_or_index() {
    let s = Sandbox::new();
    s.seed("file", b"base");
    push(&s, "applied on linked only");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let path = s.base.join("linked checkout");
    ops.worktree_add(&path, "").unwrap();
    let linked = Git::default().open(&path, &s.token).unwrap();
    let target = Operations::new(&linked, &s.token);
    let entry = ops.stashes().unwrap().pop().unwrap();
    let wrong_checkout = ops.stash_preview(apply(&entry, false)).unwrap();
    assert!(target.stash_execute(&wrong_checkout).is_err());
    let selected = target.stash_preview(apply(&entry, false)).unwrap();
    let cancelled = CancelToken::new();
    cancelled.cancel();
    assert_eq!(
        Operations::new(&linked, &cancelled)
            .stash_execute(&selected)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    assert_eq!(fs::read(path.join("file")).unwrap(), b"base");
    target.stash_execute(&selected).unwrap();
    assert_eq!(
        fs::read(path.join("file")).unwrap(),
        b"applied on linked only"
    );
    assert_eq!(fs::read(s.root.join("file")).unwrap(), b"base");
    assert_eq!(ops.stashes().unwrap(), target.stashes().unwrap());
    let pending_delete = ops.stash_preview(drop_entry(&entry)).unwrap();
    s.git(&[
        "-C",
        path.to_str().unwrap(),
        "stash",
        "push",
        "-m",
        "from linked",
    ]);
    assert!(ops.stash_execute(&pending_delete).is_err());
    assert_eq!(ops.stashes().unwrap().len(), 2);
}

#[test]
fn clean_disjoint_heads_can_apply_but_overlapping_changes_require_manual_review() {
    let s = Sandbox::new();
    s.seed("file", b"base");
    push(&s, "pending");
    s.seed("unrelated", b"other content");
    let clean = s.open();
    let ops = Operations::new(&clean, &s.token);
    let entry = ops.stashes().unwrap().pop().unwrap();
    let plan = ops.stash_preview(apply(&entry, false)).unwrap();
    s.seed("file", b"committed meanwhile");
    assert!(ops.stash_execute(&plan).is_err());
    let current = s.open();
    let refreshed = Operations::new(&current, &s.token);
    assert!(refreshed.stash_preview(apply(&entry, false)).is_err());
    assert_eq!(
        fs::read(s.root.join("file")).unwrap(),
        b"committed meanwhile"
    );
    assert_eq!(refreshed.stashes().unwrap(), vec![entry]);
}
