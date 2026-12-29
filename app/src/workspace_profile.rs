//! A draft contains only editable metadata. Updating order does not copy the
//! workspace's possibly large repository list or change any physical paths.
use super::{Catalog, Workspace, valid_name};
use std::{
    collections::HashSet,
    path::{Component, Path, PathBuf},
};

pub(crate) const COLORS: [u32; 8] = [
    0x487be3, 0x168765, 0x8c59d8, 0xc9791b, 0xc94968, 0x168aa6, 0x728096, 0xbc593c,
];

pub fn workspace_color(color: Option<u32>, index: usize) -> u32 {
    color
        .map(|v| v & 0xffffff)
        .unwrap_or(COLORS[index % COLORS.len()])
}

#[derive(Clone)]
pub(crate) struct Profile {
    pub origin: Option<usize>,
    pub name: String,
    pub color: Option<u32>,
    pub start_empty: bool,
    pub clone_dir: String,
    pub repos: usize,
    pub tabs: usize,
}

impl Profile {
    pub fn from_catalog(book: &Catalog) -> Vec<Self> {
        book.spaces
            .iter()
            .enumerate()
            .map(|(index, w)| Self {
                origin: Some(index),
                name: w.name.clone(),
                color: w.color,
                start_empty: w.start_empty,
                clone_dir: w
                    .clone_dir
                    .as_ref()
                    .map(|d| d.display().to_string())
                    .unwrap_or_default(),
                repos: w.repos.len(),
                tabs: w.tabs.len(),
            })
            .collect()
    }
    pub fn create(items: &[Self]) -> Self {
        let known = items.iter().map(|p| p.name.trim()).collect::<HashSet<_>>();
        let name = (1..)
            .map(|n| format!("工作空间 {n}"))
            .find(|s| !known.contains(s.as_str()))
            .unwrap();
        Self {
            origin: None,
            name,
            color: Some(COLORS[items.len() % COLORS.len()]),
            start_empty: false,
            clone_dir: String::new(),
            repos: 0,
            tabs: 0,
        }
    }
}

pub fn folder(raw: &str) -> Result<Option<PathBuf>, String> {
    let raw = raw.trim().trim_matches('"');
    if raw.is_empty() {
        return Ok(None);
    }
    let path = PathBuf::from(raw);
    if !path.is_absolute()
        || raw.chars().any(char::is_control)
        || path
            .components()
            .any(|item| matches!(item, Component::ParentDir))
    {
        return Err("请输入绝对目录，不要包含上级目录或控制字符".into());
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if !matches!(path.components().next(),Some(Component::Prefix(prefix)) if matches!(prefix.kind(),Prefix::Disk(_)|Prefix::UNC(_,_)))
            || path.components().any(
                |item| matches!(item,Component::Normal(n) if !safe_component(&n.to_string_lossy())),
            )
        {
            return Err("路径中含 Windows 无法使用的名称、设备或字符".into());
        }
    }
    Ok(Some(path))
}
fn safe_component(name: &str) -> bool {
    if name.is_empty()
        || name.ends_with(['.', ' '])
        || name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|'])
        || name.chars().any(char::is_control)
        || name.eq_ignore_ascii_case(".git")
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "NUL" | "AUX" | "PRN" | "CONIN$" | "CONOUT$"
    ) && !["LPT", "COM"].iter().any(|m| {
        stem.strip_prefix(m).is_some_and(|c| {
            matches!(
                c,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

/// Just construct a possible destination. Do not create it, access a network
/// share, open the repository, or include a user name, credential or query.
pub fn clone_suggestion(parent: &Path, source: &str, bare: bool) -> Option<PathBuf> {
    let source = source.trim().trim_end_matches(['\\', '/']);
    if source.is_empty() || source.contains(['?', '#']) || source.chars().any(char::is_control) {
        return None;
    }
    if let Some((_, rest)) = source.split_once("://")
        && !rest.contains('/')
    {
        return None;
    }
    let tail = source.rsplit(['\\', '/', ':']).next()?;
    if tail.contains('@') || !safe_component(tail) {
        return None;
    }
    let base = tail.strip_suffix(".git").unwrap_or(tail);
    if !safe_component(base) {
        return None;
    }
    let leaf = if bare {
        format!("{base}.git")
    } else {
        base.to_owned()
    };
    Some(parent.join(leaf))
}

impl Catalog {
    pub fn start_session(&mut self) {
        for space in &mut self.spaces {
            space.resume_owners.clear();
            if space.start_empty {
                space.checkouts = Default::default();
                space.tabs.clear();
                space.fixed.clear();
                space.selected = 0
            }
        }
    }

    /// Returns true when the live checkout set must be replaced.
    pub fn apply_profiles(
        &mut self,
        profiles: &[Profile],
        activate: Option<usize>,
    ) -> Result<bool, String> {
        if profiles.is_empty() || profiles.len() > 256 {
            return Err("工作空间数量需在 1 至 256 之间".into());
        }
        if activate.is_some_and(|i| i >= profiles.len()) {
            return Err("找不到要打开的工作空间".into());
        }
        let mut seen = HashSet::new();
        let mut names = HashSet::new();
        let mut checked = Vec::with_capacity(profiles.len());
        for profile in profiles {
            if let Some(index) = profile.origin
                && (index >= self.spaces.len() || !seen.insert(index))
            {
                return Err("工作空间列表已变化，请重新打开设置".into());
            }
            let name = valid_name(&profile.name)?;
            if !names.insert(name.to_lowercase()) {
                return Err(format!("工作空间「{name}」重名"));
            }
            let dir = folder(&profile.clone_dir).map_err(|e| format!("{name} · {e}"))?;
            checked.push((profile, name, dir));
        }
        let selected = activate
            .or_else(|| profiles.iter().position(|p| p.origin == Some(self.current)))
            .unwrap_or(0);
        let changed = profiles[selected].origin != Some(self.current);
        let mut known = std::mem::take(&mut self.spaces)
            .into_iter()
            .map(Some)
            .collect::<Vec<_>>();
        self.spaces = checked
            .into_iter()
            .map(|(p, name, dir)| {
                let mut w = p
                    .origin
                    .and_then(|i| known[i].take())
                    .unwrap_or_else(Workspace::default);
                w.name = name;
                w.clone_dir = dir;
                w.color = p.color.map(|c| c & 0xffffff);
                w.start_empty = p.start_empty;
                w
            })
            .collect();
        self.current = selected;
        Ok(changed)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reorder_and_rename_keep_current_by_identity_and_are_transactional() {
        let mut book = Catalog::default();
        book.add("第二", false).unwrap();
        let path = std::env::temp_dir().join("项目");
        book.active_mut().ensure(&path);
        book.active_mut().fixed = vec![path.clone()];
        book.active_mut().tabs = vec![path.clone()];
        let before = book.clone();
        let mut list = Profile::from_catalog(&book);
        list.reverse();
        list[1].name = "第二".into();
        assert!(book.apply_profiles(&list, None).is_err());
        assert_eq!(book, before);
        list[1].name = "核心项目".into();
        list[1].color = Some(0xff2a8aff);
        list[1].clone_dir = path.display().to_string();
        list[1].start_empty = true;
        assert!(!book.apply_profiles(&list, None).unwrap());
        assert_eq!(book.current, 1);
        assert_eq!(book.active().color, Some(0x2a8aff));
        assert_eq!(book.active().tabs[0], path);
        assert_eq!(book.active().clone_dir.as_ref(), Some(&path));
        let saved = serde_json::to_vec(&book).unwrap();
        let mut new_session: Catalog = serde_json::from_slice(&saved).unwrap();
        new_session.start_session();
        assert_eq!(new_session.active().repos[0].path, path);
        assert!(new_session.active().tabs.is_empty());
        assert!(new_session.active().fixed.is_empty());
        assert_eq!(new_session.current, 1);
    }
    #[test]
    fn removal_and_clone_suggestions_never_retarget_an_unrelated_workspace() {
        let mut book = Catalog::default();
        let mut profiles = Profile::from_catalog(&book);
        profiles.push(Profile::create(&profiles));
        profiles.remove(0);
        assert!(book.apply_profiles(&profiles, Some(0)).unwrap());
        let root = std::env::temp_dir();
        for url in [
            "https://host/b/开源.git",
            "ssh@host:team/开源.git",
            "D:\\工作\\开源.git\\",
        ] {
            assert_eq!(
                clone_suggestion(&root, url, false).unwrap(),
                root.join("开源")
            );
            assert_eq!(
                clone_suggestion(&root, url, true).unwrap(),
                root.join("开源.git")
            );
        }
        for url in [
            "https://host",
            "https://host/project?name=abc",
            "user@host",
            "ssh://host/.git",
            "dir/..",
            "dir/AUX.txt",
            "dir/lpt2",
            "dir/COM¹",
        ] {
            assert_eq!(clone_suggestion(&root, url, false), None)
        }
        assert!(folder("../elsewhere").is_err());
        assert!(folder("relative").is_err());
    }
}
