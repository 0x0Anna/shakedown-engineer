use std::fmt;

use crate::Role;

/// Why an analysis could not be done.
///
/// This is deliberately separate from an analysis that ran and found
/// nothing: `Err(NoData)` for ABS means "this recording cannot tell you",
/// `Ok` with zero events means "it did not intervene".
#[derive(Debug, Clone, PartialEq)]
pub enum AnalysisError {
    /// Start is not before end, or one of them is NaN.
    InvalidRange,
    /// No channel in the session is known to carry this role.
    MissingChannel(Role),
    /// The channel exists but is empty or constant zero for the whole
    /// session, which is how AC Rally exports fields it never fills.
    NoData { role: Role, channel: String },
    /// The channel has data, but none usable inside the requested range.
    NoSamplesInRange(Role),
    /// Sampled too slowly for an analysis of short events.
    TooSparse { role: Role, median_interval_ms: f64 },
    /// The values fit no unit this role could be in.
    ImplausibleValues {
        role: Role,
        channel: String,
        detail: String,
    },
}

impl fmt::Display for AnalysisError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRange => write!(f, "invalid time range"),
            Self::MissingChannel(role) => write!(f, "no {role} channel in this session"),
            Self::NoData { role, channel } => {
                write!(f, "{role} channel '{channel}' is empty or constant zero")
            }
            Self::NoSamplesInRange(role) => {
                write!(f, "no usable {role} samples in the selected range")
            }
            Self::TooSparse {
                role,
                median_interval_ms,
            } => write!(
                f,
                "{role} is sampled too slowly for this analysis (one sample per {median_interval_ms:.0} ms)"
            ),
            Self::ImplausibleValues {
                role,
                channel,
                detail,
            } => write!(f, "{role} channel '{channel}' is not usable: {detail}"),
        }
    }
}

impl std::error::Error for AnalysisError {}
