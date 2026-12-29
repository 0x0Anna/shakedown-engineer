//! Time and id generation, behind a trait so tests are deterministic.

use std::collections::hash_map::RandomState;
use std::fmt;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// A UTC time to the second, written to files as `2026-12-29T10:15:00Z`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Timestamp(i64);

const DAY: i64 = 86_400;
/// 0001-01-01 and 9999-12-31T23:59:59, the range the text form can hold.
const MIN_SECS: i64 = -62_135_596_800;
const MAX_SECS: i64 = 253_402_300_799;

impl Timestamp {
    /// From Unix seconds, clamped to the years 1..=9999.
    #[must_use]
    pub fn from_unix(secs: i64) -> Self {
        Self(secs.clamp(MIN_SECS, MAX_SECS))
    }

    #[must_use]
    pub fn unix(self) -> i64 {
        self.0
    }

    /// `2026-12-29`.
    #[must_use]
    pub fn date(self) -> String {
        let (y, m, d) = civil_from_days(self.0.div_euclid(DAY));
        format!("{y:04}-{m:02}-{d:02}")
    }

    /// Parse the exact form [`fmt::Display`] writes.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let b = text.as_bytes();
        if b.len() != 20 {
            return None;
        }
        for (i, sep) in [
            (4, b'-'),
            (7, b'-'),
            (10, b'T'),
            (13, b':'),
            (16, b':'),
            (19, b'Z'),
        ] {
            if b[i] != sep {
                return None;
            }
        }
        let num = |from: usize, to: usize| -> Option<i64> {
            b[from..to].iter().try_fold(0_i64, |n, c| {
                c.is_ascii_digit().then(|| n * 10 + i64::from(c - b'0'))
            })
        };
        let (y, m, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
        let (h, min, s) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
        if y < 1 || h > 23 || min > 59 || s > 59 {
            return None;
        }
        let days = days_from_civil(y, m, d);
        // Rejects month 13, 31 April and so on.
        if civil_from_days(days) != (y, m, d) {
            return None;
        }
        Some(Self(days * DAY + h * 3600 + min * 60 + s))
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let t = self.0.rem_euclid(DAY);
        write!(
            f,
            "{}T{:02}:{:02}:{:02}Z",
            self.date(),
            t / 3600,
            t / 60 % 60,
            t % 60
        )
    }
}

impl From<Timestamp> for String {
    fn from(t: Timestamp) -> Self {
        t.to_string()
    }
}

impl TryFrom<String> for Timestamp {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        Self::parse(&s).ok_or_else(|| format!("not a UTC time like 2026-01-31T12:00:00Z: {s:?}"))
    }
}

/// Gregorian date for a day number relative to 1970-01-01, and back
/// (Howard Hinnant's published `chrono` algorithms).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// What a new id is for. Decides its prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdKind {
    Project,
    Revision,
    Run,
}

impl IdKind {
    /// Every id starts with its kind. This also keeps an id from ever being
    /// a reserved Windows device name.
    #[must_use]
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Project => "prj-",
            Self::Revision => "rev-",
            Self::Run => "run-",
        }
    }
}

/// Where the workbook gets the time and fresh ids from.
pub trait Host {
    fn now(&self) -> Timestamp;
    /// The part of an id after its prefix: 1 to 40 of `a-z`, `0-9`. Must not
    /// repeat.
    fn unique(&self, kind: IdKind) -> String;
}

/// The real clock, and 64-bit random ids.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemHost;

impl Host for SystemHost {
    fn now(&self) -> Timestamp {
        let secs = match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(d) => i64::try_from(d.as_secs()).unwrap_or(i64::MAX),
            Err(_) => 0,
        };
        Timestamp::from_unix(secs)
    }

    fn unique(&self, _kind: IdKind) -> String {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        // `RandomState` is seeded from the OS, which saves a `rand`
        // dependency. The time and counter only add to it.
        let mut h = RandomState::new().build_hasher();
        h.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
        if let Ok(d) = SystemTime::now().duration_since(UNIX_EPOCH) {
            h.write_u128(d.as_nanos());
        }
        format!("{:016x}", h.finish())
    }
}

/// Deterministic host for tests: ids count up, and every look at the clock
/// moves it one minute on.
#[derive(Debug)]
pub struct SequenceHost {
    time: AtomicU64,
    id: AtomicU64,
}

impl SequenceHost {
    #[must_use]
    pub fn new(start_unix: u32) -> Self {
        Self {
            time: AtomicU64::new(u64::from(start_unix)),
            id: AtomicU64::new(1),
        }
    }
}

impl Host for SequenceHost {
    fn now(&self) -> Timestamp {
        let t = self.time.fetch_add(60, Ordering::Relaxed);
        Timestamp::from_unix(i64::try_from(t).unwrap_or(i64::MAX))
    }

    fn unique(&self, _kind: IdKind) -> String {
        format!("{:04}", self.id.fetch_add(1, Ordering::Relaxed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_round_trip_as_text() {
        for (secs, text) in [
            (0, "1970-01-01T00:00:00Z"),
            (951_782_400, "2000-02-29T00:00:00Z"),
            (-1, "1969-12-31T23:59:59Z"),
            (i64::MIN, "0001-01-01T00:00:00Z"),
            (i64::MAX, "9999-12-31T23:59:59Z"),
        ] {
            let t = Timestamp::from_unix(secs);
            assert_eq!(t.to_string(), text);
            assert_eq!(Timestamp::parse(text), Some(t));
        }
    }

    #[test]
    fn bad_times_are_refused() {
        for text in [
            "",
            "2026-13-01T00:00:00Z",
            "2026-02-30T00:00:00Z",
            "2026-01-01T24:00:00Z",
            "2026-01-01 00:00:00Z",
            "2026-01-01T00:00:é0Z",
            "+026-01-01T00:00:00Z",
        ] {
            assert_eq!(Timestamp::parse(text), None, "{text}");
        }
    }

    #[test]
    fn system_ids_do_not_repeat() {
        let ids: std::collections::HashSet<_> =
            (0..1000).map(|_| SystemHost.unique(IdKind::Run)).collect();
        assert_eq!(ids.len(), 1000);
    }
}
