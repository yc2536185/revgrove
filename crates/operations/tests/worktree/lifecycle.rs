use super::{Action, Operations, Path, Sandbox, fs};

fn remove(path: &Path) -> Action {
    Action::Remove {
        path: path.to_owned(),
    }
}

#[test]
fn move_then_remove_preserves_the_branch_and_other_checkouts() {
    let s = Sandbox::new();
    s.seed("文件.txt", b"content\n");
    let original = s.linked("topic");
    let sibling = s.linked("other");
    let moved = s.base.join("新 路径");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let plan = ops
        .worktree_preview(Action::Move {
            from: original.clone(),
            to: moved.clone(),
        })
        .unwrap();
    assert_eq!(plan.affected(), &[original.clone(), moved.clone()]);
    assert!(plan.summary().contains("新 路径"));
    assert!(original.is_dir());
    assert!(!moved.exists());
    let (bound, expected) = plan.relocation().unwrap();
    assert!(bound.same_checkout(&s.checkout(&original)));
    assert_eq!(expected.root, moved);
    assert_eq!(expected.git_dir, bound.git_dir);
    assert_eq!(expected.common_dir, bound.common_dir);
    ops.worktree_execute(&plan).unwrap();
    assert!(!original.exists());
    assert!(expected.same_checkout(&s.checkout(&moved)));
    assert_eq!(s.checkout(&moved).branch.as_deref(), Some("topic"));
    assert_eq!(fs::read(moved.join("文件.txt")).unwrap(), b"content\n");
    assert!(ops.worktree_execute(&plan).is_err());
    let plan = ops.worktree_preview(remove(&moved)).unwrap();
    assert!(plan.summary().contains("删除目录"));
    assert_eq!(plan.affected(), std::slice::from_ref(&moved));
    ops.worktree_execute(&plan).unwrap();
    assert!(!moved.exists());
    assert_eq!(
        s.git(&["rev-parse", "topic"]),
        s.git(&["rev-parse", "main"])
    );
    assert_eq!(fs::read(sibling.join("文件.txt")).unwrap(), b"content\n");
    assert_eq!(repo.worktrees(&s.token).unwrap().len(), 2);
    assert_eq!(s.open(), repo);
}

#[test]
fn a_moved_checkout_cannot_adopt_a_recreated_root_even_with_its_original_gitfile() {
    let s = Sandbox::new();
    s.seed("tracked", b"content");
    let old = s.linked("source");
    let moved = s.base.join("destination");
    let saved = s.base.join("original");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let plan = ops
        .worktree_preview(Action::Move {
            from: old,
            to: moved.clone(),
        })
        .unwrap();
    let (_, expected) = plan.relocation().unwrap();
    ops.worktree_execute(&plan).unwrap();
    fs::rename(&moved, &saved).unwrap();
    fs::create_dir(&moved).unwrap();
    fs::copy(saved.join(".git"), moved.join(".git")).unwrap();
    fs::copy(saved.join("tracked"), moved.join("tracked")).unwrap();
    let substitute = s.checkout(&moved);
    assert_eq!(substitute.head, expected.head);
    assert_eq!(substitute.git_dir, expected.git_dir);
    assert_eq!(substitute.common_dir, expected.common_dir);
    assert!(!expected.same_checkout(&substitute));
    fs::rename(&moved, s.base.join("substitute")).unwrap();
    fs::rename(&saved, &moved).unwrap();
    assert!(expected.same_checkout(&s.checkout(&moved)));
}

#[test]
fn changes_including_ignored_hidden_and_staged_files_block_removal() {
    let s = Sandbox::new();
    s.seed(".gitignore", b"build/\n*.ignored\n");
    s.seed("f", b"base\n");
    let path = s.linked("topic");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let planned = ops.worktree_preview(remove(&path)).unwrap();
    let dir = path.to_str().unwrap();
    let reject = || assert!(ops.worktree_preview(remove(&path)).is_err());

    fs::write(path.join("new"), b"untracked").unwrap();
    reject();
    fs::remove_file(path.join("new")).unwrap();
    fs::create_dir(path.join("build")).unwrap();
    fs::write(path.join("build/cache"), b"important").unwrap();
    assert!(s.checkout(&path).status(&s.token).unwrap().is_empty());
    assert!(ops.worktree_execute(&planned).is_err());
    assert_eq!(fs::read(path.join("build/cache")).unwrap(), b"important");
    fs::remove_file(path.join("build/cache")).unwrap();
    fs::remove_dir(path.join("build")).unwrap();

    s.git(&["-C", dir, "update-index", "--assume-unchanged", "f"]);
    fs::write(path.join("f"), b"hidden edit").unwrap();
    assert!(s.checkout(&path).status(&s.token).unwrap().is_empty());
    reject();
    s.git(&["-C", dir, "update-index", "--no-assume-unchanged", "f"]);
    reject();
    s.git(&["-C", dir, "add", "--", "f"]);
    reject();
    assert!(
        ops.worktree_preview(Action::Move {
            from: path.clone(),
            to: s.base.join("moved")
        })
        .is_err()
    );
    assert_eq!(fs::read(path.join("f")).unwrap(), b"hidden edit");
    assert!(!s.base.join("moved").exists());
}

#[test]
fn main_current_busy_locked_and_offline_worktrees_are_protected() {
    let s = Sandbox::new();
    s.seed("a", b"plain");
    let path = s.linked("topic");
    let main = s.open();
    let linked = s.checkout(&path);
    let ops = Operations::new(&main, &s.token);
    let other = Operations::new(&linked, &s.token);
    assert!(other.worktree_preview(remove(&path)).is_err());
    assert!(other.worktree_preview(remove(&s.root)).is_err());
    assert!(ops.worktree_preview(remove(&s.root)).is_err());
    assert!(ops.worktree_preview(remove(Path::new("topic"))).is_err());

    let busy = linked.git_dir.join("index.lock");
    fs::write(&busy, b"busy").unwrap();
    assert!(ops.worktree_preview(remove(&path)).is_err());
    fs::remove_file(&busy).unwrap();
    let clean = ops.worktree_preview(remove(&path)).unwrap();
    ops.worktree_lock(&path, "portable drive").unwrap();
    assert!(ops.worktree_execute(&clean).is_err());
    assert!(ops.worktree_preview(remove(&path)).is_err());
    ops.worktree_unlock(&path).unwrap();

    let hidden = s.base.join("temporarily offline");
    fs::rename(&path, &hidden).unwrap();
    assert!(ops.worktree_preview(remove(&path)).is_err());
    assert!(ops.worktree_execute(&clean).is_err());
    assert_eq!(fs::read(hidden.join("a")).unwrap(), b"plain");
}

#[test]
fn replacement_at_source_or_destination_cannot_change_the_selected_checkout() {
    let s = Sandbox::new();
    s.seed("a", b"data");
    let path = s.linked("topic");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let to = s.base.join("dest");
    let moving = ops
        .worktree_preview(Action::Move {
            from: path.clone(),
            to: to.clone(),
        })
        .unwrap();
    fs::create_dir(&to).unwrap();
    assert!(ops.worktree_execute(&moving).is_err());
    assert!(!to.join("topic").exists());

    let deleting = ops.worktree_preview(remove(&path)).unwrap();
    let backup = s.base.join("original");
    fs::rename(&path, &backup).unwrap();
    fs::create_dir(&path).unwrap();
    for f in [".git", "a"] {
        fs::copy(backup.join(f), path.join(f)).unwrap();
    }
    assert!(s.checkout(&path).status(&s.token).unwrap().is_empty());
    assert!(ops.worktree_execute(&deleting).is_err());
    assert_eq!(fs::read(path.join("a")).unwrap(), b"data");
    assert_eq!(fs::read(backup.join("a")).unwrap(), b"data");
}

#[test]
fn clean_gitlinks_and_unreachable_detached_tips_require_explicit_preservation() {
    let s = Sandbox::new();
    s.seed("f", b"base");
    let base = s.open().head.unwrap();
    let detached = s.base.join("detached");
    let dir = detached.to_str().unwrap();
    s.git(&["worktree", "add", "--detach", "--", dir, "HEAD"]);
    s.git(&["-C", dir, "commit", "--allow-empty", "-qm", "unpublished"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    assert!(ops.worktree_preview(remove(&detached)).is_err());
    let tip = s.checkout(&detached).head.unwrap();
    s.git(&["branch", "rescue", &tip]);
    assert!(ops.worktree_preview(remove(&detached)).is_ok());

    s.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("160000,{base},module"),
    ]);
    s.git(&["commit", "-qm", "gitlink without a .gitmodules file"]);
    let path = s.linked("with-module");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    assert!(s.checkout(&path).status(&s.token).unwrap().is_empty());
    assert!(ops.worktree_preview(remove(&path)).is_err());
    assert!(
        ops.worktree_preview(Action::Move {
            from: path.clone(),
            to: s.base.join("new")
        })
        .is_err()
    );
    assert!(path.is_dir());
}
