//! Derived lookup tables for the current workspace. The catalog and tab
//! order stay authoritative. Discard these tables on any session edit.
use super::{HashMap, HashSet, Item, Path, PathBuf};

pub(super) struct Index {
    items: HashMap<PathBuf, usize>,
    open: HashMap<PathBuf, usize>,
    ranks: HashMap<PathBuf, usize>,
    fixed: HashSet<PathBuf>,
    groups: HashMap<String, usize>,
}

impl Index {
    pub fn new<'a>(
        items: &[Item],
        open: impl Iterator<Item = (usize, &'a Path)>,
        recent: &[PathBuf],
        fixed: &[PathBuf],
    ) -> Self {
        let mut positions = HashMap::with_capacity(items.len());
        let mut groups = HashMap::new();
        for (row, item) in items.iter().enumerate() {
            positions.entry(item.path.clone()).or_insert(row);
            for group in crate::catalog::groups::groups_of(&item.group) {
                if let Some(count) = groups.get_mut(group) {
                    *count += 1;
                } else {
                    groups.insert(group.to_owned(), 1);
                }
            }
        }
        Self {
            items: positions,
            open: open.map(|(row, path)| (path.to_owned(), row)).collect(),
            ranks: recent
                .iter()
                .enumerate()
                .map(|(row, path)| (path.clone(), row))
                .collect(),
            fixed: fixed.iter().cloned().collect(),
            groups,
        }
    }
    pub fn item<'a>(&self, items: &'a [Item], path: &Path) -> Option<&'a Item> {
        items
            .get(*self.items.get(path)?)
            .filter(|item| item.path == path)
    }
    pub fn tab(&self, path: &Path) -> Option<usize> {
        self.open.get(path).copied()
    }
    pub fn rank(&self, path: &Path) -> usize {
        self.ranks.get(path).copied().unwrap_or(usize::MAX)
    }
    pub fn pinned(&self, path: &Path) -> bool {
        self.fixed.contains(path)
    }
    pub fn count(&self, group: &str) -> usize {
        self.groups.get(group).copied().unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_library_matches_linear_reference_and_preserves_case_and_order() {
        let mut items = (0..4096)
            .map(|i| Item {
                path: format!("仓库/{i}/重名").into(),
                group: format!("分组 {}", i % 151),
                alias: format!("别名 {i}"),
                verified_root: true,
                pinned: i % 3 == 0,
                bookmark: 0,
            })
            .collect::<Vec<_>>();
        items[1].group = "a".into();
        items[2].group = "A".into();
        let open: Vec<_> = items
            .iter()
            .rev()
            .step_by(16)
            .map(|item| item.path.clone())
            .collect();
        let fixed = &open[..32];
        let recent = &open[50..86];
        let idx = Index::new(
            &items,
            open.iter().map(|p| p.as_path()).enumerate(),
            recent,
            fixed,
        );
        for (i, path) in open.iter().enumerate() {
            assert_eq!(idx.tab(path), Some(i));
            assert_eq!(
                idx.item(&items, path),
                items.iter().find(|r| r.path == *path)
            );
            assert_eq!(idx.pinned(path), fixed.contains(path));
            assert_eq!(
                idx.rank(path),
                recent.iter().position(|p| p == path).unwrap_or(usize::MAX)
            );
        }
        for i in 0..151 {
            let name = format!("分组 {i}");
            assert_eq!(
                idx.count(&name),
                items.iter().filter(|r| r.group == name).count()
            );
        }
        assert_eq!(
            (idx.count("a"), idx.count("A"), idx.count("empty")),
            (1, 1, 0)
        );
        assert_eq!(idx.tab(&items[0].path), None);
        items.swap(0, 1);
        assert!(idx.item(&items, &items[0].path).is_none());
    }
}
