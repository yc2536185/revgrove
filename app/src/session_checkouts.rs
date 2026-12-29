//! Local session extension. Workspace interchange serializes the catalog
//! directly, so it can neither export nor supply a checkout fingerprint.
use super::Settings;
use crate::{catalog::Catalog, open_location::Binding};
use revgrove_git::{Repository, watch::normalize};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    io,
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize)]
pub(super) struct Saved<P = PathBuf, H = String> {
    workspace: usize,
    path: P,
    sha256: H,
}

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Checkouts(BTreeMap<PathBuf, (PathBuf, String)>);

impl Checkouts {
    #[cfg(windows)]
    pub(crate) fn fingerprint(repo: &Repository) -> Option<String> {
        crate::windows_digest::checkout_hash(&repo.checkout_stamp()?).ok()
    }

    #[cfg(not(windows))]
    pub(crate) fn fingerprint(_: &Repository) -> Option<String> {
        None
    }

    /// Called only when a checkout has actually been verified. Selection,
    /// layout and session serialization never recompute these digests.
    pub(crate) fn remember(&mut self, repo: &Repository) {
        if let Some(digest) = Self::fingerprint(repo) {
            self.0
                .insert(normalize(&repo.root), (repo.root.clone(), digest));
        }
    }

    /// Reinstating a closed tab must also reinstate its saved identity.
    /// Otherwise exiting while an offline/replaced tab is loading could
    /// silently turn a bound reopen into a path-only restore at startup.
    pub(crate) fn reopen(&mut self, path: &Path, binding: &Binding) {
        let digest = match binding {
            Binding::Fingerprint(value) => Some(value.clone()),
            Binding::Known(repo) => Self::fingerprint(repo),
            #[cfg(windows)]
            Binding::Stamp(value) => crate::windows_digest::checkout_hash(value).ok(),
            #[cfg(not(windows))]
            Binding::Stamp(_) => None,
        };
        if let Some(hash) = digest {
            self.0.insert(normalize(path), (path.to_owned(), hash));
        }
    }

    pub(crate) fn binding(&self, path: &Path) -> Option<Binding> {
        if self.0.is_empty() {
            return None;
        }
        self.0
            .get(&normalize(path))
            .map(|(_, digest)| Binding::Fingerprint(digest.clone()))
    }

    pub(crate) fn forget(&mut self, path: &Path) {
        // Discarding a duplicate CLI spelling must not unbind the original.
        let key = normalize(path);
        if self
            .0
            .get(&key)
            .is_some_and(|(original, _)| original == path)
        {
            self.0.remove(&key);
        }
    }

    pub(crate) fn retain(&mut self, open: &HashSet<&PathBuf>) {
        self.0.retain(|_, (path, _)| open.contains(path));
    }
}

pub(super) fn restore(library: &mut Catalog, saved: Vec<Saved>) -> io::Result<()> {
    for item in saved {
        let Some(space) = library.spaces.get_mut(item.workspace) else {
            continue;
        };
        if item.sha256.len() != 64 || !item.sha256.bytes().all(|ch| ch.is_ascii_hexdigit()) {
            return Err(io::Error::other("会话中的工作树摘要无效"));
        }
        let key = normalize(&item.path);
        let digest = item.sha256.to_ascii_lowercase();
        if space
            .checkouts
            .0
            .get(&key)
            .is_some_and(|(_, previous)| previous != &digest)
        {
            return Err(io::Error::other("会话中的同一标签存在不同工作树摘要"));
        }
        space.checkouts.0.insert(key, (item.path, digest));
    }
    // Only still-open tabs count. Use their actual spelling, and never
    // touch disk or reopen Git just to validate a session.
    for space in &mut library.spaces {
        if space.checkouts.0.is_empty() {
            continue;
        }
        let mut previous = std::mem::take(&mut space.checkouts.0);
        for path in &space.tabs {
            let key = normalize(path);
            if let Some((_, digest)) = previous.remove(&key) {
                space.checkouts.0.insert(key, (path.clone(), digest));
            }
        }
    }
    Ok(())
}

pub(super) fn session_bytes(settings: &Settings) -> io::Result<Vec<u8>> {
    #[derive(Serialize)]
    struct Session<'a> {
        #[serde(flatten)]
        settings: &'a Settings,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        tab_checkouts: Vec<Saved<&'a Path, &'a str>>,
    }
    let mut tab_checkouts = Vec::new();
    for (workspace, space) in settings.library.spaces.iter().enumerate() {
        for (path, digest) in space.checkouts.0.values() {
            tab_checkouts.push(Saved {
                workspace,
                path: path.as_path(),
                sha256: digest.as_str(),
            });
        }
    }
    Ok(serde_json::to_vec_pretty(&Session {
        settings,
        tab_checkouts,
    })?)
}

#[cfg(test)]
mod tests {
    use super::{Binding, Catalog, Saved, Settings, restore};
    use serde_json::{Value, json};
    use std::{fs, path::PathBuf, time::SystemTime};

    #[test]
    fn unopened_and_offline_checkouts_survive_a_session_save_but_not_export_or_close() {
        let tick = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "sg-session-checkouts-{}-{tick}",
            std::process::id()
        ));
        fs::create_dir(&dir).unwrap();
        let file = dir.join("session.json");
        let root = dir.join("missing");
        let pending = dir.join("new");
        let closed = dir.join("closed");
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        let before = json!({
            "schema": 2,
            "library": {"spaces": [
                {"name": "A", "tabs": [pending, root], "repos": [{"path": pending, "verified_root":false}]},
                {"name": "B", "tabs": [root]}
            ]},
            "tab_checkouts": [
                {"workspace": 0, "path": root, "sha256": a},
                {"workspace": 1, "path": root, "sha256": b},
                {"workspace": 0, "path": closed, "sha256": b}
            ]
        });
        fs::write(&file, serde_json::to_vec(&before).unwrap()).unwrap();
        let read = || Settings::load(Some(file.clone())).unwrap();
        let mut s = read();
        s.library.start_session();
        assert_eq!(
            s.library.active().checkouts.binding(&root),
            Some(Binding::Fingerprint(a.clone()))
        );
        assert!(s.library.active().checkouts.binding(&pending).is_none());
        assert!(s.library.active().checkouts.binding(&closed).is_none());
        assert!(!s.requires_root(&pending, s.library.active().get(&pending)));
        // A checkout path can contain the word "checkouts". Inspect the
        // wire keys and compare the entire export with all identities removed.
        let exchange = serde_json::to_value(&s.library.spaces).unwrap();
        let mut plain = s.library.spaces.clone();
        for space in &mut plain {
            space.checkouts = Default::default();
        }
        assert_eq!(exchange, serde_json::to_value(plain).unwrap());
        for item in exchange.as_array().unwrap() {
            for key in ["checkouts", "tab_checkouts", "resume_owners"] {
                assert!(item.get(key).is_none());
            }
        }
        s.save().unwrap();
        let fresh = fs::read(&file).unwrap();
        let document: Value = serde_json::from_slice(&fresh).unwrap();
        assert_eq!(document["schema"], 2);
        assert_eq!(document["tab_checkouts"].as_array().unwrap().len(), 2);
        assert_eq!(document["tab_checkouts"][0], before["tab_checkouts"][0]);
        let mut readonly = read();
        readonly.detach();
        readonly.library.active_mut().forget(&root);
        readonly.save().unwrap();
        assert_eq!(fs::read(&file).unwrap(), fresh);
        let mut s = read();
        s.library.active_mut().set_tabs(vec![pending], 0);
        s.library.spaces.reverse();
        s.save().unwrap();
        let mut s = read();
        assert_eq!(
            s.library.active().checkouts.binding(&root),
            Some(Binding::Fingerprint(b))
        );
        assert!(s.library.spaces[1].checkouts.binding(&root).is_none());
        s.library.active_mut().forget(&root);
        s.save().unwrap();
        let closed: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert!(closed.get("tab_checkouts").is_none());
        fs::remove_file(file).unwrap();
        fs::remove_file(dir.join("session.lock")).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn stale_records_do_not_create_tabs_or_survive_a_relink_or_empty_start() {
        let mut catalog = Catalog::default();
        let p = std::env::temp_dir().join("old");
        let new = std::env::temp_dir().join("new");
        let digest = "c".repeat(64);
        let saved = |path: PathBuf| Saved {
            workspace: 0,
            path,
            sha256: digest.clone(),
        };
        restore(&mut catalog, vec![saved(p.clone())]).unwrap();
        assert!(catalog.active().tabs.is_empty());
        assert!(catalog.active().checkouts.binding(&p).is_none());
        catalog.active_mut().set_tabs(vec![p.clone()], 0);
        restore(&mut catalog, vec![saved(p.clone())]).unwrap();
        let copy = catalog.add("copy", true).unwrap();
        catalog.active_mut().replace(&p, &new);
        assert!(catalog.active().checkouts.binding(&p).is_none());
        assert!(catalog.active().checkouts.binding(&new).is_none());
        assert!(catalog.spaces[copy].checkouts.binding(&p).is_some());
        catalog.spaces[copy].start_empty = true;
        catalog.start_session();
        assert!(catalog.spaces[copy].checkouts.binding(&p).is_none());
    }

    #[test]
    fn invalid_or_conflicting_fingerprints_do_not_turn_into_unchecked_opens() {
        let path = std::env::temp_dir().join("root");
        let record = |sha256: String| Saved {
            workspace: 0,
            path: path.clone(),
            sha256,
        };
        for entries in [
            vec![record("a".repeat(63))],
            vec![record("z".repeat(64))],
            vec![record("a".repeat(64)), record("b".repeat(64))],
        ] {
            let mut catalog = Catalog::default();
            catalog.active_mut().set_tabs(vec![path.clone()], 0);
            assert!(restore(&mut catalog, entries).is_err());
        }
    }

    #[cfg(windows)]
    #[test]
    fn an_explicit_windows_spelling_cannot_bypass_a_saved_root() {
        let mut catalog = Catalog::default();
        let original = PathBuf::from(r"C:\Folder\Repo");
        catalog.active_mut().set_tabs(vec![original.clone()], 0);
        let sha256 = "d".repeat(64);
        restore(
            &mut catalog,
            vec![Saved {
                workspace: 0,
                path: original.clone(),
                sha256: sha256.clone(),
            }],
        )
        .unwrap();
        for alternative in [r"c:/FOLDER/repo", r"\\?\C:\folder\repo"] {
            let alias = PathBuf::from(alternative);
            let checks = &mut catalog.active_mut().checkouts;
            assert_eq!(
                checks.binding(&alias),
                Some(Binding::Fingerprint(sha256.clone()))
            );
            checks.forget(&alias);
            assert!(checks.binding(&original).is_some());
        }
    }
}
