//! Adapter: Assetto Corsa Rally's saved car setups (`CarSetupsDataSaveSlot.sav`)
//! -> [`Setup`].
//!
//! `sde-acr` parses the save into dotted keys with text values
//! (`Brakes.FrontLeft.PadCompound` = `(Pads:Type00_Soft)`). This maps that
//! onto the sim-agnostic model: the first path segment becomes the group
//! (`Brakes`, `Differentials`, `Suspensions`, ...), the rest the entry, and
//! each value becomes a number or a text, so [`crate::diff`] can report
//! "front bias 0.50 -> 0.54" with a delta rather than as an opaque string.
//!
//! One file holds many setups (per car, per stage), so loading returns a
//! list; pick one by name and car.

use std::path::Path;

use sde_acr::savegame::{parse_car_setups, SavedSetup};
use sde_acr::AcrError;

use crate::model::{Setup, SetupEntry, SetupGroup, SetupValue};

/// What [`Setup::source`] is set to for these sheets.
pub const SOURCE: &str = "AC Rally saved setup";

/// Units, matched as a case-insensitive *suffix* of the dotted key.
///
/// Deliberately short. Only units confirmed against other data are listed:
/// tyre pressure is psi (the recorded `wheel_pressure_*` channels sit at
/// 28.9..29.6 psi against a 31 psi setting), master cylinder bores are
/// mm (19.05 and 20.64 are exactly 3/4" and 13/16"), and the game's setup
/// screen shows rebound in Ns/m. Spring rates, anti-roll
/// bars, camber and toe are left unlabelled: their magnitudes fit several
/// unit systems and a wrong unit on a setup sheet is worse than none.
const UNITS: &[(&str, &str)] = &[
    ("TyrePressure", "psi"),
    ("MasterCylinderFront", "mm"),
    ("MasterCylinderRear", "mm"),
    ("SlowRebound", "Ns/m"),
    ("FastRebound", "Ns/m"),
];

/// Steps the game rounds to, by car and group. They differ between cars and
/// the save does not state them, so only cars with evidence are listed. On
/// the Fabia, 3850 and 3150 in the save became 3750 and 3250 in the game.
/// For the other two it is the common step of 14 different saved values.
const STEPS: &[(&str, &str, f64)] = &[
    ("SkodaFabiaRSRally2", "Dampers", 250.0),
    ("Peugeot206", "Dampers", 250.0),
    ("Hyundaii20NRally2", "Dampers", 125.0),
];

/// Cars whose setup screen offers pads, but no choice of disc or caliper.
/// The game ignores another disc written to the save.
const FIXED_BRAKES: &[&str] = &["SkodaFabiaRSRally2", "Hyundaii20NRally2"];

#[must_use]
pub fn brakes_are_fixed(setup: &Setup) -> bool {
    let car = setup.car.as_deref().filter(|_| setup.source == SOURCE);
    car.is_some_and(|car| FIXED_BRAKES.iter().any(|c| c.eq_ignore_ascii_case(car)))
}

/// The rally of the setup's stage: `Sweden` of `SwedenS1Vargasen`.
pub(crate) fn rally(setup: &Setup) -> Option<&str> {
    let stage = setup.stage.as_deref()?;
    let end = stage
        .as_bytes()
        .windows(2)
        .position(|w| w[0] == b'S' && w[1].is_ascii_digit())
        .filter(|end| *end > 0);
    Some(&stage[..end.unwrap_or(stage.len())])
}

/// Which wheels the engine drives: the save has a differential for each driven
/// axle, and none for the other. `None` for another game or without any.
#[must_use]
pub fn driven_wheels(setup: &Setup) -> Option<&'static str> {
    let group = setup
        .group("Differentials")
        .filter(|_| setup.source == SOURCE)?;
    let has = |axle: &str| group.entries.iter().any(|e| e.key.starts_with(axle));
    match (has("Front."), has("Rear.")) {
        (true, true) => Some("all four"),
        (true, false) => Some("front"),
        (false, true) => Some("rear"),
        (false, false) => None,
    }
}

/// The step of a car's values in one group, where it is known.
#[must_use]
pub fn step(setup: &Setup, group: &str) -> Option<f64> {
    let car = setup.car.as_deref().filter(|_| setup.source == SOURCE)?;
    STEPS
        .iter()
        .find(|(c, g, _)| c.eq_ignore_ascii_case(car) && g.eq_ignore_ascii_case(group))
        .map(|(_, _, step)| *step)
}

/// Load every saved setup in a `CarSetupsDataSaveSlot.sav`, in file order.
///
/// # Errors
///
/// Any [`AcrError`] from parsing the save.
pub fn load_sav(path: &Path) -> Result<Vec<Setup>, AcrError> {
    let save = parse_car_setups(path)?;
    Ok(save.setups().map(from_saved).collect())
}

/// Adapt one parsed setup onto the sim-agnostic model.
#[must_use]
pub fn from_saved(saved: &SavedSetup) -> Setup {
    let mut groups: Vec<SetupGroup> = Vec::new();
    for (key, raw) in &saved.entries {
        let (group_key, entry_key) = key.split_once('.').unwrap_or(("Other", key.as_str()));
        let entry = SetupEntry {
            key: entry_key.to_string(),
            label: prettify(entry_key),
            value: value_of(raw),
            unit: unit_for(key).map(ToString::to_string),
        };
        if let Some(group) = groups
            .iter_mut()
            .find(|g| g.key.eq_ignore_ascii_case(group_key))
        {
            group.entries.push(entry);
        } else {
            groups.push(SetupGroup {
                key: group_key.to_string(),
                name: prettify(group_key),
                entries: vec![entry],
            });
        }
    }

    Setup {
        name: saved.name.clone(),
        source: SOURCE.to_string(),
        car: Some(saved.car_id.clone()),
        stage: Some(saved.stage.clone()).filter(|s| !s.is_empty()),
        groups,
    }
}

/// Number if the value is one, or a `(Category:Number)` wrapper around one
/// (`(MasterCylinders:19.05)`); otherwise text, with the `(Category:...)`
/// wrapper removed so `(Pads:Type00_Soft)` shows as `Type00_Soft`.
pub(crate) fn value_of(raw: &str) -> SetupValue {
    if let Ok(n) = raw.trim().parse::<f64>() {
        return SetupValue::Number(n);
    }
    let inner = raw
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .and_then(|s| s.split_once(':'))
        .map(|(_, v)| v);
    match inner {
        Some(v) => v
            .parse::<f64>()
            .map_or_else(|_| SetupValue::Text(v.to_string()), SetupValue::Number),
        None => SetupValue::Text(raw.to_string()),
    }
}

fn unit_for(key: &str) -> Option<&'static str> {
    let lower = key.to_ascii_lowercase();
    UNITS
        .iter()
        .find(|(suffix, _)| lower.ends_with(&suffix.to_ascii_lowercase()))
        .map(|(_, unit)| *unit)
}

/// `FrontLeft.PadCompound` -> `Front Left Pad Compound`; runs of capitals
/// stay together (`ARBStiffness` -> `ARB Stiffness`, `LSDRamps` -> `LSD Ramps`).
fn prettify(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    let mut out = String::with_capacity(key.len() + 4);
    for (i, &c) in chars.iter().enumerate() {
        if c == '.' {
            out.push(' ');
            continue;
        }
        if i > 0 && c.is_uppercase() {
            let prev = chars[i - 1];
            let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            if prev.is_lowercase() || prev.is_ascii_digit() || (prev.is_uppercase() && next_lower) {
                out.push(' ');
            }
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(entries: &[(&str, &str)]) -> SavedSetup {
        SavedSetup {
            name: "Gravel".to_string(),
            author: String::new(),
            saved_ticks: 0,
            game_version: "0.6".to_string(),
            car_id: "SkodaFabiaRSRally2".to_string(),
            stage: "S".to_string(),
            surface: None,
            entries: entries
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
        }
    }

    #[test]
    fn groups_by_first_segment_in_file_order() {
        let setup = from_saved(&saved(&[
            ("Brakes.BrakesMain.FrontBias", "0.500000"),
            ("Differentials.Front.LSDPreload", "151.000000"),
            ("Brakes.FrontLeft.PadCompound", "(Pads:Type00_Soft)"),
        ]));
        let keys: Vec<_> = setup.groups.iter().map(|g| g.key.as_str()).collect();
        assert_eq!(keys, ["Brakes", "Differentials"]);
        assert_eq!(setup.group("Brakes").unwrap().entries.len(), 2);
        assert_eq!(setup.car.as_deref(), Some("SkodaFabiaRSRally2"));
        assert_eq!(setup.source, SOURCE);
    }

    #[test]
    fn the_driven_wheels_are_those_with_a_differential() {
        let (front, rear) = (
            "Differentials.Front.LSDPreload",
            "Differentials.Rear.LSDRamps",
        );
        let driven = |keys: &[&str]| {
            let entries: Vec<_> = keys.iter().map(|k| (*k, "90.0")).collect();
            driven_wheels(&from_saved(&saved(&entries)))
        };
        assert_eq!(driven(&[front]), Some("front"));
        assert_eq!(driven(&[rear]), Some("rear"));
        assert_eq!(driven(&[front, rear]), Some("all four"));
        assert_eq!(driven(&["Axles.Rear.ARBStiffness"]), None);
    }

    #[test]
    fn values_become_numbers_or_unwrapped_text() {
        assert_eq!(value_of("0.500000"), SetupValue::Number(0.5));
        assert_eq!(
            value_of("(MasterCylinders:19.05)"),
            SetupValue::Number(19.05)
        );
        assert_eq!(
            value_of("(Pads:Type00_Soft)"),
            SetupValue::Text("Type00_Soft".to_string())
        );
        assert_eq!(
            value_of("(LSDRampAngles:64_70)"),
            SetupValue::Text("64_70".to_string())
        );
        assert_eq!(value_of("plain"), SetupValue::Text("plain".to_string()));
    }

    #[test]
    fn only_confirmed_units_are_attached() {
        assert_eq!(unit_for("Wheels.FrontLeft.TyrePressure"), Some("psi"));
        assert_eq!(unit_for("Brakes.BrakesMain.MasterCylinderRear"), Some("mm"));
        assert_eq!(unit_for("Dampers.RearLeft.SlowRebound"), Some("Ns/m"));
        assert_eq!(unit_for("Suspensions.FrontLeft.SpringStiffness"), None);
        assert_eq!(unit_for("Wheels.FrontLeft.Camber"), None);
    }

    #[test]
    fn the_rally_is_the_stage_up_to_its_number() {
        let rally = |stage: &str| {
            let mut s = saved(&[]);
            s.stage = stage.into();
            rally(&from_saved(&s)).map(ToString::to_string)
        };
        assert_eq!(rally("SwedenS1Vargasen").as_deref(), Some("Sweden"));
        assert_eq!(rally("MonteCarloS2Sisteron").as_deref(), Some("MonteCarlo"));
        assert_eq!(rally("S1").as_deref(), Some("S1"));
        assert_eq!(rally(""), None);
    }

    #[test]
    fn labels_split_camel_case_and_keep_acronyms() {
        assert_eq!(prettify("FrontLeft.PadCompound"), "Front Left Pad Compound");
        assert_eq!(prettify("Axles"), "Axles");
        assert_eq!(prettify("Front.LSDRamps"), "Front LSD Ramps");
        assert_eq!(prettify("Axles"), "Axles");
        assert_eq!(prettify("ARBStiffness"), "ARB Stiffness");
    }

    #[test]
    fn diff_reports_a_numeric_delta_for_front_bias() {
        let a = from_saved(&saved(&[("Brakes.BrakesMain.FrontBias", "0.500000")]));
        let b = from_saved(&saved(&[("Brakes.BrakesMain.FrontBias", "0.540000")]));
        let d = crate::diff(&a, &b);
        assert_eq!(d.change_count(), 1);
    }
}
