//! Cover the interval between displaying the manager and preparing a plan.
//! These assertions deliberately keep the ordinary preview as a control.
use super::{Action, Operations, Path, Sandbox, fs};
use revgrove_operations::WorktreeSelection;
use std::sync::Arc;

fn selected(s: &Sandbox, path: &Path) -> Arc<WorktreeSelection> {
    let owner = s.open();
    let rows = owner.worktrees(&s.token).unwrap();
    Operations::new(&owner, &s.token)
        .worktree_selections(&rows[1..])
        .remove(path)
        .unwrap()
}

fn lock(path: &Path) -> Action {
    Action::Lock {
        path: path.to_owned(),
        reason: "保留".into(),
    }
}

#[test]
fn new_root_with_original_gitfile_cannot_be_previewed_from_the_old_row() {
    let s = Sandbox::new();
    s.seed("文件.txt", b"same bytes\n");
    let path = s.linked("topic");
    let owner = s.open();
    let ops = Operations::new(&owner, &s.token);
    let rows = owner.worktrees(&s.token).unwrap();
    let shown = selected(&s, &path);
    let remove = Action::Remove { path: path.clone() };
    let earlier = ops
        .worktree_preview_selected(remove.clone(), &shown)
        .unwrap();
    assert!(
        earlier
            .source_checkout()
            .unwrap()
            .same_checkout(&s.checkout(&path))
    );
    assert!(earlier.relocation().is_none());

    let held = s.base.join("原目录");
    let destination = s.base.join("新 路径");
    fs::rename(&path, &held).unwrap();
    fs::create_dir(&path).unwrap();
    fs::rename(held.join(".git"), path.join(".git")).unwrap();
    fs::copy(held.join("文件.txt"), path.join("文件.txt")).unwrap();
    assert_eq!(owner.worktrees(&s.token).unwrap(), rows);
    assert!(s.checkout(&path).status(&s.token).unwrap().is_empty());
    let refreshed = selected(&s, &path);
    assert_ne!(shown.root_id(), refreshed.root_id());
    assert!(ops.worktree_execute(&earlier).is_err());
    for action in [
        remove,
        Action::Move {
            from: path.clone(),
            to: destination.clone(),
        },
        lock(&path),
    ] {
        assert!(
            ops.worktree_preview_selected(action.clone(), &refreshed)
                .is_ok()
        );
        let err = ops.worktree_preview_selected(action, &shown).unwrap_err();
        assert!(err.to_string().contains("F5"));
    }
    assert!(!destination.exists());
    assert_eq!(owner.worktrees(&s.token).unwrap(), rows);
    for root in [held, path] {
        assert_eq!(fs::read(root.join("文件.txt")).unwrap(), b"same bytes\n");
    }
}

#[test]
fn pointer_copy_or_in_place_rewrite_invalidates_the_initial_row_and_approval() {
    let s = Sandbox::new();
    s.seed("f", b"same");
    let path = s.linked("topic");
    let owner = s.open();
    let ops = Operations::new(&owner, &s.token);
    let admin = s.checkout(&path).git_dir;
    let rows = owner.worktrees(&s.token).unwrap();
    for (i, file) in [
        path.join(".git"),
        admin.join("commondir"),
        admin.join("gitdir"),
    ]
    .into_iter()
    .enumerate()
    {
        let shown = selected(&s, &path);
        let plan = ops.worktree_preview_selected(lock(&path), &shown).unwrap();
        let saved = s.base.join(format!("pointer-{i}"));
        fs::rename(&file, &saved).unwrap();
        fs::copy(&saved, &file).unwrap();
        assert_eq!(owner.worktrees(&s.token).unwrap(), rows);
        assert!(ops.worktree_preview(lock(&path)).is_ok());
        assert!(ops.worktree_preview_selected(lock(&path), &shown).is_err());
        assert!(ops.worktree_execute(&plan).is_err());
        assert!(!admin.join("locked").exists());
    }
    let dot = path.join(".git");
    let shown = selected(&s, &path);
    let id = revgrove_git::FileIdentity::read(&dot).unwrap();
    let original = fs::read_to_string(&dot).unwrap();
    let ending = if original.ends_with("\r\n") {
        "\n"
    } else {
        "\r\n"
    };
    fs::write(&dot, format!("{}{ending}", original.trim_end())).unwrap();
    assert_eq!(revgrove_git::FileIdentity::read(&dot).unwrap(), id);
    assert_ne!(fs::read_to_string(&dot).unwrap(), original);
    assert_eq!(owner.worktrees(&s.token).unwrap(), rows);
    assert!(ops.worktree_preview(lock(&path)).is_ok());
    assert!(ops.worktree_preview_selected(lock(&path), &shown).is_err());
    assert!(!admin.join("locked").exists());
}

#[test]
fn offline_lock_binds_the_missing_state_and_the_original_registration() {
    let s = Sandbox::new();
    s.seed("tracked", b"keep");
    let path = s.linked("topic");
    let admin = s.checkout(&path).git_dir;
    let owner = s.open();
    let ops = Operations::new(&owner, &s.token);
    let online = selected(&s, &path);
    let held = s.base.join("disconnected");
    fs::rename(&path, &held).unwrap();
    assert!(ops.worktree_preview_selected(lock(&path), &online).is_err());
    let offline = selected(&s, &path);
    assert_eq!(offline.root_id(), None);
    let plan = ops
        .worktree_preview_selected(lock(&path), &offline)
        .unwrap();
    assert!(
        ops.worktree_preview_selected(Action::Unlock { path: path.clone() }, &offline)
            .is_err()
    );
    fs::rename(&held, &path).unwrap();
    assert!(
        ops.worktree_preview_selected(lock(&path), &offline)
            .is_err()
    );
    assert!(ops.worktree_execute(&plan).is_err());
    fs::rename(&path, &held).unwrap();
    let rows = owner.worktrees(&s.token).unwrap();
    let backup = s.base.join("original-admin");
    fs::rename(&admin, &backup).unwrap();
    fs::create_dir(&admin).unwrap();
    for item in fs::read_dir(&backup).unwrap() {
        let item = item.unwrap();
        fs::rename(item.path(), admin.join(item.file_name())).unwrap();
    }
    assert_eq!(owner.worktrees(&s.token).unwrap(), rows);
    assert!(
        ops.worktree_preview_selected(lock(&path), &selected(&s, &path))
            .is_ok()
    );
    assert!(
        ops.worktree_preview_selected(lock(&path), &offline)
            .is_err()
    );
    assert!(ops.worktree_execute(&plan).is_err());
    assert!(!admin.join("locked").exists());
    assert_eq!(fs::read(held.join("tracked")).unwrap(), b"keep");
}

#[test]
fn branch_head_lock_reason_and_selected_row_must_still_match() {
    let s = Sandbox::new();
    s.seed("file", b"base");
    let path = s.linked("one");
    let sibling = s.linked("two");
    let owner = s.open();
    let ops = Operations::new(&owner, &s.token);
    let shown = selected(&s, &path);
    assert!(
        ops.worktree_preview_selected(lock(&sibling), &shown)
            .is_err()
    );
    let dir = path.to_str().unwrap();
    s.git(&["-C", dir, "switch", "-q", "-c", "other"]);
    assert!(ops.worktree_preview_selected(lock(&path), &shown).is_err());
    let switched = selected(&s, &path);
    s.git(&["-C", dir, "commit", "--allow-empty", "-qm", "update"]);
    assert!(
        ops.worktree_preview_selected(lock(&path), &switched)
            .is_err()
    );
    let linked = s.checkout(&path);
    let current = Operations::new(&linked, &s.token);
    let rows = linked.worktrees(&s.token).unwrap();
    let row = rows.iter().find(|r| r.path == path).unwrap();
    let menu = current.worktree_selections(std::slice::from_ref(row));
    let plan = current
        .worktree_preview_selected(lock(&path), &menu[&path])
        .unwrap();
    current.worktree_execute(&plan).unwrap();
    let locked = selected(&s, &path);
    let unlock = Action::Unlock { path: path.clone() };
    assert!(
        ops.worktree_preview_selected(unlock.clone(), &locked)
            .is_ok()
    );
    s.git(&["worktree", "unlock", "--", dir]);
    s.git(&["worktree", "lock", "--reason", "new", "--", dir]);
    assert!(
        ops.worktree_preview_selected(unlock.clone(), &locked)
            .is_err()
    );
    let fresh = ops
        .worktree_preview_selected(unlock, &selected(&s, &path))
        .unwrap();
    assert!(fresh.summary().contains("new"));
    ops.worktree_execute(&fresh).unwrap();
    assert!(!linked.git_dir.join("locked").exists());
    assert!(sibling.is_dir());
}
