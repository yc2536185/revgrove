use super::{Action, Operations, Sandbox, fs};

#[test]
fn configured_grace_selects_only_old_records() {
    use std::time::{Duration, SystemTime};
    let s = Sandbox::new();
    s.seed("file", b"base");
    s.git(&["config", "gc.worktreePruneExpire", "1.day.ago"]);
    let old = s.linked("old");
    let recent = s.linked("recent");
    let admin = s.checkout(&old).git_dir;
    fs::rename(&old, s.base.join("old missing")).unwrap();
    fs::rename(&recent, s.base.join("recent missing")).unwrap();
    let past = SystemTime::now() - Duration::from_secs(3 * 24 * 60 * 60);
    for name in ["index", "gitdir"] {
        fs::OpenOptions::new()
            .write(true)
            .open(admin.join(name))
            .unwrap()
            .set_modified(past)
            .unwrap();
    }
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let plan = ops.worktree_preview(Action::Prune).unwrap();
    assert_eq!(plan.affected(), std::slice::from_ref(&old));
    assert!(plan.summary().contains("1.day.ago"));
    ops.worktree_execute(&plan).unwrap();
    let records = repo.worktrees(&s.token).unwrap();
    assert!(records.iter().any(|tree| tree.path == recent));
    assert!(!records.iter().any(|tree| tree.path == old));
}

#[test]
fn default_grace_period_and_never_protect_recent_registrations() {
    let s = Sandbox::new();
    s.seed("a", b"base");
    let path = s.linked("topic");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let original = ops.worktree_preview(Action::Prune).unwrap();
    assert!(original.is_empty());
    fs::rename(&path, s.base.join("offline")).unwrap();
    assert!(ops.worktree_execute(&original).is_err());
    let grace = ops.worktree_preview(Action::Prune).unwrap();
    assert!(grace.is_empty());
    assert!(grace.summary().contains("3.months.ago"));
    ops.worktree_execute(&grace).unwrap();
    assert_eq!(repo.worktrees(&s.token).unwrap().len(), 2);

    s.git(&["config", "gc.worktreePruneExpire", "now"]);
    assert!(ops.worktree_execute(&grace).is_err());
    let immediate = ops.worktree_preview(Action::Prune).unwrap();
    assert_eq!(immediate.affected(), &[path]);
    s.git(&["config", "gc.worktreePruneExpire", "never"]);
    assert!(ops.worktree_execute(&immediate).is_err());
    let disabled = ops.worktree_preview(Action::Prune).unwrap();
    assert!(disabled.is_empty());
    ops.worktree_execute(&disabled).unwrap();
    assert_eq!(repo.worktrees(&s.token).unwrap().len(), 2);
}

#[test]
fn preview_binds_the_full_native_set_and_never_touches_locked_or_returned_paths() {
    let s = Sandbox::new();
    s.seed("a", b"content");
    let path = s.linked("中文");
    let second = s.linked("second");
    let locked = s.linked("locked");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    ops.worktree_lock(&locked, "removable").unwrap();
    let offline = s.base.join("temporarily gone");
    fs::rename(&path, &offline).unwrap();
    fs::rename(&locked, s.base.join("locked gone")).unwrap();
    let first = ops.worktree_preview(Action::PruneNow).unwrap();
    assert_eq!(first.affected(), std::slice::from_ref(&path));
    assert!(first.summary().contains("立即清理"));
    assert!(first.summary().contains("离线"));

    let second_offline = s.base.join("other gone");
    fs::rename(&second, &second_offline).unwrap();
    assert!(ops.worktree_execute(&first).is_err());
    assert_eq!(repo.worktrees(&s.token).unwrap().len(), 4);
    let both = ops.worktree_preview(Action::PruneNow).unwrap();
    assert_eq!(both.affected().len(), 2);
    fs::rename(&second_offline, &second).unwrap();
    assert!(ops.worktree_execute(&both).is_err());

    let single = ops.worktree_preview(Action::PruneNow).unwrap();
    ops.worktree_execute(&single).unwrap();
    let records = repo.worktrees(&s.token).unwrap();
    assert_eq!(records.len(), 3);
    assert!(records.iter().all(|row| row.path != path));
    assert!(
        records
            .iter()
            .any(|row| row.path == locked && row.locked.is_some())
    );
    assert_eq!(fs::read(offline.join("a")).unwrap(), b"content");
    assert_eq!(fs::read(second.join("a")).unwrap(), b"content");
    assert_eq!(s.git(&["rev-parse", "中文"]), s.git(&["rev-parse", "main"]));
}

#[test]
fn offline_staged_data_missing_ancestors_and_unknown_records_block_prune() {
    let s = Sandbox::new();
    s.seed("a", b"content");
    let staged = s.linked("staged");
    let parent = s.base.join("drive");
    fs::create_dir(&parent).unwrap();
    let other = parent.join("other");
    s.git(&[
        "worktree",
        "add",
        "--detach",
        "--",
        other.to_str().unwrap(),
        "HEAD",
    ]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    fs::write(staged.join("a"), b"precious edit").unwrap();
    s.git(&["-C", staged.to_str().unwrap(), "add", "a"]);
    let moved = s.base.join("missing");
    fs::rename(&staged, &moved).unwrap();
    let error = ops.worktree_preview(Action::PruneNow).unwrap_err();
    assert!(error.message.contains("暂存"), "{error}");
    ops.worktree_lock(&staged, "preserve").unwrap();
    assert!(ops.worktree_preview(Action::PruneNow).unwrap().is_empty());
    fs::rename(&parent, s.base.join("drive-offline")).unwrap();
    assert!(ops.worktree_preview(Action::PruneNow).is_err());
    fs::rename(s.base.join("drive-offline"), &parent).unwrap();
    let broken = repo.common_dir.join("worktrees/unknown");
    fs::create_dir(&broken).unwrap();
    assert!(ops.worktree_preview(Action::PruneNow).is_err());
    assert!(broken.exists());
    assert_eq!(fs::read(moved.join("a")).unwrap(), b"precious edit");
}
