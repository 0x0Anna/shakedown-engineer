//! Tiny persisted app config: the RBR/RSF install root path, so it doesn't
//! have to be re-picked (via "RBR install root..." in `main.rs`) every time
//! the app launches, which panels are open and how wide, and the recordings
//! opened last.
//!
//! Deliberately minimal: one plain-text file holding the path, one with a
//! `name=number` line per layout setting, and one with a recording per line. Read/write are pure functions over an explicit `config_dir`
//! ([`default_dir`] says where that is on each platform), so both are unit
//! testable against a temp directory without touching the user's real settings.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

const CONFIG_FILE_NAME: &str = "install_root.txt";
const LAYOUT_FILE_NAME: &str = "layout.txt";
const RECENT_FILE_NAME: &str = "recent.txt";
/// How many recordings the start screen offers.
const MOST_RECENT: usize = 8;

/// The app's own folder: `%APPDATA%\sde-app` on Windows, elsewhere
/// `$XDG_CONFIG_HOME/sde-app`, or `~/.config/sde-app` if that is not set.
///
/// `var` looks up an environment variable. `None` if none of them is set.
#[must_use]
pub fn default_dir(var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    own_folder(var, "APPDATA", "XDG_CONFIG_HOME", ".config")
}

/// Where the app keeps what it can make again: `%LOCALAPPDATA%\sde-app` on
/// Windows, elsewhere `$XDG_CACHE_HOME/sde-app` or `~/.cache/sde-app`.
///
/// `var` is as for [`default_dir`].
#[must_use]
pub fn cache_dir(var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    own_folder(var, "LOCALAPPDATA", "XDG_CACHE_HOME", ".cache")
}

fn own_folder(
    var: impl Fn(&str) -> Option<OsString>,
    windows: &str,
    xdg: &str,
    in_home: &str,
) -> Option<PathBuf> {
    let folder = |name: &str| var(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = if cfg!(windows) {
        folder(windows)
    } else {
        // The XDG specification says to ignore a relative path.
        folder(xdg)
            .filter(|dir| dir.is_absolute())
            .or_else(|| folder("HOME").map(|home| home.join(in_home)))
    };
    base.map(|dir| dir.join("sde-app"))
}

/// Read a previously saved install root from
/// `config_dir/install_root.txt`, if present.
///
/// Returns `None` (not an error) for any failure to read or an empty
/// file — a missing or corrupt config file just means "ask the user
/// again next time they click the button," not a hard failure the app
/// should surface.
#[must_use]
pub fn load_install_root(config_dir: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(config_dir.join(CONFIG_FILE_NAME)).ok()?;
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
}

/// Persist `root` to `config_dir/install_root.txt`, creating `config_dir`
/// (and any missing parents) if needed.
///
/// # Errors
///
/// Returns [`std::io::Error`] if `config_dir` can't be created or the file
/// can't be written (e.g. a read-only filesystem). Callers treat this as
/// best-effort — a failure here just means the root won't be remembered
/// next launch, not that the just-picked root stops working this session.
pub fn save_install_root(config_dir: &Path, root: &Path) -> io::Result<()> {
    std::fs::create_dir_all(config_dir)?;
    std::fs::write(
        config_dir.join(CONFIG_FILE_NAME),
        root.to_string_lossy().as_ref(),
    )
}

/// Layout settings saved by [`save_layout`]. Anything unreadable is left out,
/// so the caller's own default applies.
#[must_use]
pub fn load_layout(config_dir: &Path) -> HashMap<String, f32> {
    let text = std::fs::read_to_string(config_dir.join(LAYOUT_FILE_NAME)).unwrap_or_default();
    text.lines()
        .filter_map(|line| {
            let (name, value) = line.split_once('=')?;
            let value = value.trim().parse::<f32>().ok()?;
            value.is_finite().then(|| (name.trim().to_string(), value))
        })
        .collect()
}

/// Persist `settings` to `config_dir/layout.txt`.
///
/// # Errors
///
/// As [`save_install_root`], and best-effort in the same way.
pub fn save_layout(config_dir: &Path, settings: &[(&str, f32)]) -> io::Result<()> {
    std::fs::create_dir_all(config_dir)?;
    let lines: Vec<String> = settings.iter().map(|(n, v)| format!("{n}={v}\n")).collect();
    std::fs::write(config_dir.join(LAYOUT_FILE_NAME), lines.concat())
}

/// The recordings opened last, newest first, without those that are gone.
#[must_use]
pub fn load_recent(config_dir: &Path) -> Vec<PathBuf> {
    let text = std::fs::read_to_string(config_dir.join(RECENT_FILE_NAME)).unwrap_or_default();
    let paths = text.lines().filter(|l| !l.is_empty()).map(PathBuf::from);
    paths.filter(|path| path.is_file()).collect()
}

/// Put `recording` first in the list that [`load_recent`] returns.
///
/// # Errors
///
/// As [`save_install_root`], and best-effort in the same way.
pub fn add_recent(config_dir: &Path, recording: &Path) -> io::Result<()> {
    let mut recent = load_recent(config_dir);
    recent.retain(|path| path != recording);
    recent.insert(0, recording.to_path_buf());
    recent.truncate(MOST_RECENT);
    std::fs::create_dir_all(config_dir)?;
    let lines = recent.iter().map(|p| format!("{}\n", p.to_string_lossy()));
    std::fs::write(config_dir.join(RECENT_FILE_NAME), lines.collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "sde-app-config-test-{label}-{}",
            std::process::id()
        ))
    }

    fn dir_with(vars: &[(&str, &str)]) -> Option<PathBuf> {
        default_dir(|name| {
            let found = vars.iter().find(|(n, _)| *n == name);
            found.map(|(_, value)| OsString::from(value))
        })
    }

    #[cfg(windows)]
    #[test]
    fn the_default_folder_is_in_appdata() {
        let expected = Path::new("C:\\Roaming").join("sde-app");
        assert_eq!(dir_with(&[("APPDATA", "C:\\Roaming")]), Some(expected));
        assert_eq!(dir_with(&[("HOME", "C:\\Users\\someone")]), None);
    }

    #[cfg(not(windows))]
    #[test]
    fn the_default_folder_follows_xdg_then_home() {
        let home = ("HOME", "/home/someone");
        let in_home = Some(PathBuf::from("/home/someone/.config/sde-app"));
        assert_eq!(
            dir_with(&[("XDG_CONFIG_HOME", "/settings"), home]),
            Some(PathBuf::from("/settings/sde-app"))
        );
        assert_eq!(dir_with(&[home]), in_home);
        assert_eq!(dir_with(&[("XDG_CONFIG_HOME", ""), home]), in_home);
        assert_eq!(dir_with(&[("XDG_CONFIG_HOME", "relative"), home]), in_home);
        assert_eq!(dir_with(&[]), None);
    }

    #[test]
    fn the_cache_is_not_among_the_settings() {
        let dir = cache_dir(|name| match name {
            "LOCALAPPDATA" => Some("C:\\Local".into()),
            "HOME" => Some("/home/someone".into()),
            _ => None,
        });
        let expected = if cfg!(windows) {
            Path::new("C:\\Local").join("sde-app")
        } else {
            PathBuf::from("/home/someone/.cache/sde-app")
        };
        assert_eq!(dir, Some(expected));
    }

    #[test]
    fn round_trips_a_saved_root() {
        let dir = temp_dir("roundtrip");
        save_install_root(&dir, Path::new("C:\\Richard Burns Rally")).unwrap();

        assert_eq!(
            load_install_root(&dir),
            Some(PathBuf::from("C:\\Richard Burns Rally"))
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn layout_round_trips_and_skips_what_it_cannot_read() {
        let dir = temp_dir("layout");
        assert!(load_layout(&dir).is_empty(), "nothing saved yet");
        save_layout(&dir, &[("map", 1.0), ("setup_width", 342.5)]).unwrap();
        let saved = load_layout(&dir);
        assert_eq!((saved["map"], saved["setup_width"]), (1.0, 342.5));

        let text = "map=yes\nnonsense\nsetup = 0\nwidth=NaN\n";
        std::fs::write(dir.join(LAYOUT_FILE_NAME), text).unwrap();
        assert_eq!(load_layout(&dir), HashMap::from([("setup".into(), 0.0)]));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn recent_recordings_are_newest_first_without_repeats_or_missing_files() {
        let dir = temp_dir("recent");
        assert!(load_recent(&dir).is_empty());
        std::fs::create_dir_all(&dir).unwrap();
        let files: Vec<PathBuf> = (0..10).map(|i| dir.join(format!("{i}.ld"))).collect();
        for file in &files {
            std::fs::write(file, "").unwrap();
            add_recent(&dir, file).unwrap();
        }
        add_recent(&dir, &files[5]).unwrap();
        std::fs::remove_file(&files[9]).unwrap();
        let expected = [5, 8, 7, 6, 4, 3, 2].map(|i: usize| files[i].clone());
        assert_eq!(load_recent(&dir), expected);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn missing_config_file_is_none_not_an_error() {
        let dir = temp_dir("missing");
        assert_eq!(load_install_root(&dir), None);
    }

    #[test]
    fn empty_config_file_is_none() {
        let dir = temp_dir("empty");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(CONFIG_FILE_NAME), "   \n").unwrap();

        assert_eq!(load_install_root(&dir), None);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn saving_again_overwrites_the_previous_root() {
        let dir = temp_dir("overwrite");
        save_install_root(&dir, Path::new("C:\\First")).unwrap();
        save_install_root(&dir, Path::new("D:\\Second")).unwrap();

        assert_eq!(load_install_root(&dir), Some(PathBuf::from("D:\\Second")));

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
