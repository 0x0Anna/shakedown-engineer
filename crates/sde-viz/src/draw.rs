//! Simple outlines of a [`CarPose`] as SVG path commands.
//!
//! The car is a generic hatchback on the configured track width and
//! wheelbase, not a model of the real one. Body movement is a few degrees at
//! most, so the side and rear views show it [`EXAGGERATION`] times larger;
//! say so next to the drawing.

use sde_analysis::{Corner, GeometryConfig, PerCorner};
use sde_gis::{svg_path_commands, Viewport};

use crate::CarPose;

/// How much larger than life suspension movement is drawn.
pub const EXAGGERATION: f64 = 3.0;
/// Front wheel angle drawn for full lock. Illustrative: no log has the angle
/// of the road wheels.
const FULL_LOCK_DEG: f64 = 30.0;

const WHEEL_RADIUS_MM: f64 = 320.0;
const WHEEL_WIDTH_MM: f64 = 210.0;
const MARGIN_MM: f64 = 120.0;
/// Overhang in front of and behind the axles.
const OVERHANG_MM: f64 = 750.0;
/// Height of the point on the body a suspension leg reaches, when level.
const LEG_TOP_MM: f64 = 780.0;
const VIEW_HEIGHT_MM: f64 = 1800.0;

type Points = Vec<(f64, f64)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Ground,
    Wheel,
    Body,
    Window,
    /// From a wheel's centre to its fixed point on the body.
    SuspensionLeg,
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

fn circle(x: f64, y: f64, radius: f64) -> Points {
    let point = |i: i32| {
        let (sin, cos) = f64::from(i * 15).to_radians().sin_cos();
        (x + radius * cos, y + radius * sin)
    };
    (0..=24).map(point).collect()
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
    let (nose, tail) = (front - OVERHANG_MM, rear + OVERHANG_MM);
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
        (half * 0.92, tail),
    ]);
    drawing.add(Part::Body, &[body]);
    let base = front + 0.32 * geometry.wheelbase_mm;
    let windscreen = mirrored(&[(half * 0.85, base), (half * 0.7, base + 450.0)]);
    let back = rear + 150.0;
    let rear_window = mirrored(&[(half * 0.7, back), (half * 0.8, back + 300.0)]);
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

/// Side and rear views share everything but the outline: two wheels on the
/// ground, and a body whose height above each one follows the suspension.
struct Elevation<'a> {
    width: f64,
    /// Wheel centres, left to right on screen.
    wheels: [f64; 2],
    /// Compression above each of them in mm.
    compression: [f64; 2],
    /// `(x, height)` when level.
    body: &'a [(f64, f64)],
    window: &'a [(f64, f64)],
    wheel: fn(f64, f64) -> Points,
}

impl Elevation<'_> {
    fn draw(&self) -> Drawing {
        let ground = VIEW_HEIGHT_MM - MARGIN_MM;
        let [x0, x1] = self.wheels;
        let [c0, c1] = self.compression;
        // A straight line through both, so the body stays rigid.
        let place = |&(x, height): &(f64, f64)| {
            let compression = c0 + (c1 - c0) * (x - x0) / (x1 - x0);
            (x, ground - height + EXAGGERATION * compression)
        };
        let outline = |points: &[(f64, f64)]| closed(points.iter().map(place).collect());
        let hub = ground - WHEEL_RADIUS_MM;
        let mut drawing = Drawing {
            width: self.width,
            height: VIEW_HEIGHT_MM,
            shapes: Vec::new(),
        };
        drawing.add(Part::Ground, &[vec![(0.0, ground), (self.width, ground)]]);
        drawing.add(Part::Body, &[outline(self.body)]);
        drawing.add(Part::Window, &[outline(self.window)]);
        drawing.add(Part::Wheel, &self.wheels.map(|x| (self.wheel)(x, hub)));
        let leg = |x: f64| vec![(x, hub), place(&(x, LEG_TOP_MM))];
        drawing.add(Part::SuspensionLeg, &self.wheels.map(leg));
        drawing
    }
}

fn mean(a: f64, b: f64) -> f64 {
    f64::midpoint(a, b)
}

/// From the car's right, nose to the right: pitch, dive and squat. `None`
/// without suspension travel.
#[must_use]
pub fn side(pose: &CarPose, geometry: &GeometryConfig) -> Option<Drawing> {
    let PerCorner([fl, fr, rl, rr]) = pose.travel?.change_mm;
    let rear = MARGIN_MM + OVERHANG_MM;
    let front = rear + geometry.wheelbase_mm;
    let along = |share: f64| rear + share * geometry.wheelbase_mm;
    let body = [
        (rear - 700.0, 330.0),
        (rear - OVERHANG_MM, 700.0),
        (rear - 650.0, 1000.0),
        (rear - 330.0, 1420.0),
        (along(0.36), 1450.0),
        (along(0.68), 1000.0),
        (front + 550.0, 830.0),
        (front + OVERHANG_MM, 600.0),
        (front + 700.0, 330.0),
    ];
    let window = [
        (rear - 430.0, 1000.0),
        (rear - 230.0, 1340.0),
        (along(0.34), 1360.0),
        (along(0.59), 1000.0),
    ];
    let view = Elevation {
        width: front + OVERHANG_MM + MARGIN_MM,
        wheels: [rear, front],
        compression: [mean(rl, rr), mean(fl, fr)],
        body: &body,
        window: &window,
        wheel: |x, y| circle(x, y, WHEEL_RADIUS_MM),
    };
    Some(view.draw())
}

/// From behind: roll. The legs are the average of front and rear on each
/// side. `None` without suspension travel.
#[must_use]
pub fn rear(pose: &CarPose, geometry: &GeometryConfig) -> Option<Drawing> {
    let PerCorner([fl, fr, rl, rr]) = pose.travel?.change_mm;
    let track = mean(geometry.front_track_mm, geometry.rear_track_mm);
    let middle = MARGIN_MM + 250.0 + track / 2.0;
    let half = track / 2.0 + 90.0;
    let mirrored = |right: &[(f64, f64)]| -> Points {
        let left = right.iter().rev().map(|&(x, z)| (-x, z));
        let all = right.iter().copied().chain(left);
        all.map(|(x, z)| (middle + x, z)).collect()
    };
    let body = mirrored(&[
        (half * 0.95, 330.0),
        (half, 850.0),
        (half * 0.9, 1000.0),
        (half * 0.68, 1450.0),
    ]);
    let window = mirrored(&[(half * 0.78, 1010.0), (half * 0.6, 1360.0)]);
    let view = Elevation {
        width: 2.0 * middle,
        wheels: [middle - track / 2.0, middle + track / 2.0],
        compression: [mean(fl, rl), mean(fr, rr)],
        body: &body,
        window: &window,
        wheel: |x, y| {
            let (w, r) = (WHEEL_WIDTH_MM / 2.0, WHEEL_RADIUS_MM);
            rectangle(x - w, y - r, x + w, y + r)
        },
    };
    Some(view.draw())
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
            turned(closed(arrow), x, y, -yaw.rad)
        }
        None => circle(x, y, size_px / 3.0),
    };
    Some(svg_path_commands(&[outline]))
}
