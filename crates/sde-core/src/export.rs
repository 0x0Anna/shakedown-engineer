//! Writing selected channels to CSV on one timebase.

use std::fmt;
use std::io::{self, Write};

use crate::{Channel, Session};

/// Most rows one export will write, about 8 hours at 333 Hz.
const MAX_ROWS: f64 = 10_000_000.0;

/// Which moments become rows.
#[derive(Debug, Clone, PartialEq)]
pub enum Timebase {
    /// Evenly spaced, this many milliseconds apart, from the range start.
    Every(f64),
    /// The sample times of this channel, so its values are written unaltered.
    Channel(String),
}

/// What to export.
#[derive(Debug, Clone, PartialEq)]
pub struct CsvExport<'a> {
    /// Channel names, in column order.
    pub channels: &'a [String],
    /// `(start_ms, end_ms)` timecodes, inclusive.
    pub range: (f64, f64),
    pub timebase: Timebase,
    /// Write `Time` from the start of the range instead of the recording.
    pub time_from_range_start: bool,
}

#[derive(Debug)]
pub enum ExportError {
    UnknownChannel(String),
    /// The range is empty, reversed or not finite.
    BadRange,
    /// The step is not positive, or gives more than 10 million rows.
    BadStep,
    Io(io::Error),
}

impl fmt::Display for ExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownChannel(name) => write!(f, "unknown channel: {name}"),
            Self::BadRange => write!(f, "the export range is empty or invalid"),
            Self::BadStep => write!(f, "the export step is invalid or too small for the range"),
            Self::Io(e) => write!(f, "could not write the CSV: {e}"),
        }
    }
}

impl std::error::Error for ExportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for ExportError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Write `export` from `session` to `out`, returning the number of data rows.
///
/// One header row, `Time [s]` then `name [unit]` per channel, followed by
/// plain decimal values. A cell is empty where the channel has no data at that
/// time; discrete channels hold their last value and others are interpolated.
/// Pass a `BufWriter` when writing to a file.
///
/// # Errors
///
/// [`ExportError`]; nothing is written unless the request is valid.
pub fn write_csv(
    session: &Session,
    export: &CsvExport<'_>,
    out: &mut impl Write,
) -> Result<usize, ExportError> {
    let find = |name: &String| {
        session
            .channels
            .get(name)
            .ok_or_else(|| ExportError::UnknownChannel(name.clone()))
    };
    let columns: Vec<&Channel> = export.channels.iter().map(find).collect::<Result<_, _>>()?;
    let (start, end) = export.range;
    if !(start.is_finite() && end.is_finite() && start <= end) {
        return Err(ExportError::BadRange);
    }
    let times: Vec<f64> = match &export.timebase {
        Timebase::Every(step) => {
            let rows = (end - start) / step;
            if !(*step > 0.0 && rows <= MAX_ROWS) {
                return Err(ExportError::BadStep);
            }
            // Checked just above: at most ten million.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let last = (rows + 1e-9).floor() as u32;
            (0..=last).map(|i| start + f64::from(i) * step).collect()
        }
        Timebase::Channel(name) => find(name)?
            .timecodes
            .iter()
            .copied()
            .filter(|t| (start..=end).contains(t))
            .collect(),
    };

    write!(out, "Time [s]")?;
    for c in &columns {
        let label = if c.units.is_empty() {
            c.name.clone()
        } else {
            format!("{} [{}]", c.name, c.units)
        };
        write!(out, ",{}", quote(&label))?;
    }
    writeln!(out)?;
    let origin = if export.time_from_range_start {
        start
    } else {
        0.0
    };
    for &t in &times {
        write!(out, "{:.6}", (t - origin) / 1000.0)?;
        for c in &columns {
            match c.value_at(t) {
                // Rounded to hide interpolation noise, trailing zeros trimmed.
                Some(v) => write!(out, ",{}", (v * 1e6).round() / 1e6)?,
                None => write!(out, ",")?,
            }
        }
        writeln!(out)?;
    }
    Ok(times.len())
}

/// Quote a CSV field if it needs it (RFC 4180).
fn quote(field: &str) -> String {
    if field.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{channel, session};

    fn sample() -> Session {
        let mut gear = channel("gear", "", &[0.0, 1000.0], &[1.0, 2.0]);
        gear.interpolate = false;
        session(vec![
            channel(
                "speed, true",
                "km/h",
                &[0.0, 1000.0, 2000.0],
                &[0.0, 10.0, 30.0],
            ),
            gear,
        ])
    }

    fn run(export: &CsvExport<'_>) -> Result<String, ExportError> {
        let mut out = Vec::new();
        write_csv(&sample(), export, &mut out)?;
        Ok(String::from_utf8(out).unwrap())
    }

    #[test]
    fn resamples_onto_an_even_timebase() {
        let channels = ["speed, true".to_string(), "gear".to_string()];
        let mut export = CsvExport {
            channels: &channels,
            range: (500.0, 1500.0),
            timebase: Timebase::Every(500.0),
            time_from_range_start: true,
        };
        assert_eq!(
            run(&export).unwrap(),
            "Time [s],\"speed, true [km/h]\",gear\n\
             0.000000,5,1\n0.500000,10,2\n1.000000,20,\n"
        );
        export.timebase = Timebase::Channel("gear".into());
        export.time_from_range_start = false;
        assert!(run(&export).unwrap().ends_with("\n1.000000,10,2\n"));
    }

    #[test]
    fn invalid_requests_are_errors() {
        let good = ["gear".to_string()];
        let bad = ["nope".to_string()];
        let make = |channels, range, step| CsvExport {
            channels,
            range,
            timebase: Timebase::Every(step),
            time_from_range_start: false,
        };
        let err = |e: CsvExport<'_>| run(&e).unwrap_err();
        assert!(matches!(
            err(make(&bad, (0.0, 1.0), 1.0)),
            ExportError::UnknownChannel(_)
        ));
        assert!(matches!(
            err(make(&good, (1.0, 0.0), 1.0)),
            ExportError::BadRange
        ));
        assert!(matches!(
            err(make(&good, (0.0, f64::NAN), 1.0)),
            ExportError::BadRange
        ));
        for step in [0.0, -1.0, f64::NAN, 1e-9] {
            assert!(matches!(
                err(make(&good, (0.0, 1000.0), step)),
                ExportError::BadStep
            ));
        }
    }
}
