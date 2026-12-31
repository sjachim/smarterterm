//! The settings window: the settings most often changed, as switches and lists.
//!
//! It is a second way into the same file. Every change is written to `settings.json` at once,
//! as an edit of that one value which leaves the rest of the file, comments included, as it was
//! (`st_settings::edit`); the window then follows the file like any other change to it. What
//! has no row here is still set in the file, which the last row opens.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use serde_json::{Value, json};

use st_settings::{Action, CloseOnExit, Color, ColorScheme, KNOWN_AGENTS, KeyBindings, KeyChord, Machine, Padding, PanePosition, Profile, Settings};

/// Cursor shapes as the settings file names them, with what to call them.
const CURSORS: [(&str, &str); 6] = [
    ("bar", "Bar"),
    ("underscore", "Underscore"),
    ("doubleUnderscore", "Double underscore"),
    ("filledBox", "Block"),
    ("emptyBox", "Hollow block"),
    ("vintage", "Vintage"),
];

const POSITIONS: [(&str, &str); 4] = [("bottom", "Bottom"), ("top", "Top"), ("left", "Left"), ("right", "Right")];

/// What happens to a pane when its program ends, as the settings file names it.
const ENDINGS: [(&str, &str); 3] = [("automatic", "Close if it ended well"), ("always", "Always close"), ("never", "Stay open")];

/// Asks Ollama again for its models, at another address.
type AskModels = Rc<dyn Fn(Option<String>)>;

/// The local model to run (`acpModel`): a list of the models Ollama has, asked of it through
/// `stlocal --list-models` in the background, with the one in the file kept on it even when
/// Ollama does not have it or does not answer. The returned function asks again, of the Ollama
/// at another address (`acpOllamaHost`, `None` for the one of `OLLAMA_HOST`).
fn model_row(now: Option<&str>, host: Option<&str>, apply: impl Fn(&[&str], Option<Value>) + 'static) -> (adw::ComboRow, AskModels) {
    let names = gtk::StringList::new(&now.into_iter().collect::<Vec<_>>());
    let row = adw::ComboRow::builder().title("Model").subtitle("Asking Ollama for its models…").model(&names).build();
    // Set while the list is filled, so that filling it writes nothing.
    let filling = Rc::new(Cell::new(true));
    row.set_selected(if now.is_some() { 0 } else { gtk::INVALID_LIST_POSITION });
    filling.set(false);
    row.connect_selected_notify(glib::clone!(
        #[strong]
        filling,
        move |row| {
            if filling.get() {
                return;
            }
            if let Some(name) = row.selected_item().and_downcast::<gtk::StringObject>() {
                apply(&["acpModel"], Some(json!(name.string().as_str())));
            }
        }
    ));
    let ask = Rc::new(glib::clone!(
        #[weak]
        row,
        #[strong]
        filling,
        move |host: Option<String>| ask_models(&row, host, filling.clone())
    ));
    ask(host.map(str::to_string));
    (row, ask)
}

/// Fill the Model row with the models of the Ollama at `host`, keeping the one chosen on it.
fn ask_models(row: &adw::ComboRow, host: Option<String>, filling: Rc<Cell<bool>>) {
    let now = row.selected_item().and_downcast::<gtk::StringObject>().map(|name| name.string().to_string());
    row.set_subtitle("Asking Ollama for its models…");
    let (tx, rx) = async_channel::bounded::<Result<Vec<String>, String>>(1);
    std::thread::spawn(move || {
        let listed = match crate::agent::locate_tool("stlocal", "SMARTERTERM_STLOCAL") {
            None => Err("stlocal was not found; set acpModel in the file".to_string()),
            Some(stlocal) => match std::process::Command::new(stlocal).arg("--list-models").args(host.iter().flat_map(|host| ["--host", host.as_str()])).stdin(std::process::Stdio::null()).output() {
                Ok(out) if out.status.success() => Ok(String::from_utf8_lossy(&out.stdout).lines().map(str::to_string).filter(|l| !l.is_empty()).collect()),
                Ok(out) => Err(String::from_utf8_lossy(&out.stderr).trim().trim_start_matches("stlocal: ").to_string()),
                Err(err) => Err(format!("stlocal could not be run: {err}")),
            },
        };
        tx.send_blocking(listed).ok();
    });
    glib::spawn_future_local(glib::clone!(
        #[weak]
        row,
        async move {
            let Ok(listed) = rx.recv().await else { return };
            let mut models = match listed {
                Ok(models) => {
                    row.set_subtitle(match (&now, models.is_empty()) {
                        (_, true) => "Ollama has no models; fetch one with `ollama pull NAME`",
                        (None, false) => "Choose one: the agent pane needs it",
                        (Some(now), false) if !models.contains(now) => "The one chosen is not among Ollama's models",
                        _ => "One of the models Ollama has",
                    });
                    models
                }
                Err(message) => {
                    row.set_subtitle(&message);
                    Vec::new()
                }
            };
            if let Some(now) = &now
                && !models.contains(now)
            {
                models.insert(0, now.clone());
            }
            filling.set(true);
            let names: Vec<&str> = models.iter().map(String::as_str).collect();
            row.set_model(Some(&gtk::StringList::new(&names)));
            let at = now.as_ref().and_then(|now| models.iter().position(|m| m == now));
            row.set_selected(at.map_or(gtk::INVALID_LIST_POSITION, |at| at as u32));
            filling.set(false);
        }
    ));
}

/// Write one setting. `Err` is a message for the user; the file is then unchanged.
fn write(path: &[&str], value: Option<Value>) -> Result<(), String> {
    write_with(|text| st_settings::edit::set(text, path, value.as_ref()))
}

/// Write one setting of the profile called `profile`.
fn write_profile(profile: &str, path: &[&str], value: Option<Value>) -> Result<(), String> {
    write_with(|text| st_settings::edit::set_in_profile(text, profile, path, value.as_ref()))
}

/// Change the settings file with `edit`, which is given its text and returns the new one.
fn write_with(edit: impl FnOnce(&str) -> Result<String, String>) -> Result<(), String> {
    let file = Settings::path().ok_or("there is no home directory to keep settings in")?;
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(format!("the settings file could not be read: {err}")),
    };
    let edited = edit(&text)?;
    // Never leave a file behind that the next start could not read.
    if Settings::parse(&edited, &Machine::default()).unparsed {
        return Err("the settings file has a mistake in it; fix that first (the last row opens the file)".into());
    }
    if edited == text {
        return Ok(());
    }
    // Written beside the file and moved over it, so that a reader never sees half of it.
    let failed = |err: std::io::Error| format!("the settings file could not be written: {err}");
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(failed)?;
    }
    let beside = file.with_extension("json.new");
    std::fs::write(&beside, edited).map_err(failed)?;
    std::fs::rename(&beside, &file).map_err(failed)
}

/// What fills a group of rows from the file, again after each change made in it.
type Filler = Box<dyn Fn()>;

/// The agents that can use an endpoint of one's own (upstream's "bring your own key").
const BYOK_AGENTS: [&str; 2] = ["copilot", "opencode"];

/// The endpoints of one's own the settings file lists (`customModelProviders`).
fn endpoints_in_file() -> Vec<Value> {
    Settings::file_json().get("customModelProviders").and_then(Value::as_array).cloned().unwrap_or_default()
}

/// "Endpoints of your own": the `customModelProviders` of the settings file, each with whether
/// its key is in the keyring, a button that makes its model the agent's and one that removes it;
/// and a row that adds one, its key going to the keyring (`crate::secrets`), not to the file.
fn endpoints_group(dialog: &adw::PreferencesDialog, settings: &Settings) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title("Endpoints of your own")
        .description("For Copilot and OpenCode: an OpenAI-compatible address of your choosing. Its key is kept in the desktop's keyring, not in the file")
        .build();
    let rows: Rc<RefCell<Vec<gtk::Widget>>> = Rc::default();
    let agent = settings.agent.agent.clone();
    let model = settings.agent.model.clone();
    let say = {
        let dialog = dialog.downgrade();
        move |text: &str| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.add_toast(adw::Toast::builder().title(text).timeout(6).build());
            }
            crate::control::emit("toast", json!({ "text": text }));
        }
    };
    // Filled from the file, and again after each change made here.
    let fill: Rc<RefCell<Option<Filler>>> = Rc::default();
    let filler = {
        let group = group.downgrade();
        let rows = rows;
        let fill_again = Rc::downgrade(&fill);
        let say = say.clone();
        move || {
            let Some(group) = group.upgrade() else { return };
            for row in rows.borrow_mut().drain(..) {
                group.remove(&row);
            }
            let refill = {
                let fill_again = fill_again.clone();
                move || {
                    if let Some(fill) = fill_again.upgrade()
                        && let Some(fill) = fill.borrow().as_ref()
                    {
                        fill();
                    }
                }
            };
            let providers = endpoints_in_file();
            let mut keyed = Vec::new();
            for provider in &providers {
                let text = |key: &str| provider.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
                let id = text("id");
                let models: Vec<String> = provider.get("models").and_then(Value::as_array).map(|models| models.iter().filter_map(|m| m.get("id")?.as_str().map(str::to_string)).collect()).unwrap_or_default();
                let credential = text("apiKeyCredential");
                let subtitle = format!("{} · {}", text("baseUrl"), if models.is_empty() { "no model".to_string() } else { models.join(", ") });
                let row = adw::ActionRow::builder().title(id.as_str()).subtitle(subtitle.as_str()).build();
                let chosen = model.as_deref().is_some_and(|model| model.starts_with(&format!("custom:{id}:")));
                if let Some(first) = models.first().filter(|_| !chosen) {
                    let selection = format!("custom:{id}:{first}");
                    let byok = agent.as_deref().is_some_and(|agent| BYOK_AGENTS.contains(&agent));
                    let use_it = gtk::Button::builder().label("Use").valign(gtk::Align::Center).tooltip_text(format!("The agent's model: {first}")).build();
                    let say = say.clone();
                    use_it.connect_clicked(move |button| {
                        match write(&["acpModel"], Some(json!(selection))) {
                            Ok(()) if byok => say("The agent uses this endpoint once its pane is opened again"),
                            Ok(()) => say("Choose Copilot or OpenCode as the agent: only they can use an endpoint of your own"),
                            Err(err) => say(&err),
                        }
                        button.set_sensitive(false);
                    });
                    row.add_suffix(&use_it);
                } else if chosen {
                    row.add_suffix(&gtk::Label::builder().label("in use").css_classes(["dim-label"]).build());
                }
                let remove = gtk::Button::builder().icon_name("user-trash-symbolic").valign(gtk::Align::Center).css_classes(["flat"]).tooltip_text("Remove (its key stays in the keyring)").build();
                remove.update_property(&[gtk::accessible::Property::Label("Remove")]);
                let refill = refill.clone();
                let say = say.clone();
                let gone = id;
                remove.connect_clicked(move |_| {
                    let left: Vec<Value> = endpoints_in_file().into_iter().filter(|p| p.get("id").and_then(Value::as_str) != Some(gone.as_str())).collect();
                    match write(&["customModelProviders"], if left.is_empty() { None } else { Some(Value::Array(left)) }) {
                        Ok(()) => refill(),
                        Err(err) => say(&err),
                    }
                });
                row.add_suffix(&remove);
                group.add(&row);
                rows.borrow_mut().push(row.clone().upcast());
                if !credential.is_empty() {
                    keyed.push((row.downgrade(), credential, subtitle));
                }
            }
            // Whether each key is in the keyring, asked away from the window.
            if !keyed.is_empty() {
                let accounts: Vec<String> = keyed.iter().map(|(_, credential, _)| credential.clone()).collect();
                let (tx, rx) = async_channel::bounded::<Vec<Result<bool, String>>>(1);
                std::thread::spawn(move || {
                    let _ = tx.send_blocking(accounts.iter().map(|account| crate::secrets::has(crate::secrets::PROVIDER_SERVICE, account)).collect());
                });
                glib::spawn_future_local(async move {
                    let Ok(found) = rx.recv().await else { return };
                    for ((row, _, subtitle), found) in keyed.into_iter().zip(found) {
                        let key = match found {
                            Ok(true) => "key in the keyring".to_string(),
                            Ok(false) => "no key in the keyring".to_string(),
                            Err(err) => err,
                        };
                        if let Some(row) = row.upgrade() {
                            row.set_subtitle(&format!("{subtitle} · {key}"));
                        }
                    }
                });
            }
            let add = adw::ActionRow::builder().title("Add an endpoint…").activatable(true).build();
            add.add_suffix(&gtk::Image::from_icon_name("list-add-symbolic"));
            let say = say.clone();
            add.connect_activated(move |row| add_endpoint(row, refill.clone(), say.clone()));
            group.add(&add);
            rows.borrow_mut().push(add.upcast());
        }
    };
    fill.replace(Some(Box::new(filler)));
    if let Some(fill) = fill.borrow().as_ref() {
        fill();
    }
    // The group keeps its filler alive for as long as it is there.
    group.connect_destroy(move |_| {
        fill.take();
    });
    group
}

/// Ask for a new endpoint: a name, its address, its models and its key; write it to the file and
/// the key to the keyring.
fn add_endpoint(row: &adw::ActionRow, refill: impl Fn() + Clone + 'static, say: impl Fn(&str) + Clone + 'static) {
    let list = gtk::ListBox::builder().css_classes(["boxed-list"]).selection_mode(gtk::SelectionMode::None).build();
    let name = adw::EntryRow::builder().title("Name").build();
    let address = adw::EntryRow::builder().title("Address (https://…/v1)").build();
    let models = adw::EntryRow::builder().title("Models, separated by commas").build();
    let key = adw::PasswordEntryRow::builder().title("API key (kept in the keyring)").build();
    for entry in [name.upcast_ref::<gtk::Widget>(), address.upcast_ref(), models.upcast_ref(), key.upcast_ref()] {
        list.append(entry);
    }
    let dialog = adw::AlertDialog::builder()
        .heading("An endpoint of your own")
        .body("An OpenAI-compatible service, for Copilot and OpenCode. Leave the key empty for one that needs none.")
        .extra_child(&list)
        .default_response("add")
        .close_response("cancel")
        .build();
    dialog.add_responses(&[("cancel", "Cancel"), ("add", "Add")]);
    dialog.set_response_appearance("add", adw::ResponseAppearance::Suggested);
    let first = name.clone();
    dialog.connect_response(None, move |_, response| {
        if response != "add" {
            return;
        }
        let id = name.text().trim().to_string();
        let url = address.text().trim().trim_end_matches('/').to_string();
        let names: Vec<String> = models.text().split(',').map(|model| model.trim().to_string()).filter(|model| !model.is_empty()).collect();
        let secret = key.text().trim().to_string();
        if id.is_empty() || id.contains(':') || !(url.starts_with("https://") || url.starts_with("http://")) || names.is_empty() {
            say("Not added: it needs a name without a colon, an address starting with https:// or http://, and at least one model");
            return;
        }
        let mut provider = json!({
            "id": id, "name": id, "apiContract": "openai-compatible", "baseUrl": url,
            "models": names.iter().map(|model| json!({ "id": model })).collect::<Vec<_>>(),
        });
        if !secret.is_empty() {
            provider["apiKeyCredential"] = json!(id);
            provider["apiKeyRequired"] = json!(true);
        }
        let mut all: Vec<Value> = endpoints_in_file().into_iter().filter(|p| p.get("id").and_then(Value::as_str) != Some(id.as_str())).collect();
        all.push(provider);
        if let Err(err) = write(&["customModelProviders"], Some(Value::Array(all))) {
            say(&err);
            return;
        }
        crate::control::emit("endpoint_added", json!({ "id": id }));
        if secret.is_empty() {
            refill();
            return;
        }
        // The keyring may ask for its password: away from the window.
        let (tx, rx) = async_channel::bounded::<Result<(), String>>(1);
        let account = id;
        std::thread::spawn(move || {
            let label = format!("smarterterm: the key of {account}");
            let _ = tx.send_blocking(crate::secrets::store(crate::secrets::PROVIDER_SERVICE, &account, &label, &secret));
        });
        let refill = refill.clone();
        let say = say.clone();
        glib::spawn_future_local(async move {
            match rx.recv().await {
                Ok(Ok(())) => say("The key is kept in the desktop's keyring"),
                Ok(Err(err)) => say(&format!("The endpoint is added, but its key could not be kept: {err}")),
                Err(_) => {}
            }
            refill();
        });
    });
    dialog.present(Some(row));
    first.grab_focus();
}

/// Show the settings window over `parent`. `open_file` is what the "settings.json" row does.
pub fn show(parent: &impl IsA<gtk::Widget>, settings: &Settings, open_file: impl Fn() + 'static) {
    let dialog = adw::PreferencesDialog::builder().title("Settings").build();
    // A change that could not be written is said in the window that asked for it.
    let said = {
        let dialog = dialog.downgrade();
        move |written: Result<(), String>| {
            if let Err(message) = written
                && let Some(dialog) = dialog.upgrade()
            {
                dialog.add_toast(adw::Toast::builder().title(message.as_str()).timeout(8).build());
                crate::control::emit("toast", json!({ "text": message }));
            }
        }
    };
    let apply = glib::clone!(
        #[strong]
        said,
        move |path: &[&str], value: Option<Value>| said(write(path, value))
    );
    let apply_profile = glib::clone!(
        #[strong]
        said,
        move |profile: &str, path: &[&str], value: Option<Value>| said(write_profile(profile, path, value))
    );
    let combo = |title: &str, choices: &[&str], selected: usize| {
        let row = adw::ComboRow::builder().title(title).model(&gtk::StringList::new(choices)).build();
        row.set_selected(selected.min(choices.len().saturating_sub(1)) as u32);
        row
    };
    let switch = |title: &str, subtitle: &str, on: bool| adw::SwitchRow::builder().title(title).subtitle(subtitle).active(on).build();
    let profile = settings.default_profile();

    // Rows filled again from the file (the scheme lists, when schemes come or go on the Colours
    // page; the profile lists, when profiles do), each scheme row with its profile (`None`: the
    // defaults). `refilling` is set while they are, so that refilling writes nothing.
    let scheme_rows: Rc<RefCell<Vec<SchemeRow>>> = Rc::default();
    let refilling = Rc::new(Cell::new(false));

    // ---- Start-up ----
    let startup = adw::PreferencesGroup::builder().title("Start-up").build();
    let names: Vec<&str> = settings.profiles.iter().map(|p| p.name.as_str()).collect();
    let default_profile = combo("Default profile", &names, settings.default_profile);
    default_profile.connect_selected_notify(glib::clone!(
        #[strong]
        apply,
        #[strong]
        refilling,
        move |row| {
            if refilling.get() {
                return;
            }
            if let Some(name) = row.selected_item().and_downcast::<gtk::StringObject>() {
                apply(&["defaultProfile"], Some(json!(name.string().as_str())));
            }
        }
    ));
    let restore = switch("Reopen the last window's tabs", "Tabs, splits and directories as they were when it closed", settings.restore_layout);
    restore.connect_active_notify(glib::clone!(
        #[strong]
        apply,
        move |row| {
            let value = if row.is_active() { "persistedWindowLayout" } else { "defaultProfile" };
            apply(&["firstWindowPreference"], Some(json!(value)));
        }
    ));
    let keep = switch("Keep programs running", "Experimental: programs outlive the window and the next one shows them again", settings.keep_running);
    keep.connect_active_notify(glib::clone!(
        #[strong]
        apply,
        move |row| apply(&["keepSessionsRunning"], Some(json!(row.is_active())))
    ));
    startup.add(&default_profile);
    startup.add(&restore);
    startup.add(&keep);

    // ---- Appearance: the defaults of every profile ----
    let appearance = adw::PreferencesGroup::builder().title("Appearance").description("For all profiles, unless a profile says otherwise").build();
    let schemes: Vec<&str> = settings.schemes.iter().map(|s| s.name.as_str()).collect();
    let scheme = combo("Colour scheme", &schemes, schemes.iter().position(|name| *name == profile.color_scheme).unwrap_or(0));
    scheme_rows.borrow_mut().push((scheme.clone(), None));
    scheme.connect_selected_notify(glib::clone!(
        #[strong]
        apply,
        #[strong]
        refilling,
        move |row| {
            if refilling.get() {
                return;
            }
            if let Some(name) = row.selected_item().and_downcast::<gtk::StringObject>() {
                apply(&["profiles", "defaults", "colorScheme"], Some(json!(name.string().as_str())));
            }
        }
    ));
    let font = adw::EntryRow::builder().title("Font").text(profile.font.face.as_str()).show_apply_button(true).build();
    font.connect_apply(glib::clone!(
        #[strong]
        apply,
        move |row| {
            let face = row.text();
            let face = face.trim();
            apply(&["profiles", "defaults", "font", "face"], (!face.is_empty()).then(|| json!(face)));
        }
    ));
    let size = adw::SpinRow::builder()
        .title("Font size")
        .adjustment(&gtk::Adjustment::new(profile.font.size, 6.0, 72.0, 1.0, 4.0, 0.0))
        .digits(0)
        .build();
    size.connect_value_notify(glib::clone!(
        #[strong]
        apply,
        move |row| apply(&["profiles", "defaults", "font", "size"], Some(json!(row.value().round() as i64)))
    ));
    let cursor_names: Vec<&str> = CURSORS.iter().map(|(_, name)| *name).collect();
    let cursor_now = format!("{:?}", profile.cursor_shape).to_lowercase();
    let cursor = combo("Cursor", &cursor_names, CURSORS.iter().position(|(id, _)| id.to_lowercase() == cursor_now).unwrap_or(0));
    cursor.connect_selected_notify(glib::clone!(
        #[strong]
        apply,
        move |row| apply(&["profiles", "defaults", "cursorShape"], Some(json!(CURSORS[row.selected() as usize % CURSORS.len()].0)))
    ));
    let marks = switch("Mark failed commands", "A red bar beside a command that failed, from its prompt to the end of its output", profile.mark_failed_commands);
    marks.connect_active_notify(glib::clone!(
        #[strong]
        apply,
        move |row| apply(&["profiles", "defaults", "markFailedCommands"], Some(json!(row.is_active())))
    ));
    appearance.add(&scheme);
    appearance.add(&font);
    appearance.add(&size);
    let padding = padding_row(profile.padding, glib::clone!(
        #[strong]
        apply,
        move |value| apply(&["profiles", "defaults", "padding"], value)
    ));
    let scrollbar = switch("Scrollbar", "Failed commands are marked on it", profile.scrollbar);
    scrollbar.connect_active_notify(glib::clone!(
        #[strong]
        apply,
        move |row| apply(&["profiles", "defaults", "scrollbarState"], Some(json!(if row.is_active() { "visible" } else { "hidden" })))
    ));
    appearance.add(&cursor);
    appearance.add(&padding);
    appearance.add(&marks);
    appearance.add(&scrollbar);

    // ---- Agent ----
    let agent_group = adw::PreferencesGroup::builder().title("Agent").description("The agent pane keeps its agent until it is closed").build();
    let mut agent_names = vec!["The first one installed"];
    agent_names.extend(KNOWN_AGENTS.iter().map(|agent| agent.name));
    let custom = settings.agent.agent.as_deref().is_some_and(|id| id.starts_with("custom:"));
    if custom {
        agent_names.push("Custom (set in the file)");
    }
    let agent_now = match settings.agent.agent.as_deref() {
        None => 0,
        Some(id) => KNOWN_AGENTS.iter().position(|agent| agent.id == id).map_or(agent_names.len() - 1, |i| i + 1),
    };
    let agent = combo("Agent", &agent_names, agent_now);
    let (model, ask_models) = model_row(settings.agent.model.as_deref(), settings.agent.ollama_host.as_deref(), apply.clone());
    let ollama = adw::EntryRow::builder()
        .title("Ollama address (empty: 127.0.0.1:11434 or OLLAMA_HOST)")
        .text(settings.agent.ollama_host.as_deref().unwrap_or_default())
        .show_apply_button(true)
        .build();
    ollama.connect_apply(glib::clone!(
        #[strong]
        apply,
        move |row| {
            let host = row.text().trim().to_string();
            apply(&["acpOllamaHost"], (!host.is_empty()).then(|| json!(host)));
            ask_models((!host.is_empty()).then_some(host));
        }
    ));
    let local_now = settings.agent.agent.as_deref().is_some_and(|id| KNOWN_AGENTS.iter().any(|agent| agent.local && agent.id == id));
    model.set_visible(local_now);
    ollama.set_visible(local_now);
    agent.connect_selected_notify(glib::clone!(
        #[strong]
        apply,
        #[weak]
        model,
        #[weak]
        ollama,
        move |row| {
            let chosen = (row.selected() as usize).checked_sub(1).and_then(|n| KNOWN_AGENTS.get(n));
            model.set_visible(chosen.is_some_and(|agent| agent.local));
            ollama.set_visible(chosen.is_some_and(|agent| agent.local));
            match row.selected() as usize {
                0 => apply(&["acpAgent"], None),
                n if n <= KNOWN_AGENTS.len() => apply(&["acpAgent"], Some(json!(KNOWN_AGENTS[n - 1].id))),
                // The custom agent is described in the file; choosing it again changes nothing.
                _ => {}
            }
        }
    ));
    let position_names: Vec<&str> = POSITIONS.iter().map(|(_, name)| *name).collect();
    let position_now = match settings.agent.pane_position {
        PanePosition::Bottom => 0,
        PanePosition::Top => 1,
        PanePosition::Left => 2,
        PanePosition::Right => 3,
    };
    let position = combo("Pane position", &position_names, position_now);
    position.connect_selected_notify(glib::clone!(
        #[strong]
        apply,
        move |row| apply(&["agentPanePosition"], Some(json!(POSITIONS[row.selected() as usize % POSITIONS.len()].0)))
    ));
    let detect = switch("Notice failed commands", "A warning in the status bar when a command fails", settings.agent.error_detection);
    detect.connect_active_notify(glib::clone!(
        #[strong]
        apply,
        move |row| apply(&["autoErrorDetectionEnabled"], Some(json!(row.is_active())))
    ));
    let fix = switch("Ask the agent about every failure", "Without being asked; this sends terminal output to the agent each time", settings.agent.auto_fix);
    fix.connect_active_notify(glib::clone!(
        #[strong]
        apply,
        move |row| apply(&["autoFixEnabled"], Some(json!(row.is_active())))
    ));
    agent_group.add(&agent);
    agent_group.add(&model);
    agent_group.add(&ollama);
    agent_group.add(&position);
    agent_group.add(&detect);
    agent_group.add(&fix);
    let context = switch(
        "Send what the pane shows with a task",
        "With a ?task from the palette; what looks like a secret is hidden",
        settings.agent.task_context,
    );
    context.connect_active_notify(glib::clone!(
        #[strong]
        apply,
        move |row| apply(&["taskContextEnabled"], Some(json!(row.is_active())))
    ));
    agent_group.add(&context);

    // ---- Everything else ----
    let file_group = adw::PreferencesGroup::builder().title("Everything else").build();
    let file = adw::ActionRow::builder()
        .title("settings.json")
        .subtitle("Profiles, colour schemes of your own, key bindings and the rest")
        .activatable(true)
        .build();
    file.add_suffix(&gtk::Image::from_icon_name("document-open-symbolic"));
    file.connect_activated(move |_| open_file());
    file_group.add(&file);

    let endpoints = endpoints_group(&dialog, settings);

    let page = adw::PreferencesPage::builder().title("General").icon_name("preferences-system-symbolic").build();
    page.add(&startup);
    page.add(&appearance);
    page.add(&agent_group);
    page.add(&endpoints);
    page.add(&file_group);
    dialog.add(&page);

    // ---- Profiles: what each one runs and how it differs from the rest ----
    let profiles = adw::PreferencesPage::builder().title("Profiles").icon_name("utilities-terminal-symbolic").build();
    let fill = profiles_filler(&dialog, &profiles, Rc::new(apply_profile), said.clone(), &default_profile, scheme_rows.clone(), refilling.clone());
    fill(Then::Nothing);
    dialog.add(&profiles);

    // ---- Colours: the schemes, changed in the file ----
    let refill = move || {
        let now = Settings::load();
        let names: Vec<&str> = now.schemes.iter().map(|s| s.name.as_str()).collect();
        refilling.set(true);
        for (row, profile) in scheme_rows.borrow().iter() {
            let using = match profile {
                Some(name) => now.profiles.iter().find(|p| &p.name == name).map(|p| p.color_scheme.as_str()),
                None => Some(now.default_profile().color_scheme.as_str()),
            };
            row.set_model(Some(&gtk::StringList::new(&names)));
            row.set_selected(using.and_then(|using| names.iter().position(|name| *name == using)).unwrap_or(0) as u32);
        }
        refilling.set(false);
    };
    dialog.add(&colours_page(&dialog, settings, said.clone(), refill));

    // ---- Keys: what every action is bound to, and a dialog to change it ----
    let keys = adw::PreferencesPage::builder().title("Keys").icon_name("input-keyboard-symbolic").build();
    let bound = adw::PreferencesGroup::builder()
        .title("Keys")
        .description("Choose an action to give it another key. Changes are written under \"keybindings\" in settings.json.")
        .build();
    let titles: Rc<Vec<String>> = Rc::new(names.iter().map(|name| name.to_string()).collect());
    let bindings = Rc::new(RefCell::new(settings.key_bindings.clone()));
    let rows: Rc<RefCell<Vec<(Action, gtk::Label)>>> = Rc::default();
    // After a change: what the file now says, on every row (a key taken from one action
    // changes two rows).
    let refresh = glib::clone!(
        #[strong]
        bindings,
        #[strong]
        rows,
        move || {
            let text = Settings::path().and_then(|file| std::fs::read_to_string(file).ok()).unwrap_or_default();
            *bindings.borrow_mut() = Settings::parse(&text, &Machine::default()).key_bindings;
            for (action, label) in rows.borrow().iter() {
                show_keys(label, &bindings.borrow(), action);
            }
        }
    );
    let change = glib::clone!(
        #[strong]
        said,
        move |edit: KeyEdit, action: Action| {
            let written = write_with(|text| match &edit {
                KeyEdit::Set { chord, keep_others } => st_settings::edit::set_keys(text, action, std::slice::from_ref(chord), *keep_others),
                KeyEdit::Remove => st_settings::edit::set_keys(text, action, &[], false),
                KeyEdit::Reset => st_settings::edit::reset_keys(text, action),
            });
            if written.is_ok() {
                refresh();
            }
            said(written);
        }
    );
    for action in Action::palette(settings.profiles.len()) {
        let title = action.title(&names);
        let row = adw::ActionRow::builder().title(glib::markup_escape_text(&title).as_str()).activatable(true).build();
        let label = gtk::Label::builder().build();
        show_keys(&label, &settings.key_bindings, &action);
        row.add_suffix(&label);
        row.connect_activated(glib::clone!(
            #[weak]
            dialog,
            #[strong]
            bindings,
            #[strong]
            titles,
            #[strong]
            change,
            move |_| {
                let names: Vec<&str> = titles.iter().map(String::as_str).collect();
                let change = change.clone();
                choose_key(&dialog, action, &title, &bindings.borrow(), &names, move |edit| change(edit, action));
            }
        ));
        rows.borrow_mut().push((action, label));
        bound.add(&row);
    }
    keys.add(&bound);
    dialog.add(&keys);
    dialog.set_search_enabled(true);
    dialog.present(Some(parent));
}

/// What the key dialog asks for.
enum KeyEdit {
    /// This key for the action, instead of its others or as well as them.
    Set { chord: KeyChord, keep_others: bool },
    /// No key at all.
    Remove,
    /// Its default keys.
    Reset,
}

/// Show an action's keys beside it: `Ctrl+Shift+C, Ctrl+Insert`, or "not set".
fn show_keys(label: &gtk::Label, bindings: &KeyBindings, action: &Action) {
    let chords = bindings.chords_for(action);
    let text = if chords.is_empty() { "not set".to_string() } else { chords.iter().map(|chord| chord.label()).collect::<Vec<_>>().join(", ") };
    label.set_label(&text);
    label.set_css_classes(if chords.is_empty() { &["dim-label"] } else { &["monospace"] });
}

/// Whether a chord can be a shortcut. A key without Ctrl or Alt is typed into the terminal, so
/// only the function keys and Shift with the keys that page and paste are allowed bare.
fn bindable(chord: &KeyChord) -> bool {
    let function_key = chord.key.strip_prefix('f').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    let shifted = chord.shift && matches!(chord.key.as_str(), "insert" | "page_up" | "page_down" | "home" | "end");
    chord.ctrl || chord.alt || function_key || shifted
}

/// Keys that only modify others: pressed alone they are not a choice yet.
fn is_modifier(key: gtk::gdk::Key) -> bool {
    use gtk::gdk::Key;
    [
        Key::Control_L,
        Key::Control_R,
        Key::Shift_L,
        Key::Shift_R,
        Key::Alt_L,
        Key::Alt_R,
        Key::Meta_L,
        Key::Meta_R,
        Key::Super_L,
        Key::Super_R,
        Key::Hyper_L,
        Key::Hyper_R,
        Key::ISO_Level3_Shift,
        Key::ISO_Level5_Shift,
        Key::Caps_Lock,
        Key::Num_Lock,
    ]
    .contains(&key)
}

/// Ask which key `action` should have, over the settings window. `done` gets the answer; a
/// cancelled dialog changes nothing.
fn choose_key(over: &adw::PreferencesDialog, action: Action, title: &str, bindings: &KeyBindings, names: &[&str], done: impl Fn(KeyEdit) + 'static) {
    let now: Vec<KeyChord> = bindings.chords_for(&action).into_iter().cloned().collect();
    let defaults = KeyBindings::default().chords_for(&action).into_iter().cloned().collect::<Vec<_>>();
    let labels = |chords: &[KeyChord]| chords.iter().map(KeyChord::label).collect::<Vec<_>>().join(", ");
    let ask = adw::AlertDialog::builder()
        .heading(title)
        .body("Press the keys to use for it, such as Ctrl+Shift+Y. Esc cancels.")
        .close_response("cancel")
        .default_response("set")
        .build();
    ask.add_response("cancel", "Cancel");
    ask.add_response("remove", "No key");
    ask.add_response("default", "Default");
    ask.add_response("set", "Set");
    ask.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
    ask.set_response_appearance("set", adw::ResponseAppearance::Suggested);
    ask.set_response_enabled("remove", !now.is_empty());
    ask.set_response_enabled("default", now != defaults);
    ask.set_response_enabled("set", false);

    // The key chosen so far, what it does now, and whether the action keeps its other keys.
    let shown = gtk::Label::builder().label(if now.is_empty() { "not set".to_string() } else { labels(&now) }).wrap(true).build();
    shown.add_css_class("title-2");
    if now.is_empty() {
        shown.add_css_class("dim-label");
    }
    let note = gtk::Label::builder().wrap(true).justify(gtk::Justification::Center).build();
    note.add_css_class("dim-label");
    let keep = gtk::CheckButton::builder().label(format!("Keep {} as well", labels(&now))).visible(false).halign(gtk::Align::Center).build();
    let extra = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
    extra.append(&shown);
    extra.append(&note);
    extra.append(&keep);
    ask.set_extra_child(Some(&extra));

    let chosen: Rc<RefCell<Option<KeyChord>>> = Rc::default();
    let titles: Vec<String> = names.iter().map(|name| name.to_string()).collect();
    let current = bindings.clone();
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        ask,
        #[weak]
        shown,
        #[weak]
        note,
        #[weak]
        keep,
        #[strong]
        chosen,
        #[strong]
        now,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |controller, key, keycode, state| {
            if is_modifier(key) {
                return glib::Propagation::Proceed;
            }
            if state.intersects(gtk::gdk::ModifierType::SUPER_MASK | gtk::gdk::ModifierType::HYPER_MASK | gtk::gdk::ModifierType::META_MASK) {
                note.set_label("Keys held with the Super key belong to the desktop.");
                return glib::Propagation::Stop;
            }
            let chord = crate::window::chord_for(controller, key, keycode, state);
            // Enter takes the key chosen (GTK activates a default button only from an entry).
            if !chord.ctrl && !chord.alt && matches!(chord.key.as_str(), "return" | "kp_enter") {
                if chosen.borrow().is_some() {
                    ask.emit_by_name::<()>("response", &[&"set"]);
                    ask.close();
                }
                return glib::Propagation::Stop;
            }
            if !bindable(&chord) {
                // Tab, Enter, Esc and the arrows still move about the dialog.
                let printable = key.to_unicode().is_some_and(|c| !c.is_control() && c != ' ');
                if !printable {
                    return glib::Propagation::Proceed;
                }
                note.set_label(&format!("On its own, {} is typed into the terminal: hold Ctrl or Alt with it.", chord.label()));
                return glib::Propagation::Stop;
            }
            shown.set_label(&chord.label());
            shown.remove_css_class("dim-label");
            let names: Vec<&str> = titles.iter().map(String::as_str).collect();
            let message = match current.action_for(&chord) {
                Some(other) if other == action => "This is already one of its keys.".to_string(),
                Some(other) => format!("It is now the key for \"{}\", which will be left without it.", other.title(&names)),
                None => String::new(),
            };
            note.set_label(&message);
            let others: Vec<&KeyChord> = now.iter().filter(|old| **old != chord).collect();
            keep.set_visible(!others.is_empty());
            keep.set_label(Some(&format!("Keep {} as well", others.iter().map(|c| c.label()).collect::<Vec<_>>().join(", "))));
            *chosen.borrow_mut() = Some(chord);
            ask.set_response_enabled("set", true);
            glib::Propagation::Stop
        }
    ));
    ask.add_controller(keys);
    ask.connect_response(None, move |_, response| match response {
        "set" => {
            if let Some(chord) = chosen.borrow_mut().take() {
                done(KeyEdit::Set { chord, keep_others: keep.is_visible() && keep.is_active() });
            }
        }
        "remove" => done(KeyEdit::Remove),
        "default" => done(KeyEdit::Reset),
        _ => {}
    });
    ask.present(Some(over));
}

/// A field for `padding`, in Windows Terminal's notation: one number for every side, two for
/// left and right then top and bottom, or four. Emptied, it goes back to what it inherits;
/// what cannot be read is marked and not written.
fn padding_row(now: Padding, write: impl Fn(Option<Value>) + 'static) -> adw::EntryRow {
    let row = adw::EntryRow::builder()
        .title("Padding (pixels)")
        .tooltip_text("One number for every side; two for left and right, then top and bottom; or four: left, top, right, bottom")
        .text(now.notation())
        .show_apply_button(true)
        .build();
    row.connect_apply(move |row| {
        let text = row.text();
        let text = text.trim();
        if text.is_empty() {
            row.remove_css_class("error");
            return write(None);
        }
        match Padding::parse(text) {
            Some(padding) => {
                row.remove_css_class("error");
                write(Some(json!(padding.notation())));
            }
            None => row.add_css_class("error"),
        }
    });
    row
}

/// The rows of one profile on the Profiles page, without the buttons that copy or remove it.
fn profile_group(
    profile: &Profile,
    schemes: &[&str],
    apply_profile: &ApplyProfile,
    scheme_rows: &Rc<RefCell<Vec<SchemeRow>>>,
    refilling: &Rc<Cell<bool>>,
    first: Option<&adw::EntryRow>,
) -> adw::PreferencesGroup {
    let combo = |title: &str, choices: &[&str], selected: usize| {
        let row = adw::ComboRow::builder().title(title).model(&gtk::StringList::new(choices)).build();
        row.set_selected(selected.min(choices.len().saturating_sub(1)) as u32);
        row
    };
    let switch = |title: &str, subtitle: &str, on: bool| adw::SwitchRow::builder().title(title).subtitle(subtitle).active(on).build();
    let cursor_names: Vec<&str> = CURSORS.iter().map(|(_, name)| *name).collect();
    let found = match &profile.source {
        Some(source) if source == st_settings::SSH_SOURCE => "A host of your SSH configuration. ",
        Some(_) => "Found on this machine. ",
        None => "",
    };
    let group = adw::PreferencesGroup::builder()
        .title(profile.name.as_str())
        .description(format!("{found}What is set here is the profile's own and wins over Appearance."))
        .build();
    // A text setting: applied with Enter or the tick, removed from the file when emptied.
    let text_row = |title: &str, now: &str, key: &'static str| {
        let row = adw::EntryRow::builder().title(title).text(now).show_apply_button(true).build();
        let name = profile.name.clone();
        row.connect_apply(glib::clone!(
            #[strong]
            apply_profile,
            move |row| {
                let text = row.text();
                let text = text.trim();
                apply_profile(&name, &[key], (!text.is_empty()).then(|| json!(text)));
            }
        ));
        row
    };
    let command = text_row("Command line (empty: your login shell)", profile.commandline.as_deref().unwrap_or_default(), "commandline");
    let directory = profile.starting_directory.as_ref().map(|dir| dir.to_string_lossy().into_owned()).unwrap_or_default();
    let directory = text_row("Starting directory", &directory, "startingDirectory");

    let own_scheme = combo("Colour scheme", schemes, schemes.iter().position(|name| *name == profile.color_scheme).unwrap_or(0));
    scheme_rows.borrow_mut().push((own_scheme.clone(), Some(profile.name.clone())));
    let name = profile.name.clone();
    own_scheme.connect_selected_notify(glib::clone!(
        #[strong]
        apply_profile,
        #[strong]
        refilling,
        move |row| {
            if refilling.get() {
                return;
            }
            if let Some(scheme) = row.selected_item().and_downcast::<gtk::StringObject>() {
                apply_profile(&name, &["colorScheme"], Some(json!(scheme.string().as_str())));
            }
        }
    ));
    let endings: Vec<&str> = ENDINGS.iter().map(|(_, title)| *title).collect();
    let ending_now = match profile.close_on_exit {
        CloseOnExit::Automatic => 0,
        CloseOnExit::Always => 1,
        CloseOnExit::Never => 2,
    };
    let ending = combo("When the program ends", &endings, ending_now);
    let name = profile.name.clone();
    ending.connect_selected_notify(glib::clone!(
        #[strong]
        apply_profile,
        move |row| apply_profile(&name, &["closeOnExit"], Some(json!(ENDINGS[row.selected() as usize % ENDINGS.len()].0)))
    ));
    // The face sits inside "font", which `text_row` cannot reach.
    let own_font = {
        let row = adw::EntryRow::builder().title("Font").text(profile.font.face.as_str()).show_apply_button(true).build();
        let name = profile.name.clone();
        row.connect_apply(glib::clone!(
            #[strong]
            apply_profile,
            move |row| {
                let face = row.text();
                let face = face.trim();
                apply_profile(&name, &["font", "face"], (!face.is_empty()).then(|| json!(face)));
            }
        ));
        row
    };
    let own_size = adw::SpinRow::builder()
        .title("Font size")
        .adjustment(&gtk::Adjustment::new(profile.font.size, 6.0, 72.0, 1.0, 4.0, 0.0))
        .digits(0)
        .build();
    let name = profile.name.clone();
    own_size.connect_value_notify(glib::clone!(
        #[strong]
        apply_profile,
        move |row| apply_profile(&name, &["font", "size"], Some(json!(row.value().round() as i64)))
    ));
    let cursor_now = format!("{:?}", profile.cursor_shape).to_lowercase();
    let own_cursor = combo("Cursor", &cursor_names, CURSORS.iter().position(|(id, _)| id.to_lowercase() == cursor_now).unwrap_or(0));
    let name = profile.name.clone();
    own_cursor.connect_selected_notify(glib::clone!(
        #[strong]
        apply_profile,
        move |row| apply_profile(&name, &["cursorShape"], Some(json!(CURSORS[row.selected() as usize % CURSORS.len()].0)))
    ));
    let integration = switch("Shell integration", "Prompts, failed commands and the folder are reported to the terminal", profile.shell_integration);
    let name = profile.name.clone();
    integration.connect_active_notify(glib::clone!(
        #[strong]
        apply_profile,
        move |row| apply_profile(&name, &["shellIntegration"], Some(json!(row.is_active())))
    ));
    if let Some(first) = first {
        group.add(first);
    }
    group.add(&command);
    group.add(&directory);
    group.add(&own_scheme);
    group.add(&own_font);
    group.add(&own_size);
    group.add(&own_cursor);
    group.add(&ending);
    let own_marks = switch("Mark failed commands", "Needs shell integration", profile.mark_failed_commands);
    let name = profile.name.clone();
    own_marks.connect_active_notify(glib::clone!(
        #[strong]
        apply_profile,
        move |row| apply_profile(&name, &["markFailedCommands"], Some(json!(row.is_active())))
    ));
    let name = profile.name.clone();
    let own_padding = padding_row(profile.padding, glib::clone!(
        #[strong]
        apply_profile,
        move |value| apply_profile(&name, &["padding"], value)
    ));
    group.add(&own_padding);
    group.add(&integration);
    group.add(&own_marks);
    if profile.ssh.is_some() {
        let in_tmux = switch(
            "Open in a tmux session on the host",
            "What runs there outlives the connection; needs tmux on the host",
            profile.tmux_session.is_some(),
        );
        let name = profile.name.clone();
        in_tmux.connect_active_notify(glib::clone!(
            #[strong]
            apply_profile,
            move |row| apply_profile(&name, &["tmuxSession"], Some(json!(row.is_active())))
        ));
        group.add(&in_tmux);
        let kept = switch(
            "Keep its shells running on the host",
            "For hosts without tmux: a helper of ours, copied there when you agree",
            profile.host_sessions,
        );
        let name = profile.name.clone();
        kept.connect_active_notify(glib::clone!(
            #[strong]
            apply_profile,
            move |row| apply_profile(&name, &["hostSessions"], Some(json!(row.is_active())))
        ));
        group.add(&kept);
    }
    group
}

/// What fills the Profiles page, from the settings file as it is now: a row to add a profile,
/// a group for each profile with buttons to copy, delete or hide it, and the hidden ones. It is
/// called again whenever a profile comes or goes, with the name of one to put the keyboard in.
fn profiles_filler(
    over: &adw::PreferencesDialog,
    page: &adw::PreferencesPage,
    apply_profile: ApplyProfile,
    said: impl Fn(Result<(), String>) + Clone + 'static,
    default_row: &adw::ComboRow,
    scheme_rows: Rc<RefCell<Vec<SchemeRow>>>,
    refilling: Rc<Cell<bool>>,
) -> Rc<dyn Fn(Then)> {
    let groups: Rc<RefCell<Vec<adw::PreferencesGroup>>> = Rc::default();
    // The filler itself, for the buttons it makes; weak, so that the page does not keep itself.
    let slot: Rc<RefCell<FillerRef>> = Rc::new(RefCell::new(std::rc::Weak::<Box<dyn Fn(Then)>>::new()));
    let again = {
        let slot = slot.clone();
        move |then: Then| {
            let fill = slot.borrow().upgrade();
            if let Some(fill) = fill {
                fill(then);
            }
        }
    };
    let over = over.downgrade();
    let owner = page.clone();
    let page = page.downgrade();
    let default_row = default_row.downgrade();
    let fill: Rc<dyn Fn(Then)> = Rc::new(move |then: Then| {
        let (Some(over), Some(page), Some(default_row)) = (over.upgrade(), page.upgrade(), default_row.upgrade()) else { return };
        let now = Settings::load();
        for group in groups.borrow_mut().drain(..) {
            page.remove(&group);
        }
        scheme_rows.borrow_mut().retain(|(_, profile)| profile.is_none());
        let taken: Vec<String> = now.profiles.iter().chain(&now.hidden_profiles).map(|p| p.name.clone()).collect();
        let schemes: Vec<&str> = now.schemes.iter().map(|s| s.name.as_str()).collect();
        let mut focus_row: Option<gtk::Widget> = None;

        // A new profile runs the login shell until it is given a command line.
        let top = adw::PreferencesGroup::new();
        let add = adw::ActionRow::builder().title("New profile").subtitle("Runs your login shell until you give it a command line").build();
        let add_button = gtk::Button::builder().label("Add").valign(gtk::Align::Center).build();
        add.add_suffix(&add_button);
        add.set_activatable_widget(Some(&add_button));
        top.add(&add);
        add_button.connect_clicked(glib::clone!(
            #[strong]
            said,
            #[strong]
            again,
            #[strong]
            taken,
            move |_| {
                let name = free_name(&taken, |n| if n == 1 { "New profile".into() } else { format!("New profile {n}") });
                let mut entry = serde_json::Map::new();
                entry.insert("name".into(), json!(name));
                entry.insert("guid".into(), json!(st_settings::new_guid()));
                let written = write_with(|text| st_settings::edit::add_profile(text, &entry));
                let ok = written.is_ok();
                said(written);
                if ok {
                    again(Then::Profile(name));
                }
            }
        ));
        page.add(&top);
        groups.borrow_mut().push(top);

        // Hidden profiles, to show again: few, and near the top, where they are seen.
        if !now.hidden_profiles.is_empty() {
            let hidden = adw::PreferencesGroup::builder().title("Hidden profiles").description("Not in the new-tab menu").build();
            for profile in &now.hidden_profiles {
                let row = adw::ActionRow::builder().title(profile.name.as_str()).build();
                let show = gtk::Button::builder().label("Show").valign(gtk::Align::Center).build();
                row.add_suffix(&show);
                let profile = profile.clone();
                show.connect_clicked(glib::clone!(
                    #[strong]
                    said,
                    #[strong]
                    again,
                    move |_| {
                        let written = write_with(|text| st_settings::edit::show_profile(text, &profile));
                        let ok = written.is_ok();
                        said(written);
                        if ok {
                            again(Then::Top);
                        }
                    }
                ));
                hidden.add(&row);
            }
            page.add(&hidden);
            groups.borrow_mut().push(hidden);
        }

        for (index, profile) in now.profiles.iter().enumerate() {
            let own = profile.source.is_none();
            // A profile of the user's own can be renamed; a found one is known by its name.
            let rename = own.then(|| adw::EntryRow::builder().title("Name").text(profile.name.as_str()).show_apply_button(true).build());
            let group = profile_group(profile, &schemes, &apply_profile, &scheme_rows, &refilling, rename.as_ref());
            let is_default = index == now.default_profile;
            let buttons = gtk::Box::builder().spacing(6).valign(gtk::Align::Center).build();
            let duplicate = gtk::Button::builder().label("Duplicate").build();
            buttons.append(&duplicate);
            let name = profile.name.clone();
            duplicate.connect_clicked(glib::clone!(
                #[strong]
                said,
                #[strong]
                again,
                #[strong]
                taken,
                move |_| {
                    let copy = free_name(&taken, |n| if n == 1 { format!("{name} (copy)") } else { format!("{name} (copy {n})") });
                    // The profile as it is now, should the file have changed since the page was filled.
                    let Some(from) = Settings::load().profiles.into_iter().find(|p| p.name == name) else { return };
                    let written = write_with(|text| st_settings::edit::duplicate_profile(text, &from, &copy, &st_settings::new_guid()));
                    let ok = written.is_ok();
                    said(written);
                    if ok {
                        again(Then::Profile(copy));
                    }
                }
            ));
            // A profile found on this machine would be found again: it is hidden instead.
            let remove = gtk::Button::builder().label(if own { "Delete" } else { "Hide" }).build();
            if own {
                remove.add_css_class("destructive-action");
            }
            if is_default {
                remove.set_sensitive(false);
                buttons.set_tooltip_text(Some("New tabs use this profile: choose another default profile first"));
            }
            buttons.append(&remove);
            group.set_header_suffix(Some(&buttons));
            let name = profile.name.clone();
            remove.connect_clicked(glib::clone!(
                #[weak]
                over,
                #[strong]
                said,
                #[strong]
                again,
                move |_| {
                    if !own {
                        let written = write_with(|text| st_settings::edit::set_in_profile(text, &name, &["hidden"], Some(&json!(true))));
                        let ok = written.is_ok();
                        said(written);
                        if ok {
                            again(Then::Top);
                        }
                        return;
                    }
                    let ask = adw::AlertDialog::builder()
                        .heading(format!("Delete “{name}”?"))
                        .body("Its settings are taken out of settings.json.")
                        .close_response("cancel")
                        .build();
                    ask.add_response("cancel", "Cancel");
                    ask.add_response("delete", "Delete");
                    ask.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
                    let deleted = Rc::new(Cell::new(false));
                    ask.connect_response(
                        None,
                        glib::clone!(
                            #[strong]
                            name,
                            #[strong]
                            said,
                            #[strong]
                            deleted,
                            move |_, response| {
                                if response != "delete" {
                                    return;
                                }
                                let written = write_with(|text| st_settings::edit::remove_profile(text, &name));
                                deleted.set(written.is_ok());
                                said(written);
                            }
                        ),
                    );
                    // Filled again once the question has gone: it gives the keyboard back to the
                    // button that asked it, which goes with its profile, leaving none.
                    ask.connect_closed(glib::clone!(
                        #[strong]
                        again,
                        move |_| {
                            if deleted.get() {
                                again(Then::Top);
                            }
                        }
                    ));
                    ask.present(Some(&over));
                }
            ));

            if let Some(rename) = rename {
                let name = profile.name.clone();
                rename.connect_apply(glib::clone!(
                    #[strong]
                    said,
                    #[strong]
                    again,
                    #[strong]
                    taken,
                    move |row| {
                        let new = row.text().trim().to_string();
                        if new == name {
                            return;
                        }
                        if taken.contains(&new) {
                            said(Err(format!("there is already a profile called “{new}”")));
                            return;
                        }
                        let written = write_with(|text| st_settings::edit::rename_profile(text, &name, &new));
                        let ok = written.is_ok();
                        said(written);
                        if ok {
                            again(Then::Profile(new));
                        }
                    }
                ));
                if matches!(&then, Then::Profile(name) if *name == profile.name) {
                    focus_row = Some(rename.upcast());
                }
            }
            page.add(&group);
            groups.borrow_mut().push(group);
        }


        // The default profile's list on the General page has the same profiles.
        let names: Vec<&str> = now.profiles.iter().map(|p| p.name.as_str()).collect();
        refilling.set(true);
        default_row.set_model(Some(&gtk::StringList::new(&names)));
        default_row.set_selected(now.default_profile as u32);
        refilling.set(false);

        // The keyboard goes to the profile just made or renamed, which brings it into view.
        match (then, focus_row) {
            // A row that is not on the screen yet cannot take the keyboard: it does once it is.
            (Then::Profile(_), Some(row)) if row.is_mapped() => {
                row.grab_focus();
                scroll_to(&row);
            }
            (Then::Profile(_), Some(row)) => {
                let handler: Rc<Cell<Option<glib::SignalHandlerId>>> = Rc::default();
                let id = row.connect_map(glib::clone!(
                    #[strong]
                    handler,
                    move |row| {
                        row.grab_focus();
                        scroll_to(row);
                        if let Some(id) = handler.take() {
                            row.disconnect(id);
                        }
                    }
                ));
                handler.set(Some(id));
            }
            // The button that had the keyboard is gone with its group.
            (Then::Top | Then::Profile(_), _) => {
                add_button.grab_focus();
                scroll_to(&add_button);
            }
            (Then::Nothing, _) => {}
        }
    });
    *slot.borrow_mut() = Rc::downgrade(&fill);
    // The page keeps it for as long as it lives.
    let keep = fill.clone();
    owner.connect_destroy(move |_| {
        let _ = &keep;
    });
    fill
}

/// Write one setting of the profile of that name.
type ApplyProfile = Rc<dyn Fn(&str, &[&str], Option<Value>)>;
/// The filler of the Profiles page, as the buttons it makes hold it.
type FillerRef = std::rc::Weak<dyn Fn(Then)>;

/// What to do once the Profiles page is filled again.
enum Then {
    Nothing,
    /// Put the keyboard in this profile's name, bringing it into view.
    Profile(String),
    /// Put the keyboard on the row that adds a profile.
    Top,
}

/// Scroll the page `widget` is on so that its group, title and buttons included, shows at the
/// top (the page does not follow the keyboard by itself). A page just filled takes a few frames
/// to settle, the rows finding their heights, so this is done on each frame until where the
/// group is stops changing (or for half a second at most).
fn scroll_to(widget: &impl IsA<gtk::Widget>) {
    let widget = widget.as_ref().clone();
    let widget = widget.ancestor(adw::PreferencesGroup::static_type()).unwrap_or(widget);
    let frames = Cell::new(0);
    let last = Cell::new(f64::NAN);
    widget.add_tick_callback(move |widget, _| {
        frames.set(frames.get() + 1);
        let Some(scrolled) = widget.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>() else {
            return glib::ControlFlow::Break;
        };
        let at = scrolled.child().and_then(|content| widget.compute_point(&content, &gtk::graphene::Point::zero()));
        let (Some(at), true) = (at, widget.height() > 0) else {
            // Not laid out yet: it has no place on the page to scroll to.
            return if frames.get() < 30 { glib::ControlFlow::Continue } else { glib::ControlFlow::Break };
        };
        let adjustment = scrolled.vadjustment();
        // Where it is in the scrolled view, which shows the page from `value` down.
        let wanted = (adjustment.value() + f64::from(at.y()) - 12.0).max(0.0);
        adjustment.set_value(wanted);
        let settled = wanted == last.get() && wanted <= adjustment.upper() - adjustment.page_size();
        last.set(wanted);
        if settled || frames.get() >= 30 { glib::ControlFlow::Break } else { glib::ControlFlow::Continue }
    });
}

/// The first of `candidates` (1, 2, ...) not among `taken`.
fn free_name(taken: &[String], candidate: impl Fn(usize) -> String) -> String {
    (1..).map(candidate).find(|name| !taken.contains(name)).expect("some number is free")
}

/// A row that chooses a scheme, with the profile it is for (`None`: the defaults).
type SchemeRow = (adw::ComboRow, Option<String>);

fn to_rgba(color: Color) -> gtk::gdk::RGBA {
    gtk::gdk::RGBA::new(color.0 as f32 / 255.0, color.1 as f32 / 255.0, color.2 as f32 / 255.0, 1.0)
}

fn from_rgba(rgba: &gtk::gdk::RGBA) -> Color {
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color(byte(rgba.red()), byte(rgba.green()), byte(rgba.blue()))
}

/// A few lines in the scheme's colours, as Pango markup: a prompt, a listing, and the 16 colours.
fn preview_markup(scheme: &ColorScheme) -> String {
    // Each piece is (text, colour); a line is padded to the longest so the background is a box.
    let swatches = |colors: &[Color]| colors.iter().map(|c| (" ███".to_string(), Some(*c))).collect::<Vec<_>>();
    let ansi = &scheme.ansi;
    let lines: Vec<Vec<(String, Option<Color>)>> = vec![
        vec![],
        vec![(" user@host".into(), Some(ansi[10])), (":".into(), None), ("~/src".into(), Some(ansi[12])), ("$ ls".into(), None)],
        vec![(" docs".into(), Some(ansi[12])), ("  run.sh".into(), Some(ansi[10])), ("  error.log".into(), Some(ansi[1]))],
        swatches(&ansi[..8]),
        swatches(&ansi[8..]),
        vec![],
    ];
    let width = lines.iter().map(|line| line.iter().map(|(text, _)| text.chars().count()).sum::<usize>()).max().unwrap_or(0) + 1;
    let body: Vec<String> = lines
        .iter()
        .map(|line| {
            let used: usize = line.iter().map(|(text, _)| text.chars().count()).sum();
            let mut out: String = line
                .iter()
                .map(|(text, color)| match color {
                    Some(c) => format!("<span foreground=\"{}\">{}</span>", c.hex(), glib::markup_escape_text(text)),
                    None => glib::markup_escape_text(text).to_string(),
                })
                .collect();
            out.push_str(&" ".repeat(width - used));
            out
        })
        .collect();
    format!(
        "<span font_family=\"monospace\" foreground=\"{}\" background=\"{}\">{}</span>",
        scheme.foreground.hex(),
        scheme.background.hex(),
        body.join("\n")
    )
}

/// A name for a copy of `name` that no scheme has yet: "Name (copy)", "Name (copy 2)", ...
fn copy_name(name: &str, taken: &[ColorScheme]) -> String {
    (1..)
        .map(|n| if n == 1 { format!("{name} (copy)") } else { format!("{name} (copy {n})") })
        .find(|candidate| !taken.iter().any(|s| &s.name == candidate))
        .expect("some number is free")
}

/// The Colours page: every scheme, its colours, and copying, changing, renaming and deleting the
/// user's own. Built-in schemes are shown but not changed, as in Windows Terminal: a copy is.
/// `schemes_changed` runs after a scheme was added or taken out.
fn colours_page(
    over: &adw::PreferencesDialog,
    settings: &Settings,
    said: impl Fn(Result<(), String>) + Clone + 'static,
    schemes_changed: impl Fn() + 'static,
) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder().title("Colours").icon_name("preferences-desktop-appearance-symbolic").build();
    let all: Rc<RefCell<Vec<ColorScheme>>> = Rc::new(RefCell::new(settings.schemes.clone()));
    // Set while the rows are being filled from a scheme, so that filling them writes nothing.
    let filling = Rc::new(Cell::new(false));
    let schemes_changed = Rc::new(schemes_changed);

    let group = adw::PreferencesGroup::builder().title("Colour scheme").build();
    let names: Vec<String> = settings.schemes.iter().map(|s| s.name.clone()).collect();
    let chooser = adw::ComboRow::builder().title("Scheme").model(&gtk::StringList::new(&names.iter().map(String::as_str).collect::<Vec<_>>())).build();
    let first = settings.default_profile().color_scheme.clone();
    let about = adw::ActionRow::builder().title("Built in").build();
    let duplicate = gtk::Button::builder().label("Duplicate").valign(gtk::Align::Center).build();
    let rename = gtk::Button::builder().label("Rename").valign(gtk::Align::Center).build();
    let delete = gtk::Button::builder().label("Delete").valign(gtk::Align::Center).build();
    delete.add_css_class("destructive-action");
    about.add_suffix(&duplicate);
    about.add_suffix(&rename);
    about.add_suffix(&delete);
    let preview = gtk::Label::builder().use_markup(true).halign(gtk::Align::Start).margin_top(12).selectable(false).build();
    group.add(&chooser);
    group.add(&about);
    group.add(&preview);
    page.add(&group);

    let colours = adw::PreferencesGroup::builder().title("Colours").build();
    let mut buttons = Vec::new();
    for (key, title) in ColorScheme::SLOTS {
        let row = adw::ActionRow::builder().title(title).build();
        let button = gtk::ColorDialogButton::new(Some(gtk::ColorDialog::builder().title(title).with_alpha(false).build()));
        button.set_valign(gtk::Align::Center);
        row.add_suffix(&button);
        colours.add(&row);
        buttons.push((key, button));
    }
    page.add(&colours);
    let buttons = Rc::new(buttons);

    let selected = glib::clone!(
        #[weak]
        chooser,
        #[upgrade_or_default]
        move || chooser.selected_item().and_downcast::<gtk::StringObject>().map(|name| name.string().to_string()).unwrap_or_default()
    );
    // Show the scheme called `name` in the rows.
    let show = glib::clone!(
        #[strong]
        all,
        #[strong]
        buttons,
        #[strong]
        filling,
        #[weak]
        about,
        #[weak]
        delete,
        #[weak]
        rename,
        #[weak]
        preview,
        move |name: &str| {
            let all = all.borrow();
            let Some(scheme) = all.iter().find(|s| s.name == name) else { return };
            filling.set(true);
            for (key, button) in buttons.iter() {
                button.set_rgba(&to_rgba(scheme.get(key).expect("a slot")));
                button.set_sensitive(scheme.in_file);
            }
            filling.set(false);
            let built_in = st_settings::built_in_schemes().iter().any(|s| s.name == name);
            about.set_title(if !scheme.in_file { "Built in" } else if built_in { "Yours, in place of the built-in one" } else { "Yours" });
            about.set_subtitle(if scheme.in_file { "Written in settings.json; changes apply at once" } else { "Duplicate it to change its colours" });
            delete.set_sensitive(scheme.in_file);
            rename.set_sensitive(scheme.in_file);
            preview.set_markup(&preview_markup(scheme));
        }
    );
    // Read the schemes from the file again and show the one called `name`.
    let reload = glib::clone!(
        #[strong]
        all,
        #[strong]
        filling,
        #[strong]
        show,
        #[weak]
        chooser,
        move |name: &str| {
            let text = Settings::path().and_then(|file| std::fs::read_to_string(file).ok()).unwrap_or_default();
            *all.borrow_mut() = Settings::parse(&text, &Machine::default()).schemes;
            let names: Vec<String> = all.borrow().iter().map(|s| s.name.clone()).collect();
            filling.set(true);
            chooser.set_model(Some(&gtk::StringList::new(&names.iter().map(String::as_str).collect::<Vec<_>>())));
            chooser.set_selected(names.iter().position(|n| n == name).unwrap_or(0) as u32);
            filling.set(false);
            show(&names.iter().find(|n| *n == name).cloned().unwrap_or_else(|| names[0].clone()));
        }
    );

    chooser.set_selected(names.iter().position(|n| *n == first).unwrap_or(0) as u32);
    show(&selected());
    chooser.connect_selected_notify(glib::clone!(
        #[strong]
        show,
        #[strong]
        filling,
        #[strong]
        selected,
        move |_| {
            if !filling.get() {
                show(&selected());
            }
        }
    ));

    for (key, button) in buttons.iter() {
        let key = *key;
        button.connect_rgba_notify(glib::clone!(
            #[strong]
            filling,
            #[strong]
            selected,
            #[strong]
            reload,
            #[strong]
            said,
            move |button| {
                if filling.get() {
                    return;
                }
                let name = selected();
                let color = from_rgba(&button.rgba());
                let written = write_with(|text| st_settings::edit::set_scheme_color(text, &name, key, color));
                let ok = written.is_ok();
                said(written);
                if ok {
                    reload(&name);
                }
            }
        ));
    }

    duplicate.connect_clicked(glib::clone!(
        #[weak]
        over,
        #[strong]
        all,
        #[strong]
        selected,
        #[strong]
        reload,
        #[strong]
        said,
        #[strong]
        schemes_changed,
        move |_| {
            let from = selected();
            let suggested = copy_name(&from, &all.borrow());
            let ask = adw::AlertDialog::builder()
                .heading(format!("Duplicate “{from}”"))
                .body("The copy is written in settings.json, where its colours can be changed.")
                .close_response("cancel")
                .default_response("duplicate")
                .build();
            ask.add_response("cancel", "Cancel");
            ask.add_response("duplicate", "Duplicate");
            ask.set_response_appearance("duplicate", adw::ResponseAppearance::Suggested);
            let entry = gtk::Entry::builder().text(suggested.as_str()).activates_default(true).build();
            ask.set_extra_child(Some(&entry));
            entry.connect_changed(glib::clone!(
                #[weak]
                ask,
                #[strong]
                all,
                move |entry| {
                    let name = entry.text();
                    let name = name.trim();
                    ask.set_response_enabled("duplicate", !name.is_empty() && !all.borrow().iter().any(|s| s.name == name));
                }
            ));
            // Enter in the field is the same as the button (entries only activate a default
            // widget, which an alert dialog's responses are not).
            entry.connect_activate(glib::clone!(
                #[weak]
                ask,
                move |_| {
                    if ask.is_response_enabled("duplicate") {
                        ask.emit_by_name::<()>("response", &[&"duplicate"]);
                        ask.close();
                    }
                }
            ));
            let source = all.borrow().iter().find(|s| s.name == from).cloned();
            ask.connect_response(
                None,
                glib::clone!(
                    #[strong]
                    reload,
                    #[strong]
                    said,
                    #[strong]
                    schemes_changed,
                    #[weak]
                    entry,
                    move |_, response| {
                        let (Some(source), "duplicate") = (source.as_ref(), response) else { return };
                        let name = entry.text().trim().to_string();
                        let copy = ColorScheme { name: name.clone(), in_file: true, ..source.clone() };
                        let written = write_with(|text| st_settings::edit::add_scheme(text, &copy));
                        let ok = written.is_ok();
                        said(written);
                        if ok {
                            reload(&name);
                            schemes_changed();
                        }
                    }
                ),
            );
            ask.present(Some(&over));
            entry.grab_focus();
        }
    ));

    rename.connect_clicked(glib::clone!(
        #[weak]
        over,
        #[strong]
        all,
        #[strong]
        selected,
        #[strong]
        reload,
        #[strong]
        said,
        #[strong]
        schemes_changed,
        move |_| {
            let old = selected();
            let built_in = st_settings::built_in_schemes().iter().any(|s| s.name == old);
            let using: Vec<String> = Settings::load().profiles.into_iter().filter(|p| p.color_scheme == old).map(|p| p.name).collect();
            let named = match using.len() {
                0..=5 => using.join(", "),
                n => format!("{} and {} more", using[..4].join(", "), n - 4),
            };
            let mut body = if using.is_empty() { "No profile uses it.".to_string() } else { format!("The profiles that use it follow it: {named}.") };
            if built_in {
                body.push_str(" The built-in scheme of its old name comes back.");
            }
            let ask = adw::AlertDialog::builder()
                .heading(format!("Rename “{old}”"))
                .body(body.as_str())
                .close_response("cancel")
                .default_response("rename")
                .build();
            ask.add_response("cancel", "Cancel");
            ask.add_response("rename", "Rename");
            ask.set_response_appearance("rename", adw::ResponseAppearance::Suggested);
            ask.set_response_enabled("rename", false);
            let entry = gtk::Entry::builder().text(old.as_str()).activates_default(true).build();
            ask.set_extra_child(Some(&entry));
            entry.connect_changed(glib::clone!(
                #[weak]
                ask,
                #[strong]
                all,
                move |entry| {
                    let name = entry.text();
                    let name = name.trim();
                    // Not a name a scheme has, built-in ones included: one would hide the other.
                    ask.set_response_enabled("rename", !name.is_empty() && !all.borrow().iter().any(|s| s.name == name));
                }
            ));
            entry.connect_activate(glib::clone!(
                #[weak]
                ask,
                move |_| {
                    if ask.is_response_enabled("rename") {
                        ask.emit_by_name::<()>("response", &[&"rename"]);
                        ask.close();
                    }
                }
            ));
            ask.connect_response(
                None,
                glib::clone!(
                    #[strong]
                    reload,
                    #[strong]
                    said,
                    #[strong]
                    schemes_changed,
                    #[weak]
                    entry,
                    move |_, response| {
                        if response != "rename" {
                            return;
                        }
                        let new = entry.text().trim().to_string();
                        let written = write_with(|text| st_settings::edit::rename_scheme(text, &old, &new));
                        let ok = written.is_ok();
                        said(written);
                        if ok {
                            reload(&new);
                            schemes_changed();
                        }
                    }
                ),
            );
            ask.present(Some(&over));
            entry.grab_focus();
        }
    ));

    delete.connect_clicked(glib::clone!(
        #[weak]
        over,
        #[weak]
        chooser,
        #[strong]
        selected,
        #[strong]
        reload,
        #[strong]
        said,
        #[strong]
        schemes_changed,
        move |_| {
            let name = selected();
            let built_in = st_settings::built_in_schemes().iter().any(|s| s.name == name);
            // A profile left with a scheme that is gone would fall back to the default one.
            let using: Vec<String> = Settings::load().profiles.into_iter().filter(|p| p.color_scheme == name).map(|p| p.name).collect();
            if !built_in && !using.is_empty() {
                said(Err(format!("“{name}” is used by {}: give them another scheme first", using.join(", "))));
                return;
            }
            let ask = adw::AlertDialog::builder()
                .heading(format!("Delete “{name}”?"))
                .body(if built_in { "It is taken out of settings.json, and the built-in scheme of that name is used again." } else { "It is taken out of settings.json." })
                .close_response("cancel")
                .build();
            ask.add_response("cancel", "Cancel");
            ask.add_response("delete", "Delete");
            ask.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
            ask.connect_response(
                None,
                glib::clone!(
                    #[weak]
                    chooser,
                    #[strong]
                    reload,
                    #[strong]
                    said,
                    #[strong]
                    schemes_changed,
                    move |_, response| {
                        if response != "delete" {
                            return;
                        }
                        let written = write_with(|text| st_settings::edit::remove_scheme(text, &name));
                        let ok = written.is_ok();
                        said(written);
                        if ok {
                            // The built-in scheme it stood in for, or else the one in use.
                            reload(&if built_in { name.clone() } else { Settings::load().default_profile().color_scheme.clone() });
                            // The Delete button that had the keyboard is now greyed out.
                            chooser.grab_focus();
                            schemes_changed();
                        }
                    }
                ),
            );
            ask.present(Some(&over));
        }
    ));
    page
}

#[cfg(test)]
mod tests {
    use super::{bindable, copy_name, free_name, preview_markup};
    use st_settings::{KeyChord, Machine, Settings};

    #[test]
    fn only_keys_that_are_not_typed_into_the_terminal_can_be_shortcuts() {
        let chord = |text: &str| KeyChord::parse(text).unwrap_or_else(|| panic!("{text} parses"));
        for text in ["ctrl+t", "alt+1", "ctrl+shift+w", "f11", "f1", "shift+insert", "shift+page_up", "shift+end"] {
            assert!(bindable(&chord(text)), "{text}");
        }
        for text in ["a", "shift+a", "enter", "shift+tab", "insert", "page_up"] {
            assert!(!bindable(&chord(text)), "{text}");
        }
    }

    #[test]
    fn a_new_name_is_the_first_that_is_free() {
        let name = |n: usize| if n == 1 { "New profile".to_string() } else { format!("New profile {n}") };
        assert_eq!(free_name(&[], name), "New profile");
        let taken = ["New profile".to_string(), "New profile 2".to_string(), "New profile 4".to_string()];
        assert_eq!(free_name(&taken, name), "New profile 3");
    }

    #[test]
    fn a_copy_of_a_scheme_is_named_after_it_and_after_the_copies_there_are() {
        let settings = Settings::parse("", &Machine::default());
        let mut schemes = settings.schemes.clone();
        assert_eq!(copy_name("Campbell", &schemes), "Campbell (copy)");
        let mut copy = settings.scheme("Campbell").clone();
        copy.name = "Campbell (copy)".to_string();
        schemes.push(copy);
        assert_eq!(copy_name("Campbell", &schemes), "Campbell (copy 2)");
    }

    #[test]
    fn the_scheme_preview_is_markup_in_its_colours_with_every_line_as_wide() {
        let settings = Settings::parse("", &Machine::default());
        let mut scheme = settings.scheme("Campbell").clone();
        scheme.name = "<b>&".to_string();
        let markup = preview_markup(&scheme);
        assert!(markup.starts_with(&format!("<span font_family=\"monospace\" foreground=\"{}\"", scheme.foreground.hex())));
        assert!(markup.contains(&format!("<span foreground=\"{}\"> user@host</span>", scheme.ansi[10].hex())));
        assert_eq!(markup.matches("███").count(), 16, "a swatch for each of the 16 colours");
        // Without the markup, every line is as long, so the background is a box.
        let plain: String = {
            let mut text = String::new();
            let mut inside = false;
            for c in markup.chars() {
                match c {
                    '<' => inside = true,
                    '>' => inside = false,
                    c if !inside => text.push(c),
                    _ => {}
                }
            }
            text
        };
        let widths: Vec<usize> = plain.lines().map(|line| line.chars().count()).collect();
        assert!(widths.windows(2).all(|pair| pair[0] == pair[1]), "{widths:?}");
    }
}
