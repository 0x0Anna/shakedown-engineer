//! Signs and gaps, on a synthetic AC Rally style run: 2 s standing, then a
//! left-hand circle with the car leaning right, nose down and steering left.

use std::collections::HashMap;
use std::f64::consts::{FRAC_PI_2, PI, TAU};

use sde_analysis::{AnalysisConfig, BaselineSource, Unit};
use sde_core::{Channel, KeyChannelMap, Session};
use sde_gis::Viewport;
use sde_viz::draw::{self, Part};
use sde_viz::{Replay, YawSource};

const RADIUS: f64 = 50.0;
const LAP_S: f64 = 20.0;

fn channel(name: &str, units: &str, f: impl Fn(f64) -> f64) -> Channel {
    let timecodes: Vec<f64> = (0..2200).map(|i| f64::from(i) * 10.0).collect();
    Channel {
        name: name.into(),
        units: units.into(),
        dec_pts: 3,
        interpolate: true,
        values: timecodes.iter().map(|t| f(t / 1000.0)).collect(),
        timecodes,
    }
}

/// Angle driven around the circle.
fn angle(s: f64) -> f64 {
    TAU * (s - 2.0).max(0.0) / LAP_S
}

fn run() -> Session {
    let moving = |s: f64| f64::from(u8::from(s > 2.0));
    let speed = TAU * RADIUS / LAP_S * 3.6;
    let mut channels = vec![
        // Map x is game Z and map y is game X.
        channel("tyre_contact_point_FL_z", "m", |s| RADIUS * angle(s).sin()),
        channel("tyre_contact_point_FL_x", "m", |s| {
            RADIUS * (1.0 - angle(s).cos())
        }),
        channel("tyre_contact_point_FL_y", "m", |_| 100.0),
        channel("speed_kmh", "km/h", move |s| speed * moving(s)),
        channel("steer_angle", "deg", move |s| -0.5 * moving(s)),
        // Clockwise, and wrapped the way the game does it.
        channel("heading", "rad", |s| (-angle(s) + PI).rem_euclid(TAU) - PI),
    ];
    for (name, change) in [("FL", 10.0), ("FR", 50.0), ("RL", -30.0), ("RR", 10.0)] {
        let travel = channel(&format!("suspension_travel_{name}"), "mm", move |s| {
            150.0 + change * moving(s)
        });
        channels.push(travel);
    }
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

fn replay(session: &Session) -> Replay {
    Replay::new(session, &[(0.0, 22_000.0)], &AnalysisConfig::default())
}

fn points(commands: &str) -> Vec<(f64, f64)> {
    let numbers: Vec<f64> = commands
        .split_whitespace()
        .filter_map(|w| w.parse().ok())
        .collect();
    numbers.chunks(2).map(|p| (p[0], p[1])).collect()
}

fn part(drawing: &draw::Drawing, part: Part) -> Vec<(f64, f64)> {
    points(
        &drawing
            .shapes
            .iter()
            .find(|s| s.part == part)
            .unwrap()
            .commands,
    )
}

#[test]
fn a_quarter_of_the_way_round() {
    let r = replay(&run());
    let pose = r.pose(0, 7000.0);
    let at = pose.position.unwrap();
    assert!(
        (at.x - RADIUS).abs() < 0.1 && (at.y - RADIUS).abs() < 0.1,
        "{at:?}"
    );
    let yaw = pose.yaw.unwrap();
    assert_eq!(yaw.source, YawSource::Heading);
    assert!((yaw.rad - FRAC_PI_2).abs() < 0.01, "{yaw:?}");

    let steering = pose.steering.unwrap();
    assert_eq!((steering.value, steering.unit), (-0.5, Unit::Ratio));
    assert_eq!(steering.to_right, Some(-0.5));

    assert_eq!(r.baseline(), Ok(BaselineSource::Standstill));
    let travel = pose.travel.unwrap();
    assert_eq!(travel.recorded_mm.0, [160.0, 200.0, 120.0, 160.0]);
    assert_eq!(travel.change_mm.0, [10.0, 50.0, -30.0, 10.0]);
    assert_eq!(r.peak_travel_change_mm(), Some(50.0));
    let body = pose.body.unwrap();
    let expected = 40f64.atan2(1550.0).to_degrees();
    assert!(
        (body.roll_deg - expected).abs() < 1e-9,
        "leans right in a left turn"
    );
    let expected = -40f64.atan2(2550.0).to_degrees();
    assert!((body.pitch_deg - expected).abs() < 1e-9, "nose down");
}

#[test]
fn drawings_lean_dive_and_steer_the_right_way() {
    let r = replay(&run());
    let pose = r.pose(0, 7000.0);
    let g = r.geometry();

    // Behind the car: right side lower. `y` grows downwards.
    let legs = part(&draw::rear(&pose, g).unwrap(), Part::SuspensionLeg);
    let (left_top, right_top) = (legs[1], legs[3]);
    assert!(left_top.0 < right_top.0);
    assert!((right_top.1 - left_top.1 - 40.0 * draw::EXAGGERATION).abs() < 0.1);

    // From the side: rear wheel on the left, nose lower.
    let legs = part(&draw::side(&pose, g).unwrap(), Part::SuspensionLeg);
    assert!((legs[3].1 - legs[1].1 - 40.0 * draw::EXAGGERATION).abs() < 0.1);

    // From above: steering left moves the front of the wheel left.
    let top = draw::top(&pose, g, r.peak_travel_change_mm());
    let wheel = part(&top, Part::Wheel);
    let (leading, trailing) = (wheel[0].0 + wheel[1].0, wheel[2].0 + wheel[3].0);
    assert!(leading < trailing, "{wheel:?}");
    // The front right bar is full, upwards.
    let bars = part(&top, Part::Travel);
    assert!(bars[5].1 - bars[7].1 > 0.0);

    for drawing in [
        top,
        draw::side(&pose, g).unwrap(),
        draw::rear(&pose, g).unwrap(),
    ] {
        for shape in &drawing.shapes {
            for (x, y) in points(&shape.commands) {
                assert!((0.0..=drawing.width).contains(&x), "{:?} x {x}", shape.part);
                assert!(
                    (0.0..=drawing.height).contains(&y),
                    "{:?} y {y}",
                    shape.part
                );
            }
        }
    }
}

#[test]
fn the_marker_points_up_the_screen_when_the_car_heads_up_the_map() {
    let r = replay(&run());
    let view = Viewport::fit(r.path(0).unwrap().bounds(), 200.0, 200.0, 10.0);
    let tip = |t| points(&draw::marker(&r.pose(0, t), &view, 20.0).unwrap())[0];
    let centre = |t| {
        let p = r.pose(0, t).position.unwrap();
        view.to_screen(p.x, p.y)
    };
    // Heading up at a quarter, left at the half.
    assert!((tip(7000.0).1 - (centre(7000.0).1 - 10.0)).abs() < 0.2);
    assert!((tip(12_000.0).0 - (centre(12_000.0).0 - 10.0)).abs() < 0.2);
}

#[test]
fn missing_channels_leave_only_their_own_part_empty() {
    let mut s = run();
    s.channels.remove("heading");
    s.channels.remove("suspension_travel_RR");
    let r = replay(&s);
    let pose = r.pose(0, 7000.0);
    let yaw = pose.yaw.unwrap();
    assert_eq!(yaw.source, YawSource::DirectionOfTravel);
    assert!((yaw.rad - FRAC_PI_2).abs() < 0.05, "{yaw:?}");
    assert!(pose.travel.is_none() && pose.body.is_none());
    assert!(r.baseline().is_err());
    assert!(draw::side(&pose, r.geometry()).is_none());
    assert!(pose.steering.is_some());

    let nowhere = r.pose(0, 60_000.0);
    assert!(nowhere.position.is_none() && nowhere.steering.is_none());
    assert!(r.pose(5, 7000.0).position.is_none(), "no such range");
}

#[test]
fn steering_sign_is_read_from_the_bends_when_undocumented() {
    let steering = |factor: f64| {
        let mut s = run();
        s.channels.remove("steer_angle");
        // Varying lock, in degrees, on a constant left-hander.
        let wheel = channel("SteeringWheelAngle", "deg", move |s| {
            if s > 2.0 {
                factor * (60.0 + 30.0 * s.sin())
            } else {
                0.0
            }
        });
        s.channels.insert(wheel.name.clone(), wheel);
        replay(&s).pose(0, 7000.0).steering.unwrap()
    };
    for factor in [1.0, -1.0] {
        let s = steering(factor);
        assert_eq!(s.unit, Unit::Degrees);
        assert!(s.to_right.unwrap() < -0.3, "left is left: {s:?}");
    }
}
