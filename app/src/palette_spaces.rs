//! Search the live tabs and the restorable tabs of other workspaces. Do
//! not resolve paths or start Git just to populate this list.
use super::{Entry, Glyph, Route};
use crate::{
    Tab,
    catalog::{Catalog, Workspace},
    label,
    open_location::Binding,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};

pub(super) const LIMIT: usize = 256;

pub(super) struct Choice {
    source: usize,
    space: usize,
    name: String,
    slot: usize,
    path: PathBuf,
    live_id: Option<u64>,
    owner: Option<Binding>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Target {
    Current(usize),
    Saved(usize, usize),
}

fn saved_binding(space: &Workspace, path: &Path) -> Option<Binding> {
    space
        .resume_owners
        .get(path)
        .cloned()
        .or_else(|| space.checkouts.binding(path))
}

impl Choice {
    pub(super) fn key(&self) -> String {
        format!("workspace-tab-{}-{}", self.space, self.slot)
    }

    pub(super) fn resolve(&self, book: &Catalog, tabs: &[Tab]) -> Option<Target> {
        let space = book.spaces.get(self.space)?;
        if book.current != self.source || space.name != self.name {
            return None;
        }
        if let Some(id) = self.live_id {
            let tab = tabs.get(self.slot)?;
            return (self.space == book.current
                && tab.id == id
                && tab.path == self.path
                && !tab.demo)
                .then_some(Target::Current(self.slot));
        }
        (self.space != book.current
            && !space.start_empty
            && self.path.is_absolute()
            && space.tabs.get(self.slot) == Some(&self.path)
            && saved_binding(space, &self.path) == self.owner)
            .then_some(Target::Saved(self.space, self.slot))
    }
}

impl Entry {
    pub(super) fn space_choice(&self) -> Option<&Arc<Choice>> {
        match &self.route {
            Route::SpaceTab(ticket) => Some(ticket),
            _ => None,
        }
    }
}

// Clicking after a query changed must not act on a new occupant of that row.
pub(super) fn same_choice(left: Option<&Arc<Choice>>, right: Option<&Arc<Choice>>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }
}

pub(super) fn switch_scope(input: &str) -> Option<String> {
    let tabs = input.trim_start().strip_prefix(':')?;
    if tabs.starts_with(':') {
        None
    } else if let Some(q) = tabs.strip_prefix('*') {
        Some(format!(":{q}"))
    } else {
        Some(format!(":*{tabs}"))
    }
}

pub(super) fn entries(book: &Catalog, tabs: &[Tab], query: &str) -> Vec<Entry> {
    let mut found = Vec::new();
    let query = query.to_lowercase();
    let words: Vec<_> = query.split_whitespace().collect();
    let spaces =
        std::iter::once(book.current).chain((0..book.spaces.len()).filter(|i| *i != book.current));
    for index in spaces {
        let Some(space) = book.spaces.get(index) else {
            continue;
        };
        let live = index == book.current;
        if !live && (space.start_empty || space.tabs.is_empty()) {
            continue;
        }
        let rows: HashMap<_, _> = space
            .repos
            .iter()
            .map(|item| (item.path.as_path(), item))
            .collect();
        let count = if live { tabs.len() } else { space.tabs.len() };
        for slot in 0..count {
            let (path, live_id, branch) = if live {
                let tab = &tabs[slot];
                if tab.demo {
                    continue;
                }
                (
                    &tab.path,
                    Some(tab.id),
                    tab.repo
                        .as_ref()
                        .and_then(|r| r.branch.as_deref())
                        .unwrap_or(""),
                )
            } else {
                let path = &space.tabs[slot];
                if !path.is_absolute() {
                    continue;
                }
                (path, None, "")
            };
            let item = rows.get(path.as_path());
            let title = item.map(|r| r.title()).unwrap_or_else(|| label(path));
            let group = item.map_or("", |r| r.group.as_str());
            if !words.is_empty() {
                let text = format!("{} {title} {group} {} {branch}", space.name, path.display())
                    .to_lowercase();
                if !words.iter().all(|word| text.contains(word)) {
                    continue;
                }
            }
            let route = Choice {
                source: book.current,
                space: index,
                name: space.name.clone(),
                slot,
                path: path.clone(),
                live_id,
                owner: if live {
                    None
                } else {
                    saved_binding(space, path)
                },
            };
            found.push(Entry {
                label: format!("{}  /  {title}", space.name),
                detail: path.display().to_string(),
                hint: if live {
                    format!("当前 · {}", slot + 1)
                } else {
                    format!("第 {} 项", slot + 1)
                },
                symbol: if live { Glyph::Repo } else { Glyph::Layers },
                route: Route::SpaceTab(Arc::new(route)),
            });
            if found.len() == LIMIT {
                return found;
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::{LIMIT, Target, entries, same_choice, switch_scope};
    use crate::{Tab, catalog::Catalog, open_location::Binding};
    use std::path::PathBuf;

    fn directory(name: &str) -> PathBuf {
        std::env::temp_dir().join("search fixture").join(name)
    }

    #[test]
    fn switching_scope_keeps_the_search_and_leaves_closed_tabs_alone() {
        assert_eq!(switch_scope(":搜索 名称").as_deref(), Some(":*搜索 名称"));
        assert_eq!(switch_scope("  :*调试").as_deref(), Some(":调试"));
        assert_eq!(switch_scope("::调试"), None);
        assert_eq!(switch_scope("仓库"), None);
    }

    #[test]
    fn same_path_in_two_spaces_keeps_separate_tickets_and_live_order() {
        let mut book = Catalog::default();
        let first = directory("one");
        let other = directory("two");
        book.active_mut().file(&first, "同名", "日常").unwrap();
        book.active_mut().tabs = vec![other.clone()];
        let idx = book.add("固件组", false).unwrap();
        let target = &mut book.spaces[idx];
        target.file(&first, "同名", "调试").unwrap();
        target.tabs = vec![other.clone(), first.clone()];
        let mut live = vec![Tab::new(10, first.clone(), false)];
        let found = entries(&book, &live, "同名");
        assert_eq!(found.len(), 2);
        let here = found[0].space_choice().unwrap();
        let there = found[1].space_choice().unwrap();
        assert_eq!(here.resolve(&book, &live), Some(Target::Current(0)));
        assert_eq!(there.resolve(&book, &live), Some(Target::Saved(idx, 1)));
        assert_eq!(entries(&book, &live, "固件 调试 ONE").len(), 1);
        assert_eq!(entries(&book, &live, "two").len(), 1);
        assert!(!same_choice(Some(here), Some(there)));
        let again = entries(&book, &live, "同名");
        assert!(!same_choice(Some(here), again[0].space_choice()));
        assert!(same_choice(None, None));
        live[0] = Tab::new(20, first.clone(), false);
        assert_eq!(here.resolve(&book, &live), None);
        book.spaces[idx]
            .resume_owners
            .insert(first.clone(), Binding::Stamp("changed".into()));
        assert_eq!(there.resolve(&book, &live), None);
        book.spaces[idx].resume_owners.clear();
        book.spaces[idx].tabs.swap(0, 1);
        assert_eq!(there.resolve(&book, &live), None);
        book.spaces[idx].tabs.swap(0, 1);
        book.spaces[idx].name = "renamed".into();
        assert_eq!(there.resolve(&book, &live), None);
        book.spaces[idx].start_empty = true;
        assert_eq!(entries(&book, &live, "同名").len(), 1);
        book.spaces[idx].start_empty = false;
        book.current = idx;
        assert_eq!(there.resolve(&book, &live), None);
    }

    #[test]
    fn bounds_apply_to_matches_only_and_skip_relative_or_demo_paths() {
        let mut book = Catalog::default();
        let idx = book.add("many", false).unwrap();
        book.spaces[idx].tabs.push("relative".into());
        book.spaces[idx]
            .tabs
            .extend((0..=LIMIT).map(|i| directory(&format!("r-{i}"))));
        let tabs = [Tab::new(1, directory("example"), true)];
        assert_eq!(entries(&book, &tabs, "").len(), LIMIT);
        assert!(entries(&book, &tabs, "relative").is_empty());
        assert!(entries(&book, &tabs, "example").is_empty());
        let found = entries(&book, &tabs, &format!("r-{LIMIT}"));
        assert_eq!(
            found[0].space_choice().unwrap().resolve(&book, &tabs),
            Some(Target::Saved(idx, LIMIT + 1))
        );
    }
}
