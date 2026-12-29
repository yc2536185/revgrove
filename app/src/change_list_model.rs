//! Flat storage for a compact directory tree and its current projection.
//! File IDs always refer to the caller's original Vec<Change>, never to a
//! visual index. Folder spans index a separate directory-ordered leaf list.

use revgrove_git::Change;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    ops::Range,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

#[derive(Default)]
struct Folder {
    path: PathBuf,
    children: BTreeMap<OsString, usize>,
    files: Vec<usize>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Item {
    File(usize),
    Folder,
}

#[derive(Debug)]
struct Node {
    kind: Item,
    /// Absolute in tree order, including children not currently expanded.
    span: Range<usize>,
    /// Index immediately following this subtree in the flattened tree.
    next: usize,
    parent: Option<usize>,
    depth: usize,
    label: String,
    folder: PathBuf,
}

#[derive(Debug)]
struct Leaf {
    change: Change,
    key: String,
}

#[derive(Default, Debug)]
struct Catalog {
    leaves: Vec<Leaf>,
    nodes: Vec<Node>,
    /// Source index to node ID.
    files: Vec<usize>,
    /// Tree ordinal to source index.
    order: Vec<usize>,
    flat: Vec<usize>,
}

fn display(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

enum Visit {
    Open {
        id: usize,
        parent: Option<usize>,
        depth: usize,
    },
    Close(usize),
    Leaf {
        file: usize,
        parent: Option<usize>,
        depth: usize,
    },
}

impl Catalog {
    fn build(changes: &[Change]) -> Self {
        let mut folders = vec![Folder::default()];
        let mut leaves = Vec::with_capacity(changes.len());
        for (i, change) in changes.iter().enumerate() {
            let mut current = 0;
            if let Some(parent) = change.path.parent() {
                for component in parent.iter() {
                    if let Some(&id) = folders[current].children.get(component) {
                        current = id;
                    } else {
                        let id = folders.len();
                        let path = folders[current].path.join(component);
                        folders[current].children.insert(component.to_owned(), id);
                        folders.push(Folder {
                            path,
                            ..Default::default()
                        });
                        current = id;
                    }
                }
            }
            folders[current].files.push(i);
            let mut key = display(&change.path).to_lowercase();
            if let Some(old) = &change.old_path {
                key.push('\n');
                key.push_str(&display(old).to_lowercase());
            }
            leaves.push(Leaf {
                change: change.clone(),
                key,
            });
        }
        let mut flat = (0..changes.len()).collect::<Vec<_>>();
        flat.sort_unstable_by(|&a, &b| leaves[a].key.cmp(&leaves[b].key).then(a.cmp(&b)));
        let mut catalog = Self {
            leaves,
            files: vec![0; changes.len()],
            order: Vec::with_capacity(changes.len()),
            nodes: Vec::with_capacity(changes.len() + folders.len()),
            flat,
        };
        // Explicit walk to avoid recursive calls on deeply nested Git names.
        let mut stack = vec![Visit::Open {
            id: 0,
            parent: None,
            depth: 0,
        }];
        while let Some(visit) = stack.pop() {
            let at = catalog.nodes.len();
            let start = catalog.order.len();
            match visit {
                Visit::Open {
                    mut id,
                    mut parent,
                    mut depth,
                } => {
                    if id != 0 {
                        // Merge a chain of folders with a single child and no
                        // files of their own, keeping the real path as the ID.
                        while folders[id].files.is_empty() && folders[id].children.len() == 1 {
                            id = *folders[id].children.values().next().unwrap();
                        }
                        let full = &folders[id].path;
                        let label = parent
                            .and_then(|n| full.strip_prefix(&catalog.nodes[n].folder).ok())
                            .unwrap_or(full);
                        catalog.nodes.push(Node {
                            kind: Item::Folder,
                            span: start..start,
                            next: at + 1,
                            parent,
                            depth,
                            label: display(label),
                            folder: full.clone(),
                        });
                        stack.push(Visit::Close(at));
                        parent = Some(at);
                        depth += 1;
                    }
                    let folder = &mut folders[id];
                    folder.files.sort_unstable_by(|&a, &b| {
                        catalog.leaves[a]
                            .key
                            .cmp(&catalog.leaves[b].key)
                            .then(a.cmp(&b))
                    });
                    for &file in folder.files.iter().rev() {
                        stack.push(Visit::Leaf {
                            file,
                            parent,
                            depth,
                        });
                    }
                    for &id in folder.children.values().rev() {
                        stack.push(Visit::Open { id, parent, depth });
                    }
                }
                Visit::Close(id) => {
                    catalog.nodes[id].span.end = start;
                    catalog.nodes[id].next = at;
                }
                Visit::Leaf {
                    file,
                    parent,
                    depth,
                } => {
                    let change = &changes[file];
                    let name = change
                        .path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    catalog.files[file] = at;
                    catalog.order.push(file);
                    catalog.nodes.push(Node {
                        kind: Item::File(file),
                        span: start..start + 1,
                        next: at + 1,
                        parent,
                        depth,
                        label: name,
                        folder: PathBuf::new(),
                    });
                }
            }
        }
        catalog
    }
}

#[derive(Debug)]
struct Row {
    node: usize,
    /// Span in Model::matches, including descendants of closed directories.
    span: Range<usize>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Pick {
    pub additive: bool,
    pub range: bool,
}

pub(super) struct Visible<'a> {
    pub kind: Item,
    pub depth: usize,
    pub label: &'a str,
    pub path: &'a Path,
    pub old_path: Option<&'a Path>,
    pub collapsed: bool,
    pub total: usize,
    pub selected: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Neighbours {
    projection: u64,
    pub current: usize,
    pub position: usize,
    pub count: usize,
    pub previous: Option<usize>,
    pub next: Option<usize>,
}

#[derive(Default)]
pub(super) struct Model {
    projection_id: u64,
    catalog: Catalog,
    closed: BTreeSet<PathBuf>,
    before_filter: Option<BTreeSet<PathBuf>>,
    rows: Vec<Row>,
    // Unlike matches, excludes children of folded directories. Keep this
    // sorted row index so a repaint never walks thousands of folder rows.
    file_rows: Vec<usize>,
    positions: Vec<Option<usize>>,
    matches: Vec<usize>,
    by_source: Vec<usize>,
    selection: BTreeSet<usize>,
    // File-only actions never inherit an automatic preview, a folder span,
    // a collapsed subtree or the select-all command.
    explicit_files: bool,
    ordered_selection: Vec<usize>,
    pub cursor: Option<usize>,
    anchor: Option<usize>,
    pub flat: bool,
    pub query: String,
}

impl Model {
    pub fn reset(&mut self, changes: &[Change]) {
        self.catalog = Catalog::build(changes);
        let current = self
            .catalog
            .nodes
            .iter()
            .filter(|n| n.kind == Item::Folder)
            .map(|n| n.folder.as_path())
            .collect::<BTreeSet<_>>();
        self.closed.retain(|p| current.contains(p.as_path()));
        if let Some(saved) = &mut self.before_filter {
            saved.retain(|p| current.contains(p.as_path()));
        }
        self.selection.clear();
        self.explicit_files = false;
        self.project();
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }
    /// Identifies the mapping from visible rows to files, including folder spans.
    /// Selection and focus updates alone keep the same mapping.
    pub fn projection_id(&self) -> u64 {
        self.projection_id
    }
    pub fn matching(&self) -> usize {
        self.matches.len()
    }
    pub fn selected_count(&self) -> usize {
        self.selection.len()
    }
    pub fn explicit_files(&self) -> bool {
        self.explicit_files
            && !self.selection.is_empty()
            && self
                .selection
                .iter()
                .all(|&id| self.positions[self.catalog.files[id]].is_some())
    }
    pub fn any_closed(&self) -> bool {
        !self.closed.is_empty()
    }

    pub fn selected_changes(&self, changes: &[Change]) -> Vec<Change> {
        if changes.len() != self.catalog.leaves.len() {
            return Vec::new();
        }
        // Fail the entire action if even one selected source row was changed,
        // reordered or replaced without a model reset.
        self.selection
            .iter()
            .map(|&i| {
                let live = changes.get(i)?;
                (*live == self.catalog.leaves[i].change).then(|| live.clone())
            })
            .collect::<Option<Vec<_>>>()
            .unwrap_or_default()
    }

    fn project(&mut self) {
        // A freshly loaded list can reuse the same paths, positions and tab ID.
        // Never let callbacks from its predecessor act on its new rows.
        static NEXT: AtomicU64 = AtomicU64::new(1);
        self.projection_id = NEXT.fetch_add(1, Ordering::Relaxed);
        self.cursor = None;
        self.anchor = None;
        self.rows.clear();
        self.file_rows.clear();
        self.matches.clear();
        self.positions = vec![None; self.catalog.nodes.len()];
        self.by_source = vec![usize::MAX; self.catalog.leaves.len()];
        let terms = self
            .query
            .split_whitespace()
            .map(|s| s.to_lowercase().replace('\\', "/"))
            .collect::<Vec<_>>();
        let mut prefix = Vec::with_capacity(self.by_source.len() + 1);
        let order = if self.flat {
            &self.catalog.flat
        } else {
            &self.catalog.order
        };
        prefix.push(0);
        for &id in order {
            let key = &self.catalog.leaves[id].key;
            if terms.iter().all(|s| key.contains(s)) {
                let at = self.matches.len();
                self.by_source[id] = at;
                self.matches.push(id);
                if self.flat {
                    let node = self.catalog.files[id];
                    self.positions[node] = Some(at);
                    self.file_rows.push(at);
                    self.rows.push(Row {
                        node,
                        span: at..at + 1,
                    });
                }
            }
            prefix.push(self.matches.len());
        }
        if !self.flat {
            let mut i = 0;
            while i < self.catalog.nodes.len() {
                let node = &self.catalog.nodes[i];
                let span = prefix[node.span.start]..prefix[node.span.end];
                if span.is_empty() {
                    i = node.next;
                    continue;
                }
                self.positions[i] = Some(self.rows.len());
                if matches!(node.kind, Item::File(_)) {
                    self.file_rows.push(self.rows.len());
                }
                self.rows.push(Row { node: i, span });
                if node.kind == Item::Folder && self.closed.contains(&node.folder) {
                    i = node.next;
                } else {
                    i += 1;
                }
            }
        }
        self.selection
            .retain(|&id| self.by_source[id] != usize::MAX);
        self.count_selection();
    }

    /// Selection counts for a directory then need two binary searches, even
    /// when the directory has tens of thousands of descendants.
    fn count_selection(&mut self) {
        self.ordered_selection.clear();
        self.ordered_selection
            .extend(self.selection.iter().map(|&id| self.by_source[id]));
        self.ordered_selection.sort_unstable();
    }

    pub fn filter(&mut self, query: String) {
        if self.query == query {
            return;
        }
        if query.is_empty() {
            self.closed = self.before_filter.take().unwrap_or_default();
        } else if self.query.is_empty() {
            self.before_filter = Some(std::mem::take(&mut self.closed));
        } else {
            self.closed.clear();
        }
        self.query = query;
        self.selection.clear();
        self.explicit_files = false;
        self.project();
        self.cursor = self.first_file();
    }

    pub fn switch_view(&mut self) {
        let cursor = self.cursor.and_then(|i| self.rows.get(i)).map(|r| r.node);
        self.flat = !self.flat;
        self.project();
        self.cursor = cursor
            .and_then(|n| self.positions[n])
            .or_else(|| self.first_file());
        self.anchor = self.cursor;
    }

    pub fn first_file(&self) -> Option<usize> {
        self.file_rows.first().copied()
    }

    pub(super) fn neighbours(
        &self,
        changes: &[Change],
        current: usize,
    ) -> Result<Neighbours, &'static str> {
        if self.selection.len() > 1
            || (!self.selection.is_empty() && !self.selection.contains(&current))
        {
            return Err("请先单选要浏览的文件");
        }
        let changed = "文件列表已变化，请重新选择文件";
        let hidden = "当前文件已被筛选或折叠，请先选择列表中的文件";
        let node = *self.catalog.files.get(current).ok_or(changed)?;
        let row = self.positions[node].ok_or(hidden)?;
        let at = self.file_rows.binary_search(&row).map_err(|_| changed)?;
        let source = |position: usize| {
            let row = &self.rows[*self.file_rows.get(position)?];
            match self.catalog.nodes[row.node].kind {
                Item::File(i) => Some(i),
                Item::Folder => None,
            }
        };
        let previous = at.checked_sub(1).and_then(source);
        let next = source(at + 1);
        if changes.len() != self.catalog.leaves.len()
            || [Some(current), previous, next]
                .into_iter()
                .flatten()
                .any(|i| changes.get(i) != Some(&self.catalog.leaves[i].change))
        {
            return Err(changed);
        }
        Ok(Neighbours {
            projection: self.projection_id,
            current,
            position: at + 1,
            count: self.file_rows.len(),
            previous,
            next,
        })
    }

    pub fn item(&self, i: usize) -> Option<Visible<'_>> {
        let row = self.rows.get(i)?;
        let node = &self.catalog.nodes[row.node];
        let (path, old_path) = match node.kind {
            Item::File(id) => {
                let file = &self.catalog.leaves[id].change;
                (file.path.as_path(), file.old_path.as_deref())
            }
            Item::Folder => (node.folder.as_path(), None),
        };
        let selected = self
            .ordered_selection
            .partition_point(|p| *p < row.span.end)
            - self
                .ordered_selection
                .partition_point(|p| *p < row.span.start);
        Some(Visible {
            kind: node.kind,
            depth: if self.flat { 0 } else { node.depth },
            label: &node.label,
            path,
            old_path,
            collapsed: node.kind == Item::Folder && self.closed.contains(path),
            total: row.span.len(),
            selected,
        })
    }

    pub fn focus_file(&mut self, index: usize) -> Option<usize> {
        let &node = self.catalog.files.get(index)?;
        if self.by_source[index] == usize::MAX {
            return None;
        }
        if self.positions[node].is_none() && !self.flat {
            let mut parent = self.catalog.nodes[node].parent;
            while let Some(p) = parent {
                self.closed.remove(&self.catalog.nodes[p].folder);
                parent = self.catalog.nodes[p].parent;
            }
            self.project();
        }
        let row = self.positions[node]?;
        if self.cursor != Some(row) || !self.selection.contains(&index) {
            self.selection.clear();
            self.explicit_files = false;
            self.selection.insert(index);
            self.count_selection();
            self.anchor = Some(row);
        }
        self.cursor = Some(row);
        Some(row)
    }

    pub fn fold_all(&mut self) {
        if self.flat {
            return;
        }
        if self.any_closed() {
            self.closed.clear();
        } else {
            self.closed.extend(
                self.catalog
                    .nodes
                    .iter()
                    .filter(|n| n.kind == Item::Folder)
                    .map(|n| n.folder.clone()),
            );
        }
        self.project();
        self.cursor = (!self.rows.is_empty()).then_some(0);
    }

    pub fn toggle(&mut self, row: usize) {
        let Some(item) = self.rows.get(row) else {
            return;
        };
        let id = item.node;
        let node = &self.catalog.nodes[id];
        if node.kind != Item::Folder {
            return;
        }
        if !self.closed.remove(&node.folder) {
            self.closed.insert(node.folder.clone());
        }
        self.project();
        self.cursor = self.positions[id];
        self.anchor = self.cursor;
    }

    pub fn select_all(&mut self) {
        self.explicit_files = false;
        self.selection = self.matches.iter().copied().collect();
        self.count_selection();
    }
    pub fn clear_selection(&mut self) {
        self.explicit_files = false;
        self.selection.clear();
        self.ordered_selection.clear();
        self.anchor = None;
    }

    pub fn choose(&mut self, row: usize, pick: Pick) -> Option<usize> {
        let clicked = self.rows.get(row)?;
        let kind = self.catalog.nodes[clicked.node].kind;
        let anchor = if pick.range {
            self.anchor.or(self.cursor).unwrap_or(row)
        } else {
            row
        };
        self.cursor = Some(row);
        self.anchor = Some(anchor);
        let toggle_off =
            pick.additive && !pick.range && self.item(row).is_some_and(|n| n.total == n.selected);
        if !pick.additive {
            self.selection.clear();
        }
        if self.selection.is_empty() {
            self.explicit_files = true;
        }
        for pos in anchor.min(row)..=anchor.max(row) {
            let current = &self.rows[pos];
            let node = &self.catalog.nodes[current.node];
            // Crossing an expanded folder should not also select children
            // outside the requested range. An explicit folder selects its span.
            if node.kind == Item::Folder
                && pos != anchor
                && pos != row
                && !self.closed.contains(&node.folder)
            {
                continue;
            }
            let files = &self.matches[current.span.clone()];
            if node.kind == Item::Folder {
                self.explicit_files = false;
            }
            if toggle_off {
                for id in files {
                    self.selection.remove(id);
                }
            } else {
                self.selection.extend(files.iter().copied());
            }
        }
        self.count_selection();
        match kind {
            Item::File(index) if !toggle_off => Some(index),
            _ => None,
        }
    }

    pub fn horizontal(&mut self, right: bool) {
        if self.flat {
            return;
        }
        let Some(index) = self.cursor else {
            return;
        };
        let Some(row) = self.rows.get(index) else {
            return;
        };
        let node = &self.catalog.nodes[row.node];
        if node.kind == Item::Folder {
            if self.closed.contains(&node.folder) == right {
                self.toggle(index);
                return;
            }
            if right && index + 1 < self.rows.len() {
                self.cursor = Some(index + 1);
                return;
            }
        }
        if !right && let Some(parent) = node.parent {
            self.cursor = self.positions[parent];
        }
    }

    pub fn copied_paths(selection: &[Change], base: Option<&Path>) -> Option<String> {
        let lines = selection
            .iter()
            .map(|change| {
                let path = &change.path;
                base.map_or_else(
                    || display(path),
                    |root| root.join(path).display().to_string(),
                )
            })
            .collect::<Vec<_>>();
        (!lines.is_empty()).then(|| lines.join("\r\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str) -> Change {
        Change {
            path: path.into(),
            old_path: None,
            index: 'M',
            worktree: ' ',
        }
    }
    fn files() -> Vec<Change> {
        vec![
            file("root.txt"),
            file("modules/src/plc/main.st"),
            file("modules/src/plc/io.st"),
            file("modules/src/fpga/uart.v"),
            file("docs/变更.md"),
            file("tests/readme.md"),
        ]
    }
    fn find(model: &Model, path: &str) -> usize {
        (0..model.len())
            .find(|&i| model.item(i).unwrap().path == Path::new(path))
            .unwrap()
    }

    #[test]
    fn preview_order_follows_the_visible_tree_then_the_flat_list_without_wrapping() {
        let data = files();
        let mut m = Model::default();
        m.reset(&data);
        for order in [[4, 3, 2, 1, 5, 0], [4, 3, 2, 1, 0, 5]] {
            for (at, &source) in order.iter().enumerate() {
                m.focus_file(source).unwrap();
                let view = m.neighbours(&data, source).unwrap();
                assert_eq!((view.position, view.count), (at + 1, order.len()));
                assert_eq!(view.previous, at.checked_sub(1).map(|n| order[n]));
                assert_eq!(view.next, order.get(at + 1).copied());
                assert!(!m.explicit_files());
            }
            m.switch_view();
        }
    }

    #[test]
    fn preview_does_not_expand_folders_or_escape_the_rename_filter() {
        let mut data = files();
        data[4].old_path = Some("旧名/PLC/说明.md".into());
        let mut m = Model::default();
        m.reset(&data);
        m.focus_file(4);
        m.toggle(find(&m, "modules/src"));
        let view = m.neighbours(&data, 4).unwrap();
        assert_eq!((view.next, view.count, m.matching()), (Some(5), 3, 6));
        m.focus_file(5);
        assert!(m.any_closed());
        m.focus_file(2);
        m.toggle(find(&m, "modules/src"));
        assert!(m.neighbours(&data, 2).is_err());
        m.filter("PLC".into());
        let view = m.neighbours(&data, 2).unwrap();
        assert_eq!(
            (view.previous, view.next, view.count),
            (Some(4), Some(1), 3)
        );
        assert!(m.neighbours(&data, 0).is_err());
        m.filter("旧名".into());
        let only = m.neighbours(&data, 4).unwrap();
        assert_eq!((only.previous, only.next), (None, None));
        m.filter("no-match".into());
        assert!(m.neighbours(&data, 4).is_err());
        assert_eq!(m.first_file(), None);
    }

    #[test]
    fn browsing_rejects_mismatched_or_multiple_selections_and_changed_destinations() {
        let mut data = files();
        let mut m = Model::default();
        m.reset(&data);
        m.focus_file(4);
        m.choose(
            find(&m, "root.txt"),
            Pick {
                additive: true,
                range: false,
            },
        );
        let original = m.selected_changes(&data);
        assert!(m.neighbours(&data, 0).is_err());
        assert_eq!(m.selected_changes(&data), original);
        m.choose(find(&m, "tests"), Pick::default());
        assert_eq!(m.selected_count(), 1);
        assert!(m.neighbours(&data, 4).is_err());
        m.clear_selection();
        let first = m.neighbours(&data, 4).unwrap();
        m.switch_view();
        m.switch_view();
        assert_ne!(m.neighbours(&data, 4).unwrap(), first);
        data[first.next.unwrap()].index = 'D';
        assert!(m.neighbours(&data, 4).is_err());
        data.swap(4, 0);
        assert!(m.neighbours(&data, 4).is_err());
        assert!(m.neighbours(&[], 0).is_err());
        assert!(m.neighbours(&data, usize::MAX).is_err());
    }
    #[test]
    fn row_callbacks_expire_on_rebuild_even_if_the_path_and_index_survive() {
        let data = files();
        let mut model = Model::default();
        model.reset(&data);
        let row = find(&model, "modules/src");
        let original = model.projection_id();
        model.choose(row, Pick::default());
        model.clear_selection();
        assert_eq!(model.projection_id(), original);

        model.toggle(row);
        assert_eq!(find(&model, "modules/src"), row);
        let folded = model.projection_id();
        assert_ne!(folded, original);
        model.filter("plc".into());
        let filtered = model.projection_id();
        assert_ne!(filtered, folded);
        model.switch_view();
        let flat = model.projection_id();
        assert_ne!(flat, filtered);
        model.reset(&data);
        assert_ne!(model.projection_id(), flat);

        let mut replacement = Model::default();
        replacement.reset(&data);
        assert_eq!(find(&replacement, "modules/src"), row);
        assert_ne!(replacement.projection_id(), original);
    }

    #[test]
    fn unmodified_click_after_a_range_or_additive_pick_selects_only_its_target() {
        let data = files();
        let mut model = Model::default();
        model.reset(&data);
        let first = find(&model, "modules/src/plc/main.st");
        let second = find(&model, "modules/src/plc/io.st");
        for range in [false, true] {
            model.choose(first, Pick::default());
            model.choose(
                second,
                Pick {
                    additive: !range,
                    range,
                },
            );
            assert_eq!(model.selected_count(), 2);
            assert_eq!(model.choose(second, Pick::default()), Some(2));
            assert_eq!(model.focus_file(2), Some(second));
            assert_eq!(model.selected_changes(&data), vec![data[2].clone()]);
        }
    }

    #[test]
    fn moving_untracked_files_requires_explicit_visible_file_rows() {
        let data = files();
        let mut m = Model::default();
        m.reset(&data);
        let top = find(&m, "modules/src");
        let leaf = m.focus_file(1).unwrap();
        assert!(!m.explicit_files());
        m.choose(leaf, Pick::default());
        assert!(m.explicit_files());
        m.choose(
            find(&m, "modules/src/plc/io.st"),
            Pick {
                range: false,
                additive: true,
            },
        );
        assert!(m.explicit_files());
        m.toggle(top);
        assert!(!m.explicit_files());
        m.choose(top, Pick::default());
        assert!(!m.explicit_files());
        m.select_all();
        assert!(!m.explicit_files());
        m.clear_selection();
        m.choose(find(&m, "root.txt"), Pick::default());
        assert!(m.explicit_files());
        m.reset(&data);
        assert!(!m.explicit_files());
    }
    #[test]
    fn compact_directory_order_and_folder_selection_are_source_stable() {
        let data = files();
        let mut model = Model::default();
        model.reset(&data);
        let top = find(&model, "modules/src");
        assert_eq!(model.item(top).unwrap().label, "modules/src");
        assert_eq!(model.item(top).unwrap().total, 3);
        assert_eq!(
            model.item(find(&model, "modules/src/plc")).unwrap().depth,
            1
        );
        model.choose(top, Pick::default());
        assert_eq!(model.selected_changes(&data), data[1..=3]);
        model.toggle(top);
        assert!(model.item(top).unwrap().collapsed);
        assert_eq!(model.selected_count(), 3);
        let visible = model.focus_file(2).unwrap();
        assert_eq!(model.item(visible).unwrap().kind, Item::File(2));
        assert!(!model.item(top).unwrap().collapsed);
        assert_eq!(model.selected_changes(&data), vec![data[2].clone()]);
    }

    #[test]
    fn additive_and_shift_ranges_exclude_unselected_siblings() {
        let data = files();
        let mut m = Model::default();
        m.reset(&data);
        let fpga = find(&m, "modules/src/fpga/uart.v");
        let plc = find(&m, "modules/src/plc/io.st");
        m.choose(fpga, Pick::default());
        m.choose(
            plc,
            Pick {
                range: true,
                additive: false,
            },
        );
        m.focus_file(2);
        assert_eq!(m.selected_changes(&data), data[2..=3]);
        let parent = find(&m, "modules/src");
        assert_eq!(m.item(parent).unwrap().selected, 2);
        m.choose(
            parent,
            Pick {
                range: false,
                additive: true,
            },
        );
        assert_eq!(m.selected_count(), 3);
        m.choose(
            parent,
            Pick {
                range: false,
                additive: true,
            },
        );
        assert_eq!(m.selected_count(), 0);
    }

    #[test]
    fn filtering_matches_rename_sources_and_only_selects_matching_descendants() {
        let mut data = files();
        data[2].old_path = Some("旧名/INDEX.st".into());
        let mut m = Model::default();
        m.reset(&data);
        m.select_all();
        m.filter("旧名 index".into());
        assert_eq!(m.selected_count(), 0);
        assert_eq!(m.matching(), 1);
        let folder = find(&m, "modules/src");
        m.choose(folder, Pick::default());
        assert_eq!(m.selected_changes(&data), vec![data[2].clone()]);
        m.switch_view();
        assert_eq!(m.len(), 1);
        assert_eq!(
            Model::copied_paths(&m.selected_changes(&data), None).unwrap(),
            "modules/src/plc/io.st"
        );
        assert_eq!(
            m.item(0).unwrap().old_path,
            Some(Path::new("旧名/INDEX.st"))
        );
        m.filter("none".into());
        assert_eq!(m.len(), 0);
        m.select_all();
        assert!(m.selected_changes(&data).is_empty());
    }

    #[test]
    fn horizontal_navigation_and_reordered_refresh_cannot_apply_stale_ids() {
        let mut data = files();
        let mut m = Model::default();
        m.reset(&data);
        let leaf = m.focus_file(2).unwrap();
        m.horizontal(false);
        let folder = m.cursor.unwrap();
        assert_eq!(m.item(folder).unwrap().kind, Item::Folder);
        m.horizontal(false);
        assert!(m.item(folder).unwrap().collapsed);
        m.horizontal(true);
        m.horizontal(true);
        assert_eq!(m.cursor, Some(leaf));
        m.select_all();
        data.swap(0, 2);
        assert!(m.selected_changes(&data).is_empty());
        m.reset(&data);
        assert_eq!(m.selected_count(), 0);
        m.fold_all();
        assert!(m.any_closed());
        m.fold_all();
        assert!(!m.any_closed());
    }

    #[test]
    fn filter_restores_fold_state_and_absolute_copy_uses_original_paths() {
        let data = files();
        let mut m = Model::default();
        m.reset(&data);
        let row = find(&m, "modules/src");
        m.toggle(row);
        assert!(m.item(row).unwrap().collapsed);
        m.filter("io.st".into());
        assert_eq!(m.matching(), 1);
        m.select_all();
        let root = Path::new("fixture");
        let copy = Model::copied_paths(&m.selected_changes(&data), Some(root)).unwrap();
        assert_eq!(Path::new(&copy), root.join("modules/src/plc/io.st"));
        m.filter(String::new());
        assert!(m.item(row).unwrap().collapsed);
        assert_eq!(m.selected_count(), 0);
    }

    #[test]
    fn large_virtual_list_projects_only_metadata_and_exact_matches() {
        let files = (0..20_000)
            .map(|i| file(&format!("src/device{:03}/io{:05}.st", i / 100, i)))
            .collect::<Vec<_>>();
        let mut m = Model::default();
        m.reset(&files);
        assert_eq!(m.matching(), 20_000);
        assert_eq!(m.len(), 20_201);
        assert_eq!(m.neighbours(&files, 15_299).unwrap().next, Some(15_300));
        m.filter("device153 io153".into());
        assert_eq!(m.neighbours(&files, 15_300).unwrap().previous, None);
        m.select_all();
        assert_eq!(m.selected_changes(&files), files[15300..15400]);
        m.switch_view();
        assert_eq!(m.len(), 100);
        assert_eq!(m.item(99).unwrap().kind, Item::File(15399));
    }
}
