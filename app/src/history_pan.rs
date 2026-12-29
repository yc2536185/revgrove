//! Accumulate one direction of a horizontal gesture, keeping lane rendering
//! and hit testing on the same integral viewport.
use revgrove_graph::Viewport;
use std::time::{Duration, Instant};

pub const PITCH: f32 = 14.;
// Windows wheel messages have no start or end phase.
const PAUSE: Duration = Duration::from_millis(250);

pub struct Remainder {
    pixels: f64,
    precise: bool,
    shift: bool,
    last: Instant,
}

/// None leaves vertical input with the list. Horizontal input is consumed
/// even before crossing a lane and at either end of a wide graph.
pub fn scroll(
    view: Viewport,
    previous: Option<Remainder>,
    (x, y): (f32, f32),
    precise: bool,
    shift: bool,
    now: Instant,
) -> Option<(Viewport, Option<Remainder>)> {
    // Windows already sends Shift+wheel as X. Some devices still send Y.
    let dx = if x.abs() > y.abs() {
        x
    } else if shift {
        y
    } else {
        return None;
    };
    if !dx.is_finite() || dx == 0. {
        return None;
    }
    let mut pixels = -f64::from(dx);
    if let Some(old) = previous
        && old.precise == precise
        && old.shift == shift
        && old.pixels.signum() == pixels.signum()
        && now.duration_since(old.last) < PAUSE
    {
        pixels += old.pixels;
    }

    let pitch = f64::from(PITCH);
    let direction = pixels.signum() as isize;
    // Allow one f32 rounding error in GPUI's line-to-pixel conversion.
    let lanes = (pixels.abs() / pitch + f64::from(f32::EPSILON)).floor();
    let next = view.pan(direction * lanes as isize);
    let left = pixels.abs() - lanes * pitch;
    let remainder = (left > 0. && next.pan(direction) != next).then_some(Remainder {
        pixels: left.copysign(pixels),
        precise,
        shift,
        last: now,
    });
    Some((next, remainder))
}

#[cfg(test)]
mod tests {
    use super::*;
    use revgrove_graph::CompactGraph;

    fn view(first: usize) -> Viewport {
        let mut graph = CompactGraph::default();
        let parents = (0..64).map(|i| i.to_string()).collect::<Vec<_>>();
        graph.push("merge", &parents);
        graph.viewport(first, 6)
    }

    #[test]
    fn splitting_a_swipe_does_not_change_the_distance() {
        let now = Instant::now();
        let first = view(28);
        for dx in [-28., -8., -7., -1., -0.25, 0.25, 1., 7., 8., 28.] {
            let (mut at, mut pending) = (first, None);
            for i in 1..=14 {
                (at, pending) = scroll(at, pending, (dx, 0.), true, false, now).unwrap();
                assert_eq!(at, first.pan((-dx * i as f32 / PITCH) as isize));
            }
        }
    }

    #[test]
    fn shift_wheel_uses_one_axis_and_preserves_fractional_lines() {
        let now = Instant::now();
        let first = view(8);
        for delta in [(-3. * PITCH, 0.), (0., -3. * PITCH)] {
            let (at, rest) = scroll(first, None, delta, false, true, now).unwrap();
            assert_eq!(at.columns(), 11..17);
            assert!(rest.is_none());
        }
        let (mut at, mut rest) = (first, None);
        for _ in 0..10 {
            (at, rest) = scroll(at, rest, (0.1 * PITCH, 0.), false, true, now).unwrap();
        }
        assert_eq!(at.columns(), 7..13);
    }

    #[test]
    fn ordinary_vertical_input_and_minor_sideways_drift_stay_with_list() {
        let now = Instant::now();
        for delta in [(0., 42.), (2., -14.), (4., 4.), (0., 0.)] {
            assert!(scroll(view(5), None, delta, true, false, now).is_none());
        }
        let (at, _) = scroll(view(5), None, (-14., 1.), true, false, now).unwrap();
        assert_eq!(at.columns(), 6..12);
    }

    #[test]
    fn reversing_or_starting_a_new_input_drops_partial_lanes() {
        let now = Instant::now();
        let first = view(4);
        let pending = || scroll(first, None, (-13., 0.), true, false, now).unwrap().1;
        let (at, _) = scroll(first, pending(), (14., 0.), true, false, now).unwrap();
        assert_eq!(at.columns(), 3..9);
        for (precise, shift, time) in [
            (false, false, now),
            (true, true, now),
            (true, false, now + PAUSE),
        ] {
            let (at, _) = scroll(first, pending(), (-1., 0.), precise, shift, time).unwrap();
            assert_eq!(at, first);
        }
    }

    #[test]
    fn no_debt_when_reaching_or_pushing_past_either_edge() {
        let now = Instant::now();
        for (start, dx, edge) in [(1, 20., 0), (0, 2., 0), (57, -20., 58), (58, -2., 58)] {
            let (at, rest) = scroll(view(start), None, (dx, 0.), true, false, now).unwrap();
            assert_eq!(at, view(edge));
            assert!(rest.is_none());
        }
    }
}
