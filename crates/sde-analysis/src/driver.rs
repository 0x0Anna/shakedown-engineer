//! Run and driver summary: distance, speed, pedals and gears.

use crate::channels::{Role, Signal};
use crate::series::{percent, Ctx, Timeline};
use crate::{AnalysisConfig, AnalysisError, TimeRange};

/// Time spent in one gear.
#[derive(Debug, Clone, PartialEq)]
pub struct GearTime {
    /// The number as logged.
    pub raw: i32,
    /// `"R"`, `"N"`, `"1"`... AC Rally counts 0 = reverse, 1 = neutral,
    /// 2 = first. Other formats are read as negative = reverse, 0 = neutral,
    /// except RBR's `gear`, whose numbering is unconfirmed and shown as
    /// `"raw 3"`.
    pub label: String,
    pub time_s: f64,
    /// Of the moving time.
    pub pct: f64,
}

/// Parts are `None` when their channel is missing. Shares are of moving time.
#[derive(Debug, Clone, PartialEq)]
pub struct DriverSummary {
    /// Recorded time in the range, holes excluded.
    pub duration_s: f64,
    pub moving_s: f64,
    /// Integrated from speed.
    pub distance_m: Option<f64>,
    /// Distance over `moving_s`: recordings often include waiting at the start
    /// or after the finish.
    pub average_speed_kmh: Option<f64>,
    pub max_speed_kmh: Option<f64>,
    pub max_rpm: Option<f64>,
    pub full_throttle_pct: Option<f64>,
    pub braking_pct: Option<f64>,
    /// Neither pedal applied.
    pub coasting_pct: Option<f64>,
    /// Both pedals applied; left-foot braking in a rally car.
    pub overlap_pct: Option<f64>,
    /// Changes between forward gears. Passing through neutral is one shift.
    pub upshifts: Option<usize>,
    pub downshifts: Option<usize>,
    /// Gears used while moving, lowest first.
    pub gears: Option<Vec<GearTime>>,
}

/// Distance, speed, pedal use and gears.
///
/// # Errors
///
/// `MissingChannel` or `NoData` for speed if none of speed, throttle, brake
/// and gear is usable.
pub fn analyse_driver(
    session: &sde_core::Session,
    range: TimeRange,
    config: &AnalysisConfig,
) -> Result<DriverSummary, AnalysisError> {
    let cfg = &config.driver;
    let ctx = Ctx::new(session, range, config)?;
    let base = [Role::Speed, Role::Throttle, Role::Brake, Role::Gear]
        .into_iter()
        .find_map(|role| ctx.resolver.signal(role).ok());
    let Some(base) = base else {
        return Err(ctx
            .resolver
            .signal(Role::Speed)
            .err()
            .unwrap_or(AnalysisError::MissingChannel(Role::Speed)));
    };
    let timeline = ctx.timeline(&base)?;
    let moving = ctx.faster_than(config.min_speed_kmh, &timeline);
    let moving_s = timeline.time_s(|i| moving[i]);
    let duration_s = timeline.total_s();

    let speed = ctx.column(Role::Speed, &timeline);
    let distance_m = speed.as_ref().map(|v| {
        (1..v.len())
            .map(|i| (v[i - 1] + v[i]) / 2.0 / 3.6 * timeline.dt[i - 1])
            .filter(|d| d.is_finite())
            .fold(0.0, |sum, d| sum + d)
    });
    let max = |values: &[f64]| {
        let finite = values.iter().copied().filter(|v| v.is_finite());
        finite.reduce(f64::max)
    };

    let throttle = ctx.column(Role::Throttle, &timeline);
    let brake = ctx.column(Role::Brake, &timeline);
    let share = |mask: &dyn Fn(usize) -> bool| {
        (moving_s > 0.0).then(|| percent(timeline.time_s(|i| moving[i] && mask(i)), moving_s))
    };
    let both = throttle.as_ref().zip(brake.as_ref());

    let gear = ctx
        .resolver
        .signal(Role::Gear)
        .ok()
        .map(|signal| gears(&ctx, &signal, &timeline, &moving, moving_s));
    let (upshifts, downshifts, gears) = match gear {
        Some((up, down, gears)) => (Some(up), Some(down), Some(gears)),
        None => (None, None, None),
    };

    Ok(DriverSummary {
        duration_s,
        moving_s,
        distance_m,
        average_speed_kmh: distance_m
            .filter(|_| moving_s > 0.0)
            .map(|d| d / moving_s * 3.6),
        max_speed_kmh: speed.as_deref().and_then(max),
        max_rpm: ctx.column(Role::Rpm, &timeline).as_deref().and_then(max),
        full_throttle_pct: throttle
            .as_ref()
            .and_then(|t| share(&|i| t[i] >= cfg.full_throttle)),
        braking_pct: brake
            .as_ref()
            .and_then(|b| share(&|i| b[i] >= config.brakes.pedal_threshold)),
        coasting_pct: both.and_then(|(t, b)| {
            share(&|i| t[i] < cfg.pedal_threshold && b[i] < config.brakes.pedal_threshold)
        }),
        overlap_pct: both.and_then(|(t, b)| {
            share(&|i| t[i] >= cfg.pedal_threshold && b[i] >= config.brakes.pedal_threshold)
        }),
        upshifts,
        downshifts,
        gears,
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Numbering {
    /// 0 = reverse, 1 = neutral, 2 = first.
    AcRally,
    /// Negative = reverse, 0 = neutral.
    Signed,
    Unknown,
}

impl Numbering {
    fn label(self, raw: i32) -> String {
        match (self, raw) {
            (Self::Unknown, n) => format!("raw {n}"),
            (Self::AcRally, 0) => "R".into(),
            (Self::AcRally, 1) | (Self::Signed, 0) => "N".into(),
            (Self::AcRally, n) => (n - 1).to_string(),
            (Self::Signed, n) if n < 0 => "R".into(),
            (Self::Signed, n) => n.to_string(),
        }
    }

    const fn is_forward(self, raw: i32) -> bool {
        match self {
            Self::AcRally => raw >= 2,
            Self::Signed => raw >= 1,
            Self::Unknown => true,
        }
    }
}

fn gears(
    ctx: &Ctx<'_>,
    signal: &Signal,
    timeline: &Timeline,
    moving: &[bool],
    moving_s: f64,
) -> (usize, usize, Vec<GearTime>) {
    // `gas` is what AC Rally calls the throttle; RBR also has a `gear`.
    let throttle = ctx.resolver.signal(Role::Throttle).ok();
    let numbering = if signal.channel != "gear" {
        Numbering::Signed
    } else if throttle.is_some_and(|t| t.channel == "gas") {
        Numbering::AcRally
    } else {
        Numbering::Unknown
    };

    // Half-way values from interpolating between two gears are not gears.
    let mut stepped = signal.clone();
    stepped.interpolate = false;
    let raw = ctx.sample(&stepped, timeline);

    let mut times = std::collections::BTreeMap::<i32, f64>::new();
    let (mut up, mut down) = (0, 0);
    let mut last = None;
    for (i, value) in raw.iter().enumerate() {
        if !value.is_finite() || value.abs() > 20.0 {
            continue;
        }
        let gear = value.round() as i32;
        if moving[i] {
            *times.entry(gear).or_default() += timeline.dt[i];
        }
        if numbering.is_forward(gear) {
            match last {
                Some(previous) if gear > previous => up += 1,
                Some(previous) if gear < previous => down += 1,
                _ => {}
            }
            last = Some(gear);
        }
    }
    let gears = times
        .into_iter()
        .filter(|(_, time_s)| *time_s > 0.0)
        .map(|(raw, time_s)| GearTime {
            raw,
            label: numbering.label(raw),
            time_s,
            pct: percent(time_s, moving_s),
        })
        .collect();
    (up, down, gears)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{from_fn, session, times};

    fn drive() -> sde_core::Session {
        let t = times(12.0);
        // Stand 2 s, then 72 km/h for 10 s: throttle 5 s, coast 2 s,
        // brake 2 s, both 1 s. Gears 1, N, 2, 1 in AC Rally numbering.
        session(vec![
            from_fn(
                "speed_kmh",
                "km/h",
                &t,
                |s| if s < 2.0 { 0.0 } else { 72.0 },
            ),
            from_fn("gas", "", &t, |s| {
                f64::from((2.0..7.0).contains(&s) || s >= 11.0)
            }),
            from_fn("brake", "", &t, |s| f64::from(s >= 9.0)),
            from_fn("gear", "", &t, |s| match s {
                s if s < 4.0 => 2.0,
                s if s < 4.1 => 1.0,
                s if s < 9.0 => 3.0,
                _ => 2.0,
            }),
        ])
    }

    #[test]
    fn summarises_a_simple_run() {
        let s = drive();
        let d = analyse_driver(&s, TimeRange::whole(&s), &AnalysisConfig::default()).unwrap();
        assert!((d.distance_m.unwrap() - 200.0).abs() < 0.3, "{d:?}");
        assert!((d.average_speed_kmh.unwrap() - 72.0).abs() < 0.2);
        assert!((d.moving_s - 10.0).abs() < 0.01);
        for (got, want) in [
            (d.full_throttle_pct, 60.0),
            (d.braking_pct, 30.0),
            (d.coasting_pct, 20.0),
            (d.overlap_pct, 10.0),
        ] {
            assert!((got.unwrap() - want).abs() < 0.2, "{got:?} != {want}");
        }
        assert_eq!((d.upshifts, d.downshifts), (Some(1), Some(1)));
        let gears = d.gears.unwrap();
        let labels: Vec<_> = gears.iter().map(|g| g.label.as_str()).collect();
        assert_eq!(labels, ["N", "1", "2"]);
        assert!((gears[2].time_s - 4.9).abs() < 0.01);
    }

    #[test]
    fn gear_numbering_follows_the_format() {
        assert_eq!(Numbering::Signed.label(-1), "R");
        assert_eq!(Numbering::Signed.label(3), "3");
        assert_eq!(Numbering::AcRally.label(0), "R");
        assert_eq!(Numbering::Unknown.label(3), "raw 3");
    }

    #[test]
    fn a_session_with_nothing_usable_is_an_error() {
        let s = session(vec![]);
        assert_eq!(
            analyse_driver(&s, TimeRange::new(0.0, 1.0), &AnalysisConfig::default()),
            Err(AnalysisError::MissingChannel(Role::Speed))
        );
    }
}
