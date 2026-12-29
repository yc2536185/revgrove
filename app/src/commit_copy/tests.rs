//! Real DPAPI, file handles and Git identities. No Settings::read, profile
//! lookup or implicit home-directory fallback belongs in these tests.
use super::*;
use revgrove_git::Git;
use std::process::Command;

struct Sample {
    base: PathBuf,
    profile: PathBuf,
    repo: Repository,
    cancel: CancelToken,
}

fn git(dir: &Path, args: &[&str]) {
    let mut cmd = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            cmd.env_remove(key);
        }
    }
    let status = cmd
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "NUL")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "core.hooksPath=disabled",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .output()
        .unwrap()
        .status;
    assert!(status.success());
}

impl Sample {
    fn new() -> Self {
        let tick = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("sg-copy-{}-{tick}", std::process::id()));
        let profile = base.join("测试配置");
        let root = base.join("检出");
        fs::create_dir(&base).unwrap();
        fs::create_dir(&profile).unwrap();
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q", "--template=", "-b", "main"]);
        let cancel = CancelToken::new();
        let repo = Git::default().open(&root, &cancel).unwrap();
        Self {
            base,
            profile,
            repo,
            cancel,
        }
    }
    fn inspect(&self) -> Preview {
        inspect(&self.repo, &self.profile, &self.cancel).unwrap()
    }
    fn act(&self, seen: &Preview, action: Action, text: &str) -> Result<Done> {
        apply(&self.repo, &self.profile, seen, action, text, &self.cancel)
    }
    fn files(&self) -> (PathBuf, PathBuf) {
        let d = Location::open(&self.repo, &self.profile, &self.cancel).unwrap();
        (d.current, d.retained)
    }
    fn save(&self, text: &str) -> Preview {
        self.act(&self.inspect(), Action::Save, text).unwrap();
        self.inspect()
    }
}

impl Drop for Sample {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

#[test]
fn manual_copy_preserves_utf8_whitespace_and_rejects_stale_actions() {
    let s = Sample::new();
    let initial = s.inspect();
    assert!(!s.profile.join(DIR).exists());
    let text = "  原样保留提交说明  \n\n换行 🐾\n";
    for invalid in ["", "   ", "\0", &"x".repeat(MAX_TEXT + 1)] {
        assert!(!initial.allows(Action::Save, invalid));
    }
    let saved = s.save(text);
    assert_eq!(saved.text(Part::Current), Some(text));
    let (path, previous) = s.files();
    let data = fs::read(&path).unwrap();
    assert!(data.starts_with(FORMAT));
    assert!(!data.windows(text.len()).any(|w| w == text.as_bytes()));
    let hash = platform::sha256(text.as_bytes()).unwrap();
    assert!(!data.windows(hash.len()).any(|w| w == hash));
    assert!(s.act(&initial, Action::Save, "late").is_err());
    let Done::Filled(actual) = s
        .act(&saved, Action::Fill(Part::Current), "other input")
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(actual, text);
    assert_eq!(fs::read(&path).unwrap(), data);
    let newer = s.save("newer");
    assert_eq!(newer.text(Part::Current), Some("newer"));
    assert!(!previous.exists());
    for action in [
        Action::Save,
        Action::Fill(Part::Current),
        Action::Remove(Part::Current),
    ] {
        assert!(s.act(&saved, action, "late").is_err());
    }
    assert_eq!(s.inspect().text(Part::Current), Some("newer"));
    s.act(&newer, Action::Remove(Part::Current), "other")
        .unwrap();
    assert!(!path.exists());
}

#[test]
fn a_decodable_payload_with_bad_version_length_or_digest_is_not_usable() {
    let s = Sample::new();
    let saved = s.save("one");
    let location = Location::open(&s.repo, &s.profile, &s.cancel).unwrap();
    let id = FileIdentity::single_file(&location.current).unwrap();
    for index in [7, 8, 12, 44] {
        let mut inner = frame("one").unwrap();
        inner[index] ^= 1;
        let bytes = platform::protect(&inner, &location.binding(id).unwrap(), true).unwrap();
        let mut damaged = FORMAT.to_vec();
        damaged.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        damaged.extend_from_slice(&bytes);
        fs::write(&location.current, &damaged).unwrap();
        let invalid = s.inspect();
        assert!(invalid.issue(Part::Current).is_some());
        assert!(!invalid.allows(Action::Fill(Part::Current), ""));
        assert!(!invalid.allows(Action::Remove(Part::Current), ""));
        assert!(s.act(&saved, Action::Save, "two").is_err());
        assert_eq!(fs::read(&location.current).unwrap(), damaged);
    }
}

#[test]
fn damaged_or_linked_files_and_replaced_directories_fail_closed() {
    let s = Sample::new();
    let saved = s.save("before");
    let (path, _) = s.files();
    let original = fs::read(&path).unwrap();
    let mut corrupt = original.clone();
    *corrupt.last_mut().unwrap() ^= 0x80;
    for bytes in [
        b"SGDRAFT\x02unsupported".to_vec(),
        corrupt,
        vec![0; MAX_FILE + 1],
    ] {
        fs::write(&path, &bytes).unwrap();
        let broken = s.inspect();
        assert!(broken.issue(Part::Current).is_some());
        assert!(s.act(&saved, Action::Save, "changed").is_err());
        assert!(s.act(&broken, Action::Save, "changed").is_err());
        assert!(s.act(&broken, Action::Remove(Part::Current), "").is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
    fs::write(&path, &original).unwrap();
    let link = s.base.join("alias");
    fs::hard_link(&path, &link).unwrap();
    assert!(s.inspect().issue(Part::Current).is_some());
    assert!(s.act(&saved, Action::Remove(Part::Current), "").is_err());
    fs::remove_file(link).unwrap();
    let dir = s.profile.join(DIR);
    fs::rename(&dir, s.profile.join("original")).unwrap();
    fs::create_dir(&dir).unwrap();
    fs::write(&path, &original).unwrap();
    assert!(s.inspect().issue(Part::Current).is_some());
    assert!(s.act(&saved, Action::Save, "changed").is_err());
    assert_eq!(fs::read(&path).unwrap(), original);
}

#[test]
fn retained_value_can_be_recovered_without_clobbering_a_late_occupant() {
    let s = Sample::new();
    s.save("retained");
    let (path, previous) = s.files();
    fs::rename(&path, &previous).unwrap();
    let interrupted = s.inspect();
    assert_eq!(interrupted.text(Part::Retained), Some("retained"));
    assert!(!interrupted.allows(Action::Save, "new"));
    assert!(!interrupted.allows(Action::Remove(Part::Retained), ""));
    fs::write(&path, b"late").unwrap();
    assert!(s.act(&interrupted, Action::Reinstate, "").is_err());
    let blocked = s.inspect();
    assert!(blocked.issue(Part::Current).is_some());
    let recovered = s
        .act(&blocked, Action::Fill(Part::Retained), "draft")
        .unwrap();
    assert!(matches!(recovered, Done::Filled(t) if t == "retained"));
    assert_eq!(fs::read(&path).unwrap(), b"late");
    fs::remove_file(&path).unwrap();
    s.act(&s.inspect(), Action::Reinstate, "").unwrap();
    assert_eq!(s.inspect().text(Part::Current), Some("retained"));
    assert!(!previous.exists());

    // Simulate closing just after publishing the replacement but before
    // cleanup. Only an explicit removal of the older file is available.
    let older = s.base.join("old");
    fs::rename(&path, &older).unwrap();
    s.save("published");
    fs::rename(&older, &previous).unwrap();
    let pair = s.inspect();
    assert_eq!(pair.text(Part::Retained), Some("retained"));
    assert!(!pair.allows(Action::Remove(Part::Current), ""));
    s.act(&pair, Action::Remove(Part::Retained), "").unwrap();
    assert_eq!(s.inspect().text(Part::Current), Some("published"));
    assert!(!previous.exists());
}

#[test]
fn storage_cannot_be_a_checkout_or_follow_a_different_indirection_file() {
    let s = Sample::new();
    let pointer = s.profile.join("pointer");
    fs::write(&pointer, "gitdir: ../检出/.git\n").unwrap();
    let pinned = pin_pointer(&pointer, "gitdir: ", &s.repo.git_dir).unwrap();
    assert!(fs::write(&pointer, "gitdir: elsewhere").is_err());
    drop(pinned);
    fs::write(&pointer, "gitdir: ../other/.git\n").unwrap();
    assert!(pin_pointer(&pointer, "gitdir: ", &s.repo.git_dir).is_err());
    let folder = s.profile.join(DIR);
    fs::rename(&s.repo.root, &folder).unwrap();
    let relocated = Git::default().open(&folder, &s.cancel).unwrap();
    assert!(inspect(&relocated, &s.profile, &s.cancel).is_err());
    assert_eq!(fs::read_dir(folder).unwrap().count(), 1);
}

#[test]
fn linked_or_replaced_checkout_cannot_take_another_checkouts_copy() {
    let s = Sample::new();
    let saved = s.save("private");
    let (path, _) = s.files();
    let original = fs::read(&path).unwrap();
    git(&s.repo.root, &["commit", "-qm", "seed", "--allow-empty"]);
    git(
        &s.repo.root,
        &["worktree", "add", "-q", "--detach", "../other", "HEAD"],
    );
    assert_eq!(s.inspect().text(Part::Current), Some("private"));
    let linked = Git::default()
        .open(s.base.join("other"), &s.cancel)
        .unwrap();
    let other = Location::open(&linked, &s.profile, &s.cancel).unwrap();
    assert_ne!(linked.checkout_stamp(), s.repo.checkout_stamp());
    assert_ne!(other.current, path);
    assert!(!other.current.exists());
    fs::write(&other.current, &original).unwrap();
    assert!(other.preview().issue(Part::Current).is_some());
    assert!(apply(&linked, &s.profile, &saved, Action::Save, "late", &s.cancel).is_err());
    assert!(inspect(&s.repo, &s.repo.root, &s.cancel).is_err());
    fs::rename(&s.repo.root, s.base.join("before")).unwrap();
    fs::create_dir(&s.repo.root).unwrap();
    git(&s.repo.root, &["init", "-q", "--template=", "-b", "main"]);
    assert!(inspect(&s.repo, &s.profile, &s.cancel).is_err());
    assert!(s.act(&saved, Action::Remove(Part::Current), "").is_err());
    assert_eq!(fs::read(&path).unwrap(), original);
}
