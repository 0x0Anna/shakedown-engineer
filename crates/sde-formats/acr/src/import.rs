//! Taking the ground of the game's stages out of its packed files, into a
//! folder of the caller's choice.
//!
//! [`import`] runs `retoc` (MIT, <https://github.com/trumank/retoc>), which
//! the user has to install together with the Oodle library; see
//! [`crate::install`]. The game's folder is only read. All 12 stages of game
//! 0.7 take 1.1 GB in the cache.
//!
//! ```text
//! <cache>/<stamp of game and mods>/DA_<Stage>BakedData/   .uexp and .uasset
//! <cache>/<stamp>/all-stages                              every stage is there
//! <cache>/import-<process>-<n>/                           while one is running
//! ```
//!
//! A stage's folder is moved into place in one step once it is whole, so one
//! that exists can be used.
//!
//! `retoc` reads only containers directly in the folder it is given, not
//! those in `Paks/~mods`. So each mod that has a stage is copied next to a
//! copy of the game's `global` container, with a small container of the
//! game's surface materials for their names, and unpacked there.

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::baked::has_package_end;
use crate::install::{has_extension, hide_window, GameInstall, InstallError, Retoc};

/// What the names of these packages have in common.
const PACKAGE: &str = "BakedData";
const COMPLETE: &str = "all-stages";
const RUNNING: &str = "import-";
/// Folders of imports that never finished are cleared away after a day.
const ABANDONED: Duration = Duration::from_secs(24 * 3600);
/// The most that is kept of what `retoc` prints. A list of all files of the
/// game is 10 MB.
const MAX_OUTPUT: u64 = 64 << 20;

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error(transparent)]
    Install(#[from] InstallError),

    #[error("{path:?}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error("retoc failed: {message}")]
    Retoc { message: String },

    #[error("the import took longer than {} s and was stopped", limit.as_secs())]
    TooSlow { limit: Duration },

    #[error("the game has no stage {name:?}")]
    NoSuchStage { name: String },

    #[error("the cache folder {path:?} is inside the game's folder")]
    CacheInGame { path: PathBuf },

    #[error("the game's files changed during the import; try again")]
    GameChanged,
}

/// One stage in the cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageFile {
    /// The game's id for the stage, as in its saved setups:
    /// `GreeceS4Loutraki`.
    pub name: String,
    /// For [`crate::baked::StageMesh::open`] and
    /// [`crate::baked::MaterialNames::open`].
    pub path: PathBuf,
}

/// The stages in the cache for the game as it is now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CachedStages {
    /// Sorted by name.
    pub stages: Vec<StageFile>,
    /// Whether these are all the game has.
    pub complete: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Imported {
    /// What was asked for, sorted by name.
    pub stages: Vec<StageFile>,
    /// Mod containers that could not be read, and why. The next import of
    /// all stages tries them again.
    pub skipped: Vec<(PathBuf, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which<'a> {
    All,
    /// By [`StageFile::name`].
    Stage(&'a str),
}

/// What earlier imports left for this version of the game and its mods.
/// Needs no `retoc`.
///
/// # Errors
///
/// [`ImportError::Io`] if the game's folder can't be read. A cache that
/// isn't there is empty.
pub fn cached_stages(game: &GameInstall, cache: &Path) -> Result<CachedStages, ImportError> {
    Ok(stages_in(&cache.join(stamp(game)?)))
}

fn stamp(game: &GameInstall) -> Result<String, ImportError> {
    game.stamp().map_err(at(&game.paks_dir()))
}

fn stages_in(folder: &Path) -> CachedStages {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let mut stages: Vec<StageFile> = entries
        .filter_map(|entry| {
            let mut files = fs::read_dir(entry.path()).ok()?.flatten().map(|e| e.path());
            let path =
                files.find(|f| has_extension(f, "uexp") && f.with_extension("uasset").is_file())?;
            Some(StageFile {
                name: stage_name(path.file_stem()?.to_str()?),
                path,
            })
        })
        .collect();
    stages.sort_by(|a, b| (&a.name, &a.path).cmp(&(&b.name, &b.path)));
    CachedStages {
        stages,
        complete: folder.join(COMPLETE).is_file(),
    }
}

/// `DA_MonteCarloS1BolleneBakedData1` is `MonteCarloS1Bollene`.
fn stage_name(package: &str) -> String {
    let name = package.strip_prefix("DA_").unwrap_or(package);
    let name = name.rfind(PACKAGE).map_or(name, |end| &name[..end]);
    name.to_string()
}

/// Put one stage, or all of them, in `cache`, unless they already are.
///
/// Takes a few seconds, so call it from a worker thread. `limit` is for the
/// whole import. A minute is plenty for the game alone, but each modded stage
/// is a file of some 100 MB to copy.
///
/// # Errors
///
/// [`ImportError`]. Nothing unfinished is left where [`cached_stages`] would
/// find it.
pub fn import(
    game: &GameInstall,
    retoc: &Retoc,
    cache: &Path,
    which: Which,
    limit: Duration,
) -> Result<Imported, ImportError> {
    let cache = std::path::absolute(cache).map_err(at(cache))?;
    let before = stamp(game)?;
    let target = cache.join(&before);
    let known = stages_in(&target);
    let complete = known.complete;
    let stages = pick(known.stages, which);
    if complete || (which != Which::All && !stages.is_empty()) {
        return found(stages, which, Vec::new());
    }
    let filter = match which {
        Which::All => PACKAGE.to_string(),
        // It becomes part of an argument; no stage has other characters.
        Which::Stage(name) if !is_plain(name) => {
            return Err(ImportError::NoSuchStage { name: name.into() });
        }
        Which::Stage(name) => format!("/DA_{name}{PACKAGE}"),
    };

    // Asked of the part of the path that exists, before making the rest.
    let root = fs::canonicalize(&game.root).map_err(at(&game.root))?;
    let there = cache.ancestors().find_map(|p| fs::canonicalize(p).ok());
    if there.is_some_and(|p| p.starts_with(root)) {
        return Err(ImportError::CacheInGame { path: cache });
    }
    fs::create_dir_all(&cache).map_err(at(&cache))?;
    clear_abandoned(&cache);
    let work = WorkFolder::new(&cache)?;
    let run = Run {
        retoc,
        folder: &work.0,
        limit,
        deadline: Instant::now() + limit,
    };

    let mut packages = Packages::new();
    let vanilla = work.0.join("game");
    run.unpack(&game.paks_dir(), &vanilla, &filter)?;
    add_packages(&vanilla, &mut packages)?;
    let skipped = unpack_mods(game, &run, &filter, &mut packages)?;

    // What was read must be what the stamp stands for.
    if stamp(game)? != before {
        return Err(ImportError::GameChanged);
    }
    keep(&packages, &work.0, &target)?;
    if which == Which::All && skipped.is_empty() {
        let mark = target.join(COMPLETE);
        File::create(&mark).map_err(at(&mark))?;
    }
    found(pick(stages_in(&target).stages, which), which, skipped)
}

fn is_plain(name: &str) -> bool {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
    !name.is_empty() && name.len() <= 100 && name.bytes().all(plain)
}

fn pick(mut stages: Vec<StageFile>, which: Which) -> Vec<StageFile> {
    if let Which::Stage(name) = which {
        stages.retain(|s| s.name == name);
    }
    stages
}

/// The answer to an import, or why there is none.
fn found(
    stages: Vec<StageFile>,
    which: Which,
    mut skipped: Vec<(PathBuf, String)>,
) -> Result<Imported, ImportError> {
    match which {
        Which::Stage(name) if stages.is_empty() => Err(match skipped.pop() {
            Some((path, message)) => ImportError::Retoc {
                message: format!("{}: {message}", path.display()),
            },
            None => ImportError::NoSuchStage { name: name.into() },
        }),
        _ => Ok(Imported { stages, skipped }),
    }
}

/// Unpacked `.uexp` files, by their path within the game.
type Packages = BTreeMap<PathBuf, PathBuf>;

/// Add what `retoc` wrote to `root`, replacing what is there already.
fn add_packages(root: &Path, packages: &mut Packages) -> Result<(), ImportError> {
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).map_err(at(&folder))? {
            let path = entry.map_err(at(&folder))?.path();
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            if path.is_dir() {
                folders.push(path);
            } else if has_extension(&path, "uexp") && stem.contains(PACKAGE) {
                let within = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
                packages.insert(within, path);
            }
        }
    }
    Ok(())
}

/// Add the stages of mods to those of the game. Returns the containers that
/// could not be read.
fn unpack_mods(
    game: &GameInstall,
    run: &Run,
    filter: &str,
    packages: &mut Packages,
) -> Result<Vec<(PathBuf, String)>, ImportError> {
    let paks = game.paks_dir();
    let view = run.folder.join("view");
    let mut prepared = false;
    let mut skipped = Vec::new();
    let containers = game.mod_containers().map_err(at(&paks))?;
    for (number, container) in containers.into_iter().enumerate() {
        let mut unpack = || {
            let list = run.retoc(&["list", "--path"], &[&container])?;
            if !list.lines().any(|line| line.contains(filter)) {
                return Ok(());
            }
            if !prepared {
                prepare_view(&paks, run, &view)?;
                prepared = true;
            }
            let out = run.folder.join(format!("mod-{number}"));
            let copies = copy_container(&container, &view)?;
            let result = run.unpack(&view, &out, filter);
            for copy in copies {
                fs::remove_file(&copy).map_err(at(&copy))?;
            }
            result?;
            add_packages(&out, packages)
        };
        match unpack() {
            Ok(()) => {}
            // One bad mod should not cost the user the other stages.
            Err(ImportError::Retoc { message }) => skipped.push((container, message)),
            Err(other) => return Err(other),
        }
    }
    Ok(skipped)
}

/// Fill a folder with what `retoc` needs besides a mod's own container:
/// `global`, and the materials, without which their names are unknown.
fn prepare_view(paks: &Path, run: &Run, view: &Path) -> Result<(), ImportError> {
    fs::create_dir_all(view).map_err(at(view))?;
    copy_container(&paks.join("global.utoc"), view)?;
    let materials = run.folder.join("materials");
    run.unpack(paks, &materials, "/PhysicalMaterials/PM_")?;
    let packed = view.join("sde-materials.utoc");
    run.retoc(&["to-zen", "--version", "UE5_6"], &[&materials, &packed])?;
    Ok(())
}

/// Copy a container's `.utoc` with its `.ucas`, which may be in parts
/// (`x_s1.ucas`).
fn copy_container(utoc: &Path, folder: &Path) -> Result<Vec<PathBuf>, ImportError> {
    let stem = utoc.file_stem().unwrap_or_default().to_string_lossy();
    let from = utoc.parent().unwrap_or(utoc);
    let mut copies = Vec::new();
    for entry in fs::read_dir(from).map_err(at(from))? {
        let file = entry.map_err(at(from))?.path();
        let name = file.file_stem().unwrap_or_default().to_string_lossy();
        let rest = name.strip_prefix(&*stem);
        let is_data = rest.is_some_and(|rest| {
            let number = rest.strip_prefix("_s").unwrap_or_default();
            rest.is_empty() || (!number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
        });
        if file == utoc || (has_extension(&file, "ucas") && is_data) {
            let copy = folder.join(file.file_name().unwrap_or_default());
            fs::copy(&file, &copy).map_err(at(&file))?;
            copies.push(copy);
        }
    }
    Ok(copies)
}

/// Move the unpacked stages to their place in the cache.
fn keep(packages: &Packages, work: &Path, target: &Path) -> Result<(), ImportError> {
    fs::create_dir_all(target).map_err(at(target))?;
    let mut taken = HashSet::new();
    for mesh in packages.values() {
        let names = mesh.with_extension("uasset");
        if !(has_package_end(mesh).map_err(at(mesh))? && names.is_file()) {
            return Err(ImportError::Retoc {
                message: format!("it wrote only a part of {}", mesh.display()),
            });
        }
        // Two mods may use one name in different folders.
        let package = mesh.file_stem().unwrap_or_default().to_string_lossy();
        let mut name = package.to_string();
        while !taken.insert(name.to_lowercase()) {
            name.push('~');
        }
        // Together in a folder first, so that one move brings both.
        let folder = work.join("keep").join(&name);
        fs::create_dir_all(&folder).map_err(at(&folder))?;
        for file in [mesh, &names] {
            let to = folder.join(file.file_name().unwrap_or_default());
            fs::rename(file, &to).map_err(at(file))?;
        }
        move_folder(&folder, &target.join(&name))?;
    }
    Ok(())
}

/// Give a folder its final name. If the place is taken, an earlier import has
/// put the same stage there.
fn move_folder(from: &Path, to: &Path) -> Result<(), ImportError> {
    let mut tries = 0;
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(_) if to.is_dir() => return Ok(()),
            // A virus scanner may still have the new files open.
            Err(_) if tries < 10 => thread::sleep(Duration::from_millis(100)),
            Err(source) => return Err(at(to)(source)),
        }
        tries += 1;
    }
}

/// The folder one import works in. It goes when the import ends, however it
/// ends.
struct WorkFolder(PathBuf);

impl WorkFolder {
    fn new(cache: &Path) -> Result<Self, ImportError> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let folder = cache.join(format!("{RUNNING}{}-{number}", std::process::id()));
        // Left by a process that had the same number.
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir(&folder).map_err(at(&folder))?;
        Ok(Self(folder))
    }
}

impl Drop for WorkFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Remove what is left of imports whose program was closed.
fn clear_abandoned(cache: &Path) {
    for entry in fs::read_dir(cache).into_iter().flatten().flatten() {
        let ours = entry.file_name().to_string_lossy().starts_with(RUNNING);
        let modified = entry.metadata().and_then(|m| m.modified()).ok();
        let age = modified.and_then(|time| time.elapsed().ok());
        if ours && age.is_some_and(|age| age > ABANDONED) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// How to run `retoc` within one import.
struct Run<'a> {
    retoc: &'a Retoc,
    folder: &'a Path,
    limit: Duration,
    deadline: Instant,
}

impl Run<'_> {
    /// Unpack the packages whose path contains `filter`.
    fn unpack(&self, from: &Path, to: &Path, filter: &str) -> Result<(), ImportError> {
        // Nothing found means nothing written.
        fs::create_dir_all(to).map_err(at(to))?;
        let arguments = [
            "to-legacy",
            "--version",
            "UE5_6",
            "--no-shaders",
            "--no-script-objects",
            "--filter",
            filter,
        ];
        let said = self.retoc(&arguments, &[from, to])?;
        // It counts packages that it could not convert, but does not
        // necessarily end with an error.
        if said.contains(" failed)") && !said.contains("(0 failed)") {
            return Err(ImportError::Retoc {
                message: last_lines(&said),
            });
        }
        Ok(())
    }

    /// Run it and return what it printed. No shell is involved.
    fn retoc(&self, arguments: &[&str], paths: &[&Path]) -> Result<String, ImportError> {
        self.retoc.check_library()?;
        let exe = self.retoc.exe();
        let mut command = Command::new(exe);
        command
            .args(arguments)
            .args(paths.iter().map(|p| -> &OsStr { p.as_ref() }))
            .current_dir(self.folder)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        hide_window(&mut command);
        let mut child = command.spawn().map_err(at(exe))?;
        // Read both all the time, or it would stop once a pipe is full.
        let (out, err) = (collect(child.stdout.take()), collect(child.stderr.take()));
        let status = loop {
            match child.try_wait().map_err(at(exe))? {
                Some(status) => break Some(status),
                None if Instant::now() >= self.deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                None => thread::sleep(Duration::from_millis(20)),
            }
        };
        let said = out.join().unwrap_or_default() + &err.join().unwrap_or_default();
        match status {
            Some(status) if status.success() => Ok(said),
            Some(status) => Err(ImportError::Retoc {
                message: match last_lines(&said) {
                    text if text.is_empty() => status.to_string(),
                    text => text,
                },
            }),
            None => Err(ImportError::TooSlow { limit: self.limit }),
        }
    }
}

fn collect(stream: Option<impl Read + Send + 'static>) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut text = Vec::new();
        if let Some(mut stream) = stream {
            let _ = stream.by_ref().take(MAX_OUTPUT).read_to_end(&mut text);
            let _ = io::copy(&mut stream, &mut io::sink());
        }
        String::from_utf8_lossy(&text).into_owned()
    })
}

/// The end of a program's output, where it says what went wrong.
fn last_lines(text: &str) -> String {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let end = lines[lines.len().saturating_sub(8)..].join("\n");
    end.trim().to_string()
}

/// For `map_err`: an input or output error at a path.
fn at(path: &Path) -> impl FnOnce(io::Error) -> ImportError + '_ {
    move |source| ImportError::Io {
        path: path.to_path_buf(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install::tests::{library, temp_dir};

    fn put(folder: &Path, package: &str, bytes: &[u8]) {
        fs::create_dir_all(folder).unwrap();
        fs::write(folder.join(package).with_extension("uexp"), bytes).unwrap();
        fs::write(folder.join(package).with_extension("uasset"), "").unwrap();
    }

    const WHOLE: &[u8] = &[1, 2, 3, 0xc1, 0x83, 0x2a, 0x9e];

    #[test]
    fn names_stages_as_the_game_does() {
        assert_eq!(
            stage_name("DA_MonteCarloS1BolleneBakedData1"),
            "MonteCarloS1Bollene"
        );
        assert_eq!(stage_name("DA_AcrXsNz01r5BakedData"), "AcrXsNz01r5");
        assert_eq!(stage_name("Other"), "Other");
        for bad in ["", "a b", "..", "x/y", "a\"b"] {
            assert!(!is_plain(bad), "{bad:?}");
        }
    }

    #[test]
    fn keeps_whole_stages_only_and_the_last_of_the_same() {
        let dir = temp_dir("keep");
        let (game, modded, target) = (dir.join("game"), dir.join("mod"), dir.join("cache"));
        put(&game.join("a"), "DA_OneBakedData", WHOLE);
        put(&game.join("b"), "DA_TwoBakedData1", WHOLE);
        put(&game.join("b"), "Unrelated", WHOLE);
        let changed = [&[9], WHOLE].concat();
        put(&modded.join("a"), "DA_OneBakedData", &changed);
        put(&modded.join("c"), "DA_OneBakedData", WHOLE);

        let mut packages = Packages::new();
        add_packages(&game, &mut packages).unwrap();
        add_packages(&modded, &mut packages).unwrap();
        keep(&packages, &dir, &target).unwrap();
        let cached = stages_in(&target);
        assert!(!cached.complete);
        let names: Vec<&str> = cached.stages.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["One", "One", "Two"]);
        assert_eq!(fs::read(&cached.stages[0].path).unwrap(), changed);

        put(&game.join("d"), "DA_CutBakedData", &WHOLE[..5]);
        let mut packages = Packages::new();
        add_packages(&game.join("d"), &mut packages).unwrap();
        let error = keep(&packages, &dir, &target).unwrap_err();
        assert!(matches!(error, ImportError::Retoc { .. }));
        assert_eq!(stages_in(&target).stages.len(), 3);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failed_import_leaves_nothing_and_a_complete_one_is_not_repeated() {
        let dir = temp_dir("import");
        let game = library(&dir.join("steam"));
        let cache = dir.join("cache");
        // Not a program, so it cannot be started.
        let exe = dir.join("retoc.exe");
        fs::write(&exe, "").unwrap();
        fs::write(exe.with_file_name(crate::install::OODLE), "").unwrap();
        let retoc = Retoc::find(Some(&exe)).unwrap();
        let limit = Duration::from_secs(5);

        assert!(import(&game, &retoc, &cache, Which::All, limit).is_err());
        assert_eq!(fs::read_dir(&cache).unwrap().count(), 0);
        assert_eq!(
            cached_stages(&game, &cache).unwrap(),
            CachedStages::default()
        );
        let inside = game.root.join("cache");
        assert!(matches!(
            import(&game, &retoc, &inside, Which::All, limit),
            Err(ImportError::CacheInGame { .. })
        ));
        assert!(!inside.exists());

        let target = cache.join(game.stamp().unwrap());
        put(&target.join("DA_OneBakedData"), "DA_OneBakedData", WHOLE);
        let one = import(&game, &retoc, &cache, Which::Stage("One"), limit).unwrap();
        assert_eq!(one.stages[0].name, "One");
        assert!(import(&game, &retoc, &cache, Which::All, limit).is_err());
        File::create(target.join(COMPLETE)).unwrap();
        assert_eq!(
            import(&game, &retoc, &cache, Which::All, limit).unwrap(),
            one
        );
        assert!(matches!(
            import(&game, &retoc, &cache, Which::Stage("Two"), limit),
            Err(ImportError::NoSuchStage { .. })
        ));
        // Another version of the game starts afresh.
        fs::write(game.paks_dir().join("pakchunk0.utoc"), "new").unwrap();
        assert!(cached_stages(&game, &cache).unwrap().stages.is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }
}
