//! Setup development workbook: which setup was tried, on what stage and
//! surface, why it was changed, what the runs and the driver said about it,
//! and which one is approved.
//!
//! A tuned setup per stage, surface and condition is what a rally
//! engineering team actually delivers. This crate is the durable record of
//! getting there; telemetry metrics and driver feedback are attached to it
//! as evidence.
//!
//! # Shape
//!
//! - [`SetupProject`]: one car in one [`Context`], holding immutable
//!   [`Revision`]s (a tree, branches allowed) and the [`Run`]s driven on
//!   them. Pure data and rules, no IO.
//! - [`Workbook`]: a folder of projects as readable JSON. The only part that
//!   touches the disk, besides the two file readers in [`import`].
//! - [`import`]: AC Rally saves, RBR `.lsp` files or any
//!   [`sde_setup::Setup`] into an [`ImportedSetup`].
//! - [`Draft`]: checked edits on top of a revision.
//! - [`query`]: baselines, comparisons, coverage, history.
//! - [`suggest`]: driver feedback to experiments worth trying.
//! - [`export`]: Markdown service sheet, CSV and the share package.
//!
//! # Balance sign
//!
//! Positive is understeer, negative is oversteer, the same as the measured
//! balance in `sde-analysis` (front minus rear slip angle). Use
//! [`balance_words`] when showing a rating, so nobody has to remember that.
//!
//! # What it does not claim
//!
//! The games do not record which setup was active in a run, so a run is
//! linked to a revision by the user and [`LinkMethod`] says how. Comparisons
//! report how many runs stand behind a number and never name a cause.
//! Nothing here writes to a game folder.
//!
//! ```no_run
//! use sde_workbook::{import, Workbook};
//!
//! # fn main() -> Result<(), sde_workbook::WorkbookError> {
//! let mut wb = Workbook::open("my-workbook".as_ref())?;
//! for issue in wb.issues() {
//!     eprintln!("{issue}");
//! }
//! for setup in import::acr_save("CarSetupsDataSaveSlot.sav".as_ref())? {
//!     wb.import(&setup)?; // identical re-imports are recognised
//! }
//! # Ok(())
//! # }
//! ```

// Same convention as the rest of the workspace: these fire on plain-English
// product names and on the context-first doc style.
#![allow(clippy::doc_markdown, clippy::too_long_first_doc_paragraph)]

pub mod export;
pub mod import;
pub mod query;
pub mod suggest;

mod context;
mod draft;
mod error;
mod feedback;
mod host;
mod keys;
mod project;
mod record;
mod store;
mod values;

pub use context::{Condition, Conditions, Context, Direction, Sim, StageRef, StageTrait, Surface};
pub use draft::{Constraint, Draft, DraftChange};
pub use error::WorkbookError;
pub use feedback::{balance_words, DriverFeedback, Phase, PhaseFeedback, Symptom};
pub use host::{Host, IdKind, SequenceHost, SystemHost, Timestamp};
pub use import::ImportedSetup;
pub use project::{
    MergeReport, ProjectInfo, RevisionDetails, RevisionView, SetupProject, StatusOutcome,
};
pub use record::{
    DeltaSign, ImportSource, LinkMethod, Metric, Origin, ProjectId, Revision, RevisionId,
    RevisionLink, Run, RunDetails, RunId, StageTime, Status, StatusChange, TimeSource,
    TraceComparison,
};
pub use store::{
    safe_file_stem, ArchivedProject, DeleteReport, DiskChange, ImportKind, ImportOutcome,
    IssueKind, LoadIssue, PackageOutcome, Workbook,
};
pub use values::Fingerprint;

/// Read by [`Workbook`] and by package import; larger files are refused.
pub(crate) const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// Version written to every file and package. A file with a higher number
/// was written by a newer build: it is reported and never overwritten.
pub const SCHEMA_VERSION: u32 = 1;
