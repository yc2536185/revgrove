//! Dashboard selections are checkout paths, never transient row numbers.
//! Reordering, late status replies and filters cannot retarget a command.
use crate::catalog::Item;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub struct Selection {
    pub enabled: bool,
    paths: HashSet<PathBuf>,
    anchor: Option<PathBuf>,
}
impl Selection {
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    pub fn len(&self) -> usize {
        self.paths.len()
    }
    pub fn contains(&self, path: &Path) -> bool {
        self.paths.contains(path)
    }
    pub fn toggle(
        &mut self,
        path: &Path,
        rows: &[usize],
        items: &[Item],
        range: bool,
    ) -> Option<usize> {
        let locate = |p: &Path| {
            rows.iter()
                .position(|i| items.get(*i).is_some_and(|entry| entry.path == p))
        };
        let here = locate(path)?;
        self.enabled = true;
        if range && let Some(from) = self.anchor.as_deref().and_then(locate) {
            for &i in &rows[from.min(here)..=from.max(here)] {
                if let Some(item) = items.get(i) {
                    self.paths.insert(item.path.clone());
                }
            }
        } else {
            self.anchor = Some(path.to_owned());
            if !self.paths.remove(path) {
                self.paths.insert(path.to_owned());
            }
        }
        Some(here)
    }
    pub fn visible(&self, rows: &[usize], items: &[Item]) -> Vec<PathBuf> {
        rows.iter()
            .filter_map(|&i| items.get(i))
            .filter(|item| self.contains(&item.path))
            .map(|item| item.path.clone())
            .collect()
    }
    pub fn select_all(&mut self, rows: &[usize], items: &[Item]) {
        let candidates = rows.iter().filter_map(|i| items.get(*i));
        let clear = candidates.clone().all(|item| self.contains(&item.path));
        self.enabled = true;
        self.anchor = None;
        for item in candidates {
            if clear {
                self.paths.remove(&item.path);
            } else {
                self.paths.insert(item.path.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn items() -> Vec<Item> {
        ["one", "two", "three", "four"]
            .map(|s| Item::named(s.into()))
            .to_vec()
    }
    #[test]
    fn resolve_shift_range_against_latest_order() {
        let data = items();
        let mut picked = Selection::default();
        picked.toggle(Path::new("one"), &[0, 1, 2, 3], &data, false);
        picked.toggle(Path::new("three"), &[1, 0, 3, 2], &data, true);
        assert_eq!(
            picked.visible(&[0, 1, 2, 3], &data),
            [PathBuf::from("one"), "three".into(), "four".into()]
        );
        picked.toggle(Path::new("missing"), &[1, 2, 3], &data, false);
        assert_eq!(picked.len(), 3);
    }
    #[test]
    fn hidden_or_removed_rows_are_never_acted_on() {
        let mut data = items();
        let mut picked = Selection::default();
        picked.select_all(&[1, 2], &data);
        data.remove(1);
        assert_eq!(picked.visible(&[0, 1, 2], &data), [PathBuf::from("three")]);
        picked.select_all(&[0, 2], &data);
        assert_eq!(picked.visible(&[0, 2], &data).len(), 2);
        picked.select_all(&[0, 2], &data);
        assert!(picked.visible(&[0, 2], &data).is_empty());
        assert!(picked.contains(Path::new("three")));
        picked.clear();
        assert!(!picked.enabled);
    }

    #[test]
    fn bulk_selection_preserves_hidden_paths_while_reordering_and_refiltering() {
        let items = (0..4096)
            .map(|i| Item::named(format!("目录/{i}").into()))
            .collect::<Vec<_>>();
        let rows = (0..items.len()).step_by(2).rev().collect::<Vec<_>>();
        let mut picked = Selection::default();
        picked.select_all(&rows, &items);
        assert_eq!(picked.len(), 2048);
        let subset = &rows[200..328];
        assert_eq!(picked.visible(subset, &items).len(), 128);
        picked.select_all(subset, &items);
        assert_eq!(picked.len(), 1920);
        assert_eq!(
            picked.toggle(&items[rows[8]].path, subset, &items, false),
            None
        );
        assert_eq!(
            picked.toggle(&items[rows[207]].path, subset, &items, false),
            Some(7)
        );
        assert_eq!(
            picked.toggle(&items[rows[233]].path, subset, &items, true),
            Some(33)
        );
        let reversed = subset.iter().copied().rev().collect::<Vec<_>>();
        assert_eq!(
            picked.visible(&reversed, &items),
            rows[207..234]
                .iter()
                .rev()
                .map(|i| items[*i].path.clone())
                .collect::<Vec<_>>()
        );
        assert!(picked.contains(&items[rows[8]].path));
    }
}
