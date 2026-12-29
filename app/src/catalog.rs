//! Session metadata only. No operation here creates, deletes or renames a repository.
use serde::{Deserialize, Serialize};
#[path = "catalog_closed.rs"]
mod closed;
#[path = "catalog_groups.rs"]
pub(crate) mod groups;
#[path = "workspace_profile.rs"]
pub(crate) mod profile;
use std::{
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Default, Clone, Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct Item {
    pub path: PathBuf,
    /// A saved repository path requires an exact root. Older session items
    /// had no flag. Only an explicit false (or a new in-memory location)
    /// represents a path that can still use upward discovery.
    #[serde(default = "saved_root")]
    pub verified_root: bool,
    pub alias: String,
    pub group: String,
    pub pinned: bool,
    pub bookmark: u8,
}
fn saved_root() -> bool {
    true
}

impl Item {
    pub fn restored(path: PathBuf) -> Self {
        Self {
            verified_root: true,
            ..Self::named(path)
        }
    }
    pub fn named(path: PathBuf) -> Self {
        Self {
            path,
            ..Self::default()
        }
    }
    pub fn title(&self) -> String {
        if self.alias.is_empty() {
            self.path
                .file_name()
                .unwrap_or_else(|| self.path.as_os_str())
                .to_string_lossy()
                .into_owned()
        } else {
            self.alias.clone()
        }
    }
}

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, Eq, Default)]
#[serde(default)]
pub struct Workspace {
    pub name: String,
    pub color: Option<u32>,
    pub start_empty: bool,
    pub clone_dir: Option<PathBuf>,
    pub repos: Vec<Item>,
    pub tabs: Vec<PathBuf>,
    /// In-memory only. Cloning, renaming or moving a workspace preserves its
    /// own checkout bindings. No filesystem IDs go into sessions or exports.
    #[serde(skip)]
    pub(crate) resume_owners: HashMap<PathBuf, crate::open_location::Binding>,
    #[serde(skip)]
    pub(crate) checkouts: crate::settings::Checkouts,
    #[serde(skip)]
    pub(crate) closed: VecDeque<closed::ClosedTab>,
    pub fixed: Vec<PathBuf>,
    pub selected: usize,
    pub groups: Vec<String>,
    pub collapsed_groups: Vec<String>,
}
impl Workspace {
    fn new(name: String) -> Self {
        Self {
            name,
            ..Self::default()
        }
    }
    pub fn get(&self, path: &Path) -> Option<&Item> {
        self.repos.iter().find(|r| r.path == path)
    }
    /// Some pre-workspace sessions and old workspaces have tab paths but
    /// no catalog rows. Do not infer a parent repository on first restore.
    pub(crate) fn restore_tab_items(&mut self) {
        let known = self
            .repos
            .iter()
            .map(|it| it.path.as_path())
            .collect::<HashSet<_>>();
        let missing = self
            .tabs
            .iter()
            .filter(|p| !known.contains(p.as_path()))
            .cloned()
            .map(Item::restored)
            .collect::<Vec<_>>();
        self.repos.extend(missing);
    }
    pub fn ensure(&mut self, path: &Path) -> &mut Item {
        if let Some(i) = self.repos.iter().position(|r| r.path == path) {
            return &mut self.repos[i];
        }
        self.repos.push(Item::named(path.to_owned()));
        self.repos.last_mut().unwrap()
    }
    pub fn forget(&mut self, path: &Path) {
        self.forget_closed(path);
        self.repos.retain(|r| r.path != path);
        self.remove_tab(path);
    }
    /// Retire only this open slot. Keep the catalog entry and its reopen record.
    pub(crate) fn remove_tab(&mut self, path: &Path) {
        self.fixed.retain(|p| p != path);
        self.resume_owners.remove(path);
        self.checkouts.forget(path);
        if let Some(idx) = self.tabs.iter().position(|p| p == path) {
            self.tabs.remove(idx);
            self.selected = self
                .selected
                .saturating_sub(usize::from(idx < self.selected))
                .min(self.tabs.len().saturating_sub(1));
        }
    }
    pub fn set_tabs(&mut self, tabs: Vec<PathBuf>, selected: usize) {
        let current = tabs.get(selected).cloned();
        self.tabs = distinct(tabs);
        let open: HashSet<_> = self.tabs.iter().collect();
        self.resume_owners.retain(|path, _| open.contains(path));
        self.checkouts.retain(&open);
        self.closed.retain(|it| !open.contains(&it.path));
        self.fixed.retain(|p| open.contains(p));
        self.selected = current
            .and_then(|p| self.tabs.iter().position(|t| *t == p))
            .unwrap_or(0);
    }
    pub fn file(&mut self, path: &Path, alias: &str, group: &str) -> Result<(), String> {
        let alias = alias.trim();
        if !alias.is_empty() {
            valid_name(alias)?;
        }
        let mut name = String::new();
        if !group.trim().is_empty() {
            name = groups::checked_name(group)?;
            if let Some(existing) = self.groups.iter().find(|s| eq(s, &name)) {
                name.clone_from(existing)
            } else {
                self.ensure_group_chain(&name)
            }
        }
        let item = self.ensure(path);
        item.alias = alias.to_owned();
        item.group = name;
        Ok(())
    }
    pub fn assign_group(&mut self, paths: &[PathBuf], group: &str) -> Result<usize, String> {
        let selected: HashSet<_> = paths.iter().collect();
        if selected.is_empty() {
            return Err("没有选中仓库".into());
        }
        if self
            .repos
            .iter()
            .filter(|item| selected.contains(&item.path))
            .count()
            != selected.len()
        {
            return Err("所选仓库已经变化，请重新选择".into());
        }
        let name = if group.trim().is_empty() {
            String::new()
        } else {
            let name = groups::checked_name(group)?;
            if let Some(known) = self.groups.iter().find(|n| eq(n, &name)) {
                known.clone()
            } else {
                self.ensure_group_chain(&name);
                name
            }
        };
        for item in &mut self.repos {
            if selected.contains(&item.path) {
                item.group.clone_from(&name)
            }
        }
        Ok(selected.len())
    }
    pub fn collect(
        &mut self,
        paths: impl IntoIterator<Item = PathBuf>,
        group: &str,
    ) -> Result<usize, String> {
        let group = if group.trim().is_empty() {
            String::new()
        } else {
            groups::checked_name(group)?
        };
        let mut known = self
            .repos
            .iter()
            .map(|item| item.path.clone())
            .collect::<HashSet<_>>();
        let mut added = Vec::new();
        for path in paths {
            if !path.as_os_str().is_empty() && known.insert(path.clone()) {
                added.push(path)
            }
        }
        if added.is_empty() {
            return Ok(0);
        }
        let group = if let Some(found) = self.groups.iter().find(|name| eq(name, &group)) {
            found.clone()
        } else {
            if !group.is_empty() {
                self.ensure_group_chain(&group);
            }
            group
        };
        let count = added.len();
        self.repos.extend(added.into_iter().map(|path| Item {
            group: group.clone(),
            ..Item::named(path)
        }));
        Ok(count)
    }

    /// Scans and linked-tree lists return root candidates. They must never
    /// fall back to looking up a parent when first opened. Explicit paths
    /// supplied by the user still go through collect and first discovery.
    pub fn collect_roots(
        &mut self,
        paths: impl IntoIterator<Item = PathBuf>,
        group: &str,
    ) -> Result<usize, String> {
        let ordered = paths.into_iter().collect::<Vec<_>>();
        let added = self.collect(ordered.iter().cloned(), group)?;
        let roots = ordered.into_iter().collect::<HashSet<_>>();
        for item in &mut self.repos {
            if roots.contains(&item.path) {
                item.verified_root = true;
            }
        }
        Ok(added)
    }
    fn repair(&mut self) {
        let tabs = std::mem::take(&mut self.tabs);
        self.set_tabs(tabs, self.selected);
        let mut paths = HashSet::new();
        self.repos
            .retain(|r| !r.path.as_os_str().is_empty() && paths.insert(r.path.clone()));
        let mut groups = HashSet::new();
        self.groups
            .retain(|s| !s.is_empty() && groups.insert(s.clone()));
        for r in &self.repos {
            if !r.group.is_empty() && groups.insert(r.group.clone()) {
                self.groups.push(r.group.clone())
            }
        }
        self.repair_groups();
    }
    pub fn replace(&mut self, old: &Path, new: &Path) {
        if old == new {
            return;
        }
        self.forget_closed(old);
        self.resume_owners.remove(old);
        self.checkouts.forget(old);
        if let Some(index) = self.repos.iter().position(|r| r.path == old) {
            let mut previous = self.repos.remove(index);
            if let Some(other) = self.repos.iter_mut().find(|r| r.path == new) {
                if other.alias.is_empty() {
                    other.alias = previous.alias;
                }
                if other.group.is_empty() {
                    other.group = previous.group;
                }
                if previous.pinned && !other.pinned {
                    other.bookmark = previous.bookmark;
                }
                other.pinned |= previous.pinned;
                other.verified_root |= previous.verified_root;
            } else {
                previous.path = new.to_owned();
                self.repos.insert(index, previous);
            }
        }
        for t in self.tabs.iter_mut().chain(&mut self.fixed) {
            if *t == old {
                *t = new.to_owned()
            }
        }
        self.repair();
    }
}

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct Catalog {
    pub spaces: Vec<Workspace>,
    pub current: usize,
}
impl Default for Catalog {
    fn default() -> Self {
        Self {
            spaces: vec![Workspace::new("默认空间".into())],
            current: 0,
        }
    }
}
impl Catalog {
    pub fn repair(&mut self) {
        if self.spaces.is_empty() {
            *self = Self::default()
        }
        self.current = self.current.min(self.spaces.len() - 1);
        let mut names = HashSet::new();
        for (i, s) in self.spaces.iter_mut().enumerate() {
            s.repair();
            let mut name = s.name.trim().to_owned();
            if name.is_empty() {
                name = format!("工作空间 {}", i + 1);
            }
            while !names.insert(name.to_lowercase()) {
                name.push('·')
            }
            s.name = name;
        }
    }
    pub fn active(&self) -> &Workspace {
        &self.spaces[self.current]
    }
    pub fn active_mut(&mut self) -> &mut Workspace {
        &mut self.spaces[self.current]
    }
    pub fn add(&mut self, name: &str, duplicate: bool) -> Result<usize, String> {
        let name = self.check(name, None)?;
        let mut new = if duplicate {
            self.active().clone()
        } else {
            Workspace::default()
        };
        new.closed.clear();
        new.name = name;
        self.spaces.push(new);
        Ok(self.spaces.len() - 1)
    }
    pub fn rename(&mut self, name: &str) -> Result<(), String> {
        let name = self.check(name, Some(self.current))?;
        self.active_mut().name = name;
        Ok(())
    }
    fn check(&self, name: &str, omit: Option<usize>) -> Result<String, String> {
        let name = valid_name(name)?;
        if self
            .spaces
            .iter()
            .enumerate()
            .any(|(i, s)| Some(i) != omit && eq(&s.name, &name))
        {
            return Err("已有同名工作空间".into());
        }
        Ok(name)
    }
    pub fn remove_current(&mut self) -> Result<(), String> {
        if self.spaces.len() < 2 {
            return Err("至少保留一个工作空间".into());
        }
        self.spaces.remove(self.current);
        self.current = self.current.min(self.spaces.len() - 1);
        Ok(())
    }
    pub fn replace(&mut self, old: &Path, new: &Path) {
        for workspace in &mut self.spaces {
            workspace.replace(old, new)
        }
    }
    pub fn remove_path(&mut self, path: &Path) {
        for workspace in &mut self.spaces {
            workspace.forget(path)
        }
    }
}

pub fn distinct(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    paths
        .into_iter()
        .filter(|p| !p.as_os_str().is_empty() && seen.insert(p.clone()))
        .collect()
}
fn valid_name(s: &str) -> Result<String, String> {
    let s = s.trim();
    if s.is_empty() || s.chars().any(char::is_control) || s.chars().count() > 64 {
        return Err("名称需为 1 到 64 个字符，不能包含换行或控制字符".into());
    }
    Ok(s.to_owned())
}
fn eq(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

#[derive(Default, Debug)]
pub struct Scan {
    pub paths: Vec<PathBuf>,
    pub visited: usize,
    pub skipped: usize,
    pub limited: bool,
}
fn discoverable(p: &Path) -> bool {
    let git = p.join(".git");
    (git.is_dir() && git.join("HEAD").is_file())
        || git.is_file()
        || (p.join("HEAD").is_file()
            && p.join("objects").is_dir()
            && (p.join("refs").is_dir() || p.join("reftable").is_dir()))
}
fn skip(entry: &fs::DirEntry) -> bool {
    let name = entry.file_name();
    let name = name.to_string_lossy();
    if matches!(
        name.as_ref(),
        ".git"
            | ".hg"
            | ".svn"
            | ".toolchain"
            | ".local"
            | ".upgrade"
            | "node_modules"
            | "target"
            | "__pycache__"
            | ".venv"
            | "$RECYCLE.BIN"
            | "System Volume Information"
    ) {
        return true;
    }
    if !entry.file_type().is_ok_and(|ft| ft.is_dir()) {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if !entry
            .metadata()
            .is_ok_and(|m| m.file_attributes() & 0x400 == 0)
        {
            return true;
        }
    }
    false
}
/// Find candidates, never run a repository's Git hooks/filters during discovery.
/// Each chosen candidate goes through normal Git::open before an operation.
pub fn scan(
    root: &Path,
    depth_limit: usize,
    nested: bool,
    cancel: impl Fn() -> bool,
    mut progress: impl FnMut(usize, usize),
) -> io::Result<Scan> {
    let mut queue = VecDeque::from([(root.to_owned(), 0usize)]);
    let mut result = Scan::default();
    let mut found = BTreeSet::new();
    const MAX_VISITS: usize = 50_000;
    while let Some((path, depth)) = queue.pop_front() {
        if cancel() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "扫描已取消"));
        }
        result.visited += 1;
        if result.visited % 128 == 1 {
            progress(result.visited, found.len())
        }
        if discoverable(&path) {
            found.insert(path.clone());
            if !nested || !path.join(".git").exists() {
                continue;
            }
        }
        if depth >= depth_limit {
            continue;
        }
        let children = match fs::read_dir(&path) {
            Ok(it) => it,
            Err(e) if depth == 0 => return Err(e),
            Err(_) => {
                result.skipped += 1;
                continue;
            }
        };
        for child in children {
            if cancel() {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "扫描已取消"));
            }
            let Ok(entry) = child else {
                result.skipped += 1;
                continue;
            };
            if skip(&entry) {
                continue;
            }
            if queue.len() + result.visited >= MAX_VISITS {
                result.limited = true;
                break;
            }
            queue.push_back((entry.path(), depth + 1));
        }
    }
    result.paths = found.into_iter().collect();
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn naming_and_group_changes_preserve_tabs() {
        let mut c = Catalog::default();
        let s = c.active_mut();
        s.file(Path::new("one"), " 工作 ", "Apps").unwrap();
        s.file(Path::new("two"), "Other", "apps").unwrap();
        s.set_tabs(vec!["one".into(), "one".into(), "two".into()], 2);
        assert_eq!(s.selected, 1);
        assert_eq!(s.groups, ["Apps"]);
        s.rename_group("Apps", "软件").unwrap();
        s.remove_group("软件").unwrap();
        assert!(s.repos.iter().all(|r| r.group.is_empty()));
        assert_eq!(s.tabs.len(), 2);
        assert_eq!(c.add("Features", true).unwrap(), 1);
        assert!(c.add("features", false).is_err());
        c.current = 1;
        c.rename("软件").unwrap();
        c.active_mut().forget(Path::new("one"));
        assert_eq!(c.active().tabs, [PathBuf::from("two")]);
        assert_eq!(c.spaces[0].tabs.len(), 2);
        c.remove_current().unwrap();
        assert!(c.remove_current().is_err());
    }
    #[test]
    fn moving_updates_all_spaces_and_preserves_labels() {
        let mut c = Catalog::default();
        let s = c.active_mut();
        s.file(Path::new("old"), "本地", "group").unwrap();
        s.ensure(Path::new("old")).pinned = true;
        s.set_tabs(vec!["other".into(), "old".into(), "new".into()], 1);
        c.add("copy", true).unwrap();
        c.replace(Path::new("old"), Path::new("new"));
        for s in &c.spaces {
            assert_eq!(s.tabs.len(), 2);
            assert_eq!(s.selected, 1);
            assert!(s.get(Path::new("new")).unwrap().pinned);
        }
        let encoded = serde_json::to_vec(&c).unwrap();
        assert_eq!(serde_json::from_slice::<Catalog>(&encoded).unwrap(), c);
        c.remove_path(Path::new("new"));
        assert_eq!(c.active().tabs.len(), 1);
    }
    #[test]
    fn collected_roots_do_not_change_first_discovery_for_unrelated_input_paths() {
        let mut book = Workspace::default();
        book.collect(["new/file".into(), "known".into()], "")
            .unwrap();
        assert_eq!(
            book.collect_roots(["known".into(), "scanned".into(), "linked".into()], "trees")
                .unwrap(),
            2
        );
        assert!(!book.get(Path::new("new/file")).unwrap().verified_root);
        for name in ["known", "scanned", "linked"] {
            assert!(book.get(Path::new(name)).unwrap().verified_root);
        }
        assert_eq!(book.get(Path::new("known")).unwrap().group, "");
        assert_eq!(book.get(Path::new("linked")).unwrap().group, "trees");
    }
    #[test]
    fn scanner_preserves_depth_and_stops_at_repo_boundaries() {
        let path = std::env::temp_dir().join(format!(
            "sg-scan-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&path).unwrap();
        for base in [
            "one/.git",
            "one/nested/.git",
            "target/ignore/.git",
            "two.git/objects",
            "two.git/refs",
            "group/linked",
        ] {
            fs::create_dir_all(path.join(base)).unwrap();
        }
        for name in [
            "one/.git/HEAD",
            "one/nested/.git/HEAD",
            "target/ignore/.git/HEAD",
            "two.git/HEAD",
            "group/linked/.git",
        ] {
            fs::write(path.join(name), "gitdir: sample").unwrap()
        }
        let run = |depth, nested| {
            scan(&path, depth, nested, || false, |_, _| {})
                .unwrap()
                .paths
                .len()
        };
        assert_eq!(run(1, false), 2);
        assert_eq!(run(3, false), 3);
        assert_eq!(run(3, true), 4);
        assert_eq!(
            scan(&path, 3, true, || true, |_, _| {}).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        fs::remove_dir_all(path).unwrap();
    }
}
