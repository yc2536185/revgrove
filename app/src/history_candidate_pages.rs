//! Keep only small OID bookmarks between visits. Each column displays a
//! single bounded page. Page turns never append the old metadata to it.
use super::*;
use revgrove_git::HISTORY_LINK_LIMIT as LIMIT;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) const PITCH: f32 = 42.;

pub(super) fn generation() -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone)]
struct Anchor {
    offset: usize,
    first: Option<String>,
    top: Option<String>,
    inset: f32,
    selected: Option<String>,
    reveal_selection: bool,
}

impl Anchor {
    fn new(page: &ComparisonSide, selection: usize, handle: &UniformListScrollHandle) -> Self {
        let state = handle.0.borrow();
        // Esc / Enter can arrive before GPUI has painted the arrow key.
        // A pending Nearest reveals a row without moving a visible one.
        // Preserve the actual viewport and replay that intent on layout.
        let pending = state.deferred_scroll_to_item;
        let reveal_selection = pending.is_some_and(|target| {
            target.strategy == ScrollStrategy::Nearest && target.item_index == selection
        });
        let y = pending
            .filter(|target| target.strategy == ScrollStrategy::Top)
            .map_or_else(
                || f32::from(-state.base_handle.offset().y).max(0.),
                |target| target.item_index as f32 * PITCH,
            );
        let top = ((y / PITCH).floor() as usize).min(page.commits.len().saturating_sub(1));
        let id = |i: usize| page.commits.get(i).map(|c| c.id.clone());
        Self {
            offset: page.offset,
            first: id(0),
            top: id(top),
            inset: y % PITCH,
            selected: id(selection),
            reveal_selection,
        }
    }

    fn locate(&self, page: &ComparisonSide) -> Option<(usize, usize)> {
        if page.offset != self.offset || page.commits.first().map(|c| &c.id) != self.first.as_ref()
        {
            return None;
        }
        if page.commits.is_empty() {
            return (self.selected.is_none() && self.top.is_none()).then_some((0, 0));
        }
        let lookup = |oid: &str| page.commits.iter().position(|c| c.id == oid);
        Some((
            lookup(self.selected.as_deref()?)?,
            lookup(self.top.as_deref()?)?,
        ))
    }
}

#[derive(Clone)]
pub(super) struct Bookmark {
    checkout: String,
    pair: [String; 2],
    active: usize,
    pages: [Anchor; 2],
}

#[derive(Default)]
pub(in crate::history) struct Positions(VecDeque<Bookmark>);

impl Positions {
    pub(super) fn get(&self, checkout: &str, pair: &[String; 2]) -> Option<Bookmark> {
        self.0
            .iter()
            .find(|v| v.checkout == checkout && &v.pair == pair)
            .cloned()
    }

    pub(super) fn forget(&mut self, checkout: &str, pair: &[String; 2]) {
        self.0.retain(|v| v.checkout != checkout || &v.pair != pair);
    }

    pub(super) fn save(&mut self, mark: Bookmark) {
        self.forget(&mark.checkout, &mark.pair);
        if self.0.len() == crate::history::navigation::MAX_VISITS {
            self.0.pop_front();
        }
        self.0.push_back(mark);
    }
}

// A next-page request must arrive at the previously advertised extra OID.
// Going backwards verifies the exact same seam in the other direction.
pub(super) struct Turn {
    pub offset: usize,
    forward: bool,
    total: usize,
    boundary: String,
}

impl Turn {
    pub(super) fn new(page: &ComparisonSide, forward: bool) -> Option<Self> {
        let (offset, boundary) = if forward {
            (page.offset.checked_add(LIMIT)?, page.next.clone()?)
        } else {
            (
                page.offset.checked_sub(LIMIT)?,
                page.commits.first()?.id.clone(),
            )
        };
        Some(Self {
            offset,
            forward,
            total: page.total,
            boundary,
        })
    }

    fn accepts(&self, page: &ComparisonSide) -> bool {
        let seam = if self.forward {
            page.commits.first().map(|c| &c.id)
        } else {
            page.next.as_ref()
        };
        page.offset == self.offset
            && page.total == self.total
            && !page.commits.is_empty()
            && seam == Some(&self.boundary)
    }
}

pub(super) struct PageState {
    pub frame: usize,
    pub pending: Option<CancelToken>,
    pub failure: Option<String>,
}

impl Default for PageState {
    fn default() -> Self {
        Self {
            frame: generation(),
            pending: None,
            failure: None,
        }
    }
}

impl Drop for PageState {
    fn drop(&mut self) {
        if let Some(token) = &self.pending {
            token.cancel();
        }
    }
}

impl PageState {
    pub(super) fn ready(&self, frame: usize) -> bool {
        self.frame == frame && self.pending.is_none()
    }

    pub(super) fn begin(
        &mut self,
        frame: usize,
        click_count: usize,
    ) -> Option<(usize, CancelToken)> {
        // A fast Git reply may repaint the next page between two clicks
        // belonging to the same gesture. A fresh frame alone is not enough.
        if click_count != 1 || !self.ready(frame) {
            return None;
        }
        let cancel = CancelToken::new();
        self.pending = Some(cancel.clone());
        self.frame = generation();
        self.failure = None;
        Some((self.frame, cancel))
    }

    pub(super) fn finish(&mut self, request: usize) -> bool {
        if request != self.frame || self.pending.is_none() {
            return false;
        }
        *self = Self::default();
        true
    }
}

impl Dialog {
    pub(super) fn cancel_page(&mut self, side: usize, request: usize) -> bool {
        self.pages
            .get_mut(side)
            .is_some_and(|page| page.finish(request))
    }

    pub(super) fn offsets(&self) -> [usize; 2] {
        self.restore
            .as_ref()
            .map_or([0; 2], |mark| mark.pages.each_ref().map(|p| p.offset))
    }

    pub(super) fn bookmark(&self) -> Option<Bookmark> {
        let checkout = self.checkout.clone()?;
        let sides = self.sides.as_ref()?;
        Some(Bookmark {
            checkout,
            pair: self.pair.clone(),
            active: self.active,
            pages: std::array::from_fn(|i| {
                Anchor::new(&sides[i], self.selected[i], &self.scroll[i])
            }),
        })
    }

    pub(super) fn install(&mut self, sides: [ComparisonSide; 2]) {
        if let Some(mark) = &self.restore {
            for (i, page) in sides.iter().enumerate() {
                let Some((selected, top)) = mark.pages[i].locate(page) else {
                    self.error = Some("上次查看的位置已改变，请从第一页重新核对。".into());
                    return;
                };
                self.selected[i] = selected;
                let y = top as f32 * PITCH + mark.pages[i].inset;
                self.scroll[i]
                    .0
                    .borrow()
                    .base_handle
                    .set_offset(point(px(0.), px(-y)));
                if mark.pages[i].reveal_selection && !page.commits.is_empty() {
                    self.scroll[i].scroll_to_item(selected, ScrollStrategy::Nearest);
                }
            }
            self.active = mark.active;
        } else {
            self.active = usize::from(sides[0].commits.is_empty() && !sides[1].commits.is_empty());
        }
        self.sides = Some(sides);
    }

    pub(super) fn install_page(
        &mut self,
        side: usize,
        request: usize,
        turn: Turn,
        result: Result<ComparisonSide, String>,
    ) -> bool {
        let Some(sides) = &mut self.sides else {
            return false;
        };
        if !self.pages[side].finish(request) {
            return false;
        }
        match result {
            Ok(page) if turn.accepts(&page) => {
                let row = if turn.forward {
                    0
                } else {
                    page.commits.len() - 1
                };
                sides[side] = page;
                self.selected[side] = row;
                self.scroll[side] = UniformListScrollHandle::new();
                self.scroll[side].scroll_to_item_strict(row, ScrollStrategy::Top);
            }
            Ok(_) => {
                self.pages[side].failure = Some("分叉提交页边界已变化，请从第一页重新核对。".into())
            }
            Err(e) => self.pages[side].failure = Some(e),
        }
        true
    }
}
