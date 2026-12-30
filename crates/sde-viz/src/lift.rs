//! Wheels that are off the ground.
//!
//! AC Rally records the load on each wheel, and the ground below a wheel even
//! where it is off it. The car's angle to the ground that its suspension does
//! not account for then says how high the wheels hang. In three recordings,
//! wheels with load nearly always came out within 1 cm of the ground, although
//! their load was not used for the height.

use sde_analysis::{GeometryConfig, PerCorner};

use crate::calibration::Lean;
use crate::ground::wrapped;

/// Wheels lift gradually below this load, so that none jumps in a drawing.
const LIFTING_N: f64 = 200.0;

/// More than this must not stay unexplained by wheels off the ground: their
/// suspension does not lean the car that far. Between three wheels on the
/// ground and one in the air there is some.
const MOST_UNEXPLAINED_DEG: f64 = 2.0;

/// How the car is tipped up off its wheels, with at least one of them in the
/// air. If all four are, how high the car flies is not known, and the lowest
/// wheel counts as on the ground.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lift {
    /// Bottom of each wheel above the ground.
    pub height_mm: PerCorner<f64>,
    /// How far the line through an axle's wheels is turned against the ground.
    /// Positive has the left wheel up. More than 90 is a car on its roof.
    pub front_roll_deg: f64,
    pub rear_roll_deg: f64,
    /// The same along the car, for its lower side. Positive has the front
    /// wheels up.
    pub pitch_deg: f64,
}

impl Lift {
    /// `car` is the car against the ground, `on_wheels` the part of it that
    /// its suspension accounts for. `None` with all wheels on the ground.
    pub(crate) fn new(
        car: Lean,
        on_wheels: Lean,
        load_n: &PerCorner<f64>,
        geometry: &GeometryConfig,
    ) -> Option<Self> {
        // 0 for a wheel firmly on the ground, 1 for one without load.
        let up = load_n.0.map(|n| 1.0 - (n / LIFTING_N).clamp(0.0, 1.0));
        if up.iter().all(|u| *u == 0.0) {
            return None;
        }
        let [fl, fr, rl, rr] = up;
        let any = up.into_iter().fold(0.0, f64::max);
        let explained = |angle: f64, excess: f64| {
            let open = excess - angle;
            let most = open.clamp(-MOST_UNEXPLAINED_DEG, MOST_UNEXPLAINED_DEG);
            angle + any * (open - most)
        };
        // A wheel in the air is the upper one.
        let axle = |excess: f64, left: f64, right: f64, track: f64| {
            let angle = excess * if excess > 0.0 { left } else { right };
            let angle = explained(angle, excess);
            let rise = track * angle.to_radians().sin();
            (angle, [rise.max(0.0), (-rise).max(0.0)])
        };
        let (front_roll_deg, front) = axle(
            wrapped(car.front_roll - on_wheels.front_roll),
            fl,
            fr,
            geometry.front_track_mm,
        );
        let (rear_roll_deg, rear) = axle(
            wrapped(car.rear_roll - on_wheels.rear_roll),
            rl,
            rr,
            geometry.rear_track_mm,
        );
        // What is left of the pitch once the wheels above have been lifted.
        let wheelbase = geometry.wheelbase_mm;
        let excess = (car.pitch - on_wheels.pitch).clamp(-90.0, 90.0);
        let rise =
            wheelbase * excess.to_radians().sin() - (front[0] + front[1] - rear[0] - rear[1]) / 2.0;
        let rise = rise * if rise > 0.0 { fl.min(fr) } else { rl.min(rr) };
        let pitch_deg = (rise / wheelbase).clamp(-1.0, 1.0).asin().to_degrees();
        let pitch_deg = explained(pitch_deg, excess);
        let rise = wheelbase * pitch_deg.to_radians().sin();
        let (front_up, rear_up) = (rise.max(0.0), (-rise).max(0.0));
        Some(Self {
            height_mm: PerCorner([
                front_up + front[0],
                front_up + front[1],
                rear_up + rear[0],
                rear_up + rear[1],
            ]),
            front_roll_deg,
            rear_roll_deg,
            pitch_deg,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEVEL: Lean = Lean {
        front_roll: 0.0,
        rear_roll: 0.0,
        pitch: 0.0,
    };

    fn lift(car: Lean, load_n: [f64; 4]) -> Option<Lift> {
        Lift::new(car, LEVEL, &PerCorner(load_n), &GeometryConfig::default())
    }

    #[test]
    fn loaded_wheels_stay_down_whatever_the_angles_say() {
        let car = Lean {
            front_roll: 1.0,
            rear_roll: -1.0,
            pitch: 1.0,
        };
        assert_eq!(lift(car, [3000.0; 4]), None);
        // Leaning right cannot lift the right wheel.
        let one = lift(car, [3000.0, 0.0, 3000.0, 3000.0]).unwrap();
        assert_eq!(one.height_mm.0, [0.0; 4]);
    }

    #[test]
    fn one_wheel_in_the_air_leaves_the_others_down() {
        // The rear left 100 mm up tips the rear axle by all of it, and the
        // car's middle by half.
        let g = GeometryConfig::default();
        let car = Lean {
            front_roll: 0.0,
            rear_roll: (100.0 / g.rear_track_mm).asin().to_degrees(),
            pitch: -(50.0 / g.wheelbase_mm).asin().to_degrees(),
        };
        let l = lift(car, [3000.0, 3000.0, 0.0, 3000.0]).unwrap();
        for (is, should) in l.height_mm.0.into_iter().zip([0.0, 0.0, 100.0, 0.0]) {
            assert!((is - should).abs() < 1e-6, "{l:?}");
        }
        assert!(l.pitch_deg.abs() < 1e-9 && l.front_roll_deg == 0.0);
    }

    #[test]
    fn standing_on_one_wheel_the_others_follow_the_car() {
        let g = GeometryConfig::default();
        let car = Lean {
            front_roll: 30.0,
            rear_roll: 30.0,
            pitch: -5.0,
        };
        let l = lift(car, [0.0, 13_000.0, 0.0, 0.0]).unwrap();
        let side = g.front_track_mm / 2.0;
        let back = g.wheelbase_mm * 5f64.to_radians().sin();
        for (is, should) in l
            .height_mm
            .0
            .into_iter()
            .zip([side, 0.0, side + back, back])
        {
            assert!((is - should).abs() < 1e-6, "{l:?}");
        }
        assert!((l.pitch_deg + 5.0).abs() < 1e-9);
    }

    #[test]
    fn the_suspension_is_never_left_with_an_impossible_angle() {
        // The ground below the axles differs, as below a car in the air.
        let car = Lean {
            front_roll: 60.0,
            rear_roll: 0.0,
            pitch: 30.0,
        };
        let l = lift(car, [0.0; 4]).unwrap();
        assert!((l.pitch_deg - 30.0).abs() <= MOST_UNEXPLAINED_DEG, "{l:?}");
        let l = lift(car, [3000.0, 0.0, 0.0, 0.0]).unwrap();
        assert!((l.front_roll_deg - 60.0).abs() <= MOST_UNEXPLAINED_DEG);
    }

    #[test]
    fn a_wheel_leaves_the_ground_gradually() {
        let car = Lean {
            front_roll: 2.0,
            rear_roll: 0.0,
            pitch: 0.0,
        };
        let height = |load: f64| {
            let l = lift(car, [load, 3000.0, 3000.0, 3000.0]);
            l.map_or(0.0, |l| l.height_mm.0[0])
        };
        let mut last = height(250.0);
        assert_eq!(last, 0.0);
        for load in (0..=250).rev() {
            let now = height(f64::from(load));
            assert!(now >= last && now - last < 0.5, "{load}: {last} {now}");
            last = now;
        }
        assert!(last > 50.0);
    }
}
