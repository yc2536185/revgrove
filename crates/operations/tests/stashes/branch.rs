use super::{Action, Operations, Sandbox, StashEntry, fs, push};

fn branch(entry: &StashEntry, name: &str) -> Action {
    Action::Branch {
        entry: entry.clone(),
        name: name.into(),
    }
}

#[test]
fn branch_starts_at_original_base_with_saved_index_and_preserves_stack() {
    let s = Sandbox::new();
    s.seed("file", b"original");
    s.write("file", b"index");
    s.git(&["add", "file"]);
    s.write("file", b"work");
    s.write("中文 [hidden]", b"saved new");
    s.git(&["stash", "push", "-u", "-m", "old"]);
    s.seed("file", b"incompatible new tip");
    s.seed("later", b"only in current HEAD");
    push(&s, "more recent");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let before = ops.stashes().unwrap();
    let name = "recover/中文";
    let plan = ops.stash_preview(branch(&before[1], name)).unwrap();
    assert!(plan.summary().contains(&before[1].parents[0]));
    assert!(plan.affected().iter().any(|p| p.ends_with("later")));
    assert_eq!(s.open(), repo);
    ops.stash_execute(&plan).unwrap();

    let new = s.open();
    assert_eq!(new.branch.as_deref(), Some(name));
    assert_eq!(new.head.as_ref(), Some(&before[1].parents[0]));
    assert_eq!(s.index("file"), b"index");
    assert_eq!(fs::read(s.root.join("file")).unwrap(), b"work");
    assert!(!s.root.join("later").exists());
    assert_eq!(
        fs::read(s.root.join("中文 [hidden]")).unwrap(),
        b"saved new"
    );
    assert_eq!(
        s.git(&["cat-file", "blob", "refs/heads/main:file"]),
        b"incompatible new tip"
    );
    assert_eq!(Operations::new(&new, &s.token).stashes().unwrap(), before);
}

#[test]
fn branch_rejects_stale_list_names_hidden_edits_and_ignored_checkout_collisions() {
    let s = Sandbox::new();
    s.seed(".gitignore", b"ignored\n");
    s.seed("file", b"original");
    push(&s, "pending");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let entry = ops.stashes().unwrap().pop().unwrap();
    s.git(&["config", "branch.gone.remote", "upstream"]);
    for invalid in ["--force", "main", "gone", "refs/heads/recovery", "@{-1}"] {
        assert!(ops.stash_preview(branch(&entry, invalid)).is_err());
    }
    let desired = branch(&entry, "recover");
    let initial = ops.stash_preview(desired.clone()).unwrap();
    s.write("file", b"hidden edits");
    s.git(&["update-index", "--assume-unchanged", "file"]);
    assert!(ops.stash_execute(&initial).is_err());
    assert_eq!(fs::read(s.root.join("file")).unwrap(), b"hidden edits");
    s.git(&["update-index", "--no-assume-unchanged", "file"]);
    s.write("file", b"original");
    push(&s, "newer");
    assert!(ops.stash_execute(&initial).is_err());
    assert_eq!(s.open(), repo);
    assert!(s.git(&["branch", "--list", "recover"]).is_empty());

    s.write("ignored", b"tracked in saved base");
    s.git(&["add", "-f", "ignored"]);
    s.git(&["commit", "-q", "-m", "base with ignored file"]);
    push(&s, "at newer base");
    s.git(&["rm", "-q", "ignored"]);
    s.git(&["commit", "-q", "-m", "tip without ignored file"]);
    s.write("ignored", b"precious local copy");
    let fresh = s.open();
    let next = Operations::new(&fresh, &s.token);
    let newest = next.stashes().unwrap();
    assert!(next.stash_preview(branch(&newest[0], "candidate")).is_err());
    assert_eq!(
        fs::read(s.root.join("ignored")).unwrap(),
        b"precious local copy"
    );
    assert_eq!(s.open(), fresh);
}
