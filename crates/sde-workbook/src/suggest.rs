//! From what the driver reports to experiments worth trying.
//!
//! A small table of standard chassis practice, matched to the parameters the
//! setup really has. Every result is a hypothesis for one change at a time,
//! not a prediction: loose surfaces, driveline and driving style can all
//! reverse the usual effect.
//!
//! The physical direction ("softer") and the direction of the number are
//! kept apart. [`ValueDirection`] is only given where the unit of that
//! parameter in that sim is established (see the unit tables in
//! `sde-setup`); otherwise it says it is unknown.

use sde_setup::{SetupEntry, SetupValue};

use crate::context::Sim;
use crate::feedback::{balance_words, DriverFeedback, Phase, Symptom};
use crate::keys::{mirror, words};
use crate::project::RevisionView;
use crate::query::count;
use crate::record::{Revision, RunId};

/// A kind of adjustment the rules know about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    AntiRollBar,
    Spring,
    BumpStop,
    DamperBump,
    DamperRebound,
    TyrePressure,
    BrakePressure,
    BrakeBias,
    DiffPreload,
    RideHeight,
    Toe,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Axle {
    Front,
    Centre,
    Rear,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trigger {
    Understeer(Phase),
    Oversteer(Phase),
    Symptom(&'static Symptom),
}

struct Rule {
    trigger: Trigger,
    part: Part,
    /// `None` for either end of the car.
    axle: Option<Axle>,
    /// More or less of what the part is named for (stiffness, damping,
    /// pressure, share of front braking).
    more: bool,
    change: &'static str,
    rationale: &'static str,
    trade_off: &'static str,
}

/// Which way to move the number in the setup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValueDirection {
    Increase,
    Decrease,
    /// The change is known physically, but not which way this sim's number
    /// goes.
    Unknown {
        why: String,
    },
}

/// One parameter of the revision an experiment would touch.
#[derive(Debug, Clone, PartialEq)]
pub struct TargetParameter {
    pub group: String,
    pub key: String,
    pub label: String,
    /// Current value with its unit, if known.
    pub current: String,
}

/// One change to try, on its own.
#[derive(Debug, Clone, PartialEq)]
pub struct Experiment {
    /// What was reported, for example `mid-corner: understeer +2 (2 runs)`.
    pub because: Vec<String>,
    /// The physical change, such as `soften the front anti-roll bar`.
    pub change: String,
    /// The parameter, or its left and right halves.
    pub parameters: Vec<TargetParameter>,
    pub direction: ValueDirection,
    pub rationale: String,
    pub trade_off: String,
    /// The experiment as a sentence to test.
    pub hypothesis: String,
    /// Reports that would ask for the opposite change.
    pub opposed_by: Vec<String>,
    /// Runs whose feedback led here.
    pub runs: Vec<RunId>,
}

/// Outcome of [`suggest`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExperimentPlan {
    pub experiments: Vec<Experiment>,
    /// Usual remedies this setup offers no parameter for.
    pub not_available: Vec<String>,
    /// Phases where runs disagree, so nothing is suggested.
    pub contradictory: Vec<String>,
}

macro_rules! rule {
    ($trigger:expr, $part:ident, $axle:expr, $more:expr, $change:literal, $why:literal, $cost:literal) => {
        Rule {
            trigger: $trigger,
            part: Part::$part,
            axle: $axle,
            more: $more,
            change: $change,
            rationale: $why,
            trade_off: $cost,
        }
    };
}

const FRONT: Option<Axle> = Some(Axle::Front);
const REAR: Option<Axle> = Some(Axle::Rear);

#[rustfmt::skip]
const RULES: &[Rule] = &[
    // Mid-corner: roll stiffness distribution.
    rule!(Trigger::Understeer(Phase::MidCorner), AntiRollBar, FRONT, false,
        "soften the front anti-roll bar",
        "less load transfer across the front axle leaves the outer front tyre less overloaded",
        "more body roll and a slower response to steering"),
    rule!(Trigger::Understeer(Phase::MidCorner), AntiRollBar, REAR, true,
        "stiffen the rear anti-roll bar",
        "moves load transfer to the rear axle, which frees the front",
        "less rear traction on exit and on rough ground"),
    rule!(Trigger::Understeer(Phase::MidCorner), Spring, FRONT, false,
        "soften the front springs",
        "less front roll stiffness and better contact on uneven ground",
        "more dive under braking and less travel in reserve"),
    rule!(Trigger::Oversteer(Phase::MidCorner), AntiRollBar, REAR, false,
        "soften the rear anti-roll bar",
        "less load transfer across the rear axle leaves the outer rear tyre less overloaded",
        "more body roll; can bring understeer"),
    rule!(Trigger::Oversteer(Phase::MidCorner), AntiRollBar, FRONT, true,
        "stiffen the front anti-roll bar",
        "moves load transfer to the front axle, which steadies the rear",
        "less front grip on turn-in and on rough ground"),
    rule!(Trigger::Oversteer(Phase::MidCorner), Spring, REAR, false,
        "soften the rear springs",
        "less rear roll stiffness and better contact on uneven ground",
        "more squat and less travel in reserve"),

    // Entry: how the load moves forward and how the axles are braked.
    rule!(Trigger::Understeer(Phase::Entry), BrakeBias, None, false,
        "move brake bias rearward",
        "leaves the front tyres more grip for steering while still on the brakes",
        "the rear may lock or step out under braking"),
    rule!(Trigger::Understeer(Phase::Entry), BrakePressure, FRONT, false,
        "lower the front brake pressure",
        "moves brake balance rearward and leaves front grip for steering",
        "less total braking, and the rear may become nervous"),
    rule!(Trigger::Understeer(Phase::Entry), Spring, FRONT, false,
        "soften the front springs",
        "lets the nose settle and keeps the front tyres loaded evenly",
        "more dive and a slower response"),
    rule!(Trigger::Understeer(Phase::Entry), DiffPreload, FRONT, false,
        "reduce front differential preload",
        "lets the front wheels turn at different speeds off the throttle",
        "less stability on entry and more inside wheelspin on exit"),
    rule!(Trigger::Oversteer(Phase::Entry), BrakeBias, None, true,
        "move brake bias forward",
        "takes braking off the rear tyres so they can hold the car",
        "longer braking if the fronts lock, and more entry understeer"),
    rule!(Trigger::Oversteer(Phase::Entry), BrakePressure, REAR, false,
        "lower the rear brake pressure",
        "takes braking off the rear tyres so they can hold the car",
        "less total braking and less help rotating the car"),
    rule!(Trigger::Oversteer(Phase::Entry), DamperRebound, REAR, false,
        "reduce rear rebound damping",
        "lets the rear wheels follow the road as the rear rises",
        "the body moves faster and may float"),
    rule!(Trigger::Oversteer(Phase::Entry), DiffPreload, REAR, true,
        "increase rear differential preload",
        "ties the rear wheels together off the throttle, which steadies the car",
        "more understeer in slow corners"),

    // Braking.
    rule!(Trigger::Oversteer(Phase::Braking), BrakeBias, None, true,
        "move brake bias forward",
        "an unstable rear under braking is usually asked to brake too much",
        "the fronts may lock earlier"),
    rule!(Trigger::Oversteer(Phase::Braking), BrakePressure, REAR, false,
        "lower the rear brake pressure",
        "an unstable rear under braking is usually asked to brake too much",
        "less total braking"),
    rule!(Trigger::Understeer(Phase::Braking), BrakeBias, None, false,
        "move brake bias rearward",
        "fronts near locking cannot steer",
        "the rear may become unstable"),
    rule!(Trigger::Understeer(Phase::Braking), BrakePressure, FRONT, false,
        "lower the front brake pressure",
        "fronts near locking cannot steer",
        "less total braking"),
    rule!(Trigger::Symptom(&Symptom::FrontLocking), BrakeBias, None, false,
        "move brake bias rearward",
        "the front tyres are braked beyond their grip",
        "the rear may become unstable"),
    rule!(Trigger::Symptom(&Symptom::FrontLocking), BrakePressure, FRONT, false,
        "lower the front brake pressure",
        "the front tyres are braked beyond their grip",
        "less total braking"),
    rule!(Trigger::Symptom(&Symptom::RearLocking), BrakeBias, None, true,
        "move brake bias forward",
        "the rear tyres are braked beyond their grip",
        "the fronts may lock earlier"),
    rule!(Trigger::Symptom(&Symptom::RearLocking), BrakePressure, REAR, false,
        "lower the rear brake pressure",
        "the rear tyres are braked beyond their grip",
        "less total braking"),

    // Exit and traction.
    rule!(Trigger::Understeer(Phase::Exit), AntiRollBar, REAR, true,
        "stiffen the rear anti-roll bar",
        "moves load transfer rearward, which helps the front hold the line under power",
        "less rear traction"),
    rule!(Trigger::Understeer(Phase::Exit), Spring, REAR, true,
        "stiffen the rear springs",
        "less squat keeps more load on the front tyres",
        "less traction on rough ground"),
    rule!(Trigger::Oversteer(Phase::Exit), AntiRollBar, REAR, false,
        "soften the rear anti-roll bar",
        "keeps the inner rear tyre loaded under power",
        "more roll, and more understeer mid-corner"),
    rule!(Trigger::Oversteer(Phase::Exit), Spring, REAR, false,
        "soften the rear springs",
        "lets the rear squat and follow the ground under power",
        "less travel in reserve and slower changes of direction"),
    rule!(Trigger::Symptom(&Symptom::Wheelspin), Spring, REAR, false,
        "soften the rear springs",
        "more even tyre load over uneven ground",
        "less travel in reserve; little help if the front wheels spin"),
    rule!(Trigger::Symptom(&Symptom::Wheelspin), TyrePressure, None, false,
        "lower the tyre pressure",
        "a larger contact patch usually grips better on a firm surface",
        "less precise steering and more heat; loose surfaces can prefer the opposite"),

    // High speed.
    rule!(Trigger::Oversteer(Phase::HighSpeed), AntiRollBar, REAR, false,
        "soften the rear anti-roll bar",
        "more rear grip steadies the car in fast corners",
        "more understeer in slow corners"),
    rule!(Trigger::Oversteer(Phase::HighSpeed), Toe, REAR, true,
        "add rear toe-in",
        "rear toe-in resists the start of a slide",
        "more tyre wear and drag, less rotation in slow corners"),
    rule!(Trigger::Understeer(Phase::HighSpeed), AntiRollBar, FRONT, false,
        "soften the front anti-roll bar",
        "more front grip in fast corners",
        "slower response to steering"),
    rule!(Trigger::Symptom(&Symptom::Wandering), Toe, REAR, true,
        "add rear toe-in",
        "rear toe-in keeps the car running straight",
        "more tyre wear and drag"),
    rule!(Trigger::Symptom(&Symptom::SlowTurnIn), AntiRollBar, FRONT, true,
        "stiffen the front anti-roll bar",
        "the car takes its set sooner, so it answers the wheel faster",
        "less front grip mid-corner"),
    rule!(Trigger::Symptom(&Symptom::SnapOversteer), DamperRebound, REAR, false,
        "reduce rear rebound damping",
        "keeps the rear tyres in contact when load comes off them quickly",
        "more body movement"),

    // Jumps and bumps.
    rule!(Trigger::Symptom(&Symptom::Bottoming), DamperBump, None, true,
        "increase bump damping",
        "absorbs more of the landing before the travel runs out",
        "harsher over small bumps"),
    rule!(Trigger::Symptom(&Symptom::Bottoming), Spring, None, true,
        "stiffen the springs",
        "uses less travel for the same load",
        "less grip on rough ground; springs also set ride height"),
    rule!(Trigger::Symptom(&Symptom::Bottoming), RideHeight, None, true,
        "raise the car",
        "gives more travel before contact",
        "a higher centre of gravity and more load transfer"),
    rule!(Trigger::Symptom(&Symptom::Bottoming), BumpStop, None, true,
        "stiffen the bump stops",
        "a firmer end to the travel",
        "a harder kick when they are reached"),
    rule!(Trigger::Symptom(&Symptom::Harsh), DamperBump, None, false,
        "reduce bump damping",
        "lets the wheels move over bumps without lifting the car",
        "may bottom out on landings"),
    rule!(Trigger::Symptom(&Symptom::Harsh), Spring, None, false,
        "soften the springs",
        "keeps the tyres in contact over rough ground",
        "more roll and pitch, less travel in reserve"),
    rule!(Trigger::Symptom(&Symptom::Floating), DamperRebound, None, true,
        "increase rebound damping",
        "stops the body rising and bouncing after a compression",
        "too much holds the wheels up over a series of bumps"),
];

/// Suggest experiments for a revision from the feedback on its runs.
///
/// Runs marked as not valid count too: a spoiled time does not spoil what
/// the driver felt.
#[must_use]
pub fn suggest(view: RevisionView<'_>) -> ExperimentPlan {
    let feedback: Vec<(&RunId, &DriverFeedback)> = view
        .runs()
        .filter_map(|r| Some((&r.id, r.details.feedback.as_ref()?)))
        .collect();
    let mut plan = ExperimentPlan::default();
    let reports = reports(&feedback, &mut plan.contradictory);

    // (part, axle, wants more) of each experiment, to spot opposites.
    let mut made: Vec<(Part, bool)> = Vec::new();
    for rule in RULES {
        for report in reports.iter().filter(|r| r.trigger == rule.trigger) {
            let targets = targets(view.revision, rule);
            if targets.is_empty() {
                let text = format!("{} (for {})", rule.change, report.text);
                if !plan.not_available.contains(&text) {
                    plan.not_available.push(text);
                }
            }
            for (parameters, unit) in targets {
                add(&mut plan, &mut made, view, rule, report, parameters, unit);
            }
        }
    }
    mark_opposites(&mut plan.experiments, &made);
    plan
}

struct Report {
    trigger: Trigger,
    text: String,
    runs: Vec<RunId>,
}

fn reports(feedback: &[(&RunId, &DriverFeedback)], contradictory: &mut Vec<String>) -> Vec<Report> {
    let mut out = Vec::new();
    for phase in Phase::ALL {
        let rated: Vec<(&RunId, f64)> = feedback
            .iter()
            .filter_map(|(id, f)| Some((*id, f.balance(phase)?)))
            .collect();
        if rated.is_empty() {
            continue;
        }
        if rated.iter().any(|r| r.1 > 0.0) && rated.iter().any(|r| r.1 < 0.0) {
            contradictory.push(format!(
                "{}: some runs report understeer, others oversteer",
                phase.label()
            ));
            continue;
        }
        #[allow(clippy::cast_precision_loss)] // run counts are small
        let mean = rated.iter().map(|r| r.1).sum::<f64>() / rated.len() as f64;
        // Positive is understeer. Below one step there is nothing to fix.
        let trigger = if mean >= 1.0 {
            Trigger::Understeer(phase)
        } else if mean <= -1.0 {
            Trigger::Oversteer(phase)
        } else {
            continue;
        };
        out.push(Report {
            trigger,
            text: format!(
                "{}: {} ({})",
                phase.label(),
                balance_words(mean),
                count(rated.len(), "run")
            ),
            runs: rated.iter().map(|r| r.0.clone()).collect(),
        });
    }
    for symptom in Symptom::KNOWN {
        let runs: Vec<RunId> = feedback
            .iter()
            .filter(|(_, f)| f.phases.iter().any(|p| p.symptoms.contains(symptom)))
            .map(|(id, _)| (*id).clone())
            .collect();
        if !runs.is_empty() {
            out.push(Report {
                trigger: Trigger::Symptom(symptom),
                text: format!("{symptom} ({})", count(runs.len(), "run")),
                runs,
            });
        }
    }
    out
}

fn add(
    plan: &mut ExperimentPlan,
    made: &mut Vec<(Part, bool)>,
    view: RevisionView<'_>,
    rule: &Rule,
    report: &Report,
    parameters: Vec<TargetParameter>,
    unit: Option<&str>,
) {
    // The same change asked for by another report: one experiment, two
    // reasons.
    let same = plan
        .experiments
        .iter()
        .zip(made.iter())
        .position(|(e, m)| e.parameters == parameters && m.1 == rule.more);
    if let Some(e) = same.and_then(|i| plan.experiments.get_mut(i)) {
        e.because.push(report.text.clone());
        for r in &report.runs {
            if !e.runs.contains(r) {
                e.runs.push(r.clone());
            }
        }
        return;
    }
    let direction = if higher_is_more(&view.project.context().sim, rule.part, unit) {
        if rule.more {
            ValueDirection::Increase
        } else {
            ValueDirection::Decrease
        }
    } else {
        ValueDirection::Unknown {
            why: format!(
                "what a higher number means for this parameter in {} is not established; \
                 check it in the game's setup screen",
                view.project.context().sim
            ),
        }
    };
    made.push((rule.part, rule.more));
    plan.experiments.push(Experiment {
        because: vec![report.text.clone()],
        change: rule.change.to_string(),
        parameters,
        direction,
        rationale: rule.rationale.to_string(),
        trade_off: rule.trade_off.to_string(),
        hypothesis: format!(
            "If we {} and change nothing else, the driver should report less of \"{}\".",
            rule.change, report.text
        ),
        opposed_by: Vec::new(),
        runs: report.runs.clone(),
    });
}

fn mark_opposites(experiments: &mut [Experiment], made: &[(Part, bool)]) {
    let found: Vec<Vec<String>> = experiments
        .iter()
        .zip(made)
        .map(|(e, m)| {
            experiments
                .iter()
                .zip(made)
                .filter(|(o, n)| o.parameters == e.parameters && n.1 != m.1)
                .flat_map(|(o, _)| o.because.clone())
                .collect()
        })
        .collect();
    for (e, o) in experiments.iter_mut().zip(found) {
        e.opposed_by = o;
    }
}

/// Parameters of the revision a rule applies to, each with its unit. A
/// left/right pair is one target; anything else is a separate experiment, so
/// that only one thing changes at a time.
fn targets<'a>(
    revision: &'a Revision,
    rule: &Rule,
) -> Vec<(Vec<TargetParameter>, Option<&'a str>)> {
    let setup = &revision.values;
    let mut out: Vec<(Vec<TargetParameter>, Option<&str>)> = Vec::new();
    for g in &setup.groups {
        for e in &g.entries {
            if !matches!(e.value, SetupValue::Number(_)) {
                continue;
            }
            let Some((part, axle)) = classify(&g.key, &e.key) else {
                continue;
            };
            if part != rule.part || (rule.axle.is_some() && axle != rule.axle) {
                continue;
            }
            let taken = out
                .iter()
                .flat_map(|(ps, _)| ps)
                .any(|p| p.group == g.key && p.key == e.key);
            if taken {
                continue;
            }
            let mut parameters = vec![target(&g.key, &g.name, e)];
            if let Some((mg, mk)) = mirror(setup, &g.key, &e.key) {
                if let Some(twin) = setup.group(&mg) {
                    if let Some(te) = twin.entry(&mk) {
                        parameters.push(target(&twin.key, &twin.name, te));
                    }
                }
            }
            out.push((parameters, e.unit.as_deref()));
        }
    }
    out
}

fn target(group: &str, group_name: &str, e: &SetupEntry) -> TargetParameter {
    TargetParameter {
        group: group.to_string(),
        key: e.key.clone(),
        label: format!("{group_name} / {}", e.label),
        current: e.display(),
    }
}

/// Recognise an adjustment by the words in its name. Unsure means `None`.
fn classify(group: &str, key: &str) -> Option<(Part, Option<Axle>)> {
    let g: Vec<String> = words(group).into_iter().map(|w| w.1).collect();
    let k: Vec<String> = words(key).into_iter().map(|w| w.1).collect();
    let in_key = |any: &[&str]| k.iter().any(|w| any.contains(&w.as_str()));
    let anywhere = |any: &[&str]| in_key(any) || g.iter().any(|w| any.contains(&w.as_str()));

    let axles: Vec<Axle> = [
        (Axle::Front, &["front", "lf", "rf", "fl", "fr"][..]),
        (Axle::Centre, &["center", "centre"]),
        (Axle::Rear, &["rear", "lb", "rb", "rl", "rr", "lr"]),
    ]
    .into_iter()
    .filter(|(_, names)| anywhere(names))
    .map(|(a, _)| a)
    .collect();
    let axle = match axles.as_slice() {
        [one] => Some(*one),
        _ => None,
    };

    // Handbrakes, damper knee speeds and ratios share words with the real
    // thing but do something else.
    if in_key(&[
        "handbrake",
        "break",
        "threshold",
        "velocity",
        "ratio",
        "slot",
    ]) {
        return None;
    }
    let brakes = &["brake", "brakes"];
    let stiff = in_key(&["stiffness", "rate"]);
    let part = if (in_key(&["bump"]) && in_key(&["stop"])) || in_key(&["bumpstop"]) {
        stiff.then_some(Part::BumpStop)?
    } else if anywhere(&["arb", "antiroll"]) || (anywhere(&["roll"]) && anywhere(&["bar"])) {
        (stiff || in_key(&["arb"])).then_some(Part::AntiRollBar)?
    } else if in_key(&["bias"]) && anywhere(brakes) {
        // Without "front" the reference axle is not known.
        in_key(&["front"]).then_some(Part::BrakeBias)?
    } else if in_key(&["pressure"]) && anywhere(brakes) {
        Part::BrakePressure
    } else if in_key(&["pressure"]) && anywhere(&["tyre", "tire", "tyres", "tires"]) {
        Part::TyrePressure
    } else if in_key(&["spring"]) && stiff {
        Part::Spring
    } else if anywhere(&["damper", "dampers", "damping"]) && in_key(&["bump", "compression"]) {
        Part::DamperBump
    } else if anywhere(&["damper", "dampers", "damping"]) && in_key(&["rebound"]) {
        Part::DamperRebound
    } else if in_key(&["preload"]) && anywhere(&["diff", "differential", "differentials", "lsd"]) {
        Part::DiffPreload
    } else if in_key(&["ride"]) && in_key(&["height"]) {
        Part::RideHeight
    } else if in_key(&["toe"]) {
        Part::Toe
    } else {
        return None;
    };
    Some((part, axle))
}

/// Whether a higher number is known to mean more of what the part is named
/// for. Rests on units confirmed against captures (`sde-setup`), so a
/// parameter without a confirmed unit is never assumed.
fn higher_is_more(sim: &Sim, part: Part, unit: Option<&str>) -> bool {
    let Some(unit) = unit else { return false };
    match sim {
        Sim::Rbr => matches!(
            (part, unit),
            (Part::AntiRollBar | Part::Spring | Part::BumpStop, "N/m")
                | (Part::DamperBump | Part::DamperRebound, "Ns/m")
                | (Part::BrakePressure | Part::TyrePressure, "Pa")
        ),
        Sim::AcRally => matches!((part, unit), (Part::TyrePressure, "psi")),
        Sim::Other(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feedback::PhaseFeedback;
    use crate::host::SequenceHost;
    use crate::project::tests::project;
    use crate::project::{RevisionDetails, SetupProject};
    use crate::record::{LinkMethod, RevisionId, RunDetails};
    use crate::values::sheet;
    use crate::Context;
    use sde_setup::SetupValue::Number;

    fn report(p: &mut SetupProject, host: &SequenceHost, rev: &RevisionId, f: PhaseFeedback) {
        let run = p
            .add_run(
                host,
                RunDetails {
                    feedback: Some(DriverFeedback {
                        phases: vec![f],
                        ..DriverFeedback::default()
                    }),
                    ..RunDetails::default()
                },
            )
            .unwrap();
        p.link_run(host, &run, rev, LinkMethod::UserSelected, "", "")
            .unwrap();
    }

    fn balance(phase: Phase, v: i8) -> PhaseFeedback {
        let mut f = PhaseFeedback::new(phase);
        f.balance = Some(v);
        f
    }

    /// The sign contract shared with `sde-analysis`.
    #[test]
    fn positive_mid_corner_is_understeer_and_negative_is_oversteer() {
        for (rating, word, change, direction) in [
            (
                2,
                "understeer",
                "soften the front anti-roll bar",
                ValueDirection::Decrease,
            ),
            (
                -2,
                "oversteer",
                "stiffen the front anti-roll bar",
                ValueDirection::Increase,
            ),
        ] {
            let host = SequenceHost::new(0);
            let (mut p, a) = project(&host);
            report(&mut p, &host, &a, balance(Phase::MidCorner, rating));
            let plan = suggest(p.view(&a).unwrap());
            let front = plan
                .experiments
                .iter()
                .find(|e| e.parameters[0].key == "FrontRollBarStiffness")
                .unwrap();
            assert_eq!(front.change, change);
            assert_eq!(front.direction, direction);
            for e in &plan.experiments {
                assert!(e.because[0].contains(word), "{:?}", e.because);
            }
        }
    }

    #[test]
    fn a_pair_is_one_experiment_and_missing_parameters_are_said() {
        let host = SequenceHost::new(0);
        let (mut p, a) = project(&host);
        report(&mut p, &host, &a, balance(Phase::MidCorner, 3));
        let plan = suggest(p.view(&a).unwrap());
        let spring = plan
            .experiments
            .iter()
            .find(|e| e.change.contains("springs"))
            .unwrap();
        assert_eq!(spring.parameters.len(), 2);
        report(&mut p, &host, &a, balance(Phase::Entry, 3));
        let plan = suggest(p.view(&a).unwrap());
        assert!(plan.not_available.iter().any(|t| t.contains("brake bias")));
        // Front springs are asked for twice, but listed once.
        let n = plan
            .experiments
            .iter()
            .filter(|e| e.change.contains("front springs"))
            .count();
        assert_eq!(n, 1);
    }

    #[test]
    fn disagreement_gives_no_advice_and_opposites_are_marked() {
        let host = SequenceHost::new(0);
        let (mut p, a) = project(&host);
        report(&mut p, &host, &a, balance(Phase::MidCorner, 2));
        report(&mut p, &host, &a, balance(Phase::Exit, -2));
        let plan = suggest(p.view(&a).unwrap());
        let rear: Vec<_> = plan
            .experiments
            .iter()
            .filter(|e| e.change.contains("rear anti-roll bar"))
            .collect();
        assert_eq!(rear.len(), 2);
        assert!(rear.iter().all(|e| !e.opposed_by.is_empty()));

        report(&mut p, &host, &a, balance(Phase::MidCorner, -2));
        let plan = suggest(p.view(&a).unwrap());
        assert_eq!(plan.contradictory.len(), 1);
        assert!(!plan
            .experiments
            .iter()
            .any(|e| e.because[0].starts_with("mid-corner")));
    }

    #[test]
    fn ac_rally_numbers_without_a_confirmed_unit_get_no_direction() {
        let host = SequenceHost::new(0);
        let mut p = SetupProject::new(
            &host,
            "x",
            Context::new("c", Sim::AcRally, Default::default()),
        )
        .unwrap();
        let values = sheet(&[
            ("Axles", "Front.ARBStiffness", Number(3.0), None),
            (
                "Wheels",
                "FrontLeft.TyrePressure",
                Number(31.0),
                Some("psi"),
            ),
        ]);
        let a = p
            .add_values(&host, values, RevisionDetails::default())
            .unwrap();
        let mut f = balance(Phase::MidCorner, 2);
        f.symptoms = vec![Symptom::Wheelspin];
        report(&mut p, &host, &a, f);
        let plan = suggest(p.view(&a).unwrap());
        assert!(matches!(
            plan.experiments[0].direction,
            ValueDirection::Unknown { .. }
        ));
        assert_eq!(plan.experiments[1].direction, ValueDirection::Decrease);
    }

    #[test]
    fn names_that_only_look_alike_are_not_matched() {
        let c = |g, k| classify(g, k);
        assert_eq!(
            c("SpringDamperLB", "DampingBump"),
            Some((Part::DamperBump, REAR))
        );
        assert_eq!(
            c("Control", "MaxBrakePressureFront"),
            Some((Part::BrakePressure, FRONT))
        );
        assert_eq!(
            c("Brakes", "BrakesMain.FrontBias"),
            Some((Part::BrakeBias, FRONT))
        );
        assert_eq!(
            c("SpringDamperLF", "BumpStopStiffnessFront_NGP"),
            Some((Part::BumpStop, FRONT))
        );
        assert_eq!(c("SpringDamperLF", "HighSpeedBreakReboundFront_NGP"), None);
        assert_eq!(c("SpringDamperLF", "SpringLength"), None);
        assert_eq!(c("Car", "HandbrakePercentage_NGP"), None);
        assert_eq!(c("Brakes", "Bias"), None);
    }
}
