//! Who answers in the assistant panel, as chosen there and kept between runs.

use std::io;
use std::path::Path;

use sde_assistant::{KeySlot, Provider, Server, ServerKind};

const FILE_NAME: &str = "assistant.txt";

/// OpenAI's models for text as of December 2026, the most capable first.
pub const OPENAI_MODELS: [&str; 4] = [
    "gpt-6.3-astra",
    "gpt-6.2-sol",
    "gpt-6.1-terra",
    "gpt-6-luna",
];

/// The choices of the panel, in its order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Choice {
    #[default]
    Claude,
    OpenAi,
    OpenRouter,
    LmStudio,
    LlamaCpp,
    Custom,
}

impl Choice {
    pub const ALL: [Self; 6] = [
        Self::Claude,
        Self::OpenAi,
        Self::OpenRouter,
        Self::LmStudio,
        Self::LlamaCpp,
        Self::Custom,
    ];

    const fn key(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::OpenAi => "openai",
            Self::OpenRouter => "openrouter",
            Self::LmStudio => "lmstudio",
            Self::LlamaCpp => "llamacpp",
            Self::Custom => "custom",
        }
    }

    #[must_use]
    pub const fn server_kind(self) -> Option<ServerKind> {
        match self {
            Self::LmStudio => Some(ServerKind::LmStudio),
            Self::LlamaCpp => Some(ServerKind::LlamaCpp),
            Self::OpenRouter => Some(ServerKind::OpenRouter),
            Self::Custom => Some(ServerKind::Custom),
            Self::Claude | Self::OpenAi => None,
        }
    }

    #[must_use]
    pub const fn is_local(self) -> bool {
        match self.server_kind() {
            Some(kind) => kind.is_local(),
            None => false,
        }
    }

    /// Whether the user enters where the server is.
    #[must_use]
    pub const fn has_address(self) -> bool {
        self.is_local() || matches!(self, Self::Custom)
    }

    /// Whether a model can be typed: the list may be long, or missing.
    #[must_use]
    pub const fn has_typed_model(self) -> bool {
        matches!(self, Self::OpenRouter | Self::Custom)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Endpoint {
    address: String,
    model: String,
}

/// What is chosen, and what was last used with the other choices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub choice: Choice,
    openai_model: String,
    openrouter_model: String,
    lm_studio: Endpoint,
    llama_cpp: Endpoint,
    custom: Endpoint,
}

impl Default for Settings {
    fn default() -> Self {
        let endpoint = |kind: ServerKind| Endpoint {
            address: kind.default_address().into(),
            model: String::new(),
        };
        Self {
            choice: Choice::Claude,
            openai_model: OPENAI_MODELS[0].into(),
            openrouter_model: String::new(),
            lm_studio: endpoint(ServerKind::LmStudio),
            llama_cpp: endpoint(ServerKind::LlamaCpp),
            custom: endpoint(ServerKind::Custom),
        }
    }
}

impl Settings {
    /// The saved settings. What cannot be read keeps its default.
    #[must_use]
    pub fn load(config_dir: &Path) -> Self {
        let mut settings = Self::default();
        let text = std::fs::read_to_string(config_dir.join(FILE_NAME)).unwrap_or_default();
        for (name, value) in text.lines().filter_map(|line| line.split_once('=')) {
            let value = value.trim();
            let field = match name.trim() {
                "provider" => {
                    let known = Choice::ALL.into_iter().find(|c| c.key() == value);
                    settings.choice = known.unwrap_or_default();
                    continue;
                }
                "openai_model" => &mut settings.openai_model,
                "openrouter_model" => &mut settings.openrouter_model,
                "lmstudio_address" => &mut settings.lm_studio.address,
                "lmstudio_model" => &mut settings.lm_studio.model,
                "llamacpp_address" => &mut settings.llama_cpp.address,
                "llamacpp_model" => &mut settings.llama_cpp.model,
                "custom_address" => &mut settings.custom.address,
                "custom_model" => &mut settings.custom.model,
                _ => continue,
            };
            if !value.is_empty() {
                *field = value.into();
            }
        }
        settings
    }

    /// # Errors
    ///
    /// If the file cannot be written.
    pub fn save(&self, config_dir: &Path) -> io::Result<()> {
        std::fs::create_dir_all(config_dir)?;
        let text = format!(
            "provider={}\nopenai_model={}\nopenrouter_model={}\n\
             lmstudio_address={}\nlmstudio_model={}\n\
             llamacpp_address={}\nllamacpp_model={}\n\
             custom_address={}\ncustom_model={}\n",
            self.choice.key(),
            self.openai_model,
            self.openrouter_model,
            self.lm_studio.address,
            self.lm_studio.model,
            self.llama_cpp.address,
            self.llama_cpp.model,
            self.custom.address,
            self.custom.model,
        );
        std::fs::write(config_dir.join(FILE_NAME), text)
    }

    /// The model of the present choice. Empty if none is chosen yet, or if
    /// there is nothing to choose.
    #[must_use]
    pub fn model(&self) -> &str {
        match self.choice {
            Choice::Claude => "",
            Choice::OpenAi => &self.openai_model,
            Choice::LmStudio => &self.lm_studio.model,
            Choice::LlamaCpp => &self.llama_cpp.model,
            Choice::OpenRouter => &self.openrouter_model,
            Choice::Custom => &self.custom.model,
        }
    }

    pub fn set_model(&mut self, model: &str) {
        match self.choice {
            Choice::Claude => {}
            Choice::OpenAi => self.openai_model = model.into(),
            Choice::LmStudio => self.lm_studio.model = model.into(),
            Choice::LlamaCpp => self.llama_cpp.model = model.into(),
            Choice::OpenRouter => self.openrouter_model = model.into(),
            Choice::Custom => self.custom.model = model.into(),
        }
    }

    /// The address of the server, if one is chosen.
    #[must_use]
    pub fn address(&self) -> &str {
        match self.choice {
            Choice::Claude | Choice::OpenAi => "",
            Choice::LmStudio => &self.lm_studio.address,
            Choice::LlamaCpp => &self.llama_cpp.address,
            Choice::OpenRouter => ServerKind::OpenRouter.default_address(),
            Choice::Custom => &self.custom.address,
        }
    }

    /// Change the server's address. An empty one is the default.
    pub fn set_address(&mut self, address: &str) {
        let Some(kind) = self.choice.server_kind() else {
            return;
        };
        let endpoint = match kind {
            ServerKind::LmStudio => &mut self.lm_studio,
            ServerKind::LlamaCpp => &mut self.llama_cpp,
            ServerKind::Custom => &mut self.custom,
            ServerKind::OpenRouter => return,
        };
        let address = address.trim();
        endpoint.address = if address.is_empty() {
            kind.default_address().into()
        } else {
            address.into()
        };
    }

    /// # Errors
    ///
    /// A sentence for the user if the address is not one.
    pub fn server(&self) -> Option<Result<Server, String>> {
        let kind = self.choice.server_kind()?;
        Some(Server::new(kind, self.address()))
    }

    /// # Errors
    ///
    /// As [`Settings::server`].
    pub fn provider(&self) -> Result<Provider, String> {
        let model = self.model().to_string();
        Ok(match self.server() {
            Some(server) => Provider::Server {
                server: server?,
                model,
            },
            None if self.choice == Choice::OpenAi => Provider::OpenAi { model },
            None => Provider::Claude,
        })
    }

    /// The key of the present choice, if the user can enter one in the panel.
    ///
    /// # Errors
    ///
    /// As [`Settings::server`]: the key of a custom one belongs to its address.
    #[must_use]
    pub fn key_slot(&self) -> Option<Result<KeySlot, String>> {
        match self.choice {
            Choice::OpenAi => Some(Ok(KeySlot::openai())),
            Choice::OpenRouter | Choice::Custom => {
                Some(self.server()?.map(|server| KeySlot::of(&server)))
            }
            Choice::Claude | Choice::LmStudio | Choice::LlamaCpp => None,
        }
    }

    /// Where a question goes, for the user to see before asking.
    #[must_use]
    pub fn destination(&self, talk_is_empty: bool) -> String {
        let to = match (self.choice, self.server()) {
            // A custom one may pass it on, so nothing is promised for that.
            (choice, Some(Ok(server))) if choice.is_local() && server.is_this_computer() => {
                return "Stays on this computer.".into()
            }
            (Choice::OpenRouter, Some(Ok(_))) => {
                "Goes to OpenRouter and a host it picks".to_string()
            }
            (_, Some(Ok(_))) => format!("Goes to {}", self.address()),
            (_, Some(Err(why))) => return why,
            (Choice::OpenAi, None) => "Goes to OpenAI, on your API account".into(),
            (_, None) => "Goes to Anthropic, on your API account".into(),
        };
        let with = if talk_is_empty {
            ""
        } else {
            ", with the talk so far"
        };
        format!("{to}{with}.")
    }
}

/// The model to start with when none of `models` was chosen before: Muse
/// Glimmer 1.5, which did best in a comparison of local models, an older
/// Muse Glimmer, or else the first.
#[must_use]
pub fn first_choice(models: &[String]) -> Option<&String> {
    let named = |name| models.iter().find(|m| m.to_lowercase().contains(name));
    named("muse-glimmer-1.5")
        .or_else(|| named("muse-glimmer"))
        .or_else(|| models.first())
}

/// A model's id without the folders and the ending of its file: llama.cpp's
/// ids are paths.
#[must_use]
pub fn short_model(id: &str) -> &str {
    let name = id.rsplit(['/', '\\']).next().unwrap_or(id);
    name.strip_suffix(".gguf").unwrap_or(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_choice_keeps_its_own_model_and_address() {
        let dir = std::env::temp_dir().join(format!("sde-assistant-{}", std::process::id()));
        assert_eq!(Settings::load(&dir), Settings::default());
        let mut settings = Settings::default();
        settings.set_model("nothing to set for Claude");
        assert_eq!(settings, Settings::default());

        settings.choice = Choice::LlamaCpp;
        settings.set_model("F:/llm/a=b.gguf");
        settings.set_address("192.168.1.5:80");
        settings.choice = Choice::LmStudio;
        settings.set_model("meta/muse-glimmer");
        settings.save(&dir).unwrap();
        let mut loaded = Settings::load(&dir);
        assert_eq!(loaded, settings);
        assert_eq!(loaded.destination(false), "Stays on this computer.");

        loaded.choice = Choice::LlamaCpp;
        assert_eq!(loaded.model(), "F:/llm/a=b.gguf");
        assert!(loaded
            .destination(false)
            .contains("192.168.1.5:80, with the talk"));
        loaded.set_address(" ");
        assert_eq!(loaded.address(), ServerKind::LlamaCpp.default_address());
        loaded.set_address("ftp://x");
        assert!(loaded.provider().is_err());

        loaded.choice = Choice::OpenRouter;
        loaded.set_model("a/b:free");
        loaded.set_address("evil.example.com");
        assert!(loaded.address().starts_with("https://openrouter.ai/"));
        assert!(loaded.destination(true).contains("OpenRouter"));
        loaded.choice = Choice::Custom;
        assert!(loaded.provider().is_err(), "it has no address yet");
        assert!(loaded.key_slot().is_some_and(|slot| slot.is_err()));
        loaded.set_address("localhost:4000");
        loaded.set_model("c");
        assert_eq!(loaded.destination(true), "Goes to localhost:4000.");
        loaded.save(&dir).unwrap();
        assert_eq!(Settings::load(&dir), loaded);

        std::fs::write(dir.join(FILE_NAME), "provider=x\nopenai_model=\nnonsense").unwrap();
        assert_eq!(Settings::load(&dir), Settings::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_tried_model_is_chosen_first() {
        let ids = ["a/b", "meta/Muse-Glimmer"].map(String::from);
        assert_eq!(first_choice(&ids), Some(&ids[1]));
        assert_eq!(first_choice(&ids[..1]), Some(&ids[0]));
        assert_eq!(first_choice(&[]), None);
        let both = ["meta/muse-glimmer", "Muse-Glimmer-1.5-30B-INT4-Q4_K.gguf"].map(String::from);
        assert_eq!(first_choice(&both), Some(&both[1]));
    }

    #[test]
    fn a_path_is_shortened_to_the_model() {
        assert_eq!(short_model("F:/llm/Muse-Q4_K_M.gguf"), "Muse-Q4_K_M");
        assert_eq!(short_model("meta/muse-glimmer"), "muse-glimmer");
        assert_eq!(short_model("gpt-6-luna"), "gpt-6-luna");
    }
}
