//! Questions an engineer asks of the workbook. Pure functions over projects.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use sde_setup::{diff, SetupChange, SetupDiff};

use crate::context::{fold, Conditions, Context, Sim, SlotKey};
use crate::feedback::{balance_words, Phase, Symptom};
use crate::host::Timestamp;
use crate::keys::mirror;
use crate::project::{RevisionView, SetupProject};
use crate::record::{
    ProjectId, Revision, RevisionId, Run, RunId, Status, TimeSource, TraceComparison,
};

// ---------------------------------------------------------------- baselines

/// How one part of a candidate's context fits the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Match {
    Exact,
    /// One of the two does not say.
    Unknown,
    Different,
}

/// A revision that could be the starting point for a target context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaselineCandidate {
    pub project: ProjectId,
    pub project_name: String,
    pub revision: RevisionId,
    /// `R3`.
    pub label: String,
    pub status: Status,
    pub stage: Match,
    pub surface: Match,
    pub condition: Match,
    /// Valid runs on this revision, on any stage.
    pub valid_runs: usize,
    /// Why it stands where it does, in order of weight.
    pub reasons: Vec<String>,
}

/// Setups for the same car, best fit first: by stage, then surface, then
/// condition, then status, then number of valid runs, then newest. Rejected
/// and archived revisions are left out. A poor fit is still listed, with
/// reasons that say so.
pub fn find_baselines<'a>(
    projects: impl IntoIterator<Item = &'a SetupProject>,
    target: &Context,
) -> Vec<BaselineCandidate> {
    let mut found = Vec::new();
    for p in projects {
        if !p.context().same_car(target) {
            continue;
        }
        for r in p.revisions() {
            if r.archived || r.status == Status::Rejected {
                continue;
            }
            let view = RevisionView {
                project: p,
                revision: r,
            };
            let c = candidate(view, target);
            let key = (
                c.stage,
                c.surface,
                c.condition,
                status_rank(r.status),
                Reverse(c.valid_runs),
                Reverse(r.created_at),
                r.id.clone(),
            );
            found.push((key, c));
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found.into_iter().map(|(_, c)| c).collect()
}

fn status_rank(s: Status) -> u8 {
    match s {
        Status::Approved => 0,
        Status::Testing => 1,
        Status::Superseded => 2,
        Status::Draft => 3,
        Status::Rejected => 4,
    }
}

fn candidate(view: RevisionView<'_>, target: &Context) -> BaselineCandidate {
    let RevisionView { project, revision } = view;
    let want = target.conditions.slot();
    let valid: Vec<&Run> = view.runs().filter(|r| r.details.valid).collect();
    let fit = |have: &Conditions| {
        let have = have.slot();
        (
            match_stage(&want, &have),
            match_text(&want.surface, &have.surface),
            match_text(&want.condition, &have.condition),
        )
    };
    // The project says what the setup is meant for, a run where it was
    // actually used. Take whichever fits best, as a whole.
    let mut best = (fit(&project.context().conditions), "the project is for");
    for r in &valid {
        let f = fit(&r.details.conditions);
        if f < best.0 {
            best = (f, "it has been driven on");
        }
    }
    let ((stage, surface, condition), basis) = best;

    let c = &target.conditions;
    let mut reasons = vec![format!("same car ({})", target.car)];
    let mut say = |what: &str, wanted: Option<String>, m: Match| {
        let Some(wanted) = wanted else { return };
        reasons.push(match m {
            Match::Exact => format!("{basis} the same {what} ({wanted})"),
            Match::Unknown => format!("{what} not fully recorded, wanted {wanted}"),
            Match::Different => format!("different {what}, wanted {wanted}"),
        });
    };
    say("stage", c.stage.as_ref().map(|s| s.display()), stage);
    say(
        "surface",
        c.surface.as_ref().map(ToString::to_string),
        surface,
    );
    say(
        "condition",
        c.condition.as_ref().map(ToString::to_string),
        condition,
    );
    reasons.push(format!("status {}", revision.status.label()));
    reasons.push(match valid.len() {
        0 => "no valid runs yet".to_string(),
        n => count(n, "valid run"),
    });

    BaselineCandidate {
        project: project.id().clone(),
        project_name: project.info().name.clone(),
        revision: revision.id.clone(),
        label: revision.label(),
        status: revision.status,
        stage,
        surface,
        condition,
        valid_runs: valid.len(),
        reasons,
    }
}

fn match_text(want: &Option<String>, have: &Option<String>) -> Match {
    match (want, have) {
        (Some(a), Some(b)) if a == b => Match::Exact,
        (Some(_), Some(_)) => Match::Different,
        _ => Match::Unknown,
    }
}

fn match_stage(want: &SlotKey, have: &SlotKey) -> Match {
    match match_text(&want.stage, &have.stage) {
        Match::Exact => match (&want.direction, &have.direction) {
            (None, None) => Match::Exact,
            (a, b) => match_text(a, b),
        },
        other => other,
    }
}

// --------------------------------------------------------------- comparison

/// Spread of a number over runs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stats {
    /// How many runs are behind the number.
    pub runs: usize,
    pub mean: f64,
    pub min: f64,
    pub max: f64,
}

impl Stats {
    fn of(values: &[f64]) -> Option<Self> {
        if values.is_empty() {
            return None;
        }
        #[allow(clippy::cast_precision_loss)] // run counts are small
        let n = values.len() as f64;
        Some(Self {
            runs: values.len(),
            mean: values.iter().sum::<f64>() / n,
            min: values.iter().copied().fold(f64::INFINITY, f64::min),
            max: values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        })
    }
}

/// The same number on both sides.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pair {
    pub left: Stats,
    pub right: Stats,
}

impl Pair {
    /// Right mean minus left mean. For a time, positive means the right
    /// revision was slower.
    #[must_use]
    pub fn delta(&self) -> f64 {
        self.right.mean - self.left.mean
    }

    /// One side rests on a single run.
    #[must_use]
    pub fn is_single_run(&self) -> bool {
        self.left.runs.min(self.right.runs) < 2
    }

    /// The two ranges overlap, so run-to-run variation alone could explain
    /// the delta.
    #[must_use]
    pub fn overlaps(&self) -> bool {
        self.left.min.max(self.right.min) <= self.left.max.min(self.right.max)
    }
}

/// Stage times of one kind on both sides.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimeComparison {
    pub source: TimeSource,
    /// Seconds.
    pub seconds: Pair,
}

/// One telemetry metric on both sides. Whether more is better depends on the
/// metric and is not judged here.
#[derive(Debug, Clone, PartialEq)]
pub struct MetricComparison {
    pub key: String,
    pub group: String,
    pub name: String,
    pub unit: String,
    pub values: Pair,
}

/// Driver ratings for one phase. A side is `None` when nobody rated it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhaseComparison {
    pub phase: Phase,
    /// Positive is understeer.
    pub balance: (Option<Stats>, Option<Stats>),
    pub confidence: (Option<Stats>, Option<Stats>),
}

impl PhaseComparison {
    /// `mid-corner: understeer +2 (1 run) -> neutral 0 (2 runs), 2 towards
    /// oversteer`.
    #[must_use]
    pub fn describe_balance(&self) -> String {
        let side = |s: Option<Stats>| {
            s.map_or("not rated".to_string(), |s| {
                format!("{} ({})", balance_words(s.mean), count(s.runs, "run"))
            })
        };
        let (l, r) = self.balance;
        let shift = match (l, r) {
            (Some(l), Some(r)) => {
                let d = ((r.mean - l.mean) * 10.0).round() / 10.0;
                if d > 0.0 {
                    format!(", {d} towards understeer")
                } else if d < 0.0 {
                    format!(", {} towards oversteer", -d)
                } else {
                    ", unchanged".to_string()
                }
            }
            _ => String::new(),
        };
        format!("{}: {} -> {}{shift}", self.phase.label(), side(l), side(r))
    }
}

/// How many runs on each side reported a symptom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymptomComparison {
    pub phase: Phase,
    pub symptom: Symptom,
    pub left_runs: usize,
    pub right_runs: usize,
}

/// A stored telemetry comparison between a run of each side.
#[derive(Debug, Clone, PartialEq)]
pub struct TraceEvidence {
    pub other: RunId,
    pub trace: TraceComparison,
}

/// Why a comparison should not be read as an effect of the setup change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Caveat {
    /// One side has only one run.
    SingleRun {
        left: usize,
        right: usize,
    },
    /// Several parameters differ, so no one of them can be singled out.
    MultipleParameters(usize),
    /// The values are identical: any difference is not the setup.
    IdenticalValues,
    DirectionNotRecorded,
    SurfaceNotRecorded,
    ConditionNotRecorded,
    DriversDiffer,
    TyresDiffer,
    /// Best and worst times of the two sides overlap.
    TimesOverlap(TimeSource),
    /// One side only has entered times and the other only measured ones.
    TimeSourcesDiffer,
    /// A telemetry comparison is aligned on distance derived from speed.
    DerivedDistance,
}

impl fmt::Display for Caveat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SingleRun { left, right } => write!(
                f,
                "only {} against {}: could be run-to-run variation",
                count(*left, "run"),
                count(*right, "run")
            ),
            Self::MultipleParameters(n) => write!(
                f,
                "{n} parameters differ: the result cannot be pinned on any one of them"
            ),
            Self::IdenticalValues => f.write_str("the setups are identical"),
            Self::DirectionNotRecorded => f.write_str("stage direction not recorded"),
            Self::SurfaceNotRecorded => f.write_str("surface not recorded"),
            Self::ConditionNotRecorded => f.write_str("surface condition not recorded"),
            Self::DriversDiffer => f.write_str("different drivers"),
            Self::TyresDiffer => f.write_str("different tyres"),
            Self::TimesOverlap(s) => write!(f, "times ({}) overlap between the two", s.label()),
            Self::TimeSourcesDiffer => f.write_str(
                "times not compared: entered on one side, measured from telemetry on the other",
            ),
            Self::DerivedDistance => {
                f.write_str("telemetry aligned on distance derived from speed")
            }
        }
    }
}

/// How much weight a group of runs can carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strength {
    /// At least one [`Caveat`] applies.
    Weak,
    /// Repeated runs, one parameter changed, nothing known to interfere.
    /// Still an observation and not proof.
    Repeated,
}

/// Like-for-like runs of both revisions: same stage, direction, surface and
/// condition.
#[derive(Debug, Clone, PartialEq)]
pub struct RunGroup {
    /// Stage, surface and condition shared by these runs.
    pub conditions: String,
    pub left_runs: Vec<RunId>,
    pub right_runs: Vec<RunId>,
    /// At most one per [`TimeSource`]; kinds are never mixed.
    pub times: Vec<TimeComparison>,
    pub metrics: Vec<MetricComparison>,
    pub phases: Vec<PhaseComparison>,
    pub symptoms: Vec<SymptomComparison>,
    pub overall: (Option<Stats>, Option<Stats>),
    pub traces: Vec<TraceEvidence>,
    pub caveats: Vec<Caveat>,
}

impl RunGroup {
    #[must_use]
    pub fn strength(&self) -> Strength {
        if self.caveats.is_empty() {
            Strength::Repeated
        } else {
            Strength::Weak
        }
    }
}

/// A run left out of a comparison.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExcludedRun {
    pub run: RunId,
    pub reason: &'static str,
}

/// Two revisions side by side. Reports differences, never causes.
#[derive(Debug, Clone, PartialEq)]
pub struct RevisionComparison {
    pub left: RevisionId,
    pub right: RevisionId,
    pub values: SetupDiff,
    /// Differing parameters, counting a left/right pair changed together as
    /// one.
    pub parameters_changed: usize,
    /// Empty when the two were never driven in the same conditions.
    pub groups: Vec<RunGroup>,
    pub excluded: Vec<ExcludedRun>,
}

/// Compare two revisions, which may come from different projects.
#[must_use]
pub fn compare(left: RevisionView<'_>, right: RevisionView<'_>) -> RevisionComparison {
    let values = diff(&left.revision.values, &right.revision.values);
    let parameters_changed = parameters_changed(&values, left.revision);
    let mut excluded = Vec::new();
    let mut lg = grouped(left, &mut excluded);
    let mut rg = grouped(right, &mut excluded);
    let shared: Vec<SlotKey> = lg.keys().filter(|k| rg.contains_key(k)).cloned().collect();

    let groups = shared
        .iter()
        .filter_map(|k| {
            let (l, r) = (lg.remove(k)?, rg.remove(k)?);
            Some(run_group(k, &l, &r, parameters_changed))
        })
        .collect();
    for run in lg.into_values().chain(rg.into_values()).flatten() {
        excluded.push(ExcludedRun {
            run: run.id.clone(),
            reason: "no run of the other setup on the same stage, direction, surface and condition",
        });
    }
    RevisionComparison {
        left: left.revision.id.clone(),
        right: right.revision.id.clone(),
        values,
        parameters_changed,
        groups,
        excluded,
    }
}

fn grouped<'a>(
    view: RevisionView<'a>,
    excluded: &mut Vec<ExcludedRun>,
) -> BTreeMap<SlotKey, Vec<&'a Run>> {
    let mut groups: BTreeMap<SlotKey, Vec<&Run>> = BTreeMap::new();
    for run in view.runs() {
        let slot = run.details.conditions.slot();
        let reason = if !run.details.valid {
            "marked as not valid"
        } else if slot.stage.is_none() {
            "stage not recorded"
        } else {
            groups.entry(slot).or_default().push(run);
            continue;
        };
        excluded.push(ExcludedRun {
            run: run.id.clone(),
            reason,
        });
    }
    groups
}

fn parameters_changed(values: &SetupDiff, left: &Revision) -> usize {
    let changed: BTreeMap<(String, String), &SetupChange> = values
        .groups
        .iter()
        .flat_map(|g| {
            g.entries
                .iter()
                .map(|e| ((fold(&g.key), fold(&e.key)), &e.change))
        })
        .collect();
    changed
        .iter()
        .filter(|((g, k), _)| {
            let twin = values
                .groups
                .iter()
                .flat_map(|dg| dg.entries.iter().map(move |e| (&dg.key, &e.key)))
                .find(|(dg, dk)| fold(dg) == *g && fold(dk) == *k)
                .and_then(|(dg, dk)| mirror(&left.values, dg, dk))
                .map(|(g, k)| (fold(&g), fold(&k)));
            // Count a pair at its alphabetically first member only.
            !twin.is_some_and(|t| t < (g.clone(), k.clone()) && changed.contains_key(&t))
        })
        .count()
}

fn run_group(slot: &SlotKey, left: &[&Run], right: &[&Run], changed: usize) -> RunGroup {
    let mut caveats = Vec::new();
    if left.len().min(right.len()) < 2 {
        caveats.push(Caveat::SingleRun {
            left: left.len(),
            right: right.len(),
        });
    }
    match changed {
        0 => caveats.push(Caveat::IdenticalValues),
        1 => {}
        n => caveats.push(Caveat::MultipleParameters(n)),
    }
    for (missing, caveat) in [
        (slot.direction.is_none(), Caveat::DirectionNotRecorded),
        (slot.surface.is_none(), Caveat::SurfaceNotRecorded),
        (slot.condition.is_none(), Caveat::ConditionNotRecorded),
        (
            differ(left, right, |r| r.details.driver.as_deref()),
            Caveat::DriversDiffer,
        ),
        (
            differ(left, right, |r| r.details.conditions.tyre.as_deref()),
            Caveat::TyresDiffer,
        ),
    ] {
        if missing {
            caveats.push(caveat);
        }
    }

    let times = compare_times(left, right, &mut caveats);
    let traces = traces(left, right);
    if traces
        .iter()
        .any(|t| t.trace.reference_distance_derived || t.trace.other_distance_derived)
    {
        caveats.push(Caveat::DerivedDistance);
    }
    let conditions = left
        .first()
        .map_or_else(String::new, |r| r.details.conditions.summary());
    RunGroup {
        conditions,
        left_runs: left.iter().map(|r| r.id.clone()).collect(),
        right_runs: right.iter().map(|r| r.id.clone()).collect(),
        times,
        metrics: compare_metrics(left, right),
        phases: compare_phases(left, right),
        symptoms: compare_symptoms(left, right),
        overall: (overall(left), overall(right)),
        traces,
        caveats,
    }
}

/// Whether more than one distinct value was recorded across both sides.
fn differ<'a>(
    left: &[&'a Run],
    right: &[&'a Run],
    get: impl Fn(&'a Run) -> Option<&'a str>,
) -> bool {
    let seen: BTreeSet<String> = left
        .iter()
        .chain(right)
        .filter_map(|r| get(r))
        .map(fold)
        .collect();
    seen.len() > 1
}

fn stats(runs: &[&Run], get: impl Fn(&Run) -> Option<f64>) -> Option<Stats> {
    Stats::of(&runs.iter().filter_map(|r| get(r)).collect::<Vec<_>>())
}

fn compare_times(left: &[&Run], right: &[&Run], caveats: &mut Vec<Caveat>) -> Vec<TimeComparison> {
    let mut out = Vec::new();
    let mut any = (false, false);
    for source in [TimeSource::Entered, TimeSource::MeasuredFromTelemetry] {
        let get = |r: &Run| {
            r.details
                .stage_time
                .filter(|t| t.source == source)
                .map(|t| t.seconds)
        };
        let (l, r) = (stats(left, get), stats(right, get));
        any = (any.0 || l.is_some(), any.1 || r.is_some());
        if let (Some(left), Some(right)) = (l, r) {
            let seconds = Pair { left, right };
            if !seconds.is_single_run() && seconds.overlaps() {
                caveats.push(Caveat::TimesOverlap(source));
            }
            out.push(TimeComparison { source, seconds });
        }
    }
    if out.is_empty() && any == (true, true) {
        caveats.push(Caveat::TimeSourcesDiffer);
    }
    out
}

fn traces(left: &[&Run], right: &[&Run]) -> Vec<TraceEvidence> {
    let mut out = Vec::new();
    for (others, references) in [(right, left), (left, right)] {
        for o in others {
            for t in &o.traces {
                if references.iter().any(|r| r.id == t.reference) {
                    out.push(TraceEvidence {
                        other: o.id.clone(),
                        trace: t.clone(),
                    });
                }
            }
        }
    }
    out
}

fn compare_metrics(left: &[&Run], right: &[&Run]) -> Vec<MetricComparison> {
    // By key and unit: a number whose unit changed is not the same number.
    let collect = |runs: &[&Run]| {
        let mut m: BTreeMap<(String, String), Vec<f64>> = BTreeMap::new();
        for x in runs.iter().flat_map(|r| &r.details.metrics) {
            m.entry((x.key.clone(), x.unit.clone()))
                .or_default()
                .push(x.value);
        }
        m
    };
    let (l, r) = (collect(left), collect(right));
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    // In the order the runs list them, which is the analysis's own.
    for m in left.iter().flat_map(|r| &r.details.metrics) {
        let id = (m.key.clone(), m.unit.clone());
        if !seen.insert(id.clone()) {
            continue;
        }
        let of = |side: &BTreeMap<_, Vec<f64>>| side.get(&id).and_then(|v| Stats::of(v));
        if let (Some(left), Some(right)) = (of(&l), of(&r)) {
            out.push(MetricComparison {
                key: m.key.clone(),
                group: m.group.clone(),
                name: m.name.clone(),
                unit: m.unit.clone(),
                values: Pair { left, right },
            });
        }
    }
    out
}

fn compare_phases(left: &[&Run], right: &[&Run]) -> Vec<PhaseComparison> {
    Phase::ALL
        .into_iter()
        .filter_map(|phase| {
            let balance = |r: &Run| r.details.feedback.as_ref()?.balance(phase);
            let confidence = |r: &Run| r.details.feedback.as_ref()?.confidence(phase);
            let c = PhaseComparison {
                phase,
                balance: (stats(left, balance), stats(right, balance)),
                confidence: (stats(left, confidence), stats(right, confidence)),
            };
            (c.balance != (None, None) || c.confidence != (None, None)).then_some(c)
        })
        .collect()
}

fn overall(runs: &[&Run]) -> Option<Stats> {
    stats(runs, |r| {
        r.details.feedback.as_ref()?.overall.map(f64::from)
    })
}

fn compare_symptoms(left: &[&Run], right: &[&Run]) -> Vec<SymptomComparison> {
    let mut rows: Vec<SymptomComparison> = Vec::new();
    for (is_left, runs) in [(true, left), (false, right)] {
        for run in runs {
            let mut seen: Vec<(Phase, &Symptom)> = Vec::new();
            for p in run.details.feedback.iter().flat_map(|f| &f.phases) {
                for s in &p.symptoms {
                    if !seen.contains(&(p.phase, s)) {
                        seen.push((p.phase, s));
                    }
                }
            }
            for (phase, symptom) in seen {
                let at = match rows
                    .iter()
                    .position(|r| r.phase == phase && r.symptom == *symptom)
                {
                    Some(i) => i,
                    None => {
                        rows.push(SymptomComparison {
                            phase,
                            symptom: symptom.clone(),
                            left_runs: 0,
                            right_runs: 0,
                        });
                        rows.len() - 1
                    }
                };
                if is_left {
                    rows[at].left_runs += 1;
                } else {
                    rows[at].right_runs += 1;
                }
            }
        }
    }
    rows
}

// ----------------------------------------------------------------- coverage

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverageState {
    Approved,
    Testing,
    /// Nothing approved or under test. There may be drafts.
    Missing,
}

/// A revision behind a coverage cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverageSetup {
    pub project: ProjectId,
    pub revision: RevisionId,
    pub label: String,
    pub status: Status,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverageCell {
    pub state: CoverageState,
    /// The approved setups, or failing that the ones under test.
    pub setups: Vec<CoverageSetup>,
    /// Drafts that exist for this cell.
    pub drafts: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverageRow {
    pub car: String,
    pub sim: Sim,
    /// One per column.
    pub cells: Vec<CoverageCell>,
}

/// Cars against conditions.
#[derive(Debug, Clone, PartialEq)]
pub struct CoverageMatrix {
    /// Only stage, surface and condition are set.
    pub columns: Vec<Conditions>,
    pub rows: Vec<CoverageRow>,
}

/// Which car has a setup for what. Rows and columns come from the projects
/// and from `wanted`, so a rally's itinerary shows up as gaps to fill.
pub fn coverage<'a>(
    projects: impl IntoIterator<Item = &'a SetupProject>,
    wanted: &[Context],
) -> CoverageMatrix {
    let projects: Vec<&SetupProject> = projects.into_iter().collect();
    let mut cars: BTreeMap<(String, String), &Context> = BTreeMap::new();
    let mut slots: BTreeMap<SlotKey, &Conditions> = BTreeMap::new();
    for c in projects.iter().map(|p| p.context()).chain(wanted) {
        cars.entry(c.car_key()).or_insert(c);
        slots.entry(c.conditions.slot()).or_insert(&c.conditions);
    }
    let rows = cars
        .iter()
        .map(|(car, context)| CoverageRow {
            car: context.car.clone(),
            sim: context.sim.clone(),
            cells: slots
                .keys()
                .map(|slot| {
                    cell(projects.iter().copied().filter(|p| {
                        p.context().car_key() == *car && p.context().conditions.slot() == *slot
                    }))
                })
                .collect(),
        })
        .collect();
    let columns = slots
        .values()
        .map(|c| Conditions {
            stage: c.stage.clone(),
            surface: c.surface.clone(),
            condition: c.condition.clone(),
            ..Conditions::default()
        })
        .collect();
    CoverageMatrix { columns, rows }
}

fn cell<'a>(projects: impl Iterator<Item = &'a SetupProject>) -> CoverageCell {
    let live: Vec<(&SetupProject, &Revision)> = projects
        .flat_map(|p| p.revisions().iter().map(move |r| (p, r)))
        .filter(|(_, r)| !r.archived)
        .collect();
    let with = |status: Status| -> Vec<CoverageSetup> {
        live.iter()
            .filter(|(_, r)| r.status == status)
            .map(|(p, r)| CoverageSetup {
                project: p.id().clone(),
                revision: r.id.clone(),
                label: r.label(),
                status,
            })
            .collect()
    };
    let drafts = with(Status::Draft).len();
    let approved = with(Status::Approved);
    let testing = with(Status::Testing);
    let (state, setups) = if !approved.is_empty() {
        (CoverageState::Approved, approved)
    } else if !testing.is_empty() {
        (CoverageState::Testing, testing)
    } else {
        (CoverageState::Missing, Vec::new())
    };
    CoverageCell {
        state,
        setups,
        drafts,
    }
}

// ------------------------------------------------------------------ history

/// Something that happened in a project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryKind {
    RevisionAdded {
        parent: Option<String>,
        reason: String,
        expected_effect: String,
        /// Differing values against the parent, `None` without one.
        values_changed: Option<usize>,
    },
    StatusChanged {
        status: Status,
        note: String,
    },
    RunDriven {
        run: RunId,
        valid: bool,
        has_feedback: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEvent {
    pub at: Timestamp,
    /// `None` for a run nobody has linked yet.
    pub revision: Option<RevisionId>,
    /// `R3`, empty without a revision.
    pub label: String,
    pub by: String,
    pub kind: HistoryKind,
}

/// Everything that happened, oldest first. Archived records are left out.
#[must_use]
pub fn history(project: &SetupProject) -> Vec<HistoryEvent> {
    let mut out = Vec::new();
    for r in project.revisions().iter().filter(|r| !r.archived) {
        out.push(HistoryEvent {
            at: r.created_at,
            revision: Some(r.id.clone()),
            label: r.label(),
            by: r.author.clone(),
            kind: HistoryKind::RevisionAdded {
                parent: r
                    .parent
                    .as_ref()
                    .and_then(|p| project.revision(p))
                    .map(Revision::label),
                reason: r.reason.clone(),
                expected_effect: r.expected_effect.clone(),
                values_changed: project.changes_from_parent(r).map(|d| d.change_count()),
            },
        });
        out.extend(r.status_log.iter().map(|s| HistoryEvent {
            at: s.at,
            revision: Some(r.id.clone()),
            label: r.label(),
            by: s.by.clone(),
            kind: HistoryKind::StatusChanged {
                status: s.status,
                note: s.note.clone(),
            },
        }));
    }
    for run in project.runs().iter().filter(|r| !r.archived) {
        let revision = run.link.as_ref().map(|l| l.revision.clone());
        out.push(HistoryEvent {
            at: run.when(),
            label: revision
                .as_ref()
                .and_then(|id| project.revision(id))
                .map(Revision::label)
                .unwrap_or_default(),
            revision,
            by: run.details.driver.clone().unwrap_or_default(),
            kind: HistoryKind::RunDriven {
                run: run.id.clone(),
                valid: run.details.valid,
                has_feedback: run.details.feedback.is_some(),
            },
        });
    }
    // Stable, so a revision stays ahead of its own events in the same second.
    out.sort_by_key(|e| e.at);
    out
}

pub(crate) fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::{Condition, StageRef, Surface};
    use crate::feedback::{DriverFeedback, PhaseFeedback};
    use crate::host::SequenceHost;
    use crate::project::tests::{child, conditions, project};
    use crate::record::{DeltaSign, LinkMethod, Metric, RunDetails, StageTime};

    fn run(
        p: &mut SetupProject,
        host: &SequenceHost,
        rev: &RevisionId,
        f: impl FnOnce(&mut RunDetails),
    ) -> RunId {
        let mut d = RunDetails {
            conditions: conditions(),
            ..RunDetails::default()
        };
        f(&mut d);
        let id = p.add_run(host, d).unwrap();
        p.link_run(host, &id, rev, LinkMethod::UserSelected, "me", "")
            .unwrap();
        id
    }

    fn rated(balance: i8) -> Option<DriverFeedback> {
        let mut f = PhaseFeedback::new(Phase::MidCorner);
        f.balance = Some(balance);
        Some(DriverFeedback {
            phases: vec![f],
            ..DriverFeedback::default()
        })
    }

    #[test]
    fn repeated_single_change_runs_carry_no_caveat() {
        let host = SequenceHost::new(0);
        let (mut p, a) = project(&host);
        let b = child(&mut p, &host, &a, "FrontRollBarStiffness", 14000.0);
        for (rev, times, balance) in [(&a, [200.0, 201.0], 2), (&b, [197.0, 198.0], 0)] {
            for t in times {
                run(&mut p, &host, rev, |d| {
                    d.stage_time = Some(StageTime::entered(t));
                    d.feedback = rated(balance);
                    d.metrics = vec![Metric::new("k", "g", "K", "m", t)];
                });
            }
        }
        let c = compare(p.view(&a).unwrap(), p.view(&b).unwrap());
        assert_eq!(c.parameters_changed, 1);
        let g = &c.groups[0];
        assert_eq!(g.strength(), Strength::Repeated, "{:?}", g.caveats);
        assert!((g.times[0].seconds.delta() + 3.0).abs() < 1e-9);
        assert_eq!(g.times[0].seconds.left.runs, 2);
        assert_eq!(g.metrics[0].values.right.mean, 197.5);
        assert_eq!(
            g.phases[0].describe_balance(),
            "mid-corner: understeer +2 (2 runs) -> neutral 0 (2 runs), 2 towards oversteer"
        );
    }

    #[test]
    fn unlike_runs_never_enter_a_time_comparison() {
        let host = SequenceHost::new(0);
        let (mut p, a) = project(&host);
        let b = child(&mut p, &host, &a, "FrontRollBarStiffness", 14000.0);
        let timed = |d: &mut RunDetails| d.stage_time = Some(StageTime::entered(100.0));
        run(&mut p, &host, &a, timed);
        run(&mut p, &host, &b, |d| {
            timed(d);
            d.conditions.condition = Some(Condition::Wet);
        });
        run(&mut p, &host, &b, |d| {
            timed(d);
            d.conditions.stage = Some(StageRef::new("LoutrakiFullReverse"));
        });
        run(&mut p, &host, &b, |d| {
            timed(d);
            d.conditions.stage = None;
        });
        run(&mut p, &host, &b, |d| {
            timed(d);
            d.valid = false;
        });
        let c = compare(p.view(&a).unwrap(), p.view(&b).unwrap());
        assert!(c.groups.is_empty());
        assert_eq!(c.excluded.len(), 5);
    }

    #[test]
    fn entered_and_measured_times_are_not_ranked_against_each_other() {
        let host = SequenceHost::new(0);
        let (mut p, a) = project(&host);
        let b = child(&mut p, &host, &a, "FrontRollBarStiffness", 14000.0);
        run(&mut p, &host, &a, |d| {
            d.stage_time = Some(StageTime::entered(100.0));
        });
        run(&mut p, &host, &b, |d| {
            d.stage_time = Some(StageTime::measured(90.0));
        });
        let c = compare(p.view(&a).unwrap(), p.view(&b).unwrap());
        assert!(c.groups[0].times.is_empty());
        assert!(c.groups[0].caveats.contains(&Caveat::TimeSourcesDiffer));

        run(&mut p, &host, &a, |d| {
            d.stage_time = Some(StageTime::measured(95.0));
        });
        let c = compare(p.view(&a).unwrap(), p.view(&b).unwrap());
        let times = &c.groups[0].times;
        assert_eq!(times.len(), 1);
        assert_eq!(times[0].source, TimeSource::MeasuredFromTelemetry);
        assert_eq!(times[0].seconds.left.runs, 1);
        assert_eq!(times[0].seconds.delta(), -5.0);
    }

    #[test]
    fn weak_evidence_is_flagged() {
        let host = SequenceHost::new(0);
        let (mut p, a) = project(&host);
        let mut d = p.draft(&a).unwrap();
        let n = sde_setup::SetupValue::Number;
        d.set("Car", "FrontRollBarStiffness", n(1.0)).unwrap();
        d.set_linked("SpringDamperLF", "SpringStiffness", n(2.0))
            .unwrap();
        let b = p
            .commit(&host, &d, crate::project::tests::because("two"))
            .unwrap();
        let ra = run(&mut p, &host, &a, |d| d.driver = Some("A".into()));
        let rb = run(&mut p, &host, &b, |d| d.driver = Some("B".into()));
        p.set_trace(
            &rb,
            TraceComparison {
                reference: ra,
                delta_s: 1.25,
                sign: DeltaSign::OtherMinusReference,
                overlap_m: 5200.0,
                reference_distance_derived: true,
                other_distance_derived: true,
            },
        )
        .unwrap();
        let c = compare(p.view(&a).unwrap(), p.view(&b).unwrap());
        // Two springs changed together are one parameter.
        assert_eq!((c.values.change_count(), c.parameters_changed), (3, 2));
        let g = &c.groups[0];
        assert_eq!(g.strength(), Strength::Weak);
        for want in [
            Caveat::SingleRun { left: 1, right: 1 },
            Caveat::MultipleParameters(2),
            Caveat::DriversDiffer,
            Caveat::DerivedDistance,
        ] {
            assert!(g.caveats.contains(&want), "{want:?}");
        }
        assert_eq!(g.traces[0].other, rb);
        assert!(g.traces[0]
            .trace
            .describe()
            .starts_with("+1.250 s over 5200 m"));
    }

    #[test]
    fn baselines_rank_stage_then_surface_then_condition() {
        let host = SequenceHost::new(0);
        let make = |stage: &str, surface, condition| {
            let (mut p, _) = project(&host);
            let mut c = p.context().clone();
            c.conditions.stage = Some(StageRef::new(stage));
            c.conditions.surface = Some(surface);
            c.conditions.condition = Some(condition);
            p.set_context(c).unwrap();
            p.rename(stage).unwrap();
            p
        };
        let tarmac = make("Other tarmac", Surface::Tarmac, Condition::Dry);
        let wet = make("Other wet", Surface::Gravel, Condition::Wet);
        let dry = make("Other dry", Surface::Gravel, Condition::Dry);
        let same = make("LoutrakiFullForward", Surface::Gravel, Condition::Wet);
        let target = project(&host).0.context().clone();
        let found = find_baselines([&tarmac, &wet, &dry, &same], &target);
        let names: Vec<_> = found.iter().map(|c| c.project_name.as_str()).collect();
        assert_eq!(
            names,
            [
                "LoutrakiFullForward",
                "Other dry",
                "Other wet",
                "Other tarmac"
            ]
        );
        assert_eq!(found[0].condition, Match::Different);
        assert!(found[0].reasons.iter().any(|r| r.contains("same stage")));

        let mut other_car = target;
        other_car.car = "Peugeot206".into();
        assert!(find_baselines([&same], &other_car).is_empty());
    }

    #[test]
    fn a_run_on_the_target_counts_as_fit_and_rejected_is_left_out() {
        let host = SequenceHost::new(0);
        let (mut p, a) = project(&host);
        let target = p.context().clone();
        let mut generic = target.clone();
        generic.conditions = Conditions::default();
        p.set_context(generic).unwrap();
        assert_eq!(find_baselines([&p], &target)[0].stage, Match::Unknown);
        run(&mut p, &host, &a, |_| {});
        let c = &find_baselines([&p], &target)[0];
        assert_eq!((c.stage, c.valid_runs), (Match::Exact, 1));
        assert!(c.reasons[1].contains("driven on"));
        p.set_status(&host, &a, Status::Rejected, "", "").unwrap();
        assert!(find_baselines([&p], &target).is_empty());
    }

    #[test]
    fn coverage_shows_gaps() {
        let host = SequenceHost::new(0);
        let (mut p, a) = project(&host);
        let mut wanted = p.context().clone();
        wanted.car = "Peugeot206".into();
        let m = coverage([&p], std::slice::from_ref(&wanted));
        assert_eq!((m.rows.len(), m.columns.len()), (2, 1));
        assert_eq!(m.rows[0].cells[0].state, CoverageState::Missing);
        assert_eq!(m.rows[0].cells[0].drafts, 1);
        p.set_status(&host, &a, Status::Approved, "", "").unwrap();
        let m = coverage([&p], &[wanted]);
        assert_eq!(m.rows[0].cells[0].state, CoverageState::Approved);
        assert_eq!(m.rows[0].cells[0].setups[0].revision, a);
        assert_eq!(m.rows[1].cells[0].state, CoverageState::Missing);
    }

    #[test]
    fn history_is_in_time_order() {
        let host = SequenceHost::new(0);
        let (mut p, a) = project(&host);
        run(&mut p, &host, &a, |_| {});
        let b = child(&mut p, &host, &a, "FrontRollBarStiffness", 1.0);
        p.set_status(&host, &b, Status::Testing, "Eng", "go")
            .unwrap();
        let h = history(&p);
        assert_eq!(h.len(), 4);
        assert!(h.windows(2).all(|w| w[0].at <= w[1].at));
        assert!(matches!(
            &h[2].kind,
            HistoryKind::RevisionAdded { parent: Some(p), values_changed: Some(1), .. } if p == "R1"
        ));
    }
}
