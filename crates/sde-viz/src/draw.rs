//! Simple outlines of a [`CarPose`] as SVG path commands.
//!
//! The car's shape is an [`Outline`]. Roll, pitch and camber are a few
//! degrees at most, so the side and axle views show them up to
//! [`EXAGGERATION`] times larger; say so next to the drawing. Suspension
//! travel is to scale: enlarged, a compressed car would sink into the ground.
//! So is the slope of the ground, on which the whole car is turned, and so are
//! wheels that are off it, on a car tipped up by its real angle.

use sde_analysis::{Corner, GeometryConfig, PerCorner};
use sde_gis::{svg_path_commands, Viewport};

use crate::ground::wrapped;
use crate::suspension::{ARM_PIVOT, BALL_JOINT, STRUT_TOP};
use crate::{CarPose, Outline, Steepest};

/// How much larger than life roll, pitch and camber are drawn. Roll and pitch
/// less so where the body would touch the ground.
pub const EXAGGERATION: f64 = 3.0;
/// Front wheel angle drawn for full lock. Illustrative: no log has the angle
/// of the road wheels.
const FULL_LOCK_DEG: f64 = 30.0;

const MARGIN_MM: f64 = 120.0;
/// The body is never drawn lower than this.
const CLEARANCE_MM: f64 = 30.0;
/// Drawings keep room for ground up to this steep, and grow for the moments
/// that are steeper.
const MOST_ROOM_DEG: f64 = 25.0;
/// Room above the roof for a body rising off its wheels.
const VIEW_HEIGHT_MM: f64 = 1950.0;

pub(crate) type Points = Vec<(f64, f64)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// Lines over the ground around the car; see [`crate::scene`].
    Terrain,
    /// The surface of the road there, and lines over it and along its edges.
    Road,
    RoadLines,
    /// The strip the car drove, in the same view.
    Path,
    /// What the car stands on, in the flat views.
    Ground,
    Wheel,
    Body,
    /// Surfaces without lines of their own, of a car drawn in three
    /// dimensions: its body, glass and tyres.
    Skin,
    Glass,
    Tread,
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

/// A [`Drawing`] whose points can still be moved.
struct Sketch {
    width: f64,
    height: f64,
    parts: Vec<(Part, Vec<Points>)>,
}

impl Sketch {
    const fn new(width: f64, height: f64) -> Self {
        Self {
            width,
            height,
            parts: Vec::new(),
        }
    }

    fn add(&mut self, part: Part, lines: &[Points]) {
        self.parts.push((part, lines.to_vec()));
    }

    fn finish(self) -> Drawing {
        let shape = |(part, lines): (Part, Vec<Points>)| Shape {
            part,
            commands: svg_path_commands(&lines),
        };
        Drawing {
            width: self.width,
            height: self.height,
            shapes: self.parts.into_iter().map(shape).collect(),
        }
    }

    /// The car tipped clockwise above the ground and lifted by `up_mm`, or as
    /// far as it takes to stay above the ground. The page grows by what the
    /// car needs beyond the room it had, which is nothing at first, so that it
    /// changes scale only gradually.
    fn tipped(&mut self, clockwise_deg: f64, up_mm: f64) {
        if clockwise_deg == 0.0 && up_mm == 0.0 {
            return;
        }
        /// Left, top, right and bottom of some lines.
        fn extent<'a>(lines: impl Iterator<Item = &'a Points>) -> [f64; 4] {
            const NOTHING: [f64; 4] = [
                f64::INFINITY,
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::NEG_INFINITY,
            ];
            lines.flatten().fold(NOTHING, |[l, t, r, b], &(x, y)| {
                [l.min(x), t.min(y), r.max(x), b.max(y)]
            })
        }
        self.parts.retain(|(part, _)| *part != Part::Ground);
        let lines = |wanted: Option<Part>, parts: &[(Part, Vec<Points>)]| {
            let parts = parts
                .iter()
                .filter(|(part, _)| wanted.is_none_or(|p| p == *part));
            extent(parts.flat_map(|(_, lines)| lines))
        };
        let before = lines(None, &self.parts);
        // A wheel with camber stands with its edge a little below the ground.
        let wheels_low = lines(Some(Part::Wheel), &self.parts)[3].max(GROUND_MM);
        let middle = self.width / 2.0;
        for line in self.parts.iter_mut().flat_map(|(_, lines)| lines) {
            let points = std::mem::take(line);
            *line = turned(points, middle, GROUND_MM, clockwise_deg.to_radians());
        }
        let sunk = (lines(Some(Part::Wheel), &self.parts)[3] - wheels_low)
            .max(lines(Some(Part::Body), &self.parts)[3] - (GROUND_MM - CLEARANCE_MM))
            .max(0.0);
        let up = sunk + up_mm;
        let after = lines(None, &self.parts);
        let left = (before[0] - after[0]).max(0.0);
        let top = (before[1] - (after[1] - up)).max(0.0);
        let right = (after[2] - before[2]).max(0.0);
        for (x, y) in self.parts.iter_mut().flat_map(|(_, lines)| lines).flatten() {
            (*x, *y) = (*x + left, *y + top - up);
        }
        self.width += left + right;
        self.height += top;
        let ground = GROUND_MM + top;
        let line = vec![(0.0, ground), (self.width, ground)];
        self.parts.insert(0, (Part::Ground, vec![line]));
    }

    /// Turned clockwise about its middle, on a page with room to turn it up to
    /// `room_deg` either way. The page has the same size for any angle within
    /// that, so the car keeps its scale from one moment to the next.
    fn turned(mut self, clockwise_deg: f64, room_deg: f64) -> Drawing {
        const STEPS: u32 = 16;
        let most = room_deg.clamp(0.0, MOST_ROOM_DEG).max(clockwise_deg.abs());
        let (old_width, old_height) = (self.width, self.height);
        let extent = |along: f64, across: f64| {
            let at = |step: u32| {
                let angle = (most * f64::from(step) / f64::from(STEPS)).to_radians();
                along * angle.cos() + across * angle.sin()
            };
            (0..=STEPS).map(at).fold(along, f64::max)
        };
        self.width = extent(old_width, old_height);
        self.height = extent(old_height, old_width);
        let (dx, dy) = (
            (self.width - old_width) / 2.0,
            (self.height - old_height) / 2.0,
        );
        let (x, y) = (self.width / 2.0, self.height / 2.0);
        for line in self.parts.iter_mut().flat_map(|(_, lines)| lines) {
            let moved = line.iter().map(|&(px, py)| (px + dx, py + dy)).collect();
            *line = turned(moved, x, y, clockwise_deg.to_radians());
        }
        self.finish()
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
pub fn top(
    pose: &CarPose,
    geometry: &GeometryConfig,
    outline: &Outline,
    peak_mm: Option<f64>,
) -> Drawing {
    const BAR_WIDTH: f64 = 130.0;
    const BAR_GAP: f64 = 130.0;
    const BAR_HALF: f64 = 420.0;
    let (wheel_width, wheel_radius) = (outline.wheel_width, outline.wheel_radius);
    let widest = geometry.front_track_mm.max(geometry.rear_track_mm);
    let side = wheel_width + BAR_GAP + BAR_WIDTH + MARGIN_MM;
    let middle = widest / 2.0 + side;
    let (tail, nose) = outline.side.extent();
    let front = MARGIN_MM + nose - geometry.wheelbase_mm;
    let rear = front + geometry.wheelbase_mm;
    let mut drawing = Sketch::new(2.0 * middle, rear - tail + MARGIN_MM);
    let place = |lines: &[Points]| -> Vec<Points> {
        let on_screen = |&(x, ahead): &(f64, f64)| (middle + x, rear - ahead);
        let line = |l: &Points| closed(l.iter().map(on_screen).collect());
        lines.iter().map(line).collect()
    };
    drawing.add(Part::Body, &place(&outline.top.body));
    drawing.add(Part::Window, &place(&outline.top.windows));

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
    // Over the body, whose arches would hide them and the steering.
    let wheels = Corner::ALL.map(|c| {
        let (x, y, _) = wheel(c);
        let (w, r) = (wheel_width / 2.0, wheel_radius);
        let angle = if c.is_front() { lock.to_radians() } else { 0.0 };
        turned(rectangle(x - w, y - r, x + w, y + r), x, y, angle)
    });
    drawing.add(Part::Wheel, &wheels);

    if let Some((travel, peak)) = pose.travel.zip(peak_mm.filter(|p| *p > 0.0)) {
        let bar = |c: Corner| {
            let (_, y, sign) = wheel(c);
            let inner = middle + sign * (widest / 2.0 + wheel_width / 2.0 + BAR_GAP);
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
    drawing.finish()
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

/// Where a point of the body goes when it stands on two wheels, `sunk` mm
/// below level and leaning by `lean_deg` towards the second wheel. It sinks to
/// scale, and leans enlarged as far as `outline` stays above the ground. A
/// straight line through both wheels keeps it rigid. Takes `(x, height)` when
/// level, as `outline` is given, and gives screen coordinates.
fn body_on(
    wheels: [f64; 2],
    sunk: f64,
    lean_deg: f64,
    outline: &[(f64, f64)],
) -> impl Fn((f64, f64)) -> (f64, f64) {
    /// Not reached by a car on its wheels, however they are sprung.
    const MOST_LEAN_DEG: f64 = 45.0;
    let middle = mean(wheels[0], wheels[1]);
    let slope = lean_deg
        .clamp(-MOST_LEAN_DEG, MOST_LEAN_DEG)
        .to_radians()
        .tan();
    let lean = outline
        .iter()
        .map(|&(x, height)| (height - sunk - CLEARANCE_MM, slope * (x - middle)))
        .filter(|&(_, drop)| drop > 0.0)
        .map(|(room, drop)| room / drop)
        .fold(EXAGGERATION, f64::min)
        .max(1.0);
    let height_at = move |x: f64, height: f64| height - sunk - lean * slope * (x - middle);
    // On its bump stops the car can be lower than the outline allows.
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
/// sinks by the average of its two wheels, and is off the ground if both are.
/// The car stands on the slope of the ground, if known. `None` without
/// suspension travel.
#[must_use]
pub fn side(
    pose: &CarPose,
    geometry: &GeometryConfig,
    outline: &Outline,
    steepest: Steepest,
) -> Option<Drawing> {
    let PerCorner([fl, fr, rl, rr]) = pose.travel?.change_mm;
    let tipped_up = pose.lift.map_or(0.0, |l| l.pitch_deg);
    let nose_down = tipped_up - pose.body?.pitch_deg;
    let (tail, nose) = outline.side.extent();
    let rear = MARGIN_MM - tail;
    let front = rear + geometry.wheelbase_mm;
    let on_page = |lines: &[Points]| -> Vec<Points> {
        let line = |l: &Points| l.iter().map(|&(x, height)| (rear + x, height)).collect();
        lines.iter().map(line).collect()
    };
    let body = on_page(&outline.side.body);
    let sunk = mean(mean(rl, rr), mean(fl, fr));
    let place = body_on([rear, front], sunk, nose_down, &body.concat());
    let placed = |lines: Vec<Points>| -> Vec<Points> {
        let line = |l: Points| closed(l.into_iter().map(&place).collect());
        lines.into_iter().map(line).collect()
    };

    let hub = GROUND_MM - outline.wheel_radius;
    let width = rear + nose + MARGIN_MM;
    let mut drawing = Sketch::new(width, VIEW_HEIGHT_MM);
    drawing.add(Part::Ground, &[vec![(0.0, GROUND_MM), (width, GROUND_MM)]]);
    drawing.add(Part::Body, &placed(body));
    drawing.add(Part::Window, &placed(on_page(&outline.side.windows)));
    drawing.add(
        Part::Wheel,
        &[rear, front].map(|x| circle(x, hub, outline.wheel_radius)),
    );
    let struts = [rear, front].map(|x| strut((x, hub), place((x, STRUT_TOP.1 + 60.0))));
    drawing.add(Part::Strut, &struts);
    // The nose is on the right, so nose up and uphill are counter-clockwise.
    drawing.tipped(-tipped_up, 0.0);
    let uphill = pose.ground.map_or(0.0, |g| g.slope_deg);
    Some(drawing.turned(-uphill, steepest.slope_deg))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axle {
    Front,
    Rear,
}

/// One axle from behind: travel of both its wheels, the body's lean above
/// them, and camber. The suspension is the generic one camber is estimated
/// on. The car stands on the bank of the ground below this axle, if known, with the wheels
/// that are off it at their height. `None` without suspension travel.
#[must_use]
pub fn axle(
    pose: &CarPose,
    geometry: &GeometryConfig,
    outline: &Outline,
    axle: Axle,
    steepest: Steepest,
) -> Option<Drawing> {
    let (travel, body) = (pose.travel?, pose.body?);
    let (left, right, track, roll, tipped_up) = match axle {
        Axle::Front => (
            Corner::FrontLeft,
            Corner::FrontRight,
            geometry.front_track_mm,
            body.front_roll_deg,
            pose.lift.map_or(0.0, |l| l.front_roll_deg),
        ),
        Axle::Rear => (
            Corner::RearLeft,
            Corner::RearRight,
            geometry.rear_track_mm,
            body.rear_roll_deg,
            pose.lift.map_or(0.0, |l| l.rear_roll_deg),
        ),
    };
    // Each axle has its own bank, so that the body leans alike in both views.
    let bank = pose
        .ground
        .map_or(0.0, |g| g.bank_deg + wrapped(body.roll_deg - roll));
    let lower_wheel = pose
        .lift
        .map_or(0.0, |l| l.height_mm.get(left).min(*l.height_mm.get(right)));
    let middle = MARGIN_MM + 250.0 + track / 2.0;
    let wheels = [middle - track / 2.0, middle + track / 2.0];
    let compression = [left, right].map(|c| *travel.change_mm.get(c));
    let camber = [left, right].map(|c| pose.camber.map_or(0.0, |v| *v.deg.get(c)));
    let on_page = |lines: &[Points]| -> Vec<Points> {
        let line = |l: &Points| l.iter().map(|&(x, height)| (middle + x, height)).collect();
        lines.iter().map(line).collect()
    };
    let body = on_page(&outline.back.body);
    let sunk = mean(compression[0], compression[1]);
    let place = body_on(wheels, sunk, wrapped(roll - tipped_up), &body.concat());
    let placed = |lines: Vec<Points>| -> Vec<Points> {
        let line = |l: Points| closed(l.into_iter().map(&place).collect());
        lines.into_iter().map(line).collect()
    };

    let width = 2.0 * middle;
    let mut drawing = Sketch::new(width, VIEW_HEIGHT_MM);
    drawing.add(Part::Ground, &[vec![(0.0, GROUND_MM), (width, GROUND_MM)]]);
    drawing.add(Part::Body, &placed(body));
    drawing.add(Part::Window, &placed(on_page(&outline.back.windows)));

    // Outwards on screen, for the left and the right wheel.
    let sides = [(0, -1.0), (1, 1.0)];
    // Tips the wheel about its contact patch, so it stays on the ground.
    let tipped = |i: usize, outward: f64, points: Points| {
        let angle = outward * (EXAGGERATION * camber[i]).to_radians();
        turned(points, wheels[i], GROUND_MM, angle)
    };
    let tyres = sides.map(|(i, outward)| {
        let (x, w) = (wheels[i], outline.wheel_width / 2.0);
        let upright = rectangle(
            x - w,
            GROUND_MM - 2.0 * outline.wheel_radius,
            x + w,
            GROUND_MM,
        );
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
    // Left is left, so higher on the left is clockwise.
    drawing.tipped(tipped_up, lower_wheel);
    Some(drawing.turned(bank, steepest.bank_deg))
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
