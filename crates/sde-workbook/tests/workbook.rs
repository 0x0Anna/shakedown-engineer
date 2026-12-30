//! The workbook on a real folder: the whole workflow, and what happens when
//! files are damaged, changed by others, hostile or from the future.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use sde_acr::savegame::SavedSetup;
use sde_setup::SetupValue::{Number, Text};
use sde_workbook::query::{self, Caveat, CoverageState};
use sde_workbook::{export, import, suggest};
use sde_workbook::{
    Condition, Context, DeltaSign, DiskChange, DriverFeedback, ImportKind, IssueKind, LinkMethod,
    Metric, Phase, PhaseFeedback, ProjectId, RevisionDetails, RevisionId, RunDetails, RunId,
    SequenceHost, Sim, StageTime, Status, Symptom, TraceComparison, Workbook, WorkbookError,
};

/// A folder of its own, removed at the end.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "sde-workbook-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    /// Every file below, relative, sorted.
    fn files(&self) -> Vec<PathBuf> {
        fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
            for e in fs::read_dir(dir).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    walk(&p, out);
                } else {
                    out.push(p);
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.0, &mut out);
        out.sort();
        out
    }

    fn file(&self, part: &str) -> PathBuf {
        self.files()
            .into_iter()
            .find(|p| p.to_string_lossy().replace('\\', "/").contains(part))
            .unwrap_or_else(|| panic!("no {part}"))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// `seed` keeps the ids of two workbooks apart.
fn open(root: &Path, seed: u32) -> Workbook {
    let host = SequenceHost::new(1_700_000_000 + seed);
    // Burn ids so a reopened workbook does not hand out used ones.
    for _ in 0..seed {
        use sde_workbook::{Host, IdKind};
        host.unique(IdKind::Run);
    }
    Workbook::open_with(root, Box::new(host)).unwrap()
}

fn saved(name: &str, stage: &str) -> SavedSetup {
    SavedSetup {
        name: name.into(),
        author: "Alex".into(),
        saved_ticks: 639_000_000_000_000_000,
        game_version: "0.7".into(),
        car_id: "SkodaFabiaRSRally2".into(),
        stage: stage.into(),
        surface: Some("Gravel".into()),
        entries: [
            ("Axles.Front.ARBStiffness", "3.000000"),
            ("Axles.Rear.ARBStiffness", "2.000000"),
            ("Wheels.FrontLeft.TyrePressure", "31.000000"),
            ("Wheels.FrontRight.TyrePressure", "31.000000"),
            ("Brakes.FrontLeft.PadCompound", "(Pads:Type00_Soft)"),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .into(),
    }
}

fn because(reason: &str) -> RevisionDetails {
    RevisionDetails {
        author: "Eng".into(),
        reason: reason.into(),
        expected_effect: "More front grip".into(),
    }
}

/// One project with the imported revision, a child, and a linked run.
fn sample(root: &Path) -> (ProjectId, RevisionId, RevisionId, RunId) {
    let mut wb = open(root, 0);
    let got = wb
        .import(&import::acr_saved(&saved("Gravel", "GreeceS4Loutraki")))
        .unwrap();
    let (b, run) = wb
        .edit(&got.project, |p, h| {
            let mut d = p.draft(&got.revision)?;
            d.set("Axles", "Front.ARBStiffness", Number(2.0))?;
            let b = p.commit(h, &d, because("push"))?;
            let run = p.add_run(h, RunDetails::default())?;
            p.link_run(h, &run, &b, LinkMethod::UserSelected, "", "")?;
            Ok((b, run))
        })
        .unwrap();
    (got.project, got.revision, b, run)
}

#[test]
fn whole_workflow() {
    let dir = Folder::new();
    let mut wb = open(&dir.0, 0);
    let imported = import::acr_saved(&saved("Gravel", "GreeceS4Loutraki"));
    let first = wb.import(&imported).unwrap();
    assert_eq!(first.kind, ImportKind::NewProject);
    let (project, base) = (first.project, first.revision);
    let before = dir.files();
    let again = wb.import(&imported).unwrap();
    assert_eq!(
        (again.kind, &again.revision),
        (ImportKind::AlreadyPresent, &base)
    );
    assert_eq!(dir.files(), before);

    // Two branches from the import.
    let (soft, low) = wb
        .edit(&project, |p, h| {
            let mut c = p.context().clone();
            c.conditions.condition = Some(Condition::Dry);
            p.set_context(c)?;
            let mut d = p.draft(&base)?;
            d.set("Axles", "Front.ARBStiffness", Number(2.0))?;
            let soft = p.commit(h, &d, because("Pushes mid-corner"))?;
            let mut d = p.draft(&base)?;
            d.set_linked("Wheels", "FrontLeft.TyrePressure", Number(29.0))?;
            assert_eq!(d.diff().change_count(), 2);
            Ok((soft, p.commit(h, &d, because("Wheelspin"))?))
        })
        .unwrap();

    // The refined target does not make a re-import look new.
    assert_eq!(
        wb.import(&imported).unwrap().kind,
        ImportKind::AlreadyPresent
    );

    // Runs with feedback on the import and on one branch.
    let conditions = wb.project(&project).unwrap().context().conditions.clone();
    let runs = wb
        .edit(&project, |p, h| {
            let mut ids = Vec::new();
            for (rev, time, balance) in [
                (&base, 201.0, 2),
                (&base, 202.0, 2),
                (&soft, 198.0, 1),
                (&soft, 199.0, 0),
            ] {
                let mut mid = PhaseFeedback::new(Phase::MidCorner);
                mid.balance = Some(balance);
                mid.symptoms = vec![Symptom::Wheelspin];
                mid.distance_m = Some(1200.0);
                let run = p.add_run(
                    h,
                    RunDetails {
                        conditions: conditions.clone(),
                        telemetry: Some("/logs/run.ld".into()),
                        stage_time: Some(StageTime::entered(time)),
                        metrics: vec![Metric::new(
                            "tyres.balance",
                            "Tyres",
                            "Balance (+ understeer)",
                            "deg",
                            f64::from(balance) + 0.1,
                        )],
                        feedback: Some(DriverFeedback {
                            phases: vec![mid],
                            overall: Some(6),
                            ..DriverFeedback::default()
                        }),
                        ..RunDetails::default()
                    },
                )?;
                p.link_run(h, &run, rev, LinkMethod::UserSelected, "Alex", "")?;
                ids.push(run);
            }
            p.set_trace(
                &ids[2],
                TraceComparison {
                    reference: ids[0].clone(),
                    delta_s: -3.0,
                    sign: DeltaSign::OtherMinusReference,
                    overlap_m: 5210.0,
                    reference_distance_derived: false,
                    other_distance_derived: false,
                },
            )?;
            Ok(ids)
        })
        .unwrap();

    // Compare. The stage id names no direction, and that is said.
    let p = wb.project(&project).unwrap();
    let c = query::compare(p.view(&base).unwrap(), p.view(&soft).unwrap());
    assert_eq!(c.parameters_changed, 1);
    let g = &c.groups[0];
    assert_eq!(g.times[0].seconds.delta(), -3.0);
    assert_eq!((g.left_runs.len(), g.right_runs.len()), (2, 2));
    assert_eq!(g.caveats, [Caveat::DirectionNotRecorded]);
    assert_eq!(g.traces.len(), 1);

    let plan = suggest::suggest(p.view(&base).unwrap());
    assert!(plan.experiments[0].because[0].contains("understeer +2"));

    // Approve, and find it again.
    wb.edit(&project, |p, h| {
        p.set_status(h, &low, Status::Rejected, "Eng", "no gain")?;
        p.set_status(h, &soft, Status::Approved, "Eng", "faster twice")
    })
    .unwrap();
    let target = wb.project(&project).unwrap().context().clone();
    let best = &query::find_baselines(wb.projects(), &target)[0];
    assert_eq!(best.revision, soft);
    let matrix = query::coverage(wb.projects(), &[]);
    assert_eq!(matrix.rows[0].cells[0].state, CoverageState::Approved);

    // Export.
    let p = wb.project(&project).unwrap();
    let sheet = export::service_sheet(p.view(&soft).unwrap());
    for want in [
        "| Status | approved |",
        "Changes from R1",
        "3 -> 2 (-1)",
        "**Reason:** Pushes mid-corner",
        "mid-corner: understeer +1",
        "1.10 deg (understeer)",
        "3:18.000 (entered by the user)",
        "over 5210 m",
        "positive means the other run is slower",
    ] {
        assert!(sheet.contains(want), "missing {want:?} in\n{sheet}");
    }
    let csv = export::values_csv(&p.revision(&soft).unwrap().values);
    assert!(csv.contains("Wheels,FrontLeft.TyrePressure,Front Left Tyre Pressure,31,psi\r\n"));
    let package = export::package_project(wb.host(), p).unwrap();

    // Reload gives exactly the same, and does not rewrite anything.
    let reloaded = open(&dir.0, 900);
    assert_eq!(reloaded.issues(), []);
    assert_eq!(reloaded.project(&project), wb.project(&project));
    assert_eq!(reloaded.project(&project).unwrap().runs().len(), runs.len());

    // A colleague gets the package, works on it, and sends it back.
    let other_dir = Folder::new();
    let mut other = open(&other_dir.0, 500);
    assert!(other
        .import_package(package.as_bytes())
        .unwrap()
        .merged
        .is_none());
    let twice = other.import_package(package.as_bytes()).unwrap();
    assert_eq!(twice.merged.unwrap().kept_local, Vec::<String>::new());
    other
        .edit(&project, |p, h| {
            let mut d = p.draft(&soft)?;
            d.set(
                "Brakes",
                "FrontLeft.PadCompound",
                Text("Type01_Hard".into()),
            )?;
            p.commit(h, &d, because("Fade"))
        })
        .unwrap();
    let back = export::package_project(other.host(), other.project(&project).unwrap()).unwrap();
    let merged = wb.import_package(back.as_bytes()).unwrap().merged.unwrap();
    assert_eq!(merged.added_revisions.len(), 1);
    assert_eq!(merged.kept_local, Vec::<String>::new());
    let p = wb.project(&project).unwrap();
    assert_eq!(
        p.run(&runs[0]).unwrap().details.telemetry.as_deref(),
        Some("/logs/run.ld")
    );
}

#[test]
fn a_changed_game_save_continues_the_line_and_another_stage_starts_one() {
    let dir = Folder::new();
    let mut wb = open(&dir.0, 0);
    let mut s = saved("Gravel", "GreeceS4Loutraki");
    let a = wb.import(&import::acr_saved(&s)).unwrap();
    s.entries[0].1 = "4.000000".into();
    let b = wb.import(&import::acr_saved(&s)).unwrap();
    assert_eq!((b.kind, &b.project), (ImportKind::NewRevision, &a.project));
    let p = wb.project(&a.project).unwrap();
    assert_eq!(p.revision(&b.revision).unwrap().parent, Some(a.revision));
    s.stage = "SwedenS1".into();
    assert_eq!(
        wb.import(&import::acr_saved(&s)).unwrap().kind,
        ImportKind::NewProject
    );
}

#[test]
fn a_corrupt_revision_is_reported_and_kept() {
    let dir = Folder::new();
    let (project, a, b, _) = sample(&dir.0);
    let path = dir.file("r0002-");
    fs::write(&path, b"{ half a fi").unwrap();

    let mut wb = open(&dir.0, 100);
    let p = wb.project(&project).unwrap();
    assert!(p.revision(&a).is_some() && p.revision(&b).is_none());
    assert_eq!(p.runs().len(), 1);
    assert!(wb
        .issues()
        .iter()
        .any(|i| i.path == path && matches!(i.kind, IssueKind::Damaged(_))));
    assert!(wb
        .issues()
        .iter()
        .any(|i| matches!(i.kind, IssueKind::MissingReference(_))));

    // Work goes on around it, under a fresh number.
    let c = wb
        .edit(&project, |p, h| {
            let mut d = p.draft(&a)?;
            d.set("Axles", "Front.ARBStiffness", Number(9.0))?;
            p.commit(h, &d, because("x"))
        })
        .unwrap();
    let p = wb.project(&project).unwrap();
    assert_eq!(p.revision(&c).unwrap().number, 3);
    assert_eq!(fs::read(&path).unwrap(), b"{ half a fi");
    // Something unreadable may depend on it.
    wb.edit(&project, |p, _| p.set_revision_archived(&c, true))
        .unwrap();
    assert!(wb.delete_revision(&project, &c).is_err());
}

#[test]
fn a_corrupt_project_file_leaves_the_revisions_readable() {
    let dir = Folder::new();
    let (project, a, ..) = sample(&dir.0);
    let path = dir.file("project.json");
    fs::write(&path, b"").unwrap();
    let mut wb = open(&dir.0, 100);
    assert!(wb.read_only_reason(&project).is_some());
    let p = wb.project(&project).unwrap();
    assert!(p.revision(&a).is_some());
    assert_eq!(p.context().car, "SkodaFabiaRSRally2");
    assert_eq!(p.context().sim, Sim::AcRally);
    assert!(matches!(
        wb.edit(&project, |p, _| p.rename("x")),
        Err(WorkbookError::ReadOnly { .. })
    ));
    assert_eq!(fs::read(&path).unwrap(), b"");
}

#[test]
fn files_from_a_newer_version_are_never_overwritten() {
    let dir = Folder::new();
    let (project, ..) = sample(&dir.0);
    for part in ["run-", "project.json"] {
        let path = dir.file(&format!("/{part}"));
        let text = fs::read_to_string(&path)
            .unwrap()
            .replace("\"schema\": 1", "\"schema\": 2");
        fs::write(&path, &text).unwrap();
        let mut wb = open(&dir.0, 100);
        assert!(wb
            .issues()
            .iter()
            .any(|i| i.path == path && i.kind == IssueKind::NewerSchema { found: 2 }));
        let edit = wb.edit(&project, |p, _| {
            p.set_notes("touched");
            Ok(())
        });
        assert_eq!(edit.is_ok(), part == "run-");
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }
}

#[test]
fn unknown_fields_survive_a_save() {
    let dir = Folder::new();
    let (project, a, ..) = sample(&dir.0);
    let path = dir.file("r0001-");
    let text = fs::read_to_string(&path).unwrap();
    fs::write(
        &path,
        text.replacen("\"number\"", "\"mood\": \"good\", \"number\"", 1),
    )
    .unwrap();
    let mut wb = open(&dir.0, 100);
    assert_eq!(wb.issues(), []);
    wb.edit(&project, |p, h| {
        p.set_status(h, &a, Status::Testing, "", "")
    })
    .unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("\"mood\": \"good\"") && text.contains("testing"));
}

#[test]
fn a_change_by_another_program_refuses_the_save() {
    let dir = Folder::new();
    let (project, a, b, _) = sample(&dir.0);
    let mut one = open(&dir.0, 100);
    let mut two = open(&dir.0, 200);
    two.edit(&project, |p, h| {
        p.set_status(h, &a, Status::Approved, "", "")
    })
    .unwrap();
    let before = one.project(&project).unwrap().clone();
    let changes = one.disk_changes(&project).unwrap();
    assert_eq!(changes, [DiskChange::Modified(dir.file("r0001-"))]);
    // Even though this edit touches another file.
    let r = one.edit(&project, |p, h| {
        p.set_status(h, &b, Status::Approved, "", "")
    });
    assert!(matches!(r, Err(WorkbookError::ChangedOnDisk { .. })));
    assert_eq!(one.project(&project), Some(&before));

    one.reload_project(&project).unwrap();
    let out = one
        .edit(&project, |p, h| {
            p.set_status(h, &b, Status::Approved, "", "")
        })
        .unwrap();
    assert_eq!(out.superseded, [a]);
    assert!(!dir
        .files()
        .iter()
        .any(|f| f.to_string_lossy().contains(".tmp")));
}

#[test]
fn hand_edited_values_and_copies_are_noticed() {
    let dir = Folder::new();
    let (project, ..) = sample(&dir.0);
    let path = dir.file("r0001-");
    fs::copy(&path, path.with_file_name("r0001 - Copy.json")).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    fs::write(&path, text.replace("31.0", "30.0")).unwrap();
    let wb = open(&dir.0, 100);
    let kinds: Vec<_> = wb.issues().iter().map(|i| &i.kind).collect();
    assert!(kinds.contains(&&IssueKind::ValuesEdited), "{kinds:?}");
    assert!(kinds.iter().any(|k| matches!(k, IssueKind::Misplaced(_))));
    assert_eq!(wb.project(&project).unwrap().revisions().len(), 2);
}

#[test]
fn hostile_names_stay_inside_the_folder() {
    let dir = Folder::new();
    let root = dir.0.join("book");
    let mut wb = open(&root, 0);
    for name in ["../../evil", "CON", "a:b*c?", "x\0y", "...", "NUL.txt"] {
        wb.create_project(name, Context::new(name, Sim::Rbr, Default::default()))
            .unwrap();
    }
    // Same letters in another case must not meet in one folder.
    let c = || Context::new("car", Sim::Rbr, Default::default());
    wb.create_project("Greece", c()).unwrap();
    wb.create_project("GREECE", c()).unwrap();
    assert!(wb.create_project(" ", c()).is_err());
    assert_eq!(dir.files().len(), 8);
    for f in dir.files() {
        assert!(f.starts_with(root.join("projects")), "{f:?}");
    }
    assert_eq!(open(&root, 100).projects().count(), 8);
    for folder in ["..", "../projects", ".", ""] {
        assert!(wb.delete_archived_project(folder).is_err());
        assert!(wb.restore_project(folder).is_err());
    }
}

#[test]
fn deleting_goes_through_the_archive_and_spares_foreign_files() {
    let dir = Folder::new();
    let (project, ..) = sample(&dir.0);
    let mut wb = open(&dir.0, 100);
    let gone = wb.archive_project(&project).unwrap();
    assert!(wb.project(&project).is_none());
    assert_eq!(wb.archived_projects().unwrap(), std::slice::from_ref(&gone));
    assert_eq!(dir.files().len(), 4);

    assert_eq!(wb.restore_project(&gone.folder).unwrap(), project);
    assert_eq!(wb.issues(), []);
    assert_eq!(wb.project(&project).unwrap().revisions().len(), 2);

    let gone = wb.archive_project(&project).unwrap();
    let mine = dir
        .0
        .join("archive")
        .join(&gone.folder)
        .join("my notes.txt");
    fs::write(&mine, "keep").unwrap();
    let report = wb.delete_archived_project(&gone.folder).unwrap();
    assert_eq!(report.files_removed, 4);
    assert_eq!(report.left_in_place, std::slice::from_ref(&mine));
    assert_eq!(dir.files(), [mine]);
}

#[test]
fn runs_and_revisions_are_deleted_only_when_nothing_needs_them() {
    let dir = Folder::new();
    let (project, a, b, run) = sample(&dir.0);
    let mut wb = open(&dir.0, 100);
    assert!(wb.delete_run(&project, &run).is_err());
    wb.edit(&project, |p, _| {
        p.set_run_archived(&run, true)?;
        p.set_revision_archived(&a, true)?;
        p.set_revision_archived(&b, true)
    })
    .unwrap();
    assert!(wb.delete_revision(&project, &a).is_err()); // has a child
    assert!(wb.delete_revision(&project, &b).is_err()); // has a run
    wb.delete_run(&project, &run).unwrap();
    wb.delete_revision(&project, &b).unwrap();
    wb.delete_revision(&project, &a).unwrap();
    assert_eq!(dir.files().len(), 1);
    assert_eq!(open(&dir.0, 200).issues(), []);
}

#[test]
fn an_lsp_import_needs_values() {
    let dir = Folder::new();
    let path = dir.0.join("Tarmac.lsp");
    fs::write(&path, "((\"CarSetup\"\n Car (\"Car\"\n FrontRollBarStiffness 16000.0\n FrontRollBarStiffness\n )\n ))").unwrap();
    let i = import::rbr_lsp(&path, "Fabia", Default::default()).unwrap();
    assert_eq!((i.context.sim, i.values.entry_count()), (Sim::Rbr, 1));
    assert_eq!(i.source.file_name.as_deref(), Some("Tarmac.lsp"));
    fs::write(&path, "not a setup").unwrap();
    assert!(import::rbr_lsp(&path, "Fabia", Default::default()).is_err());
    assert!(import::acr_save(&path).is_err());
}

#[cfg(unix)]
#[test]
fn links_are_not_followed() {
    let dir = Folder::new();
    let (project, ..) = sample(&dir.0);
    let outside = dir.0.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("run-1.json"), "precious").unwrap();
    let runs = dir.file("/runs/").parent().unwrap().to_path_buf();
    fs::remove_dir_all(&runs).unwrap();
    std::os::unix::fs::symlink(&outside, &runs).unwrap();
    let mut wb = open(&dir.0, 100);
    assert!(!wb.issues().is_empty());
    let r = wb.edit(&project, |p, h| p.add_run(h, RunDetails::default()));
    assert!(matches!(r, Err(WorkbookError::ReadOnly { .. })));
    let gone = wb.archive_project(&project).unwrap();
    wb.delete_archived_project(&gone.folder).unwrap();
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
}
