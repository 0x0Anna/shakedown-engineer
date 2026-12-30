//! Choosing a session's distance channel, and synthesising one from speed
//! when the recording has none.

use std::collections::HashMap;

use crate::sampling::{gap_threshold_ms, speed_to_mps_factor};
use crate::{Channel, Session};

/// Name of the synthesised distance channel. No exporter uses it, so its
/// presence in `KeyChannelMap::distance` means the distance is derived; see
/// [`Session::distance_is_derived`].
pub const DERIVED_DISTANCE_CHANNEL: &str = "Distance (derived)";

/// Exported distance channel names, checked in order.
///
/// iRacing's IBT format exposes `LapDist` directly (meters, resets to 0 each
/// lap; see `docs/FORMATS.md`). `"Distance"` is the
/// more generic name real MoTeC hardware/software tends to use, a best-effort
/// guess pending a confirmed real-hardware example. `LapDistance_m` is
/// `shtep`'s, and `distance_traveled` is AC Rally's graphics-page counter as
/// exported by `acr_telemetry`.
const DISTANCE_CHANNEL_NAMES: &[&str] =
    &["LapDist", "Distance", "LapDistance_m", "distance_traveled"];

impl Session {
    /// Whether [`KeyChannelMap::distance`](crate::KeyChannelMap) is
    /// integrated from speed rather than recorded by the sim.
    ///
    /// A derived distance is an odometer: it starts at the beginning of the
    /// recording, never resets, includes wheelspin and extra metres driven
    /// off line, and drives on after a "recover vehicle" teleport. Compare it
    /// between runs after rebasing (see [`crate::compare`]), and do not read
    /// it as an absolute stage position.
    #[must_use]
    pub fn distance_is_derived(&self) -> bool {
        self.key_channel_map.distance.as_deref() == Some(DERIVED_DISTANCE_CHANNEL)
    }
}

/// Pick the distance channel for a session being built: the first exported
/// one that varies, else one integrated from `speed` (inserted into
/// `channels`), else whatever flat exported channel exists.
pub(crate) fn resolve_distance(
    channels: &mut HashMap<String, Channel>,
    speed: Option<&str>,
) -> Option<String> {
    let exported = |c: &HashMap<String, Channel>, need_signal: bool| {
        DISTANCE_CHANNEL_NAMES
            .iter()
            .find(|name| c.get(**name).is_some_and(|ch| !need_signal || ch.varies()))
            .map(|name| (*name).to_string())
    };
    if let Some(name) = exported(channels, true) {
        return Some(name);
    }
    let derived = speed
        .and_then(|name| channels.get(name))
        .and_then(integrate_speed);
    if let Some(derived) = derived {
        channels.insert(DERIVED_DISTANCE_CHANNEL.to_string(), derived);
        return Some(DERIVED_DISTANCE_CHANNEL.to_string());
    }
    exported(channels, false)
}

/// Integrate a speed channel over its real timecodes into a cumulative
/// distance channel in metres, starting at 0.
///
/// Uses the trapezoid rule. Non-finite samples and samples whose timecode
/// steps backwards are skipped, and a negative speed counts as movement. No
/// distance is added across a gap (see [`gap_threshold_ms`]), because a
/// paused recording and a dropped one look the same and inventing up to a
/// minute of driving is the worse error. Returns `None` if the unit is
/// unknown, or the car never moves.
#[must_use]
pub fn integrate_speed(speed: &Channel) -> Option<Channel> {
    let factor = speed_to_mps_factor(speed)?;
    let samples = speed.clean_samples();
    let timecodes: Vec<f64> = samples.iter().map(|s| s.0).collect();
    let mps: Vec<f64> = samples.iter().map(|s| s.1.abs() * factor).collect();
    let values = cumulative_distance(&timecodes, &mps);
    if values.last().is_none_or(|&total| total <= 0.0) {
        return None;
    }
    Some(Channel {
        name: DERIVED_DISTANCE_CHANNEL.to_string(),
        units: "m".to_string(),
        dec_pts: 1,
        interpolate: true,
        timecodes,
        values,
    })
}

/// Cumulative metres at each sample of a clean speed series in m/s.
pub(crate) fn cumulative_distance(timecodes: &[f64], mps: &[f64]) -> Vec<f64> {
    let gap = gap_threshold_ms(timecodes);
    let mut total = 0.0;
    let mut out = Vec::with_capacity(mps.len());
    for i in 0..mps.len().min(timecodes.len()) {
        if i > 0 {
            let dt = timecodes[i] - timecodes[i - 1];
            if dt <= gap {
                total += 0.5 * (mps[i] + mps[i - 1]) * dt / 1000.0;
            }
        }
        out.push(total);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{channel, session};

    #[test]
    fn constant_speed_integrates_exactly_on_uneven_timecodes() {
        let t = [0.0, 3.0, 11.0, 500.0, 2_000.0];
        let d = integrate_speed(&channel("s", "km/h", &t, &[72.0; 5])).unwrap();
        assert!((d.values[4] - 40.0).abs() < 1e-9);
        assert!((d.values[3] - 10.0).abs() < 1e-9);
        assert_eq!(d.units, "m");
    }

    #[test]
    fn a_gap_adds_no_distance_and_nan_is_bridged() {
        let t = [0.0, 100.0, 200.0, 300.0, 60_300.0, 60_400.0];
        let v = [10.0, 10.0, f64::NAN, 10.0, 10.0, 10.0];
        let d = integrate_speed(&channel("s", "m/s", &t, &v)).unwrap();
        assert!((d.values.last().unwrap() - 4.0).abs() < 1e-9);
    }

    #[test]
    fn degenerate_speed_yields_no_channel() {
        assert!(integrate_speed(&channel("s", "m/s", &[], &[])).is_none());
        assert!(integrate_speed(&channel("s", "m/s", &[0.0, 1.0], &[0.0, 0.0])).is_none());
        assert!(integrate_speed(&channel("s", "?", &[0.0, 1.0], &[5.0, 5.0])).is_none());
    }

    #[test]
    fn a_varying_export_wins_and_a_constant_one_does_not() {
        let t = [0.0, 1000.0];
        let speed = channel("speed_kmh", "km/h", &t, &[36.0, 36.0]);
        let mut s = session(vec![
            speed.clone(),
            channel("distance_traveled", "m", &t, &[5.0, 15.0]),
        ]);
        let got = resolve_distance(&mut s.channels, Some("speed_kmh"));
        assert_eq!(got.as_deref(), Some("distance_traveled"));

        let mut s = session(vec![
            speed,
            channel("distance_traveled", "m", &t, &[0.0, 0.0]),
        ]);
        s.key_channel_map.distance = resolve_distance(&mut s.channels, Some("speed_kmh"));
        assert!(s.distance_is_derived());
        assert_eq!(s.distance_channel().unwrap().values, vec![0.0, 10.0]);
    }
}
