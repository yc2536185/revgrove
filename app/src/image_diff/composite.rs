//! Cross-fade the two displayed versions. When neither original sprite is
//! an opaque cover, the new endpoint must include the checkerboard. Resolve
//! only the visible part once per camera, not per slider movement.
use super::{super::*, Pane, Transform, board_colors, board_pitch};
use std::sync::Weak;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Plan {
    // All coordinates below are physical pixels. This mirrors GPUI's
    // independent near- and far-edge rounding of each complete sprite.
    start: [i32; 2],
    extent: [u32; 2],
    output: [u32; 2],
    sprite: [i32; 2],
    span: [u32; 2],
    source: [u32; 2],
    board: [f32; 2],
    pitch: f32,
    dark: bool,
}

fn snapped(p: f32) -> i32 {
    (p.abs() - 0.5).ceil().copysign(p) as i32
}

impl Plan {
    fn new(pane: Pane, frame: Transform, dims: Dimensions, dark: bool) -> Option<Self> {
        let view = pane.view;
        let pos = [f32::from(pane.bounds.left()), f32::from(pane.bounds.top())];
        let board = pos.map(|v| v * view.dpi);
        let source = [dims.0, dims.1];
        let plane = [view.plane.0, view.plane.1];
        let mut start = [0; 2];
        let mut sprite = [0; 2];
        let mut extent = [0; 2];
        let mut span = [0; 2];
        for i in 0..2 {
            let anchor = pos[i] + frame.origin[i];
            sprite[i] = snapped(anchor * view.dpi);
            let edge = |n| snapped((anchor + n as f32 * frame.step) * view.dpi);
            span[i] = edge(source[i]).saturating_sub(sprite[i]).max(0) as u32;
            start[i] = snapped(board[i]).max(sprite[i]);
            let end = edge(plane[i]).min(snapped((pos[i] + view.area[i]) * view.dpi));
            if end <= start[i] || source[i] == 0 {
                return None;
            }
            extent[i] = (end - start[i]) as u32;
        }
        // The bound applies to the single visible intermediate, independent
        // of the two original buffers and their potentially huge union.
        let mut output = extent;
        while output[0].max(output[1]) > MAX_EDGE
            || u64::from(output[0]) * u64::from(output[1]) > MAX_PIXELS
        {
            output = output.map(|x| x.div_ceil(2));
        }
        Some(Self {
            start,
            extent,
            output,
            sprite,
            span,
            source,
            board,
            pitch: board_pitch(view.area) * view.dpi,
            dark,
        })
    }

    fn bounds(self, dpi: f32) -> Bounds<Pixels> {
        Bounds::new(
            point(
                px(self.start[0] as f32 / dpi),
                px(self.start[1] as f32 / dpi),
            ),
            size(
                px(self.extent[0] as f32 / dpi),
                px(self.extent[1] as f32 / dpi),
            ),
        )
    }

    fn axis(self, axis: usize, i: u32) -> (bool, Option<Tap>) {
        let center = self.start[axis] as f32
            + (i as f32 + 0.5) * self.extent[axis] as f32 / self.output[axis] as f32;
        let even = (((center - self.board[axis]) / self.pitch).floor() as i32) & 1 == 0;
        let offset = center - self.sprite[axis] as f32;
        let span = self.span[axis] as f32;
        let sample = (offset >= 0. && offset < span).then(|| {
            let length = self.source[axis];
            let raw = (offset * (length as f32 / span) - 0.5).clamp(0., (length - 1) as f32);
            let lo = raw as usize;
            Tap {
                lo,
                hi: (lo + 1).min(length as usize - 1),
                mix: ((raw - lo as f32) * 256.).round() as u32,
            }
        });
        (even, sample)
    }

    fn render(self, data: &[u8], stop: &CancelToken) -> Option<Arc<RenderImage>> {
        let [cols, rows] = self.output;
        if stop.is_cancelled()
            || data.len() != self.source[0] as usize * self.source[1] as usize * 4
        {
            return None;
        }
        let grid = board_colors(self.dark).map(|v| [v as u8, (v >> 8) as u8, (v >> 16) as u8, 255]);
        let xs = (0..cols).map(|i| self.axis(0, i)).collect::<Vec<_>>();
        let mut buf = RgbaImage::new(cols, rows);
        for (y, row) in buf.as_mut().chunks_exact_mut(cols as usize * 4).enumerate() {
            if stop.is_cancelled() {
                return None;
            }
            let (even_y, ty) = self.axis(1, y as u32);
            for (pixel, &(even_x, tx)) in row.as_chunks_mut::<4>().0.iter_mut().zip(&xs) {
                let board = grid[usize::from(even_x == even_y)];
                let result = match (tx, ty) {
                    (Some(x), Some(y)) => over(linear(data, self.source[0] as usize, x, y), board),
                    _ => board,
                };
                *pixel = result;
            }
        }
        Some(Arc::new(RenderImage::new(vec![Frame::new(buf)])))
    }
}

#[derive(Clone, Copy)]
struct Tap {
    lo: usize,
    hi: usize,
    mix: u32,
}

// D3D uses linear sampling on straight-alpha BGRA. Interpolate in the
// original byte space before compositing against the displayed backdrop.
fn linear(data: &[u8], stride: usize, x: Tap, y: Tap) -> [u8; 4] {
    let at = |x, y| -> [u8; 4] {
        let i: usize = (y * stride + x) * 4;
        data[i..i + 4].try_into().unwrap()
    };
    let a = at(x.lo, y.lo);
    if x.mix == 0 && y.mix == 0 {
        return a;
    }
    let (b, c, d) = (at(x.hi, y.lo), at(x.lo, y.hi), at(x.hi, y.hi));
    let mix = |l, r, f| u32::from(l) * (256 - f) + u32::from(r) * f;
    std::array::from_fn(|i| {
        let top = mix(a[i], b[i], x.mix);
        let bottom = mix(c[i], d[i], x.mix);
        ((top * (256 - y.mix) + bottom * y.mix + 32768) >> 16) as u8
    })
}

fn over(fg: [u8; 4], bg: [u8; 4]) -> [u8; 4] {
    let a = u32::from(fg[3]);
    if a == 255 {
        return fg;
    }
    if a == 0 {
        return bg;
    }
    let channel =
        |i: usize| ((u32::from(fg[i]) * a + u32::from(bg[i]) * (255 - a) + 127) / 255) as u8;
    [channel(0), channel(1), channel(2), 255]
}

// GPUI holds this state only for consecutive frames of the overlay.
// Keep no compositor surface on an inactive tab, in the Git worker's
// decode budget or in the session. Percentage is deliberately not a key.
#[derive(Default)]
struct Cache {
    plan: Option<Plan>,
    source: Weak<RenderImage>,
    ready: Option<Arc<RenderImage>>,
    work: Option<Task<()>>,
    cancel: Option<CancelToken>,
    trace: Option<[i32; 4]>,
}

impl Drop for Cache {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel()
        }
    }
}

impl Cache {
    fn request(
        &mut self,
        plan: Plan,
        source: &Arc<RenderImage>,
        cx: &mut Context<Self>,
    ) -> Option<Arc<RenderImage>> {
        if self.plan == Some(plan) && std::ptr::eq(self.source.as_ptr(), source.as_ref()) {
            return self.ready.clone();
        }
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel()
        }
        self.work = None;
        self.ready = None;
        self.trace = None;
        self.plan = Some(plan);
        self.source = Arc::downgrade(source);
        let cancel = CancelToken::new();
        let [w, h] = plan.output;
        if w * h <= 128 * 1024 {
            self.ready = plan.render(source.as_bytes(0)?, &cancel);
            return self.ready.clone();
        }
        self.trace = crate::probe::overlay_request(plan.dark, plan.output);
        self.cancel = Some(cancel.clone());
        let image = source.clone();
        let work = cx.background_spawn(async move {
            let result = plan.render(image.as_bytes(0)?, &cancel)?;
            (!cancel.is_cancelled()).then_some((result, cancel))
        });
        self.work = Some(cx.spawn(async move |cache, cx| {
            let Some((result, token)) = work.await else {
                return;
            };
            let _ = cache.update(cx, move |state, cx| {
                if !token.is_cancelled() && state.plan == Some(plan) {
                    state.ready = Some(result);
                    cx.notify();
                }
            });
        }));
        None
    }
}

impl ImageDiff {
    pub(super) fn covered_picture(&self, tile: &Tile, dims: Dimensions, weight: f32) -> Div {
        let state = self.state;
        let plane = self.plane();
        let image = tile.image.clone();
        let layer = canvas(
            move |bounds, w, cx| {
                let dpi = w.scale_factor();
                let pane = Pane::new(bounds, plane, dpi);
                let frame = pane.view.layout(state.camera)?;
                let plan = Plan::new(pane, frame, dims, state.dark)?;
                let cache = w.use_keyed_state("media-composite-cache", cx, |_, _| Cache::default());
                let (prepared, trace) = cache.update(cx, |state, cx| {
                    (state.request(plan, &image, cx), state.trace)
                });
                Some((plan.bounds(dpi), prepared, trace))
            },
            move |bounds, prepared, w, _| {
                let Some((rect, sprite, trace)) = prepared else {
                    return;
                };
                if let Some(sprite) = sprite {
                    if w.paint_image(rect, rect, Default::default(), sprite, 0, false)
                        .is_ok()
                    {
                        crate::probe::overlay_state(bounds, true, trace);
                    } else {
                        w.paint_quad(fill(bounds, rgba(0xb91c1c55)));
                    }
                } else {
                    // Never draw a previous camera or a previous file over
                    // this one while a large viewport is being recomputed.
                    crate::probe::overlay_state(bounds, false, trace);
                    let bar = Bounds::new(bounds.origin, size(bounds.size.width, px(3.)));
                    w.paint_quad(fill(bar, rgb(0x59a7ff)));
                }
            },
        );
        div()
            .absolute()
            .inset_0()
            .size_full()
            .opacity(weight)
            .child(layer.size_full())
    }
}

#[cfg(test)]
mod tests {
    use super::{CancelToken, MAX_EDGE, MAX_PIXELS, Pane, Plan, Transform, linear, over, snapped};
    use gpui::{Bounds, point, px, size};

    fn view(w: u32, h: u32, scale: f32) -> Pane {
        let rect = Bounds::new(
            point(px(0.), px(0.)),
            size(px(w as f32 / scale), px(h as f32 / scale)),
        );
        Pane::new(rect, (w, h), scale)
    }

    #[test]
    fn includes_holes_and_absent_edges_on_both_checkerboards() {
        let pane = view(4, 2, 1.);
        let frame = Transform {
            origin: [0., 0.],
            step: 1.,
            zoom: 1.,
        };
        let data = [30, 60, 90, 255, 240, 40, 20, 0, 20, 40, 80, 128];
        for (dark, board) in [(true, [70, 57, 48, 255]), (false, [255, 255, 255, 255])] {
            let plan = Plan::new(pane, frame, (3, 1), dark).unwrap();
            let image = plan.render(&data, &CancelToken::new()).unwrap();
            let pixels = image.as_bytes(0).unwrap().as_chunks::<4>().0;
            assert_eq!(pixels.len(), 8);
            assert_eq!(pixels[0], [30, 60, 90, 255]);
            assert_eq!(pixels[1], board);
            assert_eq!(pixels[2], over([20, 40, 80, 128], board));
            assert!(pixels[3..].iter().all(|p| *p == board));
        }
        assert_eq!(
            over([20, 40, 80, 128], [70, 57, 48, 255]),
            [45, 48, 64, 255]
        );
    }

    #[test]
    fn linear_scale_and_native_pan_sample_the_same_display_coordinates() {
        let bytes = [0, 0, 0, 0, 80, 40, 120, 240];
        let frame = Transform {
            origin: [0., 0.],
            step: 2.,
            zoom: 2.,
        };
        let plan = Plan::new(view(4, 2, 1.), frame, (2, 1), true).unwrap();
        for (i, expected) in [
            [0, 0, 0, 0],
            [20, 10, 30, 60],
            [60, 30, 90, 180],
            [80, 40, 120, 240],
        ]
        .into_iter()
        .enumerate()
        {
            let x = plan.axis(0, i as u32).1.unwrap();
            let y = plan.axis(1, 0).1.unwrap();
            assert_eq!(linear(&bytes, 2, x, y), expected);
        }
        for scale in [1., 1.25, 1.5, 2.] {
            let pane = view(250, 80, scale);
            let frame = Transform {
                origin: [-1. / scale, 0.],
                step: 1. / scale,
                zoom: 1.,
            };
            let p = Plan::new(pane, frame, (2, 1), true).unwrap();
            let x = p.axis(0, 0).1.unwrap();
            assert_eq!((x.lo, x.mix), (1, 0));
            assert!(p.axis(0, 1).1.is_none());
            assert!(p.axis(0, 0).0);
            assert!(!p.axis(0, (14. * scale).round() as u32).0);
        }
        assert_eq!((snapped(-1.5), snapped(1.5)), (-1, 1));
    }

    #[test]
    fn clips_large_crossed_planes_to_the_window_and_honours_cancellation() {
        let mut pane = view(640, 480, 1.);
        pane.view.plane = (8192, 8192);
        let frame = Transform {
            origin: [-1024., -2048.],
            step: 1.,
            zoom: 1.,
        };
        let p = Plan::new(pane, frame, (16, 8192), true).unwrap();
        assert_eq!(p.output, [640, 480]);
        let cancel = CancelToken::new();
        cancel.cancel();
        assert!(p.render(&vec![0; 16 * 8192 * 4], &cancel).is_none());
        assert!(p.render(&[], &CancelToken::new()).is_none());
        let p = Plan::new(view(16384, 16384, 1.), frame, (16, 8192), true).unwrap();
        assert!(p.output[0] <= MAX_EDGE && p.output[1] <= MAX_EDGE);
        assert!(u64::from(p.output[0]) * u64::from(p.output[1]) <= MAX_PIXELS);
        assert!(
            Plan::new(
                pane,
                Transform {
                    origin: [641., 0.],
                    ..frame
                },
                (8, 8),
                true
            )
            .is_none()
        );
    }
}
