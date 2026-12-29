//! Local display preferences, independent of catalog import/export. A profile
//! may contain many worktrees of one repository, but just one pin order.
use super::{Settings, io};
use revgrove_git::Repository;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

#[derive(Default, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct BranchPins(BTreeMap<String, Vec<String>>);

impl BranchPins {
    #[cfg(windows)]
    pub(crate) fn owner(repo: &Repository) -> Option<String> {
        // The third identity is the common Git directory, not the private
        // worktree admin directory or the checkout path. No disk lookup here.
        let common = repo.checkout_identities()?[2].to_bytes();
        Self::common_key(common)
    }

    #[cfg(windows)]
    fn common_key(common: [u8; 24]) -> Option<String> {
        use std::fmt::Write;
        // Stable digest namespace for profiles explicitly copied from the predecessor.
        let mut input = b"SourceGitRust/local-branch-pins/v1\0".to_vec();
        input.extend_from_slice(&common);
        let hash = crate::windows_digest::sha256(&input).ok()?;
        let mut key = String::with_capacity(64);
        for byte in hash {
            write!(&mut key, "{byte:02x}").ok()?;
        }
        Some(key)
    }

    #[cfg(not(windows))]
    pub(crate) fn owner(_: &Repository) -> Option<String> {
        None
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn names(&self, key: &str) -> &[String] {
        self.0.get(key).map_or(&[], Vec::as_slice)
    }

    fn valid(key: &str, names: &[String]) -> bool {
        let mut unique = HashSet::new();
        key.len() == 64
            && key
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            && names.iter().all(|name| {
                name.strip_prefix("refs/heads/")
                    .is_some_and(|short| !short.is_empty() && !short.chars().any(char::is_control))
                    && unique.insert(name)
            })
    }

    pub(super) fn validate(&self) -> io::Result<()> {
        if self.0.iter().all(|(key, names)| Self::valid(key, names)) {
            Ok(())
        } else {
            Err(io::Error::other("会话中的固定分支记录无效"))
        }
    }

    fn replace(&mut self, key: &str, names: Vec<String>) -> Vec<String> {
        if names.is_empty() {
            self.0.remove(key)
        } else {
            self.0.insert(key.to_owned(), names)
        }
        .unwrap_or_default()
    }
}

impl Settings {
    pub(crate) fn temporary_pins(&self) -> bool {
        self.path.is_none()
    }

    /// Validate against the opened checkout immediately before publishing.
    /// Detached windows keep their own copy and never acquire a profile lock.
    pub(crate) fn save_branch_pins(
        &mut self,
        key: &str,
        names: Vec<String>,
        check: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        if !BranchPins::valid(key, &names) {
            return Err(io::Error::other("固定分支名称或仓库标识无效"));
        }
        let before = self.branch_pins.replace(key, names);
        let pending = self.selection_pending;
        let result = if self.path.is_some() {
            self.save_checked(check)
        } else {
            check()
        };
        if let Err(error) = result {
            self.branch_pins.replace(key, before);
            self.selection_pending = pending;
            return Err(error);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_round_trip_per_repository_without_entering_the_workspace_catalog() {
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        let mut settings: Settings = serde_json::from_str(r#"{"schema":2}"#).unwrap();
        let names = vec![
            "refs/heads/team/版本".to_owned(),
            "refs/heads/main".to_owned(),
        ];
        settings
            .save_branch_pins(&a, names.clone(), || Ok(()))
            .unwrap();
        settings
            .save_branch_pins(&b, vec![names[1].clone()], || Ok(()))
            .unwrap();
        let bytes = settings.session_bytes().unwrap();
        assert!(
            !serde_json::to_string(&settings.library)
                .unwrap()
                .contains("refs/heads/")
        );
        let mut reopened: Settings = serde_json::from_slice(&bytes).unwrap();
        reopened.branch_pins.validate().unwrap();
        assert_eq!(reopened.branch_pins.names(&a), names);
        assert_eq!(reopened.branch_pins.names(&b), &names[1..]);
        reopened.detach();
        reopened.save_branch_pins(&a, vec![], || Ok(())).unwrap();
        assert!(reopened.branch_pins.names(&a).is_empty());
        assert_eq!(settings.branch_pins.names(&a), names);
        assert_eq!(bytes, settings.session_bytes().unwrap());
    }

    #[test]
    fn invalid_or_replaced_owners_do_not_publish_a_new_pin_order() {
        let key = "1".repeat(64);
        let mut s = Settings::default();
        for bad in [
            vec!["refs/tags/a"],
            vec!["refs/remotes/a"],
            vec!["refs/heads/"],
            vec!["refs/heads/a\nb"],
            vec!["refs/heads/a", "refs/heads/a"],
        ] {
            assert!(
                s.save_branch_pins(
                    &key,
                    bad.into_iter().map(str::to_owned).collect(),
                    || Ok(())
                )
                .is_err()
            );
        }
        assert!(
            s.save_branch_pins("C:/copy", vec!["refs/heads/a".into()], || Ok(()))
                .is_err()
        );
        assert!(s.branch_pins.is_empty());
        s.save_branch_pins(
            &key,
            vec!["refs/heads/Foo".into(), "refs/heads/foo".into()],
            || Ok(()),
        )
        .unwrap();
        let old = s.session_bytes().unwrap();
        assert!(
            s.save_branch_pins(&key, vec![], || Err(io::Error::other("replaced")))
                .is_err()
        );
        assert_eq!(s.session_bytes().unwrap(), old);
    }

    #[cfg(windows)]
    #[test]
    fn common_directory_identity_ignores_worktree_path_but_changes_on_replacement() {
        let common = [1; 24];
        let mut replacement = common;
        replacement[23] = 2;
        let mut other_volume = common;
        other_volume[0] = 3;
        let key = BranchPins::common_key(common).unwrap();
        assert_eq!(key.len(), 64);
        assert_eq!(key, BranchPins::common_key(common).unwrap());
        assert_ne!(key, BranchPins::common_key(replacement).unwrap());
        assert_ne!(key, BranchPins::common_key(other_volume).unwrap());
    }
}
