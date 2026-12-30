//! The car on its road in three dimensions, seen from behind and above.
//!
//! Everything is to scale and at its real angle, unlike the flat views in
//! [`crate::draw`]. The ground comes from the stage's own mesh where that can
//! be read. The strip of road the car drove is there on every stage.

use sde_analysis::{GeometryConfig, PerCorner};
use sde_gis::{svg_path_commands, GroundMesh, RoadSurface};

use crate::draw::{Drawing, Part, Points, Shape};
use crate::{CarPose, HeightOf, Outline, Road, Station};

type Point = [f64; 3];

/// From the car to the camera, back, to the left and up, in metres. From the
/// side, so that pitch shows as well as roll.
const BACK_M: f64 = 6.2;
const ASIDE_M: f64 = 3.6;
const UP_M: f64 = 2.6;
const EYE_ABOVE_M: f64 = 1.2;
/// The camera looks at a point this far ahead of the car and above the road.
const AHEAD_M: f64 = 1.6;
const TARGET_UP_M: f64 = 0.4;
/// Half the width of the page is this wide at a distance of 1.
const HALF_VIEW: f64 = 0.62;
/// Nothing nearer to the camera is drawn.
const NEAR_M: f64 = 1.0;

/// Lines of the ground are this far apart and reach this far around a point
/// ahead of the car.
const GRID_M: f64 = 1.0;
const GRID_REACH: i32 = 22;
const GRID_AHEAD_M: f64 = 13.0;
/// Two neighbouring points of the ground further apart in height than this are
/// on different things, such as the road and a wall beside it.
const STEP_M: f64 = 1.5;
/// Ground this far above the car's is a roof, a tree or a bridge.
const OVERHEAD_M: f64 = 2.0;
/// How steeply the ground may rise away from the car and still be ground.
const RISE: f64 = 0.5;
/// The strip of road is shown this far back and ahead.
const STRIP_BACK_M: f64 = 12.0;
const STRIP_AHEAD_M: f64 = 60.0;
const RUNG_M: f64 = 2.0;

/// What there is to show around the car.
#[derive(Clone, Copy, Default)]
pub struct Surroundings<'a> {
    pub ground: Option<&'a GroundMesh>,
    /// Which of the ground is road.
    pub surface: Option<&'a RoadSurface>,
    /// The road as driven.
    pub road: Option<&'a Road>,
}

/// The car at one moment on a page of `width` by `height`. `None` if the
/// recording does not have where it is, where it points and how high.
#[must_use]
pub fn scene(
    pose: &CarPose,
    geometry: &GeometryConfig,
    outline: &Outline,
    around: Surroundings<'_>,
    [width, height]: [f64; 2],
) -> Option<Drawing> {
    let at = pose.position?;
    let yaw = pose.yaw?.rad;
    let here = around.road.and_then(|road| nearest(road, at.distance_m));
    let recorded = here.map(|s| s.height_m).or(at.elevation_m)?;
    let below = around
        .ground
        .and_then(|g| g.surface_at(at.x, at.y, recorded, OVERHEAD_M))
        .map(|p| p.height_m);
    let base = below.unwrap_or(recorded);
    // A strip at the height of the car itself is moved down to the ground, by
    // as much as it is off here.
    let lower = match around.road {
        Some(road) if road.height_of == HeightOf::Car => recorded - base,
        _ => 0.0,
    };

    let (sin, cos) = yaw.sin_cos();
    let mut eye = [
        at.x - BACK_M * cos - ASIDE_M * sin,
        at.y - BACK_M * sin + ASIDE_M * cos,
        base + UP_M,
    ];
    // Not inside a bank beside the road.
    let below_eye = around
        .ground
        .and_then(|g| g.surface_at(eye[0], eye[1], base, OVERHEAD_M + UP_M));
    if let Some(ground) = below_eye {
        eye[2] = eye[2].max(ground.height_m + EYE_ABOVE_M);
    }
    let target = [
        at.x + AHEAD_M * cos,
        at.y + AHEAD_M * sin,
        base + TARGET_UP_M,
    ];
    let camera = Camera::new(eye, target, width, height);

    let mut shapes = Vec::new();
    let mut add = |part: Part, lines: &[Points]| {
        if !lines.is_empty() {
            shapes.push(Shape {
                part,
                commands: svg_path_commands(lines),
            });
        }
    };
    if let Some(ground) = around.ground {
        let middle = [at.x + GRID_AHEAD_M * cos, at.y + GRID_AHEAD_M * sin];
        let grid = Grid::new(ground, around.surface, middle, [at.x, at.y, base]);
        let (terrain, on_road) = grid.lines();
        let (road, edges) = grid.road();
        add(Part::Terrain, &camera.lines(&terrain));
        add(Part::Road, &facing(camera.areas(&road)));
        add(Part::RoadLines, &camera.lines(&[on_road, edges].concat()));
    }
    if let Some(road) = around.road {
        add(
            Part::Path,
            &camera.lines(&strip(road, at.distance_m, lower)),
        );
    }
    let car = Car::new(pose, geometry, outline, [at.x, at.y, base], yaw)?;
    for (part, lines) in car.shapes(eye) {
        add(part, &facing(camera.lines(&lines)));
    }
    Some(Drawing {
        width,
        height,
        shapes,
    })
}

/// All wound the same way, so that surfaces that overlap in one shape do not
/// cancel each other out.
fn facing(mut lines: Vec<Points>) -> Vec<Points> {
    for line in &mut lines {
        let twice_area: f64 = line
            .windows(2)
            .map(|w| w[0].0 * w[1].1 - w[1].0 * w[0].1)
            .sum();
        if twice_area < 0.0 {
            line.reverse();
        }
    }
    lines
}

fn nearest(road: &Road, distance_m: f64) -> Option<&Station> {
    let gap = |s: &Station| (s.distance_m - distance_m).abs();
    road.pieces
        .iter()
        .flat_map(|piece| {
            let after = piece.partition_point(|s| s.distance_m < distance_m);
            piece[after.saturating_sub(1)..].iter().take(2)
        })
        .min_by(|a, b| gap(a).total_cmp(&gap(b)))
        .filter(|s| gap(s) <= 2.0 * road.spacing_m)
}

/// Points a metre apart on the ground. The meshes themselves are too uneven to
/// draw: from triangles of 50 m to thousands on a few metres.
struct Grid<'a> {
    ground: &'a GroundMesh,
    surface: Option<&'a RoadSurface>,
    car: Point,
    /// By row, then column.
    points: Vec<Vec<Option<Spot>>>,
    /// Where the edge of the road crosses from a point to the next one in its
    /// row, and in its column.
    across: Vec<Vec<Option<Point>>>,
    along: Vec<Vec<Option<Point>>>,
}

#[derive(Clone, Copy)]
struct Spot {
    at: Point,
    on_road: bool,
}

impl<'a> Grid<'a> {
    fn new(
        ground: &'a GroundMesh,
        surface: Option<&'a RoadSurface>,
        middle: [f64; 2],
        car: Point,
    ) -> Self {
        let mut grid = Self {
            ground,
            surface,
            car,
            points: Vec::new(),
            across: Vec::new(),
            along: Vec::new(),
        };
        let first = middle.map(|v| (v / GRID_M).round());
        let place = |i: i32, axis: usize| (first[axis] + f64::from(i - GRID_REACH)) * GRID_M;
        let count = 2 * GRID_REACH + 1;
        let spot = |column: i32, row: i32| {
            let (x, y) = (place(column, 0), place(row, 1));
            let reach = (x - middle[0]).hypot(y - middle[1]);
            (reach <= f64::from(GRID_REACH) * GRID_M)
                .then(|| grid.spot(x, y))
                .flatten()
        };
        let points: Vec<Vec<Option<Spot>>> = (0..count)
            .map(|row| (0..count).map(|column| spot(column, row)).collect())
            .collect();
        grid.points = points;
        let size = grid.points.len();
        let edges = |down: usize, right: usize| -> Vec<Vec<Option<Point>>> {
            let edge = |row: usize, column: usize| {
                let to = grid.points.get(row + down)?.get(column + right)?;
                grid.road_edge(grid.points[row][column]?, (*to)?)
            };
            (0..size)
                .map(|row| (0..size).map(|column| edge(row, column)).collect())
                .collect()
        };
        let (across, along) = (edges(0, 1), edges(1, 0));
        (grid.across, grid.along) = (across, along);
        grid
    }

    fn spot(&self, x: f64, y: f64) -> Option<Spot> {
        let away = (x - self.car[0]).hypot(y - self.car[1]);
        let above = OVERHEAD_M + RISE * away;
        let on = self.ground.surface_at(x, y, self.car[2], above)?;
        Some(Spot {
            at: [x, y, on.height_m],
            on_road: self.surface.is_some_and(|s| s.contains(on.part)),
        })
    }

    /// Where the road ends between two points, if one of them is on it.
    fn road_edge(&self, a: Spot, b: Spot) -> Option<Point> {
        if a.on_road == b.on_road || !joined(a.at, b.at) {
            return None;
        }
        let (mut on, mut off) = if a.on_road {
            (a.at, b.at)
        } else {
            (b.at, a.at)
        };
        // To 6 cm.
        for _ in 0..4 {
            let half = [0, 1, 2].map(|i| f64::midpoint(on[i], off[i]));
            match self.spot(half[0], half[1]) {
                Some(spot) if spot.on_road => on = spot.at,
                _ => off = half,
            }
        }
        Some(on)
    }

    /// Along the rows and columns: over the ground, and over the road.
    fn lines(&self) -> (Vec<Vec<Point>>, Vec<Vec<Point>>) {
        let (mut terrain, mut road) = (Vec::new(), Vec::new());
        let mut follow = |along: &mut dyn Iterator<Item = (Option<Spot>, Option<Point>)>| {
            let mut line: Vec<Point> = Vec::new();
            let mut on_road = false;
            // The edge of the road between the last point and this one.
            let mut edge = None;
            for (spot, next_edge) in along {
                let mut end = |line: &mut Vec<Point>, on_road: bool| {
                    let line = std::mem::take(line);
                    if line.len() > 1 {
                        if on_road { &mut road } else { &mut terrain }.push(line);
                    }
                };
                let goes_on = spot
                    .zip(line.last())
                    .is_some_and(|(spot, last)| joined(spot.at, *last));
                if !goes_on {
                    end(&mut line, on_road);
                }
                if let Some(spot) = spot {
                    if spot.on_road != on_road {
                        line.extend(edge.filter(|_| goes_on));
                        end(&mut line, on_road);
                        line.extend(edge.filter(|_| goes_on));
                        on_road = spot.on_road;
                    }
                    line.push(spot.at);
                }
                edge = next_edge;
            }
            if line.len() > 1 {
                if on_road { &mut road } else { &mut terrain }.push(line);
            }
        };
        for i in 0..self.points.len() {
            let row = self.points[i].iter().zip(&self.across[i]);
            follow(&mut row.map(|(spot, edge)| (*spot, *edge)));
            let column = self.points.iter().zip(&self.along);
            follow(&mut column.map(|(spots, edges)| (spots[i], edges[i])));
        }
        (terrain, road)
    }

    /// The surface of the road, one piece per square, and its edges.
    fn road(&self) -> (Vec<Vec<Point>>, Vec<Vec<Point>>) {
        let (mut areas, mut edges) = (Vec::new(), Vec::new());
        for row in 1..self.points.len() {
            for column in 1..self.points.len() {
                // Around the square, with what is between each corner and the
                // next.
                let (r, c) = (row - 1, column - 1);
                let corners = [
                    (self.points[r][c], self.across[r][c]),
                    (self.points[r][column], self.along[r][column]),
                    (self.points[row][column], self.across[row][c]),
                    (self.points[row][c], self.along[r][c]),
                ];
                let mut area = Vec::new();
                let mut crossed = Vec::new();
                for (corner, edge) in corners {
                    area.extend(corner.filter(|spot| spot.on_road).map(|spot| spot.at));
                    area.extend(edge);
                    crossed.extend(edge);
                }
                let whole = corners.iter().all(|(corner, _)| corner.is_some());
                let level = area.windows(2).all(|w| joined(w[0], w[1]));
                if whole && level && area.len() > 2 {
                    areas.push(closed(area));
                    if crossed.len() == 2 {
                        edges.push(crossed);
                    }
                }
            }
        }
        (areas, edges)
    }
}

/// Whether two neighbouring points are on the same thing.
fn joined(a: Point, b: Point) -> bool {
    (a[2] - b[2]).abs() <= STEP_M
}

/// Both edges of the road as driven, and rungs between them.
fn strip(road: &Road, distance_m: f64, lower: f64) -> Vec<Vec<Point>> {
    let down = |[x, y, z]: Point| [x, y, z - lower];
    let mut lines = Vec::new();
    for piece in &road.pieces {
        let from = piece.partition_point(|s| s.distance_m < distance_m - STRIP_BACK_M);
        let to = piece.partition_point(|s| s.distance_m <= distance_m + STRIP_AHEAD_M);
        let near = &piece[from..to];
        if near.len() < 2 {
            continue;
        }
        lines.push(near.iter().map(|s| down(s.left)).collect());
        lines.push(near.iter().map(|s| down(s.right)).collect());
        // At fixed places on the road, so that they pass by with it.
        let mut last = None;
        for s in near {
            let rung = (s.distance_m / RUNG_M).floor();
            if last.is_some_and(|l| l != rung) {
                lines.push(vec![down(s.left), down(s.right)]);
            }
            last = Some(rung);
        }
    }
    lines
}

/// Lower edge of the body between its sides.
const BUMPER_M: f64 = 0.3;

struct Camera {
    eye: Point,
    ahead: Point,
    right: Point,
    up: Point,
    page: [f64; 2],
}

impl Camera {
    fn new(eye: Point, target: Point, width: f64, height: f64) -> Self {
        let ahead = unit(minus(target, eye));
        let right = unit(cross(ahead, [0.0, 0.0, 1.0]));
        Self {
            eye,
            ahead,
            right,
            up: cross(right, ahead),
            page: [width, height],
        }
    }

    /// Closed lines as they appear on the page, without those that come too
    /// near.
    fn areas(&self, areas: &[Vec<Point>]) -> Vec<Points> {
        let ahead = |p: &Point| dot(minus(*p, self.eye), self.ahead) >= NEAR_M;
        let whole = areas.iter().filter(|area| area.iter().all(ahead));
        self.lines(&whole.cloned().collect::<Vec<_>>())
    }

    /// Lines as they appear on the page, cut where they come too near.
    fn lines(&self, lines: &[Vec<Point>]) -> Vec<Points> {
        let mut seen = Vec::new();
        for line in lines {
            let mut part: Points = Vec::new();
            let mut last: Option<Point> = None;
            for &p in line {
                let v = minus(p, self.eye);
                let now = [dot(v, self.right), dot(v, self.up), dot(v, self.ahead)];
                if let Some(before) = last {
                    let (a, b) = (before[2] >= NEAR_M, now[2] >= NEAR_M);
                    if a != b {
                        let share = (NEAR_M - before[2]) / (now[2] - before[2]);
                        let cut = [0, 1, 2].map(|i| before[i] + (now[i] - before[i]) * share);
                        part.push(self.on_page(cut));
                    }
                    if !b {
                        seen.push(std::mem::take(&mut part));
                    }
                }
                if now[2] >= NEAR_M {
                    part.push(self.on_page(now));
                }
                last = Some(now);
            }
            seen.push(part);
        }
        let visible = |line: &Points| {
            let [width, height] = self.page;
            let outside = |f: &dyn Fn(&(f64, f64)) -> bool| line.iter().all(f);
            line.len() > 1
                && !outside(&|p| p.0 < 0.0)
                && !outside(&|p| p.0 > width)
                && !outside(&|p| p.1 < 0.0)
                && !outside(&|p| p.1 > height)
        };
        seen.retain(visible);
        seen
    }

    fn on_page(&self, [right, up, ahead]: Point) -> (f64, f64) {
        let [width, height] = self.page;
        let scale = width / 2.0 / HALF_VIEW / ahead;
        (width / 2.0 + right * scale, height / 2.0 - up * scale)
    }
}

/// Directions of something that stands turned and tipped: ahead, left, up.
#[derive(Clone, Copy)]
struct Frame {
    origin: Point,
    axes: [Point; 3],
}

impl Frame {
    /// Pitch is positive nose up, and roll with the left side up.
    fn new(origin: Point, yaw: f64, pitch_deg: f64, roll_deg: f64) -> Self {
        let (sin_yaw, cos_yaw) = yaw.sin_cos();
        let (sin_pitch, cos_pitch) = pitch_deg.to_radians().sin_cos();
        let (sin_roll, cos_roll) = roll_deg.to_radians().sin_cos();
        let ahead = [cos_yaw * cos_pitch, sin_yaw * cos_pitch, sin_pitch];
        let level = [-sin_yaw, cos_yaw, 0.0];
        let above = cross(ahead, level);
        let mix = |a: Point, s: f64, b: Point, t: f64| [0, 1, 2].map(|i| a[i] * s + b[i] * t);
        Self {
            origin,
            axes: [
                ahead,
                mix(level, cos_roll, above, sin_roll),
                mix(above, cos_roll, level, -sin_roll),
            ],
        }
    }

    /// `[ahead, left, up]` in metres.
    fn place(&self, local: Point) -> Point {
        [0, 1, 2].map(|i| self.origin[i] + (0..3).map(|n| self.axes[n][i] * local[n]).sum::<f64>())
    }
}

/// The car, between its wheels.
struct Car<'a> {
    body: Frame,
    wheels: Frame,
    outline: &'a Outline,
    wheelbase: f64,
    tracks: [f64; 2],
    /// Where the body sits on the wheels when level, moved by its travel.
    sunk: f64,
}

impl<'a> Car<'a> {
    fn new(
        pose: &CarPose,
        geometry: &GeometryConfig,
        outline: &'a Outline,
        base: Point,
        yaw: f64,
    ) -> Option<Self> {
        let attitude = pose.attitude?;
        let (slope, bank) = pose.ground.map_or_else(
            // On its roof there is no telling. The wheels stay with the body.
            || (attitude.pitch_deg, attitude.roll_deg),
            |g| (g.slope_deg, g.bank_deg),
        );
        // The plane through the bottoms of the wheels: on the ground, or
        // tipped up from it.
        let (tip_pitch, tip_roll) = pose.lift.map_or((0.0, 0.0), |l| {
            (
                l.pitch_deg,
                f64::midpoint(l.front_roll_deg, l.rear_roll_deg),
            )
        });
        let wheelbase = geometry.wheelbase_mm / 1000.0;
        let tracks = [geometry.front_track_mm, geometry.rear_track_mm].map(|mm| mm / 1000.0);
        let ground = match pose.ground {
            Some(_) => Frame::new(base, yaw, slope, bank),
            None => Frame::new(base, yaw, 0.0, 0.0),
        };
        let mut wheels = Frame::new(base, yaw, slope + tip_pitch, bank + tip_roll);
        let mut body = Frame::new(base, yaw, attitude.pitch_deg, attitude.roll_deg);
        // Lifted until nothing is below the ground any more.
        let corners = [-0.5, 0.5]
            .into_iter()
            .flat_map(|end| [-0.5, 0.5].map(|side| [end * wheelbase, side * tracks[0], 0.0]));
        let roof = outline.roof_mm() / 1000.0;
        let depth = |frame: &Frame, p: Point| -dot(minus(frame.place(p), base), ground.axes[2]);
        let deepest = corners
            .flat_map(|p| [depth(&wheels, p), depth(&body, [p[0], 0.8 * p[1], roof])])
            .fold(0.0, f64::max);
        for frame in [&mut wheels, &mut body] {
            frame.origin = [0, 1, 2].map(|i| frame.origin[i] + deepest * ground.axes[2][i]);
        }
        let sunk = pose.travel.map_or(0.0, |t| {
            let PerCorner(change) = t.change_mm;
            change.iter().sum::<f64>() / 4000.0
        });
        Some(Self {
            body,
            wheels,
            outline,
            wheelbase,
            tracks,
            sunk,
        })
    }

    /// From back to front.
    fn shapes(&self, eye: Point) -> Vec<(Part, Vec<Vec<Point>>)> {
        let half = self.outline.half_width_mm() / 1000.0;
        let on_side = |line: &Points, left: f64| -> Vec<Point> {
            line.iter()
                .map(|&(ahead, up)| {
                    // The outline's origin is the rear axle.
                    let ahead = ahead / 1000.0 - self.wheelbase / 2.0;
                    let up = up / 1000.0 - self.sunk;
                    // The cabin is narrower at the roof.
                    let tuck = 1.0 - 0.22 * ((up - 0.85) / 0.55).clamp(0.0, 1.0);
                    self.body.place([ahead, left * half * tuck, up])
                })
                .collect()
        };
        let left_is_far = {
            let to_eye = minus(eye, self.body.origin);
            dot(to_eye, self.body.axes[1]) < 0.0
        };
        let sides = if left_is_far {
            [1.0, -1.0]
        } else {
            [-1.0, 1.0]
        };
        let side = |left: f64, lines: &[Points]| -> Vec<Vec<Point>> {
            lines.iter().map(|l| closed(on_side(l, left))).collect()
        };
        let body = &self.outline.side.body;
        let windows = &self.outline.side.windows;
        // The skin between both sides, one panel per piece of the outline. Only
        // those facing the camera are drawn, so that they hide the inside.
        let mut skin = Vec::new();
        let mut glass = Vec::new();
        for line in body {
            let (a, b) = (on_side(line, 1.0), on_side(line, -1.0));
            let middle = self.body.place([0.0, 0.0, 0.6]);
            for i in 0..a.len() {
                let next = (i + 1) % a.len();
                let panel = [a[i], a[next], b[next], b[i]];
                let centre = [0, 1, 2].map(|n| panel.iter().map(|p| p[n]).sum::<f64>() / 4.0);
                let mut normal = cross(minus(panel[1], panel[0]), minus(panel[3], panel[0]));
                if dot(normal, minus(centre, middle)) < 0.0 {
                    normal = normal.map(|v| -v);
                }
                if dot(normal, minus(eye, centre)) <= 0.0 {
                    continue;
                }
                let steep = {
                    let up = dot(normal, self.body.axes[2]) / dot(normal, normal).sqrt();
                    (0.15..0.93).contains(&up)
                };
                let high = dot(minus(centre, self.body.origin), self.body.axes[2]) > 0.95;
                // Bumpers end above the ground, and the floor is not worth showing.
                if dot(minus(centre, self.body.origin), self.body.axes[2]) < BUMPER_M {
                    continue;
                }
                let list = if steep && high { &mut glass } else { &mut skin };
                list.push(closed(panel.to_vec()));
            }
        }
        let wheels = |left: f64| -> [Vec<Vec<Point>>; 2] {
            let ends = [(0.5, self.tracks[0]), (-0.5, self.tracks[1])];
            let [front, rear] =
                ends.map(|(end, track)| self.wheel(end * self.wheelbase, left * track / 2.0, eye));
            [[front.0, rear.0].concat(), vec![front.1, rear.1]]
        };
        let [far_tread, far_face] = wheels(sides[0]);
        let [near_tread, near_face] = wheels(sides[1]);
        vec![
            (Part::Tread, far_tread),
            (Part::Wheel, far_face),
            (Part::Body, side(sides[0], body)),
            (Part::Skin, skin),
            (Part::Glass, glass),
            (Part::Body, side(sides[1], body)),
            (Part::Window, side(sides[1], windows)),
            (Part::Tread, near_tread),
            (Part::Wheel, near_face),
        ]
    }

    /// The tread of a wheel, and its face on the camera's side.
    fn wheel(&self, ahead: f64, left: f64, eye: Point) -> (Vec<Vec<Point>>, Vec<Point>) {
        const STEPS: u32 = 20;
        let radius = self.outline.wheel_radius / 1000.0;
        let half = self.outline.wheel_width / 2000.0;
        let face = |aside: f64| -> Vec<Point> {
            (0..STEPS)
                .map(|i| {
                    let angle = std::f64::consts::TAU * f64::from(i) / f64::from(STEPS);
                    self.wheels.place([
                        ahead + radius * angle.sin(),
                        left + aside,
                        radius * (1.0 - angle.cos()),
                    ])
                })
                .collect()
        };
        let middle = self.wheels.place([ahead, left, radius]);
        let near = half * dot(minus(eye, middle), self.wheels.axes[1]).signum();
        let (a, b) = (face(near), face(-near));
        let mut tread: Vec<Vec<Point>> = (0..a.len())
            .map(|i| {
                let next = (i + 1) % a.len();
                closed(vec![a[i], a[next], b[next], b[i]])
            })
            .collect();
        tread.push(closed(b));
        (tread, closed(a))
    }
}

fn closed(mut line: Vec<Point>) -> Vec<Point> {
    line.extend(line.first().copied());
    line
}

fn minus(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: Point, b: Point) -> Point {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn unit(a: Point) -> Point {
    let length = dot(a, a).sqrt();
    a.map(|v| v / length)
}
