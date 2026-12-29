//! Jumps: all four wheels unloaded while the car is moving.

use crate::channels::{PerCorner, Role, WheelQuantity};
use crate::series::Ctx;
use crate::{AnalysisConfig, AnalysisError, TimeRange};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Jump {
    pub takeoff_ms: f64,
    pub landing_ms: f64,
    pub takeoff_speed_kmh: f64,
    /// Highest summed load of the four wheels shortly after landing, in N.
    /// `None` if the recording ends in the air.
    pub landing_peak_n: Option<f64>,
    /// Each wheel's own highest load in the same window.
    pub landing_corner_n: Option<PerCorner<f64>>,
}

impl Jump {
    #[must_use]
    pub fn duration_ms(&self) -> f64 {
        self.landing_ms - self.takeoff_ms
    }

    /// Distance covered, assuming take-off speed throughout.
    #[must_use]
    pub fn length_m(&self) -> f64 {
        self.takeoff_speed_kmh / 3.6 * self.duration_ms() / 1000.0
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AirtimeAnalysis {
    pub jumps: Vec<Jump>,
    pub total_s: f64,
    /// Time-weighted mean of the summed wheel load while moving, in N: a
    /// stand-in for the car's weight, to judge landing loads by.
    pub mean_total_load_n: f64,
}

/// Jumps and landing loads.
///
/// # Errors
///
/// Needs wheel load at all four corners and speed. Without speed a car on its
/// roof would be one long jump.
pub fn analyse_airtime(
    session: &sde_core::Session,
    range: TimeRange,
    config: &AnalysisConfig,
) -> Result<AirtimeAnalysis, AnalysisError> {
    let cfg = &config.airtime;
    let ctx = Ctx::new(session, range, config)?;
    let load = ctx.resolver.corners(WheelQuantity::Load)?;
    let speed = ctx.resolver.signal(Role::Speed)?;
    let timeline = ctx.dense_timeline(&load.0[0])?;
    let load = PerCorner::from_fn(|c| ctx.sample(load.get(c), &timeline));
    let speed = ctx.sample(&speed, &timeline);
    let total = |i: usize| load.0.iter().map(|l| l[i]).sum::<f64>();

    let airborne = |i: usize| {
        speed[i] >= cfg.min_speed_kmh && load.0.iter().all(|l| l[i] < cfg.max_wheel_load_n)
    };
    let jumps: Vec<Jump> = timeline
        .spans(airborne, cfg.merge_gap_ms, cfg.min_duration_ms)
        .iter()
        .map(|s| {
            let window: Vec<usize> = (s.last + 1..timeline.t.len())
                .take_while(|&i| timeline.t[i] <= s.end_ms + cfg.landing_window_ms)
                .collect();
            let peak = |f: &dyn Fn(usize) -> f64| {
                let loads = window.iter().map(|&i| f(i));
                loads.filter(|v| v.is_finite()).reduce(f64::max)
            };
            Jump {
                takeoff_ms: s.start_ms,
                landing_ms: s.end_ms,
                takeoff_speed_kmh: speed[s.first],
                landing_peak_n: peak(&total),
                landing_corner_n: PerCorner::try_from_fn(|c| peak(&|i| load.get(c)[i]).ok_or(()))
                    .ok(),
            }
        })
        .collect();

    let mean_total_load_n = timeline
        .mean(total, |i| speed[i] >= config.min_speed_kmh)
        .ok_or(AnalysisError::NoSamplesInRange(Role::Speed))?;
    Ok(AirtimeAnalysis {
        total_s: jumps.iter().fold(0.0, |t, j| t + j.duration_ms()) / 1000.0,
        jumps,
        mean_total_load_n,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{from_fn, session, times, wheels};

    fn run(speed_kmh: f64) -> AirtimeAnalysis {
        let t = times(10.0);
        // In the air 4.0-4.6 s, hard landing until 4.7 s. One light wheel
        // at 7 s is not a jump.
        let mut channels = wheels("wheel_load", "N", &t, |c, s| match s {
            s if (4.0..4.6).contains(&s) => 0.0,
            s if (4.6..4.7).contains(&s) => {
                if c.is_front() {
                    12_000.0
                } else {
                    9000.0
                }
            }
            s if (7.0..8.0).contains(&s) && c.label() == "RL" => 0.0,
            _ => 3500.0,
        });
        channels.push(from_fn("speed_kmh", "km/h", &t, |_| speed_kmh));
        let s = session(channels);
        analyse_airtime(&s, TimeRange::whole(&s), &AnalysisConfig::default()).unwrap()
    }

    #[test]
    fn finds_the_jump_and_its_landing() {
        let a = run(108.0);
        assert_eq!(a.jumps.len(), 1);
        let j = a.jumps[0];
        assert!((j.duration_ms() - 600.0).abs() < 5.0);
        assert!((j.length_m() - 18.0).abs() < 0.2);
        assert_eq!(j.landing_peak_n, Some(42_000.0));
        assert_eq!(
            *j.landing_corner_n.unwrap().get(crate::Corner::RearLeft),
            9000.0
        );
    }

    #[test]
    fn a_slow_car_with_unloaded_wheels_is_not_jumping() {
        assert!(run(10.0).jumps.is_empty());
    }
}
