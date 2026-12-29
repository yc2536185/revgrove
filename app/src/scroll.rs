//! One thumb implementation for uniform commit, file and diff lists.
use crate::{Shell, ui::Colors};
use gpui::{
    Context, Div, MouseButton, MouseDownEvent, ScrollEvent, ScrollHandle, ScrollStrategy,
    UniformList, UniformListScrollHandle, Window, canvas, div, fill, point, prelude::*, px, rgb,
    size,
};

#[derive(Debug, Clone, Copy)]
struct Thumb {
    top: f32,
    length: f32,
    travel: f32,
    extent: f32,
}
impl Thumb {
    fn new(view: f32, extent: f32, position: f32) -> Option<Self> {
        if extent <= 0.5 || view < 12. || !extent.is_finite() || !view.is_finite() {
            return None;
        }
        let length = (view * view / (view + extent)).max(24.).min(view * 0.88);
        let travel = view - length;
        Some(Self {
            top: travel * (position / extent).clamp(0., 1.),
            length,
            travel,
            extent,
        })
    }
    fn position(self, top: f32) -> f32 {
        (top / self.travel).clamp(0., 1.) * self.extent
    }
    fn for_handle(handle: &ScrollHandle) -> Option<Self> {
        Self::new(
            handle.bounds().size.height.into(),
            handle.max_offset().y.into(),
            (-handle.offset().y).into(),
        )
    }
}

pub struct Drag {
    handle: ScrollHandle,
    grab: f32,
}
impl Drag {
    pub fn slide(&self, y: f32) {
        if let Some(thumb) = Thumb::for_handle(&self.handle) {
            let top = y - f32::from(self.handle.bounds().top()) - self.grab;
            self.handle
                .set_offset(point(self.handle.offset().x, px(-thumb.position(top))));
        }
    }
}

pub fn scroll_list(
    id: &'static str,
    list: UniformList,
    handle: &UniformListScrollHandle,
    p: Colors,
    cx: &Context<Shell>,
) -> Div {
    scroll_list_with_cursor(id, list, handle, None, p, cx)
}

// Only follow rows that were fully visible before shrinking. A user who
// scrolled away to inspect another part of the list keeps that position.
fn would_clip(row: usize, pitch: f32, offset: f32, old: f32, new: f32) -> bool {
    if new >= old || new < pitch || pitch <= 0. {
        return false;
    }
    let top = row as f32 * pitch + offset;
    let bottom = top + pitch;
    top >= -0.5 && bottom <= old + 0.5 && bottom > new + 0.5
}

pub(crate) fn scroll_list_with_cursor(
    id: &'static str,
    list: UniformList,
    handle: &UniformListScrollHandle,
    cursor: Option<(usize, f32)>,
    p: Colors,
    cx: &Context<Shell>,
) -> Div {
    scroll_list_with_rail_press(id, list, handle, cursor, p, cx, |_, _, _| {})
}

// The rail consumes its own mouse-down. A list can observe a real thumb or
// track press before the shared drag starts without intercepting row clicks.
pub(crate) fn scroll_list_with_rail_press(
    id: &'static str,
    list: UniformList,
    handle: &UniformListScrollHandle,
    cursor: Option<(usize, f32)>,
    p: Colors,
    cx: &Context<Shell>,
    on_press: impl Fn(&mut Shell, &Window, &Context<Shell>) + 'static,
) -> Div {
    let base = handle.0.borrow().base_handle.clone();
    let list = list
        .track_scroll(handle)
        .min_w_0()
        .min_h_0()
        .flex_1()
        .h_full();
    div()
        .flex()
        .relative()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .w_full()
        .when_some(cursor, |container, (row, pitch)| {
            // Prepaint runs before the uniform list consumes its pending
            // scroll. Explicit navigation must always take priority.
            let handle = handle.clone();
            container.child(
                canvas(
                    move |b, _, _| {
                        let old = handle.0.borrow();
                        if old.deferred_scroll_to_item.is_none()
                            && would_clip(
                                row,
                                pitch,
                                old.base_handle.offset().y.into(),
                                old.base_handle.bounds().size.height.into(),
                                b.size.height.into(),
                            )
                        {
                            drop(old);
                            handle.scroll_to_item(row, ScrollStrategy::Nearest);
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
        })
        .child(list)
        .child(rail_with_press(id, &base, p, cx, on_press))
}
pub fn rail(
    id: &'static str,
    handle: &ScrollHandle,
    p: Colors,
    cx: &Context<Shell>,
) -> impl IntoElement {
    rail_with_press(id, handle, p, cx, |_, _, _| {})
}

fn rail_with_press(
    id: &'static str,
    handle: &ScrollHandle,
    p: Colors,
    cx: &Context<Shell>,
    on_press: impl Fn(&mut Shell, &Window, &Context<Shell>) + 'static,
) -> impl IntoElement {
    let drag = handle.clone();
    let draw = handle.clone();
    let wheel = handle.clone();
    crate::probe::instrument(div().id(id), &id.into())
        .relative()
        .w(px(11.))
        .h_full()
        .flex_shrink_0()
        .hover(move |d| d.bg(rgb(p.hover)))
        .child(
            canvas(
                |_, _, _| (),
                move |b, _, w, _| {
                    let Some(thumb) = Thumb::for_handle(&draw) else {
                        return;
                    };
                    let rect = gpui::Bounds::new(
                        point(b.left() + px(2.), b.top() + px(thumb.top)),
                        size(px(6.), px(thumb.length)),
                    );
                    let color: gpui::Hsla = rgb(p.dim).into();
                    let strong = b.contains(&w.mouse_position());
                    w.paint_quad(
                        fill(rect, color.opacity(if strong { 0.96 } else { 0.45 }))
                            .corner_radii(px(3.)),
                    );
                },
            )
            .size_full(),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                let Some(thumb) = Thumb::for_handle(&drag) else {
                    return;
                };
                on_press(s, w, cx);
                let y = f32::from(e.position.y);
                let offset = y - f32::from(drag.bounds().top()) - thumb.top;
                let grab = if (0.0..=thumb.length).contains(&offset) {
                    offset
                } else {
                    thumb.length / 2.
                };
                let current = Drag {
                    handle: drag.clone(),
                    grab,
                };
                current.slide(y);
                s.scroll_drag = Some(current);
                cx.stop_propagation();
                cx.notify()
            }),
        )
        .on_scroll(cx.listener(move |_, e: &ScrollEvent, _, cx| {
            let delta = e.delta.pixel_delta(px(26.));
            let y = (wheel.offset().y + delta.y).clamp(-wheel.max_offset().y, px(0.));
            wheel.set_offset(point(wheel.offset().x, y));
            cx.stop_propagation();
            cx.notify();
        }))
}
#[cfg(test)]
mod tests {
    use super::{Thumb, would_clip};

    #[test]
    fn shrinking_keeps_a_previously_visible_row_above_the_new_edge() {
        // Selected row at the bottom of a 15-row viewport becomes clipped
        // when the split gives the file list room for just seven rows.
        assert!(would_clip(42, 28., -784., 420., 196.));
        assert!(would_clip(34, 28., -784., 420., 195.));
        assert!(!would_clip(34, 28., -784., 420., 196.));
        assert!(!would_clip(34, 28., -784., 420., 450.));
        assert!(!would_clip(34, 28., -784., 420., 420.));
    }

    #[test]
    fn resizing_does_not_pull_a_manually_scrolled_view_to_its_selection() {
        assert!(!would_clip(43, 28., -784., 420., 196.));
        assert!(!would_clip(42, 28., -780., 420., 196.));
        assert!(!would_clip(27, 28., -784., 420., 196.));
        assert!(!would_clip(42, 28., -784., 420., 20.));
        assert!(!would_clip(2, 28., 0., 0., 180.));
        assert!(would_clip(21, 22., -220., 264., 180.));
    }
    #[test]
    fn mapping_roundtrips_at_depth() {
        for (height, extent) in [(180., 25.), (300., 2_800_000.), (15., 220_000.)] {
            for fraction in [0., 0.01, 0.5, 0.99, 1.] {
                let position = extent * fraction;
                let thumb = Thumb::new(height, extent, position).unwrap();
                assert!((thumb.position(thumb.top) - position).abs() < 0.5);
                assert!(thumb.top + thumb.length <= height + 0.01);
                assert_eq!(thumb.position(-2.), 0.);
                assert_eq!(thumb.position(height * 2.), extent);
            }
        }
    }
    #[test]
    fn hide_without_overflow() {
        assert!(Thumb::new(210., 0., 0.).is_none());
        assert!(Thumb::new(0., 12., 0.).is_none());
    }
}
