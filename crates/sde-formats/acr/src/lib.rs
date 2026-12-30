//! Parsers for Assetto Corsa Rally, in three independent parts:
//!
//! - **Telemetry** ([`parse`], [`parse_str`]): the CSV written by
//!   [`acr_telemetry`](https://github.com/decnet100/acr_telemetry)'s
//!   `acr_export --csv`. It is a MoTeC-style CSV (header layout ported from
//!   [pyxrk-dev](https://github.com/mitchdetailed/pyxrk-dev); see
//!   `src/export/motec_csv.rs` in `acr_telemetry`) that carries the full ACC /
//!   AC Rally shared-memory physics set, about 196 channels, far more than
//!   SimHub (`sde-shtep`'s source) or `acr_telemetry`'s own `.ld` export,
//!   whose channel list is capped by a hand-written `motec_profiles/*.toml`.
//! - **Saved setups** ([`savegame`]): the game's `CarSetupsDataSaveSlot.sav`.
//!   Adapted onto the setup model by `sde-setup`'s `acr` module.
//! - **Stage ground** ([`baked`]): the collision meshes of the game's stages,
//!   once [`import`] has taken them out of its packed files.
//!
//! # What the CSV does and does not contain
//!
//! The CSV can only hold what the game puts in its shared memory, and AC
//! Rally 0.7 leaves much of that empty. Verified on a 0.7 recording (Skoda
//! Fabia RS Rally2, Sweden, including a deliberate impact), these channels
//! are present but constant zero: `tyre_wear_*`, `tyre_dirty_level_*`,
//! `tyre_temp_i/m/o_*`, `car_damage_*`, `suspension_damage_*`, `pad_life_*`,
//! `disc_life_*`, `tc`, `tc_in_action`, `abs_in_action`, `engine_brake`.
//! `tyre_core_temp_*` stays near ambient, `fuel` is constant, and `abs` is a
//! 0/1 flag rather than a level. Live data includes pedals, steering, gear,
//! rpm, speed, velocities, G, orientation, wheel slip/load/pressure,
//! suspension travel, brake temperature, tyre forces and moments, water, air
//! and road temperature, and `brake_bias`. Analyses should not assume the
//! zero channels carry signal. ABS/TC levels and the other setup values
//! live in the saved-setup file, not in telemetry.
//!
//! # Dependencies on `acr_telemetry`
//!
//! This crate is an independent implementation written from `acr_telemetry`'s
//! documented and observed output only (no code ported or vendored;
//! `acr_telemetry` is PolyForm Noncommercial, the same relationship
//! `sde-shtep` has to the SimHub plugin). It relies on:
//!
//! - the fixed signature row `"Format","MoTeC CSV File"`, then a metadata
//!   preamble, a row starting `Time` with the channel names, and a units row;
//! - one self-describing file (no sidecar), so [`parse`] reads only the one
//!   path given;
//! - channel names equal to `acr_telemetry`'s physics field names
//!   (`docs/FIELDS.md` there is the reference).
//!
//! Unit strings are **passed through exactly as exported**. Exports made
//! before `acr_telemetry`'s unit-label fix (0x0Anna/acr_telemetry PR #7) label
//! several channels wrongly: `tyre_core_temp_*`, `brake_temp_*` and
//! `tyre_temp_*` say `C` but are Kelvin; `suspension_travel_*` says `mm` but is
//! metres; `slip_angle_*` says `deg` but is radians; `steer_angle` says `deg`
//! but is normalised -1..1; and the `ride_height_rear`/`ballast`/`air_density`
//! block is shifted by one. Nothing here corrects them, so a consumer that
//! needs real units should convert by channel name, or re-export with a build
//! that includes the fix.
//!
//! Export quirks that are not parser bugs: the whole file is one outing, so
//! it loads as a single lap; the driver field is blank; and `Duration`/
//! `End Time` come from the recorded capture times, which do not run at the
//! nominal 333 Hz.
//!
//! # Validation
//!
//! Written first from `motec_csv.rs` alone, then validated against a real
//! export: 196 channels x 88,775 samples over 279.1 s parsed with no rows
//! dropped, and the sample count and duration match an independent
//! reading of the same file. `tests/real_capture.rs` runs the parser on a
//! 60-row excerpt of it (`tests/fixtures/`; the full file is 153 MB). The
//! unit tests in this module use hand-built CSV for the error paths.
//! `savegame` is validated the same way, against a real game 0.7 save, and
//! its tests use a synthetic builder because the real file is a player's own
//! setups.

pub mod baked;
mod bytes;
mod error;
pub mod import;
pub mod install;
pub mod savegame;

use std::collections::HashMap;
use std::fs;
use std::path::Path;

pub use error::AcrError;

/// A single telemetry channel decoded from the CSV's data columns (every
/// column except `Time`, which instead becomes every channel's shared
/// `timecodes`).
#[derive(Debug, Clone, PartialEq)]
pub struct AcrChannel {
    /// The CSV names row's exact column name, e.g. `"speed_kmh"`.
    pub name: String,
    /// The matching column in the CSV's units row — may be empty, same as
    /// `motec_csv.rs`'s own `units` list (e.g. `gear`, `tc`, `abs` all
    /// have no unit).
    pub unit: String,
    pub dec_pts: i16,
    pub interpolate: bool,
    /// Sample timecodes in milliseconds — the `Time` column (seconds) *
    /// 1000, same convention as `sde-shtep`/`sde-ibt`. Strictly increasing,
    /// with a gap where the game was paused.
    pub timecodes: Vec<f64>,
    pub values: Vec<f64>,
}

/// A fully parsed `acr_export` CSV.
#[derive(Debug, Clone, PartialEq)]
pub struct AcrFile {
    pub venue: String,
    pub vehicle: String,
    pub driver: String,
    pub log_date: String,
    pub log_time: String,
    /// From the metadata preamble's `"Sample Rate"` row, if present and
    /// numeric. Informational only — every channel's own `timecodes`
    /// already carries the real per-sample time, so nothing here depends
    /// on this being right.
    pub sample_rate_hz: Option<f64>,
    /// Every other non-empty `"key","value"` preamble row, keyed as
    /// exported, except the fixed MoTeC boilerplate. Newer exports may put
    /// an absolute recording start here.
    pub extra_metadata: HashMap<String, String>,
    /// Channels in the CSV names row's column order (minus `Time`).
    pub channels: Vec<AcrChannel>,
    pub file_name: String,
}

impl AcrFile {
    /// Look up a channel by name (first match).
    #[must_use]
    pub fn channel(&self, name: &str) -> Option<&AcrChannel> {
        self.channels.iter().find(|c| c.name == name)
    }
}

/// Parse an `acr_export --csv` file from disk.
///
/// # Errors
///
/// [`AcrError::Io`] if the file can't be read; the remaining [`AcrError`]
/// variants for a malformed/unrecognized CSV body — see [`parse_str`].
pub fn parse(path: &Path) -> Result<AcrFile, AcrError> {
    let text = fs::read_to_string(path).map_err(|source| AcrError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    parse_str(&text, file_name)
}

/// Parse already-loaded CSV text — the in-memory entry point [`parse`]
/// delegates to after doing the file I/O, and what tests exercise
/// directly.
///
/// # Errors
///
/// See [`parse`]'s `# Errors` section — the same failure modes apply here,
/// minus [`AcrError::Io`] (filesystem-specific).
pub fn parse_str(text: &str, file_name: impl Into<String>) -> Result<AcrFile, AcrError> {
    let file_name = file_name.into();
    let mut lines = text.lines();

    let first_line = lines.next().ok_or_else(|| AcrError::EmptyFile {
        file_name: file_name.clone(),
    })?;
    let first_fields = split_metadata_row(first_line);
    if first_fields.first().map(String::as_str) != Some("Format")
        || first_fields.get(1).map(String::as_str) != Some("MoTeC CSV File")
    {
        return Err(AcrError::NotAcrCsv { file_name });
    }

    // The metadata preamble is a run of "key","value",... rows (only the
    // first pair per row is kept — a documented simplification, see
    // `insert_metadata_pair`) up to the row that names the channels,
    // recognized by its first field being exactly "Time" (what
    // `motec_csv.rs` always calls the elapsed-time column). Two blank rows
    // separate the preamble from that row in `acr_export`'s own output,
    // but nothing here depends on there being exactly two, or on the
    // preamble's exact row count/order — only on eventually finding the
    // "Time" row, so a future `acr_export` version adding/reordering
    // metadata rows doesn't break this parser.
    let mut metadata: HashMap<String, String> = HashMap::new();
    insert_metadata_pair(&mut metadata, &first_fields);

    let mut names: Option<Vec<String>> = None;
    for line in lines.by_ref() {
        let fields = split_metadata_row(line);
        if fields.first().map(String::as_str) == Some("Time") {
            names = Some(fields);
            break;
        }
        insert_metadata_pair(&mut metadata, &fields);
    }
    let names = names.ok_or_else(|| AcrError::MissingTimeColumn {
        file_name: file_name.clone(),
    })?;

    let units_line = lines.next().ok_or_else(|| AcrError::MissingUnitsRow {
        file_name: file_name.clone(),
    })?;
    let units = split_quoted_row(units_line);

    // One (row, value) pair per data-row cell; index 0 ("Time") stays empty
    // and is skipped below, since it becomes every channel's own `timecodes`
    // rather than a channel of its own.
    let mut columns: Vec<Vec<(usize, f64)>> = vec![Vec::new(); names.len()];
    let mut times: Vec<f64> = Vec::new();

    for line in lines {
        if line.is_empty() {
            continue;
        }
        let fields = split_quoted_row(line);
        // A row whose column count doesn't match the names row is
        // dropped entirely rather than failing the whole load — same
        // "one bad row shouldn't sink the file" reasoning `sde-shtep`
        // applies to its own real-world write glitches (e.g. a process
        // killed mid-flush leaving a truncated final line).
        if fields.len() != names.len() {
            continue;
        }
        // A `Time` field that doesn't parse leaves nothing to key the
        // row's other values against, so the whole row is skipped rather
        // than erroring the file — same allowance `sde-shtep` makes.
        let Ok(time_s) = fields[0].parse::<f64>() else {
            continue;
        };
        let time_ms = time_s * 1000.0;
        if !time_ms.is_finite() {
            continue;
        }
        let row = times.len();
        times.push(time_ms);

        for (col_idx, field) in fields.iter().enumerate().skip(1) {
            // Blank means no reading (e.g. no graphics-page data yet for
            // `distance_traveled`): that channel just lacks this sample.
            if field.is_empty() {
                continue;
            }
            let value: f64 = field.parse().map_err(|_| AcrError::MalformedNumber {
                file_name: file_name.clone(),
                column: names[col_idx].clone(),
                value: field.clone(),
            })?;
            // `NaN` and `inf` parse: a missing reading, which keeps its
            // place so that channels stay aligned.
            let value = if value.is_finite() { value } else { f64::NAN };
            columns[col_idx].push((row, value));
        }
    }

    let keep = in_time_order(&times);
    let channels = names
        .iter()
        .enumerate()
        .skip(1) // "Time" itself becomes `timecodes`, not a channel.
        .map(|(i, name)| {
            let unit = units.get(i).cloned().unwrap_or_default();
            let interpolate = is_continuous(name);
            let (timecodes, values): (Vec<f64>, Vec<f64>) = columns[i]
                .iter()
                .filter(|&&(row, _)| keep[row])
                .map(|&(row, value)| (times[row], value))
                .unzip();
            AcrChannel {
                name: name.clone(),
                unit,
                dec_pts: if interpolate { 2 } else { 0 },
                interpolate,
                timecodes,
                values,
            }
        })
        .collect();

    let sample_rate_hz = metadata
        .get("Sample Rate")
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|hz| hz.is_finite() && *hz > 0.0);
    let mut take = |key: &str| metadata.remove(key).unwrap_or_default();
    let venue = take("Venue");
    let vehicle = take("Vehicle");
    let driver = take("Driver");
    let log_date = take("Log Date");
    let log_time = take("Log Time");
    metadata.retain(|key, value| !value.is_empty() && !BOILERPLATE_KEYS.contains(&key.as_str()));

    Ok(AcrFile {
        venue,
        vehicle,
        driver,
        log_date,
        log_time,
        sample_rate_hz,
        extra_metadata: metadata,
        channels,
        file_name,
    })
}

/// Which rows to keep so that time strictly increases: the longest such run
/// of `times`. A time that steps back or repeats is dropped, and so is one
/// far ahead of its neighbours, which must not discard every row after it.
/// Longer gaps, as a pause leaves, stay.
fn in_time_order(times: &[f64]) -> Vec<bool> {
    // `ends[k]` is the row ending the best run of `k + 1` rows found so far.
    let mut ends: Vec<usize> = Vec::new();
    let mut previous: Vec<Option<usize>> = Vec::with_capacity(times.len());
    for (row, &time) in times.iter().enumerate() {
        let k = ends.partition_point(|&end| times[end] < time);
        previous.push(k.checked_sub(1).map(|k| ends[k]));
        match ends.get_mut(k) {
            Some(end) => *end = row,
            None => ends.push(row),
        }
    }

    let mut keep = vec![false; times.len()];
    let mut next = ends.last().copied();
    while let Some(row) = next {
        keep[row] = true;
        next = previous[row];
    }
    keep
}

/// Preamble keys that carry nothing about the recording beyond what
/// [`AcrFile`]'s own fields and the timecodes say.
const BOILERPLATE_KEYS: &[&str] = &["Format", "Sample Rate", "Range", "Beacon Markers"];

/// Split a preamble row, honouring quotes: track and car names can contain a
/// comma, or a `"` written as `""`.
fn split_metadata_row(line: &str) -> Vec<String> {
    let mut fields = vec![String::new()];
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                fields.last_mut().into_iter().for_each(|f| f.push('"'));
            }
            '"' => quoted = !quoted,
            ',' if !quoted => fields.push(String::new()),
            _ => fields.last_mut().into_iter().for_each(|f| f.push(c)),
        }
    }
    fields
}

/// Split one `"a","b","c"` data row into its unquoted fields. Safe to do
/// naively (`split(',')` then trim one layer of `"`) because the exporter
/// wraps every field in quotes and these are all numbers, so none contains a
/// `,` or `"`. This runs for every sample, so it stays simpler than
/// [`split_metadata_row`].
fn split_quoted_row(line: &str) -> Vec<String> {
    line.split(',')
        .map(|f| f.trim_matches('"').to_string())
        .collect()
}

/// Record `fields[0]` -> `fields[1]` in `metadata` if the row has both and
/// a non-empty key. `acr_export`'s metadata rows sometimes carry a
/// *second* key/value pair further along the same row (e.g. `"Format",
/// "MoTeC CSV File","","","Workbook"` — a `Workbook` key with no value in
/// this export), which is intentionally not captured; nothing this crate
/// exposes needs it, and reading it would mean hardcoding which column
/// index every possible second pair lives at.
fn insert_metadata_pair(metadata: &mut HashMap<String, String>, fields: &[String]) {
    if let (Some(k), Some(v)) = (fields.first(), fields.get(1)) {
        if !k.is_empty() {
            metadata.insert(k.clone(), v.clone());
        }
    }
}

/// Channels that hold a discrete/state value rather than a continuously
/// varying physical quantity — held (not interpolated) between samples,
/// same distinction `sde-shtep`'s `channel_meta` makes for its own
/// discrete channels. Unlike `sde-shtep`, the CSV has no unit-suffix
/// naming convention to key off (units come from its own units row
/// instead), so this is an explicit list of the boolean/enum/counter
/// fields documented in `acr_telemetry`'s `docs/FIELDS.md`, rather than a
/// name-pattern match. Anything not listed defaults to continuous —
/// correct for the vast majority of the field set, which is real sensor
/// data (speeds, forces, temperatures, positions, angles, …).
const DISCRETE_CHANNEL_NAMES: &[&str] = &[
    "packet_id",
    "gear",
    "autoshifter_on",
    "ignition_on",
    "starter_engine_on",
    "is_engine_running",
    "tc",
    "abs",
    "pit_limiter_on",
    "tc_in_action",
    "abs_in_action",
    "is_ai_controlled",
    "drs",
    "drs_available",
    "drs_enabled",
    "p2p_activation",
    "p2p_status",
    "front_brake_compound",
    "rear_brake_compound",
    "number_of_tyres_out",
    "car_damage_front",
    "car_damage_rear",
    "car_damage_left",
    "car_damage_right",
    "car_damage_center",
    "ers_is_charging",
];

fn is_continuous(name: &str) -> bool {
    !DISCRETE_CHANNEL_NAMES.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal but structurally faithful stand-in for `motec_csv.rs`'s
    /// real output: the same `"Format","MoTeC CSV File"` signature and
    /// `"Time"`-led names/units row shape, trimmed to a handful of
    /// channels rather than the full ~190-field set.
    const SAMPLE_CSV: &str = concat!(
        "\"Format\",\"MoTeC CSV File\",\"\",\"\",\"Workbook\"\n",
        "\"Venue\",\"AC Rally\",\"\",\"\",\"Worksheet\"\n",
        "\"Vehicle\",\"Telemetry\",\"\",\"Vehicle Desc\"\n",
        "\"Driver\",\"Annalise\",\"\",\"\",\"Engine ID\"\n",
        "\"Device\",\"ACR Recorder\"\n",
        "\"Comment\",\"acr_recorder export\",\"\",\"\",\"Session\",\"Practice\"\n",
        "\"Log Date\",\"27/07/2026\",\"\",\"\",\"Origin Time\",\"0\",\"s\"\n",
        "\"Log Time\",\"14:32:05\",\"\",\"\",\"Start Time\",\"0\",\"s\"\n",
        "\"Sample Rate\",\"333\",\"Hz\",\"\",\"End Time\",\"1\",\"s\"\n",
        "\"Duration\",\"1\",\"s\",\"\",\"Start Distance\"\n",
        "\"Range\",\"entire outing\",\"\",\"\",\"End Distance\"\n",
        "\"Beacon Markers\",\"0\"\n",
        "\n",
        "\n",
        "\"Time\",\"gear\",\"speed_kmh\",\"rpm\"\n",
        "\"s\",\"\",\"km/h\",\"rpm\"\n",
        "\"0.000000\",\"1\",\"0.0000\",\"800\"\n",
        "\"0.010000\",\"1\",\"12.5000\",\"1200\"\n",
    );

    #[test]
    fn parses_metadata_and_channels() {
        let file = parse_str(SAMPLE_CSV, "test.csv").unwrap();

        assert_eq!(file.venue, "AC Rally");
        assert_eq!(file.vehicle, "Telemetry");
        assert_eq!(file.driver, "Annalise");
        assert_eq!(file.log_date, "27/07/2026");
        assert_eq!(file.log_time, "14:32:05");
        assert_eq!(file.sample_rate_hz, Some(333.0));
        assert_eq!(file.channels.len(), 3);

        let speed = file.channel("speed_kmh").unwrap();
        assert_eq!(speed.unit, "km/h");
        assert!(speed.interpolate);
        assert_eq!(speed.timecodes, vec![0.0, 10.0]); // Time * 1000
        assert_eq!(speed.values, vec![0.0, 12.5]);

        let gear = file.channel("gear").unwrap();
        assert!(!gear.interpolate);
        assert_eq!(gear.values, vec![1.0, 1.0]);
    }

    #[test]
    fn rejects_a_file_without_the_format_signature() {
        let text = "\"Not\",\"A Format Row\"\n\"Time\"\n\"s\"\n";
        let err = parse_str(text, "test.csv").unwrap_err();
        assert!(matches!(err, AcrError::NotAcrCsv { .. }));
    }

    #[test]
    fn rejects_an_empty_file() {
        let err = parse_str("", "test.csv").unwrap_err();
        assert!(matches!(err, AcrError::EmptyFile { .. }));
    }

    #[test]
    fn rejects_a_file_with_no_time_row() {
        let text = "\"Format\",\"MoTeC CSV File\"\n\"Venue\",\"AC Rally\"\n";
        let err = parse_str(text, "test.csv").unwrap_err();
        assert!(matches!(err, AcrError::MissingTimeColumn { .. }));
    }

    #[test]
    fn rejects_a_time_row_with_no_units_row_after_it() {
        let text = "\"Format\",\"MoTeC CSV File\"\n\"Time\",\"gear\"\n";
        let err = parse_str(text, "test.csv").unwrap_err();
        assert!(matches!(err, AcrError::MissingUnitsRow { .. }));
    }

    #[test]
    fn rejects_an_unparseable_non_time_value() {
        let text = concat!(
            "\"Format\",\"MoTeC CSV File\"\n",
            "\"Time\",\"gear\"\n",
            "\"s\",\"\"\n",
            "\"0.000000\",\"not-a-number\"\n",
        );
        let err = parse_str(text, "test.csv").unwrap_err();
        assert!(matches!(err, AcrError::MalformedNumber { .. }));
    }

    #[test]
    fn a_row_with_the_wrong_column_count_is_dropped_not_a_load_failure() {
        // Real captures can end mid-flush (process killed while
        // recording) leaving a truncated final line — losing that one
        // sample beats refusing to load the rest of a good file.
        let text = concat!(
            "\"Format\",\"MoTeC CSV File\"\n",
            "\"Time\",\"gear\"\n",
            "\"s\",\"\"\n",
            "\"0.000000\",\"1\"\n",
            "\"0.010000\",\"1\",\"2\"\n",
            "\"0.020000\",\"3\"\n",
        );
        let file = parse_str(text, "test.csv").unwrap();
        let gear = file.channel("gear").unwrap();
        assert_eq!(gear.timecodes, vec![0.0, 20.0]);
        assert_eq!(gear.values, vec![1.0, 3.0]);
    }

    #[test]
    fn a_row_with_an_unparseable_time_field_is_dropped_not_a_load_failure() {
        let text = concat!(
            "\"Format\",\"MoTeC CSV File\"\n",
            "\"Time\",\"gear\"\n",
            "\"s\",\"\"\n",
            "\"garbled\",\"1\"\n",
            "\"0.020000\",\"3\"\n",
        );
        let file = parse_str(text, "test.csv").unwrap();
        let gear = file.channel("gear").unwrap();
        assert_eq!(gear.timecodes, vec![20.0]);
        assert_eq!(gear.values, vec![3.0]);
    }

    #[test]
    fn rows_out_of_time_order_are_dropped_from_every_channel_alike() {
        // A time that is not a number, a repeated row, one far ahead, which
        // must not take the rest of the file with it, and one that steps back.
        // The jump to 90 s is a pause and stays.
        let rows: String = [
            ("0.00", 0),
            ("NaN", 1),
            ("0.01", 2),
            ("inf", 3),
            ("0.01", 2),
            ("900", 4),
            ("0.02", 5),
            ("0.03", 6),
            ("0.015", 7),
            ("90.0", 8),
        ]
        .iter()
        .map(|(t, v)| format!("\"{t}\",\"{v}\",\"{v}\"\n"))
        .collect();
        let text = format!(
            "\"Format\",\"MoTeC CSV File\"\n\"Time\",\"gear\",\"rpm\"\n\"s\",\"\",\"rpm\"\n{rows}"
        );
        let file = parse_str(&text, "test.csv").unwrap();
        for channel in &file.channels {
            assert_eq!(channel.timecodes, vec![0.0, 10.0, 20.0, 30.0, 90_000.0]);
            assert_eq!(channel.values, vec![0.0, 2.0, 5.0, 6.0, 8.0]);
        }
    }

    #[test]
    fn numbers_that_are_not_finite_are_missing() {
        let text = concat!(
            "\"Format\",\"MoTeC CSV File\"\n",
            "\"Sample Rate\",\"inf\",\"Hz\"\n",
            "\"Time\",\"rpm\"\n",
            "\"s\",\"rpm\"\n",
            "\"0.000000\",\"inf\"\n",
            "\"0.010000\",\"NaN\"\n",
            "\"0.020000\",\"3\"\n",
        );
        let file = parse_str(text, "test.csv").unwrap();
        assert_eq!(file.sample_rate_hz, None);
        let rpm = file.channel("rpm").unwrap();
        assert_eq!(rpm.timecodes, vec![0.0, 10.0, 20.0]);
        assert!(rpm.values[0].is_nan() && rpm.values[1].is_nan(), "{rpm:?}");
        assert_eq!(rpm.values[2], 3.0);
    }

    #[test]
    fn metadata_preamble_row_count_does_not_matter() {
        // Only finding a "Time"-led row matters, not how many metadata
        // rows come before it or in what order — a future acr_export
        // version reordering/adding preamble rows shouldn't break this.
        let text = concat!(
            "\"Format\",\"MoTeC CSV File\"\n",
            "\"Venue\",\"AC Rally\"\n",
            "\"Extra Future Field\",\"some value\"\n",
            "\n",
            "\"Time\",\"gear\"\n",
            "\"s\",\"\"\n",
            "\"0.000000\",\"1\"\n",
        );
        let file = parse_str(text, "test.csv").unwrap();
        assert_eq!(file.venue, "AC Rally");
        assert_eq!(file.channels.len(), 1);
        assert_eq!(file.extra_metadata.len(), 1);
        assert_eq!(file.extra_metadata["Extra Future Field"], "some value");
    }

    #[test]
    fn real_names_with_commas_and_quotes_and_blank_cells_are_accepted() {
        let text = concat!(
            "\"Format\",\"MoTeC CSV File\"\n",
            "\"Venue\",\"Hafren, North\"\n",
            "\"Vehicle\",\"Fabia \"\"RS\"\" Rally2\"\n",
            "\"Time\",\"gear\",\"distance_traveled\"\n",
            "\"s\",\"\",\"m\"\n",
            "\"0.000000\",\"1\",\"\"\n",
            "\"0.010000\",\"1\",\"2.5\"\n",
        );
        let file = parse_str(text, "test.csv").unwrap();
        assert_eq!(file.venue, "Hafren, North");
        assert_eq!(file.vehicle, "Fabia \"RS\" Rally2");
        assert_eq!(file.channel("gear").unwrap().values.len(), 2);
        let distance = file.channel("distance_traveled").unwrap();
        assert_eq!(distance.timecodes, vec![10.0]);
        assert_eq!(distance.values, vec![2.5]);
    }
}
