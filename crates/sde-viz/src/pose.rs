use crate::calibration::{on_contact_points, on_wheels_in_line, Calibration, Lean, Track};
use crate::ground::{contact, sized, wrapped};
use crate::ground::{Attitude, DimensionsSource, Ground, Horizon, Steepest, Trace};
use crate::lift::Lift;
use crate::scope::Scope;
use crate::suspension::camber_change_deg;
use sde_analysis::{
    attitude_trace, AnalysisConfig, AnalysisError, BaselineSource, Corner, GeometryConfig,
    PerCorner, Resolver, Role, Signal, TimeRange, Unit, WheelQuantity,
};
use sde_core::{Channel, Session};
use sde_gis::{logged_direction, PathPosition, PositionSource, TrackError, TrackPath};

/// A cursor may sit this far past a channel's ends and still read its first
/// or last sample: channels of one recording do not all end together.
const EDGE_MS: f64 = 250.0;
/// Shortest hole in a recording that is not interpolated across.
const MIN_GAP_MS: f64 = 1000.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YawSource {
    /// The simulator's own heading.
    Heading,
    /// The direction the car moves in, so slides do not show.
    DirectionOfTravel,
}

/// Which way the car points on the map.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Yaw {
    /// Radians, counter-clockwise from the map's `x` axis.
    pub rad: f64,
    pub source: YawSource,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Steering {
    /// As recorded, in `unit`.
    pub value: f64,
    /// [`Unit::Degrees`] at the steering wheel, or [`Unit::Ratio`] for -1..1.
    pub unit: Unit,
    /// Share of full lock, -1..1 and positive to the right. For degrees, full
    /// lock is the most this session used. `None` if the session does not
    /// show which sign means right.
    pub to_right: Option<f64>,
}

/// Suspension travel in mm, positive in compression.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WheelTravel {
    pub recorded_mm: PerCorner<f64>,
    /// Compared with [`Replay::baseline`].
    pub change_mm: PerCorner<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CamberSource {
    /// The absolute angle, from the simulator.
    Recorded,
    /// The change from level against the road, from suspension travel on a
    /// generic strut. The absolute angle is unknown.
    EstimatedChange,
}

/// Camber in degrees; negative has the top of the wheel inboard.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camber {
    pub deg: PerCorner<f64>,
    pub source: CamberSource,
}

/// Best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodySource {
    /// The car's recorded angles less those of the measured ground.
    Measured,
    /// From suspension travel, with a factor fitted on this recording for what
    /// tyres and struts add; see [`Replay::calibration`].
    Fitted,
    /// From suspension travel alone, which gives too little.
    Travel,
}

/// The car against the ground. [`CarPose::attitude`] is this and
/// [`CarPose::ground`] together.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Body {
    /// Positive leans to the right (left turn).
    pub roll_deg: f64,
    /// Positive is nose up, negative is dive.
    pub pitch_deg: f64,
    /// Roll against the ground below each axle, which on uneven ground differs
    /// from one to the other.
    pub front_roll_deg: f64,
    pub rear_roll_deg: f64,
    pub source: BodySource,
}

/// The car at one moment. Whatever the recording lacks is `None`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CarPose {
    pub time_ms: f64,
    pub position: Option<PathPosition>,
    pub yaw: Option<Yaw>,
    pub steering: Option<Steering>,
    pub travel: Option<WheelTravel>,
    pub camber: Option<Camber>,
    pub body: Option<Body>,
    /// The car against the horizon.
    pub attitude: Option<Attitude>,
    pub ground: Option<Ground>,
    /// While a wheel is off the ground. Needs measured ground and wheel load,
    /// so never for RBR: there the ground itself comes from the car's angles.
    pub lift: Option<Lift>,
}

struct Suspension {
    signals: PerCorner<Signal>,
    baseline_mm: PerCorner<f64>,
    baseline_source: BaselineSource,
    /// The body on its wheels: front roll, rear roll and pitch, calibrated if
    /// that was possible.
    lean: Trace<3>,
    /// Largest change from the baseline over the session, in mm.
    peak_change_mm: f64,
}

struct SteeringTrack {
    signal: Signal,
    /// Multiplies the recorded value to give -1..1, positive right.
    to_right: Option<f64>,
}

/// One session, ready to be asked for poses.
pub struct Replay {
    paths: Vec<Result<TrackPath, TrackError>>,
    direction: Option<Channel>,
    steering: Option<SteeringTrack>,
    suspension: Result<Suspension, AnalysisError>,
    /// Recorded camber, once a game provides it.
    camber: Option<PerCorner<Signal>>,
    loads: Option<PerCorner<Signal>>,
    horizon: Horizon,
    calibration: Option<Calibration>,
    geometry: GeometryConfig,
    dimensions: DimensionsSource,
    scope: Option<Scope>,
}

impl Replay {
    /// Prepare `session`, with one map path per range in `ranges`
    /// (`(start_ms, end_ms)`, such as the laps being compared).
    #[must_use]
    pub fn new(session: &Session, ranges: &[(f64, f64)], config: &AnalysisConfig) -> Self {
        let resolver = Resolver::new(session, &config.channels);
        let paths: Vec<_> = ranges
            .iter()
            .map(|&range| TrackPath::from_session(session, range))
            .collect();
        let steering = resolver.signal(Role::Steering).ok().map(|signal| {
            let to_right = right_factor(&signal, paths.iter().flatten());
            SteeringTrack { signal, to_right }
        });
        let direction = logged_direction(session, (f64::NEG_INFINITY, f64::INFINITY))
            .filter(|c| fits_travel(c, paths.iter().flatten()));
        let contact = contact(session);
        let (geometry, dimensions) = sized(&config.geometry, contact.as_ref());
        let mut horizon = Horizon::new(session, contact);
        let loads = resolver.corners(WheelQuantity::Load).ok();
        let mut suspension = Suspension::new(session, &resolver, config, &geometry);
        let mut calibration = None;
        if let Ok(s) = &mut suspension {
            let speed = resolver.signal(Role::Speed).ok();
            calibration = speed.and_then(|speed| {
                let from_contact = loads.as_ref().and_then(|loads| {
                    let measured = |t| horizon.lean(t);
                    on_contact_points(&s.lean.timecodes, &speed, loads, &|t| s.lean(t), &measured)
                });
                from_contact.or_else(|| {
                    let track = Track {
                        position: rbr_position(session)?,
                        direction: direction.as_ref()?,
                        car: horizon.car_trace()?,
                    };
                    let change = |t| s.travel(t).map(|travel| travel.change_mm);
                    on_wheels_in_line(&track, &speed, &change, geometry.wheelbase_mm)
                })
            });
            s.calibrate(calibration.as_ref());
            horizon.stand_on_suspension(&s.lean);
        }
        Self {
            horizon,
            direction,
            camber: resolver.corners(WheelQuantity::Camber).ok(),
            loads,
            steering,
            suspension,
            calibration,
            geometry,
            dimensions,
            scope: Scope::new(session, &paths.iter().flatten().collect::<Vec<_>>(), config),
            paths,
        }
    }

    /// The path of one of the ranges given to [`Replay::new`].
    ///
    /// # Errors
    ///
    /// Why there is no map; also [`TrackError::NoMovement`] for a range that
    /// was not given.
    pub fn path(&self, range: usize) -> Result<&TrackPath, TrackError> {
        match self.paths.get(range) {
            Some(path) => path.as_ref().map_err(|e| *e),
            None => Err(TrackError::NoMovement),
        }
    }

    /// Every path there is, with the index of its range.
    pub fn paths(&self) -> impl Iterator<Item = (usize, &TrackPath)> {
        let paths = self.paths.iter().enumerate();
        paths.filter_map(|(i, path)| Some((i, path.as_ref().ok()?)))
    }

    /// The car's size: as configured, or its own if the recording shows it and
    /// none was configured.
    #[must_use]
    pub const fn geometry(&self) -> &GeometryConfig {
        &self.geometry
    }

    #[must_use]
    pub const fn dimensions(&self) -> DimensionsSource {
        self.dimensions
    }

    /// How the car leans for the travel its suspension shows, if this
    /// recording says so clearly enough.
    #[must_use]
    pub const fn calibration(&self) -> Option<&Calibration> {
        self.calibration.as_ref()
    }

    /// Lateral and longitudinal g, if recorded or possible to work out.
    #[must_use]
    pub const fn scope(&self) -> Option<&Scope> {
        self.scope.as_ref()
    }

    /// What counts as level, or why there is no suspension data.
    ///
    /// # Errors
    ///
    /// As [`attitude_trace`].
    pub fn baseline(&self) -> Result<BaselineSource, &AnalysisError> {
        let suspension = self.suspension.as_ref()?;
        Ok(suspension.baseline_source)
    }

    /// Largest suspension movement away from level in the session, in mm:
    /// a scale for travel bars.
    #[must_use]
    pub fn peak_travel_change_mm(&self) -> Option<f64> {
        self.suspension.as_ref().ok().map(|s| s.peak_change_mm)
    }

    /// The steepest ground of the session: room for [`crate::draw`] to leave.
    #[must_use]
    pub fn steepest(&self) -> Steepest {
        self.horizon.steepest()
    }

    /// The car at `time_ms`, placed on the path of range `range`.
    #[must_use]
    pub fn pose(&self, range: usize, time_ms: f64) -> CarPose {
        let path = self.path(range).ok();
        let on_path = path.and_then(|p| {
            let (first, last) = (p.points.first()?.time_ms, p.points.last()?.time_ms);
            within(time_ms, first, last)
        });
        let suspension = self.suspension.as_ref().ok();
        let travel = suspension.and_then(|s| s.travel(time_ms));
        let on_wheels = suspension.and_then(|s| s.lean(time_ms));
        let measured = self.horizon.lean(time_ms);
        let ground = self.horizon.ground(time_ms);
        let attitude = self.horizon.car(time_ms);
        let body = on_wheels.map(|on_wheels| {
            let lean = measured.unwrap_or(on_wheels);
            // Across the car, the ground is one plane through both axles.
            let roll_deg = match (measured, attitude, ground) {
                (Some(_), Some(car), Some(ground)) => wrapped(car.roll_deg - ground.bank_deg),
                _ => lean.roll(),
            };
            Body {
                roll_deg,
                pitch_deg: lean.pitch,
                front_roll_deg: lean.front_roll,
                rear_roll_deg: lean.rear_roll,
                source: match (measured, self.calibration) {
                    (Some(_), _) => BodySource::Measured,
                    (None, Some(_)) => BodySource::Fitted,
                    (None, None) => BodySource::Travel,
                },
            }
        });
        let loads = self
            .loads
            .as_ref()
            .and_then(|loads| sample_wheels(loads, time_ms));
        let lift = measured
            .zip(on_wheels)
            .zip(loads)
            .and_then(|((car, on_wheels), loads)| {
                Lift::new(car, on_wheels, &loads, &self.geometry)
            });
        let recorded = self.camber.as_ref().and_then(|c| sample_wheels(c, time_ms));
        let camber = match (recorded, travel) {
            (Some(deg), _) => Some(Camber {
                deg,
                source: CamberSource::Recorded,
            }),
            (None, Some(travel)) => on_wheels.map(|lean| Camber {
                deg: camber_change_deg(&travel.change_mm, [lean.front_roll, lean.rear_roll]),
                source: CamberSource::EstimatedChange,
            }),
            (None, None) => None,
        };
        CarPose {
            time_ms,
            position: path
                .zip(on_path)
                .and_then(|(p, time)| p.position_at_time(time)),
            yaw: path
                .zip(on_path)
                .and_then(|(p, time)| self.yaw(p, time_ms, time)),
            steering: self.steering.as_ref().and_then(|s| {
                let value = sample(&s.signal.timecodes, &s.signal.values, time_ms)?;
                Some(Steering {
                    value,
                    unit: s.signal.unit,
                    to_right: s.to_right.map(|f| (value * f).clamp(-1.0, 1.0)),
                })
            }),
            travel,
            camber,
            body,
            attitude,
            ground,
            lift,
        }
    }

    fn yaw(&self, path: &TrackPath, time_ms: f64, on_path: f64) -> Option<Yaw> {
        // A GPS map has its own axes, which `heading` says nothing about.
        let logged = self
            .direction
            .as_ref()
            .filter(|_| !matches!(path.source, PositionSource::Gps { .. }))
            .and_then(|c| sample(&c.timecodes, &c.values, time_ms));
        if let Some(rad) = logged {
            let source = YawSource::Heading;
            return Some(Yaw { rad, source });
        }
        let source = YawSource::DirectionOfTravel;
        path.direction_at_time(on_path)
            .map(|rad| Yaw { rad, source })
    }
}

impl Suspension {
    fn new(
        session: &Session,
        resolver: &Resolver<'_>,
        config: &AnalysisConfig,
        geometry: &GeometryConfig,
    ) -> Result<Self, AnalysisError> {
        let signals = resolver.corners(WheelQuantity::SuspensionTravel)?;
        let attitude = attitude_trace(session, TimeRange::whole(session), config)?;
        let baseline_mm = attitude.baseline_mm;
        let change = |c: Corner| {
            let base = baseline_mm.get(c);
            let values = signals.get(c).values.iter();
            values.map(|v| (v - base).abs()).fold(0.0, f64::max)
        };
        let lean = |t: f64| {
            let recorded_mm = sample_wheels(&signals, t)?;
            let change = PerCorner::from_fn(|c| recorded_mm.get(c) - baseline_mm.get(c));
            let lean = Lean::from_travel(&change, geometry);
            Some([lean.front_roll, lean.rear_roll, lean.pitch])
        };
        let times = signals.0[0].timecodes.iter();
        let lean = Trace::collect(times.map(|&t| (t, lean(t))))
            .ok_or(AnalysisError::NoSamplesInRange(signals.0[0].role))?;
        Ok(Self {
            peak_change_mm: Corner::ALL.map(change).into_iter().fold(0.0, f64::max),
            baseline_mm,
            baseline_source: attitude.baseline_source,
            lean,
            signals,
        })
    }

    fn calibrate(&mut self, by: Option<&Calibration>) {
        self.lean.change(|[front_roll, rear_roll, pitch]| {
            let lean = Lean {
                front_roll,
                rear_roll,
                pitch,
            };
            let lean = lean.calibrated(by);
            [lean.front_roll, lean.rear_roll, lean.pitch]
        });
    }

    fn lean(&self, time_ms: f64) -> Option<Lean> {
        let [front_roll, rear_roll, pitch] = self.lean.at(time_ms)?;
        Some(Lean {
            front_roll,
            rear_roll,
            pitch,
        })
    }

    fn travel(&self, time_ms: f64) -> Option<WheelTravel> {
        let recorded_mm = sample_wheels(&self.signals, time_ms)?;
        let change_mm = PerCorner::from_fn(|c| recorded_mm.get(c) - self.baseline_mm.get(c));
        Some(WheelTravel {
            recorded_mm,
            change_mm,
        })
    }
}

/// RBR's position, height last. Its axes are those of the map.
fn rbr_position(session: &Session) -> Option<[&Channel; 3]> {
    let get = |name: &str| session.channels.get(name).filter(|c| c.varies());
    Some([get("position.x")?, get("position.y")?, get("position.z")?])
}

fn sample_wheels(signals: &PerCorner<Signal>, time_ms: f64) -> Option<PerCorner<f64>> {
    let at = |signal: &Signal| sample(&signal.timecodes, &signal.values, time_ms);
    let [fl, fr, rl, rr] = &signals.0;
    Some(PerCorner([at(fl)?, at(fr)?, at(rl)?, at(rr)?]))
}

/// Whether the car mostly points where it moves. If not, the simulator's
/// heading is not what it was taken for, and is better left out.
fn fits_travel<'a>(direction: &Channel, paths: impl Iterator<Item = &'a TrackPath>) -> bool {
    const CHECKS_PER_PATH: usize = 300;
    let (mut agreement, mut count) = (0.0, 0.0);
    for path in paths {
        let step = path.points.len().div_ceil(CHECKS_PER_PATH);
        for point in path.points.iter().step_by(step) {
            let logged = sample(&direction.timecodes, &direction.values, point.time_ms);
            if let Some((a, b)) = logged.zip(path.direction_at_time(point.time_ms)) {
                agreement += (a - b).cos();
                count += 1.0;
            }
        }
    }
    // An average of 60 degrees: more than any stage is driven sideways.
    agreement >= 0.5 * count
}

/// `t` moved into `first..=last` if it is at most [`EDGE_MS`] outside.
fn within(t: f64, first: f64, last: f64) -> Option<f64> {
    (t >= first - EDGE_MS && t <= last + EDGE_MS && first <= last).then(|| t.clamp(first, last))
}

/// Linear interpolation that leaves holes in the recording empty. `times`
/// strictly increase.
pub(crate) fn sample(times: &[f64], values: &[f64], t: f64) -> Option<f64> {
    let t = within(t, *times.first()?, *times.last()?)?;
    let after = times.partition_point(|&x| x <= t);
    let before = after.checked_sub(1)?;
    let (t0, v0) = (times[before], *values.get(before)?);
    let Some((&t1, &v1)) = times.get(after).zip(values.get(after)) else {
        return Some(v0);
    };
    if t <= t0 {
        return Some(v0);
    }
    // Some logs are slow throughout; that is not a hole.
    #[allow(clippy::cast_precision_loss)]
    let mean_interval = (times[times.len() - 1] - times[0]) / (times.len() - 1) as f64;
    if t1 - t0 > (5.0 * mean_interval).max(MIN_GAP_MS) {
        return None;
    }
    Some(v0 + (v1 - v0) * (t - t0) / (t1 - t0))
}

/// Factor from the recorded steering value to -1..1 with right positive.
fn right_factor<'a>(signal: &Signal, paths: impl Iterator<Item = &'a TrackPath>) -> Option<f64> {
    // AC Rally documents its range and sign. RBR's `steering` was checked
    // against the driven path; on snow there is too much counter-steering for
    // the bends to tell.
    if matches!(signal.channel.as_str(), "steer_angle" | "steering") && signal.unit == Unit::Ratio {
        return Some(1.0);
    }
    let lock = match signal.unit {
        Unit::Ratio => 1.0,
        _ => signal.values.iter().fold(0.0, |m: f64, v| m.max(v.abs())),
    };
    if lock <= 0.0 {
        return None;
    }
    // Otherwise let the bends tell. Counter-steering disagrees with them, but
    // only for part of a run.
    bend_sign(signal, paths).map(|sign| sign / lock)
}

/// 1 if `signal` is positive in right turns, -1 if in left turns, `None` if
/// it does not follow the bends.
pub(crate) fn bend_sign<'a>(
    signal: &Signal,
    paths: impl Iterator<Item = &'a TrackPath>,
) -> Option<f64> {
    let (mut covariance, mut signal2, mut bend2) = (0.0, 0.0, 0.0);
    for point in paths.flat_map(|p| &p.points) {
        if let Some(value) = sample(&signal.timecodes, &signal.values, point.time_ms) {
            covariance -= value * point.curvature; // curvature is positive to the left
            signal2 += value * value;
            bend2 += point.curvature * point.curvature;
        }
    }
    let correlation = covariance / (signal2 * bend2).sqrt();
    (correlation.abs() > 0.3).then(|| correlation.signum())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampling_interpolates_but_not_across_holes_or_far_past_the_ends() {
        let t: Vec<f64> = (0..100)
            .map(|i| f64::from(i) * 10.0)
            .chain([9000.0])
            .collect();
        let v = &t;
        assert_eq!(sample(&t, v, 5.0), Some(5.0));
        assert_eq!(sample(&t, v, -200.0), Some(0.0));
        assert_eq!(sample(&t, v, -300.0), None);
        assert_eq!(sample(&t, v, 5000.0), None);
        assert_eq!(sample(&t, v, 990.0), Some(990.0));
        assert_eq!(sample(&t, v, 9100.0), Some(9000.0));
        assert_eq!(sample(&t, v, f64::NAN), None);
        assert_eq!(sample(&[], &[], 0.0), None);
        // One row per 5 s throughout is slow, not broken.
        assert_eq!(
            sample(&[0.0, 5000.0, 10_000.0], &[0.0, 1.0, 2.0], 2500.0),
            Some(0.5)
        );
    }

    #[test]
    fn rbr_steering_is_positive_to_the_right_without_any_bends() {
        let signal = |channel: &str| Signal {
            role: Role::Steering,
            interpolate: true,
            note: Default::default(),
            channel: channel.into(),
            timecodes: vec![0.0, 10.0],
            values: vec![-0.5, 0.5],
            unit: Unit::Ratio,
        };
        assert_eq!(right_factor(&signal("steering"), [].iter()), Some(1.0));
        assert_eq!(right_factor(&signal("other"), [].iter()), None);
    }
}
