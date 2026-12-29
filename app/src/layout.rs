//! Compute temporary pane sizes without changing the persisted user values.
//! A restored narrow window must still have space for the Git action bar and
//! both sides of a diff. Widths here are GPUI logical pixels, not device pixels.
use crate::Settings;

pub const DIVIDER: f32 = 4.;
pub const TOP: f32 = 86.;
const TIMELINE_MIN: f32 = 444.;
const DETAIL_MIN: f32 = 656.;
#[derive(Default, Clone, Copy)]
pub struct Panels {
    pub sidebar: f32,
    pub files: f32,
    /// Width available to the commit detail header and file/reader pair.
    pub history: f32,
    pub timeline: Option<f32>,
    pub reader: f32,
    pub top: f32,
}
impl Panels {
    pub fn resolve(width: f32, height: f32, settings: &Settings, focus: bool) -> Self {
        let has_side = !focus && !settings.collapse_sidebar;
        let has_files = !focus && !settings.collapse_files;
        let want_reader = 492f32.min((width - 338.).max(280.));
        let available = width - want_reader;
        let side_max = ((width * 0.34)
            .min(available - DIVIDER - if has_files { 169. + DIVIDER } else { 0. }))
        .max(156.);
        let sidebar = if has_side {
            settings.sidebar.clamp(156., side_max)
        } else {
            0.
        };
        let history = (width - if has_side { sidebar + DIVIDER } else { 0. }).max(0.);
        let file_max = (history - want_reader - DIVIDER)
            .min(width * 0.36)
            .max(160.);
        let files = if has_files {
            settings.files.clamp(160., file_max)
        } else {
            0.
        };
        let reader = (history - if has_files { files + DIVIDER } else { 0. }).max(0.);
        let top = settings.split.clamp(102., (height - 358.).max(102.));
        Self {
            sidebar,
            files,
            history,
            timeline: None,
            reader,
            top,
        }
    }

    // In two-column mode reserve actual reading space first. The preferences
    // for stacked height and sidebar width remain unchanged on a narrow screen.
    pub fn with_timeline(mut self, width: f32, settings: &Settings) -> Self {
        let min_side = if settings.collapse_sidebar {
            0.
        } else {
            156. + DIVIDER
        };
        let needed = TIMELINE_MIN + DIVIDER + DETAIL_MIN;
        if width < min_side + needed {
            return self;
        }
        if !settings.collapse_sidebar {
            self.sidebar = self.sidebar.min(width - needed - DIVIDER);
        }
        let available = width - self.left() - DIVIDER;
        let ratio = match settings.choices.timeline_percent {
            0 => 43,
            n => n.clamp(20, 70),
        };
        let graph = (available * ratio as f32 / 100.)
            .round()
            .clamp(TIMELINE_MIN, (available - DETAIL_MIN).max(TIMELINE_MIN));
        self.timeline = Some(graph);
        self.history = available - graph;
        self.files = self.files.min((self.history - 492. - DIVIDER).max(160.));
        self.reader = self.history
            - if self.files > 0. {
                self.files + DIVIDER
            } else {
                0.
            };
        self
    }
    fn left(&self) -> f32 {
        if self.sidebar > 0. {
            self.sidebar + DIVIDER
        } else {
            0.
        }
    }
    pub fn timeline_ratio(&self, x: f32) -> u8 {
        let available = self.timeline.unwrap_or_default() + self.history;
        if available < TIMELINE_MIN + DETAIL_MIN {
            return 0;
        }
        let value = (x - self.left()).clamp(TIMELINE_MIN, available - DETAIL_MIN);
        (value * 100. / available).round().clamp(20., 70.) as u8
    }
}
#[cfg(test)]
mod tests {
    use super::{Panels, Settings};
    #[test]
    fn side_by_side_falls_back_and_restores_without_overwriting_preferred_layout() {
        let mut s = Settings::default();
        s.sidebar = 340.;
        s.files = 380.;
        s.split = 322.;
        for percent in [0, 1, 20, 45, 56, 70, 245] {
            s.choices.timeline_percent = percent;
            for width in [900., 1263., 1264., 1280., 1440., 1680., 2560.] {
                let stacked = Panels::resolve(width, 840., &s, false);
                let p = stacked.with_timeline(width, &s);
                if let Some(side) = p.timeline {
                    assert!(width >= 1264.);
                    assert!(
                        p.reader >= 492. && p.history >= 656. && side >= 444. && p.sidebar >= 156.
                    );
                    assert_eq!(p.left() + side + 4. + p.history, width);
                    assert_eq!(p.files + 4. + p.reader, p.history);
                    assert!(p.timeline_ratio(-500.) <= p.timeline_ratio(width * 2.));
                } else {
                    assert!(width < 1264.);
                    assert_eq!(p.history, stacked.history);
                }
            }
        }
        s.collapse_sidebar = true;
        s.collapse_files = true;
        let p = Panels::resolve(1104., 840., &s, false).with_timeline(1104., &s);
        assert_eq!(p.timeline, Some(444.));
        assert_eq!((p.reader, p.sidebar, p.files), (656., 0., 0.));
        assert_eq!((s.sidebar, s.files, s.split), (340., 380., 322.));
    }
    #[test]
    fn resizing_clamps_only_the_displayed_widths() {
        let mut s = Settings::default();
        s.sidebar = 320.;
        s.files = 400.;
        s.split = 420.;
        for w in [850., 900., 1024., 1280., 1440., 1920.] {
            let p = Panels::resolve(w, 520., &s, false);
            assert!(p.reader >= 492.);
            assert_eq!(p.history, w - p.sidebar - 4.);
            assert_eq!(p.top, 162.);
            assert!(p.files >= 160.);
        }
        let wide = Panels::resolve(1920., 1080., &s, false);
        assert_eq!((wide.sidebar, wide.files, wide.top), (320., 400., 420.));
        s.collapse_sidebar = true;
        assert_eq!(Panels::resolve(850., 600., &s, false).history, 850.);
        assert_eq!(Panels::resolve(850., 600., &s, true).reader, 850.);
    }
}
