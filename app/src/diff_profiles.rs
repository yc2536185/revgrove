//! Explicit local defaults. Keep the wire type independent of the reader
//! state so adding a search option or a new Git flag cannot persist it.
use super::{Settings, io};
use crate::image_diff::MAX_PATCH_ROWS;
use revgrove_git::{DiffOptions, Repository};
use serde::{Deserialize, Deserializer, Serialize, de};
use std::{collections::BTreeMap, fmt};

const MAX_PROFILES: usize = 256;

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reading {
    unified: usize,
    ignore_cr_at_eol: bool,
    ignore_whitespace: bool,
}

impl From<DiffOptions> for Reading {
    fn from(options: DiffOptions) -> Self {
        Self {
            unified: options.unified,
            ignore_cr_at_eol: options.ignore_cr_at_eol,
            ignore_whitespace: options.ignore_whitespace,
        }
    }
}

impl From<Reading> for DiffOptions {
    fn from(reading: Reading) -> Self {
        Self {
            unified: reading.unified,
            ignore_cr_at_eol: reading.ignore_cr_at_eol,
            ignore_whitespace: reading.ignore_whitespace,
        }
    }
}

#[derive(Default, Serialize)]
#[serde(transparent)]
pub(crate) struct DiffProfiles(BTreeMap<String, Reading>);

fn valid_key(key: &str) -> bool {
    key.len() == 64
        && key
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

impl<'de> Deserialize<'de> for DiffProfiles {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Profiles;
        impl<'de> de::Visitor<'de> for Profiles {
            type Value = DiffProfiles;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("本机仓库差异阅读设置")
            }

            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut profiles = DiffProfiles::default();
                while let Some(key) = map.next_key::<String>()? {
                    if profiles.0.len() >= MAX_PROFILES
                        || !valid_key(&key)
                        || profiles.0.contains_key(&key)
                    {
                        return Err(de::Error::custom("仓库差异设置过多、重复或标识无效"));
                    }
                    let reading = map.next_value::<Reading>()?;
                    if reading.unified >= MAX_PATCH_ROWS {
                        return Err(de::Error::custom("仓库差异上下文超出允许范围"));
                    }
                    profiles.0.insert(key, reading);
                }
                Ok(profiles)
            }
        }
        deserializer.deserialize_map(Profiles)
    }
}

impl DiffProfiles {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    #[cfg(windows)]
    pub(crate) fn owner(repo: &Repository) -> Option<String> {
        Self::common_key(repo.checkout_identities()?)
    }

    #[cfg(windows)]
    fn common_key(identities: [revgrove_git::FileIdentity; 3]) -> Option<String> {
        use std::fmt::Write;
        // Each linked checkout has its own private admin directory. Only
        // the common Git directory identifies the repository across them.
        // Stable digest namespace for profiles explicitly copied from the predecessor.
        let mut input = b"SourceGitRust/diff-profile/v1\0".to_vec();
        input.extend_from_slice(&identities[2].to_bytes());
        let mut key = String::with_capacity(64);
        for byte in crate::windows_digest::sha256(&input).ok()? {
            write!(&mut key, "{byte:02x}").ok()?;
        }
        Some(key)
    }

    #[cfg(not(windows))]
    pub(crate) fn owner(_: &Repository) -> Option<String> {
        None
    }

    pub(crate) fn get(&self, key: &str) -> Option<DiffOptions> {
        self.0.get(key).copied().map(Into::into)
    }

    fn replace(&mut self, key: &str, value: Option<DiffOptions>) {
        if let Some(options) = value {
            self.0.insert(key.to_owned(), options.into());
        } else {
            self.0.remove(key);
        }
    }
}

impl Settings {
    pub(crate) fn can_save_diff_profile(&self) -> bool {
        self.path.is_some() && self.error.is_none()
    }

    pub(crate) fn save_diff_profile(
        &mut self,
        key: &str,
        options: Option<DiffOptions>,
        check: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        if !self.can_save_diff_profile() {
            return Err(io::Error::other("本窗口无法保存仓库差异设置"));
        }
        if !valid_key(key) || options.is_some_and(|o| o.unified >= MAX_PATCH_ROWS) {
            return Err(io::Error::other("仓库标识或差异上下文无效"));
        }
        let previous = self.diff_profiles.get(key);
        if previous.is_none() && options.is_some() && self.diff_profiles.0.len() >= MAX_PROFILES {
            return Err(io::Error::other(format!(
                "最多保存 {MAX_PROFILES} 个仓库的阅读设置，请先取消不再使用的默认值"
            )));
        }
        let pending = self.selection_pending;
        self.diff_profiles.replace(key, options);
        if let Err(e) = self.save_checked(check) {
            self.diff_profiles.replace(key, previous);
            self.selection_pending = pending;
            return Err(e);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::open_location::companion_tests::Sample;
    use serde_json::{Value, json};
    use std::fs;

    const ORIGINAL: DiffOptions = DiffOptions {
        unified: 4,
        ignore_cr_at_eol: true,
        ignore_whitespace: false,
    };

    #[cfg(windows)]
    #[test]
    fn linked_worktrees_share_one_profile_but_a_replacement_at_the_same_path_does_not() {
        use revgrove_git::FileIdentity;
        let sample = Sample::new();
        let folder = |name: &str| {
            let dir = sample.0.join(name);
            fs::create_dir(&dir).unwrap();
            FileIdentity::read(&dir).unwrap()
        };
        let common = folder("common");
        let root = folder("A");
        let primary = DiffProfiles::common_key([root, common, common]).unwrap();
        let linked = DiffProfiles::common_key([folder("B"), folder("private"), common]).unwrap();
        assert_eq!(primary, linked);
        assert!(valid_key(&primary));
        fs::rename(sample.0.join("common"), sample.0.join("previous")).unwrap();
        let replacement = folder("common");
        let other = DiffProfiles::common_key([root, replacement, replacement]).unwrap();
        assert_ne!(other, primary);
    }

    #[test]
    fn old_sessions_are_unchanged_and_only_the_three_reading_options_round_trip() {
        let sample = Sample::new();
        let file = sample.0.join("session.json");
        fs::write(&file, br#"{"schema":2}"#).unwrap();
        let mut settings = Settings::for_fixture(&file).unwrap();
        assert!(settings.diff_profiles.is_empty());
        let legacy: Value = serde_json::from_slice(&settings.session_bytes().unwrap()).unwrap();
        assert!(legacy.get("diff_profiles").is_none());
        let key = "a".repeat(64);
        settings
            .save_diff_profile(&key, Some(ORIGINAL), || Ok(()))
            .unwrap();
        let bytes = fs::read(&file).unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["schema"], 2);
        assert_eq!(
            value["diff_profiles"][&key],
            json!({
                "unified":4, "ignore_cr_at_eol":true, "ignore_whitespace":false
            })
        );
        assert!(
            !serde_json::to_string(&settings.library)
                .unwrap()
                .contains(&key)
        );
        let mut loaded = Settings::for_fixture(&file).unwrap();
        assert_eq!(loaded.diff_profiles.get(&key), Some(ORIGINAL));
        assert_eq!(loaded.diff_profiles.get(&"b".repeat(64)), None);
        loaded.detach();
        assert!(!loaded.can_save_diff_profile());
        assert!(loaded.save_diff_profile(&key, None, || Ok(())).is_err());
        assert_eq!(loaded.diff_profiles.get(&key), Some(ORIGINAL));
        assert_eq!(fs::read(&file).unwrap(), bytes);
        settings.save_diff_profile(&key, None, || Ok(())).unwrap();
        let removed: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert!(removed.get("diff_profiles").is_none());
    }

    #[test]
    fn publication_checks_and_external_changes_cannot_leave_a_pending_profile() {
        let sample = Sample::new();
        let file = sample.0.join("session.json");
        let mut settings = Settings::for_fixture(&file).unwrap();
        let key = "1".repeat(64);
        settings
            .save_diff_profile(&key, Some(ORIGINAL), || Ok(()))
            .unwrap();
        let before = fs::read(&file).unwrap();
        let pending = std::time::Instant::now();
        settings.selection_pending = Some((pending, pending));
        for next in [None, Some(DiffOptions::default())] {
            assert!(
                settings
                    .save_diff_profile(&key, next, || Err(io::Error::other("changed")))
                    .is_err()
            );
            assert_eq!(settings.diff_profiles.get(&key), Some(ORIGINAL));
            assert_eq!(settings.selection_pending, Some((pending, pending)));
            assert_eq!(fs::read(&file).unwrap(), before);
        }
        fs::write(&file, b"{}").unwrap();
        assert!(settings.save_diff_profile(&key, None, || Ok(())).is_err());
        assert_eq!(settings.diff_profiles.get(&key), Some(ORIGINAL));
        assert_eq!(fs::read(&file).unwrap(), b"{}");
    }

    #[test]
    fn reject_full_text_invalid_keys_duplicate_owners_and_unbounded_profiles() {
        let sample = Sample::new();
        let file = sample.0.join("session.json");
        let mut s = Settings::for_fixture(&file).unwrap();
        let key = "f".repeat(64);
        let full = DiffOptions {
            unified: MAX_PATCH_ROWS,
            ..ORIGINAL
        };
        assert!(s.save_diff_profile(&key, Some(full), || Ok(())).is_err());
        assert!(
            s.save_diff_profile("invalid", Some(ORIGINAL), || Ok(()))
                .is_err()
        );
        assert!(!file.exists());
        let raw = serde_json::to_string(&Reading::from(ORIGINAL)).unwrap();
        let repeated = format!(r#"{{"{key}":{raw},"{key}":{raw}}}"#);
        assert!(serde_json::from_str::<DiffProfiles>(&repeated).is_err());
        for bad in [
            json!({"invalid":Reading::from(ORIGINAL)}),
            json!({(key.clone()):Reading::from(full)}),
            json!({(key.clone()):{"unified":0,"ignore_whitespace":true,"ignore_cr_at_eol":false,"query":"x"}}),
        ] {
            assert!(serde_json::from_value::<DiffProfiles>(bad).is_err());
        }
        for n in 0..MAX_PROFILES {
            s.diff_profiles
                .replace(&format!("{n:064x}"), Some(ORIGINAL));
        }
        assert!(
            s.save_diff_profile(&key, Some(ORIGINAL), || Ok(()))
                .is_err()
        );
        let existing = "0".repeat(64);
        for unified in [0, MAX_PATCH_ROWS - 1] {
            let next = DiffOptions {
                unified,
                ..ORIGINAL
            };
            s.save_diff_profile(&existing, Some(next), || Ok(()))
                .unwrap();
            let saved = Settings::for_fixture(&file).unwrap();
            assert_eq!(saved.diff_profiles.get(&existing), Some(next));
        }
        assert!(serde_json::to_vec_pretty(&s.diff_profiles).unwrap().len() < 64 * 1024);
        s.diff_profiles.replace(&key, Some(ORIGINAL));
        assert!(
            serde_json::from_slice::<DiffProfiles>(&serde_json::to_vec(&s.diff_profiles).unwrap())
                .is_err()
        );
    }
}
