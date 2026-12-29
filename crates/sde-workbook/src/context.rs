//! What a setup is for: car, sim, stage, surface, condition.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::WorkbookError;

/// Fields a newer build wrote that this one does not know. Kept and written
/// back, so opening a file in an older build does not strip it.
pub(crate) type Extra = BTreeMap<String, Value>;

/// Compare names as a person would: ignoring case, and treating `-`, `_`
/// and space alike.
pub(crate) fn fold(text: &str) -> String {
    text.trim()
        .chars()
        .map(|c| if matches!(c, '-' | '_') { ' ' } else { c })
        .flat_map(char::to_lowercase)
        .collect()
}

/// An enum of well-known names plus free text, stored as a plain string. An
/// unknown string is free text, never an error.
macro_rules! text_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vm:meta])* $var:ident = $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
        #[serde(from = "String", into = "String")]
        pub enum $name {
            $($(#[$vm])* $var,)+
            /// Free text.
            Other(String),
        }

        impl $name {
            /// The well-known values, for a picker.
            pub const KNOWN: &'static [Self] = &[$(Self::$var),+];

            #[must_use]
            pub fn as_str(&self) -> &str {
                match self {
                    $(Self::$var => $text,)+
                    Self::Other(s) => s,
                }
            }
        }

        impl From<&str> for $name {
            fn from(s: &str) -> Self {
                let folded = crate::context::fold(s);
                $(if folded == crate::context::fold($text) {
                    return Self::$var;
                })+
                Self::Other(s.trim().to_string())
            }
        }

        impl From<String> for $name {
            fn from(s: String) -> Self {
                Self::from(s.as_str())
            }
        }

        impl From<$name> for String {
            fn from(v: $name) -> Self {
                v.as_str().to_string()
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}
pub(crate) use text_enum;

text_enum! {
    /// Road surface.
    Surface {
        Tarmac = "tarmac",
        Gravel = "gravel",
        Snow = "snow",
        Ice = "ice",
        Mixed = "mixed",
    }
}

text_enum! {
    /// State of the surface.
    Condition {
        Dry = "dry",
        Damp = "damp",
        Wet = "wet",
        Mud = "mud",
        FreshSnow = "fresh snow",
        PackedSnow = "packed snow",
    }
}

text_enum! {
    /// Character of the road.
    StageTrait {
        Rough = "rough",
        Smooth = "smooth",
        Jumps = "jumps",
    }
}

text_enum! {
    /// Which way a stage is driven.
    Direction {
        Forward = "forward",
        Reverse = "reverse",
    }
}

text_enum! {
    /// The simulator a car and its parameter names belong to.
    Sim {
        AcRally = "AC Rally",
        Rbr = "Richard Burns Rally",
    }
}

/// A stage. The id is the identity; for AC Rally it is the game's own
/// (`SwedenS1VargasenFullForward`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageRef {
    pub id: String,
    /// Display name, when it differs from the id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<Direction>,
}

impl StageRef {
    #[must_use]
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: None,
            direction: None,
        }
    }

    #[must_use]
    pub fn display(&self) -> String {
        let name = self.name.as_deref().unwrap_or(&self.id);
        match &self.direction {
            Some(d) => format!("{name} ({d})"),
            None => name.to_string(),
        }
    }

    /// The stated direction, or the one the id itself ends in
    /// (`...FullForward`). `None` when neither says.
    #[must_use]
    pub fn known_direction(&self) -> Option<Direction> {
        if let Some(d) = &self.direction {
            return Some(d.clone());
        }
        let id = fold(&self.id);
        Direction::KNOWN
            .iter()
            .find(|d| id.ends_with(d.as_str()))
            .cloned()
    }
}

/// Where and in what conditions: what a project is aimed at, and what a run
/// was actually driven in. Everything is optional, and unset means unknown.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Conditions {
    /// `None` for a rally-wide or generic setup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<StageRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rally: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<Surface>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<Condition>,
    /// Degrees Celsius.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub air_temp_c: Option<f64>,
    /// Degrees Celsius.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub road_temp_c: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tyre: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub traits: Vec<StageTrait>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    /// Fields from a newer version, kept as they were.
    #[serde(flatten)]
    pub extra: Extra,
}

impl Conditions {
    pub(crate) fn validate(&self) -> Result<(), WorkbookError> {
        finite("air temperature", self.air_temp_c)?;
        finite("road temperature", self.road_temp_c)?;
        if self.stage.as_ref().is_some_and(|s| s.id.trim().is_empty()) {
            return Err(WorkbookError::invalid("stage", "the stage id is empty"));
        }
        Ok(())
    }

    /// Stage, surface and condition in one line, for headings.
    #[must_use]
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if let Some(s) = &self.stage {
            parts.push(s.display());
        } else if let Some(r) = &self.rally {
            parts.push(r.clone());
        }
        parts.extend(self.surface.iter().map(ToString::to_string));
        parts.extend(self.condition.iter().map(ToString::to_string));
        if parts.is_empty() {
            "generic".to_string()
        } else {
            parts.join(", ")
        }
    }

    pub(crate) fn slot(&self) -> SlotKey {
        SlotKey {
            stage: self.stage.as_ref().map(|s| fold(&s.id)),
            direction: self
                .stage
                .as_ref()
                .and_then(StageRef::known_direction)
                .map(|d| fold(d.as_str())),
            surface: self.surface.as_ref().map(|s| fold(s.as_str())),
            condition: self.condition.as_ref().map(|c| fold(c.as_str())),
        }
    }
}

/// Stage, direction, surface and condition in comparable form. Two runs are
/// like-for-like only when these are equal.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct SlotKey {
    pub stage: Option<String>,
    pub direction: Option<String>,
    pub surface: Option<String>,
    pub condition: Option<String>,
}

/// A car in its sim, and what the setup is for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Context {
    /// The sim's own car id. Compared ignoring case.
    pub car: String,
    pub sim: Sim,
    #[serde(default)]
    pub conditions: Conditions,
    /// Fields from a newer version, kept as they were.
    #[serde(flatten)]
    pub extra: Extra,
}

impl Context {
    #[must_use]
    pub fn new(car: impl Into<String>, sim: Sim, conditions: Conditions) -> Self {
        Self {
            car: car.into(),
            sim,
            conditions,
            extra: Extra::new(),
        }
    }

    /// Car ids are only meaningful within a sim, so both must agree.
    #[must_use]
    pub fn same_car(&self, other: &Self) -> bool {
        self.car_key() == other.car_key()
    }

    pub(crate) fn car_key(&self) -> (String, String) {
        (fold(&self.car), fold(self.sim.as_str()))
    }

    pub(crate) fn validate(&self) -> Result<(), WorkbookError> {
        if self.car.trim().is_empty() {
            return Err(WorkbookError::invalid("car", "a car is required"));
        }
        self.conditions.validate()
    }
}

/// JSON has no NaN or infinity: letting one through would write a file that
/// cannot be read back.
pub(crate) fn finite(field: &str, value: Option<f64>) -> Result<(), WorkbookError> {
    match value {
        Some(v) if !v.is_finite() => Err(WorkbookError::invalid(field, "not a finite number")),
        _ => Ok(()),
    }
}

pub(crate) fn finite_min(field: &str, value: Option<f64>, min: f64) -> Result<(), WorkbookError> {
    finite(field, value)?;
    match value {
        Some(v) if v < min => Err(WorkbookError::invalid(field, format!("below {min}"))),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_names_and_free_text_are_plain_strings() {
        assert_eq!(Surface::from("Gravel"), Surface::Gravel);
        assert_eq!(Condition::from("packed_snow"), Condition::PackedSnow);
        assert_eq!(Surface::from(" sand "), Surface::Other("sand".into()));
        let json = serde_json::to_string(&Condition::FreshSnow).unwrap();
        assert_eq!(json, "\"fresh snow\"");
        assert_eq!(
            serde_json::from_str::<Surface>("\"cobbles\"").unwrap(),
            Surface::Other("cobbles".into())
        );
    }

    #[test]
    fn direction_comes_from_the_field_or_the_id_and_is_not_guessed() {
        let mut s = StageRef::new("SwedenS1VargasenFullForward");
        assert_eq!(s.known_direction(), Some(Direction::Forward));
        s.direction = Some(Direction::Reverse);
        assert_eq!(s.known_direction(), Some(Direction::Reverse));
        assert_eq!(StageRef::new("GreeceS4Loutraki").known_direction(), None);
    }

    #[test]
    fn unknown_fields_survive_a_round_trip() {
        let json = r#"{"car":"A","sim":"AC Rally","conditions":{"wind":"strong"},"team":7}"#;
        let c: Context = serde_json::from_str(json).unwrap();
        let back = serde_json::to_value(&c).unwrap();
        assert_eq!(back["team"], 7);
        assert_eq!(back["conditions"]["wind"], "strong");
    }
}
