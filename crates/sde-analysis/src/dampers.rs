//! Suspension velocity and travel use.
//!
//! Velocities are at the wheel, because that is what the travel channels
//! measure. The motion ratio is not logged, so they are not damper shaft
//! velocities.

use crate::channels::{PerCorner, Role, Signal, WheelQuantity};
use crate::series::{bounds, median_interval, percent, percentile, slope, Ctx, Stats};
use crate::{AnalysisConfig, AnalysisError, Corner, DamperConfig, TimeRange};

/// Time spent in one band of velocity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HistogramBin {
    /// mm/s. The outermost bins also hold everything beyond them.
    pub from_mm_s: f64,
    pub to_mm_s: f64,
    pub time_s: f64,
    /// Of the corner's driving time.
    pub pct: f64,
}

/// Where a travel limit came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitSource {
    Configured,
    /// The travel exceeded for only 0.1 % of the session's samples. An
    /// estimate: the stop itself may lie further out.
    Observed,
}

/// Closeness to one end of the suspension's travel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TravelLimit {
    pub limit_mm: f64,
    pub source: LimitSource,
    /// Driving time within the configured margin of the limit.
    pub near_s: f64,
    pub near_pct: f64,
    /// Separate visits.
    pub visits: usize,
}

/// One corner's suspension movement while driving.
///
/// The five `*_pct` shares add up to 100. Bump is compression.
#[derive(Debug, Clone, PartialEq)]
pub struct CornerDamper {
    pub time_s: f64,
    pub histogram: Vec<HistogramBin>,
    pub static_pct: f64,
    pub low_bump_pct: f64,
    pub high_bump_pct: f64,
    pub low_rebound_pct: f64,
    pub high_rebound_pct: f64,
    /// `(bump - rebound) / (bump + rebound)` of time, -1..1. Positive means
    /// longer in bump, so the wheel compresses more slowly than it extends.
    pub asymmetry: f64,
    /// Mean velocity while in bump, mm/s, 0 if never.
    pub mean_bump_mm_s: f64,
    /// Mean velocity while in rebound, mm/s, as a positive number.
    pub mean_rebound_mm_s: f64,
    /// 95th percentile of velocity while in bump, mm/s.
    pub p95_bump_mm_s: f64,
    /// 95th percentile while in rebound, mm/s, as a positive number.
    pub p95_rebound_mm_s: f64,
    pub travel_mm: Stats,
    pub bump_limit: TravelLimit,
    pub droop_limit: TravelLimit,
}

impl CornerDamper {
    /// The deepest compression, measured from the droop limit. The recorded
    /// travel itself does not compare between games: each counts from a point
    /// of its own, and RBR's is negative throughout.
    #[must_use]
    pub fn deepest_from_droop_mm(&self) -> f64 {
        self.travel_mm.max - self.droop_limit.limit_mm
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DamperAnalysis {
    /// The low/high boundary used, mm/s.
    pub high_speed_mm_s: f64,
    pub corners: PerCorner<CornerDamper>,
}

/// Velocity in mm/s for each sample of a travel signal, bump positive.
pub(crate) fn velocity(travel: &Signal, config: &AnalysisConfig) -> Vec<f64> {
    slope(
        &travel.timecodes,
        &travel.values,
        finite_or(config.dampers.half_window_ms, 10.0).clamp(1.0, 100.0),
        config.max_gap_ms,
    )
}

fn finite_or(value: f64, fallback: f64) -> f64 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

/// Damper velocity distribution and travel use at each corner.
///
/// # Errors
///
/// Needs suspension travel at all four corners, sampled at least every
/// `max_gap_ms`, with some driving in the range.
pub fn analyse_dampers(
    session: &sde_core::Session,
    range: TimeRange,
    config: &AnalysisConfig,
) -> Result<DamperAnalysis, AnalysisError> {
    let ctx = Ctx::new(session, range, config)?;
    let travel = ctx.resolver.corners(WheelQuantity::SuspensionTravel)?;
    Ok(DamperAnalysis {
        high_speed_mm_s: config.dampers.high_speed_mm_s,
        corners: PerCorner::try_from_fn(|c| analyse_corner(&ctx, c, travel.get(c)))?,
    })
}

fn analyse_corner(
    ctx: &Ctx<'_>,
    corner: Corner,
    signal: &Signal,
) -> Result<CornerDamper, AnalysisError> {
    let cfg = &ctx.config.dampers;
    let timeline = ctx.dense_timeline(signal)?;
    let (from, to) = bounds(&signal.timecodes, ctx.range);
    // Over the whole session, so the range's own edges are not one-sided.
    let velocity = velocity(signal, ctx.config);
    let velocity = &velocity[from..to];
    let travel = &signal.values[from..to];
    let moving = ctx.faster_than(ctx.config.min_speed_kmh, &timeline);
    let used = |i: usize| moving[i] && velocity[i].is_finite();

    let time_s = timeline.time_s(used);
    let travel_mm = timeline
        .stats(travel, used)
        .ok_or(AnalysisError::NoSamplesInRange(signal.role))?;

    let still = cfg.static_band_mm_s.max(0.0);
    let bump = |i: usize| used(i) && velocity[i] > still;
    let rebound = |i: usize| used(i) && velocity[i] < -still;
    let fast = |i: usize| velocity[i].abs() > cfg.high_speed_mm_s;
    let share = |mask: &dyn Fn(usize) -> bool| percent(timeline.time_s(mask), time_s);
    let (bump_s, rebound_s) = (timeline.time_s(bump), timeline.time_s(rebound));
    let p95 = |mask: &dyn Fn(usize) -> bool| {
        let speeds = (0..velocity.len())
            .filter(|&i| mask(i))
            .map(|i| velocity[i].abs());
        percentile(speeds.collect(), 0.95).unwrap_or(0.0)
    };

    let limit = |configured: Option<PerCorner<f64>>, quantile: f64| {
        let (limit_mm, source) = match configured {
            Some(limits) => (*limits.get(corner), LimitSource::Configured),
            None => (
                percentile(signal.values.clone(), quantile).unwrap_or(f64::NAN),
                LimitSource::Observed,
            ),
        };
        let near = |i: usize| {
            used(i)
                && if quantile > 0.5 {
                    travel[i] >= limit_mm - cfg.limit_margin_mm
                } else {
                    travel[i] <= limit_mm + cfg.limit_margin_mm
                }
        };
        let near_s = timeline.time_s(near);
        TravelLimit {
            limit_mm,
            source,
            near_s,
            near_pct: percent(near_s, time_s),
            visits: timeline.spans(near, 0.0, 0.0).len(),
        }
    };

    Ok(CornerDamper {
        time_s,
        histogram: histogram(cfg, velocity, &timeline.dt, used, time_s),
        static_pct: share(&|i| used(i) && !bump(i) && !rebound(i)),
        low_bump_pct: share(&|i| bump(i) && !fast(i)),
        high_bump_pct: share(&|i| bump(i) && fast(i)),
        low_rebound_pct: share(&|i| rebound(i) && !fast(i)),
        high_rebound_pct: share(&|i| rebound(i) && fast(i)),
        asymmetry: percent(bump_s - rebound_s, bump_s + rebound_s) / 100.0,
        mean_bump_mm_s: timeline.mean(|i| velocity[i], bump).unwrap_or(0.0),
        mean_rebound_mm_s: timeline.mean(|i| -velocity[i], rebound).unwrap_or(0.0),
        p95_bump_mm_s: p95(&bump),
        p95_rebound_mm_s: p95(&rebound),
        travel_mm,
        bump_limit: limit(cfg.bump_limit_mm, 0.999),
        droop_limit: limit(cfg.droop_limit_mm, 0.001),
    })
}

fn histogram(
    cfg: &DamperConfig,
    velocity: &[f64],
    dt: &[f64],
    used: impl Fn(usize) -> bool,
    time_s: f64,
) -> Vec<HistogramBin> {
    let width = finite_or(cfg.bin_width_mm_s, 25.0).max(0.1);
    // Bins meet at zero, so none of them mixes bump and rebound.
    let side = (cfg.histogram_max_mm_s / width).ceil().clamp(1.0, 1000.0);
    let mut times = vec![0.0; 2 * side as usize];
    let last = (times.len() - 1) as f64;
    for i in (0..velocity.len()).filter(|&i| used(i)) {
        let bin = ((velocity[i] / width).floor() + side).clamp(0.0, last);
        times[bin as usize] += dt[i];
    }
    times
        .into_iter()
        .enumerate()
        .map(|(i, bin_s)| {
            let from_mm_s = (i as f64 - side) * width;
            HistogramBin {
                from_mm_s,
                to_mm_s: from_mm_s + width,
                time_s: bin_s,
                pct: percent(bin_s, time_s),
            }
        })
        .collect()
}

/// Timecodes in ms and velocities in mm/s.
type VelocityTrace = (Vec<f64>, Vec<f64>);

/// Velocity traces for [`crate::derived_channels`].
pub(crate) fn velocity_traces(ctx: &Ctx<'_>) -> Result<PerCorner<VelocityTrace>, AnalysisError> {
    let travel = ctx.resolver.corners(WheelQuantity::SuspensionTravel)?;
    PerCorner::try_from_fn(|c| {
        let signal = travel.get(c);
        let median_interval_ms = median_interval(&signal.timecodes);
        if median_interval_ms > ctx.config.max_gap_ms {
            return Err(AnalysisError::TooSparse {
                role: Role::Wheel(WheelQuantity::SuspensionTravel, c),
                median_interval_ms,
            });
        }
        let (from, to) = bounds(&signal.timecodes, ctx.range);
        Ok(signal.timecodes[from..to]
            .iter()
            .zip(&velocity(signal, ctx.config)[from..to])
            .filter(|(_, v)| v.is_finite())
            .unzip())
    })
}

#[cfg(test)]
mod tests {
    use std::f64::consts::{PI, TAU};

    use super::*;
    use crate::testutil::{channel, session, times, wheels};

    fn run(channels: Vec<sde_core::Channel>, config: &AnalysisConfig) -> CornerDamper {
        let s = session(channels);
        let a = analyse_dampers(&s, TimeRange::whole(&s), config).unwrap();
        a.corners.0[0].clone()
    }

    #[test]
    fn sine_travel_gives_the_known_velocity_distribution() {
        // 20 mm at 2 Hz: peak velocity 2 pi f A = 251.3 mm/s.
        let t = times(10.0);
        let travel = wheels("suspension_travel", "m", &t, |_, s| {
            0.1 + 0.02 * (TAU * 2.0 * s).sin()
        });
        let d = run(travel, &AnalysisConfig::default());
        let peak = TAU * 2.0 * 20.0;
        // |v| > 100 for 1 - 2/pi asin(100/peak) of the time, half each way.
        let high = 50.0 * (1.0 - 2.0 / PI * (100.0 / peak).asin());
        assert!((d.high_bump_pct - high).abs() < 0.7, "{d:?}");
        assert!((d.high_rebound_pct - high).abs() < 0.7);
        assert!(d.asymmetry.abs() < 0.01);
        // 95th percentile of a rectified sine is sin(0.95 pi / 2) of peak.
        let p95 = peak * (0.95 * PI / 2.0).sin();
        assert!((d.p95_bump_mm_s - p95).abs() < 0.02 * peak);
        let shares = d.static_pct
            + d.low_bump_pct
            + d.high_bump_pct
            + d.low_rebound_pct
            + d.high_rebound_pct;
        assert!((shares - 100.0).abs() < 1e-6);
        let histogram: f64 = d.histogram.iter().map(|b| b.pct).sum();
        assert!((histogram - 100.0).abs() < 1e-6);
        assert_eq!(d.histogram.len(), 40);
        assert_eq!(d.histogram[20].from_mm_s, 0.0);
    }

    #[test]
    fn slow_bump_and_fast_rebound_show_as_asymmetry() {
        // Up 90 mm in 0.9 s (100 mm/s), down in 0.3 s (300 mm/s).
        let t = times(12.0);
        let travel = wheels("suspension_travel", "mm", &t, |_, s| {
            let p = (s % 1.2) / 1.2;
            50.0 + if p < 0.75 {
                p * 120.0
            } else {
                (1.0 - p) * 360.0
            }
        });
        let d = run(travel, &AnalysisConfig::default());
        assert!((d.asymmetry - 0.5).abs() < 0.05, "{}", d.asymmetry);
        assert!((d.mean_bump_mm_s - 100.0).abs() < 6.0);
        assert!((d.mean_rebound_mm_s - 300.0).abs() < 15.0);
    }

    #[test]
    fn velocity_beyond_the_histogram_lands_in_the_outer_bins() {
        let t = times(2.0);
        let travel = wheels("suspension_travel", "mm", &t, |_, s| 5.0 + s * 900.0);
        let d = run(travel, &AnalysisConfig::default());
        assert!((d.histogram.last().unwrap().pct - 100.0).abs() < 1e-6);
    }

    #[test]
    fn configured_and_observed_limits_are_labelled() {
        // Resting on the stop at 200 mm for a quarter of the time.
        let t = times(8.0);
        let make = || {
            wheels("suspension_travel", "mm", &t, |_, s| {
                (100.0 + 141.421_356 * (TAU * s).sin()).clamp(20.0, 200.0)
            })
        };
        let mut config = AnalysisConfig::default();
        config.dampers.limit_margin_mm = 0.5;
        let d = run(make(), &config);
        assert_eq!(d.bump_limit.source, LimitSource::Observed);
        assert!((d.bump_limit.limit_mm - 200.0).abs() < 1e-9);
        assert!((d.bump_limit.near_pct - 25.0).abs() < 1.0, "{d:?}");
        assert_eq!(d.bump_limit.visits, 8);

        config.dampers.bump_limit_mm = Some(PerCorner([250.0; 4]));
        let d = run(make(), &config);
        assert_eq!(d.bump_limit.source, LimitSource::Configured);
        assert_eq!((d.bump_limit.near_s, d.bump_limit.visits), (0.0, 0));
    }

    #[test]
    fn standing_still_is_left_out() {
        let t = times(10.0);
        let mut channels = wheels("suspension_travel", "mm", &t, |_, s| {
            100.0 + 10.0 * (TAU * s).sin()
        });
        let v: Vec<f64> = t
            .iter()
            .map(|t| if *t < 5000.0 { 0.1 } else { 80.0 })
            .collect();
        channels.push(channel("speed_kmh", "km/h", &t, &v));
        let d = run(channels, &AnalysisConfig::default());
        assert!((d.time_s - 5.0).abs() < 0.02);
    }

    #[test]
    fn deepest_compression_does_not_depend_on_where_travel_is_counted_from() {
        let t = times(10.0);
        for offset in [0.1, -0.2] {
            let travel = wheels("suspension_travel", "m", &t, |_, s| {
                offset + 0.02 * (TAU * 2.0 * s).sin()
            });
            let d = run(travel, &AnalysisConfig::default());
            assert!((d.deepest_from_droop_mm() - 40.0).abs() < 0.1, "{d:?}");
        }
    }

    #[test]
    fn sparse_or_absent_travel_is_an_error() {
        let config = AnalysisConfig::default();
        let t: Vec<f64> = (0..10).map(|i| f64::from(i) * 5000.0).collect();
        let s = session(wheels("suspension_travel", "mm", &t, |_, s| s + 5.0));
        assert!(matches!(
            analyse_dampers(&s, TimeRange::whole(&s), &config),
            Err(AnalysisError::TooSparse { .. })
        ));
        assert!(matches!(
            analyse_dampers(&session(vec![]), TimeRange::new(0.0, 1.0), &config),
            Err(AnalysisError::MissingChannel(_))
        ));
    }
}
