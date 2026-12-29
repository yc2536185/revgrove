mod ignore;

use super::{CancelToken, ErrorKind, Git, Operations, Sandbox, fs};
use revgrove_operations::{ConfigKey, ConfigScope, SettingEdit};

fn set(key: ConfigKey, value: &str) -> SettingEdit {
    SettingEdit {
        key,
        value: Some(value.to_owned()),
    }
}
fn clear(key: ConfigKey) -> SettingEdit {
    SettingEdit { key, value: None }
}

#[test]
fn new_checkout_can_commit_with_local_identity_and_unrelated_settings_are_opaque() {
    let s = Sandbox::new();
    s.git(&["config", "--unset", "user.name"]);
    s.git(&["config", "--unset", "user.email"]);
    s.git(&["config", "user.useConfigOnly", "true"]);
    s.git(&[
        "config",
        "credential.helper",
        "!echo PRIVATE_HELPER > should-not-exist",
    ]);
    s.git(&[
        "config",
        "http.proxy",
        "https://private:SECRET@fixture.invalid",
    ]);
    s.git(&["config", "alias.untrusted", "!echo DO_NOT_DISPLAY"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let settings = ops.repository_settings().unwrap();
    assert!(settings.missing_identity());
    assert_eq!(settings.values.len(), ConfigKey::ALL.len());
    let path = repo.common_dir.join("config");
    let before = fs::read(&path).unwrap();
    let plan = ops
        .settings_preview(&[
            set(ConfigKey::UserName, "测试 作者"),
            set(ConfigKey::UserEmail, "test+new@example.invalid"),
        ])
        .unwrap();
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(plan.edits().len(), 2);
    for private in [
        "SECRET",
        "PRIVATE_HELPER",
        "DO_NOT_DISPLAY",
        "credential.helper",
        "http.proxy",
    ] {
        assert!(!format!("{plan:?} {} {settings:?}", plan.summary()).contains(private));
    }
    ops.settings_execute(&plan).unwrap();
    assert!(!repo.common_dir.join("config.lock").exists());
    let settings = ops.repository_settings().unwrap();
    assert!(!settings.missing_identity());
    assert_eq!(
        settings.get(ConfigKey::UserName).unwrap().source,
        Some(ConfigScope::Local)
    );
    assert_eq!(
        s.git(&["config", "--local", "alias.untrusted"]),
        b"!echo DO_NOT_DISPLAY\n"
    );
    assert!(!s.root.join("should-not-exist").exists());
    s.write("initial", b"first");
    s.git(&["add", "initial"]);
    ops.commit("first real commit").unwrap();
    assert_eq!(
        s.git(&["log", "-1", "--format=%an <%ae>"]),
        "测试 作者 <test+new@example.invalid>\n".as_bytes()
    );
}

#[test]
fn linked_checkout_uses_shared_config_but_worktree_overrides_win() {
    let s = Sandbox::new();
    s.seed("file", b"content");
    s.git(&["config", "extensions.worktreeConfig", "true"]);
    s.git(&["config", "--worktree", "user.name", "Main Only"]);
    let other = s.base.join("secondary");
    s.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "release/1.0+rc",
        "--",
        other.to_str().unwrap(),
        "HEAD",
    ]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let ui = ops.repository_settings().unwrap();
    assert!(ui.worktree_config);
    let name = ui.get(ConfigKey::UserName).unwrap();
    assert_eq!(name.local.as_deref(), Some("RevGrove test"));
    assert_eq!(name.effective.as_deref(), Some("Main Only"));
    assert_eq!(name.source, Some(ConfigScope::Worktree));
    assert!(name.overridden());
    let plan = ops
        .settings_preview(&[set(ConfigKey::UserName, "Shared Author")])
        .unwrap();
    assert!(plan.summary().contains("所有工作树"));
    assert!(plan.summary().contains("worktreeConfig"));
    ops.settings_execute(&plan).unwrap();
    assert_eq!(s.git(&["config", "user.name"]), b"Main Only\n");
    let linked = Git::default().open(&other, &s.token).unwrap();
    let active = Operations::new(&linked, &s.token);
    // Git for Windows can copy config.worktree into a newly added checkout.
    // Remove only that fixture's override to check shared inheritance.
    let captured = active.repository_settings().unwrap();
    let shared = captured.get(ConfigKey::UserName).unwrap();
    assert_eq!(shared.local.as_deref(), Some("Shared Author"));
    if shared.source == Some(ConfigScope::Worktree) {
        assert_eq!(shared.effective.as_deref(), Some("Main Only"));
        s.git(&[
            "-C",
            other.to_str().unwrap(),
            "config",
            "--worktree",
            "--unset",
            "user.name",
        ]);
    }
    assert_eq!(
        active
            .repository_settings()
            .unwrap()
            .get(ConfigKey::UserName)
            .unwrap()
            .effective
            .as_deref(),
        Some("Shared Author")
    );
    let branch = active
        .settings_preview(&[set(ConfigKey::CurrentBranchRebase, "merges")])
        .unwrap();
    active.settings_execute(&branch).unwrap();
    assert_eq!(
        s.git(&["config", "branch.release/1.0+rc.rebase"]),
        b"merges\n"
    );
    assert_eq!(
        ops.repository_settings()
            .unwrap()
            .get(ConfigKey::CurrentBranchRebase)
            .unwrap()
            .local,
        None
    );
    let unset = active
        .settings_preview(&[clear(ConfigKey::CurrentBranchRebase)])
        .unwrap();
    active.settings_execute(&unset).unwrap();
    assert_eq!(
        active
            .repository_settings()
            .unwrap()
            .get(ConfigKey::CurrentBranchRebase)
            .unwrap()
            .local,
        None
    );
    assert_eq!(s.git(&["config", "user.name"]), b"Main Only\n");
}

#[test]
fn local_line_endings_and_pull_settings_are_validated_without_changing_files() {
    let s = Sandbox::new();
    s.seed("file", b"a\r\nb\n");
    let repo = s.open();
    let before = fs::read(repo.git_dir.join("index")).unwrap();
    let ops = Operations::new(&repo, &s.token);
    let edits = [
        set(ConfigKey::AutoCrlf, "input"),
        set(ConfigKey::Eol, "crlf"),
        set(ConfigKey::SafeCrlf, "warn"),
        set(ConfigKey::PullFf, "only"),
        set(ConfigKey::PullRebase, "false"),
        set(ConfigKey::BranchAutoSetupMerge, "simple"),
        set(ConfigKey::BranchAutoSetupRebase, "remote"),
    ];
    let plan = ops.settings_preview(&edits).unwrap();
    ops.settings_execute(&plan).unwrap();
    let now = ops.repository_settings().unwrap();
    for edit in &edits {
        assert_eq!(now.get(edit.key).unwrap().local, edit.value);
    }
    assert_eq!(fs::read(s.root.join("file")).unwrap(), b"a\r\nb\n");
    assert_eq!(fs::read(repo.git_dir.join("index")).unwrap(), before);
    assert!(ops.settings_preview(&edits).is_err());
    for bad in [
        set(ConfigKey::UserName, "Alice\n[alias]"),
        set(ConfigKey::UserEmail, "not an email"),
        set(ConfigKey::PullFf, "!touch file"),
        set(ConfigKey::Eol, "auto"),
        set(ConfigKey::CurrentBranchRebase, "interactive"),
    ] {
        assert!(ops.settings_preview(&[bad]).is_err());
    }
    assert!(
        ops.settings_preview(&[clear(ConfigKey::Eol), clear(ConfigKey::Eol)])
            .is_err()
    );
}

#[test]
fn stale_locked_cancelled_and_replaced_files_leave_the_original_intact() {
    let s = Sandbox::new();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let path = repo.common_dir.join("config");
    let edits = [
        set(ConfigKey::UserName, "New Author"),
        set(ConfigKey::UserEmail, "new@example.invalid"),
    ];
    let plan = ops.settings_preview(&edits).unwrap();
    s.git(&["config", "branch.autosetupmerge", "always"]);
    let original = fs::read(&path).unwrap();
    assert!(ops.settings_execute(&plan).is_err());
    let current = ops.settings_preview(&edits).unwrap();
    for file in ["config.lock", "config.lock.lock"] {
        let lock = repo.common_dir.join(file);
        fs::write(&lock, b"another process").unwrap();
        assert!(ops.settings_execute(&current).is_err());
        assert_eq!(fs::read(&lock).unwrap(), b"another process");
        assert_eq!(fs::read(&path).unwrap(), original);
        fs::remove_file(&lock).unwrap();
        assert!(!repo.common_dir.join("config.lock").exists());
    }
    let token = CancelToken::new();
    token.cancel();
    assert_eq!(
        Operations::new(&repo, &token)
            .settings_execute(&current)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    fs::hard_link(&path, s.base.join("other-name")).unwrap();
    assert!(ops.settings_execute(&current).is_err());
    assert_eq!(fs::read(&path).unwrap(), original);
}

#[test]
fn hidden_unsafe_values_and_duplicate_local_keys_are_not_echoed_or_bulk_replaced() {
    let s = Sandbox::new();
    s.git(&[
        "config",
        "user.email",
        "https://private:SECRET@fixture.invalid/token",
    ]);
    s.git(&["config", "user.name", "!echo PRIVATE > marker"]);
    s.git(&["config", "--add", "user.name", "Other User"]);
    s.git(&["config", "pull.ff", "!echo HIDDEN"]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let ui = ops.repository_settings().unwrap();
    assert!(ui.get(ConfigKey::UserName).unwrap().duplicate);
    assert!(ui.get(ConfigKey::UserEmail).unwrap().effective_hidden);
    assert!(ui.get(ConfigKey::PullFf).unwrap().local_hidden);
    assert!(
        ops.settings_preview(&[set(ConfigKey::UserName, "Replacement")])
            .is_err()
    );
    let plan = ops
        .settings_preview(&[
            set(ConfigKey::UserEmail, "safe@example.invalid"),
            clear(ConfigKey::PullFf),
        ])
        .unwrap();
    for needle in ["PRIVATE", "SECRET", "HIDDEN", "!echo"] {
        assert!(!format!("{:?} {} {plan:?}", ui.values, plan.summary()).contains(needle));
    }
    assert!(!s.root.join("marker").exists());
}
