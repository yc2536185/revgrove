//! One camera for both versions. The clipping mask moves independently of the
//! source rectangle, so moving the split never resamples or stretches a side.
use super::*;
use geometry::{Pair, Transform};
use std::{cell::Cell, rc::Rc};

#[path = "composite.rs"]
mod composite;

const GRIP: f32 = 10.;

fn board_pitch([width, height]: Pair) -> f32 {
    14f32.max(width / 96.).max(height / 72.)
}

fn board_colors(dark: bool) -> [u32; 2] {
    if dark {
        [0x222933, 0x303946]
    } else {
        [0xe1e4e8, 0xffffff]
    }
}

#[derive(Clone, Copy)]
struct Pane {
    bounds: Bounds<Pixels>,
    view: Viewport,
}

impl Pane {
    fn new(bounds: Bounds<Pixels>, plane: Dimensions, dpi: f32) -> Self {
        let area = [bounds.size.width.into(), bounds.size.height.into()];
        Self {
            bounds,
            view: Viewport { plane, area, dpi },
        }
    }
    fn at(self, position: Point<Pixels>) -> Pair {
        [
            (position.x - self.bounds.left()).into(),
            (position.y - self.bounds.top()).into(),
        ]
    }
}

#[derive(Clone, Copy)]
pub(super) enum Drag {
    Pan { from: Point<Pixels>, pan: Pair },
    Divider { offset: f32 },
}

impl ViewState {
    fn begin(&self, pane: Pane, position: Point<Pixels>) -> Drag {
        let offset = pane.at(position)[0] - pane.view.area[0] * self.divider;
        if self.mode == View::Split && offset.abs() <= GRIP {
            Drag::Divider { offset }
        } else {
            Drag::Pan {
                from: position,
                pan: self.camera.pan,
            }
        }
    }

    fn movement(&mut self, pane: Pane, position: Point<Pixels>, drag: Drag) {
        match drag {
            Drag::Pan { from, pan } => pane.view.drag(
                &mut self.camera,
                pan,
                [(position.x - from.x).into(), (position.y - from.y).into()],
            ),
            Drag::Divider { offset } => {
                let width = pane.view.area[0].max(1.);
                let edge = (GRIP / width).min(0.5);
                self.divider = ((pane.at(position)[0] - offset) / width).clamp(edge, 1. - edge);
            }
        }
    }
}

fn checkerboard(bounds: Bounds<Pixels>, color: u32, window: &mut Window) {
    let width = f32::from(bounds.size.width);
    let height = f32::from(bounds.size.height);
    // Cap the number of quads even on very large or ultra-wide desktops.
    let tile = board_pitch([width, height]);
    for i in 0..(width / tile).ceil() as usize {
        for j in (i % 2..(height / tile).ceil() as usize).step_by(2) {
            let (x, y) = (i as f32 * tile, j as f32 * tile);
            let area = Bounds::new(
                bounds.origin + point(px(x), px(y)),
                size(px(tile.min(width - x)), px(tile.min(height - y))),
            );
            window.paint_quad(fill(area, rgb(color)));
        }
    }
}

fn projection(pane: Pane, frame: Transform, dims: Dimensions) -> Option<Bounds<Pixels>> {
    if frame
        .visible(pane.view.area, dims)
        .iter()
        .any(|(a, b)| a >= b)
    {
        return None;
    }
    Some(Bounds::new(
        pane.bounds.origin + point(px(frame.origin[0]), px(frame.origin[1])),
        size(
            px(dims.0 as f32 * frame.step),
            px(dims.1 as f32 * frame.step),
        ),
    ))
}

impl ImageDiff {
    fn picture(&self, tile: &Tile, dims: Dimensions, clip: [f32; 2], opacity: f32) -> Div {
        let camera = self.state.camera;
        let plane = self.plane();
        let image = tile.image.clone();
        let layer = canvas(
            |_, _, _| (),
            move |bounds, _, w, _| {
                let pane = Pane::new(bounds, plane, w.scale_factor());
                let Some(frame) = pane.view.layout(camera) else {
                    return;
                };
                let Some(rect) = projection(pane, frame, dims) else {
                    return;
                };
                let mask = ContentMask {
                    bounds: Bounds::new(
                        point(bounds.left() + bounds.size.width * clip[0], bounds.top()),
                        size(bounds.size.width * (clip[1] - clip[0]), bounds.size.height),
                    ),
                };
                w.with_content_mask(Some(mask), |w| {
                    // Use the full source rectangle even at the edge of the viewport.
                    // Clipping the sprite itself rounds UVs to whole source pixels.
                    if w.paint_image(rect, rect, Default::default(), image, 0, false)
                        .is_err()
                    {
                        w.paint_quad(fill(bounds, rgba(0xb91c1c55)));
                    }
                });
            },
        );
        div()
            .absolute()
            .inset_0()
            .size_full()
            .opacity(opacity)
            .child(layer.size_full())
    }

    fn layer(&self, mut surface: Stateful<Div>, side: usize) -> Stateful<Div> {
        if self.state.mode == View::Difference {
            if let Some(delta) = &self.delta {
                surface = surface.child(self.picture(&delta.tile, self.plane(), [0., 1.], 1.));
            }
            return surface;
        }
        let layers = self.blend_layers();
        let files = self.sides();
        for index in layers.order {
            let file = files[index];
            let opacity = layers.opacity[index];
            if side != index && side != 2 {
                continue;
            }
            if opacity == 0. {
                continue;
            }
            let Some(FileView {
                tile: Some(tile),
                dimensions: Some(size),
                ..
            }) = file
            else {
                continue;
            };
            let mut clip = [0., 1.];
            if self.state.mode == View::Split {
                clip[1 - index] = self.state.divider;
            }
            surface = surface.child(if layers.flatten_new && index == 1 {
                self.covered_picture(tile, *size, opacity)
            } else {
                self.picture(tile, *size, clip, opacity)
            });
            if self.state.mode == View::Overlay {
                // Qualify the layers actually in the scene, separately from
                // the percentage shown on the slider.
                let id = if index == 0 {
                    "media-overlay-old"
                } else {
                    "media-overlay-new"
                };
                surface = crate::probe::instrument(surface, &id.into());
            }
        }
        surface
    }

    fn hover_pixel(&mut self, pane: Pane, pos: Point<Pixels>) -> bool {
        let next = pane
            .view
            .layout(self.state.camera)
            .and_then(|f| f.pixel(pane.at(pos), pane.view.plane))
            .filter(|&(x, y)| {
                self.sides()
                    .into_iter()
                    .flatten()
                    .any(|file| file.dimensions.is_some_and(|(w, h)| x < w && y < h))
            });
        let changed = self.sample != next;
        self.sample = next;
        changed
    }

    pub(super) fn surface(&self, side: usize, p: Colors, cx: &Context<Shell>) -> Stateful<Div> {
        let [a, b] = board_colors(self.state.dark);
        let plane = self.plane();
        let location = Rc::new(Cell::new(None::<Pane>));
        let painted = location.clone();
        let viewport = self.viewport.clone();
        let primary = side != 1
            || self.state.mode != View::Both
            || self.old.as_ref().is_none_or(|f| f.tile.is_none());
        let entity = cx.entity_id();
        let grid = canvas(
            move |bounds, w, _| {
                let pane = Pane::new(bounds, plane, w.scale_factor());
                painted.set(Some(pane));
                if primary && pane.view.valid() {
                    let mut slot = viewport.lock().unwrap_or_else(|e| e.into_inner());
                    if *slot != Some(pane.view) {
                        *slot = Some(pane.view);
                        w.on_next_frame(move |_, cx| cx.notify(entity));
                    }
                }
            },
            move |bounds, _, w, _| checkerboard(bounds, b, w),
        )
        .absolute()
        .inset_0()
        .size_full();

        let down = location.clone();
        let wheel = location.clone();
        let id: ElementId = ("media-canvas", side).into();
        let cursor = match self.drag {
            Some(Drag::Pan { .. }) => CursorStyle::ClosedHand,
            Some(Drag::Divider { .. }) => CursorStyle::ResizeColumn,
            None => CursorStyle::OpenHand,
        };
        let surface = crate::probe::instrument(div().id(id.clone()), &id)
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .bg(rgb(a))
            .cursor(cursor)
            .child(grid)
            .on_scroll(cx.listener(move |s, e: &ScrollEvent, _, cx| {
                let (Some(media), Some(pane)) = (active(s), wheel.get()) else {
                    return;
                };
                let amount = f32::from(e.delta.pixel_delta(px(24.)).y);
                if amount == 0. {
                    return;
                }
                let factor = 1.25f32.powf((amount / 72.).clamp(-4., 4.));
                pane.view
                    .focus(&mut media.state.camera, pane.at(e.position), factor);
                media.keep_content_visible(pane.view);
                media.drag = None;
                media.hover_pixel(pane, e.position);
                let zoom = media.zoom_text();
                trace(s.startup, &format!("media-wheel zoom={zoom}"));
                cx.stop_propagation();
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                    let (Some(media), Some(pane)) = (active(s), down.get()) else {
                        return;
                    };
                    if e.click_count == 2 {
                        media.state.camera = if media.state.camera.zoom == Some(1.) {
                            Camera::default()
                        } else {
                            media.native_camera()
                        };
                        media.drag = None;
                    } else {
                        media.drag = Some(media.state.begin(pane, e.position));
                    }
                    media.hover_pixel(pane, e.position);
                    s.focus.focus(w, cx);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(move |s, e: &MouseMoveEvent, _, cx| {
                let startup = s.startup;
                let (Some(media), Some(pane)) = (active(s), location.get()) else {
                    return;
                };
                if !e.dragging() {
                    media.drag = None;
                }
                if let Some(drag) = media.drag {
                    media.state.movement(pane, e.position, drag);
                }
                let changed = media.hover_pixel(pane, e.position);
                if changed
                    && std::env::var_os("REVGROVE_TIMINGS").is_some()
                    && let Some((x, y)) = media.sample
                    && let Some(detail) = media.sample_detail((x, y))
                {
                    trace(startup, &format!("media-aggregate sample={x},{y} {detail}"));
                }
                if changed || media.drag.is_some() {
                    cx.notify();
                }
            }))
            .on_hover(cx.listener(|s, over: &bool, _, cx| {
                if !over
                    && let Some(media) = active(s)
                    && media.sample.take().is_some()
                {
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(end_drag))
            .on_mouse_up_out(MouseButton::Left, cx.listener(end_drag));
        let mut surface = self.layer(surface, side);
        if self.state.mode == View::Split {
            let handle =
                crate::probe::instrument(col().id("media-divider"), &"media-divider".into())
                    .absolute()
                    .left(relative(self.state.divider))
                    .ml(px(-GRIP))
                    .top_0()
                    .w(px(2. * GRIP))
                    .h_full()
                    .items_center()
                    .cursor_col_resize()
                    .child(div().flex_1().w(px(2.)).bg(rgb(p.accent)))
                    .child(
                        row()
                            .w(px(2. * GRIP))
                            .h(px(32.))
                            .justify_center()
                            .text_size(px(13.))
                            .rounded_md()
                            .bg(rgb(p.primary))
                            .text_color(rgb(0xffffff))
                            .child("↔"),
                    )
                    .child(div().flex_1().w(px(2.)).bg(rgb(p.accent)));
            surface = surface.child(handle);
        }
        surface
    }
}

fn active(s: &mut Shell) -> Option<&mut ImageDiff> {
    s.tabs.get_mut(s.active)?.media.as_deref_mut()
}

fn end_drag(s: &mut Shell, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Shell>) {
    if let Some(media) = active(s)
        && let Some(drag) = media.drag.take()
    {
        let state = media.state;
        match drag {
            Drag::Divider { .. } => trace(
                s.startup,
                &format!("media-divider ratio={:.3}", state.divider),
            ),
            Drag::Pan { .. } => trace(
                s.startup,
                &format!(
                    "media-pan x={:.2} y={:.2}",
                    state.camera.pan[0], state.camera.pan[1]
                ),
            ),
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{Camera, Drag, GRIP, Pane, View, ViewState, projection};
    use gpui::{Bounds, point, px, size};

    fn scene() -> (Pane, ViewState) {
        let bounds = Bounds::new(point(px(230.), px(120.)), size(px(640.), px(360.)));
        (
            Pane::new(bounds, (360, 225), 1.5),
            ViewState {
                mode: View::Split,
                alpha: 0.5,
                dark: true,
                camera: Camera {
                    zoom: Some(1.),
                    ..Default::default()
                },
                divider: 0.5,
            },
        )
    }

    #[test]
    fn split_drag_preserves_source_rectangles_and_does_not_jump_on_grab() {
        let (pane, mut state) = scene();
        let start = pane.bounds.center() + point(px(8.), px(12.));
        let drag = state.begin(pane, start);
        assert!(matches!(drag, Drag::Divider { .. }));
        state.movement(pane, start + point(px(80.), px(70.)), drag);
        assert_eq!(state.divider, 0.625);
        assert_eq!(state.camera.pan, [0.; 2]);
        state.movement(pane, point(px(-10.), px(0.)), drag);
        assert_eq!(state.divider * 640., GRIP);
        state.movement(pane, point(px(2222.), px(0.)), drag);
        assert_eq!((1. - state.divider) * 640., GRIP);
        let drag = state.begin(pane, start);
        assert!(matches!(drag, Drag::Pan { .. }));
        state.movement(pane, start + point(px(40.), px(-10.)), drag);
        assert_eq!(state.camera.pan, [60., -15.]);
    }

    #[test]
    fn native_rectangles_keep_their_own_size_and_the_same_top_left() {
        let (pane, state) = scene();
        let mut frame = pane.view.layout(state.camera).unwrap();
        let old = projection(pane, frame, (300, 225)).unwrap();
        let new = projection(pane, frame, (360, 180)).unwrap();
        assert_eq!(old.origin, new.origin);
        assert_eq!(old.size, size(px(200.), px(150.)));
        assert_eq!(new.size, size(px(240.), px(120.)));
        frame.origin[0] = -210.;
        assert!(projection(pane, frame, (300, 225)).is_none());
        assert!(projection(pane, frame, (360, 180)).is_some());
    }
}
