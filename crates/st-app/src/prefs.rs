//! The settings window: the settings most often changed, as switches and lists.
//!
//! It is a second way into the same file. Every change is written to `settings.json` at once,
//! as an edit of that one value which leaves the rest of the file, comments included, as it was
//! (`st_settings::edit`); the window then follows the file like any other change to it. What
//! has no row here is still set in the file, which the last row opens.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use serde_json::{Value, json};

use st_settings::{Action, CloseOnExit, KNOWN_AGENTS, KeyBindings, KeyChord, Machine, Padding, PanePosition, Settings};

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

    // ---- Start-up ----
    let startup = adw::PreferencesGroup::builder().title("Start-up").build();
    let names: Vec<&str> = settings.profiles.iter().map(|p| p.name.as_str()).collect();
    let default_profile = combo("Default profile", &names, settings.default_profile);
    default_profile.connect_selected_notify(glib::clone!(
        #[strong]
        apply,
        move |row| {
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
    scheme.connect_selected_notify(glib::clone!(
        #[strong]
        apply,
        move |row| {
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
    appearance.add(&cursor);
    appearance.add(&padding);
    appearance.add(&marks);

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
    agent.connect_selected_notify(glib::clone!(
        #[strong]
        apply,
        move |row| match row.selected() as usize {
            0 => apply(&["acpAgent"], None),
            n if n <= KNOWN_AGENTS.len() => apply(&["acpAgent"], Some(json!(KNOWN_AGENTS[n - 1].id))),
            // The custom agent is described in the file; choosing it again changes nothing.
            _ => {}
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
    agent_group.add(&position);
    agent_group.add(&detect);
    agent_group.add(&fix);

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

    let page = adw::PreferencesPage::builder().title("General").icon_name("preferences-system-symbolic").build();
    page.add(&startup);
    page.add(&appearance);
    page.add(&agent_group);
    page.add(&file_group);
    dialog.add(&page);

    // ---- Profiles: what each one runs and how it differs from the rest ----
    let profiles = adw::PreferencesPage::builder().title("Profiles").icon_name("utilities-terminal-symbolic").build();
    for profile in &settings.profiles {
        let found = if profile.source.is_some() { "Found on this machine. " } else { "" };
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

        let own_scheme = combo("Colour scheme", &schemes, schemes.iter().position(|name| *name == profile.color_scheme).unwrap_or(0));
        let name = profile.name.clone();
        own_scheme.connect_selected_notify(glib::clone!(
            #[strong]
            apply_profile,
            move |row| {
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
        profiles.add(&group);
    }
    dialog.add(&profiles);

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
