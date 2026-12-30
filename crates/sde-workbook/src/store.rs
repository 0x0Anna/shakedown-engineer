//! The workbook folder.
//!
//! ```text
//! <root>/
//!   projects/
//!     fabia-loutraki-prj-3f…/      name for people, id for the program
//!       project.json
//!       revisions/r0001-rev-8a….json
//!       runs/run-c4….json
//!   archive/                       archived project folders, unchanged
//! ```
//!
//! Every file is JSON with a `schema` number and a `kind`. Rules that hold
//! for all of them:
//!
//! - A write goes to a temporary file in the same folder, is flushed, and
//!   replaces the target in one rename. A crash leaves the old or the new
//!   file, never half of one.
//! - Before a write the whole project folder is compared with what was
//!   loaded. Any difference refuses the write. There is no lock, so two
//!   programs saving in the same instant can still race.
//! - A file that cannot be read is reported and left alone.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

use crate::context::{Conditions, Context, Extra, Sim};
use crate::error::WorkbookError;
use crate::export::read_package;
use crate::host::{Host, SystemHost, Timestamp};
use crate::import::ImportedSetup;
use crate::project::{MergeReport, ProjectInfo, SetupProject};
use crate::record::{Origin, ProjectId, Revision, RevisionId, Run, RunId};
use crate::values::{fnv1a, Fingerprint};
use crate::{MAX_FILE_BYTES, SCHEMA_VERSION};

const PROJECTS: &str = "projects";
const ARCHIVE: &str = "archive";
const PROJECT_FILE: &str = "project.json";
const REVISIONS: &str = "revisions";
const RUNS: &str = "runs";

/// Something wrong with a file or folder found while loading. The file is
/// left as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadIssue {
    pub path: PathBuf,
    pub kind: IssueKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IssueKind {
    /// Could not be read, or is not the JSON expected here.
    Damaged(String),
    /// Written by a newer version. Not loaded and never overwritten.
    NewerSchema { found: u64 },
    /// Readable, but under a name or in a folder where it does not belong
    /// (a copy, a sync conflict). Not loaded.
    Misplaced(String),
    /// Loaded, but refers to a record that is not there.
    MissingReference(String),
    /// Loaded, but the values are not the ones the revision was made with.
    ValuesEdited,
}

impl fmt::Display for LoadIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", self.path.display())?;
        match &self.kind {
            IssueKind::Damaged(m) => write!(f, "damaged, not loaded ({m})"),
            IssueKind::NewerSchema { found } => {
                write!(f, "written by a newer version (schema {found}), not loaded")
            }
            IssueKind::Misplaced(m) => write!(f, "not loaded, {m}"),
            IssueKind::MissingReference(m) => f.write_str(m),
            IssueKind::ValuesEdited => {
                f.write_str("the values were edited outside the workbook after it was made")
            }
        }
    }
}

/// How a project folder differs from what was loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskChange {
    Added(PathBuf),
    Modified(PathBuf),
    Removed(PathBuf),
}

impl DiskChange {
    #[must_use]
    pub fn path(&self) -> &Path {
        match self {
            Self::Added(p) | Self::Modified(p) | Self::Removed(p) => p,
        }
    }
}

/// Where an import went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportOutcome {
    pub project: ProjectId,
    pub revision: RevisionId,
    pub kind: ImportKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportKind {
    NewProject,
    NewRevision,
    /// These values were imported before; nothing was written.
    AlreadyPresent,
}

/// Where a package went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageOutcome {
    pub project: ProjectId,
    /// `None` when the project was new here.
    pub merged: Option<MergeReport>,
}

/// A project folder in the archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchivedProject {
    /// Folder name, which identifies it to [`Workbook::restore_project`] and
    /// [`Workbook::delete_archived_project`].
    pub folder: String,
    /// `None` if its `project.json` cannot be read.
    pub name: Option<String>,
}

/// Result of a permanent delete.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeleteReport {
    pub files_removed: usize,
    /// Files the workbook did not make. They and their folders were kept.
    pub left_in_place: Vec<PathBuf>,
}

/// A project as loaded, with what its files looked like then.
struct Loaded {
    project: SetupProject,
    dir: PathBuf,
    /// Hash of every JSON file in the folder, readable or not, by relative
    /// path.
    disk: BTreeMap<String, u128>,
    /// Hash of how this program writes each loaded record. Unlike `disk` it
    /// ignores formatting, so an untouched hand-formatted file is not
    /// rewritten.
    written: BTreeMap<String, u128>,
    read_only: Option<String>,
    /// Some file here was not loaded, so references to a record may exist
    /// that cannot be seen.
    incomplete: bool,
}

/// A folder of setup projects.
///
/// All changes go through [`Self::edit`], which saves before it returns: on
/// an error, memory and disk both still hold the old state.
pub struct Workbook {
    root: PathBuf,
    host: Box<dyn Host + Send>,
    projects: Vec<Loaded>,
    issues: Vec<LoadIssue>,
}

impl Workbook {
    /// Open a folder. It may be empty or missing; it is created on the first
    /// save. Damaged files do not fail this, see [`Self::issues`].
    ///
    /// # Errors
    /// [`WorkbookError::Io`] if the folder itself cannot be listed.
    pub fn open(root: &Path) -> Result<Self, WorkbookError> {
        Self::open_with(root, Box::new(SystemHost))
    }

    /// As [`Self::open`], with a chosen source of time and ids.
    ///
    /// # Errors
    /// As [`Self::open`].
    pub fn open_with(root: &Path, host: Box<dyn Host + Send>) -> Result<Self, WorkbookError> {
        let mut wb = Self {
            root: root.to_path_buf(),
            host,
            projects: Vec::new(),
            issues: Vec::new(),
        };
        wb.reload()?;
        Ok(wb)
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Read everything again.
    ///
    /// # Errors
    /// As [`Self::open`]; the old state is kept then.
    pub fn reload(&mut self) -> Result<(), WorkbookError> {
        let mut projects: Vec<Loaded> = Vec::new();
        let mut issues = Vec::new();
        for (name, is_dir) in list(&self.root.join(PROJECTS))? {
            // A leading dot marks a project whose creation was interrupted.
            if !is_dir || name.starts_with('.') {
                continue;
            }
            let dir = self.root.join(PROJECTS).join(&name);
            let loaded = load(&dir, &mut issues);
            match loaded {
                Some(l) if projects.iter().any(|p| p.project.id() == l.project.id()) => {
                    issues.push(LoadIssue {
                        path: dir,
                        kind: IssueKind::Misplaced("a copy of another project folder".into()),
                    });
                }
                Some(l) => projects.push(l),
                None => {}
            }
        }
        self.projects = projects;
        self.issues = issues;
        Ok(())
    }

    /// Read one project again, for example after
    /// [`WorkbookError::ChangedOnDisk`].
    ///
    /// # Errors
    /// [`WorkbookError::NotFound`] if it is gone or no longer readable.
    pub fn reload_project(&mut self, id: &ProjectId) -> Result<(), WorkbookError> {
        let at = self.index(id)?;
        let dir = self.projects[at].dir.clone();
        self.issues.retain(|i| !i.path.starts_with(&dir));
        match load(&dir, &mut self.issues) {
            Some(l) if l.project.id() == id => {
                self.projects[at] = l;
                Ok(())
            }
            _ => {
                self.projects.remove(at);
                Err(WorkbookError::not_found("project", id))
            }
        }
    }

    /// Problems found while loading, for the user to see.
    #[must_use]
    pub fn issues(&self) -> &[LoadIssue] {
        &self.issues
    }

    pub fn projects(&self) -> impl Iterator<Item = &SetupProject> {
        self.projects.iter().map(|l| &l.project)
    }

    #[must_use]
    pub fn project(&self, id: &ProjectId) -> Option<&SetupProject> {
        self.projects().find(|p| p.id() == id)
    }

    /// Why a project cannot be saved, if so.
    #[must_use]
    pub fn read_only_reason(&self, id: &ProjectId) -> Option<&str> {
        self.projects
            .iter()
            .find(|l| l.project.id() == id)
            .and_then(|l| l.read_only.as_deref())
    }

    /// What another program did to a project's folder since it was loaded.
    ///
    /// # Errors
    /// [`WorkbookError::NotFound`] or [`WorkbookError::Io`].
    pub fn disk_changes(&self, id: &ProjectId) -> Result<Vec<DiskChange>, WorkbookError> {
        disk_changes(&self.projects[self.index(id)?])
    }

    /// The clock and ids this workbook uses, for the export functions.
    #[must_use]
    pub fn host(&self) -> &dyn Host {
        &*self.host
    }

    /// Create an empty project.
    ///
    /// # Errors
    /// [`WorkbookError::InvalidValue`] or [`WorkbookError::Io`].
    pub fn create_project(
        &mut self,
        name: &str,
        context: Context,
    ) -> Result<ProjectId, WorkbookError> {
        let project = SetupProject::new(&*self.host, name, context)?;
        self.insert(project)
    }

    /// Change a project and save it.
    ///
    /// ```no_run
    /// # use sde_workbook::*;
    /// # fn f(wb: &mut Workbook, project: &ProjectId, run: &RunId) -> Result<(), WorkbookError> {
    /// wb.edit(project, |p, _host| p.set_run_archived(run, true))
    /// # }
    /// ```
    ///
    /// # Errors
    /// Whatever `change` returns, [`WorkbookError::ReadOnly`],
    /// [`WorkbookError::ChangedOnDisk`] or [`WorkbookError::Io`].
    pub fn edit<T>(
        &mut self,
        id: &ProjectId,
        change: impl FnOnce(&mut SetupProject, &dyn Host) -> Result<T, WorkbookError>,
    ) -> Result<T, WorkbookError> {
        let at = self.index(id)?;
        let mut next = self.projects[at].project.clone();
        let out = change(&mut next, &*self.host)?;
        keeps_history(&self.projects[at].project, &next)?;
        self.save(at, next)?;
        Ok(out)
    }

    fn save(&mut self, at: usize, next: SetupProject) -> Result<(), WorkbookError> {
        match save(&mut self.projects[at], next) {
            // Some files may be new and some old: take the truth from disk.
            Err(e @ WorkbookError::Io { .. }) => {
                let id = self.projects[at].project.id().clone();
                // The write error matters more than a failed reload, which
                // shows as the project being gone.
                let _ = self.reload_project(&id);
                Err(e)
            }
            other => other,
        }
    }

    /// Put an imported setup where it belongs: the project it was imported
    /// into before, else one for the same car, stage and surface, else a new
    /// one. Values imported before are recognised.
    ///
    /// # Errors
    /// As [`Self::edit`].
    pub fn import(&mut self, imported: &ImportedSetup) -> Result<ImportOutcome, WorkbookError> {
        let slot = imported.context.conditions.slot();
        let values = crate::values::storable(imported.values.clone());
        let fingerprint = Fingerprint::of(&values);
        let same_car: Vec<&SetupProject> = self
            .projects()
            .filter(|p| p.context().same_car(&imported.context))
            .collect();
        // Where the game had it, which stays true if the project's target
        // is refined later (say, to "wet").
        let origin = |r: &Revision, any_name: bool| {
            matches!(&r.origin, Origin::Imported(s)
                if s.conditions.slot() == slot
                    && (any_name || (s.source == imported.source.source
                        && s.name == imported.source.name)))
        };
        for p in &same_car {
            let here = p.context().conditions.slot() == slot;
            let known = p
                .revisions()
                .iter()
                .find(|r| (here || origin(r, true)) && Fingerprint::of(&r.values) == fingerprint);
            if let Some(r) = known {
                return Ok(ImportOutcome {
                    project: p.id().clone(),
                    revision: r.id.clone(),
                    kind: ImportKind::AlreadyPresent,
                });
            }
        }
        let home = same_car
            .iter()
            .find(|p| p.revisions().iter().any(|r| origin(r, false)))
            .or_else(|| {
                same_car
                    .iter()
                    .find(|p| p.context().conditions.slot() == slot)
            })
            .map(|p| p.id().clone());
        if let Some(project) = home {
            let (revision, _) = self.edit(&project, |p, h| p.import(h, imported))?;
            return Ok(ImportOutcome {
                project,
                revision,
                kind: ImportKind::NewRevision,
            });
        }
        let name = format!(
            "{} - {}",
            imported.context.car,
            imported.context.conditions.summary()
        );
        let mut p = SetupProject::new(&*self.host, &name, imported.context.clone())?;
        let (revision, _) = p.import(&*self.host, imported)?;
        Ok(ImportOutcome {
            project: self.insert(p)?,
            revision,
            kind: ImportKind::NewProject,
        })
    }

    /// Import a package made by [`crate::export`]. If the project exists
    /// here, what is missing is added and nothing local is changed.
    ///
    /// # Errors
    /// [`WorkbookError::Package`], or as [`Self::edit`].
    pub fn import_package(&mut self, bytes: &[u8]) -> Result<PackageOutcome, WorkbookError> {
        let mut incoming = read_package(bytes)?;
        let id = incoming.id().clone();
        if let Some(mine) = self.project(&id) {
            if !mine.context().same_car(incoming.context()) {
                return Err(WorkbookError::Package(
                    "it has the id of a project here for another car".into(),
                ));
            }
            let report = self.edit(&id, |p, _| Ok(p.merge(incoming)))?;
            return Ok(PackageOutcome {
                project: id,
                merged: Some(report),
            });
        }
        incoming.detach_missing_parents(&HashSet::new());
        Ok(PackageOutcome {
            project: self.insert(incoming)?,
            merged: None,
        })
    }

    /// Write a project that is not on disk yet. It is built under a hidden
    /// name and appears with one rename.
    fn insert(&mut self, project: SetupProject) -> Result<ProjectId, WorkbookError> {
        let id = project.id().clone();
        let parent = self.root.join(PROJECTS);
        let name = format!("{}-{id}", safe_file_stem(&project.info().name));
        let (temp, dir) = (parent.join(format!(".{id}")), parent.join(name));
        if dir.exists() || self.project(&id).is_some() {
            return Err(WorkbookError::NotAllowed(format!(
                "project {id} exists already"
            )));
        }
        fs::create_dir_all(&parent).map_err(|e| WorkbookError::io(&parent, e))?;
        fs::create_dir(&temp).map_err(|e| WorkbookError::io(&temp, e))?;
        let mut loaded = Loaded {
            project: project.clone(),
            dir: temp.clone(),
            disk: BTreeMap::new(),
            written: BTreeMap::new(),
            read_only: None,
            incomplete: false,
        };
        let result = save(&mut loaded, project)
            .and_then(|()| rename(&temp, &dir).map_err(|e| WorkbookError::io(&dir, e)));
        if let Err(e) = result {
            // Only our own half-made folder; best effort.
            let _ = delete_known(&temp);
            return Err(e);
        }
        loaded.dir = dir;
        self.projects.push(loaded);
        Ok(id)
    }

    // --- archive and delete ---

    /// Move a project to the archive. Its files are not changed.
    ///
    /// # Errors
    /// [`WorkbookError::NotFound`] or [`WorkbookError::Io`].
    pub fn archive_project(&mut self, id: &ProjectId) -> Result<ArchivedProject, WorkbookError> {
        let at = self.index(id)?;
        let dir = self.projects[at].dir.clone();
        let base = dir
            .file_name()
            .map_or_else(|| id.to_string(), |n| n.to_string_lossy().into_owned());
        let archive = self.root.join(ARCHIVE);
        fs::create_dir_all(&archive).map_err(|e| WorkbookError::io(&archive, e))?;
        let mut folder = base.clone();
        let mut n = 2;
        while archive.join(&folder).symlink_metadata().is_ok() {
            folder = format!("{base}-{n}");
            n += 1;
        }
        rename(&dir, &archive.join(&folder)).map_err(|e| WorkbookError::io(&dir, e))?;
        let l = self.projects.remove(at);
        self.issues.retain(|i| !i.path.starts_with(&dir));
        Ok(ArchivedProject {
            folder,
            name: Some(l.project.info().name.clone()),
        })
    }

    /// # Errors
    /// [`WorkbookError::Io`].
    pub fn archived_projects(&self) -> Result<Vec<ArchivedProject>, WorkbookError> {
        let archive = self.root.join(ARCHIVE);
        Ok(list(&archive)?
            .into_iter()
            .filter(|(_, is_dir)| *is_dir)
            .map(|(folder, _)| ArchivedProject {
                name: read_limited(&archive.join(&folder).join(PROJECT_FILE))
                    .ok()
                    .and_then(|b| decode::<ProjectInfo>(&b, "project").ok())
                    .map(|i| i.name),
                folder,
            })
            .collect())
    }

    /// Bring an archived project back.
    ///
    /// # Errors
    /// [`WorkbookError::NotFound`], [`WorkbookError::NotAllowed`] if the
    /// project exists again, or [`WorkbookError::Io`].
    pub fn restore_project(&mut self, folder: &str) -> Result<ProjectId, WorkbookError> {
        let from = self.archived_dir(folder)?;
        // Judge it where it lies, so a refusal moves nothing.
        let Some(l) = load(&from, &mut Vec::new()) else {
            return Err(WorkbookError::NotAllowed(format!(
                "{folder} holds no readable project"
            )));
        };
        let id = l.project.id().clone();
        let to = self.root.join(PROJECTS).join(folder);
        if self.project(&id).is_some() || to.symlink_metadata().is_ok() {
            return Err(WorkbookError::NotAllowed(format!(
                "project {id} exists already"
            )));
        }
        let parent = self.root.join(PROJECTS);
        fs::create_dir_all(&parent).map_err(|e| WorkbookError::io(&parent, e))?;
        rename(&from, &to).map_err(|e| WorkbookError::io(&to, e))?;
        if let Some(l) = load(&to, &mut self.issues) {
            self.projects.push(l);
        }
        Ok(id)
    }

    /// Delete an archived project for good. Only files with the names this
    /// workbook gives its files are removed.
    ///
    /// # Errors
    /// [`WorkbookError::NotFound`] or [`WorkbookError::Io`].
    pub fn delete_archived_project(&mut self, folder: &str) -> Result<DeleteReport, WorkbookError> {
        delete_known(&self.archived_dir(folder)?)
    }

    fn archived_dir(&self, folder: &str) -> Result<PathBuf, WorkbookError> {
        // Matched against the listing, so "../x" can never reach a path.
        let archive = self.root.join(ARCHIVE);
        if list(&archive)?.iter().any(|(n, d)| *d && n == folder) {
            Ok(archive.join(folder))
        } else {
            Err(WorkbookError::not_found("archived project", folder))
        }
    }

    /// Delete an archived run for good. The telemetry file is not touched.
    ///
    /// # Errors
    /// [`WorkbookError::NotAllowed`] unless it is archived, or as
    /// [`Self::edit`].
    pub fn delete_run(&mut self, project: &ProjectId, run: &RunId) -> Result<(), WorkbookError> {
        let at = self.index(project)?;
        let mut next = self.projects[at].project.clone();
        let r = next
            .run(run)
            .ok_or_else(|| WorkbookError::not_found("run", run))?;
        if !r.archived {
            return Err(WorkbookError::NotAllowed("archive the run first".into()));
        }
        next.runs.retain(|r| r.id != *run);
        for r in &mut next.runs {
            r.traces.retain(|t| t.reference != *run);
        }
        self.save(at, next)
    }

    /// Delete an archived revision for good.
    ///
    /// # Errors
    /// [`WorkbookError::NotAllowed`] unless it is archived and nothing
    /// refers to it, or as [`Self::edit`].
    pub fn delete_revision(
        &mut self,
        project: &ProjectId,
        revision: &RevisionId,
    ) -> Result<(), WorkbookError> {
        let at = self.index(project)?;
        let l = &self.projects[at];
        let r = l.project.view(revision)?.revision;
        let refuse = |m: &str| Err(WorkbookError::NotAllowed(m.into()));
        if !r.archived {
            return refuse("archive the revision first");
        }
        if l.project.runs().iter().any(|x| x.is_on(revision)) {
            return refuse("runs were driven on this revision");
        }
        if l.project.children(revision).next().is_some() {
            return refuse("other revisions are based on this one");
        }
        if l.incomplete {
            return refuse("some files of this project could not be read and may refer to it");
        }
        let mut next = l.project.clone();
        next.revisions.retain(|x| x.id != *revision);
        self.save(at, next)
    }

    fn index(&self, id: &ProjectId) -> Result<usize, WorkbookError> {
        self.projects
            .iter()
            .position(|l| l.project.id() == id)
            .ok_or_else(|| WorkbookError::not_found("project", id))
    }
}

/// An edit may add records but not lose one or alter a snapshot, whatever
/// the closure did.
fn keeps_history(old: &SetupProject, new: &SetupProject) -> Result<(), WorkbookError> {
    let kept = old.id() == new.id()
        && old.revisions().iter().all(|o| {
            new.revision(&o.id)
                .is_some_and(|n| n.values == o.values && n.parent == o.parent)
        })
        && old.runs().iter().all(|o| new.run(&o.id).is_some());
    if kept {
        Ok(())
    } else {
        Err(WorkbookError::NotAllowed(
            "an edit cannot remove records or change the values of a revision".into(),
        ))
    }
}

// ------------------------------------------------------------------ writing

fn revision_path(r: &Revision) -> String {
    format!("{REVISIONS}/r{:04}-{}.json", r.number, r.id)
}

fn run_path(r: &Run) -> String {
    format!("{RUNS}/{}.json", r.id)
}

fn encode<T: Serialize>(kind: &str, record: &T) -> Result<Vec<u8>, WorkbookError> {
    #[derive(Serialize)]
    struct Envelope<'a, T> {
        schema: u32,
        kind: &'a str,
        #[serde(flatten)]
        record: &'a T,
    }
    let mut bytes = serde_json::to_vec_pretty(&Envelope {
        schema: SCHEMA_VERSION,
        kind,
        record,
    })
    .map_err(|e| WorkbookError::Encode(e.to_string()))?;
    bytes.push(b'\n');
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(WorkbookError::Encode("larger than 16 MiB".into()));
    }
    Ok(bytes)
}

/// All files of a project, in an order where each only refers to earlier
/// ones, so an interrupted save leaves no dangling reference.
fn encode_all(p: &SetupProject) -> Result<Vec<(String, Vec<u8>)>, WorkbookError> {
    let mut out = vec![(PROJECT_FILE.to_string(), encode("project", &p.info)?)];
    for r in &p.revisions {
        out.push((revision_path(r), encode("revision", r)?));
    }
    for r in &p.runs {
        out.push((run_path(r), encode("run", r)?));
    }
    Ok(out)
}

/// Bring the folder from `loaded.project` to `next`.
fn save(loaded: &mut Loaded, next: SetupProject) -> Result<(), WorkbookError> {
    if let Some(reason) = &loaded.read_only {
        return Err(WorkbookError::ReadOnly {
            reason: reason.clone(),
        });
    }
    let files = encode_all(&next)?;
    let changes = disk_changes(loaded)?;
    if !changes.is_empty() {
        return Err(WorkbookError::ChangedOnDisk {
            paths: changes.iter().map(|c| c.path().to_path_buf()).collect(),
        });
    }
    let keep: HashSet<&String> = files.iter().map(|f| &f.0).collect();
    let gone: Vec<String> = loaded
        .written
        .keys()
        .filter(|k| !keep.contains(k))
        .cloned()
        .collect();
    for (name, bytes) in &files {
        let hash = fnv1a(bytes);
        if loaded.written.get(name) == Some(&hash) {
            continue;
        }
        let path = loaded.dir.join(name);
        write_atomic(&path, bytes).map_err(|e| WorkbookError::io(&path, e))?;
        loaded.disk.insert(name.clone(), hash);
        loaded.written.insert(name.clone(), hash);
    }
    for name in gone {
        let path = loaded.dir.join(&name);
        fs::remove_file(&path).map_err(|e| WorkbookError::io(&path, e))?;
        loaded.disk.remove(&name);
        loaded.written.remove(&name);
    }
    loaded.project = next;
    Ok(())
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("path has no folder"))?;
    fs::create_dir_all(dir)?;
    let temp = path.with_extension("json.tmp");
    // Ours by name, so a leftover from a crash may be replaced; removing it
    // first avoids writing through a link.
    match fs::remove_file(&temp) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let result = (|| {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
        return result;
    }
    // Makes the rename itself durable. Windows cannot open a folder this
    // way and does not need it.
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}

/// std's rename replaces an existing file on Windows too, but fails there
/// while a virus scanner or indexer holds either file open. That passes in
/// moments, so try again briefly.
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let mut tries = if cfg!(windows) { 10 } else { 0 };
    loop {
        match fs::rename(from, to) {
            Err(e) if tries > 0 && e.kind() == io::ErrorKind::PermissionDenied => {
                tries -= 1;
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            other => return other,
        }
    }
}

// ------------------------------------------------------------------ reading

/// `(name, is a real folder)`, sorted. A missing folder is empty. Links are
/// not followed.
fn list(dir: &Path) -> Result<Vec<(String, bool)>, WorkbookError> {
    let entries = match fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        other => other.map_err(|e| WorkbookError::io(dir, e))?,
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| WorkbookError::io(dir, e))?;
        let kind = entry.file_type().map_err(|e| WorkbookError::io(dir, e))?;
        // A name that is not Unicode is not one of ours.
        if let Ok(name) = entry.file_name().into_string() {
            out.push((name, kind.is_dir()));
        }
    }
    out.sort();
    Ok(out)
}

fn read_limited(path: &Path) -> Result<Vec<u8>, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("not a regular file".into());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err("larger than 16 MiB".into());
    }
    Ok(bytes)
}

type Tree = BTreeMap<String, Result<Vec<u8>, String>>;

/// Every JSON file where the workbook keeps them, by relative path.
fn read_tree(dir: &Path) -> Result<Tree, WorkbookError> {
    let mut out = Tree::new();
    for (sub, prefix) in [("", ""), (REVISIONS, "revisions/"), (RUNS, "runs/")] {
        let folder = if sub.is_empty() {
            dir.to_path_buf()
        } else {
            dir.join(sub)
        };
        if !sub.is_empty() {
            match fs::symlink_metadata(&folder) {
                Ok(m) if !m.is_dir() => {
                    out.insert(sub.to_string(), Err("not a folder".into()));
                    continue;
                }
                _ => {}
            }
        }
        for (name, is_dir) in list(&folder)? {
            let json = Path::new(&name)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("json"));
            if json && !is_dir {
                out.insert(format!("{prefix}{name}"), read_limited(&folder.join(&name)));
            }
        }
    }
    Ok(out)
}

fn hashes(tree: &Tree) -> BTreeMap<String, u128> {
    tree.iter()
        .map(|(k, v)| {
            let h = match v {
                Ok(b) => fnv1a(b),
                Err(m) => !fnv1a(m.as_bytes()),
            };
            (k.clone(), h)
        })
        .collect()
}

fn disk_changes(l: &Loaded) -> Result<Vec<DiskChange>, WorkbookError> {
    let now = hashes(&read_tree(&l.dir)?);
    let mut out = Vec::new();
    for (name, hash) in &now {
        match l.disk.get(name) {
            None => out.push(DiskChange::Added(l.dir.join(name))),
            Some(h) if h != hash => out.push(DiskChange::Modified(l.dir.join(name))),
            Some(_) => {}
        }
    }
    out.extend(
        l.disk
            .keys()
            .filter(|k| !now.contains_key(*k))
            .map(|k| DiskChange::Removed(l.dir.join(k))),
    );
    Ok(out)
}

fn decode<T: DeserializeOwned>(bytes: &[u8], kind: &str) -> Result<T, IssueKind> {
    let damaged = |m: String| IssueKind::Damaged(m);
    // Notepad may add a byte order mark.
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let mut v: Value = serde_json::from_slice(bytes).map_err(|e| damaged(e.to_string()))?;
    let map = v
        .as_object_mut()
        .ok_or_else(|| damaged("not a JSON object".into()))?;
    let schema = map
        .remove("schema")
        .and_then(|s| s.as_u64())
        .filter(|s| *s > 0)
        .ok_or_else(|| damaged("no schema version".into()))?;
    if schema > u64::from(SCHEMA_VERSION) {
        return Err(IssueKind::NewerSchema { found: schema });
    }
    let found = map.remove("kind");
    if found.as_ref().and_then(Value::as_str) != Some(kind) {
        return Err(damaged(format!("not a {kind} file")));
    }
    serde_json::from_value(v).map_err(|e| damaged(e.to_string()))
}

/// Load one project folder. `None` if nothing in it identifies a project.
fn load(dir: &Path, issues: &mut Vec<LoadIssue>) -> Option<Loaded> {
    let mut issue = |name: &str, kind: IssueKind| {
        issues.push(LoadIssue {
            path: dir.join(name),
            kind,
        });
    };
    let mut tree = match read_tree(dir) {
        Ok(t) => t,
        Err(e) => {
            issue("", IssueKind::Damaged(e.to_string()));
            return None;
        }
    };
    let disk = hashes(&tree);

    let info_file = tree
        .remove(PROJECT_FILE)
        .unwrap_or_else(|| Err("missing".into()));
    let info: Result<ProjectInfo, IssueKind> = info_file
        .map_err(IssueKind::Damaged)
        .and_then(|b| decode(&b, "project"))
        .and_then(|i: ProjectInfo| match i.validate() {
            Ok(()) => Ok(i),
            Err(e) => Err(IssueKind::Damaged(e.to_string())),
        });
    let mut project_id = info.as_ref().ok().map(|i| i.id.clone());

    let mut revisions: Vec<Revision> = Vec::new();
    let mut runs: Vec<Run> = Vec::new();
    let mut incomplete = info.is_err();
    let mut reserved_number = 0;
    for (name, content) in tree {
        let result = content.map_err(IssueKind::Damaged).and_then(|bytes| {
            if name.starts_with("revisions/") {
                let r: Revision = decode(&bytes, "revision")?;
                r.validate()
                    .map_err(|e| IssueKind::Damaged(e.to_string()))?;
                belongs(&name, &revision_path(&r), &r.project, &mut project_id)?;
                revisions.push(r);
            } else if name.starts_with("runs/") {
                let r: Run = decode(&bytes, "run")?;
                r.validate()
                    .map_err(|e| IssueKind::Damaged(e.to_string()))?;
                belongs(&name, &run_path(&r), &r.project, &mut project_id)?;
                runs.push(r);
            } else {
                return Err(IssueKind::Misplaced("not a workbook file".into()));
            }
            Ok(())
        });
        if let Err(kind) = result {
            incomplete = true;
            reserved_number = reserved_number.max(number_in(&name));
            issue(&name, kind);
        }
    }

    for r in &revisions {
        if !r.is_intact() {
            issue(&revision_path(r), IssueKind::ValuesEdited);
        }
        if let Some(p) = &r.parent {
            if !revisions.iter().any(|x| x.id == *p) {
                let m = format!("the parent {p} of {} is not available", r.label());
                issue(&revision_path(r), IssueKind::MissingReference(m));
            }
        }
    }
    for r in &runs {
        if let Some(l) = &r.link {
            if !revisions.iter().any(|x| x.id == l.revision) {
                let m = format!("the revision {} of this run is not available", l.revision);
                issue(&run_path(r), IssueKind::MissingReference(m));
            }
        }
    }

    // Saving would write through a link to wherever it points.
    let blocked = [REVISIONS, RUNS]
        .into_iter()
        .find(|sub| disk.contains_key(*sub))
        .map(|sub| format!("{sub} is a link or file, not a folder"));
    let (info, read_only) = match info {
        Ok(i) => (i, blocked),
        Err(kind) => {
            let stand_in = project_id.and_then(|id| stand_in(dir, id, &revisions));
            let why = LoadIssue {
                path: PathBuf::from(PROJECT_FILE),
                kind: kind.clone(),
            };
            issue(PROJECT_FILE, kind);
            (stand_in?, Some(why.to_string()))
        }
    };
    let mut project = SetupProject::from_parts(info, revisions, runs);
    project.reserved_number = reserved_number;
    let written = encode_all(&project)
        .ok()?
        .into_iter()
        .map(|(n, b)| (n, fnv1a(&b)))
        .collect();
    Some(Loaded {
        project,
        dir: dir.to_path_buf(),
        disk,
        written,
        read_only,
        incomplete,
    })
}

/// A record must sit under the name the workbook would give it. This is what
/// keeps "run-1 - Copy.json" from loading twice, or a hostile id from
/// steering a later write.
fn belongs(
    name: &str,
    expected: &str,
    owner: &ProjectId,
    project: &mut Option<ProjectId>,
) -> Result<(), IssueKind> {
    if name != expected {
        return Err(IssueKind::Misplaced(format!(
            "it should be named {expected}"
        )));
    }
    if project.get_or_insert_with(|| owner.clone()) != owner {
        return Err(IssueKind::Misplaced("it belongs to another project".into()));
    }
    Ok(())
}

/// `r0012-...` in a revision's file name, 0 if there is none.
fn number_in(name: &str) -> u32 {
    name.strip_prefix("revisions/r")
        .and_then(|n| n.split('-').next())
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

/// Project details good enough to show the revisions of a project whose
/// `project.json` is unreadable. Never saved.
fn stand_in(dir: &Path, id: ProjectId, revisions: &[Revision]) -> Option<ProjectInfo> {
    let first = revisions.first()?;
    let car = revisions.iter().find_map(|r| r.values.car.clone());
    let conditions = match &first.origin {
        Origin::Imported(s) => s.conditions.clone(),
        _ => Conditions::default(),
    };
    let sim = match first.values.source.as_str() {
        sde_setup::acr::SOURCE => Sim::AcRally,
        sde_setup::rbr::SOURCE => Sim::Rbr,
        other => Sim::from(other),
    };
    Some(ProjectInfo {
        id,
        name: dir.file_name()?.to_string_lossy().into_owned(),
        context: Context::new(car.unwrap_or_else(|| "unknown".into()), sim, conditions),
        created_at: revisions
            .iter()
            .map(|r| r.created_at)
            .min()
            .unwrap_or(Timestamp::from_unix(0)),
        notes: String::new(),
        open_questions: Vec::new(),
        constraints: Vec::new(),
        extra: Extra::new(),
    })
}

// ----------------------------------------------------------------- deleting

/// Whether the workbook itself gives files this name in this place.
fn is_ours(folder: &str, name: &str) -> bool {
    let name = name.strip_suffix(".tmp").unwrap_or(name);
    let Some(stem) = name.strip_suffix(".json") else {
        return false;
    };
    match folder {
        "" => stem == "project",
        REVISIONS => stem
            .strip_prefix('r')
            .and_then(|s| s.split_once('-'))
            .is_some_and(|(n, id)| {
                n.len() >= 4
                    && n.bytes().all(|b| b.is_ascii_digit())
                    && RevisionId::try_from(id.to_string()).is_ok()
            }),
        RUNS => RunId::try_from(stem.to_string()).is_ok(),
        _ => false,
    }
}

/// Remove our files from a project folder, then the folders if that emptied
/// them. Never recursive, never through a link.
fn delete_known(dir: &Path) -> Result<DeleteReport, WorkbookError> {
    let mut report = DeleteReport::default();
    for sub in [REVISIONS, RUNS, ""] {
        let folder = if sub.is_empty() {
            dir.to_path_buf()
        } else {
            dir.join(sub)
        };
        match fs::symlink_metadata(&folder) {
            Ok(m) if m.is_dir() => {}
            // Absent, or a link that the top-level pass reports as foreign.
            _ => continue,
        }
        for (name, is_dir) in list(&folder)? {
            let path = folder.join(&name);
            if !is_dir && is_ours(sub, &name) {
                fs::remove_file(&path).map_err(|e| WorkbookError::io(&path, e))?;
                report.files_removed += 1;
            } else if !(sub.is_empty() && is_dir && (name == REVISIONS || name == RUNS)) {
                report.left_in_place.push(path);
            }
        }
        // Fails while something is left inside, which is the point.
        let _ = fs::remove_dir(&folder);
    }
    Ok(report)
}

/// A file name (without extension) made from free text, safe on Windows,
/// macOS and Linux: letters, digits and single dashes, lower case, at most
/// 60 bytes, never empty and never a reserved device name.
#[must_use]
pub fn safe_file_stem(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars().flat_map(char::to_lowercase) {
        if c.is_alphabetic() || c.is_ascii_digit() {
            if out.len() + c.len_utf8() > 60 {
                break;
            }
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-');
    let numbered = |p: &str| {
        out.strip_prefix(p)
            .is_some_and(|r| r.len() == 1 && r.as_bytes()[0].is_ascii_digit())
    };
    if out.is_empty() {
        "setup".to_string()
    } else if matches!(out, "con" | "prn" | "aux" | "nul") || numbered("com") || numbered("lpt") {
        format!("{out}-setup")
    } else {
        out.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_are_safe_everywhere() {
        for (text, want) in [
            ("Gravel Short", "gravel-short"),
            ("../../etc/passwd", "etc-passwd"),
            ("C:\\x\\y?.json", "c-x-y-json"),
            ("CON", "con-setup"),
            ("Lpt1", "lpt1-setup"),
            ("com10", "com10"),
            ("...", "setup"),
            ("", "setup"),
            ("Jyväskylä", "jyväskylä"),
            ("a\0b\u{202e}c", "a-b-c"),
        ] {
            assert_eq!(safe_file_stem(text), want, "{text:?}");
        }
        assert!(safe_file_stem(&"é".repeat(500)).len() <= 60);
    }

    #[test]
    fn only_our_own_file_names_count_as_ours() {
        assert!(is_ours("", "project.json"));
        assert!(is_ours(REVISIONS, "r0001-rev-0af.json"));
        assert!(is_ours(RUNS, "run-1.json.tmp"));
        for (folder, name) in [
            ("", "notes.json"),
            ("", "run-1.json"),
            (REVISIONS, "rev-1.json"),
            (REVISIONS, "r0001-rev-1 - Copy.json"),
            (RUNS, "run-1.ld"),
        ] {
            assert!(!is_ours(folder, name), "{folder}/{name}");
        }
    }
}
