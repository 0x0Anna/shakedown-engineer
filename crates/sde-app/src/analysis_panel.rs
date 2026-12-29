//! The analysis panel: the engineer report on the part of the recording that
//! is on the graphs.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use sde_analysis::{RunReport, Severity, TimeRange};
use sde_app::{analysis_view, graph, playback};
use slint::ComponentHandle;

use super::{
    car_panel, current_ranges, to_model, AppState, AppWindow, FindingData, MetricGroupData,
    MetricRowData,
};

/// A report, and the session generation and range it is about.
pub struct Cached {
    key: (u64, (f64, f64)),
    report: RunReport,
}

fn model<T: Clone + 'static>(items: Vec<T>) -> slint::ModelRc<T> {
    slint::ModelRc::new(slint::VecModel::from(items))
}

/// Bring the panel in line with the graphs. Does nothing while it is
/// collapsed: opening it calls this again.
pub fn refresh(window: &AppWindow, state: &Rc<RefCell<AppState>>) {
    if !window.get_analysis_panel_visible() {
        return;
    }
    let mut state = state.borrow_mut();
    let state = &mut *state;
    let Some((session, range, start)) = visible(state) else {
        state.report = None;
        clear(window, "Open a recording to analyse it.");
        return;
    };
    let key = (state.session_generation, range);
    if state.report.as_ref().is_some_and(|r| r.key == key) {
        return;
    }
    let config = car_panel::analysis_config(state.real_car.as_ref());
    let report = match RunReport::build(session, TimeRange::new(range.0, range.1), &config) {
        Ok(report) => report,
        Err(e) => {
            state.report = None;
            clear(window, &format!("Nothing to analyse here: {e}."));
            return;
        }
    };

    window.set_analysis_range_text(range_text(state, range, start).into());
    let findings = report.findings.iter().map(|f| {
        let (severity, color) = match f.severity {
            Severity::Important => ("Important", (255, 107, 107)),
            Severity::Check => ("Check", (230, 164, 74)),
            Severity::Info => ("Info", (78, 161, 255)),
        };
        let mut lines: Vec<String> = f.evidence.iter().map(analysis_view::evidence).collect();
        lines.push(format!("Limit: {}", analysis_view::evidence(&f.threshold)));
        FindingData {
            severity: severity.into(),
            color: slint::Color::from_rgb_u8(color.0, color.1, color.2),
            title: f.title.as_str().into(),
            evidence: lines.join("\n").into(),
            suggestion: f.suggestion.as_str().into(),
        }
    });
    window.set_findings(model(findings.collect()));
    window.set_analysis_status_text(if report.findings.is_empty() {
        "Nothing stands out in what this recording has. See the end of this panel for what could not be checked.".into()
    } else {
        "".into()
    });
    window.set_analysis_note_text(note(&report).into());
    state.report = Some(Cached { key, report });
    show_groups(window, state);
}

/// The recording, the range on the graphs, and where the whole lap or run
/// starts.
fn visible(state: &AppState) -> Option<(&sde_core::Session, (f64, f64), f64)> {
    let session = state.session.as_ref()?;
    let ranges = current_ranges(session, state);
    let first = graph::apply_zoom(&ranges, state.zoom).0.first().copied()?;
    Some((session, first, ranges[0].0))
}

/// The report on what the graphs show, whether or not the panel is open.
pub fn report(state: &AppState) -> Option<RunReport> {
    let (session, range, _) = visible(state)?;
    let key = (state.session_generation, range);
    if let Some(cached) = state.report.as_ref().filter(|r| r.key == key) {
        return Some(cached.report.clone());
    }
    let config = car_panel::analysis_config(state.real_car.as_ref());
    RunReport::build(session, TimeRange::new(range.0, range.1), &config).ok()
}

fn clear(window: &AppWindow, why: &str) {
    window.set_analysis_range_text("".into());
    window.set_analysis_status_text(why.into());
    window.set_analysis_note_text("".into());
    window.set_findings(model(vec![]));
    window.set_metric_groups(model(vec![]));
}

fn show_groups(window: &AppWindow, state: &AppState) {
    let Some(cached) = &state.report else { return };
    let groups = analysis_view::groups(&cached.report);
    let groups = groups.into_iter().map(|group| MetricGroupData {
        open: !state.folded_metric_groups.contains(&group.name),
        has_wheels: group.has_wheels(),
        name: group.name.into(),
        rows: model(
            group
                .rows
                .into_iter()
                .map(|row| MetricRowData {
                    label: row.label.into(),
                    cells: to_model(row.cells),
                })
                .collect(),
        ),
    });
    window.set_metric_groups(model(groups.collect()));
}

fn range_text(state: &AppState, range: (f64, f64), start: f64) -> String {
    let what = match (state.compare_lap_indices.first(), state.selected_lap_index) {
        (Some(lap), _) => format!("Lap {lap}, the first being compared"),
        (None, 0) => "Whole recording".to_string(),
        (None, lap) => format!("Lap {lap}"),
    };
    if state.zoom.is_none() {
        return what;
    }
    format!(
        "{what}, only the part on the charts: {} to {}",
        playback::clock(range.0 - start),
        playback::clock(range.1 - start)
    )
}

fn note(report: &RunReport) -> String {
    let mut lines = vec![
        "Limits are starting points for a rally car on a loose surface, not tuned to this car. \
         Roll and pitch are estimated from suspension travel."
            .to_string(),
    ];
    let missing = report.unavailable();
    if !missing.is_empty() {
        lines.push("\nNot analysed".into());
        lines.extend(missing.iter().map(|(what, why)| format!("{what}: {why}.")));
    }
    if !report.unit_notes.is_empty() {
        lines.push("\nUnits read differently from their label".into());
        lines.extend(report.unit_notes.iter().cloned());
    }
    lines.join("\n")
}

fn save(window: &AppWindow, state: &Rc<RefCell<AppState>>) {
    let Some((name, markdown, csv)) = state.borrow().report.as_ref().map(|cached| {
        let report = &cached.report;
        let name = Path::new(&report.info.file_name).file_stem();
        (
            name.map_or_else(|| "run".into(), |n| n.to_string_lossy().into_owned()),
            report.to_markdown(),
            report.to_csv(),
        )
    }) else {
        return;
    };
    let picked = rfd::FileDialog::new()
        .set_title("Save the analysis report")
        .add_filter("Markdown report", &["md"])
        .add_filter("CSV table of the numbers", &["csv"])
        .set_file_name(format!("{name} report.md"))
        .save_file();
    let Some(path) = picked else { return };
    let is_csv = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("csv"));
    if let Err(e) = std::fs::write(&path, if is_csv { csv } else { markdown }) {
        window.set_analysis_status_text(format!("The report was not saved: {e}").into());
    }
}

pub fn connect(window: &AppWindow, state: &Rc<RefCell<AppState>>) {
    let (weak, shared) = (window.as_weak(), state.clone());
    window.on_metric_group_toggled(move |name| {
        let Some(window) = weak.upgrade() else { return };
        let mut state = shared.borrow_mut();
        super::toggle_in(&mut state.folded_metric_groups, name.to_string());
        show_groups(&window, &state);
    });
    let (weak, shared) = (window.as_weak(), state.clone());
    window.on_save_report(move || {
        // Deferred for the reason given at `on_set_install_root`.
        let (weak, shared) = (weak.clone(), shared.clone());
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            if let Some(window) = weak.upgrade() {
                save(&window, &shared);
            }
        });
    });
}
