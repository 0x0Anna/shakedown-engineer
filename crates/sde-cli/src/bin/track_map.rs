//! `track_map`: write the driven line and its corners as GeoJSON.
//!
//! Usage: `track_map <recording> <out.geojson>`
//!
//! Takes any format `dump_channels` does, and maps the detected stage, or the
//! whole recording if none is found. Without GPS the coordinates are metres,
//! not degrees; see `sde_gis::to_geojson`.

use std::env;
use std::path::Path;
use std::process::ExitCode;

use sde_core::Session;
use sde_gis::{detect_corners, to_geojson, CornerOptions, Direction, TrackPath};

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let [input, output] = args.as_slice() else {
        eprintln!("usage: track_map <recording> <out.geojson>");
        return ExitCode::FAILURE;
    };
    match run(input, output) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn run(input: &str, output: &str) -> Result<(), String> {
    // Guards against replacing a recording with its own map.
    let is_json = Path::new(output)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("geojson") || e.eq_ignore_ascii_case("json"));
    if !is_json {
        return Err(format!(
            "{output}: the output must end in .geojson or .json"
        ));
    }
    let session =
        Session::load(input.as_ref()).map_err(|e| format!("failed to load {input}: {e}"))?;
    let path = TrackPath::from_session(&session, session.default_range())
        .map_err(|e| format!("{input}: {e}"))?;
    let corners = detect_corners(&path, CornerOptions::default());
    let json = to_geojson(&path, &corners, &session.file_name);
    std::fs::write(output, json).map_err(|e| format!("failed to write {output}: {e}"))?;

    println!(
        "{}: {:.0} m, {} points in {} piece(s), {} corners -> {output}",
        path.source.label(),
        path.length_m(),
        path.points.len(),
        path.segments.len(),
        corners.len()
    );
    for c in &corners {
        let direction = match c.direction {
            Direction::Left => "left",
            Direction::Right => "right",
        };
        let kmh = |v: Option<f64>| v.map_or_else(|| "-".into(), |v| format!("{v:.0}"));
        println!(
            "{:>4} {direction:<6}{:>7.0} m  radius {:>4.0} m  {:>4.0} deg  {}/{}/{} km/h",
            c.number,
            c.apex_m,
            c.min_radius_m,
            c.angle_deg,
            kmh(c.entry_speed_kmh),
            kmh(c.min_speed_kmh),
            kmh(c.exit_speed_kmh)
        );
    }
    Ok(())
}
