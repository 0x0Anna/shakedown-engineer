//! World position of the car, for formats that log one without GPS.
//!
//! AC Rally is Y-up: X and Z span the ground plane and Y is height, all in
//! metres. The CSV has no car position, so it is taken as the mean of the four
//! tyre contact points.

use crate::{Channel, Session};

/// World position over time. All vectors have the same length, timecodes
/// increase, and every value is finite.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WorldTrack {
    pub timecodes: Vec<f64>,
    pub x: Vec<f64>,
    /// Height.
    pub y: Vec<f64>,
    pub z: Vec<f64>,
}

/// Movement below this is never called a teleport, however short the time.
const MIN_JUMP_M: f64 = 5.0;
/// Allowance over the measured speed for the car speeding up between samples.
const SPEED_MARGIN: f64 = 2.0;
/// Speed assumed when the session has no usable speed channel.
const FALLBACK_SPEED_MPS: f64 = 120.0;

/// Whether moving `distance_m` in `dt_ms` is possible at about `speed_mps`
/// (the higher of the speeds either side), or is a teleport: a reset to the
/// road, or a stage restart.
#[must_use]
pub fn is_plausible_move(distance_m: f64, dt_ms: f64, speed_mps: Option<f64>) -> bool {
    let speed = speed_mps.map_or(FALLBACK_SPEED_MPS, |v| v.abs() * SPEED_MARGIN);
    distance_m <= MIN_JUMP_M + speed * dt_ms.max(0.0) / 1000.0
}

impl Session {
    /// AC Rally world position from the tyre contact points, or `None` if the
    /// session has none.
    ///
    /// A wheel reading exactly (0, 0, 0) or a non-finite value has no contact
    /// data and is left out of the mean; samples with no valid wheel are
    /// skipped.
    #[must_use]
    pub fn world_track(&self) -> Option<WorldTrack> {
        let wheels: Vec<[&Channel; 3]> = ["FL", "FR", "RL", "RR"]
            .iter()
            .filter_map(|w| {
                let get = |axis: &str| self.channels.get(&format!("tyre_contact_point_{w}_{axis}"));
                Some([get("x")?, get("y")?, get("z")?])
            })
            .collect();
        let base = &wheels.first()?[0].timecodes;

        let read = |c: &Channel, i: usize, t: f64| {
            // Channels from one CSV share timecodes; fall back to a lookup
            // when a channel is missing samples.
            if c.timecodes.len() == base.len() && c.values.len() == base.len() {
                c.values[i]
            } else {
                c.value_at(t).unwrap_or(f64::NAN)
            }
        };
        let mut out = WorldTrack::default();
        for (i, &t) in base.iter().enumerate() {
            if !t.is_finite() || out.timecodes.last().is_some_and(|&prev| t <= prev) {
                continue;
            }
            let mut sum = [0.0_f64; 3];
            let mut valid = 0.0;
            for wheel in &wheels {
                let p = wheel.map(|c| read(c, i, t));
                let has_contact = p.iter().all(|v| v.is_finite()) && p.iter().any(|v| *v != 0.0);
                if has_contact {
                    for (s, v) in sum.iter_mut().zip(p) {
                        *s += v;
                    }
                    valid += 1.0;
                }
            }
            if valid > 0.0 {
                out.timecodes.push(t);
                out.x.push(sum[0] / valid);
                out.y.push(sum[1] / valid);
                out.z.push(sum[2] / valid);
            }
        }
        (!out.timecodes.is_empty()).then_some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{channel, session};

    #[test]
    fn averages_wheels_and_ignores_ones_without_data() {
        let t = [0.0, 10.0, 20.0];
        let mut channels = Vec::new();
        for (wheel, x) in [("FL", 1.0), ("FR", 3.0)] {
            // Second sample: FR has no data. Third: neither has.
            let xs = if wheel == "FR" {
                [x, 0.0, 0.0]
            } else {
                [x, x, 0.0]
            };
            channels.push(channel(
                &format!("tyre_contact_point_{wheel}_x"),
                "m",
                &t,
                &xs,
            ));
            for axis in ["y", "z"] {
                let name = format!("tyre_contact_point_{wheel}_{axis}");
                channels.push(channel(&name, "m", &t, &[0.0; 3]));
            }
        }
        let track = session(channels).world_track().unwrap();
        assert_eq!(track.timecodes, vec![0.0, 10.0]);
        assert_eq!(track.x, vec![2.0, 1.0]);
        assert!(session(vec![]).world_track().is_none());
    }

    #[test]
    fn plausible_moves_scale_with_speed_and_time() {
        assert!(is_plausible_move(4.0, 3.0, Some(0.0)));
        assert!(!is_plausible_move(20.0, 3.0, Some(30.0)));
        assert!(is_plausible_move(150.0, 5_000.0, Some(30.0)));
    }
}
