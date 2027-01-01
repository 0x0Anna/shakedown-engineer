//! Which brake parts go together in AC Rally.
//!
//! The save names a disc, a caliper and pads per wheel, but not which of them
//! the game would accept. From saves the game wrote (7 cars, 17 calipers):
//!
//! - Pads go with the caliper: each caliper has pads of one type only.
//! - Discs depend on the surface, as gravel and snow use smaller wheels: the
//!   Peugeot 206 has 370 mm in Monte Carlo, but 295 and 305 mm in Greece, and
//!   is offered only those two in Sweden.
//! - Some cars offer pads only; see [`crate::acr::brakes_are_fixed`].
//!
//! So parts are taken only from sets seen together in the car's setups.

use crate::acr;
use crate::model::{Setup, SetupValue};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    Disc,
    Caliper,
    Pads,
}

const GROUP: &str = "Brakes";

impl Part {
    fn key(self) -> &'static str {
        match self {
            Self::Disc => "Disc",
            Self::Caliper => "Caliper",
            Self::Pads => "PadCompound",
        }
    }
}

/// The wheel and part an entry of an AC Rally setup stands for.
pub(crate) fn part_of<'a>(setup: &Setup, group: &str, key: &'a str) -> Option<(&'a str, Part)> {
    if setup.source != acr::SOURCE || !group.eq_ignore_ascii_case(GROUP) {
        return None;
    }
    let (wheel, name) = key.split_once('.')?;
    let part = [Part::Disc, Part::Caliper, Part::Pads]
        .into_iter()
        .find(|p| p.key().eq_ignore_ascii_case(name))?;
    Some((wheel, part))
}

fn fitted<'a>(setup: &'a Setup, wheel: &str, part: Part) -> Option<&'a SetupValue> {
    let entry = setup
        .group(GROUP)?
        .entry(&format!("{wheel}.{}", part.key()))?;
    Some(&entry.value)
}

fn same(a: &Setup, b: &Setup, wheel: &str, part: Part) -> bool {
    fitted(a, wheel, part).is_some_and(|v| fitted(b, wheel, part) == Some(v))
}

/// Rallies on gravel or snow. By name, because the surface in the save is
/// often missing and says gravel for a setup made in Monte Carlo.
const LOOSE: [&str; 3] = ["Greece", "Sweden", "Wales"];

/// Whether both were saved for the same kind of surface: both for gravel or
/// snow, or else for the same rally.
fn same_surface(a: &Setup, b: &Setup) -> bool {
    match (acr::rally(a), acr::rally(b)) {
        (Some(a), Some(b)) => a == b || (LOOSE.contains(&a) && LOOSE.contains(&b)),
        _ => false,
    }
}

/// Whether `setup` could take this value from `other`, a setup of the same car.
pub(crate) fn could_take(setup: &Setup, other: &Setup, group: &str, key: &str) -> bool {
    match part_of(setup, group, key) {
        Some((wheel, Part::Pads)) => same(setup, other, wheel, Part::Caliper),
        Some(_) => same_surface(setup, other),
        None => true,
    }
}

/// Whether the parts on every wheel whose disc or caliper differs between
/// `before` and `after` have been seen together.
pub(crate) fn check_sets(before: &Setup, after: &Setup, siblings: &[Setup]) -> Result<(), String> {
    for entry in after.group(GROUP).into_iter().flat_map(|g| &g.entries) {
        let Some((wheel, Part::Caliper)) = part_of(after, GROUP, &entry.key) else {
            continue;
        };
        let kept = |part| same(before, after, wheel, part);
        if kept(Part::Disc) && kept(Part::Caliper) {
            continue;
        }
        let pair = |s: &&Setup| {
            same_surface(after, s)
                && same(after, s, wheel, Part::Disc)
                && same(after, s, wheel, Part::Caliper)
        };
        if !siblings.iter().any(|s| pair(&s)) {
            return Err(format!(
                "Brakes, {wheel}: this disc and caliper are not together in any of this car's \
                 setups for this surface."
            ));
        }
        let pads =
            |s: &Setup| same(after, s, wheel, Part::Caliper) && same(after, s, wheel, Part::Pads);
        if !kept(Part::Caliper) && !siblings.iter().any(pads) {
            return Err(format!(
                "Brakes, {wheel}: these pads are not seen with the new caliper. Change them \
                 together."
            ));
        }
    }
    Ok(())
}

/// One set of parts for a wheel.
#[derive(Debug, Clone, PartialEq)]
pub struct BrakeSet {
    pub wheel: String,
    pub disc: SetupValue,
    pub caliper: SetupValue,
    /// Every compound seen with the caliper.
    pub pads: Vec<SetupValue>,
}

/// The sets `setup` could change to, for wheels where there is another one
/// than the present. Empty if the car's discs and calipers are fixed.
#[must_use]
pub fn other_sets(setup: &Setup, siblings: &[Setup]) -> Vec<BrakeSet> {
    let mut sets: Vec<BrakeSet> = Vec::new();
    if acr::brakes_are_fixed(setup) {
        return sets;
    }
    for entry in setup.group(GROUP).into_iter().flat_map(|g| &g.entries) {
        let Some((wheel, Part::Caliper)) = part_of(setup, GROUP, &entry.key) else {
            continue;
        };
        for s in siblings.iter().filter(|s| same_surface(setup, s)) {
            let (Some(disc), Some(caliper)) = (
                fitted(s, wheel, Part::Disc),
                fitted(s, wheel, Part::Caliper),
            ) else {
                continue;
            };
            let present = same(setup, s, wheel, Part::Disc) && same(setup, s, wheel, Part::Caliper);
            let listed =
                |b: &BrakeSet| b.wheel == wheel && b.disc == *disc && b.caliper == *caliper;
            if present || sets.iter().any(listed) {
                continue;
            }
            let mut pads: Vec<SetupValue> = Vec::new();
            for o in siblings.iter().filter(|o| same(s, o, wheel, Part::Caliper)) {
                pads.extend(
                    fitted(o, wheel, Part::Pads)
                        .filter(|p| !pads.contains(p))
                        .cloned(),
                );
            }
            sets.push(BrakeSet {
                wheel: wheel.to_string(),
                disc: disc.clone(),
                caliper: caliper.clone(),
                pads,
            });
        }
    }
    sets
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{check, check_all, is_fixed, known_values};
    use crate::limits::Limits;
    use crate::{SetupEntry, SetupGroup};

    fn setup(car: &str, stage: &str, parts: [&str; 3]) -> Setup {
        let entry = |(key, value): (&str, &str)| SetupEntry {
            key: format!("FrontLeft.{key}"),
            label: key.into(),
            value: SetupValue::Text(value.into()),
            unit: None,
        };
        Setup {
            name: parts.concat(),
            source: acr::SOURCE.into(),
            car: Some(car.into()),
            stage: Some(stage.into()),
            groups: vec![SetupGroup {
                key: "Brakes".into(),
                name: "Brakes".into(),
                entries: ["Disc", "Caliper", "PadCompound"]
                    .into_iter()
                    .zip(parts)
                    .map(entry)
                    .collect(),
            }],
        }
    }

    fn all(open: &Setup, others: &[Setup], changes: &[(&str, &str)]) -> Result<usize, String> {
        let keys: Vec<_> = changes
            .iter()
            .map(|(k, v)| (format!("FrontLeft.{k}"), *v))
            .collect();
        let changes: Vec<_> = keys
            .iter()
            .map(|(k, v)| ("Brakes", k.as_str(), *v))
            .collect();
        check_all(open, others, &Limits::default(), &changes).map(|c| c.len())
    }

    #[test]
    fn a_set_is_changed_as_a_whole() {
        // As the game saved them for the Peugeot 306 Maxi.
        let car = "Peugeot306IIMaxiKitCar";
        let open = setup(car, "SwedenS1Vargasen", ["290", "304H", "Type02_Medium"]);
        let others = [
            setup(car, "GreeceS4Loutraki", ["330", "Type1", "Type20_Soft"]),
            setup(
                car,
                "MonteCarloS1Bollene",
                ["355", "Type1", "Type20_Medium"],
            ),
            setup(car, "MonteCarloS1Bollene", ["355", "304H", "Type02_Soft"]),
        ];
        let go = |c: &[(&str, &str)]| all(&open, &others, c);
        let (disc, caliper) = (("Disc", "330"), ("Caliper", "Type1"));
        let pads = ("PadCompound", "Type20_Soft");
        assert_eq!(go(&[disc, caliper, pads]), Ok(3));
        assert_eq!(go(&[pads, caliper, disc]), Ok(3), "in any order");
        assert_eq!(
            go(&[disc, caliper, ("PadCompound", "Type20_Medium")]),
            Ok(3)
        );
        assert_eq!(go(&[("PadCompound", "Type02_Soft")]), Ok(1));
        assert!(go(&[pads]).is_err(), "pads of another caliper");
        assert!(go(&[disc]).unwrap_err().contains("together"));
        assert!(go(&[disc, caliper]).unwrap_err().contains("pads"));
        assert!(go(&[("Disc", "355")]).is_err(), "a disc for tarmac");

        let sets = other_sets(&open, &others);
        assert_eq!(sets.len(), 1, "{sets:?}");
        assert_eq!(sets[0].disc.display(), "330");
        assert_eq!(sets[0].pads.len(), 2);
    }

    #[test]
    fn some_cars_offer_pads_only() {
        for car in ["SkodaFabiaRSRally2", "Hyundaii20NRally2"] {
            let open = setup(car, "SwedenS1Vargasen", ["300", "c", "Type20_Soft"]);
            let others = [setup(car, "SwedenS1Vargasen", ["355", "d", "Type20_Soft"])];
            for (key, value) in [("FrontLeft.Disc", "355"), ("FrontLeft.Caliper", "d")] {
                let none = Limits::default();
                let why = check(&open, &others, &none, "Brakes", key, value).unwrap_err();
                assert!(why.contains("cannot be changed"), "{why}");
            }
            assert!(other_sets(&open, &others).is_empty());
            let pads = &open.groups[0].entries[2];
            assert!(!is_fixed(&open, &Limits::default(), "Brakes", pads));
        }
    }

    #[test]
    fn an_unknown_rally_offers_no_parts() {
        let mut open = setup("Peugeot206", "", ["305", "c", "Type20_Soft"]);
        open.stage = None;
        let others = [setup(
            "Peugeot206",
            "SwedenS1Vargasen",
            ["295", "c", "Type20_Soft"],
        )];
        assert_eq!(
            known_values(&open, &others, "Brakes", "FrontLeft.Disc").len(),
            1
        );
    }
}
