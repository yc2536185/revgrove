//! Multi-selection belongs to one installed commit list. Its anchor and cursor
//! are commit indices. Only a position in `visible` can be used for scrolling.
use super::page::{PageMove, PageView};
use std::sync::atomic::{AtomicUsize, Ordering};

fn next_selection() -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Jump {
    Home { extend: bool },
    End { extend: bool },
    Page { down: bool },
}

impl Jump {
    pub(super) fn shortcut(key: &str, shift: bool) -> Option<Self> {
        match key {
            "home" => Some(Self::Home { extend: shift }),
            "end" => Some(Self::End { extend: shift }),
            "pageup" | "pagedown" if shift => Some(Self::Page {
                down: key == "pagedown",
            }),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(super) struct Selection {
    pub(super) rows: Vec<usize>,
    pub(super) revision: usize,
    anchor: Option<usize>,
    pub(super) cursor: Option<usize>,
    pub(super) extend: bool,
}

impl Selection {
    pub(super) fn new(first: Option<usize>) -> Self {
        Self {
            rows: first.into_iter().collect(),
            revision: next_selection(),
            anchor: first,
            cursor: first,
            extend: false,
        }
    }

    pub(super) fn toggle_range(&mut self) {
        self.extend = !self.extend;
        self.revision = next_selection();
    }

    pub(super) fn select_all(&mut self, visible: &[usize]) {
        self.rows.clear();
        self.rows.extend_from_slice(visible);
        self.revision = next_selection();
        self.extend = false;
    }

    pub(super) fn pick(&mut self, row: usize, visible: &[usize], shift: bool) {
        let Ok(end) = visible.binary_search(&row) else {
            return;
        };
        self.revision = next_selection();
        if (shift || self.extend)
            && let Some(start) = self.anchor.and_then(|a| visible.binary_search(&a).ok())
        {
            // Use display order even for sparse results, never the raw index interval.
            self.rows.clear();
            self.rows
                .extend_from_slice(&visible[start.min(end)..=start.max(end)]);
        } else {
            match self.rows.binary_search(&row) {
                Ok(i) => {
                    self.rows.remove(i);
                }
                Err(i) => self.rows.insert(i, row),
            }
            self.anchor = Some(row);
        }
        self.extend = false;
        self.cursor = Some(row);
    }

    fn move_to(&mut self, visible: &[usize], pos: usize, shift: bool) -> Option<usize> {
        let row = *visible.get(pos)?;
        if shift || self.extend {
            self.pick(row, visible, true);
        } else {
            *self = Self::new(Some(row));
        }
        Some(pos)
    }

    pub(super) fn step(&mut self, visible: &[usize], down: bool, shift: bool) -> Option<usize> {
        let i = match self.cursor {
            Some(row) => visible.binary_search(&row).ok()?,
            None => 0,
        };
        let next = if down {
            (i + 1).min(visible.len().saturating_sub(1))
        } else {
            i.saturating_sub(1)
        };
        self.move_to(visible, next, shift)
    }

    pub(super) fn jump(
        &mut self,
        visible: &[usize],
        jump: Jump,
        view: PageView,
    ) -> Option<PageMove> {
        // A stale endpoint must not become a toggle on a different result.
        // Plain Home/End can establish an anchor in a list without a cursor.
        if let Some(cursor) = self.cursor {
            visible.binary_search(&cursor).ok()?;
        }
        let (next, extend) = match jump {
            Jump::Home { extend } => (PageMove { row: 0, slot: 0 }, extend),
            Jump::End { extend } => (
                PageMove {
                    row: visible.len().checked_sub(1)?,
                    slot: 0,
                },
                extend,
            ),
            Jump::Page { down } => (view.movement(visible, self.cursor, down)?, true),
        };
        if extend || self.extend {
            visible.binary_search(&self.anchor?).ok()?;
        }
        self.move_to(visible, next.row, extend)?;
        Some(next)
    }

    pub(super) fn pair(&self) -> Option<(usize, usize)> {
        let a = *self.rows.last()?;
        let b = *self.rows.first()?;
        (a != b).then_some((a, b))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: PageView = PageView {
        height: 139.,
        pitch: 28.,
        offset_y: 0.,
    };
    const NEXT: Jump = Jump::Page { down: true };
    const PREV: Jump = Jump::Page { down: false };

    #[test]
    fn only_shift_pages_extend_a_marked_range() {
        for name in ["pageup", "pagedown", "up", "down", "left", "right"] {
            assert_eq!(Jump::shortcut(name, false), None);
        }
        assert_eq!(Jump::shortcut("pageup", true), Some(PREV));
        assert_eq!(Jump::shortcut("pagedown", true), Some(NEXT));
        for extend in [false, true] {
            assert_eq!(Jump::shortcut("home", extend), Some(Jump::Home { extend }));
            assert_eq!(Jump::shortcut("end", extend), Some(Jump::End { extend }));
        }
    }

    #[test]
    fn paging_repeatedly_reverses_across_the_original_sparse_anchor() {
        let visible = [1, 5, 16, 17, 29, 30, 80, 101, 155, 200, 501];
        let mut s = Selection::new(Some(17));
        for (jump, pos, first, last) in [
            (NEXT, 6, 3, 6),
            (NEXT, 9, 3, 9),
            (PREV, 6, 3, 6),
            (PREV, 3, 3, 3),
            (PREV, 0, 0, 3),
        ] {
            let old = s.revision;
            let result = s.jump(&visible, jump, VIEW).unwrap();
            assert_eq!(result.row, pos);
            assert_eq!(s.rows, visible[first..=last]);
            assert_eq!((s.anchor, s.cursor), (Some(17), Some(visible[pos])));
            assert_ne!(old, s.revision);
        }
        let old = s.revision;
        assert_eq!(s.jump(&visible, PREV, VIEW), None);
        assert_eq!(s.revision, old);
        assert_eq!(s.step(&visible, true, true), Some(1));
        assert_eq!(s.rows, [5, 16, 17]);
        assert_eq!(
            s.jump(&visible, NEXT, VIEW),
            Some(PageMove { row: 4, slot: 1 })
        );
        assert_eq!(s.rows, [17, 29]);
        assert_eq!(s.pair(), Some((29, 17)));
    }

    #[test]
    fn endpoints_include_all_loaded_results_beyond_write_action_limits() {
        let visible = (0..20_010).map(|i| 4 * i + 2).collect::<Vec<_>>();
        let loaded = &visible[..20_000];
        let mut s = Selection::new(Some(loaded[5]));
        s.jump(loaded, Jump::End { extend: true }, VIEW).unwrap();
        assert_eq!(s.rows, loaded[5..]);
        assert_eq!(s.jump(loaded, NEXT, VIEW), None);
        assert_eq!(s.pair(), Some((loaded[19_999], loaded[5])));
        s.jump(loaded, Jump::Home { extend: true }, VIEW).unwrap();
        assert_eq!(s.rows, loaded[..=5]);
        s.jump(loaded, Jump::End { extend: false }, VIEW).unwrap();
        assert_eq!(s.rows, [loaded[19_999]]);
        s.toggle_range();
        s.jump(loaded, Jump::Home { extend: false }, VIEW).unwrap();
        assert_eq!(s.rows, loaded);
        assert!(!s.extend);
        s.jump(loaded, Jump::Home { extend: false }, VIEW).unwrap();
        assert_eq!(s.rows, [loaded[0]]);
    }

    #[test]
    fn toggle_and_select_all_leave_a_deliberate_anchor() {
        let visible = [5, 7, 15, 19, 41, 51, 71, 81];
        let mut s = Selection::new(Some(19));
        s.pick(19, &visible, false);
        assert!(s.rows.is_empty());
        s.jump(&visible, NEXT, VIEW).unwrap();
        assert_eq!(s.rows, [19, 41, 51, 71]);
        s.pick(15, &visible, false);
        s.select_all(&visible);
        s.jump(&visible, Jump::Home { extend: true }, VIEW).unwrap();
        assert_eq!(s.rows, [5, 7, 15]);
        s.step(&visible, true, false).unwrap();
        s.jump(&visible, Jump::End { extend: true }, VIEW).unwrap();
        assert_eq!(s.rows, visible[1..]);
    }

    #[test]
    fn missing_or_refiltered_endpoints_never_substitute_a_row() {
        let mut s = Selection::new(None);
        let visible = [2, 6, 12, 20, 30];
        assert_eq!(s.jump(&[], Jump::End { extend: false }, VIEW), None);
        assert_eq!(s.jump(&visible, NEXT, VIEW), None);
        assert_eq!(s.jump(&visible, Jump::Home { extend: true }, VIEW), None);
        s.jump(&visible, Jump::End { extend: false }, VIEW).unwrap();
        s.jump(&visible, PREV, VIEW).unwrap();
        assert_eq!(s.rows, [6, 12, 20, 30]);
        let old = s.revision;
        for filtered in [&[2, 6, 20][..], &[2, 20, 30], &[]] {
            assert_eq!(s.jump(filtered, Jump::End { extend: true }, VIEW), None);
            assert_eq!(s.jump(filtered, NEXT, VIEW), None);
        }
        for height in [f32::NAN, 0., 26.] {
            assert_eq!(s.jump(&visible, PREV, PageView { height, ..VIEW }), None);
        }
        assert_eq!(s.revision, old);
        assert_eq!(s.rows, [6, 12, 20, 30]);
    }

    #[test]
    fn each_page_uses_the_new_measured_pitch_height_and_offset() {
        let visible = (0..50).collect::<Vec<_>>();
        let mut s = Selection::new(Some(2));
        assert_eq!(
            s.jump(&visible, NEXT, VIEW),
            Some(PageMove { row: 5, slot: 2 })
        );
        let resized = PageView {
            height: 244.,
            pitch: 24.,
            offset_y: -72.,
        };
        assert_eq!(
            s.jump(&visible, NEXT, resized),
            Some(PageMove { row: 14, slot: 2 })
        );
        assert_eq!(s.rows, visible[2..=14]);
        assert_eq!(
            s.jump(&visible, PREV, VIEW),
            Some(PageMove { row: 11, slot: 3 })
        );
        assert_eq!(s.rows, visible[2..=11]);
    }
}
