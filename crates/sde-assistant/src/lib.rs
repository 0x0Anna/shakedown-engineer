//! The setup assistant: a conversation with a language model about one run and the
//! setup it was driven on. Replies carry recommended changes as data, which
//! [`Recommendation::check`] tests against the open setup; nothing here
//! writes a file.
//!
//! # What is sent
//!
//! [`run_text`] and [`setup_text`], exactly as they return it, and what the
//! user types. That is the analysis, the car and stage names, and the values
//! of the setup next to the range the car's other setups use and the one the
//! game allows. An answer with changes that cannot be made is sent back once
//! with the reasons, see [`ask`]. Never the
//! telemetry itself, nor the driver's name, file names, paths or the names
//! of setups.
//!
//! # Who answers
//!
//! A [`Provider`]: Claude, a model of OpenAI, one that LM Studio or llama.cpp
//! runs locally, or one behind OpenRouter or another server that speaks
//! OpenAI's format. The account for Claude is whatever the Anthropic
//! SDK finds: `ANTHROPIC_API_KEY`, or the sign-in of `ant auth login`. OpenAI's
//! key is `OPENAI_API_KEY`, OpenRouter's `OPENROUTER_API_KEY`, and that of a
//! custom provider `CUSTOM_API_KEY`; without those it is the one the user saved
//! in the system's credential store, see [`KeySlot`]. No key is logged or
//! written to a file, and each goes only to the provider it is for.

// As in the rest of the workspace: these fire on product names and on the
// context-first doc style.
#![allow(clippy::doc_markdown, clippy::too_long_first_doc_paragraph)]

mod claude;
mod job;
mod keys;
mod openai;
mod prompt;
mod provider;

pub use job::Job;
pub use keys::{KeySlot, KeyState, STORE_NAME};
pub use prompt::{run_text, setup_text};
pub use provider::{ask, Provider, Server, ServerKind};

use schemars::JsonSchema;
use sde_setup::edit::{check_all, Checked};
use sde_setup::limits::Limits;
use sde_setup::Setup;
use serde::{Deserialize, Serialize};

/// What the model answers with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Reply {
    /// The answer to the driver, in plain text without Markdown.
    pub answer: String,
    /// Setup changes worth trying, most useful first. Empty if the question
    /// does not call for any.
    pub recommendations: Vec<Recommendation>,
}

/// A reply and what it took.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub reply: Reply,
    /// Everything read, cached or not.
    pub input_tokens: u64,
    pub output_tokens: u64,
}

/// One thing to try: all of its changes belong together.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Recommendation {
    /// The change in a few words, such as "Soften the rear anti-roll bar".
    pub title: String,
    /// Why, naming the evidence it rests on.
    pub reason: String,
    /// What may get worse.
    pub trade_off: String,
    pub changes: Vec<ProposedChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProposedChange {
    /// The group, copied from the setup table.
    pub group: String,
    /// The key, copied from the setup table.
    pub key: String,
    /// The new value in the unit of the table, without the unit.
    pub value: String,
}

impl Recommendation {
    /// The changes that can be made to `setup`.
    ///
    /// # Errors
    ///
    /// Why it cannot be applied. One bad change rejects them all, since half
    /// a recommendation (one side of the car, say) is another one.
    pub fn check(
        &self,
        setup: &Setup,
        siblings: &[Setup],
        limits: &Limits,
    ) -> Result<Vec<Checked>, String> {
        let changes: Vec<_> = self
            .changes
            .iter()
            .map(|c| (group_of(setup, c), c.key.as_str(), c.value.as_str()))
            .collect();
        let checked = check_all(setup, siblings, limits, &changes)?;
        if checked.is_empty() {
            return Err("It names no value to change.".into());
        }
        Ok(checked)
    }
}

/// The group a change means. Models sometimes copy the key and name another
/// group; if only one group has that key, it is clear which value was meant.
fn group_of<'a>(setup: &'a Setup, change: &'a ProposedChange) -> &'a str {
    let named = setup.group(&change.group);
    if named.is_some_and(|g| g.entry(&change.key).is_some()) {
        return &change.group;
    }
    let mut with_key = setup
        .groups
        .iter()
        .filter(|g| g.entry(&change.key).is_some());
    match (with_key.next(), with_key.next()) {
        (Some(only), None) => &only.key,
        _ => &change.group,
    }
}

/// The conversation so far. Only finished exchanges are in it, so a failed
/// or stopped question leaves no trace.
#[derive(Debug, Clone, Default)]
pub struct Conversation {
    /// What was sent and the reply, as JSON.
    turns: Vec<(String, String)>,
    context: String,
}

/// A question ready to be sent.
#[derive(Debug, Clone)]
pub struct Question {
    turns: Vec<(String, String)>,
    text: String,
    context: String,
}

impl Question {
    /// The question that sends `reply` back, with why each of `problems`
    /// cannot be used.
    fn correction(&self, reply: &Reply, problems: &[String]) -> Self {
        let mut turns = self.turns.clone();
        let reply = serde_json::to_string(reply).unwrap_or_default();
        turns.push((self.text.clone(), reply));
        Self {
            turns,
            text: format!(
                "The app cannot use some of these recommendations:\n- {}\n\nGive the whole reply \
                 again with these corrected. Copy group and key from the setup table, and make each \
                 value a bare number or option it allows. If something cannot be corrected, leave \
                 it out or recommend something else for the same problem. The driver sees only the \
                 new reply, so do not mention this message.",
                problems.join("\n- ")
            ),
            context: self.context.clone(),
        }
    }
}

impl Conversation {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.turns.is_empty()
    }

    /// `run` and `setup` are the texts of [`run_text`] and [`setup_text`].
    /// They are only sent when they differ from the last ones.
    #[must_use]
    pub fn question(&self, run: Option<&str>, setup: Option<&str>, question: &str) -> Question {
        let context = format!(
            "<run>\n{}\n</run>\n<setup>\n{}\n</setup>",
            run.unwrap_or("No recording is open."),
            setup.unwrap_or("No setup is open, so recommend no changes to values.")
        );
        let question = question.trim();
        let text = if context == self.context {
            question.to_string()
        } else {
            format!("{context}\n\n{question}")
        };
        Question {
            turns: self.turns.clone(),
            text,
            context,
        }
    }

    /// Add an answered question.
    pub fn add(&mut self, question: Question, reply: &Reply) {
        let reply = serde_json::to_string(reply).unwrap_or_default();
        self.turns.push((question.text, reply));
        self.context = question.context;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sde_setup::{SetupEntry, SetupGroup, SetupValue};

    fn setup(name: &str, bar: f64, pads: &str) -> Setup {
        let entry = |key: &str, value| SetupEntry {
            key: key.into(),
            label: key.into(),
            value,
            unit: None,
        };
        Setup {
            name: name.into(),
            source: "Test".into(),
            car: Some("Fabia".into()),
            stage: None,
            groups: vec![SetupGroup {
                key: "Axles".into(),
                name: "Axles".into(),
                entries: vec![
                    entry("Rear", SetupValue::Number(bar)),
                    entry("Pads", SetupValue::Text(pads.into())),
                    entry("Same", SetupValue::Number(1.0)),
                    entry("Mount", SetupValue::Vector(vec![1.0, 2.0])),
                ],
            }],
        }
    }

    fn recommend(changes: &[(&str, &str)]) -> Recommendation {
        Recommendation {
            title: String::new(),
            reason: String::new(),
            trade_off: String::new(),
            changes: changes
                .iter()
                .map(|(key, value)| ProposedChange {
                    group: "Axles".into(),
                    key: (*key).into(),
                    value: (*value).into(),
                })
                .collect(),
        }
    }

    #[test]
    fn one_bad_change_rejects_the_recommendation() {
        let open = setup("a", 9000.0, "Soft");
        let others = [setup("b", 12000.0, "Hard")];
        let check = |c: &[(&str, &str)]| recommend(c).check(&open, &others, &Limits::default());
        assert_eq!(
            check(&[("Rear", "8000"), ("Pads", "hard")]).unwrap().len(),
            2
        );
        assert!(check(&[("Rear", "8000"), ("Pads", "Ceramic")]).is_err());
        assert!(check(&[("Rear", "8000"), ("rear", "7000")]).is_err());
        assert!(check(&[]).is_err());
    }

    #[test]
    fn a_wrong_group_is_corrected_only_if_one_group_has_the_key() {
        let mut open = setup("a", 9000.0, "Soft");
        let change = |group: &str| {
            let mut r = recommend(&[("Rear", "8000")]);
            r.changes[0].group = group.into();
            r
        };
        let checked = change("Drive")
            .check(&open, &[], &Limits::default())
            .unwrap();
        assert_eq!(checked[0].change.group, "Axles");

        let mut second = open.groups[0].clone();
        second.key = "Wheels".into();
        open.groups.push(second);
        assert!(change("Drive")
            .check(&open, &[], &Limits::default())
            .is_err());
        let checked = change("Wheels")
            .check(&open, &[], &Limits::default())
            .unwrap();
        assert_eq!(checked[0].change.group, "Wheels");
    }

    #[test]
    fn the_setup_is_sent_with_what_other_setups_use_but_no_names() {
        let open = setup("Anna's secret", 9000.0, "Soft");
        let text = setup_text(
            &open,
            &[setup("Bob's", 12000.0, "Hard")],
            &Limits::default(),
        );
        assert!(
            text.contains("Axles | Rear | 9000 | 9000 to 12000"),
            "{text}"
        );
        assert!(text.contains("Axles | Pads | Soft | options: Hard, Soft"));
        assert!(text.contains("Axles | Same | 1 | the same"));
        assert!(!text.contains("Mount") && !text.contains("Anna") && !text.contains("Bob"));
    }

    #[test]
    fn the_setup_is_sent_with_what_the_game_allows_where_that_is_known() {
        let root = std::env::temp_dir().join(format!("sde-prompt-{}", std::process::id()));
        let physics = root.join("rsfdata").join("cars").join("Fabia");
        std::fs::create_dir_all(&physics).unwrap();
        let ranges = "((\"x\" CarOptions (\"x\" FrontRollBarStiffnessMin 0 \
            FrontRollBarStiffnessMax 50000 FrontRollBarStiffnessStep 200 \
            MaxSteeringLockRangeMin 0.6 MaxSteeringLockRangeMax 0.6)))";
        std::fs::write(physics.join("r_snow.lsp"), ranges).unwrap();
        let mut open = setup("a", 9000.0, "Soft");
        open.source = sde_setup::rbr::SOURCE.into();
        open.groups[0].key = "Car".into();
        open.groups[0].entries[0].key = "FrontRollBarStiffness".into();
        open.groups[0].entries[2].key = "MaxSteeringLock".into();
        let path = root.join("SavedGames").join("Fabia").join("a.lsp");
        let limits = Limits::find(&path, &open, None);
        std::fs::remove_dir_all(&root).unwrap();

        let text = setup_text(&open, &[], &limits);
        let bar = "Car | FrontRollBarStiffness | 9000 | the same | 0 to 50000, steps of 200\n";
        assert!(text.contains(bar), "{text}");
        assert!(
            text.contains("Pads | Soft | the same | not known\n"),
            "{text}"
        );
        assert!(!text.contains("MaxSteeringLock"), "nothing to choose");
    }

    #[test]
    fn the_setup_says_which_wheels_are_driven() {
        let mut open = setup("a", 90.0, "Soft");
        open.source = sde_setup::acr::SOURCE.into();
        open.groups[0].key = "Differentials".into();
        open.groups[0].entries[0].key = "Front.LSDPreload".into();
        let text = setup_text(&open, &[], &Limits::default());
        assert!(text.contains("\nDriven wheels: front\n"), "{text}");
        let text = setup_text(&setup("a", 1.0, "Soft"), &[], &Limits::default());
        assert!(!text.contains("Driven wheels"), "{text}");
    }

    #[test]
    fn the_run_is_sent_without_driver_file_or_date() {
        let metadata = [
            ("Driver", "Anna"),
            ("Vehicle", "Fabia"),
            ("Venue", "Loutraki"),
        ];
        let times = vec![0.0, 1000.0, 2000.0];
        let speed = sde_core::Channel {
            name: "Speed".into(),
            units: "km/h".into(),
            dec_pts: 0,
            interpolate: true,
            timecodes: times.clone(),
            values: times,
        };
        let session = sde_core::Session {
            channels: [("Speed".to_string(), speed)].into(),
            laps: vec![],
            metadata: metadata.map(|(k, v)| (k.into(), v.into())).into(),
            key_channel_map: Default::default(),
            file_name: "C:/Users/anna/run.ld".into(),
            time_penalties: vec![],
        };
        let range = sde_analysis::TimeRange::whole(&session);
        let config = sde_analysis::AnalysisConfig::default();
        let report = sde_analysis::RunReport::build(&session, range, &config).unwrap();
        let text = run_text(&report);
        assert!(
            text.contains("Fabia") && text.contains("Loutraki"),
            "{text}"
        );
        assert!(!text.to_lowercase().contains("anna") && !text.contains("run.ld"));
    }
}
