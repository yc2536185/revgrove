use super::{CancelToken, ErrorKind, Git, Operations, Sandbox, fs};
use revgrove_git::GraphCache;

fn fixture() -> Sandbox {
    let s = Sandbox::new();
    s.seed("file", b"one");
    s.git(&["branch", "revgrove/recovery/test"]);
    s.seed("file", b"two");
    s.git(&["tag", "-a", "-m", "tag", "release/中文", "HEAD~1"]);
    s.git(&["tag", "blob", "HEAD:file"]);
    s
}

#[test]
fn private_build_preserves_recovery_refs_reflogs_unreachable_objects_and_dirty_files() {
    let s = fixture();
    s.write("lost", b"orphan");
    let id = String::from_utf8(s.git(&["hash-object", "-w", "lost"])).unwrap();
    s.write("file", b"staged");
    s.git(&["add", "--", "file"]);
    s.write("file", b"more work");
    s.write(".gitignore", b"ignored\n");
    s.write("ignored", b"local");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let target = repo.common_dir.join("objects/info/commit-graph");
    let before = repo.object_report(&s.token).unwrap();
    assert_eq!(before.graph, GraphCache::Missing);
    assert!(before.counts.loose >= 8 && before.blocked.is_none());
    let refs = s.git(&["for-each-ref"]);
    let logs = s.git(&["reflog", "show", "--all"]);
    let index = fs::read(repo.git_dir.join("index")).unwrap();
    let plan = ops.commit_graph_preview(&before).unwrap();
    assert!(plan.summary().contains("不删除对象"));
    assert!(!target.exists());
    let result = ops.commit_graph_execute(&plan).unwrap();
    assert!(result.contains("通过验证"));
    s.git(&["commit-graph", "verify", "--no-progress"]);
    let after = repo.object_report(&s.token).unwrap();
    assert_eq!(before.counts, after.counts);
    assert!(matches!(after.graph,GraphCache::Verified(n) if n>0));
    assert!(after.blocked.is_some());
    let graph = fs::read(&target).unwrap();
    assert!(ops.commit_graph_execute(&plan).is_err());
    assert_eq!(fs::read(&target).unwrap(), graph);
    assert!(!target.with_extension("lock").exists());
    assert_eq!(s.git(&["for-each-ref"]), refs);
    assert_eq!(s.git(&["reflog", "show", "--all"]), logs);
    assert_eq!(s.git(&["cat-file", "blob", id.trim()]), b"orphan");
    assert_eq!(fs::read(repo.git_dir.join("index")).unwrap(), index);
    assert_eq!(s.index("file"), b"staged");
    assert_eq!(fs::read(s.root.join("file")).unwrap(), b"more work");
    assert_eq!(fs::read(s.root.join("ignored")).unwrap(), b"local");
}

#[test]
fn stale_refs_object_changes_and_a_replaced_info_directory_stop_publication() {
    let s = fixture();
    let repo = s.open();
    let info = repo.common_dir.join("objects/info");
    let ops = Operations::new(&repo, &s.token);
    let plan = || {
        ops.commit_graph_preview(&repo.object_report(&s.token).unwrap())
            .unwrap()
    };
    let first = plan();
    s.git(&["branch", "late", "HEAD~1"]);
    assert!(ops.commit_graph_execute(&first).is_err());
    let next = plan();
    s.write("new", b"late");
    s.git(&["hash-object", "-w", "new"]);
    assert!(ops.commit_graph_execute(&next).is_err());
    let last = plan();
    fs::rename(&info, s.base.join("saved-info")).unwrap();
    fs::create_dir(&info).unwrap();
    assert!(ops.commit_graph_execute(&last).is_err());
    assert!(!info.join("commit-graph").exists());
    assert!(!info.join("commit-graph.lock").exists());
    assert!(!s.base.join("saved-info/commit-graph").exists());
}

#[test]
fn cancellation_and_a_late_lock_or_cache_never_remove_other_files() {
    let s = fixture();
    let repo = s.open();
    let info = repo.common_dir.join("objects/info");
    let ops = Operations::new(&repo, &s.token);
    let plan = ops
        .commit_graph_preview(&repo.object_report(&s.token).unwrap())
        .unwrap();
    let cancelled = CancelToken::new();
    cancelled.cancel();
    assert_eq!(
        Operations::new(&repo, &cancelled)
            .commit_graph_execute(&plan)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    assert!(!info.join("commit-graph").exists());
    fs::write(info.join("commit-graph.lock"), b"mine").unwrap();
    assert!(ops.commit_graph_execute(&plan).is_err());
    assert_eq!(fs::read(info.join("commit-graph.lock")).unwrap(), b"mine");
    fs::write(info.join("commit-graph"), b"broken").unwrap();
    let after = repo.object_report(&s.token).unwrap();
    assert_eq!(after.graph, GraphCache::Invalid);
    assert!(ops.commit_graph_execute(&plan).is_err());
    assert_eq!(fs::read(info.join("commit-graph")).unwrap(), b"broken");
}

#[test]
fn shallow_alternate_replacement_partial_and_maintenance_states_are_protected() {
    let s = fixture();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let guard = || {
        let report = repo.object_report(&s.token).unwrap();
        assert!(report.blocked.is_some());
        assert!(ops.commit_graph_preview(&report).is_err());
    };
    s.git(&["config", "core.commitGraph", "false"]);
    guard();
    s.git(&["config", "--unset", "core.commitGraph"]);
    s.git(&["config", "remote.test.promisor", "true"]);
    guard();
    s.git(&["config", "--unset", "remote.test.promisor"]);
    s.git(&["update-ref", "refs/replace/example", "HEAD~1"]);
    guard();
    s.git(&["update-ref", "-d", "refs/replace/example"]);
    for (marker, contents) in [
        ("shallow", s.git(&["rev-parse", "HEAD~1"])),
        ("gc.pid", b"busy".to_vec()),
        ("maintenance.lock", b"busy".to_vec()),
    ] {
        let path = repo.common_dir.join(marker);
        fs::write(&path, &contents).unwrap();
        guard();
        assert_eq!(fs::read(&path).unwrap(), contents);
        fs::remove_file(&path).unwrap();
    }
    let info = repo.common_dir.join("objects/info");
    fs::create_dir(info.join("commit-graphs")).unwrap();
    assert_eq!(
        repo.object_report(&s.token).unwrap().graph,
        GraphCache::Split
    );
    guard();
    fs::write(info.join("alternates"), b"fake-private-path").unwrap();
    let err = repo.object_report(&s.token).unwrap_err();
    assert!(!err.message.contains("fake-private-path"));
    assert!(!info.join("commit-graph").exists());
}

#[test]
fn hard_linked_untrusted_cache_and_unknown_objects_are_not_cleaned() {
    let s = fixture();
    let repo = s.open();
    s.write(".git/objects/pack/unknown-file", b"unknown");
    let report = repo.object_report(&s.token).unwrap();
    assert!(report.blocked.is_some() && report.counts.garbage >= 1);
    let other = s.base.join("preserve-me");
    fs::write(&other, b"owned elsewhere").unwrap();
    fs::hard_link(&other, repo.common_dir.join("objects/info/commit-graph")).unwrap();
    let report = repo.object_report(&s.token).unwrap();
    assert_eq!(report.graph, GraphCache::Invalid);
    assert!(
        Operations::new(&repo, &s.token)
            .commit_graph_preview(&report)
            .is_err()
    );
    assert_eq!(fs::read(other).unwrap(), b"owned elsewhere");
    assert_eq!(
        fs::read(repo.common_dir.join("objects/pack/unknown-file")).unwrap(),
        b"unknown"
    );
}

#[test]
fn linked_checkout_uses_the_common_store_even_for_packed_commits() {
    let s = fixture();
    let linked = s.base.join("linked");
    s.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "linked",
        linked.to_str().unwrap(),
        "HEAD~1",
    ]);
    // No deletion flag. Both loose objects and their packed copies stay.
    s.git(&["repack", "-n", "-q"]);
    let repo = Git::default().open(&linked, &s.token).unwrap();
    assert_ne!(repo.git_dir, repo.common_dir);
    let ops = Operations::new(&repo, &s.token);
    let before = repo.object_report(&s.token).unwrap();
    assert!(before.counts.packed >= 6 && before.counts.packs > 0 && before.counts.also_packed > 0);
    let plan = ops.commit_graph_preview(&before).unwrap();
    let other = s.open();
    assert!(
        Operations::new(&other, &s.token)
            .commit_graph_execute(&plan)
            .is_err()
    );
    ops.commit_graph_execute(&plan).unwrap();
    let after = other.object_report(&s.token).unwrap();
    assert_eq!(after.counts, before.counts);
    assert!(matches!(after.graph, GraphCache::Verified(_)));
    assert!(!repo.git_dir.join("objects").exists());
    assert_eq!(fs::read(linked.join("file")).unwrap(), b"one");
    assert_eq!(fs::read(s.root.join("file")).unwrap(), b"two");
}

#[test]
fn unborn_repository_allows_statistics_only() {
    let s = Sandbox::new();
    let repo = s.open();
    let report = repo.object_report(&s.token).unwrap();
    assert_eq!(report.counts.loose, 0);
    assert!(report.blocked.is_some());
    assert!(
        Operations::new(&repo, &s.token)
            .commit_graph_preview(&report)
            .is_err()
    );
}
