//! The line along the middle of a stage, from its `.trk` file.
//!
//! It lies on the ground. The same file has other data after it, which is
//! not read.

use std::path::Path;

use crate::ground_mesh::{bad, floats, read_limited, records, usize_at};
use crate::RbrError;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrivelinePoint {
    /// Metres, z up, in the axes of the ground mesh and of telemetry's
    /// `position`.
    pub position: [f32; 3],
    /// Points along the stage. Its length varies, so it is not a unit vector.
    pub tangent: [f32; 3],
    /// Metres from the first point, along the stage.
    pub distance: f32,
}

/// At least two points, each further along the stage than the one before.
/// They are typically some 10 to 20 m apart, but can be over 100 m.
#[derive(Debug, Clone, PartialEq)]
pub struct Driveline {
    pub points: Vec<DrivelinePoint>,
}

/// The largest known file has 4 MB.
const MAX_BYTES: u64 = 64 * 1024 * 1024;

/// # Errors
///
/// [`RbrError::BadStageFile`] if the file does not have the expected layout,
/// and [`RbrError::Io`] if it cannot be read.
pub fn read_driveline(path: &Path) -> Result<Driveline, RbrError> {
    parse_driveline(&read_limited(path, MAX_BYTES)?)
}

/// # Errors
///
/// [`RbrError::BadStageFile`] if the data does not have the expected layout.
pub fn parse_driveline(data: &[u8]) -> Result<Driveline, RbrError> {
    const POINT_BYTES: usize = 32;
    // The same first three values in all known files.
    if [usize_at(data, 0)?, usize_at(data, 4)?, usize_at(data, 8)?] != [8, 3, 20] {
        return Err(bad("not a driveline"));
    }
    let count = usize_at(data, 16)?;
    let points: Vec<_> = records::<POINT_BYTES>(data, 20, count)?
        .iter()
        .map(|record| {
            // The eighth value is 0 in all known files.
            let [x, y, z, tx, ty, tz, distance, _] = floats(record);
            DrivelinePoint {
                position: [x, y, z],
                tangent: [tx, ty, tz],
                distance,
            }
        })
        .collect();
    let finite = |p: &DrivelinePoint| {
        let mut values = p.position.iter().chain(&p.tangent);
        values.all(|v| v.is_finite()) && p.distance.is_finite()
    };
    if points.len() < 2 || !points.iter().all(finite) {
        return Err(bad("the driveline has no usable points"));
    }
    if !points.is_sorted_by(|a, b| a.distance < b.distance) {
        return Err(bad("the driveline's distance does not increase"));
    }
    Ok(Driveline { points })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(points: &[[f32; 8]]) -> Vec<u8> {
        let count = points.len() as u32;
        let header = [8, 3, 20, 4 + 32 * count, count];
        let mut out: Vec<u8> = header.iter().flat_map(|v| v.to_le_bytes()).collect();
        out.extend(points.iter().flatten().flat_map(|v| v.to_le_bytes()));
        out
    }

    const POINTS: [[f32; 8]; 3] = [
        [1.0, 2.0, 3.0, 0.0, 9.0, 0.5, 0.0, 0.0],
        [1.0, 12.0, 3.5, 0.0, 11.0, 0.5, 10.0, 0.0],
        [2.0, 24.0, 4.0, 1.0, 10.0, 0.0, 22.5, 0.0],
    ];

    #[test]
    fn points_are_read_in_order_and_what_follows_is_ignored() {
        let mut data = file(&POINTS);
        data.extend([0xab; 50]);
        let line = parse_driveline(&data).unwrap();
        assert_eq!(line.points.len(), 3);
        let last = DrivelinePoint {
            position: [2.0, 24.0, 4.0],
            tangent: [1.0, 10.0, 0.0],
            distance: 22.5,
        };
        assert_eq!(line.points[2], last);
    }

    #[test]
    fn a_damaged_driveline_is_an_error_and_does_not_panic() {
        let whole = file(&POINTS);
        for length in 0..whole.len() {
            assert!(parse_driveline(&whole[..length]).is_err(), "{length}");
        }
        for at in 0..20 {
            let mut damaged = whole.clone();
            damaged[at] = 0xff;
            // The length of this part of the file, at 12, is not needed.
            assert_eq!(
                parse_driveline(&damaged).is_ok(),
                (12..16).contains(&at),
                "{at}"
            );
        }
        for (value, wild) in [(0, f32::NAN), (4, f32::INFINITY), (6, f32::NAN), (6, 0.0)] {
            let mut points = POINTS;
            points[1][value] = wild;
            assert!(parse_driveline(&file(&points)).is_err(), "{value} {wild}");
        }
        assert!(parse_driveline(&file(&POINTS[..1])).is_err());
    }
}
