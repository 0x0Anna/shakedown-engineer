//! How the car and the ground under it lie against the horizon.
//!
//! Both games record the car's own angles. AC Rally also records where each
//! tyre touches, which gives the ground directly. RBR does not, so its ground
//! is the car's angles less those of the body on its suspension. On a stage
//! whose collision mesh could be read, that was within 0.6 degrees of the
//! mesh for 95% of three runs.

use sde_analysis::{AttitudeTrace, Corner, PerCorner};
use sde_core::{Channel, Session};

use crate::pose::sample;

/// Beyond this the car is not standing on the ground its angles suggest: it
/// is on its side or roof.
const STEEPEST_GROUND_DEG: f64 = 45.0;
/// Contact points closer together than this are not those of four wheels.
const MIN_WHEEL_GAP_M: f64 = 0.5;

/// The car's angles against the horizon, as recorded.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Attitude {
    /// Positive leans to the right: the left side is higher.
    pub roll_deg: f64,
    /// Positive is nose up.
    pub pitch_deg: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroundSource {
    /// Through the recorded contact points of the four tyres.
    ContactPoints,
    /// The car's recorded angles less those of its suspension.
    Suspension,
}

/// The ground under the four wheels, against the horizon and as the car
/// points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ground {
    /// Along the car: positive is uphill.
    pub slope_deg: f64,
    /// Across the car: positive is higher on the left, so that a car standing
    /// on it leans to the right.
    pub bank_deg: f64,
    pub source: GroundSource,
}

/// Roll and pitch over time. NaN where there is nothing usable.
#[derive(Debug, Clone, PartialEq, Default)]
struct Trace {
    timecodes: Vec<f64>,
    roll_deg: Vec<f64>,
    pitch_deg: Vec<f64>,
}

impl Trace {
    fn push(&mut self, time_ms: f64, roll_deg: f64, pitch_deg: f64) {
        let in_order = self.timecodes.last().is_none_or(|&last| time_ms > last);
        if time_ms.is_finite() && in_order {
            self.timecodes.push(time_ms);
            self.roll_deg.push(roll_deg);
            self.pitch_deg.push(pitch_deg);
        }
    }

    fn at(&self, time_ms: f64) -> Option<Attitude> {
        let read = |values: &[f64]| sample(&self.timecodes, values, time_ms);
        let (roll_deg, pitch_deg) = (read(&self.roll_deg)?, read(&self.pitch_deg)?);
        (roll_deg.is_finite() && pitch_deg.is_finite()).then_some(Attitude {
            roll_deg,
            pitch_deg,
        })
    }

    fn has_data(&self) -> bool {
        self.roll_deg.iter().any(|v| v.is_finite())
    }
}

/// The car and the ground of one session.
pub(crate) struct Horizon {
    car: Option<Trace>,
    ground: Option<(Trace, GroundSource)>,
}

impl Horizon {
    pub(crate) fn new(session: &Session, suspension: Option<&AttitudeTrace>) -> Self {
        let car = recorded(session);
        let ground = through_contact_points(session)
            .map(|trace| (trace, GroundSource::ContactPoints))
            .or_else(|| {
                let trace = below_suspension(car.as_ref()?, suspension?)?;
                Some((trace, GroundSource::Suspension))
            });
        Self { car, ground }
    }

    pub(crate) fn car(&self, time_ms: f64) -> Option<Attitude> {
        self.car.as_ref()?.at(time_ms)
    }

    pub(crate) fn ground(&self, time_ms: f64) -> Option<Ground> {
        let (trace, source) = self.ground.as_ref()?;
        let on = trace.at(time_ms)?;
        Some(Ground {
            slope_deg: on.pitch_deg,
            bank_deg: on.roll_deg,
            source: *source,
        })
    }

    /// The steepest slope and bank, up or down, leaving out the most extreme
    /// hundredth, which is crashes and jumps. Zero without ground.
    pub(crate) fn steepest(&self) -> Steepest {
        let most = |values: &[f64]| {
            let mut sizes: Vec<f64> = values.iter().map(|v| v.abs()).collect();
            sizes.retain(|v| v.is_finite());
            sizes.sort_by(f64::total_cmp);
            let last = sizes.len().saturating_sub(1);
            sizes.get(last - last / 100).copied().unwrap_or(0.0)
        };
        self.ground
            .as_ref()
            .map_or_else(Steepest::default, |(trace, _)| Steepest {
                slope_deg: most(&trace.pitch_deg),
                bank_deg: most(&trace.roll_deg),
            })
    }
}

/// Room to leave in drawings so that they keep their scale through a run.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Steepest {
    pub slope_deg: f64,
    pub bank_deg: f64,
}

fn degrees(channel: &Channel, value: f64) -> f64 {
    if channel.units.to_lowercase().contains("deg") {
        value
    } else {
        value.to_degrees()
    }
}

/// The car's recorded angles. Pitch is positive nose up in both games; roll is
/// positive to the left in AC Rally and to the right in RBR. Other programs'
/// `roll` can mean anything, so a channel only these games have must be there.
fn recorded(session: &Session) -> Option<Trace> {
    let get = |name: &str| session.channels.get(name).filter(|c| c.varies());
    let (roll, pitch) = (get("roll")?, get("pitch")?);
    let to_right = if get("heading").is_some() {
        -1.0
    } else if get("position.x").is_some() {
        1.0
    } else {
        return None;
    };
    let mut trace = Trace::default();
    for (&t, &value) in roll.timecodes.iter().zip(&roll.values) {
        let nose_up = pitch.value_at(t).unwrap_or(f64::NAN);
        trace.push(t, to_right * degrees(roll, value), degrees(pitch, nose_up));
    }
    trace.has_data().then_some(trace)
}

/// The plane through AC Rally's tyre contact points, under the names its CSV
/// and `.ld` exports give them. Y is up.
fn through_contact_points(session: &Session) -> Option<Trace> {
    let find = |corner: Corner, axis: &str| {
        let label = corner.label();
        let csv = format!("tyre_contact_point_{label}_{axis}");
        let ld = format!("tyre_contact_{axis}_{}", label.to_lowercase());
        let channels = &session.channels;
        channels.get(&csv).or_else(|| channels.get(&ld))
    };
    let wheel = |c: Corner| Some([find(c, "x")?, find(c, "y")?, find(c, "z")?]);
    let [fl, fr, rl, rr] = Corner::ALL.map(wheel);
    let wheels = PerCorner([fl?, fr?, rl?, rr?]);

    let base = &wheels.0[0][0].timecodes;
    let read = |c: &Channel, i: usize, t: f64| {
        // One export's channels share their timecodes.
        if c.timecodes.len() == base.len() && c.values.len() == base.len() {
            c.values[i]
        } else {
            c.value_at(t).unwrap_or(f64::NAN)
        }
    };
    let mut trace = Trace::default();
    for (i, &t) in base.iter().enumerate() {
        let points = PerCorner(wheels.0.map(|axes| axes.map(|c| read(c, i, t))));
        let (roll, pitch) = plane(&points).unwrap_or((f64::NAN, f64::NAN));
        trace.push(t, roll, pitch);
    }
    trace.has_data().then_some(trace)
}

/// Roll and pitch in degrees of the ground through four points, as
/// [`Attitude`]. `None` if a wheel has no point, which reads as all zeros.
fn plane(points: &PerCorner<[f64; 3]>) -> Option<(f64, f64)> {
    let missing = |p: &[f64; 3]| p.iter().all(|v| *v == 0.0) || p.iter().any(|v| !v.is_finite());
    if points.0.iter().any(missing) {
        return None;
    }
    let [fl, fr, rl, rr] = points.0;
    // How far the first pair's middle rises above the second's.
    let rise_deg = |a: [f64; 3], b: [f64; 3], c: [f64; 3], d: [f64; 3]| {
        let [x, y, z] = [0, 1, 2].map(|i| (a[i] + b[i] - c[i] - d[i]) / 2.0);
        let along = x.hypot(z);
        (along > MIN_WHEEL_GAP_M).then(|| y.atan2(along).to_degrees())
    };
    Some((rise_deg(fl, rl, fr, rr)?, rise_deg(fl, fr, rl, rr)?))
}

fn below_suspension(car: &Trace, body: &AttitudeTrace) -> Option<Trace> {
    let mut trace = Trace::default();
    for ((&t, body_roll), body_pitch) in body
        .timecodes
        .iter()
        .zip(&body.roll_deg)
        .zip(&body.pitch_deg)
    {
        let ground = car
            .at(t)
            .map(|car| (car.roll_deg - body_roll, car.pitch_deg - body_pitch))
            .filter(|(bank, slope)| bank.abs().max(slope.abs()) <= STEEPEST_GROUND_DEG);
        let (bank, slope) = ground.unwrap_or((f64::NAN, f64::NAN));
        trace.push(t, bank, slope);
    }
    trace.has_data().then_some(trace)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plane_needs_four_wheels_apart() {
        // Nose along Z and left along X, 1 in 10 uphill, left side higher.
        let level = [
            [1.5, 0.0, 2.5],
            [0.0, 0.0, 2.5],
            [1.5, 0.0, 0.1],
            [0.0, 0.0, 0.1],
        ];
        let on = |uphill: f64, bank: f64| {
            PerCorner(level.map(|[x, _, z]| [x, 50.0 + uphill * z + bank * x, z]))
        };
        let (roll, pitch) = plane(&on(0.1, 0.0)).unwrap();
        assert!(roll.abs() < 1e-9 && (pitch - 0.1f64.atan().to_degrees()).abs() < 1e-9);
        let (roll, pitch) = plane(&on(0.0, 0.1)).unwrap();
        assert!(pitch.abs() < 1e-9 && (roll - 0.1f64.atan().to_degrees()).abs() < 1e-9);

        let mut lost = on(0.1, 0.0);
        lost.0[2] = [0.0; 3];
        assert_eq!(plane(&lost), None);
        assert_eq!(plane(&PerCorner([[1.0, 2.0, 3.0]; 4])), None);
    }
}
