use super::{Operations, Sandbox, delete, fs};

fn diverged(s: &Sandbox) -> (String, String) {
    s.seed("file", b"base");
    s.git(&["switch", "-q", "-c", "team/original"]);
    s.seed("file", b"retained");
    let oid = s.open().head.unwrap();
    let name = format!("head-{}", &oid[..12]);
    s.git(&["branch", "--no-track", "--", &name, &oid]);
    s.git(&["switch", "-q", "main"]);
    s.seed("file", b"current");
    (name, oid)
}

#[test]
fn duplicate_graph_tip_is_removable_even_when_the_keeper_is_checked_out_elsewhere() {
    let s = Sandbox::new();
    let (name, oid) = diverged(&s);
    let other = s.base.join("linked");
    s.git(&[
        "worktree",
        "add",
        "-q",
        "--",
        other.to_str().unwrap(),
        "team/original",
    ]);
    s.write("file", b"uncommitted");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let plan = ops.reference_preview(delete(&name)).unwrap();
    assert!(plan.summary().contains("team/original") && plan.summary().contains(&oid));
    ops.reference_execute(&plan).unwrap();
    assert!(s.git(&["branch", "--list", &name]).is_empty());
    assert_eq!(
        s.git(&["rev-parse", "team/original"]),
        format!("{oid}\n").as_bytes()
    );
    assert_eq!(fs::read(other.join("file")).unwrap(), b"retained");
    assert_eq!(fs::read(s.root.join("file")).unwrap(), b"uncommitted");
    assert_eq!(s.open(), repo);
    assert!(!repo.git_dir.join("HEAD.lock").exists());
    assert!(ops.reference_execute(&plan).is_err());
}

#[test]
fn one_selection_is_bound_to_its_tip_and_multi_delete_never_removes_the_keeper() {
    let s = Sandbox::new();
    let (name, oid) = diverged(&s);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let target = (name.clone(), oid.clone());
    assert!(
        ops.delete_branches_preview(&[target.clone(), ("team/original".into(), oid.clone())])
            .is_err()
    );
    let plan = ops
        .delete_branches_preview(std::slice::from_ref(&target))
        .unwrap();
    assert!(plan.summary().contains("team/original"));
    s.git(&["update-ref", &format!("refs/heads/{name}"), "HEAD"]);
    assert!(ops.delete_branches_execute(&plan).is_err());
    assert!(
        ops.delete_branches_preview(std::slice::from_ref(&target))
            .is_err()
    );
    s.git(&["update-ref", &format!("refs/heads/{name}"), &oid]);
    let fresh = ops.delete_branches_preview(&[target]).unwrap();
    ops.delete_branches_execute(&fresh).unwrap();
    assert!(s.git(&["branch", "--list", &name]).is_empty());
    assert_eq!(s.open(), repo);
}

#[test]
fn moved_keeper_alias_or_late_occupancy_invalidates_the_preview() {
    let s = Sandbox::new();
    let (name, oid) = diverged(&s);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let plan = ops.reference_preview(delete(&name)).unwrap();
    s.git(&["update-ref", "refs/heads/team/original", "HEAD"]);
    s.git(&[
        "symbolic-ref",
        "refs/heads/alias",
        &format!("refs/heads/{name}"),
    ]);
    s.git(&["tag", "not-a-local-branch", &oid]);
    assert!(ops.reference_execute(&plan).is_err());
    assert!(ops.reference_preview(delete(&name)).is_err());
    s.git(&["symbolic-ref", "--delete", "refs/heads/alias"]);
    s.git(&["update-ref", "refs/heads/team/original", &oid]);
    let plan = ops.reference_preview(delete(&name)).unwrap();
    let path = s.base.join("late");
    s.git(&["worktree", "add", "-q", "--", path.to_str().unwrap(), &name]);
    assert!(ops.reference_execute(&plan).is_err());
    assert!(ops.reference_preview(delete(&name)).is_err());
    assert_eq!(s.git(&["rev-parse", &name]), format!("{oid}\n").as_bytes());
    assert_eq!(s.open(), repo);
}

#[test]
fn a_copied_registration_never_takes_a_head_lock_in_the_source_repository() {
    let s = Sandbox::new();
    let (name, oid) = diverged(&s);
    let outside = Sandbox::new();
    outside.seed("unrelated", b"untouched");
    let source = outside.open();
    let unrelated_lock = source.git_dir.join("HEAD.lock");
    fs::write(&unrelated_lock, b"other transaction").unwrap();
    let linked = s.base.join("linked");
    s.git(&[
        "worktree",
        "add",
        "-q",
        "--",
        linked.to_str().unwrap(),
        "team/original",
    ]);
    let repo = s.open();
    let admin = repo.common_dir.join("worktrees/linked");
    let back_pointer = format!("{}\n", source.git_dir.display());
    fs::write(admin.join("gitdir"), &back_pointer).unwrap();
    let ops = Operations::new(&repo, &s.token);
    let plan = ops.reference_preview(delete(&name)).unwrap();
    fs::write(admin.join("HEAD.lock"), b"in use").unwrap();
    assert!(ops.reference_execute(&plan).is_err());
    assert_eq!(fs::read(admin.join("HEAD.lock")).unwrap(), b"in use");
    assert_eq!(s.git(&["rev-parse", &name]), format!("{oid}\n").as_bytes());
    fs::remove_file(admin.join("HEAD.lock")).unwrap();
    let clean = ops.reference_preview(delete(&name)).unwrap();
    ops.reference_execute(&clean).unwrap();
    assert_eq!(fs::read(&unrelated_lock).unwrap(), b"other transaction");
    assert_eq!(
        fs::read_to_string(admin.join("gitdir")).unwrap(),
        back_pointer
    );
    assert_eq!(outside.open(), source);
    assert_eq!(s.open(), repo);
}

#[test]
fn a_symbolic_dependent_or_an_active_reference_hook_blocks_duplicate_cleanup() {
    let s = Sandbox::new();
    let (name, oid) = diverged(&s);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let plan = ops.reference_preview(delete(&name)).unwrap();
    s.git(&[
        "symbolic-ref",
        "refs/heads/alias",
        &format!("refs/heads/{name}"),
    ]);
    assert!(ops.reference_preview(delete(&name)).is_err());
    assert!(ops.reference_execute(&plan).is_err());
    s.git(&["symbolic-ref", "--delete", "refs/heads/alias"]);
    let hooks = repo.git_dir.join("no-hooks");
    fs::create_dir_all(&hooks).unwrap();
    fs::write(hooks.join("reference-transaction"), b"#!/bin/sh\nexit 0\n").unwrap();
    assert!(ops.reference_preview(delete(&name)).is_err());
    assert!(ops.reference_execute(&plan).is_err());
    assert_eq!(s.git(&["rev-parse", &name]), format!("{oid}\n").as_bytes());
}

#[test]
fn neither_ordinary_unmerged_branches_nor_configured_graph_branches_are_disposable() {
    let s = Sandbox::new();
    let (name, oid) = diverged(&s);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    assert!(ops.reference_preview(delete("team/original")).is_err());
    let plan = ops.reference_preview(delete(&name)).unwrap();
    s.git(&["config", &format!("branch.{name}.description"), "keep this"]);
    assert!(ops.reference_execute(&plan).is_err());
    assert!(ops.reference_preview(delete(&name)).is_err());
    assert_eq!(s.git(&["rev-parse", &name]), format!("{oid}\n").as_bytes());
    s.git(&["switch", "-q", &name]);
    assert!(
        Operations::new(&s.open(), &s.token)
            .reference_preview(delete(&name))
            .is_err()
    );
}
