//! What the brakes achieve: deceleration for pedal, front against rear, and
//! temperatures.
//!
//! Deceleration is what the car did, so it includes engine braking, drag and
//! the road's gradient, none of which are logged separately.

use crate::channels::{PerCorner, Role, WheelQuantity};
use crate::interventions::analyse_wheel_slip;
use crate::series::{percentile, slope, Ctx, Stats};
use crate::{AnalysisConfig, AnalysisError, Corner, TimeRange};

const KMH_S_PER_G: f64 = 9.806_65 * 3.6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecelSource {
    LongitudinalG,
    /// Slope of the speed channel, where no usable longitudinal g exists.
    SpeedSlope,
}

/// One application of the brakes. Decelerations are positive.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BrakeZone {
    pub start_ms: f64,
    pub end_ms: f64,
    pub entry_speed_kmh: Option<f64>,
    pub exit_speed_kmh: Option<f64>,
    pub peak_pedal: f64,
    pub mean_decel_g: Option<f64>,
    pub peak_decel_g: Option<f64>,
}

/// Mean deceleration for one band of pedal position.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PedalBin {
    /// Pedal position, 0..1.
    pub from: f64,
    pub to: f64,
    pub time_s: f64,
    /// `None` if the pedal was never in this band.
    pub mean_decel_g: Option<f64>,
}

/// Temperature of one part over the range, in C.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TempSummary {
    pub stats: Stats,
    pub first: f64,
    pub last: f64,
}

/// Braking summary. Unless noted, values are averages over braking time.
#[derive(Debug, Clone, PartialEq)]
pub struct BrakeAnalysis {
    /// Time on the brakes while moving. With 0 here, every average is `None`
    /// because there was nothing to average, not because data is missing.
    pub braking_time_s: f64,
    pub zones: Vec<BrakeZone>,
    /// `None` if neither longitudinal g nor speed is logged.
    pub decel_source: Option<DecelSource>,
    pub mean_decel_g: Option<f64>,
    /// 95th percentile, so one bump does not set it.
    pub p95_decel_g: Option<f64>,
    pub pedal_curve: Vec<PedalBin>,
    /// Deceleration per unit of pedal: the slope through the origin, in g at
    /// full pedal. Falls when tyres rather than brakes are the limit.
    pub decel_per_pedal_g: Option<f64>,
    /// Share of vertical load on the front axle, 0..1.
    pub front_load_share: Option<f64>,
    /// Share of longitudinal tyre force made by the front axle, 0..1, while
    /// braking off the throttle (drive torque would distort it). This is the
    /// achieved brake balance, engine braking included.
    pub front_force_share: Option<f64>,
    /// Mean braking slip per axle: 0 is free rolling, 1 is locked.
    pub front_slip: Option<f64>,
    pub rear_slip: Option<f64>,
    /// Front share of lockup time, 0..1. Above 0.5 the fronts lock more.
    /// `None` without lockups or without the channels to see them.
    pub front_lockup_share: Option<f64>,
    /// Over the whole range, not only while braking.
    pub temperature_c: Option<PerCorner<TempSummary>>,
    /// Brake bias setting over the range as the front share, 0..1.
    pub brake_bias: Option<Stats>,
}

impl BrakeAnalysis {
    /// Achieved front force share minus front load share. Positive means the
    /// front axle does more braking than its load, so it runs out of grip
    /// first; negative means the rear does.
    #[must_use]
    pub fn front_overbraking(&self) -> Option<f64> {
        Some(self.front_force_share? - self.front_load_share?)
    }
}

/// Braking performance and balance.
///
/// # Errors
///
/// Needs a brake pedal channel. Everything else is optional.
pub fn analyse_brakes(
    session: &sde_core::Session,
    range: TimeRange,
    config: &AnalysisConfig,
) -> Result<BrakeAnalysis, AnalysisError> {
    let cfg = &config.brakes;
    let ctx = Ctx::new(session, range, config)?;
    let pedal_signal = ctx.resolver.signal(Role::Brake)?;
    let timeline = ctx.timeline(&pedal_signal)?;
    let pedal = ctx.sample(&pedal_signal, &timeline);
    let moving = ctx.faster_than(config.min_speed_kmh, &timeline);
    let braking = |i: usize| moving[i] && pedal[i] >= cfg.pedal_threshold;

    let speed = ctx.column(Role::Speed, &timeline);
    let (decel, decel_source) = match ctx.column(Role::LongitudinalG, &timeline) {
        Some(g) => (
            Some(g.iter().map(|g| -g).collect::<Vec<_>>()),
            Some(DecelSource::LongitudinalG),
        ),
        None => match ctx.resolver.signal(Role::Speed) {
            Ok(mut s) => {
                s.values = slope(
                    &s.timecodes,
                    &s.values,
                    cfg.speed_half_window_ms.clamp(1.0, 1000.0),
                    config.max_gap_ms,
                )
                .into_iter()
                .map(|kmh_s| -kmh_s / KMH_S_PER_G)
                .collect();
                (
                    Some(ctx.sample(&s, &timeline)),
                    Some(DecelSource::SpeedSlope),
                )
            }
            Err(_) => (None, None),
        },
    };
    let mean_decel = |mask: &dyn Fn(usize) -> bool| {
        let decel = decel.as_ref()?;
        timeline.mean(|i| decel[i], mask)
    };

    let speed_at = |i: usize| speed.as_ref().map(|v| v[i]).filter(|v| v.is_finite());
    let zones = timeline
        .spans(braking, cfg.merge_gap_ms, cfg.min_zone_ms)
        .iter()
        .map(|s| {
            // Slices, so the cost is that of the zone and not of the run.
            let peak = |v: &[f64]| {
                v[s.first..=s.last]
                    .iter()
                    .copied()
                    .filter(|v| v.is_finite())
                    .reduce(f64::max)
            };
            let mean_decel_g = decel.as_ref().and_then(|d| {
                let (mut sum, mut time) = (0.0, 0.0);
                for i in (s.first..=s.last).filter(|&i| d[i].is_finite()) {
                    sum += d[i] * timeline.dt[i];
                    time += timeline.dt[i];
                }
                (time > 0.0).then_some(sum / time)
            });
            BrakeZone {
                start_ms: s.start_ms,
                end_ms: s.end_ms,
                entry_speed_kmh: speed_at(s.first),
                exit_speed_kmh: speed_at(s.last),
                peak_pedal: peak(&pedal).unwrap_or(0.0),
                mean_decel_g,
                peak_decel_g: decel.as_ref().and_then(|d| peak(d)),
            }
        })
        .collect();

    let bins = cfg.pedal_bins.clamp(1, 100);
    let pedal_curve = (0..bins)
        .map(|b| {
            let (from, to) = (b as f64 / bins as f64, (b + 1) as f64 / bins as f64);
            let inside =
                |i: usize| braking(i) && pedal[i] >= from && (pedal[i] < to || b + 1 == bins);
            PedalBin {
                from,
                to,
                time_s: timeline.time_s(inside),
                mean_decel_g: mean_decel(&inside),
            }
        })
        .collect();
    let decel_per_pedal_g = decel.as_ref().and_then(|d| {
        let known = |i: usize| braking(i) && d[i].is_finite();
        let work = timeline.mean(|i| d[i] * pedal[i], known)?;
        Some(work / timeline.mean(|i| pedal[i] * pedal[i], known)?)
    });

    let throttle = ctx.column(Role::Throttle, &timeline);
    let braking_only = |i: usize| {
        braking(i)
            && throttle
                .as_ref()
                .is_none_or(|t| t[i] < config.driver.pedal_threshold)
    };
    // Ratio of sums rather than mean of ratios: light samples count little.
    let front_share = |quantity: WheelQuantity, mask: &dyn Fn(usize) -> bool| {
        let w = ctx.wheel_columns(quantity, &timeline)?;
        let axle = |i: usize, a: usize| w.0[a][i] + w.0[a + 1][i];
        let front = timeline.mean(|i| axle(i, 0), mask)?;
        let total = front + timeline.mean(|i| axle(i, 2), mask)?;
        let share = front / total;
        (total.abs() > 1.0 && (0.0..=1.0).contains(&share)).then_some(share)
    };
    let slip = ctx.wheel_columns(WheelQuantity::SlipRatio, &timeline);
    let axle_slip = |a: usize| {
        let s = slip.as_ref()?;
        let braked = |v: f64| (-v).clamp(0.0, 1.0);
        timeline.mean(
            |i| (braked(s.0[a][i]) + braked(s.0[a + 1][i])) / 2.0,
            braking,
        )
    };

    Ok(BrakeAnalysis {
        braking_time_s: timeline.time_s(braking),
        zones,
        decel_source,
        mean_decel_g: mean_decel(&braking),
        p95_decel_g: decel.as_ref().and_then(|d| {
            let braked = (0..d.len()).filter(|&i| braking(i)).map(|i| d[i]);
            percentile(braked.collect(), 0.95)
        }),
        pedal_curve,
        decel_per_pedal_g,
        front_load_share: front_share(WheelQuantity::Load, &braking),
        front_force_share: front_share(WheelQuantity::LongitudinalForce, &braking_only),
        front_slip: axle_slip(0),
        rear_slip: axle_slip(2),
        front_lockup_share: analyse_wheel_slip(session, range, config)
            .ok()
            .and_then(|a| a.front_lockup_share),
        temperature_c: temperatures(&ctx, WheelQuantity::BrakeTemp),
        brake_bias: ctx.resolver.signal(Role::BrakeBias).ok().and_then(|s| {
            let timeline = ctx.timeline(&s).ok()?;
            timeline.stats(&ctx.sample(&s, &timeline), |_| true)
        }),
    })
}

/// Per-corner temperature summary over the range, on each channel's own time
/// base because temperatures are often logged slowly.
pub(crate) fn temperatures(
    ctx: &Ctx<'_>,
    quantity: WheelQuantity,
) -> Option<PerCorner<TempSummary>> {
    let signals = ctx.resolver.corners(quantity).ok()?;
    PerCorner::try_from_fn(|c: Corner| {
        let signal = signals.get(c);
        let timeline = ctx.timeline(signal).map_err(drop)?;
        let values = ctx.sample(signal, &timeline);
        Ok::<_, ()>(TempSummary {
            stats: timeline.stats(&values, |_| true).ok_or(())?,
            first: values[0],
            last: values[values.len() - 1],
        })
    })
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{from_fn, session, times, wheels};

    /// Two stops: half pedal for 0.5 g (2-4 s), full pedal for 1 g (6-7 s).
    fn stops(with_g: bool) -> sde_core::Session {
        let t = times(10.0);
        let pedal = |s: f64| match s {
            s if (2.0..4.0).contains(&s) => 0.5,
            s if (6.0..7.0).contains(&s) => 1.0,
            _ => 0.0,
        };
        let speed = |s: f64| {
            let braked = 0.5 * (s.clamp(2.0, 4.0) - 2.0) + (s.clamp(6.0, 7.0) - 6.0);
            200.0 - braked * KMH_S_PER_G
        };
        let mut channels = vec![
            from_fn("brake", "", &t, pedal),
            from_fn("speed_kmh", "km/h", &t, speed),
            from_fn("brake_bias", "", &t, |_| 0.6),
        ];
        if with_g {
            channels.push(from_fn("g_force_z", "g", &t, |s| -pedal(s)));
            // The vertical axis must not be mistaken for the longitudinal.
            channels.push(from_fn("g_force_y", "g", &t, |_| 3.0));
        }
        channels.extend(wheels("wheel_load", "N", &t, |c, _| {
            if c.is_front() {
                4000.0
            } else {
                2000.0
            }
        }));
        channels.extend(wheels("fz", "N", &t, |c, s| {
            pedal(s) * if c.is_front() { -4000.0 } else { -1000.0 }
        }));
        channels.extend(wheels("slip_ratio", "", &t, |c, s| {
            pedal(s) * if c.is_front() { -0.2 } else { -0.1 }
        }));
        session(channels)
    }

    #[test]
    fn deceleration_follows_the_pedal() {
        let s = stops(true);
        let a = analyse_brakes(&s, TimeRange::whole(&s), &AnalysisConfig::default()).unwrap();
        assert!((a.braking_time_s - 3.0).abs() < 0.02);
        assert_eq!(a.zones.len(), 2);
        assert!((a.zones[1].peak_decel_g.unwrap() - 1.0).abs() < 1e-9);
        assert!((a.zones[0].mean_decel_g.unwrap() - 0.5).abs() < 1e-9);
        assert!((a.decel_per_pedal_g.unwrap() - 1.0).abs() < 1e-9);
        assert_eq!(a.decel_source, Some(DecelSource::LongitudinalG));
        assert!((a.pedal_curve[4].mean_decel_g.unwrap() - 1.0).abs() < 1e-9);
        assert_eq!(a.pedal_curve[0].mean_decel_g, None);
        assert!((a.brake_bias.unwrap().mean - 0.6).abs() < 1e-9);
    }

    #[test]
    fn balance_compares_force_with_load() {
        let s = stops(true);
        let a = analyse_brakes(&s, TimeRange::whole(&s), &AnalysisConfig::default()).unwrap();
        assert!((a.front_load_share.unwrap() - 2.0 / 3.0).abs() < 1e-9);
        assert!((a.front_force_share.unwrap() - 0.8).abs() < 1e-9);
        assert!(a.front_overbraking().unwrap() > 0.13);
        assert!(a.front_slip.unwrap() > a.rear_slip.unwrap());
        assert_eq!(a.front_lockup_share, None);
        assert_eq!(a.temperature_c, None);
    }

    #[test]
    fn speed_stands_in_for_missing_longitudinal_g() {
        let s = stops(false);
        let a = analyse_brakes(&s, TimeRange::whole(&s), &AnalysisConfig::default()).unwrap();
        assert_eq!(a.decel_source, Some(DecelSource::SpeedSlope));
        assert!((a.mean_decel_g.unwrap() - 2.0 / 3.0).abs() < 0.05, "{a:?}");
    }

    #[test]
    fn a_range_without_braking_is_zero_time_not_an_error() {
        let s = stops(true);
        let range = TimeRange::new(8000.0, 9000.0);
        let a = analyse_brakes(&s, range, &AnalysisConfig::default()).unwrap();
        assert_eq!(a.braking_time_s, 0.0);
        assert!(a.zones.is_empty() && a.mean_decel_g.is_none());
    }
}
