//! Analysis results as ordinary channels, to plot next to the logged ones.

use sde_core::Channel;

use crate::dampers::velocity_traces;
use crate::series::Ctx;
use crate::{attitude_trace, AnalysisConfig, TimeRange};

/// Every trace the session has the data for: `Damper Velocity FL` .. `RR`
/// (mm/s, bump positive), `Est. Roll` and `Est. Pitch` (deg), and
/// `Est. Ride Height Change Front` and `Rear` (mm).
///
/// Empty if suspension travel is not logged. Signs are those of
/// [`crate::AttitudeTrace`].
#[must_use]
pub fn derived_channels(
    session: &sde_core::Session,
    range: TimeRange,
    config: &AnalysisConfig,
) -> Vec<Channel> {
    let make = |name: String, units: &str, dec_pts, timecodes, values| Channel {
        name,
        units: units.to_string(),
        dec_pts,
        interpolate: true,
        timecodes,
        values,
    };
    let mut channels = Vec::new();
    if let Ok(traces) = Ctx::new(session, range, config).and_then(|ctx| velocity_traces(&ctx)) {
        for (corner, (t, v)) in crate::Corner::ALL.into_iter().zip(traces.0) {
            let name = format!("Damper Velocity {}", corner.label());
            channels.push(make(name, "mm/s", 0, t, v));
        }
    }
    if let Ok(a) = attitude_trace(session, range, config) {
        for (name, units, dec_pts, values) in [
            ("Est. Roll", "deg", 2, a.roll_deg),
            ("Est. Pitch", "deg", 2, a.pitch_deg),
            ("Est. Ride Height Change Front", "mm", 0, a.front_height_mm),
            ("Est. Ride Height Change Rear", "mm", 0, a.rear_height_mm),
        ] {
            let (t, v) = a
                .timecodes
                .iter()
                .zip(values)
                .filter(|(_, v)| v.is_finite())
                .unzip();
            channels.push(make(name.to_string(), units, dec_pts, t, v));
        }
    }
    channels
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{session, times, wheels};

    #[test]
    fn derived_channels_are_plottable() {
        let t = times(1.0);
        let s = session(wheels("suspension_travel", "mm", &t, |_, s| {
            5.0 + 100.0 * s
        }));
        let channels = derived_channels(&s, TimeRange::whole(&s), &AnalysisConfig::default());
        assert_eq!(channels.len(), 8);
        assert!(channels.iter().all(|c| c.values.len() == t.len()));
        assert!(channels[0].values.iter().all(|v| (v - 100.0).abs() < 1e-6));
        assert!(derived_channels(
            &session(vec![]),
            TimeRange::new(0.0, 1.0),
            &AnalysisConfig::default()
        )
        .is_empty());
    }
}
