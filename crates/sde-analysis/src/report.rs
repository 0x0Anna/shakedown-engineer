//! Everything about one run in one value, and the difference between two.

use sde_core::Session;

use crate::channels::{Corner, Resolver, Role, WheelQuantity};
use crate::findings::{findings, Finding};
use crate::series::{bounds, median_interval};
use crate::{
    analyse_abs, analyse_airtime, analyse_attitude, analyse_brakes, analyse_dampers,
    analyse_driver, analyse_tc, analyse_tyres, analyse_wheel_slip, AirtimeAnalysis, AnalysisConfig,
    AnalysisError, AttitudeAnalysis, BrakeAnalysis, DamperAnalysis, DriverSummary, EventStats,
    TimeRange, TyreAnalysis, WheelSlipAnalysis,
};

/// Which run this is, as far as the file says.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RunInfo {
    pub file_name: String,
    pub car: Option<String>,
    pub venue: Option<String>,
    pub driver: Option<String>,
    pub date: Option<String>,
}

/// How well the range was recorded, judged by the speed channel, or by the
/// longest channel if there is no speed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DataQuality {
    pub samples: usize,
    pub median_interval_ms: f64,
    /// Holes longer than `AnalysisConfig::max_gap_ms`, and the longest one.
    pub gaps: usize,
    pub longest_gap_ms: f64,
}

/// All analyses of one range. A section that could not be done holds the
/// reason; see [`AnalysisError`].
#[derive(Debug, Clone, PartialEq)]
pub struct RunReport {
    pub info: RunInfo,
    pub range: TimeRange,
    pub quality: Option<DataQuality>,
    pub driver: Result<DriverSummary, AnalysisError>,
    pub dampers: Result<DamperAnalysis, AnalysisError>,
    pub attitude: Result<AttitudeAnalysis, AnalysisError>,
    pub abs: Result<EventStats, AnalysisError>,
    pub tc: Result<EventStats, AnalysisError>,
    pub wheel_slip: Result<WheelSlipAnalysis, AnalysisError>,
    pub brakes: Result<BrakeAnalysis, AnalysisError>,
    pub tyres: Result<TyreAnalysis, AnalysisError>,
    pub airtime: Result<AirtimeAnalysis, AnalysisError>,
    /// Most severe first.
    pub findings: Vec<Finding>,
    /// Unit labels that were missing or overruled, one line per channel.
    pub unit_notes: Vec<String>,
}

impl RunReport {
    /// Run every analysis over `range`.
    ///
    /// # Errors
    ///
    /// Only `InvalidRange`. Missing data shows up in the sections instead.
    pub fn build(
        session: &Session,
        range: TimeRange,
        config: &AnalysisConfig,
    ) -> Result<Self, AnalysisError> {
        if range.start_ms >= range.end_ms || range.start_ms.is_nan() || range.end_ms.is_nan() {
            return Err(AnalysisError::InvalidRange);
        }
        let mut report = Self {
            info: run_info(session),
            range,
            quality: data_quality(session, range, config),
            driver: analyse_driver(session, range, config),
            dampers: analyse_dampers(session, range, config),
            attitude: analyse_attitude(session, range, config),
            abs: analyse_abs(session, range, config),
            tc: analyse_tc(session, range, config),
            wheel_slip: analyse_wheel_slip(session, range, config),
            brakes: analyse_brakes(session, range, config),
            tyres: analyse_tyres(session, range, config),
            airtime: analyse_airtime(session, range, config),
            findings: Vec::new(),
            unit_notes: unit_notes(session, config),
        };
        report.findings = findings(&report, config);
        Ok(report)
    }

    /// Every headline number as a flat list with stable keys: the base of the
    /// CSV export and of [`compare`]. Unavailable numbers are left out.
    #[must_use]
    pub fn metrics(&self) -> Vec<Metric> {
        let mut m = Metrics::default();
        if let Ok(d) = &self.driver {
            m.group = "Run";
            m.add("run.duration", "Recorded time", "s", d.duration_s);
            m.add("run.moving", "Moving time", "s", d.moving_s);
            m.add("run.distance", "Distance", "m", d.distance_m);
            m.add(
                "run.speed_avg",
                "Average speed, moving",
                "km/h",
                d.average_speed_kmh,
            );
            m.add("run.speed_max", "Top speed", "km/h", d.max_speed_kmh);
            m.add("run.rpm_max", "Highest rpm", "rpm", d.max_rpm);
            m.add(
                "run.full_throttle",
                "Full throttle",
                "%",
                d.full_throttle_pct,
            );
            m.add("run.braking", "Braking", "%", d.braking_pct);
            m.add("run.coasting", "Coasting", "%", d.coasting_pct);
            m.add("run.overlap", "Both pedals", "%", d.overlap_pct);
            m.add("run.upshifts", "Upshifts", "", d.upshifts.map(|n| n as f64));
            m.add(
                "run.downshifts",
                "Downshifts",
                "",
                d.downshifts.map(|n| n as f64),
            );
            for g in d.gears.iter().flatten() {
                let name = format!("Time in gear {}", g.label);
                m.add(&format!("run.gear_{}", g.label), &name, "%", g.pct);
            }
        }
        if let Ok(d) = &self.dampers {
            m.group = "Dampers";
            for (c, d) in d.corners.iter() {
                m.corner(c, "dampers.low_bump", "Low-speed bump", "%", d.low_bump_pct);
                m.corner(
                    c,
                    "dampers.high_bump",
                    "High-speed bump",
                    "%",
                    d.high_bump_pct,
                );
                m.corner(
                    c,
                    "dampers.low_rebound",
                    "Low-speed rebound",
                    "%",
                    d.low_rebound_pct,
                );
                m.corner(
                    c,
                    "dampers.high_rebound",
                    "High-speed rebound",
                    "%",
                    d.high_rebound_pct,
                );
                m.corner(
                    c,
                    "dampers.asymmetry",
                    "Bump/rebound asymmetry",
                    "",
                    d.asymmetry,
                );
                m.corner(
                    c,
                    "dampers.p95_bump",
                    "95 % bump velocity",
                    "mm/s",
                    d.p95_bump_mm_s,
                );
                m.corner(
                    c,
                    "dampers.p95_rebound",
                    "95 % rebound velocity",
                    "mm/s",
                    d.p95_rebound_mm_s,
                );
                m.corner(
                    c,
                    "dampers.travel_max",
                    "Deepest compression from droop",
                    "mm",
                    d.deepest_from_droop_mm(),
                );
                m.corner(
                    c,
                    "dampers.near_bump",
                    "Near bump limit",
                    "%",
                    d.bump_limit.near_pct,
                );
                m.corner(
                    c,
                    "dampers.near_droop",
                    "Near droop limit",
                    "%",
                    d.droop_limit.near_pct,
                );
            }
        }
        if let Ok(a) = &self.attitude {
            m.group = "Attitude (estimated)";
            m.add(
                "attitude.roll_max",
                "Largest roll",
                "deg",
                a.roll_deg.max.max(-a.roll_deg.min),
            );
            m.add(
                "attitude.roll_gradient",
                "Roll per lateral g",
                "deg/g",
                a.roll_gradient_deg_per_g,
            );
            m.add(
                "attitude.pitch_gradient",
                "Pitch per longitudinal g",
                "deg/g",
                a.pitch_gradient_deg_per_g,
            );
            m.add(
                "attitude.dive_max",
                "Largest dive",
                "deg",
                (-a.pitch_deg.min).max(0.0),
            );
            m.add(
                "attitude.squat_max",
                "Largest squat",
                "deg",
                a.pitch_deg.max.max(0.0),
            );
            m.add(
                "attitude.front_roll_share",
                "Front roll share",
                "%",
                a.front_roll_share.map(pct),
            );
            m.add(
                "attitude.front_height",
                "Mean front height change",
                "mm",
                a.front_height_change_mm.mean,
            );
            m.add(
                "attitude.rear_height",
                "Mean rear height change",
                "mm",
                a.rear_height_change_mm.mean,
            );
        }
        m.group = "Interventions";
        for (key, name, events, pedal) in [
            ("abs", "ABS", &self.abs, "braking"),
            ("tc", "TC", &self.tc, "throttle"),
        ] {
            if let Ok(e) = events {
                m.add(
                    &format!("{key}.count"),
                    &format!("{name} interventions"),
                    "",
                    e.count() as f64,
                );
                m.add(
                    &format!("{key}.total"),
                    &format!("{name} active"),
                    "s",
                    e.total_s,
                );
                m.add(
                    &format!("{key}.share"),
                    &format!("{name} share of {pedal} time"),
                    "%",
                    e.pedal_pct,
                );
            }
        }
        if let Ok(w) = &self.wheel_slip {
            for (c, e) in w.lockup.iter() {
                m.corner(c, "lockup.count", "Lockups", "", e.count() as f64);
                m.corner(c, "lockup.total", "Lockup time", "s", e.total_s);
            }
            for (c, e) in w.wheelspin.iter() {
                m.corner(
                    c,
                    "wheelspin.count",
                    "Wheelspin events",
                    "",
                    e.count() as f64,
                );
                m.corner(c, "wheelspin.total", "Wheelspin time", "s", e.total_s);
            }
        }
        if let Ok(b) = &self.brakes {
            m.group = "Brakes";
            m.add("brakes.time", "Braking time", "s", b.braking_time_s);
            m.add("brakes.zones", "Braking zones", "", b.zones.len() as f64);
            m.add(
                "brakes.decel_mean",
                "Mean deceleration",
                "g",
                b.mean_decel_g,
            );
            m.add("brakes.decel_p95", "95 % deceleration", "g", b.p95_decel_g);
            m.add(
                "brakes.per_pedal",
                "Deceleration at full pedal (fit)",
                "g",
                b.decel_per_pedal_g,
            );
            m.add(
                "brakes.front_load",
                "Front load share",
                "%",
                b.front_load_share.map(pct),
            );
            m.add(
                "brakes.front_force",
                "Front brake force share",
                "%",
                b.front_force_share.map(pct),
            );
            m.add(
                "brakes.front_slip",
                "Mean front braking slip",
                "%",
                b.front_slip.map(pct),
            );
            m.add(
                "brakes.rear_slip",
                "Mean rear braking slip",
                "%",
                b.rear_slip.map(pct),
            );
            m.add(
                "brakes.front_lockup",
                "Front share of lockup",
                "%",
                b.front_lockup_share.map(pct),
            );
            m.add(
                "brakes.bias",
                "Mean brake bias setting",
                "%",
                b.brake_bias.map(|s| pct(s.mean)),
            );
            for (c, t) in b.temperature_c.iter().flat_map(|t| t.iter()) {
                m.corner(
                    c,
                    "brakes.temp_mean",
                    "Mean brake temperature",
                    "C",
                    t.stats.mean,
                );
                m.corner(
                    c,
                    "brakes.temp_max",
                    "Peak brake temperature",
                    "C",
                    t.stats.max,
                );
            }
        }
        if let Ok(t) = &self.tyres {
            m.group = "Tyres";
            if let Some(l) = &t.loads {
                m.add(
                    "tyres.front_load",
                    "Front load share",
                    "%",
                    pct(l.front_share),
                );
                m.add("tyres.left_load", "Left load share", "%", pct(l.left_share));
                m.add(
                    "tyres.front_load_braking",
                    "Front load share, braking",
                    "%",
                    l.front_share_braking.map(pct),
                );
                m.add(
                    "tyres.front_load_throttle",
                    "Front load share, throttle",
                    "%",
                    l.front_share_throttle.map(pct),
                );
                m.add(
                    "tyres.front_transfer",
                    "Front share of lateral transfer",
                    "%",
                    l.front_transfer_share.map(pct),
                );
            }
            if let Some(b) = &t.balance {
                m.add("tyres.balance", "Balance (+ understeer)", "deg", b.mean_deg);
                m.add(
                    "tyres.understeer",
                    "Understeer time in corners",
                    "%",
                    b.understeer_pct,
                );
                m.add(
                    "tyres.oversteer",
                    "Oversteer time in corners",
                    "%",
                    b.oversteer_pct,
                );
                for p in &b.phases {
                    let phase = format!("{:?}", p.phase).to_lowercase();
                    let name = format!("Balance, {phase}");
                    m.add(&format!("tyres.balance_{phase}"), &name, "deg", p.mean_deg);
                }
            }
            if let Some(g) = &t.grip {
                m.add("tyres.peak_g", "Peak combined g", "g", g.peak_g);
                m.add("tyres.grip_use", "Mean grip use", "%", g.mean_use_pct);
                m.add(
                    "tyres.near_limit",
                    "Time near own limit",
                    "%",
                    g.near_limit_pct,
                );
            }
            for (c, p) in t.pressure_psi.iter().flat_map(|p| p.iter()) {
                m.corner(c, "tyres.pressure", "Mean pressure", "psi", p.stats.mean);
                m.corner(
                    c,
                    "tyres.pressure_rise",
                    "Pressure change",
                    "psi",
                    p.last - p.first,
                );
            }
            if let Some(temps) = t.temperature.as_ref().filter(|t| !t.follows_ambient) {
                for (c, t) in temps.core_c.iter() {
                    m.corner(
                        c,
                        "tyres.core_temp",
                        "Mean core temperature",
                        "C",
                        t.stats.mean,
                    );
                }
            }
        }
        if let Ok(a) = &self.airtime {
            m.group = "Airtime";
            m.add("airtime.jumps", "Jumps", "", a.jumps.len() as f64);
            m.add("airtime.total", "Time in the air", "s", a.total_s);
            let peak = a
                .jumps
                .iter()
                .filter_map(|j| j.landing_peak_n)
                .reduce(f64::max);
            m.add(
                "airtime.landing_peak",
                "Hardest landing, total load",
                "N",
                peak,
            );
        }
        m.rows
    }
}

pub(crate) fn pct(share: f64) -> f64 {
    share * 100.0
}

/// One headline number.
#[derive(Debug, Clone, PartialEq)]
pub struct Metric {
    /// Stable identifier, such as `"dampers.high_bump.FL"`.
    pub key: String,
    pub group: &'static str,
    pub name: String,
    pub unit: &'static str,
    pub value: f64,
}

/// Builder that skips what is missing.
#[derive(Default)]
struct Metrics {
    group: &'static str,
    rows: Vec<Metric>,
}

impl Metrics {
    fn add(&mut self, key: &str, name: &str, unit: &'static str, value: impl Into<Option<f64>>) {
        if let Some(value) = value.into().filter(|v| v.is_finite()) {
            self.rows.push(Metric {
                key: key.to_string(),
                group: self.group,
                name: name.to_string(),
                unit,
                value,
            });
        }
    }

    fn corner(&mut self, c: Corner, key: &str, name: &str, unit: &'static str, value: f64) {
        let c = c.label();
        self.add(&format!("{key}.{c}"), &format!("{name} {c}"), unit, value);
    }
}

/// One metric in two runs.
#[derive(Debug, Clone, PartialEq)]
pub struct MetricDelta {
    pub key: String,
    pub group: &'static str,
    pub name: String,
    pub unit: &'static str,
    /// `None` where that run could not provide the number.
    pub a: Option<f64>,
    pub b: Option<f64>,
}

impl MetricDelta {
    /// `b - a`.
    #[must_use]
    pub fn delta(&self) -> Option<f64> {
        Some(self.b? - self.a?)
    }

    /// The delta relative to `a`, in %. `None` if `a` is zero.
    #[must_use]
    pub fn delta_pct(&self) -> Option<f64> {
        let a = self.a.filter(|a| *a != 0.0)?;
        Some(100.0 * self.delta()? / a.abs())
    }
}

/// Two runs side by side.
#[derive(Debug, Clone, PartialEq)]
pub struct Comparison {
    pub a: RunInfo,
    pub b: RunInfo,
    pub metrics: Vec<MetricDelta>,
    /// Reasons to read the deltas with care, such as different cars.
    pub cautions: Vec<String>,
}

/// Metric deltas from run `a` to run `b`, in report order. Metrics only one
/// run has are kept, without a delta.
#[must_use]
pub fn compare(a: &RunReport, b: &RunReport) -> Comparison {
    let mut metrics: Vec<MetricDelta> = Vec::new();
    let mut index = std::collections::HashMap::new();
    let mut push = |m: Metric, second: bool| {
        let i = *index.entry(m.key.clone()).or_insert_with(|| {
            metrics.push(MetricDelta {
                key: m.key,
                group: m.group,
                name: m.name,
                unit: m.unit,
                a: None,
                b: None,
            });
            metrics.len() - 1
        });
        if second {
            metrics[i].b = Some(m.value);
        } else {
            metrics[i].a = Some(m.value);
        }
    };
    a.metrics().into_iter().for_each(|m| push(m, false));
    b.metrics().into_iter().for_each(|m| push(m, true));

    let mut cautions = Vec::new();
    for (what, a, b) in [
        ("cars", &a.info.car, &b.info.car),
        ("venues", &a.info.venue, &b.info.venue),
    ] {
        if let (Some(a), Some(b)) = (a, b) {
            if a != b {
                cautions.push(format!("The {what} differ: {a} and {b}."));
            }
        }
    }
    let distance = |r: &RunReport| r.driver.as_ref().ok()?.distance_m;
    if let (Some(a), Some(b)) = (distance(a), distance(b)) {
        if (a - b).abs() > 0.05 * a.max(b) {
            cautions.push(format!(
                "The distances differ by more than 5 % ({a:.0} m and {b:.0} m), so totals and counts do not compare directly."
            ));
        }
    }
    Comparison {
        a: a.info.clone(),
        b: b.info.clone(),
        metrics,
        cautions,
    }
}

fn run_info(session: &Session) -> RunInfo {
    let get = |keys: &[&str]| {
        keys.iter()
            .filter_map(|k| session.metadata.get(*k))
            .find(|v| !v.trim().is_empty())
            .cloned()
    };
    RunInfo {
        file_name: session.file_name.clone(),
        car: get(&["Vehicle", "Car"]),
        venue: get(&["Venue", "Context"]),
        driver: get(&["Driver"]),
        date: get(&["Log Date", "Start Time (UTC)"]),
    }
}

fn data_quality(
    session: &Session,
    range: TimeRange,
    config: &AnalysisConfig,
) -> Option<DataQuality> {
    let t = match Resolver::new(session, &config.channels).signal(Role::Speed) {
        Ok(speed) => speed.timecodes,
        Err(_) => session
            .channels
            .values()
            .map(|c| &c.timecodes)
            .max_by_key(|t| t.len())?
            .clone(),
    };
    let (from, to) = bounds(&t, range);
    let t = &t[from..to];
    let steps = t.windows(2).map(|w| w[1] - w[0]);
    let gaps = steps.filter(|s| *s > config.max_gap_ms);
    let (gaps, longest_gap_ms) = gaps.fold((0, 0.0_f64), |(n, max), s| (n + 1, max.max(s)));
    (!t.is_empty()).then(|| DataQuality {
        samples: t.len(),
        median_interval_ms: median_interval(t),
        gaps,
        longest_gap_ms,
    })
}

fn unit_notes(session: &Session, config: &AnalysisConfig) -> Vec<String> {
    let resolver = Resolver::new(session, &config.channels);
    let single = [
        Role::Speed,
        Role::LateralG,
        Role::LongitudinalG,
        Role::AirTemp,
    ]
    .into_iter()
    .filter_map(|role| resolver.signal(role).ok()?.note);
    let wheel = [
        WheelQuantity::SuspensionTravel,
        WheelQuantity::Load,
        WheelQuantity::SlipAngle,
        WheelQuantity::TyrePressure,
        WheelQuantity::TyreCoreTemp,
        WheelQuantity::BrakeTemp,
    ]
    .into_iter()
    .filter_map(|quantity| resolver.corners(quantity).ok())
    .flat_map(|corners| corners.0.into_iter().filter_map(|signal| signal.note));
    single.chain(wheel).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{from_fn, session, times};

    fn report(speed_kmh: f64, with_brake: bool) -> RunReport {
        let t = times(10.0);
        let mut channels = vec![from_fn("speed_kmh", "km/h", &t, |_| speed_kmh)];
        if with_brake {
            channels.push(from_fn("brake", "", &t, |s| f64::from(s < 1.0)));
        }
        let s = session(channels);
        RunReport::build(&s, TimeRange::whole(&s), &AnalysisConfig::default()).unwrap()
    }

    #[test]
    fn compare_gives_b_minus_a_and_keeps_one_sided_metrics() {
        let c = compare(&report(80.0, false), &report(100.0, true));
        let get = |key: &str| c.metrics.iter().find(|m| m.key == key).unwrap();
        let speed = get("run.speed_max");
        assert_eq!(speed.delta(), Some(20.0));
        assert_eq!(speed.delta_pct(), Some(25.0));
        let braking = get("run.braking");
        assert_eq!((braking.a, braking.delta()), (None, None));
        assert!(braking.b.is_some());
        assert_eq!(c.cautions.len(), 1, "{:?}", c.cautions);
    }

    #[test]
    fn metric_keys_are_unique() {
        let metrics = report(80.0, true).metrics();
        let keys: std::collections::HashSet<_> = metrics.iter().map(|m| &m.key).collect();
        assert_eq!(keys.len(), metrics.len());
    }

    #[test]
    fn an_unusable_range_is_refused_and_an_empty_session_reports_reasons() {
        let s = session(vec![]);
        let config = AnalysisConfig::default();
        assert_eq!(
            RunReport::build(&s, TimeRange::whole(&s), &config),
            Err(AnalysisError::InvalidRange)
        );
        let r = RunReport::build(&s, TimeRange::new(0.0, 1.0), &config).unwrap();
        assert!(r.dampers.is_err() && r.quality.is_none());
        assert!(r.findings.is_empty() && r.metrics().is_empty());
    }
}
