//! Source coordinates are in original image pixels, even when a difference
//! mask is reduced. The two sides have one origin and the same pixel scale.

pub(crate) type Dimensions = (u32, u32);
pub(crate) type Pair = [f32; 2];

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Camera {
    /// Device pixels per source pixel. None fits the viewport.
    pub zoom: Option<f32>,
    /// Displacement of the image centre measured in source pixels.
    pub pan: Pair,
}

impl Camera {
    /// A wide-vs-tall union may have an empty centre. Anchor the initial
    /// native view to an actual source pixel on each axis, retaining the
    /// existing centre for similarly sized images.
    pub(super) fn native((w, h): Dimensions, (both_w, both_h): Dimensions) -> Self {
        let axis = |extent: u32, common: u32| {
            if common > 0 && common <= extent / 2 {
                (extent - common) as f32 * 0.5
            } else {
                0.
            }
        };
        Self {
            zoom: Some(1.),
            pan: [axis(w, both_w), axis(h, both_h)],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Viewport {
    pub plane: Dimensions,
    pub area: Pair,
    pub dpi: f32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Transform {
    pub origin: Pair,
    pub step: f32,
    pub zoom: f32,
}

impl Viewport {
    pub fn valid(&self) -> bool {
        self.plane.0 > 0
            && self.plane.1 > 0
            && self.dpi.is_finite()
            && self.dpi > 0.
            && self.area.iter().all(|v| v.is_finite() && *v > 0.)
    }
    fn extent(&self) -> Pair {
        [self.plane.0 as f32, self.plane.1 as f32]
    }
    fn fit(&self) -> f32 {
        let [w, h] = self.extent();
        ((self.area[0] - 24.).max(1.) / w).min((self.area[1] - 24.).max(1.) / h) * self.dpi
    }

    fn limit(&self, pan: Pair, step: f32) -> Pair {
        let extent = self.extent();
        std::array::from_fn(|i| {
            let span = extent[i] * step;
            let keep = (self.area[i] * 0.5).min(span * 0.5).min(16.);
            let far = ((self.area[i] + span) * 0.5 - keep).max(0.) / step;
            if pan[i].is_finite() {
                pan[i].clamp(-far, far)
            } else {
                0.
            }
        })
    }

    pub fn layout(&self, camera: Camera) -> Option<Transform> {
        if !self.valid() {
            return None;
        }
        let zoom = camera
            .zoom
            .filter(|v| v.is_finite())
            .unwrap_or_else(|| self.fit().min(16.))
            .clamp(1. / 8192., 64.);
        let step = zoom / self.dpi;
        let pan = self.limit(camera.pan, step);
        let dims = self.extent();
        let origin = std::array::from_fn(|i| {
            let offset = 0.5 * (self.area[i] - dims[i] * step) + pan[i] * step;
            (offset * self.dpi).round() / self.dpi
        });
        Some(Transform { origin, step, zoom })
    }
    pub fn focus(&self, camera: &mut Camera, at: Pair, factor: f32) {
        let Some(old) = self.layout(*camera) else {
            return;
        };
        if !factor.is_finite() || factor <= 0. {
            return;
        }
        let zoom = (old.zoom * factor).clamp((self.fit() * 0.125).clamp(1. / 8192., 0.125), 64.);
        if zoom == old.zoom {
            return;
        }
        let step = zoom / self.dpi;
        let dims = self.extent();
        let pan = std::array::from_fn(|i| {
            let pixel = (at[i] - old.origin[i]) / old.step;
            (at[i] - self.area[i] * 0.5) / step + dims[i] * 0.5 - pixel
        });
        camera.zoom = Some(zoom);
        camera.pan = self.limit(pan, step);
    }
    pub fn drag(&self, camera: &mut Camera, pan: Pair, delta: Pair) {
        let Some(frame) = self.layout(*camera) else {
            return;
        };
        let from = self.limit(pan, frame.step);
        let next = std::array::from_fn(|i| from[i] + delta[i] / frame.step);
        camera.pan = self.limit(next, frame.step);
    }
}

impl Transform {
    pub fn pixel(&self, at: Pair, dims: Dimensions) -> Option<(u32, u32)> {
        let [x, y] = std::array::from_fn(|i| ((at[i] - self.origin[i]) / self.step).floor());
        (x >= 0. && y >= 0. && x < dims.0 as f32 && y < dims.1 as f32)
            .then_some((x as u32, y as u32))
    }
    pub fn visible(&self, area: Pair, dims: Dimensions) -> [(u32, u32); 2] {
        let extent = [dims.0, dims.1];
        std::array::from_fn(|i| {
            let first = (-self.origin[i] / self.step).floor() as u32;
            let last = ((area[i] - self.origin[i]) / self.step).ceil() as u32;
            (first.min(extent[i]), last.min(extent[i]))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_extreme_union_starts_on_both_sources_at_high_dpi() {
        for dpi in [1., 1.25, 1.5, 2.] {
            let viewport = Viewport {
                plane: (4096, 4096),
                area: [800., 600.],
                dpi,
            };
            let camera = Camera::native(viewport.plane, (64, 64));
            let frame = viewport.layout(camera).unwrap();
            for side in [(4096, 64), (64, 4096)] {
                let (x, y) = frame.pixel([400., 300.], side).unwrap();
                assert!((31..=32).contains(&x) && (31..=32).contains(&y));
                assert!(
                    frame
                        .visible(viewport.area, side)
                        .iter()
                        .all(|(start, end)| start < end)
                );
            }
            assert_eq!(Camera::native((400, 200), (320, 160)).pan, [0., 0.]);
        }
    }
    #[test]
    fn native_pixel_position_is_snapped_and_centered_at_each_display_scale() {
        for dpi in [1., 1.25, 1.5, 2.] {
            let view = Viewport {
                plane: (401, 256),
                area: [803., 543.],
                dpi,
            };
            let frame = view
                .layout(Camera {
                    zoom: Some(1.),
                    ..Default::default()
                })
                .unwrap();
            assert_eq!(frame.step * dpi, 1.);
            for (axis, dim) in [401., 256.].into_iter().enumerate() {
                let p = frame.origin[axis] * dpi;
                assert_eq!(p.round(), p);
                assert!((2. * p + dim - view.area[axis] * dpi).abs() <= 1.);
            }
            assert_eq!(frame.pixel(frame.origin, (401, 256)), Some((0, 0)));
            assert_eq!(frame.pixel([-1., -1.], (401, 256)), None);
        }
    }
    #[test]
    fn wheel_preserves_the_focused_pixel_and_drag_limits_keep_the_scene_accessible() {
        let view = Viewport {
            plane: (1600, 800),
            area: [800., 480.],
            dpi: 1.25,
        };
        let mut camera = Camera::default();
        let mouse = [217.25, 144.75];
        let before = view.layout(camera).unwrap();
        view.focus(&mut camera, mouse, 2.);
        let after = view.layout(camera).unwrap();
        for (i, v) in mouse.iter().enumerate() {
            let expected = (v - before.origin[i]) / before.step;
            let boundary = after.origin[i] + expected * after.step;
            assert!((boundary - v).abs() * view.dpi <= 0.501);
        }
        view.drag(&mut camera, [0., 0.], [1e6, -1e6]);
        let frame = view.layout(camera).unwrap();
        let visible = frame.visible(view.area, view.plane);
        assert!(visible.iter().all(|(a, b)| b > a));
        let first = frame.origin;
        view.drag(&mut camera, [0., 0.], [-1e6, 1e6]);
        let frame = view.layout(camera).unwrap();
        assert!(first[0] > frame.origin[0] && first[1] < frame.origin[1]);
        assert!(
            frame
                .visible(view.area, view.plane)
                .iter()
                .all(|(a, b)| b > a)
        );
    }
    #[test]
    fn empty_or_hidden_panes_never_emit_invalid_geometry() {
        let pane = Viewport {
            plane: (0, 1),
            area: [5., 40.],
            dpi: 1.,
        };
        assert!(pane.layout(Camera::default()).is_none());
        let tiny = Viewport {
            plane: (8192, 1),
            area: [1., 1.],
            dpi: 1.,
        };
        assert!(tiny.layout(Camera::default()).unwrap().step > 0.);
        let hidden = Viewport {
            area: [100., 0.],
            ..tiny
        };
        assert!(!hidden.valid());
    }
}
