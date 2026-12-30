//! Parser for `shtep` (the companion SimHub Telemetry Export Plugin
//! repo)'s TSV telemetry export format: a `{base}.tsv` data file plus a
//! `{base}.meta.json` sidecar, per `../shtep/SCHEMA.md` (v1.1).
//!
//! Unlike the other `sde-formats` crates, this format has no upstream
//! `TrackDataAnalysis` oracle to port — it's a bespoke schema this
//! project's own companion plugin writes, so `SCHEMA.md` itself is the
//! authoritative spec. No real plugin-exported fixture files exist yet
//! (the plugin is still being built) — the committed test fixture is
//! hand-authored directly from the spec, same role as the other crates'
//! synthetic fixtures.
//!
//! This crate is deliberately UI-free and dependency-light (per
//! `PROJECT_PLAN.md`'s modularity principles). Field names on
//! [`ShtepFile`]/[`ShtepChannel`] mirror the other format crates'
//! `LdFile`/`LdChannel`-shaped conventions so `sde-core` can wrap this
//! one consistently too.

mod error;
mod sidecar;

use std::fs;
use std::path::Path;

pub use error::ShtepError;
pub use sidecar::{Discontinuity, Rewind, Sidecar, SUPPORTED_SCHEMA_VERSION};

/// A single telemetry channel decoded from the `.tsv`'s data columns
/// (every column except `Time_s`, which instead becomes every channel's
/// shared `timecodes`).
#[derive(Debug, Clone, PartialEq)]
pub struct ShtepChannel {
    /// The `.tsv` header's exact column name, e.g. `"Speed_kmh"`.
    pub name: String,
    /// Derived from the header name (see [`channel_meta`]) — `SCHEMA.md`
    /// bakes units into the header itself rather than declaring them
    /// separately, unlike MoTeC/IBT.
    pub unit: String,
    pub dec_pts: i16,
    pub interpolate: bool,
    /// Sample timecodes in milliseconds — `Time_s * 1000`, shared
    /// (uniform) across every channel in a `shtep` file, same as IBT.
    /// Strictly increasing.
    pub timecodes: Vec<f64>,
    pub values: Vec<f64>,
}

/// A fully parsed `shtep` `.tsv` + `.meta.json` pair.
#[derive(Debug, Clone, PartialEq)]
pub struct ShtepFile {
    pub sim: String,
    pub session_type: String,
    pub context: String,
    pub car: String,
    pub driver: String,
    pub start_time_utc: String,
    pub end_time_utc: String,
    /// Channels in the `.tsv` header's column order (minus `Time_s`).
    pub channels: Vec<ShtepChannel>,
    /// Optional, human-readable summaries carried straight from the
    /// sidecar — see `SCHEMA.md`'s "Discontinuity handling"/"Rewind
    /// handling" sections. Not consumed by `sde-core` yet (see
    /// `docs/FORMATS.md`); exposed here so a caller can
    /// still read them.
    pub discontinuities: Vec<Discontinuity>,
    pub rewinds: Vec<Rewind>,
    pub file_name: String,
}

impl ShtepFile {
    /// Look up a channel by name (first match).
    #[must_use]
    pub fn channel(&self, name: &str) -> Option<&ShtepChannel> {
        self.channels.iter().find(|c| c.name == name)
    }
}

/// Parse a `shtep`-exported `.tsv` file from disk, along with its
/// matching `{base}.meta.json` sidecar (same directory, `.tsv` swapped
/// for `.meta.json` on the shared `{base}`).
///
/// # Errors
///
/// [`ShtepError::Io`] if either file can't be read;
/// [`ShtepError::MissingSidecar`] if the sidecar doesn't exist;
/// [`ShtepError::MalformedSidecar`]/[`ShtepError::UnsupportedSchemaVersion`]
/// if the sidecar isn't valid/understood; the remaining [`ShtepError`]
/// variants for a malformed `.tsv` body — see [`parse_str`].
pub fn parse(tsv_path: &Path) -> Result<ShtepFile, ShtepError> {
    let tsv_text = fs::read_to_string(tsv_path).map_err(|source| ShtepError::Io {
        path: tsv_path.to_path_buf(),
        source,
    })?;

    let sidecar_path = sidecar_path_for(tsv_path);
    let sidecar_text = match fs::read_to_string(&sidecar_path) {
        Ok(text) => text,
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => {
            return Err(ShtepError::MissingSidecar { path: sidecar_path });
        }
        Err(source) => {
            return Err(ShtepError::Io {
                path: sidecar_path,
                source,
            });
        }
    };

    let file_name = tsv_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();

    parse_str(&tsv_text, &sidecar_text, file_name)
}

/// The `{base}.meta.json` sidecar path for a given `{base}.tsv` path —
/// same directory, `.tsv` extension replaced with `.meta.json` on the
/// shared `{base}` stem (not just a `.with_extension("json")`, since the
/// sidecar suffix is two dotted segments, `.meta.json`, not one).
fn sidecar_path_for(tsv_path: &Path) -> std::path::PathBuf {
    let stem = tsv_path
        .file_stem()
        .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
    tsv_path.with_file_name(format!("{stem}.meta.json"))
}

/// Parse already-loaded `.tsv` text and `.meta.json` sidecar text — the
/// in-memory entry point [`parse`] delegates to after doing the file I/O,
/// and what tests exercise directly.
///
/// # Errors
///
/// See [`parse`]'s `# Errors` section — the same failure modes apply
/// here, minus [`ShtepError::Io`]/[`ShtepError::MissingSidecar`] (both
/// filesystem-specific).
pub fn parse_str(
    tsv_text: &str,
    sidecar_text: &str,
    file_name: impl Into<String>,
) -> Result<ShtepFile, ShtepError> {
    let file_name = file_name.into();
    let sidecar: Sidecar = serde_json::from_str(sidecar_text)?;
    if sidecar.schema_version > SUPPORTED_SCHEMA_VERSION {
        return Err(ShtepError::UnsupportedSchemaVersion {
            found: sidecar.schema_version,
            supported: SUPPORTED_SCHEMA_VERSION,
        });
    }

    let channels = parse_tsv(tsv_text, &file_name)?;

    Ok(ShtepFile {
        sim: sidecar.sim,
        session_type: sidecar.session_type,
        context: sidecar.context,
        car: sidecar.car,
        driver: sidecar.driver,
        start_time_utc: sidecar.start_time_utc,
        end_time_utc: sidecar.end_time_utc,
        channels,
        discontinuities: sidecar.discontinuities,
        rewinds: sidecar.rewinds,
        file_name,
    })
}

/// Parse the `.tsv` body: a header row (`Time_s` first, per `SCHEMA.md`),
/// then one tab-separated row per sample. Number parsing uses Rust's own
/// `f64::from_str`, which — like `SCHEMA.md`'s mandated
/// `CultureInfo.InvariantCulture` on the writer side — only ever accepts
/// a plain `.`-decimal ASCII format, so no locale handling is needed here
/// either.
///
/// An empty field (two adjacent tabs, or a trailing empty column) is *not*
/// a parse error — real SimHub captures leave a column blank for a whole
/// run when the active title doesn't expose that property (e.g. world-space
/// `CarPosX_raw` on a sim with no such API), and erroring on the very first
/// blank cell would refuse to load an otherwise-valid file over data the
/// column never had in the first place. Such a row is simply skipped for
/// that one channel — its `timecodes`/`values` end up shorter than
/// `Time_s`'s, same as any other per-channel gap — rather than assumed to
/// be `0`, which would fabricate a sample that was never recorded.
///
/// A row whose column count doesn't match the header, or whose `Time_s`
/// field doesn't parse (including an empty one — unlike every other
/// column, a missing timecode leaves nothing to key the row's other
/// values against), is dropped entirely rather than failing the whole
/// load. Both are buffered-write glitches seen in real captures around
/// pause/rewind events — a duplicated/shifted row, or two rows' `Time_s`
/// values glued together with the tab between them dropped — a handful of
/// rows out of tens of thousands, that shouldn't cost every other sample
/// in an otherwise good file. There's no way to tell which of a bad row's
/// fields are trustworthy, so nothing from it is salvaged.
///
/// Rows whose `Time_s` is not finite or breaks the time order are dropped in
/// the same way (see [`in_time_order`]), since lookups expect sorted times.
/// `SCHEMA.md` keeps `Time_s` increasing through pauses and rewinds.
fn parse_tsv(text: &str, file_name: &str) -> Result<Vec<ShtepChannel>, ShtepError> {
    let mut lines = text.lines();
    let header_line = lines.next().ok_or_else(|| ShtepError::EmptyFile {
        file_name: file_name.to_string(),
    })?;
    let headers: Vec<&str> = header_line.split('\t').collect();
    if headers.first() != Some(&"Time_s") {
        return Err(ShtepError::MissingTimeColumn {
            file_name: file_name.to_string(),
            found: headers.first().unwrap_or(&"").to_string(),
        });
    }

    // One (row, value) pair per non-empty cell; index 0 (`Time_s`) stays
    // empty and is skipped below, since it becomes every other channel's own
    // `timecodes` rather than a channel of its own.
    let mut columns: Vec<Vec<(usize, f64)>> = vec![Vec::new(); headers.len()];
    let mut times: Vec<f64> = Vec::new();

    for (row_idx, line) in lines.enumerate() {
        // 1-indexed, plus one for the header row already consumed above.
        let line_no = row_idx + 2;
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() != headers.len() {
            continue;
        }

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
            if field.is_empty() {
                continue;
            }
            let value: f64 = field.parse().map_err(|_| ShtepError::MalformedNumber {
                file_name: file_name.to_string(),
                line: line_no,
                column: headers[col_idx].to_string(),
                value: (*field).to_string(),
            })?;
            // `NaN` and `inf` parse: a missing reading, which keeps its
            // place so that channels stay aligned.
            let value = if value.is_finite() { value } else { f64::NAN };
            columns[col_idx].push((row, value));
        }
    }

    let keep = in_time_order(&times);
    let channels = headers
        .into_iter()
        .zip(columns)
        .skip(1) // Time_s itself becomes `timecodes`, not a channel.
        .map(|(name, pairs)| {
            let (unit, interpolate, dec_pts) = channel_meta(name);
            let (timecodes, values): (Vec<f64>, Vec<f64>) = pairs
                .into_iter()
                .filter(|&(row, _)| keep[row])
                .map(|(row, value)| (times[row], value))
                .unzip();
            ShtepChannel {
                name: name.to_string(),
                unit,
                dec_pts,
                interpolate,
                timecodes,
                values,
            }
        })
        .collect();

    Ok(channels)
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

/// `(unit, interpolate, dec_pts)` for a `.tsv` header name, derived from
/// `SCHEMA.md`'s canonical channel table — units live in the header name
/// itself (`_kmh`, `_pct`, `_deg`, `_mm`, `_m` suffixes) rather than a
/// separate declared field, unlike MoTeC/IBT, so this is a name-pattern
/// lookup instead of reading a unit field. `Paused`/`Discontinuity`/
/// `Gear`/`LapNumber` are discrete/state channels (held, not
/// interpolated) per the same reasoning `sde-motec`/`sde-ibt` use for
/// their own discrete channels; a channel outside the canonical table
/// (`SCHEMA.md` explicitly allows adding rows "as channels are needed")
/// falls back to a safe default: unitless, continuous, 2 decimal points.
fn channel_meta(name: &str) -> (String, bool, i16) {
    match name {
        "Paused" | "Discontinuity" | "Gear" | "LapNumber" => (String::new(), false, 0),
        "RPM" => ("rpm".to_string(), true, 0),
        _ if name.starts_with("TyreTemp") => ("\u{b0}C".to_string(), true, 1),
        _ if name.ends_with("_kmh") => ("km/h".to_string(), true, 2),
        _ if name.ends_with("_pct") => ("%".to_string(), true, 1),
        _ if name.ends_with("_deg") => ("deg".to_string(), true, 2),
        // Checked before `_m` below: `_mm` would otherwise also match the
        // shorter suffix and be mislabeled as meters.
        _ if name.ends_with("_mm") => ("mm".to_string(), true, 2),
        _ if name.ends_with("_m") => ("m".to_string(), true, 2),
        _ => (String::new(), true, 2),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_SIDECAR: &str = r#"{
        "schemaVersion": 1,
        "sim": "rbr",
        "sessionType": "stage",
        "context": "Maantie 1",
        "car": "Ford Escort MkII",
        "driver": "Annalise",
        "startTimeUtc": "2026-07-27T14:32:05Z",
        "endTimeUtc": "2026-07-27T14:32:05.020Z",
        "sampleRateHz": 100,
        "channels": ["Paused", "Discontinuity", "Speed_kmh", "RPM", "Gear"],
        "pluginVersion": "0.1.0"
    }"#;

    #[test]
    fn parses_channels_and_metadata() {
        let tsv = "Time_s\tPaused\tDiscontinuity\tSpeed_kmh\tRPM\tGear\n\
                   0.000\t0\t0\t0.0\t800.0\t1\n\
                   0.010\t0\t0\t12.5\t1200.0\t1\n";
        let file = parse_str(tsv, VALID_SIDECAR, "test.tsv").unwrap();

        assert_eq!(file.sim, "rbr");
        assert_eq!(file.session_type, "stage");
        assert_eq!(file.context, "Maantie 1");
        assert_eq!(file.channels.len(), 5);

        let speed = file.channel("Speed_kmh").unwrap();
        assert_eq!(speed.unit, "km/h");
        assert!(speed.interpolate);
        assert_eq!(speed.timecodes, vec![0.0, 10.0]); // Time_s * 1000
        assert_eq!(speed.values, vec![0.0, 12.5]);

        let gear = file.channel("Gear").unwrap();
        assert!(!gear.interpolate);
        assert_eq!(gear.values, vec![1.0, 1.0]);
    }

    #[test]
    fn missing_channel_column_is_absent_not_erroring() {
        // SCHEMA.md: "Missing/unavailable channel for a given sim: omit
        // the column entirely" — a .tsv with only some of the canonical
        // channels should parse fine, exposing only what's present.
        let tsv = "Time_s\tSpeed_kmh\n0.000\t0.0\n";
        let file = parse_str(tsv, VALID_SIDECAR, "test.tsv").unwrap();
        assert_eq!(file.channels.len(), 1);
        assert!(file.channel("RPM").is_none());
    }

    #[test]
    fn rejects_missing_time_s_column() {
        let tsv = "Speed_kmh\tRPM\n0.0\t800.0\n";
        let err = parse_str(tsv, VALID_SIDECAR, "test.tsv").unwrap_err();
        assert!(matches!(err, ShtepError::MissingTimeColumn { .. }));
    }

    #[test]
    fn a_row_with_the_wrong_column_count_is_dropped_not_a_load_failure() {
        // Real captures have a handful of these around pause/rewind
        // events (a buffered-write glitch duplicating or shifting one
        // row's fields) — losing that one sample beats refusing to load
        // an otherwise many-thousand-row file over it.
        let tsv = "Time_s\tSpeed_kmh\n0.000\t0.0\n0.010\t1.0\t2.0\n0.020\t3.0\n";
        let file = parse_str(tsv, VALID_SIDECAR, "test.tsv").unwrap();
        let speed = file.channel("Speed_kmh").unwrap();
        assert_eq!(speed.timecodes, vec![0.0, 20.0]);
        assert_eq!(speed.values, vec![0.0, 3.0]);
    }

    #[test]
    fn rejects_an_unparseable_number() {
        let tsv = "Time_s\tSpeed_kmh\n0.000\tnot-a-number\n";
        let err = parse_str(tsv, VALID_SIDECAR, "test.tsv").unwrap_err();
        assert!(matches!(err, ShtepError::MalformedNumber { .. }));
    }

    #[test]
    fn an_empty_field_is_a_skipped_sample_not_a_parse_error() {
        // Real SimHub captures leave a column blank for the entire run
        // when the active title doesn't expose that property (e.g.
        // world-space position on a sim with no such API) — that's not
        // malformed data, just a channel with fewer samples than others.
        let tsv = "Time_s\tSpeed_kmh\tCarPosX_raw\n\
                   0.000\t0.0\t\n\
                   0.010\t12.5\t\n";
        let file = parse_str(tsv, VALID_SIDECAR, "test.tsv").unwrap();

        let speed = file.channel("Speed_kmh").unwrap();
        assert_eq!(speed.timecodes, vec![0.0, 10.0]);
        assert_eq!(speed.values, vec![0.0, 12.5]);

        let pos = file.channel("CarPosX_raw").unwrap();
        assert!(pos.timecodes.is_empty());
        assert!(pos.values.is_empty());
    }

    #[test]
    fn a_field_blank_on_only_some_rows_keeps_the_rows_that_have_it() {
        let tsv = "Time_s\tLapDistance_m\n0.000\t\n0.010\t4.2\n0.020\t8.6\n";
        let file = parse_str(tsv, VALID_SIDECAR, "test.tsv").unwrap();
        let dist = file.channel("LapDistance_m").unwrap();
        assert_eq!(dist.timecodes, vec![10.0, 20.0]);
        assert_eq!(dist.values, vec![4.2, 8.6]);
    }

    #[test]
    fn a_row_with_an_unparseable_time_s_field_is_dropped_not_a_load_failure() {
        // A row can't be keyed to any timecode without one, but that's the
        // same "one glitched row shouldn't sink the file" reasoning as the
        // column-count case above — seen for real as two rows' `Time_s`
        // values glued together when a buffered write drops the tab
        // between them.
        let tsv = "Time_s\tSpeed_kmh\n\t0.0\n0.20.220\t1.0\n0.030\t2.0\n";
        let file = parse_str(tsv, VALID_SIDECAR, "test.tsv").unwrap();
        let speed = file.channel("Speed_kmh").unwrap();
        assert_eq!(speed.timecodes, vec![30.0]);
        assert_eq!(speed.values, vec![2.0]);
    }

    #[test]
    fn rows_out_of_time_order_are_dropped_from_every_channel_alike() {
        // A time that is not a number, a repeated row, one far ahead, which
        // must not take the rest of the file with it, and one that steps back.
        let tsv = "Time_s\tSpeed_kmh\tRPM\n\
                   0.00\t0\t10\n\
                   NaN\t1\t11\n\
                   0.01\t2\t12\n\
                   inf\t3\t13\n\
                   0.01\t2\t12\n\
                   900\t4\t14\n\
                   0.02\t5\t15\n\
                   0.03\t6\t16\n\
                   0.015\t7\t17\n\
                   5.00\t8\t18\n";
        let file = parse_str(tsv, VALID_SIDECAR, "test.tsv").unwrap();
        let speed = file.channel("Speed_kmh").unwrap();
        let rpm = file.channel("RPM").unwrap();
        assert_eq!(speed.timecodes, vec![0.0, 10.0, 20.0, 30.0, 5000.0]);
        assert_eq!(rpm.timecodes, speed.timecodes);
        assert_eq!(speed.values, vec![0.0, 2.0, 5.0, 6.0, 8.0]);
        assert_eq!(rpm.values, vec![10.0, 12.0, 15.0, 16.0, 18.0]);
    }

    #[test]
    fn a_value_that_is_not_finite_keeps_its_place_as_missing() {
        let tsv = "Time_s\tSpeed_kmh\n0.00\tinf\n0.01\tNaN\n0.02\t3\n";
        let file = parse_str(tsv, VALID_SIDECAR, "test.tsv").unwrap();
        let speed = file.channel("Speed_kmh").unwrap();
        assert_eq!(speed.timecodes, vec![0.0, 10.0, 20.0]);
        assert!(
            speed.values[0].is_nan() && speed.values[1].is_nan(),
            "{speed:?}"
        );
        assert_eq!(speed.values[2], 3.0);
    }

    #[test]
    fn rejects_a_newer_schema_version_than_this_parser_understands() {
        let sidecar = VALID_SIDECAR.replace("\"schemaVersion\": 1", "\"schemaVersion\": 99");
        let tsv = "Time_s\n0.000\n";
        let err = parse_str(tsv, &sidecar, "test.tsv").unwrap_err();
        match err {
            ShtepError::UnsupportedSchemaVersion { found, supported } => {
                assert_eq!(found, 99);
                assert_eq!(supported, SUPPORTED_SCHEMA_VERSION);
            }
            other => panic!("expected UnsupportedSchemaVersion, got {other:?}"),
        }
    }

    #[test]
    fn tolerates_unknown_sidecar_fields_and_missing_optional_ones() {
        // Backward-compat policy: absent optional fields and unrecognized
        // extra fields are both fine, not errors.
        let sidecar = r#"{
            "schemaVersion": 1,
            "somethingFutureVersionsAdd": "ignored",
            "channels": []
        }"#;
        let tsv = "Time_s\n0.000\n";
        let file = parse_str(tsv, sidecar, "test.tsv").unwrap();
        assert_eq!(file.sim, "");
        assert!(file.discontinuities.is_empty());
    }

    #[test]
    fn rejects_malformed_sidecar_json() {
        let tsv = "Time_s\n0.000\n";
        let err = parse_str(tsv, "not json", "test.tsv").unwrap_err();
        assert!(matches!(err, ShtepError::MalformedSidecar(_)));
    }

    #[test]
    fn sidecar_path_swaps_tsv_for_meta_json_on_the_shared_stem() {
        let path = Path::new("/data/rbr_maantie1_20260727_143205.tsv");
        assert_eq!(
            sidecar_path_for(path),
            Path::new("/data/rbr_maantie1_20260727_143205.meta.json")
        );
    }
}
