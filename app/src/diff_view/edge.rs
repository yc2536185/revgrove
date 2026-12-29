//! Extend a drag through newly painted rows without guessing character widths.
//! Keep only the originating side's shaped hit maps for the latest viewport.
use super::*;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

struct Painted {
    visual: usize,
    top: Pixels,
    bottom: Pixels,
    hit: Option<cell::HitMap>,
}

pub(super) struct Track {
    ticket: Rc<()>,
    side: Side,
    down: Point<Pixels>,
    scrolled: bool,
    offset: Cell<Option<Point<Pixels>>>,
    painted: Rc<RefCell<Vec<Painted>>>,
}

impl Track {
    pub(super) fn begin_frame(&self, offset: Point<Pixels>) {
        self.offset.set(Some(offset));
        self.painted.borrow_mut().clear();
    }

    pub(super) fn capture(
        &self,
        base: Div,
        visual: usize,
        side: Side,
        hit: Option<&cell::HitMap>,
    ) -> Div {
        if side != self.side {
            return base;
        }
        let painted = self.painted.clone();
        let hit = hit.cloned();
        base.child(
            canvas(
                |_, _, _| (),
                move |b, _, w, _| {
                    let rect = b.intersect(&w.content_mask().bounds);
                    if rect.size.height > px(0.) && rect.size.width > px(0.) {
                        painted.borrow_mut().push(Painted {
                            visual,
                            top: rect.top(),
                            bottom: rect.bottom(),
                            hit,
                        });
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
    }

    fn at(&self, y: Pixels) -> Option<(usize, Option<cell::HitMap>)> {
        let rows = self.painted.borrow();
        let distance = |r: &Painted| (r.top - y).max(y - r.bottom).max(px(0.));
        let target = rows
            .iter()
            .find(|r| r.top <= y && y < r.bottom)
            .or_else(|| {
                rows.iter()
                    .min_by(|a, b| f32::from(distance(a)).total_cmp(&f32::from(distance(b))))
            })?;
        Some((target.visual, target.hit.clone()))
    }

    fn matches(&self, ticket: &Rc<()>) -> bool {
        Rc::ptr_eq(&self.ticket, ticket)
    }
}

/// Only the original pane may extend a selection. An out-of-pane pointer
/// horizontally must not make the other side scroll or transfer ownership.
fn inside_x(side: Side, x: f32, width: f32, fraction: f32) -> bool {
    if x < 0. || x >= width {
        return false;
    }
    match side {
        Side::Left => x < width * fraction,
        Side::Right => x >= width * fraction,
        Side::Unified => true,
    }
}

/// Signed visual rows per 50 ms. Accelerate outside the viewport, but never
/// skip a full screen in one tick, even if the pointer leaves the window.
fn step(y: f32, height: f32, row: f32) -> f32 {
    if height < row || row <= 0. {
        return 0.;
    }
    let edge = (row * 0.75).min(height / 3.);
    let (direction, depth) = if y < edge {
        (-1., edge - y)
    } else if y > height - edge {
        (1., y - height + edge)
    } else {
        return 0.;
    };
    direction
        * (0.25 + depth / row * 0.55)
            .min(2.5)
            .min(height / (2. * row))
}

impl Tab {
    fn stop_reading_drag(&mut self) {
        self.cancel_drag_row();
        self.diff.dragging = None;
        self.diff.edge = None;
    }

    fn extend_edge(&mut self, pos: Point<Pixels>, scroll: bool) -> bool {
        let Some(edge) = &self.diff.edge else {
            return false;
        };
        if self.diff.dragging.is_none() || self.diff.selection.is_none() {
            return false;
        }
        if !edge.scrolled
            && (f32::from(pos.y - edge.down.y)).abs() < 3.
            && (f32::from(pos.x - edge.down.x)).abs() < 3.
        {
            return false;
        }
        let side = edge.side;
        let handle = self.diff_scroll.0.borrow().base_handle.clone();
        // A timer can have scheduled a scroll that hasn't painted yet. Never
        // mix its offset with the last frame's glyphs. On release, discard
        // the unpainted motion so the visible row remains under the pointer.
        if edge.scrolled
            && let Some(painted) = edge.offset.get()
            && painted != handle.offset()
        {
            if scroll {
                return false;
            }
            handle.set_offset(painted);
        }
        let bounds = handle.bounds();
        let width = f32::from(bounds.size.width);
        let height = f32::from(bounds.size.height);
        if !inside_x(
            side,
            f32::from(pos.x - bounds.left()),
            width,
            self.diff.split_fraction(),
        ) {
            return self.cancel_drag_row();
        }
        let y = f32::from(pos.y - bounds.top());
        let row = self.diff.row_height();
        let amount = step(y, height, row);
        if amount == 0. {
            return false;
        }
        let offset = handle.offset();
        let top = -f32::from(offset.y);
        let last = f32::from(handle.max_offset().y).max(0.);
        let target = (top + amount * row).clamp(0., last);
        // Only an explicitly painted empty cell represents split padding.
        let at = edge.at(pos.y);
        let mut changed = self.cancel_drag_row();
        match at {
            Some((_, Some(hit))) => changed |= hit.extend(self, pos),
            Some((visual, None)) => changed |= self.extend_padding(visual, side),
            None => (),
        }
        if scroll && (target - top).abs() >= 0.5 {
            self.diff.edge.as_mut().unwrap().scrolled = true;
            handle.set_offset(point(offset.x, px(-target)));
            changed = true;
        }
        changed
    }
}

impl Shell {
    pub(super) fn track_reading_drag(
        &mut self,
        down: Point<Pixels>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let Some(selection) = tab.diff.selection else {
            return;
        };
        if tab.diff.dragging.is_none()
            || !tab
                .patch
                .as_ref()
                .and_then(|d| d.kind(selection.anchor.index))
                .is_some_and(|k| k.is_source())
        {
            return;
        }
        let request = tab.key(Scope::File);
        let token = Rc::new(());
        tab.diff.edge = Some(Track {
            ticket: token.clone(),
            side: selection.side,
            down,
            scrolled: false,
            offset: Cell::new(None),
            painted: Rc::default(),
        });
        // A window may deactivate without delivering mouse-up. Restrict the
        // observer's lifetime to this press, even on a private desktop.
        let activation_token = token.clone();
        let activation = cx.observe_window_activation(w, move |s, w, cx| {
            if !w.is_window_active()
                && let Some(t) = s.tabs.iter_mut().find(|t| t.id == request.0)
                && t.diff
                    .edge
                    .as_ref()
                    .is_some_and(|v| v.matches(&activation_token))
            {
                t.stop_reading_drag();
                cx.notify();
            }
        });
        cx.spawn_in(w, async move |this, cx| {
            let _activation = activation;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
                let keep = this.update_in(cx, |s, w, cx| {
                    let allowed = s.can_open()
                        && !s.overview
                        && s.focus.is_focused(w)
                        && s.tabs.get(s.active).is_some_and(|t| {
                            t.key(Scope::File) == request && t.inspecting.is_none()
                        });
                    let Some(t) = s.tabs.iter_mut().find(|t| t.id == request.0) else {
                        return false;
                    };
                    if !t.diff.edge.as_ref().is_some_and(|v| v.matches(&token)) {
                        return false;
                    }
                    if !allowed || t.diff.dragging.is_none() || t.diff.selection.is_none() {
                        t.stop_reading_drag();
                        cx.notify();
                        return false;
                    }
                    if t.extend_edge(w.mouse_position(), true) {
                        cx.notify();
                    }
                    true
                });
                if !matches!(keep, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn finish_reading_drag(
        &mut self,
        pos: Point<Pixels>,
        outside: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        if t.diff.dragging.is_none() {
            return;
        }
        if t.diff.edge.as_ref().is_some_and(|v| v.scrolled) {
            t.extend_edge(pos, false);
        }
        let outside_pane = t.diff.edge.as_ref().is_some_and(|track| {
            let b = t.diff_scroll.0.borrow().base_handle.bounds();
            !b.contains(&pos)
                || !inside_x(
                    track.side,
                    f32::from(pos.x - b.left()),
                    f32::from(b.size.width),
                    t.diff.split_fraction(),
                )
        });
        if outside || outside_pane {
            t.cancel_drag_row();
        }
        if t.diff.selection.is_some_and(|d| d.anchor != d.head) {
            trace(self.startup, "diff-text-selected");
            t.trace_drag(self.startup);
        }
        t.diff.edge = None;
        t.diff.dragging = None;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{Side, inside_x, step};
    #[test]
    fn bounded_speed_and_side_boundaries_are_in_logical_pixels() {
        for scale in [1., 1.25, 1.5, 2.] {
            let width = 800. * scale;
            assert!(inside_x(Side::Left, 320. * scale, width, 0.5));
            assert!(!inside_x(Side::Left, 400. * scale, width, 0.5));
            assert!(inside_x(Side::Right, 400. * scale, width, 0.5));
            assert!(!inside_x(Side::Right, 360. * scale, width, 0.5));
            assert!(!inside_x(Side::Unified, -1., width, 0.5));
            assert!(!inside_x(Side::Unified, width, width, 0.5));
            for fraction in [0.25, 0.75] {
                let boundary = width * fraction;
                assert!(inside_x(Side::Left, boundary - 1., width, fraction));
                assert!(!inside_x(Side::Left, boundary, width, fraction));
                assert!(!inside_x(Side::Right, boundary - 1., width, fraction));
                assert!(inside_x(Side::Right, boundary, width, fraction));
            }
            assert_eq!(step(90. * scale, 180. * scale, 22. * scale), 0.);
            assert!(step(1. * scale, 180. * scale, 22. * scale) < 0.);
            assert!(step(179. * scale, 180. * scale, 22. * scale) > 0.);
            assert!(
                step(220. * scale, 180. * scale, 22. * scale)
                    > step(179. * scale, 180. * scale, 22. * scale)
            );
            assert_eq!(step(-900. * scale, 180. * scale, 22. * scale), -2.5);
            assert_eq!(step(900. * scale, 180. * scale, 22. * scale), 2.5);
        }
    }
}
