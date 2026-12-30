//! Which part of a stage's ground is the road.
//!
//! No stage file says so. RBR has numbers for its materials whose meaning is
//! unknown, and AC Rally names its surfaces, but the gravel of one stage's
//! road is the verge of another's. What tells is where a surface lies: under
//! the car nearly everywhere, and hardly any of it a few metres aside.

use std::collections::HashMap;
use std::hash::Hash;

use crate::{GroundMesh, TrackPath};

/// Places to look at along the path are this far apart.
const SPACING_M: f64 = 2.0;
/// Beside the road, and well away from it.
const VERGE_M: f64 = 5.0;
const AWAY_M: f64 = 12.0;
/// A surface under less of the path than this is a patch, not the road.
const LEAST_SHARE: f64 = 0.01;
/// The car is no higher than this above its ground, and the ground beside it
/// no higher than this above the car.
const REACH_M: f64 = 2.0;

/// The parts of a [`GroundMesh`] that are road.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoadSurface {
    parts: Vec<bool>,
}

impl RoadSurface {
    /// `materials` has the surface of each part of `ground`. `None` if no
    /// surface stands out under the path, as on a gravel road through gravel.
    #[must_use]
    pub fn find<M: Eq + Hash>(
        ground: &GroundMesh,
        path: &TrackPath,
        materials: &[M],
    ) -> Option<Self> {
        let mut places = Vec::new();
        let mut last = f64::NEG_INFINITY;
        for p in &path.points {
            if p.distance_m - last < SPACING_M {
                continue;
            }
            let direction = path.direction_at_time(p.time_ms);
            if let (Some(direction), Some(height)) = (direction, p.elevation_m) {
                last = p.distance_m;
                places.push((p.x, p.y, height, direction.sin_cos()));
            }
        }
        let shares = |aside: &[f64]| {
            let mut counts: HashMap<&M, f64> = HashMap::new();
            let mut found = 0.0;
            for &(x, y, height, (sin, cos)) in &places {
                for left in aside {
                    let at = ground.surface_at(x - left * sin, y + left * cos, height, REACH_M);
                    if let Some(material) = at.and_then(|p| materials.get(p.part)) {
                        *counts.entry(material).or_default() += 1.0;
                        found += 1.0;
                    }
                }
            }
            counts.values_mut().for_each(|count| *count /= found);
            counts
        };
        let under = shares(&[0.0]);
        let verge = shares(&[-VERGE_M, VERGE_M]);
        let away = shares(&[-AWAY_M, AWAY_M]);
        let is_road = |material: &M| {
            let share = |of: &HashMap<&M, f64>| of.get(material).copied().unwrap_or(0.0);
            let here = share(&under);
            here >= LEAST_SHARE && here > share(&verge) && here > 2.0 * share(&away)
        };
        let parts: Vec<bool> = materials.iter().map(is_road).collect();
        parts.contains(&true).then_some(Self { parts })
    }

    /// Whether part `part` is road, as in [`crate::GroundPoint::part`].
    #[must_use]
    pub fn contains(&self, part: usize) -> bool {
        self.parts.get(part).copied().unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::world_session;
    use crate::GroundBuilder;

    /// Level strips along the map's x axis, from one y to the next.
    fn strips(edges: &[f32]) -> GroundMesh {
        let mut builder = GroundBuilder::new();
        for y in edges.windows(2) {
            let corners = [
                [-50.0, y[0], 100.0],
                [450.0, y[0], 100.0],
                [-50.0, y[1], 100.0],
                [450.0, y[1], 100.0],
            ];
            builder.add_part(&corners, &[[0, 1, 2], [1, 3, 2]]);
        }
        builder.build()
    }

    fn path() -> TrackPath {
        let session = world_session(0..1001, |i| (0.3 * f64::from(i), 0.0, 100.0));
        TrackPath::from_session(&session, session.full_range()).unwrap()
    }

    #[test]
    fn the_road_is_what_lies_under_the_path_only() {
        let ground = strips(&[-30.0, -3.0, 3.0, 30.0]);
        let road = RoadSurface::find(&ground, &path(), &["grass", "tarmac", "gravel"]).unwrap();
        assert_eq!(
            [0, 1, 2, 3].map(|i| road.contains(i)),
            [false, true, false, false]
        );
    }

    #[test]
    fn other_parts_of_the_same_surface_are_road_too() {
        let ground = strips(&[-60.0, -50.0, -3.0, 3.0, 30.0]);
        let materials = ["tarmac", "grass", "tarmac", "grass"];
        let road = RoadSurface::find(&ground, &path(), &materials).unwrap();
        assert!(road.contains(0) && road.contains(2) && !road.contains(1));
    }

    #[test]
    fn one_surface_everywhere_has_no_road() {
        let ground = strips(&[-30.0, -3.0, 3.0, 30.0]);
        assert_eq!(RoadSurface::find(&ground, &path(), &["gravel"; 3]), None);
        assert_eq!(RoadSurface::find::<u8>(&ground, &path(), &[]), None);
    }
}
