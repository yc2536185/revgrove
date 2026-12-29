//! All resets happen in newly initialized repositories below the fixture directory.
#[path = "sequence/fixture.rs"]
mod fixture;

use fixture::{FILE, Fixture};
use revgrove_git::{CancelToken, ErrorKind};
use revgrove_operations::{Operations, ResetMode};
use std::{fs, path::Path};

fn sample() -> (Fixture, String) {
    let s = Fixture::new();
    let target = s.oid("HEAD");
    s.commit("later\n", "later");
    (s, target)
}

#[test]
fn modes_preserve_a_recovery_branch_and_have_distinct_index_and_checkout_results() {
    for mode in [ResetMode::Soft, ResetMode::Mixed, ResetMode::Keep] {
        let (s, base) = sample();
        let head = s.oid("HEAD");
        let repo = s.open();
        let ops = Operations::new(&repo, &s.cancel);
        let plan = ops.reset_preview(&base, mode).unwrap();
        assert_eq!(plan.source(), head);
        assert_eq!(plan.branch(), "main");
        assert_eq!(plan.target(), base);
        assert_eq!(plan.mode(), mode);
        assert_eq!(plan.affected(), [Path::new(FILE)]);
        assert!(plan.summary().contains(plan.recovery_branch()));
        assert!(
            !s.run(&[
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/heads/{}", plan.recovery_branch())
            ])
            .status
            .success()
        );
        if mode == ResetMode::Keep {
            assert!(ops.reset_execute(&plan, "wrong").is_err());
            assert_eq!(s.oid("HEAD"), head);
            assert_eq!(s.git(&["branch", "--list", "revgrove/recovery/*"]), "");
        }
        ops.reset_execute(&plan, plan.confirmation().unwrap_or_default())
            .unwrap();
        assert_eq!(s.oid("HEAD"), base);
        assert_eq!(s.oid("ORIG_HEAD"), head);
        assert_eq!(s.oid(plan.recovery_branch()), head);
        assert_eq!(
            s.git(&["show", &format!(":{FILE}")]),
            if mode == ResetMode::Soft {
                "later"
            } else {
                "base"
            }
        );
        assert_eq!(
            fs::read_to_string(s.root.join(FILE)).unwrap(),
            if mode == ResetMode::Keep {
                "base\n"
            } else {
                "later\n"
            }
        );
        assert!(
            ops.reset_execute(&plan, plan.confirmation().unwrap_or_default())
                .is_err()
        );
    }
}

#[test]
fn staged_only_content_is_never_lost_and_soft_preserves_both_versions() {
    let (s, base) = sample();
    s.resolve("only staged\n");
    fs::write(s.root.join(FILE), "only on disk\n").unwrap();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    assert!(ops.reset_preview(&base, ResetMode::Mixed).is_err());
    assert!(ops.reset_preview(&base, ResetMode::Keep).is_err());
    let soft = ops.reset_preview(&base, ResetMode::Soft).unwrap();
    ops.reset_execute(&soft, "").unwrap();
    assert_eq!(s.git(&["show", &format!(":{FILE}")]), "only staged");
    assert_eq!(
        fs::read_to_string(s.root.join(FILE)).unwrap(),
        "only on disk\n"
    );
}

#[test]
fn mixed_accepts_an_index_copy_on_disk_and_rejects_a_later_edit() {
    let (s, base) = sample();
    s.resolve("worktree copy\n");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let old = ops.reset_preview(&base, ResetMode::Mixed).unwrap();
    s.resolve("different copy\n");
    assert!(ops.reset_execute(&old, "").is_err());
    assert_eq!(s.git(&["branch", "--list", "revgrove/recovery/*"]), "");
    let plan = ops.reset_preview(&base, ResetMode::Mixed).unwrap();
    ops.reset_execute(&plan, "").unwrap();
    assert_eq!(
        fs::read_to_string(s.root.join(FILE)).unwrap(),
        "different copy\n"
    );
    assert_eq!(s.git(&["show", &format!(":{FILE}")]), "base");
}

#[test]
fn external_edits_checkout_identity_and_existing_recovery_names_are_rechecked() {
    let (s, base) = sample();
    let head = s.oid("HEAD");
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
    let preview = ops.reset_preview(&base, ResetMode::Keep).unwrap();
    let other = repo.git().open(&sibling, &s.cancel).unwrap();
    assert!(
        Operations::new(&other, &s.cancel)
            .reset_execute(&preview, preview.confirmation().unwrap())
            .is_err()
    );
    let file = s.root.join(FILE);
    let moved = s.path("replaced");
    fs::rename(&file, &moved).unwrap();
    fs::write(&file, "later\n").unwrap();
    assert!(
        ops.reset_execute(&preview, preview.confirmation().unwrap())
            .is_err()
    );
    let preview = ops.reset_preview(&base, ResetMode::Keep).unwrap();
    fs::write(&file, "editor save\n").unwrap();
    assert!(
        ops.reset_execute(&preview, preview.confirmation().unwrap())
            .is_err()
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), "editor save\n");
    let preview = ops.reset_preview(&base, ResetMode::Soft).unwrap();
    s.git(&["branch", preview.recovery_branch(), &base]);
    assert!(ops.reset_execute(&preview, "").is_err());
    assert_eq!(s.oid(preview.recovery_branch()), base);
    assert_eq!(s.oid("HEAD"), head);
    assert_eq!(s.oid("sibling"), head);
}

#[test]
fn keep_rejects_ignored_obstructions_and_protected_files() {
    let s = Fixture::new();
    s.git(&["switch", "-q", "-c", "add"]);
    let target = {
        fs::write(s.root.join("ignored"), "tracked").unwrap();
        s.git(&["add", "ignored"]);
        s.git(&["commit", "-qm", "add"]);
        s.oid("HEAD")
    };
    s.git(&["switch", "-q", "main"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    fs::create_dir_all(repo.git_dir.join("info")).unwrap();
    fs::write(repo.git_dir.join("info/exclude"), "ignored\n").unwrap();
    let preview = ops.reset_preview(&target, ResetMode::Keep).unwrap();
    fs::write(s.root.join("ignored"), "local ignored data").unwrap();
    assert!(
        ops.reset_execute(&preview, preview.confirmation().unwrap())
            .is_err()
    );
    assert!(ops.reset_preview(&target, ResetMode::Keep).is_err());
    assert_eq!(
        fs::read_to_string(s.root.join("ignored")).unwrap(),
        "local ignored data"
    );

    let (s, base) = sample();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let file = s.root.join(FILE);
    let perm = fs::metadata(&file).unwrap().permissions();
    let mut readonly = perm.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&file, readonly).unwrap();
    let denied = ops.reset_preview(&base, ResetMode::Keep);
    fs::set_permissions(&file, perm).unwrap();
    assert!(denied.is_err());
    fs::hard_link(&file, s.path("also-here")).unwrap();
    assert!(ops.reset_preview(&base, ResetMode::Keep).is_err());
    assert_eq!(s.open().head, repo.head);
}

#[test]
fn invalid_revisions_pending_sequences_and_cancelled_work_do_not_write_refs() {
    let (s, base) = sample();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    for input in [
        "--hard",
        "HEAD~1",
        "main",
        &base[..9],
        &s.oid("HEAD^{tree}"),
        &s.oid("HEAD"),
    ] {
        assert!(ops.reset_preview(input, ResetMode::Soft).is_err());
    }
    let pending = ops.reset_preview(&base, ResetMode::Mixed).unwrap();
    let cancel = CancelToken::new();
    cancel.cancel();
    assert_eq!(
        Operations::new(&repo, &cancel)
            .reset_execute(&pending, "")
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    assert_eq!(s.git(&["branch", "--list", "revgrove/recovery/*"]), "");
    let s = Fixture::divergent();
    assert!(!s.run(&["merge", "--no-edit", "topic"]).status.success());
    let repo = s.open();
    assert!(
        Operations::new(&repo, &s.cancel)
            .reset_preview(&s.oid("topic"), ResetMode::Soft)
            .is_err()
    );
    assert!(repo.git_dir.join("MERGE_HEAD").is_file());
}

#[test]
fn a_reference_transaction_hook_cannot_overwrite_a_late_editor_save() {
    let (s, base) = sample();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let plan = ops.reset_preview(&base, ResetMode::Keep).unwrap();
    let hooks = repo.git_dir.join("hooks");
    fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("reference-transaction");
    fs::write(&hook,format!("#!/bin/sh\nif test \"$1\" = committed; then printf 'late editor save\\n' > './{FILE}'; fi\nexit 0\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let err = ops
        .reset_execute(&plan, plan.confirmation().unwrap())
        .unwrap_err();
    assert!(err.message.contains(plan.recovery_branch()), "{err:?}");
    assert_eq!(s.oid("HEAD"), plan.source());
    assert_eq!(s.oid(plan.recovery_branch()), plan.source());
    assert_eq!(
        fs::read_to_string(s.root.join(FILE)).unwrap(),
        "late editor save\n"
    );
}

#[test]
fn hidden_index_flags_and_external_orig_head_changes_are_refused() {
    let (s, base) = sample();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let plan = ops.reset_preview(&base, ResetMode::Soft).unwrap();
    fs::write(repo.git_dir.join("ORIG_HEAD"), format!("{base}\n")).unwrap();
    assert!(ops.reset_execute(&plan, "").is_err());
    assert_eq!(s.oid("ORIG_HEAD"), base);
    s.git(&["update-index", "--skip-worktree", "--", FILE]);
    fs::write(s.root.join(FILE), "locally hidden\n").unwrap();
    assert!(ops.reset_preview(&base, ResetMode::Keep).is_err());
    assert_eq!(s.git(&["branch", "--list", "revgrove/recovery/*"]), "");
    assert_eq!(
        fs::read_to_string(s.root.join(FILE)).unwrap(),
        "locally hidden\n"
    );
}

#[test]
fn target_filter_is_rejected_without_executing_the_smudge_program() {
    let s = Fixture::new();
    s.git(&["switch", "-q", "-c", "filtered"]);
    fs::write(
        s.root.join(".gitattributes"),
        "*.txt filter=fixture-check\n",
    )
    .unwrap();
    s.git(&["add", ".gitattributes"]);
    s.commit("other\n", "filtered");
    let target = s.oid("HEAD");
    s.git(&["switch", "-q", "main"]);
    s.git(&[
        "config",
        "filter.fixture-check.smudge",
        "echo invoked > .git/ran-filter; cat",
    ]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    assert!(ops.reset_preview(&target, ResetMode::Keep).is_err());
    assert!(!repo.git_dir.join("ran-filter").exists());
}

#[test]
fn detached_head_and_symbolic_recovery_ref_are_never_retargeted() {
    let (s, base) = sample();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let plan = ops.reset_preview(&base, ResetMode::Soft).unwrap();
    let alias = format!("refs/heads/{}", plan.recovery_branch());
    s.git(&["symbolic-ref", &alias, "refs/heads/would-be-created"]);
    assert!(ops.reset_execute(&plan, "").is_err());
    assert!(
        !s.run(&[
            "show-ref",
            "--verify",
            "--quiet",
            "refs/heads/would-be-created"
        ])
        .status
        .success()
    );
    s.git(&["switch", "-q", "--detach", "HEAD"]);
    let detached = s.open();
    assert!(
        Operations::new(&detached, &s.cancel)
            .reset_preview(&base, ResetMode::Soft)
            .is_err()
    );
    assert_eq!(s.open().head, repo.head);
}
