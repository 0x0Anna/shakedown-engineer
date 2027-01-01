//! The assistant panel: questions to a language model about the run on the graphs and
//! the open setup, and saving the changes it recommends.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use sde_app::assistant_settings::{first_choice, short_model, Choice, Settings, OPENAI_MODELS};
use sde_app::{assistant_view, setup_view};
use sde_assistant::{
    Answer, Conversation, Job, KeySlot, KeyState, Question, Recommendation, Reply, STORE_NAME,
};
use sde_setup::edit::{self, Checked, Destination};
use sde_setup::limits::Limits;
use sde_setup::Setup;
use slint::{ComponentHandle, Model};

use super::{analysis_panel, AppState, AppWindow, ChatEntryData, RecommendationData};

/// AC Rally's own program. It holds the setups in memory and writes them back.
const ACR_PROGRAM: &str = "acr.exe";

type Inbox<T> = Arc<Mutex<Option<Result<T, String>>>>;

struct Pending {
    text: String,
    question: Question,
    /// The model asked, if the user chose one.
    model: String,
    inbox: Inbox<Answer>,
    _job: Job,
}

struct Item {
    recommendation: Recommendation,
    checked: Result<Vec<Checked>, String>,
    ticked: bool,
    applied: bool,
}

#[derive(Default)]
pub struct Assistant {
    conversation: Conversation,
    pending: Option<Pending>,
    /// From the last answer that had any.
    items: Vec<Item>,
    /// The other setups of the open setup's car.
    siblings: Vec<Setup>,
    /// What the game allows for its values.
    limits: Limits,
    settings: Option<Settings>,
    /// Of the chosen provider.
    models: Vec<String>,
    listing: Option<(Inbox<Vec<String>>, Job)>,
    /// Looking for the key of the chosen provider, or changing it first.
    key_job: Option<(Inbox<KeyNews>, Job)>,
    /// The models are to be listed once it is known whether there is a key.
    wants_models: bool,
    /// Whether the panel was on the screen. Until then no server is asked,
    /// nor the system for a key, which it may want the user to unlock.
    was_opened: bool,
}

enum KeyNews {
    Is(KeyState),
    /// Saved or removed, so what the server answers may be another.
    Changed,
}

/// What the panel shows of the key, as `assistant-key-state` counts it.
#[derive(Clone, Copy)]
enum KeyRow {
    Hidden = 0,
    Entry = 1,
    Saved = 2,
    Fixed = 3,
}

impl Assistant {
    fn settings(&mut self) -> &mut Settings {
        self.settings.get_or_insert_with(|| {
            super::config_dir().map_or_else(Settings::default, |dir| Settings::load(&dir))
        })
    }

    fn save_settings(&mut self) {
        if let Some(dir) = super::config_dir() {
            // Best effort, like the layout.
            let _ = self.settings().save(&dir);
        }
    }

    /// Whether the list of models starts with a line that asks for a choice.
    /// Slint's box would otherwise show the first model as if it were chosen.
    fn has_prompt(&mut self) -> bool {
        let settings = self.settings();
        let unchosen = settings.choice.has_typed_model() && settings.model().is_empty();
        unchosen && !self.models.is_empty()
    }

    /// Take over the name of a model that was typed, entered or not.
    fn use_typed_model(&mut self, model: &str) {
        let model = model.trim();
        let settings = self.settings();
        if !settings.choice.has_typed_model() || settings.model() == model {
            return;
        }
        settings.set_model(model);
        self.save_settings();
        if !model.is_empty() && !self.models.iter().any(|m| m == model) {
            self.models.insert(0, model.to_string());
        }
    }
}

/// Not part of [`show_provider`], which may run while a name is being typed.
fn show_model_name(window: &AppWindow, panel: &mut Assistant) {
    window.set_assistant_model_name(panel.settings().model().into());
}

fn show_provider(window: &AppWindow, panel: &mut Assistant) {
    let settings = panel.settings().clone();
    let position = |c: &Choice| *c == settings.choice;
    let index = Choice::ALL.iter().position(position).unwrap_or(0);
    window.set_assistant_provider(i32::try_from(index).unwrap_or(0));
    window.set_assistant_is_local(settings.choice.is_local());
    window.set_assistant_has_address(settings.choice.has_address());
    window.set_assistant_has_typed_model(settings.choice.has_typed_model());
    window.set_assistant_address(settings.address().into());
    let label = |id: &String| match settings.choice {
        // The maker is part of the name there.
        Choice::OpenRouter | Choice::Custom => id.into(),
        _ => short_model(id).into(),
    };
    let mut labels: Vec<slint::SharedString> = panel.models.iter().map(label).collect();
    let has_prompt = panel.has_prompt();
    if has_prompt {
        labels.insert(0, "Choose a model".into());
    }
    window.set_assistant_models(slint::ModelRc::new(slint::VecModel::from(labels)));
    let model = panel.models.iter().position(|m| m == settings.model());
    let model = if has_prompt { Some(0) } else { model };
    window.set_assistant_model(model.and_then(|i| i32::try_from(i).ok()).unwrap_or(-1));
    window.set_assistant_destination(settings.destination(panel.conversation.is_empty()).into());
}

/// Fill the list of models, asking the server if one is chosen.
fn list_models(window: &AppWindow, panel: &mut Assistant) {
    panel.listing = None;
    panel.wants_models = false;
    let settings = panel.settings().clone();
    // The last one can still be asked for while its server says nothing.
    let last = Some(settings.model().to_string()).filter(|m| !m.is_empty());
    panel.models = last.into_iter().collect();
    window.set_assistant_server_text("".into());
    match settings.server() {
        None if settings.choice == Choice::OpenAi => {
            let known = OPENAI_MODELS.map(String::from);
            panel.models.retain(|m| !known.contains(m));
            panel.models.extend(known);
        }
        None => {}
        Some(Err(why)) => window.set_assistant_server_text(why.into()),
        Some(Ok(_)) => {
            window.set_assistant_server_text("Looking for models...".into());
            panel.wants_models = true;
        }
    }
    show_provider(window, panel);
    look_for_key(window, panel);
    if panel.key_job.is_none() {
        ask_for_models(window, panel, true);
    }
}

/// Ask the server for its models if [`list_models`] left that to be done.
fn ask_for_models(window: &AppWindow, panel: &mut Assistant, use_key: bool) {
    if !std::mem::take(&mut panel.wants_models) {
        return;
    }
    let Some(Ok(server)) = panel.settings().server() else {
        return;
    };
    let inbox = Inbox::default();
    let (weak, slot) = (window.as_weak(), inbox.clone());
    let job = server.models(use_key, move |result| {
        if let Ok(mut slot) = slot.lock() {
            *slot = Some(result);
        }
        let _ = weak.upgrade_in_event_loop(|w| w.invoke_assistant_models_listed());
    });
    panel.listing = Some((inbox, job));
}

fn show_key(window: &AppWindow, row: KeyRow, text: &str) {
    window.set_assistant_key_state(row as i32);
    window.set_assistant_key_text(text.into());
}

/// Start `job` on the key with an inbox for its news.
fn start_key_job(
    window: &AppWindow,
    panel: &mut Assistant,
    job: impl FnOnce(Box<dyn FnOnce(Result<KeyNews, String>) + Send>) -> Job,
) {
    let inbox = Inbox::default();
    let (weak, slot) = (window.as_weak(), inbox.clone());
    let job = job(Box::new(move |result| {
        if let Ok(mut slot) = slot.lock() {
            *slot = Some(result);
        }
        let _ = weak.upgrade_in_event_loop(|w| w.invoke_assistant_key_answered());
    }));
    panel.key_job = Some((inbox, job));
}

/// Show whether the chosen provider has a key, once the system has told.
fn look_for_key(window: &AppWindow, panel: &mut Assistant) {
    panel.key_job = None;
    window.set_assistant_key("".into());
    show_key(window, KeyRow::Hidden, "");
    // Without an address, the list of models already says what is missing.
    if let Some(Ok(slot)) = panel.settings().key_slot() {
        start_key_job(window, panel, |done| {
            slot.state(|result| done(result.map(KeyNews::Is)))
        });
    }
}

fn key_answered(window: &AppWindow, panel: &mut Assistant) {
    // Nothing is there if this is about a provider no longer chosen.
    let inbox = panel.key_job.as_ref().map(|(inbox, _)| inbox.clone());
    let result = inbox.and_then(|i| i.lock().ok()?.take());
    let Some(result) = result else { return };
    panel.key_job = None;
    let has_key = matches!(
        result,
        Ok(KeyNews::Is(KeyState::Saved | KeyState::InEnvironment))
    );
    match result {
        Ok(KeyNews::Changed) => return list_models(window, panel),
        Ok(KeyNews::Is(KeyState::Missing)) => show_key(window, KeyRow::Entry, ""),
        Ok(KeyNews::Is(KeyState::Saved)) => {
            let text = format!("Key saved in {STORE_NAME}");
            show_key(window, KeyRow::Saved, &text);
        }
        Ok(KeyNews::Is(KeyState::InEnvironment)) => {
            let slot = panel.settings().key_slot().and_then(Result::ok);
            let variable = slot.as_ref().map_or("", KeySlot::variable);
            show_key(window, KeyRow::Fixed, &format!("Key from {variable}"));
        }
        Err(why) => {
            // It can be tried again, with what was typed still there.
            let row = match window.get_assistant_key_state() {
                2 => KeyRow::Saved,
                _ => KeyRow::Entry,
            };
            show_key(window, row, &why);
        }
    }
    ask_for_models(window, panel, has_key);
}

/// Save what is in the key's field, or remove the saved key if it is None.
fn change_key(window: &AppWindow, panel: &mut Assistant, key: Option<&str>) {
    if key.is_some_and(|key| key.trim().is_empty()) || panel.key_job.is_some() {
        return;
    }
    // A new key belongs to the address on the screen, connected or not. The
    // one to remove is that of the connected server, which is what is shown.
    let address = window.get_assistant_address();
    if let Some(key) = key.filter(|_| panel.settings().address() != address.trim()) {
        panel.settings().set_address(&address);
        panel.save_settings();
        list_models(window, panel);
        // Still there if it cannot be saved.
        window.set_assistant_key(key.into());
        show_key(window, KeyRow::Entry, "");
    }
    match panel.settings().key_slot() {
        None => {}
        Some(Err(why)) => window.set_assistant_server_text(why.into()),
        Some(Ok(slot)) => start_key_job(window, panel, |done| {
            let done = |result: Result<(), String>| done(result.map(|()| KeyNews::Changed));
            match key {
                Some(key) => slot.save(key, done),
                None => slot.remove(done),
            }
        }),
    }
}

fn models_listed(window: &AppWindow, panel: &mut Assistant) {
    // Nothing is there if this is from a server no longer chosen.
    let inbox = panel.listing.as_ref().map(|(inbox, _)| inbox.clone());
    let result = inbox.and_then(|i| i.lock().ok()?.take());
    let Some(result) = result else { return };
    panel.listing = None;
    let text = match result {
        Ok(models) if models.is_empty() => "The server has no model.".to_string(),
        Ok(mut models) if panel.settings().choice.has_typed_model() => {
            // Which one to pay for is the user's choice, listed or not.
            let chosen = panel.settings().model().to_string();
            if !chosen.is_empty() && !models.contains(&chosen) {
                models.push(chosen);
            }
            models.sort();
            panel.models = models;
            String::new()
        }
        Ok(models) => {
            if !models.iter().any(|m| m == panel.settings().model()) {
                let first = first_choice(&models).cloned().unwrap_or_default();
                panel.settings().set_model(&first);
                panel.save_settings();
            }
            panel.models = models;
            String::new()
        }
        Err(why) => why,
    };
    window.set_assistant_server_text(text.into());
    show_provider(window, panel);
}

fn siblings(state: &AppState) -> Vec<Setup> {
    match (&state.setup, &state.setup_path) {
        (Some(setup), Some(path)) => edit::siblings(path, setup),
        _ => Vec::new(),
    }
}

fn limits(state: &AppState) -> Limits {
    let cars = state.install_paths.as_ref().map(|p| &*p.rsf_cars_dir);
    match (&state.setup, &state.setup_path) {
        (Some(setup), Some(path)) => Limits::find(path, setup, cars),
        _ => Limits::default(),
    }
}

/// Bring the panel in line with the open setup.
pub fn setup_changed(window: &AppWindow, state: &mut AppState) {
    let (siblings, limits) = (siblings(state), limits(state));
    let panel = &mut state.assistant;
    for item in &mut panel.items {
        item.checked = match &state.setup {
            Some(setup) => item.recommendation.check(setup, &siblings, &limits),
            None => Err("Open a setup to use this.".into()),
        };
        item.ticked &= item.checked.is_ok();
    }
    let name = state.setup.as_ref().map(|setup| {
        let mut taken: Vec<String> = siblings.iter().map(|s| s.name.clone()).collect();
        taken.push(setup.name.clone());
        assistant_view::next_name(&setup.name, &taken, edit::MAX_ACR_NAME)
    });
    panel.siblings = siblings;
    panel.limits = limits;
    window.set_assistant_new_name(name.unwrap_or_default().into());
    window.set_assistant_setup_name(state.setup.as_ref().map_or("", |s| &s.name).into());
    window.set_assistant_confirming(false);
    show(window, state);
}

fn show(window: &AppWindow, state: &AppState) {
    let items = state.assistant.items.iter().map(|item| {
        let (lines, notes) = match &item.checked {
            Ok(checked) => {
                let line = |c: &Checked| format!("{}: {} → {}", c.label, c.from, c.to);
                let notes = checked
                    .iter()
                    .filter_map(|c| Some(format!("{}: {}", c.label, c.note.as_ref()?)));
                (
                    checked.iter().map(line).collect::<Vec<_>>().join("\n"),
                    notes.collect::<Vec<_>>().join("\n"),
                )
            }
            Err(_) if item.applied => (String::new(), "Saved in the open setup.".into()),
            Err(why) => (String::new(), format!("Cannot be used here. {why}")),
        };
        RecommendationData {
            title: item.recommendation.title.as_str().into(),
            reason: item.recommendation.reason.as_str().into(),
            trade_off: item.recommendation.trade_off.as_str().into(),
            changes: lines.into(),
            note: notes.into(),
            usable: item.checked.is_ok(),
            ticked: item.ticked,
            applied: item.applied && item.checked.is_err(),
        }
    });
    window.set_recommendations(slint::ModelRc::new(slint::VecModel::from(
        items.collect::<Vec<_>>(),
    )));
    window.set_assistant_ticked_count(
        i32::try_from(state.assistant.items.iter().filter(|i| i.ticked).count()).unwrap_or(0),
    );
}

fn add_entry(window: &AppWindow, from_driver: bool, text: &str) {
    let mut chat: Vec<ChatEntryData> = window.get_chat().iter().collect();
    chat.push(ChatEntryData {
        from_driver,
        text: text.into(),
    });
    window.set_chat(slint::ModelRc::new(slint::VecModel::from(chat)));
    window.invoke_scroll_chat();
}

fn ask(window: &AppWindow, state: &Rc<RefCell<AppState>>, text: &str) {
    let text = text.trim();
    let mut state = state.borrow_mut();
    if text.is_empty() || state.assistant.pending.is_some() {
        return;
    }
    // It would be a surprise if the question went to, and was paid for with,
    // another model than the name in the box.
    let typed = window.get_assistant_model_name();
    state.assistant.use_typed_model(&typed);
    show_provider(window, &mut state.assistant);
    let settings = state.assistant.settings().clone();
    let provider = match settings.provider() {
        Ok(provider) => provider,
        Err(why) => return window.set_assistant_status_text(why.into()),
    };
    let run = analysis_panel::report(&state).map(|r| sde_assistant::run_text(&r));
    // Other setups may have been saved in the game in the meantime.
    state.assistant.siblings = siblings(&state);
    state.assistant.limits = limits(&state);
    let setup = state.setup.as_ref();
    let (siblings, limits) = (&state.assistant.siblings, &state.assistant.limits);
    let setup = setup.map(|s| sde_assistant::setup_text(s, siblings, limits));
    let conversation = &state.assistant.conversation;
    let question = conversation.question(run.as_deref(), setup.as_deref(), text);

    let inbox = Inbox::default();
    let (weak, slot) = (window.as_weak(), inbox.clone());
    let (open, siblings, limits) = (state.setup.clone(), siblings.clone(), limits.clone());
    let problems = move |reply: &Reply| {
        // Without a setup none can be used, whatever the model writes.
        let check = |r: &Recommendation| {
            let why = r.check(open.as_ref()?, &siblings, &limits).err()?;
            Some(format!("{}: {why}", r.title))
        };
        reply.recommendations.iter().filter_map(check).collect()
    };
    let job = sde_assistant::ask(provider, &question, problems, move |result| {
        if let Ok(mut slot) = slot.lock() {
            *slot = Some(result);
        }
        // Fails only when the app is closing.
        let _ = weak.upgrade_in_event_loop(|window| window.invoke_assistant_answered());
    });
    state.assistant.pending = Some(Pending {
        text: text.to_string(),
        model: match settings.choice {
            Choice::Claude => "Claude".into(),
            _ => short_model(settings.model()).to_string(),
        },
        question,
        inbox,
        _job: job,
    });
    add_entry(window, true, text);
    window.set_assistant_question("".into());
    window.set_assistant_status_text("".into());
    window.set_assistant_busy(true);
}

/// Put a question that got no answer back in the box, unless the next one is
/// being typed there.
fn take_back(window: &AppWindow, pending: &Pending, why: &str) {
    let mut chat: Vec<ChatEntryData> = window.get_chat().iter().collect();
    chat.pop();
    window.set_chat(slint::ModelRc::new(slint::VecModel::from(chat)));
    if window.get_assistant_question().is_empty() {
        window.set_assistant_question(pending.text.as_str().into());
    }
    window.set_assistant_busy(false);
    window.set_assistant_status_text(why.into());
}

fn answered(window: &AppWindow, state: &Rc<RefCell<AppState>>) {
    let mut state = state.borrow_mut();
    let state = &mut *state;
    // Nothing is there if this is about a question that was stopped.
    let inbox = state.assistant.pending.as_ref().map(|p| p.inbox.clone());
    let result = inbox.and_then(|i| i.lock().ok()?.take());
    let Some(result) = result else { return };
    let Some(pending) = state.assistant.pending.take() else {
        return;
    };
    let answer = match result {
        Ok(answer) => answer,
        Err(why) => return take_back(window, &pending, &why),
    };
    window.set_assistant_busy(false);
    let reply = answer.reply;
    state
        .assistant
        .conversation
        .add(pending.question.clone(), &reply);
    add_entry(window, false, &reply.answer);
    show_provider(window, &mut state.assistant);
    window.set_assistant_status_text(
        format!(
            "{}: {} tokens read, {} written.",
            pending.model, answer.input_tokens, answer.output_tokens
        )
        .into(),
    );
    if reply.recommendations.is_empty() {
        return; // the earlier ones may still be what is talked about
    }
    let items = reply.recommendations.into_iter().map(|recommendation| {
        let checked = match &state.setup {
            Some(setup) => {
                recommendation.check(setup, &state.assistant.siblings, &state.assistant.limits)
            }
            None => Err("Open a setup to use this.".into()),
        };
        Item {
            recommendation,
            checked,
            ticked: false,
            applied: false,
        }
    });
    state.assistant.items = items.collect();
    // One change at a time is how to learn what it does.
    if let Some(first) = state.assistant.items.iter_mut().find(|i| i.checked.is_ok()) {
        first.ticked = true;
    }
    show(window, state);
}

/// Forget the talk, and a question still on its way, but not who is asked.
pub fn new_talk(window: &AppWindow, state: &mut AppState) {
    let old = std::mem::take(&mut state.assistant);
    state.assistant = Assistant {
        settings: old.settings,
        models: old.models,
        listing: old.listing,
        key_job: old.key_job,
        wants_models: old.wants_models,
        was_opened: old.was_opened,
        ..Assistant::default()
    };
    show_provider(window, &mut state.assistant);
    window.set_chat(slint::ModelRc::default());
    window.set_assistant_busy(false);
    window.set_assistant_status_text("".into());
    window.set_assistant_save_text("".into());
    setup_changed(window, state);
}

fn stop(window: &AppWindow, state: &Rc<RefCell<AppState>>) {
    let pending = state.borrow_mut().assistant.pending.take();
    if let Some(pending) = pending {
        take_back(window, &pending, "Stopped.");
    }
}

fn backup_dir() -> Option<PathBuf> {
    super::config_dir().map(|dir| dir.join("setup-backups"))
}

/// Save the ticked changes, as `new_name` or over the open setup.
fn save(state: &mut AppState, new_name: Option<&str>) -> Result<String, String> {
    let (Some(setup), Some(path)) = (state.setup.clone(), state.setup_path.clone()) else {
        return Err("Open a setup first.".into());
    };
    let items = &mut state.assistant.items;
    let ticked = items.iter().filter(|i| i.ticked);
    let changes = assistant_view::combine(ticked.filter_map(|i| i.checked.as_deref().ok()))?;
    let is_acr = setup_view::is_acr_save(&path);
    if is_acr {
        match assistant_view::is_running(ACR_PROGRAM) {
            Some(false) => {}
            Some(true) => {
                return Err(
                    "Close Assetto Corsa Rally first. It keeps the setups in memory and \
                            would write its own over this one."
                        .into(),
                )
            }
            None => return Err("Could not tell whether Assetto Corsa Rally is running.".into()),
        }
    }
    let destination = new_name.map_or(Destination::Overwrite, Destination::New);
    let backups = backup_dir().ok_or("There is no folder for the backup.")?;
    let now = SystemTime::now();
    let saved = edit::save(&path, &setup, &changes, destination, &backups, now)
        .map_err(|e| e.to_string())?;

    for item in items.iter_mut().filter(|i| i.ticked) {
        item.applied = true;
        item.ticked = false;
    }
    let count = changes.len();
    let mut text = format!(
        "Saved {count} changed value{} as \"{}\".",
        if count == 1 { "" } else { "s" },
        saved.setup.name
    );
    if let Some(backup) = &saved.backup {
        if cfg!(windows) {
            let name = backup.file_name().unwrap_or_default().to_string_lossy();
            text += &format!(" Backup: %APPDATA%\\sde-app\\setup-backups\\{name}");
        } else {
            text += &format!(" Backup: {}", backup.display());
        }
    }
    if is_acr {
        state.saved_setups = sde_setup::acr::load_sav(&saved.path).unwrap_or_default();
        state.saves_path = Some(saved.path.clone());
    }
    state.setup = Some(saved.setup);
    state.setup_path = Some(saved.path);
    state.setup_compare = None;
    Ok(text)
}

fn save_and_show(window: &AppWindow, state: &Rc<RefCell<AppState>>, new_name: Option<&str>) {
    window.set_assistant_confirming(false);
    let result = save(&mut state.borrow_mut(), new_name);
    match result {
        Ok(text) => {
            super::refresh_setup_panel(window, state);
            window.set_assistant_save_failed(false);
            window.set_assistant_save_text(text.into());
        }
        Err(why) => {
            window.set_assistant_save_failed(true);
            window.set_assistant_save_text(why.into());
        }
    }
}

fn opened(window: &AppWindow, panel: &mut Assistant) {
    if !std::mem::replace(&mut panel.was_opened, true) {
        list_models(window, panel);
    }
}

fn connect_provider(window: &AppWindow, state: &Rc<RefCell<AppState>>) {
    let (weak, shared) = (window.as_weak(), state.clone());
    window.on_assistant_provider_chosen(move |index| {
        let Some(window) = weak.upgrade() else { return };
        let panel = &mut shared.borrow_mut().assistant;
        let choice = usize::try_from(index).ok().and_then(|i| Choice::ALL.get(i));
        panel.settings().choice = choice.copied().unwrap_or_default();
        panel.save_settings();
        show_model_name(&window, panel);
        list_models(&window, panel);
    });
    let (weak, shared) = (window.as_weak(), state.clone());
    window.on_assistant_model_chosen(move |index| {
        let Some(window) = weak.upgrade() else { return };
        let panel = &mut shared.borrow_mut().assistant;
        let before = usize::from(panel.has_prompt());
        let model = usize::try_from(index)
            .ok()
            .and_then(|i| panel.models.get(i.checked_sub(before)?).cloned());
        if let Some(model) = model {
            panel.settings().set_model(&model);
            panel.save_settings();
            show_model_name(&window, panel);
        }
        show_provider(&window, panel);
    });
    let (weak, shared) = (window.as_weak(), state.clone());
    window.on_assistant_model_entered(move |model| {
        let Some(window) = weak.upgrade() else { return };
        let panel = &mut shared.borrow_mut().assistant;
        panel.use_typed_model(&model);
        show_model_name(&window, panel);
        show_provider(&window, panel);
    });
    let (weak, shared) = (window.as_weak(), state.clone());
    window.on_assistant_address_entered(move |address| {
        let Some(window) = weak.upgrade() else { return };
        let panel = &mut shared.borrow_mut().assistant;
        panel.settings().set_address(&address);
        panel.save_settings();
        list_models(&window, panel);
    });
    let (weak, shared) = (window.as_weak(), state.clone());
    window.on_assistant_models_listed(move || {
        if let Some(window) = weak.upgrade() {
            models_listed(&window, &mut shared.borrow_mut().assistant);
        }
    });
    let (weak, shared) = (window.as_weak(), state.clone());
    window.on_assistant_key_entered(move |key| {
        if let Some(window) = weak.upgrade() {
            change_key(&window, &mut shared.borrow_mut().assistant, Some(&key));
        }
    });
    let (weak, shared) = (window.as_weak(), state.clone());
    window.on_assistant_key_removed(move || {
        if let Some(window) = weak.upgrade() {
            change_key(&window, &mut shared.borrow_mut().assistant, None);
        }
    });
    let (weak, shared) = (window.as_weak(), state.clone());
    window.on_assistant_key_answered(move || {
        if let Some(window) = weak.upgrade() {
            key_answered(&window, &mut shared.borrow_mut().assistant);
        }
    });
    let (weak, shared) = (window.as_weak(), state.clone());
    window.on_assistant_opened(move || {
        if let Some(window) = weak.upgrade() {
            opened(&window, &mut shared.borrow_mut().assistant);
        }
    });
    let panel = &mut state.borrow_mut().assistant;
    show_model_name(window, panel);
    show_provider(window, panel);
    if window.get_assistant_panel_visible() {
        opened(window, panel);
    }
}

pub fn connect(window: &AppWindow, state: &Rc<RefCell<AppState>>) {
    connect_provider(window, state);
    let (weak, shared) = (window.as_weak(), state.clone());
    window.on_assistant_asked(move |text| {
        if let Some(window) = weak.upgrade() {
            ask(&window, &shared, &text);
        }
    });
    let (weak, shared) = (window.as_weak(), state.clone());
    window.on_assistant_answered(move || {
        if let Some(window) = weak.upgrade() {
            answered(&window, &shared);
        }
    });
    let (weak, shared) = (window.as_weak(), state.clone());
    window.on_assistant_stopped(move || {
        if let Some(window) = weak.upgrade() {
            stop(&window, &shared);
        }
    });
    let (weak, shared) = (window.as_weak(), state.clone());
    window.on_assistant_cleared(move || {
        if let Some(window) = weak.upgrade() {
            new_talk(&window, &mut shared.borrow_mut());
        }
    });
    let (weak, shared) = (window.as_weak(), state.clone());
    window.on_recommendation_ticked(move |index| {
        let Some(window) = weak.upgrade() else { return };
        let mut state = shared.borrow_mut();
        let items = &mut state.assistant.items;
        if let Some(item) = usize::try_from(index).ok().and_then(|i| items.get_mut(i)) {
            item.ticked = !item.ticked && item.checked.is_ok();
        }
        window.set_assistant_save_text("".into());
        window.set_assistant_confirming(false);
        show(&window, &state);
    });
    let (weak, shared) = (window.as_weak(), state.clone());
    window.on_assistant_save_new(move |name| {
        if let Some(window) = weak.upgrade() {
            save_and_show(&window, &shared, Some(&name));
        }
    });
    let (weak, shared) = (window.as_weak(), state.clone());
    window.on_assistant_overwrite(move || {
        if let Some(window) = weak.upgrade() {
            save_and_show(&window, &shared, None);
        }
    });
}
