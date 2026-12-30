//! Building a [`TrackPath`] from a session.

use std::fmt;
use std::ops::Range;

use sde_core::position::is_plausible_move;
use sde_core::sampling::{gap_threshold_ms, speed_to_mps_factor};
use sde_core::{Channel, Session};

const EARTH_RADIUS_M: f64 = 6_371_008.8;
/// Samples closer together than this add no point, which drops standstill
/// jitter and most of the redundancy of a 333 Hz log.
const MIN_SPACING_M: f64 = 0.5;
/// GPS is noisier, so it needs a coarser step.
const GPS_MIN_SPACING_M: f64 = 1.0;
/// After lingering this long at one point, the moment of leaving is kept too,
/// so a linked cursor stands still instead of creeping to the next point.
const LINGER_MS: f64 = 500.0;
/// Half-width of the window gradient is measured over.
const GRADIENT_WINDOW_M: f64 = 10.0;
/// Half-widths of the window curvature is measured over.
const CURVATURE_WINDOW_M: f64 = 5.0;
const GPS_CURVATURE_WINDOW_M: f64 = 10.0;
/// Tightest radius reported is 2 m; anything less is reversing or noise.
const MAX_CURVATURE: f64 = 0.5;

/// Where a path's positions came from, best first.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PositionSource {
    /// Latitude and longitude, projected onto a local plane around this
    /// origin (equirectangular; good to well under 0.1% over a rally stage).
    Gps { origin_lat: f64, origin_lon: f64 },
    /// Game world position in metres.
    World,
    /// Integrated from speed and heading or yaw rate. The shape is
    /// recognisable but drifts, and height is unknown.
    DeadReckoning,
}

impl PositionSource {
    /// Whether the GUI should mark the map as approximate.
    #[must_use]
    pub fn is_approximate(self) -> bool {
        self == Self::DeadReckoning
    }

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Gps { .. } => "GPS",
            Self::World => "World position",
            Self::DeadReckoning => "Dead reckoning (approximate)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackError {
    /// No GPS, no world position, and no speed with heading or yaw rate.
    NoPosition,
    /// There is position data, but the car does not move in the range.
    NoMovement,
}

impl fmt::Display for TrackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoPosition => "the session has no channels a map can be drawn from",
            Self::NoMovement => "the car does not move in the chosen range",
        })
    }
}

impl std::error::Error for TrackError {}

/// One vertex of a path. All values are finite.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrackPoint {
    /// Session timecode in milliseconds.
    pub time_ms: f64,
    pub x: f64,
    pub y: f64,
    /// Metres along the path from its start. Teleports add nothing.
    pub distance_m: f64,
    pub elevation_m: Option<f64>,
    /// Rise over run: `0.1` is 10% uphill.
    pub gradient: Option<f64>,
    /// `1 / radius` in 1/m, positive for left turns.
    pub curvature: f64,
    pub speed_kmh: Option<f64>,
}

/// A position on the path between or at its vertices.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathPosition {
    pub time_ms: f64,
    pub x: f64,
    pub y: f64,
    pub distance_m: f64,
    pub elevation_m: Option<f64>,
}

/// The driven line over a time range.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackPath {
    /// Vertices in time order, at least two. Times strictly increase.
    pub points: Vec<TrackPoint>,
    /// Index ranges of `points` that are continuous. Consecutive ranges are
    /// separated by a teleport or a recording gap; never draw across them.
    pub segments: Vec<Range<usize>>,
    pub source: PositionSource,
}

/// A position sample on the map plane, before thinning.
#[derive(Clone, Copy)]
struct Sample {
    time: f64,
    x: f64,
    y: f64,
    elevation: Option<f64>,
}

type Samples = (Vec<Sample>, PositionSource);
/// Reads positions of one kind over a time range, if the session has them.
type Reader = fn(&Session, (f64, f64)) -> Option<Samples>;

impl TrackPath {
    /// Build the path over `range` (`(start_ms, end_ms)` timecodes) from the
    /// best position data that shows movement: GPS, then world position, then
    /// dead reckoning.
    ///
    /// The line is split at teleports and gaps. Vertices are about 0.5 m
    /// apart (1 m for GPS), or as far apart as the samples.
    ///
    /// # Errors
    ///
    /// [`TrackError`].
    pub fn from_session(session: &Session, range: (f64, f64)) -> Result<Self, TrackError> {
        let readers: [Reader; 3] = [gps_samples, world_samples, dead_reckoned_samples];
        let mut error = TrackError::NoPosition;
        for read in readers {
            let Some((samples, source)) = read(session, range) else {
                continue;
            };
            if let Some(path) = Self::from_samples(session, &samples, source) {
                return Ok(path);
            }
            error = TrackError::NoMovement;
        }
        Err(error)
    }

    fn from_samples(session: &Session, samples: &[Sample], source: PositionSource) -> Option<Self> {
        let speed = session
            .speed_channel()
            .and_then(|c| Some((c, speed_to_mps_factor(c)?)));
        let mps_at = |t: f64| speed.and_then(|(c, f)| Some(c.value_at(t)?.abs() * f));
        let times: Vec<f64> = samples.iter().map(|s| s.time).collect();
        let gap = gap_threshold_ms(&times);
        let is_gps = matches!(source, PositionSource::Gps { .. });
        let spacing = if is_gps {
            GPS_MIN_SPACING_M
        } else {
            MIN_SPACING_M
        };

        let mut points: Vec<TrackPoint> = Vec::new();
        let mut segments: Vec<Range<usize>> = Vec::new();
        let mut segment_start = 0;
        let push = |points: &mut Vec<TrackPoint>, s: &Sample, distance_m: f64| {
            points.push(TrackPoint {
                time_ms: s.time,
                x: s.x,
                y: s.y,
                distance_m,
                elevation_m: s.elevation,
                gradient: None,
                curvature: 0.0,
                speed_kmh: mps_at(s.time).map(|v| v * 3.6),
            });
        };
        let mut previous: Option<Sample> = None;
        for s in samples {
            let (Some(prev), Some(kept)) = (previous, points.last().copied()) else {
                push(&mut points, s, 0.0);
                previous = Some(*s);
                continue;
            };
            previous = Some(*s);
            let step = (s.x - prev.x).hypot(s.y - prev.y);
            let dt = s.time - prev.time;
            // Small steps are always plausible; skip their speed lookups.
            let teleport = !is_plausible_move(step, dt, Some(0.0)) && {
                let fastest = match (mps_at(prev.time), mps_at(s.time)) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                };
                !is_plausible_move(step, dt, fastest)
            };
            let since_kept = (prev.x - kept.x).hypot(prev.y - kept.y);
            if teleport || (dt > gap && step > spacing) {
                // Finish the old segment where the car really was, then start
                // afresh. A gap still counts as distance; a teleport does not.
                let mut distance = kept.distance_m;
                if prev.time > kept.time_ms {
                    distance += since_kept;
                    push(&mut points, &prev, distance);
                }
                if !teleport {
                    distance += step;
                }
                segments.push(segment_start..points.len());
                segment_start = points.len();
                push(&mut points, s, distance);
                continue;
            }
            let moved = (s.x - kept.x).hypot(s.y - kept.y);
            if moved < spacing {
                continue;
            }
            if prev.time - kept.time_ms > LINGER_MS {
                let distance = kept.distance_m + since_kept;
                push(&mut points, &prev, distance);
                push(&mut points, s, distance + step);
            } else {
                push(&mut points, s, kept.distance_m + moved);
            }
        }
        // End exactly where the range ends, so the cursor reaches it.
        if let (Some(last), Some(kept)) = (previous, points.last().copied()) {
            if last.time > kept.time_ms {
                let moved = (last.x - kept.x).hypot(last.y - kept.y);
                push(&mut points, &last, kept.distance_m + moved);
            }
        }
        segments.push(segment_start..points.len());

        let mut path = Self {
            points,
            segments,
            source,
        };
        if path.length_m() < spacing {
            return None;
        }
        path.measure(if is_gps {
            GPS_CURVATURE_WINDOW_M
        } else {
            CURVATURE_WINDOW_M
        });
        Some(path)
    }

    /// Fill in gradient and curvature, one segment at a time.
    fn measure(&mut self, curvature_window: f64) {
        for segment in &self.segments {
            let points = &mut self.points[segment.clone()];
            let gradients = windowed(points, GRADIENT_WINDOW_M, |a, _, c| {
                let run = c.distance_m - a.distance_m;
                Some((c.elevation_m? - a.elevation_m?) / run)
            });
            let curvatures = windowed(points, curvature_window, |a, b, c| Some(curvature(a, b, c)));
            for ((p, g), k) in points.iter_mut().zip(gradients).zip(curvatures) {
                p.gradient = g;
                p.curvature = k.unwrap_or(0.0);
            }
        }
    }

    /// Length of the driven line, in metres.
    #[must_use]
    pub fn length_m(&self) -> f64 {
        self.points.last().map_or(0.0, |p| p.distance_m)
    }

    /// Where the car was at `time_ms`. `None` outside the path's time range.
    /// Within a gap or teleport it stays where the car was last seen.
    #[must_use]
    pub fn position_at_time(&self, time_ms: f64) -> Option<PathPosition> {
        let i = self.points.partition_point(|p| p.time_ms <= time_ms);
        let a = self.points.get(i.checked_sub(1)?)?;
        let last = self.points.last()?;
        if !time_ms.is_finite() || time_ms > last.time_ms {
            return None;
        }
        let Some(b) = self.points.get(i).filter(|_| !self.starts_segment(i)) else {
            return Some(a.lerp(a, 0.0));
        };
        Some(a.lerp(b, (time_ms - a.time_ms) / (b.time_ms - a.time_ms)))
    }

    /// Direction of travel at `time_ms`, in radians counter-clockwise from the
    /// map's `x` axis. This is where the car goes, not where its nose points:
    /// in a slide the two differ. `None` outside the path's time range, and
    /// for a piece of path too short to have a direction.
    #[must_use]
    pub fn direction_at_time(&self, time_ms: f64) -> Option<f64> {
        /// Metres either side, so position noise does not turn the car.
        const REACH_M: f64 = 1.0;
        let here = self.position_at_time(time_ms)?;
        let i = self.points.partition_point(|p| p.time_ms <= time_ms) - 1;
        let segment = self.segments.iter().find(|s| s.contains(&i))?;
        let points = &self.points[segment.clone()];
        let i = i - segment.start;
        let far = |p: &&TrackPoint| (p.distance_m - here.distance_m).abs() >= REACH_M;
        let a = points[..=i].iter().rev().find(far).or(points.first())?;
        // Not from `i`: where points are far apart that would be `a` again.
        let b = points[i + 1..].iter().find(far).or(points.last())?;
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        (dx.hypot(dy) > 0.0).then(|| dy.atan2(dx))
    }

    /// First position at `distance_m` along the path. `None` outside
    /// `0..=length_m()`.
    #[must_use]
    pub fn position_at_distance(&self, distance_m: f64) -> Option<PathPosition> {
        if !(0.0..=self.length_m()).contains(&distance_m) {
            return None;
        }
        let i = self.points.partition_point(|p| p.distance_m < distance_m);
        let b = self.points.get(i)?;
        if i == 0 || self.starts_segment(i) || b.distance_m <= distance_m {
            return Some(b.lerp(b, 0.0));
        }
        let a = &self.points[i - 1];
        let frac = (distance_m - a.distance_m) / (b.distance_m - a.distance_m);
        Some(a.lerp(b, frac))
    }

    /// Whether point `i` begins a segment, so nothing joins it to `i - 1`.
    fn starts_segment(&self, i: usize) -> bool {
        self.segments.binary_search_by_key(&i, |s| s.start).is_ok()
    }
}

impl TrackPoint {
    pub(crate) fn lerp(&self, to: &Self, frac: f64) -> PathPosition {
        let mix = |a: f64, b: f64| a + (b - a) * frac;
        PathPosition {
            time_ms: mix(self.time_ms, to.time_ms),
            x: mix(self.x, to.x),
            y: mix(self.y, to.y),
            distance_m: mix(self.distance_m, to.distance_m),
            elevation_m: self.elevation_m.zip(to.elevation_m).map(|(a, b)| mix(a, b)),
        }
    }
}

/// Apply `f(behind, here, ahead)` at every point, with `behind` and `ahead`
/// the nearest vertices at least `window` metres away. Points too close to an
/// end for that take the value of the nearest point that has one. On a line
/// too short for the window, it shrinks to a third of the length.
fn windowed(
    points: &[TrackPoint],
    window: f64,
    f: impl Fn(&TrackPoint, &TrackPoint, &TrackPoint) -> Option<f64>,
) -> Vec<Option<f64>> {
    let n = points.len();
    let mut out = vec![None; n];
    if n < 2 {
        return out;
    }
    let total = points[n - 1].distance_m - points[0].distance_m;
    let window = window.min(total / 3.0);
    if window <= 0.0 {
        return out;
    }
    let (mut behind, mut ahead) = (0, 0);
    let mut valid: Option<Range<usize>> = None;
    for i in 0..n {
        let here = points[i].distance_m;
        while behind + 1 < i && points[behind + 1].distance_m <= here - window {
            behind += 1;
        }
        while ahead < n && points[ahead].distance_m < here + window {
            ahead += 1;
        }
        if ahead < n && points[behind].distance_m <= here - window {
            out[i] = f(&points[behind], &points[i], &points[ahead]).filter(|v| v.is_finite());
            valid = Some(valid.map_or(i, |r| r.start)..i + 1);
        }
    }
    match valid {
        Some(v) => {
            let (first, last) = (out[v.start], out[v.end - 1]);
            out[..v.start].fill(first);
            out[v.end..].fill(last);
        }
        // Too few vertices for a middle one: fall back to the two ends.
        None => out.fill(f(&points[0], &points[n / 2], &points[n - 1]).filter(|v| v.is_finite())),
    }
    out
}

/// Signed curvature of the circle through three points (Menger curvature).
fn curvature(a: &TrackPoint, b: &TrackPoint, c: &TrackPoint) -> f64 {
    let (ux, uy) = (b.x - a.x, b.y - a.y);
    let (vx, vy) = (c.x - b.x, c.y - b.y);
    let product = ux.hypot(uy) * vx.hypot(vy) * (c.x - a.x).hypot(c.y - a.y);
    if product <= 1e-9 {
        return 0.0;
    }
    (2.0 * (ux * vy - uy * vx) / product).clamp(-MAX_CURVATURE, MAX_CURVATURE)
}

fn in_range(t: f64, (start, end): (f64, f64)) -> bool {
    t >= start && t <= end
}

/// Samples of a channel in the range, finite and in increasing time order.
fn clean(channel: &Channel, range: (f64, f64)) -> Vec<(f64, f64)> {
    let mut out: Vec<(f64, f64)> = Vec::new();
    for (&t, &v) in channel.timecodes.iter().zip(&channel.values) {
        if in_range(t, range) && v.is_finite() && out.last().is_none_or(|&(p, _)| t > p) {
            out.push((t, v));
        }
    }
    out
}

fn gps_samples(session: &Session, range: (f64, f64)) -> Option<Samples> {
    let keys = &session.key_channel_map;
    let get = |name: &Option<String>| session.channels.get(name.as_ref()?);
    let (lat, lon) = (get(&keys.lat)?, get(&keys.long)?);
    let altitude = get(&keys.alt);
    let to_degrees = |c: &Channel, v: f64| {
        if c.units.to_lowercase().contains("rad") {
            v.to_degrees()
        } else {
            v
        }
    };

    let fixes: Vec<(f64, f64, f64)> = clean(lat, range)
        .into_iter()
        .filter_map(|(t, v)| Some((t, to_degrees(lat, v), to_degrees(lon, lon.value_at(t)?))))
        // (0, 0) is what receivers and sims report without a fix.
        .filter(|&(_, la, lo)| la.abs() <= 90.0 && lo.abs() <= 360.0 && (la != 0.0 || lo != 0.0))
        .collect();
    let &(_, origin_lat, origin_lon) = fixes.first()?;
    let metres_per_degree = EARTH_RADIUS_M.to_radians();
    let lon_scale = metres_per_degree * origin_lat.to_radians().cos();
    let samples = fixes
        .into_iter()
        .map(|(t, la, lo)| Sample {
            time: t,
            // Wrapped, so a track across the date line stays in one piece.
            x: ((lo - origin_lon + 540.0).rem_euclid(360.0) - 180.0) * lon_scale,
            y: (la - origin_lat) * metres_per_degree,
            elevation: altitude.and_then(|c| c.value_at(t)),
        })
        .collect();
    let source = PositionSource::Gps {
        origin_lat,
        origin_lon,
    };
    Some((samples, source))
}

/// Undo the projection of [`gps_samples`]: map metres to `(lon, lat)`.
pub(crate) fn to_lon_lat(x: f64, y: f64, origin_lat: f64, origin_lon: f64) -> (f64, f64) {
    let metres_per_degree = EARTH_RADIUS_M.to_radians();
    let lon = origin_lon + x / (metres_per_degree * origin_lat.to_radians().cos());
    (
        (lon + 540.0).rem_euclid(360.0) - 180.0,
        origin_lat + y / metres_per_degree,
    )
}

fn world_samples(session: &Session, range: (f64, f64)) -> Option<Samples> {
    let world = session.world_track()?;
    let samples: Vec<Sample> = (0..world.timecodes.len())
        .filter(|&i| in_range(world.timecodes[i], range))
        .map(|i| Sample {
            time: world.timecodes[i],
            // See the crate documentation: Z across, X up.
            x: world.z[i],
            y: world.x[i],
            elevation: Some(world.y[i]),
        })
        .collect();
    (!samples.is_empty()).then_some((samples, PositionSource::World))
}

/// Yaw-rate channels, taken as positive to the left.
const YAW_RATE_NAMES: &[&str] = &["YawRate", "Yaw Rate", "ROTY"];

/// Integrate speed along the direction of travel.
///
/// `heading` is AC Rally's (clockwise). A yaw rate is integrated from an
/// arbitrary starting direction; its sign convention is assumed, so a map
/// built that way could come out mirrored.
fn dead_reckoned_samples(session: &Session, range: (f64, f64)) -> Option<Samples> {
    let speed = session.speed_channel()?;
    let factor = speed_to_mps_factor(speed)?;
    let speeds = clean(speed, range);
    let direction = direction_channel(session, range)?;
    let gap = gap_threshold_ms(&speeds.iter().map(|s| s.0).collect::<Vec<_>>());

    let mut out: Vec<Sample> = Vec::with_capacity(speeds.len());
    let (mut x, mut y) = (0.0, 0.0);
    let mut previous: Option<(f64, f64)> = None;
    for (t, v) in speeds {
        let mps = v.abs() * factor;
        if let Some((t0, v0)) = previous {
            if t - t0 <= gap {
                if let Some(angle) = direction.value_at(0.5 * (t + t0)) {
                    let d = 0.5 * (mps + v0) * (t - t0) / 1000.0;
                    x += d * angle.cos();
                    y += d * angle.sin();
                }
            }
        }
        previous = Some((t, mps));
        out.push(Sample {
            time: t,
            x,
            y,
            elevation: None,
        });
    }
    (!out.is_empty()).then_some((out, PositionSource::DeadReckoning))
}

/// Map direction (radians, counter-clockwise from +x) over time, without
/// jumps at the ±180° wrap.
fn direction_channel(session: &Session, range: (f64, f64)) -> Option<Channel> {
    if let Some(direction) = logged_direction(session, range) {
        return Some(direction);
    }
    let rate = YAW_RATE_NAMES
        .iter()
        .filter_map(|n| session.channels.get(*n))
        .find(|c| c.varies())?;
    let (mut t, mut angle) = (Vec::new(), Vec::new());
    let mut total = 0.0;
    let mut previous: Option<(f64, f64)> = None;
    for (time, v) in clean(rate, range) {
        let v = to_radians(rate, v);
        if let Some((t0, v0)) = previous {
            total += 0.5 * (v + v0) * (time - t0) / 1000.0;
        }
        previous = Some((time, v));
        t.push(time);
        angle.push(total);
    }
    (!t.is_empty()).then(|| direction(t, angle))
}

fn direction(timecodes: Vec<f64>, values: Vec<f64>) -> Channel {
    Channel {
        name: "direction".into(),
        units: "rad".into(),
        dec_pts: 4,
        interpolate: true,
        timecodes,
        values,
    }
}

fn to_radians(c: &Channel, v: f64) -> f64 {
    if c.units.to_lowercase().contains("deg") {
        v.to_radians()
    } else {
        v
    }
}

/// Where the car's nose points according to the simulator, in radians
/// counter-clockwise from the map's `x` axis, without jumps at the wrap:
/// AC Rally's `heading`, or RBR's `yaw`. `None` if there is no such channel
/// or it never changes.
///
/// Only matches paths from world position or dead reckoning. A GPS map has
/// its own axes.
#[must_use]
pub fn logged_direction(session: &Session, range: (f64, f64)) -> Option<Channel> {
    use std::f64::consts::{PI, TAU};
    let get = |name: &str| session.channels.get(name).filter(|c| c.varies());
    // NGP measures yaw clockwise from the car's Y axis, which points
    // backwards. Other programs' `yaw` can mean anything, so its companion
    // has to be there.
    let ngp = || get("yaw").filter(|_| session.channels.contains_key("position.x"));
    let (channel, offset) = get("heading")
        .map(|c| (c, 0.0))
        .or_else(|| ngp().map(|c| (c, PI)))?;
    let (t, mut angle): (Vec<f64>, Vec<f64>) = clean(channel, range)
        .into_iter()
        .map(|(t, v)| (t, offset - to_radians(channel, v)))
        .unzip();
    for i in 1..angle.len() {
        let turn = (angle[i] - angle[i - 1] + PI).rem_euclid(TAU) - PI;
        angle[i] = angle[i - 1] + turn;
    }
    (!t.is_empty()).then(|| direction(t, angle))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{channel, circle, session, world_session};
    use std::f64::consts::{PI, TAU};

    const ALL: (f64, f64) = (f64::NEG_INFINITY, f64::INFINITY);

    #[test]
    fn direction_of_travel_goes_round_with_the_path() {
        for side in [1.0, -1.0] {
            let path = circle(50.0, side);
            let end = path.points.last().unwrap().time_ms;
            for share in [0.0, 0.25, 0.6, 1.0] {
                let direction = path.direction_at_time(share * end).unwrap();
                let error = (direction - side * share * TAU + PI).rem_euclid(TAU) - PI;
                assert!(error.abs() < 0.05, "{side} {share}: {error}");
            }
            assert_eq!(path.direction_at_time(-1.0), None);
        }
    }

    #[test]
    fn points_far_apart_have_a_direction_between_them() {
        let mut path = circle(50.0, 1.0);
        path.points = path.points.iter().step_by(20).cloned().collect();
        path.segments = vec![0..path.points.len()];
        let (a, b) = (&path.points[3], &path.points[4]);
        assert!(b.distance_m - a.distance_m > 5.0);
        let chord = (b.y - a.y).atan2(b.x - a.x);
        for share in [0.3, 0.5, 0.7] {
            let time_ms = a.time_ms + share * (b.time_ms - a.time_ms);
            let direction = path.direction_at_time(time_ms).unwrap();
            assert!((direction - chord).abs() < 1e-9, "{share}: {direction}");
        }
    }

    #[test]
    fn a_circle_has_its_radius_length_and_sign() {
        let path = circle(50.0, 1.0);
        assert_eq!(path.segments.len(), 1);
        assert!((path.length_m() - TAU * 50.0).abs() < 0.5);
        for p in &path.points {
            assert!((p.curvature - 0.02).abs() < 1e-4, "{}", p.curvature);
        }
        assert!(circle(50.0, -1.0).points.iter().all(|p| p.curvature < 0.0));
    }

    #[test]
    fn a_steady_climb_has_a_constant_gradient() {
        let s = world_session(0..1000, |i| {
            let d = f64::from(i) * 0.3;
            (d, 0.0, 100.0 + 0.08 * d)
        });
        let path = TrackPath::from_session(&s, ALL).unwrap();
        for p in &path.points {
            assert!((p.gradient.unwrap() - 0.08).abs() < 1e-9);
            assert!(p.curvature.abs() < 1e-9);
        }
    }

    #[test]
    fn a_teleport_splits_the_line_and_adds_no_distance() {
        let s = world_session(0..200, |i| {
            let d = f64::from(i) * 0.3;
            (if i < 100 { d } else { d + 500.0 }, 0.0, 9.0)
        });
        let path = TrackPath::from_session(&s, ALL).unwrap();
        assert_eq!(path.segments.len(), 2);
        assert!((path.length_m() - (0.3 * 198.0)).abs() < 1e-6);
        // Mid-jump the car is still where it was.
        let mid = path.position_at_time(995.0).unwrap();
        assert!((mid.x - 29.7).abs() < 1e-6, "{mid:?}");
    }

    #[test]
    fn a_recording_gap_splits_the_line() {
        // 30 m/s throughout, but 10 s of samples are missing.
        let mut s = world_session(0..200, |i| {
            let d = f64::from(i) * 0.3;
            (if i < 100 { d } else { d + 300.0 }, 0.0, 9.0)
        });
        for c in s.channels.values_mut() {
            for t in c.timecodes.iter_mut().skip(100) {
                *t += 10_000.0;
            }
        }
        let path = TrackPath::from_session(&s, ALL).unwrap();
        assert_eq!(path.segments.len(), 2);
        assert!((path.length_m() - (300.0 + 0.3 * 199.0)).abs() < 1e-6);
    }

    #[test]
    fn a_standstill_does_not_smear_the_cursor() {
        // Drive 30 m, wait 10 s, drive on.
        let s = world_session(0..1200, |i| {
            let moving = if i < 100 { i } else { i.max(1100) - 1000 };
            (f64::from(moving) * 0.3, 0.0, 9.0)
        });
        let path = TrackPath::from_session(&s, ALL).unwrap();
        let waiting = path.position_at_time(10_900.0).unwrap();
        assert!((waiting.x - 30.0).abs() < 0.6, "{waiting:?}");
        assert_eq!(path.position_at_time(-1.0), None);
        assert_eq!(path.position_at_time(12_000.0), None);
        assert_eq!(path.position_at_time(f64::NAN), None);
        let half = path.position_at_distance(path.length_m() / 2.0).unwrap();
        assert!((half.distance_m - path.length_m() / 2.0).abs() < 1e-9);
        assert_eq!(path.position_at_distance(1e9), None);
    }

    #[test]
    fn gps_projects_to_metres_and_back() {
        // 100 m east then 100 m north at 60° N, where a degree of longitude
        // is half as long, starting just west of the date line.
        let deg = 100.0 / EARTH_RADIUS_M.to_radians();
        let n = 50;
        let t: Vec<f64> = (0..=2 * n).map(|i| f64::from(i) * 100.0).collect();
        let lon: Vec<f64> = (0..=2 * n)
            .map(|i| 179.999 + 2.0 * deg * f64::from(i.min(n)) / f64::from(n))
            .map(|v| if v > 180.0 { v - 360.0 } else { v })
            .collect();
        let lat: Vec<f64> = (0..=2 * n)
            .map(|i| 60.0 + deg * f64::from((i - n).max(0)) / f64::from(n))
            .collect();
        let mut s = session(vec![
            channel("Lat", "deg", &t, &lat),
            channel("Lon", "deg", &t, &lon),
        ]);
        s.key_channel_map.lat = Some("Lat".into());
        s.key_channel_map.long = Some("Lon".into());
        let path = TrackPath::from_session(&s, ALL).unwrap();
        let end = path.points.last().unwrap();
        assert!((end.x - 100.0).abs() < 0.01 && (end.y - 100.0).abs() < 0.01);
        assert_eq!(path.segments.len(), 1);
        let PositionSource::Gps {
            origin_lat,
            origin_lon,
        } = path.source
        else {
            panic!("expected GPS, got {:?}", path.source);
        };
        let (lo, la) = to_lon_lat(end.x, end.y, origin_lat, origin_lon);
        assert!((lo - lon[100]).abs() < 1e-9 && (la - lat[100]).abs() < 1e-9);
    }

    #[test]
    fn dead_reckoning_closes_a_circle_across_the_heading_wrap() {
        // 10 m/s around a 50 m radius, turning left: heading falls.
        let period = TAU * 50.0 / 10.0;
        let t: Vec<f64> = (0..=1000).map(|i| period * f64::from(i)).collect();
        let heading: Vec<f64> = (0..=1000)
            .map(|i| (-TAU * f64::from(i) / 1000.0 + PI).rem_euclid(TAU) - PI)
            .collect();
        let mut s = session(vec![
            channel("speed", "m/s", &t, &vec![10.0; t.len()]),
            channel("heading", "rad", &t, &heading),
        ]);
        s.key_channel_map.speed = Some("speed".into());
        let path = TrackPath::from_session(&s, ALL).unwrap();
        assert!(path.source.is_approximate());
        let end = path.points.last().unwrap();
        assert!(end.x.hypot(end.y) < 0.1, "{end:?}");
        assert!(path
            .points
            .iter()
            .all(|p| (p.curvature - 0.02).abs() < 1e-3));

        // The same drive described by a yaw rate.
        s.channels.remove("heading");
        let mut rates = vec![0.2; t.len()];
        rates[0] = 0.200_001;
        let rate = channel("YawRate", "rad/s", &t, &rates);
        s.channels.insert("YawRate".into(), rate);
        let path = TrackPath::from_session(&s, ALL).unwrap();
        let end = path.points.last().unwrap();
        assert!(end.x.hypot(end.y) < 0.1, "{end:?}");
        assert!(path.points[path.points.len() / 2].curvature > 0.0);
    }

    #[test]
    fn unusable_sessions_are_errors() {
        let from = |s: &Session, range| TrackPath::from_session(s, range).unwrap_err();
        assert_eq!(from(&session(vec![]), ALL), TrackError::NoPosition);
        let parked = world_session(0..100, |_| (5.0, 5.0, 5.0));
        assert_eq!(from(&parked, ALL), TrackError::NoMovement);
        let moving = world_session(0..100, |i| (f64::from(i) * 0.3, 0.0, 9.0));
        assert_eq!(from(&moving, (5e6, 6e6)), TrackError::NoPosition);
        assert_eq!(from(&moving, (f64::NAN, 1.0)), TrackError::NoPosition);
        assert_eq!(from(&moving, (0.0, 0.0)), TrackError::NoMovement);
        let nan = world_session(0..100, |_| (f64::NAN, 0.0, 0.0));
        assert_eq!(from(&nan, ALL), TrackError::NoPosition);
    }
}
