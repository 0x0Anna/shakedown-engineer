//! The ground of a stage: a package built here, and damaged copies of it.
//!
//! Two tests use the real game, when told where to find it, and return early
//! otherwise: `SDE_ACR_GROUND` is a folder with the `.uexp` and `.uasset` of
//! extracted stages, `SDE_ACR_GAME` the game's folder, for an import with the
//! installed `retoc`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use sde_acr::baked::{MaterialNames, StageMesh};
use sde_acr::import::{cached_stages, import, Which};
use sde_acr::install::{GameInstall, Retoc};
use sde_acr::AcrError;

const TAG: [u8; 4] = [0xc1, 0x83, 0x2a, 0x9e];

/// A property header for `count` fields from the first, `zero` of them not
/// stored.
fn header(count: u16, zero: &[u8]) -> Vec<u8> {
    let flag = if zero.is_empty() { 0 } else { 0x80 };
    let mut out = (count << 9 | 0x100 | flag).to_le_bytes().to_vec();
    if !zero.is_empty() {
        out.push(zero.iter().fold(0, |mask, bit| mask | 1 << bit));
    }
    out
}

fn text(s: &str) -> Vec<u8> {
    let mut out = i32::try_from(s.len() + 1).unwrap().to_le_bytes().to_vec();
    out.extend(s.bytes());
    out.push(0);
    out
}

fn utf16(s: &str) -> Vec<u8> {
    let units: Vec<u16> = s.encode_utf16().chain([0]).collect();
    let mut out = (-i32::try_from(units.len()).unwrap())
        .to_le_bytes()
        .to_vec();
    out.extend(units.iter().flat_map(|u| u.to_le_bytes()));
    out
}

fn array(items: &[[u8; 4]]) -> Vec<u8> {
    let mut out = i32::try_from(items.len()).unwrap().to_le_bytes().to_vec();
    out.extend(items.concat());
    out
}

/// One collider with the unit square at height `y`, its size times `scale`.
fn collider(y: f32, scale: f64, highest_index: u32, owner: &[u8]) -> Vec<u8> {
    let mut out = header(6, &[]);
    // As the game writes it: the translation is zero.
    out.extend(header(3, &[1]));
    for value in [0.0, 0.0, 0.0, 1.0, scale, scale, scale] {
        out.extend(f64::to_le_bytes(value));
    }
    let corners = [0., y, 0., 1., y, 0., 0., y, 1., 1., y, 1.];
    out.extend(array(&corners.map(f32::to_le_bytes)));
    out.extend(array(&[1.0_f32.to_le_bytes(); 16]));
    out.extend(array(&[0, 1, 2, 1, highest_index, 2].map(u32::to_le_bytes)));
    out.extend((-3_i32).to_le_bytes());
    out.extend([0; 16]);
    out.extend(owner);
    out
}

fn package(colliders: &[Vec<u8>]) -> Vec<u8> {
    let mut out = header(4, &[1]);
    out.extend(i32::try_from(colliders.len()).unwrap().to_le_bytes());
    out.extend(colliders.concat());
    out.extend([7; 40]); // what the reader leaves alone
    out.extend(TAG);
    out
}

fn sample() -> Vec<u8> {
    package(&[
        collider(5.0, 1.0, 3, &text("PersistentLevel.SM_Track")),
        collider(8.0, 2.0, 3, &utf16("Straße")),
    ])
}

#[test]
fn reads_colliders() {
    let mesh = StageMesh::from_bytes(sample(), "x").unwrap();
    assert_eq!((mesh.vertex_count(), mesh.triangle_count()), (8, 4));
    assert_eq!(mesh.bounds(), Some(([0.0, 5.0, 0.0], [1.0, 8.0, 1.0])));
    let all: Vec<_> = mesh.colliders().collect();
    let vertices: Vec<_> = all[0].vertices().collect();
    assert_eq!(vertices[1..3], [[1.0, 5.0, 0.0], [0.0, 5.0, 1.0]]);
    let triangles: Vec<_> = all[1].triangles().collect();
    assert_eq!(triangles, [[0, 1, 2], [1, 3, 2]]);
    assert_eq!(all[0].material(), -3);
    assert_eq!(all[0].owner(), "PersistentLevel.SM_Track");
    assert_eq!(all[1].owner(), "Straße");
    assert_eq!([all[0].is_moved(), all[1].is_moved()], [false, true]);
}

#[test]
fn a_cut_file_is_an_error_at_every_length() {
    let whole = sample();
    let end = whole.len() - 44;
    for length in 0..end {
        let error = StageMesh::from_bytes(whole[..length].to_vec(), "x").unwrap_err();
        assert!(matches!(error, AcrError::NotStageMesh { .. }), "{length}");
        // The same with an end that looks right.
        let patched = [&whole[..length], &TAG].concat();
        let error = StageMesh::from_bytes(patched, "x").unwrap_err();
        assert!(matches!(error, AcrError::DamagedMesh { .. }), "{length}");
    }
}

#[test]
fn wild_numbers_are_errors_or_harmless() {
    let whole = sample();
    // Every byte, and every four bytes as a count, index or offset.
    for at in 0..whole.len() - 4 {
        for wild in [i32::MAX, i32::MIN, -1, 0, 0x4000_0000, 0x00ff_ffff] {
            let mut data = whole.clone();
            data[at..at + 4].copy_from_slice(&wild.to_le_bytes());
            if let Ok(mesh) = StageMesh::from_bytes(data, "x") {
                for c in mesh.colliders() {
                    let vertices = c.vertices().len();
                    assert!(c.triangles().flatten().all(|i| (i as usize) < vertices));
                    let _ = c.owner();
                }
            }
        }
    }
    // An index one past the vertices.
    let bad = package(&[collider(1.0, 1.0, 4, &text("a"))]);
    assert!(StageMesh::from_bytes(bad, "x").is_err());
    // More colliders than there are.
    let mut bad = whole;
    bad[3..7].copy_from_slice(&i32::MAX.to_le_bytes());
    assert!(StageMesh::from_bytes(bad, "x").is_err());
}

/// A `.uasset` with three imports: a package and two materials.
fn names() -> Vec<u8> {
    let list = ["PM_WallRock", "UnknownExport", "Package", "PM_SurfaceGrass"];
    let imports = [(2, 0), (3, 0), (1, 0), (0, 3)];
    let i32s =
        |values: &[i32]| -> Vec<u8> { values.iter().flat_map(|v| v.to_le_bytes()).collect() };
    let name = text("/Game/DA_XBakedData");
    let names_at = 52 + name.len() + 4 + 5 * 8 + 30;
    let table: Vec<u8> = list
        .iter()
        .flat_map(|n| [text(n), vec![9; 4]].concat())
        .collect();
    let imports_at = names_at + table.len();
    let size = imports_at + imports.len() * 32;
    let int = |n: usize| i32::try_from(n).unwrap();

    let mut out = [TAG.to_vec(), i32s(&[-9, 0, 0, 0, 0]), vec![5; 20]].concat();
    out.extend(i32s(&[int(size), 0]));
    out.extend(name);
    out.extend([1; 4]);
    out.extend(i32s(&[int(list.len()), int(names_at)]));
    out.extend([0; 24]);
    out.extend(i32s(&[int(imports.len()), int(imports_at)]));
    out.resize(names_at, 0);
    out.extend(table);
    for (name, number) in imports {
        out.extend(i32s(&[0, 0, 0, 0, 0, name, number, 0]));
    }
    assert_eq!(out.len(), size);
    out
}

#[test]
fn names_materials() {
    let dir = std::env::temp_dir().join(format!("sde-acr-names-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("DA_X.uasset");
    let read = |bytes: &[u8]| {
        std::fs::write(&file, bytes).unwrap();
        MaterialNames::open(&dir.join("DA_X.uexp"))
    };
    let whole = names();
    let found = read(&whole).unwrap();
    assert_eq!(found.name(-2).as_deref(), Some("PM_SurfaceGrass"));
    assert_eq!(found.name(-3), None, "retoc could not name it");
    assert_eq!(found.name(-4).as_deref(), Some("PM_WallRock_2"));
    for none in [0, 1, -5, i32::MIN, i32::MAX] {
        assert_eq!(found.name(none), None);
    }

    for length in (0..whole.len()).step_by(7) {
        assert!(read(&whole[..length]).is_err(), "{length}");
    }
    for at in (0..whole.len() - 4).step_by(3) {
        for wild in [i32::MAX, -1, i32::MIN] {
            let mut data = whole.clone();
            data[at..at + 4].copy_from_slice(&wild.to_le_bytes());
            if let Ok(names) = read(&data) {
                let _ = names.name(-2);
            }
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

fn stages_below(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(stages_below(&path));
        } else if path.extension().is_some_and(|e| e == "uexp") {
            found.push(path);
        }
    }
    found.sort();
    found
}

#[test]
fn reads_every_extracted_stage() {
    let Some(folder) = std::env::var_os("SDE_ACR_GROUND") else {
        return;
    };
    for path in stages_below(Path::new(&folder)) {
        let start = std::time::Instant::now();
        let mesh = StageMesh::open(&path).unwrap();
        let read = start.elapsed();
        let names = MaterialNames::open(&path).unwrap();
        assert!(mesh.colliders().len() > 0);
        for c in mesh.colliders() {
            assert!(!c.is_moved());
            let name = names.name(c.material()).unwrap();
            assert!(name.starts_with("PM_"), "{name}");
        }
        println!(
            "{}: {} colliders, {} vertices, {} triangles, read in {read:?}, all in {:?}, {:?}",
            path.file_stem().unwrap().to_string_lossy(),
            mesh.colliders().len(),
            mesh.vertex_count(),
            mesh.triangle_count(),
            start.elapsed(),
            mesh.bounds().unwrap()
        );
    }
}

#[test]
fn imports_a_stage_of_the_installed_game() {
    let Some(root) = std::env::var_os("SDE_ACR_GAME") else {
        return;
    };
    let game = GameInstall::find(Some(Path::new(&root))).unwrap();
    let retoc = Retoc::find(None).unwrap();
    let cache = std::env::temp_dir().join(format!("sde-acr-real-{}", std::process::id()));
    let minute = Duration::from_secs(60);

    let start = std::time::Instant::now();
    let done = import(&game, &retoc, &cache, Which::Stage("MainMenuWales"), minute).unwrap();
    println!("{:?} in {:?}", game, start.elapsed());
    assert_eq!(done.stages.len(), 1);
    assert_eq!(done.skipped, []);
    assert!(
        StageMesh::open(&done.stages[0].path)
            .unwrap()
            .triangle_count()
            > 0
    );
    let names = MaterialNames::open(&done.stages[0].path).unwrap();
    assert!(names.name(-3).is_some());
    let cached = cached_stages(&game, &cache).unwrap();
    assert_eq!((cached.stages, cached.complete), (done.stages, false));

    let none = import(&game, &retoc, &cache, Which::Stage("Nowhere"), minute);
    assert!(none.unwrap_err().to_string().contains("Nowhere"));
    let slow = import(&game, &retoc, &cache, Which::All, Duration::ZERO);
    assert!(slow.unwrap_err().to_string().contains("longer"));
    // Only the one finished stage is left.
    assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 1);
    std::fs::remove_dir_all(&cache).unwrap();
}
