//! `compare_runs`: sector times and the time delta between two recordings,
//! aligned by distance.
//!
//! Usage: `compare_runs <reference> <other> [sectors]` (default 4 sectors)
//!
//! Takes any format `dump_channels` does. Compares the detected stage of each
//! recording, or the whole recording if none is found. Deltas are other minus
//! reference: positive means the other run is slower.

use std::env;
use std::process::ExitCode;

use sde_core::compare::{compare, compare_sectors, Run, Sectors};
use sde_core::Session;

const USAGE: &str = "usage: compare_runs <reference> <other> [sectors]";
const DELTA_ROWS: u32 = 10;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let (paths, sectors) = match args.as_slice() {
        [a, b] => ([a, b], 4),
        [a, b, n] => match n.parse() {
            Ok(n @ 1..=1000) => ([a, b], n),
            _ => {
                eprintln!("the number of sectors must be 1 to 1000, not {n}\n{USAGE}");
                return ExitCode::FAILURE;
            }
        },
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::FAILURE;
        }
    };
    match report(paths, sectors) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn report(paths: [&String; 2], sectors: usize) -> Result<(), String> {
    let load = |path: &String| {
        Session::load(path.as_ref()).map_err(|e| format!("failed to load {path}: {e}"))
    };
    let sessions = [load(paths[0])?, load(paths[1])?];
    let mut runs = Vec::new();
    for (label, session) in ["Reference", "Other"].iter().zip(&sessions) {
        let stage = session.stage_window();
        let range = stage
            .as_ref()
            .map_or_else(|| session.full_range(), |w| w.range());
        let run = Run::new(session, range).map_err(|e| e.to_string())?;
        println!("{label}: {}", session.file_name);
        println!(
            "  {:.1} s to {:.1} s ({}): {:.3} s over {:.0} m, distance {}",
            run.start_ms / 1000.0,
            run.end_ms / 1000.0,
            stage.map_or_else(
                || "whole recording".to_string(),
                |w| format!("stage, {} stop(s)", w.stops.len())
            ),
            run.duration_ms() / 1000.0,
            run.length_m(),
            if run.basis().derived {
                "derived from speed"
            } else {
                "recorded"
            },
        );
        runs.push(run);
    }

    let split = compare_sectors(&runs, &Sectors::Equal(sectors)).map_err(|e| e.to_string())?;
    println!("Compared over the shared {:.0} m", split.overlap_m);
    if runs[0].basis().derived != runs[1].basis().derived {
        println!(
            "Note: one distance is recorded and the other derived from speed. They drift apart, \
             so deltas are unreliable, most of all where the car is slow. For AC Rally, export \
             both recordings with the current acr_telemetry."
        );
    }
    println!("Times in seconds. Delta is other minus reference: positive means the other run is slower.\n");
    println!("Sector        from m    to m   reference       other     delta");
    for (i, edges) in split.boundaries_m.windows(2).enumerate() {
        println!(
            "{:<12}{:>8.0}{:>8.0}{:>12.3}{:>12.3}{:>+10.3}",
            i + 1,
            edges[0],
            edges[1],
            split.runs[0].times_ms[i] / 1000.0,
            split.runs[1].times_ms[i] / 1000.0,
            split.delta_ms(1, i).unwrap_or(0.0) / 1000.0,
        );
    }
    let (a, b) = (split.runs[0].total_ms, split.runs[1].total_ms);
    println!(
        "{:<28}{:>12.3}{:>12.3}{:>+10.3}",
        "Total",
        a / 1000.0,
        b / 1000.0,
        (b - a) / 1000.0
    );
    println!(
        "Theoretical best: {:.3} s",
        split.theoretical_best_ms / 1000.0
    );

    let delta = compare(&runs[0], &runs[1], 1.0);
    println!("\nCumulative delta");
    for i in 1..=DELTA_ROWS {
        let d = delta.overlap_m * f64::from(i) / f64::from(DELTA_ROWS);
        if let Some(ms) = delta.delta_at(d) {
            println!("{d:>8.0} m{:>+10.3} s", ms / 1000.0);
        }
    }
    Ok(())
}
