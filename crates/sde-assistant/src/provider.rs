//! Who answers.

use std::cmp::Reverse;
use std::future::Future;

use reqwest::Url;

use crate::{claude, job, openai, Answer, Job, Question, Reply};

/// Who answers a question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Provider {
    /// Anthropic's API, on the account the SDK finds.
    Claude,
    /// OpenAI's API, with the key in `OPENAI_API_KEY`.
    OpenAi { model: String },
    /// A server that speaks OpenAI's format.
    Server { server: Server, model: String },
}

/// The servers that speak OpenAI's format: programs for local models, and
/// services on the internet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerKind {
    LmStudio,
    LlamaCpp,
    OpenRouter,
    /// Any other one, at the address the user enters.
    Custom,
}

impl ServerKind {
    /// Where it listens unless told otherwise. Empty if only the user knows.
    #[must_use]
    pub const fn default_address(self) -> &'static str {
        match self {
            Self::LmStudio => "http://localhost:1234/v1",
            // As of build 13132. It was 8080 before.
            Self::LlamaCpp => "http://localhost:9931/v1",
            Self::OpenRouter => "https://openrouter.ai/api/v1",
            Self::Custom => "",
        }
    }

    /// Whether it is a program that runs the model itself.
    #[must_use]
    pub const fn is_local(self) -> bool {
        matches!(self, Self::LmStudio | Self::LlamaCpp)
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::LmStudio => "LM Studio",
            Self::LlamaCpp => "llama.cpp",
            Self::OpenRouter => "OpenRouter",
            Self::Custom => "the custom provider",
        }
    }

    /// The environment variable with its key, if it was set up to want one.
    pub(crate) const fn key_variable(self) -> &'static str {
        match self {
            Self::LmStudio => "LM_API_TOKEN",
            Self::LlamaCpp => "LLAMA_API_KEY",
            Self::OpenRouter => "OPENROUTER_API_KEY",
            Self::Custom => "CUSTOM_API_KEY",
        }
    }
}

/// A server and its address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    pub(crate) kind: ServerKind,
    pub(crate) url: Url,
}

impl Server {
    /// `address` as a user types it: `localhost:1234` will do. A custom
    /// provider that is not nearby gets `https`, since a key may go there.
    ///
    /// # Errors
    ///
    /// A sentence for the user if it is no web address.
    pub fn new(kind: ServerKind, address: &str) -> Result<Self, String> {
        let address = address.trim();
        let parse = |scheme: &str| Url::parse(&format!("{scheme}{address}")).ok();
        let url = if address.contains("://") {
            parse("")
        } else {
            parse("http://").and_then(|url| {
                if kind == ServerKind::Custom && !is_near(&url) {
                    parse("https://")
                } else {
                    Some(url)
                }
            })
        };
        let mut url = url
            .filter(|u| matches!(u.scheme(), "http" | "https") && u.has_host())
            .ok_or_else(|| {
                format!(
                    "The address of {} should look like {}.",
                    kind.name(),
                    match kind.default_address() {
                        "" => "https://api.example.com/v1",
                        address => address,
                    }
                )
            })?;
        let path = match url.path().trim_end_matches('/') {
            "" => "/v1".to_string(),
            // Some services give the whole address in their examples.
            path => path
                .strip_suffix("/chat/completions")
                .unwrap_or(path)
                .to_string(),
        };
        url.set_path(&path);
        Ok(Self { kind, url })
    }

    /// Whether the server is on this computer.
    #[must_use]
    pub fn is_this_computer(&self) -> bool {
        is_loopback(&self.url)
    }

    /// Whether it is on this computer or in the user's own network, or runs
    /// the model itself: no proxy is needed, and it may be slow.
    pub(crate) fn is_nearby(&self) -> bool {
        self.kind.is_local() || is_near(&self.url)
    }

    /// The address of `path` below its own, which may have a query.
    pub(crate) fn endpoint(&self, path: &str) -> Url {
        let mut url = self.url.clone();
        url.set_path(&format!("{}{path}", self.url.path().trim_end_matches('/')));
        url
    }

    /// What to call it: a custom provider goes by its host.
    pub(crate) fn name(&self) -> &str {
        match self.kind {
            ServerKind::Custom => self.url.host_str().unwrap_or(self.kind.name()),
            _ => self.kind.name(),
        }
    }

    /// Ask the server which models it has, and call `done` with their ids.
    /// Without `use_key`, the key is not looked for, nor sent.
    #[must_use = "dropping the job stops the request"]
    pub fn models(
        &self,
        use_key: bool,
        done: impl FnOnce(Result<Vec<String>, String>) + Send + 'static,
    ) -> Job {
        let server = self.clone();
        job::run(async move { openai::models(&server, use_key).await }, done)
    }
}

fn ip(url: &Url) -> Option<std::net::IpAddr> {
    let host = url.host_str()?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.parse().ok()
}

fn is_loopback(url: &Url) -> bool {
    url.host_str() == Some("localhost") || ip(url).is_some_and(|ip| ip.is_loopback())
}

/// Whether it is this computer or an address of a private network.
fn is_near(url: &Url) -> bool {
    use std::net::IpAddr;
    is_loopback(url)
        || match ip(url) {
            Some(IpAddr::V4(ip)) => ip.is_private() || ip.is_link_local(),
            // fc00::/7 and fe80::/10
            Some(IpAddr::V6(ip)) => {
                let first = ip.segments()[0];
                first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80
            }
            None => false,
        }
}

/// Send `question` to `provider` from a thread of its own and call `done`
/// there with the answer, or with what went wrong as a sentence for the user.
///
/// `problems` gives one text for each recommendation of a reply that cannot
/// be used, with the reason. If there are any, the model is asked once more
/// to correct them, and the better of the two answers counts.
#[must_use = "dropping the job stops the request"]
pub fn ask(
    provider: Provider,
    question: &Question,
    problems: impl Fn(&Reply) -> Vec<String> + Send + 'static,
    done: impl FnOnce(Result<Answer, String>) + Send + 'static,
) -> Job {
    let question = question.clone();
    let send = move |question: Question| {
        let provider = provider.clone();
        async move {
            match &provider {
                Provider::Claude => claude::ask(&question).await,
                Provider::OpenAi { model } => openai::ask(model, &question).await,
                Provider::Server { server, model } => {
                    openai::ask_server(server, model, &question).await
                }
            }
        }
    };
    let request = async move {
        let mut answer = ask_and_correct(question, problems, send).await?;
        answer.reply = tidy(answer.reply)?;
        Ok(answer)
    };
    job::run(request, done)
}

/// Some small models start the text with a stray colon, or write nothing else.
/// The recommendations have their own reasons, so they are kept without it.
fn tidy(mut reply: Reply) -> Result<Reply, String> {
    let text = reply
        .answer
        .trim_start_matches(|c: char| c == ':' || c.is_whitespace());
    reply.answer = if text.chars().any(char::is_alphanumeric) {
        text.trim_end().to_string()
    } else if reply.recommendations.is_empty() {
        return Err("The answer was empty. Ask again, or try another model.".into());
    } else {
        "The model gave no explanation beyond the recommendations below.".into()
    };
    Ok(reply)
}

async fn ask_and_correct<F>(
    question: Question,
    problems: impl Fn(&Reply) -> Vec<String>,
    send: impl Fn(Question) -> F,
) -> Result<Answer, String>
where
    F: Future<Output = Result<Answer, String>>,
{
    let first = send(question.clone()).await?;
    let found = problems(&first.reply);
    if found.is_empty() {
        return Ok(first);
    }
    // The first answer is still worth reading if this fails.
    let Ok(second) = send(question.correction(&first.reply, &found)).await else {
        return Ok(first);
    };
    let worth = |reply: &Reply| {
        let bad = problems(reply).len();
        (
            reply.recommendations.len().saturating_sub(bad),
            Reverse(bad),
        )
    };
    // An answer that only drops what was wrong would leave the driver with
    // less than the first one, which at least says what it was after.
    let is_better =
        !second.reply.recommendations.is_empty() && worth(&second.reply) > worth(&first.reply);
    let (input_tokens, output_tokens) = (
        first.input_tokens + second.input_tokens,
        first.output_tokens + second.output_tokens,
    );
    Ok(Answer {
        reply: if is_better { second.reply } else { first.reply },
        input_tokens,
        output_tokens,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Conversation, ProposedChange, Recommendation};
    use std::cell::RefCell;

    /// A reply with one recommendation for each value.
    fn reply(values: &[&str]) -> Reply {
        let recommendation = |value: &&str| Recommendation {
            title: format!("Set {value}"),
            reason: String::new(),
            trade_off: String::new(),
            changes: vec![ProposedChange {
                group: "Drive".into(),
                key: "MaxBrakePressureFront".into(),
                value: (*value).into(),
            }],
        };
        Reply {
            answer: "Try this.".into(),
            recommendations: values.iter().map(recommendation).collect(),
        }
    }

    /// Ask with these answers in store: the result, and what was sent.
    fn asked(answers: Vec<Result<Reply, String>>) -> (Result<Answer, String>, Vec<Question>) {
        let answers = RefCell::new(answers.into_iter());
        let sent = RefCell::new(Vec::new());
        let problems = |reply: &Reply| {
            let values = reply.recommendations.iter().map(|r| &r.changes[0].value);
            let bad = values.filter(|v| v.parse::<f64>().is_err());
            bad.map(|v| format!("{v:?} is not a number.")).collect()
        };
        let send = |question| {
            sent.borrow_mut().push(question);
            let answer = answers.borrow_mut().next().unwrap();
            std::future::ready(answer.map(|reply| Answer {
                reply,
                input_tokens: 10,
                output_tokens: 1,
            }))
        };
        let question = Conversation::default().question(None, Some("SETUP"), "It locks");
        let runtime = tokio::runtime::Builder::new_current_thread().build();
        let result = runtime
            .unwrap()
            .block_on(ask_and_correct(question, problems, send));
        (result, sent.into_inner())
    }

    #[test]
    fn a_reply_that_cannot_be_used_is_sent_back_once_with_the_reason() {
        let bad = "valueHint_override";
        let (answer, sent) = asked(vec![Ok(reply(&[bad])), Ok(reply(&["4500000"]))]);
        let answer = answer.unwrap();
        assert_eq!(answer.reply, reply(&["4500000"]));
        assert_eq!((answer.input_tokens, answer.output_tokens), (20, 2));
        assert_eq!(sent.len(), 2);
        assert!(sent[1]
            .text
            .contains("\"valueHint_override\" is not a number."));
        assert!(sent[1].turns[0].0.contains("SETUP") && sent[1].turns[0].1.contains(bad));

        // Not a third time.
        let (answer, sent) = asked(vec![Ok(reply(&[bad])), Ok(reply(&["x"]))]);
        assert_eq!((answer.unwrap().reply, sent.len()), (reply(&[bad]), 2));
    }

    #[test]
    fn a_stray_colon_is_not_an_answer() {
        let tidied = |answer: &str, values: &[&str]| {
            let mut reply = reply(values);
            reply.answer = answer.into();
            tidy(reply).map(|r| r.answer)
        };
        assert_eq!(tidied(": The run\n", &[]).unwrap(), "The run");
        assert_eq!(tidied("Softer: yes", &[]).unwrap(), "Softer: yes");
        assert!(tidied(" :", &["1"]).unwrap().contains("below"));
        assert!(tidied(":", &[]).unwrap_err().contains("empty"));
    }

    #[test]
    fn the_first_reply_stays_if_the_second_is_no_better() {
        let first = reply(&["1", "x"]);
        for second in [
            Err("busy".to_string()),
            Ok(reply(&[])),
            Ok(reply(&["x", "y"])),
        ] {
            let (answer, _) = asked(vec![Ok(first.clone()), second]);
            assert_eq!(answer.unwrap().reply, first);
        }
        let (answer, _) = asked(vec![Ok(first), Ok(reply(&["1"]))]);
        assert_eq!(answer.unwrap().reply, reply(&["1"]));
        let (answer, sent) = asked(vec![Ok(reply(&["1"]))]);
        assert_eq!((answer.unwrap().input_tokens, sent.len()), (10, 1));
        assert!(asked(vec![Err("busy".into())]).0.is_err());
    }

    #[test]
    fn addresses_are_completed_and_only_loopback_is_this_computer() {
        let server = |a: &str| Server::new(ServerKind::LmStudio, a);
        for (typed, url, here) in [
            ("localhost:1234", "http://localhost:1234/v1", true),
            (
                "http://127.0.0.1:9931/v1/",
                "http://127.0.0.1:9931/v1",
                true,
            ),
            ("[::1]:80", "http://[::1]/v1", true),
            ("https://box.lan/llm/v1", "https://box.lan/llm/v1", false),
            ("192.168.1.5:1234", "http://192.168.1.5:1234/v1", false),
            (
                "localhost.example.com",
                "http://localhost.example.com/v1",
                false,
            ),
        ] {
            let server = server(typed).unwrap();
            assert_eq!(server.url.as_str(), url);
            assert_eq!(server.is_this_computer(), here, "{typed}");
        }
        for bad in ["", "ftp://a", "http://"] {
            assert!(server(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_custom_provider_gets_https_unless_it_is_nearby() {
        for (typed, url) in [
            ("api.example.com", "https://api.example.com/v1"),
            (
                "https://api.example.com/openai/v1/chat/completions",
                "https://api.example.com/openai/v1",
            ),
            ("http://box.lan/v1", "http://box.lan/v1"),
            ("localhost:11434", "http://localhost:11434/v1"),
            ("192.168.1.5:8000", "http://192.168.1.5:8000/v1"),
            ("[fd00::5]:8000", "http://[fd00::5]:8000/v1"),
            ("203.0.113.5:8000", "https://203.0.113.5:8000/v1"),
        ] {
            let server = Server::new(ServerKind::Custom, typed).unwrap();
            assert_eq!(server.url.as_str(), url);
            assert_eq!(
                server.is_nearby(),
                url.starts_with("http:") && !url.contains("lan")
            );
        }
        for (typed, url) in [
            (
                "https://a.example/chat/completions",
                "https://a.example/chat/completions",
            ),
            (
                "https://a.example/v1?api-version=x",
                "https://a.example/v1/chat/completions?api-version=x",
            ),
        ] {
            let server = Server::new(ServerKind::Custom, typed).unwrap();
            assert_eq!(server.endpoint("/chat/completions").as_str(), url);
        }
        let error = Server::new(ServerKind::Custom, "").unwrap_err();
        assert!(error.contains("https://api.example.com/v1"), "{error}");
    }
}
