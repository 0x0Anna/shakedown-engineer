//! The car on its road, on synthetic drives over a known plane.

use std::collections::HashMap;

use sde_analysis::AnalysisConfig;
use sde_core::{Channel, KeyChannelMap, Session};
use sde_gis::{GroundBuilder, GroundMesh, RoadSurface};
use sde_viz::draw::{Drawing, Part};
use sde_viz::{scene, CarPose, Outline, Replay, Road, Surroundings, STATION_SPACING_M};

const SIZE: [f64; 2] = [340.0, 230.0];
const SPEED: f64 = 10.0;
const WHEELS: [(&str, f64, f64); 4] = [
    ("FL", 1.25, 0.75),
    ("FR", 1.25, -0.75),
    ("RL", -1.25, 0.75),
    ("RR", -1.25, -0.75),
];

fn channel(name: &str, units: &str, f: impl Fn(f64) -> f64) -> Channel {
    let timecodes: Vec<f64> = (0..2001).map(|i| f64::from(i) * 10.0).collect();
    Channel {
        name: name.into(),
        units: units.into(),
        dec_pts: 3,
        interpolate: true,
        values: timecodes.iter().map(|t| f(t / 1000.0)).collect(),
        timecodes,
    }
}

/// An AC Rally drive to the east, on ground that rises `east` and `north` per
/// metre, with the car level on it.
fn drive(east: f64, north: f64) -> Session {
    let first = |s: f64| if s < 1.0 { 0.01 } else { 0.0 };
    let mut channels = vec![
        channel("speed_kmh", "km/h", |_| SPEED * 3.6),
        channel("heading", "rad", first),
        // A channel that never changes would count as not recorded.
        channel("pitch", "rad", move |s| east.atan() + first(s)),
        // AC Rally's roll is positive to the left.
        channel("roll", "rad", move |s| -north.atan() + first(s)),
    ];
    for (name, ahead, left) in WHEELS {
        let axis = |axis: &str| format!("tyre_contact_point_{name}_{axis}");
        channels.push(channel(&axis("z"), "m", move |s| SPEED * s + ahead));
        channels.push(channel(&axis("x"), "m", move |_| left));
        channels.push(channel(&axis("y"), "m", move |s| {
            100.0 + east * (SPEED * s + ahead) + north * left
        }));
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

struct Drive {
    replay: Replay,
    road: Road,
    outline: Outline,
}

impl Drive {
    fn new(east: f64, north: f64) -> Self {
        let session = drive(east, north);
        let replay = Replay::new(&session, &[(0.0, 20_000.0)], &AnalysisConfig::default());
        Self {
            road: Road::new(&session, &replay, 0, STATION_SPACING_M).unwrap(),
            outline: Outline::generic(replay.geometry()),
            replay,
        }
    }

    fn pose(&self) -> CarPose {
        self.replay.pose(0, 10_000.0)
    }

    fn scene(&self, pose: &CarPose, ground: Option<&GroundMesh>) -> Option<Drawing> {
        let around = Surroundings {
            ground,
            surface: None,
            road: Some(&self.road),
        };
        scene(pose, self.replay.geometry(), &self.outline, around, SIZE)
    }
}

/// A plane of 400 m by 400 m, `raised` above the one that is driven on.
fn plane(east: f32, north: f32, raised: f32) -> GroundMesh {
    let corner = |x: f32, y: f32| [x, y, 100.0 + east * x + north * y + raised];
    let corners = [
        corner(-100.0, -200.0),
        corner(300.0, -200.0),
        corner(-100.0, 200.0),
        corner(300.0, 200.0),
    ];
    let mut builder = GroundBuilder::new();
    builder.add_part(&corners, &[[0, 1, 2], [1, 3, 2]]);
    builder.build()
}

fn lines(drawing: &Drawing, part: Part) -> Vec<Vec<(f64, f64)>> {
    let shapes = drawing.shapes.iter().filter(|s| s.part == part);
    let mut lines = Vec::new();
    for shape in shapes {
        for line in shape.commands.split('M').skip(1) {
            let numbers: Vec<f64> = line
                .split(|c: char| c == 'L' || c.is_whitespace())
                .filter(|n| !n.is_empty())
                .map(|n| n.parse().unwrap())
                .collect();
            lines.push(numbers.chunks(2).map(|p| (p[0], p[1])).collect());
        }
    }
    lines
}

/// The lowest point of each wheel's face on the camera's side: far front, far
/// rear, near front, near rear.
fn wheel_bottoms(drawing: &Drawing) -> Vec<(f64, f64)> {
    let lowest = |line: &Vec<(f64, f64)>| {
        let points = line.iter().copied();
        points.max_by(|a, b| a.1.total_cmp(&b.1)).unwrap()
    };
    lines(drawing, Part::Wheel).iter().map(lowest).collect()
}

#[test]
fn everything_is_on_the_page_from_back_to_front() {
    let drive = Drive::new(0.1, 0.05);
    let ground = plane(0.1, 0.05, 0.0);
    let drawing = drive.scene(&drive.pose(), Some(&ground)).unwrap();
    assert_eq!([drawing.width, drawing.height], SIZE);
    let parts: Vec<Part> = drawing.shapes.iter().map(|s| s.part).collect();
    assert_eq!(parts[..2], [Part::Terrain, Part::Path]);
    assert!(parts.contains(&Part::Body) && parts.contains(&Part::Glass));
    assert_eq!(parts.last(), Some(&Part::Wheel));
    for shape in &drawing.shapes {
        assert!(!shape.commands.contains("NaN") && !shape.commands.contains("inf"));
    }
    // The whole car is in the picture.
    for (x, y) in lines(&drawing, Part::Body).into_iter().flatten() {
        assert!((0.0..SIZE[0]).contains(&x) && (0.0..SIZE[1]).contains(&y));
    }
}

#[test]
fn the_wheels_stand_on_the_edges_of_the_road_on_any_slope() {
    for (east, north) in [(0.0, 0.0), (0.2, 0.0), (-0.2, 0.0), (0.0, 0.2), (0.1, -0.2)] {
        let drive = Drive::new(east, north);
        let drawing = drive.scene(&drive.pose(), None).unwrap();
        // The far side is the right one, as the camera is on the left.
        let road = lines(&drawing, Part::Path);
        let (left, right) = (&road[0], &road[1]);
        let off = |(x, y): (f64, f64), edge: &[(f64, f64)]| {
            let gap = |w: &[(f64, f64)]| {
                let ((ax, ay), (bx, by)) = (w[0], w[1]);
                let (dx, dy) = (bx - ax, by - ay);
                let along = ((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy);
                let along = along.clamp(0.0, 1.0);
                (x - ax - along * dx).hypot(y - ay - along * dy)
            };
            edge.windows(2).map(gap).fold(f64::INFINITY, f64::min)
        };
        let bottoms = wheel_bottoms(&drawing);
        assert_eq!(bottoms.len(), 4);
        for (bottom, edge) in bottoms.into_iter().zip([right, right, left, left]) {
            // Half a tyre's width aside, some 10 cm, is a few pixels.
            let off = off(bottom, edge);
            assert!(off < 6.0, "{off} px off at {east}, {north}");
        }
    }
}

#[test]
fn a_bank_turns_the_car() {
    let across = |north: f64| {
        let drive = Drive::new(0.0, north);
        let bottoms = wheel_bottoms(&drive.scene(&drive.pose(), None).unwrap());
        // From the near rear wheel to the far one: positive is higher.
        bottoms[3].1 - bottoms[1].1
    };
    // The camera is on the left, so ground that rises to the left has the far
    // side lower.
    assert!(across(-0.2) > across(0.0) + 10.0);
    assert!(across(0.2) < across(0.0) - 10.0);
}

#[test]
fn a_lifted_side_leaves_the_ground() {
    let drive = Drive::new(0.0, 0.0);
    let mut pose = drive.pose();
    let flat = wheel_bottoms(&drive.scene(&pose, None).unwrap());
    let lift = sde_viz::Lift {
        height_mm: sde_analysis::PerCorner([0.0, 390.0, 0.0, 390.0]),
        front_roll_deg: -15.0,
        rear_roll_deg: -15.0,
        pitch_deg: 0.0,
    };
    pose.lift = Some(lift);
    let lifted = wheel_bottoms(&drive.scene(&pose, None).unwrap());
    // The right side is up and the left still on the road.
    assert!(lifted[0].1 < flat[0].1 - 5.0 && lifted[1].1 < flat[1].1 - 5.0);
    assert!((lifted[3].1 - flat[3].1).abs() < 5.0, "{lifted:?} {flat:?}");
}

#[test]
fn a_roof_over_the_road_is_not_its_ground() {
    let drive = Drive::new(0.0, 0.0);
    let pose = drive.pose();
    let bare = drive.scene(&pose, None).unwrap();
    let below_a_bridge = drive.scene(&pose, Some(&plane(0.0, 0.0, 6.0))).unwrap();
    assert_eq!(wheel_bottoms(&bare), wheel_bottoms(&below_a_bridge));
}

#[test]
fn without_a_place_or_direction_there_is_nothing_to_show() {
    let drive = Drive::new(0.0, 0.0);
    let pose = drive.pose();
    let nowhere = CarPose {
        position: None,
        ..pose
    };
    assert_eq!(drive.scene(&nowhere, None), None);
    let unturned = CarPose { yaw: None, ..pose };
    assert_eq!(drive.scene(&unturned, None), None);
}

#[test]
fn on_its_roof_the_wheels_are_above_the_body() {
    let drive = Drive::new(0.0, 0.0);
    let mut pose = drive.pose();
    pose.ground = None;
    pose.attitude = Some(sde_viz::Attitude {
        roll_deg: 180.0,
        pitch_deg: 0.0,
    });
    let drawing = drive.scene(&pose, None).unwrap();
    let heights = |part| lines(&drawing, part).into_iter().flatten().map(|p| p.1);
    let mean = |ys: Vec<f64>| ys.iter().sum::<f64>() / ys.len() as f64;
    // Up is less on the page.
    let (wheels, body) = (
        mean(heights(Part::Wheel).collect()),
        mean(heights(Part::Body).collect()),
    );
    assert!(wheels < body - 10.0, "{wheels} {body}");
    // The roof lies on the road, not under it.
    let lowest = heights(Part::Body).fold(0.0, f64::max);
    let road = heights(Part::Path).fold(0.0, f64::max);
    assert!(lowest < road);
}

#[test]
fn the_road_is_filled_between_its_edges() {
    let drive = Drive::new(0.0, 0.0);
    let pose = drive.pose();
    // Six metres and a bit of road, with a verge on both sides.
    let mut builder = GroundBuilder::new();
    for (from, to) in [(-200.0, -3.3), (-3.3, 3.3), (3.3, 200.0)] {
        let corner = |x: f32, y: f32| [x, y, 100.0];
        let corners = [
            corner(-100.0, from),
            corner(300.0, from),
            corner(-100.0, to),
            corner(300.0, to),
        ];
        builder.add_part(&corners, &[[0, 1, 2], [1, 3, 2]]);
    }
    let ground = builder.build();
    let path = drive.replay.path(0).unwrap();
    let surface = RoadSurface::find(&ground, path, &["grass", "tarmac", "grass"]).unwrap();
    let draw = |surface| {
        let around = Surroundings {
            ground: Some(&ground),
            surface,
            road: Some(&drive.road),
        };
        scene(&pose, drive.replay.geometry(), &drive.outline, around, SIZE).unwrap()
    };

    let drawing = draw(Some(&surface));
    let parts: Vec<Part> = drawing.shapes.iter().map(|s| s.part).collect();
    let back = [Part::Terrain, Part::Road, Part::RoadLines, Part::Path];
    assert_eq!(parts[..4], back);
    // The strip that was driven lies within the road.
    let level = |lines: Vec<Vec<(f64, f64)>>, y: f64| {
        let points = lines
            .into_iter()
            .flatten()
            .filter(move |p| (p.1 - y).abs() < 4.0);
        points.fold((f64::MAX, f64::MIN), |(low, high), p| {
            (low.min(p.0), high.max(p.0))
        })
    };
    let road = level(lines(&drawing, Part::Road), 150.0);
    let driven = level(lines(&drawing, Part::Path), 150.0);
    assert!(
        road.0 < driven.0 && driven.1 < road.1,
        "{road:?} {driven:?}"
    );
    // Level ground has the same lines, whichever part they belong to.
    let plain = draw(None);
    assert!(lines(&plain, Part::Road).is_empty() && lines(&plain, Part::RoadLines).is_empty());
    let count = |d: &Drawing, part| lines(d, part).iter().map(Vec::len).sum::<usize>();
    assert!(count(&drawing, Part::Terrain) < count(&plain, Part::Terrain));
}
