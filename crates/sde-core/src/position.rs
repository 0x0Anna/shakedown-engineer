//! World position of the car, for formats that log one without GPS.
//!
//! AC Rally is Y-up: X and Z span the ground plane and Y is height, all in
//! metres. The position is the mean of the tyre contact points of the wheels on
//! the ground. The `.ld` export also has `car_pos_*`, on the same axes. Older
//! exports count the zeros of wheels in the air in it, which puts the car
//! hundreds of metres off, so it is used only without contact points.
//!
//! RBR (NGP) logs the car's own position with Z up, and is turned to match.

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
    /// World position: AC Rally's from the tyre contact points or `car_pos_*`,
    /// or RBR's `position.*`. `None` if the session has none of them.
    ///
    /// A wheel reading exactly (0, 0, 0) or a non-finite value has no contact
    /// data and is left out of the mean; samples with no valid wheel are
    /// skipped.
    #[must_use]
    pub fn world_track(&self) -> Option<WorldTrack> {
        self.contact_point_track()
            .or_else(|| self.car_position_track())
            .or_else(|| self.ngp_track())
    }

    /// `car_pos_*` of `acr_telemetry`'s `.ld` export. Samples at exactly
    /// (0, 0, 0) have no position and are skipped.
    fn car_position_track(&self) -> Option<WorldTrack> {
        let get = |axis: &str| self.channels.get(&format!("car_pos_{axis}"));
        let (cx, cy, cz) = (get("x")?, get("y")?, get("z")?);
        if !cx.varies() && !cz.varies() {
            return None;
        }
        let mut out = WorldTrack::default();
        for (t, x) in cx.clean_samples() {
            let (Some(y), Some(z)) = (cy.value_at(t), cz.value_at(t)) else {
                continue;
            };
            let valid = y.is_finite() && z.is_finite() && [x, y, z].iter().any(|v| *v != 0.0);
            if !valid || out.timecodes.last().is_some_and(|&prev| t <= prev) {
                continue;
            }
            out.timecodes.push(t);
            out.x.push(x);
            out.y.push(y);
            out.z.push(z);
        }
        (!out.timecodes.is_empty()).then_some(out)
    }

    /// NGP's position in metres. Its axes are right-handed with Z up; naming
    /// them Y, Z, X keeps them so with Y up.
    fn ngp_track(&self) -> Option<WorldTrack> {
        let get = |axis: &str| self.channels.get(&format!("position.{axis}"));
        let (across, up, height) = (get("x")?, get("y")?, get("z")?);
        if !across.varies() && !up.varies() {
            return None;
        }
        let mut out = WorldTrack::default();
        for (t, z) in across.clean_samples() {
            let (Some(x), Some(y)) = (up.value_at(t), height.value_at(t)) else {
                continue;
            };
            out.timecodes.push(t);
            out.x.push(x);
            out.y.push(y);
            out.z.push(z);
        }
        (!out.timecodes.is_empty()).then_some(out)
    }

    fn contact_point_track(&self) -> Option<WorldTrack> {
        let wheels: Vec<[&Channel; 3]> = ["FL", "FR", "RL", "RR"]
            .iter()
            .filter_map(|w| {
                let get = |axis: &str| {
                    let csv = format!("tyre_contact_point_{w}_{axis}");
                    let ld = format!("tyre_contact_{axis}_{}", w.to_lowercase());
                    let channels = &self.channels;
                    channels.get(&csv).or_else(|| channels.get(&ld))
                };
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
    fn ld_car_position_is_used_and_empty_samples_are_skipped() {
        let t = [0.0, 10.0, 20.0];
        let track = session(vec![
            channel("car_pos_x", "m", &t, &[0.0, 5.0, 6.0]),
            channel("car_pos_y", "m", &t, &[0.0, 200.0, 201.0]),
            channel("car_pos_z", "m", &t, &[0.0, -8.0, -9.0]),
        ])
        .world_track()
        .unwrap();
        assert_eq!(track.timecodes, vec![10.0, 20.0]);
        assert_eq!(track.x, vec![5.0, 6.0]);
        assert_eq!(track.y, vec![200.0, 201.0]);
        assert_eq!(track.z, vec![-8.0, -9.0]);
    }

    #[test]
    fn a_wheel_in_the_air_does_not_move_the_car_in_an_ld() {
        let t = [0.0, 10.0, 20.0];
        let mut channels = vec![
            channel("car_pos_x", "m", &t, &[100.0, 51.0, 104.0]),
            channel("car_pos_y", "m", &t, &[900.0, 450.0, 900.0]),
            channel("car_pos_z", "m", &t, &[-8.0, -4.0, -8.0]),
        ];
        for (wheel, x) in [("fl", [100.0, 0.0, 104.0]), ("fr", [100.0, 102.0, 104.0])] {
            let off = |v: f64| x.map(|x| if x == 0.0 { 0.0 } else { v });
            for (axis, values) in [("x", x), ("y", off(900.0)), ("z", off(-8.0))] {
                channels.push(channel(
                    &format!("tyre_contact_{axis}_{wheel}"),
                    "m",
                    &t,
                    &values,
                ));
            }
        }
        let track = session(channels).world_track().unwrap();
        assert_eq!(track.x, vec![100.0, 102.0, 104.0]);
        assert_eq!(track.y, vec![900.0; 3]);
        assert_eq!(track.z, vec![-8.0; 3]);
    }

    #[test]
    fn rbr_position_is_turned_to_y_up() {
        let t = [0.0, 10.0];
        let track = session(vec![
            channel("position.x", "", &t, &[1.0, 2.0]),
            channel("position.y", "", &t, &[5.0, 6.0]),
            channel("position.z", "", &t, &[100.0, 101.0]),
        ])
        .world_track()
        .unwrap();
        assert_eq!(track.z, vec![1.0, 2.0]);
        assert_eq!(track.x, vec![5.0, 6.0]);
        assert_eq!(track.y, vec![100.0, 101.0]);
    }

    #[test]
    fn plausible_moves_scale_with_speed_and_time() {
        assert!(is_plausible_move(4.0, 3.0, Some(0.0)));
        assert!(!is_plausible_move(20.0, 3.0, Some(30.0)));
        assert!(is_plausible_move(150.0, 5_000.0, Some(30.0)));
    }
}
