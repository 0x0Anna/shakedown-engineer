//! Rule-based engineer observations.
//!
//! Each rule compares one or two measurements with one threshold from
//! [`crate::FindingThresholds`], and says nothing if a measurement is missing
//! or rests on too little time. Suggestions name something to check. They do
//! not prescribe setup changes: the rules know neither the car nor the stage.

use crate::channels::Corner;
use crate::dampers::LimitSource;
use crate::report::pct;
use crate::{AnalysisConfig, FindingThresholds, PerCorner, RunReport, TempSummary};

/// How much a finding deserves attention. Ordered, least first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// Context for reading the run.
    Info,
    /// Worth a look.
    Check,
    /// Could be costing time or parts.
    Important,
}

/// A number a finding rests on.
#[derive(Debug, Clone, PartialEq)]
pub struct Evidence {
    pub label: String,
    pub value: f64,
    pub unit: &'static str,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    /// Stable identifier of the rule, such as `"brakes.front_lockup"`.
    pub id: &'static str,
    pub severity: Severity,
    pub title: String,
    pub evidence: Vec<Evidence>,
    /// The limit that was exceeded.
    pub threshold: Evidence,
    pub suggestion: String,
}

fn number(label: impl Into<String>, value: f64, unit: &'static str) -> Evidence {
    Evidence {
        label: label.into(),
        value,
        unit,
    }
}

fn list(corners: &[Corner]) -> String {
    let labels: Vec<_> = corners.iter().map(|c| c.label()).collect();
    labels.join(", ")
}

/// Corners whose value passes `test`, with those values as evidence.
fn matching<T>(
    corners: &PerCorner<T>,
    value: impl Fn(&T) -> f64,
    test: impl Fn(f64) -> bool,
    label: &str,
    unit: &'static str,
) -> (Vec<Corner>, Vec<Evidence>) {
    corners
        .iter()
        .map(|(c, t)| (c, value(t)))
        .filter(|(_, v)| test(*v))
        .map(|(c, v)| (c, number(format!("{label} {}", c.label()), v, unit)))
        .unzip()
}

/// All findings for a report, most severe first.
pub(crate) fn findings(report: &RunReport, config: &AnalysisConfig) -> Vec<Finding> {
    let limits = &config.findings;
    let mut out = Vec::new();

    if let Some(q) = report
        .quality
        .filter(|q| q.median_interval_ms > config.max_gap_ms)
    {
        // Shares and averages from a handful of samples prove nothing, so
        // this replaces every other finding.
        out.push(Finding {
            id: "data.sparse",
            severity: Severity::Info,
            title: "The recording is too coarse to judge the car by".into(),
            evidence: vec![
                number("Median sample interval", q.median_interval_ms, "ms"),
                number("Samples", q.samples as f64, ""),
            ],
            threshold: number("Median sample interval above", config.max_gap_ms, "ms"),
            suggestion: "Check the export settings and export at the recorded rate.".into(),
        });
        return out;
    }

    suspension(report, limits, &mut out);
    interventions(report, limits, &mut out);
    brakes(report, limits, &mut out);
    tyres(report, limits, &mut out);
    airtime(report, limits, &mut out);
    driver(report, limits, &mut out);
    out.sort_by_key(|f| std::cmp::Reverse(f.severity));
    out
}

fn suspension(report: &RunReport, limits: &FindingThresholds, out: &mut Vec<Finding>) {
    let Ok(d) = &report.dampers else { return };
    if d.corners.0[0].time_s < limits.min_evidence_s {
        return;
    }
    let configured = d.corners.0[0].bump_limit.source == LimitSource::Configured;
    let (corners, evidence) = matching(
        &d.corners,
        |c| c.bump_limit.near_pct,
        |v| v >= limits.near_bump_pct,
        "Time near bump limit",
        "%",
    );
    if !corners.is_empty() {
        out.push(Finding {
            id: "suspension.near_bump",
            severity: if configured { Severity::Important } else { Severity::Check },
            title: format!("Suspension often near full compression: {}", list(&corners)),
            evidence,
            threshold: number("Time near bump limit from", limits.near_bump_pct, "%"),
            suggestion: if configured {
                "Check whether the car is bottoming out: ride height, spring rate and bump stops at these corners."
            } else {
                "The limit is estimated from this run's own travel. Check the replay or the real bump-stop travel before reading this as bottoming out."
            }
            .into(),
        });
    }

    let (corners, evidence) = matching(
        &d.corners,
        |c| c.droop_limit.near_pct,
        |v| v >= limits.near_droop_pct,
        "Time near droop limit",
        "%",
    );
    if !corners.is_empty() {
        out.push(Finding {
            id: "suspension.near_droop",
            severity: Severity::Check,
            title: format!("Suspension often near full extension: {}", list(&corners)),
            evidence,
            threshold: number("Time near droop limit from", limits.near_droop_pct, "%"),
            suggestion: "Check whether these wheels lose contact over crests or on the inside of corners, and whether droop travel or rebound damping limits them.".into(),
        });
    }

    let (corners, evidence) = matching(
        &d.corners,
        |c| c.asymmetry,
        |v| v.abs() >= limits.damper_asymmetry,
        "Asymmetry (+ longer in bump)",
        "",
    );
    if !corners.is_empty() {
        out.push(Finding {
            id: "suspension.asymmetry",
            severity: Severity::Check,
            title: format!("Uneven time in bump and rebound: {}", list(&corners)),
            evidence,
            threshold: number("Asymmetry of at least", limits.damper_asymmetry, ""),
            suggestion: "Compare bump and rebound damping at these corners. Negative values mean slow extension: check whether the wheel recovers before the next bump.".into(),
        });
    }
}

fn interventions(report: &RunReport, limits: &FindingThresholds, out: &mut Vec<Finding>) {
    let driver = report.driver.as_ref().ok();
    let enough = |share: Option<f64>| {
        // Share of moving time spent on the pedal, turned back into seconds.
        driver
            .zip(share)
            .is_some_and(|(d, pct)| d.moving_s * pct / 100.0 >= limits.min_evidence_s)
    };
    let braked = enough(driver.and_then(|d| d.braking_pct));
    if let (Ok(abs), true) = (&report.abs, braked) {
        if let Some(share) = abs.pedal_pct.filter(|p| *p >= limits.abs_pct) {
            out.push(Finding {
                id: "electronics.abs",
                severity: Severity::Check,
                title: "ABS works for much of the braking time".into(),
                evidence: vec![
                    number("ABS share of braking time", share, "%"),
                    number("Interventions", abs.count() as f64, ""),
                    number("Longest intervention", abs.longest_ms(), "ms"),
                ],
                threshold: number("ABS share from", limits.abs_pct, "%"),
                suggestion: "Check pedal pressure and brake bias first. On loose surfaces, compare stopping distances at a lower ABS setting.".into(),
            });
        }
    }
    let powered = driver.is_some_and(|d| {
        let off = d.coasting_pct.unwrap_or(0.0) + d.braking_pct.unwrap_or(0.0);
        d.moving_s * (100.0 - off) / 100.0 >= limits.min_evidence_s
    });
    if let (Ok(tc), true) = (&report.tc, powered) {
        if let Some(share) = tc.pedal_pct.filter(|p| *p >= limits.tc_pct) {
            out.push(Finding {
                id: "electronics.tc",
                severity: Severity::Check,
                title: "Traction control works for much of the throttle time".into(),
                evidence: vec![
                    number("TC share of throttle time", share, "%"),
                    number("Interventions", tc.count() as f64, ""),
                ],
                threshold: number("TC share from", limits.tc_pct, "%"),
                suggestion: "Check throttle application out of slow corners, and compare a lower TC setting.".into(),
            });
        }
    }

    let Ok(slip) = &report.wheel_slip else { return };
    if powered {
        let (corners, evidence) = matching(
            &slip.wheelspin,
            |e| e.pedal_pct.unwrap_or(0.0),
            |v| v >= limits.wheelspin_pct,
            "Wheelspin share of throttle time",
            "%",
        );
        if !corners.is_empty() {
            out.push(Finding {
                id: "traction.wheelspin",
                severity: Severity::Check,
                title: format!("Frequent wheelspin: {}", list(&corners)),
                evidence,
                threshold: number("Wheelspin share from", limits.wheelspin_pct, "%"),
                suggestion: "Check whether one side or one axle spins more. One side points at differential preload, one axle at torque split or load on that axle.".into(),
            });
        }
    }

    let axle_pct = |a: usize| {
        slip.lockup.0[a..a + 2]
            .iter()
            .filter_map(|e| e.pedal_pct)
            .sum::<f64>()
    };
    if let (Some(front), true) = (slip.front_lockup_share, braked) {
        for (id, axle, share, locked, advice) in [
            (
                "brakes.front_lockup",
                "front",
                front,
                axle_pct(0),
                "Check brake bias and front load under braking; moving bias rearwards is one thing to try if the car stays stable.",
            ),
            (
                "brakes.rear_lockup",
                "rear",
                1.0 - front,
                axle_pct(2),
                "Check brake bias and rear stability under braking, and whether handbrake use coincides; moving bias forwards is one thing to try.",
            ),
        ] {
            if share >= limits.lockup_axle_share && locked >= limits.lockup_pct {
                out.push(Finding {
                    id,
                    severity: Severity::Important,
                    title: format!("The {axle} wheels lock first under braking"),
                    evidence: vec![
                        number(format!("Share of lockup time on the {axle} axle"), pct(share), "%"),
                        number(format!("{axle} lockup, both wheels, of braking time"), locked, "%"),
                    ],
                    threshold: number("Axle share of lockup from", pct(limits.lockup_axle_share), "%"),
                    suggestion: advice.into(),
                });
            }
        }
    }
}

fn side_difference(t: &PerCorner<TempSummary>) -> [(&'static str, f64); 2] {
    let mean = |i: usize| t.0[i].stats.mean;
    [("front", mean(0) - mean(1)), ("rear", mean(2) - mean(3))]
}

fn brakes(report: &RunReport, limits: &FindingThresholds, out: &mut Vec<Finding>) {
    let Some(temps) = report.brakes.as_ref().ok().and_then(|b| b.temperature_c) else {
        return;
    };
    let (corners, evidence) = matching(
        &temps,
        |t| t.stats.max,
        |v| v >= limits.brake_temp_max_c,
        "Peak brake temperature",
        "C",
    );
    if !corners.is_empty() {
        out.push(Finding {
            id: "brakes.hot",
            severity: Severity::Important,
            title: format!("High brake temperature: {}", list(&corners)),
            evidence,
            threshold: number("Peak temperature from", limits.brake_temp_max_c, "C"),
            suggestion: "Check for fade: compare deceleration for the same pedal early and late in the run, and look at cooling and bias.".into(),
        });
    }
    for (axle, diff) in side_difference(&temps) {
        if diff.abs() >= limits.brake_temp_side_c {
            out.push(Finding {
                id: "brakes.side_temperature",
                severity: Severity::Check,
                title: format!("Uneven {axle} brake temperatures"),
                evidence: vec![number(format!("Mean {axle} left minus right"), diff, "C")],
                threshold: number("Difference of at least", limits.brake_temp_side_c, "C"),
                suggestion: "Check whether the stage turns mostly one way or one wheel locks more, before suspecting the brakes.".into(),
            });
        }
    }
}

fn tyres(report: &RunReport, limits: &FindingThresholds, out: &mut Vec<Finding>) {
    let Ok(t) = &report.tyres else { return };
    let cornered = t
        .cornering_time_s
        .is_some_and(|s| s >= limits.min_evidence_s);
    if let Some(b) = t
        .balance
        .as_ref()
        .filter(|b| cornered && b.mean_deg.abs() >= limits.balance_deg)
    {
        let understeer = b.mean_deg > 0.0;
        let mut evidence = vec![
            number("Mean front minus rear slip angle", b.mean_deg, "deg"),
            number("Understeer share of cornering time", b.understeer_pct, "%"),
            number("Oversteer share of cornering time", b.oversteer_pct, "%"),
        ];
        evidence.extend(b.phases.iter().filter_map(|p| {
            let phase = format!("{:?}", p.phase).to_lowercase();
            Some(number(format!("Balance, {phase}"), p.mean_deg?, "deg"))
        }));
        out.push(Finding {
            id: if understeer { "balance.understeer" } else { "balance.oversteer" },
            severity: if understeer { Severity::Check } else { Severity::Info },
            title: if understeer {
                "The front slides more than the rear in corners"
            } else {
                "The rear slides more than the front in corners"
            }
            .into(),
            evidence,
            threshold: number("Slip-angle difference of at least", limits.balance_deg, "deg"),
            suggestion: if understeer {
                "Check in which phase it is strongest: braking points at entry speed or bias, throttle at the differentials and front load."
            } else {
                "Often deliberate on loose surfaces. Check with the driver whether the car rotates on demand or has to be caught."
            }
            .into(),
        });
    }

    let Some(pressure) = &t.pressure_psi else {
        return;
    };
    for (axle, diff) in side_difference(pressure) {
        if diff.abs() >= limits.pressure_side_psi {
            out.push(Finding {
                id: "tyres.side_pressure",
                severity: Severity::Check,
                title: format!("Uneven {axle} tyre pressures"),
                evidence: vec![number(format!("Mean {axle} left minus right"), diff, "psi")],
                threshold: number("Difference of at least", limits.pressure_side_psi, "psi"),
                suggestion: "Check the cold pressures in the setup, and for a puncture if the difference grows during the run.".into(),
            });
        }
    }
    let (corners, evidence) = matching(
        pressure,
        |p| p.last - p.first,
        |v| v >= limits.pressure_rise_psi,
        "Pressure rise",
        "psi",
    );
    if !corners.is_empty() {
        out.push(Finding {
            id: "tyres.pressure_rise",
            severity: Severity::Check,
            title: format!("Tyre pressure climbs during the run: {}", list(&corners)),
            evidence,
            threshold: number("Rise of at least", limits.pressure_rise_psi, "psi"),
            suggestion: "Check whether the pressure at the end of the stage is still in the intended window; lower cold pressure may suit a long stage.".into(),
        });
    }
}

fn airtime(report: &RunReport, limits: &FindingThresholds, out: &mut Vec<Finding>) {
    let Ok(a) = &report.airtime else { return };
    let hardest = a
        .jumps
        .iter()
        .filter_map(|j| j.landing_peak_n)
        .reduce(f64::max);
    let Some(peak) = hardest.filter(|_| a.mean_total_load_n > 0.0) else {
        return;
    };
    let ratio = peak / a.mean_total_load_n;
    if ratio >= limits.landing_load_ratio {
        out.push(Finding {
            id: "airtime.landing",
            severity: Severity::Check,
            title: "Hard landing after a jump".into(),
            evidence: vec![
                number("Landing load over mean load", ratio, "x"),
                number("Peak total wheel load", peak, "N"),
                number("Jumps", a.jumps.len() as f64, ""),
            ],
            threshold: number("Load ratio from", limits.landing_load_ratio, "x"),
            suggestion: "Check travel at the landing for contact with the bump stops, and take-off speed and attitude.".into(),
        });
    }
}

fn driver(report: &RunReport, limits: &FindingThresholds, out: &mut Vec<Finding>) {
    let Ok(d) = &report.driver else { return };
    if d.moving_s < limits.min_evidence_s {
        return;
    }
    if let Some(share) = d.coasting_pct.filter(|p| *p >= limits.coasting_pct) {
        out.push(Finding {
            id: "driver.coasting",
            severity: Severity::Info,
            title: "Much of the run is spent on neither pedal".into(),
            evidence: vec![number("Coasting share of moving time", share, "%")],
            threshold: number("Coasting from", limits.coasting_pct, "%"),
            suggestion: "Check where it happens. Coasting into corners can mean the driver is waiting for the car to turn.".into(),
        });
    }
    if let Some(share) = d.overlap_pct.filter(|p| *p >= limits.overlap_pct) {
        out.push(Finding {
            id: "driver.overlap",
            severity: Severity::Info,
            title: "Throttle and brake often overlap".into(),
            evidence: vec![number("Both pedals, share of moving time", share, "%")],
            threshold: number("Overlap from", limits.overlap_pct, "%"),
            suggestion: "Normal for left-foot braking. If it is not intended, check pedal calibration; either way it adds brake heat.".into(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{from_fn, session, times, wheels};
    use crate::TimeRange;

    fn ids(channels: Vec<sde_core::Channel>, config: &AnalysisConfig) -> Vec<&'static str> {
        let s = session(channels);
        let r = RunReport::build(&s, TimeRange::whole(&s), config).unwrap();
        r.findings.iter().map(|f| f.id).collect()
    }

    /// 20 s at speed, braking for the first 5 s with the fronts locked for 1.
    fn locking() -> Vec<sde_core::Channel> {
        let t = times(20.0);
        let mut c = vec![
            from_fn("speed_kmh", "km/h", &t, |_| 90.0),
            from_fn("brake", "", &t, |s| f64::from(s < 5.0)),
            from_fn("gas", "", &t, |s| f64::from(s >= 5.0)),
        ];
        c.extend(wheels("slip_ratio", "", &t, |c, s| {
            if c.is_front() && s < 1.0 {
                -1.0
            } else {
                -0.01
            }
        }));
        c.extend(wheels("brake_temp", "C", &t, |c, s| {
            20.0 + s * if c.is_front() { 32.0 } else { 10.0 }
        }));
        c
    }

    #[test]
    fn findings_carry_evidence_and_the_threshold_used() {
        let s = session(locking());
        let r = RunReport::build(&s, TimeRange::whole(&s), &AnalysisConfig::default()).unwrap();
        let ids: Vec<_> = r.findings.iter().map(|f| f.id).collect();
        assert_eq!(ids, ["brakes.front_lockup", "brakes.hot"]);
        let lock = &r.findings[0];
        assert_eq!(lock.evidence[0].value, 100.0);
        assert!((lock.evidence[1].value - 40.0).abs() < 0.5, "{lock:?}");
        assert!((lock.threshold.value - 70.0).abs() < 1e-9);
    }

    #[test]
    fn thresholds_are_configurable_and_absent_data_is_silent() {
        let mut config = AnalysisConfig::default();
        config.findings.brake_temp_max_c = 900.0;
        config.findings.min_evidence_s = 10.0;
        assert!(ids(locking(), &config).is_empty());
        let t = times(20.0);
        let only_speed = vec![from_fn("speed_kmh", "km/h", &t, |_| 90.0)];
        assert!(ids(only_speed, &AnalysisConfig::default()).is_empty());
    }

    #[test]
    fn sparse_data_yields_only_the_warning_about_itself() {
        let sparse = locking()
            .into_iter()
            .map(|mut c| {
                let keep = |v: &[f64]| v.iter().copied().step_by(200).collect::<Vec<_>>();
                c.timecodes = keep(&c.timecodes);
                c.values = keep(&c.values);
                c
            })
            .collect();
        assert_eq!(ids(sparse, &AnalysisConfig::default()), ["data.sparse"]);
    }
}
