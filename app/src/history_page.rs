//! Keyboard paging uses positions within the filtered list. A commit index
//! can be arbitrarily far from the next visible one.

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PageMove {
    pub row: usize,
    pub slot: usize,
}

#[derive(Clone, Copy)]
pub(crate) struct PageView {
    pub height: f32,
    pub pitch: f32,
    pub offset_y: f32,
}

impl PageView {
    pub(crate) fn movement(
        self,
        visible: &[usize],
        cursor: Option<usize>,
        down: bool,
    ) -> Option<PageMove> {
        page_move(
            visible,
            cursor,
            down,
            self.height,
            self.pitch,
            self.offset_y,
        )
    }
}

/// Keep one overlapping row and retain the cursor's position on screen.
/// No page is known until at least one whole row has been measured.
pub(crate) fn page_move(
    visible: &[usize],
    selected: Option<usize>,
    down: bool,
    height: f32,
    pitch: f32,
    offset_y: f32,
) -> Option<PageMove> {
    if !height.is_finite()
        || !pitch.is_finite()
        || !offset_y.is_finite()
        || pitch <= 0.
        || height < pitch
    {
        return None;
    }
    let current = visible.binary_search(&selected?).ok()?;
    let last_slot = ((height / pitch) as usize).saturating_sub(1);
    let step = last_slot.max(1);
    let row = if down {
        current.saturating_add(step).min(visible.len() - 1)
    } else {
        current.saturating_sub(step)
    };
    let top = (-offset_y / pitch) as usize;
    (row != current).then_some(PageMove {
        row,
        slot: current.saturating_sub(top).min(last_slot),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_moves_in_display_order_with_one_row_overlap() {
        let sparse = [1, 9, 11, 14, 25, 91, 200, 801, 1002, 9000];
        let step = |id, down, y| page_move(&sparse, Some(id), down, 139., 28., y);
        assert_eq!(step(9, true, 0.), Some(PageMove { row: 4, slot: 1 }));
        assert_eq!(step(25, false, -84.), Some(PageMove { row: 1, slot: 1 }));
        assert_eq!(step(801, true, -168.), Some(PageMove { row: 9, slot: 1 }));
        assert_eq!(step(11, false, 0.), Some(PageMove { row: 0, slot: 2 }));
        assert_eq!(step(9000, true, -168.), None);
        assert_eq!(step(1, false, 0.), None);
    }

    #[test]
    fn density_resize_and_manual_scrolling_change_page_geometry() {
        let items = (0..30).collect::<Vec<_>>();
        let page = |h, pitch, y| page_move(&items, Some(11), true, h, pitch, y);
        assert_eq!(page(120., 24., -240.), Some(PageMove { row: 15, slot: 1 }));
        assert_eq!(page(120., 30., -300.), Some(PageMove { row: 14, slot: 1 }));
        assert_eq!(page(240., 30., -300.), Some(PageMove { row: 18, slot: 1 }));
        assert_eq!(page(30., 30., -330.), Some(PageMove { row: 12, slot: 0 }));
        assert_eq!(page(90., 30., -601.), Some(PageMove { row: 13, slot: 0 }));
        assert_eq!(page(90., 30., -0.5), Some(PageMove { row: 13, slot: 2 }));
    }

    #[test]
    fn no_fallback_selection_or_navigation_on_unknown_geometry() {
        let page = |a: &[usize], id, h, pitch, y| page_move(a, id, true, h, pitch, y);
        assert_eq!(page(&[], None, 99., 24., 0.), None);
        assert_eq!(page(&[4], Some(4), 99., 24., 0.), None);
        assert_eq!(page(&[4, 9], None, 99., 24., 0.), None);
        assert_eq!(page(&[4, 9], Some(5), 99., 24., 0.), None);
        for bad in [0., -1., f32::INFINITY, f32::NAN] {
            assert_eq!(page(&[4, 9], Some(4), bad, 24., 0.), None);
            assert_eq!(page(&[4, 9], Some(4), 99., bad, 0.), None);
        }
        assert_eq!(page(&[4, 9], Some(4), 23., 24., 0.), None);
        assert_eq!(page(&[4, 9], Some(4), 99., 24., f32::NAN), None);
    }

    #[test]
    fn crosses_the_history_batch_boundary_only_when_already_loaded() {
        let visible = (0..20_020).map(|row| row * 3).collect::<Vec<_>>();
        let step = |n| page_move(&visible[..n], Some(19_999 * 3), true, 280., 28., -559_860.);
        assert_eq!(step(20_000), None);
        assert_eq!(
            step(20_020),
            Some(PageMove {
                row: 20_008,
                slot: 4
            })
        );
    }
}
