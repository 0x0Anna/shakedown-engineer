//! Slint-free logic behind the app's setup panel: locating the `.lsp`
//! setup a loaded run used, and flattening a [`sde_setup::Setup`] or a
//! [`sde_setup::SetupDiff`] into display rows.
//!
//! Kept out of `main.rs` for the same reason `graph.rs` and
//! `replay_check.rs` are: it's ordinary logic with real edge cases (RSF
//! writes Windows-style relative paths regardless of host OS), and it's
//! worth unit testing without a display.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use sde_setup::{Setup, SetupChange, SetupDiff};

/// One line in the setup panel.
///
/// Group headers and value rows share one flat list rather than nesting,
/// because that's what Slint's `ListView` consumes — the panel renders a
/// header differently based on `is_group`, it doesn't lay out a tree.
#[derive(Debug, Clone, PartialEq)]
pub struct SetupRow {
    /// True for a group header (`label` is the group name, the value
    /// fields are empty).
    pub is_group: bool,
    pub label: String,
    /// The value, or `"old -> new"` for a diff row.
    pub value: String,
    /// Secondary annotation — the percentage change on a diff row, empty
    /// otherwise.
    pub detail: String,
}

/// Longest label and value, in characters, that fit on one line of the panel.
const ONE_LINE_CHARS: usize = 50;
/// Room taken by a diff row's percentage.
const DETAIL_CHARS: usize = 10;

impl SetupRow {
    /// Whether the value needs a line of its own, so that neither it nor the
    /// label (which names the wheel) is cut short.
    #[must_use]
    pub fn is_two_line(&self) -> bool {
        let detail = if self.detail.is_empty() {
            0
        } else {
            DETAIL_CHARS
        };
        !self.is_group
            && self.label.chars().count() + self.value.chars().count() + detail > ONE_LINE_CHARS
    }

    fn group(label: impl Into<String>) -> Self {
        Self {
            is_group: true,
            label: label.into(),
            value: String::new(),
            detail: String::new(),
        }
    }
}

/// The rows left when the groups named in `folded` show only their header.
#[must_use]
pub fn fold(rows: Vec<SetupRow>, folded: &HashSet<String>) -> Vec<SetupRow> {
    let mut hidden = false;
    rows.into_iter()
        .filter(|row| {
            if row.is_group {
                hidden = folded.contains(&row.label);
                return true;
            }
            !hidden
        })
        .collect()
}

/// Locate the `.lsp` file a replay `.ini`'s `SetupName` refers to.
///
/// RSF writes these install-root-relative with Windows separators (e.g.
/// `savedgames\Mini_JCW_WRC_ngp6\Tarmac Bumpy.lsp`) regardless of what
/// wrote them, so the path is split on both separators and rejoined
/// rather than handed to `Path` as-is.
///
/// Tries, in order: the path relative to the install root; the part after
/// a leading `savedgames` component rejoined onto
/// [`sde_rbr::InstallPaths::saved_games_dir`] (so a relocated saved-games
/// folder via `PathOverrides` still resolves); and the value as an
/// absolute path. Returns the first that exists, or `None` — a setup file
/// that's been renamed or deleted since the run isn't an error, just
/// missing context.
#[must_use]
pub fn resolve_setup_path(paths: &sde_rbr::InstallPaths, setup_name: &str) -> Option<PathBuf> {
    let components: Vec<&str> = setup_name
        .split(['\\', '/'])
        .filter(|c| !c.is_empty() && *c != ".")
        .collect();
    if components.is_empty() {
        return None;
    }

    let mut candidates = vec![join_all(&paths.root, &components)];

    if components[0].eq_ignore_ascii_case("savedgames") && components.len() > 1 {
        candidates.push(join_all(&paths.saved_games_dir, &components[1..]));
    }

    let as_given = PathBuf::from(setup_name);
    if as_given.is_absolute() {
        candidates.push(as_given);
    }

    candidates.into_iter().find(|p| p.is_file())
}

fn join_all(base: &Path, components: &[&str]) -> PathBuf {
    let mut path = base.to_path_buf();
    for component in components {
        path.push(component);
    }
    path
}

/// Flatten a setup into display rows: one header per group, one row per
/// entry.
#[must_use]
pub fn rows_for_setup(setup: &Setup) -> Vec<SetupRow> {
    let mut rows = Vec::with_capacity(setup.entry_count() + setup.groups.len());
    for group in &setup.groups {
        rows.push(SetupRow::group(&group.name));
        for entry in &group.entries {
            rows.push(SetupRow {
                is_group: false,
                label: entry.label.clone(),
                value: entry.display(),
                detail: String::new(),
            });
        }
    }
    rows
}

/// Flatten a diff into display rows. Only differing entries appear (see
/// [`sde_setup::diff`]), so a group header here means "this group changed".
#[must_use]
pub fn rows_for_diff(diff: &SetupDiff) -> Vec<SetupRow> {
    let mut rows = Vec::with_capacity(diff.change_count() + diff.groups.len());
    for group in &diff.groups {
        rows.push(SetupRow::group(&group.name));
        for entry in &group.entries {
            let value = match &entry.change {
                SetupChange::Changed { left, right } => {
                    let unit = entry
                        .unit
                        .as_ref()
                        .map_or(String::new(), |u| format!(" {u}"));
                    format!("{} → {}{unit}", left.display(), right.display())
                }
                // The one-sided cases already read as sentences in
                // `summary()`; no point restating them differently here.
                _ => entry.summary(),
            };
            rows.push(SetupRow {
                is_group: false,
                label: entry.label.clone(),
                value,
                detail: entry
                    .percent_change()
                    .map_or(String::new(), |p| format!("{p:+.1}%")),
            });
        }
    }
    rows
}

/// Whether `path` is named like an AC Rally setup save (`.sav`).
#[must_use]
pub fn is_acr_save(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("sav"))
}

/// Whether `path` is named like a setup, not a recording.
#[must_use]
pub fn is_setup_file(path: &Path) -> bool {
    is_acr_save(path)
        || path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lsp"))
}

/// Load a setup file: an RBR `.lsp` is one sheet, an AC Rally `.sav` holds
/// all of the player's. Returns the sheet to show first, plus every sheet in
/// the save (empty for `.lsp`) for the panel's picker.
///
/// # Errors
///
/// A message for the user, if the file can't be read or parsed, or is a save
/// with no setups in it.
pub fn load_setup_file(path: &Path) -> Result<(Setup, Vec<Setup>), String> {
    if !is_acr_save(path) {
        let setup = sde_setup::rbr::load_lsp(path).map_err(|e| e.to_string())?;
        return Ok((setup, Vec::new()));
    }
    let saved = sde_setup::acr::load_sav(path).map_err(|e| e.to_string())?;
    let first = saved
        .first()
        .cloned()
        .ok_or("This save has no car setups in it yet.")?;
    Ok((first, saved))
}

/// A note for the panel when an AC Rally setup and the loaded run name
/// different cars. `vehicle` is the recording's (`"Skoda Fabia RS Rally2"`),
/// the setup has the game's id (`"SkodaFabiaRSRally2"`), so only letters and
/// digits are compared, and either may be the longer one (`"Peugeot 206 WRC"`
/// and `"Peugeot206"`).
#[must_use]
pub fn car_mismatch(setup: &Setup, vehicle: &str) -> Option<String> {
    let plain = |s: &str| -> String {
        s.chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect()
    };
    let car = setup.car.as_deref()?;
    let (setup_car, run_car) = (plain(car), plain(vehicle));
    // "AC Rally" is what older exports wrote instead of the car.
    if setup.source != sde_setup::acr::SOURCE
        || setup_car.is_empty()
        || run_car.is_empty()
        || run_car == "acrally"
        || setup_car.contains(&run_car)
        || run_car.contains(&setup_car)
    {
        return None;
    }
    Some(format!(
        "This setup is for {car}, but the run was driven in {}.",
        vehicle.trim()
    ))
}

/// The picker for the setups of a save: its labels, such as
/// `"SkodaFabiaRSRally2: Gravel Short"`, and the one that is `shown`. The
/// first entry stands for none of them, because the widget cannot show that
/// by itself: it would fall back to the first setup. Empty without setups.
#[must_use]
pub fn saved_setup_picker(setups: &[Setup], shown: Option<&Setup>) -> (Vec<String>, usize) {
    if setups.is_empty() {
        return (Vec::new(), 0);
    }
    let index = shown.and_then(|s| setups.iter().position(|o| o == s));
    let labels = setups.iter().map(|s| match &s.car {
        Some(car) => format!("{car}: {}", s.name),
        None => s.name.clone(),
    });
    let none = std::iter::once("Choose a saved setup...".to_string());
    (none.chain(labels).collect(), index.map_or(0, |i| i + 1))
}

/// The setup at an entry of [`saved_setup_picker`].
#[must_use]
pub fn picked_setup(setups: &[Setup], entry: i32) -> Option<&Setup> {
    setups.get(usize::try_from(entry).ok()?.checked_sub(1)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sde_setup::{Setup, SetupEntry, SetupGroup, SetupValue};

    fn install_paths(root: &Path) -> sde_rbr::InstallPaths {
        sde_rbr::InstallConfig::new(root.to_path_buf()).resolve()
    }

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"()").unwrap();
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "sde-app-setup-view-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A save in the layout `sde_acr::savegame` documents, with one value
    /// per setup.
    fn write_save(path: &Path, car: &str, setups: &[(&str, &str)]) {
        fn text(out: &mut Vec<u8>, s: &str) {
            out.extend(u32::try_from(s.len() + 1).unwrap().to_le_bytes());
            out.extend(s.as_bytes());
            out.push(0);
        }
        let mut out = b"GVAS".to_vec();
        text(&mut out, "CarSetupsSaveGameData");
        out.extend([0; 8]);
        out.extend(1_u32.to_le_bytes());
        text(&mut out, car);
        out.extend(u32::try_from(setups.len()).unwrap().to_le_bytes());
        for (name, pressure) in setups {
            out.extend(2_u32.to_le_bytes());
            out.push(0xff);
            out.extend(1_u32.to_le_bytes());
            text(&mut out, name);
            text(&mut out, "Driver");
            out.extend(639_000_000_000_000_000_i64.to_le_bytes());
            text(&mut out, "0.7.0");
            text(&mut out, car);
            text(&mut out, "GreeceS4Loutraki");
            out.extend(0_u32.to_le_bytes());
            out.extend([0; 8]);
            out.extend(1_u32.to_le_bytes());
            text(&mut out, "Wheels.FrontLeft.TyrePressure");
            text(&mut out, pressure);
        }
        std::fs::write(path, out).unwrap();
    }

    #[test]
    fn folded_groups_keep_only_their_header() {
        let value = |label: &str| SetupRow {
            is_group: false,
            label: label.into(),
            value: "1".into(),
            detail: String::new(),
        };
        let rows = vec![
            SetupRow::group("Tyres"),
            value("a"),
            value("b"),
            SetupRow::group("Brakes"),
            value("c"),
        ];
        let folded = HashSet::from(["Tyres".to_string(), "Gone".to_string()]);
        let labels: Vec<_> = fold(rows, &folded).into_iter().map(|r| r.label).collect();
        assert_eq!(labels, ["Tyres", "Brakes", "c"]);
    }

    #[test]
    fn a_save_opens_on_its_first_setup_and_offers_all_of_them() {
        let dir = temp_dir("sav");
        let path = dir.join("CarSetupsDataSaveSlot.SAV");
        write_save(&path, "Fabia", &[("Short", "31.0"), ("Long", "29.0")]);

        let (shown, saved) = load_setup_file(&path).unwrap();

        assert_eq!(shown.name, "Short");
        let (labels, index) = saved_setup_picker(&saved, Some(&saved[1]));
        assert_eq!(labels[1..], ["Fabia: Short", "Fabia: Long"]);
        assert_eq!(index, 2);
        assert_eq!(picked_setup(&saved, 2), Some(&saved[1]));
        // A setup from elsewhere, such as RBR's, is none of them.
        let other = Setup::default();
        assert_eq!(saved_setup_picker(&saved, Some(&other)).1, 0);
        assert_eq!(saved_setup_picker(&saved, None).1, 0);
        assert!(picked_setup(&saved, 0).is_none() && picked_setup(&saved, -1).is_none());
        assert!(saved_setup_picker(&[], None).0.is_empty());
        assert_eq!(sde_setup::diff(&saved[0], &saved[1]).change_count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_setup_for_another_car_is_pointed_out() {
        let setup = |car: &str| Setup {
            name: "Gravel".into(),
            source: sde_setup::acr::SOURCE.into(),
            car: Some(car.into()),
            stage: None,
            groups: vec![],
        };
        assert!(car_mismatch(&setup("SkodaFabiaRSRally2"), "Skoda Fabia RS Rally2").is_none());
        assert!(car_mismatch(&setup("Peugeot206"), "Peugeot 206 WRC").is_none());
        assert!(car_mismatch(&setup("Peugeot206"), "AC Rally").is_none());
        assert!(car_mismatch(&setup("Peugeot206"), "").is_none());
        let note = car_mismatch(&setup("Hyundaii20NRally2"), "Skoda Fabia RS Rally2").unwrap();
        assert!(note.contains("Hyundaii20NRally2") && note.contains("Skoda Fabia RS Rally2"));
    }

    #[test]
    fn long_part_names_get_their_own_line() {
        let row = |label: &str, value: &str| SetupRow {
            is_group: false,
            label: label.into(),
            value: value.into(),
            detail: String::new(),
        };
        assert!(row(
            "Front Left Disc",
            "Brembo_09.A003.71_300x32_Baffled_5x130_BremboDisc00"
        )
        .is_two_line());
        assert!(!row("Front Right Pad Compound", "Type00_Soft").is_two_line());
        assert!(!SetupRow::group("G".repeat(80)).is_two_line());
    }

    #[test]
    fn an_empty_or_foreign_save_is_an_error_message_not_a_panic() {
        let dir = temp_dir("sav-bad");
        let empty = dir.join("empty.sav");
        write_save(&empty, "Fabia", &[]);
        assert!(load_setup_file(&empty)
            .unwrap_err()
            .contains("no car setups"));

        let foreign = dir.join("foreign.sav");
        std::fs::write(&foreign, b"not a save").unwrap();
        assert!(load_setup_file(&foreign).is_err());
        assert!(load_setup_file(&dir.join("missing.sav")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolves_an_rsf_style_relative_setup_path() {
        let root = temp_dir("relative");
        let setup = root.join("savedgames/Mini_JCW_WRC_ngp6/Tarmac Bumpy.lsp");
        touch(&setup);

        let found = resolve_setup_path(
            &install_paths(&root),
            "savedgames\\Mini_JCW_WRC_ngp6\\Tarmac Bumpy.lsp",
        );
        assert_eq!(found, Some(setup));
    }

    #[test]
    fn resolves_through_a_relocated_saved_games_folder() {
        // The install root has no `savedgames\` at all; the real one lives
        // elsewhere and is pointed at via a path override.
        let root = temp_dir("override-root");
        let elsewhere = temp_dir("override-saves");
        let setup = elsewhere.join("Mini_JCW_WRC_ngp6/Tarmac Bumpy.lsp");
        touch(&setup);

        let paths = sde_rbr::InstallConfig {
            root,
            overrides: sde_rbr::PathOverrides {
                saved_games_dir: Some(elsewhere),
                ..sde_rbr::PathOverrides::default()
            },
        }
        .resolve();

        let found = resolve_setup_path(&paths, "savedgames\\Mini_JCW_WRC_ngp6\\Tarmac Bumpy.lsp");
        assert_eq!(found, Some(setup));
    }

    #[test]
    fn missing_or_empty_setup_names_resolve_to_nothing() {
        let root = temp_dir("missing");
        let paths = install_paths(&root);
        assert_eq!(
            resolve_setup_path(&paths, "savedgames\\Nope\\Gone.lsp"),
            None
        );
        assert_eq!(resolve_setup_path(&paths, ""), None);
    }

    fn sample_setup(name: &str, arb: f64, lock: f64) -> Setup {
        Setup {
            name: name.into(),
            source: "test".into(),
            car: None,
            stage: None,
            groups: vec![SetupGroup {
                key: "Car".into(),
                name: "Car".into(),
                entries: vec![
                    SetupEntry {
                        key: "FrontRollBarStiffness".into(),
                        label: "Front Roll Bar Stiffness".into(),
                        value: SetupValue::Number(arb),
                        unit: Some("N/m".into()),
                    },
                    SetupEntry {
                        key: "MaxSteeringLock".into(),
                        label: "Max Steering Lock".into(),
                        value: SetupValue::Number(lock),
                        unit: None,
                    },
                ],
            }],
        }
    }

    #[test]
    fn setup_rows_carry_a_header_per_group_and_a_row_per_entry() {
        let rows = rows_for_setup(&sample_setup("a", 16000.0, 0.621));
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0], SetupRow::group("Car"));
        assert_eq!(rows[1].label, "Front Roll Bar Stiffness");
        assert_eq!(rows[1].value, "16000 N/m");
        assert!(!rows[1].is_group);
        // No unit known, so none shown.
        assert_eq!(rows[2].value, "0.621");
    }

    #[test]
    fn diff_rows_show_only_what_changed_with_a_percentage() {
        let diff = sde_setup::diff(
            &sample_setup("a", 16000.0, 0.621),
            &sample_setup("b", 21000.0, 0.621),
        );
        let rows = rows_for_diff(&diff);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], SetupRow::group("Car"));
        assert_eq!(rows[1].value, "16000 → 21000 N/m");
        assert_eq!(rows[1].detail, "+31.2%");
    }

    #[test]
    fn identical_setups_produce_no_rows_at_all() {
        let diff = sde_setup::diff(
            &sample_setup("a", 16000.0, 0.621),
            &sample_setup("b", 16000.0, 0.621),
        );
        assert!(rows_for_diff(&diff).is_empty());
    }
}
