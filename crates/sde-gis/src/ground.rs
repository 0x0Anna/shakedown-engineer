//! The ground as triangles, and quick answers to what lies at a place.
//!
//! [`GroundMesh`] knows nothing of any game. It takes `[x, y, height]` in the
//! map's axes (see the crate documentation) and triangles as three indices.
//!
//! # Precision
//!
//! Vertices are kept as the `f32` they come in, because that is what both
//! games store: nothing is lost, and moving them to a nearer origin would only
//! round once more. The steps of an `f32` are 0.5 mm at 4 to 8 km from the
//! origin and 1 mm up to 16 km. All arithmetic is in `f64`.

use crate::TrackPath;

/// Beyond this a coordinate is damage, not a place.
const FARTHEST_M: f32 = 1.0e6;
/// How far outside its edges a triangle still counts, so that no point falls
/// between two of them.
const EDGE_M: f64 = 0.001;
/// Upward part of the normal below which a triangle is a wall and has no
/// height of its own: steeper than 84 degrees.
const WALL: f64 = 0.1;
const MAX_CELLS: f64 = 16.0 * 1024.0 * 1024.0;

/// The surroundings of a driven line, to keep only the ground near it.
#[derive(Debug, Clone)]
pub struct Corridor {
    low: [f64; 2],
    cell: f64,
    columns: usize,
    rows: usize,
    /// For the corner of each cell, how many cells left of and below it are
    /// near the line. Four of them tell whether a rectangle has any.
    sums: Vec<u32>,
}

impl Corridor {
    /// Everything within `radius_m` of the path, and a little more.
    #[must_use]
    pub fn along(path: &TrackPath, radius_m: f64) -> Self {
        Self::around(path.points.iter().map(|p| [p.x, p.y]), radius_m)
    }

    /// Everything within `radius_m` of any of the points. For a line, they
    /// have to be closer together than the radius.
    #[must_use]
    pub fn around(points: impl IntoIterator<Item = [f64; 2]>, radius_m: f64) -> Self {
        let radius = radius_m.max(0.1);
        let mut points: Vec<[f64; 2]> = points.into_iter().collect();
        let limit = f64::from(FARTHEST_M);
        points.retain(|p| p.iter().all(|v| v.abs() <= limit));
        let mut low = [f64::INFINITY; 2];
        let mut high = [f64::NEG_INFINITY; 2];
        for p in &points {
            for axis in 0..2 {
                low[axis] = low[axis].min(p[axis] - radius);
                high[axis] = high[axis].max(p[axis] + radius);
            }
        }
        if points.is_empty() {
            (low, high) = ([0.0; 2], [0.0; 2]);
        }
        let size = [high[0] - low[0], high[1] - low[1]];
        // At most about four million cells.
        let cell = (radius / 2.0)
            .max((size[0] * size[1] / 4.0e6).sqrt())
            .max(size[0].max(size[1]) / 1.0e6);
        let (columns, rows) = (index(size[0] / cell) + 1, index(size[1] / cell) + 1);

        let mut near = vec![false; columns * rows];
        for p in &points {
            let at = |axis: usize, offset: f64| (p[axis] + offset - low[axis]) / cell;
            for row in index(at(1, -radius))..=index(at(1, radius)).min(rows - 1) {
                for column in index(at(0, -radius))..=index(at(0, radius)).min(columns - 1) {
                    let gap = |at: f64, from: usize| {
                        let from = from as f64;
                        (from - at).max(at - from - 1.0).max(0.0) * cell
                    };
                    if gap(at(0, 0.0), column).hypot(gap(at(1, 0.0), row)) <= radius {
                        near[row * columns + column] = true;
                    }
                }
            }
        }

        let mut sums = vec![0; (columns + 1) * (rows + 1)];
        for row in 0..rows {
            let mut so_far = 0;
            for column in 0..columns {
                so_far += u32::from(near[row * columns + column]);
                let above = (row + 1) * (columns + 1) + column + 1;
                sums[above] = sums[above - columns - 1] + so_far;
            }
        }
        if points.is_empty() {
            sums.fill(0);
        }
        Self {
            low,
            cell,
            columns,
            rows,
            sums,
        }
    }

    /// Whether any of it lies in a rectangle.
    fn touches(&self, low: [f64; 2], high: [f64; 2]) -> bool {
        let first = |axis: usize| (low[axis] - self.low[axis]) / self.cell;
        let last = |axis: usize| (high[axis] - self.low[axis]) / self.cell;
        if last(0) < 0.0 || last(1) < 0.0 {
            return false;
        }
        let (left, right) = (index(first(0)), index(last(0)).min(self.columns - 1) + 1);
        let (bottom, top) = (index(first(1)), index(last(1)).min(self.rows - 1) + 1);
        if left >= right || bottom >= top {
            return false;
        }
        let sum = |column: usize, row: usize| self.sums[row * (self.columns + 1) + column];
        sum(right, top) + sum(left, bottom) > sum(left, top) + sum(right, bottom)
    }

    fn high(&self) -> [f64; 2] {
        [
            self.low[0] + self.columns as f64 * self.cell,
            self.low[1] + self.rows as f64 * self.cell,
        ]
    }
}

/// A whole number from a number of cells; 0 for anything below.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn index(cells: f64) -> usize {
    cells as usize
}

/// Collects the triangles for a [`GroundMesh`], one part at a time, so that
/// the source of a large mesh need not be in memory twice.
#[derive(Debug, Clone, Default)]
pub struct GroundBuilder {
    near: Option<Corridor>,
    vertices: Vec<[f32; 3]>,
    triangles: Vec<[u32; 3]>,
    /// First triangle of each part.
    parts: Vec<u32>,
    invalid: usize,
    /// New number of each vertex of the part being added.
    renumbered: Vec<u32>,
}

const UNUSED: u32 = u32::MAX;

impl GroundBuilder {
    /// Keep all triangles.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Keep only triangles that reach into the corridor.
    #[must_use]
    pub fn near(corridor: Corridor) -> Self {
        Self {
            near: Some(corridor),
            ..Self::default()
        }
    }

    /// Add a piece of ground: vertices as `[x, y, height]` in map metres, and
    /// triangles as indices into them, wound either way. Queries report the
    /// part it came from, counted from 0 in the order of these calls.
    ///
    /// Triangles with a vertex that isn't there, or at a place that can't be,
    /// are left out and counted in [`GroundMesh::invalid_triangles`].
    pub fn add_part(&mut self, vertices: &[[f32; 3]], triangles: &[[u32; 3]]) {
        self.parts.push(number(self.triangles.len()));
        self.renumbered.clear();
        self.renumbered.resize(vertices.len(), UNUSED);
        for triangle in triangles {
            let corners = triangle.map(|i| vertices.get(i as usize).copied());
            let [Some(a), Some(b), Some(c)] = corners else {
                self.invalid += 1;
                continue;
            };
            // Written so that NaN is not valid.
            let valid = |p: [f32; 3]| p.iter().all(|v| v.abs() <= FARTHEST_M);
            // The numbers are u32, and one is taken.
            let full = self.vertices.len() + 3 >= UNUSED as usize
                || self.triangles.len() + 1 >= UNUSED as usize;
            if full || ![a, b, c].into_iter().all(valid) {
                self.invalid += 1;
                continue;
            }
            if let Some(corridor) = &self.near {
                let (low, high) = plan_box([a, b, c].map(wide));
                if !corridor.touches(low, high) {
                    continue;
                }
            }
            let kept = triangle.map(|i| {
                let new = &mut self.renumbered[i as usize];
                if *new == UNUSED {
                    *new = number(self.vertices.len());
                    self.vertices.push(vertices[i as usize]);
                }
                *new
            });
            self.triangles.push(kept);
        }
    }

    /// Sort the triangles into a grid.
    #[must_use]
    pub fn build(mut self) -> GroundMesh {
        self.vertices.shrink_to_fit();
        self.triangles.shrink_to_fit();
        let mut mesh = GroundMesh {
            vertices: self.vertices,
            triangles: self.triangles,
            parts: self.parts,
            invalid: self.invalid,
            grid: Grid::default(),
        };
        mesh.grid = Grid::new(&mesh, self.near.as_ref());
        mesh
    }
}

/// Counts are kept below `u32::MAX` by [`GroundBuilder::add_part`].
fn number(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(UNUSED)
}

fn wide(p: [f32; 3]) -> [f64; 3] {
    p.map(f64::from)
}

/// The rectangle around a triangle on the map.
fn plan_box(corners: [[f64; 3]; 3]) -> ([f64; 2], [f64; 2]) {
    let [a, b, c] = corners;
    (
        [a[0].min(b[0]).min(c[0]), a[1].min(b[1]).min(c[1])],
        [a[0].max(b[0]).max(c[0]), a[1].max(b[1]).max(c[1])],
    )
}

/// Triangles of the ground, found by place.
#[derive(Debug, Clone)]
pub struct GroundMesh {
    vertices: Vec<[f32; 3]>,
    triangles: Vec<[u32; 3]>,
    parts: Vec<u32>,
    invalid: usize,
    grid: Grid,
}

/// The ground at one place.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GroundPoint {
    pub height_m: f64,
    /// Of length 1, pointing up, whichever way the triangle is wound.
    pub normal: [f64; 3],
    /// The [`GroundBuilder::add_part`] call it came from.
    pub part: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GroundTriangle {
    /// `[x, y, height]` of each corner.
    pub corners: [[f64; 3]; 3],
    /// The [`GroundBuilder::add_part`] call it came from.
    pub part: usize,
}

impl GroundMesh {
    /// The ground at `(x, y)`: the highest surface that is not above
    /// `height_m + above_m`. On a bridge that is the bridge, and under it the
    /// road below. Give `f64::INFINITY` for the topmost. Walls steeper than 84
    /// degrees do not count.
    #[must_use]
    pub fn surface_at(&self, x: f64, y: f64, height_m: f64, above_m: f64) -> Option<GroundPoint> {
        let highest = height_m + above_m;
        let mut best: Option<GroundPoint> = None;
        let mut best_triangle = 0;
        for &triangle in self.grid.at(x, y) {
            let Some((height_m, normal)) = height_on(self.corners(triangle), x, y) else {
                continue;
            };
            if height_m <= highest && best.is_none_or(|b| height_m > b.height_m) {
                best_triangle = triangle;
                best = Some(GroundPoint {
                    height_m,
                    normal,
                    part: 0,
                });
            }
        }
        best.map(|b| GroundPoint {
            part: self.part_of(best_triangle),
            ..b
        })
    }

    /// Every triangle within `radius_m` of `(x, y)` on the map, at any height,
    /// walls included.
    #[must_use]
    pub fn triangles_near(&self, x: f64, y: f64, radius_m: f64) -> Vec<GroundTriangle> {
        let mut found = self.grid.near(x, y, radius_m);
        // One that lies in several cells is in the list several times.
        found.sort_unstable();
        found.dedup();
        found
            .into_iter()
            .map(|triangle| (triangle, self.corners(triangle)))
            .filter(|(_, corners)| plan_distance(*corners, x, y) <= radius_m)
            .map(|(triangle, corners)| GroundTriangle {
                corners,
                part: self.part_of(triangle),
            })
            .collect()
    }

    #[must_use]
    pub fn triangle_count(&self) -> usize {
        self.triangles.len()
    }

    #[must_use]
    pub fn vertex_count(&self) -> usize {
        self.vertices.len()
    }

    /// How many triangles were left out because they made no sense.
    #[must_use]
    pub fn invalid_triangles(&self) -> usize {
        self.invalid
    }

    /// Memory in use, in bytes.
    #[must_use]
    pub fn memory_bytes(&self) -> usize {
        let numbers = self.parts.len() + self.grid.starts.len() + self.grid.triangles.len();
        12 * (self.vertices.len() + self.triangles.len()) + 4 * numbers
    }

    fn corners(&self, triangle: u32) -> [[f64; 3]; 3] {
        self.triangles[triangle as usize].map(|i| wide(self.vertices[i as usize]))
    }

    fn part_of(&self, triangle: u32) -> usize {
        self.parts.partition_point(|&first| first <= triangle) - 1
    }
}

/// Which triangles touch each square of the map.
#[derive(Debug, Clone, Default)]
struct Grid {
    low: [f64; 2],
    high: [f64; 2],
    cell: f64,
    columns: usize,
    rows: usize,
    /// Where each cell's list starts in `triangles`, and where the last ends.
    starts: Vec<u32>,
    triangles: Vec<u32>,
}

/// Columns and rows, first and last.
type Cells = ([usize; 2], [usize; 2]);

impl Grid {
    fn new(mesh: &GroundMesh, near: Option<&Corridor>) -> Self {
        let count = mesh.triangles.len();
        if count == 0 {
            return Self::default();
        }
        let boxes = || {
            (0..number(count)).map(|t| {
                let (low, high) = plan_box(mesh.corners(t));
                (low.map(|v| v - EDGE_M), high.map(|v| v + EDGE_M))
            })
        };
        let start = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        let (mut low, mut high) = boxes().fold(start, |(l, h), (low, high)| {
            (
                [l[0].min(low[0]), l[1].min(low[1])],
                [h[0].max(high[0]), h[1].max(high[1])],
            )
        });
        if let Some(near) = near {
            // Large triangles reach out of the corridor, where others are
            // missing. Better no answer there than a wrong one.
            let (least, most) = (near.low, near.high());
            low = [low[0].max(least[0]), low[1].max(least[1])];
            high = [high[0].min(most[0]), high[1].min(most[1])];
        }
        let size = [(high[0] - low[0]).max(0.0), (high[1] - low[1]).max(0.0)];
        let wanted = (4.0 * count as f64).clamp(1024.0, MAX_CELLS);
        let mut cell = (size[0] * size[1] / wanted)
            .sqrt()
            .max(size[0].max(size[1]) / wanted)
            .max(0.25);
        loop {
            let mut grid = Self {
                low,
                high,
                cell,
                columns: index(size[0] / cell) + 1,
                rows: index(size[1] / cell) + 1,
                ..Self::default()
            };
            // Large triangles in small cells take a lot of memory.
            let entries: usize = boxes()
                .filter_map(|(low, high)| grid.cells(low, high))
                .map(|(first, last)| (last[0] - first[0] + 1) * (last[1] - first[1] + 1))
                .fold(0, usize::saturating_add);
            if entries <= 4 * count + 100_000 && entries < UNUSED as usize
                || grid.columns * grid.rows == 1
            {
                grid.fill(entries, boxes);
                return grid;
            }
            cell *= 2.0;
        }
    }

    fn fill<I: Iterator<Item = ([f64; 2], [f64; 2])>>(
        &mut self,
        entries: usize,
        boxes: impl Fn() -> I,
    ) {
        // Count what goes into each cell, turn that into where each list
        // ends, then fill the lists from their ends.
        let mut starts = vec![0; self.columns * self.rows + 1];
        for (low, high) in boxes() {
            self.each_cell(low, high, |cell| starts[cell] += 1);
        }
        let mut total = 0;
        for start in &mut starts {
            total += *start;
            *start = total;
        }
        let mut triangles = vec![0; entries];
        for (triangle, (low, high)) in (0..).zip(boxes()) {
            self.each_cell(low, high, |cell| {
                starts[cell] -= 1;
                triangles[starts[cell] as usize] = triangle;
            });
        }
        self.starts = starts;
        self.triangles = triangles;
    }

    fn each_cell(&self, low: [f64; 2], high: [f64; 2], mut f: impl FnMut(usize)) {
        if let Some((first, last)) = self.cells(low, high) {
            for row in first[1]..=last[1] {
                for column in first[0]..=last[0] {
                    f(row * self.columns + column);
                }
            }
        }
    }

    /// The cells a rectangle touches. `None` if it is outside, or not a
    /// number.
    fn cells(&self, low: [f64; 2], high: [f64; 2]) -> Option<Cells> {
        let inside = (0..2).all(|i| low[i] <= self.high[i] && high[i] >= self.low[i]);
        if !inside || self.columns == 0 {
            return None;
        }
        let cell = |v: f64, axis: usize| index((v - self.low[axis]) / self.cell);
        let most = [self.columns - 1, self.rows - 1];
        Some((
            [cell(low[0], 0).min(most[0]), cell(low[1], 1).min(most[1])],
            [cell(high[0], 0).min(most[0]), cell(high[1], 1).min(most[1])],
        ))
    }

    fn list(&self, cell: usize) -> &[u32] {
        &self.triangles[self.starts[cell] as usize..self.starts[cell + 1] as usize]
    }

    fn at(&self, x: f64, y: f64) -> &[u32] {
        self.cells([x, y], [x, y])
            .map_or(&[], |(at, _)| self.list(at[1] * self.columns + at[0]))
    }

    fn near(&self, x: f64, y: f64, radius: f64) -> Vec<u32> {
        let mut found = Vec::new();
        self.each_cell([x - radius, y - radius], [x + radius, y + radius], |cell| {
            found.extend_from_slice(self.list(cell))
        });
        found
    }
}

/// Twice the area of the triangle `a`, `b`, `p` on the map, positive if it
/// turns left.
fn area(a: [f64; 3], b: [f64; 3], p: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
}

/// Height and normal of a triangle at a place on the map, if it is there and
/// not a wall.
fn height_on([a, b, c]: [[f64; 3]; 3], x: f64, y: f64) -> Option<(f64, [f64; 3])> {
    let (low, high) = plan_box([a, b, c]);
    if x < low[0] - EDGE_M || y < low[1] - EDGE_M || x > high[0] + EDGE_M || y > high[1] + EDGE_M {
        return None;
    }
    let from_a = |p: [f64; 3]| [p[0] - a[0], p[1] - a[1], p[2] - a[2]];
    let (u, v) = (from_a(b), from_a(c));
    let normal = [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ];
    let length = normal.iter().map(|n| n * n).sum::<f64>().sqrt();
    // Triangles without area have no normal, and are left out here too.
    if normal[2].abs() <= WALL * length {
        return None;
    }
    let side = normal[2].signum();
    // The weight of each corner is the area over the edge opposite to it.
    let mut weights = [0.0; 3];
    for (weight, (from, to)) in weights.iter_mut().zip([(b, c), (c, a), (a, b)]) {
        let over = side * area(from, to, [x, y]);
        if over < -EDGE_M * (to[0] - from[0]).hypot(to[1] - from[1]) {
            return None;
        }
        // Just outside, take the height at the edge.
        *weight = over.max(0.0);
    }
    let total: f64 = weights.iter().sum();
    let height = (weights[0] * a[2] + weights[1] * b[2] + weights[2] * c[2]) / total;
    height
        .is_finite()
        .then(|| (height, normal.map(|n| n * side / length)))
}

/// How far a place is from a triangle on the map; 0 inside it.
fn plan_distance([a, b, c]: [[f64; 3]; 3], x: f64, y: f64) -> f64 {
    let p = [x, y];
    let sides = [area(a, b, p), area(b, c, p), area(c, a, p)];
    if sides.iter().all(|&s| s > 0.0) || sides.iter().all(|&s| s < 0.0) {
        return 0.0;
    }
    let to_edge = |from: [f64; 3], to: [f64; 3]| {
        let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
        let along = (x - from[0]) * dx + (y - from[1]) * dy;
        let squared = dx * dx + dy * dy;
        let along = if squared > 0.0 {
            (along / squared).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (from[0] + along * dx - x).hypot(from[1] + along * dy - y)
    };
    to_edge(a, b).min(to_edge(b, c)).min(to_edge(c, a))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::circle;

    /// A square from `(x, y)` with the given size, as two triangles.
    fn square(x: f32, y: f32, size: f32, height: impl Fn(f32, f32) -> f32) -> Vec<[f32; 3]> {
        [(0., 0.), (size, 0.), (0., size), (size, size)]
            .map(|(dx, dy)| [x + dx, y + dy, height(x + dx, y + dy)])
            .to_vec()
    }

    const TWO: [[u32; 3]; 2] = [[0, 1, 2], [2, 1, 3]];

    type Part<'a> = (Vec<[f32; 3]>, &'a [[u32; 3]]);

    fn mesh(parts: &[Part]) -> GroundMesh {
        let mut builder = GroundBuilder::new();
        for (vertices, triangles) in parts {
            builder.add_part(vertices, triangles);
        }
        builder.build()
    }

    #[test]
    fn gives_height_and_normal_whichever_way_it_is_wound() {
        let slope = square(0.0, 0.0, 10.0, |x, _| 100.0 + 0.75 * x);
        for winding in [TWO, TWO.map(|[a, b, c]| [a, c, b])] {
            let ground = mesh(&[(slope.clone(), &winding)]);
            let at = ground.surface_at(4.0, 3.0, 103.0, 0.1).unwrap();
            assert!((at.height_m - 103.0).abs() < 1e-9);
            for (n, expected) in at.normal.iter().zip([-0.6, 0.0, 0.8]) {
                assert!((n - expected).abs() < 1e-9, "{:?}", at.normal);
            }
            assert_eq!(ground.surface_at(4.0, 3.0, 102.0, 0.5), None);
            assert_eq!(ground.surface_at(-1.0, 3.0, 200.0, 0.0), None);
            assert_eq!(ground.surface_at(f64::NAN, 3.0, 200.0, 0.0), None);
        }
    }

    #[test]
    fn a_bridge_and_the_road_below_it() {
        let road = square(0.0, 0.0, 10.0, |_, _| 5.0);
        let bridge = square(2.0, 2.0, 4.0, |_, _| 12.0);
        let ground = mesh(&[(road, &TWO), (vec![], &[]), (bridge, &TWO)]);
        let on = |x, height| {
            let at = ground.surface_at(x, 4.0, height, 0.3).unwrap();
            (at.height_m, at.part)
        };
        assert_eq!(on(4.0, 12.0), (12.0, 2));
        assert_eq!(on(4.0, 5.0), (5.0, 0));
        assert_eq!(on(4.0, 11.0), (5.0, 0));
        assert_eq!(on(8.0, 12.0), (5.0, 0));
        assert_eq!(on(4.0, f64::INFINITY), (12.0, 2));
    }

    #[test]
    fn walls_lines_and_repeats_do_not_disturb_the_height() {
        let mut vertices = square(0.0, 0.0, 10.0, |_, _| 5.0);
        // A wall that leans a little, and a triangle without area.
        vertices.extend([[4.0, 0.0, 0.0], [4.0, 10.0, 0.0], [4.1, 5.0, 9.0]]);
        vertices.extend([[4.0, 4.0, 7.0], [4.0, 4.0, 7.0], [5.0, 5.0, 7.0]]);
        let mut triangles = TWO.to_vec();
        triangles.extend(TWO);
        triangles.extend([[4, 5, 6], [7, 8, 9], [7, 7, 7]]);
        let ground = mesh(&[(vertices, &triangles)]);
        for x in [4.0, 4.05, 4.5] {
            let at = ground.surface_at(x, 4.0 + (x - 4.0), 9.0, 0.0).unwrap();
            assert_eq!((at.height_m, at.normal), (5.0, [0.0, 0.0, 1.0]));
        }
        // They are there for a drawing. The other half of the square is not
        // that near.
        assert_eq!(ground.triangles_near(4.0, 4.0, 0.5).len(), 5);
    }

    #[test]
    fn no_gaps_between_triangles() {
        // Far from the origin, with corners that are not round numbers.
        let n = 40_u32;
        let place = |i: u32| (i as f32) * 0.37;
        let height = |x: f32, y: f32| 300.0 + (x * 0.7).sin() + (y * 0.9).cos();
        let mut vertices = Vec::new();
        let mut triangles = Vec::new();
        for row in 0..=n {
            for column in 0..=n {
                let (x, y) = (7000.0 + place(column), -8000.0 + place(row));
                vertices.push([x, y, height(place(column), place(row))]);
                if row < n && column < n {
                    let i = row * (n + 1) + column;
                    triangles.extend([[i, i + 1, i + n + 1], [i + n + 1, i + 1, i + n + 2]]);
                }
            }
        }
        let ground = mesh(&[(vertices.clone(), &triangles)]);
        // At the corners, along the edges and in between.
        for v in &vertices {
            let at = ground.surface_at(v[0].into(), v[1].into(), f64::INFINITY, 0.0);
            assert!((at.unwrap().height_m - f64::from(v[2])).abs() < 1e-3);
        }
        for i in 0..2000 {
            let along = f64::from(i) / 2000.0 * f64::from(place(n));
            let across = f64::from(i % 71) / 71.0 * f64::from(place(n));
            for (x, y) in [(along, along), (along, across)] {
                assert!(ground
                    .surface_at(7000.0 + x, -8000.0 + y, 400.0, 0.0)
                    .is_some());
            }
        }
    }

    #[test]
    fn finds_triangles_within_a_radius() {
        let ground = mesh(&[
            (square(0.0, 0.0, 1.0, |_, _| 0.0), &TWO),
            (square(100.0, 0.0, 1.0, |_, _| 0.0), &TWO),
            // One that has the place inside it, all corners far away.
            (
                vec![[-500., -500., 0.], [900., -500., 0.], [0., 900., 0.]],
                &[[0, 1, 2]],
            ),
        ]);
        let parts = |x, y, radius| -> Vec<usize> {
            let found = ground.triangles_near(x, y, radius);
            found.iter().map(|t| t.part).collect()
        };
        assert_eq!(parts(0.1, 0.1, 0.2), [0, 2]);
        assert_eq!(parts(0.5, 0.5, 1.0), [0, 0, 2]);
        assert_eq!(parts(50.0, 0.5, 48.9), [2]);
        assert_eq!(parts(50.0, 0.0, 50.005), [0, 0, 1, 2]);
        assert_eq!(parts(50.0, 0.0, 1e9).len(), 5);
        assert_eq!(parts(5000.0, 0.0, 10.0).len(), 0);
        assert_eq!(parts(f64::NAN, 0.0, 10.0).len(), 0);
    }

    #[test]
    fn senseless_triangles_are_left_out() {
        let mut vertices = square(0.0, 0.0, 10.0, |_, _| 5.0);
        vertices.extend([
            [f32::NAN, 0.0, 0.0],
            [1e30, 0.0, 0.0],
            [0.0, 0.0, f32::INFINITY],
        ]);
        let mut triangles = TWO.to_vec();
        triangles.extend([[0, 1, 4], [0, 1, 5], [0, 1, 6], [0, 1, 7], [0, 1, u32::MAX]]);
        let ground = mesh(&[(vertices, &triangles)]);
        assert_eq!((ground.triangle_count(), ground.vertex_count()), (2, 4));
        assert_eq!(ground.invalid_triangles(), 5);
        assert!(ground.surface_at(5.0, 5.0, 5.0, 0.1).is_some());

        let empty = GroundBuilder::new().build();
        assert_eq!(empty.surface_at(0.0, 0.0, 0.0, 1.0), None);
        assert_eq!(empty.triangles_near(0.0, 0.0, 10.0), []);
    }

    #[test]
    fn one_huge_triangle_among_small_ones_stays_small_in_memory() {
        let mut vertices = vec![[-9e5, -9e5, 0.0], [9e5, -9e5, 0.0], [0.0, 9e5, 0.0]];
        let mut triangles = vec![[0, 1, 2]];
        for i in 0..5000_u32 {
            let x = (i as f32) * 0.5;
            vertices.extend([[x, 0.0, 1.0], [x + 0.5, 0.0, 1.0], [x, 0.5, 1.0]]);
            triangles.push([3 * i + 3, 3 * i + 4, 3 * i + 5]);
        }
        let ground = mesh(&[(vertices, &triangles)]);
        assert!(ground.memory_bytes() < 2_000_000);
        assert_eq!(
            ground.surface_at(100.1, 0.1, 9.0, 0.0).unwrap().height_m,
            1.0
        );
        assert_eq!(
            ground.surface_at(100.1, 5.0, 9.0, 0.0).unwrap().height_m,
            0.0
        );
    }

    #[test]
    fn a_corridor_keeps_what_is_near_the_path() {
        let path = circle(200.0, 1.0);
        let mut builder = GroundBuilder::near(Corridor::along(&path, 20.0));
        let mut all = Vec::new();
        for column in -30_i16..30 {
            for row in -10_i16..50 {
                let (x, y) = (f32::from(column) * 10.0, f32::from(row) * 10.0);
                let vertices = square(x, y, 10.0, |x, y| x + y);
                builder.add_part(&vertices, &TWO);
                all.push((vertices, &TWO[..]));
            }
        }
        let whole = mesh(&all);
        let ground = builder.build();
        // The ring is about 200 * 2 pi * 40 of 600 * 600 square metres.
        assert!(ground.triangle_count() * 4 < whole.triangle_count());
        assert_eq!(ground.invalid_triangles(), 0);
        for p in path.points.iter().step_by(20) {
            for (dx, dy) in [(0.0, 0.0), (19.9, 0.0), (0.0, -19.9), (14.0, 14.0)] {
                let at = |mesh: &GroundMesh| mesh.surface_at(p.x + dx, p.y + dy, 1e4, 0.0);
                assert_eq!(at(&ground), at(&whole));
                assert!(at(&ground).is_some());
            }
        }
        // The middle of the circle.
        assert_eq!(ground.surface_at(0.0, 200.0, 1e4, 0.0), None);

        let nowhere = Corridor::around([[f64::NAN, 0.0]], 5.0);
        let mut builder = GroundBuilder::near(nowhere);
        builder.add_part(&square(0.0, 0.0, 1.0, |_, _| 0.0), &TWO);
        assert_eq!(builder.build().triangle_count(), 0);
    }

    #[test]
    fn a_corridor_misses_nothing_a_slow_search_finds() {
        // Points and triangles from a small fixed random sequence.
        let mut state = 1_u32;
        let mut random = |size: f64| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            f64::from(state >> 8) / f64::from(1 << 24) * size
        };
        let points: Vec<[f64; 2]> = (0..12).map(|_| [random(300.0), random(300.0)]).collect();
        let radius = 17.0;
        let corridor = Corridor::around(points.iter().copied(), radius);
        let mut left_out = 0;
        for _ in 0..3000 {
            let (x, y, size) = (random(340.0) - 20.0, random(340.0) - 20.0, random(40.0));
            let corners = [0; 3].map(|_| [x + random(size), y + random(size), 0.0]);
            let near = points
                .iter()
                .any(|p| plan_distance(corners, p[0], p[1]) <= radius);
            let (low, high) = plan_box(corners);
            let kept = corridor.touches(low, high);
            assert!(kept || !near);
            left_out += usize::from(!kept);
        }
        assert!(left_out > 500, "{left_out}");
    }
}
