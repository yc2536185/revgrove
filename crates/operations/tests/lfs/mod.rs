use super::{Git, Operations, Sandbox, fs};
#[cfg(windows)]
mod objects;
use revgrove_operations::LfsAction;

#[test]
fn missing_companion_tool_does_not_write_or_install_anything() {
    let s = Sandbox::new();
    s.seed("a", b"base");
    let repo = s.open();
    let available = repo.git().lfs_version(&s.token).unwrap();
    if std::env::var_os("REVGROVE_EXPECT_LFS_MISSING").is_some() {
        assert!(available.is_none());
    }
    if available.is_some() {
        return;
    }
    let ops = Operations::new(&repo, &s.token);
    let before = fs::read(repo.common_dir.join("config")).unwrap();
    let err = ops
        .lfs_preview(LfsAction::Track {
            pattern: "*.bin".into(),
        })
        .unwrap_err();
    assert!(err.message.contains("git-lfs"));
    assert!(!s.root.join(".gitattributes").exists());
    assert_eq!(fs::read(repo.common_dir.join("config")).unwrap(), before);
}

#[test]
fn explicit_git_with_lfs_edits_only_selected_root_rules_and_validates_a_stale_preview() {
    let Some(installed) = std::env::var_os("REVGROVE_TEST_LFS_GIT") else {
        return;
    };
    let s = Sandbox::new();
    let prior = b"# existing\r\n*.rs text eol=lf\r\n";
    s.seed(".gitattributes", prior);
    let name = "project [1].psd";
    s.write(name, b"original bytes");
    fs::create_dir(s.root.join("sub")).unwrap();
    s.write("sub/project [1].psd", b"unrelated bytes");
    let repo = Git::new(installed).open(&s.root, &s.token).unwrap();
    let ops = Operations::new(&repo, &s.token);
    let target = s.root.join(name);
    let mtime = fs::metadata(&target).unwrap().modified().unwrap();
    let action = LfsAction::TrackFile { path: name.into() };
    let plan = ops.lfs_preview(action.clone()).unwrap();
    assert!(plan.summary().contains("[[:space:]]"));
    assert_eq!(fs::read(s.root.join(".gitattributes")).unwrap(), prior);
    s.write(".gitattributes", b"# changed!\r\n*.rs text eol=lf\r\n");
    assert!(ops.lfs_execute(&plan).is_err());
    s.write(".gitattributes", prior);
    let plan = ops.lfs_preview(action.clone()).unwrap();
    ops.lfs_execute(&plan).unwrap();
    assert!(ops.lfs_preview(action).is_err());
    assert_eq!(
        s.git(&["check-attr", "-z", "filter", "--", name]),
        format!("{name}\0filter\0lfs\0").as_bytes()
    );
    assert_eq!(
        s.git(&["check-attr", "-z", "filter", "--", "sub/project [1].psd"]),
        b"sub/project [1].psd\0filter\0unspecified\0"
    );
    let report = repo.lfs_report(&s.token).unwrap();
    assert_eq!(report.rules.len(), 1);
    assert!(report.rules[0].editable);
    let remove = ops
        .lfs_preview(LfsAction::Untrack {
            pattern: report.rules[0].pattern.clone(),
        })
        .unwrap();
    ops.lfs_execute(&remove).unwrap();
    assert_eq!(fs::read(s.root.join(".gitattributes")).unwrap(), prior);
    assert_eq!(s.index(".gitattributes"), prior);
    assert_eq!(fs::read(&target).unwrap(), b"original bytes");
    assert_eq!(fs::metadata(&target).unwrap().modified().unwrap(), mtime);

    let pattern = LfsAction::Track {
        pattern: "*.png".into(),
    };
    let plan = ops.lfs_preview(pattern.clone()).unwrap();
    ops.lfs_execute(&plan).unwrap();
    assert_eq!(
        s.git(&["check-attr", "-z", "filter", "--", "example.png"]),
        b"example.png\0filter\0lfs\0"
    );
    let custom = b"*.png filter=lfs diff=unrelated\n";
    s.write(".gitattributes", custom);
    assert!(
        ops.lfs_preview(LfsAction::Untrack {
            pattern: "*.png".into()
        })
        .is_err()
    );
    fs::hard_link(s.root.join(".gitattributes"), s.base.join("alias")).unwrap();
    assert!(
        ops.lfs_preview(LfsAction::Track {
            pattern: "*.zip".into()
        })
        .is_err()
    );
    assert_eq!(fs::read(s.base.join("alias")).unwrap(), custom);
}
