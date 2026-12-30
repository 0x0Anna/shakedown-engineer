//! How the car and the ground under it lie against the horizon.
//!
//! Both games record the car's own angles. AC Rally also records where each
//! tyre touches, which gives the ground directly. RBR does not, so its ground
//! is the car's angles less those of the body on its suspension.

use sde_analysis::{Corner, GeometryConfig, PerCorner};
use sde_core::{Channel, Session};

use crate::calibration::Lean;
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

/// Several angles over time, in degrees. NaN where there is nothing usable.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Trace<const N: usize> {
    pub(crate) timecodes: Vec<f64>,
    values: [Vec<f64>; N],
}

impl<const N: usize> Trace<N> {
    /// `None` if there is nothing usable at all.
    pub(crate) fn collect(samples: impl Iterator<Item = (f64, Option<[f64; N]>)>) -> Option<Self> {
        let mut trace = Self {
            timecodes: Vec::new(),
            values: std::array::from_fn(|_| Vec::new()),
        };
        for (t, values) in samples {
            let in_order = trace.timecodes.last().is_none_or(|&last| t > last);
            if t.is_finite() && in_order {
                trace.timecodes.push(t);
                let values = values.unwrap_or([f64::NAN; N]);
                for (all, value) in trace.values.iter_mut().zip(values) {
                    all.push(value);
                }
            }
        }
        let first = trace.values.first()?;
        first.iter().any(|v| v.is_finite()).then_some(trace)
    }

    pub(crate) fn change(&mut self, to: impl Fn([f64; N]) -> [f64; N]) {
        for i in 0..self.timecodes.len() {
            let now = std::array::from_fn(|n| self.values[n][i]);
            for (all, value) in self.values.iter_mut().zip(to(now)) {
                all[i] = value;
            }
        }
    }

    pub(crate) fn at(&self, time_ms: f64) -> Option<[f64; N]> {
        let mut values = [0.0; N];
        for (value, all) in values.iter_mut().zip(&self.values) {
            *value = sample(&self.timecodes, all, time_ms)?;
        }
        values.iter().all(|v| v.is_finite()).then_some(values)
    }
}

/// An angle between -180 and 180 degrees.
pub(crate) fn wrapped(deg: f64) -> f64 {
    (deg + 180.0).rem_euclid(360.0) - 180.0
}

/// The car and the ground of one session.
pub(crate) struct Horizon {
    /// Roll and pitch.
    car: Option<Trace<2>>,
    ground: Option<(GroundTrace, GroundSource)>,
}

/// Bank, slope, and bank below the front and the rear axle.
type GroundTrace = Trace<4>;

impl Horizon {
    pub(crate) fn new(session: &Session, contact: Option<Contact>) -> Self {
        Self {
            car: recorded(session),
            ground: contact.map(|c| (c.ground, GroundSource::ContactPoints)),
        }
    }

    /// Without a measured ground, take it to be where the car's suspension
    /// puts it.
    pub(crate) fn stand_on_suspension(&mut self, lean: &Trace<3>) {
        let Some(car) = self.car.as_ref().filter(|_| self.ground.is_none()) else {
            return;
        };
        let below = |t: f64| {
            let ([roll, pitch], [front, rear, lean_pitch]) = (car.at(t)?, lean.at(t)?);
            let (bank, slope) = (roll - f64::midpoint(front, rear), pitch - lean_pitch);
            (bank.abs().max(slope.abs()) <= STEEPEST_GROUND_DEG).then_some([
                bank,
                slope,
                roll - front,
                roll - rear,
            ])
        };
        let ground = Trace::collect(lean.timecodes.iter().map(|&t| (t, below(t))));
        self.ground = ground.map(|trace| (trace, GroundSource::Suspension));
    }

    pub(crate) const fn car_trace(&self) -> Option<&Trace<2>> {
        self.car.as_ref()
    }

    pub(crate) fn car(&self, time_ms: f64) -> Option<Attitude> {
        let [roll_deg, pitch_deg] = self.car.as_ref()?.at(time_ms)?;
        Some(Attitude {
            roll_deg,
            pitch_deg,
        })
    }

    pub(crate) fn ground(&self, time_ms: f64) -> Option<Ground> {
        let (trace, source) = self.ground.as_ref()?;
        let [bank_deg, slope_deg, ..] = trace.at(time_ms)?;
        Some(Ground {
            slope_deg,
            bank_deg,
            source: *source,
        })
    }

    /// The car's angle to the ground, where that is measured.
    pub(crate) fn lean(&self, time_ms: f64) -> Option<Lean> {
        let (trace, source) = self.ground.as_ref()?;
        if *source != GroundSource::ContactPoints {
            return None;
        }
        let ([_, slope, front, rear], car) = (trace.at(time_ms)?, self.car(time_ms)?);
        Some(Lean {
            front_roll: wrapped(car.roll_deg - front),
            rear_roll: wrapped(car.roll_deg - rear),
            pitch: car.pitch_deg - slope,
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
                bank_deg: most(&trace.values[2]).max(most(&trace.values[3])),
                slope_deg: most(&trace.values[1]),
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
fn recorded(session: &Session) -> Option<Trace<2>> {
    let get = |name: &str| session.channels.get(name).filter(|c| c.varies());
    let (roll, pitch) = (get("roll")?, get("pitch")?);
    let to_right = if get("heading").is_some() {
        -1.0
    } else if get("position.x").is_some() {
        1.0
    } else {
        return None;
    };
    let angles = |t: f64, value: f64| {
        let nose_up = degrees(pitch, pitch.value_at(t)?);
        Some([to_right * degrees(roll, value), nose_up])
    };
    let samples = roll.timecodes.iter().zip(&roll.values);
    Trace::collect(samples.map(|(&t, &value)| (t, angles(t, value))))
}

/// What the tyres' contact points show.
pub(crate) struct Contact {
    ground: GroundTrace,
    /// Front track, rear track and wheelbase in mm.
    pub(crate) dimensions: Option<[f64; 3]>,
}

/// AC Rally's tyre contact points, under the names its CSV and `.ld` exports
/// give them. Y is up.
pub(crate) fn contact(session: &Session) -> Option<Contact> {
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
    let points = |i: usize, t: f64| PerCorner(wheels.0.map(|axes| axes.map(|c| read(c, i, t))));
    let mut spans: [Vec<f64>; 3] = Default::default();
    let ground = Trace::collect(base.iter().enumerate().map(|(i, &t)| {
        let plane = plane(&points(i, t));
        if let Some(p) = plane {
            for (all, span) in spans.iter_mut().zip(p.spans_m) {
                all.push(span);
            }
        }
        let angles = |p: Plane| {
            let [front, rear] = p.axle_banks_deg;
            [p.bank_deg, p.slope_deg, front, rear]
        };
        (t, plane.map(angles))
    }))?;
    Some(Contact {
        ground,
        dimensions: dimensions(spans),
    })
}

/// The car's track widths and wheelbase in mm, if its contact points hold
/// still enough and are as far apart as a car's.
fn dimensions(spans_m: [Vec<f64>; 3]) -> Option<[f64; 3]> {
    const TRACK_M: std::ops::RangeInclusive<f64> = 1.1..=2.0;
    const WHEELBASE_M: std::ops::RangeInclusive<f64> = 1.9..=3.3;
    /// Tyres and suspension give a little, so the points move by a few cm.
    const MOST_SPREAD: f64 = 0.05;
    let typical = |mut spans: Vec<f64>| {
        spans.sort_by(f64::total_cmp);
        let at = |tenths: usize| spans.get(spans.len() * tenths / 10).copied();
        let (low, middle, high) = (at(1)?, at(5)?, at(9)?);
        (high - low <= MOST_SPREAD * middle).then_some(middle)
    };
    let [front, rear, wheelbase] = spans_m;
    let (front, rear, wheelbase) = (typical(front)?, typical(rear)?, typical(wheelbase)?);
    let plausible =
        TRACK_M.contains(&front) && TRACK_M.contains(&rear) && WHEELBASE_M.contains(&wheelbase);
    plausible.then_some([front, rear, wheelbase].map(|m| m * 1000.0))
}

/// The ground through four points.
#[derive(Clone, Copy)]
struct Plane {
    bank_deg: f64,
    slope_deg: f64,
    /// Bank below the front and the rear axle.
    axle_banks_deg: [f64; 2],
    /// Front track, rear track and wheelbase.
    spans_m: [f64; 3],
}

/// `None` if a wheel has no point, which reads as all zeros.
fn plane(points: &PerCorner<[f64; 3]>) -> Option<Plane> {
    let missing = |p: &[f64; 3]| p.iter().all(|v| *v == 0.0) || p.iter().any(|v| !v.is_finite());
    if points.0.iter().any(missing) {
        return None;
    }
    let [fl, fr, rl, rr] = points.0;
    let middle = |a: [f64; 3], b: [f64; 3]| [0, 1, 2].map(|i| f64::midpoint(a[i], b[i]));
    // How far `a` is from `b`, and how steeply above it in degrees.
    let from = |a: [f64; 3], b: [f64; 3]| {
        let [x, y, z] = [0, 1, 2].map(|i| a[i] - b[i]);
        let along = x.hypot(z);
        (along > MIN_WHEEL_GAP_M).then(|| (along.hypot(y), y.atan2(along).to_degrees()))
    };
    let (_, bank_deg) = from(middle(fl, rl), middle(fr, rr))?;
    let (wheelbase, slope_deg) = from(middle(fl, fr), middle(rl, rr))?;
    let ((front, front_bank), (rear, rear_bank)) = (from(fl, fr)?, from(rl, rr)?);
    Some(Plane {
        bank_deg,
        slope_deg,
        axle_banks_deg: [front_bank, rear_bank],
        spans_m: [front, rear, wheelbase],
    })
}

/// Where the size of the car comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DimensionsSource {
    /// Set by the caller.
    Given,
    /// From the tyres' contact points.
    ContactPoints,
    /// [`GeometryConfig`]'s defaults, which fit no car in particular.
    Generic,
}

/// `geometry` with the car's own size, if it has only the generic one and the
/// contact points show it.
pub(crate) fn sized(
    geometry: &GeometryConfig,
    contact: Option<&Contact>,
) -> (GeometryConfig, DimensionsSource) {
    let size = |g: &GeometryConfig| [g.front_track_mm, g.rear_track_mm, g.wheelbase_mm];
    if size(geometry) != size(&GeometryConfig::default()) {
        return (geometry.clone(), DimensionsSource::Given);
    }
    let Some([front, rear, wheelbase]) = contact.and_then(|c| c.dimensions) else {
        return (geometry.clone(), DimensionsSource::Generic);
    };
    let own = GeometryConfig {
        front_track_mm: front,
        rear_track_mm: rear,
        wheelbase_mm: wheelbase,
        ..geometry.clone()
    };
    (own, DimensionsSource::ContactPoints)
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
        let angle = 0.1f64.atan().to_degrees();
        let p = plane(&on(0.1, 0.0)).unwrap();
        assert!(p.bank_deg.abs() < 1e-9 && (p.slope_deg - angle).abs() < 1e-9);
        let p = plane(&on(0.0, 0.1)).unwrap();
        assert!(p.slope_deg.abs() < 1e-9 && (p.bank_deg - angle).abs() < 1e-9);
        assert!(p.axle_banks_deg.iter().all(|b| (b - angle).abs() < 1e-9));
        assert!((p.spans_m[2] - 2.4).abs() < 1e-9);

        let mut lost = on(0.1, 0.0);
        lost.0[2] = [0.0; 3];
        assert!(plane(&lost).is_none());
        assert!(plane(&PerCorner([[1.0, 2.0, 3.0]; 4])).is_none());
    }

    #[test]
    fn dimensions_must_be_those_of_a_car_and_hold_still() {
        let still = |m: f64| vec![m; 100];
        let own = dimensions([still(1.6), still(1.58), still(2.56)]).unwrap();
        assert!((own[0] - 1600.0).abs() < 1e-9 && (own[2] - 2560.0).abs() < 1e-9);
        assert_eq!(dimensions([still(1.6), still(1.58), still(5.0)]), None);
        let moving = (0..100).map(|i| 1.5 + f64::from(i) / 200.0).collect();
        assert_eq!(dimensions([moving, still(1.58), still(2.56)]), None);
        assert_eq!(dimensions(Default::default()), None);
    }

    #[test]
    fn a_size_the_caller_set_is_kept() {
        let contact = Contact {
            ground: Trace::collect([(0.0, Some([0.0; 4]))].into_iter()).unwrap(),
            dimensions: Some([1600.0, 1590.0, 2560.0]),
        };
        let generic = GeometryConfig::default();
        let (own, source) = sized(&generic, Some(&contact));
        assert_eq!(source, DimensionsSource::ContactPoints);
        assert_eq!((own.rear_track_mm, own.wheelbase_mm), (1590.0, 2560.0));
        assert_eq!(sized(&generic, None).1, DimensionsSource::Generic);
        let set = GeometryConfig {
            wheelbase_mm: 2500.0,
            ..generic
        };
        assert_eq!(sized(&set, Some(&contact)), (set, DimensionsSource::Given));
    }
}
