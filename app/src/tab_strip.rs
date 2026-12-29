//! A bounded window of real tabs. The active checkout stays on the edge
//! when the user browses farther away with a wheel. Resize and keyboard
//! switches reveal its contiguous neighbours again.
#[derive(Default)]
pub(crate) struct Strip {
    first: usize,
    slots: usize,
    wheel: f32,
}

impl Strip {
    pub(crate) fn reveal(&mut self, active: usize) {
        let lower = (active + 1).saturating_sub(self.slots.max(1));
        self.first = self.first.clamp(lower, active);
        self.wheel = 0.;
    }

    // Keep a moved background tab visible when the active checkout takes
    // one end of the window in visible(). Reserve that end for it.
    pub(super) fn reveal_move(&mut self, active: usize, moved: usize) {
        self.reveal(moved);
        if active < self.first && moved == self.first {
            self.first -= 1;
        } else if active >= self.first + self.slots && moved + 1 == self.first + self.slots {
            self.first += 1;
        }
    }

    pub(super) fn visible(
        &mut self,
        count: usize,
        active: usize,
        width: f32,
        compact: bool,
        overview: bool,
        writable: bool,
    ) -> Vec<usize> {
        // Reserve all always-visible commands and both outer margins. GPUI
        // shares the remaining space between the tab cells using flex.
        let commands = if compact { 330. } else { 457. }
            + if !writable {
                -80.
            } else if overview {
                90.
            } else {
                0.
            };
        let room = width - commands;
        let full = (room / 138.).floor().max(1.) as usize;
        let slots = if count > full {
            ((room - 148.) / 138.).floor().max(2.) as usize
        } else {
            full
        };
        if self.slots != slots {
            self.slots = slots;
            self.reveal(active);
        }
        self.first = self.first.min(count.saturating_sub(slots));
        let end = (self.first + slots).min(count);
        let mut indices = (self.first..end).collect::<Vec<_>>();
        if active < count && !indices.is_empty() {
            if active < self.first {
                indices[0] = active;
            } else if active >= end {
                *indices.last_mut().unwrap() = active;
            }
        }
        indices
    }

    pub(super) fn scroll(&mut self, delta: f32, count: usize) -> bool {
        if count <= self.slots {
            return false;
        }
        if self.wheel.signum() != delta.signum() {
            self.wheel = 0.;
        }
        self.wheel += delta;
        // Keep sub-notch trackpad motion. A small delta should not skip
        // several labels or schedule a redraw until it reaches a whole step.
        const STEP: f32 = 38.;
        let movement = (self.wheel / STEP) as isize;
        self.wheel %= STEP;
        let next = self
            .first
            .saturating_add_signed(-movement)
            .min(count - self.slots);
        if next == self.first {
            return false;
        }
        self.first = next;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::Strip;
    #[test]
    fn a_large_restored_session_always_shows_the_active_tab() {
        let mut strip = Strip::default();
        for n in [1, 4, 128, 4096] {
            for active in [0, n / 2, n - 1] {
                strip.reveal(active);
                for width in [1440., 850., 1090., 1120., 1920.] {
                    for overview in [true, false] {
                        for write in [true, false] {
                            let rows =
                                strip.visible(n, active, width, width < 1120., overview, write);
                            assert!(rows.contains(&active));
                            assert!(rows.len() <= 14);
                            assert!(rows.iter().all(|i| *i < n));
                            assert!(rows.windows(2).all(|pair| pair[0] < pair[1]));
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn moving_a_background_tab_never_hides_it_behind_the_active_slot() {
        for width in [850., 1080., 1440.] {
            for active in 0..20 {
                let mut strip = Strip::default();
                strip.visible(20, active, width, width < 1120., false, true);
                for moved in (0..20).chain((0..20).rev()) {
                    strip.reveal_move(active, moved);
                    let rows = strip.visible(20, active, width, width < 1120., false, true);
                    assert!(rows.contains(&active) && rows.contains(&moved));
                    assert!(rows.windows(2).all(|pair| pair[0] < pair[1]));
                }
            }
        }
    }

    #[test]
    fn wheel_retains_the_active_tab_and_switching_reveals_its_neighbours() {
        let mut strip = Strip::default();
        let shown =
            |strip: &mut Strip, active| strip.visible(256, active, 1440., false, false, true);
        let initial = shown(&mut strip, 0);
        assert!(!strip.scroll(-19., 256));
        assert!(strip.scroll(-19., 256));
        assert_ne!(shown(&mut strip, 0), initial);
        assert!(strip.scroll(-38_000., 256));
        let end = shown(&mut strip, 0);
        assert_eq!(end.first(), Some(&0));
        assert_eq!(end.last(), Some(&255));
        assert!(!strip.scroll(-38., 256));
        strip.reveal(127);
        let middle = shown(&mut strip, 127);
        assert!(middle.contains(&127));
        assert!(middle.windows(2).all(|pair| pair[0] + 1 == pair[1]));
        assert!(strip.visible(0, 0, 850., true, false, false).is_empty());
    }
}
