//! The keys of the providers: from the environment, or saved by the user in the
//! credential store of the system, which encrypts them. Never in a file of the
//! app.

use std::sync::Arc;

use keyring_core::api::CredentialStore;
use keyring_core::{Entry, Error};

use crate::provider::{Server, ServerKind};
use crate::{job, Job};

const SERVICE: &str = "shakedown-engineer";

/// Where the system keeps a saved key, for the user.
pub const STORE_NAME: &str = if cfg!(windows) {
    "Windows Credential Manager"
} else {
    "the system's keyring"
};

/// The key of one provider, wherever it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeySlot {
    variable: &'static str,
    /// Its name in the store. None if it is only read from the environment.
    saved_as: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyState {
    Missing,
    Saved,
    /// Set in the environment, which goes before a saved one.
    InEnvironment,
}

/// A key that was found. Without `Debug`, so that it is not printed.
pub(crate) struct Key {
    pub text: String,
    pub is_saved: bool,
}

impl KeySlot {
    #[must_use]
    pub fn openai() -> Self {
        Self {
            variable: "OPENAI_API_KEY",
            saved_as: Some("OpenAI".into()),
        }
    }

    /// The key of a server. That of a custom one belongs to its address, so
    /// that it is not sent to the next one that is entered.
    #[must_use]
    pub fn of(server: &Server) -> Self {
        Self {
            variable: server.kind.key_variable(),
            saved_as: match server.kind {
                ServerKind::LmStudio | ServerKind::LlamaCpp => None,
                ServerKind::OpenRouter => Some("OpenRouter".into()),
                ServerKind::Custom => Some(server.url.origin().ascii_serialization()),
            },
        }
    }

    /// The environment variable that is looked at first.
    #[must_use]
    pub const fn variable(&self) -> &'static str {
        self.variable
    }

    /// Look for the key and call `done` with where it is.
    #[must_use = "dropping the job drops the answer"]
    pub fn state(&self, done: impl FnOnce(Result<KeyState, String>) + Send + 'static) -> Job {
        let slot = self.clone();
        let look = async move {
            Ok(match slot.find().await? {
                None => KeyState::Missing,
                Some(key) if key.is_saved => KeyState::Saved,
                Some(_) => KeyState::InEnvironment,
            })
        };
        job::run(look, done)
    }

    /// Save `key` in the system's store, in place of the one there.
    #[must_use = "dropping the job drops the answer"]
    pub fn save(&self, key: &str, done: impl FnOnce(Result<(), String>) + Send + 'static) -> Job {
        let (slot, key) = (self.clone(), key.trim().to_string());
        let save = async move {
            if !is_sendable(&key) {
                return Err(format!("This key {ODD_CHARACTER}"));
            }
            in_store(move |store| save_in(store, &slot, &key).map_err(|e| explain(&e))).await
        };
        job::run(save, done)
    }

    /// Remove the key from the system's store.
    #[must_use = "dropping the job drops the answer"]
    pub fn remove(&self, done: impl FnOnce(Result<(), String>) + Send + 'static) -> Job {
        let slot = self.clone();
        job::run(
            in_store(move |store| remove_in(store, &slot).map_err(|e| explain(&e))),
            done,
        )
    }

    pub(crate) async fn find(&self) -> Result<Option<Key>, String> {
        let set = std::env::var(self.variable).unwrap_or_default();
        if !set.trim().is_empty() {
            if !is_sendable(set.trim()) {
                return Err(format!("The key in {} {ODD_CHARACTER}", self.variable));
            }
            return Ok(Some(Key {
                text: set.trim().to_string(),
                is_saved: false,
            }));
        }
        if self.saved_as.is_none() {
            return Ok(None);
        }
        let slot = self.clone();
        let saved = in_store(move |store| find_in(store, &slot).map_err(|e| explain(&e)))
            .await
            .map_err(|why| format!("{why} Setting {} works without it.", self.variable))?;
        if saved.as_deref().is_some_and(|key| !is_sendable(key)) {
            return Err(format!("The saved key {ODD_CHARACTER}"));
        }
        Ok(saved.map(|text| Key {
            text,
            is_saved: true,
        }))
    }
}

const ODD_CHARACTER: &str = "has a space, a line break or another character that no key has. \
    Copy it again.";

/// Whether a key can go into a request. Copied from a page, it may come with
/// characters that cannot be seen; `async-openai` panics on those.
fn is_sendable(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|b| b.is_ascii_graphic())
}

/// Run `f` with the system's store where it may block: the user may have to
/// unlock the store first.
async fn in_store<T: Send + 'static>(
    f: impl FnOnce(&Arc<CredentialStore>) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let run = move || f(&store().map_err(|e| explain(&e))?);
    let done = tokio::task::spawn_blocking(run).await;
    done.unwrap_or_else(|_| Err(format!("Asking {STORE_NAME} for the key failed.")))
}

fn store() -> Result<Arc<CredentialStore>, Error> {
    // No test should read, or ask to unlock, the keys of who runs it.
    #[cfg(test)]
    return Err(Error::NoDefaultStore);
    #[cfg(all(not(test), windows))]
    return Ok(windows_native_keyring_store::Store::new()?);
    #[cfg(all(not(test), target_os = "linux"))]
    return Ok(zbus_secret_service_keyring_store::Store::new()?);
    #[cfg(all(not(test), not(windows), not(target_os = "linux")))]
    return Err(Error::NoDefaultStore);
}

fn entry(store: &Arc<CredentialStore>, slot: &KeySlot) -> Result<Entry, Error> {
    let name = slot.saved_as.as_deref().ok_or(Error::NoEntry)?;
    // Not to the user's other computers, as a domain otherwise may.
    #[cfg(all(not(test), windows))]
    let modifiers = std::collections::HashMap::from([("persistence", "Local")]);
    #[cfg(any(test, not(windows)))]
    let modifiers = std::collections::HashMap::new();
    store.build(SERVICE, name, Some(&modifiers))
}

fn find_in(store: &Arc<CredentialStore>, slot: &KeySlot) -> Result<Option<String>, Error> {
    match entry(store, slot)?.get_password() {
        Ok(key) => Ok(Some(key).filter(|key| !key.is_empty())),
        Err(Error::NoEntry) => Ok(None),
        Err(e) => Err(e),
    }
}

fn save_in(store: &Arc<CredentialStore>, slot: &KeySlot, key: &str) -> Result<(), Error> {
    entry(store, slot)?.set_password(key)
}

fn remove_in(store: &Arc<CredentialStore>, slot: &KeySlot) -> Result<(), Error> {
    match entry(store, slot)?.delete_credential() {
        Err(Error::NoEntry) => Ok(()),
        result => result,
    }
}

/// What went wrong with the store. Its own words may hold the key, in
/// `BadEncoding` for one, so only those of the system are repeated.
fn explain(error: &Error) -> String {
    match error {
        Error::TooLong(..) => format!("This key is too long for {STORE_NAME}."),
        Error::PlatformFailure(e) | Error::NoStorageAccess(e) => {
            let said: String = e.to_string().chars().take(200).collect();
            format!("The key could not be reached in {STORE_NAME}: {said}.")
        }
        _ => format!("The key could not be reached in {STORE_NAME}."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn custom(address: &str) -> KeySlot {
        KeySlot::of(&Server::new(ServerKind::Custom, address).unwrap())
    }

    #[test]
    fn a_key_is_saved_replaced_and_removed() {
        let store: Arc<CredentialStore> = keyring_core::mock::Store::new().unwrap();
        let slot = KeySlot::openai();
        assert_eq!(find_in(&store, &slot).unwrap(), None);
        for key in ["one", "two"] {
            save_in(&store, &slot, key).unwrap();
            assert_eq!(find_in(&store, &slot).unwrap().as_deref(), Some(key));
        }
        remove_in(&store, &slot).unwrap();
        assert_eq!(find_in(&store, &slot).unwrap(), None);
        remove_in(&store, &slot).unwrap();
    }

    #[test]
    fn a_custom_key_belongs_to_its_server_alone() {
        let store: Arc<CredentialStore> = keyring_core::mock::Store::new().unwrap();
        save_in(&store, &custom("https://a.example/v1"), "secret").unwrap();
        let find = |slot| find_in(&store, &slot).unwrap();
        assert_eq!(find(custom("a.example/other")).as_deref(), Some("secret"));
        for other in [
            "https://b.example/v1",
            "http://a.example/v1",
            "https://a.example:8443/v1",
            "https://a.example.evil.example/v1",
        ] {
            assert_eq!(find(custom(other)), None, "{other}");
        }
        assert_eq!(find(KeySlot::openai()), None);
    }

    #[test]
    fn a_key_with_hidden_characters_is_refused() {
        assert!(is_sendable("sk-or-v1_a.b=/+"));
        for bad in ["", "sk-\u{200b}a", "sk-\r\na", "sk a", "sk-\u{e9}"] {
            assert!(!is_sendable(bad), "{bad:?}");
        }
        let (tell, told) = std::sync::mpsc::channel();
        let _job = KeySlot::openai().save("sk-\u{200b}a", move |r| tell.send(r).unwrap());
        assert!(told.recv().unwrap().unwrap_err().contains("Copy it again"));
    }

    #[test]
    fn local_servers_have_no_saved_key_and_errors_do_not_tell_it() {
        let server = Server::new(ServerKind::LmStudio, "localhost").unwrap();
        assert_eq!(KeySlot::of(&server).saved_as, None);
        assert!(!explain(&Error::BadEncoding(b"secret".to_vec())).contains("secret"));
    }
}
