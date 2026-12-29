//! A read-only snapshot of a text selection. Popup actions must match both
//! the file generation checked by FileMenu and this exact projected document.
use super::*;
use std::sync::Weak;

#[derive(Clone)]
pub(crate) struct ReaderMenu {
    doc: Weak<DiffDocument>,
    view: Weak<PreparedView>,
    selected: TextSelection,
    pub(crate) can_find: bool,
    pub(crate) lines: Option<TextSelection>,
    pub(crate) edit: Option<TextSelection>,
    pub(crate) patch: Option<(usize, usize)>,
}

impl ReaderMenu {
    pub(crate) fn title(&self) -> &'static str {
        match self.selected.side {
            Side::Left => "旧侧 · 所选正文",
            Side::Right => "新侧 · 所选正文",
            Side::Unified => "差异 · 所选正文",
        }
    }

    pub(crate) fn valid(&self, t: &Tab) -> bool {
        t.inspecting.is_none()
            && t.diff.pending.is_none()
            && t.diff.selection == Some(self.selected)
            && t.patch
                .as_ref()
                .is_some_and(|doc| self.doc.ptr_eq(&Arc::downgrade(doc)))
            && t.diff.ready.as_ref().is_some_and(|v| {
                v.plan.encoding == t.encoding && self.view.ptr_eq(&Arc::downgrade(v))
            })
    }
}

impl Tab {
    pub(crate) fn reader_menu(&mut self, at: Option<(Side, TextPoint)>) -> Option<ReaderMenu> {
        if self.inspecting.is_some()
            || self.diff.pending.is_some()
            || (at.is_none() && !self.has_reader_selection())
        {
            return None;
        }
        let view = self.diff.ready.as_ref()?;
        if view.plan.encoding != self.encoding {
            return None;
        }
        let previous = self.diff.selection.filter(|s| s.anchor != s.head);
        let (side, point) = at.or_else(|| {
            if let Some(s) = previous {
                return Some((s.side, s.head));
            }
            let point = self
                .diff
                .cursor
                .or_else(|| self.line.map(|index| TextPoint { index, byte: 0 }))?;
            let side = if view.rows.is_unified() {
                Side::Unified
            } else {
                self.diff.row_side.unwrap_or_else(|| {
                    if self.patch.as_ref().and_then(|doc| doc.kind(point.index))
                        == Some(revgrove_diff::LineKind::Addition)
                    {
                        Side::Right
                    } else {
                        Side::Left
                    }
                })
            };
            Some((side, point))
        })?;
        let doc = self.patch.as_ref()?;
        if view.rows.is_unified() != (side == Side::Unified)
            || !doc.kind(point.index)?.is_source()
            || view.rows.locate(doc, point).is_none()
            || (side != Side::Unified
                && doc.split_indices(doc.split_index(point.index)?)?
                    [usize::from(side == Side::Right)]
                    != Some(point.index))
        {
            return None;
        }
        let selected = if let Some(s) = previous.filter(|s| {
            let (a, b) = s.ordered();
            s.side == side && (a..=b).contains(&point)
        }) {
            s
        } else if let Some((a, b)) = self
            .reading_rows()
            .filter(|(a, b)| self.diff.row_side == Some(side) && (*a..=*b).contains(&point.index))
        {
            self.full_lines(side, a, b)?
        } else if let Some(hit) = self
            .diff
            .hit
            .as_ref()
            .filter(|hit| hit.index == point.index && hit.range.contains(&point.byte))
        {
            TextSelection {
                side,
                anchor: TextPoint {
                    byte: hit.range.start,
                    ..point
                },
                head: TextPoint {
                    byte: hit.range.end,
                    ..point
                },
            }
        } else {
            self.full_lines(side, point.index, point.index)?
        };
        let (a, b) = selected.ordered();
        let full = self.full_lines(side, a.index, b.index)?;
        let lines = (full.ordered() != (a, b)).then_some(full);
        let patch = if lines.is_none() {
            self.exportable_rows(full)
        } else {
            None
        };
        let edit = self
            .edit_lines(side, point.index)
            .filter(|s| s.ordered() != (a, b));
        let unified = view.rows.is_unified();
        let view = Arc::downgrade(view);
        let doc = Arc::downgrade(doc);
        self.diff.dragging = None;
        self.diff.edge = None;
        self.set_readonly_text(selected);
        Some(ReaderMenu {
            doc,
            view,
            selected,
            can_find: self.selection_query(unified).is_some(),
            lines,
            edit,
            patch,
        })
    }

    pub(crate) fn choose_reader_range(&mut self, selection: TextSelection) {
        self.set_readonly_text(selection);
    }

    /// Keep this range independent of Tab::selection(), the write pathway.
    /// Every changed row between the two endpoints must be on this pane.
    fn exportable_rows(&self, full: TextSelection) -> Option<(usize, usize)> {
        let doc = self.patch.as_ref()?;
        let file = self.files.get(self.file?)?;
        if self.demo
            || self.comparing_file_revisions()
            || file.is_conflicted()
            || file.is_untracked()
            || file.old_path.is_some()
            || self.target.is_none()
            || self.diff.filtered()
            || doc.is_display_only()
            || doc.is_binary()
            || !doc.issues().is_empty()
            || self.options != revgrove_git::DiffOptions::default()
        {
            return None;
        }
        let (a, b) = full.ordered();
        let mut changed = false;
        for i in a.index..=b.index {
            if !doc.kind(i)?.is_change() {
                continue;
            }
            if full.side != Side::Unified
                && doc.split_indices(doc.split_index(i)?)?[usize::from(full.side == Side::Right)]
                    != Some(i)
            {
                return None;
            }
            changed = true;
        }
        changed.then_some(())?;
        revgrove_diff::PatchBuilder::new(doc)
            .choices(a.index, b.index)
            .lines
    }

    fn edit_lines(&self, side: Side, index: usize) -> Option<TextSelection> {
        let doc = self.patch.as_ref()?;
        if !doc.kind(index)?.is_change() || self.diff.filtered() {
            return None;
        }
        let starts = doc.change_starts();
        let first = starts[starts.partition_point(|&i| i <= index).checked_sub(1)?];
        let mut selected = (first..doc.len())
            .map_while(|i| {
                let kind = doc.kind(i)?;
                (kind.is_change() || kind == revgrove_diff::LineKind::NoNewline)
                    .then_some((i, kind))
            })
            .filter(|(i, kind)| {
                kind.is_change()
                    && (side == Side::Unified
                        || doc
                            .split_index(*i)
                            .and_then(|n| doc.split_indices(n))
                            .is_some_and(|ids| ids[usize::from(side == Side::Right)] == Some(*i)))
            });
        let (start, _) = selected.next()?;
        let end = selected.last().map_or(start, |(i, _)| i);
        self.full_lines(side, start, end)
    }
}
