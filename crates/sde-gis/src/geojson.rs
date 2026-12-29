//! GeoJSON export.

use std::fmt::Write;

use crate::corners::{Corner, Direction};
use crate::path::{to_lon_lat, PositionSource, TrackPath};

/// A path, and optionally its corners, as a GeoJSON `FeatureCollection`.
///
/// Each continuous segment is a `LineString` and each corner a `Point`.
/// GPS paths are written as longitude and latitude, as RFC 7946 requires.
/// Other sources have no geographic position: their coordinates are map
/// metres (for AC Rally `[game Z, game X]`, as in `acr_telemetry`'s reference
/// tracks). The collection's `coordinate_system` member says which it is; when
/// it is `local metres`, tell the GIS to use a metre-based CRS.
#[must_use]
pub fn to_geojson(path: &TrackPath, corners: &[Corner], name: &str) -> String {
    let coordinate = |x: f64, y: f64, elevation: Option<f64>| {
        let mut out = match path.source {
            PositionSource::Gps {
                origin_lat,
                origin_lon,
            } => {
                let (lon, lat) = to_lon_lat(x, y, origin_lat, origin_lon);
                format!("[{lon:.7},{lat:.7}")
            }
            _ => format!("[{x:.3},{y:.3}"),
        };
        if let Some(z) = elevation {
            let _ = write!(out, ",{z:.2}");
        }
        out.push(']');
        out
    };
    let system = match path.source {
        PositionSource::Gps { .. } => "WGS 84 longitude/latitude",
        _ => "local metres",
    };

    let mut features: Vec<String> = Vec::new();
    for (i, segment) in path.segments.iter().enumerate() {
        let points = &path.points[segment.clone()];
        let (Some(first), Some(last)) = (points.first(), points.last()) else {
            continue;
        };
        if points.len() < 2 {
            continue; // not a valid LineString
        }
        let line: Vec<String> = points
            .iter()
            .map(|p| coordinate(p.x, p.y, p.elevation_m))
            .collect();
        features.push(format!(
            "{{\"type\":\"Feature\",\"properties\":{{\"kind\":\"track\",\"segment\":{},\
             \"start_ms\":{:.1},\"end_ms\":{:.1},\"start_m\":{:.1},\"end_m\":{:.1}}},\
             \"geometry\":{{\"type\":\"LineString\",\"coordinates\":[{}]}}}}",
            i + 1,
            first.time_ms,
            last.time_ms,
            first.distance_m,
            last.distance_m,
            line.join(",")
        ));
    }
    for c in corners {
        let direction = match c.direction {
            Direction::Left => "left",
            Direction::Right => "right",
        };
        let speed = c
            .min_speed_kmh
            .map_or_else(|| "null".to_string(), |v| format!("{v:.1}"));
        features.push(format!(
            "{{\"type\":\"Feature\",\"properties\":{{\"kind\":\"corner\",\"number\":{},\
             \"direction\":\"{direction}\",\"min_radius_m\":{:.1},\"angle_deg\":{:.0},\
             \"distance_m\":{:.1},\"min_speed_kmh\":{speed}}},\
             \"geometry\":{{\"type\":\"Point\",\"coordinates\":{}}}}}",
            c.number,
            c.min_radius_m,
            c.angle_deg,
            c.apex_m,
            coordinate(c.apex.0, c.apex.1, None)
        ));
    }
    format!(
        "{{\"type\":\"FeatureCollection\",\"name\":{},\"coordinate_system\":\"{system}\",\
         \"position_source\":\"{}\",\"length_m\":{:.1},\"features\":[\n{}\n]}}\n",
        json_string(name),
        path.source.label(),
        path.length_m(),
        features.join(",\n")
    )
}

fn json_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::circle;
    use crate::{detect_corners, CornerOptions};

    #[test]
    fn non_gps_paths_are_labelled_as_metres() {
        let path = circle(50.0, 1.0);
        let corners = detect_corners(&path, CornerOptions::default());
        let json = to_geojson(&path, &corners, "Hafren \"North\"\n");
        assert!(json.contains("\"name\":\"Hafren \\\"North\\\"\\u000a\""));
        assert!(json.contains("\"coordinate_system\":\"local metres\""));
        assert_eq!(json.matches("LineString").count(), 1);
        assert_eq!(json.matches("\"kind\":\"corner\"").count(), 1);
        assert!(json.contains("\"direction\":\"left\""));
        for (open, close) in [('{', '}'), ('[', ']')] {
            assert_eq!(json.matches(open).count(), json.matches(close).count());
        }
    }

    #[test]
    fn gps_paths_are_written_as_longitude_latitude() {
        let mut path = circle(50.0, 1.0);
        path.source = PositionSource::Gps {
            origin_lat: 60.0,
            origin_lon: 15.0,
        };
        let json = to_geojson(&path, &[], "");
        assert!(json.contains("[[15.0000000,60.0000000,"));
        assert!(json.contains("WGS 84"));
    }
}
