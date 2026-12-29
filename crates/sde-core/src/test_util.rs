//! Builders shared by this crate's unit tests.

use std::collections::HashMap;

use crate::{Channel, KeyChannelMap, Session};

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
