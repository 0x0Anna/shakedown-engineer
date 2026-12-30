//! Finding AC Rally and `retoc`, the program that can unpack its files.
//!
//! Nothing here writes or downloads anything.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

/// AC Rally on Steam.
const STEAM_APP: &str = "3917090";
/// Part of every stamp. Raise it when what is kept in the cache changes.
const CACHE_LAYOUT: u32 = 1;
/// Folders below `Paks` that are searched for packed files.
const MAX_DEPTH: usize = 6;

/// The Oodle library, under the name `retoc` looks for next to itself. It
/// downloads the library if it is not there.
pub(crate) const OODLE: &str = if cfg!(windows) {
    "oo2core_9_win64.dll"
} else if cfg!(target_os = "macos") {
    "liboo2coremac64.2.9.10.dylib"
} else if cfg!(target_arch = "aarch64") {
    "liboo2corelinuxarm64.so.9"
} else {
    "liboo2corelinux64.so.9"
};

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("Assetto Corsa Rally was not found in Steam's library folders")]
    GameNotFound,

    #[error(
        "{path:?} is not Assetto Corsa Rally's folder: it has no acr/Content/Paks/global.utoc"
    )]
    NotTheGame { path: PathBuf },

    #[error("retoc was not found")]
    RetocNotFound,

    #[error("{exe:?} has no {OODLE} beside it and would download it; put the file there first")]
    OodleMissing { exe: PathBuf },
}

/// An installed copy of the game. It is only ever read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameInstall {
    pub root: PathBuf,
    /// Steam's number for this version of the game. `None` outside Steam.
    pub build_id: Option<String>,
}

impl GameInstall {
    /// The game at `given`, or else in one of Steam's library folders. A
    /// `given` folder that is not the game is an error, not a reason to use
    /// another.
    ///
    /// # Errors
    ///
    /// [`InstallError::NotTheGame`] or [`InstallError::GameNotFound`].
    pub fn find(given: Option<&Path>) -> Result<Self, InstallError> {
        match given {
            Some(root) => Self::at(root).ok_or_else(|| InstallError::NotTheGame {
                path: root.to_path_buf(),
            }),
            None => steam_folders()
                .iter()
                .find_map(|steam| Self::in_steam(steam))
                .ok_or(InstallError::GameNotFound),
        }
    }

    fn at(root: &Path) -> Option<Self> {
        let root = std::path::absolute(root).ok()?;
        let game = Self {
            build_id: build_id(&root),
            root,
        };
        let has_paks = game.paks_dir().join("global.utoc").is_file();
        has_paks.then_some(game)
    }

    fn in_steam(steam: &Path) -> Option<Self> {
        let list = fs::read_to_string(steam.join("steamapps").join("libraryfolders.vdf"));
        let mut libraries = vec![steam.to_path_buf()];
        libraries.extend(vdf_values(&list.unwrap_or_default(), "path").map(PathBuf::from));
        libraries.iter().find_map(|library| {
            let apps = library.join("steamapps");
            let manifest = fs::read_to_string(manifest_in(&apps)).ok()?;
            let folder = vdf_values(&manifest, "installdir").next()?;
            Self::at(&apps.join("common").join(folder))
        })
    }

    #[must_use]
    pub fn paks_dir(&self) -> PathBuf {
        self.root.join("acr").join("Content").join("Paks")
    }

    /// Names this version of the game with the mods it has: the build, and a
    /// hash of the name, size and time of every packed file. It changes when
    /// the game is updated and when a mod is added, changed or removed.
    ///
    /// # Errors
    ///
    /// If the game's folder can't be read.
    pub fn stamp(&self) -> io::Result<String> {
        let mut seen = String::new();
        for file in self.packed_files()? {
            let about = fs::metadata(&file)?;
            let time = about
                .modified()?
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            let name = file.strip_prefix(&self.root).unwrap_or(&file).display();
            seen += &format!("{name}|{}|{}\n", about.len(), time.as_nanos());
        }
        // FNV-1a, because the standard hasher may change between versions.
        let hash = seen.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        });
        let build = self.build_id.as_deref().unwrap_or("unknown");
        Ok(format!("{build}-{CACHE_LAYOUT}-{hash:016x}"))
    }

    /// Containers in folders below `Paks`, such as `~mods`. What a later one
    /// shares with an earlier one, it replaces.
    pub(crate) fn mod_containers(&self) -> io::Result<Vec<PathBuf>> {
        let paks = self.paks_dir();
        let mut found = self.packed_files()?;
        found.retain(|f| has_extension(f, "utoc") && f.parent() != Some(&paks));
        found.sort_by_key(|f| {
            let name = f.file_stem().unwrap_or_default().to_string_lossy();
            (patch_rank(&name), name.into_owned())
        });
        Ok(found)
    }

    /// Every packed file, sorted.
    fn packed_files(&self) -> io::Result<Vec<PathBuf>> {
        let mut found = Vec::new();
        let mut folders = vec![(self.paks_dir(), 0)];
        while let Some((folder, depth)) = folders.pop() {
            for entry in fs::read_dir(&folder)? {
                let path = entry?.path();
                if path.is_dir() {
                    if depth < MAX_DEPTH {
                        folders.push((path, depth + 1));
                    }
                } else if ["utoc", "ucas", "pak"]
                    .iter()
                    .any(|e| has_extension(&path, e))
                {
                    found.push(path);
                }
            }
        }
        found.sort();
        Ok(found)
    }
}

/// How Unreal ranks a container that replaces others: `x_P` above `x`, and
/// `x_2_P` above that.
fn patch_rank(name: &str) -> u32 {
    let Some(base) = name.strip_suffix("_P") else {
        return 0;
    };
    let number = base.rsplit_once('_').and_then(|(_, n)| n.parse().ok());
    number.map_or(1, |n: u32| n.saturating_add(2))
}

pub(crate) fn has_extension(path: &Path, extension: &str) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(extension))
}

fn manifest_in(steamapps: &Path) -> PathBuf {
    steamapps.join(format!("appmanifest_{STEAM_APP}.acf"))
}

/// From Steam's manifest, two folders above the game's.
fn build_id(root: &Path) -> Option<String> {
    let steamapps = root.parent()?.parent()?;
    let manifest = fs::read_to_string(manifest_in(steamapps)).ok()?;
    let id = vdf_values(&manifest, "buildid").next()?;
    // It becomes part of a folder name.
    let valid = !id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit());
    valid.then_some(id)
}

/// The values of `key` in Steam's text format, which has one `"key" "value"`
/// to a line.
fn vdf_values<'a>(text: &'a str, key: &'a str) -> impl Iterator<Item = String> + 'a {
    text.lines().filter_map(move |line| {
        let rest = line.trim().strip_prefix('"')?.strip_prefix(key)?;
        let value = rest.strip_prefix('"')?.trim_start().strip_prefix('"')?;
        Some(value.strip_suffix('"')?.replace("\\\\", "\\"))
    })
}

/// Where Steam itself may be.
fn steam_folders() -> Vec<PathBuf> {
    let mut found = Vec::new();
    if cfg!(windows) {
        let from_registry = [
            (r"HKCU\Software\Valve\Steam", "SteamPath"),
            (r"HKLM\SOFTWARE\WOW6432Node\Valve\Steam", "InstallPath"),
        ];
        found.extend(from_registry.iter().filter_map(|(k, v)| registry(k, v)));
        found.extend(std::env::var_os("ProgramFiles(x86)").map(|p| Path::new(&p).join("Steam")));
    } else if let Some(home) = std::env::home_dir() {
        found.push(home.join(".local/share/Steam"));
        found.push(home.join(".steam/steam"));
    }
    found
}

/// A text value from the Windows registry, through `reg.exe`, so that this
/// needs no library. A path outside the console's character set does not
/// survive that; it is then not found, and the user can give the folder.
fn registry(key: &str, value: &str) -> Option<PathBuf> {
    let system = std::env::var_os("SystemRoot")?;
    let mut command = Command::new(Path::new(&system).join("System32").join("reg.exe"));
    hide_window(&mut command);
    let output = command.args(["query", key, "/v", value]).output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let (_, path) = text.split_once("REG_SZ")?;
    let path = path.lines().next()?.trim();
    (!path.is_empty()).then(|| PathBuf::from(path))
}

/// Keep a console program from flashing up a window.
pub(crate) fn hide_window(command: &mut Command) {
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::os::windows::process::CommandExt::creation_flags(command, CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = command;
}

/// `retoc`, with the Oodle library beside it. This project ships neither.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Retoc {
    exe: PathBuf,
}

impl Retoc {
    /// The program at `given`, or else on `PATH` or in
    /// `%LOCALAPPDATA%\Programs\retoc`.
    ///
    /// # Errors
    ///
    /// [`InstallError::RetocNotFound`], or [`InstallError::OodleMissing`] if
    /// running it would make it download the library.
    pub fn find(given: Option<&Path>) -> Result<Self, InstallError> {
        if let Some(exe) = given {
            return Self::at(exe);
        }
        let name = format!("retoc{}", std::env::consts::EXE_SUFFIX);
        let path = std::env::var_os("PATH").unwrap_or_default();
        // A relative folder in PATH could be any folder.
        let mut folders: Vec<PathBuf> = std::env::split_paths(&path)
            .filter(|p| p.is_absolute())
            .collect();
        folders.extend(
            std::env::var_os("LOCALAPPDATA").map(|p| Path::new(&p).join("Programs").join("retoc")),
        );
        Self::in_folders(folders.iter().map(|f| f.join(&name)))
    }

    /// The first that can be used, or else what is wrong with the first.
    fn in_folders(candidates: impl Iterator<Item = PathBuf>) -> Result<Self, InstallError> {
        let mut problem = None;
        for exe in candidates {
            match Self::at(&exe) {
                Ok(found) => return Ok(found),
                Err(InstallError::RetocNotFound) => {}
                Err(other) => problem = problem.or(Some(other)),
            }
        }
        Err(problem.unwrap_or(InstallError::RetocNotFound))
    }

    fn at(exe: &Path) -> Result<Self, InstallError> {
        // Follow links, such as those winget puts on PATH: the library has to
        // be beside the program that really runs.
        let exe = fs::canonicalize(exe).map_err(|_| InstallError::RetocNotFound)?;
        let exe = plain(exe);
        if !exe.is_file() {
            return Err(InstallError::RetocNotFound);
        }
        let retoc = Self { exe };
        retoc.check_library()?;
        Ok(retoc)
    }

    /// To be asked again right before running it.
    pub(crate) fn check_library(&self) -> Result<(), InstallError> {
        if self.exe.with_file_name(OODLE).is_file() {
            Ok(())
        } else {
            Err(InstallError::OodleMissing {
                exe: self.exe.clone(),
            })
        }
    }

    #[must_use]
    pub fn exe(&self) -> &Path {
        &self.exe
    }
}

/// Without the `\\?\` that Windows puts before a resolved path, if it is on
/// a drive.
fn plain(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|p| p.strip_prefix(r"\\?\")) {
        Some(short) if short.as_bytes().get(1) == Some(&b':') => PathBuf::from(short),
        _ => path,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A new empty folder for one test.
    pub(crate) fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sde-acr-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Make `dir` a Steam library with the game in it.
    pub(crate) fn library(dir: &Path) -> GameInstall {
        let paks = dir.join("steamapps/common/AC Rally/acr/Content/Paks");
        fs::create_dir_all(&paks).unwrap();
        fs::write(paks.join("global.utoc"), "g").unwrap();
        fs::write(paks.join("global.ucas"), "g").unwrap();
        fs::write(
            dir.join("steamapps/appmanifest_3917090.acf"),
            "\"AppState\"\n{\n\t\"appid\"\t\t\"3917090\"\n\t\"installdir\"\t\t\"AC Rally\"\n\
             \t\"buildid\"\t\t\"26756580\"\n\t\"TargetBuildID\"\t\t\"99\"\n}\n",
        )
        .unwrap();
        GameInstall::in_steam(dir).unwrap()
    }

    #[test]
    fn finds_the_game_in_another_steam_library() {
        let dir = temp_dir("steam");
        let steam = dir.join("steam");
        fs::create_dir_all(steam.join("steamapps")).unwrap();
        let other = dir.join("games");
        library(&other);
        let escaped = other.to_str().unwrap().replace('\\', "\\\\");
        fs::write(
            steam.join("steamapps/libraryfolders.vdf"),
            format!("\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{escaped}\"\n"),
        )
        .unwrap();
        let game = GameInstall::in_steam(&steam).unwrap();
        assert_eq!(game.build_id.as_deref(), Some("26756580"));
        assert!(game.root.ends_with("AC Rally"));
        assert_eq!(GameInstall::find(Some(&game.root)).unwrap(), game);

        assert_eq!(GameInstall::in_steam(&dir), None);
        assert!(matches!(
            GameInstall::find(Some(&steam)),
            Err(InstallError::NotTheGame { .. })
        ));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_stamp_notices_changed_mods() {
        let dir = temp_dir("stamp");
        let game = library(&dir);
        let before = game.stamp().unwrap();
        assert!(before.starts_with("26756580-"));
        assert_eq!(game.stamp().unwrap(), before);

        let mods = game.paks_dir().join("~mods/stages");
        fs::create_dir_all(&mods).unwrap();
        for name in ["b_P", "a_1_P", "z", "a_P"] {
            fs::write(mods.join(name).with_extension("utoc"), "1").unwrap();
        }
        let with_mods = game.stamp().unwrap();
        assert_ne!(with_mods, before);
        fs::write(mods.join("b_P.utoc"), "22").unwrap();
        assert_ne!(game.stamp().unwrap(), with_mods);

        let order: Vec<String> = game
            .mod_containers()
            .unwrap()
            .iter()
            .map(|p| p.file_stem().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(order, ["z", "a_P", "b_P", "a_1_P"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn retoc_without_oodle_is_refused() {
        let dir = temp_dir("retoc");
        let bare = dir.join("bare/retoc.exe");
        let good = dir.join("good/retoc.exe");
        for exe in [&bare, &good] {
            fs::create_dir_all(exe.parent().unwrap()).unwrap();
            fs::write(exe, "").unwrap();
        }
        fs::write(good.with_file_name(OODLE), "").unwrap();

        let error = Retoc::find(Some(&bare)).unwrap_err();
        assert!(matches!(error, InstallError::OodleMissing { .. }));
        assert!(error.to_string().contains(OODLE), "{error}");
        assert!(matches!(
            Retoc::find(Some(&dir.join("none.exe"))),
            Err(InstallError::RetocNotFound)
        ));
        // One that can't be used does not hide a later one that can.
        let found = Retoc::in_folders([bare.clone(), good].into_iter()).unwrap();
        assert!(found.exe().parent().unwrap().ends_with("good"));
        assert!(matches!(
            Retoc::in_folders([bare].into_iter()),
            Err(InstallError::OodleMissing { .. })
        ));
        fs::remove_dir_all(&dir).unwrap();
    }
}
