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
    /// A program that serves models in OpenAI's format.
    Local { server: Server, model: String },
}

/// The programs that serve local models.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerKind {
    LmStudio,
    LlamaCpp,
}

impl ServerKind {
    /// Where it listens unless told otherwise.
    #[must_use]
    pub const fn default_address(self) -> &'static str {
        match self {
            Self::LmStudio => "http://localhost:1234/v1",
            // As of build 13132. It was 8080 before.
            Self::LlamaCpp => "http://localhost:9931/v1",
        }
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::LmStudio => "LM Studio",
            Self::LlamaCpp => "llama.cpp",
        }
    }

    /// The environment variable with its key, if it was set up to want one.
    pub(crate) const fn key_variable(self) -> &'static str {
        match self {
            Self::LmStudio => "LM_API_TOKEN",
            Self::LlamaCpp => "LLAMA_API_KEY",
        }
    }
}

/// A server for local models and its address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    pub(crate) kind: ServerKind,
    pub(crate) url: Url,
}

impl Server {
    /// `address` as a user types it: `localhost:1234` will do.
    ///
    /// # Errors
    ///
    /// A sentence for the user if it is no web address.
    pub fn new(kind: ServerKind, address: &str) -> Result<Self, String> {
        let address = address.trim();
        let address = if address.contains("://") {
            address.to_string()
        } else {
            format!("http://{address}")
        };
        let mut url = Url::parse(&address)
            .ok()
            .filter(|u| matches!(u.scheme(), "http" | "https") && u.has_host())
            .ok_or_else(|| {
                format!(
                    "The address of {} should look like {}.",
                    kind.name(),
                    kind.default_address()
                )
            })?;
        let path = match url.path().trim_end_matches('/') {
            "" => "/v1".to_string(),
            path => path.to_string(),
        };
        url.set_path(&path);
        Ok(Self { kind, url })
    }

    /// Whether what is sent stays on this computer.
    #[must_use]
    pub fn is_this_computer(&self) -> bool {
        let host = self.url.host_str().unwrap_or_default();
        let host = host.trim_start_matches('[').trim_end_matches(']');
        host == "localhost"
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    }

    /// Ask the server which models it has, and call `done` with their ids.
    #[must_use = "dropping the job stops the request"]
    pub fn models(&self, done: impl FnOnce(Result<Vec<String>, String>) + Send + 'static) -> Job {
        let server = self.clone();
        job::run(async move { openai::models(&server).await }, done)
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
            Provider::Local { server, model } => openai::ask_local(server, model, &question).await,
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
}
