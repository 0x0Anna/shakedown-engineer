//! Derived vehicle-dynamics analysis over `sde_core::Session` (UI-free):
//! what the car did, as opposed to what the driver asked of it.
//!
//! # Use
//!
//! ```no_run
//! use sde_analysis::{AnalysisConfig, RunReport, TimeRange};
//! # fn f(session: &sde_core::Session) -> Result<(), sde_analysis::AnalysisError> {
//! let config = AnalysisConfig::default();
//! let report = RunReport::build(session, TimeRange::whole(session), &config)?;
//! println!("{}", report.to_markdown());
//! # Ok(())
//! # }
//! ```
//!
//! [`RunReport::build`] runs everything. Each analysis is also a function of
//! its own (`analyse_dampers`, `analyse_abs`, ...) with the same three
//! arguments, and [`derived_channels`] returns ordinary `sde_core::Channel`s
//! for plotting next to the logged ones.
//!
//! # Conventions
//!
//! - Times are session milliseconds where the name ends in `_ms` and
//!   durations in seconds where it ends in `_s`.
//! - `Err` means the recording cannot answer the question (channel missing,
//!   constant zero, sampled too slowly). `Ok` with zero events means it was
//!   looked at and did not happen. Inside a result, an `Option` is `None`
//!   when its own channel is missing or the situation it describes never
//!   occurred in the range; the accompanying time (`braking_time_s`,
//!   `cornering_time_s`, ...) tells the two apart.
//! - Averages and shares are weighted by real elapsed time, and holes in the
//!   recording count as no time.
//! - Anything derived from generic geometry or guessed limits is an estimate
//!   and says so in its documentation and in the report.

mod airtime;
mod attitude;
mod brakes;
mod channels;
mod config;
mod dampers;
mod derived;
mod driver;
mod error;
mod export;
mod findings;
mod interventions;
pub mod report;
mod series;
#[cfg(test)]
mod testutil;
mod tyres;

pub use airtime::{analyse_airtime, AirtimeAnalysis, Jump};
pub use attitude::{
    analyse_attitude, attitude_trace, AttitudeAnalysis, AttitudeTrace, BaselineSource,
};
pub use brakes::{analyse_brakes, BrakeAnalysis, BrakeZone, DecelSource, PedalBin, TempSummary};
pub use channels::{
    candidates, ChannelOverrides, Corner, PerCorner, Resolver, Role, Signal, Unit, WheelQuantity,
};
pub use config::{
    AirtimeConfig, AnalysisConfig, BaselineMode, BrakeConfig, DamperConfig, DriverConfig,
    FindingThresholds, GeometryConfig, InterventionConfig, TyreConfig,
};
pub use dampers::{
    analyse_dampers, CornerDamper, DamperAnalysis, HistogramBin, LimitSource, TravelLimit,
};
pub use derived::derived_channels;
pub use driver::{analyse_driver, DriverSummary, GearTime};
pub use error::AnalysisError;
pub use findings::{Evidence, Finding, Severity};
pub use interventions::{
    analyse_abs, analyse_tc, analyse_wheel_slip, Event, EventStats, WheelSlipAnalysis,
};
pub use report::{compare, Comparison, DataQuality, Metric, MetricDelta, RunInfo, RunReport};
pub use series::Stats;
pub use tyres::{
    analyse_tyres, BalancePhase, GripUse, LoadBalance, PhaseBalance, SlipBalance, TyreAnalysis,
    TyreTemps,
};

/// Part of a session, in session milliseconds, both ends included.
///
/// The ends may be infinite. They may also be negative: RBR stage logs put
/// t = 0 at the stage start.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimeRange {
    pub start_ms: f64,
    pub end_ms: f64,
}

impl TimeRange {
    #[must_use]
    pub const fn new(start_ms: f64, end_ms: f64) -> Self {
        Self { start_ms, end_ms }
    }

    /// From the earliest to the latest timecode of any channel. An empty
    /// session gives an empty range, which every analysis rejects.
    #[must_use]
    pub fn whole(session: &sde_core::Session) -> Self {
        let mut range = Self::new(f64::INFINITY, f64::NEG_INFINITY);
        for c in session.channels.values() {
            range.start_ms = c
                .timecodes
                .first()
                .map_or(range.start_ms, |t| range.start_ms.min(*t));
            range.end_ms = c
                .timecodes
                .last()
                .map_or(range.end_ms, |t| range.end_ms.max(*t));
        }
        range
    }
}

impl From<&sde_core::Lap> for TimeRange {
    fn from(lap: &sde_core::Lap) -> Self {
        Self::new(lap.start_time, lap.end_time)
    }
}
