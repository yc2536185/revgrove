//! Group identity is a display path, independent of every repository path.
//! Only the spaced separator used by the original importer is hierarchical.
use super::{Workspace, valid_name};
use std::collections::{HashMap, HashSet};

pub const SEP: &str = " / ";
const MAX_DEPTH: usize = 32;
pub const BOOKMARKS: [(&str, u32); 7] = [
    ("红色", 0xec4951),
    ("橙色", 0xf28c20),
    ("金色", 0xe0b821),
    ("绿色", 0x29a453),
    ("青色", 0x119499),
    ("蓝色", 0x269ddd),
    ("紫色", 0x9860d3),
];
pub fn color(index: u8) -> u32 {
    BOOKMARKS
        .get(index.wrapping_sub(1) as usize)
        .unwrap_or(&BOOKMARKS[2])
        .1
}
pub fn belongs(path: &str, base: &str) -> bool {
    path == base
        || path
            .strip_prefix(base)
            .is_some_and(|suffix| suffix.starts_with(SEP))
}
pub fn parent(path: &str) -> &str {
    path.rsplit_once(SEP).map_or("", |(head, _)| head)
}
pub fn label(path: &str) -> &str {
    path.rsplit_once(SEP).map_or(path, |(_, tail)| tail)
}
pub fn groups_of(mut group: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        if group.is_empty() {
            None
        } else {
            let node = group;
            group = parent(node);
            Some(node)
        }
    })
    .take(MAX_DEPTH)
}
pub fn checked_name(path: &str) -> Result<String, String> {
    let mut parts = vec![];
    for part in path.split(SEP) {
        parts.push(valid_name(part)?);
        if parts.len() > MAX_DEPTH {
            return Err("分组最多 32 层".into());
        }
    }
    Ok(parts.join(SEP))
}

#[derive(Clone, Copy)]
pub(crate) struct Branch {
    pub index: usize,
    pub level: usize,
    pub expandable: bool,
    pub collapsed: bool,
}

impl Workspace {
    pub fn group_rows(&self) -> Vec<Branch> {
        let positions: HashMap<_, _> = self
            .groups
            .iter()
            .enumerate()
            .map(|(i, n)| (n.as_str(), i))
            .collect();
        let mut children = vec![vec![]; self.groups.len() + 1];
        let root = self.groups.len();
        for (i, name) in self.groups.iter().enumerate() {
            let parent = positions.get(parent(name)).copied().unwrap_or(root);
            children[parent].push(i);
        }
        let collapsed = self
            .collapsed_groups
            .iter()
            .map(String::as_str)
            .collect::<HashSet<_>>();
        let mut result = vec![];
        let mut pending: Vec<_> = children[root].iter().rev().map(|&i| (i, 0)).collect();
        while let Some((index, level)) = pending.pop() {
            let hidden = collapsed.contains(self.groups[index].as_str());
            result.push(Branch {
                index,
                level,
                expandable: !children[index].is_empty(),
                collapsed: hidden,
            });
            if !hidden {
                pending.extend(children[index].iter().rev().map(|&i| (i, level + 1)));
            }
        }
        result
    }
    pub fn ensure_group_chain(&mut self, group: &str) {
        let mut chain = groups_of(group).collect::<Vec<_>>();
        while let Some(name) = chain.pop() {
            if !self.groups.iter().any(|g| g == name) {
                self.groups.push(name.to_owned())
            }
        }
    }
    pub(crate) fn repair_groups(&mut self) {
        let mut seen = self.groups.iter().cloned().collect::<HashSet<_>>();
        let mut more = vec![];
        for name in &self.groups {
            for base in groups_of(name).skip(1) {
                if seen.insert(base.to_owned()) {
                    more.push(base.to_owned())
                }
            }
        }
        self.groups.extend(more);
        let mut folded = HashSet::new();
        self.collapsed_groups
            .retain(|name| seen.contains(name) && folded.insert(name.clone()));
    }
    pub fn rename_group(&mut self, old: &str, path: &str) -> Result<String, String> {
        let name = checked_name(path)?;
        if old.is_empty() {
            if self.groups.iter().any(|g| super::eq(g, &name)) {
                return Err("已有同名分组".into());
            }
            self.ensure_group_chain(&name);
        } else if name != old {
            if belongs(&name.to_lowercase(), &old.to_lowercase()) && !super::eq(&name, old) {
                return Err("不能将一个分组移到它自己的子组".into());
            }
            self.rewrite_groups(old, Some(&name))?;
        }
        self.collapsed_groups
            .retain(|g| g == &name || !belongs(&name, g));
        Ok(name)
    }
    pub fn remove_group(&mut self, old: &str) -> Result<(), String> {
        self.rewrite_groups(old, None)
    }
    /// Removal promotes children by one level. Refuse all collisions before
    /// editing a single name so even hidden repositories remain recoverable.
    fn rewrite_groups(&mut self, old: &str, new: Option<&str>) -> Result<(), String> {
        if old.is_empty() || !self.groups.iter().any(|g| g == old) {
            return Err("分组已变化，请刷新后重试".into());
        }
        let base = new.unwrap_or_else(|| parent(old));
        let mut mapping = HashMap::new();
        let mut names = self
            .groups
            .iter()
            .filter(|n| !belongs(n, old))
            .map(|n| n.to_lowercase())
            .collect::<HashSet<_>>();
        for path in &self.groups {
            if !belongs(path, old) {
                continue;
            }
            let tail = &path[old.len()..];
            let replacement = if base.is_empty() {
                tail.trim_start_matches(SEP).to_owned()
            } else {
                format!("{base}{tail}")
            };
            if path != old || new.is_some() {
                if !names.insert(replacement.to_lowercase()) {
                    return Err(format!("目标分组已存在 · {replacement}"));
                }
                checked_name(&replacement)?;
            }
            mapping.insert(path.clone(), replacement);
        }
        if new.is_none() {
            self.groups.retain(|n| n != old);
            self.collapsed_groups.retain(|n| n != old);
        }
        for n in self
            .groups
            .iter_mut()
            .chain(self.collapsed_groups.iter_mut())
            .chain(self.repos.iter_mut().map(|r| &mut r.group))
        {
            if let Some(fresh) = mapping.get(n) {
                n.clone_from(fresh)
            }
        }
        self.repair_groups();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    #[test]
    fn nested_rename_covers_collapsed_descendants_and_is_atomic() {
        let mut w = Workspace::default();
        w.file(Path::new("one"), "一", "团队 / 控制 / 现场")
            .unwrap();
        w.file(Path::new("two"), "二", "团队 / 控制").unwrap();
        w.file(Path::new("three"), "三", "团队一").unwrap();
        w.collapsed_groups.push("团队 / 控制".into());
        assert_eq!(w.group_rows().len(), 3);
        let before = w.clone();
        assert!(w.rename_group("团队", "团队 / 控制 / 回路").is_err());
        assert!(w.rename_group("团队", "团队一").is_err());
        assert_eq!(w, before);
        w.rename_group("团队", "研发").unwrap();
        assert_eq!(w.collapsed_groups, ["研发 / 控制"]);
        assert_eq!(w.repos[0].group, "研发 / 控制 / 现场");
        w.remove_group("研发 / 控制").unwrap();
        assert_eq!(w.repos[0].group, "研发 / 现场");
        assert_eq!(w.repos[1].group, "研发");
        assert_eq!(w.repos[2].group, "团队一");
        assert_eq!(w.repos[0].alias, "一");
        assert_eq!(w.repos[0].path, Path::new("one"));
    }
    #[test]
    fn dissolving_cannot_merge_unrelated_groups_or_delete_catalog_entries() {
        let mut w = Workspace::default();
        w.rename_group("", "A / Child").unwrap();
        w.rename_group("", "Child").unwrap();
        let old = w.clone();
        assert!(w.remove_group("A").is_err());
        assert_eq!(old, w);
        assert!(!belongs("AB / Child", "A"));
        assert_eq!(label("A/B"), "A/B");
        assert_eq!(
            groups_of("A / B / C").collect::<Vec<_>>(),
            ["A / B / C", "A / B", "A"]
        );
        assert!(checked_name(&["X"; 33].join(SEP)).is_err());
    }
}
