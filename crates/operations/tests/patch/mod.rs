use super::{DiffTarget, Operations, Sandbox, fs};
use revgrove_operations::{PatchChange, PatchTarget, read_patch, save_patch};
use std::{path::Path, sync::Arc};

fn replacement(name: &str) -> Arc<[u8]> {
    Arc::from(format!("--- a/{name}\n+++ b/{name}\n@@ -1 +1 @@\n-old\n+new\n").into_bytes())
}

#[test]
fn raw_worktree_patch_roundtrip_preserves_binary_crlf_and_non_utf8() {
    let s = Sandbox::new();
    let name = "中文 文件.txt";
    let old = b"top\r\nold\xff\r\n";
    let new = b"top\r\nother\xfe\r\n";
    s.seed(name, old);
    s.seed("blob", b"abc\0old");
    s.seed("removed", b"gone\n");
    s.write(name, new);
    s.write("blob", b"def\0new");
    fs::remove_file(s.root.join("removed")).unwrap();
    s.write("created", b"no end");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let patch = repo
        .export_patch(
            &DiffTarget::Worktree,
            &repo.status(&s.token).unwrap(),
            &s.token,
        )
        .unwrap();
    let path = s.base.join("roundtrip.patch");
    save_patch(&path, &patch).unwrap();
    assert!(save_patch(&path, b"cannot overwrite").is_err());
    assert_eq!(&*read_patch(&path).unwrap(), &patch);
    s.git(&["restore", "--worktree", "--", name, "blob", "removed"]);
    fs::remove_file(s.root.join("created")).unwrap();
    let original_index = ops.index_snapshot().unwrap();
    let plan = ops
        .patch_preview(read_patch(&path).unwrap(), PatchTarget::Worktree)
        .unwrap();
    assert_eq!(plan.files().len(), 4);
    assert_eq!(
        plan.files()
            .iter()
            .filter(|f| f.change == PatchChange::Create)
            .count(),
        1
    );
    assert_eq!(
        plan.files()
            .iter()
            .filter(|f| f.change == PatchChange::Delete)
            .count(),
        1
    );
    assert_eq!(plan.files().iter().filter(|f| f.added.is_none()).count(), 1);
    assert!(repo.status(&s.token).unwrap().is_empty());
    let receipt = ops.patch_execute(&plan, &s.base.join("backups")).unwrap();
    assert_eq!(fs::read(s.root.join(name)).unwrap(), new);
    assert_eq!(fs::read(s.root.join("blob")).unwrap(), b"def\0new");
    assert_eq!(fs::read(s.root.join("created")).unwrap(), b"no end");
    assert!(!s.root.join("removed").exists());
    assert_eq!(ops.index_snapshot().unwrap(), original_index);
    assert_eq!(
        fs::read(receipt.directory().join("original.patch")).unwrap(),
        patch
    );
    let reopened = s.open();
    let fresh = Operations::new(&reopened, &s.token);
    let undo = fresh.patch_recovery_preview(receipt.directory()).unwrap();
    assert!(undo.is_recovery());
    assert!(fresh.patch_execute(&undo, &s.base.join("bad")).is_err());
    fresh.patch_restore(&undo).unwrap();
    assert!(repo.status(&s.token).unwrap().is_empty());
    assert_eq!(fs::read(s.root.join(name)).unwrap(), old);
    assert_eq!(fs::read(s.root.join("blob")).unwrap(), b"abc\0old");
    assert!(!s.root.join("created").exists());
    assert!(fresh.patch_recovery_preview(receipt.directory()).is_err());
}

#[test]
fn cached_only_keeps_unstaged_edits_and_refuses_post_apply_drift() {
    let s = Sandbox::new();
    s.seed("a", b"old\n");
    s.write("a", b"unrelated worktree edits\n");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let plan = ops
        .patch_preview(replacement("a"), PatchTarget::Index)
        .unwrap();
    assert_eq!(s.index("a"), b"old\n");
    let receipt = ops.patch_execute(&plan, &s.base.join("recover")).unwrap();
    assert_eq!(s.index("a"), b"new\n");
    assert_eq!(
        fs::read(s.root.join("a")).unwrap(),
        b"unrelated worktree edits\n"
    );
    let undo = ops.patch_recovery_preview(receipt.directory()).unwrap();
    s.write("a", b"changed again\n");
    assert!(ops.patch_restore(&undo).is_err());
    assert_eq!(s.index("a"), b"new\n");
    s.write("a", b"unrelated worktree edits\n");
    let undo = ops.patch_recovery_preview(receipt.directory()).unwrap();
    ops.patch_restore(&undo).unwrap();
    assert_eq!(s.index("a"), b"old\n");
    assert_eq!(
        fs::read(s.root.join("a")).unwrap(),
        b"unrelated worktree edits\n"
    );
}

#[test]
fn preview_detects_stale_content_and_corrupt_backups() {
    let s = Sandbox::new();
    s.seed("a", b"old\n");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let plan = ops
        .patch_preview(replacement("a"), PatchTarget::Worktree)
        .unwrap();
    assert!(ops.patch_execute(&plan, &s.root.join("unsafe")).is_err());
    assert!(!s.root.join("unsafe").exists());
    s.write("a", b"abc\n");
    let store = s.base.join("backups");
    assert!(ops.patch_execute(&plan, &store).is_err());
    assert_eq!(fs::read(s.root.join("a")).unwrap(), b"abc\n");
    s.write("a", b"old\n");
    let point = ops.patch_execute(&plan, &store).unwrap();
    assert_eq!(
        fs::read(point.directory().join("0000.orig")).unwrap(),
        b"old\n"
    );
    fs::write(point.directory().join("0000.orig"), b"modified").unwrap();
    assert!(ops.patch_recovery_preview(point.directory()).is_err());
    assert_eq!(fs::read(s.root.join("a")).unwrap(), b"new\n");
}

#[test]
fn unsafe_headers_paths_and_filters_are_rejected_before_writing() {
    let s = Sandbox::new();
    s.seed("a", b"old\n");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    for name in [
        "../out",
        ".git/config",
        "a:stream",
        "dir/../a",
        "NUL",
        "D:/a",
        "..\\a",
        ".gitattributes",
    ] {
        assert!(
            ops.patch_preview(replacement(name), PatchTarget::Worktree)
                .is_err(),
            "{name}"
        );
    }
    for patch in [
        "--- /a/a\n+++ /b/a\n@@ -1 +1 @@\n-old\n+new\n",
        "diff --git a/link b/link\nnew file mode 120000\n--- /dev/null\n+++ b/link\n@@ -0,0 +1 @@\n+a\n",
        "diff --git a/gitlink b/gitlink\nnew file mode 160000\n--- /dev/null\n+++ b/gitlink\n@@ -0,0 +1 @@\n+object\n",
        "diff --git a/file b/a\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-old\n+new\n",
        "diff --git a/a b/b\nsimilarity index 100%\nrename from a\nrename to b\n",
    ] {
        assert!(
            ops.patch_preview(Arc::from(patch.as_bytes()), PatchTarget::Worktree)
                .is_err()
        );
    }
    s.write(".gitattributes", b"a filter=blocked\n");
    s.git(&[
        "config",
        "filter.blocked.clean",
        "echo unsafe > blocked-marker",
    ]);
    assert!(
        ops.patch_preview(replacement("a"), PatchTarget::Worktree)
            .is_err()
    );
    assert!(!s.root.join("blocked-marker").exists());
    assert!(!s.base.join("out").exists());
    assert_eq!(fs::read(s.root.join("a")).unwrap(), b"old\n");
    assert!(save_patch(&s.root.join(".git/blocked.patch"), b"data").is_err());
    assert!(read_patch(Path::new("../outside")).is_err());
}
