//! The settings window: the settings most often changed, as switches and lists.
//!
//! It is a second way into the same file. Every change is written to `settings.json` at once,
//! as an edit of that one value which leaves the rest of the file, comments included, as it was
//! (`st_settings::edit`); the window then follows the file like any other change to it. What
//! has no row here is still set in the file, which the last row opens.

use adw::prelude::*;
use gtk::glib;
use serde_json::{Value, json};

use st_settings::{KNOWN_AGENTS, Machine, PanePosition, Settings};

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

/// Write one setting. `Err` is a message for the user; the file is then unchanged.
fn write(path: &[&str], value: Option<Value>) -> Result<(), String> {
    let file = Settings::path().ok_or("there is no home directory to keep settings in")?;
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(format!("the settings file could not be read: {err}")),
    };
    let edited = st_settings::edit::set(&text, path, value.as_ref())?;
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
    let apply = {
        let dialog = dialog.downgrade();
        move |path: &[&str], value: Option<Value>| {
            if let Err(message) = write(path, value)
                && let Some(dialog) = dialog.upgrade()
            {
                dialog.add_toast(adw::Toast::builder().title(message.as_str()).timeout(8).build());
                crate::control::emit("toast", json!({ "text": message }));
            }
        }
    };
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
    appearance.add(&scheme);
    appearance.add(&font);
    appearance.add(&size);
    appearance.add(&cursor);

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

    let page = adw::PreferencesPage::builder().build();
    page.add(&startup);
    page.add(&appearance);
    page.add(&agent_group);
    page.add(&file_group);
    dialog.add(&page);
    dialog.present(Some(parent));
}
