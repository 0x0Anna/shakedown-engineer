//! Signs and gaps, on a synthetic AC Rally style run: 2 s standing, then a
//! left-hand circle with the car leaning right, nose down and steering left.

use std::collections::HashMap;
use std::f64::consts::{FRAC_PI_2, PI, TAU};

use sde_analysis::{AnalysisConfig, BaselineSource, Unit};
use sde_core::{Channel, KeyChannelMap, Session};
use sde_gis::Viewport;
use sde_viz::draw::{self, Axle, Part};
use sde_viz::scope::ForceSource;
use sde_viz::{CamberSource, GroundSource, Outline, Replay, Steepest, YawSource};

const RADIUS: f64 = 50.0;
const LAP_S: f64 = 20.0;
const FLAT: Steepest = Steepest {
    slope_deg: 0.0,
    bank_deg: 0.0,
};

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
    let front = draw::axle(&pose, g, &Outline::generic(g), Axle::Front, FLAT).unwrap();
    let struts = part(&front, Part::Strut);
    let (left_top, right_top) = (struts[struts.len() / 2 - 1], struts[struts.len() - 1]);
    assert!(left_top.0 < right_top.0);
    let lean = 40.0 * draw::EXAGGERATION * (right_top.0 - left_top.0) / g.front_track_mm;
    assert!((right_top.1 - left_top.1 - lean).abs() < 0.1);
    // The outer wheel tips outwards: its top (first two points) to the right
    // of its foot, which stays on the ground.
    let camber = pose.camber.unwrap().deg.0;
    let wheels = part(&front, Part::Wheel);
    let right = &wheels[5..];
    let (top, foot) = (right[0].0 + right[1].0, right[2].0 + right[3].0);
    assert_eq!(top > foot, camber[1] > 0.0, "{camber:?}");
    let expected = (draw::EXAGGERATION * camber[1]).to_radians().tan() * 640.0;
    assert!(((top - foot) / 2.0 - expected).abs() < 1.0);

    // From the side: rear wheel on the left, nose lower.
    let struts = part(
        &draw::side(&pose, g, &Outline::generic(g), FLAT).unwrap(),
        Part::Strut,
    );
    let (rear_top, front_top) = (struts[struts.len() / 2 - 1], struts[struts.len() - 1]);
    assert!((front_top.1 - rear_top.1 - 40.0 * draw::EXAGGERATION).abs() < 0.1);

    // From above: steering left moves the front of the wheel left.
    let top = draw::top(&pose, g, &Outline::generic(g), r.peak_travel_change_mm());
    let wheel = part(&top, Part::Wheel);
    let (leading, trailing) = (wheel[0].0 + wheel[1].0, wheel[2].0 + wheel[3].0);
    assert!(leading < trailing, "{wheel:?}");
    // The front right bar is full, upwards.
    let bars = part(&top, Part::Travel);
    assert!(bars[5].1 - bars[7].1 > 0.0);

    for drawing in [
        top,
        draw::side(&pose, g, &Outline::generic(g), FLAT).unwrap(),
        front,
        draw::axle(&pose, g, &Outline::generic(g), Axle::Rear, FLAT).unwrap(),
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
fn the_body_never_sinks_into_the_ground() {
    let mut s = run();
    // Level at 150 mm. The nose goes onto its bump stops, then beyond.
    for (name, change) in [("FL", 170.0), ("FR", 165.0), ("RL", 5.0), ("RR", 25.0)] {
        let name = format!("suspension_travel_{name}");
        let travel = channel(&name, "mm", move |s| {
            150.0 + change * f64::from(u8::from(s > 2.0)) * if s > 12.0 { 1.6 } else { 1.0 }
        });
        s.channels.insert(name, travel);
    }
    let r = replay(&s);
    for time in [7000.0, 15_000.0] {
        let pose = r.pose(0, time);
        for drawing in [
            draw::side(&pose, r.geometry(), &Outline::generic(r.geometry()), FLAT).unwrap(),
            draw::axle(
                &pose,
                r.geometry(),
                &Outline::generic(r.geometry()),
                Axle::Front,
                FLAT,
            )
            .unwrap(),
            draw::axle(
                &pose,
                r.geometry(),
                &Outline::generic(r.geometry()),
                Axle::Rear,
                FLAT,
            )
            .unwrap(),
        ] {
            let ground = part(&drawing, Part::Ground)[0].1;
            let lowest = part(&drawing, Part::Body)
                .iter()
                .fold(0.0, |low: f64, p| low.max(p.1));
            assert!(lowest <= ground - 29.9, "{time}: {lowest} of {ground}");
        }
    }
}

#[test]
fn the_scope_shows_a_left_turn_on_the_left() {
    let mut s = run();
    // Without recorded g it comes from the bend: v squared over r.
    let speed = TAU * RADIUS / LAP_S;
    let expected = -speed * speed / RADIUS / 9.806_65;
    let r = replay(&s);
    let scope = r.scope().unwrap();
    assert_eq!(scope.lateral, ForceSource::Estimated);
    let force = scope.at(10_000.0).unwrap();
    assert!((force.right_g - expected).abs() < 0.05, "{force:?}");
    assert!(force.forward_g.abs() < 0.01);

    // Recorded: AC Rally's lateral g is positive to the left, and any other
    // log's sign is read from the bends.
    let turning = |s: f64| 0.8 * f64::from(u8::from(s > 2.0));
    for (lateral, longitudinal, sign) in [
        ("g_force_x", "g_force_z", 1.0),
        ("LatAccel", "LongAccel", 1.0),
        ("LatAccel", "LongAccel", -1.0),
    ] {
        s.channels.retain(|name, _| !name.contains("Accel"));
        for c in [
            channel(lateral, "g", move |s| sign * turning(s)),
            channel(longitudinal, "g", move |s| -turning(s) / 2.0),
        ] {
            s.channels.insert(c.name.clone(), c);
        }
        let r = replay(&s);
        s.channels.remove("g_force_x");
        s.channels.remove("g_force_z");
        let scope = r.scope().unwrap();
        assert_eq!(scope.longitudinal, ForceSource::Recorded);
        assert!(scope.sides_known);
        let force = scope.at(10_000.0).unwrap();
        assert!(
            (force.right_g + 0.8).abs() < 1e-9,
            "{lateral} {sign}: {force:?}"
        );
        assert!((force.forward_g + 0.4).abs() < 1e-9);
        // Left and braking: left of and below the middle.
        let dot = points(&scope.dot(10_000.0));
        assert!(dot.iter().all(|p| p.0 < 100.0 && p.1 > 100.0));
        assert!(!scope.tail(10_000.0).is_empty() && scope.dot(60_000.0).is_empty());
    }
}

#[test]
fn a_crash_stays_on_the_scope_without_shrinking_the_rest() {
    let mut s = run();
    for (name, value) in [("g_force_x", 0.3), ("g_force_z", -0.7)] {
        let c = channel(name, "g", move |s| {
            if (9.0..9.1).contains(&s) {
                40.0 * value
            } else {
                value
            }
        });
        s.channels.insert(name.into(), c);
    }
    let r = replay(&s);
    let scope = r.scope().unwrap();
    assert_eq!(scope.full_scale_g, 1.0);
    assert!(scope.at(9050.0).unwrap().total_g() > 10.0);
    for commands in [
        scope.cloud((0.0, 22_000.0)),
        scope.tail(9500.0),
        scope.dot(9050.0),
    ] {
        assert!(!commands.is_empty());
        for (x, y) in points(&commands) {
            assert!((0.0..=200.0).contains(&x) && (0.0..=200.0).contains(&y));
        }
    }
}

#[test]
fn damaged_timestamps_do_not_hang_the_scope() {
    let with_times = |times: [f64; 2]| {
        let mut s = run();
        for name in ["g_force_x", "g_force_z"] {
            let mut c = channel(name, "g", |_| 0.5);
            c.timecodes = times.to_vec();
            c.values = vec![0.5, 0.6];
            s.channels.insert(name.into(), c);
        }
        replay(&s)
    };
    // A huge gap has no usable trace.
    assert!(with_times([0.0, 1e18]).scope().is_none());
    // At a huge offset, adding a step changes nothing.
    let far = with_times([1e18, 1e18 + 1000.0]);
    let scope = far.scope().unwrap();
    assert!(!scope.cloud((0.0, f64::INFINITY)).is_empty());
    assert!(scope.tail(7000.0).is_empty());
}

#[test]
fn the_marker_turns_with_the_map() {
    let r = replay(&run());
    let path = r.path(0).unwrap();
    let mut view = Viewport::fit(path.bounds(), 200.0, 200.0, 10.0);
    view.rotation = -FRAC_PI_2;
    // Heading up the map at a quarter, so to the right of a map turned clockwise.
    let pose = r.pose(0, 7000.0);
    let at = pose.position.unwrap();
    let centre = view.to_screen(at.x, at.y);
    let tip = points(&draw::marker(&pose, &view, 20.0).unwrap())[0];
    assert!((tip.0 - centre.0 - 10.0).abs() < 0.2 && (tip.1 - centre.1).abs() < 0.2);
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
    assert!(draw::side(&pose, r.geometry(), &Outline::generic(r.geometry()), FLAT).is_none());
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

#[test]
fn rbr_forces_are_used_without_their_impact_spikes() {
    let mut s = rbr_run();
    // m/s^2, positive to the left and to the rear.
    for (name, value) in [("x", 4.0), ("y", -2.0)] {
        let name = format!("vecLinearAccelerationCar.{name}");
        let c = channel(&name, "", move |s| {
            if (9.0..9.02).contains(&s) {
                3000.0
            } else {
                value
            }
        });
        s.channels.insert(name, c);
    }
    let r = replay(&s);
    let scope = r.scope().unwrap();
    assert_eq!(scope.lateral, ForceSource::Recorded);
    assert_eq!(scope.longitudinal, ForceSource::Recorded);
    assert!(scope.sides_known);
    for time in [7000.0, 9010.0] {
        let force = scope.at(time).unwrap();
        assert!((force.right_g + 4.0 / 9.806_65).abs() < 1e-9, "{force:?}");
        assert!((force.forward_g - 2.0 / 9.806_65).abs() < 1e-9, "{force:?}");
    }
}

/// The same drive as RBR's NGP plugin records it.
fn rbr_run() -> Session {
    let mut s = run();
    let rename = |s: &mut Session, from: &str, to: &str, f: fn(f64) -> f64| {
        let mut c = s.channels.remove(from).unwrap();
        c.name = to.into();
        c.units = String::new();
        c.values.iter_mut().for_each(|v| *v = f(*v));
        s.channels.insert(to.into(), c);
    };
    for (from, to) in [("FL", "LF"), ("FR", "RF"), ("RL", "LB"), ("RR", "RB")] {
        // Strut length in metres instead of compression in mm.
        let from = format!("suspension_travel_{from}");
        rename(&mut s, &from, &format!("{to}.deflection"), |mm| {
            0.09 - mm / 1000.0
        });
    }
    rename(&mut s, "tyre_contact_point_FL_z", "position.x", |v| v);
    rename(&mut s, "tyre_contact_point_FL_x", "position.y", |v| v);
    rename(&mut s, "tyre_contact_point_FL_y", "position.z", |v| v);
    rename(&mut s, "heading", "yaw", |v| (v + TAU).rem_euclid(TAU) - PI);
    rename(&mut s, "steer_angle", "steering", |v| v);
    s
}

#[test]
fn an_rbr_recording_gives_the_same_pose() {
    let (acr, rbr) = (replay(&run()), replay(&rbr_run()));
    for t in [1000.0, 7000.0, 12_345.0, 20_000.0] {
        let (a, b) = (acr.pose(0, t), rbr.pose(0, t));
        let (pa, pb) = (a.position.unwrap(), b.position.unwrap());
        assert!((pa.x - pb.x).abs() < 1e-9 && (pa.y - pb.y).abs() < 1e-9);
        let (ya, yb) = (a.yaw.unwrap(), b.yaw.unwrap());
        assert_eq!(yb.source, YawSource::Heading);
        assert!((ya.rad - yb.rad).cos() > 1.0 - 1e-9, "{ya:?} {yb:?}");
        let (wa, wb) = (a.travel.unwrap().change_mm.0, b.travel.unwrap().change_mm.0);
        for (x, y) in wa.into_iter().zip(wb) {
            assert!((x - y).abs() < 1e-6);
        }
        let (ra, rb) = (a.body.unwrap(), b.body.unwrap());
        assert!((ra.roll_deg - rb.roll_deg).abs() < 1e-6);
        assert!((ra.pitch_deg - rb.pitch_deg).abs() < 1e-6);
    }
}

#[test]
fn recorded_camber_replaces_the_estimate_as_soon_as_there_is_any() {
    let mut s = run();
    let camber = |value: f64| {
        ["FL", "FR", "RL", "RR"].map(|w| channel(&format!("camber_rad_{w}"), "rad", move |_| value))
    };
    for c in camber(0.0) {
        s.channels.insert(c.name.clone(), c);
    }
    let zero = replay(&s).pose(0, 7000.0).camber.unwrap();
    assert_eq!(zero.source, CamberSource::EstimatedChange);
    for c in camber(-0.05) {
        s.channels.insert(c.name.clone(), c);
    }
    let real = replay(&s).pose(0, 7000.0).camber.unwrap();
    assert_eq!(real.source, CamberSource::Recorded);
    assert!((real.deg.0[0] + 0.05f64.to_degrees()).abs() < 1e-9);
}

#[test]
fn a_heading_that_contradicts_the_driving_is_not_used() {
    let mut s = run();
    let backwards = channel("heading", "rad", |s| (-angle(s)).rem_euclid(TAU) - PI);
    s.channels.insert("heading".into(), backwards);
    let yaw = replay(&s).pose(0, 7000.0).yaw.unwrap();
    assert_eq!(yaw.source, YawSource::DirectionOfTravel);
    assert!((yaw.rad - FRAC_PI_2).abs() < 0.05);
}

const UPHILL: f64 = 0.1;
const BANK: f64 = 0.05;

/// The car of [`run`] on its contact points, on ground that rises along the
/// car and to its left by the shares above. AC Rally's roll is positive to the
/// left, so all of it is negative here.
fn on_a_slope() -> Session {
    let mut s = run();
    for (name, ahead, left) in [
        ("FL", 1.25, 0.75),
        ("FR", 1.25, -0.75),
        ("RL", -1.25, 0.75),
        ("RR", -1.25, -0.75),
    ] {
        // Map x is game Z and map y is game X; the car heads along `angle`.
        let along = move |s: f64| {
            let a = angle(s);
            let (x, y) = (RADIUS * a.sin(), RADIUS * (1.0 - a.cos()));
            (
                x + ahead * a.cos() - left * a.sin(),
                y + ahead * a.sin() + left * a.cos(),
            )
        };
        let height = 100.0 + UPHILL * ahead + BANK * left;
        for c in [
            channel(&format!("tyre_contact_point_{name}_z"), "m", move |s| {
                along(s).0
            }),
            channel(&format!("tyre_contact_point_{name}_x"), "m", move |s| {
                along(s).1
            }),
            channel(&format!("tyre_contact_point_{name}_y"), "m", move |_| {
                height
            }),
        ] {
            s.channels.insert(c.name.clone(), c);
        }
    }
    let moving = |s: f64| f64::from(u8::from(s > 2.0));
    for c in [
        channel("roll", "rad", move |s| -BANK.atan() - 0.02 * moving(s)),
        channel("pitch", "rad", move |s| UPHILL.atan() - 0.01 * moving(s)),
    ] {
        s.channels.insert(c.name.clone(), c);
    }
    s
}

#[test]
fn the_ground_is_measured_through_the_contact_points() {
    let r = replay(&on_a_slope());
    let pose = r.pose(0, 7000.0);
    let ground = pose.ground.unwrap();
    assert_eq!(ground.source, GroundSource::ContactPoints);
    let (slope, bank) = (UPHILL.atan().to_degrees(), BANK.atan().to_degrees());
    assert!((ground.slope_deg - slope).abs() < 1e-6, "{ground:?}");
    assert!((ground.bank_deg - bank).abs() < 1e-6, "{ground:?}");
    let car = pose.attitude.unwrap();
    assert!((car.roll_deg - bank - 0.02f64.to_degrees()).abs() < 1e-9);
    assert!((car.pitch_deg - slope + 0.01f64.to_degrees()).abs() < 1e-9);
    let steepest = r.steepest();
    assert!((steepest.slope_deg - slope).abs() < 1e-6 && (steepest.bank_deg - bank).abs() < 1e-6);
    assert!(r.pose(0, 60_000.0).ground.is_none());
}

#[test]
fn the_same_ground_comes_from_an_ld_export() {
    let mut s = on_a_slope();
    for wheel in ["FL", "FR", "RL", "RR"] {
        for axis in ["x", "y", "z"] {
            let from = format!("tyre_contact_point_{wheel}_{axis}");
            let mut c = s.channels.remove(&from).unwrap();
            c.name = format!("tyre_contact_{axis}_{}", wheel.to_lowercase());
            s.channels.insert(c.name.clone(), c);
        }
    }
    let ground = replay(&s).pose(0, 7000.0).ground.unwrap();
    assert_eq!(ground.source, GroundSource::ContactPoints);
    assert!((ground.slope_deg - UPHILL.atan().to_degrees()).abs() < 1e-6);
}

#[test]
fn a_moment_without_contact_points_has_no_ground() {
    let mut s = on_a_slope();
    for axis in ["x", "y", "z"] {
        let c = s
            .channels
            .get_mut(&format!("tyre_contact_point_RR_{axis}"))
            .unwrap();
        for (t, v) in c.timecodes.iter().zip(&mut c.values) {
            if (6000.0..8000.0).contains(t) {
                *v = 0.0;
            }
        }
    }
    let r = replay(&s);
    assert!(r.pose(0, 7000.0).ground.is_none());
    assert!(r.pose(0, 9000.0).ground.is_some());
    assert!(r.pose(0, 7000.0).attitude.is_some());
}

#[test]
fn rbr_ground_is_the_car_less_its_suspension() {
    let mut s = rbr_run();
    // RBR's roll is positive to the right.
    let on_wheels = replay(&s).pose(0, 7000.0).body.unwrap();
    let (roll, pitch) = (on_wheels.roll_deg + 3.0, on_wheels.pitch_deg - 5.0);
    for c in [
        channel("roll", "", move |s| {
            if s > 2.0 { roll } else { 3.0 }.to_radians()
        }),
        channel("pitch", "", move |s| {
            if s > 2.0 { pitch } else { -5.0 }.to_radians()
        }),
    ] {
        s.channels.insert(c.name.clone(), c);
    }
    let r = replay(&s);
    for t in [1000.0, 7000.0] {
        let ground = r.pose(0, t).ground.unwrap();
        assert_eq!(ground.source, GroundSource::Suspension);
        assert!((ground.bank_deg - 3.0).abs() < 1e-6, "{ground:?}");
        assert!((ground.slope_deg + 5.0).abs() < 1e-6, "{ground:?}");
    }

    // On its roof, the car says nothing about the ground.
    let over = channel("roll", "", |s| if s > 5.0 { PI } else { 0.01 * s });
    s.channels.insert("roll".into(), over);
    let pose = replay(&s).pose(0, 7000.0);
    assert!(pose.ground.is_none() && pose.attitude.is_some());
}

#[test]
fn roll_of_an_unknown_program_is_not_used() {
    let mut s = on_a_slope();
    s.channels.remove("heading");
    s.channels
        .retain(|name, _| !name.starts_with("tyre_contact"));
    let pose = replay(&s).pose(0, 7000.0);
    assert!(pose.attitude.is_none() && pose.ground.is_none());
}

#[test]
fn the_car_is_drawn_on_the_slope_without_changing_scale() {
    let r = replay(&on_a_slope());
    let g = r.geometry();
    let outline = Outline::generic(g);
    let mut pose = r.pose(0, 7000.0);
    let rise = |d: &draw::Drawing| {
        let line = part(d, Part::Ground);
        // Up the screen from left to right.
        (line[0].1 - line[1].1) / (line[1].0 - line[0].0)
    };
    let side = draw::side(&pose, g, &outline, r.steepest()).unwrap();
    assert!(
        (rise(&side) - UPHILL).abs() < 1e-3,
        "nose on the right, uphill"
    );
    let axle = draw::axle(&pose, g, &outline, Axle::Front, r.steepest()).unwrap();
    assert!((rise(&axle) + BANK).abs() < 1e-3, "higher on the left");

    // The page is the same on level ground, and grows for a steeper moment.
    pose.ground.as_mut().unwrap().slope_deg = 0.0;
    let level = draw::side(&pose, g, &outline, r.steepest()).unwrap();
    assert!(rise(&level).abs() < 1e-9);
    assert_eq!((level.width, level.height), (side.width, side.height));
    pose.ground.as_mut().unwrap().slope_deg = -40.0;
    let steep = draw::side(&pose, g, &outline, r.steepest()).unwrap();
    assert!(steep.height > side.height);
    for drawing in [side, axle, level, steep] {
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

/// A real drive: `sde-acr`'s excerpt.
#[test]
fn a_real_car_lies_on_its_ground_while_its_wheels_do() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../sde-formats/acr/tests/fixtures/acr_0_7_sweden_rally2_excerpt.csv");
    let s = Session::load(&path).unwrap();
    let r = Replay::new(&s, &[s.default_range()], &AnalysisConfig::default());
    let loads = ["FL", "FR", "RL", "RR"].map(|w| &s.channels[&format!("wheel_load_{w}")].values);
    let (mut standing, mut on_one_wheel) = (0, 0);
    for (i, &t) in s.channels["roll"].timecodes.iter().enumerate() {
        let pose = r.pose(0, t);
        let (car, ground) = (pose.attitude.unwrap(), pose.ground.unwrap());
        assert_eq!(ground.source, GroundSource::ContactPoints);
        let roll = car.roll_deg - ground.bank_deg;
        let pitch = car.pitch_deg - ground.slope_deg;
        match loads.iter().filter(|load| load[i] > 0.0).count() {
            // With a wrong sign the angles would add up instead.
            4 => {
                assert!(roll.abs() < 3.0 && pitch.abs() < 2.0, "{car:?} {ground:?}");
                standing += 1;
            }
            // Thrown up at 96 km/h: the contact points stay on the ground.
            1 => {
                assert!(roll > 25.0 && ground.bank_deg.abs() < 1.0, "{ground:?}");
                on_one_wheel += 1;
            }
            _ => {}
        }
    }
    assert!(
        standing > 50 && on_one_wheel == 1,
        "{standing} {on_one_wheel}"
    );
}
