//! Colouring a path by channel value, and marking events on it.

use std::ops::Range;

use sde_core::Channel;

use crate::path::TrackPath;

/// A stretch of path drawn in one colour.
#[derive(Debug, Clone, PartialEq)]
pub struct OverlayRun {
    /// Points to pass to [`TrackPath::project_range`]. Neighbouring runs share
    /// a point, so there is no gap between colours.
    pub points: Range<usize>,
    /// 0 at the overlay's `min`, 1 at its `max`.
    pub value: f64,
}

/// A path coloured by a channel. The caller picks the colours.
#[derive(Debug, Clone, PartialEq)]
pub struct ValueOverlay {
    /// Channel values that map to 0 and 1, for the legend.
    pub min: f64,
    pub max: f64,
    /// Stretches where the channel has no data are absent.
    pub runs: Vec<OverlayRun>,
}

/// Colour `path` by `channel`.
///
/// Values are normalised over `range`, or over what occurs on the path if it
/// is `None`, and clamped to it. They are rounded to `levels` steps (at least
/// 2) so that equal neighbours merge into one run; 16 to 32 looks smooth.
/// A channel that is constant on the path maps to 0.5. Returns `None` if the
/// channel has no data there, or `range` is not finite.
#[must_use]
pub fn value_overlay(
    path: &TrackPath,
    channel: &Channel,
    range: Option<(f64, f64)>,
    levels: u16,
) -> Option<ValueOverlay> {
    let values: Vec<Option<f64>> = path
        .points
        .iter()
        .map(|p| channel.value_at(p.time_ms))
        .collect();
    let (min, max) = match range {
        Some((a, b)) if a.is_finite() && b.is_finite() => (a.min(b), a.max(b)),
        Some(_) => return None,
        None => values
            .iter()
            .flatten()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), &v| {
                (low.min(v), high.max(v))
            }),
    };
    let steps = f64::from(levels.max(2) - 1);
    let normalise = |v: f64| {
        if max > min {
            (((v - min) / (max - min)).clamp(0.0, 1.0) * steps).round() / steps
        } else {
            0.5
        }
    };

    let mut runs: Vec<OverlayRun> = Vec::new();
    for segment in &path.segments {
        for i in segment.start..segment.end.saturating_sub(1) {
            let (Some(a), Some(b)) = (values[i], values[i + 1]) else {
                continue;
            };
            let value = normalise(if channel.interpolate {
                0.5 * (a + b)
            } else {
                a
            });
            match runs.last_mut() {
                // `end - 1` is the run's last point, shared with this edge.
                #[allow(clippy::float_cmp)] // both rounded to the same steps
                Some(run) if run.points.end == i + 1 && run.value == value => {
                    run.points.end = i + 2;
                }
                _ => runs.push(OverlayRun {
                    points: i..i + 2,
                    value,
                }),
            }
        }
    }
    (!runs.is_empty()).then_some(ValueOverlay { min, max, runs })
}

/// An event placed on a path.
#[derive(Debug, Clone, PartialEq)]
pub struct EventSpan {
    pub start_ms: f64,
    pub end_ms: f64,
    pub start_m: f64,
    pub end_m: f64,
    /// Map position at the start, for a marker.
    pub start_position: (f64, f64),
    /// Points covering the event, to the nearest vertex outside it.
    pub points: Range<usize>,
}

/// `(start_ms, end_ms)` of every stretch where `channel` is above
/// `threshold`: 0.5 for a 0/1 flag. Each lasts until the first sample that is
/// not above it.
#[must_use]
pub fn channel_intervals(channel: &Channel, threshold: f64) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    let mut since: Option<f64> = None;
    let mut last = None;
    for (&t, &v) in channel.timecodes.iter().zip(&channel.values) {
        match (since, v > threshold) {
            (None, true) => since = Some(t),
            (Some(start), false) => {
                out.push((start, t));
                since = None;
            }
            _ => {}
        }
        last = Some(t);
    }
    if let (Some(start), Some(end)) = (since, last) {
        out.push((start, end));
    }
    out
}

/// Place time intervals (from [`channel_intervals`] or an analysis) on a path.
/// Each is clipped to the path; those entirely outside it are dropped.
#[must_use]
pub fn event_overlay(path: &TrackPath, intervals: &[(f64, f64)]) -> Vec<EventSpan> {
    let (Some(first), Some(last)) = (path.points.first(), path.points.last()) else {
        return Vec::new();
    };
    intervals
        .iter()
        .filter(|(a, b)| a <= b && *a <= last.time_ms && *b >= first.time_ms)
        .filter_map(|&(a, b)| {
            let (start_ms, end_ms) = (a.max(first.time_ms), b.min(last.time_ms));
            let start = path.position_at_time(start_ms)?;
            let end = path.position_at_time(end_ms)?;
            let from = path
                .points
                .partition_point(|p| p.time_ms <= start_ms)
                .checked_sub(1)?;
            let to = path.points.partition_point(|p| p.time_ms < end_ms);
            Some(EventSpan {
                start_ms,
                end_ms,
                start_m: start.distance_m,
                end_m: end.distance_m,
                start_position: (start.x, start.y),
                points: from..to + 1,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{channel, world_session};

    fn straight() -> TrackPath {
        // 1 m every 10 ms, 100 m.
        let s = world_session(0..101, |i| (f64::from(i), 0.0, 9.0));
        TrackPath::from_session(&s, (0.0, 1e9)).unwrap()
    }

    #[test]
    fn values_are_normalised_and_merged() {
        let path = straight();
        let ramp = channel("v", "", &[0.0, 1000.0], &[20.0, 120.0]);
        let o = value_overlay(&path, &ramp, None, 11).unwrap();
        assert_eq!((o.min, o.max), (20.0, 120.0));
        assert_eq!(o.runs.len(), 11);
        assert_eq!(o.runs[0].value, 0.0);
        assert_eq!(o.runs[10].value, 1.0);
        assert!(o
            .runs
            .windows(2)
            .all(|w| w[0].points.end - 1 == w[1].points.start));
        assert_eq!(o.runs[10].points.end, path.points.len());

        let fixed = value_overlay(&path, &ramp, Some((0.0, 40.0)), 5).unwrap();
        assert_eq!(fixed.runs.last().unwrap().value, 1.0);
    }

    #[test]
    fn flat_partial_and_missing_channels() {
        let path = straight();
        let flat = channel("f", "", &[0.0, 1e3], &[7.0; 2]);
        let o = value_overlay(&path, &flat, None, 16).unwrap();
        assert_eq!((o.runs.len(), o.runs[0].value), (1, 0.5));
        let half = channel("h", "", &[500.0, 1000.0], &[0.0, 1.0]);
        let o = value_overlay(&path, &half, None, 0).unwrap();
        assert_eq!(o.runs[0].points.start, 50);
        assert!(value_overlay(&path, &channel("e", "", &[], &[]), None, 16).is_none());
        assert!(value_overlay(&path, &flat, Some((f64::NAN, 1.0)), 16).is_none());
    }

    #[test]
    fn events_land_where_they_happened() {
        let flag = channel(
            "abs",
            "",
            &[0.0, 205.0, 215.0, 900.0, 5000.0],
            &[0.0, 1.0, 0.0, 1.0, 1.0],
        );
        let intervals = channel_intervals(&flag, 0.5);
        assert_eq!(intervals, vec![(205.0, 215.0), (900.0, 5000.0)]);
        let events = event_overlay(&straight(), &intervals);
        assert_eq!(events.len(), 2);
        assert!((events[0].start_m - 20.5).abs() < 1e-9);
        assert_eq!(events[0].points, 20..23);
        assert_eq!(events[1].end_ms, 1000.0);
        assert_eq!(events[1].points, 90..101);
        assert!(event_overlay(&straight(), &[(2e3, 3e3), (f64::NAN, 1.0)]).is_empty());
    }
}
