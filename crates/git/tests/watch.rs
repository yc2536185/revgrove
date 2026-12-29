use revgrove_git::watch::{Impact, Kind, Paths, Pending, normalize};
use std::path::Path;
use std::time::{Duration, Instant};

fn layouts() -> (Paths, Paths) {
    let main = normalize(Path::new("repo"));
    let common = main.join(".git");
    (
        Paths {
            root: main,
            git: common.clone(),
            common: common.clone(),
            bare: false,
        },
        Paths {
            root: "linked".into(),
            git: common.join("worktrees/feature"),
            common,
            bare: false,
        },
    )
}

#[test]
fn index_and_head_belong_to_one_checkout_while_refs_are_shared() {
    use Impact::*;
    let (main, linked) = layouts();
    let cases = [
        ("repo/source.rs", Some(Status), None),
        ("repo/Cargo.lock", Some(Status), None),
        ("linked/临时 文件.txt", None, Some(Status)),
        ("linked/.git", None, Some(Full)),
        ("repo/.git/index", Some(Status), None),
        ("repo/.git/worktrees/feature/index", None, Some(Status)),
        (
            "repo/.git/worktrees/feature/HEAD",
            Some(Topology),
            Some(Full),
        ),
        ("repo/.git/HEAD", Some(Full), Some(Topology)),
        (
            "repo/.git/worktrees/feature/locked",
            Some(Topology),
            Some(Topology),
        ),
        (
            "repo/.git/worktrees/feature/config.worktree",
            None,
            Some(Full),
        ),
        ("repo/.git/packed-refs", Some(Full), Some(Full)),
        ("repo/.git/refs/heads/topic", Some(Full), Some(Full)),
        ("repo/.git/refs/tags/release", Some(Full), Some(Full)),
        ("repo/.git/reftable/tables.list", Some(Full), Some(Full)),
        ("repo/.git/reftable/new.ref", Some(Full), Some(Full)),
        ("repo/.git/config", Some(Full), Some(Full)),
        ("repo/.git/info/exclude", Some(Status), Some(Status)),
        ("repo/.git/modules/dep/HEAD", Some(Status), Some(Status)),
        ("repo/.git/modules/dep/index", Some(Status), Some(Status)),
        ("repo/.git/modules/dep/objects/pack/tmp", None, None),
        ("repo/.git/modules/dep/logs/HEAD", None, None),
        ("repo/.git/worktrees/feature/MERGE_HEAD", None, Some(Full)),
        ("repo/.git/refs/bisect/bad", Some(Full), None),
        ("other/.git/refs/heads/main", None, None),
    ];
    for (path, host, side) in cases {
        let name = normalize(Path::new(path));
        assert_eq!(main.classify(&name, Kind::Modify), host, "host {path}");
        assert_eq!(linked.classify(&name, Kind::Modify), side, "linked {path}");
    }
}

#[test]
fn directory_metadata_and_git_scratch_files_are_not_history_changes() {
    let (main, linked) = layouts();
    for path in [
        "",
        "worktrees",
        "worktrees/feature",
        "objects",
        "objects/aa/tmp_obj",
        "refs",
        "refs/heads",
        "logs/HEAD",
        "COMMIT_EDITMSG",
        "lfs/tmp/x",
        "index.lock",
        "worktrees/feature/index.lock",
        "refs/heads/main.lock",
        "reftable/tables.list.lock",
        "reftable/.tmp-hash",
        "packed-refs.lock",
    ] {
        let path = normalize(&main.common.join(path));
        assert_eq!(main.classify(&path, Kind::Modify), None, "{path:?}");
        assert_eq!(linked.classify(&path, Kind::Modify), None, "{path:?}");
    }
    assert_eq!(
        main.classify(&main.common, Kind::Presence),
        Some(Impact::Full)
    );
    assert_eq!(
        main.classify(&linked.git, Kind::Presence),
        Some(Impact::Topology)
    );
    assert_eq!(
        linked.classify(&linked.git, Kind::Presence),
        Some(Impact::Full)
    );
}

#[test]
fn submodule_paths_feed_both_the_submodule_and_superproject() {
    let (main, _) = layouts();
    let admin = main.common.join("modules/child");
    let child = Paths {
        root: main.root.join("child"),
        git: admin.clone(),
        common: admin.clone(),
        bare: false,
    };
    let name = normalize(&admin.join("refs/heads/main"));
    assert_eq!(main.classify(&name, Kind::Modify), Some(Impact::Status));
    assert_eq!(child.classify(&name, Kind::Modify), Some(Impact::Full));
}

#[test]
fn bursts_merge_scopes_without_starving_the_refresh_timer() {
    let start = Instant::now();
    let mut pending = Pending::new(Impact::Topology, start);
    pending.merge(Pending::new(
        Impact::Status,
        start + Duration::from_millis(120),
    ));
    assert_eq!(pending.impact, Impact::StatusAndTopology);
    assert!(!pending.due(start + Duration::from_millis(419)));
    assert!(pending.due(start + Duration::from_millis(420)));
    for event in 1..=10_000 {
        pending.merge(Pending::new(
            Impact::Status,
            start + Duration::from_micros(event * 125),
        ));
    }
    assert!(pending.due(start + Duration::from_millis(1250)));
    pending.merge(Pending::new(Impact::Full, start));
    assert_eq!(pending.impact, Impact::Full);
    assert_eq!(pending.first, start);
    assert_eq!(pending.last, start + Duration::from_millis(1250));
}

#[cfg(windows)]
#[test]
fn drive_unc_and_verbatim_spelling_share_a_path_key() {
    assert_eq!(
        normalize(Path::new(r"\\?\C:\Work\Repo\.git\HEAD")),
        normalize(Path::new("c:/work/repo/.GIT/head"))
    );
    assert_eq!(
        normalize(Path::new(r"\\?\UNC\Server\sHaRe\PRJ")),
        normalize(Path::new(r"\\server\share\prj"))
    );
}
