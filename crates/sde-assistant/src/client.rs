//! Sending a question to the Claude API.

use std::time::Duration;

use anthropic::error::RequestError;
use anthropic::types::beta::messages::{
    BetaCacheControl, BetaEffortLevel, BetaFallbacksParam, BetaMessageParam, BetaOutputConfig,
    BetaStopReason, BetaThinkingConfigAdaptive, MessageCreateParams,
};
use anthropic::{ApiErrorKind, CallError, Client};
use tokio::sync::oneshot;

use crate::{prompt, Question, Reply};

const MODEL: &str = "claude-opus-5-6";
/// Thinking included, so well above any answer.
const MAX_TOKENS: i64 = 16_000;
const TIMEOUT: Duration = Duration::from_secs(300);

const NO_ACCOUNT: &str = "No sign-in for the Claude API was found. Run \"ant auth login\" in a \
    terminal, or set the ANTHROPIC_API_KEY environment variable and restart the app.";

/// A reply and what it took.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub reply: Reply,
    /// Everything read, cached or not.
    pub input_tokens: u64,
    pub output_tokens: u64,
}

/// A question on its way. Dropping it stops the request, and its callback is
/// then not called.
#[derive(Debug)]
pub struct Job {
    _stop: oneshot::Sender<()>,
}

/// Send `question` from a thread of its own and call `done` there with the
/// answer, or with what went wrong as a sentence for the user.
#[must_use = "dropping the job stops the request"]
pub fn ask(question: &Question, done: impl FnOnce(Result<Answer, String>) + Send + 'static) -> Job {
    let params = params(question);
    let (stop, mut stopped) = oneshot::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        let result = match runtime {
            Err(e) => Some(Err(format!("The request could not be started: {e}"))),
            Ok(runtime) => runtime.block_on(async {
                let request = async {
                    // Built for each question, so that a new sign-in counts.
                    let client = Client::from_env()
                        .map_err(|e| format!("The Claude API sign-in cannot be used: {e}"))?;
                    send(&client, params).await
                };
                tokio::select! {
                    _ = &mut stopped => None,
                    result = request => Some(result),
                }
            }),
        };
        // It may have been dropped while the answer was read.
        if let (Some(result), Err(oneshot::error::TryRecvError::Empty)) =
            (result, stopped.try_recv())
        {
            done(result);
        }
    });
    Job { _stop: stop }
}

fn params(question: &Question) -> MessageCreateParams {
    let mut messages = Vec::with_capacity(question.turns.len() * 2 + 1);
    for (asked, reply) in &question.turns {
        messages.push(BetaMessageParam::user(asked.as_str()));
        messages.push(BetaMessageParam::assistant(reply.as_str()));
    }
    messages.push(BetaMessageParam::user(question.text.as_str()));
    MessageCreateParams::new(MODEL, messages, MAX_TOKENS)
        .system(prompt::SYSTEM)
        .thinking(BetaThinkingConfigAdaptive::new())
        .output_config(BetaOutputConfig::new().effort(BetaEffortLevel::Medium))
        // Follow-up questions repeat everything before them.
        .cache_control(BetaCacheControl::ephemeral())
        // If a safety filter declines a question by mistake, another model
        // answers it.
        .add_beta("server-side-fallback-2026-07-01")
        .fallbacks(BetaFallbacksParam::Default)
}

async fn send(client: &Client, params: MessageCreateParams) -> Result<Answer, String> {
    let call = client.beta().messages().parse::<Reply>(params);
    let parsed = call.timeout(TIMEOUT).await.map_err(|e| explain(&e))?;
    let message = parsed.message;
    match message.stop_reason {
        Some(BetaStopReason::EndTurn) => {}
        Some(BetaStopReason::Refusal) => return Err("Claude declined to answer this.".into()),
        Some(BetaStopReason::MaxTokens) => {
            return Err("The answer was too long and got cut off. Ask something narrower.".into())
        }
        _ => return Err("The answer was not complete. Ask again.".into()),
    }
    let reply = parsed
        .parsed_output
        .map_err(|_| "The answer could not be read. Ask again.".to_string())?;
    let usage = &message.usage;
    let count = |n: i64| u64::try_from(n).unwrap_or(0);
    Ok(Answer {
        reply,
        input_tokens: count(usage.input_tokens)
            + count(usage.cache_read_input_tokens.unwrap_or(0))
            + count(usage.cache_creation_input_tokens.unwrap_or(0)),
        output_tokens: count(usage.output_tokens),
    })
}

fn explain(error: &CallError) -> String {
    match error {
        CallError::Request(RequestError::MissingCredentials { .. }) => NO_ACCOUNT.into(),
        CallError::Request(RequestError::Credentials(_)) => {
            "The Claude API sign-in has run out or cannot be used. Run \"ant auth login\" again."
                .into()
        }
        CallError::Api(e) => match e.kind() {
            ApiErrorKind::Authentication => {
                "The Claude API did not accept the sign-in or key.".into()
            }
            ApiErrorKind::RateLimit => {
                "The Claude API's rate limit is reached. Try again in a minute.".into()
            }
            ApiErrorKind::Overloaded
            | ApiErrorKind::InternalServerError
            | ApiErrorKind::ServiceUnavailable => {
                "The Claude API is busy. Try again in a minute.".into()
            }
            _ => format!(
                "The Claude API answered: {}",
                e.message().unwrap_or("unknown error")
            ),
        },
        CallError::Timeout(_) => "The Claude API took too long to answer.".into(),
        CallError::Connection(_) => "The Claude API could not be reached.".into(),
        _ => "The Claude API's answer could not be read.".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Conversation, ProposedChange, Recommendation};
    use anthropic::transport::mock::MockHttpClient;
    use anthropic::types::beta::messages::BetaMessage;
    use serde_json::{json, Value};

    fn reply() -> Reply {
        Reply {
            answer: "Try a softer bar.".into(),
            recommendations: vec![Recommendation {
                title: "Soften the rear bar".into(),
                reason: "Rear slip".into(),
                trade_off: "More roll".into(),
                changes: vec![ProposedChange {
                    group: "Axles".into(),
                    key: "Rear.ARBStiffness".into(),
                    value: "9000".into(),
                }],
            }],
        }
    }

    fn run<T>(f: impl std::future::Future<Output = T>) -> T {
        let mut runtime = tokio::runtime::Builder::new_current_thread();
        runtime.enable_all().build().unwrap().block_on(f)
    }

    fn message(text: &str, stop_reason: &str) -> Value {
        let mut m = serde_json::to_value(BetaMessage::mock(text)).unwrap();
        m["stop_reason"] = json!(stop_reason);
        m
    }

    #[test]
    fn a_reply_is_read_and_the_next_question_repeats_the_talk_but_not_the_context() {
        let api = MockHttpClient::new();
        let text = serde_json::to_string(&reply()).unwrap();
        api.push_json(200, message(&text, "end_turn"));
        api.push_json(200, message(&text, "end_turn"));
        let mut talk = Conversation::default();

        let first = talk.question(Some("RUN 1"), Some("SETUP 1"), " It slides ");
        let answer = run(send(&api.client(), params(&first))).unwrap();
        assert_eq!(answer.reply, reply());
        talk.add(first, &answer.reply);

        let sent = api.last_request().json();
        assert_eq!(sent["model"], MODEL);
        assert_eq!(sent["fallbacks"], "default");
        assert_eq!(sent["output_config"]["effort"], "medium");
        assert_eq!(sent["output_config"]["format"]["type"], "json_schema");

        let second = talk.question(Some("RUN 1"), Some("SETUP 1"), "And now?");
        run(send(&api.client(), params(&second))).unwrap();
        let sent = api.last_request().json();
        let messages = sent["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 3);
        assert!(messages[0].to_string().contains("SETUP 1"));
        assert!(messages[0].to_string().contains("It slides"));
        assert!(messages[2].to_string().contains("And now?"));
        assert!(!messages[2].to_string().contains("SETUP 1"));

        let changed = talk.question(Some("RUN 1"), Some("SETUP 2"), "Better?");
        assert!(changed.text.contains("SETUP 2"));
    }

    #[test]
    fn unfinished_or_unreadable_answers_are_errors() {
        let text = serde_json::to_string(&reply()).unwrap();
        for (text, stop) in [
            (text.as_str(), "refusal"),
            (text.as_str(), "max_tokens"),
            (text.as_str(), "schema_enforcement_failed"),
            ("not json", "end_turn"),
        ] {
            let api = MockHttpClient::new();
            api.push_json(200, message(text, stop));
            let question = Conversation::default().question(None, None, "?");
            assert!(
                run(send(&api.client(), params(&question))).is_err(),
                "{stop}"
            );
        }
        let api = MockHttpClient::new();
        api.push_json(
            401,
            json!({"type": "error", "error": {"type": "authentication_error", "message": "no"}}),
        );
        let question = Conversation::default().question(None, None, "?");
        let error = run(send(&api.client(), params(&question))).unwrap_err();
        assert!(error.contains("did not accept"), "{error}");
    }
}
