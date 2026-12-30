//! Reading a [`Channel`] at arbitrary times, and the unit and gap rules
//! shared by the distance, stage, comparison and map code.

use crate::{Channel, Session};

/// Speed channel names across the supported exporters, checked in order.
pub(crate) const SPEED_CHANNEL_NAMES: &[&str] = &[
    "Ground Speed",
    "SPEED",
    "Speed",
    "speed",
    "Speed_kmh",
    "speed_kmh",
];

/// Shortest hole between samples that can count as a gap (milliseconds).
const MIN_GAP_MS: f64 = 2_000.0;
/// A hole also has to be this many times the median sample interval, so a
/// sparse recording is not all gaps.
const GAP_MEDIAN_FACTOR: f64 = 10.0;

impl Channel {
    /// Value at time `t` (milliseconds): linearly interpolated, or held from
    /// the previous sample when `interpolate` is `false`.
    ///
    /// Returns `None` outside the channel's own time range, for an empty
    /// channel, and where the samples involved are not finite. It does not
    /// clamp, so missing data stays distinguishable from a flat signal.
    #[must_use]
    pub fn value_at(&self, t: f64) -> Option<f64> {
        let n = self.timecodes.len().min(self.values.len());
        let times = &self.timecodes[..n];
        if n == 0 || !t.is_finite() || t < times[0] || t > times[n - 1] {
            return None;
        }
        // First sample strictly after `t`; at least 1 because times[0] <= t.
        let after = times.partition_point(|&x| x <= t).clamp(1, n);
        let before = after - 1;
        let v0 = self.values[before];
        #[allow(clippy::float_cmp)] // an exact hit needs no interpolation
        let exact = times[before] == t;
        let v = if exact || !self.interpolate || after == n {
            v0
        } else {
            let span = times[after] - times[before];
            let frac = if span > 0.0 {
                (t - times[before]) / span
            } else {
                0.0
            };
            v0 + (self.values[after] - v0) * frac
        };
        v.is_finite().then_some(v)
    }

    /// Whether the channel holds at least two different finite values.
    #[must_use]
    pub fn varies(&self) -> bool {
        let mut finite = self.values.iter().copied().filter(|v| v.is_finite());
        #[allow(clippy::float_cmp)] // "constant" means bit-for-bit repeated
        finite
            .next()
            .is_some_and(|first| finite.any(|v| v != first))
    }

    /// Finite samples in time order. Samples whose timecode steps backwards
    /// are dropped, so the result is safe to integrate or search.
    pub(crate) fn clean_samples(&self) -> Vec<(f64, f64)> {
        let mut out: Vec<(f64, f64)> = Vec::with_capacity(self.values.len());
        for (&t, &v) in self.timecodes.iter().zip(&self.values) {
            let in_order = out.last().is_none_or(|&(prev, _)| t > prev);
            if t.is_finite() && v.is_finite() && in_order {
                out.push((t, v));
            }
        }
        out
    }
}

impl Session {
    /// The session's speed channel, if it has one.
    #[must_use]
    pub fn speed_channel(&self) -> Option<&Channel> {
        self.channels.get(self.key_channel_map.speed.as_ref()?)
    }

    /// The channel behind [`KeyChannelMap::distance`](crate::KeyChannelMap),
    /// exported or derived.
    #[must_use]
    pub fn distance_channel(&self) -> Option<&Channel> {
        self.channels.get(self.key_channel_map.distance.as_ref()?)
    }

    /// The whole recording as `(start_ms, end_ms)`, from the channel
    /// timecodes. The start can be negative (see [`Channel::timecodes`]).
    #[must_use]
    pub fn full_range(&self) -> (f64, f64) {
        let mut range: Option<(f64, f64)> = None;
        for c in self.channels.values() {
            if let (Some(&a), Some(&b)) = (c.timecodes.first(), c.timecodes.last()) {
                if a.is_finite() && b.is_finite() {
                    range = Some(range.map_or((a, b), |(s, e)| (s.min(a), e.max(b))));
                }
            }
        }
        range.unwrap_or((0.0, 0.0))
    }
}

/// Factor converting `channel`'s values to metres per second.
///
/// Falls back to a `kmh` suffix in the channel name when the unit is blank.
/// Returns `None` for an unrecognised unit: a guess would silently scale
/// every distance built from it.
#[must_use]
pub fn speed_to_mps_factor(channel: &Channel) -> Option<f64> {
    let unit: String = channel
        .units
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '.')
        .collect();
    match unit.as_str() {
        "m/s" | "mps" | "ms-1" => Some(1.0),
        "km/h" | "kmh" | "kph" | "kmph" => Some(1.0 / 3.6),
        "mph" | "mi/h" => Some(0.447_04),
        "kn" | "kt" | "kts" | "knots" => Some(1852.0 / 3600.0),
        "ft/s" | "fps" => Some(0.3048),
        "" if channel.name.to_lowercase().ends_with("kmh") => Some(1.0 / 3.6),
        _ => None,
    }
}

/// Factor converting a distance channel's values to metres. A blank or
/// unrecognised unit is taken as metres, which every exporter seen uses.
#[must_use]
pub fn distance_to_m_factor(channel: &Channel) -> f64 {
    match channel.units.trim().to_lowercase().as_str() {
        "km" => 1000.0,
        "mi" | "mile" | "miles" => 1609.344,
        "ft" => 0.3048,
        _ => 1.0,
    }
}

/// Interval between consecutive samples above which the recording has a gap:
/// 2 s, or ten times the median interval if that is longer.
#[must_use]
pub fn gap_threshold_ms(timecodes: &[f64]) -> f64 {
    let mut steps: Vec<f64> = timecodes
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|d| d.is_finite() && *d > 0.0)
        .collect();
    if steps.is_empty() {
        return MIN_GAP_MS;
    }
    let mid = steps.len() / 2;
    let (_, median, _) = steps.select_nth_unstable_by(mid, f64::total_cmp);
    MIN_GAP_MS.max(*median * GAP_MEDIAN_FACTOR)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::channel;

    #[test]
    fn value_at_interpolates_holds_and_never_clamps() {
        let mut c = channel("a", "", &[0.0, 10.0, 20.0], &[0.0, 10.0, f64::NAN]);
        assert_eq!(c.value_at(5.0), Some(5.0));
        assert_eq!(c.value_at(10.0), Some(10.0));
        assert_eq!(c.value_at(15.0), None);
        assert_eq!(c.value_at(-1.0), None);
        assert_eq!(c.value_at(21.0), None);
        assert_eq!(c.value_at(f64::NAN), None);
        c.interpolate = false;
        assert_eq!(c.value_at(9.0), Some(0.0));
        assert_eq!(channel("e", "", &[], &[]).value_at(0.0), None);
        // Mismatched lengths must not index out of bounds.
        assert_eq!(
            channel("m", "", &[0.0, 1.0], &[3.0]).value_at(0.0),
            Some(3.0)
        );
    }

    #[test]
    fn speed_units_convert_and_unknown_units_are_refused() {
        let f = |unit: &str| speed_to_mps_factor(&channel("speed", unit, &[], &[]));
        assert_eq!(f("m/s"), Some(1.0));
        assert_eq!(f("km/h"), Some(1.0 / 3.6));
        assert_eq!(f("mph"), Some(0.447_04));
        assert_eq!(f(""), None);
        assert_eq!(f("furlongs"), None);
        assert_eq!(
            speed_to_mps_factor(&channel("Speed_kmh", "", &[], &[])),
            Some(1.0 / 3.6)
        );
    }

    #[test]
    fn gap_threshold_follows_the_sample_rate() {
        let dense: Vec<f64> = (0..100).map(|i| f64::from(i) * 3.0).collect();
        assert_eq!(gap_threshold_ms(&dense), 2_000.0);
        let sparse: Vec<f64> = (0..100).map(|i| f64::from(i) * 5_000.0).collect();
        assert_eq!(gap_threshold_ms(&sparse), 50_000.0);
        assert_eq!(gap_threshold_ms(&[]), 2_000.0);
    }

    #[test]
    fn varies_ignores_nan() {
        assert!(!channel("c", "", &[0.0, 1.0, 2.0], &[4.0, f64::NAN, 4.0]).varies());
        assert!(channel("c", "", &[0.0, 1.0], &[4.0, 5.0]).varies());
        assert!(!channel("c", "", &[], &[]).varies());
    }
}
