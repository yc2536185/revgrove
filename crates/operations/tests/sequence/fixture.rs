use revgrove_git::{CancelToken, Git, Repository};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};

pub const FILE: &str = "-冲突 [x].txt";

pub struct Fixture {
    pub dir: PathBuf,
    pub root: PathBuf,
    pub cancel: CancelToken,
}

impl Fixture {
    pub fn new() -> Self {
        static SERIAL: AtomicU32 = AtomicU32::new(0);
        let base = std::env::temp_dir().canonicalize().unwrap();
        let dir = base.join(format!(
            "sg-seq-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        let root = dir.join("local");
        fs::create_dir(&root).unwrap();
        fs::create_dir(dir.join("empty")).unwrap();
        let mut s = Self {
            dir,
            root,
            cancel: CancelToken::new(),
        };
        // Avoid the extended Windows path prefix in commands executed by Git.
        s.root = std::env::temp_dir()
            .join(s.dir.file_name().unwrap())
            .join("local");
        s.git(&["init", "-q", "-b", "main", "."]);
        let mut config = OpenOptions::new()
            .append(true)
            .open(s.root.join(".git/config"))
            .unwrap();
        writeln!(config, "[user]\n name = Fixture\n email = sequence@example.invalid\n[core]\n autocrlf = false\n[commit]\n gpgsign = false").unwrap();
        drop(config);
        s.commit("base\n", "base");
        s
    }

    pub fn divergent() -> Self {
        let s = Self::new();
        s.git(&["switch", "-q", "-c", "topic"]);
        s.commit("incoming\n", "topic");
        s.git(&["switch", "-q", "main"]);
        s.commit("mine\n", "local");
        s
    }

    pub fn open(&self) -> Repository {
        Git::default().open(&self.root, &self.cancel).unwrap()
    }

    pub fn run(&self, args: &[&str]) -> Output {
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
        cmd.current_dir(&self.root)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.dir.join("empty-config"))
            .env("GIT_TEMPLATE_DIR", self.dir.join("empty"))
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "file")
            .env("GIT_EDITOR", ":")
            .env("GIT_SEQUENCE_EDITOR", ":")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    pub fn git(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
    }

    pub fn commit(&self, data: &str, subject: &str) {
        fs::write(self.root.join(FILE), data).unwrap();
        self.git(&["--literal-pathspecs", "add", "--", FILE]);
        self.git(&["commit", "-qm", subject]);
    }

    pub fn resolve(&self, data: &str) {
        fs::write(self.root.join(FILE), data).unwrap();
        self.git(&["--literal-pathspecs", "add", "--", FILE]);
    }

    pub fn oid(&self, rev: &str) -> String {
        self.git(&["rev-parse", "--verify", rev])
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.root.parent().unwrap().join(Path::new(name))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let dir = self.dir.canonicalize().unwrap();
        assert_eq!(
            dir.parent(),
            Some(std::env::temp_dir().canonicalize().unwrap().as_path())
        );
        assert!(
            dir.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("sg-seq-")
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
