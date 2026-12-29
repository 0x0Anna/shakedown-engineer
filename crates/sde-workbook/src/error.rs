//! The one error type of this crate.

use std::fmt;
use std::path::PathBuf;

/// Anything that can go wrong. `Display` is written for the user.
#[derive(Debug)]
#[non_exhaustive]
pub enum WorkbookError {
    /// Reading or writing failed.
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    /// A game setup file could not be read.
    SetupFile { path: PathBuf, message: String },
    /// Another program changed this project since it was loaded. Nothing was
    /// written; reload the project and repeat the edit.
    ChangedOnDisk { paths: Vec<PathBuf> },
    /// The project can be viewed but not saved (its `project.json` is
    /// damaged or from a newer version).
    ReadOnly { reason: String },
    /// No project, revision or run with this id.
    NotFound { what: &'static str, id: String },
    /// The setup has no entry with this group and key.
    UnknownParameter { group: String, key: String },
    /// A value was rejected (wrong type, outside a user-set limit, not
    /// finite, ...).
    InvalidValue { field: String, message: String },
    /// Left/right linking was asked for but is not clearly meaningful here.
    CannotLink {
        group: String,
        key: String,
        why: String,
    },
    /// A draft without any change was committed.
    NoChanges,
    /// The operation would break a rule of the workbook.
    NotAllowed(String),
    /// A share package was refused.
    Package(String),
    /// A record could not be turned into JSON.
    Encode(String),
}

impl WorkbookError {
    pub(crate) fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }

    pub(crate) fn invalid(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self::InvalidValue {
            field: field.into(),
            message: message.into(),
        }
    }

    pub(crate) fn not_found(what: &'static str, id: impl fmt::Display) -> Self {
        Self::NotFound {
            what,
            id: id.to_string(),
        }
    }
}

impl fmt::Display for WorkbookError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Self::SetupFile { path, message } => {
                write!(f, "could not read setup {}: {message}", path.display())
            }
            Self::ChangedOnDisk { paths } => {
                write!(f, "changed on disk since it was loaded, nothing was saved:")?;
                for p in paths {
                    write!(f, " {}", p.display())?;
                }
                Ok(())
            }
            Self::ReadOnly { reason } => write!(f, "project is read-only: {reason}"),
            Self::NotFound { what, id } => write!(f, "no {what} with id {id}"),
            Self::UnknownParameter { group, key } => {
                write!(f, "the setup has no parameter {group} / {key}")
            }
            Self::InvalidValue { field, message } => write!(f, "{field}: {message}"),
            Self::CannotLink { group, key, why } => {
                write!(f, "cannot link left and right for {group} / {key}: {why}")
            }
            Self::NoChanges => write!(f, "the draft changes nothing"),
            Self::NotAllowed(m) => write!(f, "{m}"),
            Self::Package(m) => write!(f, "package refused: {m}"),
            Self::Encode(m) => write!(f, "could not encode record: {m}"),
        }
    }
}

impl std::error::Error for WorkbookError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}
