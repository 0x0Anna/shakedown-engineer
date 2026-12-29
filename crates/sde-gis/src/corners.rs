//! Finding corners from path curvature.

use crate::path::TrackPath;

/// Curvature, as a fraction of the entry threshold, at which a corner ends.
const EXIT_RATIO: f64 = 0.6;
/// Same-direction bends closer together than this are one corner.
const MERGE_GAP_M: f64 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
}

/// What counts as a corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CornerOptions {
    /// Largest radius that is still a corner.
    pub max_radius_m: f64,
    /// Smallest total change of direction.
    pub min_angle_deg: f64,
}

impl Default for CornerOptions {
    /// 150 m and 15°: ignores kinks and long sweeps taken flat.
    fn default() -> Self {
        Self {
            max_radius_m: 150.0,
            min_angle_deg: 15.0,
        }
    }
}

/// One corner of the *driven line*, which is wider than the road's own
/// geometry when the driver cuts or the car slides.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Corner {
    /// Counting from 1 along the path.
    pub number: usize,
    pub direction: Direction,
    /// Tightest radius.
    pub min_radius_m: f64,
    /// Radius of a constant arc with the same length and angle.
    pub mean_radius_m: f64,
    /// Total change of direction.
    pub angle_deg: f64,
    /// Path distances of the entry, tightest point and exit.
    pub entry_m: f64,
    pub apex_m: f64,
    pub exit_m: f64,
    pub entry_time_ms: f64,
    pub apex_time_ms: f64,
    pub exit_time_ms: f64,
    /// Map position of the tightest point, for a label.
    pub apex: (f64, f64),
    /// `None` when the session has no speed.
    pub entry_speed_kmh: Option<f64>,
    pub min_speed_kmh: Option<f64>,
    /// Where the minimum speed was reached.
    pub min_speed_m: Option<f64>,
    pub exit_speed_kmh: Option<f64>,
}

/// Detect the corners of a path, in driving order. Corners never span a
/// teleport or gap.
#[must_use]
pub fn detect_corners(path: &TrackPath, options: CornerOptions) -> Vec<Corner> {
    let enter = 1.0 / options.max_radius_m;
    if !(enter.is_finite() && enter > 0.0) {
        return Vec::new();
    }
    let exit = enter * EXIT_RATIO;
    let points = &path.points;
    let mut corners: Vec<Corner> = Vec::new();
    for segment in &path.segments {
        // Inclusive point ranges bending one way.
        let mut bends: Vec<(usize, usize)> = Vec::new();
        let mut i = segment.start;
        let mut floor = segment.start;
        while i < segment.end {
            let k = points[i].curvature;
            if k.abs() < enter {
                i += 1;
                continue;
            }
            let bending = |j: usize| points[j].curvature * k.signum() >= exit;
            let mut first = i;
            while first > floor && bending(first - 1) {
                first -= 1;
            }
            let mut last = i;
            while last + 1 < segment.end && bending(last + 1) {
                last += 1;
            }
            match bends.last_mut() {
                Some(b)
                    if points[b.1].curvature * k > 0.0
                        && points[first].distance_m - points[b.1].distance_m < MERGE_GAP_M =>
                {
                    b.1 = last;
                }
                _ => bends.push((first, last)),
            }
            floor = last + 1;
            i = last + 1;
        }
        for (first, last) in bends {
            if let Some(mut corner) = describe(path, first, last) {
                if corner.angle_deg >= options.min_angle_deg {
                    corner.number = corners.len() + 1;
                    corners.push(corner);
                }
            }
        }
    }
    corners
}

fn describe(path: &TrackPath, first: usize, last: usize) -> Option<Corner> {
    let points = &path.points[first..=last];
    let turned: f64 = points
        .windows(2)
        .map(|w| 0.5 * (w[0].curvature + w[1].curvature) * (w[1].distance_m - w[0].distance_m))
        .sum();
    let (entry, exit) = (points.first()?, points.last()?);
    let apex = points
        .iter()
        .max_by(|a, b| a.curvature.abs().total_cmp(&b.curvature.abs()))?;
    let slowest = points
        .iter()
        .filter_map(|p| Some((p.speed_kmh?, p.distance_m)))
        .min_by(|a, b| a.0.total_cmp(&b.0));
    if turned == 0.0 {
        return None;
    }
    Some(Corner {
        number: 0,
        direction: if turned > 0.0 {
            Direction::Left
        } else {
            Direction::Right
        },
        min_radius_m: 1.0 / apex.curvature.abs(),
        mean_radius_m: (exit.distance_m - entry.distance_m) / turned.abs(),
        angle_deg: turned.abs().to_degrees(),
        entry_m: entry.distance_m,
        apex_m: apex.distance_m,
        exit_m: exit.distance_m,
        entry_time_ms: entry.time_ms,
        apex_time_ms: apex.time_ms,
        exit_time_ms: exit.time_ms,
        apex: (apex.x, apex.y),
        entry_speed_kmh: entry.speed_kmh,
        min_speed_kmh: slowest.map(|s| s.0),
        min_speed_m: slowest.map(|s| s.1),
        exit_speed_kmh: exit.speed_kmh,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{channel, circle, world_session};
    use std::f64::consts::{FRAC_PI_2, TAU};

    /// 100 m straight, a 90° left of 20 m radius, 100 m straight.
    fn hook(d: f64) -> (f64, f64, f64) {
        let arc = FRAC_PI_2 * 20.0;
        let (x, y) = if d < 100.0 {
            (d, 0.0)
        } else if d < 100.0 + arc {
            let a = (d - 100.0) / 20.0;
            (100.0 + 20.0 * a.sin(), 20.0 * (1.0 - a.cos()))
        } else {
            (120.0, 20.0 + d - 100.0 - arc)
        };
        (x, y, 9.0)
    }

    #[test]
    fn a_single_left_is_measured() {
        let mut s = world_session(0..1150, |i| hook(f64::from(i) * 0.2));
        // Slowest (40 km/h) at 115 m, 20 m/s = 0.2 m per 10 ms sample.
        let t: Vec<f64> = (0..1150).map(|i| f64::from(i) * 10.0).collect();
        let v: Vec<f64> = t.iter().map(|t| 40.0 + (t * 0.02 - 115.0).abs()).collect();
        s.channels
            .insert("speed_kmh".into(), channel("speed_kmh", "km/h", &t, &v));
        let path = TrackPath::from_session(&s, (0.0, 1e9)).unwrap();
        let corners = detect_corners(&path, CornerOptions::default());
        assert_eq!(corners.len(), 1, "{corners:?}");
        let c = corners[0];
        assert_eq!((c.number, c.direction), (1, Direction::Left));
        assert!((c.min_radius_m - 20.0).abs() < 0.5, "{c:?}");
        assert!((c.angle_deg - 90.0).abs() < 5.0, "{c:?}");
        assert!((c.entry_m - 100.0).abs() < 6.0 && (c.exit_m - 131.4).abs() < 6.0);
        assert!((c.min_speed_kmh.unwrap() - 40.0).abs() < 0.6);
        assert!((c.min_speed_m.unwrap() - 115.0).abs() < 1.0);
        assert!(c.entry_speed_kmh.unwrap() > 50.0 && c.exit_speed_kmh.unwrap() > 50.0);
    }

    #[test]
    fn a_figure_eight_is_one_left_and_one_right() {
        // Two 30 m circles touching at the origin, both left along +x.
        let s = world_session(0..1200, |i| {
            let a = TAU * f64::from(i) / 600.0;
            let side = if i < 600 { 1.0 } else { -1.0 };
            (30.0 * a.sin(), side * 30.0 * (1.0 - a.cos()), 9.0)
        });
        let path = TrackPath::from_session(&s, (0.0, 1e9)).unwrap();
        let corners = detect_corners(&path, CornerOptions::default());
        let directions: Vec<Direction> = corners.iter().map(|c| c.direction).collect();
        assert_eq!(directions, vec![Direction::Left, Direction::Right]);
        for c in corners {
            assert!((c.min_radius_m - 30.0).abs() < 0.5, "{c:?}");
            assert!((c.angle_deg - 360.0).abs() < 15.0, "{c:?}");
        }
    }

    #[test]
    fn wide_bends_and_bad_options_give_nothing() {
        let wide = circle(400.0, 1.0);
        assert!(detect_corners(&wide, CornerOptions::default()).is_empty());
        for max_radius_m in [0.0, -1.0, f64::NAN] {
            let options = CornerOptions {
                max_radius_m,
                min_angle_deg: 0.0,
            };
            assert!(detect_corners(&circle(20.0, 1.0), options).is_empty());
        }
    }
}
