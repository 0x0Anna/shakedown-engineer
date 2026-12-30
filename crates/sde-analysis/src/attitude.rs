//! Body roll, pitch and ride-height change estimated from suspension travel.
//!
//! These are estimates. Travel only sees the body move relative to the
//! wheels, so tyre deflection and road slope are missing, and the angles
//! scale with the configured track width and wheelbase. AC Rally publishes no
//! usable ride height, which is why it is derived here.

use crate::channels::{PerCorner, Role, WheelQuantity};
use crate::series::{percentile, regression, Ctx, Stats, Timeline};
use crate::{AnalysisConfig, AnalysisError, BaselineMode, TimeRange};

/// Where the level reference came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaselineSource {
    Configured,
    /// Median travel while standing before the first drive-off.
    Standstill,
    /// Median travel over the range, for want of a standstill. Only changes
    /// within the run mean anything then, not absolute values.
    RangeMedian,
}

/// Estimated attitude over time, one value per timecode.
#[derive(Debug, Clone, PartialEq)]
pub struct AttitudeTrace {
    pub timecodes: Vec<f64>,
    /// Positive leans to the right (left turn).
    pub roll_deg: Vec<f64>,
    /// Positive is nose up (squat), negative is dive.
    pub pitch_deg: Vec<f64>,
    /// Positive is higher than the baseline.
    pub front_height_mm: Vec<f64>,
    pub rear_height_mm: Vec<f64>,
    pub baseline_mm: PerCorner<f64>,
    pub baseline_source: BaselineSource,
}

/// Attitude summary while driving. All values are estimates relative to the
/// baseline; signs as in [`AttitudeTrace`].
#[derive(Debug, Clone, PartialEq)]
pub struct AttitudeAnalysis {
    pub baseline_mm: PerCorner<f64>,
    pub baseline_source: BaselineSource,
    pub roll_deg: Stats,
    pub pitch_deg: Stats,
    /// Mean absolute roll of each axle on its own track width.
    pub front_abs_roll_deg: f64,
    pub rear_abs_roll_deg: f64,
    /// `front / (front + rear)` of the above, 0..1. Above 0.5 the front
    /// suspension moves through more roll than the rear, so the front is the
    /// relatively softer axle in roll.
    pub front_roll_share: Option<f64>,
    /// Degrees of roll per g of lateral acceleration, as a magnitude.
    pub roll_gradient_deg_per_g: Option<f64>,
    /// Degrees of pitch per g of longitudinal acceleration, as a magnitude.
    pub pitch_gradient_deg_per_g: Option<f64>,
    pub front_height_change_mm: Stats,
    pub rear_height_change_mm: Stats,
}

/// Roll of one axle: positive when the right side is compressed more.
fn axle_roll_deg(left_mm: f64, right_mm: f64, track_mm: f64) -> f64 {
    (right_mm - left_mm).atan2(track_mm).to_degrees()
}

fn trace(ctx: &Ctx<'_>) -> Result<(Timeline, PerCorner<Vec<f64>>, AttitudeTrace), AnalysisError> {
    let geometry = &ctx.config.geometry;
    let signals = ctx.resolver.corners(WheelQuantity::SuspensionTravel)?;
    let timeline = ctx.timeline(&signals.0[0])?;
    let mut travel = PerCorner::from_fn(|c| ctx.sample(signals.get(c), &timeline));

    let (baseline_mm, baseline_source) = match geometry.baseline {
        BaselineMode::Fixed(mm) => (mm, BaselineSource::Configured),
        BaselineMode::Auto => match standstill_travel(ctx)? {
            Some(mm) => (mm, BaselineSource::Standstill),
            None => (
                PerCorner::from_fn(|c| percentile(travel.get(c).clone(), 0.5).unwrap_or(0.0)),
                BaselineSource::RangeMedian,
            ),
        },
    };
    for (values, base) in travel.0.iter_mut().zip(baseline_mm.0) {
        values.iter_mut().for_each(|v| *v -= base);
    }

    let track = (geometry.front_track_mm + geometry.rear_track_mm) / 2.0;
    let [fl, fr, rl, rr] = &travel.0;
    let per_sample = |f: &dyn Fn(usize) -> f64| (0..timeline.t.len()).map(f).collect::<Vec<_>>();
    let trace = AttitudeTrace {
        timecodes: timeline.t.clone(),
        roll_deg: per_sample(&|i| {
            axle_roll_deg((fl[i] + rl[i]) / 2.0, (fr[i] + rr[i]) / 2.0, track)
        }),
        pitch_deg: per_sample(&|i| {
            ((rl[i] + rr[i]) / 2.0 - (fl[i] + fr[i]) / 2.0)
                .atan2(geometry.wheelbase_mm)
                .to_degrees()
        }),
        front_height_mm: per_sample(&|i| -(fl[i] + fr[i]) / 2.0),
        rear_height_mm: per_sample(&|i| -(rl[i] + rr[i]) / 2.0),
        baseline_mm,
        baseline_source,
    };
    Ok((timeline, travel, trace))
}

/// Median travel while standing still before first exceeding 20 km/h. Later
/// stops do not count: the car may have ended up in a ditch.
fn standstill_travel(ctx: &Ctx<'_>) -> Result<Option<PerCorner<f64>>, AnalysisError> {
    let session = Ctx {
        range: TimeRange::new(f64::NEG_INFINITY, f64::INFINITY),
        ..*ctx
    };
    let signals = session.resolver.corners(WheelQuantity::SuspensionTravel)?;
    let timeline = session.timeline(&signals.0[0])?;
    let Some(speed) = session.column(Role::Speed, &timeline) else {
        return Ok(None);
    };
    let drive_off = speed.iter().position(|v| *v > 20.0).unwrap_or(0);
    let medians = PerCorner::from_fn(|c| {
        let travel = session.sample(signals.get(c), &timeline);
        let still = (0..drive_off).filter(|&i| speed[i] < 1.0);
        percentile(still.map(|i| travel[i]).collect(), 0.5)
    });
    Ok(match medians.0 {
        [Some(a), Some(b), Some(c), Some(d)] => Some(PerCorner([a, b, c, d])),
        _ => None,
    })
}

/// Estimated roll, pitch and ride-height change for plotting.
///
/// # Errors
///
/// Needs suspension travel at all four corners.
pub fn attitude_trace(
    session: &sde_core::Session,
    range: TimeRange,
    config: &AnalysisConfig,
) -> Result<AttitudeTrace, AnalysisError> {
    trace(&Ctx::new(session, range, config)?).map(|(_, _, trace)| trace)
}

/// Estimated roll, pitch and ride-height change, summarised.
///
/// # Errors
///
/// Needs suspension travel at all four corners and some driving in the range.
pub fn analyse_attitude(
    session: &sde_core::Session,
    range: TimeRange,
    config: &AnalysisConfig,
) -> Result<AttitudeAnalysis, AnalysisError> {
    let ctx = Ctx::new(session, range, config)?;
    let (timeline, travel, trace) = trace(&ctx)?;
    let moving = ctx.faster_than(config.min_speed_kmh, &timeline);
    let used = |i: usize| moving[i];
    let empty = AnalysisError::NoSamplesInRange(Role::Wheel(
        WheelQuantity::SuspensionTravel,
        crate::Corner::FrontLeft,
    ));
    let stats = |values: &[f64]| timeline.stats(values, used).ok_or_else(|| empty.clone());

    let [fl, fr, rl, rr] = &travel.0;
    let geometry = &config.geometry;
    let abs_roll = |left: &[f64], right: &[f64], track: f64| {
        timeline
            .mean(|i| axle_roll_deg(left[i], right[i], track).abs(), used)
            .ok_or_else(|| empty.clone())
    };
    let front = abs_roll(fl, fr, geometry.front_track_mm)?;
    let rear = abs_roll(rl, rr, geometry.rear_track_mm)?;
    let gradient = |role: Role, angle: &[f64]| {
        let g = ctx.column(role, &timeline)?;
        regression(&timeline, &g, angle, used).map(f64::abs)
    };

    Ok(AttitudeAnalysis {
        baseline_mm: trace.baseline_mm,
        baseline_source: trace.baseline_source,
        roll_deg: stats(&trace.roll_deg)?,
        pitch_deg: stats(&trace.pitch_deg)?,
        front_abs_roll_deg: front,
        rear_abs_roll_deg: rear,
        front_roll_share: (front + rear > 0.0).then_some(front / (front + rear)),
        roll_gradient_deg_per_g: gradient(Role::LateralG, &trace.roll_deg),
        pitch_gradient_deg_per_g: gradient(Role::LongitudinalG, &trace.pitch_deg),
        front_height_change_mm: stats(&trace.front_height_mm)?,
        rear_height_change_mm: stats(&trace.rear_height_mm)?,
    })
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use super::*;
    use crate::testutil::{from_fn, session, times, wheels};

    /// 2 s standing at 150/130 mm, then driving with sinusoidal roll of
    /// 30 mm across the car, proportional to lateral g.
    fn rolling() -> sde_core::Session {
        let t = times(12.0);
        let g = |s: f64| {
            if s < 2.0 {
                0.0
            } else {
                (TAU * 0.5 * (s - 2.0)).sin()
            }
        };
        let mut channels = wheels("suspension_travel", "mm", &t, |c, s| {
            let side = if c.label().ends_with('R') { 1.0 } else { -1.0 };
            let level = if c.is_front() { 150.0 } else { 130.0 };
            let share = if c.is_front() { 20.0 } else { 10.0 };
            level + side * share * g(s)
        });
        channels.push(from_fn("speed_kmh", "km/h", &t, |s| {
            if s < 2.0 {
                0.0
            } else {
                80.0
            }
        }));
        channels.push(from_fn("g_force_x", "g", &t, g));
        session(channels)
    }

    #[test]
    fn roll_follows_the_geometry_and_the_static_offset_cancels() {
        let s = rolling();
        let a = analyse_attitude(&s, TimeRange::whole(&s), &AnalysisConfig::default()).unwrap();
        assert_eq!(a.baseline_source, BaselineSource::Standstill);
        assert_eq!(a.baseline_mm, PerCorner([150.0, 150.0, 130.0, 130.0]));
        let peak = 30f64.atan2(1550.0).to_degrees();
        assert!((a.roll_deg.max - peak).abs() < 1e-3, "{a:?}");
        assert!((a.roll_deg.min + peak).abs() < 1e-3);
        assert!(a.pitch_deg.max.abs() < 1e-9);
        assert!((a.front_roll_share.unwrap() - 2.0 / 3.0).abs() < 1e-3);
        assert!((a.roll_gradient_deg_per_g.unwrap() - peak).abs() < 1e-3);
        assert_eq!(a.pitch_gradient_deg_per_g, None);
    }

    #[test]
    fn braking_dive_is_negative_pitch_and_a_lower_front() {
        let t = times(1.0);
        let s = session(wheels("suspension_travel", "mm", &t, |c, _| {
            if c.is_front() {
                180.0
            } else {
                120.0
            }
        }));
        let mut config = AnalysisConfig::default();
        config.geometry.baseline = BaselineMode::Fixed(PerCorner([150.0; 4]));
        let a = analyse_attitude(&s, TimeRange::whole(&s), &config).unwrap();
        assert!((a.pitch_deg.mean + 60f64.atan2(2550.0).to_degrees()).abs() < 1e-9);
        assert!((a.front_height_change_mm.mean + 30.0).abs() < 1e-9);
        assert!((a.rear_height_change_mm.mean - 30.0).abs() < 1e-9);
    }

    #[test]
    fn without_a_standstill_the_range_median_is_level() {
        let t = times(1.0);
        let s = session(wheels("suspension_travel", "mm", &t, |_, s| 100.0 + s));
        let a = attitude_trace(&s, TimeRange::whole(&s), &AnalysisConfig::default()).unwrap();
        assert_eq!(a.baseline_source, BaselineSource::RangeMedian);
        assert_eq!(a.timecodes.len(), a.roll_deg.len());
    }
}
