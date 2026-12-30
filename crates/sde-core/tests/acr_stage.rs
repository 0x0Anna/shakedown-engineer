//! Distance, stage detection and comparison on a real AC Rally capture.
//!
//! The fixture is one row per ~5 s, so these are sanity checks on shape, not
//! accuracy tests.

use std::path::{Path, PathBuf};

use sde_core::compare::{compare, compare_sectors, Run, Sectors};
use sde_core::{RunEnd, Session};

fn fixture() -> Session {
    let path: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../sde-formats/acr/tests/fixtures/acr_0_7_sweden_rally2_excerpt.csv");
    Session::load(&path).expect("the real export excerpt should load")
}

#[test]
fn an_export_without_distance_gets_a_derived_one() {
    let s = fixture();
    assert!(s.distance_is_derived());
    let d = s.distance_channel().unwrap();
    assert!(d.values.windows(2).all(|w| w[1] >= w[0]));
    // Straight-line hops between the sampled positions sum to about 3.0 km.
    let total = *d.values.last().unwrap();
    assert!((2_700.0..3_600.0).contains(&total), "{total} m");
}

#[test]
fn the_stage_window_skips_the_wait_and_keeps_the_mid_stage_stop() {
    let s = fixture();
    let w = s.stage_window().expect("the car drives a stage");
    assert!((w.start_ms - 109_103.874).abs() < 1.0, "{}", w.start_ms);
    assert!((w.end_ms - 242_861.435).abs() < 1.0, "{}", w.end_ms);
    assert_eq!(w.end, RunEnd::Stopped);
    // The impact at about 129 s.
    assert_eq!(w.stops.len(), 1);
    // The whole recording is still the session's lap.
    assert_eq!(s.laps.len(), 1);
    assert!(s.laps[0].start_time < 1.0 && s.laps[0].end_time > 262_000.0);
}

#[test]
fn a_run_compared_with_itself_has_no_delta() {
    let s = fixture();
    let run = Run::new(&s, s.default_range()).unwrap();
    let c = compare(&run, &run, 10.0);
    assert!(c.delta_ms.iter().all(|&d| d == 0.0));
    let sectors = compare_sectors(&[run.clone(), run], &Sectors::Equal(4)).unwrap();
    assert!(c.reference_basis.derived && sectors.runs[0].basis.derived);
    let total = sectors.runs[0].total_ms;
    assert!((sectors.theoretical_best_ms - total).abs() < 1e-6);
}
