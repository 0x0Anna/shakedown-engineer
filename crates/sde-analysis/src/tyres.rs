//! Load distribution, cornering balance, pressures and temperatures, and how
//! much of the car's own grip is used.

use crate::brakes::{temperatures, TempSummary};
use crate::channels::{PerCorner, Role, WheelQuantity};
use crate::series::{percent, percentile, Ctx, Stats};
use crate::{AnalysisConfig, AnalysisError, TimeRange};

/// Vertical load over the range, while moving.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadBalance {
    pub load_n: PerCorner<Stats>,
    /// Shares of the total load, 0..1.
    pub front_share: f64,
    pub left_share: f64,
    /// Front share while braking and on the throttle; the difference to
    /// `front_share` is the longitudinal load transfer.
    pub front_share_braking: Option<f64>,
    pub front_share_throttle: Option<f64>,
    /// Mean `|right - left| / (right + left)` per axle while cornering, 0..1.
    /// Road roughness adds to it.
    pub front_lateral_transfer: Option<f64>,
    pub rear_lateral_transfer: Option<f64>,
    /// Front share of the lateral transfer in newtons, 0..1. More on one axle
    /// takes grip from that axle.
    pub front_transfer_share: Option<f64>,
}

/// What the driver is doing while cornering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BalancePhase {
    Braking,
    /// Neither pedal applied.
    Neutral,
    Throttle,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhaseBalance {
    pub phase: BalancePhase,
    pub time_s: f64,
    /// See [`SlipBalance::mean_deg`]; `None` if the phase never occurred.
    pub mean_deg: Option<f64>,
}

/// Understeer or oversteer from slip angles while cornering.
///
/// Sign convention: `|front slip angle| - |rear slip angle|`. **Positive is
/// understeer** (the front slides more), **negative is oversteer**. On loose
/// surfaces a driver holds the car in oversteer on purpose, so this describes
/// the attitude the car was driven in, not a fault.
#[derive(Debug, Clone, PartialEq)]
pub struct SlipBalance {
    pub mean_deg: f64,
    /// Mean absolute slip angle per axle.
    pub front_slip_deg: f64,
    pub rear_slip_deg: f64,
    /// Shares of cornering time outside the neutral band.
    pub understeer_pct: f64,
    pub oversteer_pct: f64,
    /// By pedal, if both pedals are logged. With both applied, braking wins.
    pub phases: Vec<PhaseBalance>,
}

/// Combined lateral and longitudinal g against the car's own best.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GripUse {
    /// 99th percentile of combined g over the range. The reference for the
    /// shares below, so they compare a car with itself on this surface.
    pub peak_g: f64,
    pub mean_g: f64,
    /// Mean combined g as a share of the peak, in %.
    pub mean_use_pct: f64,
    /// Share of moving time near the peak, in %.
    pub near_limit_pct: f64,
}

/// Tyre core temperature, with a warning about dead data.
#[derive(Debug, Clone, PartialEq)]
pub struct TyreTemps {
    pub core_c: PerCorner<TempSummary>,
    /// The cores never left the neighbourhood of the air temperature. AC
    /// Rally 0.7 does this; the numbers then say nothing about the tyres.
    pub follows_ambient: bool,
}

/// Every part is `None` if its own channels are missing or the range has no
/// matching driving; `cornering_time_s` tells which for the cornering parts.
#[derive(Debug, Clone, PartialEq)]
pub struct TyreAnalysis {
    /// Time above the cornering g and speed. `None` without both channels.
    pub cornering_time_s: Option<f64>,
    pub loads: Option<LoadBalance>,
    pub balance: Option<SlipBalance>,
    pub grip: Option<GripUse>,
    pub pressure_psi: Option<PerCorner<TempSummary>>,
    pub temperature: Option<TyreTemps>,
}

/// Tyre loads, balance, grip use, pressures and temperatures.
///
/// # Errors
///
/// Needs speed as the time base and to tell driving from standing. A result
/// with every part `None` is possible.
pub fn analyse_tyres(
    session: &sde_core::Session,
    range: TimeRange,
    config: &AnalysisConfig,
) -> Result<TyreAnalysis, AnalysisError> {
    let cfg = &config.tyres;
    let ctx = Ctx::new(session, range, config)?;
    let speed_signal = ctx.resolver.signal(Role::Speed)?;
    let timeline = ctx.timeline(&speed_signal)?;
    let speed = ctx.sample(&speed_signal, &timeline);
    let moving = |i: usize| speed[i] >= config.min_speed_kmh;

    let lateral = ctx.column(Role::LateralG, &timeline);
    let longitudinal = ctx.column(Role::LongitudinalG, &timeline);
    let pedal = |role, threshold: f64| -> Option<Vec<bool>> {
        let values = ctx.column(role, &timeline)?;
        Some(values.iter().map(|p| *p >= threshold).collect())
    };
    let brake = pedal(Role::Brake, config.brakes.pedal_threshold);
    let throttle = pedal(Role::Throttle, config.driver.pedal_threshold);
    // Without lateral g nothing is known to be a corner.
    let cornering = |i: usize| {
        speed[i] >= cfg.cornering_min_speed_kmh
            && lateral
                .as_ref()
                .is_some_and(|g| g[i].abs() >= cfg.cornering_g)
    };

    let loads = ctx
        .wheel_columns(WheelQuantity::Load, &timeline)
        .and_then(|l| {
            let [fl, fr, rl, rr] = &l.0;
            let share = |part: [&[f64]; 2], mask: &dyn Fn(usize) -> bool| {
                let part = timeline.mean(|i| part[0][i] + part[1][i], mask)?;
                let total = timeline.mean(|i| fl[i] + fr[i] + rl[i] + rr[i], mask)?;
                (total > 0.0).then_some(part / total)
            };
            let on = |pedal: &Option<Vec<bool>>| {
                let pedal = pedal.as_ref()?;
                share([fl, fr], &|i| moving(i) && pedal[i])
            };
            let transfer = |left: &[f64], right: &[f64]| {
                timeline.mean(|i| (right[i] - left[i]).abs(), cornering)
            };
            let sum =
                |left: &[f64], right: &[f64]| timeline.mean(|i| right[i] + left[i], cornering);
            let relative = |left: &[f64], right: &[f64]| {
                let total = sum(left, right)?;
                (total > 0.0).then_some(transfer(left, right)? / total)
            };
            Some(LoadBalance {
                load_n: PerCorner::try_from_fn(|c| timeline.stats(l.get(c), moving).ok_or(()))
                    .ok()?,
                front_share: share([fl, fr], &moving)?,
                left_share: share([fl, rl], &moving)?,
                front_share_braking: on(&brake),
                front_share_throttle: on(&throttle),
                front_lateral_transfer: relative(fl, fr),
                rear_lateral_transfer: relative(rl, rr),
                front_transfer_share: transfer(fl, fr).zip(transfer(rl, rr)).and_then(
                    |(front, rear)| (front + rear > 0.0).then_some(front / (front + rear)),
                ),
            })
        });

    let balance = ctx
        .wheel_columns(WheelQuantity::SlipAngle, &timeline)
        .and_then(|a| {
            // The left and right wheel of an axle point the same way, so
            // averaging them before taking the magnitude cancels toe.
            let axle = |i: usize, first: usize| ((a.0[first][i] + a.0[first + 1][i]) / 2.0).abs();
            let diff: Vec<f64> = (0..timeline.t.len())
                .map(|i| axle(i, 0) - axle(i, 2))
                .collect();
            let time_s = timeline.time_s(|i| cornering(i) && diff[i].is_finite());
            let beyond = |sign: f64| {
                let s = timeline.time_s(|i| cornering(i) && sign * diff[i] > cfg.neutral_band_deg);
                percent(s, time_s)
            };
            let phases = match (&brake, &throttle) {
                (Some(brake), Some(throttle)) => [
                    BalancePhase::Braking,
                    BalancePhase::Neutral,
                    BalancePhase::Throttle,
                ]
                .map(|phase| {
                    let inside = |i: usize| {
                        cornering(i)
                            && phase
                                == if brake[i] {
                                    BalancePhase::Braking
                                } else if throttle[i] {
                                    BalancePhase::Throttle
                                } else {
                                    BalancePhase::Neutral
                                }
                    };
                    PhaseBalance {
                        phase,
                        time_s: timeline.time_s(inside),
                        mean_deg: timeline.mean(|i| diff[i], inside),
                    }
                })
                .to_vec(),
                _ => Vec::new(),
            };
            Some(SlipBalance {
                mean_deg: timeline.mean(|i| diff[i], cornering)?,
                front_slip_deg: timeline.mean(|i| axle(i, 0), cornering)?,
                rear_slip_deg: timeline.mean(|i| axle(i, 2), cornering)?,
                understeer_pct: beyond(1.0),
                oversteer_pct: beyond(-1.0),
                phases,
            })
        });

    let grip = lateral
        .as_ref()
        .zip(longitudinal.as_ref())
        .and_then(|(x, z)| {
            let combined: Vec<f64> = x.iter().zip(z).map(|(x, z)| x.hypot(*z)).collect();
            let driven = (0..combined.len()).filter(|&i| moving(i));
            let peak_g = percentile(driven.map(|i| combined[i]).collect(), 0.99)?;
            let mean_g = timeline.mean(|i| combined[i], moving)?;
            let near =
                timeline.time_s(|i| moving(i) && combined[i] >= cfg.near_limit_share * peak_g);
            (peak_g > 0.0).then(|| GripUse {
                peak_g,
                mean_g,
                mean_use_pct: percent(mean_g, peak_g),
                near_limit_pct: percent(near, timeline.time_s(moving)),
            })
        });

    let temperature = temperatures(&ctx, WheelQuantity::TyreCoreTemp).map(|core_c| {
        let ambient = ctx
            .column(Role::AirTemp, &timeline)
            .and_then(|a| timeline.stats(&a, |_| true));
        TyreTemps {
            follows_ambient: ambient.is_some_and(|a| {
                core_c
                    .iter()
                    .all(|(_, t)| t.stats.max - a.min <= cfg.ambient_margin_c)
            }),
            core_c,
        }
    });

    Ok(TyreAnalysis {
        cornering_time_s: lateral.as_ref().map(|_| timeline.time_s(cornering)),
        loads,
        balance,
        grip,
        pressure_psi: temperatures(&ctx, WheelQuantity::TyrePressure),
        temperature,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{from_fn, session, times, wheels};

    /// Constant 1 g left turn at 90 km/h; braking for 2 s, then throttle.
    fn corner() -> sde_core::Session {
        let t = times(10.0);
        let mut channels = vec![
            from_fn("speed_kmh", "km/h", &t, |_| 90.0),
            from_fn("g_force_x", "g", &t, |_| 0.6),
            from_fn("g_force_z", "g", &t, |s| if s < 2.0 { -0.8 } else { 0.0 }),
            from_fn("brake", "", &t, |s| f64::from(s < 2.0)),
            from_fn("gas", "", &t, |s| f64::from(s >= 2.0)),
            from_fn("air_temp", "K", &t, |_| 265.0),
        ];
        channels.extend(wheels("wheel_load", "N", &t, |c, _| match c.label() {
            "FL" => 2000.0,
            "FR" => 6000.0,
            "RL" => 2000.0,
            _ => 4000.0,
        }));
        // Understeer of 6 deg on the brakes, oversteer of 4 deg after.
        channels.extend(wheels("slip_angle", "deg", &t, |c, s| {
            match (c.is_front(), s < 2.0) {
                (true, true) => 10.0,
                (false, true) => 4.0,
                (true, false) => -4.0,
                (false, false) => 8.0,
            }
        }));
        channels.extend(wheels("tyre_core_temp", "C", &t, |_, s| 265.0 + s * 0.5));
        channels.extend(wheels("wheel_pressure", "psi", &t, |_, s| 28.0 + s * 0.1));
        session(channels)
    }

    #[test]
    fn balance_sign_is_positive_for_understeer() {
        let s = corner();
        let a = analyse_tyres(&s, TimeRange::whole(&s), &AnalysisConfig::default()).unwrap();
        let b = a.balance.unwrap();
        assert!((b.phases[0].mean_deg.unwrap() - 6.0).abs() < 1e-9);
        assert!((b.phases[2].mean_deg.unwrap() + 4.0).abs() < 1e-9);
        assert_eq!(b.phases[1].mean_deg, None);
        assert!((b.understeer_pct - 20.0).abs() < 0.2);
        assert!((b.oversteer_pct - 80.0).abs() < 0.2);
        assert!((b.mean_deg + 2.0).abs() < 0.02);
    }

    #[test]
    fn load_shares_and_transfer() {
        let s = corner();
        let a = analyse_tyres(&s, TimeRange::whole(&s), &AnalysisConfig::default()).unwrap();
        let l = a.loads.unwrap();
        assert!((l.front_share - 8.0 / 14.0).abs() < 1e-9);
        assert!((l.left_share - 4.0 / 14.0).abs() < 1e-9);
        assert!((l.front_lateral_transfer.unwrap() - 0.5).abs() < 1e-9);
        assert!((l.front_transfer_share.unwrap() - 4.0 / 6.0).abs() < 1e-9);
    }

    #[test]
    fn grip_use_pressure_and_dead_temperatures() {
        let s = corner();
        let a = analyse_tyres(&s, TimeRange::whole(&s), &AnalysisConfig::default()).unwrap();
        let g = a.grip.unwrap();
        assert!((g.peak_g - 1.0).abs() < 1e-9);
        assert!((g.near_limit_pct - 20.0).abs() < 0.2);
        let p = a.pressure_psi.unwrap();
        assert!((p.0[0].last - p.0[0].first - 1.0).abs() < 0.01);
        assert!(a.temperature.unwrap().follows_ambient);
        assert!((a.cornering_time_s.unwrap() - 10.0).abs() < 0.02);
    }

    #[test]
    fn missing_channels_leave_only_their_own_part_empty() {
        let mut s = corner();
        s.channels.remove("g_force_x");
        s.channels.remove("slip_angle_RR");
        let a = analyse_tyres(&s, TimeRange::whole(&s), &AnalysisConfig::default()).unwrap();
        assert!(a.balance.is_none() && a.grip.is_none() && a.cornering_time_s.is_none());
        assert!(a.loads.unwrap().front_lateral_transfer.is_none());
        assert!(a.pressure_psi.is_some());
    }
}
