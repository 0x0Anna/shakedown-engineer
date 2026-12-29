//! ABS and TC activity, and wheel lockup and wheelspin from slip ratio.

use crate::channels::{PerCorner, Role, WheelQuantity};
use crate::series::{percent, Ctx, Timeline};
use crate::{AnalysisConfig, AnalysisError, TimeRange};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Event {
    pub start_ms: f64,
    pub end_ms: f64,
    /// Speed at the start, if speed is logged.
    pub entry_speed_kmh: Option<f64>,
}

impl Event {
    #[must_use]
    pub fn duration_ms(&self) -> f64 {
        self.end_ms - self.start_ms
    }
}

/// Merged events of one kind and how much of the run they cover.
#[derive(Debug, Clone, PartialEq)]
pub struct EventStats {
    /// The channel the events were read from.
    pub channel: String,
    pub events: Vec<Event>,
    /// Summed length of the merged events.
    pub total_s: f64,
    /// Active share of the time the matching pedal was down (brake for ABS
    /// and lockup, throttle for TC and wheelspin). `None` if that pedal is
    /// not logged or was never used in the range.
    pub pedal_pct: Option<f64>,
}

impl EventStats {
    #[must_use]
    pub fn count(&self) -> usize {
        self.events.len()
    }

    #[must_use]
    pub fn longest_ms(&self) -> f64 {
        self.events
            .iter()
            .map(Event::duration_ms)
            .fold(0.0, f64::max)
    }

    fn collect(
        channel: &str,
        timeline: &Timeline,
        speed: Option<&[f64]>,
        pedal: Option<&[bool]>,
        active: impl Fn(usize) -> bool,
        merge_ms: f64,
        min_ms: f64,
    ) -> Self {
        let spans = timeline.spans(&active, merge_ms, min_ms);
        // Only activity that made it into an event counts towards the share.
        let mut kept = vec![false; timeline.t.len()];
        for s in &spans {
            for (i, k) in kept.iter_mut().enumerate().take(s.last + 1).skip(s.first) {
                *k = active(i);
            }
        }
        let events: Vec<Event> = spans
            .iter()
            .map(|s| Event {
                start_ms: s.start_ms,
                end_ms: s.end_ms,
                entry_speed_kmh: speed.map(|v| v[s.first]).filter(|v| v.is_finite()),
            })
            .collect();
        Self {
            channel: channel.to_string(),
            // `fold` rather than `sum`, whose empty value is -0.0.
            total_s: events.iter().fold(0.0, |t, e| t + e.duration_ms()) / 1000.0,
            events,
            pedal_pct: pedal.and_then(|down| {
                let pedal_s = timeline.time_s(|i| down[i]);
                (pedal_s > 0.0).then(|| percent(timeline.time_s(|i| down[i] && kept[i]), pedal_s))
            }),
        }
    }
}

/// ABS interventions from the simulator's own activity flag.
///
/// # Errors
///
/// `NoData` when the flag is zero for the whole session. That happens both
/// when a car has no ABS and when the simulator does not export it, so it is
/// never reported as "no interventions"; use [`analyse_wheel_slip`] instead.
pub fn analyse_abs(
    session: &sde_core::Session,
    range: TimeRange,
    config: &AnalysisConfig,
) -> Result<EventStats, AnalysisError> {
    analyse_flag(session, range, config, Role::AbsActive, Role::Brake)
}

/// Traction-control interventions; see [`analyse_abs`].
///
/// # Errors
///
/// As [`analyse_abs`]. AC Rally 0.7 never fills its TC channels.
pub fn analyse_tc(
    session: &sde_core::Session,
    range: TimeRange,
    config: &AnalysisConfig,
) -> Result<EventStats, AnalysisError> {
    analyse_flag(session, range, config, Role::TcActive, Role::Throttle)
}

fn analyse_flag(
    session: &sde_core::Session,
    range: TimeRange,
    config: &AnalysisConfig,
    role: Role,
    pedal: Role,
) -> Result<EventStats, AnalysisError> {
    let ctx = Ctx::new(session, range, config)?;
    let signal = ctx.resolver.signal(role)?;
    let on = |v: f64| v > 0.5;
    if signal.values.iter().all(|v| on(*v)) {
        return Err(AnalysisError::ImplausibleValues {
            role,
            channel: signal.channel,
            detail: "never off, so it looks like a setting rather than activity".into(),
        });
    }
    let timeline = ctx.dense_timeline(&signal)?;
    let flag = ctx.sample(&signal, &timeline);
    let speed = ctx.column(Role::Speed, &timeline);
    let pedal = pedal_down(&ctx, pedal, &timeline, config.min_speed_kmh);
    Ok(EventStats::collect(
        &signal.channel,
        &timeline,
        speed.as_deref(),
        pedal.as_deref(),
        |i| on(flag[i]),
        config.interventions.merge_gap_ms,
        config.interventions.min_duration_ms,
    ))
}

/// Where a pedal is applied while moving, or `None` if it is not logged.
fn pedal_down(ctx: &Ctx<'_>, role: Role, timeline: &Timeline, min_kmh: f64) -> Option<Vec<bool>> {
    let threshold = if role == Role::Brake {
        ctx.config.brakes.pedal_threshold
    } else {
        ctx.config.driver.pedal_threshold
    };
    let moving = ctx.faster_than(min_kmh, timeline);
    let pedal = ctx.column(role, timeline)?;
    Some(
        pedal
            .iter()
            .zip(moving)
            .map(|(p, m)| m && *p >= threshold)
            .collect(),
    )
}

/// Lockup and wheelspin per wheel, for cars without an ABS or TC flag.
#[derive(Debug, Clone, PartialEq)]
pub struct WheelSlipAnalysis {
    /// Slip at or below the lockup threshold with the brake pedal down. If no
    /// brake pedal is logged, any such slip. A wheel locked by the handbrake
    /// alone is therefore not listed: AC Rally does not log the handbrake.
    pub lockup: PerCorner<EventStats>,
    /// Slip at or above the wheelspin threshold with the throttle open.
    pub wheelspin: PerCorner<EventStats>,
    /// Front share of all lockup time, 0..1; `None` without any lockup.
    pub front_lockup_share: Option<f64>,
    /// Whether wheels in the air could be left out (needs wheel load).
    pub airborne_excluded: bool,
}

/// Lockup and wheelspin events from slip ratio.
///
/// # Errors
///
/// Needs slip ratio at all four wheels, and speed: slip ratio is noise near
/// standstill, so without speed the events would be meaningless.
pub fn analyse_wheel_slip(
    session: &sde_core::Session,
    range: TimeRange,
    config: &AnalysisConfig,
) -> Result<WheelSlipAnalysis, AnalysisError> {
    let cfg = &config.interventions;
    let ctx = Ctx::new(session, range, config)?;
    let slip = ctx.resolver.corners(WheelQuantity::SlipRatio)?;
    let speed = ctx.resolver.signal(Role::Speed)?;
    let timeline = ctx.dense_timeline(&slip.0[0])?;
    let speed = ctx.sample(&speed, &timeline);
    let load = ctx.wheel_columns(WheelQuantity::Load, &timeline);
    let brake = pedal_down(&ctx, Role::Brake, &timeline, cfg.slip_min_speed_kmh);
    let throttle = pedal_down(&ctx, Role::Throttle, &timeline, cfg.slip_min_speed_kmh);

    let collect = |pedal: &Option<Vec<bool>>, slipping: &dyn Fn(f64) -> bool| {
        PerCorner::from_fn(|c| {
            let slip = slip.get(c);
            let values = ctx.sample(slip, &timeline);
            let load = load.as_ref().map(|l| l.get(c));
            EventStats::collect(
                &slip.channel,
                &timeline,
                Some(&speed),
                pedal.as_deref(),
                |i| {
                    slipping(values[i])
                        && speed[i] >= cfg.slip_min_speed_kmh
                        && pedal.as_ref().is_none_or(|p| p[i])
                        && load.is_none_or(|l| l[i] >= cfg.min_wheel_load_n)
                },
                cfg.merge_gap_ms,
                cfg.slip_min_duration_ms,
            )
        })
    };
    let lockup = collect(&brake, &|s| s <= cfg.lockup_slip);
    let wheelspin = collect(&throttle, &|s| s >= cfg.wheelspin_slip);

    let axle_s = |front: bool| -> f64 {
        lockup
            .iter()
            .filter(|(c, _)| c.is_front() == front)
            .map(|(_, l)| l.total_s)
            .sum()
    };
    let total_s = axle_s(true) + axle_s(false);
    Ok(WheelSlipAnalysis {
        front_lockup_share: (total_s > 0.0).then(|| axle_s(true) / total_s),
        lockup,
        wheelspin,
        airborne_excluded: load.is_some(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{from_fn, session, times, wheels};

    fn within(s: f64, from: f64, to: f64) -> bool {
        (from..to).contains(&s)
    }

    /// Braking from 2 s to 4 s; ABS pulsing 2.0-2.5 s at 50 ms, once at 3 s.
    fn abs_session() -> sde_core::Session {
        let t = times(10.0);
        session(vec![
            from_fn("speed_kmh", "km/h", &t, |s| 100.0 - 5.0 * s),
            from_fn("brake", "", &t, |s| f64::from(within(s, 2.0, 4.0))),
            from_fn("abs", "", &t, |s| {
                let pulse = within(s, 2.0, 2.5) && (s * 20.0) as i64 % 2 == 0;
                f64::from(pulse || within(s, 3.0, 3.2))
            }),
        ])
    }

    #[test]
    fn abs_pulses_merge_into_interventions() {
        let s = abs_session();
        let a = analyse_abs(&s, TimeRange::whole(&s), &AnalysisConfig::default()).unwrap();
        assert_eq!(a.count(), 2);
        assert!((a.events[0].duration_ms() - 450.0).abs() < 10.0, "{a:?}");
        assert!((a.events[0].entry_speed_kmh.unwrap() - 90.0).abs() < 0.1);
        assert!((a.total_s - 0.65).abs() < 0.02);
        // 5 x 50 ms of pulses + 200 ms out of 2 s of braking.
        assert!((a.pedal_pct.unwrap() - 22.5).abs() < 1.0, "{a:?}");
    }

    #[test]
    fn a_quiet_range_is_zero_events_but_a_dead_channel_is_no_data() {
        let s = abs_session();
        let config = AnalysisConfig::default();
        let quiet = analyse_abs(&s, TimeRange::new(5000.0, 9000.0), &config).unwrap();
        assert_eq!((quiet.count(), quiet.total_s), (0, 0.0));
        assert_eq!(quiet.pedal_pct, None);

        let t = times(1.0);
        let dead = session(vec![from_fn("abs", "", &t, |_| 0.0)]);
        assert!(matches!(
            analyse_abs(&dead, TimeRange::whole(&dead), &config),
            Err(AnalysisError::NoData { .. })
        ));
        let level = session(vec![from_fn("tc", "", &t, |_| 3.0)]);
        assert!(matches!(
            analyse_tc(&level, TimeRange::whole(&level), &config),
            Err(AnalysisError::ImplausibleValues { .. })
        ));
    }

    /// Both fronts lock 2.0-2.5 s under braking, the RL locks 6.0-6.5 s off
    /// the brakes, the RR spins 7-8 s but is in the air until 7.5 s.
    fn slip_session() -> sde_core::Session {
        let t = times(10.0);
        let mut channels = vec![
            from_fn("speed_kmh", "km/h", &t, |_| 80.0),
            from_fn("brake", "", &t, |s| f64::from(within(s, 2.0, 4.0))),
            from_fn("gas", "", &t, |s| f64::from(within(s, 7.0, 9.0))),
        ];
        channels.extend(wheels("slip_ratio", "", &t, |c, s| match c.label() {
            "FL" | "FR" if within(s, 2.0, 2.5) => -1.0,
            "RL" if within(s, 6.0, 6.5) => -1.0,
            "RR" if within(s, 7.0, 8.0) => 2.0,
            _ => 0.01,
        }));
        channels.extend(wheels("wheel_load", "N", &t, |c, s| {
            if c.label() == "RR" && within(s, 7.0, 7.5) {
                0.0
            } else {
                3000.0
            }
        }));
        session(channels)
    }

    #[test]
    fn lockup_needs_the_brake_and_wheelspin_needs_the_ground() {
        let s = slip_session();
        let a = analyse_wheel_slip(&s, TimeRange::whole(&s), &AnalysisConfig::default()).unwrap();
        let counts = a.lockup.0.each_ref().map(EventStats::count);
        assert_eq!(counts, [1, 1, 0, 0]);
        assert!((a.lockup.0[0].pedal_pct.unwrap() - 25.0).abs() < 0.5);
        assert_eq!(a.front_lockup_share, Some(1.0));
        let spin = &a.wheelspin.0[3];
        assert_eq!(spin.count(), 1);
        assert!((spin.total_s - 0.5).abs() < 0.01);
        assert!(a.airborne_excluded);
    }

    #[test]
    fn slip_without_speed_is_refused() {
        let mut s = slip_session();
        s.channels.remove("speed_kmh");
        assert_eq!(
            analyse_wheel_slip(&s, TimeRange::whole(&s), &AnalysisConfig::default()),
            Err(AnalysisError::MissingChannel(Role::Speed))
        );
    }
}
