//! A g-g scope: where the car's acceleration is, in the friction circle.
//!
//! Up is accelerating, down braking, and right is a right turn: the direction
//! the tyres push the car.

use std::collections::BTreeSet;

use sde_analysis::{AnalysisConfig, Resolver, Role, Signal};
use sde_core::Session;
use sde_gis::{svg_path_commands, TrackPath};

use crate::draw::circle;
use crate::pose::{bend_sign, sample};

const STANDARD_GRAVITY: f64 = 9.806_65;
/// One point per this many milliseconds, each the mean over
/// [`HALF_WINDOW_MS`] either side: raw g is mostly vibration.
const STEP_MS: f64 = 20.0;
/// 24 hours. Longer means a damaged timestamp, not a longer drive.
const MAX_STEPS: f64 = 24.0 * 3600.0 * 1000.0 / STEP_MS;
const HALF_WINDOW_MS: f64 = 50.0;
/// Speed is compared this far either side to get acceleration from it.
const SPEED_REACH_MS: f64 = 150.0;
const TAIL_MS: f64 = 1500.0;
const RING_G: f64 = 0.5;
/// A crash must not shrink the rest to a speck.
const MAX_FULL_SCALE_G: f64 = 3.0;

/// Drawings are this wide and high.
pub const SIZE: f64 = 200.0;
const RADIUS: f64 = 94.0;
/// Side of the cells samples are counted in, so a long run stays light.
const CELL: f64 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForceSource {
    Recorded,
    /// From speed, and for lateral g also from the bends of the path.
    Estimated,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Force {
    pub right_g: f64,
    pub forward_g: f64,
}

impl Force {
    #[must_use]
    pub fn total_g(self) -> f64 {
        self.right_g.hypot(self.forward_g)
    }
}

/// Lateral and longitudinal g over a session.
pub struct Scope {
    start_ms: f64,
    /// One per [`STEP_MS`]; `None` where the recording has a hole.
    forces: Vec<Option<Force>>,
    pub lateral: ForceSource,
    pub longitudinal: ForceSource,
    /// False if the log does not show which sign of lateral g is right.
    pub sides_known: bool,
    /// g at the rim. Anything beyond is drawn on the rim.
    pub full_scale_g: f64,
}

struct Series {
    timecodes: Vec<f64>,
    values: Vec<f64>,
}

impl Series {
    fn scaled(signal: Signal, factor: f64) -> Self {
        Self {
            values: signal.values.iter().map(|v| v * factor).collect(),
            timecodes: signal.timecodes,
        }
    }

    fn mean_around(&self, t: f64) -> Option<f64> {
        let from = self.timecodes.partition_point(|&x| x < t - HALF_WINDOW_MS);
        let to = self.timecodes.partition_point(|&x| x <= t + HALF_WINDOW_MS);
        let window = self.values.get(from..to).filter(|w| !w.is_empty());
        #[allow(clippy::cast_precision_loss)]
        window.map_or_else(
            || sample(&self.timecodes, &self.values, t),
            |w| Some(w.iter().sum::<f64>() / w.len() as f64),
        )
    }
}

impl Scope {
    /// `None` unless both directions are recorded or can be worked out.
    pub(crate) fn new(
        session: &Session,
        paths: &[&TrackPath],
        config: &AnalysisConfig,
    ) -> Option<Self> {
        let resolver = Resolver::new(session, &config.channels);
        let speed = resolver.signal(Role::Speed).ok();

        let rbr = rbr_force(session, "x").zip(rbr_force(session, "y"));
        let recorded = resolver.signal(Role::LateralG).ok();
        let sign = recorded.as_ref().and_then(|s| {
            // AC Rally's is known: positive in a left turn.
            if s.channel == "g_force_x" {
                Some(-1.0)
            } else {
                bend_sign(s, paths.iter().copied())
            }
        });
        let (rbr_right, rbr_forward) = rbr.unzip();
        let (right, lateral, sides_known) = match (recorded, sign) {
            (None, _) if rbr_right.is_some() => (rbr_right?, ForceSource::Recorded, true),
            (Some(s), Some(sign)) => (Series::scaled(s, sign), ForceSource::Recorded, true),
            (Some(s), None) => (Series::scaled(s, 1.0), ForceSource::Recorded, false),
            (None, _) => {
                let estimate = lateral_from_path(speed.as_ref()?, paths)?;
                (estimate, ForceSource::Estimated, true)
            }
        };
        let (forward, longitudinal) = match (resolver.signal(Role::LongitudinalG), rbr_forward) {
            (Ok(s), _) => (Series::scaled(s, 1.0), ForceSource::Recorded),
            (Err(_), Some(s)) => (s, ForceSource::Recorded),
            (Err(_), None) => (acceleration(speed.as_ref()?), ForceSource::Estimated),
        };

        let start_ms = right.timecodes.first()?.max(*forward.timecodes.first()?);
        let end_ms = right.timecodes.last()?.min(*forward.timecodes.last()?);
        let steps = ((end_ms - start_ms) / STEP_MS).floor();
        if !(0.0..=MAX_STEPS).contains(&steps) {
            return None;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let forces: Vec<Option<Force>> = (0..=steps as u32)
            .map(|i| {
                let t = start_ms + f64::from(i) * STEP_MS;
                let force = right.mean_around(t).zip(forward.mean_around(t));
                force.map(|(right_g, forward_g)| Force { right_g, forward_g })
            })
            .collect();
        let mut totals: Vec<f64> = forces.iter().flatten().map(|f| f.total_g()).collect();
        if totals.is_empty() {
            return None;
        }
        totals.sort_by(f64::total_cmp);
        let most = totals[(totals.len() - 1) * 99 / 100];
        Some(Self {
            start_ms,
            forces,
            lateral,
            longitudinal,
            sides_known,
            full_scale_g: ((most / RING_G).ceil() * RING_G).clamp(1.0, MAX_FULL_SCALE_G),
        })
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn index(&self, time_ms: f64) -> usize {
        ((time_ms - self.start_ms) / STEP_MS).round().max(0.0) as usize
    }

    #[must_use]
    pub fn at(&self, time_ms: f64) -> Option<Force> {
        if time_ms < self.start_ms - STEP_MS {
            return None;
        }
        *self.forces.get(self.index(time_ms))?
    }

    fn place(&self, force: Force) -> (f64, f64) {
        let scale = RADIUS / self.full_scale_g.max(force.total_g());
        (
            SIZE / 2.0 + force.right_g * scale,
            SIZE / 2.0 - force.forward_g * scale,
        )
    }

    /// Cross hairs, and a ring every 0.5 g out to the full scale.
    #[must_use]
    pub fn grid(&self) -> String {
        let (middle, near, far) = (SIZE / 2.0, SIZE / 2.0 - RADIUS, SIZE / 2.0 + RADIUS);
        let mut lines = vec![
            vec![(near, middle), (far, middle)],
            vec![(middle, near), (middle, far)],
        ];
        let mut g = RING_G;
        while g <= self.full_scale_g + 1e-9 {
            lines.push(circle(middle, middle, RADIUS * g / self.full_scale_g));
            g += RING_G;
        }
        svg_path_commands(&lines)
    }

    /// Every place the car was at in `range` (start and end in ms), as small
    /// squares to fill.
    #[must_use]
    pub fn cloud(&self, range: (f64, f64)) -> String {
        let end = self.index(range.1).saturating_add(1).min(self.forces.len());
        let forces = self.forces.get(self.index(range.0)..end);
        #[allow(clippy::cast_possible_truncation)]
        let cells: BTreeSet<(i32, i32)> = forces
            .into_iter()
            .flatten()
            .flatten()
            .map(|f| {
                let (x, y) = self.place(*f);
                ((x / CELL) as i32, (y / CELL) as i32)
            })
            .collect();
        let squares: Vec<_> = cells
            .into_iter()
            .map(|(x, y)| {
                let (x, y) = (f64::from(x) * CELL, f64::from(y) * CELL);
                vec![
                    (x, y),
                    (x + CELL, y),
                    (x + CELL, y + CELL),
                    (x, y + CELL),
                    (x, y),
                ]
            })
            .collect();
        svg_path_commands(&squares)
    }

    /// The last moments before `time_ms`, as a line.
    #[must_use]
    pub fn tail(&self, time_ms: f64) -> String {
        if self.at(time_ms).is_none() {
            return String::new();
        }
        let from = self.index(time_ms - TAIL_MS);
        let lines: Vec<Vec<_>> = self.forces[from..=self.index(time_ms)]
            .split(Option::is_none)
            .map(|piece| piece.iter().flatten().map(|f| self.place(*f)).collect())
            .collect();
        svg_path_commands(&lines)
    }

    /// The car at `time_ms`, as a dot.
    #[must_use]
    pub fn dot(&self, time_ms: f64) -> String {
        let Some(force) = self.at(time_ms) else {
            return String::new();
        };
        let (x, y) = self.place(force);
        svg_path_commands(&[circle(x, y, 4.5)])
    }
}

/// One axis of the acceleration RBR's NGP plugin records, in g. It is in
/// m/s^2, and positive to the left (`x`) or to the rear (`y`). Impacts read in
/// the thousands for a moment; those samples are left out.
fn rbr_force(session: &Session, axis: &str) -> Option<Series> {
    const MOST: f64 = 6.0 * STANDARD_GRAVITY;
    let name = format!("vecLinearAccelerationCar.{axis}");
    let channel = session.channels.get(&name)?;
    let mut series = Series {
        timecodes: Vec::new(),
        values: Vec::new(),
    };
    for (&t, &v) in channel.timecodes.iter().zip(&channel.values) {
        let later = series.timecodes.last().is_none_or(|&last| t > last);
        if later && t.is_finite() && v.abs() <= MOST {
            series.timecodes.push(t);
            series.values.push(-v / STANDARD_GRAVITY);
        }
    }
    // Always zero means not recorded.
    let any = series.values.iter().any(|v| *v != 0.0);
    any.then_some(series)
}

/// g forwards, from how fast the speed (km/h) changes.
fn acceleration(speed: &Signal) -> Series {
    let at = |t: f64| sample(&speed.timecodes, &speed.values, t);
    let (timecodes, values) = speed
        .timecodes
        .iter()
        .filter_map(|&t| {
            let (before, after) = (at(t - SPEED_REACH_MS)?, at(t + SPEED_REACH_MS)?);
            let seconds = 2.0 * SPEED_REACH_MS / 1000.0;
            Some((t, (after - before) / 3.6 / seconds / STANDARD_GRAVITY))
        })
        .unzip();
    Series { timecodes, values }
}

/// g to the right, from speed and the bends of the paths.
fn lateral_from_path(speed: &Signal, paths: &[&TrackPath]) -> Option<Series> {
    let mut points: Vec<(f64, f64)> = paths
        .iter()
        .flat_map(|p| &p.points)
        .filter_map(|p| {
            let mps = sample(&speed.timecodes, &speed.values, p.time_ms)? / 3.6;
            // Curvature is positive to the left.
            Some((p.time_ms, -mps * mps * p.curvature / STANDARD_GRAVITY))
        })
        .collect();
    points.sort_by(|a, b| a.0.total_cmp(&b.0));
    points.dedup_by(|a, b| a.0 <= b.0);
    let (timecodes, values): (Vec<_>, Vec<_>) = points.into_iter().unzip();
    (!timecodes.is_empty()).then_some(Series { timecodes, values })
}
