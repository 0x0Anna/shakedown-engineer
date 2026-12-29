//! The assistant panel: questions to Claude about the run on the graphs and
//! the open setup, and saving the changes it recommends.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use sde_app::{assistant_view, setup_view};
use sde_assistant::{Answer, Conversation, Job, Question, Recommendation};
use sde_setup::edit::{self, Checked, Destination};
use sde_setup::Setup;
use slint::{ComponentHandle, Model};

use super::{analysis_panel, AppState, AppWindow, ChatEntryData, RecommendationData};

/// AC Rally's own program. It holds the setups in memory and writes them back.
const ACR_PROGRAM: &str = "acr.exe";

type Inbox = Arc<Mutex<Option<Result<Answer, String>>>>;

struct Pending {
    text: String,
    question: Question,
    inbox: Inbox,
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
}

fn siblings(state: &AppState) -> Vec<Setup> {
    match (&state.setup, &state.setup_path) {
        (Some(setup), Some(path)) => edit::siblings(path, setup),
        _ => Vec::new(),
    }
}

/// Bring the panel in line with the open setup.
pub fn setup_changed(window: &AppWindow, state: &mut AppState) {
    let siblings = siblings(state);
    let panel = &mut state.assistant;
    for item in &mut panel.items {
        item.checked = match &state.setup {
            Some(setup) => item.recommendation.check(setup, &siblings),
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
    let run = analysis_panel::report(&state).map(|r| sde_assistant::run_text(&r));
    // Other setups may have been saved in the game in the meantime.
    state.assistant.siblings = siblings(&state);
    let setup = state.setup.as_ref();
    let setup = setup.map(|s| sde_assistant::setup_text(s, &state.assistant.siblings));
    let conversation = &state.assistant.conversation;
    let question = conversation.question(run.as_deref(), setup.as_deref(), text);

    let inbox = Inbox::default();
    let (weak, slot) = (window.as_weak(), inbox.clone());
    let job = sde_assistant::ask(&question, move |result| {
        if let Ok(mut slot) = slot.lock() {
            *slot = Some(result);
        }
        // Fails only when the app is closing.
        let _ = weak.upgrade_in_event_loop(|window| window.invoke_assistant_answered());
    });
    state.assistant.pending = Some(Pending {
        text: text.to_string(),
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
    state.assistant.conversation.add(pending.question, &reply);
    add_entry(window, false, &reply.answer);
    window.set_assistant_status_text(
        format!(
            "{} tokens read, {} written.",
            answer.input_tokens, answer.output_tokens
        )
        .into(),
    );
    if reply.recommendations.is_empty() {
        return; // the earlier ones may still be what is talked about
    }
    let items = reply.recommendations.into_iter().map(|recommendation| {
        let checked = match &state.setup {
            Some(setup) => recommendation.check(setup, &state.assistant.siblings),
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
        let name = backup.file_name().unwrap_or_default().to_string_lossy();
        text += &format!(" Backup: %APPDATA%\\sde-app\\setup-backups\\{name}");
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

pub fn connect(window: &AppWindow, state: &Rc<RefCell<AppState>>) {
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
        let Some(window) = weak.upgrade() else { return };
        let mut state = shared.borrow_mut();
        state.assistant = Assistant::default();
        window.set_chat(slint::ModelRc::default());
        window.set_assistant_busy(false);
        window.set_assistant_status_text("".into());
        window.set_assistant_save_text("".into());
        setup_changed(&window, &mut state);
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
