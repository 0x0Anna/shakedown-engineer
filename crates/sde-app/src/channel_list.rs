//! The channel list, sorted into topics. A recording has up to some 290
//! channels, named differently by every game, so this goes by words in the
//! names. The names themselves are shown as recorded.

use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Topic {
    Driving,
    Suspension,
    Tyres,
    Brakes,
    Engine,
    Motion,
    Other,
}

const TOPICS: [Topic; 7] = [
    Topic::Driving,
    Topic::Suspension,
    Topic::Tyres,
    Topic::Brakes,
    Topic::Engine,
    Topic::Motion,
    Topic::Other,
];

/// What the driver does and how fast the car goes, in lower case.
const DRIVING: &[&str] = &[
    "speed",
    "ground speed",
    "speed_kmh",
    "rpm",
    "rpms",
    "engine0_rpm",
    "enginerotation",
    "throttle",
    "throttle_pct",
    "throttleraw",
    "gas",
    "brake",
    "brake_pct",
    "brakeraw",
    "footbrakepressure",
    "clutch",
    "clutchraw",
    "handbrake",
    "handbrakeraw",
    "handbrakepressure",
    "gear",
    "steering",
    "steeringwheelangle",
    "steerangle",
    "steerangle_deg",
    "steer_angle",
    "abs",
    "tc",
    "distance",
    "distance (derived)",
    "lapdist",
    "traveldistance",
];

/// Starts of names about the session, the pits and the car's settings, which
/// also mention tyres and brakes.
const BOOKKEEPING: &[&str] = &[
    "session",
    "player",
    "pitsv",
    "pitstop",
    "pitopt",
    "pitrepair",
    "lap",
    "dp",
    "dc",
    "chan",
    "steeringwheel",
];

/// The first topic with a matching word wins.
const WORDS: [(Topic, &[&str]); 5] = [
    (
        Topic::Suspension,
        &[
            "susp",
            "sus_",
            "damp",
            "shock",
            "defl",
            "spring",
            "strut",
            "bump",
            "rollbar",
            "rideheight",
            "ride_height",
        ],
    ),
    (Topic::Brakes, &["brake", "disc_", "pad_"]),
    (
        Topic::Tyres,
        &[
            "tyre", "tire", "tread", "wheel", "slip", "rumble", "fz_", "my_", "mz_",
        ],
    ),
    (
        Topic::Engine,
        &[
            "engine", "rpm", "oil", "water", "fuel", "coolant", "manifold", "boost", "turbo",
            "voltage",
        ],
    ),
    (
        Topic::Motion,
        &[
            "accel", "veloc", "angular", "yaw", "pitch", "roll", "roty", "heading", "g_force",
            "g_lat", "g_lon", "position", "_pos_",
        ],
    ),
];

/// Names that start with a wheel, as in `LFtempCL` and `RB.pressure`.
const WHEELS: [&str; 6] = ["LF", "RF", "LR", "RR", "LB", "RB"];

impl Topic {
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Driving => "Driving",
            Self::Suspension => "Suspension",
            Self::Tyres => "Tyres and wheels",
            Self::Brakes => "Brakes",
            Self::Engine => "Engine",
            Self::Motion => "Motion and position",
            Self::Other => "Other",
        }
    }

    #[must_use]
    pub fn of(name: &str) -> Self {
        let lower = name.to_lowercase();
        if DRIVING.contains(&lower.as_str()) {
            return Self::Driving;
        }
        if BOOKKEEPING.iter().any(|start| lower.starts_with(start)) {
            return Self::Other;
        }
        let by_word = WORDS
            .iter()
            .find(|(_, words)| words.iter().any(|word| lower.contains(word)));
        match by_word {
            Some((topic, _)) => *topic,
            None if WHEELS.iter().any(|wheel| name.starts_with(wheel)) => Self::Tyres,
            None => Self::Other,
        }
    }
}

/// One line of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Topic {
        title: &'static str,
        count: usize,
        open: bool,
    },
    Channel(String),
}

/// `names` under their topics, in the given order. Topics whose title is not
/// in `open` show only that; `all_open` is for search results.
#[must_use]
pub fn rows(names: &[String], open: &HashSet<String>, all_open: bool) -> Vec<Row> {
    let mut rows = Vec::new();
    for topic in TOPICS {
        let of_topic: Vec<&String> = names.iter().filter(|n| Topic::of(n) == topic).collect();
        if of_topic.is_empty() {
            continue;
        }
        let title = topic.title();
        let open = all_open || open.contains(title);
        rows.push(Row::Topic {
            title,
            count: of_topic.len(),
            open,
        });
        if open {
            rows.extend(of_topic.into_iter().cloned().map(Row::Channel));
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_games_names_land_in_the_same_topics() {
        let expected = [
            // RBR, iRacing, AC Rally, MoTeC
            (
                Topic::Driving,
                ["engineRotation", "SteeringWheelAngle", "gas", "THROTTLE"],
            ),
            (
                Topic::Suspension,
                [
                    "LB.rollbarForce",
                    "LFrideHeight",
                    "suspension_travel_mm_fl",
                    "SUS_TRAVEL_LF",
                ],
            ),
            (
                Topic::Tyres,
                [
                    "RB.segmentData[0].temperature",
                    "LFtempCL",
                    "slip_angle_fl",
                    "TYRE_PRESS_LF",
                ],
            ),
            (
                Topic::Brakes,
                [
                    "LB.brakeDiskTemp",
                    "LFbrakeLinePress",
                    "pad_life_fl",
                    "BRAKE_TEMP_LF",
                ],
            ),
            (
                Topic::Motion,
                ["vecLinearVelocityCar.x", "RollRate", "g_force_x", "G_LAT"],
            ),
            (
                Topic::Other,
                ["progress", "dpLFTireChange", "packet_id", "LAP_BEACON"],
            ),
        ];
        for (topic, names) in expected {
            for name in names {
                assert_eq!(Topic::of(name), topic, "{name}");
            }
        }
    }

    #[test]
    fn closed_topics_show_their_count_and_a_search_opens_all() {
        let names: Vec<String> = ["LFtempL", "LFtempM", "Speed"].map(String::from).into();
        let open = HashSet::from(["Driving".to_string()]);
        let topic = |title, count, open| Row::Topic { title, count, open };
        let channel = |name: &str| Row::Channel(name.into());
        assert_eq!(
            rows(&names, &open, false),
            [
                topic("Driving", 1, true),
                channel("Speed"),
                topic("Tyres and wheels", 2, false),
            ]
        );
        assert_eq!(rows(&names, &open, true).len(), 5);
        assert!(rows(&[], &open, true).is_empty());
    }
}
