//! What the driver said about a run.

use serde::{Deserialize, Serialize};

use crate::context::{finite_min, text_enum, Extra};
use crate::error::WorkbookError;
use crate::host::Timestamp;

/// Part of a corner or stage the driver is talking about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    Braking,
    Entry,
    MidCorner,
    Exit,
    HighSpeed,
    Jumps,
    Bumps,
}

impl Phase {
    pub const ALL: [Self; 7] = [
        Self::Braking,
        Self::Entry,
        Self::MidCorner,
        Self::Exit,
        Self::HighSpeed,
        Self::Jumps,
        Self::Bumps,
    ];

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Braking => "braking",
            Self::Entry => "corner entry",
            Self::MidCorner => "mid-corner",
            Self::Exit => "exit and traction",
            Self::HighSpeed => "high-speed stability",
            Self::Jumps => "jumps and landings",
            Self::Bumps => "bumps",
        }
    }

    /// Whether an understeer/oversteer rating means anything here.
    #[must_use]
    pub fn has_balance(self) -> bool {
        !matches!(self, Self::Jumps | Self::Bumps)
    }
}

/// A balance rating in words with its number: `understeer +2`,
/// `oversteer -1.5`, `neutral 0`. Positive is understeer.
#[must_use]
pub fn balance_words(balance: f64) -> String {
    // Rounded first, so a mean of 0.01 reads as neutral and not as
    // "understeer +0".
    let r = (balance * 10.0).round() / 10.0;
    if r > 0.0 {
        format!("understeer +{r}")
    } else if r < 0.0 {
        format!("oversteer {r}")
    } else {
        "neutral 0".to_string()
    }
}

text_enum! {
    /// A tagged complaint. Free text is kept but matches no rule in
    /// [`crate::suggest`].
    Symptom {
        FrontLocking = "front locking",
        RearLocking = "rear locking",
        SlowTurnIn = "slow turn-in",
        SnapOversteer = "snap oversteer",
        Wheelspin = "wheelspin",
        Wandering = "wandering",
        Bottoming = "bottoming",
        Harsh = "harsh",
        Floating = "floating",
    }
}

/// One remark about one phase. Several per phase are fine, for example at
/// different places on the stage.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhaseFeedback {
    pub phase: Phase,
    /// -3 strong oversteer, 0 neutral, +3 strong understeer: the same sign
    /// as the measured balance in `sde-analysis`. `None` means not rated,
    /// which is not neutral. Show it with [`balance_words`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balance: Option<i8>,
    /// 1 no confidence .. 5 full confidence in the car.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<u8>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symptoms: Vec<Symptom>,
    /// Metres from the stage start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distance_m: Option<f64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    /// Fields from a newer version, kept as they were.
    #[serde(flatten)]
    pub extra: Extra,
}

impl PhaseFeedback {
    #[must_use]
    pub fn new(phase: Phase) -> Self {
        Self {
            phase,
            balance: None,
            confidence: None,
            symptoms: Vec::new(),
            distance_m: None,
            notes: String::new(),
            extra: Extra::new(),
        }
    }
}

/// Everything the driver reported after a run. All optional.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DriverFeedback {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub given_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub phases: Vec<PhaseFeedback>,
    /// 1 undriveable .. 10 perfect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overall: Option<u8>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    /// Fields from a newer version, kept as they were.
    #[serde(flatten)]
    pub extra: Extra,
}

impl DriverFeedback {
    pub(crate) fn validate(&self) -> Result<(), WorkbookError> {
        if self.overall.is_some_and(|v| !(1..=10).contains(&v)) {
            return Err(WorkbookError::invalid("overall rating", "must be 1 to 10"));
        }
        for p in &self.phases {
            let field = p.phase.label();
            if let Some(b) = p.balance {
                if !p.phase.has_balance() {
                    return Err(WorkbookError::invalid(field, "balance does not apply here"));
                }
                if !(-3..=3).contains(&b) {
                    return Err(WorkbookError::invalid(field, "balance must be -3 to 3"));
                }
            }
            if p.confidence.is_some_and(|v| !(1..=5).contains(&v)) {
                return Err(WorkbookError::invalid(field, "confidence must be 1 to 5"));
            }
            finite_min("feedback distance", p.distance_m, 0.0)?;
        }
        Ok(())
    }

    /// Mean balance rating for a phase (positive = understeer), `None` if it
    /// was not rated.
    #[must_use]
    pub fn balance(&self, phase: Phase) -> Option<f64> {
        self.mean(phase, |p| p.balance.map(f64::from))
    }

    /// Mean confidence for a phase, `None` if it was not rated.
    #[must_use]
    pub fn confidence(&self, phase: Phase) -> Option<f64> {
        self.mean(phase, |p| p.confidence.map(f64::from))
    }

    fn mean(&self, phase: Phase, get: impl Fn(&PhaseFeedback) -> Option<f64>) -> Option<f64> {
        let (n, sum) = self
            .phases
            .iter()
            .filter(|p| p.phase == phase)
            .filter_map(get)
            .fold((0_u32, 0.0), |(n, s), v| (n + 1, s + v));
        (n > 0).then(|| sum / f64::from(n))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_is_not_zero() {
        let mut f = DriverFeedback::default();
        f.phases.push(PhaseFeedback::new(Phase::Entry));
        assert_eq!(f.balance(Phase::Entry), None);
        f.phases[0].balance = Some(0);
        assert_eq!(f.balance(Phase::Entry), Some(0.0));
        let json = serde_json::to_string(&DriverFeedback::default()).unwrap();
        assert_eq!(json, "{}");
    }

    #[test]
    fn positive_is_understeer_in_words() {
        assert_eq!(balance_words(2.0), "understeer +2");
        assert_eq!(balance_words(-1.5), "oversteer -1.5");
        assert_eq!(balance_words(0.0), "neutral 0");
        assert_eq!(balance_words(-0.01), "neutral 0");
    }

    #[test]
    fn out_of_range_ratings_are_refused() {
        let with = |phase, balance, confidence| {
            let mut p = PhaseFeedback::new(phase);
            p.balance = balance;
            p.confidence = confidence;
            DriverFeedback {
                phases: vec![p],
                ..DriverFeedback::default()
            }
            .validate()
        };
        assert!(with(Phase::Entry, Some(3), Some(5)).is_ok());
        assert!(with(Phase::Entry, Some(4), None).is_err());
        assert!(with(Phase::Entry, None, Some(0)).is_err());
        assert!(with(Phase::Jumps, Some(1), None).is_err());
    }
}
