//! AC Rally's stage ground on the map, and which stage a recording is from.
//!
//! This is here because it needs both sides: `sde-acr` reads the ground but
//! may not know the map, and [`crate::GroundMesh`] may not know the game.
//!
//! AC Rally's recordings do not name their stage, but they have the point
//! where a tyre touches the ground. On the stage that was driven it lies on
//! the mesh to within a few millimetres; on another it is metres away or
//! outside.
//!
//! ```no_run
//! use sde_gis::{acr_ground, driven_stage, Corridor, DrivenStage, StageProbe, TrackPath};
//! # fn f(session: &sde_core::Session, path: &TrackPath, stages: &[sde_acr::import::StageFile])
//! #     -> Result<(), sde_acr::AcrError> {
//! use sde_acr::baked::StageMesh;
//! if let Some(probe) = StageProbe::new(session) {
//!     let mut shares = Vec::new();
//!     for stage in stages {
//!         shares.push(probe.share_on(&StageMesh::open(&stage.path)?));
//!     }
//!     if let DrivenStage::One(i) = driven_stage(&shares) {
//!         let stage = StageMesh::open(&stages[i].path)?;
//!         let ground = acr_ground(&stage, Some(Corridor::along(path, 50.0)));
//!     }
//! }
//! # Ok(()) }
//! ```

use sde_acr::baked::StageMesh;
use sde_core::{Channel, Session};

use crate::{Corridor, GroundBuilder, GroundMesh};

/// Points of a recording that are tried. More make no difference.
const PROBES: usize = 250;
/// Points closer together than this say the same, as while standing still.
const SPACING_M: f64 = 0.5;
/// Fewer than this could lie on the wrong ground by chance.
const MIN_PROBES: usize = 10;
/// How far a contact point may be from the mesh. Real ones are within 5 mm.
const ON_GROUND_M: f64 = 0.03;
/// Share of the points that must lie on the mesh. On the right stage of the
/// recordings tried it is all of them; this leaves room for a car in the air
/// and for objects that are only there in some events.
const SHARE: f64 = 0.8;

/// A stage's ground, or the part near a path, in the map's axes.
///
/// Part `i` of the result is collider `i` of the stage, for its material and
/// owner. Colliders that the file says to move are left empty, because it is
/// not known how.
#[must_use]
pub fn acr_ground(stage: &StageMesh, near: Option<Corridor>) -> GroundMesh {
    let mut builder = near.map_or_else(GroundBuilder::new, GroundBuilder::near);
    let (mut vertices, mut triangles) = (Vec::new(), Vec::new());
    for collider in stage.colliders() {
        vertices.clear();
        triangles.clear();
        if !collider.is_moved() {
            vertices.extend(collider.vertices().map(to_map));
            triangles.extend(collider.triangles());
        }
        builder.add_part(&vertices, &triangles);
    }
    builder.build()
}

/// See the crate documentation: Z across, X up the map, Y is height.
fn to_map([x, y, z]: [f32; 3]) -> [f32; 3] {
    [z, x, y]
}

/// Places where a tyre was on the ground, to try on the stages.
#[derive(Debug, Clone, PartialEq)]
pub struct StageProbe {
    points: Vec<[f64; 3]>,
}

impl StageProbe {
    /// Points spread evenly over the line of one tyre. `None` if the recording
    /// has no contact points or the car hardly moves.
    ///
    /// A [`crate::TrackPath`] would not do: it follows the middle of the car,
    /// which is some centimetres off uneven ground.
    #[must_use]
    pub fn new(session: &Session) -> Option<Self> {
        let all = ["FL", "FR", "RL", "RR"]
            .iter()
            .map(|wheel| contact_points(session, wheel))
            .find(|points| points.len() >= MIN_PROBES)?;
        let count = all.len().min(PROBES);
        let points = (0..count).map(|i| all[i * (all.len() - 1) / (count - 1)]);
        Some(Self {
            points: points.collect(),
        })
    }

    /// `[x, y, height]` on the map.
    #[must_use]
    pub fn points(&self) -> &[[f64; 3]] {
        &self.points
    }

    /// Share of the points, 0 to 1, that lie on the ground of a stage. The
    /// answers for all stages go to [`driven_stage`].
    #[must_use]
    pub fn share_on(&self, stage: &StageMesh) -> f64 {
        // First by the box around the stage, which takes no index.
        let Some((low, high)) = stage.bounds() else {
            return 0.0;
        };
        let (low, high) = (to_map(low).map(f64::from), to_map(high).map(f64::from));
        let in_box = |p: &&[f64; 3]| {
            (0..3).all(|i| p[i] >= low[i] - ON_GROUND_M && p[i] <= high[i] + ON_GROUND_M)
        };
        let inside = self.points.iter().filter(in_box).count() as f64;
        let share = inside / self.points.len() as f64;
        if share < SHARE {
            return 0.0;
        }
        let near = Corridor::around(self.points.iter().map(|p| [p[0], p[1]]), 0.5);
        self.share_on_ground(&acr_ground(stage, Some(near)))
    }

    /// As [`Self::share_on`], for ground that is already on the map.
    #[must_use]
    pub fn share_on_ground(&self, ground: &GroundMesh) -> f64 {
        let on = self.points.iter().filter(|[x, y, height]| {
            ground
                .surface_at(*x, *y, *height, ON_GROUND_M)
                .is_some_and(|g| height - g.height_m <= ON_GROUND_M)
        });
        on.count() as f64 / self.points.len() as f64
    }
}

/// Where a tyre touched the ground, on the map, under the names AC Rally's CSV
/// and `.ld` exports give it.
fn contact_points(session: &Session, wheel: &str) -> Vec<[f64; 3]> {
    let find = |axis: &str| {
        let csv = format!("tyre_contact_point_{wheel}_{axis}");
        let ld = format!("tyre_contact_{axis}_{}", wheel.to_lowercase());
        let channels = &session.channels;
        channels.get(&csv).or_else(|| channels.get(&ld))
    };
    // The game's z, x and y; see `to_map`.
    let (Some(across), Some(up), Some(height)) = (find("z"), find("x"), find("y")) else {
        return Vec::new();
    };
    let mut points: Vec<[f64; 3]> = Vec::new();
    for (i, (&t, &x)) in across.timecodes.iter().zip(&across.values).enumerate() {
        let read = |c: &Channel| {
            // Channels of one export share their timecodes.
            if c.timecodes.get(i) == Some(&t) {
                c.values.get(i).copied()
            } else {
                c.value_at(t)
            }
        };
        let (Some(y), Some(z)) = (read(up), read(height)) else {
            continue;
        };
        let p = [x, y, z];
        // All zero is what the game gives without contact.
        let valid = p.iter().all(|v| v.is_finite()) && p.iter().any(|v| *v != 0.0);
        let apart = |last: &[f64; 3]| (x - last[0]).hypot(y - last[1]) >= SPACING_M;
        if valid && points.last().is_none_or(apart) {
            points.push(p);
        }
    }
    points
}

/// Which stage a recording was driven on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DrivenStage {
    /// None of those tried: it may be one that was not imported.
    None,
    One(usize),
    /// The points lie on all of these, as on a mod made from a copy of
    /// another stage. The ground is the same there, but not the name.
    Several(Vec<usize>),
}

/// Decide from [`StageProbe::share_on`] for each stage. The answer has their
/// places in `shares`.
#[must_use]
pub fn driven_stage(shares: &[f64]) -> DrivenStage {
    let fitting: Vec<usize> = (0..shares.len()).filter(|&i| shares[i] >= SHARE).collect();
    match fitting[..] {
        [] => DrivenStage::None,
        [one] => DrivenStage::One(one),
        _ => DrivenStage::Several(fitting),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::world_session;

    /// An AC Rally package with one square collider of 400 m, at a height
    /// that rises with the game's x.
    fn stage(base: f32, moved: bool) -> StageMesh {
        let mut file = vec![0x00, 0x03]; // one field
        file.extend(1_i32.to_le_bytes());
        file.extend([0x00, 0x0d, 0x00, 0x07]); // six fields; three of the transform
        let scale = if moved { 2.0 } else { 1.0 };
        for v in [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, scale, scale, scale] {
            file.extend(f64::to_le_bytes(v));
        }
        let corners = [
            (-200.0, -200.0),
            (200.0, -200.0),
            (-200.0, 200.0),
            (200.0, 200.0),
        ];
        file.extend(12_i32.to_le_bytes());
        for (x, z) in corners {
            for v in [x, base + 0.1 * x, z] {
                file.extend(f32::to_le_bytes(v));
            }
        }
        file.extend(0_i32.to_le_bytes());
        file.extend(6_i32.to_le_bytes());
        for i in [0_u32, 1, 2, 2, 1, 3] {
            file.extend(i.to_le_bytes());
        }
        file.extend([0; 4 + 16]);
        file.extend([1, 0, 0, 0, 0]);
        file.extend([0xc1, 0x83, 0x2a, 0x9e]);
        StageMesh::from_bytes(file, "test").unwrap()
    }

    /// Along the map's y (the game's x) at `offset` over the ground of
    /// `stage(100.0)`.
    fn probe(offset: impl Fn(i32) -> f64) -> StageProbe {
        let session = world_session(0..400, |i| {
            let along = f64::from(i) * 0.3;
            (50.0, along, 100.0 + 0.1 * along + offset(i))
        });
        StageProbe::new(&session).unwrap()
    }

    #[test]
    fn puts_the_game_on_the_map() {
        let ground = acr_ground(&stage(100.0, false), None);
        // Map x is the game's z, map y its x.
        let at = ground.surface_at(-150.0, 50.0, 110.0, 0.0).unwrap();
        assert!((at.height_m - 105.0).abs() < 1e-4);
        assert!(at.normal[0].abs() < 1e-6 && at.normal[1] < -0.09);
        assert_eq!(acr_ground(&stage(100.0, true), None).triangle_count(), 0);
    }

    #[test]
    fn names_the_stage_that_fits_or_none() {
        let candidates = [
            stage(300.0, false),
            stage(100.0, false),
            stage(100.4, false),
        ];
        let answer = |probe: &StageProbe| {
            let shares: Vec<f64> = candidates.iter().map(|s| probe.share_on(s)).collect();
            driven_stage(&shares)
        };
        assert_eq!(answer(&probe(|_| -0.004)), DrivenStage::One(1));
        // In the air one time in ten.
        let jumps = probe(|i| if i % 100 < 10 { 0.4 } else { 0.0 });
        assert_eq!(answer(&jumps), DrivenStage::One(1));
        // The heights are not of any of them.
        assert_eq!(answer(&probe(|_| 0.1)), DrivenStage::None);
        assert_eq!(answer(&probe(|i| f64::from(i) * 0.01)), DrivenStage::None);
        assert_eq!(answer(&probe(|_| -20.0)), DrivenStage::None);

        assert_eq!(
            driven_stage(&[1.0, 0.1, 0.95]),
            DrivenStage::Several(vec![0, 2])
        );
        assert_eq!(driven_stage(&[]), DrivenStage::None);
        assert_eq!(driven_stage(&[f64::NAN, 0.79]), DrivenStage::None);
    }

    #[test]
    fn too_little_to_go_by_gives_no_probe() {
        let slow = |step: f64| world_session(0..100, move |i| (0.0, f64::from(i) * step, 100.0));
        assert_eq!(StageProbe::new(&slow(0.0)), None);
        assert_eq!(StageProbe::new(&slow(0.04)), None);
        assert_eq!(StageProbe::new(&slow(0.3)).unwrap().points().len(), 50);
        assert_eq!(StageProbe::new(&crate::test_util::session(vec![])), None);
    }
}
