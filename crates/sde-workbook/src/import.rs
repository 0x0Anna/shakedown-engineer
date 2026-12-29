//! Game setup files to [`ImportedSetup`]. Reads only; the result is put into
//! a workbook with [`crate::Workbook::import`].

use std::path::Path;

use sde_acr::savegame::{parse_car_setups, SavedSetup};
use sde_setup::Setup;

use crate::context::{Conditions, Context, Sim, StageRef, Surface};
use crate::error::WorkbookError;
use crate::host::Timestamp;
use crate::record::ImportSource;

/// A setup read from somewhere, with what is known about it.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportedSetup {
    /// Car, sim and the conditions the setup is meant for.
    pub context: Context,
    pub source: ImportSource,
    pub values: Setup,
}

impl ImportedSetup {
    /// Wrap any adapted setup. `context` has to name the car, since not
    /// every setup file does.
    #[must_use]
    pub fn new(values: Setup, context: Context) -> Self {
        Self {
            source: ImportSource {
                source: values.source.clone(),
                name: values.name.clone(),
                conditions: context.conditions.clone(),
                ..ImportSource::default()
            },
            context,
            values,
        }
    }
}

/// One AC Rally saved setup, keeping its author, save time, game version,
/// stage and surface.
#[must_use]
pub fn acr_saved(saved: &SavedSetup) -> ImportedSetup {
    let text = |s: &str| (!s.trim().is_empty()).then(|| s.trim().to_string());
    let conditions = Conditions {
        stage: text(&saved.stage).map(StageRef::new),
        surface: saved.surface.as_deref().and_then(text).map(Surface::from),
        ..Conditions::default()
    };
    let context = Context::new(saved.car_id.clone(), Sim::AcRally, conditions);
    let mut out = ImportedSetup::new(sde_setup::acr::from_saved(saved), context);
    out.source.author = text(&saved.author);
    out.source.saved_at =
        (saved.saved_ticks > 0).then(|| Timestamp::from_unix(saved.saved_unix_secs()));
    out.source.game_version = text(&saved.game_version);
    out
}

/// Every setup in a `CarSetupsDataSaveSlot.sav`, in file order.
///
/// # Errors
/// [`WorkbookError::SetupFile`] if the file cannot be read or parsed.
pub fn acr_save(path: &Path) -> Result<Vec<ImportedSetup>, WorkbookError> {
    let save = parse_car_setups(path).map_err(|e| setup_file(path, &e))?;
    Ok(save
        .setups()
        .map(|s| {
            let mut i = acr_saved(s);
            i.source.file_name = file_name(path);
            i
        })
        .collect())
}

/// An RBR `.lsp`. The file names no car, so `car` comes from the caller (the
/// replay `.ini`, the folder, or the user), as do the conditions.
///
/// # Errors
/// [`WorkbookError::SetupFile`] if the file cannot be read or holds no
/// values.
pub fn rbr_lsp(
    path: &Path,
    car: &str,
    conditions: Conditions,
) -> Result<ImportedSetup, WorkbookError> {
    let mut setup = sde_setup::rbr::load_lsp(path).map_err(|e| setup_file(path, &e))?;
    if setup.entry_count() == 0 {
        // The parser accepts anything, so this is how a wrong file shows.
        return Err(setup_file(path, &"no setup values found"));
    }
    setup.car = Some(car.to_string());
    let mut out = ImportedSetup::new(setup, Context::new(car, Sim::Rbr, conditions));
    out.source.file_name = file_name(path);
    Ok(out)
}

fn setup_file(path: &Path, message: &dyn std::fmt::Display) -> WorkbookError {
    WorkbookError::SetupFile {
        path: path.to_path_buf(),
        message: message.to_string(),
    }
}

fn file_name(path: &Path) -> Option<String> {
    path.file_name().map(|n| n.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved() -> SavedSetup {
        SavedSetup {
            name: "Gravel Short".into(),
            author: String::new(),
            saved_ticks: 639_000_000_000_000_000,
            game_version: "0.6.0".into(),
            car_id: "SkodaFabiaRSRally2".into(),
            stage: "GreeceS4Loutraki".into(),
            surface: Some("Gravel".into()),
            entries: vec![("Wheels.FrontLeft.TyrePressure".into(), "31.000000".into())],
        }
    }

    #[test]
    fn acr_context_is_kept() {
        let i = acr_saved(&saved());
        assert_eq!(i.context.car, "SkodaFabiaRSRally2");
        assert_eq!(i.context.sim, Sim::AcRally);
        assert_eq!(i.context.conditions.surface, Some(Surface::Gravel));
        assert_eq!(i.context.conditions.stage.unwrap().id, "GreeceS4Loutraki");
        assert_eq!(i.source.author, None);
        assert_eq!(i.source.saved_at.unwrap().unix(), 1_764_403_200);
        assert_eq!(i.source.game_version.as_deref(), Some("0.6.0"));
    }

    #[test]
    fn missing_or_absurd_acr_fields_stay_unknown() {
        let mut s = saved();
        s.stage = String::new();
        s.surface = None;
        s.saved_ticks = 0;
        let i = acr_saved(&s);
        assert_eq!(i.context.conditions, Conditions::default());
        assert_eq!(i.source.saved_at, None);
        s.saved_ticks = i64::MAX;
        assert!(acr_saved(&s).source.saved_at.is_some());
    }
}
