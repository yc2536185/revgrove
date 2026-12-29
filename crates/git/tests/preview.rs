//! Read two real versions in short, isolated temporary repositories.
#[path = "preview/blame_navigation.rs"]
mod blame_navigation;
#[path = "preview/file_revisions.rs"]
mod file_revisions;
#[path = "preview/resident.rs"]
mod resident;

use revgrove_git::{
    CancelToken, Change, DiffTarget, ErrorKind, Git, PREVIEW_LIMIT, PREVIEW_PREFIX, PreviewContent,
    PreviewFile, PreviewPair, PreviewSource,
};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let name = format!(
            "preview-{}-{:x}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .subsec_nanos(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        );
        // Git for Windows may create deep quarantine paths for incoming
        // objects. Do not let the Cargo output path change Git semantics.
        let base = std::env::temp_dir().join(name);
        fs::create_dir(&base).unwrap();
        let f = Self(base);
        f.git(&["init", "-q", "-b", "main"]);
        f.config("[user]\n name = Preview\n email = test@example.invalid\n[core]\n autocrlf = false\n hooksPath = .git/no-hooks\n[commit]\n gpgsign = false\n");
        f
    }
    fn config(&self, config: &str) {
        fs::OpenOptions::new()
            .append(true)
            .open(self.0.join(".git/config"))
            .unwrap()
            .write_all(config.as_bytes())
            .unwrap();
    }
    fn git(&self, args: &[&str]) -> String {
        let mut cmd = Command::new("git");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        for key in [
            "GIT_DIR",
            "GIT_INDEX_FILE",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        ] {
            cmd.env_remove(key);
        }
        let out = cmd
            .current_dir(&self.0)
            .args(args)
            .env("GIT_ALLOW_PROTOCOL", "file")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?} {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim_end().to_owned()
    }
    fn save(&self, name: &str, data: &[u8]) {
        fs::write(self.0.join(name), data).unwrap();
    }
    fn commit(&self) -> String {
        self.git(&["commit", "-qm", "fixture"]);
        self.git(&["rev-parse", "HEAD"])
    }
    fn preview(&self, target: DiffTarget, file: &Change) -> revgrove_git::Result<PreviewPair> {
        let c = CancelToken::new();
        Git::default()
            .open(&self.0, &c)?
            .preview_change(&target, file, &c)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let scope = std::env::temp_dir().canonicalize().unwrap();
        let actual = self.0.canonicalize().unwrap();
        assert_eq!(actual.parent(), Some(scope.as_path()));
        assert!(
            actual
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("preview-")
        );
        fs::remove_dir_all(actual).unwrap();
    }
}

fn file(path: &str) -> Change {
    Change {
        path: PathBuf::from(path),
        old_path: None,
        index: 'M',
        worktree: 'M',
    }
}

fn body(side: &Option<PreviewFile>) -> &[u8] {
    let PreviewContent::Bytes(bytes) = &side.as_ref().unwrap().content else {
        panic!("expected ordinary bytes")
    };
    bytes
}

#[test]
fn old_new_snapshots_are_exact_across_root_rename_mixed_and_deletion() {
    let folder = Fixture::new();
    let original = "--线路 [x].png";
    let moved = "renamed 图.png";
    folder.save(original, b"\x89PNG\0first");
    let untracked = folder
        .preview(DiffTarget::Untracked, &file(original))
        .unwrap();
    assert!(untracked.old.is_none());
    assert_eq!(body(&untracked.new), b"\x89PNG\0first");
    folder.git(&["--literal-pathspecs", "add", "--", original]);
    let unborn = folder.preview(DiffTarget::Staged, &file(original)).unwrap();
    assert!(unborn.old.is_none());
    assert_eq!(unborn.new.as_ref().unwrap().source, PreviewSource::Index);
    let id = folder.commit();
    let root = folder
        .preview(DiffTarget::Commit(id.clone()), &file(original))
        .unwrap();
    assert!(root.old.is_none());
    assert_eq!(body(&root.new), b"\x89PNG\0first");
    assert_eq!(
        root.new.unwrap().oid.unwrap(),
        folder.git(&["rev-parse", &format!("HEAD:{original}")])
    );

    folder.git(&["mv", "--", original, moved]);
    folder.save(moved, b"stage\0two");
    folder.git(&["add", "--", moved]);
    folder.save(moved, b"worktree\0three");
    let change = Change {
        old_path: Some(original.into()),
        index: 'R',
        ..file(moved)
    };
    let work = folder.preview(DiffTarget::Worktree, &change).unwrap();
    assert_eq!(body(&work.old), b"stage\0two");
    assert_eq!(body(&work.new), b"worktree\0three");
    assert!(work.new.unwrap().oid.is_none());
    let staged = folder.preview(DiffTarget::Staged, &change).unwrap();
    assert_eq!(staged.old.as_ref().unwrap().path, Path::new(original));
    assert_eq!(body(&staged.old), b"\x89PNG\0first");
    assert_eq!(body(&staged.new), b"stage\0two");
    let next = folder.commit();
    let range = folder
        .preview(DiffTarget::Range(id, next.clone()), &change)
        .unwrap();
    let commit = folder.preview(DiffTarget::Commit(next), &change).unwrap();
    assert_eq!(commit, range);
    assert_eq!(body(&range.new), b"stage\0two");
    fs::remove_file(folder.0.join(moved)).unwrap();
    let deleted = folder.preview(DiffTarget::Worktree, &file(moved)).unwrap();
    assert_eq!(body(&deleted.old), b"stage\0two");
    assert!(deleted.new.is_none());
}

#[test]
fn large_blobs_and_worktree_files_return_bounded_prefixes() {
    let folder = Fixture::new();
    let file = file("large.bin");
    let mut f = fs::File::create(folder.0.join(&file.path)).unwrap();
    f.write_all(b"only the prefix is kept").unwrap();
    f.set_len(PREVIEW_LIMIT + 1).unwrap();
    drop(f);
    folder.git(&["add", "large.bin"]);
    let pair = folder.preview(DiffTarget::Worktree, &file).unwrap();
    for side in [pair.old.unwrap(), pair.new.unwrap()] {
        assert_eq!(side.size, PREVIEW_LIMIT + 1);
        let PreviewContent::Prefix(data) = side.content else {
            panic!("expected prefix only")
        };
        assert_eq!(data.len(), PREVIEW_PREFIX);
        assert!(data.starts_with(b"only the prefix is kept"));
    }
}

#[test]
fn large_lfs_object_stays_a_small_pointer_and_no_filter_is_run() {
    let folder = Fixture::new();
    let oid = "e".repeat(64);
    let data =
        format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize 4294967296\n");
    folder.save("photo.png", data.as_bytes());
    folder.git(&["add", "photo.png"]);
    folder.save(".gitattributes", b"*.png filter=probe\n");
    folder.config("[filter \"probe\"]\n clean = echo called > filter-ran\n smudge = echo called > filter-ran\n required = true\n");
    let pair = folder
        .preview(DiffTarget::Worktree, &file("photo.png"))
        .unwrap();
    for side in [pair.old.unwrap(), pair.new.unwrap()] {
        assert_eq!(
            side.content,
            PreviewContent::Lfs {
                oid: oid.clone(),
                size: 4294967296
            }
        );
        assert_eq!(side.size, data.len() as u64);
    }
    assert!(!folder.0.join("filter-ran").exists());
}

#[test]
fn refuse_links_ambiguous_paths_conflicts_and_cancelled_reads() {
    let folder = Fixture::new();
    folder.save("body", b"binary\0file");
    let blob = folder.git(&["hash-object", "-w", "body"]);
    folder.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("120000,{blob},symlink"),
    ]);
    assert_eq!(
        folder
            .preview(DiffTarget::Staged, &file("symlink"))
            .unwrap_err()
            .kind,
        ErrorKind::InvalidInput
    );
    let id = folder.commit();
    assert_eq!(
        folder
            .preview(DiffTarget::Commit(id), &file("symlink"))
            .unwrap_err()
            .kind,
        ErrorKind::InvalidInput
    );
    for name in ["../outside", ".git/config", "", ".", "..", "/outside"] {
        assert_eq!(
            folder
                .preview(DiffTarget::Untracked, &file(name))
                .unwrap_err()
                .kind,
            ErrorKind::InvalidInput
        );
    }
    let mut conflict = file("body");
    conflict.index = 'U';
    assert_eq!(
        folder
            .preview(DiffTarget::Worktree, &conflict)
            .unwrap_err()
            .kind,
        ErrorKind::InvalidInput
    );
    let c = CancelToken::new();
    let repo = Git::default().open(&folder.0, &c).unwrap();
    c.cancel();
    assert_eq!(
        repo.preview_change(&DiffTarget::Worktree, &file("body"), &c)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(folder.0.join("body"), folder.0.join("alias")).unwrap();
        assert!(
            folder
                .preview(DiffTarget::Untracked, &file("alias"))
                .is_err()
        );
    }
    #[cfg(windows)]
    {
        assert!(
            folder
                .preview(DiffTarget::Untracked, &file("body:stream"))
                .is_err()
        );
        assert!(
            folder
                .preview(DiffTarget::Untracked, &file("LPT1.txt"))
                .is_err()
        );
        if std::os::windows::fs::symlink_file(folder.0.join("body"), folder.0.join("alias")).is_ok()
        {
            assert!(
                folder
                    .preview(DiffTarget::Untracked, &file("alias"))
                    .is_err()
            );
        }
    }
}

#[test]
fn export_history_range_and_mixed_local_bytes() {
    let folder = Fixture::new();
    let c = CancelToken::new();
    let name = "中文 [1].txt";
    folder.save(name, b"one\r\nold\xff\r\n");
    folder.save("bin", b"old\0binary");
    folder.git(&["add", "--", "."]);
    let first = folder.commit();
    let root = Git::default().open(&folder.0, &c).unwrap();
    let target = DiffTarget::Commit(first.clone());
    let all = root.changes(&target, &c).unwrap();
    let bytes = root.export_patch(&target, &all, &c).unwrap();
    assert!(bytes.windows(16).any(|b| b == b"GIT binary patch"));
    assert!(bytes.windows(7).any(|s| s == b"+old\xff\r\n"));

    folder.save(name, b"one\r\nstaged\xff\r\n");
    folder.git(&["--literal-pathspecs", "add", "--", name]);
    folder.save(name, b"one\r\ndisk\xfe\r\n");
    folder.save("new file", b"no end");
    let status = root.status(&c).unwrap();
    let mixed = status.iter().find(|r| r.path == Path::new(name)).unwrap();
    let staged = root
        .export_patch(&DiffTarget::Staged, std::slice::from_ref(mixed), &c)
        .unwrap();
    assert!(staged.windows(10).any(|s| s == b"+staged\xff\r\n"));
    let work = root
        .export_patch(&DiffTarget::Worktree, &status, &c)
        .unwrap();
    assert!(work.windows(8).any(|s| s == b"+disk\xfe\r\n"));
    assert!(work.windows(7).any(|s| s == b"+no end"));
    assert_eq!(root.status(&c).unwrap(), status);
    assert!(root.export_patch(&DiffTarget::Worktree, &[], &c).is_err());

    let tip = folder.commit();
    let repo = Git::default().open(&folder.0, &c).unwrap();
    let range = DiffTarget::Range(first, tip);
    let committed = repo
        .export_patch(&range, &repo.changes(&range, &c).unwrap(), &c)
        .unwrap();
    assert_eq!(staged, committed);
}

#[test]
fn export_refuses_ignored_files_external_filters_and_widening_pathspecs() {
    let f = Fixture::new();
    fs::create_dir(f.0.join("folder")).unwrap();
    f.save("folder/a", b"first");
    f.git(&["add", "folder"]);
    f.commit();
    f.save("folder/a", b"other");
    f.save(".gitignore", b"private\n");
    f.save("private", b"not selected");
    f.save(".gitattributes", b"folder/a filter=forbidden\n");
    f.config("[filter \"forbidden\"]\n clean = echo accidental > ran-filter\n");
    let c = CancelToken::new();
    let repo = Git::default().open(&f.0, &c).unwrap();
    assert!(
        repo.export_patch(&DiffTarget::Worktree, &[file("folder/a")], &c)
            .is_err()
    );
    assert!(
        repo.export_patch(&DiffTarget::Worktree, &[file("folder")], &c)
            .is_err()
    );
    assert!(!f.0.join("ran-filter").exists());
    let ignored = Change {
        index: '?',
        worktree: '?',
        ..file("private")
    };
    assert!(
        repo.export_patch(&DiffTarget::Untracked, &[ignored], &c)
            .is_err()
    );
    assert!(
        repo.export_patch(&DiffTarget::Commit("HEAD".into()), &[file("folder")], &c)
            .is_err()
    );
}

#[test]
fn file_walk_preserves_prior_paths_and_deleted_attribution() {
    let f = Fixture::new();
    let cancel = CancelToken::new();
    let first = "旧 名称.rs";
    let middle = "middle.rs";
    let last = "最后.rs";
    f.save(first, b"original\nsecond\nthird\n");
    f.git(&["add", "--", first]);
    let root = f.commit();
    f.git(&["mv", "--", first, middle]);
    f.commit();
    f.save(middle, b"original\nchanged\nthird\n");
    f.git(&["add", "--", middle]);
    let modified = f.commit();
    f.git(&["mv", "--", middle, last]);
    let renamed = f.commit();
    f.git(&["rm", "--", last]);
    let deleted = f.commit();
    let repo = Git::default().open(&f.0, &cancel).unwrap();
    let page = repo
        .file_history_page(Path::new(last), Some(&deleted), 10, &cancel)
        .unwrap();
    assert_eq!(page.entries.len(), 5);
    assert!(!page.has_more);
    assert_eq!(page.entries[0].kind, 'D');
    assert_eq!(
        page.entries[1].previous_path.as_deref(),
        Some(Path::new(middle))
    );
    assert_eq!(page.entries[1].similarity, Some(100));
    assert_eq!(page.entries[2].path, Path::new(middle));
    assert_eq!(
        page.entries[3].previous_path.as_deref(),
        Some(Path::new(first))
    );
    assert_eq!(page.entries[4].path, Path::new(first));
    assert_eq!(page.entries[4].id, root);
    assert!(page.entries[4].parents.is_empty());
    let limited = repo
        .file_history_page(Path::new(last), Some(&renamed), 2, &cancel)
        .unwrap();
    assert_eq!(limited.entries.len(), 2);
    assert!(limited.has_more);
    for item in &page.entries {
        let data = repo
            .export_patch(
                &DiffTarget::Commit(item.id.clone()),
                &[item.change()],
                &cancel,
            )
            .unwrap();
        assert!(data.starts_with(b"diff --git "));
    }
    let attributed = repo
        .blame_change(
            &DiffTarget::Commit(deleted),
            &page.entries[0].change(),
            &cancel,
        )
        .unwrap();
    assert_eq!(attributed.source, PreviewSource::Tree(renamed));
    assert_eq!(attributed.lines[0].path, Path::new(first));
    assert_eq!(attributed.lines[0].id, root);
    assert_eq!(attributed.lines[1].id, modified);
    assert_eq!(attributed.lines[1].path, Path::new(middle));
}

#[test]
fn blame_reads_staged_and_unstaged_snapshots_independently() {
    let f = Fixture::new();
    let c = CancelToken::new();
    f.save("mixed.txt", b"first\nsecond\n\xff\n");
    f.git(&["add", "mixed.txt"]);
    let head = f.commit();
    f.save("mixed.txt", b"first\nstaged\n\xff\n");
    f.git(&["add", "mixed.txt"]);
    f.save("mixed.txt", b"working\nstaged\n\xff\n");
    let repo = Git::default().open(&f.0, &c).unwrap();
    let change = &repo.status(&c).unwrap()[0];
    let staged = repo.blame_change(&DiffTarget::Staged, change, &c).unwrap();
    let working = repo
        .blame_change(&DiffTarget::Worktree, change, &c)
        .unwrap();
    assert_eq!(staged.source, PreviewSource::Index);
    assert_eq!(working.source, PreviewSource::WorkingTree);
    assert_eq!(staged.lines[0].id, head);
    assert_eq!(staged.lines[0].text, "first");
    assert_eq!(staged.lines[1].text, "staged");
    assert!(staged.lines[1].is_uncommitted());
    assert_eq!(staged.lines[2].raw_text(), b"\xff");
    assert_eq!(working.lines[0].text, "working");
    assert!(working.lines[0].is_uncommitted());
    assert_eq!(working.lines[2].id, head);
}

#[test]
fn blame_uses_committed_name_when_an_index_rename_has_new_disk_edits() {
    let f = Fixture::new();
    let c = CancelToken::new();
    f.save("before.rs", b"keep\nold\n");
    f.git(&["add", "before.rs"]);
    let head = f.commit();
    f.git(&["mv", "before.rs", "after.rs"]);
    f.save("after.rs", b"keep\nunstaged\n");
    let repo = Git::default().open(&f.0, &c).unwrap();
    let change = &repo.status(&c).unwrap()[0];
    assert_eq!(change.index, 'R');
    let staged = repo.blame_change(&DiffTarget::Staged, change, &c).unwrap();
    let current = repo
        .blame_change(&DiffTarget::Worktree, change, &c)
        .unwrap();
    assert_eq!(staged.lines[1].id, head);
    assert_eq!(staged.lines[1].path, Path::new("before.rs"));
    assert_eq!(current.lines[0].id, head);
    assert!(current.lines[1].is_uncommitted());
    assert_eq!(current.lines[1].text, "unstaged");
}

#[cfg(windows)]
#[test]
fn local_lfs_preview_requires_exact_bytes_and_uses_the_shared_store_only() {
    use revgrove_git::LfsPreview;
    let f = Fixture::new();
    f.save("seed", b"seed");
    f.git(&["add", "seed"]);
    f.commit();
    f.git(&["worktree", "add", "--quiet", "--detach", "linked", "HEAD"]);
    f.config("[alias]\n lfs = !echo unexpected > preview-tool-ran\n[filter \"lfs\"]\n smudge = echo unexpected > preview-filter-ran\n clean = echo unexpected > preview-filter-ran\n");
    let c = CancelToken::new();
    let repo = Git::default().open(&f.0, &c).unwrap();
    let linked = Git::default().open(f.0.join("linked"), &c).unwrap();
    assert_ne!(linked.git_dir, repo.git_dir);
    assert_eq!(linked.common_dir, repo.common_dir);
    let oid = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let dir = repo.common_dir.join("lfs/objects/ba/78");
    let object = dir.join(oid);
    let read =
        |repo: &revgrove_git::Repository, size| repo.local_lfs_preview(oid, size, &c).unwrap();
    for invalid in ["../other", "abcd", &"z".repeat(64)] {
        assert!(repo.local_lfs_preview(invalid, 3, &c).is_err());
    }
    assert!(matches!(
        read(&repo, PREVIEW_LIMIT + 1),
        LfsPreview::TooLarge
    ));
    assert!(matches!(read(&repo, 3), LfsPreview::Missing));
    fs::create_dir_all(&dir).unwrap();
    fs::write(&object, b"abc").unwrap();
    assert!(matches!(read(&repo,3),LfsPreview::Verified(v) if v==b"abc"));
    assert!(matches!(read(&linked,3),LfsPreview::Verified(v) if v==b"abc"));
    assert!(matches!(read(&repo, 4), LfsPreview::Mismatch));
    fs::write(&object, b"xyz").unwrap();
    assert!(matches!(read(&repo, 3), LfsPreview::Mismatch));
    fs::write(&object, b"abc").unwrap();
    let alias = dir.join("elsewhere");
    fs::hard_link(&object, &alias).unwrap();
    assert!(matches!(read(&repo, 3), LfsPreview::Unavailable));
    fs::remove_file(alias).unwrap();
    f.config("[lfs]\n storage = custom-cache\n");
    assert!(matches!(read(&repo, 3), LfsPreview::CustomStorage));
    assert!(matches!(read(&linked, 3), LfsPreview::CustomStorage));
    for root in [&repo.root, &linked.root] {
        assert!(!root.join("preview-tool-ran").exists());
        assert!(!root.join("preview-filter-ran").exists());
    }
    c.cancel();
    assert!(matches!(repo.local_lfs_preview(oid,3,&c), Err(e) if e.kind==ErrorKind::Cancelled));
}

#[test]
fn paged_65_mib_git_blob_is_lazy_seekable_and_disk_budget_is_released() {
    use revgrove_git::PreviewStorage;
    use std::io::{Seek, SeekFrom};
    let f = Fixture::new();
    let c = CancelToken::new();
    let name = "paging.txt";
    let size = 65 * 1024 * 1024;
    let mut data = fs::File::create(f.0.join(name)).unwrap();
    let block = vec![b'x'; 1024 * 1024];
    for _ in 0..65 {
        data.write_all(&block).unwrap();
    }
    let marker = "跨页中文最后一段".as_bytes();
    let start = size - marker.len() as u64;
    data.seek(SeekFrom::Start(start)).unwrap();
    data.write_all(marker).unwrap();
    data.seek(SeekFrom::Start(65534)).unwrap();
    data.write_all("中文".as_bytes()).unwrap();
    drop(data);
    f.git(&["add", name]);
    let rev = f.commit();
    let repo = Git::default().open(&f.0, &c).unwrap();
    let pair = repo
        .preview_change(&DiffTarget::Commit(rev), &file(name), &c)
        .unwrap();
    let source = repo.paged_file(pair.new.unwrap(), &c).unwrap();
    assert_eq!(source.storage(), PreviewStorage::Prefix);
    assert_eq!(source.read(0..8, &c).unwrap(), b"xxxxxxxx");
    assert_eq!(source.storage(), PreviewStorage::Prefix);
    assert_eq!(
        source
            .find("中文".as_bytes(), 0..source.len(), 0, false, &c)
            .unwrap(),
        Some(65534..65540)
    );
    assert_eq!(source.read(start..size, &c).unwrap(), marker);
    assert!(matches!(
        source.storage(),
        PreviewStorage::TemporaryWindow | PreviewStorage::MemoryWindow
    ));
    assert_eq!(
        source.read(start - 1000..start - 900, &c).unwrap(),
        vec![b'x'; 100]
    );
    assert_eq!(
        source.find(marker, 0..size, size, true, &c).unwrap(),
        Some(start..size)
    );
    let tmp = || {
        std::env::temp_dir()
            .read_dir()
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(&format!("sg-blob-{}-", std::process::id()))
            })
    };
    #[cfg(windows)]
    if source.storage() == PreviewStorage::TemporaryWindow {
        assert!(tmp());
    }
    drop(source);
    assert!(!tmp());
}

#[test]
fn paged_worktree_reads_detect_same_length_edits_and_replacements() {
    let f = Fixture::new();
    let name = "live.bin";
    f.save(name, b"old\0");
    let c = CancelToken::new();
    let repo = Git::default().open(&f.0, &c).unwrap();
    let current = || {
        let pair = repo
            .preview_change(&DiffTarget::Untracked, &file(name), &c)
            .unwrap();
        repo.paged_file(pair.new.unwrap(), &c).unwrap()
    };
    let source = current();
    assert_eq!(source.read(0..4, &c).unwrap(), b"old\0");
    std::thread::sleep(std::time::Duration::from_millis(20));
    f.save(name, b"new\0");
    assert!(source.read(0..4, &c).is_err());
    let second = current();
    fs::rename(f.0.join(name), f.0.join("kept.bin")).unwrap();
    f.save(name, b"new\0");
    assert!(second.read(0..4, &c).is_err());
    assert_eq!(fs::read(f.0.join(name)).unwrap(), b"new\0");
}
