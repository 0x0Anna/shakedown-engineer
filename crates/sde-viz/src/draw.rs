//! Simple outlines of a [`CarPose`] as SVG path commands.
//!
//! The car is a generic hatchback on the configured track width and
//! wheelbase, not a model of the real one. Roll, pitch and camber are a few
//! degrees at most, so the side and axle views show them up to
//! [`EXAGGERATION`] times larger; say so next to the drawing. Suspension
//! travel is to scale: enlarged, a compressed car would sink into the ground.

use sde_analysis::{Corner, GeometryConfig, PerCorner};
use sde_gis::{svg_path_commands, Viewport};

use crate::suspension::{ARM_PIVOT, BALL_JOINT, STRUT_TOP};
use crate::CarPose;

/// How much larger than life roll, pitch and camber are drawn. Roll and pitch
/// less so where the body would touch the ground.
pub const EXAGGERATION: f64 = 3.0;
/// Front wheel angle drawn for full lock. Illustrative: no log has the angle
/// of the road wheels.
const FULL_LOCK_DEG: f64 = 30.0;

const WHEEL_RADIUS_MM: f64 = 320.0;
const WHEEL_WIDTH_MM: f64 = 210.0;
const MARGIN_MM: f64 = 120.0;
/// Overhang in front of and behind the axles.
const OVERHANG_MM: f64 = 750.0;
const ARCH_RADIUS_MM: f64 = 400.0;
const SILL_MM: f64 = 260.0;
/// The body is never drawn lower than this.
const CLEARANCE_MM: f64 = 30.0;
/// Room above the roof for a body rising off its wheels.
const VIEW_HEIGHT_MM: f64 = 1950.0;

/// Bottom and top of the windscreen, as shares of the wheelbase from the
/// rear axle.
const SCREEN_BASE: f64 = 0.82;
const SCREEN_TOP: f64 = 0.52;

type Points = Vec<(f64, f64)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Ground,
    Wheel,
    Body,
    Window,
    /// Lower arms, from the body to the wheel carrier.
    Arm,
    /// Struts, from the wheel carrier to the body, with a coil that shortens
    /// in compression.
    Strut,
    /// Outline of a travel bar, with a tick at level.
    TravelScale,
    /// The filled part, up from level in compression and down in extension.
    Travel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shape {
    pub part: Part,
    /// SVG path commands in the drawing's own coordinates, `y` down.
    pub commands: String,
}

/// Shapes from back to front, within `0..width` by `0..height`.
#[derive(Debug, Clone, PartialEq)]
pub struct Drawing {
    pub width: f64,
    pub height: f64,
    pub shapes: Vec<Shape>,
}

impl Drawing {
    fn add(&mut self, part: Part, lines: &[Points]) {
        self.shapes.push(Shape {
            part,
            commands: svg_path_commands(lines),
        });
    }
}

fn closed(mut points: Points) -> Points {
    points.extend(points.first().copied());
    points
}

fn rectangle(x0: f64, y0: f64, x1: f64, y1: f64) -> Points {
    closed(vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1)])
}

pub(crate) fn circle(x: f64, y: f64, radius: f64) -> Points {
    let point = |i: i32| {
        let (sin, cos) = f64::from(i * 6).to_radians().sin_cos();
        (x + radius * cos, y + radius * sin)
    };
    (0..=60).map(point).collect()
}

/// `points` turned clockwise (as seen on screen) about `(x, y)`.
fn turned(points: Points, x: f64, y: f64, rad: f64) -> Points {
    let (sin, cos) = rad.sin_cos();
    let turn = |(px, py): (f64, f64)| {
        let (dx, dy) = (px - x, py - y);
        (x + dx * cos - dy * sin, y + dx * sin + dy * cos)
    };
    points.into_iter().map(turn).collect()
}

/// From above, nose up: steered front wheels, and beside each wheel a bar for
/// its travel. A full bar is `peak_mm`.
#[must_use]
pub fn top(pose: &CarPose, geometry: &GeometryConfig, peak_mm: Option<f64>) -> Drawing {
    const BAR_WIDTH: f64 = 130.0;
    const BAR_GAP: f64 = 130.0;
    const BAR_HALF: f64 = 420.0;
    let widest = geometry.front_track_mm.max(geometry.rear_track_mm);
    let side = WHEEL_WIDTH_MM + BAR_GAP + BAR_WIDTH + MARGIN_MM;
    let middle = widest / 2.0 + side;
    let front = MARGIN_MM + OVERHANG_MM;
    let rear = front + geometry.wheelbase_mm;
    let mut drawing = Drawing {
        width: 2.0 * middle,
        height: rear + OVERHANG_MM + MARGIN_MM,
        shapes: Vec::new(),
    };

    let lock = pose.steering.and_then(|s| s.to_right).unwrap_or(0.0) * FULL_LOCK_DEG;
    let wheel = |c: Corner| {
        let (track, y) = if c.is_front() {
            (geometry.front_track_mm, front)
        } else {
            (geometry.rear_track_mm, rear)
        };
        let left = matches!(c, Corner::FrontLeft | Corner::RearLeft);
        let sign = if left { -1.0 } else { 1.0 };
        (middle + sign * track / 2.0, y, sign)
    };
    let wheels = Corner::ALL.map(|c| {
        let (x, y, _) = wheel(c);
        let (w, r) = (WHEEL_WIDTH_MM / 2.0, WHEEL_RADIUS_MM);
        let angle = if c.is_front() { lock.to_radians() } else { 0.0 };
        turned(rectangle(x - w, y - r, x + w, y + r), x, y, angle)
    });
    drawing.add(Part::Wheel, &wheels);

    let half = widest / 2.0 - 20.0;
    let (nose, tail) = (front - OVERHANG_MM, rear + 640.0);
    let mirrored = |right: &[(f64, f64)]| {
        let left = right.iter().rev().map(|&(x, y)| (-x, y));
        let all = right.iter().copied().chain(left);
        closed(all.map(|(x, y)| (middle + x, y)).collect())
    };
    let body = mirrored(&[
        (half * 0.65, nose),
        (half * 0.95, nose + 220.0),
        (half, front + 500.0),
        (half, rear),
        (half * 0.9, tail),
    ]);
    drawing.add(Part::Body, &[body]);
    // The same places along the car as in the side view.
    let behind = |share: f64| front + (1.0 - share) * geometry.wheelbase_mm;
    let windscreen = mirrored(&[
        (half * 0.84, behind(SCREEN_BASE)),
        (half * 0.7, behind(SCREEN_TOP)),
    ]);
    let rear_window = mirrored(&[(half * 0.68, rear + 330.0), (half * 0.76, rear + 570.0)]);
    drawing.add(Part::Window, &[windscreen, rear_window]);

    if let Some((travel, peak)) = pose.travel.zip(peak_mm.filter(|p| *p > 0.0)) {
        let bar = |c: Corner| {
            let (_, y, sign) = wheel(c);
            let inner = middle + sign * (widest / 2.0 + WHEEL_WIDTH_MM / 2.0 + BAR_GAP);
            (inner, inner + sign * BAR_WIDTH, y)
        };
        let scales: Vec<Points> = Corner::ALL
            .into_iter()
            .flat_map(|c| {
                let (x0, x1, y) = bar(c);
                let frame = rectangle(x0, y - BAR_HALF, x1, y + BAR_HALF);
                [frame, vec![(x0, y), (x1, y)]]
            })
            .collect();
        let fills = Corner::ALL.map(|c| {
            let (x0, x1, y) = bar(c);
            let share = (travel.change_mm.get(c) / peak).clamp(-1.0, 1.0);
            rectangle(x0, y, x1, y - share * BAR_HALF)
        });
        drawing.add(Part::Travel, &fills);
        drawing.add(Part::TravelScale, &scales);
    }
    drawing
}

/// A straight line between `a` and `b` with a coil in its upper part.
fn strut(a: (f64, f64), b: (f64, f64)) -> Points {
    const TURNS: i32 = 9;
    const HALF_WIDTH: f64 = 60.0;
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = dx.hypot(dy).max(1.0);
    let at = |share: f64, aside: f64| {
        (
            a.0 + dx * share - dy / length * aside,
            a.1 + dy * share + dx / length * aside,
        )
    };
    let coil = (0..=TURNS).map(|i| {
        let side = if i % 2 == 0 { HALF_WIDTH } else { -HALF_WIDTH };
        at(0.4 + 0.55 * f64::from(i) / f64::from(TURNS), side)
    });
    let mut points = vec![a, at(0.4, 0.0)];
    points.extend(coil);
    points.extend([at(0.95, 0.0), b]);
    points
}

/// Where a point of the body goes when it stands on two wheels with the
/// given compression in mm. It sinks by their average, to scale, and leans by
/// their difference, enlarged as far as `outline` stays above the ground.
/// A straight line through both wheels keeps it rigid. Takes `(x, height)`
/// when level, as `outline` is given, and gives screen coordinates.
fn body_on(
    wheels: [f64; 2],
    compression: [f64; 2],
    outline: &[(f64, f64)],
) -> impl Fn((f64, f64)) -> (f64, f64) {
    let middle = mean(wheels[0], wheels[1]);
    let sunk = mean(compression[0], compression[1]);
    let slope = (compression[1] - compression[0]) / (wheels[1] - wheels[0]);
    let lean = outline
        .iter()
        .map(|&(x, height)| (height - sunk - CLEARANCE_MM, slope * (x - middle)))
        .filter(|&(_, drop)| drop > 0.0)
        .map(|(room, drop)| room / drop)
        .fold(EXAGGERATION, f64::min)
        .max(1.0);
    let height_at = move |x: f64, height: f64| height - sunk - lean * slope * (x - middle);
    // On its bump stops the car can be lower than this generic body allows.
    let lift = outline
        .iter()
        .map(|&(x, height)| CLEARANCE_MM - height_at(x, height))
        .fold(0.0, f64::max);
    move |(x, height)| (x, GROUND_MM - height_at(x, height) - lift)
}

const GROUND_MM: f64 = VIEW_HEIGHT_MM - MARGIN_MM;

fn mean(a: f64, b: f64) -> f64 {
    f64::midpoint(a, b)
}

/// From the car's right, nose to the right: pitch, dive and squat. Each axle
/// is the average of its two wheels. `None` without suspension travel.
#[must_use]
pub fn side(pose: &CarPose, geometry: &GeometryConfig) -> Option<Drawing> {
    let PerCorner([fl, fr, rl, rr]) = pose.travel?.change_mm;
    let rear = MARGIN_MM + OVERHANG_MM;
    let front = rear + geometry.wheelbase_mm;
    let along = |share: f64| rear + share * geometry.wheelbase_mm;
    // Over the wheel from front to back, so travel shows as a closing gap.
    let arch = |x: f64| {
        (0..=12).map(move |i| {
            let (sin, cos) = f64::from(i * 15).to_radians().sin_cos();
            let height = WHEEL_RADIUS_MM + ARCH_RADIUS_MM * sin;
            (x + ARCH_RADIUS_MM * cos, height)
        })
    };

    let mut body = vec![
        (rear - 560.0, SILL_MM + 60.0),
        (rear - 640.0, 620.0),
        (rear - 610.0, 1000.0),
        (rear - 330.0, 1390.0),
        (along(0.2), 1460.0),
        (along(SCREEN_TOP), 1425.0),
        (along(SCREEN_BASE), 1010.0),
        (front + 420.0, 870.0),
        (front + 690.0, 700.0),
        (front + OVERHANG_MM, 420.0),
        (front + 700.0, SILL_MM),
        (front + ARCH_RADIUS_MM, SILL_MM),
    ];
    body.extend(arch(front));
    body.extend([
        (front - ARCH_RADIUS_MM, SILL_MM),
        (rear + ARCH_RADIUS_MM, SILL_MM),
    ]);
    body.extend(arch(rear));
    let place = body_on([rear, front], [mean(rl, rr), mean(fl, fr)], &body);
    let outline = |points: &[(f64, f64)]| closed(points.iter().map(|p| place(*p)).collect());
    let pillar = along(0.3);
    let rear_glass = [
        (rear - 430.0, 1010.0),
        (rear - 230.0, 1320.0),
        (pillar - 40.0, 1385.0),
        (pillar - 40.0, 1010.0),
    ];
    let front_glass = [
        (pillar + 40.0, 1010.0),
        (pillar + 40.0, 1385.0),
        (along(SCREEN_TOP - 0.02), 1355.0),
        (along(SCREEN_BASE - 0.09), 1010.0),
    ];

    let hub = GROUND_MM - WHEEL_RADIUS_MM;
    let width = front + OVERHANG_MM + MARGIN_MM;
    let mut drawing = Drawing {
        width,
        height: VIEW_HEIGHT_MM,
        shapes: Vec::new(),
    };
    drawing.add(Part::Ground, &[vec![(0.0, GROUND_MM), (width, GROUND_MM)]]);
    drawing.add(Part::Body, &[outline(&body)]);
    drawing.add(Part::Window, &[outline(&rear_glass), outline(&front_glass)]);
    drawing.add(
        Part::Wheel,
        &[rear, front].map(|x| circle(x, hub, WHEEL_RADIUS_MM)),
    );
    let struts = [rear, front].map(|x| strut((x, hub), place((x, STRUT_TOP.1 + 60.0))));
    drawing.add(Part::Strut, &struts);
    Some(drawing)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axle {
    Front,
    Rear,
}

/// One axle from behind: travel of both its wheels, the body's lean above
/// them, and camber. The suspension is the generic one camber is estimated
/// on. `None` without suspension travel.
#[must_use]
pub fn axle(pose: &CarPose, geometry: &GeometryConfig, axle: Axle) -> Option<Drawing> {
    let travel = pose.travel?;
    let (left, right, track) = match axle {
        Axle::Front => (
            Corner::FrontLeft,
            Corner::FrontRight,
            geometry.front_track_mm,
        ),
        Axle::Rear => (Corner::RearLeft, Corner::RearRight, geometry.rear_track_mm),
    };
    let middle = MARGIN_MM + 250.0 + track / 2.0;
    let wheels = [middle - track / 2.0, middle + track / 2.0];
    let compression = [left, right].map(|c| *travel.change_mm.get(c));
    let camber = [left, right].map(|c| pose.camber.map_or(0.0, |v| *v.deg.get(c)));
    let half = track / 2.0 + 90.0;
    // Narrow between the wheels and wide above them, so both stay visible.
    let inner = track / 2.0 - WHEEL_WIDTH_MM / 2.0 - 60.0;
    let mirrored = |right: &[(f64, f64)]| -> Points {
        let left = right.iter().rev().map(|&(x, z)| (-x, z));
        let all = right.iter().copied().chain(left);
        all.map(|(x, z)| (middle + x, z)).collect()
    };
    let body = mirrored(&[
        (inner, SILL_MM),
        (inner, WHEEL_RADIUS_MM + ARCH_RADIUS_MM),
        (half, WHEEL_RADIUS_MM + ARCH_RADIUS_MM),
        (half, 850.0),
        (half * 0.9, 1010.0),
        (half * 0.68, 1450.0),
    ]);
    let window = mirrored(&[(half * 0.78, 1020.0), (half * 0.6, 1360.0)]);
    let place = body_on(wheels, compression, &body);
    let placed = |points: Points| closed(points.into_iter().map(&place).collect());

    let width = 2.0 * middle;
    let mut drawing = Drawing {
        width,
        height: VIEW_HEIGHT_MM,
        shapes: Vec::new(),
    };
    drawing.add(Part::Ground, &[vec![(0.0, GROUND_MM), (width, GROUND_MM)]]);
    drawing.add(Part::Body, &[placed(body)]);
    drawing.add(Part::Window, &[placed(window)]);

    // Outwards on screen, for the left and the right wheel.
    let sides = [(0, -1.0), (1, 1.0)];
    // Tips the wheel about its contact patch, so it stays on the ground.
    let tipped = |i: usize, outward: f64, points: Points| {
        let angle = outward * (EXAGGERATION * camber[i]).to_radians();
        turned(points, wheels[i], GROUND_MM, angle)
    };
    let tyres = sides.map(|(i, outward)| {
        let (x, w) = (wheels[i], WHEEL_WIDTH_MM / 2.0);
        let upright = rectangle(x - w, GROUND_MM - 2.0 * WHEEL_RADIUS_MM, x + w, GROUND_MM);
        tipped(i, outward, upright)
    });
    drawing.add(Part::Wheel, &tyres);
    let joints = sides.map(|(i, outward)| {
        let level = (wheels[i] - outward * BALL_JOINT.0, GROUND_MM - BALL_JOINT.1);
        tipped(i, outward, vec![level])[0]
    });
    let on_body = |i: usize, outward: f64, (inboard, height): (f64, f64)| {
        place((wheels[i] - outward * inboard, height))
    };
    let arms = sides.map(|(i, outward)| vec![on_body(i, outward, ARM_PIVOT), joints[i]]);
    drawing.add(Part::Arm, &arms);
    let struts = sides.map(|(i, outward)| strut(joints[i], on_body(i, outward, STRUT_TOP)));
    drawing.add(Part::Strut, &struts);
    Some(drawing)
}

/// The car on a map as an arrowhead `size_px` long, pointing along its yaw.
/// Without a yaw it is a circle, and without a position there is nothing.
#[must_use]
pub fn marker(pose: &CarPose, view: &Viewport, size_px: f64) -> Option<String> {
    let position = pose.position?;
    let (x, y) = view.to_screen(position.x, position.y);
    let outline = match pose.yaw {
        Some(yaw) => {
            let r = size_px / 2.0;
            let arrow = vec![
                (x + r, y),
                (x - r, y - 0.6 * r),
                (x - 0.5 * r, y),
                (x - r, y + 0.6 * r),
            ];
            // Yaw is counter-clockwise on the map; `turned` is clockwise.
            turned(closed(arrow), x, y, -yaw.rad - view.rotation)
        }
        None => circle(x, y, size_px / 3.0),
    };
    Some(svg_path_commands(&[outline]))
}
