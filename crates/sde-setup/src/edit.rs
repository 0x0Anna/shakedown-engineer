//! Changing a setup: checking a proposed value, and saving the result over
//! the setup or as a new one.
//!
//! The files say nothing about the range, step or options of a value. For RBR
//! the car's physics do, see [`Limits`], and a number must be within them.
//! Otherwise a proposal is judged against what the car's other setups use: a
//! named part or a whole-number choice must be one of theirs, and a number
//! outside theirs is allowed but [noted](Checked::note). The game has the last
//! word; it may clamp or reject a value this module accepts.
//!
//! [`save`] reads the file again right before writing, refuses if the setup
//! is no longer the one that was opened, keeps a copy of any file it
//! replaces, and replaces it in one step, so a crash cannot leave half a file.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use sde_acr::savegame::{
    parse_car_setups_bytes, rewrite_setup, ticks_from_unix_secs, CarSetupsSave, SavedSetup,
};
use sde_acr::AcrError;
use sde_rbr::setup::{parse_lsp_str, raw_values, rewrite_lsp};
use sde_rbr::RbrError;

use crate::limits::{Limit, Limits};
use crate::model::{Setup, SetupEntry, SetupValue};
use crate::{acr, brakes, rbr};

/// A number this many times larger or smaller than any known one is taken
/// for a value in another unit.
const UNIT_MISTAKE: f64 = 10.0;
/// The game cuts typed names shorter, but its own (`PitSetup ...`) reach this.
pub const MAX_ACR_NAME: usize = 38;
const MAX_LSP_NAME: usize = 80;

/// One value to set.
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub group: String,
    pub key: String,
    pub to: SetupValue,
}

/// A change that can be saved, with what a person needs to judge it.
#[derive(Debug, Clone, PartialEq)]
pub struct Checked {
    pub change: Change,
    /// Group and entry, e.g. `Wheels: Front Left Tyre Pressure`.
    pub label: String,
    /// Old and new value with the unit, e.g. `31 psi`.
    pub from: String,
    pub to: String,
    /// Set when the value is unlike those in the car's other setups, or was
    /// rounded to the game's step.
    pub note: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum EditError {
    #[error("{0}")]
    Refused(String),
    #[error(transparent)]
    Acr(#[from] AcrError),
    #[error(transparent)]
    Rbr(#[from] RbrError),
    #[error("could not {what} {path:?}: {source}")]
    Io {
        what: &'static str,
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

fn refuse<T>(why: impl Into<String>) -> Result<T, EditError> {
    Err(EditError::Refused(why.into()))
}

fn io(what: &'static str, path: &Path) -> impl FnOnce(std::io::Error) -> EditError + use<> {
    let path = path.to_path_buf();
    move |source| EditError::Io { what, path, source }
}

/// The other setups of the same car: the rest of an AC Rally save, or the
/// `.lsp` files beside an RBR one. Files that cannot be read are left out.
#[must_use]
pub fn siblings(path: &Path, setup: &Setup) -> Vec<Setup> {
    if setup.source == acr::SOURCE {
        let mut all = acr::load_sav(path).unwrap_or_default();
        all.retain(|s| s.car == setup.car && s != setup);
        return all;
    }
    let files = path.parent().and_then(|dir| fs::read_dir(dir).ok());
    let mut paths: Vec<PathBuf> = files
        .into_iter()
        .flatten()
        .filter_map(|f| Some(f.ok()?.path()))
        .filter(|p| p != path && has_extension(p, "lsp"))
        .collect();
    paths.sort();
    let loaded = paths.iter().filter_map(|p| rbr::load_lsp(p).ok());
    loaded.filter(|s| !s.groups.is_empty()).collect()
}

fn has_extension(path: &Path, extension: &str) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(extension))
}

/// What the car's setups, this one included, have for one entry, each value
/// once, numbers in ascending order. Brake parts only from setups whose parts
/// this one could take, see [`brakes`].
#[must_use]
pub fn known_values(setup: &Setup, siblings: &[Setup], group: &str, key: &str) -> Vec<SetupValue> {
    let mut known: Vec<SetupValue> = Vec::new();
    for s in std::iter::once(setup).chain(
        siblings
            .iter()
            .filter(|s| brakes::could_take(setup, s, group, key)),
    ) {
        if let Some(entry) = s.group(group).and_then(|g| g.entry(key)) {
            if !known.contains(&entry.value) {
                known.push(entry.value.clone());
            }
        }
    }
    known.sort_by(|a, b| match (a.as_number(), b.as_number()) {
        (Some(a), Some(b)) => a.total_cmp(&b),
        _ => a.display().cmp(&b.display()),
    });
    known
}

/// Whether an entry is a choice between named or numbered options, rather
/// than an amount.
#[must_use]
pub fn is_choice(entry: &SetupEntry) -> bool {
    const CHOICES: [&str; 7] = [
        "Features",
        "FrictionPlates",
        "MasterCylinder",
        "AdditionalLights",
        "Electronic.",
        "GearId",
        "FinalDriveId",
    ];
    matches!(entry.value, SetupValue::Text(_)) || CHOICES.iter().any(|c| entry.key.contains(c))
}

/// Whether an entry is in the file but not the driver's to change: positions,
/// the discs and calipers of some cars in AC Rally, and what an RBR car has no
/// range for.
#[must_use]
pub fn is_fixed(setup: &Setup, limits: &Limits, group: &str, entry: &SetupEntry) -> bool {
    let part = entry.key.rsplit('.').next().unwrap_or_default();
    matches!(entry.value, SetupValue::Vector(_))
        || limits.get(group, &entry.key).is_some_and(|l| l.is_fixed())
        || (acr::brakes_are_fixed(setup)
            && ["Disc", "Caliper"]
                .iter()
                .any(|p| part.eq_ignore_ascii_case(p)))
}

/// Check changes that are made together, each as group, key and value. Brake
/// parts must fit each other once all are made.
///
/// # Errors
///
/// Why they cannot be made. One bad change rejects them all.
pub fn check_all(
    setup: &Setup,
    siblings: &[Setup],
    limits: &Limits,
    changes: &[(&str, &str, &str)],
) -> Result<Vec<Checked>, String> {
    use brakes::Part::{Caliper, Disc};
    let is_part = |group, key| {
        matches!(
            brakes::part_of(setup, group, key),
            Some((_, Disc | Caliper))
        )
    };
    // Which pads fit depends on the new caliper, so discs and calipers go first.
    let mut after = setup.clone();
    for (group, key, value) in changes {
        if is_part(group, key) {
            let part = check(setup, siblings, limits, group, key, value)?;
            put(&mut after, &part.change);
        }
    }
    let with_parts = after.clone();
    let mut checked: Vec<Checked> = Vec::new();
    for (group, key, value) in changes {
        let base = if is_part(group, key) {
            setup
        } else {
            &with_parts
        };
        let one = check(base, siblings, limits, group, key, value)?;
        let same =
            |o: &Checked| o.change.group == one.change.group && o.change.key == one.change.key;
        if checked.iter().any(same) {
            return Err(format!("{} is given twice.", one.label));
        }
        put(&mut after, &one.change);
        checked.push(one);
    }
    brakes::check_sets(setup, &after, siblings)?;
    Ok(checked)
}

fn put(setup: &mut Setup, change: &Change) {
    let entry = setup
        .groups
        .iter_mut()
        .filter(|g| g.key == change.group)
        .flat_map(|g| &mut g.entries)
        .find(|e| e.key == change.key);
    if let Some(entry) = entry {
        entry.value = change.to.clone();
    }
}

/// Check one proposed value, given as text without a unit.
///
/// # Errors
///
/// Why the value cannot be used, as a sentence for the user.
pub fn check(
    setup: &Setup,
    siblings: &[Setup],
    limits: &Limits,
    group: &str,
    key: &str,
    value: &str,
) -> Result<Checked, String> {
    let Some((g, entry)) = setup.group(group).and_then(|g| Some((g, g.entry(key)?))) else {
        return Err(format!("This setup has no value {group} / {key}."));
    };
    let label = format!("{}: {}", g.name, entry.label);
    let known = known_values(setup, siblings, group, key);
    let value = value.trim();

    let (to, note) = if matches!(entry.value, SetupValue::Vector(_)) {
        return Err(format!("{label} is a position, which is not changed here."));
    } else if is_fixed(setup, limits, &g.key, entry) {
        return Err(format!("{label} cannot be changed on this car."));
    } else if is_choice(entry) {
        let same = |k: &&SetupValue| k.display().eq_ignore_ascii_case(value);
        let Some(option) = known.iter().find(same) else {
            let options: Vec<_> = known.iter().map(SetupValue::display).collect();
            return Err(format!(
                "{label}: {value:?} is not an option seen in this car's setups ({}).",
                options.join(", ")
            ));
        };
        (option.clone(), None)
    } else {
        let Some(number) = value.parse::<f64>().ok().filter(|n| n.is_finite()) else {
            return Err(format!("{label}: {value:?} is not a number."));
        };
        let asked = number + 0.0; // no negative zero
        let numbers: Vec<f64> = known.iter().filter_map(SetupValue::as_number).collect();
        let step = acr::step(setup, &g.key);
        let number = step.map_or(asked, |s| (asked / s).round() * s);
        let limit = limits.get(&g.key, &entry.key);
        let note = check_number(number, entry.value.as_number(), &numbers, limit)
            .map_err(|why| format!("{label}: {why}"))?;
        let rounded = step
            .filter(|_| number.to_bits() != asked.to_bits())
            .map(|s| {
                let show = |v| SetupValue::Number(v).display();
                format!(
                    "Rounded from {}: the game uses steps of {}.",
                    show(asked),
                    show(s)
                )
            });
        let notes: Vec<_> = rounded.into_iter().chain(note).collect();
        let note = (!notes.is_empty()).then(|| notes.join(" "));
        (SetupValue::Number(number), note)
    };
    if to.display() == entry.value.display() {
        return Err(format!("{label} is already {}.", entry.display()));
    }
    let with_unit = SetupEntry {
        value: to.clone(),
        ..entry.clone()
    };
    Ok(Checked {
        change: Change {
            group: g.key.clone(),
            key: entry.key.clone(),
            to,
        },
        label,
        from: entry.display(),
        to: with_unit.display(),
        note,
    })
}

/// `known` is in ascending order and has at least the current value.
fn check_number(
    to: f64,
    now: Option<f64>,
    known: &[f64],
    limit: Option<Limit>,
) -> Result<Option<String>, String> {
    let (Some(&low), Some(&high)) = (known.first(), known.last()) else {
        return Err("it has no number now.".into());
    };
    let show = |v: f64| SetupValue::Number(v).display();
    if let Some(limit) = limit.filter(|l| !l.allows(to)) {
        let range = limit.display();
        return Err(format!(
            "{} is outside the {range} the game allows.",
            show(to)
        ));
    }
    if limit.is_none() && low >= 0.0 && high > 0.0 && to < 0.0 {
        return Err(format!("{} is negative, which it never is.", show(to)));
    }
    let sizes = || known.iter().map(|v| v.abs()).filter(|v| *v > 0.0);
    let largest = sizes().fold(0.0, f64::max);
    let smallest = sizes().fold(f64::INFINITY, f64::min);
    let size = to.abs();
    if largest > 0.0
        && size > 0.0
        && (size > largest * UNIT_MISTAKE || size < smallest / UNIT_MISTAKE)
    {
        return Err(format!(
            "{} is far from {}, as if in another unit.",
            show(to),
            show(if size > largest { largest } else { smallest })
        ));
    }
    if limit.is_some() || (low..=high).contains(&to) {
        return Ok(None);
    }
    let direction = if now.is_some_and(|now| to < now) {
        "decrease"
    } else {
        "increase"
    };
    let caveat = format!(
        "The game's range is not known, so take this as \"{direction}\" and use the nearest value \
         it offers."
    );
    Ok(Some(if known.len() == 1 {
        caveat
    } else {
        let (low, high) = (show(low), show(high));
        format!("Outside the {low} to {high} in this car's setups. {caveat}")
    }))
}

/// Where to save.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination<'a> {
    /// Over the setup that was opened.
    Overwrite,
    /// As a new setup of the same car, leaving the opened one alone.
    New(&'a str),
}

/// What [`save`] did.
#[derive(Debug, Clone, PartialEq)]
pub struct Saved {
    /// The setup as it reads back from the file.
    pub setup: Setup,
    pub path: PathBuf,
    /// The copy of the file from before. `None` if no file was replaced.
    pub backup: Option<PathBuf>,
}

/// Save `changes` to the setup `opened` from `path`. A new `.lsp` goes beside
/// the opened one; a new AC Rally setup goes into the same save. Close AC
/// Rally first: it may write its own copy of the save back.
///
/// # Errors
///
/// [`EditError`]; nothing was changed in that case.
pub fn save(
    path: &Path,
    opened: &Setup,
    changes: &[Change],
    destination: Destination<'_>,
    backup_dir: &Path,
    now: SystemTime,
) -> Result<Saved, EditError> {
    if changes.is_empty() {
        return refuse("There is no change to save.");
    }
    let bytes = fs::read(path).map_err(io("read", path))?;
    let secs = now.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let secs = i64::try_from(secs).unwrap_or(0);
    if opened.source == acr::SOURCE {
        save_acr(path, &bytes, opened, changes, destination, backup_dir, secs)
    } else {
        save_lsp(path, &bytes, opened, changes, destination, backup_dir, secs)
    }
}

const MOVED_ON: &str = "The file changed after this setup was opened. Open it again first.";

fn save_lsp(
    path: &Path,
    bytes: &[u8],
    opened: &Setup,
    changes: &[Change],
    destination: Destination<'_>,
    backup_dir: &Path,
    secs: i64,
) -> Result<Saved, EditError> {
    let read = |bytes: &[u8]| rbr::from_lsp(&parse_lsp_str(&sde_rbr::ini::decode_text(bytes)), "");
    if read(bytes).groups != opened.groups {
        return refuse(MOVED_ON);
    }
    let mut edits = Vec::new();
    for c in changes {
        let raw = raw_values(bytes, &c.group, &c.key);
        let Some([raw]) = raw.as_deref() else {
            return refuse(format!("{} / {} has no single value.", c.group, c.key));
        };
        let Some(number) = c.to.display().parse::<f64>().ok() else {
            return refuse(format!("{} / {} must be a number.", c.group, c.key));
        };
        edits.push((
            c.group.clone(),
            c.key.clone(),
            vec![number_like(raw, number)?],
        ));
    }
    let new = rewrite_lsp(bytes, &edits)?;

    let (target, backup) = match destination {
        Destination::Overwrite => {
            let backup = back_up(path, bytes, backup_dir, secs)?;
            replace(path, bytes, &new)?;
            (path.to_path_buf(), Some(backup))
        }
        Destination::New(name) => {
            let name = lsp_file_name(name)?;
            let target = path.with_file_name(format!("{name}.lsp"));
            refuse_taken(&target)?;
            create(&target, &new)?;
            (target, None)
        }
    };
    let mut setup = rbr::load_lsp(&target)?;
    setup.car.clone_from(&opened.car);
    Ok(Saved {
        setup,
        path: target,
        backup,
    })
}

fn save_acr(
    path: &Path,
    bytes: &[u8],
    opened: &Setup,
    changes: &[Change],
    destination: Destination<'_>,
    backup_dir: &Path,
    secs: i64,
) -> Result<Saved, EditError> {
    let file_name = path.file_name().unwrap_or_default().to_string_lossy();
    let saves = parse_car_setups_bytes(bytes, &file_name)?;
    let Some(original) = saves.setups().find(|s| acr::from_saved(s) == *opened) else {
        return refuse(MOVED_ON);
    };
    let values = changes
        .iter()
        .map(|c| {
            let key = format!("{}.{}", c.group, c.key);
            let text = acr_text(&saves, original, &key, &c.to)?;
            Ok((key, text))
        })
        .collect::<Result<Vec<_>, EditError>>()?;
    let name = match destination {
        Destination::Overwrite => None,
        Destination::New(name) => Some(acr_name(name)?),
    };
    let ticks = ticks_from_unix_secs(secs);
    let new = rewrite_setup(bytes, &file_name, original, &values, name, ticks)?;
    let backup = back_up(path, bytes, backup_dir, secs)?;
    replace(path, bytes, &new)?;

    let wanted = name.unwrap_or(&original.name);
    let saved = parse_car_setups_bytes(&fs::read(path).map_err(io("read", path))?, &file_name)?;
    let setup = saved
        .setups()
        .find(|s| s.car_id == original.car_id && s.name == wanted && s.saved_ticks == ticks)
        .map(acr::from_saved);
    let Some(setup) = setup else {
        return refuse("The save was written, but the setup did not read back.");
    };
    Ok(Saved {
        setup,
        path: path.to_path_buf(),
        backup: Some(backup),
    })
}

/// The text the save uses for a value: a number in the style of the one it
/// replaces, or, for a part, the exact text another setup of the car has.
fn acr_text(
    saves: &CarSetupsSave,
    original: &SavedSetup,
    key: &str,
    to: &SetupValue,
) -> Result<String, EditError> {
    let Some(raw) = original.value(key) else {
        return refuse(format!("The setup has no value {key}."));
    };
    if let (Ok(_), SetupValue::Number(number)) = (raw.parse::<f64>(), to) {
        return number_like(raw, *number);
    }
    let mut same_car = saves.setups().filter(|s| s.car_id == original.car_id);
    same_car
        .find_map(|s| s.value(key).filter(|raw| acr::value_of(raw) == *to))
        .map(ToString::to_string)
        .ok_or_else(|| {
            EditError::Refused(format!(
                "No setup of this car has {} for {key}.",
                to.display()
            ))
        })
}

/// `number` written the way `raw` is: whole numbers stay whole, the number of
/// decimals does not shrink, and an explicit plus sign stays.
fn number_like(raw: &str, number: f64) -> Result<String, EditError> {
    let decimals = raw.split_once('.').map(|(_, d)| d.len());
    let shortest = SetupValue::Number(number).display();
    let needed = shortest.split_once('.').map_or(0, |(_, d)| d.len());
    if decimals.is_none() && needed > 0 && raw.len() < 3 {
        return refuse(format!(
            "{raw} is a whole number, so {shortest} is not used."
        ));
    }
    let decimals = decimals.unwrap_or(0).max(needed);
    let plus = if raw.starts_with('+') && number >= 0.0 {
        "+"
    } else {
        ""
    };
    Ok(format!("{plus}{number:.decimals$}"))
}

fn acr_name(name: &str) -> Result<&str, EditError> {
    let name = name.trim();
    if name.is_empty() {
        return refuse("Give the new setup a name.");
    }
    if name.chars().count() > MAX_ACR_NAME || name.chars().any(char::is_control) {
        return refuse(format!("Use a name of at most {MAX_ACR_NAME} characters."));
    }
    Ok(name)
}

/// A name that is safe as a file name on Windows, without the extension.
fn lsp_file_name(name: &str) -> Result<&str, EditError> {
    let name = name.trim();
    let name = match name
        .len()
        .checked_sub(4)
        .and_then(|i| name.split_at_checked(i))
    {
        Some((stem, ext)) if ext.eq_ignore_ascii_case(".lsp") => stem.trim_end(),
        _ => name,
    };
    if name.is_empty() {
        return refuse("Give the new setup a name.");
    }
    let device = name.split('.').next().unwrap_or(name).trim_end();
    let numbered = |prefix: &str| {
        device
            .to_ascii_uppercase()
            .strip_prefix(prefix)
            .is_some_and(|n| n.chars().count() == 1)
    };
    let reserved = ["CON", "PRN", "AUX", "NUL"]
        .iter()
        .any(|d| device.eq_ignore_ascii_case(d))
        || numbered("COM")
        || numbered("LPT");
    if reserved
        || name.chars().count() > MAX_LSP_NAME
        || name.starts_with('.')
        || name.ends_with('.')
        || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        || name.chars().any(char::is_control)
    {
        return refuse(format!("{name:?} cannot be used as a file name."));
    }
    Ok(name)
}

/// Write a file that must not exist yet.
fn create(path: &Path, bytes: &[u8]) -> Result<(), EditError> {
    let mut file = match fs::File::create_new(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let name = path.file_stem().unwrap_or_default().to_string_lossy();
            return refuse(format!("There is already a setup named {name:?}."));
        }
        Err(e) => return Err(io("create", path)(e)),
    };
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    written.map_err(|e| {
        let _ = fs::remove_file(path); // ours, and incomplete
        io("write", path)(e)
    })
}

/// Refuse a name that differs from an existing file's only in case: to the
/// game they are the same file, even where the file system tells them apart.
fn refuse_taken(path: &Path) -> Result<(), EditError> {
    let lower = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_lowercase());
    let files = path.parent().and_then(|dir| fs::read_dir(dir).ok());
    let taken = files
        .into_iter()
        .flatten()
        .filter_map(|f| Some(f.ok()?.path()))
        .find(|p| lower(p) == lower(path));
    match taken {
        Some(taken) => refuse(format!(
            "There is already a setup named {:?}.",
            taken.file_stem().unwrap_or_default().to_string_lossy()
        )),
        None => Ok(()),
    }
}

/// Put `new` in place of a file that must still hold `old`.
fn replace(path: &Path, old: &[u8], new: &[u8]) -> Result<(), EditError> {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".sde-new");
    let temporary = path.with_file_name(name);
    let _ = fs::remove_file(&temporary); // left by a crash
    create(&temporary, new)?;
    let result = match fs::read(path) {
        Ok(current) if current == old => fs::rename(&temporary, path).map_err(io("replace", path)),
        Ok(_) => refuse(MOVED_ON),
        Err(e) => Err(io("read", path)(e)),
    };
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn back_up(path: &Path, bytes: &[u8], dir: &Path, secs: i64) -> Result<PathBuf, EditError> {
    fs::create_dir_all(dir).map_err(io("create", dir))?;
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let extension = path.extension().unwrap_or_default().to_string_lossy();
    let stamp = stamp(secs);
    for n in 1..1000 {
        let count = if n == 1 {
            String::new()
        } else {
            format!(" ({n})")
        };
        let backup = dir.join(format!("{stem} {stamp}{count}.{extension}"));
        if !backup.exists() {
            create(&backup, bytes)?;
            return Ok(backup);
        }
    }
    refuse("There are too many backups from this second.")
}

/// `2026-12-29 013005`, UTC.
fn stamp(secs: i64) -> String {
    let (days, time) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Days to a civil date, counting years from March.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let m = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * m + 2) / 5 + 1;
    let month = if m < 10 { m + 3 } else { m - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}{:02}{:02}",
        time / 3600,
        time / 60 % 60,
        time % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const NOW: u64 = 1_798_507_805; // 2026-12-29 01:30:05

    fn dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sde-edit-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn lsp(bar: &str, gear: &str) -> String {
        format!(
            "((\"CarSetup\"\r\n Car (\"Car\"\r\n  FrontRollBarStiffness\t{bar}\r\n  Lock 0.595\r\n  )\r\n \
             Drive (\":-D\"\r\n  DropGearId {gear}\r\n  MaxBrakePressureRear 2050000\r\n  )\r\n))"
        )
    }

    fn change(group: &str, key: &str, to: SetupValue) -> Change {
        Change {
            group: group.into(),
            key: key.into(),
            to,
        }
    }

    fn at() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(NOW)
    }

    #[test]
    fn an_lsp_is_saved_as_new_or_over_itself_with_a_backup() {
        let dir = dir("lsp");
        let backups = dir.join("backups");
        let path = dir.join("gravel.lsp");
        fs::write(&path, lsp("9000", "11")).unwrap();
        let opened = rbr::load_lsp(&path).unwrap();
        let changes = [change(
            "Car",
            "FrontRollBarStiffness",
            SetupValue::Number(8000.0),
        )];
        let go = |to| save(&path, &opened, &changes, to, &backups, at());

        let new = go(Destination::New("gravel soft.lsp")).unwrap();
        assert_eq!(new.path, dir.join("gravel soft.lsp"));
        assert_eq!(new.backup, None);
        assert_eq!(fs::read_to_string(&new.path).unwrap(), lsp("8000", "11"));
        assert_eq!(fs::read_to_string(&path).unwrap(), lsp("9000", "11"));
        assert!(go(Destination::New("Gravel Soft")).is_err(), "name taken");
        for bad in ["", " ", "a/b", "..", "NUL", "com1.x", "a:b", "x."] {
            assert!(go(Destination::New(bad)).is_err(), "{bad:?}");
        }

        let over = go(Destination::Overwrite).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), lsp("8000", "11"));
        let backup = over.backup.unwrap();
        assert!(backup.ends_with("gravel 2026-12-29 013005.lsp"));
        assert_eq!(fs::read_to_string(backup).unwrap(), lsp("9000", "11"));
        // `opened` is what the file held before.
        let again = go(Destination::Overwrite).unwrap_err().to_string();
        assert!(again.contains("changed after"), "{again}");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 3, "nothing left over");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn numbers_keep_the_style_of_the_file() {
        let like = |raw, n| number_like(raw, n).unwrap();
        assert_eq!(like("9000", 8500.0), "8500");
        assert_eq!(like("0.500000", 0.54), "0.540000");
        assert_eq!(like("60.0", 80.0), "80.0");
        assert_eq!(like("0.75", 0.625), "0.625");
        assert_eq!(like("+0.592000", 0.6), "+0.600000");
        assert_eq!(like("+0.592000", -0.6), "-0.600000");
        assert!(number_like("6", 5.5).is_err());
    }

    #[test]
    fn a_value_is_judged_by_the_cars_other_setups() {
        let load = |bar, gear| rbr::from_lsp(&parse_lsp_str(&lsp(bar, gear)), "s");
        let setup = load("9000", "11");
        let others = [load("16000", "12"), load("7000", "11")];
        let check = |g, k, v| super::check(&setup, &others, &Limits::default(), g, k, v);

        let ok = check("car", "frontrollbarstiffness", " 8000 ").unwrap();
        assert_eq!(
            (ok.label.as_str(), ok.from.as_str(), ok.to.as_str()),
            ("Car: Front Roll Bar Stiffness", "9000 N/m", "8000 N/m")
        );
        assert_eq!(ok.change.key, "FrontRollBarStiffness");
        assert_eq!(ok.note, None);
        let outside = check("Car", "FrontRollBarStiffness", "20000").unwrap();
        let note = outside.note.unwrap();
        assert!(note.contains("7000 to 16000") && note.contains("\"increase\""));
        let unknown = |v| check("Car", "Lock", v).unwrap().note.unwrap();
        assert!(unknown("0.6").contains("\"increase\""));
        assert!(unknown("0.59").contains("\"decrease\""));

        assert!(check("Drive", "DropGearId", "12").is_ok());
        for (group, key, value) in [
            ("Drive", "DropGearId", "13"),              // never seen
            ("Car", "FrontRollBarStiffness", "9000.0"), // no change
            ("Car", "FrontRollBarStiffness", "-8000"),
            ("Car", "FrontRollBarStiffness", "soft"),
            ("Car", "FrontRollBarStiffness", "inf"),
            ("Drive", "MaxBrakePressureRear", "20.5"), // bar, not Pa
            ("Car", "Nothing", "1"),
            ("Nowhere", "FrontRollBarStiffness", "1"),
        ] {
            assert!(check(group, key, value).is_err(), "{key} {value}");
        }
    }

    #[test]
    fn a_known_limit_counts_instead_of_the_other_setups() {
        let limits = crate::limits::tests::limits();
        let setup = rbr::from_lsp(&parse_lsp_str(&lsp("9000", "11")), "s");
        let check = |g, k, v| super::check(&setup, &[], &limits, g, k, v);
        // No other setup has it, but the game allows it.
        let ok = check("Car", "FrontRollBarStiffness", "20000").unwrap();
        assert_eq!(ok.note, None);
        let why = check("Car", "FrontRollBarStiffness", "50200").unwrap_err();
        assert!(why.contains("0 to 50000 the game allows"), "{why}");
        // Within the limits, but in bar.
        assert!(check("Drive", "MaxBrakePressureRear", "20.5").is_err());
        // Not among the limits, so judged as before.
        assert!(check("Car", "Lock", "0.6").unwrap().note.is_some());
    }

    #[test]
    fn a_value_is_rounded_to_the_games_step_where_it_is_known() {
        let setup = |car: &str, value| Setup {
            name: String::new(),
            source: acr::SOURCE.into(),
            car: Some(car.into()),
            stage: None,
            groups: vec![crate::SetupGroup {
                key: "Dampers".into(),
                name: "Dampers".into(),
                entries: vec![SetupEntry {
                    key: "FrontLeft.SlowRebound".into(),
                    label: "Front Left Slow Rebound".into(),
                    value: SetupValue::Number(value),
                    unit: None,
                }],
            }],
        };
        let check = |car, from, to| {
            let others = [setup(car, 3000.0), setup(car, 5000.0)];
            super::check(
                &setup(car, from),
                &others,
                &Limits::default(),
                "Dampers",
                "FrontLeft.SlowRebound",
                to,
            )
        };
        let fabia = "SkodaFabiaRSRally2";
        // As the game did with the same values.
        for (from, asked, to) in [(4250.0, "3850", 3750.0), (3500.0, "3150", 3250.0)] {
            let ok = check(fabia, from, asked).unwrap();
            assert_eq!(ok.change.to, SetupValue::Number(to));
            assert_eq!(ok.to, SetupValue::Number(to).display());
            assert!(ok.note.unwrap().contains("steps of 250"));
        }
        assert_eq!(check(fabia, 4250.0, "3750").unwrap().note, None);
        let both = check(fabia, 4250.0, "5600").unwrap().note.unwrap();
        assert!(
            both.contains("steps of 250") && both.contains("Outside"),
            "{both}"
        );
        let same = check(fabia, 4250.0, "4300").unwrap_err();
        assert!(same.contains("already"), "{same}");
        let i20 = check("Hyundaii20NRally2", 4250.0, "3850").unwrap();
        assert_eq!(i20.change.to, SetupValue::Number(3875.0));
        let other = check("CitroenXsaraWRC", 4250.0, "3850").unwrap();
        assert_eq!(other.change.to, SetupValue::Number(3850.0));
        assert_eq!(other.note, None);
    }

    #[test]
    fn siblings_are_the_other_readable_lsp_files() {
        let dir = dir("siblings");
        for (name, text) in [
            ("a.lsp", lsp("1", "1")),
            ("b.LSP", lsp("2", "1")),
            ("c.lsp", "nothing".into()),
            ("notes.txt", lsp("3", "1")),
        ] {
            fs::write(dir.join(name), text).unwrap();
        }
        let path = dir.join("a.lsp");
        let found = siblings(&path, &rbr::load_lsp(&path).unwrap());
        assert_eq!(found.iter().map(|s| &s.name).collect::<Vec<_>>(), ["b"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn dates_are_civil() {
        assert_eq!(stamp(0), "1970-01-01 000000");
        assert_eq!(stamp(951_782_400), "2000-02-29 000000");
        assert_eq!(stamp(1_798_507_805), "2026-12-29 013005");
    }

    /// Runs on copies of a car's real setups: `SDE_LSP_DIR=folder cargo test`.
    #[test]
    fn real_lsp_files_survive_a_round_trip() {
        let Some(source) = std::env::var_os("SDE_LSP_DIR") else {
            return;
        };
        let dir = dir("lsp-real");
        let mut tried = 0;
        for file in fs::read_dir(source).unwrap().flatten() {
            if file.path().extension().is_some_and(|e| e == "lsp") {
                fs::copy(file.path(), dir.join(file.file_name())).unwrap();
            }
        }
        let files: Vec<_> = fs::read_dir(&dir).unwrap().flatten().collect();
        for path in files.iter().map(std::fs::DirEntry::path) {
            if path.extension().is_none_or(|e| e != "lsp") {
                continue;
            }
            let before = fs::read(&path).unwrap();
            let opened = rbr::load_lsp(&path).unwrap();
            let mut changes = Vec::new();
            for g in &opened.groups {
                for e in &g.entries {
                    if let SetupValue::Number(n) = e.value {
                        if !is_choice(e) {
                            changes.push(change(&g.key, &e.key, SetupValue::Number(n + 1.0)));
                        }
                    }
                }
            }
            let to = Destination::Overwrite;
            let saved = save(&path, &opened, &changes, to, &dir.join("b"), at()).unwrap();
            assert_eq!(fs::read(saved.backup.unwrap()).unwrap(), before);
            let changed = crate::diff(&opened, &rbr::load_lsp(&path).unwrap()).change_count();
            assert_eq!(changed, changes.len(), "{}", path.display());
            // Back to the old values: every byte that is not a value is as it was.
            let back: Vec<_> = changes
                .iter()
                .map(|c| change(&c.group, &c.key, opened_value(&opened, c)))
                .collect();
            save(&path, &saved.setup, &back, to, &dir.join("b"), at()).unwrap();
            assert_eq!(
                crate::diff(&opened, &rbr::load_lsp(&path).unwrap()).change_count(),
                0
            );
            let lines = |b: &[u8]| b.iter().filter(|c| **c == b'\n').count();
            assert_eq!(lines(&fs::read(&path).unwrap()), lines(&before));
            tried += 1;
        }
        assert!(tried > 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    fn opened_value(setup: &Setup, c: &Change) -> SetupValue {
        let group = setup.groups.iter().find(|g| g.key == c.group).unwrap();
        let entry = group.entries.iter().find(|e| e.key == c.key).unwrap();
        entry.value.clone()
    }

    /// Runs on a copy of a real save: `SDE_ACR_SAVE=path cargo test`.
    #[test]
    fn a_real_save_survives_a_round_trip() {
        let Some(source) = std::env::var_os("SDE_ACR_SAVE") else {
            return;
        };
        let dir = dir("acr");
        let path = dir.join("CarSetupsDataSaveSlot.sav");
        fs::copy(source, &path).unwrap();
        let before = fs::read(&path).unwrap();
        let all = acr::load_sav(&path).unwrap();
        let none = Limits::default();
        for (i, opened) in all.iter().enumerate() {
            fs::write(&path, &before).unwrap();
            let others = siblings(&path, opened);
            let mut changes = Vec::new();
            for g in &opened.groups {
                for e in &g.entries {
                    if is_fixed(opened, &none, &g.key, e) {
                        continue;
                    }
                    let known = known_values(opened, &others, &g.key, &e.key);
                    if let Some(other) = known.iter().find(|v| **v != e.value) {
                        let text = other.display();
                        let checked = check(opened, &others, &none, &g.key, &e.key, &text);
                        changes.push(checked.unwrap().change);
                    }
                }
            }
            if changes.is_empty() {
                changes.push(change(
                    "Wheels",
                    "FrontLeft.TyrePressure",
                    SetupValue::Number(27.5),
                ));
            }
            for to in [Destination::New("Sde test"), Destination::Overwrite] {
                fs::write(&path, &before).unwrap();
                let saved = save(&path, opened, &changes, to, &dir.join("b"), at()).unwrap();
                assert_eq!(fs::read(saved.backup.unwrap()).unwrap(), before);
                let mut after = acr::load_sav(&path).unwrap();
                assert_eq!(
                    crate::diff(opened, &saved.setup).change_count(),
                    changes.len()
                );
                let is_new = to != Destination::Overwrite;
                assert_eq!(after.len(), all.len() + usize::from(is_new));
                let at = after.iter().position(|s| *s == saved.setup).unwrap();
                after.remove(at);
                let mut rest = all.clone();
                if !is_new {
                    rest.remove(i);
                }
                assert_eq!(after, rest, "the others are as they were");
            }
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
