use super::{CancelToken, Git, Operations, Sandbox, fs};
use revgrove_operations::gitflow::{FlowAction as Action, FlowConfig, FlowKind as Kind};

fn baseline(s: &Sandbox) -> FlowConfig {
    s.seed("tracked", b"base");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let state = ops.gitflow_state().unwrap();
    assert!(!state.initialized);
    let config = FlowConfig {
        version_tag: "v".into(),
        ..FlowConfig::default()
    };
    let plan = ops
        .gitflow_preview(&state, Action::Configure(config.clone()))
        .unwrap();
    assert!(plan.summary().contains("新建开发分支 develop"));
    assert!(s.git(&["branch", "--list", "develop"]).is_empty());
    ops.gitflow_execute(&plan).unwrap();
    assert_eq!(ops.gitflow_state().unwrap().config, config);
    assert_eq!(s.open(), repo);
    assert_eq!(
        s.git(&["rev-parse", "refs/heads/main"]),
        s.git(&["rev-parse", "refs/heads/develop"])
    );
    config
}
fn start(kind: Kind, name: &str) -> Action {
    Action::Start {
        kind,
        name: name.into(),
        base: String::new(),
    }
}
fn apply(s: &Sandbox, action: Action) {
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let state = ops.gitflow_state().unwrap();
    let plan = ops.gitflow_preview(&state, action).unwrap();
    ops.gitflow_execute(&plan).unwrap();
}
fn oid(s: &Sandbox, r: &str) -> String {
    String::from_utf8(s.git(&["rev-parse", r]))
        .unwrap()
        .trim()
        .to_owned()
}

#[test]
fn classic_feature_release_and_hotfix_fast_forward_without_deleting_the_source() {
    let s = Sandbox::new();
    let config = baseline(&s);
    let original = oid(&s, "main");
    apply(&s, start(Kind::Feature, "中文"));
    assert_eq!(s.open().branch.as_deref(), Some("feature/中文"));
    s.seed("tracked", b"one");
    let feature = oid(&s, "HEAD");
    apply(&s, Action::Finish);
    assert_eq!(oid(&s, "develop"), feature);
    assert_eq!(oid(&s, "main"), original);
    assert_eq!(oid(&s, "feature/中文"), feature);
    assert!(s.git(&["tag", "--list"]).is_empty());

    for (kind, version, bytes) in [
        (Kind::Release, "1.0", b"two"),
        (Kind::Hotfix, "1.1", b"fix"),
    ] {
        let base = oid(&s, config.base(kind));
        apply(&s, start(kind, version));
        assert_eq!(oid(&s, "HEAD"), base);
        s.seed("tracked", bytes);
        let tip = oid(&s, "HEAD");
        let repo = s.open();
        let ops = Operations::new(&repo, &s.token);
        let state = ops.gitflow_state().unwrap();
        assert_eq!(state.current(), Some((kind, version)));
        let plan = ops.gitflow_preview(&state, Action::Finish).unwrap();
        assert!(plan.summary().contains("保留源分支"));
        assert_ne!(oid(&s, "main"), tip);
        ops.gitflow_execute(&plan).unwrap();
        assert_eq!(s.open(), repo);
        for target in [
            "main".to_owned(),
            "develop".into(),
            format!("{}{version}", config.prefix(kind)),
            format!("refs/tags/v{version}"),
        ] {
            assert_eq!(oid(&s, &target), tip);
        }
        assert!(ops.gitflow_execute(&plan).is_err());
    }
}

#[test]
fn custom_config_and_explicit_base_are_bound_to_local_commits() {
    let s = Sandbox::new();
    s.seed("tracked", b"base");
    s.git(&["branch", "fork"]);
    s.seed("tracked", b"newer");
    s.git(&["config", "credential.helper", "PRIVATE_KEEP"]);
    let config = FlowConfig {
        production: "production".into(),
        develop: "研发".into(),
        feature: "task/".into(),
        release: "ship/".into(),
        hotfix: "fix/".into(),
        version_tag: String::new(),
    };
    apply(&s, Action::Configure(config.clone()));
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let state = ops.gitflow_state().unwrap();
    assert_eq!(state.config, config);
    let plan = ops
        .gitflow_preview(
            &state,
            Action::Start {
                kind: Kind::Feature,
                name: "test".into(),
                base: "fork".into(),
            },
        )
        .unwrap();
    assert_eq!(plan.affected(), &[std::path::PathBuf::from("tracked")]);
    assert!(!format!("{plan:?}").contains("PRIVATE_KEEP"));
    ops.gitflow_execute(&plan).unwrap();
    assert_eq!(s.open().branch.as_deref(), Some("task/test"));
    assert_eq!(oid(&s, "HEAD"), oid(&s, "fork"));
    assert_eq!(s.git(&["config", "credential.helper"]), b"PRIVATE_KEEP\n");
    assert_eq!(fs::read(s.root.join("tracked")).unwrap(), b"base");
}

#[test]
fn stale_profile_index_identity_ref_and_occupied_worktree_block_confirmation() {
    let s = Sandbox::new();
    baseline(&s);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let state = ops.gitflow_state().unwrap();
    let plan = ops
        .gitflow_preview(&state, start(Kind::Feature, "review"))
        .unwrap();
    let file = repo.git_dir.join("index");
    let old = repo.git_dir.join("old-index");
    fs::rename(&file, &old).unwrap();
    fs::copy(&old, &file).unwrap();
    assert!(ops.gitflow_execute(&plan).is_err());
    let plan = ops
        .gitflow_preview(&state, start(Kind::Feature, "review"))
        .unwrap();
    s.git(&["config", "gitflow.prefix.feature", "review/"]);
    assert!(ops.gitflow_execute(&plan).is_err());
    assert!(
        ops.gitflow_preview(&state, start(Kind::Feature, "review"))
            .is_err()
    );
    assert!(s.git(&["branch", "--list", "feature/review"]).is_empty());
    s.git(&["config", "gitflow.prefix.feature", "feature/"]);
    apply(&s, start(Kind::Feature, "review"));
    s.seed("file", b"feature");
    let current = s.open();
    let ops = Operations::new(&current, &s.token);
    let state = ops.gitflow_state().unwrap();
    let plan = ops.gitflow_preview(&state, Action::Finish).unwrap();
    let original = oid(&s, "develop");
    s.git(&["update-ref", "refs/heads/develop", "HEAD", &original]);
    assert!(ops.gitflow_execute(&plan).is_err());
    s.git(&["update-ref", "refs/heads/develop", &original, "HEAD"]);
    let plan = ops.gitflow_preview(&state, Action::Finish).unwrap();
    let sibling = s.base.join("linked");
    ops.worktree_add(&sibling, "develop").unwrap();
    assert!(ops.gitflow_execute(&plan).is_err());
    assert!(ops.gitflow_preview(&state, Action::Finish).is_err());
    let other = Git::default().open(&sibling, &s.token).unwrap();
    assert!(
        Operations::new(&other, &s.token)
            .gitflow_execute(&plan)
            .is_err()
    );
    assert_eq!(oid(&s, "develop"), original);
}

#[test]
fn dirty_hidden_and_divergent_histories_never_trigger_implicit_merges_or_cleanup() {
    let s = Sandbox::new();
    baseline(&s);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let state = ops.gitflow_state().unwrap();
    let plan = ops
        .gitflow_preview(&state, start(Kind::Hotfix, "bad"))
        .unwrap();
    s.write("tracked", b"local");
    assert!(ops.gitflow_execute(&plan).is_err());
    s.git(&["update-index", "--assume-unchanged", "--", "tracked"]);
    assert!(
        ops.gitflow_preview(&state, start(Kind::Feature, "bad"))
            .is_err()
    );
    s.git(&["update-index", "--no-assume-unchanged", "--", "tracked"]);
    s.write("tracked", b"base");
    s.git(&["switch", "develop"]);
    s.seed("dev", b"diverged");
    let dev = oid(&s, "develop");
    let main = oid(&s, "main");
    apply(&s, start(Kind::Hotfix, "2"));
    s.seed("fix", b"second line of history");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    assert!(
        ops.gitflow_preview(&ops.gitflow_state().unwrap(), Action::Finish)
            .unwrap_err()
            .message
            .contains("快进")
    );
    assert_eq!(oid(&s, "main"), main);
    assert_eq!(oid(&s, "develop"), dev);
    assert!(s.git(&["tag", "--list"]).is_empty());
    assert_eq!(s.open(), repo);
}

#[test]
fn ambiguous_names_existing_version_tags_signing_or_external_profiles_are_protected() {
    let s = Sandbox::new();
    baseline(&s);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let state = ops.gitflow_state().unwrap();
    for invalid in [
        FlowConfig {
            develop: "main".into(),
            ..state.config.clone()
        },
        FlowConfig {
            feature: "release/sub/".into(),
            ..state.config.clone()
        },
        FlowConfig {
            hotfix: "../".into(),
            ..state.config.clone()
        },
    ] {
        assert!(
            ops.gitflow_preview(&state, Action::Configure(invalid))
                .is_err()
        );
    }
    for name in ["", "-force", "../wrong", "bad name"] {
        assert!(
            ops.gitflow_preview(&state, start(Kind::Feature, name))
                .is_err()
        );
    }
    apply(&s, start(Kind::Release, "2"));
    s.seed("fix", b"release");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let old = oid(&s, "main");
    let plan = ops
        .gitflow_preview(&ops.gitflow_state().unwrap(), Action::Finish)
        .unwrap();
    let token = CancelToken::new();
    token.cancel();
    assert!(
        Operations::new(&repo, &token)
            .gitflow_execute(&plan)
            .is_err()
    );
    s.git(&["tag", "v2", "main"]);
    assert!(ops.gitflow_execute(&plan).is_err());
    assert_eq!(oid(&s, "main"), old);
    assert_eq!(oid(&s, "develop"), old);
    s.git(&["tag", "-d", "v2"]);
    s.git(&["config", "tag.gpgsign", "true"]);
    assert!(
        ops.gitflow_preview(&ops.gitflow_state().unwrap(), Action::Finish)
            .is_err()
    );
    s.git(&["config", "gitflow.initialized", "true"]);
    assert!(ops.gitflow_state().is_err());
    assert_eq!(oid(&s, "main"), old);
}

#[test]
fn failed_initialization_keeps_config_and_missing_refs_intact_and_refuses_hooks() {
    let s = Sandbox::new();
    s.seed("tracked", b"base");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let state = ops.gitflow_state().unwrap();
    let config = FlowConfig {
        production: "stable".into(),
        ..FlowConfig::default()
    };
    let action = Action::Configure(config);
    let plan = ops.gitflow_preview(&state, action.clone()).unwrap();
    let lock = repo.common_dir.join("refs/heads/develop.lock");
    let file = repo.common_dir.join("config");
    let before = fs::read(&file).unwrap();
    fs::write(&lock, b"held").unwrap();
    assert!(ops.gitflow_execute(&plan).is_err());
    assert_eq!(fs::read(&lock).unwrap(), b"held");
    assert_eq!(fs::read(&file).unwrap(), before);
    assert!(!repo.common_dir.join("config.lock").exists());
    assert!(s.git(&["branch", "--list", "stable", "develop"]).is_empty());
    fs::remove_file(&lock).unwrap();
    let hooks = repo.git_dir.join("no-hooks");
    fs::create_dir(&hooks).unwrap();
    fs::write(hooks.join("post-checkout"), b"fixture only").unwrap();
    assert!(ops.gitflow_preview(&state, action).is_err());
    assert_eq!(fs::read(&file).unwrap(), before);
}
