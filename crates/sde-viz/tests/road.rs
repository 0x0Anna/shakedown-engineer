//! The road from telemetry, on synthetic drives over known planes: ground
//! that rises `east` per metre of map x and `north` per metre of map y.

use std::collections::HashMap;

use sde_analysis::AnalysisConfig;
use sde_core::{Channel, KeyChannelMap, Session};
use sde_viz::{HeightOf, Replay, Road, Station, STATION_SPACING_M};

const SPEED: f64 = 10.0;
/// 20 s at 100 Hz: 200 m.
const SAMPLES: u32 = 2001;
const WHEELS: [(&str, f64, f64); 4] = [
    ("FL", 1.25, 0.75),
    ("FR", 1.25, -0.75),
    ("RL", -1.25, 0.75),
    ("RR", -1.25, -0.75),
];

fn channel(name: &str, units: &str, f: impl Fn(f64) -> f64) -> Channel {
    let timecodes: Vec<f64> = (0..SAMPLES).map(|i| f64::from(i) * 10.0).collect();
    Channel {
        name: name.into(),
        units: units.into(),
        dec_pts: 3,
        interpolate: true,
        values: timecodes.iter().map(|t| f(t / 1000.0)).collect(),
        timecodes,
    }
}

fn session(channels: Vec<Channel>) -> Session {
    Session {
        channels: channels.into_iter().map(|c| (c.name.clone(), c)).collect(),
        laps: Vec::new(),
        metadata: HashMap::new(),
        key_channel_map: KeyChannelMap {
            speed: Some("speed_kmh".into()),
            ..KeyChannelMap::default()
        },
        file_name: "test".into(),
        time_penalties: Vec::new(),
    }
}

/// An AC Rally drive: `centre` is where the car is at a time in seconds, `yaw`
/// where it points (radians from map x, to the left), and `height` the ground.
fn drive(
    centre: impl Fn(f64) -> (f64, f64) + Copy,
    yaw: impl Fn(f64) -> f64 + Copy,
    height: impl Fn(f64, f64) -> f64 + Copy,
) -> Session {
    let mut channels = vec![
        channel("speed_kmh", "km/h", |_| SPEED * 3.6),
        // AC Rally's heading is clockwise.
        channel("heading", "rad", move |s| -yaw(s)),
    ];
    for (name, ahead, left) in WHEELS {
        let at = move |s: f64| {
            let ((x, y), (sin, cos)) = (centre(s), yaw(s).sin_cos());
            (x + ahead * cos - left * sin, y + ahead * sin + left * cos)
        };
        let axis = |axis: &str| format!("tyre_contact_point_{name}_{axis}");
        // Map x is game Z and map y is game X; height is game Y.
        channels.push(channel(&axis("z"), "m", move |s| at(s).0));
        channels.push(channel(&axis("x"), "m", move |s| at(s).1));
        channels.push(channel(&axis("y"), "m", move |s| height(at(s).0, at(s).1)));
    }
    session(channels)
}

fn plane(east: f64, north: f64) -> impl Fn(f64, f64) -> f64 + Copy {
    move |x, y| 100.0 + east * x + north * y
}

fn east(s: f64) -> (f64, f64) {
    (SPEED * s, 0.0)
}

fn road(s: &Session) -> (Replay, Road) {
    let replay = Replay::new(s, &[(0.0, 20_000.0)], &AnalysisConfig::default());
    let road = Road::new(s, &replay, 0, STATION_SPACING_M).unwrap();
    (replay, road)
}

fn stations(road: &Road) -> impl Iterator<Item = &Station> {
    road.pieces.iter().flatten()
}

fn close(a: f64, b: f64, within: f64) -> bool {
    (a - b).abs() < within
}

fn degrees(rise_over_run: f64) -> f64 {
    rise_over_run.atan().to_degrees()
}

#[test]
fn a_hill_has_its_slope_height_and_climb() {
    let (_, road) = road(&drive(east, |_| 0.0, plane(0.1, 0.0)));
    assert_eq!(road.height_of, HeightOf::Ground);
    assert_eq!(road.pieces.len(), 1);
    assert_eq!(road.pieces[0].len(), 201);
    for s in stations(&road) {
        assert!(close(s.slope_deg, degrees(0.1), 1e-6), "{s:?}");
        assert!(close(s.bank_deg, 0.0, 1e-6));
        assert!(close(s.height_m, 100.0 + 0.1 * s.x, 1e-6));
        // Left of a car going east is north. As wide as the contact points.
        assert!(close(s.left[1], 0.75, 0.005) && close(s.right[1], -0.75, 0.005));
        assert!(close(s.left[2], s.height_m, 1e-9));
    }

    let profile = road.profile();
    let (low, high) = profile.height_range_m.unwrap();
    assert!(close(low, 100.0, 1e-6) && close(high, 120.0, 1e-6));
    // Counted in steps, so the last part of one may be left over.
    assert!(profile.climb_m > 19.4 && profile.climb_m <= 20.0 + 1e-6);
    assert!(profile.descent_m.abs() < 1e-12);
    let line = profile.path_commands(400.0, 100.0);
    assert!(line.starts_with("M 0") && line.matches('M').count() == 1);
    // Halfway along and halfway up.
    let (x, y) = profile.point_at(100.0, 400.0, 100.0).unwrap();
    assert!(close(x, 200.0, 0.1) && close(y, 50.0, 0.1), "{x} {y}");
    let start = profile.point_at(0.0, 400.0, 100.0).unwrap();
    assert!(close(start.0, 0.0, 1e-9) && close(start.1, 100.0, 0.1));
    assert_eq!(profile.point_at(1000.0, 400.0, 100.0), None);
    assert_eq!(profile.point_at(f64::NAN, 400.0, 100.0), None);
}

#[test]
fn a_banked_bend_is_higher_on_the_outside() {
    // Turning left at 50 m radius on a cone that rises outwards.
    let round = |s: f64| {
        let a = SPEED * s / 50.0;
        (50.0 * a.sin(), 50.0 * (1.0 - a.cos()))
    };
    let cone = |x: f64, y: f64| 100.0 + 0.08 * x.hypot(y - 50.0);
    let (_, road) = road(&drive(round, |s| SPEED * s / 50.0, cone));
    assert_eq!(road.pieces.len(), 1);
    for s in stations(&road) {
        // The outside is on the right.
        assert!(close(s.bank_deg, -degrees(0.08), 0.1), "{s:?}");
        assert!(close(s.slope_deg, 0.0, 0.1), "{s:?}");
        assert!(s.right[2] > s.height_m && s.left[2] < s.height_m);
        let outward = |p: [f64; 3]| p[0].hypot(p[1] - 50.0);
        assert!(outward(s.right) > outward(s.left));
    }
}

#[test]
fn a_slide_does_not_turn_the_ground() {
    let (east_rise, north_rise) = (0.1, 0.06);
    // Going east while pointing 40 degrees to either side of it.
    for yaw in [40.0_f64.to_radians(), -40.0_f64.to_radians()] {
        let s = drive(east, move |s| yaw + 1e-9 * s, plane(east_rise, north_rise));
        let (replay, road) = road(&s);
        // The ground as the car points is something else.
        let as_pointed = replay.pose(0, 5000.0).ground.unwrap();
        assert!(!close(as_pointed.slope_deg, degrees(east_rise), 0.5));
        assert_eq!(road.pieces.len(), 1);
        for s in stations(&road) {
            assert!(close(s.slope_deg, degrees(east_rise), 1e-6), "{s:?}");
            assert!(close(s.bank_deg, degrees(north_rise), 1e-6), "{s:?}");
            assert!(close(s.left[2], s.height_m + north_rise * s.left[1], 1e-6));
        }
    }
}

#[test]
fn a_reset_leaves_a_gap() {
    let jumping = |s: f64| (SPEED * s + if s >= 10.0 { 500.0 } else { 0.0 }, 0.0);
    let (_, road) = road(&drive(jumping, |_| 0.0, plane(0.02, 0.0)));
    assert_eq!(road.pieces.len(), 2);
    let (before, after) = (&road.pieces[0], &road.pieces[1]);
    assert!(before.iter().all(|s| s.x < 100.0) && after.iter().all(|s| s.x >= 600.0));
    // A teleport adds no distance, and no climb either.
    let profile = road.profile();
    assert!(profile.climb_m < 0.02 * 200.0);
    let line = profile.path_commands(400.0, 100.0);
    assert_eq!(line.matches('M').count(), 2);
}

#[test]
fn missing_ground_leaves_a_gap() {
    let mut s = drive(east, |_| 0.0, plane(0.1, 0.0));
    for axis in ["x", "y", "z"] {
        let name = format!("tyre_contact_point_RR_{axis}");
        let c = s.channels.get_mut(&name).unwrap();
        for (t, v) in c.timecodes.iter().zip(&mut c.values) {
            if (8000.0..12_000.0).contains(t) {
                *v = 0.0;
            }
        }
    }
    let (_, road) = road(&s);
    assert_eq!(road.pieces.len(), 2);
    assert!(road.pieces[0].iter().all(|s| s.time_ms < 8000.0));
    assert!(road.pieces[1].iter().all(|s| s.time_ms >= 12_000.0));
    // Next to the gap the path is the middle of three wheels, a little off.
    assert!(stations(&road).all(|s| close(s.height_m, 100.0 + 0.1 * s.x, 0.06)));
    let profile = road.profile();
    assert_eq!(profile.point_at(100.0, 400.0, 100.0), None);
    assert!(profile.climb_m < 17.0, "the gap is not counted");
}

#[test]
fn an_ld_export_gives_the_height_of_the_ground_not_of_the_car() {
    let mut s = drive(east, |_| 0.0, plane(0.1, 0.0));
    for (wheel, ..) in WHEELS {
        for axis in ["x", "y", "z"] {
            let from = format!("tyre_contact_point_{wheel}_{axis}");
            let mut c = s.channels.remove(&from).unwrap();
            c.name = format!("tyre_contact_{axis}_{}", wheel.to_lowercase());
            s.channels.insert(c.name.clone(), c);
        }
    }
    for c in [
        channel("car_pos_x", "m", |_| 0.0),
        channel("car_pos_y", "m", |s| 100.6 + s),
        channel("car_pos_z", "m", |s| SPEED * s),
    ] {
        s.channels.insert(c.name.clone(), c);
    }
    let (replay, road) = road(&s);
    // The path is on the ground as well.
    let start = replay.path(0).unwrap().points[0].elevation_m.unwrap();
    assert!(close(start, 100.0, 1e-6), "{start}");
    assert_eq!(road.height_of, HeightOf::Ground);
    assert!(stations(&road).all(|s| close(s.height_m, 100.0 + 0.1 * s.x, 1e-6)));
}

#[test]
fn rbr_gives_the_height_of_the_car() {
    // Going east, nose 5 degrees up, on a level strut length.
    let mut channels = vec![
        channel("speed_kmh", "km/h", |_| SPEED * 3.6),
        channel("position.x", "", |s| SPEED * s),
        channel("position.y", "", |_| 0.0),
        channel("position.z", "", |s| {
            100.4 + SPEED * s * 5f64.to_radians().tan()
        }),
        // Clockwise from the car's rearward axis.
        channel("yaw", "", |s| std::f64::consts::PI + 1e-9 * s),
        channel("roll", "", |s| 1e-9 * s),
        channel("pitch", "", |s| 5f64.to_radians() + 1e-9 * s),
    ];
    for wheel in ["LF", "RF", "LB", "RB"] {
        let name = format!("{wheel}.deflection");
        channels.push(channel(&name, "", |_| 0.09));
    }
    let (_, road) = road(&session(channels));
    assert_eq!(road.height_of, HeightOf::Car);
    assert_eq!(road.profile().height_of, HeightOf::Car);
    assert_eq!(road.pieces.len(), 1);
    for s in stations(&road) {
        assert!(close(s.slope_deg, 5.0, 1e-3), "{s:?}");
        assert!(close(
            s.height_m,
            100.4 + s.x * 5f64.to_radians().tan(),
            1e-6
        ));
    }
}

#[test]
fn a_flat_stage_stays_flat_and_noise_is_not_climbing() {
    let bumpy = |x: f64, _: f64| 100.0 + 0.2 * (x * 0.9).sin();
    let (_, road) = road(&drive(east, |_| 0.0, bumpy));
    let profile = road.profile();
    assert!(profile.climb_m.abs() < 1e-12 && profile.descent_m.abs() < 1e-12);
    for d in [0.0, 37.0, 120.5] {
        let (_, y) = profile.point_at(d, 400.0, 100.0).unwrap();
        assert!(close(y, 50.0, 2.5), "{y}");
    }
    let level = drive(east, |_| 0.0, |_, _| 100.0);
    let (_, road) = self::road(&level);
    let (_, y) = road.profile().point_at(50.0, 400.0, 100.0).unwrap();
    assert!(close(y, 50.0, 1e-9));
}

#[test]
fn a_very_long_drive_is_spaced_wider_and_odd_spacings_are_not_used() {
    let fast = |s: f64| (10_000.0 * s, 0.0);
    let mut s = drive(fast, |_| 0.0, plane(0.0, 0.0));
    let speed = channel("speed_kmh", "km/h", |_| 36_000.0);
    s.channels.insert(speed.name.clone(), speed);
    let (replay, long) = road(&s);
    assert!(long.spacing_m >= 4.0 && stations(&long).count() <= 50_001);
    assert!(Road::new(&s, &replay, 3, 1.0).is_err(), "no such range");

    let s = drive(east, |_| 0.0, plane(0.0, 0.0));
    let (replay, _) = road(&s);
    for spacing in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        let road = Road::new(&s, &replay, 0, spacing).unwrap();
        assert!(close(road.spacing_m, STATION_SPACING_M, 1e-12));
    }
}

#[test]
fn without_ground_there_is_no_road() {
    let mut s = drive(east, |_| 0.0, plane(0.1, 0.0));
    s.channels
        .retain(|name, _| !name.starts_with("tyre_contact_point_RR"));
    let (_, road) = road(&s);
    assert!(road.pieces.is_empty());
    let profile = road.profile();
    assert_eq!(profile.height_range_m, None);
    assert!(profile.path_commands(400.0, 100.0).is_empty());
    assert_eq!(profile.point_at(1.0, 400.0, 100.0), None);
}

/// A real drive: `sde-acr`'s excerpt, one row per 5 s. Too sparse to say
/// anything about the road between rows, but its stations must agree with the
/// ground at the rows and stay within the recorded heights.
#[test]
fn a_real_drive_has_a_road() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../sde-formats/acr/tests/fixtures/acr_0_7_sweden_rally2_excerpt.csv");
    let s = Session::load(&path).unwrap();
    let replay = Replay::new(&s, &[s.default_range()], &AnalysisConfig::default());
    let road = Road::new(&s, &replay, 0, STATION_SPACING_M).unwrap();
    assert_eq!(road.height_of, HeightOf::Ground);
    let wheel = |w: &str| &s.channels[&format!("tyre_contact_point_{w}_y")].values;
    let heights: Vec<f64> = ["FL", "FR", "RL", "RR"]
        .into_iter()
        .flat_map(wheel)
        .copied()
        .filter(|h| *h != 0.0)
        .collect();
    let low = heights.iter().copied().fold(f64::INFINITY, f64::min);
    let high = heights.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    assert!(stations(&road).count() > 100);
    let car = replay.geometry();
    let track_m = f64::midpoint(car.front_track_mm, car.rear_track_mm) / 1000.0;
    assert!(close(track_m, 1.61, 0.02), "{track_m}");
    for s in stations(&road) {
        assert!((low..=high).contains(&s.height_m), "{s:?}");
        assert!(s.slope_deg.abs() < 20.0 && s.bank_deg.abs() < 20.0);
        let width = (s.left[0] - s.right[0]).hypot(s.left[1] - s.right[1]);
        assert!(close(width, track_m, 1e-9));
    }
}
