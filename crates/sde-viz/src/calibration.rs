//! How far the car leans for the travel its suspension shows.
//!
//! Travel alone gives too little: tyres are pressed flat as well, and struts
//! stand at an angle. How much is missing depends on the car, its springs and
//! its tyres, so it is fitted on each recording, in one of two ways:
//!
//! - AC Rally records the ground, so the car's angle to it is known. In two
//!   recordings of one car it is 1.5 times what travel gives for roll and 1.3
//!   times for pitch, to within 0.15 degrees.
//! - RBR does not, but the rear wheels pass over the same ground as the front
//!   ones did. The height and angles of the car at both moments give the same
//!   ground for one factor only. In six runs of one car on a stage whose mesh
//!   could be read this gave 1.21 to 1.23; the mesh says 1.21 to 1.22 for pitch
//!   and 1.24 for roll. The slope of the ground then differed from the mesh by
//!   less than 0.22 degrees for 95% of a run, instead of 0.44 without.

use sde_analysis::{GeometryConfig, PerCorner, Signal};
use sde_core::Channel;

use crate::fit::robust;
use crate::ground::Trace;
use crate::pose::sample;

/// Slower than this, a car may be leaning on something.
const MIN_SPEED_KMH: f64 = 20.0;
/// A wheel carrying less than this is about to lift.
const FULL_CONTACT_N: f64 = 200.0;
/// Samples closer together than this say the same thing twice.
const MIN_STEP_MS: f64 = 25.0;
/// Usable samples must be found in this many different half seconds.
const MIN_HALF_SECONDS: usize = 20;
/// Outside this, something other than suspension and tyres is at work.
const PLAUSIBLE_FACTOR: std::ops::RangeInclusive<f64> = 0.7..=2.5;
const PLAUSIBLE_OFFSET_DEG: f64 = 3.0;

/// What a [`Calibration`] was fitted on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalibrationSource {
    /// The car's angle to the ground through the tyres' contact points.
    ContactPoints,
    /// Front and rear wheels passing over the same ground one after the other.
    /// One factor for roll and pitch, as only pitch shows in it.
    WheelsInLine,
}

/// The car's angle to the ground in degrees:
/// `factor * angle from travel + offset_deg`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Line {
    pub factor: f64,
    pub offset_deg: f64,
}

impl Line {
    /// Travel as it is.
    const GENERIC: Self = Self {
        factor: 1.0,
        offset_deg: 0.0,
    };

    fn plausible(self) -> Option<Self> {
        let fits = PLAUSIBLE_FACTOR.contains(&self.factor)
            && self.offset_deg.abs() <= PLAUSIBLE_OFFSET_DEG;
        fits.then_some(self)
    }
}

/// Fitted on the recording. `None` for an angle that it does not show well
/// enough; travel is then used as it is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Calibration {
    pub front_roll: Option<Line>,
    pub rear_roll: Option<Line>,
    pub pitch: Option<Line>,
    pub source: CalibrationSource,
}

/// The body on its wheels in degrees, roll seen from each axle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Lean {
    pub(crate) front_roll: f64,
    pub(crate) rear_roll: f64,
    pub(crate) pitch: f64,
}

impl Lean {
    /// From travel alone, in mm of compression from level.
    pub(crate) fn from_travel(change_mm: &PerCorner<f64>, geometry: &GeometryConfig) -> Self {
        let [fl, fr, rl, rr] = change_mm.0;
        let angle = |drop: f64, over: f64| drop.atan2(over).to_degrees();
        Self {
            front_roll: angle(fr - fl, geometry.front_track_mm),
            rear_roll: angle(rr - rl, geometry.rear_track_mm),
            pitch: angle((rl + rr - fl - fr) / 2.0, geometry.wheelbase_mm),
        }
    }

    pub(crate) fn calibrated(self, by: Option<&Calibration>) -> Self {
        let apply = |line: Option<Line>, value: f64| {
            let line = line.unwrap_or(Line::GENERIC);
            line.factor * value + line.offset_deg
        };
        Self {
            front_roll: apply(by.and_then(|c| c.front_roll), self.front_roll),
            rear_roll: apply(by.and_then(|c| c.rear_roll), self.rear_roll),
            pitch: apply(by.and_then(|c| c.pitch), self.pitch),
        }
    }

    pub(crate) fn roll(&self) -> f64 {
        f64::midpoint(self.front_roll, self.rear_roll)
    }
}

/// The body on its wheels at one moment, from travel alone.
pub(crate) type LeanAt<'a> = &'a dyn Fn(f64) -> Option<Lean>;

/// Moments worth fitting on: driving, not too close together, and spread over
/// enough of the recording.
struct Moments(Vec<f64>);

impl Moments {
    fn of(times: &[f64], speed: &Signal, usable: impl Fn(f64) -> bool) -> Self {
        let mut last = f64::NEG_INFINITY;
        let mut moments = Vec::new();
        for &t in times {
            let fast = || sample(&speed.timecodes, &speed.values, t) > Some(MIN_SPEED_KMH);
            if t - last >= MIN_STEP_MS && fast() && usable(t) {
                last = t;
                moments.push(t);
            }
        }
        Self(moments)
    }

    fn enough(times: &[f64]) -> bool {
        let mut half_seconds: Vec<f64> = times.iter().map(|t| (t / 500.0).floor()).collect();
        half_seconds.dedup();
        half_seconds.len() >= MIN_HALF_SECONDS
    }
}

/// `measured` gives the car's angles to the ground, where it is recorded.
pub(crate) fn on_contact_points(
    times: &[f64],
    speed: &Signal,
    loads: &PerCorner<Signal>,
    lean: LeanAt<'_>,
    measured: LeanAt<'_>,
) -> Option<Calibration> {
    /// In degrees. Less is a car driven without any effort.
    const MIN_SPREAD_DEG: f64 = 0.15;
    const TOLERANCE_DEG: f64 = 0.02;
    let loaded = |t: f64| {
        let load = |s: &Signal| sample(&s.timecodes, &s.values, t);
        loads.0.iter().all(|s| load(s) > Some(FULL_CONTACT_N))
    };
    let moments = Moments::of(times, speed, loaded);
    let both: Vec<(f64, Lean, Lean)> = moments
        .0
        .into_iter()
        .filter_map(|t| Some((t, lean(t)?, measured(t)?)))
        .collect();
    if !Moments::enough(&both.iter().map(|b| b.0).collect::<Vec<_>>()) {
        return None;
    }
    let line = |angle: fn(&Lean) -> f64| {
        let x: Vec<[f64; 2]> = both.iter().map(|b| [angle(&b.1), 1.0]).collect();
        let y: Vec<f64> = both.iter().map(|b| angle(&b.2)).collect();
        let [factor, offset_deg] = robust(&x, &y, MIN_SPREAD_DEG, TOLERANCE_DEG)?;
        Line { factor, offset_deg }.plausible()
    };
    let calibration = Calibration {
        front_roll: line(|l| l.front_roll),
        rear_roll: line(|l| l.rear_roll),
        pitch: line(|l| l.pitch),
        source: CalibrationSource::ContactPoints,
    };
    let any = [
        calibration.front_roll,
        calibration.rear_roll,
        calibration.pitch,
    ];
    any.iter().any(Option::is_some).then_some(calibration)
}

/// What [`on_wheels_in_line`] needs of a car whose ground is not recorded.
pub(crate) struct Track<'a> {
    /// Where the car is in metres, on the map's axes and with height last.
    pub(crate) position: [&'a Channel; 3],
    /// Where its nose points on the map, in radians.
    pub(crate) direction: &'a Channel,
    /// Its roll and pitch against the horizon.
    pub(crate) car: &'a Trace<2>,
}

/// Compare the ground below the front axle with that below the rear axle once
/// the car has moved on by its wheelbase. With `a` the distance from the
/// recorded position to the front axle, `w` the wheelbase, `z` the height, `p`
/// the pitch and `c` the compression at an axle, first now and then later:
///
/// `z' - z = a sin p + (w - a) sin p' + factor (c_front - c_rear') - w sin offset`
///
/// `a`, the factor and the offset are unknown, and thousands of moments give
/// them. A wrong wheelbase changes the factor in proportion, so that the pitch
/// it gives for some travel stays the same.
pub(crate) fn on_wheels_in_line(
    track: &Track<'_>,
    speed: &Signal,
    change_mm: &dyn Fn(f64) -> Option<PerCorner<f64>>,
    wheelbase_mm: f64,
) -> Option<Calibration> {
    /// Below this the car hardly moved on its suspension.
    const MIN_SPREAD_M: f64 = 0.005;
    const TOLERANCE_M: f64 = 0.0005;
    /// How far the rear wheels may run beside the front ones' line.
    const MAX_ASIDE_M: f64 = 0.15;
    /// The car may have turned a little, but not gone anywhere else.
    const MAX_SHORT_M: f64 = 0.05;
    const MAX_BETWEEN_MS: f64 = 1000.0;

    let wheelbase = wheelbase_mm / 1000.0;
    let at = |c: &Channel, t: f64| sample(&c.timecodes, &c.values, t);
    let place = |t: f64| {
        let [x, y, z] = track.position;
        Some([at(x, t)?, at(y, t)?, at(z, t)?])
    };
    // Distance driven, to find the moment one wheelbase further on.
    let times = &track.position[0].timecodes;
    let mut driven = Vec::with_capacity(times.len());
    let (mut total, mut last) = (0.0, None);
    for &t in times {
        let now = place(t);
        if let Some((a, b)) = last.zip(now) {
            let [x, y]: [f64; 2] = [0, 1].map(|i| {
                let (a, b): (&[f64; 3], &[f64; 3]) = (&a, &b);
                b[i] - a[i]
            });
            total += x.hypot(y);
        }
        last = now.or(last);
        driven.push(total);
    }

    let row = |t: f64| {
        let after = times.partition_point(|x| *x < t);
        let aim = driven.get(after)? + wheelbase;
        let next = driven.partition_point(|d| *d < aim);
        let (d0, d1) = (*driven.get(next.checked_sub(1)?)?, *driven.get(next)?);
        let (t0, t1) = (times[next - 1], times[next]);
        let later = t0 + (t1 - t0) * (aim - d0) / (d1 - d0);
        if !(later > t && later - t < MAX_BETWEEN_MS) {
            return None;
        }
        let (now, then) = (place(t)?, place(later)?);
        let (sin, cos) = at(track.direction, t)?.sin_cos();
        let (x, y) = (then[0] - now[0], then[1] - now[1]);
        let (ahead, aside) = (x * cos + y * sin, y * cos - x * sin);
        if aside.abs() > MAX_ASIDE_M || (ahead - wheelbase).abs() > MAX_SHORT_M {
            return None;
        }
        let sin_pitch = |t: f64| Some(track.car.at(t)?[1].to_radians().sin());
        let (pitch, pitch_later) = (sin_pitch(t)?, sin_pitch(later)?);
        let ([fl, fr, _, _], [_, _, rl, rr]) = (change_mm(t)?.0, change_mm(later)?.0);
        let compression = (fl + fr - rl - rr) / 2.0 / 1000.0;
        Some((
            t,
            [compression, pitch - pitch_later, 1.0],
            then[2] - now[2] - wheelbase * pitch_later,
        ))
    };
    let moments = Moments::of(times, speed, |_| true);
    let rows: Vec<_> = moments.0.into_iter().filter_map(row).collect();
    if !Moments::enough(&rows.iter().map(|r| r.0).collect::<Vec<_>>()) {
        return None;
    }
    let x: Vec<[f64; 3]> = rows.iter().map(|r| r.1).collect();
    let y: Vec<f64> = rows.iter().map(|r| r.2).collect();
    let [factor, front, constant] = robust(&x, &y, MIN_SPREAD_M, TOLERANCE_M)?;
    // The position is somewhere between the axles.
    if !(0.0..=wheelbase).contains(&front) {
        return None;
    }
    let pitch = Line {
        factor,
        offset_deg: -(constant / wheelbase).atan().to_degrees(),
    }
    .plausible()?;
    let roll = Some(Line {
        offset_deg: 0.0,
        ..pitch
    });
    Some(Calibration {
        front_roll: roll,
        rear_roll: roll,
        pitch: Some(pitch),
        source: CalibrationSource::WheelsInLine,
    })
}
