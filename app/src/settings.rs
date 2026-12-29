//! Per-user session only. Keep pre-workspace sessions readable; never replace
//! malformed, newer or concurrently updated data with defaults.
use crate::{
    catalog::{Catalog, Item, distinct},
    history, native,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs, io,
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const SCHEMA: u32 = 2;
#[path = "branch_pins.rs"]
mod branch_pins;
pub(crate) use branch_pins::BranchPins;
#[path = "diff_profiles.rs"]
mod diff_profiles;
pub(crate) use diff_profiles::DiffProfiles;
#[path = "session_checkouts.rs"]
mod checkouts;
pub(crate) use checkouts::Checkouts;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    schema: u32,
    pub window: Option<native::Placement>,
    #[serde(skip_serializing)]
    tabs: Vec<PathBuf>,
    #[serde(skip_serializing)]
    active: usize,
    pub library: Catalog,
    #[serde(skip_serializing_if = "BranchPins::is_empty")]
    pub(crate) branch_pins: BranchPins,
    #[serde(skip_serializing_if = "DiffProfiles::is_empty")]
    pub(crate) diff_profiles: DiffProfiles,
    // Only Settings owns the wire format. Transfer these into the matching
    // workspaces once loaded, then serialize from the current tab lists.
    #[serde(skip_serializing)]
    tab_checkouts: Vec<checkouts::Saved>,
    pub light: bool,
    #[serde(skip)]
    pub windows_contrast: Option<bool>,
    pub unified: bool,
    pub topo: bool,
    pub history_columns: history::Columns,
    pub recent: Vec<PathBuf>,
    // Cross-workspace safety hints only. Do not add recent-only paths to
    // the catalog. Use lexical normalization, never stat saved locations.
    #[serde(skip)]
    known_roots: HashSet<PathBuf>,
    pub recovery: Vec<crate::recovery::Record>,
    pub bisections: Vec<crate::bisect::Saved>,
    pub sidebar: f32,
    pub split: f32,
    pub files: f32,
    pub collapse_sidebar: bool,
    pub collapse_files: bool,
    pub warm_tabs: usize,
    pub choices: crate::preferences::Choices,
    #[serde(skip)]
    path: Option<PathBuf>,
    #[serde(skip)]
    last: Option<Vec<u8>>,
    #[serde(skip)]
    selection_pending: Option<(Instant, Instant)>,
    #[serde(skip)]
    pub error: Option<String>,
}
pub fn settings_path() -> Option<PathBuf> {
    std::env::var_os("REVGROVE_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("RevGrove")))
        .map(|p| p.join("session.json"))
}
fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(data) => Ok(Some(data)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}
impl Settings {
    pub fn enhanced_contrast(&self) -> bool {
        if self.choices.system_contrast {
            self.windows_contrast.unwrap_or(self.choices.high_contrast)
        } else {
            self.choices.high_contrast
        }
    }

    pub fn tab_limit(&self) -> usize {
        if self.warm_tabs == 0 {
            6
        } else {
            self.warm_tabs.clamp(1, 16)
        }
    }
    pub fn read() -> Self {
        let path = settings_path();
        let result = Self::load(path.clone());
        match result {
            Ok(s) => s,
            Err(error) => Self {
                schema: SCHEMA,
                path,
                error: Some(format!(
                    "会话文件无法加载，已保留原文件并暂停保存 · {error}"
                )),
                ..Self::default()
            },
        }
    }
    #[cfg(test)]
    pub(crate) fn for_fixture(path: &Path) -> io::Result<Self> {
        Self::load(Some(path.to_owned()))
    }

    fn load(path: Option<PathBuf>) -> io::Result<Self> {
        let last = match &path {
            Some(p) => read(p)?,
            None => None,
        };
        let mut s = match &last {
            Some(bytes) => serde_json::from_slice::<Self>(
                bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes),
            )?,
            None => Self::default(),
        };
        if s.schema > SCHEMA {
            return Err(io::Error::other("会话来自版本更高的应用"));
        }
        s.branch_pins.validate()?;
        s.library.repair();
        if s.schema < SCHEMA && !s.tabs.is_empty() {
            let space = s.library.active_mut();
            space.set_tabs(std::mem::take(&mut s.tabs), s.active);
        }
        checkouts::restore(&mut s.library, std::mem::take(&mut s.tab_checkouts))?;
        for space in &mut s.library.spaces {
            space.restore_tab_items();
            s.known_roots.extend(
                space
                    .repos
                    .iter()
                    .filter(|item| item.verified_root)
                    .map(|item| revgrove_git::watch::normalize(&item.path)),
            );
        }
        s.known_roots
            .extend(s.recent.iter().map(|p| revgrove_git::watch::normalize(p)));
        s.schema = SCHEMA;
        s.path = path;
        s.last = last;
        s.recent = distinct(s.recent);
        s.recent.truncate(36);
        Ok(s)
    }
    /// Registration may inspect a file inside a checkout from a different
    /// workspace. A missing inner .git must not silently register its parent.
    pub(crate) fn registration_boundaries(&self) -> HashSet<PathBuf> {
        let mut paths = self.known_roots.clone();
        for space in &self.library.spaces {
            paths.extend(
                space
                    .repos
                    .iter()
                    .filter(|it| it.verified_root)
                    .map(|it| revgrove_git::watch::normalize(&it.path)),
            );
        }
        paths.extend(
            self.recent
                .iter()
                .map(|p| revgrove_git::watch::normalize(p)),
        );
        paths
    }

    pub(crate) fn requires_root(&self, path: &Path, item: Option<&Item>) -> bool {
        item.is_some_and(|it| it.verified_root)
            || self
                .known_roots
                .contains(&revgrove_git::watch::normalize(path))
    }
    pub fn remember(&mut self, path: &Path) {
        self.remember_opened(path, true)
    }

    /// A background refresh still proves the root, but its completion time
    /// does not determine which checkout the user visited most recently.
    pub(crate) fn remember_opened(&mut self, path: &Path, active: bool) {
        self.known_roots
            .insert(revgrove_git::watch::normalize(path));
        self.library.active_mut().ensure(path).verified_root = true;
        if !active {
            return;
        }
        self.recent.retain(|p| p != path);
        self.recent.insert(0, path.to_owned());
        self.recent.truncate(36);
    }
    /// Detach at startup so feature-specific saves can never replace the
    /// owner's profile. The window keeps a private, editable in-memory copy.
    pub(crate) fn detach(&mut self) {
        self.path = None;
        self.last = None;
        self.selection_pending = None;
    }

    // No settings_path() fallback. Detached and unreadable profiles must
    // never gain access to a different window's user-initiated copy.
    #[cfg(windows)]
    pub(crate) fn commit_copy_parent(&self) -> Option<&Path> {
        if self.error.is_some() {
            return None;
        }
        self.path.as_deref()?.parent().filter(|p| p.is_absolute())
    }

    /// A warm-tab change edits only the selected index. Do not serialize or
    /// invalidate thousands of catalog entries on each Ctrl+Tab key repeat.
    pub(crate) fn select_existing(&mut self, index: usize, path: &Path, now: Instant) -> bool {
        let active = self.library.active_mut();
        if active.tabs.get(index).is_none_or(|p| p != path) {
            return false;
        }
        if active.selected != index {
            active.selected = index;
            if self.path.is_some() {
                let pending = self.selection_pending.get_or_insert((now, now));
                pending.1 = now;
            }
        }
        true
    }

    pub(crate) fn flush_selection(&mut self, now: Instant) -> io::Result<()> {
        if self.selection_pending.is_some_and(|(first, last)| {
            now.saturating_duration_since(last) >= Duration::from_millis(350)
                || now.saturating_duration_since(first) >= Duration::from_secs(2)
        }) {
            self.save()?;
        }
        Ok(())
    }

    fn session_bytes(&mut self) -> io::Result<Vec<u8>> {
        // A recent-only root or a root from another workspace can acquire
        // a new catalog row even while it is offline. Keep its exact-root
        // requirement after the recent list rolls over. Never probe disk.
        for space in &mut self.library.spaces {
            for item in &mut space.repos {
                if !item.verified_root
                    && self
                        .known_roots
                        .contains(&revgrove_git::watch::normalize(&item.path))
                {
                    item.verified_root = true;
                }
            }
        }
        checkouts::session_bytes(self)
    }

    // Session copies are explicit local backups. Never make them the new
    // baseline for compare-before-replace, even if the original was unreadable.
    pub(crate) fn save_copy(&mut self) -> io::Result<PathBuf> {
        let path = self
            .path
            .clone()
            .ok_or_else(|| io::Error::other("当前窗口没有独立保存位置"))?;
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("配置目录无效"))?;
        let data = self.session_bytes()?;
        fs::create_dir_all(parent)?;
        session_file(parent, &data, true)
    }

    /// Publish new catalog roots and their group together. An unsuccessful
    /// save must leave the original library and any pending selection intact.
    pub(crate) fn register_roots(
        &mut self,
        roots: Vec<PathBuf>,
        group: &str,
        transient: bool,
        check: impl FnOnce() -> io::Result<()>,
    ) -> Result<usize, String> {
        use revgrove_git::watch::normalize;
        let keys = roots.iter().map(|p| normalize(p)).collect::<HashSet<_>>();
        if roots.is_empty()
            || keys.len() != roots.len()
            || self
                .library
                .active()
                .repos
                .iter()
                .any(|r| keys.contains(&normalize(&r.path)))
        {
            return Err("目录项已变化，请重新核对待登记的路径。".into());
        }
        let mut candidate = self.library.clone();
        let count = candidate.active_mut().collect_roots(roots, group)?;
        if transient {
            check().map_err(|e| e.to_string())?;
            self.library = candidate;
        } else {
            self.save_catalog_checked(candidate, check)
                .map_err(|e| format!("未能保存登记结果 · {e}"))?;
        }
        // Other workspaces and ordinary file opens must see the same
        // boundary now, including before the next session reload.
        self.known_roots.extend(keys);
        Ok(count)
    }

    /// A failed save must also preserve any pending keyboard selection.
    pub(crate) fn save_catalog_checked(
        &mut self,
        candidate: Catalog,
        check: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        if self.path.is_none() {
            return Err(io::Error::other("此窗口不能保存工作空间"));
        }
        let previous = std::mem::replace(&mut self.library, candidate);
        let pending = self.selection_pending;
        if let Err(error) = self.save_checked(check) {
            self.library = previous;
            self.selection_pending = pending;
            return Err(error);
        }
        Ok(())
    }

    pub fn save(&mut self) -> io::Result<()> {
        self.save_checked(|| Ok(()))
    }

    fn save_checked(&mut self, check: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        self.selection_pending = None;
        let Some(p) = self.path.clone() else {
            return Ok(());
        };
        if let Some(message) = &self.error {
            return Err(io::Error::other(message.clone()));
        }
        let Some(parent) = p.parent() else {
            return Err(io::Error::other("配置目录无效"));
        };
        let content = self.session_bytes()?;
        if self.last.as_deref() == Some(&content) {
            return check();
        }
        fs::create_dir_all(parent)?;
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .read(true)
            .open(p.with_extension("lock"))?;
        lock.try_lock()
            .map_err(|_| io::Error::other("另一窗口正在保存会话"))?;
        if read(&p)? != self.last {
            return Err(io::Error::other(
                "其他进程已更新会话，请重新打开应用后再修改设置",
            ));
        }
        let tmp = session_file(parent, &content, false)?;
        // Revalidate transfers and registrations after serialization and lock
        // acquisition, immediately before publishing either workspace list.
        if let Err(err) = check().and_then(|()| fs::rename(&tmp, p)) {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
        self.last = Some(content);
        Ok(())
    }
}

fn session_file(parent: &Path, data: &[u8], copy: bool) -> io::Result<PathBuf> {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S-%3f").to_string();
    let pid = std::process::id();
    for n in 0..64 {
        let path = parent.join(if copy {
            format!("session-copy-{stamp}-{pid}-{n}.json")
        } else {
            format!("session-{stamp}-{pid}-{n}.tmp")
        });
        let mut file = match fs::File::create_new(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        let result = file
            .write_all(data)
            .and_then(|()| if copy { file.sync_all() } else { Ok(()) });
        if let Err(e) = result {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(e);
        }
        return Ok(path);
    }
    Err(io::Error::other("会话副本文件名已占用"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn path_registration_publishes_the_group_only_after_a_successful_save() {
        use crate::open_location::companion_tests::Sample;
        let sample = Sample::new();
        let file = sample.0.join("session.json");
        let mut settings = Settings::load(Some(file.clone())).unwrap();
        let old = sample.0.join("original");
        let candidate = sample.0.join("new");
        settings
            .library
            .active_mut()
            .collect_roots([old.clone()], "保留")
            .unwrap();
        settings.save().unwrap();
        let contents = fs::read(&file).unwrap();
        let before = settings.library.clone();
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(file.with_extension("lock"))
            .unwrap();
        lock.try_lock().unwrap();
        assert!(
            settings
                .register_roots(vec![candidate.clone()], "新增 / 测试", false, || panic!(
                    "lock first"
                ))
                .is_err()
        );
        assert_eq!(settings.library, before);
        assert_eq!(fs::read(&file).unwrap(), contents);
        assert!(!settings.requires_root(&candidate, None));
        drop(lock);
        for transient in [false, true] {
            let error = settings
                .register_roots(
                    vec![candidate.clone()],
                    "新增 / 测试",
                    transient,
                    || {
                        assert_eq!(fs::read(&file)?, contents);
                        Err(io::Error::other("checkout changed"))
                    },
                )
                .unwrap_err();
            assert!(error.contains("checkout changed"));
            assert_eq!(settings.library, before);
            assert_eq!(fs::read(&file).unwrap(), contents);
            assert!(!settings.requires_root(&candidate, None));
        }
        assert_eq!(
            settings
                .register_roots(vec![candidate.clone()], "新增 / 测试", false, || Ok(()))
                .unwrap(),
            1
        );
        assert!(settings.requires_root(&candidate, None));
        assert!(
            settings
                .register_roots(vec![old], "改组", false, || panic!("duplicate"))
                .is_err()
        );
        let saved = Settings::load(Some(file.clone())).unwrap();
        let rows = &saved.library.active().repos;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].group, "保留");
        assert_eq!(rows[1].group, "新增 / 测试");
        assert_eq!(rows[1].path, candidate);
        let disk = fs::read(&file).unwrap();
        let temporary = sample.0.join("temporary");
        settings.detach();
        assert_eq!(
            settings
                .register_roots(vec![temporary.clone()], "临时", true, || Ok(()))
                .unwrap(),
            1
        );
        assert!(settings.requires_root(&temporary, None));
        assert_eq!(settings.library.active().repos.len(), 3);
        assert_eq!(fs::read(&file).unwrap(), disk);
    }

    #[test]
    fn tab_transfer_rolls_back_both_spaces_and_pending_selection_on_save_failure() {
        let root = std::env::temp_dir().join(format!(
            "sg-transfer-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let file = root.join("session.json");
        let mut settings = Settings::load(Some(file.clone())).unwrap();
        let destination = settings.library.add("另一空间", false).unwrap();
        let (a, b) = (root.join("a"), root.join("b"));
        settings
            .library
            .active_mut()
            .set_tabs(vec![a.clone(), b.clone()], 0);
        settings.save().unwrap();
        let original = fs::read(&file).unwrap();
        assert!(settings.select_existing(1, &b, Instant::now()));
        let before = settings.library.clone();
        let selection = settings.selection_pending;
        let mut next = before.clone();
        next.active_mut().set_tabs(vec![a.clone()], 0);
        next.spaces[destination].set_tabs(vec![b.clone()], 0);
        let lock_path = file.with_extension("lock");
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&lock_path)
            .unwrap();
        lock.try_lock().unwrap();
        assert!(
            settings
                .save_catalog_checked(next.clone(), || panic!("lock must fail first"))
                .is_err()
        );
        assert_eq!(settings.library, before);
        assert_eq!(settings.selection_pending, selection);
        assert_eq!(fs::read(&file).unwrap(), original);
        drop(lock);
        let error = settings
            .save_catalog_checked(next.clone(), || {
                assert_eq!(fs::read(&file)?, original);
                Err(io::Error::other("checkout replaced"))
            })
            .unwrap_err();
        assert_eq!(error.to_string(), "checkout replaced");
        assert_eq!(settings.library, before);
        assert_eq!(settings.selection_pending, selection);
        assert_eq!(fs::read(&file).unwrap(), original);
        settings.save_catalog_checked(next, || Ok(())).unwrap();
        let saved = Settings::load(Some(file.clone())).unwrap();
        assert_eq!(saved.library.active().tabs, [a]);
        assert_eq!(saved.library.spaces[destination].tabs, [b]);
        settings.detach();
        assert!(settings.save_catalog_checked(before, || Ok(())).is_err());
        assert_eq!(settings.library.current, 0);
        fs::remove_file(lock_path).unwrap();
        fs::remove_file(file).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn late_parent_refresh_keeps_the_new_checkout_first_and_preserves_root_identity() {
        let parent = std::env::temp_dir().join("来源");
        let added = std::env::temp_dir().join("新工作树");
        let other = std::env::temp_dir().join("另一个后台仓库");
        for parent_first in [false, true] {
            let mut settings = Settings::default();
            settings.remember(&parent);
            let space = settings.library.active_mut();
            space.ensure(&parent).alias = "原别名".to_owned();
            space.ensure(&other).group = "后台".to_owned();
            space.set_tabs(vec![parent.clone(), added.clone(), other.clone()], 1);
            // The approved addition is recorded before the two asynchronous opens.
            settings.remember(&added);
            let mut replies = [(added.as_path(), true), (parent.as_path(), false)];
            if parent_first {
                replies.reverse();
            }
            for (path, active) in replies {
                settings.remember_opened(path, active);
            }
            settings.remember_opened(&other, false);
            assert_eq!(settings.recent, [added.clone(), parent.clone()]);
            let current = settings.library.active();
            assert_eq!(current.tabs[current.selected], added);
            assert_eq!(current.get(&parent).unwrap().alias, "原别名");
            assert_eq!(current.get(&other).unwrap().group, "后台");
            for path in [&parent, &added, &other] {
                assert!(current.get(path).unwrap().verified_root);
                assert!(settings.requires_root(path, None));
            }
        }
    }

    #[test]
    fn unmarked_roots_missing_rows_and_recent_survive_migration_without_disabling_new_locations() {
        let dir = std::env::temp_dir().join(format!(
            "sg-old-roots-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let file = dir.join("session.json");
        let old = serde_json::json!({
           "recent":["C:/recent"],
           "library":{"current":0,"spaces":[
              {"name":"historical","tabs":["C:/orphan"],"repos":[
                 {"path":"C:/legacy","alias":"keep"},
                 {"path":"C:/pending","verified_root":false}
              ]},
              {"name":"other","tabs":["C:/nested"],"repos":[]}
           ]}
        });
        fs::write(&file, serde_json::to_vec(&old).unwrap()).unwrap();
        let mut s = Settings::load(Some(file.clone())).unwrap();
        let requires = |s: &Settings, path: &str| {
            s.requires_root(Path::new(path), s.library.active().get(Path::new(path)))
        };
        for item in ["C:/legacy", "C:/orphan", "C:/nested", "C:/recent"] {
            assert!(requires(&s, item));
        }
        #[cfg(windows)]
        assert!(requires(&s, r"c:\LEGACY"));
        assert!(!requires(&s, "C:/pending"));
        assert!(!requires(&s, "C:/legacy/new"));
        assert!(s.library.active().get(Path::new("C:/recent")).is_none());
        s.library.active_mut().ensure(Path::new("C:/recent"));
        s.recent.clear();
        s.save().unwrap();
        let restored = Settings::load(Some(file.clone())).unwrap();
        assert!(requires(&restored, "C:/recent"));
        assert!(!requires(&restored, "C:/pending"));
        assert_eq!(
            restored
                .library
                .active()
                .get(Path::new("C:/legacy"))
                .unwrap()
                .alias,
            "keep"
        );
        assert_eq!(restored.library.active().tabs.len(), 1);
        fs::remove_file(file).unwrap();
        fs::remove_file(dir.join("session.lock")).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn coalesce_only_navigation_flush_on_close_and_respect_other_writers() {
        let root = std::env::temp_dir().join(format!(
            "sg-warm-save-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let file = root.join("session.json");
        let mut settings = Settings::load(Some(file.clone())).unwrap();
        let paths: [PathBuf; 3] = ["one", "two", "three"].map(PathBuf::from);
        settings.library.active_mut().set_tabs(paths.to_vec(), 0);
        settings.save().unwrap();
        let selected = || {
            Settings::load(Some(file.clone()))
                .unwrap()
                .library
                .active()
                .selected
        };
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        assert!(!settings.select_existing(2, &paths[0], start));
        assert!(settings.select_existing(1, &paths[1], start));
        assert!(settings.select_existing(2, &paths[2], at(250)));
        settings.flush_selection(at(599)).unwrap();
        assert_eq!(selected(), 0);
        settings.flush_selection(at(601)).unwrap();
        assert_eq!(selected(), 2);
        for i in 0..=8 {
            let idx = i % 2;
            let now = at(1000 + i as u64 * 250);
            assert!(settings.select_existing(idx, &paths[idx], now));
            settings.flush_selection(now).unwrap();
            assert_eq!(selected(), if i == 8 { 0 } else { 2 });
        }
        assert!(settings.select_existing(1, &paths[1], at(3100)));
        settings.save().unwrap();
        assert_eq!(selected(), 1);
        assert!(settings.select_existing(0, &paths[0], at(3200)));
        fs::write(&file, b"another writer").unwrap();
        assert!(settings.flush_selection(at(3900)).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"another writer");
        fs::remove_file(file.with_extension("lock")).unwrap();
        fs::remove_file(file).unwrap();
        fs::remove_dir(root).unwrap();
    }
    #[test]
    fn windows_contrast_is_live_and_does_not_replace_manual_preference() {
        let mut s = Settings::default();
        for manual in [true, false] {
            s.choices.high_contrast = manual;
            for following in [true, false] {
                s.choices.system_contrast = following;
                for state in [None, Some(true), Some(false)] {
                    s.windows_contrast = state;
                    assert_eq!(
                        s.enhanced_contrast(),
                        if following {
                            state.unwrap_or(manual)
                        } else {
                            manual
                        }
                    );
                    let raw = serde_json::to_string(&s).unwrap();
                    assert!(!raw.contains("windows_contrast"));
                    let reloaded: Settings = serde_json::from_str(&raw).unwrap();
                    assert_eq!(reloaded.choices.system_contrast, following);
                    assert_eq!(reloaded.choices.high_contrast, manual);
                    assert_eq!(reloaded.windows_contrast, None);
                }
            }
        }
        let older: Settings =
            serde_json::from_str(r#"{"choices":{"high_contrast":true}}"#).unwrap();
        assert!(older.enhanced_contrast());
        assert!(!older.choices.system_contrast);
    }

    #[test]
    fn rescue_copy_is_exclusive_and_never_adopts_a_newer_profile() {
        let root = std::env::temp_dir().join(format!(
            "sg-session-copy-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let path = root.join("session.json");
        let mut s = Settings::load(Some(path.clone())).unwrap();
        s.save().unwrap();
        s.remember(Path::new("C:/项目/工作树"));
        s.light = true;
        let foreign = br#"{"schema":999,"writer":"external"}"#;
        fs::write(&path, foreign).unwrap();
        assert!(s.save().is_err());
        let first = s.save_copy().unwrap();
        let second = s.save_copy().unwrap();
        assert_ne!(first, second);
        assert_eq!(fs::read(&first).unwrap(), fs::read(&second).unwrap());
        let copy = Settings::load(Some(first.clone())).unwrap();
        assert!(copy.light);
        assert!(copy.requires_root(Path::new("C:/项目/工作树"), None));
        assert!(s.save().is_err());
        s.error = Some("invalid input".into());
        s.last = Some(foreign.to_vec());
        assert!(s.save().is_err());
        assert_eq!(fs::read(&path).unwrap(), foreign);
        s.detach();
        assert!(s.save_copy().is_err());
        s.save().unwrap();
        for file in [first, second, path.with_extension("lock"), path] {
            fs::remove_file(file).unwrap();
        }
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn migrate_without_overwriting_a_second_instance() {
        let dir = std::env::temp_dir().join(format!(
            "sg-session-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("session.json");
        fs::write(
            &path,
            r#"{"active":2,"tabs":["C:/one","C:/one","C:/two"],"light":true,"unified":true}"#,
        )
        .unwrap();
        let mut s = Settings::load(Some(path.clone())).unwrap();
        assert_eq!(s.library.active().repos.len(), 2);
        assert!(
            s.library
                .active()
                .repos
                .iter()
                .all(|item| item.verified_root)
        );
        assert_eq!(s.library.active().selected, 1);
        assert!(s.light && s.unified);
        let mut independent = Settings::load(Some(path.clone())).unwrap();
        let before = fs::read(&path).unwrap();
        independent.detach();
        independent.light = false;
        independent.save().unwrap();
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(!path.with_extension("lock").exists());
        let mut concurrent = Settings::load(Some(path.clone())).unwrap();
        s.library.add("开发", false).unwrap();
        s.save().unwrap();
        concurrent.light = false;
        assert!(concurrent.save().is_err());
        let loaded = Settings::load(Some(path.clone())).unwrap();
        assert_eq!(s.library, loaded.library);
        assert!(loaded.light);
        for bytes in [r#"{"schema":999}"#, "{malformed"] {
            fs::write(&path, bytes).unwrap();
            assert!(Settings::load(Some(path.clone())).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), bytes)
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
