//! Getting a setup out of the workbook: a sheet for service, CSV, and a
//! package to share. The package is this workbook's own format; no other
//! tool is claimed to read it.

use std::collections::HashSet;
use std::fmt::Write as _;

use sde_setup::Setup;
use serde::{Deserialize, Serialize};

use crate::context::Conditions;
use crate::error::WorkbookError;
use crate::feedback::{balance_words, DriverFeedback};
use crate::host::{Host, Timestamp};
use crate::project::{base_name, ProjectInfo, RevisionView, SetupProject};
use crate::record::{Origin, Revision, RevisionId, Run, Status};
use crate::suggest::{suggest, ValueDirection};
use crate::{MAX_FILE_BYTES, SCHEMA_VERSION};

/// Key under which `sde-analysis` reports mean slip-angle balance.
const MEASURED_BALANCE: &str = "tyres.balance";

// ----------------------------------------------------------------- Markdown

/// A printable setup sheet for one revision: context, values, changes and
/// reason, runs, feedback, experiments and open questions.
#[must_use]
pub fn service_sheet(view: RevisionView<'_>) -> String {
    let RevisionView { project, revision } = view;
    let info = project.info();
    let mut out = String::new();
    // Writing to a String cannot fail, hence the ignored results below.
    let _ = writeln!(out, "# {} {}\n", md(&info.name), revision.label());

    let mut rows = vec![
        ("Car", info.context.car.clone()),
        ("Sim", info.context.sim.to_string()),
        ("Status", revision.status.label().to_string()),
        ("Created", revision.created_at.date()),
        ("Author", revision.author.clone()),
    ];
    rows.extend(condition_rows(&info.context.conditions));
    if let Origin::Imported(s) = &revision.origin {
        rows.push(("Imported from", format!("{}: {}", s.source, s.name)));
        rows.push(("Game version", s.game_version.clone().unwrap_or_default()));
    }
    out.push_str("| | |\n|---|---|\n");
    for (k, v) in rows.iter().filter(|r| !r.1.trim().is_empty()) {
        let _ = writeln!(out, "| {k} | {} |", md(v));
    }
    if !info.notes.trim().is_empty() {
        let _ = writeln!(out, "\n{}", md(&info.notes));
    }

    changes(&mut out, project, revision);
    values_section(&mut out, &revision.values);
    let runs: Vec<&Run> = view.runs().collect();
    runs_section(&mut out, &runs);
    experiments_section(&mut out, view);
    questions(&mut out, project, revision, &runs);
    out
}

fn condition_rows(c: &Conditions) -> Vec<(&'static str, String)> {
    let temp = |t: Option<f64>| t.map(|t| format!("{t} °C")).unwrap_or_default();
    vec![
        (
            "Stage",
            c.stage.as_ref().map(|s| s.display()).unwrap_or_default(),
        ),
        ("Rally", c.rally.clone().unwrap_or_default()),
        (
            "Surface",
            c.surface
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default(),
        ),
        (
            "Condition",
            c.condition
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default(),
        ),
        ("Air", temp(c.air_temp_c)),
        ("Road", temp(c.road_temp_c)),
        ("Tyres", c.tyre.clone().unwrap_or_default()),
        (
            "Road character",
            c.traits
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", "),
        ),
        ("Notes", c.notes.clone()),
    ]
}

fn changes(out: &mut String, project: &SetupProject, revision: &Revision) {
    let parent = revision.parent.as_ref().and_then(|p| project.revision(p));
    match parent {
        Some(p) => {
            let _ = writeln!(out, "\n## Changes from {}\n", p.label());
        }
        None => out.push_str("\n## Changes\n\n"),
    }
    match project.changes_from_parent(revision) {
        Some(d) => {
            for g in &d.groups {
                for e in &g.entries {
                    let _ = writeln!(
                        out,
                        "- {} / {}: {}",
                        md(&g.name),
                        md(&e.label),
                        md(&e.summary())
                    );
                }
            }
        }
        None if revision.parent.is_some() => {
            out.push_str("The parent revision could not be read.\n");
        }
        None => out.push_str("Start of the line, no parent.\n"),
    }
    for (label, text) in [
        ("Reason", &revision.reason),
        ("Expected effect", &revision.expected_effect),
    ] {
        if !text.trim().is_empty() {
            let _ = writeln!(out, "\n**{label}:** {}", md(text));
        }
    }
}

fn values_section(out: &mut String, setup: &Setup) {
    out.push_str("\n## Values\n");
    for g in &setup.groups {
        let _ = writeln!(
            out,
            "\n### {}\n\n| Setting | Value |\n|---|---|",
            md(&g.name)
        );
        for e in &g.entries {
            let _ = writeln!(out, "| {} | {} |", md(&e.label), md(&e.display()));
        }
    }
}

fn runs_section(out: &mut String, runs: &[&Run]) {
    out.push_str("\n## Runs and feedback\n");
    if runs.is_empty() {
        out.push_str("\nNo runs recorded.\n");
    }
    for run in runs {
        let d = &run.details;
        let _ = write!(
            out,
            "\n### {}, {}",
            run.when().date(),
            md(&d.conditions.summary())
        );
        if let Some(name) = &d.driver {
            let _ = write!(out, ", {}", md(name));
        }
        out.push_str("\n\n");
        if !d.valid {
            out.push_str("- Marked as not valid\n");
        }
        if let Some(t) = d.stage_time {
            let _ = writeln!(out, "- Time: {} ({})", clock(t.seconds), t.source.label());
        }
        if let Some(p) = d.penalties_s {
            let _ = writeln!(out, "- Penalties: {p} s");
        }
        if let Some(l) = &run.link {
            let _ = writeln!(out, "- Setup of this run: {}", l.method.label());
        }
        for m in &d.metrics {
            let _ = write!(out, "- {}: {:.2}", md(&m.name), m.value);
            if !m.unit.is_empty() {
                let _ = write!(out, " {}", md(&m.unit));
            }
            // The one metric whose sign has to be read as a word.
            if m.key == MEASURED_BALANCE && m.value != 0.0 {
                let word = if m.value > 0.0 {
                    "understeer"
                } else {
                    "oversteer"
                };
                let _ = write!(out, " ({word})");
            }
            out.push('\n');
        }
        for t in &run.traces {
            let _ = writeln!(out, "- Against another run: {}", t.describe());
        }
        if !d.notes.trim().is_empty() {
            let _ = writeln!(out, "- {}", md(&d.notes));
        }
        match &d.feedback {
            Some(f) => feedback_lines(out, f),
            None => out.push_str("- No driver feedback\n"),
        }
    }
}

fn feedback_lines(out: &mut String, f: &DriverFeedback) {
    if let Some(o) = f.overall {
        let _ = writeln!(out, "- Driver, overall: {o}/10");
    }
    for p in &f.phases {
        let mut parts = Vec::new();
        parts.extend(p.balance.map(|b| balance_words(f64::from(b))));
        parts.extend(p.confidence.map(|c| format!("confidence {c}/5")));
        parts.extend(p.symptoms.iter().map(|s| md(s.as_str())));
        parts.extend(p.distance_m.map(|m| format!("at {m:.0} m")));
        if !p.notes.trim().is_empty() {
            parts.push(md(&p.notes));
        }
        if !parts.is_empty() {
            let _ = writeln!(out, "- Driver, {}: {}", p.phase.label(), parts.join("; "));
        }
    }
    if !f.notes.trim().is_empty() {
        let _ = writeln!(out, "- Driver: {}", md(&f.notes));
    }
}

fn experiments_section(out: &mut String, view: RevisionView<'_>) {
    let plan = suggest(view);
    if plan.experiments.is_empty() && plan.contradictory.is_empty() {
        return;
    }
    out.push_str("\n## Experiments to consider\n\nHypotheses. Try one at a time.\n\n");
    for e in &plan.experiments {
        let names: Vec<String> = e
            .parameters
            .iter()
            .map(|p| format!("{} (now {})", md(&p.label), md(&p.current)))
            .collect();
        let direction = match &e.direction {
            ValueDirection::Increase => "higher number".to_string(),
            ValueDirection::Decrease => "lower number".to_string(),
            ValueDirection::Unknown { why } => format!("direction of the number unknown: {why}"),
        };
        let _ = writeln!(
            out,
            "- {}. {}; {direction}. For {}. Why: {}. Cost: {}.",
            capitalised(&e.change),
            names.join(", "),
            e.because.join(", "),
            e.rationale,
            e.trade_off
        );
        if !e.opposed_by.is_empty() {
            let _ = writeln!(out, "  - Works against: {}", e.opposed_by.join(", "));
        }
    }
    for c in &plan.contradictory {
        let _ = writeln!(out, "- No advice for {c}");
    }
}

fn questions(out: &mut String, project: &SetupProject, revision: &Revision, runs: &[&Run]) {
    let mut list: Vec<String> = project
        .info()
        .open_questions
        .iter()
        .map(|q| md(q))
        .collect();
    if runs.is_empty() {
        list.push(if revision.status == Status::Approved {
            "Approved without a recorded run.".to_string()
        } else {
            "Not driven yet.".to_string()
        });
    } else if runs.iter().all(|r| r.details.feedback.is_none()) {
        list.push("No driver feedback on any run.".to_string());
    }
    let unlinked = project
        .runs()
        .iter()
        .filter(|r| !r.archived && r.link.is_none())
        .count();
    if unlinked > 0 {
        list.push(format!(
            "{} in this project not linked to a setup.",
            crate::query::count(unlinked, "run")
        ));
    }
    if !revision.is_intact() {
        list.push("The values in this file were edited outside the workbook.".to_string());
    }
    if !list.is_empty() {
        out.push_str("\n## Open questions\n\n");
        for q in list {
            let _ = writeln!(out, "- {q}");
        }
    }
}

/// `3:07.250`.
fn clock(seconds: f64) -> String {
    let ms = (seconds * 1000.0).round();
    let minutes = (ms / 60_000.0).floor();
    format!("{minutes:.0}:{:06.3}", (ms - minutes * 60_000.0) / 1000.0)
}

fn capitalised(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map_or_else(String::new, |f| f.to_uppercase().to_string() + c.as_str())
}

/// Free text on one line, with nothing that Markdown or HTML would act on.
fn md(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        for c in word.chars() {
            match c {
                '<' => out.push_str("&lt;"),
                '&' => out.push_str("&amp;"),
                '|' | '`' | '*' | '_' | '[' | ']' | '\\' | '#' | '~' => {
                    out.push('\\');
                    out.push(c);
                }
                c if c.is_control() => {}
                c => out.push(c),
            }
        }
    }
    out
}

// ---------------------------------------------------------------------- CSV

/// All values as CSV: group, key, label, value, unit. Text that a
/// spreadsheet would run as a formula gets a leading apostrophe.
#[must_use]
pub fn values_csv(setup: &Setup) -> String {
    let mut out = String::from("group,key,label,value,unit\r\n");
    for g in &setup.groups {
        for e in &g.entries {
            let value = match e.value.as_number() {
                // Full precision, unlike the rounded display form.
                Some(n) => n.to_string(),
                None => cell(&e.value.display()),
            };
            let _ = write!(
                out,
                "{},{},{},{value},{}\r\n",
                cell(&g.key),
                cell(&e.key),
                cell(&e.label),
                cell(e.unit.as_deref().unwrap_or(""))
            );
        }
    }
    out
}

fn cell(text: &str) -> String {
    // A list of numbers such as "-2.5, 1" starts with a sign but is no
    // formula worth guarding; quoting covers it.
    let numeric = text
        .split(", ")
        .all(|p| p.parse::<f64>().is_ok_and(f64::is_finite));
    let risky = !numeric && text.starts_with(['=', '+', '-', '@', '\t', '\r']);
    let text = if risky {
        format!("'{text}")
    } else {
        text.to_string()
    };
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text
    }
}

// ------------------------------------------------------------------ package

const FORMAT: &str = "sde-workbook-package";
/// Far above any real project, low enough to stay quick to check.
const MAX_REVISIONS: usize = 5_000;
const MAX_RUNS: usize = 20_000;
const MAX_NUMBER: u32 = 1_000_000;

#[derive(Serialize, Deserialize)]
struct Package {
    format: String,
    schema: u32,
    exported_at: Timestamp,
    project: ProjectInfo,
    /// Parents that exist but were left out of the package.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    omitted_parents: Vec<RevisionId>,
    revisions: Vec<Revision>,
    runs: Vec<Run>,
}

/// A whole project as one JSON document. Telemetry paths are cut down to the
/// file name, since a full path names folders on the sender's computer.
///
/// # Errors
/// [`WorkbookError::Package`] if the result would be too large to import, or
/// [`WorkbookError::Encode`].
pub fn package_project(host: &dyn Host, project: &SetupProject) -> Result<String, WorkbookError> {
    package(
        host,
        project,
        project.revisions().to_vec(),
        project.runs().to_vec(),
    )
}

/// One revision with its runs. The parent is named but not included.
///
/// # Errors
/// As [`package_project`].
pub fn package_revision(host: &dyn Host, view: RevisionView<'_>) -> Result<String, WorkbookError> {
    package(
        host,
        view.project,
        vec![view.revision.clone()],
        view.runs().cloned().collect(),
    )
}

fn package(
    host: &dyn Host,
    project: &SetupProject,
    revisions: Vec<Revision>,
    mut runs: Vec<Run>,
) -> Result<String, WorkbookError> {
    let run_ids: HashSet<_> = runs.iter().map(|r| r.id.clone()).collect();
    let included: HashSet<_> = revisions.iter().map(|r| r.id.clone()).collect();
    for r in &mut runs {
        if let Some(t) = &mut r.details.telemetry {
            *t = base_name(t).to_string();
        }
        r.traces.retain(|t| run_ids.contains(&t.reference));
        // Only possible if a revision file was unreadable here.
        r.link = r.link.take().filter(|l| included.contains(&l.revision));
    }
    let mut omitted_parents: Vec<RevisionId> = revisions
        .iter()
        .filter_map(|r| r.parent.clone())
        .filter(|p| !included.contains(p))
        .collect();
    omitted_parents.sort();
    omitted_parents.dedup();
    let package = Package {
        format: FORMAT.to_string(),
        schema: SCHEMA_VERSION,
        exported_at: host.now(),
        project: project.info().clone(),
        omitted_parents,
        revisions,
        runs,
    };
    // What cannot be imported again must not be handed out.
    check(&package)?;
    let text =
        serde_json::to_string_pretty(&package).map_err(|e| WorkbookError::Encode(e.to_string()))?;
    if text.len() as u64 > MAX_FILE_BYTES {
        return Err(WorkbookError::Package("larger than 16 MiB".into()));
    }
    Ok(text)
}

/// Read and check a package. Put it into a workbook with
/// [`crate::Workbook::import_package`].
///
/// # Errors
/// [`WorkbookError::Package`] naming the first problem: too large, another
/// format, a newer version, damaged or contradictory content.
pub fn read_package(bytes: &[u8]) -> Result<SetupProject, WorkbookError> {
    let refuse = |m: String| WorkbookError::Package(m);
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(refuse("larger than 16 MiB".into()));
    }
    // Format and version first, so a newer file is called newer and not
    // damaged.
    #[derive(Deserialize)]
    struct Head {
        format: String,
        schema: u32,
    }
    let head: Head =
        serde_json::from_slice(bytes).map_err(|e| refuse(format!("not a setup package: {e}")))?;
    if head.format != FORMAT {
        return Err(refuse(format!("unknown format {:?}", head.format)));
    }
    if head.schema > SCHEMA_VERSION {
        return Err(refuse(format!(
            "made by a newer version (schema {}, this one reads up to {SCHEMA_VERSION})",
            head.schema
        )));
    }
    if head.schema == 0 {
        return Err(refuse("schema 0 does not exist".into()));
    }
    let package: Package = serde_json::from_slice(bytes).map_err(|e| refuse(e.to_string()))?;
    check(&package)?;
    Ok(SetupProject::from_parts(
        package.project,
        package.revisions,
        package.runs,
    ))
}

fn check(p: &Package) -> Result<(), WorkbookError> {
    let refuse = |m: String| Err(WorkbookError::Package(m));
    if p.revisions.len() > MAX_REVISIONS || p.runs.len() > MAX_RUNS {
        return refuse("too many revisions or runs".into());
    }
    let invalid =
        |what: String| move |e: WorkbookError| WorkbookError::Package(format!("{what}: {e}"));
    p.project.validate().map_err(invalid("project".into()))?;

    let mut ids = HashSet::new();
    for r in &p.revisions {
        r.validate().map_err(invalid(r.label()))?;
        if r.project != p.project.id {
            return refuse(format!("{} belongs to another project", r.label()));
        }
        if r.number == 0 || r.number > MAX_NUMBER {
            return refuse(format!("revision number {} is out of range", r.number));
        }
        if !r.is_intact() {
            return refuse(format!("the values of {} were altered", r.label()));
        }
        if !ids.insert(&r.id) {
            return refuse(format!("revision {} appears twice", r.id));
        }
    }
    for r in &p.revisions {
        if let Some(parent) = &r.parent {
            if !ids.contains(parent) && !p.omitted_parents.contains(parent) {
                return refuse(format!("the parent of {} is missing", r.label()));
            }
        }
    }
    if has_loop(&p.revisions) {
        return refuse("revisions are their own ancestors".into());
    }
    if p.revisions
        .iter()
        .filter(|r| !r.archived && r.status == Status::Approved)
        .count()
        > 1
    {
        return refuse("more than one approved revision".into());
    }

    let run_ids: HashSet<_> = p.runs.iter().map(|r| &r.id).collect();
    if run_ids.len() != p.runs.len() {
        return refuse("a run appears twice".into());
    }
    for r in &p.runs {
        r.validate().map_err(invalid(format!("run {}", r.id)))?;
        if r.project != p.project.id {
            return refuse(format!("run {} belongs to another project", r.id));
        }
        if r.link.as_ref().is_some_and(|l| !ids.contains(&l.revision)) {
            return refuse(format!("the revision of run {} is missing", r.id));
        }
        if r.traces.iter().any(|t| !run_ids.contains(&t.reference)) {
            return refuse(format!("a run compared with {} is missing", r.id));
        }
    }
    Ok(())
}

fn has_loop(revisions: &[Revision]) -> bool {
    let parent: std::collections::HashMap<_, _> = revisions
        .iter()
        .filter_map(|r| Some((&r.id, r.parent.as_ref()?)))
        .collect();
    let mut clear: HashSet<&RevisionId> = HashSet::new();
    for r in revisions {
        let mut path = HashSet::new();
        let mut at = &r.id;
        while !clear.contains(at) {
            if !path.insert(at) {
                return true;
            }
            match parent.get(at) {
                Some(p) => at = p,
                None => break,
            }
        }
        clear.extend(path);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::SequenceHost;
    use crate::project::tests::{child, project};
    use crate::record::{LinkMethod, RunDetails};
    use crate::values::sheet;
    use sde_setup::SetupValue::{Number, Text, Vector};

    #[test]
    fn csv_quotes_and_disarms_text() {
        let s = sheet(&[
            ("A", "n", Number(-0.5), Some("m")),
            ("A", "v", Vector(vec![-1.0, 2.0]), None),
            ("A", "t", Text("=HYPERLINK(\"x\")".into()), None),
        ]);
        let csv = values_csv(&s);
        let lines: Vec<&str> = csv.split("\r\n").collect();
        assert_eq!(lines[1], "A,n,n,-0.5,m");
        assert_eq!(lines[2], "A,v,v,\"-1, 2\",");
        assert_eq!(lines[3], "A,t,t,\"'=HYPERLINK(\"\"x\"\")\",");
    }

    #[test]
    fn markdown_text_cannot_break_out() {
        assert_eq!(md("a|b\n# <img>"), "a\\|b \\# &lt;img>");
        assert_eq!(clock(187.25), "3:07.250");
        assert_eq!(clock(59.9999), "1:00.000");
    }

    #[test]
    fn a_single_revision_package_names_its_parent_and_hides_paths() {
        let host = SequenceHost::new(0);
        let (mut p, a) = project(&host);
        let b = child(&mut p, &host, &a, "FrontRollBarStiffness", 1.0);
        let run = p
            .add_run(
                &host,
                RunDetails {
                    telemetry: Some("C:\\Users\\someone\\run.ld".into()),
                    ..RunDetails::default()
                },
            )
            .unwrap();
        p.link_run(&host, &run, &b, LinkMethod::UserSelected, "", "")
            .unwrap();
        let text = package_revision(&host, p.view(&b).unwrap()).unwrap();
        assert!(!text.contains("someone"));
        let back = read_package(text.as_bytes()).unwrap();
        assert_eq!((back.revisions().len(), back.runs().len()), (1, 1));
        assert_eq!(back.revisions()[0].parent, Some(a));
    }

    #[test]
    fn bad_packages_are_refused() {
        let host = SequenceHost::new(0);
        let (mut p, a) = project(&host);
        child(&mut p, &host, &a, "FrontRollBarStiffness", 1.0);
        let good: serde_json::Value =
            serde_json::from_str(&package_project(&host, &p).unwrap()).unwrap();
        let refuse = |edit: &dyn Fn(&mut serde_json::Value), want: &str| {
            let mut v = good.clone();
            edit(&mut v);
            let e = read_package(v.to_string().as_bytes())
                .unwrap_err()
                .to_string();
            assert!(e.contains(want), "{e}");
        };
        assert!(read_package(good.to_string().as_bytes()).is_ok());
        refuse(&|v| v["schema"] = 99.into(), "newer version");
        refuse(&|v| v["format"] = "zip".into(), "unknown format");
        refuse(
            &|v| v["project"]["id"] = "prj-../../x".into(),
            "not a valid id",
        );
        refuse(
            &|v| v["revisions"][0]["project"] = "prj-9".into(),
            "another project",
        );
        refuse(
            &|v| v["revisions"][1]["parent"] = "rev-9".into(),
            "is missing",
        );
        refuse(
            &|v| v["revisions"][0]["parent"] = v["revisions"][1]["id"].clone(),
            "ancestors",
        );
        refuse(
            &|v| v["revisions"][0]["values"]["groups"][0]["entries"][0]["value"] = 5.into(),
            "altered",
        );
        refuse(
            &|v| v["revisions"][1]["id"] = v["revisions"][0]["id"].clone(),
            "twice",
        );
        assert!(read_package(b"").is_err());
        assert!(read_package("[".repeat(100_000).as_bytes()).is_err());
        assert!(read_package(&vec![b' '; 16 * 1024 * 1024 + 1]).is_err());
    }
}
