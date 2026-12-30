//! From a moment in the recording back to a place on the graphs' x-axis, for
//! views (such as the stage map) that pick a time rather than a position.

use sde_core::Channel;

use crate::graph;

const ROUNDING_MS: f64 = 1e-3;

/// Where `time_ms` in range `index` sits on the plotted width, 0..1. The
/// inverse of the cursor lookup: `ranges` and `time_span` are what
/// [`graph::apply_zoom`] returns, and `distance` is set on a distance axis.
/// `None` if the time is outside the range, or the axis has no value there.
#[must_use]
pub fn fraction_at_time(
    ranges: &[(f64, f64)],
    time_span: f64,
    index: usize,
    time_ms: f64,
    distance: Option<&Channel>,
) -> Option<f64> {
    let &(start, end) = ranges.get(index)?;
    // A zoomed range's ends carry rounding error; do not lose the last sample.
    let inside = time_ms >= start - ROUNDING_MS && time_ms <= end + ROUNDING_MS;
    if !inside {
        return None;
    }
    let time_ms = time_ms.clamp(start, end);
    let fraction = match distance {
        Some(channel) => {
            let from = graph::value_at(channel, start)?;
            (graph::value_at(channel, time_ms)? - from) / graph::distance_axis_span(channel, ranges)
        }
        None => (time_ms - start) / time_span,
    };
    fraction.is_finite().then(|| fraction.clamp(0.0, 1.0))
}

/// The zoom window moved, at the same width, so that it is centred on
/// `time_ms` of range `index` as far as the ends allow. `ranges` are the
/// unzoomed ones.
#[must_use]
pub fn zoom_centred_on(
    zoom: (f64, f64),
    ranges: &[(f64, f64)],
    index: usize,
    time_ms: f64,
) -> Option<(f64, f64)> {
    let width = zoom.1 - zoom.0;
    let share = (time_ms - ranges.get(index)?.0) / graph::shared_duration(ranges);
    let start = (share - width / 2.0).clamp(0.0, (1.0 - width).max(0.0));
    Some((start, start + width))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAPS: [(f64, f64); 2] = [(1000.0, 3000.0), (3000.0, 7000.0)];

    #[test]
    fn fraction_on_a_time_axis_counts_from_the_laps_own_start() {
        let at = |index, t| fraction_at_time(&LAPS, 4000.0, index, t, None);
        assert_eq!(at(0, 2000.0), Some(0.25));
        assert_eq!(at(1, 5000.0), Some(0.5));
        assert_eq!(at(0, 5000.0), None);
        assert_eq!(at(2, 5000.0), None);
    }

    #[test]
    fn fraction_on_a_distance_axis_uses_distance() {
        let distance = Channel {
            name: "Distance".into(),
            units: "m".into(),
            dec_pts: 0,
            interpolate: true,
            timecodes: vec![1000.0, 2000.0, 3000.0, 7000.0],
            values: vec![100.0, 400.0, 500.0, 1300.0],
        };
        let at = |index, t| fraction_at_time(&LAPS, 4000.0, index, t, Some(&distance));
        assert_eq!(at(0, 2000.0), Some(300.0 / 800.0));
        assert_eq!(at(1, 7000.0), Some(1.0));
    }

    #[test]
    fn zoom_moves_without_changing_width_and_stops_at_the_ends() {
        let zoom = |t| zoom_centred_on((0.0, 0.2), &LAPS[1..], 0, t).unwrap();
        let near = |a: (f64, f64), b: (f64, f64)| {
            assert!(
                (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9,
                "{a:?} {b:?}"
            );
        };
        near(zoom(5000.0), (0.4, 0.6));
        near(zoom(3000.0), (0.0, 0.2));
        near(zoom(7000.0), (0.8, 1.0));
        // The new window contains the time it was moved for, also at the ends.
        for (t, expected) in [(3000.0, 0.0), (5000.0, 0.5), (7000.0, 1.0)] {
            let (ranges, span) = graph::apply_zoom(&LAPS[1..], Some(zoom(t)));
            let at = fraction_at_time(&ranges, span, 0, t, None).unwrap();
            assert!((at - expected).abs() < 1e-9, "{t}: {at}");
        }
    }
}
