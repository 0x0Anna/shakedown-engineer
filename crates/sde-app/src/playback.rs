//! Playing a recording back: where the playhead goes next, and where that is
//! on the graphs. No clock in here; the caller says how much time has passed.
//!
//! The playhead is an offset in ms from the start of the selected lap or run,
//! so it stays put when the graphs are zoomed or switched to distance.

use sde_core::{Channel, Session};

use crate::{graph, timeline};

/// Playback speeds, as multiples of real time.
pub const SPEEDS: [f64; 8] = [0.1, 0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0];
/// Index of real time in [`SPEEDS`].
pub const REAL_TIME: usize = 3;
/// How far the skip buttons go.
pub const SKIP_MS: f64 = 5000.0;
/// Closer than this counts as the same moment.
const SAME_MS: f64 = 1e-3;

/// What the playhead moves over: the selected ranges before zooming, the
/// zoom window, and the distance channel on a distance axis.
pub struct Course<'a> {
    pub ranges: &'a [(f64, f64)],
    pub zoom: Option<(f64, f64)>,
    pub distance: Option<&'a Channel>,
}

impl Course<'_> {
    /// How long playing takes at real time. Laps being compared run side by
    /// side, so on a time axis that is the longest of them. On a distance
    /// axis the first one leads.
    #[must_use]
    pub fn length_ms(&self) -> f64 {
        match (self.distance, self.ranges.first()) {
            (Some(_), Some((start, end))) => end - start,
            _ => graph::shared_duration(self.ranges),
        }
    }

    /// Start and end of the part on the graphs, as playhead positions.
    #[must_use]
    pub fn window_ms(&self) -> (f64, f64) {
        let full = graph::shared_duration(self.ranges);
        let (from, to) = self.zoom.unwrap_or((0.0, 1.0));
        let length = self.length_ms();
        ((from * full).min(length), (to * full).min(length))
    }

    /// Where the playhead is across the graphs, 0..1. `None` while it is
    /// outside the zoom window.
    #[must_use]
    pub fn fraction(&self, position_ms: f64) -> Option<f64> {
        let (visible, span) = graph::apply_zoom(self.ranges, self.zoom);
        if self.distance.is_some() {
            let time = self.ranges.first()?.0 + position_ms;
            return timeline::fraction_at_time(&visible, span, 0, time, self.distance);
        }
        let from = self.zoom.map_or(0.0, |z| z.0) * graph::shared_duration(self.ranges);
        let fraction = (position_ms - from) / span;
        let slack = SAME_MS / span;
        (-slack..=1.0 + slack)
            .contains(&fraction)
            .then(|| fraction.clamp(0.0, 1.0))
    }

    /// The playhead for a place on the graphs. `times` are the recording
    /// times there, one per range.
    #[must_use]
    pub fn position(&self, fraction: f64, times: &[Option<f64>]) -> Option<f64> {
        if self.distance.is_some() {
            return Some((*times.first()?)? - self.ranges.first()?.0);
        }
        let (_, span) = graph::apply_zoom(self.ranges, self.zoom);
        let from = self.zoom.map_or(0.0, |z| z.0) * graph::shared_duration(self.ranges);
        Some((from + fraction * span).min(self.length_ms()))
    }

    /// The zoom window that has the playhead at its left edge, as far as the
    /// end of the recording allows: the next page.
    #[must_use]
    pub fn next_page(&self, position_ms: f64) -> Option<(f64, f64)> {
        let (from, to) = self.zoom?;
        let width = to - from;
        let share = position_ms / graph::shared_duration(self.ranges);
        let start = share.clamp(0.0, (1.0 - width).max(0.0));
        Some((start, start + width))
    }

    /// The playhead after `elapsed_ms` of playing at `speed`, and whether it
    /// goes on from there. A loop repeats the part on the graphs.
    #[must_use]
    pub fn advance(
        &self,
        position_ms: f64,
        elapsed_ms: f64,
        speed: f64,
        looping: bool,
    ) -> (f64, bool) {
        let next = position_ms + elapsed_ms * speed;
        if looping {
            let (from, to) = self.window_ms();
            let next = if next >= to || next < from {
                from
            } else {
                next
            };
            return (next, to > from);
        }
        let end = self.length_ms();
        (next.min(end), next < end)
    }
}

/// The recorded moments, for stepping one at a time: the timecodes of the
/// channel sampled most often.
#[must_use]
pub fn sample_times(session: &Session) -> &[f64] {
    session
        .channels
        .values()
        .map(|c| c.timecodes.as_slice())
        .max_by_key(|t| t.len())
        .unwrap_or_default()
}

/// The sample before or after `time_ms`, or `None` at the end.
#[must_use]
pub fn neighbour(times: &[f64], time_ms: f64, forward: bool) -> Option<f64> {
    if forward {
        times
            .get(times.partition_point(|t| *t <= time_ms + SAME_MS))
            .copied()
    } else {
        let before = times.partition_point(|t| *t < time_ms - SAME_MS);
        times.get(before.checked_sub(1)?).copied()
    }
}

/// `83456.0` as `"1:23.456"`.
#[must_use]
pub fn clock(ms: f64) -> String {
    // Any recording is far shorter than u64 milliseconds.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let ms = ms.max(0.0).round() as u64;
    let (minutes, seconds) = (ms / 60_000, ms % 60_000);
    format!("{minutes}:{:02}.{:03}", seconds / 1000, seconds % 1000)
}

/// `"0.25x"`, `"1x"`.
#[must_use]
pub fn speed_label(index: usize) -> String {
    format!("{}x", SPEEDS[index.min(SPEEDS.len() - 1)])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 2 s and a 4 s lap.
    const LAPS: [(f64, f64); 2] = [(1000.0, 3000.0), (3000.0, 7000.0)];

    fn time(zoom: Option<(f64, f64)>) -> Course<'static> {
        Course {
            ranges: &LAPS,
            zoom,
            distance: None,
        }
    }

    #[test]
    fn places_on_a_zoomed_time_axis_survive_the_round_trip() {
        let course = time(Some((0.25, 0.75)));
        assert_eq!(course.window_ms(), (1000.0, 3000.0));
        assert_eq!(course.fraction(2000.0), Some(0.5));
        assert_eq!(course.position(0.5, &[]), Some(2000.0));
        assert_eq!(course.fraction(500.0), None, "left of the window");
        assert_eq!(course.fraction(3500.0), None, "right of the window");
        assert_eq!(course.fraction(3000.0), Some(1.0));
    }

    #[test]
    fn on_a_distance_axis_the_first_lap_leads() {
        let distance = Channel {
            name: "Distance".into(),
            units: "m".into(),
            dec_pts: 0,
            interpolate: true,
            timecodes: vec![1000.0, 2000.0, 3000.0, 7000.0],
            values: vec![100.0, 400.0, 500.0, 1300.0],
        };
        let course = Course {
            distance: Some(&distance),
            ..time(None)
        };
        assert_eq!(course.length_ms(), 2000.0);
        // 300 m into the lap, on an axis as long as the longer lap's 800 m.
        assert_eq!(course.fraction(1000.0), Some(300.0 / 800.0));
        assert_eq!(course.position(0.375, &[Some(2000.0), None]), Some(1000.0));
        assert_eq!(course.position(0.9, &[None, Some(5000.0)]), None);
    }

    #[test]
    fn playing_stops_at_the_end_or_loops_the_part_on_the_graphs() {
        let course = time(Some((0.25, 0.75)));
        assert_eq!(course.advance(1000.0, 100.0, 2.0, false), (1200.0, true));
        assert_eq!(course.advance(3990.0, 100.0, 1.0, false), (4000.0, false));
        assert_eq!(course.advance(2990.0, 100.0, 1.0, true), (1000.0, true));
        assert_eq!(course.advance(100.0, 10.0, 1.0, true), (1000.0, true));
    }

    #[test]
    fn the_next_page_starts_at_the_playhead_and_stops_at_the_end() {
        let page = |at| time(Some((0.0, 0.25))).next_page(at);
        assert_eq!(page(1000.0), Some((0.25, 0.5)));
        assert_eq!(page(3900.0), Some((0.75, 1.0)));
        assert_eq!(time(None).next_page(1000.0), None);
    }

    #[test]
    fn stepping_goes_to_the_neighbouring_samples() {
        let times = [0.0, 10.0, 20.0];
        assert_eq!(neighbour(&times, 10.0, true), Some(20.0));
        assert_eq!(neighbour(&times, 10.0, false), Some(0.0));
        assert_eq!(neighbour(&times, 14.0, false), Some(10.0));
        assert_eq!(neighbour(&times, 20.0, true), None);
        assert_eq!(neighbour(&times, 0.0, false), None);
        assert_eq!(neighbour(&[], 0.0, true), None);
    }

    #[test]
    fn times_and_speeds_read_as_on_a_player() {
        assert_eq!(clock(83_456.0), "1:23.456");
        assert_eq!(clock(59_999.7), "1:00.000");
        assert_eq!(clock(-3.0), "0:00.000");
        assert_eq!(speed_label(REAL_TIME), "1x");
        assert_eq!(speed_label(1), "0.25x");
    }
}
