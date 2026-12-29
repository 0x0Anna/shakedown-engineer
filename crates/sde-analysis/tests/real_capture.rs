//! The whole pipeline on a real AC Rally 0.7 export.
//!
//! The fixture is `sde-acr`'s 60-row excerpt: 20 consecutive rows at the
//! start, then about one every 5 s. That is enough to check channel names,
//! units and signs against a real file, and too sparse for anything that
//! needs consecutive samples, which must say so instead of guessing.

use std::path::Path;

use sde_analysis::{
    compare, derived_channels, AnalysisConfig, AnalysisError, ChannelOverrides, Resolver, Role,
    RunReport, TimeRange, Unit, WheelQuantity,
};
use sde_core::Session;

fn session() -> Session {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../sde-formats/acr/tests/fixtures/acr_0_7_sweden_rally2_excerpt.csv");
    Session::load_acr(&path).expect("the real export excerpt should load")
}

fn report(session: &Session) -> RunReport {
    RunReport::build(
        session,
        TimeRange::whole(session),
        &AnalysisConfig::default(),
    )
    .unwrap()
}

#[test]
fn old_unit_labels_are_corrected() {
    let s = session();
    let overrides = ChannelOverrides::new();
    let r = Resolver::new(&s, &overrides);
    // Labelled mm, C and deg; really metres, Kelvin and radians.
    for (quantity, unit, low, high) in [
        (
            WheelQuantity::SuspensionTravel,
            Unit::Millimetres,
            60.0,
            260.0,
        ),
        (WheelQuantity::BrakeTemp, Unit::Celsius, -9.0, 100.0),
        (WheelQuantity::SlipAngle, Unit::Degrees, -90.0, 90.0),
        (WheelQuantity::TyrePressure, Unit::Psi, 25.0, 35.0),
    ] {
        for (corner, signal) in r.corners(quantity).unwrap().iter() {
            assert_eq!(signal.unit, unit);
            for v in &signal.values {
                assert!((low..high).contains(v), "{quantity:?} {corner:?}: {v}");
            }
        }
    }
    assert!(report(&s)
        .unit_notes
        .iter()
        .any(|n| n.starts_with("suspension_travel_FL")));
}

#[test]
fn braking_is_deceleration_and_loads_the_front() {
    let brakes = report(&session()).brakes.unwrap();
    assert!(brakes.mean_decel_g.unwrap() > 0.2, "{brakes:?}");
    assert!(brakes.decel_per_pedal_g.unwrap() > 0.3);
    let force = brakes.front_force_share.unwrap();
    assert!((0.5..0.8).contains(&force), "front force share {force}");
    let bias = brakes.brake_bias.unwrap();
    assert!(bias.min >= 0.5 && bias.max <= 0.54);
}

#[test]
fn unfilled_channels_are_no_data_rather_than_zero_events() {
    let r = report(&session());
    assert!(matches!(
        r.tc,
        Err(AnalysisError::NoData {
            role: Role::TcActive,
            ..
        })
    ));
    assert!(r.to_markdown().contains("Traction control: "));
}

#[test]
fn a_sparse_file_refuses_event_analysis_and_draws_no_conclusions() {
    let s = session();
    let r = report(&s);
    for error in [
        r.dampers.as_ref().err(),
        r.abs.as_ref().err(),
        r.wheel_slip.as_ref().err(),
        r.airtime.as_ref().err(),
    ] {
        assert!(
            matches!(error, Some(AnalysisError::TooSparse { .. })),
            "{error:?}"
        );
    }
    let ids: Vec<_> = r.findings.iter().map(|f| f.id).collect();
    assert_eq!(ids, ["data.sparse"]);
    // Attitude does not depend on consecutive samples.
    assert_eq!(
        derived_channels(&s, TimeRange::whole(&s), &AnalysisConfig::default()).len(),
        4
    );
}

#[test]
fn summary_numbers_are_plausible() {
    let r = report(&session());
    let d = r.driver.as_ref().unwrap();
    assert!((d.max_speed_kmh.unwrap() - 144.4473).abs() < 1e-3);
    let gears: Vec<_> = d.gears.iter().flatten().map(|g| g.label.as_str()).collect();
    assert_eq!(gears, ["1", "2", "3", "4"]);
    let a = r.attitude.as_ref().unwrap();
    assert!(a.roll_deg.max < 6.0 && a.roll_deg.min > -6.0, "{a:?}");
    let t = r.tyres.as_ref().unwrap();
    assert!(t.temperature.as_ref().unwrap().follows_ambient);
    assert!((0.4..0.65).contains(&t.loads.as_ref().unwrap().front_share));
    // Lateral g and body roll agree in sign, as do pitch and braking.
    assert!(a.roll_gradient_deg_per_g.unwrap() > 0.5);
}

#[test]
fn exports_and_comparison_cover_every_metric() {
    let r = report(&session());
    let metrics = r.metrics();
    assert_eq!(r.to_csv().lines().count(), metrics.len() + 1);
    assert!(r.to_markdown().contains("| Top speed | 144 km/h |"));
    let c = compare(&r, &r);
    assert_eq!(c.metrics.len(), metrics.len());
    assert!(c.metrics.iter().all(|m| m.delta() == Some(0.0)));
    assert!(c.cautions.is_empty());
}

/// Damages one channel's timecodes and values.
type Damage = fn(&mut Vec<f64>, &mut Vec<f64>);

/// Hostile input: every channel the crate knows, damaged in several ways.
#[test]
fn damaged_channels_never_panic() {
    let damage: [Damage; 6] = [
        |t, v| {
            t.clear();
            v.clear();
        },
        |t, v| {
            t.truncate(1);
            v.truncate(1);
        },
        |_, v| v.truncate(7),
        |t, _| t.reverse(),
        |_, v| v.iter_mut().step_by(3).for_each(|v| *v = f64::NAN),
        |t, v| {
            t.iter_mut().step_by(4).for_each(|t| *t = f64::NAN);
            v.iter_mut().for_each(|v| *v = f64::INFINITY);
        },
    ];
    for (i, harm) in damage.iter().enumerate() {
        for only_some in [false, true] {
            let mut s = session();
            let mut names: Vec<_> = s.channels.keys().cloned().collect();
            names.sort();
            for name in names.iter().step_by(if only_some { 2 } else { 1 }) {
                let c = s.channels.get_mut(name).unwrap();
                harm(&mut c.timecodes, &mut c.values);
            }
            for range in [
                TimeRange::new(f64::NEG_INFINITY, f64::INFINITY),
                TimeRange::new(0.0, 20.0),
                TimeRange::new(1e9, 2e9),
            ] {
                let mut config = AnalysisConfig::default();
                for max_gap_ms in [100.0, 1e5] {
                    config.max_gap_ms = max_gap_ms;
                    let r = RunReport::build(&s, range, &config)
                        .unwrap_or_else(|e| panic!("damage {i}: {e}"));
                    let _ = (r.to_markdown(), r.to_csv(), r.events_to_csv());
                    let _ = derived_channels(&s, range, &config);
                }
            }
        }
    }
}
