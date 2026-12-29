//! A setup project: revisions, runs, and the rules for changing them.

use std::collections::HashSet;

use sde_setup::{diff, Setup, SetupDiff};
use serde::{Deserialize, Serialize};

use crate::context::{Context, Extra};
use crate::draft::{Constraint, Draft};
use crate::error::WorkbookError;
use crate::feedback::DriverFeedback;
use crate::host::{Host, Timestamp};
use crate::import::ImportedSetup;
use crate::record::{
    LinkMethod, Origin, ProjectId, Revision, RevisionId, RevisionLink, Run, RunDetails, RunId,
    Status, StatusChange, TraceComparison,
};
use crate::values::{self, Fingerprint};

/// What `project.json` holds: everything except revisions and runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectInfo {
    pub id: ProjectId,
    pub name: String,
    pub context: Context,
    pub created_at: Timestamp,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    /// Printed on the service sheet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_questions: Vec<String>,
    /// Limits the user entered for this car.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub constraints: Vec<Constraint>,
    /// Fields from a newer version, kept as they were.
    #[serde(flatten)]
    pub extra: Extra,
}

impl ProjectInfo {
    pub(crate) fn validate(&self) -> Result<(), WorkbookError> {
        if self.name.trim().is_empty() {
            return Err(WorkbookError::invalid("project name", "is empty"));
        }
        self.context.validate()?;
        self.constraints.iter().try_for_each(Constraint::validate)
    }
}

/// Who made a revision and why.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RevisionDetails {
    pub author: String,
    pub reason: String,
    pub expected_effect: String,
}

/// Result of [`SetupProject::set_status`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatusOutcome {
    /// Previously approved revisions this approval replaced.
    pub superseded: Vec<RevisionId>,
}

/// Result of merging a package into a project that already exists.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MergeReport {
    pub added_revisions: Vec<RevisionId>,
    pub added_runs: Vec<RunId>,
    /// Records that were here already and are identical.
    pub unchanged: usize,
    /// Records present on both sides with different content (a status, a
    /// note). The local version was kept.
    pub kept_local: Vec<String>,
}

/// A revision together with its project, as the queries take it.
#[derive(Debug, Clone, Copy)]
pub struct RevisionView<'a> {
    pub project: &'a SetupProject,
    pub revision: &'a Revision,
}

impl<'a> RevisionView<'a> {
    /// Runs linked to this revision, without archived ones.
    pub fn runs(self) -> impl Iterator<Item = &'a Run> {
        self.project
            .runs
            .iter()
            .filter(move |r| !r.archived && r.is_on(&self.revision.id))
    }
}

/// One car in one context, with its setup history.
#[derive(Debug, Clone, PartialEq)]
pub struct SetupProject {
    pub(crate) info: ProjectInfo,
    pub(crate) revisions: Vec<Revision>,
    pub(crate) runs: Vec<Run>,
    /// Highest revision number seen in a file that could not be read, so its
    /// number is not given out again.
    pub(crate) reserved_number: u32,
}

impl SetupProject {
    /// An empty project.
    ///
    /// # Errors
    /// [`WorkbookError::InvalidValue`] without a name or car.
    pub fn new(host: &dyn Host, name: &str, context: Context) -> Result<Self, WorkbookError> {
        let info = ProjectInfo {
            id: ProjectId::new(host)?,
            name: name.trim().to_string(),
            context,
            created_at: host.now(),
            notes: String::new(),
            open_questions: Vec::new(),
            constraints: Vec::new(),
            extra: Extra::new(),
        };
        info.validate()?;
        Ok(Self::from_parts(info, Vec::new(), Vec::new()))
    }

    pub(crate) fn from_parts(
        info: ProjectInfo,
        mut revisions: Vec<Revision>,
        mut runs: Vec<Run>,
    ) -> Self {
        revisions.sort_by(|a, b| (a.number, &a.id).cmp(&(b.number, &b.id)));
        runs.sort_by(|a, b| (a.when(), &a.id).cmp(&(b.when(), &b.id)));
        Self {
            info,
            revisions,
            runs,
            reserved_number: 0,
        }
    }

    #[must_use]
    pub fn id(&self) -> &ProjectId {
        &self.info.id
    }

    #[must_use]
    pub fn info(&self) -> &ProjectInfo {
        &self.info
    }

    #[must_use]
    pub fn context(&self) -> &Context {
        &self.info.context
    }

    /// All revisions by number, archived ones included.
    #[must_use]
    pub fn revisions(&self) -> &[Revision] {
        &self.revisions
    }

    /// All runs, archived ones included.
    #[must_use]
    pub fn runs(&self) -> &[Run] {
        &self.runs
    }

    #[must_use]
    pub fn revision(&self, id: &RevisionId) -> Option<&Revision> {
        self.revisions.iter().find(|r| r.id == *id)
    }

    #[must_use]
    pub fn run(&self, id: &RunId) -> Option<&Run> {
        self.runs.iter().find(|r| r.id == *id)
    }

    /// # Errors
    /// [`WorkbookError::NotFound`].
    pub fn view(&self, id: &RevisionId) -> Result<RevisionView<'_>, WorkbookError> {
        Ok(RevisionView {
            project: self,
            revision: self
                .revision(id)
                .ok_or_else(|| WorkbookError::not_found("revision", id))?,
        })
    }

    /// The approved revision, if there is one.
    #[must_use]
    pub fn approved(&self) -> Option<&Revision> {
        self.revisions
            .iter()
            .rev()
            .find(|r| !r.archived && r.status == Status::Approved)
    }

    /// Direct descendants of a revision.
    pub fn children<'a>(&'a self, id: &'a RevisionId) -> impl Iterator<Item = &'a Revision> {
        self.revisions
            .iter()
            .filter(move |r| r.parent.as_ref() == Some(id))
    }

    /// From the revision back to where its line started. Stops at a missing
    /// parent, and at a loop in a damaged file.
    #[must_use]
    pub fn lineage(&self, id: &RevisionId) -> Vec<&Revision> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut next = Some(id);
        while let Some(r) = next.and_then(|id| self.revision(id)) {
            if !seen.insert(&r.id) {
                break;
            }
            out.push(r);
            next = r.parent.as_ref();
        }
        out
    }

    /// What a revision changed from its parent. `None` without a readable
    /// parent.
    #[must_use]
    pub fn changes_from_parent(&self, revision: &Revision) -> Option<SetupDiff> {
        let parent = self.revision(revision.parent.as_ref()?)?;
        Some(diff(&parent.values, &revision.values))
    }

    // --- project details ---

    /// # Errors
    /// [`WorkbookError::InvalidValue`] for an empty name.
    pub fn rename(&mut self, name: &str) -> Result<(), WorkbookError> {
        self.change_info(|i| i.name = name.trim().to_string())
    }

    /// Change what the project is aimed at.
    ///
    /// # Errors
    /// [`WorkbookError::NotAllowed`] when the car would change under
    /// existing revisions, or [`WorkbookError::InvalidValue`].
    pub fn set_context(&mut self, context: Context) -> Result<(), WorkbookError> {
        if !self.revisions.is_empty() && !context.same_car(&self.info.context) {
            return Err(WorkbookError::NotAllowed(
                "the car cannot change once the project has setups; start a new project".into(),
            ));
        }
        self.change_info(|i| i.context = context)
    }

    pub fn set_notes(&mut self, notes: &str) {
        self.info.notes = notes.to_string();
    }

    /// Empty lines are dropped.
    pub fn set_open_questions(&mut self, questions: Vec<String>) {
        self.info.open_questions = questions
            .into_iter()
            .filter(|q| !q.trim().is_empty())
            .collect();
    }

    /// Set limits for a parameter, replacing earlier ones for it. Drafts
    /// made from now on use them.
    ///
    /// # Errors
    /// [`WorkbookError::InvalidValue`] if they contradict themselves.
    pub fn set_constraint(&mut self, constraint: Constraint) -> Result<(), WorkbookError> {
        constraint.validate()?;
        self.clear_constraint(&constraint.group, &constraint.key);
        self.info.constraints.push(constraint);
        Ok(())
    }

    pub fn clear_constraint(&mut self, group: &str, key: &str) {
        self.info.constraints.retain(|c| !c.is_for(group, key));
    }

    fn change_info(&mut self, f: impl FnOnce(&mut ProjectInfo)) -> Result<(), WorkbookError> {
        let mut info = self.info.clone();
        f(&mut info);
        info.validate()?;
        self.info = info;
        Ok(())
    }

    // --- revisions ---

    /// Add values that do not come from an edit, as the start of a line.
    ///
    /// # Errors
    /// [`WorkbookError::InvalidValue`] for an empty setup.
    pub fn add_values(
        &mut self,
        host: &dyn Host,
        values: Setup,
        details: RevisionDetails,
    ) -> Result<RevisionId, WorkbookError> {
        self.push_revision(host, values, None, details, Origin::Created)
    }

    /// Add an imported setup. Returns the existing revision and `false` when
    /// these values are here already. A setup saved again under the same
    /// name with other values becomes a child of the earlier import.
    ///
    /// # Errors
    /// [`WorkbookError::NotAllowed`] for another car.
    pub fn import(
        &mut self,
        host: &dyn Host,
        imported: &ImportedSetup,
    ) -> Result<(RevisionId, bool), WorkbookError> {
        if !imported.context.same_car(&self.info.context) {
            return Err(WorkbookError::NotAllowed(format!(
                "this setup is for {}, the project is for {}",
                imported.context.car, self.info.context.car
            )));
        }
        let values = values::storable(imported.values.clone());
        if let Some(r) = self.find_values(Fingerprint::of(&values)) {
            return Ok((r.id.clone(), false));
        }
        let parent = self
            .revisions
            .iter()
            .rev()
            .find(|r| {
                matches!(&r.origin, Origin::Imported(s)
                    if s.source == imported.source.source && s.name == imported.source.name)
            })
            .map(|r| r.id.clone());
        let details = RevisionDetails {
            author: imported.source.author.clone().unwrap_or_default(),
            reason: format!("Imported \"{}\"", imported.source.name),
            expected_effect: String::new(),
        };
        let origin = Origin::Imported(Box::new(imported.source.clone()));
        let id = self.push_revision(host, values, parent, details, origin)?;
        Ok((id, true))
    }

    /// First revision holding exactly these values.
    #[must_use]
    pub fn find_values(&self, fingerprint: Fingerprint) -> Option<&Revision> {
        // Recomputed, since a hand-edited file may carry an old one.
        self.revisions
            .iter()
            .find(|r| Fingerprint::of(&r.values) == fingerprint)
    }

    /// Start editing from a revision.
    ///
    /// # Errors
    /// [`WorkbookError::NotFound`].
    pub fn draft(&self, parent: &RevisionId) -> Result<Draft, WorkbookError> {
        let r = self.view(parent)?.revision;
        Ok(Draft {
            project: self.info.id.clone(),
            parent: r.id.clone(),
            base: r.values.clone(),
            values: r.values.clone(),
            constraints: self.info.constraints.clone(),
        })
    }

    /// Turn a draft into a new revision with status [`Status::Draft`].
    ///
    /// # Errors
    /// [`WorkbookError::NoChanges`], [`WorkbookError::InvalidValue`] without
    /// a reason, [`WorkbookError::NotAllowed`] for a draft of another
    /// project.
    pub fn commit(
        &mut self,
        host: &dyn Host,
        draft: &Draft,
        details: RevisionDetails,
    ) -> Result<RevisionId, WorkbookError> {
        if draft.project != self.info.id {
            return Err(WorkbookError::NotAllowed(
                "this draft belongs to another project".into(),
            ));
        }
        self.view(&draft.parent)?;
        if draft.diff().is_empty() {
            return Err(WorkbookError::NoChanges);
        }
        if details.reason.trim().is_empty() {
            return Err(WorkbookError::invalid(
                "reason",
                "say why the setup is changed",
            ));
        }
        self.push_revision(
            host,
            draft.values.clone(),
            Some(draft.parent.clone()),
            details,
            Origin::Edited,
        )
    }

    fn push_revision(
        &mut self,
        host: &dyn Host,
        values: Setup,
        parent: Option<RevisionId>,
        details: RevisionDetails,
        origin: Origin,
    ) -> Result<RevisionId, WorkbookError> {
        let values = values::storable(values);
        let revision = Revision {
            id: RevisionId::new(host)?,
            project: self.info.id.clone(),
            number: self.next_number(),
            parent,
            created_at: host.now(),
            author: details.author,
            reason: details.reason,
            expected_effect: details.expected_effect,
            origin,
            status: Status::Draft,
            status_log: Vec::new(),
            archived: false,
            fingerprint: Fingerprint::of(&values),
            values,
            extra: Extra::new(),
        };
        revision.validate()?;
        let id = revision.id.clone();
        if self.revision(&id).is_some() {
            return Err(WorkbookError::NotAllowed(format!("id {id} is in use")));
        }
        self.revisions.push(revision);
        Ok(id)
    }

    fn next_number(&self) -> u32 {
        self.revisions
            .iter()
            .map(|r| r.number)
            .max()
            .unwrap_or(0)
            .max(self.reserved_number)
            .saturating_add(1)
    }

    /// Change a revision's status and log it. A project has one approved
    /// setup: approving supersedes the previous one.
    ///
    /// # Errors
    /// [`WorkbookError::NotFound`].
    pub fn set_status(
        &mut self,
        host: &dyn Host,
        id: &RevisionId,
        status: Status,
        by: &str,
        note: &str,
    ) -> Result<StatusOutcome, WorkbookError> {
        let label = self.view(id)?.revision.label();
        let at = host.now();
        let mut outcome = StatusOutcome::default();
        for r in &mut self.revisions {
            let (new, note) = if r.id == *id {
                (status, note.to_string())
            } else if status == Status::Approved && r.status == Status::Approved {
                outcome.superseded.push(r.id.clone());
                (Status::Superseded, format!("replaced by {label}"))
            } else {
                continue;
            };
            if r.status == new && note.is_empty() {
                continue;
            }
            r.status = new;
            r.status_log.push(StatusChange {
                status: new,
                at,
                by: by.to_string(),
                note,
            });
        }
        Ok(outcome)
    }

    /// Hide a revision from the queries, or bring it back.
    ///
    /// # Errors
    /// [`WorkbookError::NotFound`].
    pub fn set_revision_archived(
        &mut self,
        id: &RevisionId,
        archived: bool,
    ) -> Result<(), WorkbookError> {
        let r = self
            .revisions
            .iter_mut()
            .find(|r| r.id == *id)
            .ok_or_else(|| WorkbookError::not_found("revision", id))?;
        r.archived = archived;
        Ok(())
    }

    // --- runs ---

    /// Record a run. Say which setup it was on with [`Self::link_run`].
    ///
    /// # Errors
    /// [`WorkbookError::InvalidValue`].
    pub fn add_run(
        &mut self,
        host: &dyn Host,
        details: RunDetails,
    ) -> Result<RunId, WorkbookError> {
        details.validate()?;
        let run = Run {
            id: RunId::new(host)?,
            project: self.info.id.clone(),
            recorded_at: host.now(),
            link: None,
            archived: false,
            details,
            traces: Vec::new(),
            extra: Extra::new(),
        };
        let id = run.id.clone();
        if self.run(&id).is_some() {
            return Err(WorkbookError::NotAllowed(format!("id {id} is in use")));
        }
        self.runs.push(run);
        Ok(id)
    }

    /// Record the user's statement that a run was driven on a revision.
    ///
    /// # Errors
    /// [`WorkbookError::NotFound`].
    pub fn link_run(
        &mut self,
        host: &dyn Host,
        run: &RunId,
        revision: &RevisionId,
        method: LinkMethod,
        by: &str,
        note: &str,
    ) -> Result<(), WorkbookError> {
        self.view(revision)?;
        let link = RevisionLink {
            revision: revision.clone(),
            method,
            at: host.now(),
            by: by.to_string(),
            note: note.to_string(),
        };
        self.run_mut(run)?.link = Some(link);
        Ok(())
    }

    /// # Errors
    /// [`WorkbookError::NotFound`].
    pub fn unlink_run(&mut self, run: &RunId) -> Result<(), WorkbookError> {
        self.run_mut(run)?.link = None;
        Ok(())
    }

    /// Correct a run's details.
    ///
    /// # Errors
    /// [`WorkbookError::NotFound`] or [`WorkbookError::InvalidValue`]; the
    /// run is unchanged then.
    pub fn update_run(
        &mut self,
        run: &RunId,
        change: impl FnOnce(&mut RunDetails),
    ) -> Result<(), WorkbookError> {
        let r = self.run_mut(run)?;
        let mut details = r.details.clone();
        change(&mut details);
        details.validate()?;
        r.details = details;
        Ok(())
    }

    /// Set or remove the driver's feedback on a run.
    ///
    /// # Errors
    /// As [`Self::update_run`].
    pub fn set_feedback(
        &mut self,
        run: &RunId,
        feedback: Option<DriverFeedback>,
    ) -> Result<(), WorkbookError> {
        self.update_run(run, |d| d.feedback = feedback)
    }

    /// Store a telemetry comparison of `other` against `trace.reference`,
    /// replacing an earlier one of the same pair.
    ///
    /// # Errors
    /// [`WorkbookError::NotFound`], [`WorkbookError::InvalidValue`], or
    /// [`WorkbookError::NotAllowed`] for a run against itself.
    pub fn set_trace(
        &mut self,
        other: &RunId,
        trace: TraceComparison,
    ) -> Result<(), WorkbookError> {
        if self.run(&trace.reference).is_none() {
            return Err(WorkbookError::not_found("run", &trace.reference));
        }
        if *other == trace.reference {
            return Err(WorkbookError::NotAllowed(
                "a run cannot be compared with itself".into(),
            ));
        }
        let r = self.run_mut(other)?;
        let mut next = r.clone();
        next.traces.retain(|t| t.reference != trace.reference);
        next.traces.push(trace);
        next.validate()?;
        *r = next;
        Ok(())
    }

    /// Hide a run from the queries, or bring it back.
    ///
    /// # Errors
    /// [`WorkbookError::NotFound`].
    pub fn set_run_archived(&mut self, run: &RunId, archived: bool) -> Result<(), WorkbookError> {
        self.run_mut(run)?.archived = archived;
        Ok(())
    }

    fn run_mut(&mut self, id: &RunId) -> Result<&mut Run, WorkbookError> {
        self.runs
            .iter_mut()
            .find(|r| r.id == *id)
            .ok_or_else(|| WorkbookError::not_found("run", id))
    }

    /// Clear parents that are neither here nor in `known` (a package of one
    /// revision has none of its ancestors), leaving a trace of which it was.
    pub(crate) fn detach_missing_parents(&mut self, known: &HashSet<RevisionId>) {
        let own: HashSet<RevisionId> = self.revisions.iter().map(|r| r.id.clone()).collect();
        for r in &mut self.revisions {
            if let Some(p) = r.parent.take_if(|p| !own.contains(p) && !known.contains(p)) {
                r.extra
                    .insert("parent_not_included".into(), String::from(p).into());
            }
        }
    }

    /// Add what another copy of this project has and this one lacks. Nothing
    /// local is overwritten.
    pub(crate) fn merge(&mut self, mut other: Self) -> MergeReport {
        let mut report = MergeReport::default();
        let known = self.revisions.iter().map(|r| r.id.clone()).collect();
        other.detach_missing_parents(&known);
        for mut r in other.revisions {
            if let Some(mine) = self.revision(&r.id) {
                // The number is only a label and may have been reassigned.
                r.number = mine.number;
                if *mine == r {
                    report.unchanged += 1;
                } else {
                    report.kept_local.push(format!("revision {}", mine.label()));
                }
                continue;
            }
            if self.revisions.iter().any(|m| m.number == r.number) {
                r.number = self.next_number();
            }
            // One approved setup per project; the local one stands.
            if r.status == Status::Approved && self.approved().is_some() {
                r.status = Status::Testing;
                report.kept_local.push(format!(
                    "approval ({} arrived as approved, now testing)",
                    r.label()
                ));
            }
            report.added_revisions.push(r.id.clone());
            self.revisions.push(r);
        }
        for mut r in other.runs {
            // A package carries only the file name of the telemetry, so the
            // fuller local path is no difference.
            if let Some(mine) = self.run(&r.id) {
                let local = mine.details.telemetry.as_deref();
                if local.map(base_name) == r.details.telemetry.as_deref().map(base_name) {
                    r.details.telemetry = local.map(ToString::to_string);
                }
            }
            match self.run(&r.id) {
                Some(mine) if *mine == r => report.unchanged += 1,
                Some(mine) => report.kept_local.push(format!("run {}", mine.id)),
                None => {
                    report.added_runs.push(r.id.clone());
                    self.runs.push(r);
                }
            }
        }
        report
    }
}

/// Last part of a Windows or Unix path.
pub(crate) fn base_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::context::{Condition, Conditions, Sim, StageRef, Surface};
    use crate::host::SequenceHost;
    use crate::record::StageTime;
    use crate::values::sheet;
    use sde_setup::SetupValue::Number;

    pub(crate) fn conditions() -> Conditions {
        Conditions {
            stage: Some(StageRef::new("LoutrakiFullForward")),
            surface: Some(Surface::Gravel),
            condition: Some(Condition::Dry),
            ..Conditions::default()
        }
    }

    /// An RBR-like project with one revision.
    pub(crate) fn project(host: &dyn Host) -> (SetupProject, RevisionId) {
        let context = Context::new("Fabia", Sim::Rbr, conditions());
        let mut p = SetupProject::new(host, "Loutraki", context).unwrap();
        let values = sheet(&[
            ("Car", "FrontRollBarStiffness", Number(16000.0), Some("N/m")),
            ("Car", "RearRollBarStiffness", Number(12000.0), Some("N/m")),
            (
                "SpringDamperLF",
                "SpringStiffness",
                Number(26000.0),
                Some("N/m"),
            ),
            (
                "SpringDamperRF",
                "SpringStiffness",
                Number(26000.0),
                Some("N/m"),
            ),
        ]);
        let id = p
            .add_values(host, values, RevisionDetails::default())
            .unwrap();
        (p, id)
    }

    pub(crate) fn because(reason: &str) -> RevisionDetails {
        RevisionDetails {
            author: "Eng".into(),
            reason: reason.into(),
            expected_effect: String::new(),
        }
    }

    /// Commit a one-parameter child revision.
    pub(crate) fn child(
        p: &mut SetupProject,
        host: &dyn Host,
        parent: &RevisionId,
        key: &str,
        value: f64,
    ) -> RevisionId {
        let mut d = p.draft(parent).unwrap();
        d.set("Car", key, Number(value)).unwrap();
        p.commit(host, &d, because("test")).unwrap()
    }

    #[test]
    fn edits_make_children_and_leave_the_parent_alone() {
        let host = SequenceHost::new(0);
        let (mut p, a) = project(&host);
        let before = p.revision(&a).unwrap().clone();
        let b = child(&mut p, &host, &a, "FrontRollBarStiffness", 14000.0);
        let c = child(&mut p, &host, &a, "FrontRollBarStiffness", 18000.0);
        assert_eq!(*p.revision(&a).unwrap(), before);
        assert_eq!(p.children(&a).count(), 2);
        assert_eq!(p.revision(&c).unwrap().label(), "R3");
        assert_eq!(p.lineage(&b).len(), 2);
        assert_eq!(
            p.changes_from_parent(p.revision(&b).unwrap())
                .unwrap()
                .change_count(),
            1
        );
    }

    #[test]
    fn commit_needs_a_change_a_reason_and_the_right_project() {
        let host = SequenceHost::new(0);
        let (mut p, a) = project(&host);
        let mut d = p.draft(&a).unwrap();
        assert!(matches!(
            p.commit(&host, &d, because("x")),
            Err(WorkbookError::NoChanges)
        ));
        d.set("Car", "FrontRollBarStiffness", Number(1.0)).unwrap();
        assert!(p.commit(&host, &d, because(" ")).is_err());
        let (mut other, _) = project(&host);
        assert!(other.commit(&host, &d, because("x")).is_err());
        assert!(p.commit(&host, &d, because("x")).is_ok());
    }

    #[test]
    fn approving_supersedes_the_previous_approval() {
        let host = SequenceHost::new(0);
        let (mut p, a) = project(&host);
        let b = child(&mut p, &host, &a, "FrontRollBarStiffness", 1.0);
        p.set_status(&host, &a, Status::Approved, "Eng", "")
            .unwrap();
        let out = p
            .set_status(&host, &b, Status::Approved, "Eng", "")
            .unwrap();
        assert_eq!(out.superseded, std::slice::from_ref(&a));
        assert_eq!(p.approved().unwrap().id, b);
        let log = &p.revision(&a).unwrap().status_log;
        assert_eq!(log.last().unwrap().note, "replaced by R2");
    }

    #[test]
    fn identical_reimports_are_recognised_and_changed_ones_follow_on() {
        let host = SequenceHost::new(0);
        let (mut p, a) = project(&host);
        let mut values = p.revision(&a).unwrap().values.clone();
        let mut import = ImportedSetup::new(values.clone(), p.context().clone());
        assert_eq!(p.import(&host, &import).unwrap(), (a, false));

        values.groups[0].entries[0].value = Number(1.0);
        import.values = values.clone();
        let (b, new) = p.import(&host, &import).unwrap();
        assert!(new);
        values.groups[0].entries[0].value = Number(2.0);
        import.values = values;
        let (c, _) = p.import(&host, &import).unwrap();
        assert_eq!(p.revision(&b).unwrap().parent, None);
        assert_eq!(p.revision(&c).unwrap().parent, Some(b));

        import.context.car = "Other".into();
        assert!(p.import(&host, &import).is_err());
    }

    #[test]
    fn a_refused_run_update_changes_nothing() {
        let host = SequenceHost::new(0);
        let (mut p, a) = project(&host);
        let run = p.add_run(&host, RunDetails::default()).unwrap();
        assert!(p
            .update_run(&run, |d| d.stage_time = Some(StageTime::entered(f64::NAN)))
            .is_err());
        assert_eq!(p.run(&run).unwrap().details, RunDetails::default());
        assert!(p.run(&run).unwrap().link.is_none());
        p.link_run(&host, &run, &a, LinkMethod::UserSelected, "me", "")
            .unwrap();
        assert_eq!(p.view(&a).unwrap().runs().count(), 1);
    }

    #[test]
    fn a_parent_loop_in_a_damaged_file_does_not_hang() {
        let host = SequenceHost::new(0);
        let (mut p, a) = project(&host);
        let b = child(&mut p, &host, &a, "FrontRollBarStiffness", 1.0);
        p.revisions[0].parent = Some(b.clone());
        assert_eq!(p.lineage(&b).len(), 2);
    }
}
