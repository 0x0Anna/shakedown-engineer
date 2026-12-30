//! The road as driven, worked out from telemetry: a strip along the car's
//! path with the height, slope and bank of the ground, and its elevation
//! profile.
//!
//! It is only as wide as the car, and it follows the driven line, not the
//! middle of the road. Where the recording lacks height or ground, or the path
//! is broken by a reset or a recovery, the strip is left open.

use sde_core::{Channel, Session};
use sde_gis::{svg_path_commands, TrackError, TrackPoint};

use crate::{CarPose, GroundSource, Replay};

/// Usual distance between stations, in metres.
pub const STATION_SPACING_M: f64 = 1.0;
/// A damaged or very long recording gets a wider spacing instead of more
/// stations than this.
const MAX_STATIONS: u32 = 50_000;
/// Height must change by this much to count as climbing or descending, so
/// that noise and the car's own bobbing do not add up.
const CLIMB_STEP_M: f64 = 0.5;
/// The least height a profile drawing spans, so that a flat stage looks flat.
const MIN_PROFILE_SPAN_M: f64 = 20.0;
/// The direction of travel is taken from path points this far either side, so
/// that position noise does not turn the road.
const DIRECTION_REACH_M: f64 = 1.0;
/// Ground said to be steeper than this is damaged data, not road.
const STEEPEST_ROAD_DEG: f64 = 45.0;

/// What [`Station::height_m`] is the height of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeightOf {
    /// The ground, as the mean of the tyre contact points.
    Ground,
    /// The car's own reference point, which rides above the ground (about
    /// 0.4 m in RBR) and rises with jumps.
    Car,
}

/// The road at one distance along the path.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Station {
    /// Metres along the path, as [`TrackPoint::distance_m`].
    pub distance_m: f64,
    pub time_ms: f64,
    /// Middle of the strip on the map, which is where the car was.
    pub x: f64,
    pub y: f64,
    /// See [`Road::height_of`].
    pub height_m: f64,
    /// Edges as `[x, y, height]`, left and right of the direction of travel.
    pub left: [f64; 3],
    pub right: [f64; 3],
    /// Along the direction of travel: positive is uphill.
    pub slope_deg: f64,
    /// Across the direction of travel: positive is higher on the left.
    pub bank_deg: f64,
}

/// The road under one range of a [`Replay`].
#[derive(Debug, Clone, PartialEq)]
pub struct Road {
    /// Continuous stretches of at least two stations, in driving order. Never
    /// draw from one to the next.
    pub pieces: Vec<Vec<Station>>,
    pub height_of: HeightOf,
    /// Distance between stations; the last of a piece may be closer.
    pub spacing_m: f64,
    /// Length of the whole path, including what has no road.
    pub length_m: f64,
}

/// Height over distance.
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    /// `(distance, height)` in metres, one line per piece of road.
    pub pieces: Vec<Vec<(f64, f64)>>,
    pub height_of: HeightOf,
    pub length_m: f64,
    /// Lowest and highest, or `None` without any road.
    pub height_range_m: Option<(f64, f64)>,
    /// Total rise and fall within the pieces; what happens in a gap is unknown.
    pub climb_m: f64,
    pub descent_m: f64,
}

impl Road {
    /// The road of range `range` of `replay`, which was made from `session`,
    /// with a station every `spacing_m` metres ([`STATION_SPACING_M`] if that
    /// is not a positive number).
    ///
    /// # Errors
    ///
    /// As [`Replay::path`]. A path without height or ground gives an empty
    /// road, not an error.
    pub fn new(
        session: &Session,
        replay: &Replay,
        range: usize,
        spacing_m: f64,
    ) -> Result<Self, TrackError> {
        let path = replay.path(range)?;
        let geometry = replay.geometry();
        let half_width = (geometry.front_track_mm + geometry.rear_track_mm) / 4000.0;
        let length_m = path.length_m();
        let wanted = if spacing_m.is_finite() && spacing_m > 0.0 {
            spacing_m
        } else {
            STATION_SPACING_M
        };
        let spacing_m = wanted.max(length_m / f64::from(MAX_STATIONS));
        let mut road = Self {
            pieces: Vec::new(),
            height_of: HeightOf::Car,
            spacing_m,
            length_m,
        };
        if !spacing_m.is_finite() {
            return Ok(road);
        }

        let contacts = contact_heights(session);
        let mut room = MAX_STATIONS;
        for segment in &path.segments {
            let points = &path.points[segment.clone()];
            let mut piece = Vec::new();
            for at in every(points, spacing_m) {
                if room == 0 {
                    break;
                }
                room -= 1;
                let pose = replay.pose(range, at.time_ms);
                let station = surface(&pose, &at, contacts.as_ref()).map(|s| {
                    let (sin, cos) = s.travel.sin_cos();
                    let (dx, dy) = (-sin * half_width, cos * half_width);
                    let rise = s.across * half_width;
                    road.height_of = s.height_of;
                    Station {
                        distance_m: at.distance_m,
                        time_ms: at.time_ms,
                        x: at.x,
                        y: at.y,
                        height_m: s.height_m,
                        left: [at.x + dx, at.y + dy, s.height_m + rise],
                        right: [at.x - dx, at.y - dy, s.height_m - rise],
                        slope_deg: s.along.atan().to_degrees(),
                        bank_deg: s.across.atan().to_degrees(),
                    }
                });
                match station {
                    Some(station) => piece.push(station),
                    None => road.close(&mut piece),
                }
            }
            road.close(&mut piece);
        }
        Ok(road)
    }

    /// Keep `piece` if it is long enough to be a strip, and start another.
    fn close(&mut self, piece: &mut Vec<Station>) {
        if piece.len() > 1 {
            self.pieces.push(std::mem::take(piece));
        }
        piece.clear();
    }

    #[must_use]
    pub fn profile(&self) -> Profile {
        let pieces: Vec<Vec<(f64, f64)>> = self
            .pieces
            .iter()
            .map(|p| p.iter().map(|s| (s.distance_m, s.height_m)).collect())
            .collect();
        let height_range_m = pieces.iter().flatten().fold(None, |range, &(_, h)| {
            let (low, high) = range.unwrap_or((h, h));
            Some((f64::min(low, h), f64::max(high, h)))
        });
        let (mut climb_m, mut descent_m) = (0.0, 0.0);
        for piece in &pieces {
            let (up, down) = climbed(piece);
            climb_m += up;
            descent_m += down;
        }
        Profile {
            pieces,
            height_of: self.height_of,
            length_m: self.length_m,
            height_range_m,
            climb_m,
            descent_m,
        }
    }
}

impl Profile {
    /// SVG path commands of the profile, one line per piece: distance from 0 to
    /// the path's length across `0..width_px`, height up `0..height_px`. A
    /// stage flatter than 20 m is centred and not stretched to the full height.
    #[must_use]
    pub fn path_commands(&self, width_px: f64, height_px: f64) -> String {
        let Some(to_screen) = self.scale(width_px, height_px) else {
            return String::new();
        };
        let lines: Vec<Vec<(f64, f64)>> = self
            .pieces
            .iter()
            .map(|p| p.iter().map(|&(d, h)| to_screen(d, h)).collect())
            .collect();
        svg_path_commands(&lines)
    }

    /// Where `distance_m` is on the drawing of [`Profile::path_commands`], for
    /// a cursor. `None` where there is no road.
    #[must_use]
    pub fn point_at(&self, distance_m: f64, width_px: f64, height_px: f64) -> Option<(f64, f64)> {
        let to_screen = self.scale(width_px, height_px)?;
        let piece = self.pieces.iter().find(|p| {
            let ends = p.first().zip(p.last());
            ends.is_some_and(|(a, b)| (a.0..=b.0).contains(&distance_m))
        })?;
        let after = piece.partition_point(|p| p.0 <= distance_m);
        let (d0, h0) = *piece.get(after.checked_sub(1)?)?;
        let (d1, h1) = piece.get(after).copied().unwrap_or((d0, h0));
        let share = if d1 > d0 {
            (distance_m - d0) / (d1 - d0)
        } else {
            0.0
        };
        Some(to_screen(distance_m, h0 + (h1 - h0) * share))
    }

    fn scale(&self, width_px: f64, height_px: f64) -> Option<impl Fn(f64, f64) -> (f64, f64)> {
        let (low, high) = self.height_range_m?;
        let length = self.length_m;
        if length <= 0.0 {
            return None;
        }
        let middle = (low + high) / 2.0;
        let span = (high - low).max(MIN_PROFILE_SPAN_M);
        Some(move |d: f64, h: f64| {
            (
                d / length * width_px,
                (0.5 - (h - middle) / span) * height_px,
            )
        })
    }
}

/// Total rise and fall of one line, counting a change only once it reaches
/// [`CLIMB_STEP_M`].
fn climbed(line: &[(f64, f64)]) -> (f64, f64) {
    let (mut up, mut down) = (0.0, 0.0);
    let Some(&(_, mut from)) = line.first() else {
        return (up, down);
    };
    for &(_, height) in line {
        let change = height - from;
        if change.abs() >= CLIMB_STEP_M {
            up += change.max(0.0);
            down -= change.min(0.0);
            from = height;
        }
    }
    (up, down)
}

/// Where the car was at one distance.
struct Place {
    distance_m: f64,
    time_ms: f64,
    x: f64,
    y: f64,
    elevation_m: Option<f64>,
    /// Direction of travel, radians counter-clockwise from the map's `x` axis.
    travel: Option<f64>,
}

/// A [`Place`] every `spacing` metres along one continuous stretch of path,
/// and at its end.
fn every(points: &[TrackPoint], spacing: f64) -> impl Iterator<Item = Place> + '_ {
    let first = points.first().map_or(0.0, |p| p.distance_m);
    let last = points.last().map_or(0.0, |p| p.distance_m);
    let mut step = 0_u32;
    let mut done = points.len() < 2;
    std::iter::from_fn(move || {
        if done {
            return None;
        }
        let mut distance_m = first + f64::from(step) * spacing;
        step += 1;
        // A station this close to the end would only double it.
        if distance_m >= last - 0.01 * spacing {
            distance_m = last;
            done = true;
        }
        Some(place(points, distance_m))
    })
}

/// `points` has at least two.
fn place(points: &[TrackPoint], distance_m: f64) -> Place {
    // The number of points short of `d`.
    let short_of = |d: f64| points.partition_point(|p| p.distance_m < d);
    let end = points.len() - 1;
    let after = short_of(distance_m).clamp(1, end);
    let (a, b) = (&points[after - 1], &points[after]);
    let run = b.distance_m - a.distance_m;
    let share = if run > 0.0 {
        ((distance_m - a.distance_m) / run).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mix = |a: f64, b: f64| a + (b - a) * share;
    // Not `TrackPath::direction_at_time`, which has no answer between points
    // that are far apart.
    let behind = short_of(distance_m - DIRECTION_REACH_M).saturating_sub(1);
    let ahead = short_of(distance_m + DIRECTION_REACH_M).min(end);
    let (from, to) = (&points[behind.min(after - 1)], &points[ahead.max(after)]);
    let (dx, dy) = (to.x - from.x, to.y - from.y);
    Place {
        distance_m,
        time_ms: mix(a.time_ms, b.time_ms),
        x: mix(a.x, b.x),
        y: mix(a.y, b.y),
        elevation_m: a.elevation_m.zip(b.elevation_m).map(|(a, b)| mix(a, b)),
        travel: (dx.hypot(dy) > 0.0).then(|| dy.atan2(dx)),
    }
}

/// The ground at one moment, turned into the direction of travel.
struct Surface {
    /// Radians, counter-clockwise from the map's `x` axis.
    travel: f64,
    height_m: f64,
    height_of: HeightOf,
    /// Rise over run along and, to the left, across the direction of travel.
    along: f64,
    across: f64,
}

fn surface(pose: &CarPose, at: &Place, contacts: Option<&[&Channel; 4]>) -> Option<Surface> {
    let ground = pose.ground?;
    let yaw = pose.yaw?.rad;
    let travel = at.travel?;
    let steepest = ground.slope_deg.abs().max(ground.bank_deg.abs());
    if steepest > STEEPEST_ROAD_DEG {
        return None;
    }
    let (height_m, height_of) = match (ground.source, contacts) {
        (GroundSource::ContactPoints, Some(wheels)) => {
            let mut sum = 0.0;
            for wheel in wheels {
                sum += wheel.value_at(pose.time_ms)?;
            }
            (sum / 4.0, HeightOf::Ground)
        }
        _ => (at.elevation_m?, HeightOf::Car),
    };
    // The ground is measured along and across the way the car points, which in
    // a slide is not the way it goes. Treat it as a plane and turn it.
    let (ahead, left) = (
        ground.slope_deg.to_radians().tan(),
        ground.bank_deg.to_radians().tan(),
    );
    let (sin, cos) = (travel - yaw).sin_cos();
    height_m.is_finite().then_some(Surface {
        travel,
        height_m,
        height_of,
        along: ahead * cos + left * sin,
        across: left * cos - ahead * sin,
    })
}

/// The heights of AC Rally's four contact points, under the names its CSV and
/// `.ld` exports give them. They are read here and not from the path, whose
/// height in a `.ld` is `car_pos_y`: the mean of these in current exports, but
/// the car's own position, higher up, in older ones.
fn contact_heights(session: &Session) -> Option<[&Channel; 4]> {
    let find = |wheel: &str| {
        let channels = &session.channels;
        let csv = format!("tyre_contact_point_{wheel}_y");
        let ld = format!("tyre_contact_y_{}", wheel.to_lowercase());
        channels.get(&csv).or_else(|| channels.get(&ld))
    };
    Some([find("FL")?, find("FR")?, find("RL")?, find("RR")?])
}
