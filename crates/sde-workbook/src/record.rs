//! The stored records: revisions and runs.

use std::fmt;

use sde_setup::Setup;
use serde::{Deserialize, Serialize};

use crate::context::{finite, finite_min, Conditions, Extra};
use crate::error::WorkbookError;
use crate::feedback::DriverFeedback;
use crate::host::{Host, IdKind, Timestamp};
use crate::values::{self, Fingerprint};

macro_rules! id_type {
    ($(#[$meta:meta])* $name:ident, $kind:expr) => {
        $(#[$meta])*
        ///
        /// Ids become file names, so only a safe form exists: the kind's
        /// prefix, then 1 to 40 of `a-z` and `0-9`. Anything else fails to
        /// parse.
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            pub(crate) fn new(host: &dyn Host) -> Result<Self, WorkbookError> {
                let id = format!("{}{}", $kind.prefix(), host.unique($kind));
                Self::try_from(id).map_err(|m| WorkbookError::invalid("id", m))
            }

            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = String;
            fn try_from(s: String) -> Result<Self, String> {
                let ok = s.strip_prefix($kind.prefix()).is_some_and(|rest| {
                    (1..=40).contains(&rest.len())
                        && rest
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
                });
                if ok {
                    Ok(Self(s))
                } else {
                    Err(format!("not a valid id: {s:?}"))
                }
            }
        }

        impl From<$name> for String {
            fn from(v: $name) -> Self {
                v.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

id_type!(
    /// Identity of a setup project.
    ProjectId,
    IdKind::Project
);
id_type!(
    /// Identity of a revision.
    RevisionId,
    IdKind::Revision
);
id_type!(
    /// Identity of a run.
    RunId,
    IdKind::Run
);

/// Where a revision stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    Draft,
    Testing,
    Approved,
    Rejected,
    Superseded,
}

impl Status {
    pub const ALL: [Self; 5] = [
        Self::Draft,
        Self::Testing,
        Self::Approved,
        Self::Rejected,
        Self::Superseded,
    ];

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Testing => "testing",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Superseded => "superseded",
        }
    }
}

/// One entry of a revision's status log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusChange {
    pub status: Status,
    pub at: Timestamp,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub by: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

/// What a game's setup file said about an imported setup.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ImportSource {
    /// Kind of file, such as `"AC Rally saved setup"`.
    pub source: String,
    /// The setup's name in the game.
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_version: Option<String>,
    /// Name of the file, without its folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    /// What the game tagged the setup with. Not where it was driven.
    #[serde(default)]
    pub conditions: Conditions,
}

/// How a revision came to be.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Origin {
    /// Entered directly.
    Created,
    /// Edited from its parent in the workbook.
    Edited,
    /// Read from a game file.
    Imported(Box<ImportSource>),
}

/// One immutable snapshot of values. Only its status and archive flag ever
/// change; different values are a different revision.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Revision {
    pub id: RevisionId,
    pub project: ProjectId,
    /// Counts up within the project, for people. The id is the identity.
    pub number: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<RevisionId>,
    pub created_at: Timestamp,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
    /// Why the change was made.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    /// What it should do, stated before driving.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub expected_effect: String,
    pub origin: Origin,
    pub status: Status,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub status_log: Vec<StatusChange>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub archived: bool,
    /// Of `values`, taken when the revision was made.
    pub fingerprint: Fingerprint,
    #[serde(with = "values::json")]
    pub values: Setup,
    /// Fields from a newer version, kept as they were.
    #[serde(flatten)]
    pub extra: Extra,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde's required signature
fn is_false(b: &bool) -> bool {
    !*b
}

impl Revision {
    /// `R3`.
    #[must_use]
    pub fn label(&self) -> String {
        format!("R{}", self.number)
    }

    /// False if the stored values were altered outside the workbook.
    #[must_use]
    pub fn is_intact(&self) -> bool {
        Fingerprint::of(&self.values) == self.fingerprint
    }

    pub(crate) fn validate(&self) -> Result<(), WorkbookError> {
        if let Origin::Imported(s) = &self.origin {
            s.conditions.validate()?;
        }
        values::validate(&self.values)
    }
}

/// How the revision of a run was established. There is no "detected": the
/// games do not record which setup was active.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LinkMethod {
    /// The user picked the revision.
    UserSelected,
    /// The app proposed one and the user confirmed it.
    UserConfirmed,
}

impl LinkMethod {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::UserSelected => "chosen by the user",
            Self::UserConfirmed => "suggested by the app, confirmed by the user",
        }
    }
}

/// A statement by the user that a run was driven on a revision.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RevisionLink {
    pub revision: RevisionId,
    pub method: LinkMethod,
    pub at: Timestamp,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub by: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

/// One named number from telemetry analysis. Holds what `sde-analysis`
/// reports without depending on it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Metric {
    /// Stable identity, such as `dampers.high_bump.FL`. Runs are compared by
    /// it.
    pub key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group: String,
    /// Display name.
    pub name: String,
    /// Empty when there is none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub unit: String,
    pub value: f64,
}

impl Metric {
    #[must_use]
    pub fn new(key: &str, group: &str, name: &str, unit: &str, value: f64) -> Self {
        Self {
            key: key.to_string(),
            group: group.to_string(),
            name: name.to_string(),
            unit: unit.to_string(),
            value,
        }
    }
}

/// Where a stage time came from. The two kinds are never compared with each
/// other: a stage found in telemetry ends where the car stopped, not at the
/// finish line, so its time is not the official one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TimeSource {
    /// Typed in by the user, normally the game's own result.
    Entered,
    /// Taken from the detected stage in the telemetry.
    MeasuredFromTelemetry,
}

impl TimeSource {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Entered => "entered by the user",
            Self::MeasuredFromTelemetry => "measured from telemetry, not official",
        }
    }
}

/// A stage time that knows its origin.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StageTime {
    pub seconds: f64,
    pub source: TimeSource,
}

impl StageTime {
    #[must_use]
    pub fn entered(seconds: f64) -> Self {
        Self {
            seconds,
            source: TimeSource::Entered,
        }
    }

    #[must_use]
    pub fn measured(seconds: f64) -> Self {
        Self {
            seconds,
            source: TimeSource::MeasuredFromTelemetry,
        }
    }
}

/// Sign of a stored time delta. Only one exists; it is written out so the
/// file explains itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeltaSign {
    #[default]
    #[serde(rename = "other minus reference, positive means the other run is slower")]
    OtherMinusReference,
}

/// Outcome of laying a run's telemetry over a reference run's, by distance.
/// Stored on the "other" run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TraceComparison {
    pub reference: RunId,
    /// Time delta at the end of the overlap; see `sign`.
    pub delta_s: f64,
    #[serde(default)]
    pub sign: DeltaSign,
    /// Metres both runs cover. Nothing beyond it was compared.
    pub overlap_m: f64,
    /// Whether each run's distance was integrated from speed instead of
    /// recorded by the sim, which makes the alignment less certain.
    pub reference_distance_derived: bool,
    pub other_distance_derived: bool,
}

impl TraceComparison {
    /// `+1.250 s over 5200 m (other minus reference, ...)`.
    #[must_use]
    pub fn describe(&self) -> String {
        let derived = match (self.reference_distance_derived, self.other_distance_derived) {
            (false, false) => "",
            (true, true) => "; distance derived from speed in both runs",
            _ => "; distance derived from speed in one run",
        };
        format!(
            "{:+.3} s over {:.0} m (other minus reference, positive means the other run is slower{derived})",
            self.delta_s, self.overlap_m
        )
    }

    fn validate(&self) -> Result<(), WorkbookError> {
        finite("trace delta", Some(self.delta_s))?;
        finite_min("trace overlap", Some(self.overlap_m), f64::MIN_POSITIVE)
    }
}

/// Everything about a run the user may fill in or correct.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunDetails {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driven_at: Option<Timestamp>,
    /// What was actually driven, which may differ from the project's target.
    #[serde(default)]
    pub conditions: Conditions,
    /// Path of the telemetry file. A reference only: the workbook never
    /// opens, copies or deletes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telemetry: Option<String>,
    /// Driven time without penalties, and where it came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage_time: Option<StageTime>,
    /// `None` means not recorded, not zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub penalties_s: Option<f64>,
    /// False for a run that should not count (crash, off, restart).
    pub valid: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub metrics: Vec<Metric>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feedback: Option<DriverFeedback>,
    /// Fields from a newer version, kept as they were.
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for RunDetails {
    /// A valid run with nothing else known.
    fn default() -> Self {
        Self {
            driver: None,
            driven_at: None,
            conditions: Conditions::default(),
            telemetry: None,
            stage_time: None,
            penalties_s: None,
            valid: true,
            metrics: Vec::new(),
            notes: String::new(),
            feedback: None,
            extra: Extra::new(),
        }
    }
}

impl RunDetails {
    pub(crate) fn validate(&self) -> Result<(), WorkbookError> {
        self.conditions.validate()?;
        finite_min(
            "stage time",
            self.stage_time.map(|t| t.seconds),
            f64::MIN_POSITIVE,
        )?;
        finite_min("penalties", self.penalties_s, 0.0)?;
        for (i, m) in self.metrics.iter().enumerate() {
            if m.key.trim().is_empty() {
                return Err(WorkbookError::invalid("metric", "the key is empty"));
            }
            finite(&m.key, Some(m.value))?;
            if self.metrics[..i].iter().any(|o| o.key == m.key) {
                return Err(WorkbookError::invalid(&m.key, "metric given twice"));
            }
        }
        self.feedback
            .as_ref()
            .map_or(Ok(()), DriverFeedback::validate)
    }
}

/// One drive of a stage.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub id: RunId,
    pub project: ProjectId,
    pub recorded_at: Timestamp,
    /// The revision driven. `None` until the user says which.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<RevisionLink>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub archived: bool,
    pub details: RunDetails,
    /// Telemetry comparisons with this run as the "other" one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub traces: Vec<TraceComparison>,
    /// Fields from a newer version, kept as they were.
    #[serde(flatten)]
    pub extra: Extra,
}

impl Run {
    pub(crate) fn validate(&self) -> Result<(), WorkbookError> {
        self.details.validate()?;
        self.traces.iter().try_for_each(TraceComparison::validate)
    }

    #[must_use]
    pub fn is_on(&self, revision: &RevisionId) -> bool {
        self.link.as_ref().is_some_and(|l| l.revision == *revision)
    }

    /// When it was driven, or failing that recorded.
    #[must_use]
    pub fn when(&self) -> Timestamp {
        self.details.driven_at.unwrap_or(self.recorded_at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostile_ids_do_not_parse() {
        for bad in [
            "",
            "rev-",
            "rev-../../x",
            "rev-A",
            "rev-a.json",
            "rev-a/b",
            "rev-a\\b",
            "run-1",
            "nul",
            "rev-é",
        ] {
            assert!(RevisionId::try_from(bad.to_string()).is_err(), "{bad}");
        }
        assert!(RevisionId::try_from(format!("rev-{}", "a".repeat(41))).is_err());
        assert!(serde_json::from_str::<RunId>("\"run-../x\"").is_err());
        assert!(serde_json::from_str::<RunId>("\"run-0af\"").is_ok());
    }

    #[test]
    fn run_numbers_must_make_sense() {
        let with = |f: fn(&mut RunDetails)| {
            let mut d = RunDetails::default();
            f(&mut d);
            d.validate()
        };
        assert!(with(|_| {}).is_ok());
        assert!(with(|d| d.stage_time = Some(StageTime::entered(0.0))).is_err());
        assert!(with(|d| d.stage_time = Some(StageTime::measured(f64::NAN))).is_err());
        assert!(with(|d| d.penalties_s = Some(-1.0)).is_err());
        assert!(with(|d| {
            let m = Metric::new("a", "", "A", "", 1.0);
            d.metrics = vec![m.clone(), m];
        })
        .is_err());
    }
}
