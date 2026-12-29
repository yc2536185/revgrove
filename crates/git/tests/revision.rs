//! Real Git object and reference queries against fresh, local-only fixtures.
#[path = "revision/archive.rs"]
mod archive;
#[path = "revision/commit_signature.rs"]
mod commit_signature;
#[path = "revision/history_relations.rs"]
mod history_relations;
#[path = "revision/mail_patch.rs"]
mod mail_patch;
use revgrove_git::{
    CancelToken, ErrorKind, Git, HistoryScope, REFLOG_LIMIT, REVISION_EXPORT_LIMIT,
    REVISION_PREVIEW_LIMIT, Repository, STATS_LIMIT, TreeKind,
};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU32, Ordering},
};

struct Sample {
    dir: PathBuf,
    root: PathBuf,
    token: CancelToken,
}
impl Sample {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "sg-revision-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        let root = dir.join("项目");
        fs::create_dir(&root).unwrap();
        fs::create_dir(dir.join("empty")).unwrap();
        let s = Self {
            dir,
            root,
            token: CancelToken::new(),
        };
        s.git(&["init", "-q", "-b", "main", "."]);
        let mut cfg = OpenOptions::new()
            .append(true)
            .open(s.root.join(".git/config"))
            .unwrap();
        writeln!(cfg,"[user]\n name = 测试作者\n email = test@example.invalid\n[core]\n autocrlf = false\n[commit]\n gpgsign = false").unwrap();
        s
    }

    fn git(&self, args: &[&str]) -> String {
        let mut cmd = Command::new("git");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        for (name, _) in std::env::vars_os() {
            if name
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("GIT_")
            {
                cmd.env_remove(name);
            }
        }
        let out = cmd
            .current_dir(&self.root)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.dir.join("none"))
            .env("GIT_ALLOW_PROTOCOL", "file")
            .env("GIT_TEMPLATE_DIR", self.dir.join("empty"))
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_EDITOR", ":")
            .env("GIT_AUTHOR_DATE", "2001-01-01T18:00:00+0800")
            .env("GIT_COMMITTER_DATE", "2020-03-20T08:45:12+0800")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout)
            .unwrap()
            .trim_end()
            .to_string()
    }

    fn commit(&self, path: &str, data: &[u8], msg: &str) -> String {
        let dest = self.root.join(path);
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::write(dest, data).unwrap();
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", msg]);
        self.git(&["rev-parse", "HEAD"])
    }
    fn open(&self) -> Repository {
        Git::default().open(&self.root, &self.token).unwrap()
    }
}
impl Drop for Sample {
    fn drop(&mut self) {
        let path = self.dir.canonicalize().unwrap();
        assert_eq!(
            path.parent(),
            Some(std::env::temp_dir().canonicalize().unwrap().as_path())
        );
        assert!(
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("sg-revision-")
        );
        fs::remove_dir_all(path).unwrap();
    }
}

#[test]
fn browse_one_level_and_read_chinese_literal_names_without_touching_checkout() {
    let s = Sample::new();
    let name = "中文 [x]/-测试 文件.txt";
    let original = "第一行\r\n不可变\n".as_bytes();
    let commit = s.commit(name, original, "中文历史");
    s.commit("root", b"new", "next");
    fs::write(s.root.join(name), "工作区修改").unwrap();
    let repo = s.open();
    let before = s.git(&["status", "--porcelain"]);
    let root = repo.tree_entries(&commit, Path::new(""), &s.token).unwrap();
    assert_eq!(root.len(), 1);
    assert_eq!(root[0].kind, TreeKind::Directory);
    assert_eq!(root[0].path, Path::new("中文 [x]"));
    let entries = repo.tree_entries(&commit, &root[0].path, &s.token).unwrap();
    assert_eq!(entries[0].path, Path::new(name));
    let file = repo.revision_file(&entries[0], &s.token).unwrap();
    assert_eq!(file.bytes, original);
    assert_eq!(file.complete_text(), std::str::from_utf8(original).ok());
    assert!(!file.binary());
    let output = s.dir.join("导出.txt");
    assert_eq!(
        repo.export_revision_file(&entries[0], &output, &s.token)
            .unwrap(),
        original.len() as u64
    );
    assert_eq!(fs::read(&output).unwrap(), original);
    fs::write(&output, b"saved by another app").unwrap();
    assert!(
        repo.export_revision_file(&entries[0], &output, &s.token)
            .is_err()
    );
    assert_eq!(fs::read(&output).unwrap(), b"saved by another app");
    for dest in [
        s.root.join("do-not-create"),
        s.root.join(".git/do-not-create"),
        PathBuf::from("relative.txt"),
    ] {
        assert!(
            repo.export_revision_file(&entries[0], &dest, &s.token)
                .is_err()
        );
    }
    for dir in ["../outside", ".git", "/absolute", "bad\0path"] {
        assert!(
            repo.tree_entries(&commit, Path::new(dir), &s.token)
                .is_err()
        );
    }
    assert!(repo.tree_entries("--all", Path::new(""), &s.token).is_err());
    assert_eq!(s.git(&["status", "--porcelain"]), before);
}

#[test]
fn binary_data_symlinks_and_gitlinks_are_distinct() {
    let s = Sample::new();
    let data = b"\0\xff\r\nbinary";
    let head = s.commit("file.bin", data, "binary");
    let blob = s.git(&["rev-parse", "HEAD:file.bin"]);
    s.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        "120000",
        &blob,
        "link",
    ]);
    s.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        "160000",
        &head,
        "module",
    ]);
    s.git(&["commit", "-qm", "link metadata"]);
    let repo = s.open();
    let root = repo
        .tree_entries(repo.head.as_deref().unwrap(), Path::new(""), &s.token)
        .unwrap();
    assert_eq!(root.len(), 3);
    for item in root {
        match item.kind {
            TreeKind::File => {
                let file = repo.revision_file(&item, &s.token).unwrap();
                assert!(file.binary());
                assert_eq!(file.complete_text(), None);
                let dest = s.dir.join("copy.bin");
                repo.export_revision_file(&item, &dest, &s.token).unwrap();
                assert_eq!(fs::read(dest).unwrap(), data);
            }
            TreeKind::Symlink | TreeKind::Submodule => {
                assert!(repo.revision_file(&item, &s.token).is_err());
                assert!(
                    repo.export_revision_file(&item, &s.dir.join("unsafe"), &s.token)
                        .is_err()
                );
            }
            TreeKind::Directory => panic!("unexpected directory"),
        }
    }
}

#[test]
fn exporting_blobs_protects_sibling_worktrees_and_supports_long_extensionless_names() {
    let s = Sample::new();
    let id = s.commit("data", b"unchanged", "base");
    let linked = s.dir.join("其他工作树");
    s.git(&[
        "worktree",
        "add",
        "--detach",
        "-q",
        linked.to_str().unwrap(),
        "HEAD",
    ]);
    let main = s.open();
    let other = Git::default().open(&linked, &s.token).unwrap();
    let entry = main
        .tree_entries(&id, Path::new(""), &s.token)
        .unwrap()
        .pop()
        .unwrap();
    for (repo, target) in [(&main, &linked), (&other, &s.root)] {
        let path = target.join("do-not-write");
        assert!(repo.export_revision_file(&entry, &path, &s.token).is_err());
        assert!(!path.exists());
    }
    for name in [
        "NUL.txt",
        "LPT².bin",
        "COM1",
        "conin$.txt",
        "out:stream",
        "end.",
        "end ",
        ".GiT/a",
        "empty/../escaped",
    ] {
        assert!(
            other
                .export_revision_file(&entry, &s.dir.join(name), &s.token)
                .is_err(),
            "{name}"
        );
    }
    let mut parent = s.dir.join("save");
    while parent.to_string_lossy().encode_utf16().count() < 315 {
        parent.push("长目录-1234567");
    }
    fs::create_dir_all(&parent).unwrap();
    let dest = parent.join("中文无扩展名");
    let cancel = CancelToken::new();
    cancel.cancel();
    assert_eq!(
        other
            .export_revision_file(&entry, &dest, &cancel)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    assert!(!dest.exists());
    assert_eq!(
        other.export_revision_file(&entry, &dest, &s.token).unwrap(),
        9
    );
    assert_eq!(fs::read(dest).unwrap(), b"unchanged");
    assert_eq!(s.git(&["status", "--porcelain"]), "");
    assert!(other.status(&s.token).unwrap().is_empty());
}

#[cfg(windows)]
#[test]
fn export_preflight_rejects_a_directory_open_for_rename_then_allows_retry() {
    use std::os::windows::fs::OpenOptionsExt;
    let s = Sample::new();
    let id = s.commit("data", b"sample", "base");
    let repo = s.open();
    let entry = repo
        .tree_entries(&id, Path::new(""), &s.token)
        .unwrap()
        .pop()
        .unwrap();
    let dir = s.dir.join("另存 目录");
    fs::create_dir(&dir).unwrap();
    let zip = dir.join("archive.zip");
    let copy = dir.join("copy");
    let pending = OpenOptions::new()
        .access_mode(0x0001_0000) // DELETE, as for a pending rename
        .custom_flags(0x0200_0000) // FILE_FLAG_BACKUP_SEMANTICS
        .open(&dir)
        .unwrap();
    assert!(
        repo.preview_archive(&id, Path::new(""), &zip, &s.token)
            .is_err()
    );
    assert!(repo.export_revision_file(&entry, &copy, &s.token).is_err());
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    drop(pending);
    let review = repo
        .preview_archive(&id, Path::new(""), &zip, &s.token)
        .unwrap();
    // No directory handles should remain across the review gesture.
    let moved = s.dir.join("renamed");
    fs::rename(&dir, &moved).unwrap();
    assert!(review.publish(&s.token).is_err());
    assert_eq!(fs::read_dir(&moved).unwrap().count(), 0);
    fs::rename(&moved, &dir).unwrap();
    repo.export_revision_file(&entry, &copy, &s.token).unwrap();
    assert_eq!(fs::read(copy).unwrap(), b"sample");
    repo.preview_archive(&id, Path::new(""), &zip, &s.token)
        .unwrap()
        .publish(&s.token)
        .unwrap();
    assert!(zip.is_file());
}

#[cfg(any(windows, unix))]
#[test]
fn redirected_parent_is_rejected_for_archive_and_blob_export() {
    let s = Sample::new();
    let id = s.commit("data", b"untouched", "base");
    let repo = s.open();
    let entry = repo
        .tree_entries(&id, Path::new(""), &s.token)
        .unwrap()
        .pop()
        .unwrap();
    let link = s.dir.join("redirect");
    let real = s.dir.join("output");
    fs::create_dir_all(real.join("nested")).unwrap();
    #[cfg(windows)]
    {
        // Test fixture only. A local directory junction needs no elevation
        // or developer mode. Pass both generated paths as environment data.
        use std::os::windows::process::CommandExt;
        let shell = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join("System32/WindowsPowerShell/v1.0/powershell.exe");
        let result=Command::new(shell).creation_flags(0x0800_0000)
            .env("REVGROVE_TEST_LINK",&link).env("REVGROVE_TEST_DIR",&real)
            .args(["-NoProfile","-NonInteractive","-Command",
                "$null=New-Item -ItemType Junction -Path $env:REVGROVE_TEST_LINK -Target $env:REVGROVE_TEST_DIR -ErrorAction Stop"])
            .output().unwrap();
        assert!(
            result.status.success(),
            "junction setup: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real, &link).unwrap();
    assert!(link.join("nested").is_dir());
    assert!(
        repo.export_revision_file(&entry, &link.join("nested/copy"), &s.token)
            .is_err()
    );
    assert!(
        repo.preview_archive(&id, Path::new(""), &link.join("nested/copy.zip"), &s.token)
            .is_err()
    );
    assert_eq!(fs::read_dir(real.join("nested")).unwrap().count(), 0);
    #[cfg(windows)]
    fs::remove_dir(&link).unwrap();
    #[cfg(unix)]
    fs::remove_file(&link).unwrap();
    assert!(real.join("nested").is_dir());
}

#[test]
fn prefix_is_bounded_and_never_exported_as_a_complete_file() {
    let s = Sample::new();
    let data = vec![b'x'; REVISION_PREVIEW_LIMIT + 37];
    let id = s.commit("large", &data, "large");
    let repo = s.open();
    let item = repo
        .tree_entries(&id, Path::new(""), &s.token)
        .unwrap()
        .pop()
        .unwrap();
    let file = repo.revision_file(&item, &s.token).unwrap();
    assert_eq!(file.bytes.len(), REVISION_PREVIEW_LIMIT);
    assert!(file.truncated());
    assert!(file.complete_text().is_none());
    let full = s.dir.join("whole");
    repo.export_revision_file(&item, &full, &s.token).unwrap();
    assert_eq!(fs::read(full).unwrap(), data);
    let huge = s.root.join("large");
    fs::File::create(&huge)
        .unwrap()
        .set_len(REVISION_EXPORT_LIMIT + 1)
        .unwrap();
    s.git(&["add", "--", "large"]);
    s.git(&["commit", "-qm", "beyond export limit"]);
    let id = s.git(&["rev-parse", "HEAD"]);
    let item = repo
        .tree_entries(&id, Path::new(""), &s.token)
        .unwrap()
        .pop()
        .unwrap();
    let dest = s.dir.join("refused");
    assert_eq!(
        repo.export_revision_file(&item, &dest, &s.token)
            .unwrap_err()
            .kind,
        ErrorKind::OutputLimit
    );
    assert!(!dest.exists());
    let cancel = CancelToken::new();
    cancel.cancel();
    assert_eq!(
        repo.revision_file(&item, &cancel).unwrap_err().kind,
        ErrorKind::Cancelled
    );
    assert!(repo.export_revision_file(&item, &dest, &cancel).is_err());
    assert!(!dest.exists());
}

#[test]
fn hosted_links_are_local_allowlisted_and_never_use_redacted_fetch_or_push_addresses() {
    let s = Sample::new();
    let id = s.commit("test", b"one", "refs #42 !3");
    s.git(&["switch", "-qc", "topic/中文#v1"]);
    for (name, url) in [
        ("origin", "git@github.com:sample/demo.git"),
        ("same", "https://github.com/sample/demo.git"),
        ("lab", "ssh://git@gitlab.com/sample/group/demo.git"),
        (
            "credential",
            "https://someone:example@github.com/sample/reject.git",
        ),
        ("query", "https://github.com/sample/query?key=example"),
        ("spoof", "https://github.com.invalid/sample/veto.git"),
        ("fragment", "https://gitlab.com/nested/bad.git#fragment"),
        ("ambiguous", "https://github.com/a/b.git"),
    ] {
        s.git(&["config", "--local", &format!("remote.{name}.url"), url]);
    }
    s.git(&[
        "config",
        "--local",
        "--add",
        "remote.ambiguous.url",
        "https://github.com/a/c.git",
    ]);
    s.git(&[
        "config",
        "--local",
        "remote.query.pushurl",
        "https://github.com/a/push.git",
    ]);
    let repo = s.open();
    let links = repo.hosted_links(&id, "refs #42 !3", &s.token).unwrap();
    assert_eq!(links.len(), 2);
    assert_eq!(
        links[0].commit,
        format!("https://github.com/sample/demo/commit/{id}")
    );
    assert_eq!(links[0].issues.len(), 1);
    assert_eq!(links[1].issues.len(), 2);
    assert!(
        links[0]
            .request
            .as_ref()
            .unwrap()
            .ends_with("topic%2F%E4%B8%AD%E6%96%87%23v1?expand=1")
    );
    assert!(!format!("{links:?}").contains("sample/"));
    s.git(&["switch", "-q", "--detach"]);
    assert!(
        repo.hosted_links(&id, "", &s.token)
            .unwrap()
            .iter()
            .all(|p| p.request.is_none())
    );
    assert!(repo.hosted_links("--all", "", &s.token).is_err());
    let token = CancelToken::new();
    token.cancel();
    assert_eq!(
        repo.hosted_links(&id, "", &token).unwrap_err().kind,
        ErrorKind::Cancelled
    );
    assert_eq!(s.git(&["rev-parse", "HEAD"]), id);
    assert_eq!(s.git(&["status", "--porcelain"]), "");
}

#[test]
fn history_activity_deduplicates_authors_and_binds_literal_path_results_to_real_ids() {
    let s = Sample::new();
    let first = s.commit("目录/-old [x].dat", b"a", "one");
    s.git(&["config", "user.name", "Other"]);
    s.git(&["config", "user.email", "other@example.invalid"]);
    let second = s.commit("目录/-old [x].dat", b"b", "two");
    s.commit("unrelated", b"else", "outside");
    s.git(&["config", "user.email", "OTHER@example.invalid"]);
    let last = s.commit("目录/-old [x].dat", b"c", "three");
    let before = s.git(&["status", "--porcelain"]);
    let repo = s.open();
    let scope = HistoryScope::Current;
    let path = Some(Path::new("目录/-old [x].dat"));
    let stats = repo.history_activity(&scope, path, 20, &s.token).unwrap();
    assert_eq!(
        (stats.commits, stats.authors.len(), stats.records.len()),
        (3, 2, 3)
    );
    assert_eq!(
        stats.records.iter().map(|r| &r.oid).collect::<Vec<_>>(),
        [&last, &second, &first]
    );
    assert_eq!(
        stats.records.iter().map(|r| r.author).collect::<Vec<_>>(),
        [0, 0, 1]
    );
    assert_eq!(stats.records[0].subject, "three");
    assert_eq!(stats.authors[stats.records[2].author].name, "测试作者");
    assert!(
        repo.history_stats(&scope, 50, &s.token)
            .unwrap()
            .records
            .is_empty()
    );
    assert_eq!(
        repo.history_activity(&scope, Some(Path::new("目录")), 10, &s.token)
            .unwrap()
            .commits,
        3
    );
    let partial = repo.history_activity(&scope, path, 1, &s.token).unwrap();
    assert!(partial.truncated && partial.records.len() == 1);
    for bad in ["../data", "bad\0path", "/abs"] {
        assert_eq!(
            repo.history_activity(&scope, Some(Path::new(bad)), 20, &s.token)
                .unwrap_err()
                .kind,
            ErrorKind::InvalidInput
        );
    }
    assert_eq!(s.git(&["status", "--porcelain"]), before);
}

#[test]
fn reflog_uses_event_time_and_stats_use_reachable_authors_and_utc_days() {
    let s = Sample::new();
    let repo = s.open();
    assert_eq!(
        repo.history_stats(&HistoryScope::Current, 100, &s.token)
            .unwrap()
            .commits,
        0
    );
    assert!(repo.head_reflog(10, &s.token).unwrap().entries.is_empty());
    let root = s.commit("base", b"first", "首个提交");
    s.git(&["switch", "-q", "-c", "other"]);
    s.commit("other", b"side", "side");
    s.git(&["switch", "-q", "main"]);
    s.git(&["switch", "-q", "-c", "topic"]);
    fs::write(s.root.join("second"), "second").unwrap();
    s.git(&["add", "second"]);
    s.git(&[
        "commit",
        "-qm",
        "feature",
        "--author=Other <other@example.invalid>",
    ]);
    s.git(&["switch", "-q", "main"]);
    s.git(&["merge", "--no-ff", "-qm", "合并 topic", "topic"]);
    let repo = s.open();
    let all = repo
        .history_stats(&HistoryScope::All, 100, &s.token)
        .unwrap();
    let current = repo
        .history_stats(&HistoryScope::Current, 100, &s.token)
        .unwrap();
    assert_eq!((all.commits, current.commits, current.merges), (4, 3, 1));
    assert_eq!(current.authors.len(), 2);
    assert_eq!(current.authors[0].name, "测试作者");
    assert_eq!(current.authors[0].commits, 2);
    assert_eq!(current.days.len(), 1);
    assert_eq!(current.days[0].commits, 3);
    assert!(!current.truncated);
    let one = repo
        .history_stats(&HistoryScope::Tip(root), 1, &s.token)
        .unwrap();
    assert_eq!((one.commits, one.truncated), (1, false));
    let short = repo
        .history_stats(&HistoryScope::Current, 2, &s.token)
        .unwrap();
    assert_eq!((short.commits, short.truncated), (2, true));
    let log = repo.head_reflog(2, &s.token).unwrap();
    assert_eq!(log.entries.len(), 2);
    assert!(log.truncated);
    let top = &log.entries[0];
    assert_eq!(top.id, repo.head.clone().unwrap());
    assert_eq!(top.selector, "HEAD@{0}");
    assert!(top.message.contains("topic"));
    assert_eq!(top.timezone, "+0800");
    assert!(top.timestamp > current.latest.unwrap());
    assert!(
        repo.history_stats(&HistoryScope::All, STATS_LIMIT + 1, &s.token)
            .is_err()
    );
    assert!(repo.head_reflog(REFLOG_LIMIT + 1, &s.token).is_err());
    assert!(
        repo.history_stats(&HistoryScope::Tip("--branches".into()), 1, &s.token)
            .is_err()
    );
    let cancel = CancelToken::new();
    cancel.cancel();
    assert_eq!(
        repo.head_reflog(1, &cancel).unwrap_err().kind,
        ErrorKind::Cancelled
    );
    assert_eq!(
        repo.history_stats(&HistoryScope::All, 1, &cancel)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
}

#[test]
fn linked_worktree_reflog_and_statistics_use_that_checkouts_head() {
    let s = Sample::new();
    let old = s.commit("a", b"first", "first");
    let new = s.commit("a", b"second", "second");
    let linked = s.dir.join("linked");
    s.git(&[
        "worktree",
        "add",
        "-q",
        "--detach",
        linked.to_str().unwrap(),
        &old,
    ]);
    let repo = s.open();
    let sibling = repo.git().open(&linked, &s.token).unwrap();
    assert_eq!(repo.common_dir, sibling.common_dir);
    assert_ne!(repo.git_dir, sibling.git_dir);
    assert_eq!(repo.head_reflog(1, &s.token).unwrap().entries[0].id, new);
    assert_eq!(sibling.head_reflog(1, &s.token).unwrap().entries[0].id, old);
    assert_eq!(
        sibling
            .history_stats(&HistoryScope::Current, 100, &s.token)
            .unwrap()
            .commits,
        1
    );
    assert_eq!(
        sibling
            .history_stats(&HistoryScope::All, 100, &s.token)
            .unwrap()
            .commits,
        2
    );
}

#[test]
fn commit_details_bind_metadata_and_first_parent_stats_without_touching_the_index() {
    let s = Sample::new();
    let initial = s.commit("源文件.rs", b"one\ntwo\n", "第一条\n\n正文末尾\n\n说明");
    let repo = s.open();
    let root = repo.commit_details(&initial, &s.token).unwrap();
    assert_eq!(root.oid, initial);
    assert_eq!(root.tree, s.git(&["rev-parse", "HEAD^{tree}"]));
    assert_eq!(root.author.name, "测试作者");
    assert!(root.author.date.starts_with("2001-01-01"));
    assert!(root.committer.date.starts_with("2020-03-20"));
    assert_eq!(root.message, "第一条\n\n正文末尾\n\n说明\n");
    assert!(root.parents.is_empty());
    assert_eq!(
        (root.stats.files, root.stats.added, root.stats.removed),
        (1, 2, 0)
    );
    s.git(&["switch", "-qc", "topic"]);
    s.git(&["mv", "源文件.rs", "renamed.rs"]);
    let topic = s.commit("pic.bin", b"X\0Y", "topic");
    s.git(&["switch", "-q", "main"]);
    let main = s.commit("other", b"sample", "other");
    s.git(&["merge", "--no-ff", "-m", "merge-topic", "topic"]);
    let head = s.git(&["rev-parse", "HEAD"]);
    fs::write(s.root.join("renamed.rs"), "unsaved").unwrap();
    let before = fs::read(s.root.join(".git/index")).unwrap();
    let meta = s.open().commit_details(&head, &s.token).unwrap();
    assert_eq!(meta.parents, [main, topic]);
    assert_eq!(
        (meta.stats.files, meta.stats.binary, meta.stats.renamed),
        (2, 1, 1)
    );
    assert_eq!((meta.stats.added, meta.stats.removed), (0, 0));
    assert!(s.open().commit_details("HEAD", &s.token).is_err());
    let cancel = CancelToken::new();
    cancel.cancel();
    assert!(s.open().commit_details(&head, &cancel).is_err());
    assert_eq!(fs::read(s.root.join(".git/index")).unwrap(), before);
    assert_eq!(fs::read(s.root.join("renamed.rs")).unwrap(), b"unsaved");
}
