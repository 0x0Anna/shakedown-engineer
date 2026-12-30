//! Finding the files of a stage in an install.

use std::path::{Component, Path, PathBuf};

use crate::Ini;

/// The files of one stage in one weather. The driveline may be missing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageFiles {
    /// The letter in the files' names, such as `M`, in upper case.
    pub weather: char,
    /// See [`read_ground_mesh`](crate::read_ground_mesh).
    pub ground_mesh: PathBuf,
    /// See [`read_driveline`](crate::read_driveline).
    pub driveline: PathBuf,
}

/// The stage's id in the file name of an NGP recording, such as
/// `telemetry-NGP-Car_5-Ford Fiesta WRC 2019-Stage_434-....ld`.
#[must_use]
pub fn stage_id_in_recording(path: &Path) -> Option<u32> {
    let name = path.file_name()?.to_str()?.strip_prefix("telemetry-NGP-")?;
    // The car's name comes before it and could contain the same words.
    let (_, rest) = name.rsplit_once("-Stage_")?;
    rest.split_once('-')?.0.parse().ok()
}

/// The files of stage `id` in `maps_dir`, the install's `Maps` folder. Without
/// a `weather`, or if the stage does not have it, the first one it has.
#[must_use]
pub fn find_stage_files(maps_dir: &Path, id: u32, weather: Option<char>) -> Option<StageFiles> {
    let base = stage_base(maps_dir, id)?;
    let prefix = format!("{}_", base.file_name()?.to_str()?);
    let mut found: Vec<StageFiles> = std::fs::read_dir(base.parent()?)
        .ok()?
        .filter_map(|entry| {
            let ground_mesh = entry.ok()?.path();
            let extension = ground_mesh.extension()?.to_str()?;
            // Windows does not care about case, and the authors do not either.
            let stem = ground_mesh.file_stem()?.to_str()?;
            let (start, letter) = stem.split_at_checked(prefix.len())?;
            let mut letters = letter.chars();
            let weather = letters.next()?.to_ascii_uppercase();
            let ours = extension.eq_ignore_ascii_case("col")
                && start.eq_ignore_ascii_case(&prefix)
                && letters.next().is_none();
            ours.then(|| StageFiles {
                weather,
                driveline: ground_mesh.with_extension("trk"),
                ground_mesh,
            })
        })
        .collect();
    found.sort_by_key(|files| files.weather);
    let wanted = weather.map(|w| w.to_ascii_uppercase());
    let at = found.iter().position(|files| Some(files.weather) == wanted);
    (!found.is_empty()).then(|| found.swap_remove(at.unwrap_or(0)))
}

/// The path all files of the stage start with, up to the `_` before the
/// weather. `Maps\Tracks.ini` lists the stages; those that are missing there
/// may still have a list of their own in their folder, `<id>-<name>`.
fn stage_base(maps_dir: &Path, id: u32) -> Option<PathBuf> {
    let listed_in = |file: &Path| {
        let ini = Ini::parse(&crate::ini::decode_text(&std::fs::read(file).ok()?));
        let track = ini.get(&format!("Map{id:02}"), "TrackName")?;
        path_in_maps(maps_dir, track)
    };
    listed_in(&maps_dir.join("Tracks.ini")).or_else(|| {
        let start = format!("{id}-");
        let folders = std::fs::read_dir(maps_dir).ok()?.filter_map(Result::ok);
        let mut own = folders.filter(|f| f.file_name().to_string_lossy().starts_with(&start));
        own.find_map(|folder| listed_in(&folder.path().join(format!("Tracks{id}.ini"))))
    })
}

/// `track` is written from the install's root, such as `"Maps\track-10"`.
/// `None` if it leads out of `maps_dir`.
fn path_in_maps(maps_dir: &Path, track: &str) -> Option<PathBuf> {
    let track = PathBuf::from(track.trim_matches('"').trim().replace('\\', "/"));
    let mut parts = track.components();
    let first = parts.next()?.as_os_str();
    let rest = parts.as_path();
    let inside = first.eq_ignore_ascii_case("Maps")
        && rest.components().next().is_some()
        && rest.components().all(|c| matches!(c, Component::Normal(_)));
    inside.then(|| maps_dir.join(rest))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{read_driveline, read_ground_mesh, RbrError};

    #[test]
    fn a_recording_names_its_stage() {
        let id = |name: &str| stage_id_in_recording(Path::new(name));
        let recording =
            "telemetry-NGP-Car_5-Ford Fiesta WRC 2019-Stage_434-12_11_2026 21_49_49 PM.ld";
        assert_eq!(id(recording), Some(434));
        assert_eq!(
            id("telemetry-NGP-Car_5-A-Stage_1-Stage_10-1_1_2026.ld"),
            Some(10)
        );
        assert_eq!(id("telemetry-NGP-Car_5-A-Stage_x-1_1_2026.ld"), None);
        assert_eq!(id("lap-Stage_434-1.ld"), None);
    }

    #[test]
    fn a_stage_is_found_by_its_id_and_weather() {
        let maps = std::env::temp_dir().join(format!("sde-rbr-maps-{}", std::process::id()));
        let [own, listed] = ["450-Own", "394-Listed"].map(|folder| maps.join(folder));
        for folder in [&own, &listed] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let write = |path: PathBuf, text: &str| std::fs::write(path, text).unwrap();
        write(
            maps.join("Tracks.ini"),
            "[Map04]\r\nTrackName = \"Maps\\track-4\"\r\n\
             [Map05]\r\nTrackName = \"Maps\\..\\..\\track-5\"\r\n\
             [Map06]\r\nTrackName = \"Elsewhere\\track-4\"\r\n\
             [Map07]\r\nTrackName = \"Maps\\track-7\"\r\n\
             [Map08]\r\nTrackName = \"Maps\"\r\n\
             [Map394]\r\nTrackName = Maps\\394-Listed\\track-394\r\n",
        );
        let own_list = "[Map450]\r\nTrackName=\"Maps\\450-Own\\track-450\"\r\n";
        write(own.join("Tracks450.ini"), own_list);
        for name in ["track-4_O.col", "track-4_N.col", "track-41_E.col"] {
            write(maps.join(name), "");
        }
        for name in ["track-4_M_textures.col", "track-4_E.lbs"] {
            write(maps.join(name), "");
        }
        write(listed.join("Track-394_m.COL"), "");
        write(own.join("track-450_M.col"), "");

        let found = |id, weather| find_stage_files(&maps, id, weather);
        let night = found(4, Some('n')).unwrap();
        assert_eq!(night.weather, 'N');
        assert_eq!(night.ground_mesh, maps.join("track-4_N.col"));
        assert_eq!(night.driveline, maps.join("track-4_N.trk"));
        assert_eq!(found(4, Some('O')).unwrap().weather, 'O');
        assert_eq!(found(4, None).unwrap().weather, 'N', "the first there is");
        assert_eq!(found(4, Some('E')).unwrap().weather, 'N', "not there");
        let odd_case = found(394, Some('M')).unwrap();
        assert_eq!(odd_case.ground_mesh, listed.join("Track-394_m.COL"));
        let own_folder = found(450, None).unwrap();
        assert_eq!(own_folder.ground_mesh, own.join("track-450_M.col"));
        for (id, why) in [
            (5, "outside"),
            (6, "outside"),
            (7, "no files"),
            (8, "no name"),
        ] {
            assert_eq!(found(id, None), None, "{why}");
        }
        assert_eq!(found(9, None), None, "not listed");
        std::fs::remove_dir_all(&maps).unwrap();
    }

    /// Runs on some of an install's real stages: `SDE_RBR_DIR=folder cargo test`.
    #[test]
    fn real_stages_can_be_read() {
        let Some(root) = std::env::var_os("SDE_RBR_DIR") else {
            return;
        };
        let maps = Path::new(&root).join("Maps");
        let mut read = 0;
        for id in (1..1000).step_by(17) {
            let Some(files) = find_stage_files(&maps, id, None) else {
                continue;
            };
            let line = read_driveline(&files.driveline);
            assert!(line.is_ok(), "{files:?}: {line:?}");
            match read_ground_mesh(&files.ground_mesh) {
                Ok(_) => read += 1,
                Err(RbrError::ProtectedStage) => {}
                Err(error) => panic!("{files:?}: {error}"),
            }
        }
        assert!(read > 0, "no readable stage in {}", maps.display());
    }
}
