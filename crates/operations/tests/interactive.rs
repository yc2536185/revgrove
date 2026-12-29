//! Only isolated fixtures. The original checkout must not acquire objects,
//! refs, rebase files or updated index bytes during a trial.
#[path = "sequence/fixture.rs"]
mod fixture;
use fixture::{FILE, Fixture};
use revgrove_operations::{
    Operations,
    interactive::{Edit, Step},
};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn topic(n: usize) -> (Fixture, String) {
    let s = Fixture::new();
    let base = s.oid("HEAD");
    for i in 1..=n {
        let name = format!("文件 {i}.txt");
        fs::write(s.root.join(&name), format!("content {i}\n")).unwrap();
        s.git(&["add", "--", &name]);
        s.git(&[
            "commit",
            "-qm",
            &format!("subject {i}"),
            &format!("--author=Author {i} <test{i}@example.invalid>"),
        ]);
    }
    (s, base)
}

fn objects(root: &Path) -> Vec<PathBuf> {
    let mut ids = Vec::new();
    for dir in fs::read_dir(root.join(".git/objects")).unwrap() {
        let path = dir.unwrap().path();
        if path.is_dir() {
            ids.extend(fs::read_dir(path).unwrap().map(|e| e.unwrap().path()));
        }
    }
    ids.sort();
    ids
}

#[test]
fn ordered_reword_squash_fixup_drop_preserve_authors_and_apply_only_after_confirmation() {
    let (s, base) = topic(5);
    s.git(&["tag", "published"]);
    s.git(&[
        "config",
        "sequence.editor",
        "echo unsafe > .git/sequence-ran",
    ]);
    s.git(&["config", "core.editor", "echo unsafe > .git/editor-ran"]);
    let sibling = s.path("sibling");
    s.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "other",
        sibling.to_str().unwrap(),
        "HEAD",
    ]);
    fs::write(sibling.join(FILE), "other unsaved\n").unwrap();
    let old = s.oid("HEAD");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let range = ops.interactive_range(&base).unwrap();
    assert_eq!(range.commits().len(), 5);
    assert_eq!(range.commits()[0].message, "subject 1\n");
    let mut steps = range.steps();
    steps.swap(0, 1);
    steps[0].edit = Edit::Reword("改说明\n\nexec echo text-only > .git/not-a-command".into());
    steps[1].edit = Edit::Squash;
    steps[2].edit = Edit::Fixup;
    steps[3].edit = Edit::Drop;
    let index = fs::read(repo.git_dir.join("index")).unwrap();
    let refs = s.git(&["show-ref"]);
    let before = objects(&s.root);
    let plan = ops.interactive_preview(&range, &steps).unwrap();
    assert_eq!(plan.outputs().len(), 2);
    assert_eq!(plan.outputs()[0].author, "Author 2");
    assert_eq!(plan.outputs()[0].originals.len(), 3);
    assert_eq!(
        plan.outputs()[0].message,
        "改说明\n\nexec echo text-only > .git/not-a-command\n\nsubject 1\n"
    );
    assert!(plan.summary().contains("明确删除 1"));
    assert!(plan.summary().contains("分叉"));
    assert!(plan.confirmation().starts_with("DROP 1 "));
    assert_eq!(plan.affected(), [Path::new("文件 4.txt")]);
    assert_eq!(s.oid("HEAD"), old);
    assert_eq!(s.git(&["show-ref"]), refs);
    assert_eq!(fs::read(repo.git_dir.join("index")).unwrap(), index);
    assert_eq!(objects(&s.root), before);
    assert!(!s.run(&["cat-file", "-e", plan.target()]).status.success());
    assert!(
        ops.interactive_execute(&plan, &plan.target()[..10])
            .is_err()
    );
    assert_eq!(s.git(&["show-ref"]), refs);
    ops.interactive_execute(&plan, plan.confirmation()).unwrap();
    assert_eq!(s.oid("HEAD"), plan.target());
    assert_eq!(s.oid("HEAD^"), plan.outputs()[0].id);
    assert_eq!(s.oid("HEAD~2"), base);
    assert_eq!(s.git(&["show", "-s", "--format=%an", "HEAD^"]), "Author 2");
    assert_eq!(
        s.git(&["show", "-s", "--format=%B", "HEAD^"]),
        plan.outputs()[0].message.trim_end()
    );
    assert_eq!(s.oid(plan.recovery_branch()), old);
    assert_eq!(s.oid("other"), old);
    assert_eq!(s.oid("published"), old);
    assert_eq!(
        fs::read_to_string(sibling.join(FILE)).unwrap(),
        "other unsaved\n"
    );
    assert!(!s.root.join("文件 4.txt").exists());
    for i in [1, 2, 3, 5] {
        assert!(s.root.join(format!("文件 {i}.txt")).is_file());
    }
    for marker in [
        "sequence-ran",
        "editor-ran",
        "not-a-command",
        "rebase-merge",
        "rebase-apply",
    ] {
        assert!(!repo.git_dir.join(marker).exists());
    }
    assert_eq!(s.git(&["status", "--porcelain"]), "");
    assert!(ops.interactive_execute(&plan, plan.confirmation()).is_err());
}

#[test]
fn conflict_during_trial_leaves_no_objects_and_can_be_fixed_in_the_plan() {
    let s = Fixture::new();
    let base = s.oid("HEAD");
    s.commit("first revision\n", "first");
    s.commit("second revision\n", "second");
    let before = objects(&s.root);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let range = ops.interactive_range(&base).unwrap();
    let mut steps = range.steps();
    steps.swap(0, 1);
    let error = ops.interactive_preview(&range, &steps).unwrap_err();
    assert!(
        error.message.contains("第 1 步") && error.message.contains("冲突"),
        "{error:?}"
    );
    assert_eq!(objects(&s.root), before);
    assert_eq!(s.open(), repo);
    assert_eq!(s.git(&["status", "--porcelain"]), "");
    assert!(
        s.git(&["branch", "--list", "revgrove/recovery/*"])
            .is_empty()
    );
    assert!(!repo.git_dir.join("rebase-merge").exists());
    steps.swap(0, 1);
    steps[1].edit = Edit::Reword("repaired".into());
    let plan = ops.interactive_preview(&range, &steps).unwrap();
    assert!(plan.affected().is_empty());
    ops.interactive_execute(&plan, plan.confirmation()).unwrap();
    assert_eq!(s.git(&["log", "-1", "--format=%s"]), "repaired");
}

#[test]
fn malformed_or_implicit_removals_and_non_linear_ranges_are_rejected() {
    let (s, base) = topic(2);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let range = ops.interactive_range(&base).unwrap();
    let steps = range.steps();
    assert!(ops.interactive_preview(&range, &steps).is_err());
    assert!(ops.interactive_preview(&range, &steps[..1]).is_err());
    assert!(
        ops.interactive_preview(&range, &[steps[1].clone(), steps[1].clone()])
            .is_err()
    );
    let wrong = Step {
        id: "--exec".into(),
        edit: Edit::Pick,
    };
    assert!(
        ops.interactive_preview(&range, &[steps[0].clone(), wrong])
            .is_err()
    );
    for edit in [
        Edit::Drop,
        Edit::Squash,
        Edit::Fixup,
        Edit::Reword(" \n ".into()),
    ] {
        let mut changed = steps.clone();
        changed[0].edit = Edit::Drop;
        changed[1].edit = edit;
        assert!(ops.interactive_preview(&range, &changed).is_err());
    }
    assert!(ops.interactive_range("--all").is_err());
    let s = Fixture::divergent();
    let root = s.oid("HEAD^");
    s.git(&["merge", "-s", "ours", "--no-edit", "topic"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    assert!(
        ops.interactive_range(&root)
            .unwrap_err()
            .message
            .contains("直线")
    );
}

#[test]
fn existing_empty_commits_are_preserved_and_explicit_tail_drop_can_reuse_an_old_id() {
    let (s, base) = topic(1);
    s.git(&["commit", "--allow-empty", "-qm", "empty checkpoint"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let range = ops.interactive_range(&base).unwrap();
    assert!(range.commits()[1].empty);
    let mut steps = range.steps();
    steps[0].edit = Edit::Reword("changed subject".into());
    let plan = ops.interactive_preview(&range, &steps).unwrap();
    assert!(plan.outputs()[1].empty);
    assert!(plan.summary().contains("空提交 1"));
    ops.interactive_execute(&plan, plan.confirmation()).unwrap();
    assert_eq!(s.oid("HEAD^{tree}"), s.oid("HEAD^^{tree}"));
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let range = ops.interactive_range(&base).unwrap();
    let mut steps = range.steps();
    steps[1].edit = Edit::Drop;
    let plan = ops.interactive_preview(&range, &steps).unwrap();
    assert_eq!(plan.target(), s.oid("HEAD^"));
    ops.interactive_execute(&plan, plan.confirmation()).unwrap();
    assert_eq!(s.oid("HEAD"), plan.target());
}

#[test]
fn late_changes_signing_and_hooks_are_blocked_before_source_writes() {
    let (s, base) = topic(2);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let range = ops.interactive_range(&base).unwrap();
    let mut steps = range.steps();
    steps[1].edit = Edit::Reword("new".into());
    let before = objects(&s.root);
    let plan = ops.interactive_preview(&range, &steps).unwrap();
    fs::write(s.root.join(FILE), "incoming editor change").unwrap();
    assert!(ops.interactive_execute(&plan, plan.confirmation()).is_err());
    assert_eq!(
        fs::read_to_string(s.root.join(FILE)).unwrap(),
        "incoming editor change"
    );
    assert_eq!(objects(&s.root), before);
    fs::write(s.root.join(FILE), "base\n").unwrap();
    s.git(&["config", "commit.gpgsign", "true"]);
    assert!(
        ops.interactive_preview(&range, &steps)
            .unwrap_err()
            .message
            .contains("签名")
    );
    s.git(&["config", "commit.gpgsign", "false"]);
    let dir = s.path("hooks");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("pre-rebase"),
        "#!/bin/sh\necho unsafe >.git/hook-ran\n",
    )
    .unwrap();
    s.git(&["config", "core.hooksPath", dir.to_str().unwrap()]);
    let error = ops.interactive_preview(&range, &steps).unwrap_err();
    assert!(error.message.contains("pre-rebase"), "{error:?}");
    assert!(!repo.git_dir.join("hook-ran").exists());
    assert!(
        s.git(&["branch", "--list", "revgrove/recovery/*"])
            .is_empty()
    );
    assert_eq!(s.open(), repo);
}

#[test]
fn signature_headers_are_reported_and_never_removed_implicitly() {
    let s = Fixture::new();
    let base = s.oid("HEAD");
    // A placeholder header exercises the policy check without a real signer.
    // The UI warns on signature metadata, not on cryptographic validity.
    let body = format!(
        "tree {}\nparent {base}\nauthor Test <test@example.invalid> 1700000000 +0000\ncommitter Test <test@example.invalid> 1700000000 +0000\ngpgsig test-metadata-only\n\nprotected\n",
        s.oid("HEAD^{tree}")
    );
    let raw = s.path("header.txt");
    fs::write(&raw, body).unwrap();
    let protected = s.git(&["hash-object", "-t", "commit", "-w", raw.to_str().unwrap()]);
    s.git(&["update-ref", "refs/heads/main", &protected, &base]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let range = ops.interactive_range(&base).unwrap();
    assert!(range.commits()[0].signed);
    let mut steps = range.steps();
    steps[0].edit = Edit::Reword("cannot remove signature".into());
    let error = ops.interactive_preview(&range, &steps).unwrap_err();
    assert!(error.message.contains("签名"), "{error:?}");
    assert_eq!(s.oid("HEAD"), protected);
    assert!(
        s.git(&["branch", "--list", "revgrove/recovery/*"])
            .is_empty()
    );
}

#[test]
fn staged_edits_after_preview_and_a_different_checkout_invalidate_rewrite() {
    let (s, base) = topic(2);
    let sibling = s.path("other");
    s.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "sibling",
        sibling.to_str().unwrap(),
        "HEAD",
    ]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let range = ops.interactive_range(&base).unwrap();
    let mut steps = range.steps();
    steps[1].edit = Edit::Reword("approved".into());
    let preview = ops.interactive_preview(&range, &steps).unwrap();
    let other = repo.git().open(&sibling, &s.cancel).unwrap();
    assert!(
        Operations::new(&other, &s.cancel)
            .interactive_execute(&preview, preview.confirmation())
            .is_err()
    );
    s.resolve("staged later\n");
    let index = fs::read(repo.git_dir.join("index")).unwrap();
    assert!(
        ops.interactive_execute(&preview, preview.confirmation())
            .is_err()
    );
    assert_eq!(fs::read(repo.git_dir.join("index")).unwrap(), index);
    assert_eq!(s.open(), repo);
    assert_eq!(s.git(&["show", &format!(":{FILE}")]), "staged later");
    assert!(
        s.git(&["branch", "--list", "revgrove/recovery/*"])
            .is_empty()
    );
}

#[test]
fn dropping_an_intermediate_change_cannot_silently_create_an_empty_replay() {
    let s = Fixture::new();
    let base = s.oid("HEAD");
    s.commit("intermediate\n", "change");
    s.commit("base\n", "restore original");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let range = ops.interactive_range(&base).unwrap();
    let mut steps = range.steps();
    steps[0].edit = Edit::Drop;
    let err = ops.interactive_preview(&range, &steps).unwrap_err();
    assert!(err.message.contains("不再产生修改"), "{err:?}");
    assert_eq!(s.open(), repo);
}
