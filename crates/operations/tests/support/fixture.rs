//! Shared, per-test Git fixture. Control repositories are always local and disposable.
use revgrove_diff::DiffDocument;
use revgrove_git::{CancelToken, Change, DiffTarget, Git, Repository};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU32, Ordering},
};

pub struct Sandbox {
    pub base: PathBuf,
    pub root: PathBuf,
    pub token: CancelToken,
}

impl Sandbox {
    pub fn new() -> Self {
        static SERIAL: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "sg-test-{}-{:x}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .subsec_nanos(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        );
        // Git for Windows may create deep quarantine paths for incoming
        // objects. Do not let the Cargo output path change Git semantics.
        let base = std::env::temp_dir().join(name);
        fs::create_dir(&base).unwrap();
        let root = base.join("仓库");
        fs::create_dir(&root).unwrap();
        let s = Self {
            base,
            root,
            token: CancelToken::new(),
        };
        s.git(&["init", "-q", "-b", "main"]);
        for (key, value) in [
            ("user.name", "RevGrove test"),
            ("user.email", "test@example.invalid"),
            ("core.autocrlf", "false"),
            ("core.hooksPath", ".git/no-hooks"),
            ("commit.gpgSign", "false"),
        ] {
            s.git(&["config", "--local", key, value]);
        }
        s
    }

    pub fn git(&self, args: &[&str]) -> Vec<u8> {
        let mut cmd = Command::new("git");
        cmd.current_dir(&self.root).args(args);
        for key in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_INDEX_FILE",
        ] {
            cmd.env_remove(key);
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    }

    pub fn open(&self) -> Repository {
        Git::default().open(&self.root, &self.token).unwrap()
    }

    pub fn change(&self, name: &str) -> Change {
        self.open()
            .status(&self.token)
            .unwrap()
            .into_iter()
            .find(|c| c.path == Path::new(name))
            .unwrap()
    }

    pub fn write(&self, name: &str, data: &[u8]) {
        fs::write(self.root.join(name), data).unwrap();
    }

    pub fn index(&self, name: &str) -> Vec<u8> {
        self.git(&["cat-file", "blob", &format!(":{name}")])
    }

    pub fn seed(&self, name: &str, data: &[u8]) {
        self.write(name, data);
        self.git(&["add", "--", name]);
        self.git(&["commit", "-q", "-m", "base"]);
    }

    pub fn preview(&self, name: &str, target: &DiffTarget) -> (Change, DiffDocument) {
        let change = self.change(name);
        let bytes = self
            .open()
            .diff_change(target, &change, &self.token)
            .unwrap();
        let doc = DiffDocument::parse(bytes);
        assert!(doc.issues().is_empty(), "{:?}", doc.issues());
        (change, doc)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let parent = std::env::temp_dir().canonicalize().unwrap();
        let full = self.base.canonicalize().unwrap();
        assert_eq!(full.parent(), Some(parent.as_path()));
        assert!(
            full.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("sg-test-")
        );
        fs::remove_dir_all(full).unwrap();
    }
}

impl Sandbox {
    pub fn local_remote(&self) {
        // The only transport allowed by this fixture is a sibling on disk.
        self.git(&["config", "--local", "protocol.allow", "never"]);
        self.git(&["config", "--local", "protocol.file.allow", "always"]);
        self.git(&["init", "--bare", "-q", "-b", "server", "../bare.git"]);
        self.git(&["remote", "add", "origin", "../bare.git"]);
        self.git(&["push", "origin", "HEAD:refs/heads/server"]);
    }

    pub fn advance_remote(&self) {
        self.git(&["clone", "-q", "../bare.git", "../peer"]);
        fs::write(self.base.join("peer/remote.txt"), b"peer\n").unwrap();
        self.git(&["-C", "../peer", "add", "remote.txt"]);
        self.git(&[
            "-C",
            "../peer",
            "-c",
            "user.name=peer",
            "-c",
            "user.email=peer@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "core.hooksPath=.git/no-hooks",
            "commit",
            "-qm",
            "peer",
        ]);
        self.git(&["-C", "../peer", "push", "origin", "HEAD:refs/heads/server"]);
    }

    pub fn server_id(&self) -> Vec<u8> {
        self.git(&["--git-dir=../bare.git", "rev-parse", "refs/heads/server"])
    }
}

impl Default for Sandbox {
    fn default() -> Self {
        Self::new()
    }
}
