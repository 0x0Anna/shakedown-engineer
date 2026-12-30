//! Parser for Assetto Corsa Rally's `CarSetupsDataSaveSlot.sav` — the game's
//! own store of saved car setups (`%LOCALAPPDATA%\acr\Saved\SaveGames\`).
//!
//! The file is an Unreal `GVAS` save, but it carries no tagged properties:
//! after the standard header and an empty property list (`"None"`), the game
//! writes a custom binary payload. The layout below was worked out from a
//! real game 0.7 file (4 cars, 8 setups, parsed to the last byte) and is
//! *not* documented by the game, so every field whose meaning is a guess is
//! skipped rather than exposed.
//!
//! ```text
//! GVAS header .. class "/Script/dmengine.SaveGameSlot" .. "None" .. opaque
//! FString  "CarSetupsSaveGameData"
//! u32      number of bytes after this field, u32 opaque (1)
//! u32      car count, then per car:
//!   FString  car id (e.g. "SkodaFabiaRSRally2")
//!   u32      setup count, then per setup:
//!     FText name: u32 flags, u8 0xff (no history), u32 1, FString
//!     FString author (often empty)
//!     i64     .NET DateTime ticks (UTC) of the save
//!     FString game version, FString car id, FString stage id
//!     u32     has-surface flag, then FString surface when 1 ("Gravel"/"Tarmac")
//!     8 bytes opaque (zero)
//!     u32     entry count, then per entry: FString key, FString value
//! ```
//!
//! Every entry value is stored as text: numbers as `"0.500000"`, parts as
//! `"(Pads:Type00_Soft)"`. Keys are dotted paths (`Brakes.FrontLeft.Disc`).
//! The parser leaves both untouched; interpreting them is the job of the
//! `sde-setup` adapter.
//!
//! [`rewrite_setup`] is the way back: it splices new values, or a changed copy
//! of a setup, into the bytes and leaves every other byte as it was.

use std::fs;
use std::ops::Range;
use std::path::Path;

use crate::AcrError;

/// The FString that introduces the payload. The bytes between the GVAS
/// header and this string are opaque (a hash, a GUID and some counters), so
/// the parser locates the payload by it instead of by a fixed offset.
const PAYLOAD_TYPE: &str = "CarSetupsSaveGameData";

/// Seconds between 0001-01-01 (the .NET tick epoch) and 1970-01-01.
const UNIX_EPOCH_SECS_SINCE_YEAR_1: i64 = 62_135_596_800;

/// One saved setup: its identity plus the raw key/value pairs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedSetup {
    /// The name the player gave it (`"Gravel Short"`). The game truncates
    /// names, so `"Greece Bumpy Te"` is not a typo in this parser.
    pub name: String,
    /// Player name stored with the setup. Empty for older saves.
    pub author: String,
    /// Time of the save as .NET `DateTime` ticks (100 ns units since
    /// 0001-01-01 UTC), exactly as stored.
    pub saved_ticks: i64,
    /// Game build that wrote it (`"0.6.0.100866"`).
    pub game_version: String,
    /// Car id (`"SkodaFabiaRSRally2"`).
    pub car_id: String,
    /// Stage id the setup was saved for (`"GreeceS4Loutraki"`).
    pub stage: String,
    /// Surface the setup was tagged with (`"Gravel"`, `"Tarmac"`), when set.
    pub surface: Option<String>,
    /// `(dotted key, text value)` in file order.
    pub entries: Vec<(String, String)>,
}

impl SavedSetup {
    /// Seconds since the Unix epoch for [`Self::saved_ticks`].
    #[must_use]
    pub fn saved_unix_secs(&self) -> i64 {
        self.saved_ticks / 10_000_000 - UNIX_EPOCH_SECS_SINCE_YEAR_1
    }

    /// Value for a dotted key, first match.
    #[must_use]
    pub fn value(&self, key: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

/// All setups saved for one car.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CarSetups {
    pub car_id: String,
    pub setups: Vec<SavedSetup>,
}

/// A parsed `CarSetupsDataSaveSlot.sav`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CarSetupsSave {
    pub cars: Vec<CarSetups>,
}

impl CarSetupsSave {
    /// Every setup across every car, in file order.
    pub fn setups(&self) -> impl Iterator<Item = &SavedSetup> {
        self.cars.iter().flat_map(|c| c.setups.iter())
    }

    /// First setup with this name (names are not unique across cars, so
    /// pass `car_id` to disambiguate).
    #[must_use]
    pub fn find(&self, name: &str, car_id: Option<&str>) -> Option<&SavedSetup> {
        self.cars
            .iter()
            .filter(|c| car_id.is_none_or(|id| c.car_id.eq_ignore_ascii_case(id)))
            .flat_map(|c| c.setups.iter())
            .find(|s| s.name.eq_ignore_ascii_case(name))
    }
}

/// Read and parse a `CarSetupsDataSaveSlot.sav`.
///
/// # Errors
///
/// [`AcrError::Io`] if the file can't be read, [`AcrError::NotSetupSave`] if
/// it isn't a GVAS file holding car setups, and [`AcrError::TruncatedSave`]
/// if the payload ends early or disagrees with its own counts.
pub fn parse_car_setups(path: &Path) -> Result<CarSetupsSave, AcrError> {
    let bytes = fs::read(path).map_err(|source| AcrError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let file_name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    parse_car_setups_bytes(&bytes, &file_name)
}

/// Parse the bytes of a `CarSetupsDataSaveSlot.sav`. `file_name` is only
/// used in error messages.
///
/// # Errors
///
/// See [`parse_car_setups`].
pub fn parse_car_setups_bytes(bytes: &[u8], file_name: &str) -> Result<CarSetupsSave, AcrError> {
    let located = locate(bytes, file_name)?;
    Ok(CarSetupsSave {
        cars: located
            .cars
            .into_iter()
            .map(|car| CarSetups {
                car_id: car.car_id,
                setups: car.setups.into_iter().map(|s| s.setup).collect(),
            })
            .collect(),
    })
}

/// A parsed save with the byte positions [`rewrite_setup`] needs.
struct Located {
    /// Of the field that holds the number of bytes after it.
    size_at: usize,
    cars: Vec<LocatedCar>,
    /// Just past the last setup.
    end: usize,
}

struct LocatedCar {
    car_id: String,
    setup_count_at: usize,
    setups: Vec<LocatedSetup>,
}

struct LocatedSetup {
    setup: SavedSetup,
    span: Range<usize>,
    /// These include the length prefix of the string.
    name: Range<usize>,
    values: Vec<Range<usize>>,
    ticks_at: usize,
}

fn locate(bytes: &[u8], file_name: &str) -> Result<Located, AcrError> {
    let not_a_save = || AcrError::NotSetupSave {
        file_name: file_name.to_string(),
    };
    if !bytes.starts_with(b"GVAS") {
        return Err(not_a_save());
    }
    let needle = fstring_bytes(PAYLOAD_TYPE);
    let start = find(bytes, &needle).ok_or_else(not_a_save)?;

    let size_at = start + needle.len();
    let mut r = Reader {
        bytes,
        pos: size_at,
        file_name,
    };
    r.skip(8)?; // the size and an opaque u32
    let car_count = r.count(4)?;
    let mut cars = Vec::with_capacity(car_count);
    for _ in 0..car_count {
        let car_id = r.fstring()?;
        let setup_count_at = r.pos;
        let setup_count = r.count(1)?;
        let mut setups = Vec::with_capacity(setup_count);
        for _ in 0..setup_count {
            setups.push(read_setup(&mut r)?);
        }
        cars.push(LocatedCar {
            car_id,
            setup_count_at,
            setups,
        });
    }
    Ok(Located {
        size_at,
        cars,
        end: r.pos,
    })
}

fn read_setup(r: &mut Reader<'_>) -> Result<LocatedSetup, AcrError> {
    let start = r.pos;
    r.skip(4 + 1 + 4)?; // the head of the name's FText
    let name_at = r.pos;
    let name = r.fstring()?;
    let name_span = name_at..r.pos;
    let author = r.fstring()?;
    let ticks_at = r.pos;
    let saved_ticks = r.i64()?;
    let game_version = r.fstring()?;
    let car_id = r.fstring()?;
    let stage = r.fstring()?;
    let surface = if r.u32()? == 0 {
        None
    } else {
        Some(r.fstring()?)
    };
    r.skip(8)?;
    let entry_count = r.count(8)?;
    let mut entries = Vec::with_capacity(entry_count);
    let mut values = Vec::with_capacity(entry_count);
    for _ in 0..entry_count {
        let key = r.fstring()?;
        let value_at = r.pos;
        entries.push((key, r.fstring()?));
        values.push(value_at..r.pos);
    }
    Ok(LocatedSetup {
        setup: SavedSetup {
            name,
            author,
            saved_ticks,
            game_version,
            car_id,
            stage,
            surface,
            entries,
        },
        span: start..r.pos,
        name: name_span,
        values,
        ticks_at,
    })
}

/// .NET `DateTime` ticks for a time in seconds since the Unix epoch.
#[must_use]
pub const fn ticks_from_unix_secs(secs: i64) -> i64 {
    (secs + UNIX_EPOCH_SECS_SINCE_YEAR_1) * 10_000_000
}

/// The bytes of a save with `values` (dotted key, text value) changed in the
/// setup equal to `original`, or, with `new_name`, in a copy of it added
/// after the car's other setups. `saved_ticks` becomes the time of the save.
///
/// Every byte that does not belong to the change stays as it was. The result
/// is parsed again and compared before it is returned.
///
/// # Errors
///
/// The errors of [`parse_car_setups`], and [`AcrError::CannotRewrite`] if the
/// setup or a key is not there, the name is taken, or the file has anything
/// in it that this parser does not account for.
pub fn rewrite_setup(
    bytes: &[u8],
    file_name: &str,
    original: &SavedSetup,
    values: &[(String, String)],
    new_name: Option<&str>,
    saved_ticks: i64,
) -> Result<Vec<u8>, AcrError> {
    let refuse = |reason: String| AcrError::CannotRewrite {
        file_name: file_name.to_string(),
        reason,
    };
    let unknown_layout =
        || refuse("this game version stores something here that is not understood".to_string());

    let located = locate(bytes, file_name)?;
    let after_size = located.size_at + 4;
    let size = u32::from_le_bytes([
        bytes[located.size_at],
        bytes[located.size_at + 1],
        bytes[located.size_at + 2],
        bytes[located.size_at + 3],
    ]);
    if located.end != bytes.len() || size as usize != bytes.len() - after_size {
        return Err(unknown_layout());
    }
    let (car_index, setup_index) = located
        .cars
        .iter()
        .enumerate()
        .find_map(|(c, car)| Some((c, car.setups.iter().position(|s| s.setup == *original)?)))
        .ok_or_else(|| refuse(format!("the setup {:?} is no longer in it", original.name)))?;
    let car = &located.cars[car_index];
    let source = &car.setups[setup_index];
    if let Some(name) = new_name {
        let taken = |s: &LocatedSetup| s.setup.name.to_lowercase() == name.to_lowercase();
        if car.setups.iter().any(taken) {
            return Err(refuse(format!("this car already has a setup {name:?}")));
        }
    }

    // What the changed setup must read back as.
    let mut wanted = source.setup.clone();
    wanted.saved_ticks = saved_ticks;
    let mut splices: Vec<(Range<usize>, Vec<u8>)> = Vec::new();
    if let Some(name) = new_name {
        wanted.name = name.to_string();
        splices.push((source.name.clone(), encode_fstring(name)));
    }
    splices.push((
        source.ticks_at..source.ticks_at + 8,
        saved_ticks.to_le_bytes().to_vec(),
    ));
    for (key, value) in values {
        let mut found = wanted.entries.iter_mut().enumerate();
        let Some((i, entry)) = found.find(|(_, (k, _))| k == key) else {
            return Err(refuse(format!("the setup has no value {key:?}")));
        };
        entry.1.clone_from(value);
        splices.retain(|(span, _)| *span != source.values[i]);
        splices.push((source.values[i].clone(), encode_fstring(value)));
    }
    splices.sort_by_key(|(span, _)| span.start);

    let mut record = Vec::with_capacity(source.span.len() + 64);
    let mut at = source.span.start;
    for (span, new) in &splices {
        record.extend_from_slice(&bytes[at..span.start]);
        record.extend_from_slice(new);
        at = span.end;
    }
    record.extend_from_slice(&bytes[at..source.span.end]);

    let replaced = if new_name.is_some() {
        let end = car.setups.last().map_or(source.span.end, |s| s.span.end);
        end..end
    } else {
        source.span.clone()
    };
    let mut out = Vec::with_capacity(bytes.len() + record.len());
    out.extend_from_slice(&bytes[..replaced.start]);
    out.extend_from_slice(&record);
    out.extend_from_slice(&bytes[replaced.end..]);
    if new_name.is_some() {
        let count = u32::try_from(car.setups.len() + 1).map_err(|_| unknown_layout())?;
        out[car.setup_count_at..car.setup_count_at + 4].copy_from_slice(&count.to_le_bytes());
    }
    let size = u32::try_from(out.len() - after_size).map_err(|_| unknown_layout())?;
    out[located.size_at..after_size].copy_from_slice(&size.to_le_bytes());

    let mut expected = parse_car_setups_bytes(bytes, file_name)?;
    let setups = &mut expected.cars[car_index].setups;
    if new_name.is_some() {
        setups.push(wanted);
    } else {
        setups[setup_index] = wanted;
    }
    if parse_car_setups_bytes(&out, file_name)? != expected {
        return Err(refuse("the result did not read back as intended".into()));
    }
    Ok(out)
}

/// A string as the game writes it: nothing but a zero length when empty, one
/// byte per character when it is ASCII, else UTF-16 with a negative length.
fn encode_fstring(s: &str) -> Vec<u8> {
    if s.is_empty() {
        return 0_i32.to_le_bytes().to_vec();
    }
    if s.is_ascii() {
        return fstring_bytes(s);
    }
    let units: Vec<u16> = s.encode_utf16().chain([0]).collect();
    let len = i32::try_from(units.len()).unwrap_or(i32::MAX);
    let mut out = (-len).to_le_bytes().to_vec();
    out.extend(units.iter().flat_map(|u| u.to_le_bytes()));
    out
}

/// An Unreal `FString` as it appears on disk: `i32` length (including the
/// NUL) followed by Latin-1 bytes.
fn fstring_bytes(s: &str) -> Vec<u8> {
    let len = i32::try_from(s.len() + 1).unwrap_or(i32::MAX);
    let mut out = len.to_le_bytes().to_vec();
    out.extend_from_slice(s.as_bytes());
    out.push(0);
    out
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
    file_name: &'a str,
}

impl Reader<'_> {
    fn truncated(&self) -> AcrError {
        AcrError::TruncatedSave {
            file_name: self.file_name.to_string(),
            offset: self.pos,
        }
    }

    fn take(&mut self, n: usize) -> Result<&[u8], AcrError> {
        let end = self.pos.checked_add(n).ok_or_else(|| self.truncated())?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or_else(|| self.truncated())?;
        self.pos = end;
        Ok(slice)
    }

    fn skip(&mut self, n: usize) -> Result<(), AcrError> {
        self.take(n).map(|_| ())
    }

    fn u32(&mut self) -> Result<u32, AcrError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn i64(&mut self) -> Result<i64, AcrError> {
        let b = self.take(8)?;
        Ok(i64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    /// A count of items that each occupy at least `min_item_bytes`. Rejects
    /// counts the remaining bytes could not possibly hold, so a corrupt
    /// count cannot trigger a huge allocation.
    fn count(&mut self, min_item_bytes: usize) -> Result<usize, AcrError> {
        let n = self.u32()? as usize;
        let remaining = self.bytes.len().saturating_sub(self.pos);
        if n.saturating_mul(min_item_bytes) > remaining {
            return Err(self.truncated());
        }
        Ok(n)
    }

    fn fstring(&mut self) -> Result<String, AcrError> {
        let b = self.take(4)?;
        let len = i32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        if len == 0 {
            return Ok(String::new());
        }
        if len > 0 {
            let raw = self.take(len as usize)?;
            let text = raw.strip_suffix(&[0]).unwrap_or(raw);
            return Ok(text.iter().map(|&c| char::from(c)).collect());
        }
        let units = len.unsigned_abs() as usize;
        let raw = self.take(units.checked_mul(2).ok_or_else(|| self.truncated())?)?;
        let utf16: Vec<u16> = (0..units)
            .map(|i| u16::from_le_bytes([raw[2 * i], raw[2 * i + 1]]))
            .collect();
        let text = utf16.strip_suffix(&[0]).unwrap_or(&utf16);
        Ok(String::from_utf16_lossy(text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fstring(s: &str) -> Vec<u8> {
        fstring_bytes(s)
    }

    /// A minimal file with the same shape as a real one: a GVAS prefix with
    /// opaque filler, then the payload.
    fn build(cars: &[(&str, Vec<SavedSetup>)]) -> Vec<u8> {
        let mut out = b"GVAS".to_vec();
        out.extend_from_slice(&[0xAA; 37]); // stand-in for header + opaque bytes
        out.extend(fstring(PAYLOAD_TYPE));
        let size_at = out.len();
        out.extend([0; 4]);
        out.extend(1_u32.to_le_bytes());
        out.extend((cars.len() as u32).to_le_bytes());
        for (car, setups) in cars {
            out.extend(fstring(car));
            out.extend((setups.len() as u32).to_le_bytes());
            for s in setups {
                out.extend(2_u32.to_le_bytes());
                out.push(0xff);
                out.extend(1_u32.to_le_bytes());
                out.extend(fstring(&s.name));
                out.extend(if s.author.is_empty() {
                    0_i32.to_le_bytes().to_vec()
                } else {
                    fstring(&s.author)
                });
                out.extend(s.saved_ticks.to_le_bytes());
                out.extend(fstring(&s.game_version));
                out.extend(fstring(&s.car_id));
                out.extend(fstring(&s.stage));
                match &s.surface {
                    Some(surface) => {
                        out.extend(1_u32.to_le_bytes());
                        out.extend(fstring(surface));
                    }
                    None => out.extend(0_u32.to_le_bytes()),
                }
                out.extend([0; 8]);
                out.extend((s.entries.len() as u32).to_le_bytes());
                for (k, v) in &s.entries {
                    out.extend(fstring(k));
                    out.extend(fstring(v));
                }
            }
        }
        let size = (out.len() - size_at - 4) as u32;
        out[size_at..size_at + 4].copy_from_slice(&size.to_le_bytes());
        out
    }

    fn setup(name: &str, surface: Option<&str>) -> SavedSetup {
        SavedSetup {
            name: name.to_string(),
            author: "Driver".to_string(),
            saved_ticks: 639_000_000_000_000_000,
            game_version: "0.6.0.100866".to_string(),
            car_id: "SkodaFabiaRSRally2".to_string(),
            stage: "SwedenS1VargasenFullForward".to_string(),
            surface: surface.map(ToString::to_string),
            entries: vec![
                (
                    "Brakes.BrakesMain.FrontBias".to_string(),
                    "0.500000".to_string(),
                ),
                (
                    "Brakes.FrontLeft.PadCompound".to_string(),
                    "(Pads:Type00_Soft)".to_string(),
                ),
            ],
        }
    }

    #[test]
    fn round_trips_cars_setups_and_entries() {
        let a = setup("Gravel A", Some("Gravel"));
        let mut b = setup("Dry B", None);
        b.author.clear();
        let bytes = build(&[("SkodaFabiaRSRally2", vec![a.clone(), b.clone()])]);

        let save = parse_car_setups_bytes(&bytes, "t.sav").unwrap();
        assert_eq!(save.cars.len(), 1);
        assert_eq!(save.cars[0].car_id, "SkodaFabiaRSRally2");
        assert_eq!(save.cars[0].setups, vec![a, b]);
        assert_eq!(save.setups().count(), 2);
    }

    #[test]
    fn find_is_case_insensitive_and_can_filter_by_car() {
        let mut other = setup("Gravel A", None);
        other.car_id = "Peugeot206".to_string();
        let bytes = build(&[
            (
                "SkodaFabiaRSRally2",
                vec![setup("Gravel A", Some("Gravel"))],
            ),
            ("Peugeot206", vec![other]),
        ]);
        let save = parse_car_setups_bytes(&bytes, "t.sav").unwrap();
        assert_eq!(
            save.find("gravel a", Some("peugeot206")).unwrap().car_id,
            "Peugeot206"
        );
        assert_eq!(
            save.find("gravel a", None).unwrap().car_id,
            "SkodaFabiaRSRally2"
        );
        assert!(save.find("missing", None).is_none());
    }

    #[test]
    fn converts_dotnet_ticks_to_unix_seconds() {
        let s = setup("x", None);
        // 639000000000000000 ticks = 63_900_000_000 s since year 1.
        assert_eq!(s.saved_unix_secs(), 63_900_000_000 - 62_135_596_800);
        let epoch = SavedSetup {
            saved_ticks: UNIX_EPOCH_SECS_SINCE_YEAR_1 * 10_000_000,
            ..s
        };
        assert_eq!(epoch.saved_unix_secs(), 0);
    }

    #[test]
    fn utf16_strings_are_decoded() {
        let mut bytes = Vec::new();
        bytes.extend((-3_i32).to_le_bytes());
        for u in ['h' as u16, 'é' as u16, 0] {
            bytes.extend(u.to_le_bytes());
        }
        let mut r = Reader {
            bytes: &bytes,
            pos: 0,
            file_name: "t",
        };
        assert_eq!(r.fstring().unwrap(), "hé");
    }

    #[test]
    fn rejects_files_that_are_not_setup_saves() {
        assert!(matches!(
            parse_car_setups_bytes(b"not a save", "x.sav"),
            Err(AcrError::NotSetupSave { .. })
        ));
        // A GVAS file for something else (e.g. player data).
        assert!(matches!(
            parse_car_setups_bytes(b"GVAS\0\0\0\0PlayerSaveGameData", "p.sav"),
            Err(AcrError::NotSetupSave { .. })
        ));
    }

    #[test]
    fn truncation_is_an_error_not_a_panic() {
        let bytes = build(&[("SkodaFabiaRSRally2", vec![setup("A", None)])]);
        for cut in [bytes.len() - 1, bytes.len() - 30, bytes.len() / 2] {
            assert!(
                matches!(
                    parse_car_setups_bytes(&bytes[..cut], "t.sav"),
                    Err(AcrError::TruncatedSave { .. })
                ),
                "cut at {cut}"
            );
        }
    }

    #[test]
    fn absurd_counts_do_not_allocate() {
        let mut bytes = build(&[("SkodaFabiaRSRally2", vec![])]);
        // Overwrite the car count (right after the two opaque u32s).
        let at = find(&bytes, &fstring(PAYLOAD_TYPE)).unwrap() + fstring(PAYLOAD_TYPE).len() + 8;
        bytes[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(
            parse_car_setups_bytes(&bytes, "t.sav"),
            Err(AcrError::TruncatedSave { .. })
        ));
    }

    fn pair(key: &str, value: &str) -> (String, String) {
        (key.to_string(), value.to_string())
    }

    #[test]
    fn a_change_touches_only_its_setup() {
        let (a, b) = (setup("A", Some("Gravel")), setup("B", None));
        let bytes = build(&[
            ("SkodaFabiaRSRally2", vec![a.clone(), b.clone()]),
            ("Peugeot206", vec![setup("C", None)]),
        ]);
        let changes = [pair("Brakes.FrontLeft.PadCompound", "(Pads:Type20_Medium)")];
        let out = rewrite_setup(&bytes, "t.sav", &a, &changes, None, 7).unwrap();

        let mut wanted = a;
        wanted.saved_ticks = 7;
        wanted.entries[1].1 = "(Pads:Type20_Medium)".to_string();
        let expected = build(&[
            ("SkodaFabiaRSRally2", vec![wanted, b]),
            ("Peugeot206", vec![setup("C", None)]),
        ]);
        assert_eq!(out, expected, "sizes and counts included");
    }

    #[test]
    fn a_copy_goes_after_the_cars_other_setups() {
        let (a, b, c) = (setup("A", None), setup("B", None), setup("C", None));
        let bytes = build(&[
            ("SkodaFabiaRSRally2", vec![a.clone(), b.clone()]),
            ("Peugeot206", vec![c.clone()]),
        ]);
        let changes = [pair("Brakes.BrakesMain.FrontBias", "0.540000")];
        let out = rewrite_setup(&bytes, "t.sav", &a, &changes, Some("A v2"), 7).unwrap();

        let mut copy = a.clone();
        copy.name = "A v2".to_string();
        copy.saved_ticks = 7;
        copy.entries[0].1 = "0.540000".to_string();
        let expected = build(&[
            ("SkodaFabiaRSRally2", vec![a.clone(), b, copy]),
            ("Peugeot206", vec![c]),
        ]);
        assert_eq!(out, expected);

        let accented = rewrite_setup(&bytes, "t.sav", &a, &[], Some("Évo"), 7).unwrap();
        let save = parse_car_setups_bytes(&accented, "t.sav").unwrap();
        assert!(save.find("Évo", None).is_some());
    }

    #[test]
    fn anything_unexpected_is_refused() {
        let a = setup("A", None);
        let bytes = build(&[("SkodaFabiaRSRally2", vec![a.clone(), setup("B", None)])]);
        let refused = |bytes: &[u8], original: &SavedSetup, values: &[_], name: Option<&str>| {
            matches!(
                rewrite_setup(bytes, "t.sav", original, values, name, 7),
                Err(AcrError::CannotRewrite { .. })
            )
        };
        assert!(!refused(&bytes, &a, &[], None));
        assert!(refused(&bytes, &a, &[pair("No.Such.Key", "1")], None));
        assert!(refused(&bytes, &a, &[], Some("b")), "name taken");
        assert!(refused(&bytes, &setup("Gone", None), &[], None));
        let mut longer = bytes.clone();
        longer.push(0);
        assert!(refused(&longer, &a, &[], None), "unknown trailing data");
        let mut wrong_size = bytes;
        let at = find(&wrong_size, &fstring(PAYLOAD_TYPE)).unwrap() + fstring(PAYLOAD_TYPE).len();
        wrong_size[at] ^= 1;
        assert!(refused(&wrong_size, &a, &[], None));
    }
}
