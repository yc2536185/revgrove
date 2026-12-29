use super::{Git, Operations, Sandbox, fs};
use revgrove_git::{
    CancelToken, ErrorKind, LfsEntry, LfsIntegrity as State, LfsObjectAction as Action,
};
use std::path::PathBuf;

const HELLO: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
const LARGE: &str = "22427fd5e24f1989afefbda75c8daf74aa02a1d4b2ba47dae755b275d35da5cf";
const NAME: &str = "指针 [1].bin";

fn fixture(s: &Sandbox, oid: &str, size: u64) -> (LfsEntry, PathBuf, PathBuf, Vec<u8>) {
    s.seed(
        ".gitattributes",
        b"*.bin filter=lfs diff=lfs merge=lfs -text\n",
    );
    let pointer =
        format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize {size}\n")
            .into_bytes();
    s.seed(NAME, &pointer);
    let repo = s.open();
    let item = repo.lfs_report(&s.token).unwrap().files.remove(0);
    let cache = repo
        .common_dir
        .join("lfs/objects")
        .join(&oid[0..2])
        .join(&oid[2..4])
        .join(oid);
    let source = s.base.join("verified source");
    (item, cache, source, pointer)
}

#[test]
fn importing_and_materializing_are_independent_and_never_change_the_index() {
    let s = Sandbox::new();
    let (item, cache, source, pointer) = fixture(&s, HELLO, 5);
    fs::write(&source, b"hello").unwrap();
    s.git(&[
        "remote",
        "add",
        "origin",
        s.base.join("offline").to_str().unwrap(),
    ]);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let before = fs::read(repo.git_dir.join("index")).unwrap();
    let assessment = repo.review_lfs_object(&item, &s.token).unwrap();
    assert_eq!(assessment.remote_urls, 1);
    assert_eq!(assessment.working, State::Pointer);
    assert_eq!(assessment.cache, State::Missing);
    assert!(ops.lfs_object_preview(&item, Action::Materialize).is_err());
    let import = ops
        .lfs_object_preview(&item, Action::Import(source.clone()))
        .unwrap();
    assert!(!cache.exists());
    assert!(!format!("{import:?}").contains("verified source"));
    ops.lfs_object_execute(&import, |_| {}).unwrap();
    assert_eq!(fs::read(&cache).unwrap(), b"hello");
    assert_eq!(fs::read(s.root.join(NAME)).unwrap(), pointer);
    assert_eq!(fs::read(source).unwrap(), b"hello");
    assert!(ops.lfs_object_execute(&import, |_| {}).is_err());
    let plan = ops.lfs_object_preview(&item, Action::Materialize).unwrap();
    assert_eq!(fs::read(s.root.join(NAME)).unwrap(), pointer);
    ops.lfs_object_execute(&plan, |_| {}).unwrap();
    let report = repo.review_lfs_object(&item, &s.token).unwrap();
    assert_eq!(report.cache, State::Verified);
    assert_eq!(report.working, State::Verified);
    assert_eq!(fs::read(s.root.join(NAME)).unwrap(), b"hello");
    assert_eq!(fs::read(&cache).unwrap(), b"hello");
    assert_eq!(s.index(NAME), pointer);
    assert_eq!(fs::read(repo.git_dir.join("index")).unwrap(), before);
    assert!(ops.lfs_object_execute(&plan, |_| {}).is_err());
}

#[test]
fn corrupt_same_size_cache_and_replaced_local_inputs_are_never_overwritten() {
    let s = Sandbox::new();
    let (item, cache, source, pointer) = fixture(&s, HELLO, 5);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    fs::write(&source, b"world").unwrap();
    assert!(
        ops.lfs_object_preview(&item, Action::Import(source.clone()))
            .is_err()
    );
    fs::write(&source, b"hello").unwrap();
    let plan = ops
        .lfs_object_preview(&item, Action::Import(source.clone()))
        .unwrap();
    fs::rename(&source, s.base.join("old file")).unwrap();
    fs::write(&source, b"hello").unwrap();
    assert!(ops.lfs_object_execute(&plan, |_| {}).is_err());
    assert!(!cache.exists());
    fs::create_dir_all(cache.parent().unwrap()).unwrap();
    fs::write(&cache, b"world").unwrap();
    let report = repo.review_lfs_object(&item, &s.token).unwrap();
    assert_eq!(report.cache, State::DigestMismatch);
    assert!(
        ops.lfs_object_preview(&item, Action::Import(source))
            .is_err()
    );
    assert!(ops.lfs_object_preview(&item, Action::Materialize).is_err());
    assert_eq!(fs::read(&cache).unwrap(), b"world");
    assert_eq!(fs::read(s.root.join(NAME)).unwrap(), pointer);
}

#[test]
fn competing_cache_publish_and_late_editor_save_both_win_over_the_preview() {
    let s = Sandbox::new();
    let (item, cache, source, pointer) = fixture(&s, HELLO, 5);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    fs::write(&source, b"hello").unwrap();
    let import = ops
        .lfs_object_preview(&item, Action::Import(source))
        .unwrap();
    let mut edited = false;
    assert!(
        ops.lfs_object_execute(&import, |p| {
            if !edited && p.percent.is_some() {
                fs::write(&cache, b"world").unwrap();
                edited = true;
            }
        })
        .is_err()
    );
    assert!(edited);
    assert_eq!(fs::read(&cache).unwrap(), b"world");
    fs::write(&cache, b"hello").unwrap();
    let plan = ops.lfs_object_preview(&item, Action::Materialize).unwrap();
    let mut edited = false;
    assert!(
        ops.lfs_object_execute(&plan, |p| {
            if !edited && p.percent.is_some() {
                s.write(NAME, &vec![b'x'; pointer.len()]);
                edited = true;
            }
        })
        .is_err()
    );
    assert!(edited);
    assert_eq!(
        fs::read(s.root.join(NAME)).unwrap(),
        vec![b'x'; pointer.len()]
    );
    assert_eq!(s.index(NAME), pointer);
    assert_eq!(fs::read(&cache).unwrap(), b"hello");
}

#[test]
fn linked_checkouts_share_the_verified_cache_but_not_pointer_write_permissions() {
    let s = Sandbox::new();
    let (item, cache, source, pointer) = fixture(&s, HELLO, 5);
    let sibling = s.base.join("sibling");
    s.git(&[
        "worktree",
        "add",
        "-q",
        "--detach",
        "--",
        sibling.to_str().unwrap(),
        "HEAD",
    ]);
    let repo = s.open();
    let linked = Git::default().open(&sibling, &s.token).unwrap();
    let main = Operations::new(&repo, &s.token);
    let ops = Operations::new(&linked, &s.token);
    fs::write(&source, b"hello").unwrap();
    let import = ops
        .lfs_object_preview(&item, Action::Import(source))
        .unwrap();
    assert!(main.lfs_object_execute(&import, |_| {}).is_err());
    ops.lfs_object_execute(&import, |_| {}).unwrap();
    assert_eq!(fs::read(cache).unwrap(), b"hello");
    let materialize = ops.lfs_object_preview(&item, Action::Materialize).unwrap();
    assert!(main.lfs_object_execute(&materialize, |_| {}).is_err());
    ops.lfs_object_execute(&materialize, |_| {}).unwrap();
    assert_eq!(fs::read(s.root.join(NAME)).unwrap(), pointer);
    assert_eq!(fs::read(sibling.join(NAME)).unwrap(), b"hello");
}

#[test]
fn custom_storage_hidden_bits_and_hardlinks_disable_object_writes() {
    let s = Sandbox::new();
    let (item, cache, source, pointer) = fixture(&s, HELLO, 5);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    fs::write(&source, b"hello").unwrap();
    fs::hard_link(&source, s.base.join("alias")).unwrap();
    assert!(
        ops.lfs_object_preview(&item, Action::Import(source))
            .is_err()
    );
    fs::create_dir_all(cache.parent().unwrap()).unwrap();
    fs::write(&cache, b"hello").unwrap();
    let plan = ops.lfs_object_preview(&item, Action::Materialize).unwrap();
    s.git(&["update-index", "--assume-unchanged", "--", NAME]);
    assert!(ops.lfs_object_execute(&plan, |_| {}).is_err());
    s.git(&["update-index", "--no-assume-unchanged", "--", NAME]);
    s.git(&["config", "lfs.storage", "redirect"]);
    assert!(ops.lfs_object_preview(&item, Action::Materialize).is_err());
    s.git(&["config", "--unset", "lfs.storage"]);
    fs::hard_link(&cache, s.base.join("other")).unwrap();
    assert!(ops.lfs_object_preview(&item, Action::Materialize).is_err());
    assert_eq!(fs::read(s.root.join(NAME)).unwrap(), pointer);
}

#[test]
fn payloads_above_the_image_preview_limit_are_streamed_and_cancellable() {
    let s = Sandbox::new();
    let size = 17 * 1024 * 1024;
    let (item, cache, source, pointer) = fixture(&s, LARGE, size);
    let repo = s.open();
    fs::File::create(&source).unwrap().set_len(size).unwrap();
    let cancel = CancelToken::new();
    let ops = Operations::new(&repo, &cancel);
    let plan = ops
        .lfs_object_preview(&item, Action::Import(source.clone()))
        .unwrap();
    let result = ops.lfs_object_execute(&plan, |e| {
        if e.percent.is_some_and(|p| p >= 20) {
            cancel.cancel();
        }
    });
    assert_eq!(result.unwrap_err().kind, ErrorKind::Cancelled);
    assert!(!cache.exists());
    let ops = Operations::new(&repo, &s.token);
    let fresh = ops
        .lfs_object_preview(&item, Action::Import(source))
        .unwrap();
    ops.lfs_object_execute(&fresh, |_| {}).unwrap();
    assert_eq!(fs::metadata(cache).unwrap().len(), size);
    let plan = ops.lfs_object_preview(&item, Action::Materialize).unwrap();
    ops.lfs_object_execute(&plan, |_| {}).unwrap();
    assert_eq!(
        repo.review_lfs_object(&item, &s.token).unwrap().working,
        State::Verified
    );
    assert_eq!(s.index(NAME), pointer);
}

#[test]
fn custom_filter_and_late_operation_markers_never_publish_payloads() {
    let s = Sandbox::new();
    let (item, cache, source, pointer) = fixture(&s, HELLO, 5);
    fs::write(&source, b"hello").unwrap();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    s.git(&[
        "config",
        "filter.lfs.clean",
        "echo PRIVATE_COMMAND > unexpected; cat",
    ]);
    let err = ops
        .lfs_object_preview(&item, Action::Import(source.clone()))
        .unwrap_err();
    assert!(!err.message.contains("PRIVATE_COMMAND"));
    assert!(!s.root.join("unexpected").exists());
    s.git(&["config", "--unset", "filter.lfs.clean"]);
    let import = ops
        .lfs_object_preview(&item, Action::Import(source))
        .unwrap();
    let marker = repo.git_dir.join("MERGE_HEAD");
    let result = ops.lfs_object_execute(&import, |progress| {
        if progress.percent.is_some() {
            fs::write(&marker, b"external marker").unwrap();
        }
    });
    assert!(result.is_err());
    assert_eq!(fs::read(&marker).unwrap(), b"external marker");
    assert!(!cache.exists());
    assert_eq!(fs::read(s.root.join(NAME)).unwrap(), pointer);
}
