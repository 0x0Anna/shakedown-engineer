//! Builders shared by this crate's unit tests.

use std::collections::HashMap;
use std::ops::Range;

use sde_core::{Channel, KeyChannelMap, Session};

use crate::TrackPath;

pub fn channel(name: &str, units: &str, timecodes: &[f64], values: &[f64]) -> Channel {
    Channel {
        name: name.to_string(),
        units: units.to_string(),
        dec_pts: 2,
        interpolate: true,
        timecodes: timecodes.to_vec(),
        values: values.to_vec(),
    }
}

pub fn session(channels: Vec<Channel>) -> Session {
    Session {
        channels: channels.into_iter().map(|c| (c.name.clone(), c)).collect(),
        laps: Vec::new(),
        metadata: HashMap::new(),
        key_channel_map: KeyChannelMap::default(),
        file_name: "test".to_string(),
        time_penalties: Vec::new(),
    }
}

/// An AC Rally style session sampled every 10 ms, from a function giving the
/// map position and height `(x, y, elevation)`. Speed is a flat 108 km/h.
pub fn world_session(steps: Range<i32>, at: impl Fn(i32) -> (f64, f64, f64)) -> Session {
    let t: Vec<f64> = steps.clone().map(|i| f64::from(i) * 10.0).collect();
    let places: Vec<(f64, f64, f64)> = steps.map(at).collect();
    let pick = |f: fn(&(f64, f64, f64)) -> f64| places.iter().map(f).collect::<Vec<_>>();
    // Map x is game Z, map y is game X, height is game Y.
    let mut s = session(vec![
        channel("tyre_contact_point_FL_z", "m", &t, &pick(|p| p.0)),
        channel("tyre_contact_point_FL_x", "m", &t, &pick(|p| p.1)),
        channel("tyre_contact_point_FL_y", "m", &t, &pick(|p| p.2)),
        channel("speed_kmh", "km/h", &t, &vec![108.0; t.len()]),
    ]);
    s.key_channel_map.speed = Some("speed_kmh".into());
    s
}

/// One lap of a circle from the origin heading along +x; `side` is 1 for a
/// left turn and -1 for a right. Height is a constant 100 m, because a point
/// at exactly (0, 0, 0) reads as "no contact data".
pub fn circle(radius: f64, side: f64) -> TrackPath {
    let length = std::f64::consts::TAU * radius;
    #[allow(clippy::cast_possible_truncation)]
    let steps = (length / 0.3).round() as i32;
    let s = world_session(0..steps + 1, |i| {
        let a = std::f64::consts::TAU * f64::from(i) / f64::from(steps);
        (radius * a.sin(), side * radius * (1.0 - a.cos()), 100.0)
    });
    TrackPath::from_session(&s, (0.0, 1e9)).unwrap()
}
