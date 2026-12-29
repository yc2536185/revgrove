//! Adjust GPU layer opacities in the existing common coordinate system.
//! Do not allocate another full-size raster for each pointer movement.
use super::*;
use std::{cell::Cell, rc::Rc, sync::Weak};

fn value(left: f32, width: f32, x: f32) -> Option<f32> {
    (width > 0. && left.is_finite() && width.is_finite() && x.is_finite())
        .then(|| ((x - left) / width).clamp(0., 1.))
}

fn percent(alpha: f32) -> u8 {
    if alpha <= 0. {
        0
    } else if alpha >= 1. {
        100
    } else {
        (100. * alpha).round().clamp(1., 99.) as u8
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Layers {
    pub order: [usize; 2],
    pub opacity: [f32; 2],
    pub flatten_new: bool,
}

fn layers(alpha: f32, covered_by: [bool; 2]) -> Layers {
    // Put an opaque covering source on top. Normal source-over then
    // interpolates between two fully rendered endpoints, including holes
    // in the lower image. The endpoints themselves always use one sprite.
    let (order, opacity, flatten_new) = if alpha >= 1. {
        ([0, 1], [0., 1.], false)
    } else if alpha <= 0. {
        ([0, 1], [1., 0.], false)
    } else if covered_by[1] {
        ([0, 1], [1., alpha], false)
    } else if covered_by[0] {
        ([1, 0], [1. - alpha, 1.], false)
    } else {
        // Neither endpoint covers the other. The top includes the board
        // in the transparent and out-of-image regions.
        ([0, 1], [1., alpha], true)
    };
    Layers {
        order,
        opacity,
        flatten_new,
    }
}

#[derive(Clone)]
struct Owner(Weak<Mutex<Option<Viewport>>>);

#[derive(Clone, Copy)]
enum Gesture {
    Preset(u8),
    Down(f32),
    Move(f32),
    Up(f32),
    Cancel,
}

impl Owner {
    fn apply(&self, s: &mut Shell, gesture: Gesture, w: &mut Window, cx: &mut Context<Shell>) {
        let enabled = !s.overview && s.can_open();
        let Some(t) = s.tabs.get_mut(s.active) else {
            return;
        };
        let Some(media) = t.media.as_deref_mut() else {
            return;
        };
        if !std::ptr::eq(self.0.as_ptr(), media.viewport.as_ref())
            || media.state.mode != View::Overlay
        {
            return;
        }
        if !enabled || t.inspecting.is_some() || matches!(gesture, Gesture::Cancel) {
            media.blending = false;
            return;
        }
        let alpha = match gesture {
            Gesture::Preset(n) => f32::from(n) / 100.,
            Gesture::Down(alpha) => alpha,
            Gesture::Move(alpha) | Gesture::Up(alpha)
                if media.blending && s.focus.is_focused(w) =>
            {
                alpha
            }
            _ => {
                media.blending = false;
                return;
            }
        };
        media.drag = None;
        media.sample = None;
        media.blending = matches!(gesture, Gesture::Down(_) | Gesture::Move(_));
        media.state.alpha = alpha;
        if !media.blending {
            trace(s.startup, &format!("media-alpha {}", percent(alpha)));
        }
        if matches!(gesture, Gesture::Down(_) | Gesture::Preset(_)) {
            s.focus.focus(w, cx);
        }
        cx.notify();
    }
}

fn pointer(bounds: Bounds<Pixels>, x: Pixels) -> Option<f32> {
    value(bounds.left().into(), bounds.size.width.into(), x.into())
}

impl ImageDiff {
    pub(super) fn blend_layers(&self) -> Layers {
        if self.state.mode != View::Overlay {
            return Layers {
                order: [0, 1],
                opacity: [1., 1.],
                flatten_new: false,
            };
        }
        let plane = self.plane();
        let covers = self.sides().map(|f| {
            f.is_some_and(|file| {
                file.dimensions == Some(plane) && file.tile.as_ref().is_some_and(|tile| tile.opaque)
            })
        });
        layers(self.state.alpha, covers)
    }

    pub(super) fn blend_bar(&self, p: Colors, cx: &Context<Shell>) -> Div {
        let owner = Owner(Arc::downgrade(&self.viewport));
        let alpha = self.state.alpha;
        let current = percent(alpha);
        let button = |amount: u8, name: String, tooltip: &'static str| {
            let click = owner.clone();
            btn(("opacity", usize::from(amount)), p, amount == current)
                .px_1()
                .child(name)
                .tooltip(tip(tooltip, p))
                .on_click(
                    cx.listener(move |s, _, w, cx| click.apply(s, Gesture::Preset(amount), w, cx)),
                )
        };
        let place = Rc::new(Cell::new(None));
        let measure = place.clone();
        let press = owner.clone();
        let drag = owner.clone();
        let release = owner.clone();
        let cancel = owner.clone();
        let shell = cx.weak_entity();
        let track = canvas(
            move |bounds, _, _| measure.set(Some(bounds)),
            move |bounds, _, w, _| {
                // Continue over the rest of the window, including the exact
                // endpoints outside the knob. Capture the final release even
                // if it arrived before a new frame could install listeners.
                let moving = shell.clone();
                w.on_mouse_event(move |e: &MouseMoveEvent, phase, w, cx| {
                    if phase != DispatchPhase::Capture || !e.dragging() {
                        return;
                    }
                    if let Some(a) = pointer(bounds, e.position.x) {
                        let _ = moving.update(cx, |s, cx| drag.apply(s, Gesture::Move(a), w, cx));
                    }
                });
                w.on_mouse_event(move |e: &MouseUpEvent, phase, w, cx| {
                    if phase == DispatchPhase::Capture
                        && e.button == MouseButton::Left
                        && let Some(a) = pointer(bounds, e.position.x)
                    {
                        let _ = shell.update(cx, |s, cx| release.apply(s, Gesture::Up(a), w, cx));
                    }
                });
            },
        )
        .absolute()
        .inset_0()
        .size_full();
        let id: ElementId = "media-blend".into();
        let slider = crate::probe::instrument(row().id(id.clone()), &id)
            .relative()
            .flex_1()
            .min_w(px(72.))
            .mx_2()
            .h(px(26.))
            .cursor_col_resize()
            .aria_label("叠加比例，最左为旧版，最右为新版")
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(4.))
                    .bg(rgb(p.line))
                    .child(div().h_full().w(relative(alpha)).bg(rgb(p.accent)))
                    .child(
                        div()
                            .absolute()
                            .left(relative(alpha))
                            .ml(px(-5.))
                            .top(px(-5.))
                            .w(px(10.))
                            .h(px(14.))
                            .rounded(px(5.))
                            .bg(rgb(p.accent)),
                    ),
            )
            .child(track)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                    if let Some(a) = place.get().and_then(|bounds| pointer(bounds, e.position.x)) {
                        press.apply(s, Gesture::Down(a), w, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .on_mouse_down_out(cx.listener(move |s, _, w, cx| {
                cancel.apply(s, Gesture::Cancel, w, cx);
            }));
        let value_id: ElementId = ("media-blend-percent", usize::from(current)).into();
        let mut controls = bar(p)
            .h(px(31.))
            .text_size(px(12.))
            .gap(px(3.))
            .overflow_hidden()
            .child(button(0, "纯旧".into(), "仅显示旧版，保留对齐和缩放"))
            .child(crate::probe::instrument(slider, &value_id))
            .child(button(100, "纯新".into(), "仅显示新版，保留对齐和缩放"))
            .child(
                cut()
                    .w(px(101.))
                    .text_center()
                    .child(format!("旧 {}% · 新 {current}%", 100 - current)),
            );
        for n in [25, 50, 75] {
            controls = controls.child(button(n, format!("{n}%"), "设置新版叠加比例"));
        }
        controls
    }
}

#[cfg(test)]
mod tests {
    use super::{layers, percent, value};

    #[test]
    fn pointer_positions_are_continuous_clamped_and_independent_of_scale() {
        for dpi in [1., 1.25, 1.5, 2.] {
            for x in [-12., 0., 17., 48., 80., 113.] {
                let a = value(32. * dpi, 80. * dpi, (32. + x) * dpi).unwrap();
                assert!((a - (x / 80.).clamp(0., 1.)).abs() < 0.00001);
            }
        }
        assert!(value(0., 0., 20.).is_none());
        assert!(value(0., 90., f32::NAN).is_none());
        assert_eq!(percent(0.001), 1);
        assert_eq!(percent(0.999), 99);
    }

    #[test]
    fn endpoints_are_pure_even_for_transparent_or_unequal_images() {
        for coverage in [[true, true], [false, true], [true, false], [false, false]] {
            for (t, weights) in [(0., [1., 0.]), (1., [0., 1.])] {
                let op = layers(t, coverage);
                assert_eq!(op.opacity, weights);
                assert!(!op.flatten_new);
            }
            let op = layers(0.25, coverage);
            assert_eq!(op.flatten_new, !coverage.contains(&true));
            assert_eq!(op.opacity[op.order[0]], 1.);
            assert_eq!(
                op.opacity[op.order[1]],
                if op.order[1] == 1 { 0.25 } else { 0.75 }
            );
            if coverage.contains(&true) {
                assert!(coverage[op.order[1]]);
            }
        }
    }
}
