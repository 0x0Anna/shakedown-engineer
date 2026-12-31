//! Who answers.

use reqwest::Url;

use crate::{claude, job, openai, Answer, Job, Question};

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

    /// Its key, if one is set.
    pub(crate) fn key(&self) -> Option<String> {
        let key = std::env::var(self.kind.key_variable()).ok()?;
        Some(key.trim().to_string()).filter(|key| !key.is_empty())
    }

    /// Ask the server which models it has, and call `done` with their ids.
    #[must_use = "dropping the job stops the request"]
    pub fn models(&self, done: impl FnOnce(Result<Vec<String>, String>) + Send + 'static) -> Job {
        let server = self.clone();
        job::run(async move { openai::models(&server).await }, done)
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
#[must_use = "dropping the job stops the request"]
pub fn ask(
    provider: Provider,
    question: &Question,
    done: impl FnOnce(Result<Answer, String>) + Send + 'static,
) -> Job {
    let question = question.clone();
    let request = async move {
        match &provider {
            Provider::Claude => claude::ask(&question).await,
            Provider::OpenAi { model } => openai::ask(model, &question).await,
            Provider::Server { server, model } => {
                openai::ask_server(server, model, &question).await
            }
        }
    };
    job::run(request, done)
}

#[cfg(test)]
mod tests {
    use super::*;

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
