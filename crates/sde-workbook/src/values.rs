//! Storing [`Setup`] as readable JSON, and recognising identical values.

use std::fmt;

use sde_setup::{Setup, SetupEntry, SetupGroup, SetupValue};
use serde::{Deserialize, Serialize};

use crate::error::WorkbookError;

/// More than ten times the largest known sheet (RBR's 274 entries, AC
/// Rally's fewer), so only a damaged or hostile file hits it.
pub(crate) const MAX_ENTRIES: usize = 10_000;

/// Identity of a set of values: equal when group keys, entry keys and values
/// are equal, whatever the order, names, labels or units. For recognising a
/// re-import; it is not a security hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Fingerprint(u128);

impl Fingerprint {
    #[must_use]
    pub fn of(setup: &Setup) -> Self {
        let mut rows: Vec<Vec<u8>> = Vec::with_capacity(setup.entry_count());
        for g in &setup.groups {
            for e in &g.entries {
                let mut row = Vec::new();
                push_text(&mut row, &g.key.to_ascii_lowercase());
                push_text(&mut row, &e.key.to_ascii_lowercase());
                match &e.value {
                    SetupValue::Number(v) => {
                        row.push(b'n');
                        push_number(&mut row, *v);
                    }
                    SetupValue::Vector(vs) => {
                        row.push(b'v');
                        for v in vs {
                            push_number(&mut row, *v);
                        }
                    }
                    SetupValue::Text(s) => {
                        row.push(b't');
                        push_text(&mut row, s);
                    }
                }
                rows.push(row);
            }
        }
        rows.sort_unstable();
        let mut all = Vec::new();
        for row in rows {
            all.extend((row.len() as u64).to_le_bytes());
            all.extend(row);
        }
        Self(fnv1a(&all))
    }
}

fn push_text(out: &mut Vec<u8>, s: &str) {
    out.extend((s.len() as u64).to_le_bytes());
    out.extend(s.as_bytes());
}

fn push_number(out: &mut Vec<u8>, v: f64) {
    // -0.0 equals 0.0 in a diff, so it must here as well.
    let v = if v == 0.0 { 0.0 } else { v };
    out.extend(v.to_bits().to_le_bytes());
}

/// 128-bit FNV-1a: small, and unlike std's hasher fixed across Rust versions.
pub(crate) fn fnv1a(bytes: &[u8]) -> u128 {
    bytes
        .iter()
        .fold(0x6c62_272e_07bb_0142_62b8_2175_6295_c58d, |h, b| {
            (h ^ u128::from(*b)).wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b)
        })
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:032x}", self.0)
    }
}

impl From<Fingerprint> for String {
    fn from(v: Fingerprint) -> Self {
        v.to_string()
    }
}

impl TryFrom<String> for Fingerprint {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        if s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
            if let Ok(v) = u128::from_str_radix(&s, 16) {
                return Ok(Self(v));
            }
        }
        Err(format!("not a fingerprint: {s:?}"))
    }
}

/// Replace what JSON cannot hold: a game file may parse to `inf` or `NaN`,
/// which is kept as the text it was.
pub(crate) fn storable(mut setup: Setup) -> Setup {
    setup.stage = None; // the workbook keeps the stage in the context
    for e in setup.groups.iter_mut().flat_map(|g| &mut g.entries) {
        let ok = match &e.value {
            SetupValue::Number(v) => v.is_finite(),
            SetupValue::Vector(vs) => vs.iter().all(|v| v.is_finite()),
            SetupValue::Text(_) => true,
        };
        if !ok {
            e.value = SetupValue::Text(e.value.display());
        }
    }
    setup
}

pub(crate) fn validate(setup: &Setup) -> Result<(), WorkbookError> {
    let n = setup.entry_count();
    if n == 0 {
        return Err(WorkbookError::invalid("setup", "it has no values"));
    }
    if n > MAX_ENTRIES {
        return Err(WorkbookError::invalid(
            "setup",
            format!("{n} values, more than the limit of {MAX_ENTRIES}"),
        ));
    }
    for g in &setup.groups {
        for e in &g.entries {
            let ok = match &e.value {
                SetupValue::Number(v) => v.is_finite(),
                SetupValue::Vector(vs) => vs.iter().all(|v| v.is_finite()),
                SetupValue::Text(_) => true,
            };
            if !ok {
                return Err(WorkbookError::invalid(
                    format!("{} / {}", g.key, e.key),
                    "not a finite number",
                ));
            }
        }
    }
    Ok(())
}

/// `#[serde(with = "values::json")]` for a [`Setup`] field. `sde-setup` has
/// no serde dependency, so the JSON shape is defined here: a number, a list
/// of numbers, or a string per value.
pub(crate) mod json {
    use super::*;
    use serde::{Deserializer, Serializer};

    #[derive(Serialize, Deserialize)]
    struct Sheet {
        name: String,
        source: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        car: Option<String>,
        groups: Vec<Group>,
    }

    #[derive(Serialize, Deserialize)]
    struct Group {
        key: String,
        name: String,
        entries: Vec<Entry>,
    }

    #[derive(Serialize, Deserialize)]
    struct Entry {
        key: String,
        label: String,
        value: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(untagged)]
    enum Value {
        Number(f64),
        Vector(Vec<f64>),
        Text(String),
    }

    pub(crate) fn serialize<S: Serializer>(setup: &Setup, s: S) -> Result<S::Ok, S::Error> {
        Sheet {
            name: setup.name.clone(),
            source: setup.source.clone(),
            car: setup.car.clone(),
            groups: setup
                .groups
                .iter()
                .map(|g| Group {
                    key: g.key.clone(),
                    name: g.name.clone(),
                    entries: g
                        .entries
                        .iter()
                        .map(|e| Entry {
                            key: e.key.clone(),
                            label: e.label.clone(),
                            value: match &e.value {
                                SetupValue::Number(v) => Value::Number(*v),
                                SetupValue::Vector(v) => Value::Vector(v.clone()),
                                SetupValue::Text(v) => Value::Text(v.clone()),
                            },
                            unit: e.unit.clone(),
                        })
                        .collect(),
                })
                .collect(),
        }
        .serialize(s)
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Setup, D::Error> {
        let sheet = Sheet::deserialize(d)?;
        Ok(Setup {
            name: sheet.name,
            source: sheet.source,
            car: sheet.car,
            stage: None,
            groups: sheet
                .groups
                .into_iter()
                .map(|g| SetupGroup {
                    key: g.key,
                    name: g.name,
                    entries: g
                        .entries
                        .into_iter()
                        .map(|e| SetupEntry {
                            key: e.key,
                            label: e.label,
                            value: match e.value {
                                Value::Number(v) => SetupValue::Number(v),
                                Value::Vector(v) => SetupValue::Vector(v),
                                Value::Text(v) => SetupValue::Text(v),
                            },
                            unit: e.unit,
                        })
                        .collect(),
                })
                .collect(),
        })
    }
}

/// Build a sheet from `(group, key, value, unit)` rows, for unit tests.
#[cfg(test)]
pub(crate) fn sheet(rows: &[(&str, &str, SetupValue, Option<&str>)]) -> Setup {
    let mut setup = Setup {
        name: "test".into(),
        source: "test".into(),
        ..Setup::default()
    };
    for (group, key, value, unit) in rows {
        let entry = SetupEntry {
            key: (*key).into(),
            label: (*key).into(),
            value: value.clone(),
            unit: unit.map(Into::into),
        };
        match setup.groups.iter_mut().find(|g| g.key == *group) {
            Some(g) => g.entries.push(entry),
            None => setup.groups.push(SetupGroup {
                key: (*group).into(),
                name: (*group).into(),
                entries: vec![entry],
            }),
        }
    }
    setup
}

#[cfg(test)]
mod tests {
    use super::*;
    use SetupValue::{Number, Text, Vector};

    #[test]
    fn fingerprint_ignores_order_labels_and_units_but_not_values() {
        let a = sheet(&[
            ("Car", "ARB", Number(1.0), Some("N/m")),
            ("Tyre", "P", Number(0.0), None),
        ]);
        let b = sheet(&[
            ("tyre", "p", Number(-0.0), None),
            ("car", "arb", Number(1.0), None),
        ]);
        assert_eq!(Fingerprint::of(&a), Fingerprint::of(&b));
        let c = sheet(&[
            ("Car", "ARB", Number(1.000_001), None),
            ("Tyre", "P", Number(0.0), None),
        ]);
        assert_ne!(Fingerprint::of(&a), Fingerprint::of(&c));
        // Type matters, and moving a letter between fields does not collide.
        assert_ne!(
            Fingerprint::of(&sheet(&[("A", "b", Text("1".into()), None)])),
            Fingerprint::of(&sheet(&[("A", "b", Number(1.0), None)]))
        );
        assert_ne!(
            Fingerprint::of(&sheet(&[("ab", "c", Number(1.0), None)])),
            Fingerprint::of(&sheet(&[("a", "bc", Number(1.0), None)]))
        );
    }

    /// Stored in files, so it must never change between builds.
    #[test]
    fn fingerprint_is_stable() {
        assert_eq!(
            fnv1a(b"a").to_string(),
            0xd228_cb69_6f1a_8caf_7891_2b70_4e4a_8964_u128.to_string()
        );
    }

    #[derive(Serialize, Deserialize)]
    struct Holder(#[serde(with = "json")] Setup);

    #[test]
    fn values_round_trip_exactly_through_json() {
        let s = sheet(&[
            ("A", "n", Number(0.1 + 0.2), Some("m")),
            ("A", "tiny", Number(5e-324), None),
            ("A", "v", Vector(vec![0.592, -2.557]), None),
            ("A", "t", Text("64_70".into()), None),
        ]);
        let text = serde_json::to_string(&Holder(s.clone())).unwrap();
        let back: Holder = serde_json::from_str(&text).unwrap();
        assert_eq!(back.0, s);
    }

    #[test]
    fn non_finite_numbers_become_text() {
        let s = storable(sheet(&[("A", "x", Number(f64::INFINITY), None)]));
        assert!(matches!(s.groups[0].entries[0].value, Text(_)));
        assert!(validate(&s).is_ok());
        assert!(validate(&Setup::default()).is_err());
    }
}
