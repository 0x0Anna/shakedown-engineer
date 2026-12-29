use sde_analysis::{
    attitude_trace, AnalysisConfig, AnalysisError, AttitudeTrace, BaselineSource, Corner,
    GeometryConfig, PerCorner, Resolver, Role, Signal, TimeRange, Unit, WheelQuantity,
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

/// Estimated from suspension travel; tyre deflection and road slope are not
/// in it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Body {
    /// Positive leans to the right (left turn).
    pub roll_deg: f64,
    /// Positive is nose up, negative is dive.
    pub pitch_deg: f64,
}

/// The car at one moment. Whatever the recording lacks is `None`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CarPose {
    pub time_ms: f64,
    pub position: Option<PathPosition>,
    pub yaw: Option<Yaw>,
    pub steering: Option<Steering>,
    pub travel: Option<WheelTravel>,
    pub body: Option<Body>,
}

struct Suspension {
    signals: PerCorner<Signal>,
    attitude: AttitudeTrace,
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
    geometry: GeometryConfig,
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
        Self {
            direction: logged_direction(session, (f64::NEG_INFINITY, f64::INFINITY)),
            steering,
            suspension: Suspension::new(session, &resolver, config),
            geometry: config.geometry.clone(),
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

    #[must_use]
    pub const fn geometry(&self) -> &GeometryConfig {
        &self.geometry
    }

    /// What counts as level, or why there is no suspension data.
    ///
    /// # Errors
    ///
    /// As [`attitude_trace`].
    pub fn baseline(&self) -> Result<BaselineSource, &AnalysisError> {
        let suspension = self.suspension.as_ref()?;
        Ok(suspension.attitude.baseline_source)
    }

    /// Largest suspension movement away from level in the session, in mm:
    /// a scale for travel bars.
    #[must_use]
    pub fn peak_travel_change_mm(&self) -> Option<f64> {
        self.suspension.as_ref().ok().map(|s| s.peak_change_mm)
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
            travel: suspension.and_then(|s| s.travel(time_ms)),
            body: suspension.and_then(|s| {
                let at = |values: &[f64]| sample(&s.attitude.timecodes, values, time_ms);
                Some(Body {
                    roll_deg: at(&s.attitude.roll_deg)?,
                    pitch_deg: at(&s.attitude.pitch_deg)?,
                })
            }),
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
    ) -> Result<Self, AnalysisError> {
        let signals = resolver.corners(WheelQuantity::SuspensionTravel)?;
        let attitude = attitude_trace(session, TimeRange::whole(session), config)?;
        let change = |c: Corner| {
            let base = attitude.baseline_mm.get(c);
            let values = signals.get(c).values.iter();
            values.map(|v| (v - base).abs()).fold(0.0, f64::max)
        };
        Ok(Self {
            peak_change_mm: Corner::ALL.map(change).into_iter().fold(0.0, f64::max),
            signals,
            attitude,
        })
    }

    fn travel(&self, time_ms: f64) -> Option<WheelTravel> {
        let at = PerCorner::from_fn(|c| {
            let signal = self.signals.get(c);
            sample(&signal.timecodes, &signal.values, time_ms)
        });
        let [Some(fl), Some(fr), Some(rl), Some(rr)] = at.0 else {
            return None;
        };
        let recorded_mm = PerCorner([fl, fr, rl, rr]);
        Some(WheelTravel {
            recorded_mm,
            change_mm: PerCorner::from_fn(|c| {
                recorded_mm.get(c) - self.attitude.baseline_mm.get(c)
            }),
        })
    }
}

/// `t` moved into `first..=last` if it is at most [`EDGE_MS`] outside.
fn within(t: f64, first: f64, last: f64) -> Option<f64> {
    (t >= first - EDGE_MS && t <= last + EDGE_MS && first <= last).then(|| t.clamp(first, last))
}

/// Linear interpolation that leaves holes in the recording empty. `times`
/// strictly increase.
fn sample(times: &[f64], values: &[f64], t: f64) -> Option<f64> {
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
    // AC Rally documents its range and sign.
    if signal.channel == "steer_angle" && signal.unit == Unit::Ratio {
        return Some(1.0);
    }
    let peak = signal.values.iter().fold(0.0, |m: f64, v| m.max(v.abs()));
    if peak <= 0.0 {
        return None;
    }
    // Otherwise let the bends tell. Counter-steering disagrees with them, but
    // only for part of a run.
    let (mut covariance, mut steer2, mut bend2) = (0.0, 0.0, 0.0);
    for point in paths.flat_map(|p| &p.points) {
        if let Some(steer) = sample(&signal.timecodes, &signal.values, point.time_ms) {
            covariance -= steer * point.curvature; // curvature is positive to the left
            steer2 += steer * steer;
            bend2 += point.curvature * point.curvature;
        }
    }
    let correlation = covariance / (steer2 * bend2).sqrt();
    (correlation.abs() > 0.3).then(|| correlation.signum() / peak)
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
}
