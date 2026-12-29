//! Checked edits on top of a revision, before they become a new one.

use sde_setup::{diff, Setup, SetupDiff, SetupValue};
use serde::{Deserialize, Serialize};

use crate::context::finite;
use crate::error::WorkbookError;
use crate::keys::mirror;
use crate::record::{ProjectId, RevisionId};

/// Limits for one numeric parameter, entered by the user (for example read
/// off the game's setup screen). The workbook ships none: there is no
/// verified range data for the games.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Constraint {
    pub group: String,
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    /// Allowed increment, counted from `min`, or from the parent revision's
    /// value when there is no `min`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<f64>,
}

impl Constraint {
    pub(crate) fn is_for(&self, group: &str, key: &str) -> bool {
        self.group.eq_ignore_ascii_case(group) && self.key.eq_ignore_ascii_case(key)
    }

    pub(crate) fn validate(&self) -> Result<(), WorkbookError> {
        let field = format!("limits for {} / {}", self.group, self.key);
        finite(&field, self.min)?;
        finite(&field, self.max)?;
        finite(&field, self.step)?;
        if matches!((self.min, self.max), (Some(a), Some(b)) if a > b) {
            return Err(WorkbookError::invalid(field, "minimum is above maximum"));
        }
        if self.step.is_some_and(|s| s <= 0.0) {
            return Err(WorkbookError::invalid(field, "step must be above zero"));
        }
        Ok(())
    }

    fn check(&self, value: f64, parent: f64) -> Result<(), String> {
        if let Some(min) = self.min.filter(|m| value < *m) {
            return Err(format!("{value} is below your minimum {min}"));
        }
        if let Some(max) = self.max.filter(|m| value > *m) {
            return Err(format!("{value} is above your maximum {max}"));
        }
        if let Some(step) = self.step {
            let from = self.min.unwrap_or(parent);
            let steps = (value - from) / step;
            if (steps - steps.round()).abs() > 1e-6 {
                return Err(format!("{value} is not on your step of {step} from {from}"));
            }
        }
        Ok(())
    }
}

/// One value a draft edit touched.
#[derive(Debug, Clone, PartialEq)]
pub struct DraftChange {
    pub group: String,
    pub key: String,
    pub value: SetupValue,
}

/// A working copy of a revision's values. Get one from
/// [`crate::SetupProject::draft`], turn it into a revision with
/// [`crate::SetupProject::commit`]. The parent is never touched.
#[derive(Debug, Clone)]
pub struct Draft {
    pub(crate) project: ProjectId,
    pub(crate) parent: RevisionId,
    pub(crate) base: Setup,
    pub(crate) values: Setup,
    pub(crate) constraints: Vec<Constraint>,
}

impl Draft {
    /// The revision this draft started from.
    #[must_use]
    pub fn parent(&self) -> &RevisionId {
        &self.parent
    }

    /// The values as they stand, edits included.
    #[must_use]
    pub fn values(&self) -> &Setup {
        &self.values
    }

    /// What this draft changes relative to its parent.
    #[must_use]
    pub fn diff(&self) -> SetupDiff {
        diff(&self.base, &self.values)
    }

    /// The same parameter on the other side of the car, if the names mirror
    /// clearly. Use it to offer a "link left and right" switch.
    #[must_use]
    pub fn linked_to(&self, group: &str, key: &str) -> Option<(String, String)> {
        mirror(&self.values, group, key)
    }

    /// Set one value. It must have the type of the current one and respect
    /// the project's limits.
    ///
    /// # Errors
    /// [`WorkbookError::UnknownParameter`] or [`WorkbookError::InvalidValue`];
    /// the draft is unchanged then.
    pub fn set(
        &mut self,
        group: &str,
        key: &str,
        value: SetupValue,
    ) -> Result<DraftChange, WorkbookError> {
        self.check(group, key, &value)?;
        self.apply(group, key, value)
    }

    /// Set a value on both sides of the car. Where the two sides hold
    /// opposite numbers now, the other side gets the opposite of `value`.
    ///
    /// # Errors
    /// As [`Self::set`], plus [`WorkbookError::CannotLink`] if there is no
    /// clear counterpart or the sides differ already. The draft is unchanged
    /// then.
    pub fn set_linked(
        &mut self,
        group: &str,
        key: &str,
        value: SetupValue,
    ) -> Result<[DraftChange; 2], WorkbookError> {
        let cannot = |why: &str| WorkbookError::CannotLink {
            group: group.to_string(),
            key: key.to_string(),
            why: why.to_string(),
        };
        let this = lookup(&self.values, group, key)?;
        let (og, ok) = mirror(&self.values, group, key)
            .ok_or_else(|| cannot("no clear counterpart on the other side"))?;
        let other = lookup(&self.values, &og, &ok)?;
        let other_value = match (this, other, &value) {
            // Components of a position may or may not mirror; do not guess.
            (SetupValue::Vector(_), _, _) => {
                return Err(cannot("it has several components, set each side by hand"));
            }
            (a, b, _) if a == b => value.clone(),
            (SetupValue::Number(a), SetupValue::Number(b), SetupValue::Number(v)) if *a == -*b => {
                SetupValue::Number(-v)
            }
            _ => return Err(cannot("the two sides differ, set each side by hand")),
        };
        self.check(group, key, &value)?;
        self.check(&og, &ok, &other_value)?;
        Ok([
            self.apply(group, key, value)?,
            self.apply(&og, &ok, other_value)?,
        ])
    }

    /// Put one value back to the parent's.
    ///
    /// # Errors
    /// [`WorkbookError::UnknownParameter`].
    pub fn reset(&mut self, group: &str, key: &str) -> Result<DraftChange, WorkbookError> {
        let value = lookup(&self.base, group, key)?.clone();
        self.apply(group, key, value)
    }

    fn check(&self, group: &str, key: &str, value: &SetupValue) -> Result<(), WorkbookError> {
        let bad = |m: String| Err(WorkbookError::invalid(format!("{group} / {key}"), m));
        match (lookup(&self.base, group, key)?, value) {
            (SetupValue::Number(parent), SetupValue::Number(v)) => {
                if !v.is_finite() {
                    return bad("not a finite number".into());
                }
                for c in self.constraints.iter().filter(|c| c.is_for(group, key)) {
                    if let Err(m) = c.check(*v, *parent) {
                        return bad(m);
                    }
                }
                Ok(())
            }
            (SetupValue::Vector(old), SetupValue::Vector(new)) => {
                if old.len() != new.len() {
                    return bad(format!("needs {} numbers, got {}", old.len(), new.len()));
                }
                if new.iter().any(|v| !v.is_finite()) {
                    return bad("not a finite number".into());
                }
                Ok(())
            }
            (SetupValue::Text(_), SetupValue::Text(new)) => {
                if new.trim().is_empty() {
                    return bad("is empty".into());
                }
                Ok(())
            }
            (old, _) => bad(format!("must be {}", kind(old))),
        }
    }

    fn apply(
        &mut self,
        group: &str,
        key: &str,
        value: SetupValue,
    ) -> Result<DraftChange, WorkbookError> {
        for g in &mut self.values.groups {
            if !g.key.eq_ignore_ascii_case(group) {
                continue;
            }
            if let Some(e) = g
                .entries
                .iter_mut()
                .find(|e| e.key.eq_ignore_ascii_case(key))
            {
                e.value = value.clone();
                return Ok(DraftChange {
                    group: g.key.clone(),
                    key: e.key.clone(),
                    value,
                });
            }
            break;
        }
        Err(unknown(group, key))
    }
}

pub(crate) fn lookup<'a>(
    setup: &'a Setup,
    group: &str,
    key: &str,
) -> Result<&'a SetupValue, WorkbookError> {
    setup
        .group(group)
        .and_then(|g| g.entry(key))
        .map(|e| &e.value)
        .ok_or_else(|| unknown(group, key))
}

fn unknown(group: &str, key: &str) -> WorkbookError {
    WorkbookError::UnknownParameter {
        group: group.to_string(),
        key: key.to_string(),
    }
}

fn kind(v: &SetupValue) -> &'static str {
    match v {
        SetupValue::Number(_) => "a number",
        SetupValue::Vector(_) => "a list of numbers",
        SetupValue::Text(_) => "text",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::values::sheet;
    use SetupValue::{Number, Text, Vector};

    fn draft(constraints: Vec<Constraint>) -> Draft {
        let base = sheet(&[
            ("TyreLF", "Pressure", Number(100.0), Some("Pa")),
            ("TyreRF", "Pressure", Number(100.0), Some("Pa")),
            ("TyreLB", "Pressure", Number(90.0), None),
            ("TyreRB", "Pressure", Number(95.0), None),
            ("WheelLF", "Toe", Number(0.1), None),
            ("WheelRF", "Toe", Number(-0.1), None),
            ("WheelLF", "Pos", Vector(vec![1.0, 2.0]), None),
            ("WheelRF", "Pos", Vector(vec![1.0, 2.0]), None),
            ("Car", "Pads", Text("Soft".into()), None),
        ]);
        Draft {
            project: ProjectId::try_from("prj-1".to_string()).unwrap(),
            parent: RevisionId::try_from("rev-1".to_string()).unwrap(),
            values: base.clone(),
            base,
            constraints,
        }
    }

    #[test]
    fn types_are_checked_and_a_refusal_changes_nothing() {
        let mut d = draft(vec![]);
        assert!(d.set("Car", "Pads", Number(1.0)).is_err());
        assert!(d.set("Car", "Pads", Text(" ".into())).is_err());
        assert!(d.set("TyreLF", "Pressure", Number(f64::NAN)).is_err());
        assert!(d.set("WheelLF", "Pos", Vector(vec![1.0])).is_err());
        assert!(matches!(
            d.set("Car", "Nope", Number(1.0)),
            Err(WorkbookError::UnknownParameter { .. })
        ));
        assert!(d.diff().is_empty());
        d.set("car", "pads", Text("Hard".into())).unwrap();
        assert_eq!(d.diff().change_count(), 1);
        d.reset("Car", "Pads").unwrap();
        assert!(d.diff().is_empty());
    }

    #[test]
    fn limits_apply_only_when_the_user_gave_them() {
        let mut free = draft(vec![]);
        free.set("TyreLF", "Pressure", Number(1e9)).unwrap();
        let mut d = draft(vec![Constraint {
            group: "tyrelf".into(),
            key: "pressure".into(),
            min: Some(80.0),
            max: Some(120.0),
            step: Some(0.1),
        }]);
        assert!(d.set("TyreLF", "Pressure", Number(79.0)).is_err());
        assert!(d.set("TyreLF", "Pressure", Number(121.0)).is_err());
        assert!(d.set("TyreLF", "Pressure", Number(100.05)).is_err());
        d.set("TyreLF", "Pressure", Number(100.3)).unwrap();
    }

    #[test]
    fn linked_edits_follow_symmetry_and_refuse_doubt() {
        let mut d = draft(vec![]);
        d.set_linked("TyreLF", "Pressure", Number(110.0)).unwrap();
        d.set_linked("WheelRF", "Toe", Number(0.2)).unwrap();
        assert_eq!(
            lookup(d.values(), "TyreRF", "Pressure").unwrap(),
            &Number(110.0)
        );
        assert_eq!(lookup(d.values(), "WheelLF", "Toe").unwrap(), &Number(-0.2));
        for (g, k, v) in [
            ("TyreLB", "Pressure", Number(1.0)),
            ("WheelLF", "Pos", Vector(vec![0.0, 0.0])),
            ("Car", "Pads", Text("Hard".into())),
        ] {
            assert!(matches!(
                d.set_linked(g, k, v),
                Err(WorkbookError::CannotLink { .. })
            ));
        }
        assert_eq!(d.diff().change_count(), 4);
    }
}
