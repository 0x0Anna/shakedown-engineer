//! The shape of the car the drawings show: a generic hatchback, or one taken
//! from the model of an installed RBR car.

use std::collections::BTreeMap;

use sde_analysis::GeometryConfig;
use sde_rbr::car_model::{CarModel, PanelKind, Point};

use crate::draw::Points;

const ARCH_RADIUS_MM: f64 = 400.0;
const SILL_MM: f64 = 260.0;
/// Models sit low. The drawn underside is no lower than this, which leaves
/// room to enlarge roll and pitch.
const MODEL_SILL_MM: f64 = 200.0;

/// Bottom and top of the generic windscreen, as shares of the wheelbase from
/// the rear axle.
const SCREEN_BASE: f64 = 0.82;
const SCREEN_TOP: f64 = 0.52;

/// Closed outlines in mm, of the car standing level. The first body outline
/// is the body itself; a wing follows if there is one.
#[derive(Debug, Clone, PartialEq)]
pub struct Outline {
    pub(crate) wheel_radius: f64,
    pub(crate) wheel_width: f64,
    /// `(ahead of the rear axle, height)`, from the car's right.
    pub(crate) side: Views,
    /// `(right of the middle, height)`, from behind.
    pub(crate) back: Views,
    /// `(right of the middle, ahead of the rear axle)`, from above.
    pub(crate) top: Views,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Views {
    pub body: Vec<Points>,
    pub windows: Vec<Points>,
}

impl Views {
    /// Smallest and largest first coordinate of the body.
    pub(crate) fn extent(&self) -> (f64, f64) {
        extent(self.body.iter().flatten().map(|p| p.0))
    }
}

fn extent(values: impl Iterator<Item = f64>) -> (f64, f64) {
    values.fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), v| {
        (low.min(v), high.max(v))
    })
}

fn mirrored(right: &[(f64, f64)]) -> Points {
    let left = right.iter().rev().map(|&(x, y)| (-x, y));
    right.iter().copied().chain(left).collect()
}

/// Half the width of the body between the wheels. It is narrower than the
/// real one, so that both wheels stay visible from behind.
fn between_wheels(track: f64, wheel_width: f64) -> f64 {
    track / 2.0 - wheel_width / 2.0 - 60.0
}

impl Outline {
    /// Highest point, in mm.
    pub(crate) fn roof_mm(&self) -> f64 {
        extent(self.side.body.iter().flatten().map(|p| p.1)).1
    }

    /// Half the width of the body, seen from above.
    pub(crate) fn half_width_mm(&self) -> f64 {
        self.top.extent().1
    }

    /// A hatchback stretched to `geometry`.
    #[must_use]
    pub fn generic(geometry: &GeometryConfig) -> Self {
        const RADIUS: f64 = 320.0;
        const WIDTH: f64 = 210.0;
        let (rear, front) = (0.0, geometry.wheelbase_mm);
        let along = |share: f64| share * geometry.wheelbase_mm;
        // Over the wheel from front to back, so travel shows as a closing gap.
        let arch = |x: f64| {
            (0..=12).map(move |i| {
                let (sin, cos) = f64::from(i * 15).to_radians().sin_cos();
                (x + ARCH_RADIUS_MM * cos, RADIUS + ARCH_RADIUS_MM * sin)
            })
        };
        let mut side = vec![
            (rear - 560.0, SILL_MM + 60.0),
            (rear - 640.0, 620.0),
            (rear - 610.0, 1000.0),
            (rear - 330.0, 1390.0),
            (along(0.2), 1460.0),
            (along(SCREEN_TOP), 1425.0),
            (along(SCREEN_BASE), 1010.0),
            (front + 420.0, 870.0),
            (front + 690.0, 700.0),
            (front + 750.0, 420.0),
            (front + 700.0, SILL_MM),
            (front + ARCH_RADIUS_MM, SILL_MM),
        ];
        side.extend(arch(front));
        side.extend([
            (front - ARCH_RADIUS_MM, SILL_MM),
            (rear + ARCH_RADIUS_MM, SILL_MM),
        ]);
        side.extend(arch(rear));
        let pillar = along(0.3);
        let rear_glass = vec![
            (rear - 430.0, 1010.0),
            (rear - 230.0, 1320.0),
            (pillar - 40.0, 1385.0),
            (pillar - 40.0, 1010.0),
        ];
        let front_glass = vec![
            (pillar + 40.0, 1010.0),
            (pillar + 40.0, 1385.0),
            (along(SCREEN_TOP - 0.02), 1355.0),
            (along(SCREEN_BASE - 0.09), 1010.0),
        ];

        let widest = geometry.front_track_mm.max(geometry.rear_track_mm);
        let narrowest = geometry.front_track_mm.min(geometry.rear_track_mm);
        let half = widest / 2.0 + 90.0;
        let inner = between_wheels(narrowest, WIDTH);
        let arches = RADIUS + ARCH_RADIUS_MM;
        let back = mirrored(&[
            (inner, SILL_MM),
            (inner, arches),
            (half, arches),
            (half, 850.0),
            (half * 0.9, 1010.0),
            (half * 0.68, 1450.0),
        ]);
        let back_window = mirrored(&[(half * 0.78, 1020.0), (half * 0.6, 1360.0)]);

        let half = widest / 2.0 - 20.0;
        let nose = front + 750.0;
        let top = mirrored(&[
            (half * 0.65, nose),
            (half * 0.95, nose - 220.0),
            (half, front - 500.0),
            (half, rear),
            (half * 0.9, rear - 640.0),
        ]);
        let windscreen = mirrored(&[
            (half * 0.84, along(SCREEN_BASE)),
            (half * 0.7, along(SCREEN_TOP)),
        ]);
        let rear_window = mirrored(&[(half * 0.68, rear - 330.0), (half * 0.76, rear - 570.0)]);
        Self {
            wheel_radius: RADIUS,
            wheel_width: WIDTH,
            side: Views {
                body: vec![side],
                windows: vec![rear_glass, front_glass],
            },
            back: Views {
                body: vec![back],
                windows: vec![back_window],
            },
            top: Views {
                body: vec![top],
                windows: vec![windscreen, rear_window],
            },
        }
    }

    /// The silhouettes of an RBR car. `None` if its body has no usable one.
    #[must_use]
    pub fn from_model(model: &CarModel) -> Option<Self> {
        let of = |kind: PanelKind| {
            let panels = model.panels.iter().filter(move |p| p.kind == kind);
            panels.flat_map(|p| &p.triangles)
        };
        let seen = |kind, across: usize, up: usize| {
            Profile::new(of(kind).map(|t| t.map(|p| (p[across], p[up])))).outlines()
        };
        let whole = |(low, high): (f64, f64)| high - low > 1000.0;
        let (right, up, ahead) = (0, 1, 2);

        // The lower edge is that of the car's flanks: the floor and the wheel
        // housings further in would hide the wheel arches.
        let (_, half) = extent(of(PanelKind::Body).flatten().map(|p| p[right].abs()));
        let on_flank = |t: &&[Point; 3]| t.iter().all(|p| p[right].abs() > 0.8 * half);
        let flat = |t: &[Point; 3]| t.map(|p| (p[ahead], p[up]));
        let mut side = Profile::new(of(PanelKind::Body).map(flat));
        let flanks = Profile::new(of(PanelKind::Body).filter(on_flank).map(flat));
        for (at, (low, high)) in &mut side.spans {
            if let Some((flank, _)) = flanks.spans.get(at) {
                *low = flank.min(*high);
            }
        }
        side.trim_spikes();
        for (low, high) in side.spans.values_mut() {
            *high = high.max(MODEL_SILL_MM + 1.0);
            *low = low.clamp(MODEL_SILL_MM, *high);
        }
        let mut side = Views {
            body: side.outlines(),
            windows: seen(PanelKind::RightWindow, ahead, up),
        };
        if side.body.len() != 1 || !whole(side.extent()) {
            return None;
        }
        side.body.extend(seen(PanelKind::Wing, ahead, up));

        let half_widths = |along: usize| {
            let flat = |t: &[Point; 3]| t.map(|p| (p[along], p[right].abs()));
            let mut profile = Profile::new(of(PanelKind::Body).map(flat));
            // The body reaches in to the middle.
            profile.spans.values_mut().for_each(|span| span.0 = 0.0);
            profile.trim_spikes();
            profile
        };
        // Half the width at each height, above the wheel arches.
        let narrowest = model.front_track_mm.min(model.rear_track_mm);
        let inner = between_wheels(narrowest, model.wheel_width_mm);
        let arches = model.wheel_radius_mm + ARCH_RADIUS_MM;
        let widths = half_widths(up);
        let mut back = vec![(inner, MODEL_SILL_MM), (inner, arches)];
        back.extend(
            widths
                .points()
                .map(|(height, (_, half))| (half, height))
                // Aerials are narrower than any roof.
                .filter(|&(half, height)| height >= arches && half > 100.0),
        );
        let mut back = Views {
            body: vec![mirrored(&back)],
            windows: seen(PanelKind::RearWindow, right, up),
        };
        back.body.extend(seen(PanelKind::Wing, right, up));

        let lengths = half_widths(ahead);
        let half: Points = lengths.points().map(|(at, (_, half))| (half, at)).collect();
        let mut top = Views {
            body: vec![mirrored(&half)],
            windows: seen(PanelKind::Windscreen, right, ahead),
        };
        top.windows
            .extend(seen(PanelKind::RearWindow, right, ahead));
        if !whole(back.extent()) || !whole(top.extent()) {
            return None;
        }
        top.body.extend(seen(PanelKind::Wing, right, ahead));
        Some(Self {
            wheel_radius: model.wheel_radius_mm,
            wheel_width: model.wheel_width_mm,
            side,
            back,
            top,
        })
    }
}

/// Lowest and highest point of flat triangles, at every [`STEP_MM`].
struct Profile {
    spans: BTreeMap<i32, (f64, f64)>,
}

const STEP_MM: f64 = 20.0;

impl Profile {
    fn new(triangles: impl Iterator<Item = [(f64, f64); 3]>) -> Self {
        let mut spans: BTreeMap<i32, (f64, f64)> = BTreeMap::new();
        for [a, b, c] in triangles {
            for (from, to) in [(a, b), (b, c), (c, a)] {
                let (from, to) = if from.0 <= to.0 {
                    (from, to)
                } else {
                    (to, from)
                };
                #[allow(clippy::cast_possible_truncation)]
                let steps = (from.0 / STEP_MM).ceil() as i32..=(to.0 / STEP_MM).floor() as i32;
                for i in steps {
                    let share = if to.0 > from.0 {
                        (f64::from(i) * STEP_MM - from.0) / (to.0 - from.0)
                    } else {
                        0.0
                    };
                    let v = from.1 + share * (to.1 - from.1);
                    let span = spans.entry(i).or_insert((v, v));
                    *span = (span.0.min(v), span.1.max(v));
                }
            }
        }
        Self { spans }
    }

    fn points(&self) -> impl DoubleEndedIterator<Item = (f64, (f64, f64))> + '_ {
        self.spans
            .iter()
            .map(|(&i, &v)| (f64::from(i) * STEP_MM, v))
    }

    /// Take off whatever sticks out on top for less than about 120 mm, such
    /// as aerials: the lowest top nearby, then the highest of those.
    fn trim_spikes(&mut self) {
        const REACH: i32 = 3;
        for pick in [f64::min as fn(f64, f64) -> f64, f64::max] {
            let tops: BTreeMap<i32, f64> = self.spans.iter().map(|(&i, v)| (i, v.1)).collect();
            for (&i, (low, high)) in &mut self.spans {
                let near = tops.range(i - REACH..=i + REACH).map(|(_, &top)| top);
                *high = near.fold(*high, pick).max(*low);
            }
        }
    }

    /// One outline for each stretch without a gap.
    fn outlines(&self) -> Vec<Points> {
        let mut out: Vec<Points> = Vec::new();
        let mut piece: Vec<(f64, (f64, f64))> = Vec::new();
        let mut finish = |piece: &mut Vec<(f64, (f64, f64))>| {
            if piece.len() > 1 {
                let tops = piece.iter().map(|&(x, (_, high))| (x, high));
                let bottoms = piece.iter().rev().map(|&(x, (low, _))| (x, low));
                out.push(tops.chain(bottoms).collect());
            }
            piece.clear();
        };
        for point in self.points() {
            if piece.last().is_some_and(|p| point.0 - p.0 > 1.5 * STEP_MM) {
                finish(&mut piece);
            }
            piece.push(point);
        }
        finish(&mut piece);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sde_rbr::car_model::Panel;

    /// A box from `low` to `high` as twelve triangles.
    fn cuboid(low: Point, high: Point) -> Vec<[Point; 3]> {
        let corner = |i: usize| [0, 1, 2].map(|a| if i >> a & 1 == 0 { low[a] } else { high[a] });
        [
            [0, 1, 3, 2],
            [4, 5, 7, 6],
            [0, 1, 5, 4],
            [2, 3, 7, 6],
            [0, 2, 6, 4],
            [1, 3, 7, 5],
        ]
        .into_iter()
        .flat_map(|[a, b, c, d]| [[a, b, c], [a, c, d]])
        .map(|t| t.map(corner))
        .collect()
    }

    fn model() -> CarModel {
        let panel = |kind, low, high| Panel {
            kind,
            triangles: cuboid(low, high),
        };
        CarModel {
            front_track_mm: 1600.0,
            rear_track_mm: 1580.0,
            wheelbase_mm: 2500.0,
            wheel_radius_mm: 310.0,
            wheel_width_mm: 200.0,
            panels: vec![
                panel(
                    PanelKind::Body,
                    [-900.0, 100.0, -600.0],
                    [900.0, 1000.0, 3200.0],
                ),
                panel(
                    PanelKind::Body,
                    [-600.0, 1000.0, 200.0],
                    [600.0, 1400.0, 1600.0],
                ),
                // An aerial.
                panel(PanelKind::Body, [-5.0, 1400.0, 800.0], [5.0, 1700.0, 810.0]),
                panel(
                    PanelKind::Wing,
                    [-600.0, 1200.0, -700.0],
                    [600.0, 1250.0, -400.0],
                ),
                panel(
                    PanelKind::RightWindow,
                    [700.0, 1050.0, 300.0],
                    [710.0, 1350.0, 800.0],
                ),
                panel(
                    PanelKind::RightWindow,
                    [700.0, 1050.0, 900.0],
                    [710.0, 1350.0, 1500.0],
                ),
            ],
        }
    }

    #[test]
    fn silhouettes_follow_the_model_without_its_aerial() {
        let outline = Outline::from_model(&model()).unwrap();
        assert_eq!(outline.side.body.len(), 2, "body and wing");
        assert_eq!(outline.side.windows.len(), 2, "with the pillar between");
        assert_eq!(outline.side.extent(), (-700.0, 3200.0));
        let height = |i: usize| extent(outline.side.body[i].iter().map(|p| p.1));
        assert_eq!(height(0), (MODEL_SILL_MM, 1400.0));
        assert_eq!(height(1), (1200.0, 1250.0));
        assert_eq!(outline.back.extent(), (-900.0, 900.0));
        assert_eq!(extent(outline.back.body[0].iter().map(|p| p.1)).1, 1400.0);
        assert_eq!(outline.top.extent(), (-900.0, 900.0));
    }

    #[test]
    fn a_model_without_a_body_has_no_outline() {
        let mut m = model();
        m.panels.retain(|p| p.kind != PanelKind::Body);
        assert!(Outline::from_model(&m).is_none());
    }
}
