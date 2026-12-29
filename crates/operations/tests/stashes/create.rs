use super::{Operations, Sandbox, fs};
use revgrove_operations::{StashCreate, StashScope};

fn request(scope: StashScope, keep_index: bool) -> StashCreate {
    StashCreate {
        scope,
        keep_index,
        message: "--说明 中文".into(),
    }
}

#[test]
fn include_untracked_is_literal_and_leaves_ignored_files_in_place() {
    let s = Sandbox::new();
    s.seed(".gitignore", b"ignored\n");
    s.seed("file", b"base\n");
    s.write("file", b"saved index\n");
    s.git(&["add", "file"]);
    s.write("file", b"extra work\n");
    s.write("未跟踪 [1]", b"new\0bytes");
    s.write("ignored", b"preserved");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    assert!(
        ops.stash_create_preview(request(StashScope::IncludeUntracked, true))
            .is_err()
    );
    let plan = ops
        .stash_create_preview(request(StashScope::IncludeUntracked, false))
        .unwrap();
    assert_eq!(plan.affected().len(), 2);
    assert!(plan.summary().contains("未跟踪 1 项"));
    assert!(ops.stashes().unwrap().is_empty());
    assert_eq!(fs::read(s.root.join("未跟踪 [1]")).unwrap(), b"new\0bytes");
    ops.stash_create_execute(&plan).unwrap();
    assert_eq!(s.index("file"), b"base\n");
    assert_eq!(fs::read(s.root.join("file")).unwrap(), b"base\n");
    assert_eq!(
        s.git(&["cat-file", "blob", "refs/stash^2:file"]),
        b"saved index\n"
    );
    assert_eq!(fs::read(s.root.join("ignored")).unwrap(), b"preserved");
    assert!(!s.root.join("未跟踪 [1]").exists());
    let entries = ops.stashes().unwrap();
    assert_eq!(entries.len(), 1);
    assert!(entries[0].message.contains("--说明 中文"));
    assert_eq!(
        s.git(&["cat-file", "blob", "refs/stash^3:未跟踪 [1]"]),
        b"new\0bytes"
    );
    assert_eq!(
        s.git(&["cat-file", "blob", "refs/stash:file"]),
        b"extra work\n"
    );
}

#[test]
fn keeping_the_index_preserves_staged_contents_and_excludes_untracked() {
    let s = Sandbox::new();
    s.seed("file", b"base\n");
    s.write("file", b"saved index\n");
    s.git(&["add", "file"]);
    s.write("file", b"extra work\n");
    s.write("untracked", b"local");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let plan = ops
        .stash_create_preview(request(StashScope::Tracked, true))
        .unwrap();
    assert_eq!(plan.affected().len(), 1);
    assert!(plan.summary().contains("保留暂存"));
    ops.stash_create_execute(&plan).unwrap();
    assert_eq!(s.index("file"), b"saved index\n");
    assert_eq!(fs::read(s.root.join("file")).unwrap(), b"saved index\n");
    assert_eq!(
        s.git(&["cat-file", "blob", "refs/stash:file"]),
        b"extra work\n"
    );
    assert_eq!(fs::read(s.root.join("untracked")).unwrap(), b"local");
}

#[test]
fn staged_only_preserves_unstaged_and_excludes_untracked() {
    let s = Sandbox::new();
    s.seed("a", b"base");
    s.seed("b", b"base");
    s.write("a", b"stage");
    s.git(&["add", "a"]);
    s.write("b", b"work");
    s.write("extra", b"local");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    assert!(
        ops.stash_create_preview(request(StashScope::StagedOnly, true))
            .is_err()
    );
    let plan = ops
        .stash_create_preview(request(StashScope::StagedOnly, false))
        .unwrap();
    assert_eq!(plan.affected(), &[std::path::PathBuf::from("a")]);
    ops.stash_create_execute(&plan).unwrap();
    assert_eq!(s.git(&["cat-file", "blob", "refs/stash:a"]), b"stage");
    assert_eq!(s.git(&["cat-file", "blob", "refs/stash:b"]), b"base");
    assert_eq!(fs::read(s.root.join("a")).unwrap(), b"base");
    assert_eq!(fs::read(s.root.join("b")).unwrap(), b"work");
    assert_eq!(fs::read(s.root.join("extra")).unwrap(), b"local");
    assert_eq!(s.index("a"), b"base");
    assert!(
        ops.stash_create_preview(request(StashScope::StagedOnly, false))
            .is_err()
    );
}

#[test]
fn a_stale_same_status_or_later_file_never_enters_the_snapshot() {
    let s = Sandbox::new();
    s.seed("f", b"base");
    s.write("f", b"one");
    s.write("first", b"one");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let action = request(StashScope::IncludeUntracked, false);
    let original = ops.stash_create_preview(action.clone()).unwrap();
    s.write("f", b"two");
    assert!(ops.stash_create_execute(&original).is_err());
    let current = ops.stash_create_preview(action).unwrap();
    s.write("second", b"later");
    assert!(ops.stash_create_execute(&current).is_err());
    assert!(ops.stashes().unwrap().is_empty());
    assert_eq!(fs::read(s.root.join("first")).unwrap(), b"one");
    assert_eq!(fs::read(s.root.join("second")).unwrap(), b"later");
    let tracked = ops
        .stash_create_preview(request(StashScope::Tracked, false))
        .unwrap();
    ops.stash_create_execute(&tracked).unwrap();
    assert_eq!(fs::read(s.root.join("first")).unwrap(), b"one");
    assert_eq!(fs::read(s.root.join("second")).unwrap(), b"later");
    assert_eq!(fs::read(s.root.join("f")).unwrap(), b"base");
}

#[test]
fn mixed_staged_rows_rename_shadows_and_hidden_links_fail_before_stash_creation() {
    let s = Sandbox::new();
    s.seed("file", b"base");
    s.write("file", b"staged");
    s.git(&["add", "file"]);
    s.write("file", b"working");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    assert!(
        ops.stash_create_preview(request(StashScope::StagedOnly, false))
            .is_err()
    );
    assert!(ops.stashes().unwrap().is_empty());
    s.git(&["mv", "file", "new"]);
    s.write("file", b"new content at old path");
    assert!(
        ops.stash_create_preview(request(StashScope::IncludeUntracked, false))
            .is_err()
    );
    assert!(ops.stash("legacy").is_err());
    assert_eq!(
        fs::read(s.root.join("file")).unwrap(),
        b"new content at old path"
    );
    assert!(ops.stashes().unwrap().is_empty());
}

#[test]
fn change_in_untracked_file_identity_or_stash_stack_invalidates_confirmation() {
    let s = Sandbox::new();
    s.seed("file", b"base");
    s.write("new", b"only untracked");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    assert!(
        ops.stash_create_preview(request(StashScope::Tracked, false))
            .is_err()
    );
    let create = request(StashScope::IncludeUntracked, false);
    let before = ops.stash_create_preview(create.clone()).unwrap();
    fs::rename(s.root.join("new"), s.base.join("replacement")).unwrap();
    s.write("new", b"only untracked");
    assert!(ops.stash_create_execute(&before).is_err());
    let before = ops.stash_create_preview(create).unwrap();
    s.write("file", b"other changes");
    s.git(&["stash", "push", "-m", "other"]);
    assert!(ops.stash_create_execute(&before).is_err());
    assert_eq!(ops.stashes().unwrap().len(), 1);
    assert_eq!(fs::read(s.root.join("new")).unwrap(), b"only untracked");
}
