//! Rendering and pointer conversion use the same fraction of the track.
const MIN_FRACTION: f32 = 0.035;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Thumb {
    extent: f32,
    pub(super) length: f32,
}

impl Thumb {
    pub(super) fn new((extent, visible): (f32, f32)) -> Option<Self> {
        if extent <= 0. || visible <= 0. || !(extent + visible).is_finite() {
            return None;
        }
        let length = (visible / (visible + extent)).max(MIN_FRACTION);
        (length < 1.).then_some(Self { extent, length })
    }

    pub(super) fn left(self, offset: f32) -> f32 {
        (offset / self.extent).clamp(0., 1.) * (1. - self.length)
    }

    pub(super) fn press(self, left: f32, width: f32, x: f32, offset: f32) -> Option<Grip> {
        if width <= 0. || !(left + width).is_finite() || !x.is_finite() || !offset.is_finite() {
            return None;
        }
        let start = left + width * self.left(offset);
        let length = width * self.length;
        let travel = width * (1. - self.length);
        // On the thumb keep the exact source offset. Only an empty track
        // click centers the thumb under the pointer.
        let origin = if (start..=start + length).contains(&x) {
            offset.clamp(0., self.extent)
        } else {
            ((x - left - length / 2.) / travel).clamp(0., 1.) * self.extent
        };
        Some(Grip {
            thumb: self,
            left,
            right: left + width,
            travel,
            down: x,
            origin,
        })
    }
}

pub(super) struct Grip {
    pub(super) thumb: Thumb,
    left: f32,
    right: f32,
    travel: f32,
    down: f32,
    origin: f32,
}

impl Grip {
    pub(super) fn offset(&self, x: f32) -> f32 {
        // Always measure from the original press. Rounding many short
        // movements can otherwise accumulate into whole columns on long rows.
        if x == self.down || !x.is_finite() {
            self.origin
        } else if x <= self.left {
            0.
        } else if x >= self.right {
            self.thumb.extent
        } else {
            (self.origin + (x - self.down) / self.travel * self.thumb.extent)
                .clamp(0., self.thumb.extent)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_off_center_press_and_release_never_scrolls() {
        let thumb = Thumb::new((500., 500.)).unwrap();
        let grip = thumb.press(120., 800., 420., 0.).unwrap();
        assert_eq!(grip.offset(420.), 0.);
        assert_eq!(grip.offset(520.), 125.);
        assert_eq!(grip.offset(420.), 0.);
    }

    #[test]
    fn dragging_tracks_the_mouse_even_at_the_minimum_width() {
        for (extent, visible) in [(500., 500.), (200., 735.), (9_000_000., 64.)] {
            let thumb = Thumb::new((extent, visible)).unwrap();
            if extent > 1_000_000. {
                assert_eq!(thumb.length, MIN_FRACTION);
            }
            for width in [363.5, 790., 819.] {
                let left = 146.25;
                for fraction in [0., 0.34, 1.] {
                    let offset = extent * fraction;
                    let start = left + thumb.left(offset) * width;
                    for grab in [0.01, 0.5, 0.96] {
                        let down = start + grab * width * thumb.length;
                        let grip = thumb.press(left, width, down, offset).unwrap();
                        assert_eq!(grip.offset(down), offset);
                        let delta = if fraction == 1. { -13. } else { 13. };
                        let after = grip.offset(down + delta);
                        let moved = (thumb.left(after) - thumb.left(offset)) * width;
                        assert!((moved - delta).abs() < 0.001);
                        assert_eq!(grip.offset(left + width), extent);
                        assert_eq!(grip.offset(left), 0.);
                        assert_eq!(grip.offset(down), offset);
                    }
                }
            }
        }
    }

    #[test]
    fn empty_track_centers_and_clamps_at_both_ends() {
        let thumb = Thumb::new((1_000_000., 240.)).unwrap();
        let at = |x| thumb.press(70., 800., x, 0.).unwrap().offset(x);
        assert!((at(470.) - 500_000.).abs() < 0.1);
        assert_eq!(at(869.), 1_000_000.);
        assert_eq!(
            thumb.press(70., 800., 71., 1_000_000.).unwrap().offset(71.),
            0.
        );
        assert!(thumb.press(0., 0., 10., 1.).is_none());
        assert!(Thumb::new((0., 100.)).is_none());
        assert!(Thumb::new((100., f32::NAN)).is_none());
    }
}
