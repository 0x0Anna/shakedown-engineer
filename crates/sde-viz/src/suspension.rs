//! Camber change from suspension travel, on a generic strut suspension.
//!
//! Neither AC Rally nor RBR records camber. This uses the layout RBR's cars
//! have, with typical rather than any one car's dimensions, for all four
//! wheels: a lower arm pivoting on the body, and a strut fixed to the wheel
//! carrier whose top is fixed to the body. As the wheel moves up, the arm swings and the strut leans.

use sde_analysis::{GeometryConfig, PerCorner};

/// Ball joint at the outer end of the lower arm, inboard of the wheel's
/// middle and above the ground, in mm with the car level.
pub(crate) const BALL_JOINT: (f64, f64) = (100.0, 190.0);
/// Inner pivot of the lower arm, measured the same way.
pub(crate) const ARM_PIVOT: (f64, f64) = (440.0, 230.0);
/// Top of the strut, measured the same way.
pub(crate) const STRUT_TOP: (f64, f64) = (215.0, 780.0);

/// Lean of the strut in degrees with the wheel `compression_mm` up from
/// level: positive has the top inboard of the ball joint.
fn strut_lean_deg(compression_mm: f64) -> f64 {
    let (span, rise) = (ARM_PIVOT.0 - BALL_JOINT.0, BALL_JOINT.1 - ARM_PIVOT.1);
    let arm = span.hypot(rise);
    let height = (rise + compression_mm).clamp(-0.9 * arm, 0.9 * arm);
    let reach = (arm * arm - height * height).sqrt();
    let inboard = STRUT_TOP.0 - (ARM_PIVOT.0 - reach);
    inboard
        .atan2(STRUT_TOP.1 - ARM_PIVOT.1 - height)
        .to_degrees()
}

/// Camber against the body, as a change from level. Negative has the top of
/// the wheel moving inboard, as it does in compression.
fn camber_to_body_deg(compression_mm: f64) -> f64 {
    strut_lean_deg(0.0) - strut_lean_deg(compression_mm)
}

/// Camber against the road, as a change from level in degrees, for travel
/// changes in mm. The body's lean at each axle, seen from the line through
/// that axle's wheels, adds to the strut's own movement.
pub(crate) fn camber_change_deg(
    change_mm: &PerCorner<f64>,
    geometry: &GeometryConfig,
) -> PerCorner<f64> {
    let axle = |left: f64, right: f64, track: f64| {
        // Positive leans right, which tips the right wheel's top outwards.
        let lean = (right - left).atan2(track).to_degrees();
        (
            camber_to_body_deg(left) - lean,
            camber_to_body_deg(right) + lean,
        )
    };
    let [fl, fr, rl, rr] = change_mm.0;
    let front = axle(fl, fr, geometry.front_track_mm);
    let rear = axle(rl, rr, geometry.rear_track_mm);
    PerCorner([front.0, front.1, rear.0, rear.1])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_strut_gains_negative_camber_in_compression_at_a_typical_rate() {
        assert!(camber_to_body_deg(0.0).abs() < 1e-12);
        let bump = camber_to_body_deg(50.0);
        assert!((-2.0..-0.5).contains(&bump), "{bump}");
        let droop = camber_to_body_deg(-50.0);
        assert!((0.5..2.5).contains(&droop), "{droop}");
        // Nonsense travel must not produce NaN.
        assert!(camber_to_body_deg(5000.0).is_finite());
    }

    #[test]
    fn leaning_tips_the_outer_wheel_out_and_both_sides_mirror() {
        let g = GeometryConfig::default();
        let left_turn = camber_change_deg(&PerCorner([-30.0, 30.0, 0.0, 0.0]), &g);
        let right_turn = camber_change_deg(&PerCorner([30.0, -30.0, 0.0, 0.0]), &g);
        let [fl, fr, rl, rr] = left_turn.0;
        assert!(fr > 0.0 && fl < 0.0, "{left_turn:?}");
        assert!(rl.abs() < 1e-12 && rr.abs() < 1e-12);
        assert!((fr - right_turn.0[0]).abs() < 1e-12);
        // Pure heave: the same on both sides.
        let heave = camber_change_deg(&PerCorner([40.0; 4]), &g);
        assert!(heave
            .0
            .iter()
            .all(|c| (c - heave.0[0]).abs() < 1e-12 && *c < 0.0));
    }
}
