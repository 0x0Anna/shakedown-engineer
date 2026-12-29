//! Checks against a real AC Rally capture. One row per ~5 s, so the shape is
//! coarse; what matters here is orientation and that nothing falls apart.

use std::path::Path;

use sde_core::Session;
use sde_gis::{detect_corners, to_geojson, CornerOptions, PositionSource, TrackPath, Viewport};

fn fixture() -> Session {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../sde-formats/acr/tests/fixtures/acr_0_7_sweden_rally2_excerpt.csv");
    Session::load(&path).expect("the real export excerpt should load")
}

#[test]
fn the_axis_mapping_is_not_mirrored() {
    let s = fixture();
    // Map coordinates: x = game Z, y = game X.
    let at = |name: &str, i: usize| {
        let axis = |a: &str| s.channels[&format!("tyre_contact_point_{name}_{a}")].values[i];
        (axis("z"), axis("x"))
    };
    let heading = &s.channels["heading"].values;
    for (i, h) in heading.iter().enumerate() {
        let (fl, fr, rl) = (at("FL", i), at("FR", i), at("RL", i));
        let forward = (fl.0 - rl.0, fl.1 - rl.1);
        let right = (fr.0 - fl.0, fr.1 - fl.1);
        // Seen from above with y up, right is clockwise from forward.
        assert!(forward.0 * right.1 - forward.1 * right.0 < 0.0, "row {i}");
        // `heading` is the map direction, clockwise.
        let error = forward.1.atan2(forward.0) + h;
        assert!(error.cos() > 0.99, "row {i}: off by {error}");
    }
}

#[test]
fn the_stage_maps_as_one_line_of_plausible_length() {
    let s = fixture();
    let path = TrackPath::from_session(&s, s.default_range()).unwrap();
    assert_eq!(path.source, PositionSource::World);
    assert_eq!(path.segments.len(), 1);
    assert!((2_500.0..3_500.0).contains(&path.length_m()));
    let view = Viewport::fit(path.bounds(), 800.0, 600.0, 20.0);
    for (x, y) in path.project(&view, 0.5).concat() {
        assert!((19.9..780.1).contains(&x) && (19.9..580.1).contains(&y));
    }
    let corners = detect_corners(&path, CornerOptions::default());
    assert!(to_geojson(&path, &corners, "Sweden").contains("LineString"));
}
