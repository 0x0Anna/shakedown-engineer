//! Loading a session without knowing its format in advance.

use std::fmt;
use std::path::Path;

use crate::{AcrError, IbtError, LdError, Session, ShtepError};

/// Any error from [`Session::load`].
#[derive(Debug)]
pub enum LoadError {
    Motec(LdError),
    Ibt(IbtError),
    Shtep(ShtepError),
    Acr(AcrError),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Motec(e) => e.fmt(f),
            Self::Ibt(e) => e.fmt(f),
            Self::Shtep(e) => e.fmt(f),
            Self::Acr(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for LoadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(match self {
            Self::Motec(e) => e,
            Self::Ibt(e) => e,
            Self::Shtep(e) => e,
            Self::Acr(e) => e,
        })
    }
}

impl Session {
    /// Load any supported file, choosing the parser by extension: `.ibt`
    /// (iRacing), `.tsv` (shtep), `.csv` (AC Rally), anything else MoTeC `.ld`.
    ///
    /// # Errors
    ///
    /// Whatever the chosen parser returns.
    pub fn load(path: &Path) -> Result<Self, LoadError> {
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        match ext.as_str() {
            "ibt" => Self::load_ibt(path).map_err(LoadError::Ibt),
            "tsv" => Self::load_shtep(path).map_err(LoadError::Shtep),
            "csv" => Self::load_acr(path).map_err(LoadError::Acr),
            _ => Self::load_motec(path).map_err(LoadError::Motec),
        }
    }
}
