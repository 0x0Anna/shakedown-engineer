use std::path::PathBuf;

/// Errors that can occur while reading Richard Burns Rally / RSF
/// companion files.
///
/// Deliberately narrow: the text formats this crate reads are written by
/// several different plugin versions, so unknown or malformed *fields* are
/// reported as absent values rather than as errors. Only failing to read
/// the file at all is an error. The binary stage files are different: one
/// wrong offset makes the rest meaningless, so there it is an error too.
#[derive(Debug, thiserror::Error)]
pub enum RbrError {
    #[error("failed to read {path:?}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("the setup was not changed: {reason}")]
    CannotRewrite { reason: String },

    /// Not a damaged file: the author does not want it read.
    #[error("the stage's author has protected its ground mesh")]
    ProtectedStage,

    #[error("not a usable stage file: {reason}")]
    BadStageFile { reason: &'static str },
}
