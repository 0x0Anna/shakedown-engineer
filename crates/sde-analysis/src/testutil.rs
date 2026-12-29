use std::collections::HashMap;

use sde_core::{Channel, KeyChannelMap, Session};

use crate::Corner;

pub fn channel(name: &str, units: &str, t: &[f64], v: &[f64]) -> Channel {
    Channel {
        name: name.into(),
        units: units.into(),
        dec_pts: 3,
        interpolate: true,
        timecodes: t.to_vec(),
        values: v.to_vec(),
    }
}

pub fn session(channels: Vec<Channel>) -> Session {
    Session {
        channels: channels.into_iter().map(|c| (c.name.clone(), c)).collect(),
        laps: Vec::new(),
        metadata: HashMap::new(),
        key_channel_map: KeyChannelMap::default(),
        file_name: "test".into(),
        time_penalties: Vec::new(),
    }
}

/// `seconds` of samples every 3 ms, with the jitter real recordings show.
pub fn times(seconds: f64) -> Vec<f64> {
    (0..(seconds * 1000.0 / 3.0) as usize)
        .map(|i| i as f64 * 3.0 + if i % 3 == 1 { 1.4 } else { 0.0 })
        .collect()
}

/// A channel computed from time in seconds.
pub fn from_fn(name: &str, units: &str, t: &[f64], f: impl Fn(f64) -> f64) -> Channel {
    let v: Vec<f64> = t.iter().map(|t| f(t / 1000.0)).collect();
    channel(name, units, t, &v)
}

/// `{base}_FL` .. `{base}_RR`, each computed from its corner and time.
pub fn wheels(base: &str, units: &str, t: &[f64], f: impl Fn(Corner, f64) -> f64) -> Vec<Channel> {
    Corner::ALL
        .into_iter()
        .map(|c| from_fn(&format!("{base}_{}", c.label()), units, t, |s| f(c, s)))
        .collect()
}
