//! AC Rally's real ground under real recordings. Runs only when told where
//! they are: `SDE_ACR_GROUND` is a folder with extracted stages (`.uexp`), and
//! `SDE_ACR_RECORDINGS` a list of recordings, separated as in `PATH`. The
//! excerpt in `sde-acr`'s fixtures is always one of them.

use std::path::{Path, PathBuf};
use std::time::Instant;

use sde_acr::baked::StageMesh;
use sde_gis::{acr_ground, driven_stage, Corridor, DrivenStage, StageProbe, TrackPath};

fn stage_files(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(stage_files(&path));
        } else if path.extension().is_some_and(|e| e == "uexp") {
            found.push(path);
        }
    }
    found.sort();
    found
}

#[test]
fn recordings_lie_on_the_ground_of_one_stage() {
    let Some(folder) = std::env::var_os("SDE_ACR_GROUND") else {
        return;
    };
    let stages = stage_files(Path::new(&folder));
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../sde-formats/acr/tests/fixtures/acr_0_7_sweden_rally2_excerpt.csv");
    let mut recordings = vec![fixture];
    if let Some(list) = std::env::var_os("SDE_ACR_RECORDINGS") {
        recordings.extend(std::env::split_paths(&list));
    }
    for recording in recordings {
        let session = sde_core::Session::load(&recording).unwrap();
        let path = TrackPath::from_session(&session, session.default_range()).unwrap();
        println!("{}: {:.0} m", recording.display(), path.length_m());
        let Some(probe) = StageProbe::new(&session) else {
            println!("  too short");
            continue;
        };
        let start = Instant::now();
        let shares: Vec<f64> = stages
            .iter()
            .map(|s| probe.share_on(&StageMesh::open(s).unwrap()))
            .collect();
        println!("  {shares:.3?} in {:?}", start.elapsed());
        let DrivenStage::One(i) = driven_stage(&shares) else {
            panic!("no single stage");
        };

        let start = Instant::now();
        let stage = StageMesh::open(&stages[i]).unwrap();
        let ground = acr_ground(&stage, Some(Corridor::along(&path, 50.0)));
        println!(
            "  {}: {} of {} triangles, {} MB, in {:?}",
            stages[i].file_stem().unwrap().to_string_lossy(),
            ground.triangle_count(),
            stage.triangle_count(),
            ground.memory_bytes() >> 20,
            start.elapsed()
        );
        let mut off: Vec<f64> = Vec::new();
        for &[x, y, height] in probe.points() {
            let at = ground.surface_at(x, y, height, 0.05);
            off.extend(at.map(|g| height - g.height_m).filter(|h| *h < 0.5));
        }
        off.sort_by(f64::total_cmp);
        let part = |share: usize| off[(off.len() - 1) * share / 100];
        println!(
            "  {} of {} points have ground, contact - mesh {:.4} / {:.4} / {:.4} m",
            off.len(),
            probe.points().len(),
            part(5),
            part(50),
            part(95)
        );
        assert!(off.len() * 100 >= probe.points().len() * 90);
        assert!(part(5).abs() < 0.02 && part(95).abs() < 0.02);
    }
}
