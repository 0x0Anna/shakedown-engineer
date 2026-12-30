//! Fitting a path to the screen, thinning it, and picking points on it.

use std::fmt::Write;
use std::ops::Range;

use crate::path::TrackPath;

/// Extent of a path on the map plane, in metres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
}

impl Bounds {
    fn of(points: impl Iterator<Item = (f64, f64)>) -> Self {
        let nothing = Self {
            min_x: f64::INFINITY,
            min_y: f64::INFINITY,
            max_x: f64::NEG_INFINITY,
            max_y: f64::NEG_INFINITY,
        };
        points.fold(nothing, |b, (x, y)| Self {
            min_x: b.min_x.min(x),
            min_y: b.min_y.min(y),
            max_x: b.max_x.max(x),
            max_y: b.max_y.max(y),
        })
    }

    /// The smallest bounds covering both, for showing two runs on one map.
    #[must_use]
    pub fn union(self, other: Self) -> Self {
        Self {
            min_x: self.min_x.min(other.min_x),
            min_y: self.min_y.min(other.min_y),
            max_x: self.max_x.max(other.max_x),
            max_y: self.max_y.max(other.max_y),
        }
    }
}

/// Maps the plane to a screen area with one scale for both axes. Screen `y`
/// grows downwards.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub width: f64,
    pub height: f64,
    /// Pixels per metre.
    pub scale: f64,
    /// Map position shown in the middle of the screen.
    pub center_x: f64,
    pub center_y: f64,
    /// Radians the map is turned counter-clockwise on the screen.
    pub rotation: f64,
}

fn turned(x: f64, y: f64, rad: f64) -> (f64, f64) {
    let (sin, cos) = rad.sin_cos();
    (x * cos - y * sin, x * sin + y * cos)
}

/// Limits that keep zooming within what `f64` and a screen can show.
const MIN_SCALE: f64 = 1e-6;
const MAX_SCALE: f64 = 1e4;

impl Viewport {
    /// Show all of `bounds` in `width` x `height` pixels, leaving at least
    /// `padding` pixels on every side.
    #[must_use]
    pub fn fit(bounds: Bounds, width: f64, height: f64, padding: f64) -> Self {
        let room = |size: f64| (size - 2.0 * padding).max(1.0);
        // At least a metre, so a single point does not divide by zero.
        let span_x = (bounds.max_x - bounds.min_x).max(1.0);
        let span_y = (bounds.max_y - bounds.min_y).max(1.0);
        Self {
            width,
            height,
            scale: (room(width) / span_x)
                .min(room(height) / span_y)
                .clamp(MIN_SCALE, MAX_SCALE),
            center_x: 0.5 * (bounds.min_x + bounds.max_x),
            center_y: 0.5 * (bounds.min_y + bounds.max_y),
            rotation: 0.0,
        }
    }

    /// [`Viewport::fit`] for `paths` with the map turned by `rotation`.
    /// `None` without any points.
    #[must_use]
    pub fn fit_turned<'a>(
        paths: impl Iterator<Item = &'a TrackPath>,
        rotation: f64,
        width: f64,
        height: f64,
        padding: f64,
    ) -> Option<Self> {
        let points = paths.flat_map(|p| &p.points);
        let bounds = Bounds::of(points.map(|p| turned(p.x, p.y, rotation)));
        let mut view = Self::fit(bounds, width, height, padding);
        (view.center_x, view.center_y) = turned(view.center_x, view.center_y, -rotation);
        view.rotation = rotation;
        bounds.min_x.is_finite().then_some(view)
    }

    #[must_use]
    pub fn to_screen(&self, x: f64, y: f64) -> (f64, f64) {
        let (x, y) = turned(x - self.center_x, y - self.center_y, self.rotation);
        (
            0.5 * self.width + x * self.scale,
            0.5 * self.height - y * self.scale,
        )
    }

    #[must_use]
    pub fn to_map(&self, screen_x: f64, screen_y: f64) -> (f64, f64) {
        let (x, y) = turned(
            (screen_x - 0.5 * self.width) / self.scale,
            (0.5 * self.height - screen_y) / self.scale,
            -self.rotation,
        );
        (self.center_x + x, self.center_y + y)
    }

    /// Zoom by `factor` (above 1 zooms in), keeping what is under the given
    /// screen position in place. An invalid factor changes nothing.
    #[must_use]
    pub fn zoomed(mut self, factor: f64, screen_x: f64, screen_y: f64) -> Self {
        if !(factor.is_finite() && factor > 0.0) {
            return self;
        }
        let (x, y) = self.to_map(screen_x, screen_y);
        self.scale = (self.scale * factor).clamp(MIN_SCALE, MAX_SCALE);
        let (moved_x, moved_y) = self.to_map(screen_x, screen_y);
        self.center_x += x - moved_x;
        self.center_y += y - moved_y;
        self
    }

    /// Drag the map by this many pixels.
    #[must_use]
    pub fn panned(mut self, dx: f64, dy: f64) -> Self {
        let (x, y) = turned(dx / self.scale, -dy / self.scale, -self.rotation);
        self.center_x -= x;
        self.center_y -= y;
        self
    }
}

/// The place on a path closest to some position.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NearestPoint {
    pub time_ms: f64,
    pub distance_m: f64,
    /// Map position on the path.
    pub x: f64,
    pub y: f64,
    /// Metres between the queried position and the path.
    pub offset_m: f64,
}

impl TrackPath {
    #[must_use]
    pub fn bounds(&self) -> Bounds {
        Bounds::of(self.points.iter().map(|p| (p.x, p.y)))
    }

    /// Direction from the first point to the last, in radians
    /// counter-clockwise from the map's `x` axis. `None` for a path that ends
    /// about where it began, such as a lap.
    #[must_use]
    pub fn overall_direction(&self) -> Option<f64> {
        const LEAST_SHARE: f64 = 0.25;
        let (a, b) = (self.points.first()?, self.points.last()?);
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        let bounds = self.bounds();
        let extent = (bounds.max_x - bounds.min_x).hypot(bounds.max_y - bounds.min_y);
        (dx.hypot(dy) > LEAST_SHARE * extent).then(|| dy.atan2(dx))
    }

    /// The whole path as polylines in screen pixels, one per segment, thinned
    /// so that no dropped vertex is more than `tolerance_px` from the line.
    /// 0.5 is invisible.
    #[must_use]
    pub fn project(&self, view: &Viewport, tolerance_px: f64) -> Vec<Vec<(f64, f64)>> {
        self.project_range(0..self.points.len(), view, tolerance_px)
    }

    /// [`TrackPath::project`] for some of the points, such as
    /// [`OverlayRun::points`](crate::OverlayRun). Still split at segments.
    /// Pieces of a single point are left out.
    #[must_use]
    pub fn project_range(
        &self,
        range: Range<usize>,
        view: &Viewport,
        tolerance_px: f64,
    ) -> Vec<Vec<(f64, f64)>> {
        let first = self.segments.partition_point(|s| s.end <= range.start);
        self.segments[first..]
            .iter()
            .take_while(|s| s.start < range.end)
            .filter_map(|s| {
                let piece = s.start.max(range.start)..s.end.min(range.end);
                let screen: Vec<(f64, f64)> = self
                    .points
                    .get(piece)?
                    .iter()
                    .map(|p| view.to_screen(p.x, p.y))
                    .collect();
                (screen.len() > 1).then(|| simplify(&screen, tolerance_px))
            })
            .collect()
    }

    /// The point on the path closest to map position `(x, y)`, between
    /// vertices if need be. Where the path crosses itself, the earlier pass
    /// wins. `None` only for a non-finite position.
    #[must_use]
    pub fn nearest(&self, x: f64, y: f64) -> Option<NearestPoint> {
        let mut best: Option<(f64, usize, usize, f64)> = None; // offset², a, b, fraction
        for segment in &self.segments {
            for i in segment.clone() {
                // The last point pairs with itself, which also covers
                // one-point segments.
                let j = if i + 1 < segment.end { i + 1 } else { i };
                let (a, b) = (&self.points[i], &self.points[j]);
                let (dx, dy) = (b.x - a.x, b.y - a.y);
                let length2 = dx * dx + dy * dy;
                let frac = if length2 > 0.0 {
                    (((x - a.x) * dx + (y - a.y) * dy) / length2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let (ox, oy) = (a.x + dx * frac - x, a.y + dy * frac - y);
                let offset2 = ox * ox + oy * oy;
                if offset2.is_finite() && best.is_none_or(|b| offset2 < b.0) {
                    best = Some((offset2, i, j, frac));
                }
            }
        }
        let (offset2, i, j, frac) = best?;
        let p = self.points[i].lerp(&self.points[j], frac);
        Some(NearestPoint {
            time_ms: p.time_ms,
            distance_m: p.distance_m,
            x: p.x,
            y: p.y,
            offset_m: offset2.sqrt(),
        })
    }

    /// [`TrackPath::nearest`] for a screen position, or `None` if the path is
    /// more than `max_px` pixels away.
    #[must_use]
    pub fn nearest_on_screen(
        &self,
        view: &Viewport,
        screen_x: f64,
        screen_y: f64,
        max_px: f64,
    ) -> Option<NearestPoint> {
        let (x, y) = view.to_map(screen_x, screen_y);
        self.nearest(x, y)
            .filter(|n| n.offset_m * view.scale <= max_px)
    }
}

/// Polylines as SVG path commands (`M x y L x y ...`), the form a Slint `Path`
/// takes.
#[must_use]
pub fn svg_path_commands(polylines: &[Vec<(f64, f64)>]) -> String {
    let mut out = String::new();
    for line in polylines {
        for (i, (x, y)) in line.iter().enumerate() {
            let command = if i == 0 { 'M' } else { 'L' };
            // Writing to a String cannot fail.
            let _ = write!(out, "{command} {x:.2} {y:.2} ");
        }
    }
    out
}

/// Drop vertices while staying within `tolerance` of the original line, in
/// O(n). The first and last vertices are always kept.
///
/// From each kept vertex a cone of directions is narrowed until it would miss
/// a vertex by more than the tolerance; the vertex before that is kept next.
/// Unlike Douglas-Peucker this has no quadratic worst case.
fn simplify(points: &[(f64, f64)], tolerance: f64) -> Vec<(f64, f64)> {
    use std::f64::consts::{PI, TAU};
    if points.len() < 3 || !tolerance.is_finite() || tolerance <= 0.0 {
        return points.to_vec();
    }
    // The cone bounds sideways error and the reach check error along the
    // line; sharing the tolerance keeps the combination within it.
    let tol = tolerance * std::f64::consts::FRAC_1_SQRT_2;
    let mut out = vec![points[0]];
    let mut anchor = points[0];
    // Reference direction and the allowed angles either side of it.
    let mut cone: Option<(f64, f64, f64)> = None;
    let mut reach: f64 = 0.0;
    let mut i = 1;
    while i < points.len() {
        let (dx, dy) = (points[i].0 - anchor.0, points[i].1 - anchor.1);
        let distance = dx.hypot(dy);
        let angle = dy.atan2(dx);
        let relative = |reference: f64| (angle - reference + PI).rem_euclid(TAU) - PI;
        let fits = cone.is_none_or(|(reference, low, high)| {
            (low..=high).contains(&relative(reference)) && distance >= reach - tol
        });
        if !fits {
            anchor = points[i - 1];
            out.push(anchor);
            cone = None;
            reach = 0.0;
            // Look at this vertex again from the new anchor.
            continue;
        }
        if distance > tol {
            let spread = (tol / distance).asin();
            cone = Some(match cone {
                None => (angle, -spread, spread),
                Some((reference, low, high)) => {
                    let a = relative(reference);
                    (reference, low.max(a - spread), high.min(a + spread))
                }
            });
        }
        reach = reach.max(distance);
        i += 1;
    }
    out.push(points[points.len() - 1]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{circle, world_session};

    #[test]
    fn fit_keeps_the_aspect_ratio_and_flips_y() {
        let bounds = Bounds {
            min_x: 0.0,
            min_y: 0.0,
            max_x: 200.0,
            max_y: 100.0,
        };
        let v = Viewport::fit(bounds, 420.0, 420.0, 10.0);
        assert!((v.scale - 2.0).abs() < 1e-12);
        assert_eq!(v.to_screen(0.0, 0.0), (10.0, 310.0));
        assert_eq!(v.to_screen(200.0, 100.0), (410.0, 110.0));
        assert_eq!(v.to_map(10.0, 310.0), (0.0, 0.0));

        let z = v.zoomed(3.0, 100.0, 50.0);
        let (before, after) = (v.to_map(100.0, 50.0), z.to_map(100.0, 50.0));
        assert!((before.0 - after.0).abs() < 1e-9 && (before.1 - after.1).abs() < 1e-9);
        assert_eq!(v.zoomed(f64::NAN, 0.0, 0.0), v);
        let p = v.panned(5.0, -7.0).to_screen(0.0, 0.0);
        assert!((p.0 - 15.0).abs() < 1e-9 && (p.1 - 303.0).abs() < 1e-9);

        let point = Bounds {
            max_x: 0.0,
            max_y: 0.0,
            ..bounds
        };
        assert!(Viewport::fit(point, 0.0, 0.0, 50.0).scale.is_finite());
    }

    #[test]
    fn a_turned_map_fits_keeps_left_turns_left_and_converts_back() {
        // Drives towards -x, then bends left, towards -y.
        let s = world_session(0..400, |i| {
            let d = f64::from(i);
            (-d.min(300.0), -(d - 300.0).max(0.0), 0.0)
        });
        let path = TrackPath::from_session(&s, (0.0, 1e9)).unwrap();
        let target = 0.6;
        let rotation = target - path.overall_direction().unwrap();
        let view =
            Viewport::fit_turned(std::iter::once(&path), rotation, 340.0, 250.0, 20.0).unwrap();
        let line = path.project(&view, 0.0).concat();
        for &(x, y) in &line {
            assert!((19.9..320.1).contains(&x) && (19.9..230.1).contains(&y));
        }
        // Start to finish runs right and up.
        let (start, end) = (line[0], line[line.len() - 1]);
        assert!((((start.1 - end.1) / (end.0 - start.0)).atan() - target).abs() < 1e-6);
        // The bend lies right of the direct line, as for any left turn.
        let bend = line[line.len() * 3 / 4];
        let side = (end.0 - start.0) * (bend.1 - start.1) - (end.1 - start.1) * (bend.0 - start.0);
        assert!(side > 0.0);
        let p = view.to_map(100.0, 60.0);
        let back = view.to_screen(p.0, p.1);
        assert!((back.0 - 100.0).abs() < 1e-9 && (back.1 - 60.0).abs() < 1e-9);
        let moved = view.panned(5.0, -7.0).to_screen(p.0, p.1);
        assert!((moved.0 - 105.0).abs() < 1e-9 && (moved.1 - 53.0).abs() < 1e-9);

        assert!(circle(50.0, 1.0).overall_direction().is_none());
    }

    fn distance_to_line(p: (f64, f64), line: &[(f64, f64)]) -> f64 {
        line.windows(2)
            .map(|w| {
                let (dx, dy) = (w[1].0 - w[0].0, w[1].1 - w[0].1);
                let l2 = dx * dx + dy * dy;
                let f = if l2 > 0.0 {
                    (((p.0 - w[0].0) * dx + (p.1 - w[0].1) * dy) / l2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                (w[0].0 + dx * f - p.0).hypot(w[0].1 + dy * f - p.1)
            })
            .fold(f64::INFINITY, f64::min)
    }

    #[test]
    fn simplifying_stays_within_tolerance() {
        // A wandering, self-crossing line that ends by doubling back.
        let shape: Vec<(f64, f64)> = (0..5000)
            .map(|i| {
                let a = f64::from(i) * 0.002;
                (
                    200.0 * a.sin() + 30.0 * (7.3 * a).cos(),
                    150.0 * (1.7 * a).sin() + 0.2 * (91.0 * a).sin(),
                )
            })
            .chain([(500.0, 0.0), (0.0, 0.0), (400.0, 0.1)])
            .collect();
        for tolerance in [0.1, 0.5, 3.0] {
            let thin = simplify(&shape, tolerance);
            assert!(thin.len() < shape.len() / 4, "{}", thin.len());
            assert_eq!(thin.first(), shape.first());
            assert_eq!(thin.last(), shape.last());
            for &p in &shape {
                assert!(distance_to_line(p, &thin) <= tolerance + 1e-9);
            }
        }
        assert_eq!(simplify(&shape, 0.0).len(), shape.len());
    }

    #[test]
    fn nearest_finds_time_and_distance_between_vertices() {
        let path = circle(50.0, 1.0);
        let view = Viewport::fit(path.bounds(), 500.0, 500.0, 0.0);
        let target = path.position_at_distance(100.0).unwrap();
        let (sx, sy) = view.to_screen(target.x, target.y);
        let hit = path.nearest_on_screen(&view, sx, sy, 5.0).unwrap();
        assert!((hit.distance_m - 100.0).abs() < 0.01);
        assert!((hit.time_ms - target.time_ms).abs() < 1.0);
        // The centre is 50 m from everything.
        let (cx, cy) = view.to_screen(0.0, 50.0);
        assert!(path.nearest_on_screen(&view, cx, cy, 5.0).is_none());
        assert!(path.nearest(f64::NAN, 0.0).is_none());
    }

    #[test]
    fn projection_never_bridges_a_teleport() {
        let s = world_session(0..200, |i| {
            let jump = if i < 100 { 0.0 } else { 500.0 };
            (f64::from(i) * 0.3 + jump, 0.0, 9.0)
        });
        let path = TrackPath::from_session(&s, (0.0, 1e9)).unwrap();
        let view = Viewport::fit(path.bounds(), 560.0, 100.0, 0.0);
        let lines = path.project(&view, 0.5);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].len(), 2, "a straight thins to its ends");
        assert_eq!(svg_path_commands(&lines).matches('M').count(), 2);
        assert!(path.project_range(5000..6000, &view, 0.5).is_empty());
    }
}
