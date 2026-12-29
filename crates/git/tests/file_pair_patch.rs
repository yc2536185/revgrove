//! Exercise the exported artifact with a second repository that cannot see
//! the original object database. No commands run against the project checkout.
use revgrove_git::{CancelToken, ErrorKind, FilePairPatch, FileRevision, Git, Repository};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

const OLD: &str = "历史 目录/-起点 [x] #%.txt";
const NEW: &str = "发布/+新 [1] 'a' & x.txt";
const OTHER: &str = "another.txt";
type File<'a> = (&'a str, &'a [u8], &'a str);

struct Fixture {
    dir: PathBuf,
    root: PathBuf,
    algorithm: &'static str,
    token: CancelToken,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.dir).unwrap();
    }
}

impl Fixture {
    fn new(algorithm: &'static str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "sg-pair-test-{}-{now}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        fs::create_dir(dir.join("empty")).unwrap();
        let fixture = Self {
            root: dir.join("source"),
            dir,
            algorithm,
            token: CancelToken::new(),
        };
        fixture.init(&fixture.root);
        fixture
    }

    fn run(&self, cwd: &Path, args: &[&str], input: Option<&[u8]>) -> Output {
        assert!(cwd.starts_with(&self.dir));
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
        cmd.current_dir(cwd)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.dir.join("none"))
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("GIT_TEMPLATE_DIR", self.dir.join("empty"))
            .env("GIT_CEILING_DIRECTORIES", &self.dir)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "")
            .args([
                "--literal-pathspecs",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "user.name=Fixture",
                "-c",
                "core.autocrlf=false",
            ])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        if let Some(bytes) = input {
            child.stdin.take().unwrap().write_all(bytes).unwrap();
        }
        child.wait_with_output().unwrap()
    }

    fn git(&self, cwd: &Path, args: &[&str], input: Option<&[u8]>) -> String {
        let output = self.run(cwd, args, input);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .unwrap()
            .trim_end()
            .to_owned()
    }

    fn init(&self, root: &Path) {
        fs::create_dir(root).unwrap();
        self.git(
            root,
            &[
                "init",
                "-q",
                "-b",
                "main",
                &format!("--object-format={}", self.algorithm),
            ],
            None,
        );
    }

    fn stage(&self, root: &Path, (path, data, mode): File<'_>) {
        let oid = self.git(root, &["hash-object", "-w", "--stdin"], Some(data));
        self.git(
            root,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("{mode},{oid},{path}"),
            ],
            None,
        );
    }

    fn index(&self, root: &Path, file: Option<File<'_>>, other: &[u8]) {
        self.git(root, &["read-tree", "--empty"], None);
        self.stage(root, (OTHER, other, "100644"));
        if let Some(file) = file {
            self.stage(root, file);
        }
    }

    fn commit(&self, name: &str, file: Option<File<'_>>, other: &[u8]) -> FileRevision {
        self.index(&self.root, file, other);
        self.finish(name, file.is_none())
    }

    fn finish(&self, name: &str, deleted: bool) -> FileRevision {
        self.git(
            &self.root,
            &[
                "commit",
                "-q",
                "--allow-empty",
                "--no-gpg-sign",
                "-m",
                "snapshot",
            ],
            None,
        );
        FileRevision {
            commit: self.git(&self.root, &["rev-parse", "HEAD"], None),
            path: name.into(),
            deleted,
        }
    }

    fn open(&self) -> Repository {
        Git::default().open(&self.root, &self.token).unwrap()
    }

    fn preview(&self, a: &FileRevision, b: &FileRevision, stem: &str) -> FilePairPatch {
        let path = self.dir.join(format!("{stem}.patch"));
        let result = self
            .open()
            .preview_file_pair_patch(a, b, &path, &self.token)
            .unwrap();
        assert!(!path.exists());
        assert_eq!(result.endpoints()[0].revision, *a);
        assert_eq!(result.endpoints()[1].revision, *b);
        result
    }

    fn replay(&self, plan: &FilePairPatch, from: Option<File<'_>>, to: Option<File<'_>>) {
        plan.publish(&self.token).unwrap();
        let patch = plan.destination();
        assert_eq!(fs::read(patch).unwrap(), plan.bytes());
        let target = patch.with_extension("replay");
        self.init(&target);
        self.index(&target, from, b"unchanged independently\n");
        self.git(&target, &["checkout-index", "-f", "-u", "--all"], None);
        if let Some(oid) = &plan.endpoints()[1].oid
            && Some(oid) != plan.endpoints()[0].oid.as_ref()
        {
            assert!(
                !self
                    .run(&target, &["cat-file", "-e", oid], None)
                    .status
                    .success()
            );
        }
        let path = patch.to_str().unwrap();
        self.git(&target, &["apply", "--check", "--binary", "--", path], None);
        self.git(
            &target,
            &[
                "apply",
                "--index",
                "--binary",
                "--whitespace=nowarn",
                "--",
                path,
            ],
            None,
        );
        let actual = self.git(&target, &["write-tree"], None);
        if let Some((name, bytes, _)) = to {
            assert_eq!(fs::read(target.join(name)).unwrap(), bytes);
        }
        if let Some((name, _, _)) = from
            && to.is_none_or(|(next, _, _)| next != name)
        {
            assert!(!target.join(name).exists());
        }
        self.index(&target, to, b"unchanged independently\n");
        assert_eq!(actual, self.git(&target, &["write-tree"], None));
    }
}

#[test]
fn text_rename_and_reversal_exclude_other_changes_and_preserve_raw_whitespace() {
    let f = Fixture::new("sha1");
    let left: File = (OLD, b"one\r\n two \t\r\nno final newline", "100644");
    let middle: File = (OLD, b"one\n  two \nno final newline", "100644");
    let right: File = (NEW, middle.1, "100755");
    let a = f.commit(OLD, Some(left), b"unrelated old\n");
    let b = f.commit(OLD, Some(middle), b"unrelated middle\n");
    let c = f.commit(NEW, Some(right), b"unrelated new\n");
    fs::write(f.root.join("disk-only"), b"never included").unwrap();
    let index = fs::read(f.root.join(".git/index")).unwrap();
    for (start, end, from, to, name) in [
        (&a, &b, left, middle, "text"),
        (&b, &c, middle, right, "rename"),
        (&a, &c, left, right, "both"),
        (&c, &a, right, left, "reverse"),
    ] {
        let plan = f.preview(start, end, name);
        assert!(!plan.binary());
        assert_eq!(plan.endpoints()[0].mode.as_deref(), Some(from.2));
        assert_eq!(plan.endpoints()[1].mode.as_deref(), Some(to.2));
        let patch = String::from_utf8_lossy(plan.bytes());
        assert!(!patch.contains("unrelated") && !patch.contains(OTHER));
        f.replay(&plan, Some(from), Some(to));
    }
    assert_eq!(fs::read(f.root.join(".git/index")).unwrap(), index);
    assert_eq!(
        fs::read(f.root.join("disk-only")).unwrap(),
        b"never included"
    );
}

#[test]
fn binary_is_self_contained_in_a_new_repository_including_add_and_delete() {
    for algorithm in ["sha1", "sha256"] {
        let f = Fixture::new(algorithm);
        let left: File = (OLD, b"\0binary one\xff\n\x10", "100644");
        let right: File = (OLD, b"\0binary two\xfe\r\n", "100644");
        let a = f.commit(OLD, Some(left), b"one");
        let b = f.commit(OLD, Some(right), b"two");
        let gone = f.commit(OLD, None, b"three");
        for (start, end, from, to, name) in [
            (&a, &b, Some(left), Some(right), "binary"),
            (&b, &gone, Some(right), None, "remove"),
            (&gone, &b, None, Some(right), "new"),
        ] {
            let plan = f.preview(start, end, name);
            assert!(plan.binary());
            f.replay(&plan, from, to);
        }
    }
}

#[test]
fn mode_only_empty_file_and_lfs_pointer_are_exact() {
    let f = Fixture::new("sha1");
    let initial: File = (OLD, b"", "100644");
    let executable: File = (OLD, b"", "100755");
    let content = format!(
        "version https://git-lfs.github.com/spec/v1\noid sha256:{}\nsize 5000\n",
        "1".repeat(64)
    );
    let pointer: File = (OLD, content.as_bytes(), "100644");
    let absent = f.commit(OLD, None, b"one");
    let a = f.commit(OLD, Some(initial), b"two");
    let b = f.commit(OLD, Some(executable), b"three");
    let c = f.commit(OLD, Some(pointer), b"four");
    f.replay(&f.preview(&absent, &a, "empty"), None, Some(initial));
    f.replay(&f.preview(&a, &b, "chmod"), Some(initial), Some(executable));
    let plan = f.preview(&b, &c, "pointer");
    assert!(plan.endpoints()[1].lfs);
    f.replay(&plan, Some(executable), Some(pointer));
}

#[test]
fn name_reuse_does_not_leak_a_second_occupant_or_replace_an_existing_target() {
    let f = Fixture::new("sha1");
    let left: File = (OLD, b"same bytes\n", "100644");
    let right: File = (NEW, left.1, "100644");
    let a = f.commit(OLD, Some(left), b"one");
    f.index(&f.root, Some(right), b"two");
    f.stage(&f.root, (OLD, b"other occupant\n", "100644"));
    let b = f.finish(NEW, false);
    let plan = f.preview(&a, &b, "renamed");
    assert!(!String::from_utf8_lossy(plan.bytes()).contains("other occupant"));
    f.replay(&plan, Some(left), Some(right));
    assert!(
        f.open()
            .preview_file_pair_patch(&b, &a, &f.dir.join("occupied.patch"), &f.token)
            .is_err()
    );
}

#[test]
fn identical_missing_unsafe_and_partial_objects_cannot_be_exported() {
    let f = Fixture::new("sha1");
    let data: File = (OLD, b"abc", "100644");
    let a = f.commit(OLD, Some(data), b"one");
    let same = f.commit(OLD, Some(data), b"two");
    let missing = f.commit(OLD, None, b"three");
    let link = f.commit(OLD, Some((OLD, b"target", "120000")), b"four");
    let huge = f.commit(
        OLD,
        Some((
            OLD,
            &vec![0; revgrove_git::PREVIEW_LIMIT as usize + 1],
            "100644",
        )),
        b"five",
    );
    let repo = f.open();
    let path = f.dir.join("absent.patch");
    let preview = |left, right| repo.preview_file_pair_patch(left, right, &path, &f.token);
    assert!(preview(&a, &same).is_err());
    assert!(preview(&missing, &missing).is_err());
    assert!(preview(&a, &link).is_err());
    assert!(matches!(preview(&a,&huge),Err(e) if e.kind == ErrorKind::OutputLimit));
    for forged in [
        FileRevision {
            commit: "HEAD".into(),
            ..same.clone()
        },
        FileRevision {
            deleted: true,
            ..same.clone()
        },
        FileRevision {
            path: "../outside".into(),
            ..same.clone()
        },
        FileRevision {
            path: "invalid\nname".into(),
            ..same.clone()
        },
    ] {
        assert!(
            repo.preview_file_pair_patch(&a, &forged, &path, &f.token)
                .is_err()
        );
    }
    assert!(!path.exists());
}

#[test]
fn cancellation_destination_replacement_and_late_files_leave_no_staged_bytes() {
    let f = Fixture::new("sha1");
    let a = f.commit("file", Some(("file", b"left\n", "100644")), b"base");
    let b = f.commit("file", Some(("file", b"right\n", "100644")), b"tip");
    let repo = f.open();
    let dir = f.dir.join("destination");
    let parked = f.dir.join("parked");
    fs::create_dir(&dir).unwrap();
    let path = dir.join("交付 [1].patch");
    for invalid in [
        f.root.join("inside.patch"),
        f.dir.join("wrong.mbox"),
        PathBuf::from("relative.patch"),
    ] {
        assert!(
            repo.preview_file_pair_patch(&a, &b, &invalid, &f.token)
                .is_err()
        );
    }
    let cancelled = CancelToken::new();
    cancelled.cancel();
    assert!(
        matches!(repo.preview_file_pair_patch(&a,&b,&path,&cancelled), Err(e) if e.kind == ErrorKind::Cancelled)
    );
    let plan = repo
        .preview_file_pair_patch(&a, &b, &path, &f.token)
        .unwrap();
    assert!(matches!(plan.publish(&cancelled), Err(e) if e.kind == ErrorKind::Cancelled));
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    fs::rename(&dir, &parked).unwrap();
    fs::create_dir(&dir).unwrap();
    assert!(plan.publish(&f.token).is_err());
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    assert_eq!(fs::read_dir(&parked).unwrap().count(), 0);
    let current = repo
        .preview_file_pair_patch(&a, &b, &path, &f.token)
        .unwrap();
    fs::write(&path, b"existing").unwrap();
    assert!(current.publish(&f.token).is_err());
    assert!(
        repo.preview_file_pair_patch(&a, &b, &path, &f.token)
            .is_err()
    );
    assert_eq!(fs::read(&path).unwrap(), b"existing");
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
}
