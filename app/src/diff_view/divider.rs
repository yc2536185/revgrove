//! Dragging changes only the horizontal viewport. The document, projected
//! rows and a source selection stay valid throughout the gesture.
use super::*;

// A number gutter, +/- marker, optional CRLF badge and at least four
// characters at the largest supported font. Narrower readers stay equal.
const MIN_PANE: f32 = 168.;
const GRIP: f32 = 4.;

#[derive(Default)]
pub(super) struct Divider {
    fraction: Option<f32>,
    drag: Option<Box<Press>>,
}

struct Press {
    owner: worker::Key,
    visit: u64,
    grab: f32,
    _activation: Subscription,
}

impl Divider {
    pub(super) fn cancel(&mut self) {
        self.drag = None;
    }

    pub(super) fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    fn bounded(width: f32, fraction: f32) -> f32 {
        if width <= 2. * MIN_PANE {
            return 0.5;
        }
        let limit = MIN_PANE / width;
        fraction.clamp(limit, 1. - limit)
    }
}

impl DiffState {
    pub(crate) fn reader_dragging(&self) -> bool {
        self.dragging.is_some() || self.map_drag || self.slider.is_some() || self.divider.dragging()
    }

    pub(super) fn split_fraction(&self) -> f32 {
        // An old wrapped projection can still be painted for one frame
        // after switching wrap off. Keep its two fragments aligned.
        if self.wrap || self.ready.as_ref().is_some_and(|v| v.plan.wrap.is_some()) {
            0.5
        } else {
            Divider::bounded(self.width, self.divider.fraction.unwrap_or(0.5))
        }
    }

    fn can_resize(&self) -> bool {
        !self.wrap
            && self.width > 2. * MIN_PANE
            && self.panel != Panel::Jump
            && self.dragging.is_none()
            && !self.map_drag
            && self.slider.is_none()
            && self
                .ready
                .as_ref()
                .is_some_and(|v| !v.plan.unified && v.plan.wrap.is_none() && !v.rows.is_empty())
    }

    pub(super) fn content_columns(&self, width: f32, unified: bool, display_only: bool) -> usize {
        let ending = if !self.style.endings {
            0.
        } else if unified && display_only {
            52. // Include the new-side qualifier on filtered context.
        } else {
            32.
        };
        let gutters = if unified { 2. * GUTTER } else { GUTTER };
        (((width - gutters - 26. - ending) / self.cell_width()) as usize).max(4)
    }

    pub(super) fn pane_columns(&self, side: Side) -> usize {
        if self.width <= 0. || self.ready.as_ref().is_none_or(|v| v.plan.unified) {
            return self.columns;
        }
        let fraction = match side {
            Side::Unified => 1.,
            Side::Left => self.split_fraction(),
            Side::Right => 1. - self.split_fraction(),
        };
        self.content_columns(self.width * fraction, side == Side::Unified, false)
    }

    // Both panes share one horizontal offset. The furthest reachable
    // column and the thumb length must come from the same limiting pane.
    pub(super) fn horizontal_span(&self) -> (f32, f32) {
        let Some(view) = &self.ready else {
            return (0., 0.);
        };
        let hidden = view.rows.hidden_prefix() > 0;
        let span =
            |len: usize, columns: usize| (len.saturating_sub(columns.saturating_sub(2)), columns);
        let (extra, visible) = if view.rows.is_unified() {
            let len = if hidden {
                view.metrics.body_columns()
            } else {
                view.metrics.max_columns()
            };
            span(len, self.columns)
        } else {
            [Side::Left, Side::Right, Side::Unified]
                .map(|side| {
                    span(
                        view.metrics.split_columns(side, hidden),
                        self.pane_columns(side),
                    )
                })
                .into_iter()
                .max()
                .unwrap()
        };
        let cell = self.cell_width();
        (extra as f32 * cell, visible as f32 * cell)
    }
}

impl Tab {
    fn horizontal_target(&self, point: TextPoint) -> Option<(usize, usize)> {
        let doc = self.patch.as_ref()?;
        let view = self.diff.ready.as_ref()?;
        let line = view.metrics.line(doc, point.index)?;
        let column = view.metrics.column(point.index, &line.text, point.byte)?;
        let columns = if view.rows.is_unified() || line.kind.spans_split() {
            self.diff.pane_columns(Side::Unified)
        } else {
            let pair = doc.split_indices(doc.split_index(point.index)?)?;
            match (pair[0] == Some(point.index), pair[1] == Some(point.index)) {
                (true, false) => self.diff.pane_columns(Side::Left),
                (false, true) => self.diff.pane_columns(Side::Right),
                // A find hit in shared context should fit on both sides.
                _ => match self.diff.row_side {
                    Some(side @ (Side::Left | Side::Right)) => self.diff.pane_columns(side),
                    _ => self
                        .diff
                        .pane_columns(Side::Left)
                        .min(self.diff.pane_columns(Side::Right)),
                },
            }
        };
        Some((column, columns))
    }

    fn visible_column(&self, (column, columns): (usize, usize)) -> bool {
        let left = (self.offset / self.diff.cell_width()) as usize;
        (left..left + columns.saturating_sub(2)).contains(&column)
    }

    pub(super) fn reveal_column(&mut self, point: TextPoint) {
        if let Some(target @ (column, columns)) = self.horizontal_target(point)
            && !self.visible_column(target)
        {
            self.offset = (column.saturating_sub(columns / 4) as f32 * self.diff.cell_width())
                .min(self.diff.max_offset());
        }
    }

    fn resize_split(&mut self, fraction: Option<f32>) {
        // A resize should keep a visible match on screen without pulling
        // the reader back to a hit they deliberately scrolled away from.
        let hit = self
            .diff
            .hit
            .as_ref()
            .and(self.diff.cursor)
            .filter(|&point| {
                self.horizontal_target(point)
                    .is_some_and(|target| self.visible_column(target))
            });
        self.diff.divider.fraction = fraction;
        self.offset = self.offset.min(self.diff.max_offset());
        if let Some(point) = hit {
            self.reveal_column(point);
        }
    }

    pub(super) fn check_divider(&mut self, unified: bool) {
        if let Some(drag) = &self.diff.divider.drag
            && (unified
                || !self.diff.can_resize()
                || drag.owner != self.key(Scope::File)
                || drag.visit != self.visited)
        {
            self.diff.divider.cancel();
        }
    }

    pub(super) fn divider_grip(
        &self,
        visual: usize,
        p: Colors,
        cx: &Context<Shell>,
    ) -> Option<Stateful<Div>> {
        if !self.diff.can_resize() {
            return None;
        }
        let owner = self.key(Scope::File);
        let visit = self.visited;
        let id = ("diff-divider", visual);
        Some(
            crate::probe::instrument(div().id(id), &id.into())
                .absolute()
                .top_0()
                .left(relative(self.diff.split_fraction()))
                .ml(px(-GRIP))
                .w(px(2. * GRIP))
                .h_full()
                .cursor_col_resize()
                .when(self.diff.divider.dragging(), |g| g.bg(rgb(p.accent)))
                .hover(move |g| g.bg(rgb(p.accent)))
                .tooltip(tip("拖动调整左右栏宽度，双击恢复等宽", p))
                // Stop presses reaching a cell below, but allow wheel events
                // and pointer motion to bubble to the list and drag surface.
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                        cx.stop_propagation();
                        let Some(t) = s.tabs.get_mut(s.active).filter(|t| {
                            t.key(Scope::File) == owner && t.visited == visit && t.diff.can_resize()
                        }) else {
                            return;
                        };
                        t.diff.divider.cancel();
                        if e.click_count >= 2 {
                            t.resize_split(None);
                        } else {
                            let bounds = t.diff_scroll.0.borrow().base_handle.bounds();
                            let grab = f32::from(e.position.x - bounds.left())
                                - t.diff.split_fraction() * f32::from(bounds.size.width);
                            let activation = cx.observe_window_activation(w, move |s, w, cx| {
                                if !w.is_window_active()
                                    && let Some(t) = s.tabs.iter_mut().find(|t| t.id == owner.0)
                                {
                                    t.diff.divider.cancel();
                                    cx.notify();
                                }
                            });
                            t.diff.divider.drag = Some(Box::new(Press {
                                owner,
                                visit,
                                grab,
                                _activation: activation,
                            }));
                        }
                        cx.notify();
                    }),
                ),
        )
    }
}

impl Shell {
    pub(super) fn move_divider(&mut self, x: Pixels, release: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        tab.check_divider(self.settings.unified);
        let Some(press) = &tab.diff.divider.drag else {
            return;
        };
        let bounds = tab.diff_scroll.0.borrow().base_handle.bounds();
        let width = f32::from(bounds.size.width);
        if width > 2. * MIN_PANE {
            let fraction =
                Divider::bounded(width, (f32::from(x - bounds.left()) - press.grab) / width);
            if (fraction - tab.diff.split_fraction()).abs() * width >= 0.5 {
                tab.resize_split(Some(fraction));
                cx.notify();
            }
        }
        if release {
            tab.diff.divider.cancel();
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests;
