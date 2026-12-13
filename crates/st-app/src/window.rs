//! A terminal window: tabs in the title bar, each tab a tree of panes.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use serde_json::json;

use st_gtk::{CursorShape, EmulatorOptions, KeepOpen, Palette, ProgramState, ProgramStatus, Rgb, TerminalOptions, TerminalView};
use st_pty::Command;
use st_settings::{Action, KeyChord, PanePosition, Profile, Settings, Side};

use crate::layout::{self, Node, SavedTab, SavedWindow};
use crate::palette::CommandPalette;
use crate::search::SearchBar;
use crate::sidebar::{self, TabSummary, Tone};
use crate::panes::{self, Direction, Removed, Split};

/// A window as the control socket sees it.
#[derive(Clone)]
pub(crate) struct WindowHandle {
    /// The window's id in the control protocol.
    pub id: u64,
    pub window: adw::ApplicationWindow,
    pub tabs: adw::TabView,
    pub settings: Rc<Settings>,
}

/// A registered window: its id and weak references to it and its tabs.
type WindowEntry = (u64, glib::WeakRef<adw::ApplicationWindow>, glib::WeakRef<adw::TabView>);

thread_local! {
    /// The open windows, oldest first. Entries hold weak references and are dropped once their
    /// window is gone.
    static WINDOWS: RefCell<Vec<WindowEntry>> = const { RefCell::new(Vec::new()) };
    /// The settings in force: read at start and again whenever the settings file changes.
    static SETTINGS: RefCell<Option<Rc<Settings>>> = const { RefCell::new(None) };
    /// What each open window needs to follow changed settings.
    static CONTEXTS: RefCell<Vec<std::rc::Weak<Ctx>>> = const { RefCell::new(Vec::new()) };
    /// Watches the settings file; kept so that it keeps watching.
    static SETTINGS_MONITOR: RefCell<Option<gio::FileMonitor>> = const { RefCell::new(None) };
    static NEXT_WINDOW_ID: Cell<u64> = const { Cell::new(1) };
    static NEXT_TAB_ID: Cell<u32> = const { Cell::new(1) };
    /// Titles given to tabs when they were opened (`stctl new-tab -n`), by tab id. Such a title
    /// stays until a program in the tab sets one.
    static GIVEN_TITLES: RefCell<std::collections::HashMap<u32, String>> = RefCell::new(std::collections::HashMap::new());
    /// Names the user gave tabs, by tab id. Such a name stays whatever the programs do.
    static TAB_NAMES: RefCell<std::collections::HashMap<u32, String>> = RefCell::new(std::collections::HashMap::new());
    /// Names the user gave windows, by window id.
    static WINDOW_NAMES: RefCell<std::collections::HashMap<u64, String>> = RefCell::new(std::collections::HashMap::new());
    /// Colour schemes given to single panes, by pane id: they go before the profile's.
    static PANE_SCHEMES: RefCell<std::collections::HashMap<String, String>> = RefCell::new(std::collections::HashMap::new());
    /// The next window opened is to have no tab of its own: it is made to take a tab or a pane
    /// from another window.
    static OPEN_EMPTY: Cell<bool> = const { Cell::new(false) };
    /// What was closed last, newest at the end, for "Reopen the tab or pane closed last".
    static CLOSED: RefCell<Vec<Closed>> = const { RefCell::new(Vec::new()) };
    /// When a read-only pane last said that it is one.
    static REFUSAL_SHOWN: Cell<Option<std::time::Instant>> = const { Cell::new(None) };
    /// Colours the user chose for tabs, by tab id. Such a colour goes before the profile's.
    static TAB_COLORS: RefCell<std::collections::HashMap<u32, st_settings::Color>> = RefCell::new(std::collections::HashMap::new());
    /// What the agent helper last reported about a failed command, by tab id.
    static FIX_STATES: RefCell<std::collections::HashMap<u32, FixState>> = RefCell::new(std::collections::HashMap::new());
    /// Which agent each tab's helper is talking to, as it last reported, by tab id.
    static AGENTS: RefCell<std::collections::HashMap<u32, String>> = RefCell::new(std::collections::HashMap::new());
    /// What each tab's agent session has used so far (context, cost), as last reported, by tab id.
    static USAGE: RefCell<std::collections::HashMap<u32, String>> = RefCell::new(std::collections::HashMap::new());
    /// Tabs whose agent pane shows its list of sessions rather than the chat, by tab id.
    static SESSION_VIEWS: RefCell<std::collections::HashSet<u32>> = RefCell::new(std::collections::HashSet::new());
}

/// Where the agent helper stands with a tab's failed command: its `autofix_state` event.
#[derive(Clone, Debug, PartialEq)]
enum FixState {
    /// A command failed; the agent has not been asked yet.
    Detected { pane: String, summary: String },
    /// The agent is working on it.
    Pending { summary: String },
    /// The agent's answer is waiting in the agent pane, which is not showing.
    Review,
}

/// An event a tool sent through the control socket. The agent helper reports the state of its
/// work on a failed command this way; the status bar shows it.
pub(crate) fn on_event(event: &serde_json::Value) {
    let params = &event["params"];
    if event["method"].as_str() == Some("resume_in_new_agent_tab") {
        resume_in_new_tab(params);
        return;
    }
    let Some(tab) = params["tab_id"].as_str().and_then(|id| id.parse::<u32>().ok()) else { return };
    let text = |key: &str| params[key].as_str().unwrap_or_default().to_string();
    match event["method"].as_str() {
        Some("autofix_state") => {}
        // What the helper's pane shows; the key that switches views needs to know.
        Some("agent_state_changed") => {
            let sessions = matches!(params["view"].as_str(), Some("sessions" | "agents"));
            SESSION_VIEWS.with_borrow_mut(|views| if sessions { views.insert(tab) } else { views.remove(&tab) });
            // The same report says what the session has used; shown beside the agent's name.
            let usage = usage_label(&params["usage"]);
            let changed = USAGE.with_borrow_mut(|all| match &usage {
                Some(usage) => all.insert(tab, usage.clone()).as_ref() != Some(usage),
                None => all.remove(&tab).is_some(),
            });
            if changed {
                for window in windows() {
                    refresh_status(&window.tabs);
                }
            }
            return;
        }
        // The agent's name, version and model, and whether it is connected: shown at the
        // right of the status bar.
        Some("agent_status") => {
            let label = agent_label(&text("name"), &text("version"), &text("model"), &text("state"));
            AGENTS.with_borrow_mut(|agents| agents.insert(tab, label));
            for window in windows() {
                refresh_status(&window.tabs);
            }
            return;
        }
        _ => return,
    }
    let state = match params["state"].as_str() {
        Some("detected") => Some(FixState::Detected { pane: text("pane_id"), summary: text("summary") }),
        Some("pending") => Some(FixState::Pending { summary: text("summary") }),
        Some("review") => Some(FixState::Review),
        _ => None,
    };
    FIX_STATES.with_borrow_mut(|states| match state {
        Some(state) => states.insert(tab, state),
        None => states.remove(&tab),
    });
    for window in windows() {
        refresh_status(&window.tabs);
    }
}

/// Open a new tab whose agent pane loads an earlier session of the agent's: what the helper's
/// list of sessions asks for when one that ran in an agent pane is chosen. The tab starts in the
/// session's folder, and its helper is started with the session to load.
fn resume_in_new_tab(params: &serde_json::Value) {
    let text = |key: &str| params[key].as_str().unwrap_or_default();
    let session = text("session_id");
    if session.is_empty() {
        return;
    }
    let all = windows();
    let Some(window) = all.iter().find(|window| window.id.to_string() == text("window_id")).or(all.first()) else { return };
    let Some(toasts) = window.tabs.ancestor(adw::ToastOverlay::static_type()).and_downcast::<adw::ToastOverlay>() else { return };
    if text("agent_source") == "wsl" {
        toast(&toasts, "That session ran under WSL, which this terminal does not have", 10);
        return;
    }
    // The pane's helper talks to the agent the settings name; another agent's session is not
    // its to load.
    let wanted = text("agent_id");
    if let Some((_, name)) = crate::agent::running_agent().filter(|(id, _)| !wanted.is_empty() && id != wanted) {
        let other = st_settings::KnownAgent::by_helper_id(wanted).map_or(wanted, |agent| agent.name);
        toast(&toasts, &format!("That session is {other}'s; the agent pane talks to {name}"), 10);
        return;
    }
    let cwd = Some(PathBuf::from(text("cwd"))).filter(|dir| dir.is_absolute() && dir.is_dir());
    let settings = &window.settings;
    let profile = settings.default_profile();
    let command = command_for(profile, cwd.clone());
    let Some(pane) = open_tab(&window.tabs, &command, &options_for(settings, profile), None, false) else {
        toast(&toasts, "The new tab's program could not be started", 10);
        return;
    };
    let Some(page) = panes::root_of(&pane).and_then(|root| page_of(&window.tabs, &root)) else { return };
    start_agent_pane(&window.tabs, &toasts, &page, cwd.or_else(|| std::env::var_os("HOME").map(PathBuf::from)), Some(session));
    window.window.present();
}

/// Forget what the helper said about a tab: the tab or its helper is gone.
fn clear_fix_state(tabs: &adw::TabView, tab: u32) {
    let had_agent = AGENTS.with_borrow_mut(|agents| agents.remove(&tab)).is_some();
    USAGE.with_borrow_mut(|all| all.remove(&tab));
    SESSION_VIEWS.with_borrow_mut(|views| views.remove(&tab));
    if FIX_STATES.with_borrow_mut(|states| states.remove(&tab)).is_some() || had_agent {
        refresh_status(tabs);
    }
}

/// What an agent session has used, from the helper's report (`usage.items`): how full the
/// model's context is and what the session has cost, for the agents that say. `None` when the
/// report has neither.
fn usage_label(usage: &serde_json::Value) -> Option<String> {
    // 52510 -> "53k", 1000000 -> "1M", 1250000 -> "1.3M".
    let short = |count: f64| match count {
        n if n >= 999_500.0 => format!("{}M", (n / 100_000.0).round() / 10.0),
        n if n >= 1000.0 => format!("{}k", (n / 1000.0).round()),
        n => format!("{}", n.round()),
    };
    let number = |item: &serde_json::Value, key: &str| item[key].as_str().and_then(|text| text.parse::<f64>().ok()).filter(|n| n.is_finite() && *n >= 0.0);
    let mut parts = Vec::new();
    for item in usage["items"].as_array()? {
        let Some(value) = number(item, "value_decimal_text") else { continue };
        match item["display_kind"].as_str() {
            Some("context") => match number(item, "limit_decimal_text").filter(|limit| *limit > 0.0) {
                Some(limit) => parts.push(format!("context {} of {} ({:.0}%)", short(value), short(limit), value / limit * 100.0)),
                None => parts.push(format!("context {}", short(value))),
            },
            Some("billing") => match item["unit_id"].as_str() {
                Some("USD") => parts.push(format!("${value:.2}")),
                Some(unit) => parts.push(format!("{value:.2} {unit}")),
                None => {}
            },
            _ => {}
        }
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// One line about a tab's agent from what its helper reports: "Gemini CLI v0.68.0 · model",
/// with the connection state unless it is simply connected.
fn agent_label(name: &str, version: &str, model: &str, state: &str) -> String {
    let mut label = [name, version].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
    if !model.is_empty() {
        label = if label.is_empty() { model.to_string() } else { format!("{label} · {model}") };
    }
    let state = match state {
        "connected" | "" => "",
        "connecting" => "connecting…",
        "failed" => "could not start",
        "disconnected" => "disconnected",
        other => other,
    };
    match (label.is_empty(), state.is_empty()) {
        (_, true) => label,
        (true, false) => format!("Agent {state}"),
        (false, false) => format!("{label} · {state}"),
    }
}

/// The settings in force. Callers take them afresh each time: they change when the file does.
pub(crate) fn current_settings() -> Rc<Settings> {
    SETTINGS.with_borrow(|settings| settings.clone()).expect("settings are set when the first window opens")
}

/// The windows that are open now.
pub(crate) fn windows() -> Vec<WindowHandle> {
    let settings = current_settings();
    WINDOWS.with_borrow_mut(|windows| {
        windows.retain(|(_, window, tabs)| window.upgrade().is_some() && tabs.upgrade().is_some());
        windows
            .iter()
            .filter_map(|(id, window, tabs)| {
                Some(WindowHandle { id: *id, window: window.upgrade()?, tabs: tabs.upgrade()?, settings: settings.clone() })
            })
            .collect()
    })
}

/// Read the settings file again and apply it to everything that is open: colours, fonts and
/// cursors of the terminals (by the name of their profile), the profile menu, the keys and the
/// command palette. The agent keeps the settings it was started with.
/// `disableAnimations`: no animations in our windows; without it, the desktop's choice.
fn apply_animations(settings: &Settings) {
    let Some(gtk_settings) = gtk::Settings::default() else { return };
    if settings.interaction.disable_animations {
        gtk_settings.set_gtk_enable_animations(false);
    } else {
        gtk_settings.reset_property("gtk-enable-animations");
    }
}

pub fn reload_settings() {
    let settings = Rc::new(Settings::load());
    let contexts: Vec<Rc<Ctx>> = CONTEXTS.with_borrow_mut(|contexts| {
        contexts.retain(|ctx| ctx.strong_count() > 0);
        contexts.iter().filter_map(std::rc::Weak::upgrade).collect()
    });
    // A file that does not parse (half-saved, or a mistake being typed) says what is wrong
    // and changes nothing: falling back to the defaults would re-theme every terminal.
    if settings.unparsed {
        for ctx in contexts {
            show_warnings(&ctx.toasts, &settings);
        }
        return;
    }
    SETTINGS.set(Some(settings.clone()));
    apply_animations(&settings);
    for ctx in contexts {
        if let Some(window) = ctx.window.upgrade() {
            see_through(&window, &settings);
        }
        ctx.profiles_button.set_menu_model(Some(&profile_menu(&settings)));
        ctx.palette.reload(&settings);
        for pane in panes::terminals(&ctx.tabs) {
            let name = pane.profile();
            let profile = settings.profiles.iter().find(|p| p.name == name).unwrap_or(settings.default_profile());
            let options = pane_options(&settings, profile, &pane);
            // The agent pane's program is a full-screen one: it scrolls itself.
            let scrollbar = options.scrollbar && !pane.has_css_class(AGENT_PANE);
            pane.apply_options(&TerminalOptions { scrollbar, ..options });
            pane.set_control_mode_detection(settings.tmux_control_mode);
        }
        for index in 0..ctx.tabs.n_pages() {
            show_tab_color(&ctx.tabs.nth_page(index), &settings);
        }
        refresh_status(&ctx.tabs);
        if settings.warnings.is_empty() {
            toast(&ctx.toasts, "Settings reloaded", 2);
        }
        show_warnings(&ctx.toasts, &settings);
    }
}

/// Reload the settings whenever their file is saved, created or removed.
pub fn watch_settings() {
    let Some(path) = Settings::path() else { return };
    let file = gio::File::for_path(&path);
    let Ok(monitor) = file.monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE) else { return };
    // Editors save in several steps; wait until the file has been quiet for a moment.
    let pending = Rc::new(Cell::new(false));
    monitor.connect_changed(move |_, _, _, _| {
        if pending.replace(true) {
            return;
        }
        let pending = pending.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(300), move || {
            pending.set(false);
            reload_settings();
        });
    });
    SETTINGS_MONITOR.set(Some(monitor));
}

/// Say something in the window for a few seconds. It is also an event (`toast`), so that
/// whoever follows the terminal through the control socket learns what the user was told.
pub(crate) fn toast(toasts: &adw::ToastOverlay, text: &str, seconds: u32) {
    toasts.add_toast(adw::Toast::builder().title(text).timeout(seconds).build());
    crate::control::emit("toast", json!({ "text": text }));
}

/// Say something that stays until it is dismissed, with a button that does `act`.
pub(crate) fn toast_with_button(toasts: &adw::ToastOverlay, text: &str, button: &str, act: impl Fn() + 'static) -> adw::Toast {
    let toast = adw::Toast::builder().title(text).button_label(button).timeout(0).build();
    let act: Rc<dyn Fn()> = Rc::new(act);
    toast.connect_button_clicked(glib::clone!(
        #[strong]
        act,
        move |_| act()
    ));
    toasts.add_toast(toast.clone());
    NOTICES.with_borrow_mut(|notices| {
        notices.retain(|(toast, _, _)| toast.upgrade().is_some());
        notices.push((toast.downgrade(), text.to_string(), act));
    });
    toast.connect_dismissed(|gone| NOTICES.with_borrow_mut(|notices| notices.retain(|(toast, _, _)| toast.upgrade().as_ref() != Some(gone))));
    crate::control::emit("toast", json!({ "text": text, "button": button }));
    toast
}

thread_local! {
    /// The notices with a button that are up or waiting their turn: the notice, its text and
    /// what its button does.
    #[allow(clippy::type_complexity)]
    static NOTICES: RefCell<Vec<(glib::WeakRef<adw::Toast>, String, Rc<dyn Fn()>)>> = const { RefCell::new(Vec::new()) };
}

/// Press the button of the newest notice whose text contains `text`, as a click on it would,
/// and take the notice down. Returns the notice's text, or `None` if there is no such notice.
pub(crate) fn press_notice_button(text: &str) -> Option<String> {
    let (toast, said, act) = NOTICES.with_borrow_mut(|notices| {
        let at = notices.iter().rposition(|(toast, said, _)| toast.upgrade().is_some() && said.contains(text))?;
        Some(notices.remove(at))
    })?;
    act();
    if let Some(toast) = toast.upgrade() {
        toast.dismiss();
    }
    Some(said)
}

/// A tab or a pane that was closed, as it can be opened again: its layout, profiles and folders
/// (its programs are not kept).
enum Closed {
    Tab(SavedTab),
    Pane(Node),
}

/// How many closed tabs and panes are remembered.
const CLOSED_KEPT: usize = 10;

/// Remember what was closed, for "Reopen the tab or pane closed last".
fn remember_closed(closed: Closed) {
    CLOSED.with_borrow_mut(|all| {
        all.push(closed);
        if all.len() > CLOSED_KEPT {
            all.remove(0);
        }
    });
}

/// A pane tree as it can be opened again later: profiles and folders, no session to re-attach
/// to (its programs are ended) and no text.
fn closed_layout(widget: &gtk::Widget) -> Option<Node> {
    fn forget_sessions(node: Node) -> Node {
        match node {
            Node::Pane { profile, cwd, .. } => Node::Pane { profile, cwd, session: None, text: None },
            Node::Split { down, fraction, first, second } => {
                Node::Split { down, fraction, first: Box::new(forget_sessions(*first)), second: Box::new(forget_sessions(*second)) }
            }
        }
    }
    describe(widget, &mut |_| None).map(forget_sessions)
}

/// Whether a pane is one that closing loses: its program still runs, and it is not tmux's or a
/// host's to keep.
fn worth_reopening(pane: &TerminalView) -> bool {
    pane.exit_code().is_none() && !pane.has_css_class(AGENT_PANE) && !crate::tmux::owns(pane) && !crate::remote::owns(pane)
}

/// Open again what was closed last: a tab as it was (name and colour included), a pane in a
/// tab of its own. Returns whether there was anything.
fn reopen_closed(tabs: &adw::TabView, settings: &Settings) -> bool {
    let Some(closed) = CLOSED.with_borrow_mut(Vec::pop) else { return false };
    let (node, name, color) = match closed {
        Closed::Tab(tab) => (tab.panes, tab.name, tab.color),
        Closed::Pane(node) => (node, None, None),
    };
    let Some((content, pane)) = rebuild(tabs, settings, &node) else { return false };
    let id = add_page(tabs, &content, &pane, None, false);
    if let Some(name) = name {
        TAB_NAMES.with_borrow_mut(|names| names.insert(id, name));
    }
    if let Some(color) = color.as_deref().and_then(st_settings::Color::parse) {
        TAB_COLORS.with_borrow_mut(|colors| colors.insert(id, color));
    }
    if let Some(page) = panes::root_of(&pane).and_then(|root| page_of(tabs, &root)) {
        show_tab_color(&page, settings);
    }
    show_title(tabs, &pane);
    refresh_sidebar(tabs);
    true
}

/// Start a pane's profile anew in its place, ending what ran there.
fn restart_pane(tabs: &adw::TabView, settings: &Settings, pane: &TerminalView) -> bool {
    if crate::tmux::owns(pane) || crate::remote::owns(pane) || pane.has_css_class(AGENT_PANE) {
        return false;
    }
    let name = pane.profile();
    let profile = settings.profiles.iter().chain(&settings.hidden_profiles).find(|profile| profile.name == name).unwrap_or(settings.default_profile());
    let command = match host_profile_of(settings, pane) {
        Some(host) => command_beside(host, pane),
        None => command_for(profile, pane.working_directory()),
    };
    let Some(new) = new_terminal(tabs, &command, &options_for(settings, profile)) else { return false };
    if pane.has_css_class(ACTIVE) {
        new.add_css_class(ACTIVE);
    }
    panes::replace(pane, &new);
    pane.kill();
    panes::focus_later(&new);
    show_title(tabs, &new);
    crate::control::emit("pane_restarted", pane_event(tabs, &new, json!({ "was": pane.id() })));
    true
}

/// The name the user gave a window, if any.
pub(crate) fn window_name(id: u64) -> Option<String> {
    WINDOW_NAMES.with_borrow(|names| names.get(&id).cloned())
}

/// Give a window a name, shown under the tab's title in the header bar, or with an empty one
/// take its name away.
fn set_window_name(ctx: &Ctx, name: &str) {
    let id = window_id(&ctx.tabs);
    let name = name.trim();
    WINDOW_NAMES.with_borrow_mut(|names| if name.is_empty() { names.remove(&id) } else { names.insert(id, name.to_string()) });
    if let Some(title) = &ctx.window_title {
        title.set_subtitle(name);
    }
    crate::control::emit("window_renamed", json!({ "window_id": id.to_string(), "name": name }));
}

/// Ask for a name for the window.
fn rename_window(ctx: &Rc<Ctx>) {
    let current = window_name(window_id(&ctx.tabs)).unwrap_or_default();
    let entry = gtk::Entry::builder().text(current.as_str()).placeholder_text("A name for this window").activates_default(true).build();
    let dialog = adw::AlertDialog::builder()
        .heading("Rename window")
        .body("Shown under the tab's title, and in the lists that name windows. Leave it empty for none.")
        .extra_child(&entry)
        .default_response("rename")
        .close_response("cancel")
        .build();
    dialog.add_responses(&[("cancel", "Cancel"), ("rename", "Rename")]);
    dialog.set_response_appearance("rename", adw::ResponseAppearance::Suggested);
    dialog.connect_response(None, glib::clone!(
        #[weak]
        ctx,
        #[weak]
        entry,
        move |_, response| {
            if response == "rename" {
                set_window_name(&ctx, &entry.text());
            }
            if let Some(pane) = active_pane(&ctx.tabs) {
                panes::focus_later(&pane);
            }
        }
    ));
    dialog.present(ctx.window.upgrade().as_ref());
    entry.grab_focus();
}

/// Open a window with no tab, for a tab or a pane to be moved into; its tabs.
fn open_empty_window(app: &adw::Application) -> Option<adw::TabView> {
    OPEN_EMPTY.set(true);
    open_window(app, &current_settings(), None, false, None);
    OPEN_EMPTY.set(false);
    windows().last().map(|handle| handle.tabs.clone())
}

/// A tab that libadwaita is dragging, as our windows see it: where the pointer was last, so that
/// when the drag is refused it is known whether that was over one of our windows.
#[derive(Default)]
struct TabDrag {
    drag: glib::WeakRef<gdk::Drag>,
    /// The pointer is over one of our windows.
    inside: bool,
    /// It was last seen close to that window's edge.
    near_edge: bool,
    /// When it left our windows.
    left: Option<std::time::Instant>,
}

thread_local! {
    static TAB_DRAG: RefCell<TabDrag> = RefCell::default();
}

/// How close to a window's edge the pointer counts as on its way out.
const DRAG_EDGE: f64 = 40.0;

/// Let a tab dropped outside every window get a window of its own, wherever that is.
///
/// libadwaita gives the tab a window only when the drop lands on no surface at all: on Wayland
/// the shell's own bar, on X11 the bare root window. A drop on the desktop (whose icons are a
/// window of their own) or on another program's window is refused there, and GTK reports a
/// refused drop as it reports Escape, so the tab went back to its row. Here a tab refused while
/// the pointer was away from our windows is moved to a new window. Over our windows libadwaita
/// decides: on another window's tabs or terminals the tab joins that window, and Escape, or a
/// drop on its own window, leaves it where it was.
fn watch_tab_drags(window: &adw::ApplicationWindow) {
    let motion = gtk::DropControllerMotion::new();
    motion.connect_enter(follow_tab_drag);
    motion.connect_motion(follow_tab_drag);
    motion.connect_leave(|_| {
        TAB_DRAG.with_borrow_mut(|state| {
            if state.inside {
                state.inside = false;
                state.left = Some(std::time::Instant::now());
            }
        })
    });
    window.add_controller(motion);
}

fn follow_tab_drag(motion: &gtk::DropControllerMotion, x: f64, y: f64) {
    let Some(drag) = motion.drop().and_then(|drop| drop.drag()) else { return };
    if !drag.formats().contains_type(adw::TabPage::static_type()) {
        return;
    }
    let Some(widget) = motion.widget() else { return };
    let (width, height) = (f64::from(widget.width()), f64::from(widget.height()));
    let near_edge = x < DRAG_EDGE || y < DRAG_EDGE || x > width - DRAG_EDGE || y > height - DRAG_EDGE;
    TAB_DRAG.with_borrow_mut(|state| {
        if state.drag.upgrade().as_ref() != Some(&drag) {
            *state = TabDrag::default();
            state.drag.set(Some(&drag));
            // After libadwaita's own handler, which has put the tab back in its row by then.
            drag.connect_cancel(tab_drag_refused);
        }
        state.inside = true;
        state.near_edge = near_edge;
        state.left = None;
    });
}

fn tab_drag_refused(drag: &gdk::Drag, reason: gdk::DragCancelReason) {
    let over_ours = TAB_DRAG.with_borrow_mut(|state| {
        // Escape over a window can look like the pointer leaving it, just before: not if it
        // was well inside a moment ago.
        let just_left_from_inside = !state.near_edge && state.left.is_some_and(|left| left.elapsed() < std::time::Duration::from_millis(150));
        let over = state.inside || just_left_from_inside;
        *state = TabDrag::default();
        over
    });
    // No target at all: libadwaita has given the tab a window already.
    if reason == gdk::DragCancelReason::NoTarget || over_ours {
        return;
    }
    let Some(page) = drag.content().value(adw::TabPage::static_type()).ok().and_then(|value| value.get::<adw::TabPage>().ok()) else { return };
    glib::idle_add_local_once(move || {
        let Some(tabs) = page.child().ancestor(adw::TabView::static_type()).and_downcast::<adw::TabView>() else { return };
        if tabs.n_pages() < 2 {
            return;
        }
        let Some(to) = app_of(&tabs).and_then(|app| open_empty_window(&app)) else { return };
        tabs.transfer_page(&page, &to, 0);
        if let Some(window) = to.root().and_downcast::<gtk::Window>() {
            window.present();
        }
    });
}

/// The application a tab view's window belongs to.
fn app_of(tabs: &adw::TabView) -> Option<adw::Application> {
    tabs.root().and_downcast::<gtk::Window>()?.application().and_downcast()
}

/// Move a pane, with its program running, into another window's tabs: beside the active pane
/// of the tab at `position`, or as a tab of its own there. Its own tab closes if it was alone
/// in it (and its window if that was its last tab).
fn move_pane_to(from: &adw::TabView, pane: &TerminalView, to: &adw::TabView, position: Option<i32>) -> bool {
    if crate::tmux::owns(pane) || crate::remote::owns(pane) {
        return false;
    }
    let beside = position.filter(|position| *position < to.n_pages()).and_then(|position| {
        let root = pane_root(&to.nth_page(position))?;
        let there = panes::terminals(&root);
        there.iter().find(|pane| pane.has_css_class(ACTIVE)).cloned().or_else(|| there.into_iter().next())
    });
    if beside.as_ref().is_some_and(crate::tmux::owns) {
        return false;
    }
    take_out(from, pane);
    pane.remove_css_class(ACTIVE);
    wire_terminal(to, pane);
    match beside {
        Some(beside) => {
            let how = if beside.height() > beside.width() { Split::Down } else { Split::Right };
            if let Some(page) = panes::root_of(&beside).and_then(|root| page_of(to, &root)) {
                to.set_selected_page(&page);
            }
            panes::split(&beside, pane, how);
            panes::focus_later(pane);
            show_title(to, pane);
        }
        None => {
            add_page(to, pane.upcast_ref(), pane, None, false);
            show_title(to, pane);
        }
    }
    if let Some(window) = to.root().and_downcast::<gtk::Window>() {
        window.present();
    }
    refresh_sidebar(from);
    refresh_sidebar(to);
    crate::control::emit("pane_moved", pane_event(to, pane, json!({})));
    true
}

/// The options a pane of `profile` has: the profile's, with a colour scheme given to the pane
/// alone in place of its own.
fn pane_options(settings: &Settings, profile: &Profile, pane: &TerminalView) -> TerminalOptions {
    match PANE_SCHEMES.with_borrow(|schemes| schemes.get(&pane.id()).cloned()) {
        Some(scheme) if settings.schemes.iter().any(|known| known.name == scheme) => {
            let mut own = profile.clone();
            own.color_scheme = scheme.clone();
            if let Some(unfocused) = &mut own.unfocused {
                unfocused.color_scheme = Some(scheme);
            }
            options_for(settings, &own)
        }
        _ => options_for(settings, profile),
    }
}

/// Give a pane a colour scheme of its own, or with `None` its profile's again.
fn set_pane_scheme(settings: &Settings, pane: &TerminalView, scheme: Option<&str>) {
    PANE_SCHEMES.with_borrow_mut(|schemes| match scheme {
        Some(scheme) => schemes.insert(pane.id(), scheme.to_string()),
        None => schemes.remove(&pane.id()),
    });
    let name = pane.profile();
    let profile = settings.profiles.iter().chain(&settings.hidden_profiles).find(|profile| profile.name == name).unwrap_or(settings.default_profile());
    let options = pane_options(settings, profile, pane);
    // The agent pane's program is a full-screen one: it scrolls itself.
    let scrollbar = options.scrollbar && !pane.has_css_class(AGENT_PANE);
    pane.apply_options(&TerminalOptions { scrollbar, ..options });
}

/// The selection as it goes into a web address: every byte that is not plainly safe there
/// written as `%XX`.
fn url_encoded(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (byte as char).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// Look the active pane's selection up on the web, at an address with `%s` for the text.
fn search_web(ctx: &Ctx, pane: &TerminalView, query_url: &str) -> bool {
    let Some(text) = pane.selected_text().map(|text| text.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|text| !text.is_empty()) else {
        toast(&ctx.toasts, "Select some text to search the web for", 4);
        return false;
    };
    let uri = query_url.replace("%s", &url_encoded(&text));
    crate::control::emit("web_search", json!({ "uri": uri }));
    gtk::UriLauncher::new(&uri).launch(ctx.window.upgrade().as_ref(), gio::Cancellable::NONE, |result| {
        if let Err(err) = result {
            eprintln!("smarterterm: searching the web: {err}");
        }
    });
    true
}

/// Open a pane's folder with the desktop's file manager.
fn open_folder(ctx: &Ctx, pane: &TerminalView) -> bool {
    let Some(dir) = pane.working_directory().filter(|dir| dir.is_dir()) else {
        toast(&ctx.toasts, "The pane's folder is not known (it needs shell integration), or is not on this machine", 5);
        return false;
    };
    crate::control::emit("folder_opened", json!({ "path": dir.to_string_lossy() }));
    gtk::FileLauncher::new(Some(&gio::File::for_path(&dir))).launch(ctx.window.upgrade().as_ref(), gio::Cancellable::NONE, |result| {
        if let Err(err) = result {
            eprintln!("smarterterm: opening the folder: {err}");
        }
    });
    true
}

/// Write everything a pane holds, history included, to a file; the window says where it went.
fn export_text(toasts: &adw::ToastOverlay, pane: &TerminalView, path: &std::path::Path) {
    let mut text = pane.tail_text(usize::MAX);
    text.push('\n');
    match std::fs::write(path, text) {
        Ok(()) => {
            toast(toasts, &format!("The pane's text is saved in {}", path.display()), 5);
            crate::control::emit("buffer_exported", json!({ "path": path.to_string_lossy() }));
        }
        Err(err) => toast(toasts, &format!("The pane's text could not be saved in {}: {err}", path.display()), 8),
    }
}

/// Carry out an action the settings wrote with words of their own.
fn run_launch(ctx: &Ctx, settings: &Settings, pane: Option<TerminalView>, launched: &st_settings::Launched) -> bool {
    use st_settings::Launched;
    match launched {
        Launched::Startup(actions) => run_startup_beside(&ctx.tabs, settings, actions, pane),
        Launched::SearchWeb(url) => pane.is_some_and(|pane| search_web(ctx, &pane, url)),
        Launched::ColorScheme(scheme) => {
            let Some(pane) = pane else { return false };
            if !settings.schemes.iter().any(|known| known.name == *scheme) {
                toast(&ctx.toasts, &format!("There is no colour scheme \"{scheme}\""), 5);
                return false;
            }
            set_pane_scheme(settings, &pane, Some(scheme));
            true
        }
        Launched::WindowName(name) => {
            set_window_name(ctx, name);
            true
        }
        Launched::ExportBuffer(path) => {
            let Some(pane) = pane else { return false };
            let home = std::env::var_os("HOME").map(PathBuf::from);
            let path = match (path.strip_prefix("~/"), &home) {
                (Some(rest), Some(home)) => home.join(rest),
                _ => PathBuf::from(path),
            };
            export_text(&ctx.toasts, &pane, &path);
            true
        }
    }
}

/// See through a window while a profile or one of its panes asks for it, as
/// [`see_through`] does for the settings alone.
fn refresh_see_through(tabs: &adw::TabView) {
    let Some(window) = tabs.root().and_downcast::<adw::ApplicationWindow>() else { return };
    let panes_ask = panes::terminals(tabs).iter().any(|pane| pane.opacity() < 0.995);
    if current_settings().sees_through() || panes_ask {
        window.add_css_class("translucent");
    } else {
        window.remove_css_class("translucent");
    }
}

/// A window whose panes may let what is behind it show through (a profile with `opacity`
/// under 100) leaves its own background out; every other window keeps it, as it was.
fn see_through(window: &adw::ApplicationWindow, settings: &Settings) {
    if settings.sees_through() {
        window.add_css_class("translucent");
    } else {
        window.remove_css_class("translucent");
    }
}

/// Problems in the settings file are shown, not just logged: the user may never see stderr.
fn show_warnings(toasts: &adw::ToastOverlay, settings: &Settings) {
    let file = settings.file.as_deref().map(|path| path.display().to_string()).unwrap_or_default();
    for warning in &settings.warnings {
        eprintln!("smarterterm: {file}: {warning}");
        // The toast leads with the problem; the full path would push it out of sight.
        let text = format!("settings.json: {warning}");
        toast(toasts, &text, 15);
    }
}

/// The pane tree of a tab. A tab's content is a vertical `Paned`: the pane tree above, and the
/// agent pane below once it has been opened.
pub(crate) fn pane_root(page: &adw::TabPage) -> Option<adw::Bin> {
    let container = page.child().downcast::<gtk::Paned>().ok()?;
    // The agent pane may be docked on either side of it.
    [container.start_child(), container.end_child()].into_iter().flatten().find_map(|child| child.downcast().ok())
}

/// The tab that holds a pane tree, if it is one of this view's (a tab put aside is in none).
pub(crate) fn page_of(tabs: &adw::TabView, root: &adw::Bin) -> Option<adw::TabPage> {
    let container = root.parent()?;
    (0..tabs.n_pages()).map(|index| tabs.nth_page(index)).find(|page| page.child() == container)
}

/// A tab's agent pane, if it has been opened (it may be hidden).
pub(crate) fn agent_pane(page: &adw::TabPage) -> Option<TerminalView> {
    let container = page.child().downcast::<gtk::Paned>().ok()?;
    [container.start_child(), container.end_child()].into_iter().flatten().find_map(|child| child.downcast().ok())
}

/// A tab's id in the control protocol. It is kept in the widget name of the tab's content.
pub(crate) fn tab_id(root: &impl IsA<gtk::Widget>) -> u32 {
    root.widget_name().strip_prefix("tab-").and_then(|n| n.parse().ok()).unwrap_or(0)
}

/// Pixels a pane edge moves per resize key press.
const RESIZE_STEP: i32 = 24;
/// CSS class of the pane of each tab that last had the keyboard focus. It is how the window
/// remembers where to act while the focus is elsewhere (in the command palette, a menu).
const ACTIVE: &str = "active";
/// CSS class of a tab's agent pane, which is a terminal too but is not one of the tab's panes.
const AGENT_PANE: &str = "agent-pane";

const STYLE: &str = "
window.smarterterm.tabs-in-titlebar .titlebar { background: #202020; min-height: 40px; }
window.smarterterm.tabs-in-titlebar tabbar .box { background: transparent; box-shadow: none; padding: 0; min-height: 40px; }
window.smarterterm.tabs-in-titlebar tabbar tab { min-height: 32px; margin: 6px 0 0 0; border-radius: 6px 6px 0 0; }
window.smarterterm.tabs-in-titlebar tabbar tab:selected { background: #0c0c0c; }
window.smarterterm.tabs-in-titlebar windowcontrols { margin: 0 6px; }
window.smarterterm.translucent { background: transparent; }
window.smarterterm.translucent toolbarview > .top-bar, window.smarterterm.translucent toolbarview > .bottom-bar { background: @window_bg_color; }
window.smarterterm paned > separator { background: #2b2b2b; min-width: 1px; min-height: 1px; }
window.smarterterm .agent-pane.dock-bottom { border-top: 2px solid #0078d4; }
window.smarterterm .agent-pane.dock-top { border-bottom: 2px solid #0078d4; }
window.smarterterm .agent-pane.dock-right { border-left: 2px solid #0078d4; }
window.smarterterm .agent-pane.dock-left { border-right: 2px solid #0078d4; }
window.smarterterm .statusbar { background: @headerbar_bg_color; border-top: 1px solid @headerbar_shade_color; min-height: 28px; padding: 0 10px; }
window.smarterterm.tabs-in-titlebar .statusbar { background: #0c0c0c; border-top: 1px solid #2b2b2b; }
window.smarterterm .statusbar label { font-size: 0.9em; }
window.smarterterm .statusbar .failed { color: #f9c23c; }
window.smarterterm .statusbar button { min-height: 22px; padding: 0 6px; margin: 2px 0; }
window.smarterterm .palette { background: #2c2c2c; border: 1px solid #454545; border-radius: 8px;
  padding: 8px; box-shadow: 0 6px 24px rgba(0, 0, 0, 0.6); }
window.smarterterm .palette list { background: transparent; }
window.smarterterm .searchbar { padding: 4px 6px; }
window.smarterterm .st-sidebar { background: #1a1a1a; border-right: 1px solid #2b2b2b; padding: 6px; }
window.smarterterm .st-sidebar .sidebar-header { padding: 2px 6px; }
window.smarterterm .st-sidebar list { background: transparent; }
window.smarterterm .st-sidebar row { padding: 6px 8px; border-radius: 6px; margin: 1px 0; }
window.smarterterm .st-sidebar row:selected { background: #2d2d2d; }
window.smarterterm .st-sidebar .sidebar-status, window.smarterterm .st-sidebar .sidebar-place { font-size: 0.85em; }
window.smarterterm .st-sidebar .sidebar-status.quiet { color: #9a9a9a; }
window.smarterterm .st-sidebar .sidebar-status.busy { color: #6ccb5f; }
window.smarterterm .st-sidebar .sidebar-status.attention { color: #f9c23c; }
window.smarterterm .st-sidebar .sidebar-close { min-height: 20px; min-width: 20px; padding: 0; opacity: 0; }
window.smarterterm .st-sidebar row:hover .sidebar-close, window.smarterterm .st-sidebar row:selected .sidebar-close { opacity: 1; }
window.smarterterm .searchbar button { min-height: 26px; min-width: 26px; padding: 0 4px; }
window.smarterterm .palette row { padding: 6px 8px; border-radius: 4px; }
";

/// What a new settings file starts as: valid, and showing the shape of the things most often changed.
const SETTINGS_TEMPLATE: &str = r#"// smarterterm settings. The format is Windows Terminal's settings.json.
// Changes apply as soon as the file is saved.
{
    // The profile new tabs use: a profile's name or guid. Without it, your login shell.
    // "defaultProfile": "Bash",

    "profiles": {
        // Applied to every profile.
        "defaults": {
            // "font": { "face": "Monospace", "size": 11 },
            // "colorScheme": "Campbell",
            // "cursorShape": "bar",
            // "historySize": 9001
        },
        // Profiles for the shells found on this machine, and for the hosts named in
        // ~/.ssh/config ("SSH - host"), are added automatically.
        // An entry with the same name adjusts one; "hidden": true removes it from the menu.
        "list": [
            // { "name": "Build box", "commandline": "ssh build", "startingDirectory": "~/src" }
        ]
    },

    // Your own colour schemes, next to the built-in ones.
    "schemes": [],

    // Keys: { "keys": "ctrl+shift+e", "id": "Terminal.DuplicatePaneDown" }; "id": null frees a key.
    "keybindings": []
}
"#;

/// What a profile runs. `cwd` is where the pane it is opened from currently is; without one the
/// profile's own starting directory applies.
pub(crate) fn command_for(profile: &Profile, cwd: Option<PathBuf>) -> Command {
    command_in(profile, cwd, None)
}

/// As [`command_for`], and for a profile that is an SSH host, in `remote_dir` on that host
/// when a folder there can be asked for.
fn command_in(profile: &Profile, cwd: Option<PathBuf>, remote_dir: Option<&std::path::Path>) -> Command {
    let (program, args) = profile.command().unwrap_or_else(|| {
        (std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into()), Vec::new())
    });
    // A host of the SSH configuration: its panes share one connection.
    let args = match &profile.ssh {
        Some(host) => crate::ssh::arguments(host, remote_dir),
        None => args,
    };
    let mut command = Command::new(program).args(args);
    command.cwd = cwd.or_else(|| profile.starting_directory.clone());
    if profile.shell_integration {
        command = crate::shell_integration::apply(command);
    }
    with_control_socket(command)
}

/// Tell the program where this smarterterm's control socket is, so `stctl` and agents started
/// in the pane talk to the right one.
pub(crate) fn with_control_socket(mut command: Command) -> Command {
    if let Some(socket) = crate::control::socket() {
        command.env.push((st_proto::SOCKET_ENV.into(), socket.to_string_lossy().into_owned()));
    }
    command
}

fn adjust_colors(setting: st_settings::AdjustColors) -> st_gtk::AdjustColors {
    match setting {
        st_settings::AdjustColors::Never => st_gtk::AdjustColors::Never,
        st_settings::AdjustColors::Indexed => st_gtk::AdjustColors::Indexed,
        st_settings::AdjustColors::Always => st_gtk::AdjustColors::Always,
    }
}

/// How a profile's terminals look: its font, colour scheme, history size and cursor.
pub(crate) fn options_for(settings: &Settings, profile: &Profile) -> TerminalOptions {
    let rgb = |c: st_settings::Color| Rgb(c.0, c.1, c.2);
    // Windows Terminal's six cursor shapes, each drawn as it draws it; `true`: it blinks.
    let cursor_of = |shape: st_settings::CursorShape| match shape {
        st_settings::CursorShape::Bar => (CursorShape::Bar, true),
        st_settings::CursorShape::Underscore => (CursorShape::Underline, true),
        st_settings::CursorShape::DoubleUnderscore => (CursorShape::DoubleUnderline, true),
        st_settings::CursorShape::Vintage => (CursorShape::Vintage(profile.cursor_height), true),
        st_settings::CursorShape::FilledBox => (CursorShape::Block, true),
        st_settings::CursorShape::EmptyBox => (CursorShape::EmptyBox, true),
    };
    // A scheme's colours, with those a profile gives of its own before them.
    let colours = |scheme: &str, foreground: Option<st_settings::Color>, background: Option<st_settings::Color>, cursor: Option<st_settings::Color>| {
        let scheme = settings.scheme(scheme);
        Some(Palette {
            foreground: rgb(foreground.unwrap_or(scheme.foreground)),
            background: rgb(background.unwrap_or(scheme.background)),
            cursor: rgb(cursor.unwrap_or(scheme.cursor)),
            ansi: scheme.ansi.map(rgb),
        })
    };
    let picture = |picture: &st_settings::BackgroundImage| st_gtk::Background {
        path: picture.path.clone(),
        opacity: picture.opacity as f32,
        fit: match picture.stretch {
            st_settings::StretchMode::None => st_gtk::Fit::Centre,
            st_settings::StretchMode::Fill => st_gtk::Fit::Stretch,
            st_settings::StretchMode::Uniform => st_gtk::Fit::Contain,
            st_settings::StretchMode::UniformToFill => st_gtk::Fit::Cover,
        },
        align: (picture.alignment.x, picture.alignment.y),
    };
    // The emulator's options with these colours and this cursor; the rest is the profile's.
    let emulator = |palette: Option<Palette>, cursor: st_settings::CursorShape| EmulatorOptions {
        palette,
        scrollback: profile.history_size,
        cursor: cursor_of(cursor),
        intense_bold: profile.intense_text_style.bold,
        intense_bright: profile.intense_text_style.bright,
        answerback: profile.answerback.clone(),
        detect_urls: settings.interaction.detect_urls,
        adjust_colors: adjust_colors(profile.adjust_colors),
    };
    TerminalOptions {
        profile: profile.name.clone(),
        font: profile.font.description(),
        emulator: emulator(
            colours(&profile.color_scheme, profile.foreground, profile.background, profile.cursor_color),
            profile.cursor_shape,
        ),
        // What is not said for a pane without the keyboard is as it is with it.
        unfocused: profile.unfocused.as_ref().map(|unfocused| st_gtk::Unfocused {
            emulator: emulator(
                colours(
                    unfocused.color_scheme.as_deref().unwrap_or(&profile.color_scheme),
                    unfocused.foreground.or(profile.foreground),
                    unfocused.background.or(profile.background),
                    unfocused.cursor_color.or(profile.cursor_color),
                ),
                unfocused.cursor_shape.unwrap_or(profile.cursor_shape),
            ),
            background: unfocused.background_image.as_ref().or(profile.background_image.as_ref()).map(picture),
            opacity: f32::from(unfocused.opacity.unwrap_or(profile.opacity)) / 100.0,
        }),
        opacity: f32::from(profile.opacity) / 100.0,
        keep_open: match profile.close_on_exit {
            st_settings::CloseOnExit::Automatic => KeepOpen::OnFailure,
            st_settings::CloseOnExit::Always => KeepOpen::Never,
            st_settings::CloseOnExit::Never => KeepOpen::Always,
        },
        mark_failed_commands: profile.mark_failed_commands,
        retro: profile.retro_effect,
        behaviour: st_gtk::Behaviour {
            copy_on_select: settings.interaction.copy_on_select,
            word_delimiters: settings.interaction.word_delimiters.clone(),
            trim_paste: settings.interaction.trim_paste,
            warn_multi_line_paste: settings.interaction.warn_multi_line_paste,
            warn_large_paste: settings.interaction.warn_large_paste,
            rows_to_scroll: settings.interaction.rows_to_scroll,
            focus_follows_mouse: settings.interaction.focus_follows_mouse,
            snap_on_input: profile.snap_on_input,
            bell_sound: profile.bell_style.audible,
            bell_flash: profile.bell_style.window,
            bell_tells: profile.bell_style.taskbar,
            drop_delimiter: profile.drag_drop_delimiter.clone(),
            reposition_cursor: profile.reposition_cursor,
        },
        scrollbar: profile.scrollbar,
        scrollbar_marks: profile.marks_on_scrollbar,
        copy_html: settings.copy_formatting.html,
        copy_rtf: settings.copy_formatting.rtf,
        font_features: profile.font.feature_settings(),
        background: profile.background_image.as_ref().map(picture),
        padding: st_gtk::Padding {
            left: profile.padding.left as f32,
            top: profile.padding.top as f32,
            right: profile.padding.right as f32,
            bottom: profile.padding.bottom as f32,
        },
        id_env: Vec::new(),
    }
}

/// What to show for a pane in its tab: the title its program set, else where it is.
fn title_for(pane: &TerminalView) -> String {
    let named = panes::root_of(pane).and_then(|root| TAB_NAMES.with_borrow(|names| names.get(&tab_id(&root)).cloned()));
    if let Some(name) = named {
        return name;
    }
    // tabTitle and suppressApplicationTitle of the pane's profile.
    let settings = current_settings();
    let profile = pane.profile();
    let profile = settings.profiles.iter().chain(&settings.hidden_profiles).find(|candidate| candidate.name == profile);
    let suppressed = profile.is_some_and(|profile| profile.suppress_application_title);
    let title = pane.title();
    if !title.is_empty() && !suppressed {
        return title;
    }
    let given = panes::root_of(pane).and_then(|root| GIVEN_TITLES.with_borrow(|titles| titles.get(&tab_id(&root)).cloned()));
    if let Some(given) = given {
        return given;
    }
    if let Some(title) = profile.and_then(|profile| profile.tab_title.clone()) {
        return title;
    }
    if let Some(profile) = profile.filter(|_| suppressed) {
        return profile.name.clone();
    }
    pane.shown_directory()
        .and_then(|dir| dir.file_name().map(|name| name.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "Terminal".into())
}

/// Show `pane`'s title on its tab, and on the window if that tab is the selected one.
/// Give a tab a name that stays, or with `None` return it to automatic titles.
pub(crate) fn name_tab(tabs: &adw::TabView, root: &adw::Bin, name: Option<&str>) {
    let tab = tab_id(root);
    TAB_NAMES.with_borrow_mut(|names| match name {
        Some(name) => names.insert(tab, name.to_string()),
        None => names.remove(&tab),
    });
    if let Some(page) = page_of(tabs, root) {
        if let Some(name) = name {
            page.set_title(name);
        }
        refresh_sidebar(tabs);
    }
}

fn show_title(tabs: &adw::TabView, pane: &TerminalView) {
    let Some(page) = panes::root_of(pane).and_then(|root| page_of(tabs, &root)) else { return };
    let title = title_for(pane);
    page.set_title(&title);
    refresh_sidebar(tabs);
    if tabs.selected_page().as_ref() == Some(&page)
        && let Some(window) = tabs.root().and_downcast::<gtk::Window>()
    {
        window.set_title(Some(&window_title_for(&title)));
    }
}

/// What the window is titled when its tab shows `title`: that, unless
/// `showTerminalTitleInTitlebar` is off.
fn window_title_for(title: &str) -> String {
    if current_settings().interaction.terminal_title_in_titlebar { title.to_string() } else { "smarterterm".to_string() }
}

/// Start `command` in a new terminal wired to this window's tabs.
pub(crate) fn new_terminal(tabs: &adw::TabView, command: &Command, options: &TerminalOptions) -> Option<TerminalView> {
    // With sessions kept running the program goes under a session host; otherwise on a PTY of ours.
    let say = |text: &str| {
        // Said in the window as well: stderr is rarely seen.
        eprintln!("smarterterm: {text}");
        if let Some(toasts) = tabs.ancestor(adw::ToastOverlay::static_type()).and_downcast::<adw::ToastOverlay>() {
            toast(&toasts, text, 15);
        }
    };
    let plain = || TerminalView::spawn(command, options).map_err(|err| format!("{err:#}"));
    let started = if current_settings().keep_running {
        // A pane that cannot be hosted (no `sthost`, no runtime directory) is still a pane.
        crate::hosted::start(command, options).or_else(|err| {
            say(&format!("this pane will not outlive the window: {err}"));
            plain()
        })
    } else {
        plain()
    };
    let pane = match started {
        Ok(pane) => pane,
        Err(err) => {
            say(&err);
            return None;
        }
    };
    wire_terminal(tabs, &pane);
    Some(pane)
}

/// Connect a terminal to the window it is in: titles, focus, the menu, notifications, what
/// happens when its program ends. For any terminal that becomes a pane, whatever it shows.
pub(crate) fn wire_terminal(tabs: &adw::TabView, pane: &TerminalView) {
    // `tmux -CC` typed in the pane, here or over ssh: its session opens as tabs.
    pane.connect_control_mode(glib::clone!(
        #[weak]
        tabs,
        #[weak]
        pane,
        move |event| crate::tmux::control_event(&tabs, &pane, event)
    ));
    pane.set_control_mode_detection(current_settings().tmux_control_mode);
    // A tab shows the title of the pane that has the focus.
    pane.connect_title_changed(glib::clone!(
        #[weak]
        tabs,
        #[weak]
        pane,
        move |_| {
            let alone = panes::root_of(&pane).is_some_and(|root| panes::terminals(&root).len() == 1);
            if alone || pane.has_focus() {
                show_title(&tabs, &pane);
            }
        }
    ));
    pane.connect_paste_warning(glib::clone!(
        #[weak]
        pane,
        move |text, warning| confirm_paste(&pane, text, warning)
    ));
    // Broadcast input: what is typed here is typed in the tab's other panes too.
    pane.connect_typed(glib::clone!(
        #[weak]
        pane,
        move |input| {
            let Some(root) = panes::root_of(&pane).filter(is_broadcasting) else { return };
            for other in panes::terminals(&root).iter().filter(|other| **other != pane) {
                other.type_input(input);
            }
        }
    ));
    pane.connect_focused(glib::clone!(
        #[weak]
        tabs,
        #[weak]
        pane,
        move || {
            if let Some(root) = panes::root_of(&pane) {
                for other in panes::terminals(&root) {
                    other.remove_css_class(ACTIVE);
                }
            }
            pane.add_css_class(ACTIVE);
            show_title(&tabs, &pane);
            refresh_status(&tabs);
        }
    ));
    pane.connect_exited(glib::clone!(
        #[weak]
        tabs,
        #[weak]
        pane,
        move |code| {
            // The connection behind a tmux session on a host, out of view: tmux reports it.
            if crate::tmux::host_gateway_exited(&pane, code) {
                return;
            }
            crate::control::emit("connection_state", pane_event(&tabs, &pane, json!({ "state": "closed" })));
            // A program that failed leaves its pane up with the exit code, if the profile says
            // so (`closeOnExit`), so that what it printed last can still be read.
            if pane.stays_open_after(code) {
                pane.show_ended(code);
            } else {
                close_pane(&tabs, &pane);
            }
        }
    ));
    // A notification or the bell: said in the window if this tab is being looked at, on the
    // desktop otherwise, and the tab is marked until it is next selected.
    pane.connect_attention(glib::clone!(
        #[weak]
        tabs,
        #[weak]
        pane,
        move |notification| attention(&tabs, &pane, notification)
    ));
    // A program reporting its own state (OSC 7501): the sidebar shows it, and a tab that is not
    // being looked at is marked when its program stops to wait or finishes.
    pane.connect_status_changed(glib::clone!(
        #[weak]
        tabs,
        #[weak]
        pane,
        move || {
            let page = panes::root_of(&pane).and_then(|root| page_of(&tabs, &root));
            let looked_at = tabs.root().and_downcast::<gtk::Window>().is_some_and(|window| window.is_active())
                && tabs.selected_page() == page;
            let working = pane.program_status().is_some_and(|status| status.state == ProgramState::Working);
            if looked_at {
                pane.acknowledge_status();
            } else if !working && let Some(page) = &page {
                page.set_needs_attention(true);
            }
            refresh_sidebar(&tabs);
        }
    ));
    pane.connect_dismissed(glib::clone!(
        #[weak]
        tabs,
        #[weak]
        pane,
        move || close_pane(&tabs, &pane)
    ));
    // Typing into a read-only pane is turned away; the window says why, now and then.
    pane.connect_refused(glib::clone!(
        #[weak]
        tabs,
        move || {
            let recently = REFUSAL_SHOWN.get().is_some_and(|shown| shown.elapsed() < std::time::Duration::from_secs(4));
            if !recently && let Some(toasts) = tabs.ancestor(adw::ToastOverlay::static_type()).and_downcast::<adw::ToastOverlay>() {
                REFUSAL_SHOWN.set(Some(std::time::Instant::now()));
                toast(&toasts, "This pane is read-only: \u{201c}Read-only\u{201d} in the command palette lets you type in it again", 4);
            }
        }
    ));
    pane.connect_opacity_changed(glib::clone!(
        #[weak]
        tabs,
        move || refresh_see_through(&tabs)
    ));
    pane.connect_context_menu(glib::clone!(
        #[weak]
        pane,
        move |x, y| show_context_menu(&pane, x, y)
    ));
    // Shell-integration marks go out as events: this is how tools learn that a command failed.
    pane.connect_shell_mark(glib::clone!(
        #[weak]
        tabs,
        #[weak]
        pane,
        move |mark| {
            let sequence = format!("osc:133;{mark}");
            crate::control::emit("vt_sequence", pane_event(&tabs, &pane, json!({ "sequence": sequence })));
            refresh_status(&tabs);
        }
    ));
}

fn attention(tabs: &adw::TabView, pane: &TerminalView, notification: Option<(&str, &str)>) {
    let page = panes::root_of(pane).and_then(|root| page_of(tabs, &root));
    let window = tabs.root().and_downcast::<gtk::Window>();
    let looked_at = window.as_ref().is_some_and(|window| window.is_active()) && tabs.selected_page() == page;
    if !looked_at && let Some(page) = &page {
        page.set_needs_attention(true);
    }
    let Some((title, body)) = notification else { return };
    let title = if title.is_empty() { page.as_ref().map(|page| page.title().to_string()).unwrap_or_default() } else { title.to_string() };
    // The desktop is told only when the window itself is in the background: a toast in a
    // window that is being used cannot be missed, a desktop notification can (it needs the
    // application to be installed with a desktop file to be shown at all).
    let window_active = window.as_ref().is_some_and(|window| window.is_active());
    let application = window.as_ref().and_then(|window| window.application());
    match application.filter(|app| !window_active && app.dbus_connection().is_some()) {
        Some(app) => {
            let message = gio::Notification::new(&title);
            message.set_body(Some(body));
            app.send_notification(None, &message);
        }
        // The window is in use, or there is no desktop to tell: say it in the window.
        None => {
            let text = if title.is_empty() { body.to_string() } else { format!("{title}: {body}") };
            if let Some(toasts) = tabs.ancestor(adw::ToastOverlay::static_type()).and_downcast::<adw::ToastOverlay>() {
                toast(&toasts, &text, 8);
            }
        }
    }
}

/// The menu of the secondary mouse button, at that position in a pane. Its entries are actions
/// of the window (`win.run`, see [`open`]), carried out on the pane that was clicked.
fn show_context_menu(pane: &TerminalView, x: f64, y: f64) {
    let section = |actions: &[Action]| {
        let menu = gio::Menu::new();
        for action in actions {
            let item = gio::MenuItem::new(Some(&action.title(&[])), None);
            item.set_action_and_target_value(Some("win.run"), Some(&action.id().to_variant()));
            menu.append_item(&item);
        }
        menu
    };
    let menu = gio::Menu::new();
    let selecting = section(&[Action::Copy, Action::Paste, Action::SelectAll]);
    // Over a command that printed something (known from the shell's marks): its output.
    if pane.has_output_at(x, y) {
        let item = gio::MenuItem::new(Some("Select this command's output"), None);
        item.set_action_and_target_value(Some("win.select-output"), Some(&(x, y).to_variant()));
        selecting.append_item(&item);
    }
    menu.append_section(None, &selecting);
    menu.append_section(None, &section(&[Action::SplitPane(Side::Right), Action::SplitPane(Side::Down), Action::RenameTab, Action::ClosePane]));
    menu.append_section(None, &section(&[Action::OpenAgentPane, Action::TriggerAutofix, Action::CommandPalette]));

    let popover = gtk::PopoverMenu::from_model(Some(&menu));
    popover.set_parent(pane);
    popover.set_has_arrow(false);
    popover.set_halign(gtk::Align::Start);
    popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    // The popover belongs to this one click. It is taken off the pane once it has closed and
    // the chosen entry has run, and the keyboard goes back to the pane.
    popover.connect_closed(glib::clone!(
        #[weak]
        pane,
        move |popover| {
            let popover = popover.clone();
            glib::idle_add_local_once(move || {
                popover.unparent();
                if pane.is_visible() && pane.root().is_some() {
                    pane.grab_focus();
                }
            });
        }
    ));
    popover.popup();
}

/// How much of the pane goes with a task: what the agent pane is given about a failed command.
const TASK_CONTEXT_LINES: usize = 30;
const TASK_CONTEXT_CHARS: usize = 4000;

/// Hand `task` to the agent's own program in a new tab behind the current one, started in the
/// folder the active pane is in. What that pane shows goes along as context (its last lines,
/// with what looks like a secret hidden), unless `taskContextEnabled` is off.
fn delegate(ctx: &Ctx, task: &str) {
    let settings = current_settings();
    let pane = active_pane(&ctx.tabs);
    let cwd = pane.as_ref().and_then(|pane| pane.working_directory()).filter(|dir| dir.is_dir());
    let context = pane.as_ref().map(|pane| st_settings::TaskContext {
        folder: cwd.as_ref().map(|dir| dir.display().to_string()),
        exit_code: pane.last_command_exit_code(),
        text: crate::control::tail_for_agent(pane, TASK_CONTEXT_LINES, TASK_CONTEXT_CHARS).0,
    });
    let started = settings.agent.delegate(&st_settings::Machine::detect(), task, context.as_ref()).and_then(|delegation| {
        let mut command = Command::new(delegation.program.as_str()).args(delegation.args.iter().cloned());
        command.cwd = cwd.clone();
        // The tab is named by the task until the agent's program sets a title of its own.
        let short: String = task.trim().chars().take(40).collect();
        let options = options_for(&settings, settings.default_profile());
        open_tab(&ctx.tabs, &command, &options, Some(&format!("? {short}")), true)
            .map(|pane| {
                if let Some(root) = panes::root_of(&pane) {
                    TASK_TABS.with_borrow_mut(|tabs| tabs.insert(tab_id(&root)));
                }
                delegation.name.clone()
            })
            .ok_or_else(|| format!("`{}` could not be started", delegation.program))
    });
    crate::control::emit("user_action", json!({ "action": "delegate", "applied": started.is_ok(), "window_id": window_id(&ctx.tabs).to_string() }));
    match started {
        Ok(agent) => toast(&ctx.toasts, &format!("{agent} has the task, in a new tab"), 5),
        Err(message) => toast(&ctx.toasts, &message, 10),
    }
}

/// A program's report of its state as the sidebar words it.
fn status_line(status: &ProgramStatus) -> (String, Tone) {
    let (text, tone) = match (status.state, status.kind.as_deref()) {
        (ProgramState::Working, _) => ("Working".to_string(), Tone::Busy),
        (ProgramState::Blocked, Some("question") | None) => ("Waiting for input".to_string(), Tone::Attention),
        (ProgramState::Blocked, Some(kind)) => (format!("Waiting: {kind}"), Tone::Attention),
        (ProgramState::Done, _) => ("Completed".to_string(), Tone::Quiet),
        (ProgramState::Error, _) => ("Failed".to_string(), Tone::Attention),
    };
    match &status.message {
        Some(message) => (format!("{text}: {message}"), tone),
        None => (text, tone),
    }
}

/// How often the sidebar looks for background sessions while it shows.
const BACKGROUND_EVERY: std::time::Duration = std::time::Duration::from_secs(3);

/// Sessions under a session host that nobody is attached to and whose program still runs.
fn background_sessions() -> Vec<sidebar::BackgroundSession> {
    let mut sessions: Vec<_> = st_session::list()
        .unwrap_or_default()
        .into_iter()
        .filter(|session| !session.attached && session.exit_code.is_none())
        .map(|session| sidebar::BackgroundSession {
            title: if session.title.is_empty() { session.command.clone() } else { session.title.clone() },
            cwd: session.working_directory.as_deref().and_then(path_of_file_url),
            id: session.id,
        })
        .collect();
    sessions.sort_by(|a, b| a.title.cmp(&b.title).then_with(|| a.id.cmp(&b.id)));
    // Tabs kept running inside this process come first, oldest first.
    let mut all: Vec<sidebar::BackgroundSession> =
        crate::kept::list().into_iter().map(|(id, title, cwd)| sidebar::BackgroundSession { id: format!("kept:{id}"), title, cwd }).collect();
    all.extend(sessions);
    all
}

/// The path of a `file://host/path` URL as a shell reports its directory (OSC 7).
fn path_of_file_url(url: &str) -> Option<std::path::PathBuf> {
    let rest = url.strip_prefix("file://")?;
    let path = &rest[rest.find('/')?..];
    // Percent-escapes, as in a directory name with a space.
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(byte) = path.get(i + 1..i + 3).and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    use std::os::unix::ffi::OsStringExt;
    Some(std::path::PathBuf::from(std::ffi::OsString::from_vec(out)))
}

thread_local! {
    /// The user has agreed that the last window closes and the tabs kept running end with it.
    static CLOSING_ANYWAY: Cell<bool> = const { Cell::new(false) };
}

/// The last window is closing while tabs are kept running in the background: they would end
/// with it. Ask.
fn confirm_closing_kept(window: &gtk::Window, count: usize) {
    let ask = adw::AlertDialog::builder()
        .heading("Close the last window?")
        .body(if count == 1 {
            "A tab is kept running in the background. Its programs end when smarterterm's last window closes.".to_string()
        } else {
            format!("{count} tabs are kept running in the background. Their programs end when smarterterm's last window closes.")
        })
        .close_response("keep")
        .default_response("keep")
        .build();
    ask.add_responses(&[("keep", "Keep the Window"), ("close", "Close and End Them")]);
    ask.set_response_appearance("close", adw::ResponseAppearance::Destructive);
    ask.connect_response(
        None,
        glib::clone!(
            #[weak]
            window,
            move |_, response| {
                if response == "close" {
                    CLOSING_ANYWAY.set(true);
                    window.close();
                    CLOSING_ANYWAY.set(false);
                }
            }
        ),
    );
    ask.present(Some(window));
}

/// Ask before closing a window that has `count` tabs (`warning.confirmCloseAllTabs`).
fn confirm_closing_tabs(window: &gtk::Window, count: usize) {
    let ask = adw::AlertDialog::builder()
        .heading("Close all tabs?")
        .body(format!("This window has {count} tabs. Their programs end when it closes."))
        .close_response("keep")
        .default_response("close")
        .build();
    ask.add_responses(&[("keep", "Cancel"), ("close", "Close All")]);
    ask.set_response_appearance("close", adw::ResponseAppearance::Destructive);
    ask.connect_response(
        None,
        glib::clone!(
            #[weak]
            window,
            move |_, response| {
                if response == "close" {
                    CLOSING_ANYWAY.set(true);
                    window.close();
                    CLOSING_ANYWAY.set(false);
                }
            }
        ),
    );
    ask.present(Some(window));
}

/// Ask before sending a paste of several lines to a program that would run them one by one,
/// or a very long one (`warning.multiLinePaste`, `warning.largePaste`).
fn confirm_paste(pane: &TerminalView, text: String, warning: st_gtk::PasteWarning) {
    let lines = text.trim_end_matches(['\n', '\r']).lines().count();
    let body = match (warning.lines, warning.large) {
        (true, true) => format!("The text has {lines} lines and {} characters. The program here may run each line as it comes.", text.chars().count()),
        (true, false) => format!("The text has {lines} lines. The program here may run each line as it comes."),
        _ => format!("The text has {} characters.", text.chars().count()),
    };
    let ask = adw::AlertDialog::builder()
        .heading(if warning.lines { "Paste several lines?" } else { "Paste a lot of text?" })
        .body(body)
        .close_response("cancel")
        .default_response("paste")
        .build();
    ask.add_responses(&[("cancel", "Cancel"), ("paste", "Paste")]);
    ask.set_response_appearance("paste", adw::ResponseAppearance::Suggested);
    ask.connect_response(
        None,
        glib::clone!(
            #[weak]
            pane,
            move |_, response| {
                if response == "paste" {
                    pane.paste_text(&text);
                }
                pane.grab_focus();
            }
        ),
    );
    ask.present(Some(pane));
}

/// The pane of a tab that last had the keyboard.
fn active_pane_of(page: &adw::TabPage) -> Option<TerminalView> {
    let terminals = panes::terminals(&pane_root(page)?);
    terminals.iter().find(|pane| pane.has_css_class(ACTIVE)).cloned().or_else(|| terminals.first().cloned())
}

/// Mark the tab `page` to keep running in the background, or unmark it; its tab shows which.
fn toggle_keep_running(tabs: &adw::TabView, page: &adw::TabPage) {
    let Some(root) = pane_root(page) else { return };
    let on = crate::kept::toggle(tab_id(&root));
    show_kept(page, on);
    if let Some(toasts) = tabs.ancestor(adw::ToastOverlay::static_type()).and_downcast::<adw::ToastOverlay>() {
        let text = if on {
            "This tab keeps running in the background when it or the window is closed"
        } else {
            "This tab no longer keeps running when closed"
        };
        toast(&toasts, text, 4);
    }
}

fn show_kept(page: &adw::TabPage, on: bool) {
    page.set_indicator_icon(on.then(|| gio::ThemedIcon::new("media-playlist-repeat-symbolic")).as_ref());
    page.set_indicator_tooltip(if on { "Keeps running in the background when closed" } else { "" });
}

/// Show a tab that was put aside in `tabs` again, its programs as they are now.
fn restore_kept(tabs: &adw::TabView, id: u32) {
    let Some(kept) = crate::kept::take(id) else { return };
    let page = tabs.append(&kept.content);
    page.set_title(&kept.title);
    show_kept(&page, crate::kept::is_marked(id));
    // Its terminals' callbacks are this window's now (they may have been another's).
    for pane in panes::terminals(&kept.content) {
        if !pane.has_css_class(AGENT_PANE) {
            wire_terminal(tabs, &pane);
        }
    }
    tabs.set_selected_page(&page);
    if let Some(pane) = active_pane_of(&page) {
        panes::focus_later(&pane);
    }
    refresh_background_everywhere();
}

/// End every tab put aside.
fn close_background_tabs() -> usize {
    let all = crate::kept::take_all();
    let count = all.len();
    for kept in all {
        crate::kept::unmark(kept.id);
        for pane in panes::terminals(&kept.content) {
            pane.kill();
        }
    }
    refresh_background_everywhere();
    count
}

/// Bring every window's list of background sessions and tabs up to date, where it shows.
fn refresh_background_everywhere() {
    let contexts: Vec<Rc<Ctx>> = CONTEXTS.with_borrow(|contexts| contexts.iter().filter_map(std::rc::Weak::upgrade).collect());
    if contexts.is_empty() {
        return;
    }
    let sessions = background_sessions();
    for ctx in contexts {
        if ctx.sidebar.is_visible() {
            sidebar::refresh_background(&ctx.sidebar, sessions.iter().map(|s| sidebar::BackgroundSession { id: s.id.clone(), title: s.title.clone(), cwd: s.cwd.clone() }).collect());
        }
    }
}

/// Open the background session `id` in a new tab, with the default profile's look.
fn open_background_session(tabs: &adw::TabView, id: &str) {
    if let Some(kept) = id.strip_prefix("kept:").and_then(|n| n.parse().ok()) {
        return restore_kept(tabs, kept);
    }
    let settings = current_settings();
    let profile = settings.default_profile();
    match crate::hosted::reattach(id, &options_for(&settings, profile)) {
        Some(pane) => {
            wire_terminal(tabs, &pane);
            add_page(tabs, pane.upcast_ref(), &pane, None, false);
        }
        None => {
            if let Some(toasts) = tabs.ancestor(adw::ToastOverlay::static_type()).and_downcast::<adw::ToastOverlay>() {
                toast(&toasts, "That session has ended", 4);
            }
        }
    }
    crate::control::emit("user_action", json!({ "action": "open_background_session", "applied": true, "window_id": window_id(tabs).to_string() }));
    if let Some(side) = tabs.root().and_then(|root| find_named(root.upcast_ref(), "st-sidebar")).and_downcast::<gtk::Box>() {
        sidebar::refresh_background(&side, background_sessions());
    }
}

thread_local! {
    /// The agent's sessions as the helper last listed them: what the sidebar shows, kept to
    /// open one by its id.
    static RECENT: RefCell<Vec<crate::agent::AgentSession>> = const { RefCell::new(Vec::new()) };
    /// The helper is being asked for them.
    static ASKING_RECENT: Cell<bool> = const { Cell::new(false) };
    static RECENT_TURN: Cell<u32> = const { Cell::new(1) };
}

/// The agent's sessions are asked for on every this-many-th look for background sessions.
const RECENT_EVERY: u32 = 4;

/// Ask the agent helper for the agent's sessions, off the main loop, and list the most recent
/// in the sidebar. Without a helper running (the agent pane has not been used in this run)
/// there is nobody to ask, and the section stays away.
pub(crate) fn refresh_recent_sessions(side: &gtk::Box) {
    let Some(query) = crate::agent::master_query() else {
        return sidebar::refresh_sessions(side, Vec::new());
    };
    if ASKING_RECENT.replace(true) {
        return;
    }
    let (sender, receiver) = async_channel::bounded(1);
    std::thread::spawn(move || sender.send_blocking(query.sessions()).ok());
    glib::spawn_future_local(glib::clone!(
        #[weak]
        side,
        async move {
            let listed = receiver.recv().await;
            ASKING_RECENT.set(false);
            let Ok(Ok(mut sessions)) = listed else { return };
            sessions.truncate(sidebar::RECENT_SESSIONS);
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64);
            let rows = sessions
                .iter()
                .map(|session| {
                    let agent = st_settings::KNOWN_AGENTS
                        .iter()
                        .find(|known| known.id == session.provider)
                        .map_or_else(|| session.provider.trim_start_matches("custom:").to_string(), |known| known.name.to_string());
                    // One that is over says when it was last used; one that is open, what it is doing.
                    let over = matches!(session.status.as_str(), "Historical" | "Ended" | "");
                    let state = match session.last_activity_ms.filter(|_| over) {
                        Some(then) => sidebar::ago(then, now),
                        None if over => "earlier".to_string(),
                        None => session.status.to_lowercase(),
                    };
                    sidebar::RecentSession {
                        id: session.id.clone(),
                        title: session.title.clone().unwrap_or_else(|| format!("Session {}", session.id.chars().take(12).collect::<String>())),
                        detail: format!("{agent} · {state}"),
                        cwd: session.cwd.clone(),
                    }
                })
                .collect();
            RECENT.replace(sessions);
            sidebar::refresh_sessions(&side, rows);
        }
    ));
}

/// Go to one of the agent's sessions listed in the sidebar: the helper shows the tab it is
/// in, or opens it again in a new tab of this window, as its own list of sessions does.
pub(crate) fn open_recent_session(tabs: &adw::TabView, id: &str) {
    let Some(session) = RECENT.with_borrow(|sessions| sessions.iter().find(|session| session.id == id).cloned()) else { return };
    let Some(query) = crate::agent::master_query() else { return };
    let window = window_id(tabs);
    let (sender, receiver) = async_channel::bounded(1);
    std::thread::spawn(move || sender.send_blocking(query.activate(&session, window)).ok());
    glib::spawn_future_local(glib::clone!(
        #[weak]
        tabs,
        async move {
            if let Ok(Err(message)) = receiver.recv().await
                && let Some(toasts) = tabs.ancestor(adw::ToastOverlay::static_type()).and_downcast::<adw::ToastOverlay>()
            {
                toast(&toasts, &format!("The session could not be opened: {message}"), 10);
            }
        }
    ));
}

/// The colour that marks a tab: the one chosen for it, else its profile's `tabColor` (the
/// profile of its first pane).
pub(crate) fn tab_color(page: &adw::TabPage, settings: &Settings) -> Option<st_settings::Color> {
    let root = pane_root(page)?;
    if let Some(chosen) = TAB_COLORS.with_borrow(|colors| colors.get(&tab_id(&root)).copied()) {
        return Some(chosen);
    }
    let pane = panes::terminals(&root).into_iter().next()?;
    let profile = pane.profile();
    settings.profiles.iter().chain(&settings.hidden_profiles).find(|candidate| candidate.name == profile)?.tab_color
}

/// Show a tab's colour as a dot beside its title, or no dot for a tab without one.
fn show_tab_color(page: &adw::TabPage, settings: &Settings) {
    page.set_icon(tab_color(page, settings).map(color_dot).as_ref());
}

/// Give a tab a colour of its own, or with `None` return it to its profile's.
pub(crate) fn set_tab_color(tabs: &adw::TabView, page: &adw::TabPage, color: Option<st_settings::Color>) {
    let Some(root) = pane_root(page) else { return };
    let tab = tab_id(&root);
    TAB_COLORS.with_borrow_mut(|colors| match color {
        Some(color) => colors.insert(tab, color),
        None => colors.remove(&tab),
    });
    let settings = current_settings();
    show_tab_color(page, &settings);
    refresh_sidebar(tabs);
    let shown = tab_color(page, &settings).map(|color| color.hex()).unwrap_or_default();
    crate::control::emit("tab_color_changed", json!({ "tab_id": tab.to_string(), "window_id": window_id(tabs).to_string(), "color": shown }));
}

/// The colours offered for a tab, with what each is called.
const TAB_SWATCHES: [(&str, &str); 12] = [
    ("Red", "#e5484d"),
    ("Orange", "#f76b15"),
    ("Amber", "#ffc53d"),
    ("Green", "#46a758"),
    ("Teal", "#12a594"),
    ("Cyan", "#00a2c7"),
    ("Blue", "#3e63dd"),
    ("Violet", "#6e56cf"),
    ("Purple", "#8e4ec6"),
    ("Pink", "#d6409f"),
    ("Brown", "#ad7f58"),
    ("Grey", "#8b8d98"),
];

/// Ask for a colour for a tab (the selected one unless another is given): one of a few on
/// offer, or any, written as `#RRGGBB`.
fn choose_tab_color(ctx: &Ctx, page: Option<adw::TabPage>) {
    let Some(page) = page.or_else(|| ctx.tabs.selected_page()) else { return };
    let Some(root) = pane_root(&page) else { return };
    let current = TAB_COLORS.with_borrow(|colors| colors.get(&tab_id(&root)).map(st_settings::Color::hex)).unwrap_or_default();
    let entry = gtk::Entry::builder().text(current.as_str()).placeholder_text("#RRGGBB").activates_default(true).build();
    let swatches = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .min_children_per_line(6)
        .max_children_per_line(6)
        .homogeneous(true)
        .build();
    let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
    content.append(&swatches);
    content.append(&entry);
    let dialog = adw::AlertDialog::builder()
        .heading("Tab colour")
        .body("A dot of this colour marks the tab, in the tab row and the sidebar.")
        .extra_child(&content)
        .default_response("set")
        .close_response("cancel")
        .build();
    dialog.add_responses(&[("cancel", "Cancel"), ("none", "The Profile\u{2019}s Own"), ("set", "Set")]);
    dialog.set_response_appearance("set", adw::ResponseAppearance::Suggested);
    for (name, hex) in TAB_SWATCHES {
        let Some(color) = st_settings::Color::parse(hex) else { continue };
        let button = gtk::Button::builder().child(&gtk::Image::builder().gicon(&color_dot(color)).pixel_size(24).build()).tooltip_text(name).css_classes(["flat"]).build();
        button.update_property(&[gtk::accessible::Property::Label(name)]);
        button.connect_clicked(glib::clone!(
            #[weak(rename_to = tabs)]
            ctx.tabs,
            #[weak]
            page,
            #[weak]
            dialog,
            move |_| {
                set_tab_color(&tabs, &page, Some(color));
                dialog.close();
            }
        ));
        swatches.insert(&button, -1);
    }
    dialog.connect_response(None, glib::clone!(
        #[weak(rename_to = tabs)]
        ctx.tabs,
        #[weak(rename_to = toasts)]
        ctx.toasts,
        #[weak]
        page,
        #[weak]
        entry,
        move |_, response| {
            let text = entry.text().trim().to_string();
            match (response, st_settings::Color::parse(&text)) {
                ("set", Some(color)) => set_tab_color(&tabs, &page, Some(color)),
                ("set", None) if !text.is_empty() => {
                    toast(&toasts, &format!("\u{201c}{text}\u{201d} is not a colour like #RRGGBB"), 6);
                }
                ("set" | "none", _) => set_tab_color(&tabs, &page, None),
                _ => {}
            }
            if let Some(pane) = active_pane(&tabs) {
                panes::focus_later(&pane);
            }
        }
    ));
    dialog.present(ctx.window.upgrade().as_ref());
    entry.grab_focus();
}

/// A filled circle of a colour, as an icon.
pub(crate) fn color_dot(color: st_settings::Color) -> gio::Icon {
    const SIZE: usize = 32;
    let mut pixels = vec![0u8; SIZE * SIZE * 4];
    let (centre, radius) = ((SIZE as f32 - 1.0) / 2.0, SIZE as f32 / 2.0 - 3.0);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let distance = ((x as f32 - centre).powi(2) + (y as f32 - centre).powi(2)).sqrt();
            // One pixel of soft edge.
            let cover = (radius + 0.5 - distance).clamp(0.0, 1.0);
            let at = (y * SIZE + x) * 4;
            pixels[at..at + 4].copy_from_slice(&[color.0, color.1, color.2, (cover * 255.0) as u8]);
        }
    }
    let texture = gdk::MemoryTexture::new(SIZE as i32, SIZE as i32, gdk::MemoryFormat::R8g8b8a8, &glib::Bytes::from_owned(pixels), SIZE * 4);
    gio::BytesIcon::new(&texture.save_to_png_bytes()).upcast()
}

/// The sidebar of the window `tabs` belongs to.
pub(crate) fn sidebar_of(tabs: &adw::TabView) -> Option<gtk::Box> {
    find_named(tabs.root()?.upcast_ref(), "st-sidebar").and_downcast()
}

thread_local! {
    /// The commands last offered as suggestions: [`Action::SendInput`] from [`SUGGESTED_FROM`]
    /// up names one by its place here.
    static SUGGESTED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Where the places of suggested commands start among the texts `Action::SendInput` can
/// name; below it are the places of the settings' own texts.
const SUGGESTED_FROM: u16 = 0x8000;
/// How many commands the suggestions go back.
const MOST_SUGGESTIONS: usize = 50;

thread_local! {
    /// The tabs in which what is typed in one pane goes to all of them ("broadcast input").
    static BROADCASTING: RefCell<std::collections::HashSet<u32>> = RefCell::new(std::collections::HashSet::new());
}

/// Whether what is typed in a pane of this tab goes to all its panes.
pub(crate) fn is_broadcasting(root: &adw::Bin) -> bool {
    BROADCASTING.with_borrow(|tabs| tabs.contains(&tab_id(root)))
}

thread_local! {
    /// The tabs opened for a task handed to an agent's own program (`?task`).
    static TASK_TABS: RefCell<std::collections::HashSet<u32>> = RefCell::new(std::collections::HashSet::new());
}

/// Whether an agent works in a tab: its agent pane has been opened, it was opened for a task
/// handed to an agent, it runs an agent's profile, or its program reports its state as agents
/// do (OSC 7501). What the sidebar's "Agents" filter keeps.
pub(crate) fn tab_has_agent(page: &adw::TabPage) -> bool {
    let Some(root) = pane_root(page) else { return false };
    if agent_pane(page).is_some() || TASK_TABS.with_borrow(|tabs| tabs.contains(&tab_id(&root))) {
        return true;
    }
    let settings = current_settings();
    panes::terminals(&root).iter().any(|pane| {
        let profile = pane.profile();
        pane.program_status().is_some()
            || settings.profiles.iter().chain(&settings.hidden_profiles).any(|p| p.name == profile && p.source.as_deref() == Some("smarterterm.agents"))
    })
}

/// Mark the pane the tab's agent looks at: with several panes in a tab and its agent pane
/// showing, the pane that last had the keyboard gets the word "Agent" in its corner (the
/// helper reads the tab's active pane). In every other case no pane is marked.
pub(crate) fn mark_agent_panes(tabs: &adw::TabView) {
    for index in 0..tabs.n_pages() {
        let page = tabs.nth_page(index);
        let Some(root) = pane_root(&page) else { continue };
        let terminals = panes::terminals(&root);
        let showing = agent_pane(&page).is_some_and(|pane| pane.is_visible());
        let looked_at = terminals.iter().find(|pane| pane.has_css_class(ACTIVE)).or(terminals.first()).cloned();
        // While typing goes to every pane of the tab, each says so instead.
        let broadcasting = is_broadcasting(&root);
        for pane in &terminals {
            let marked = showing && terminals.len() > 1 && Some(pane) == looked_at.as_ref();
            pane.set_badge(if broadcasting { Some("Broadcast") } else { marked.then_some("Agent") });
        }
    }
}

/// Bring the sidebar's list up to date, if it is showing.
fn refresh_sidebar(tabs: &adw::TabView) {
    mark_agent_panes(tabs);
    let Some(root) = tabs.root() else { return };
    let Some(side) = find_named(root.upcast_ref(), "st-sidebar").and_downcast::<gtk::Box>() else { return };
    if !side.is_visible() {
        return;
    }
    let summaries = (0..tabs.n_pages())
        .map(|index| {
            let page = tabs.nth_page(index);
            let root = pane_root(&page);
            let terminals = root.as_ref().map(panes::terminals).unwrap_or_default();
            let pane = terminals.iter().find(|pane| pane.has_css_class(ACTIVE)).or(terminals.first());
            let fix = root.as_ref().and_then(|root| FIX_STATES.with_borrow(|states| states.get(&tab_id(root)).cloned()));
            let failed = pane.and_then(|pane| pane.last_command_exit_code()).filter(|code| *code != 0);
            let reported = pane.and_then(|pane| pane.program_status());
            // What the agent helper says comes first; then what the program in the pane says
            // of itself; then what the shell reports.
            let (status, tone) = match (fix, failed) {
                (Some(FixState::Detected { summary, .. }), _) => (summary, Tone::Attention),
                (Some(FixState::Pending { .. }), _) => ("The agent is looking at a failure".to_string(), Tone::Busy),
                (Some(FixState::Review), _) => ("The agent has an answer".to_string(), Tone::Attention),
                _ if reported.is_some() => status_line(reported.as_ref().expect("checked")),
                (None, Some(code)) => (format!("Command failed (exit {code})"), Tone::Attention),
                (None, None) if pane.is_some_and(|pane| pane.command_running()) => ("Running".to_string(), Tone::Busy),
                (None, None) => ("Idle".to_string(), Tone::Quiet),
            };
            let agent = tab_has_agent(&page);
            let color = tab_color(&page, &current_settings()).map(color_dot);
            TabSummary { title: page.title().to_string(), status, tone, cwd: pane.and_then(|pane| pane.working_directory()), agent, color, page }
        })
        .collect();
    sidebar::refresh(&side, tabs, summaries);
}

/// Show in the status bar where the selected tab stands with a failed command: what the agent
/// helper reports if it is running, otherwise a warning with the exit code of the active pane's
/// last command if that failed. Nothing when all is well, or when error detection is off.
fn refresh_status(tabs: &adw::TabView) {
    let Some(root) = tabs.root() else { return };
    let Some(bar) = find_named(root.upcast_ref(), "st-statusbar") else { return };
    let (Some(pill), Some(icon), Some(text)) =
        (find_named(&bar, "st-status-pill"), find_named(&bar, "st-status-icon"), find_named(&bar, "st-status-text"))
    else {
        return;
    };
    let settings = current_settings();
    let detection = settings.agent.error_detection;
    let key = settings.key_bindings.chord_for(&Action::TriggerAutofix).map(KeyChord::label).unwrap_or_default();
    let with_key = |what: &str| if key.is_empty() { String::new() } else { format!(" · {key} {what}") };

    let tab = tabs.selected_page().and_then(|page| pane_root(&page)).map(|root| tab_id(&root));
    let fix = tab.and_then(|tab| FIX_STATES.with_borrow(|states| states.get(&tab).cloned()));
    if let Some(label) = find_named(&bar, "st-agent-label").and_downcast::<gtk::Label>() {
        let agent = tab.and_then(|tab| AGENTS.with_borrow(|agents| agents.get(&tab).cloned())).unwrap_or_default();
        let usage = tab.and_then(|tab| USAGE.with_borrow(|all| all.get(&tab).cloned()));
        label.set_label(&match usage {
            Some(usage) if !agent.is_empty() => format!("{agent} · {usage}"),
            _ => agent,
        });
    }
    let failure = active_pane(tabs).and_then(|pane| pane.last_command_exit_code()).filter(|code| *code != 0);
    let shown = match (fix, failure) {
        _ if !detection => None,
        (Some(FixState::Detected { summary, .. }), _) => {
            Some(("dialog-warning-symbolic", format!("{summary}{}", with_key("asks the agent")), true))
        }
        (Some(FixState::Pending { summary }), _) => {
            Some(("emblem-synchronizing-symbolic", format!("The agent is looking at it: {summary}"), false))
        }
        (Some(FixState::Review), _) => {
            Some(("emblem-ok-symbolic", format!("The agent has an answer{}", with_key("shows it")), false))
        }
        (None, Some(code)) => {
            Some(("dialog-warning-symbolic", format!("Command failed (exit {code}){}", with_key("asks the agent")), true))
        }
        (None, None) => None,
    };
    refresh_sidebar(tabs);
    pill.set_visible(shown.is_some());
    let Some((icon_name, label, failed)) = shown else { return };
    for widget in [&icon, &text] {
        if failed { widget.add_css_class("failed") } else { widget.remove_css_class("failed") }
    }
    if let Ok(icon) = icon.downcast::<gtk::Image>() {
        icon.set_icon_name(Some(icon_name));
    }
    if let Ok(text) = text.downcast::<gtk::Label>() {
        text.set_label(&label);
    }
}

/// The first widget under `root` with this widget name.
fn find_named(root: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
    if root.widget_name() == name {
        return Some(root.clone());
    }
    let mut child = root.first_child();
    while let Some(c) = child {
        if let Some(found) = find_named(&c, name) {
            return Some(found);
        }
        child = c.next_sibling();
    }
    None
}

/// The id of the window that holds these tabs, in the control protocol.
fn window_id(tabs: &adw::TabView) -> u64 {
    windows().iter().find(|w| &w.tabs == tabs).map_or(0, |w| w.id)
}

/// Parameters of an event about a pane: which pane, tab and window, plus `extra`. Ids are
/// strings in events, as the tools that read them expect.
fn pane_event(tabs: &adw::TabView, pane: &TerminalView, mut extra: serde_json::Value) -> serde_json::Value {
    let tab = panes::root_of(pane).map_or(0, |root| tab_id(&root));
    extra["pane_id"] = json!(pane.id());
    extra["tab_id"] = json!(tab.to_string());
    extra["window_id"] = json!(window_id(tabs).to_string());
    extra
}

fn add_tab(tabs: &adw::TabView, command: &Command, options: &TerminalOptions) {
    open_tab(tabs, command, options, None, false);
}

/// Open a tab and return its terminal. `title` names the tab until its program sets a title;
/// a `background` tab opens without being switched to.
pub(crate) fn open_tab(
    tabs: &adw::TabView,
    command: &Command,
    options: &TerminalOptions,
    title: Option<&str>,
    background: bool,
) -> Option<TerminalView> {
    let pane = new_terminal(tabs, command, options)?;
    add_page(tabs, pane.upcast_ref(), &pane, title, background);
    Some(pane)
}

/// Add a tab whose content is `content`: one terminal or a tree of them, `pane` being the one
/// that gets the keyboard. Returns the tab's id.
pub(crate) fn add_page(tabs: &adw::TabView, content: &gtk::Widget, pane: &TerminalView, title: Option<&str>, background: bool) -> u32 {
    let id = NEXT_TAB_ID.replace(NEXT_TAB_ID.get() + 1);
    let root = adw::Bin::builder().child(content).name(format!("tab-{id}")).build();
    if let Some(title) = title {
        GIVEN_TITLES.with_borrow_mut(|titles| titles.insert(id, title.to_string()));
    }
    let container = gtk::Paned::builder()
        .orientation(gtk::Orientation::Vertical)
        .start_child(&root)
        .resize_start_child(true)
        .shrink_start_child(false)
        .build();
    // newTabPosition: beside the tab in use, or at the end.
    let page = match tabs.selected_page().filter(|_| current_settings().interaction.new_tab_after_current) {
        Some(current) => tabs.insert(&container, tabs.page_position(&current) + 1),
        _ => tabs.append(&container),
    };
    page.set_title(&title_for(pane));
    show_tab_color(&page, &current_settings());
    pane.add_css_class(ACTIVE);
    for terminal in panes::terminals(&root) {
        crate::control::emit("connection_state", pane_event(tabs, &terminal, json!({ "state": "connected" })));
    }
    if !background {
        tabs.set_selected_page(&page);
        panes::focus_later(pane);
    }
    id
}

/// A pane tree as it is on screen, for remembering.
fn describe(widget: &gtk::Widget, keep_text: &mut dyn FnMut(&TerminalView) -> Option<String>) -> Option<Node> {
    if let Some(pane) = widget.downcast_ref::<TerminalView>() {
        let session = crate::hosted::is_hosted(pane).then(|| pane.id());
        return Some(Node::Pane { profile: pane.profile(), cwd: pane.working_directory(), session, text: keep_text(pane) });
    }
    let paned = widget.downcast_ref::<gtk::Paned>()?;
    let down = paned.orientation() == gtk::Orientation::Vertical;
    let whole = if down { paned.height() } else { paned.width() };
    let first = paned.start_child().and_then(|child| describe(&child, keep_text));
    let second = paned.end_child().and_then(|child| describe(&child, keep_text));
    match (first, second) {
        (Some(first), Some(second)) => Some(Node::Split {
            down,
            fraction: (paned.position() as f64 / whole.max(1) as f64).clamp(0.05, 0.95),
            first: Box::new(first),
            second: Box::new(second),
        }),
        (one, other) => one.or(other),
    }
}

/// The window as it is now: what [`restore`] rebuilds.
fn snapshot(window: &adw::ApplicationWindow, tabs: &adw::TabView) -> SavedWindow {
    let pages: Vec<adw::TabPage> = (0..tabs.n_pages()).map(|index| tabs.nth_page(index)).collect();
    // What each pane shows is kept beside the layout, unless that is turned off. The texts of
    // the window remembered before go first.
    layout::clear_texts();
    let keep = current_settings().restore_scrollback;
    let mut kept = 0;
    let mut keep_text = |pane: &TerminalView| {
        let shown = pane.text_snapshot(usize::MAX).filter(|_| keep)?;
        kept += 1;
        layout::save_text(&format!("pane-{kept}"), shown.rows, shown.cols, &shown.bytes)
    };
    let saved = pages
        .iter()
        .filter_map(|page| {
            let root = pane_root(page)?;
            // A tab that shows a tmux window is tmux's to remember, not ours; a session kept
            // on a host is the host's.
            if panes::terminals(&root).iter().any(|pane| crate::tmux::owns(pane) || crate::remote::owns(pane)) {
                return None;
            }
            let name = TAB_NAMES.with_borrow(|names| names.get(&tab_id(&root)).cloned());
            let color = TAB_COLORS.with_borrow(|colors| colors.get(&tab_id(&root)).map(st_settings::Color::hex));
            Some(SavedTab { name, color, panes: describe(&root.child()?, &mut keep_text)? })
        })
        .collect();
    SavedWindow {
        width: window.width(),
        height: window.height(),
        selected: tabs.selected_page().and_then(|page| pages.iter().position(|p| *p == page)).unwrap_or(0),
        sidebar: find_named(window.upcast_ref(), "st-sidebar").is_some_and(|side| side.is_visible()),
        tabs: saved,
    }
}

/// Build the widgets of a remembered pane tree, starting each pane's profile in its directory.
/// Returns the tree and its first pane; `None` if not even one pane could be started.
fn rebuild(tabs: &adw::TabView, settings: &Settings, node: &Node) -> Option<(gtk::Widget, TerminalView)> {
    match node {
        Node::Pane { profile, cwd, session, text } => {
            // A profile that is gone gives way to the default; a directory that is gone to the
            // profile's own.
            let profile = settings.profiles.iter().find(|p| p.name == *profile).unwrap_or(settings.default_profile());
            // A session that is still running is shown again as it is now.
            let kept = session.as_deref().and_then(|id| crate::hosted::reattach(id, &options_for(settings, profile)));
            if let Some(pane) = kept {
                wire_terminal(tabs, &pane);
                return Some((pane.clone().upcast(), pane));
            }
            let cwd = cwd.clone().filter(|dir| dir.is_dir());
            let pane = new_terminal(tabs, &command_for(profile, cwd), &options_for(settings, profile))?;
            // What the pane showed when the window was closed, above the new program's prompt.
            let shown = text.as_deref().filter(|_| settings.restore_scrollback).and_then(layout::load_text);
            if let Some((rows, cols, bytes)) = shown {
                pane.show_restored(rows, cols, &bytes, "restored: what this pane showed when its window was closed; its programs are not running");
            }
            Some((pane.clone().upcast(), pane))
        }
        Node::Split { down, fraction, first, second } => {
            let Some((start, pane)) = rebuild(tabs, settings, first) else { return rebuild(tabs, settings, second) };
            let Some((end, _)) = rebuild(tabs, settings, second) else { return Some((start, pane)) };
            let paned = gtk::Paned::builder()
                .orientation(if *down { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal })
                .start_child(&start)
                .end_child(&end)
                .resize_start_child(true)
                .resize_end_child(true)
                .shrink_start_child(false)
                .shrink_end_child(false)
                .build();
            // The divider can only be placed once the paned has a size: the first time its
            // range is known.
            let fraction = *fraction;
            let placed = Cell::new(false);
            paned.connect_max_position_notify(move |paned| {
                if paned.max_position() > 0 && !placed.replace(true) {
                    paned.set_position((paned.max_position() as f64 * fraction).round() as i32);
                }
            });
            Some((paned.upcast(), pane))
        }
    }
}

/// Open the tabs of a remembered window. Returns whether at least one opened.
fn restore(tabs: &adw::TabView, settings: &Settings, saved: &SavedWindow) -> bool {
    let mut pages = Vec::new();
    for tab in &saved.tabs {
        let Some((content, pane)) = rebuild(tabs, settings, &tab.panes) else { continue };
        let id = add_page(tabs, &content, &pane, None, true);
        if let Some(name) = &tab.name {
            TAB_NAMES.with_borrow_mut(|names| names.insert(id, name.clone()));
            show_title(tabs, &pane);
        }
        if let Some(color) = tab.color.as_deref().and_then(st_settings::Color::parse) {
            TAB_COLORS.with_borrow_mut(|colors| colors.insert(id, color));
            if let Some(page) = panes::root_of(&pane).and_then(|root| page_of(tabs, &root)) {
                show_tab_color(&page, settings);
            }
        }
        pages.push(pane);
    }
    let Some(pane) = pages.get(saved.selected).or(pages.first()) else { return false };
    if let Some(page) = panes::root_of(pane).and_then(|root| page_of(tabs, &root)) {
        tabs.set_selected_page(&page);
    }
    panes::focus_later(pane);
    true
}

/// Open a tab running a profile, in the directory of the pane the user is in.
fn add_profile_tab(tabs: &adw::TabView, settings: &Settings, profile: &Profile) {
    let cwd = active_pane(tabs).and_then(|pane| pane.working_directory());
    if crate::tmux::opens_in_session(settings, profile) {
        return crate::tmux::open_in_session(tabs, settings, profile, cwd);
    }
    if crate::remote::opens_in_sessions(profile) {
        return crate::remote::open_in_sessions(tabs, profile);
    }
    // A host's tab is named by the host until the shell there sets a title.
    let title = profile.ssh.as_ref().map(|host| host.name.as_str());
    open_tab(tabs, &command_for(profile, cwd), &options_for(settings, profile), title, false);
}

/// The profile of a pane that is a connection to an SSH host: what a split or a new tab made
/// from it runs, so that they open on the same host (over the same connection).
pub(crate) fn host_profile_of<'a>(settings: &'a Settings, pane: &TerminalView) -> Option<&'a Profile> {
    let name = pane.profile();
    settings.profiles.iter().chain(&settings.hidden_profiles).find(|profile| profile.name == name).filter(|profile| profile.ssh.is_some())
}

/// What a new pane made from `beside`, a pane on an SSH host, runs: the same profile, in the
/// folder the shell there last reported, if it reports one.
pub(crate) fn command_beside(profile: &Profile, beside: &TerminalView) -> Command {
    let remote = beside.reported_directory().map(|(_, dir)| dir);
    command_in(profile, beside.working_directory(), remote.as_deref())
}

/// The pane with the keyboard focus; while the focus is outside the terminals, the pane of the
/// selected tab that had it last.
pub(crate) fn active_pane(tabs: &adw::TabView) -> Option<TerminalView> {
    let focused = tabs
        .root()
        .and_downcast::<gtk::Window>()
        .and_then(|window| gtk::prelude::GtkWindowExt::focus(&window))
        .and_then(|widget| {
            widget
                .clone()
                .downcast::<TerminalView>()
                .ok()
                .or_else(|| widget.ancestor(TerminalView::static_type()).and_downcast())
        })
        // The agent pane is where the user talks about a pane, not a pane to act on.
        .filter(|pane| !pane.has_css_class(AGENT_PANE));
    focused.or_else(|| {
        let terminals = panes::terminals(&pane_root(&tabs.selected_page()?)?);
        let last_active = terminals.iter().find(|pane| pane.has_css_class(ACTIVE)).cloned();
        last_active.or_else(|| terminals.into_iter().next())
    })
}

/// Split the active pane; the new pane runs the default profile in the same directory, or,
/// beside a pane on an SSH host, that host's profile.
fn split_active(tabs: &adw::TabView, settings: &Settings, how: Split) {
    let Some(active) = active_pane(tabs) else { return };
    let host = host_profile_of(settings, &active);
    let profile = host.unwrap_or(settings.default_profile());
    let command = match host {
        Some(profile) => command_beside(profile, &active),
        None => command_for(profile, active.working_directory()),
    };
    let Some(new) = new_terminal(tabs, &command, &options_for(settings, profile)) else { return };
    panes::split(&active, &new, how);
    panes::focus_later(&new);
}

/// Remove a pane and stop its program; a tab left without panes is closed.
pub(crate) fn close_pane(tabs: &adw::TabView, pane: &TerminalView) {
    // Already taken out of the tree: this is the program's exit arriving after the pane closed.
    if panes::root_of(pane).and_then(|root| page_of(tabs, &root)).is_none() {
        return;
    }
    take_out(tabs, pane);
    pane.kill();
}

/// Take a pane out of its tab and leave its program running; a tab left without panes is
/// closed. The pane is then the caller's to keep or to end.
pub(crate) fn take_out(tabs: &adw::TabView, pane: &TerminalView) {
    let Some(page) = panes::root_of(pane).and_then(|root| page_of(tabs, &root)) else { return };
    match panes::remove(pane) {
        // In the tab in view the keyboard moves to the pane beside it. In a tab out of view
        // (closed from outside, or its program ended) the keyboard stays where it is: focus
        // given to a pane that is not shown would leave it in no pane at all. That tab only
        // notes the pane for when it is next shown.
        Removed::FocusNext(next) if tabs.selected_page().as_ref() == Some(&page) => panes::focus_later(&next),
        Removed::FocusNext(next) => {
            let terminals = pane_root(&page).map(|root| panes::terminals(&root)).unwrap_or_default();
            if !terminals.iter().any(|pane| pane.has_css_class(ACTIVE)) {
                next.add_css_class(ACTIVE);
            }
        }
        Removed::TabEmpty => {
            // Its last pane closing ends a tab, kept running or not.
            crate::kept::unmark(pane_root(&page).map_or(0, |root| tab_id(&root)));
            tabs.close_page(&page)
        }
    }
}

fn select_relative(tabs: &adw::TabView, step: i32) {
    let n = tabs.n_pages();
    let Some(current) = tabs.selected_page() else { return };
    if n > 1 {
        let next = (tabs.page_position(&current) + step).rem_euclid(n);
        tabs.set_selected_page(&tabs.nth_page(next));
    }
}

/// What the keys for the next and the previous tab do (`tabSwitcherMode`). Pressed with Ctrl or
/// Alt, they open a list of the tabs, in the order of the tab row or the one used last first,
/// with the tab `step` away selected; pressed again they move on through it, and letting go
/// of Ctrl or Alt goes to the selected tab. With the list turned off, or asked for without
/// such a key (from the command palette, a menu), it is the next tab of the row at once.
fn switch_tabs(ctx: &Ctx, settings: &Settings, step: i32) {
    let tabs = &ctx.tabs;
    let count = tabs.n_pages();
    if count < 2 {
        return;
    }
    if settings.tab_switcher_mode == st_settings::TabSwitcherMode::Disabled || !ctx.chord_held.get() {
        return select_relative(tabs, step);
    }
    let mut order: Vec<(i32, u32, String)> = (0..count)
        .map(|position| {
            let page = tabs.nth_page(position);
            (position, pane_root(&page).map_or(0, |root| tab_id(&root)), page.title().to_string())
        })
        .collect();
    if settings.tab_switcher_mode == st_settings::TabSwitcherMode::Mru {
        // Tabs that were never looked at keep their order, after the others.
        let recent = ctx.recent.borrow();
        order.sort_by_key(|(_, id, _)| recent.iter().position(|had| had == id).unwrap_or(usize::MAX));
    }
    let current = tabs.selected_page().map_or(0, |page| tabs.page_position(&page));
    let at = order.iter().position(|(position, _, _)| *position == current).unwrap_or(0) as i32;
    let rows = order.into_iter().map(|(position, _, title)| (Action::SwitchToTab(position as usize), title, (position + 1).to_string())).collect();
    ctx.palette.open_with(rows, "Switch to a tab");
    ctx.palette.select((at + step).rem_euclid(count));
    ctx.switching.set(true);
}

/// Everything an action may need: the window's parts and the settings.
struct Ctx {
    app: glib::WeakRef<adw::Application>,
    window: glib::WeakRef<adw::ApplicationWindow>,
    toasts: adw::ToastOverlay,
    tabs: adw::TabView,
    profiles_button: gtk::MenuButton,
    tab_bar: adw::TabBar,
    sidebar: gtk::Box,
    palette: Rc<CommandPalette>,
    search: Rc<SearchBar>,
    /// The header bar's title, which shows the window's name under the tab's (none with the
    /// tabs in the title bar).
    window_title: Option<adw::WindowTitle>,
    /// The palette is open as the list of tabs that the keys for the next and the previous tab
    /// walk through: letting go of their Ctrl or Alt chooses.
    switching: Cell<bool>,
    /// The action being run came from a key pressed with Ctrl or Alt, which may still be held.
    chord_held: Cell<bool>,
    /// The tabs by their ids, the one used last first.
    recent: RefCell<Vec<u32>>,
}

/// The key that was pressed, named independently of Shift and of the keyboard layout's symbols:
/// the first-level key of the physical key, as bindings are written ("ctrl+shift+1", not "!").
pub(crate) fn chord_for(controller: &gtk::EventControllerKey, key: gdk::Key, keycode: u32, state: gdk::ModifierType) -> KeyChord {
    let base = controller
        .widget()
        .and_then(|widget| widget.display().map_keycode(keycode))
        .and_then(|keys| {
            let group = controller.group() as i32;
            keys.iter()
                .find(|(k, _)| k.level() == 0 && k.group() == group)
                .or_else(|| keys.iter().find(|(k, _)| k.level() == 0))
                .map(|(_, key)| *key)
        })
        .unwrap_or_else(|| key.to_lower());
    KeyChord {
        ctrl: state.contains(gdk::ModifierType::CONTROL_MASK),
        shift: state.contains(gdk::ModifierType::SHIFT_MASK),
        alt: state.contains(gdk::ModifierType::ALT_MASK),
        key: base.name().map(|name| name.to_lowercase()).unwrap_or_default(),
    }
}

fn direction(side: Side) -> Direction {
    match side {
        Side::Left => Direction::Left,
        Side::Right => Direction::Right,
        Side::Up => Direction::Up,
        Side::Down => Direction::Down,
    }
}

/// Create the settings file from the template if there is none, then open it in the user's editor.
fn open_settings_file(window: Option<&adw::ApplicationWindow>) {
    let Some(path) = Settings::path() else { return };
    if !path.exists() {
        let written = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&path, SETTINGS_TEMPLATE));
        if let Err(err) = written {
            eprintln!("smarterterm: {}: {err}", path.display());
            return;
        }
        // The file's directory may not have existed when the watch was set up.
        watch_settings();
    }
    let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(&path)));
    launcher.launch(window, gio::Cancellable::NONE, |result| {
        if let Err(err) = result {
            eprintln!("smarterterm: opening the settings file: {err}");
        }
    });
}

/// Ask for a name for the selected tab. A name stays whatever the tab's programs set as their
/// title; an empty name returns the tab to automatic titles.
fn rename_tab(ctx: &Ctx) {
    let Some(page) = ctx.tabs.selected_page() else { return };
    let Some(root) = pane_root(&page) else { return };
    let tab = tab_id(&root);
    let current = TAB_NAMES.with_borrow(|names| names.get(&tab).cloned()).unwrap_or_default();
    let entry = gtk::Entry::builder().text(current.as_str()).placeholder_text(page.title().as_str()).activates_default(true).build();
    let dialog = adw::AlertDialog::builder()
        .heading("Rename tab")
        .body("Leave it empty to use the title of the program in the tab.")
        .extra_child(&entry)
        .default_response("rename")
        .close_response("cancel")
        .build();
    dialog.add_responses(&[("cancel", "Cancel"), ("rename", "Rename")]);
    dialog.set_response_appearance("rename", adw::ResponseAppearance::Suggested);
    dialog.connect_response(None, glib::clone!(
        #[weak(rename_to = tabs)]
        ctx.tabs,
        #[weak]
        entry,
        move |_, response| {
            if response == "rename" {
                let name = entry.text().trim().to_string();
                TAB_NAMES.with_borrow_mut(|names| if name.is_empty() { names.remove(&tab) } else { names.insert(tab, name.clone()) });
                if let Some(pane) = active_pane(&tabs) {
                    show_title(&tabs, &pane);
                }
                let title = tabs.selected_page().map(|page| page.title().to_string()).unwrap_or_default();
                let window = window_id(&tabs).to_string();
                crate::control::emit("tab_renamed", json!({ "tab_id": tab.to_string(), "window_id": window, "title": title }));
            }
            if let Some(pane) = active_pane(&tabs) {
                panes::focus_later(&pane);
            }
        }
    ));
    dialog.present(ctx.window.upgrade().as_ref());
    entry.grab_focus();
}

/// Rows the agent pane gets when it is first opened.
const AGENT_PANE_ROWS: i32 = 12;
/// Columns it gets when docked at the left or right.
const AGENT_PANE_COLUMNS: i32 = 60;

/// Show the selected tab's agent pane, starting it on first use; hide it if it is showing.
/// Hiding keeps the conversation: the helper keeps running and comes back as it was.
fn toggle_agent_pane(ctx: &Ctx) {
    let Some(page) = ctx.tabs.selected_page() else { return };
    let Some(root) = pane_root(&page) else { return };
    if let Some(pane) = agent_pane(&page) {
        let show = !pane.is_visible();
        pane.set_visible(show);
        mark_agent_panes(&ctx.tabs);
        // The helper keeps track of whether its pane shows: an answer that arrives while it is
        // hidden is announced in the status bar instead.
        let (tab, window) = (tab_id(&root).to_string(), window_id(&ctx.tabs).to_string());
        crate::control::emit("set_agent_state", json!({ "tab_id": tab, "window_id": window, "pane_open": show }));
        if show {
            panes::focus_later(&pane);
        } else if let Some(shell) = active_pane(&ctx.tabs) {
            panes::focus_later(&shell);
        }
        return;
    }
    let cwd = active_pane(&ctx.tabs).and_then(|pane| pane.working_directory()).filter(|dir| dir.is_dir());
    start_agent_pane(&ctx.tabs, &ctx.toasts, &page, cwd, None);
}

/// Start a tab's agent pane and dock it. Its session starts in `cwd`; with `resume`, the helper
/// loads that earlier session of the agent's instead of starting a new one.
fn start_agent_pane(tabs: &adw::TabView, toasts: &adw::ToastOverlay, page: &adw::TabPage, cwd: Option<PathBuf>, resume: Option<&str>) {
    let Ok(container) = page.child().downcast::<gtk::Paned>() else { return };
    let Some(root) = pane_root(page) else { return };
    let settings = current_settings();
    let command = match crate::agent::chat_command(&settings, tab_id(&root), window_id(tabs), cwd.as_deref(), resume) {
        Ok(command) => command,
        Err(message) => {
            toast(toasts, &message, 10);
            return;
        }
    };
    // The chat looks like the terminal it belongs to: the default profile's font and colours.
    // The helper learns its pane's id from `WT_SESSION`, as in Windows Terminal; without it the
    // pane's sessions are not registered and the session list cannot show them.
    let options = TerminalOptions { id_env: vec!["WT_SESSION".into()], scrollbar: false, ..options_for(&settings, settings.default_profile()) };
    let pane = match TerminalView::spawn(&command, &options) {
        Ok(pane) => pane,
        Err(err) => {
            toast(toasts, &format!("{err:#}"), 10);
            return;
        }
    };
    // The session starts in the pane's folder (the home directory when that is not known).
    let folder = cwd.or_else(|| std::env::var_os("HOME").map(PathBuf::from));
    if let Some(warning) = folder.and_then(|folder| crate::agent::folder_warning(&folder)) {
        toast(toasts, &warning, 15);
    }
    pane.add_css_class(AGENT_PANE);
    let tab = tab_id(&root);
    // The helper ending (the agent could not start, or it was closed) takes its pane away.
    pane.connect_exited(glib::clone!(
        #[weak]
        container,
        #[weak]
        tabs,
        move |_| {
            if let Some(root) = container.root() {
                root.set_focus(gtk::Widget::NONE);
            }
            if container.start_child().is_some_and(|child| child.is::<TerminalView>()) {
                container.set_start_child(gtk::Widget::NONE);
            } else {
                container.set_end_child(gtk::Widget::NONE);
            }
            clear_fix_state(&tabs, tab);
            if let Some(shell) = active_pane(&tabs) {
                panes::focus_later(&shell);
            }
        }
    ));
    // Dock it on the side the settings name. Its size is its own, the tab's panes get the rest.
    let side = settings.agent.pane_position;
    let (orientation, before) = match side {
        PanePosition::Bottom => (gtk::Orientation::Vertical, false),
        PanePosition::Top => (gtk::Orientation::Vertical, true),
        PanePosition::Right => (gtk::Orientation::Horizontal, false),
        PanePosition::Left => (gtk::Orientation::Horizontal, true),
    };
    let (whole, own) = if orientation == gtk::Orientation::Vertical {
        (container.height(), pane.measure(gtk::Orientation::Vertical, -1).1 * AGENT_PANE_ROWS / 24)
    } else {
        (container.width(), pane.measure(gtk::Orientation::Horizontal, -1).1 * AGENT_PANE_COLUMNS / 80)
    };
    let own = own.min(whole * 2 / 3);
    pane.add_css_class(match side {
        PanePosition::Bottom => "dock-bottom",
        PanePosition::Top => "dock-top",
        PanePosition::Right => "dock-right",
        PanePosition::Left => "dock-left",
    });
    container.set_orientation(orientation);
    if before {
        // The tab's panes move to the other half; their focus must not be left dangling.
        if let Some(window) = container.root() {
            window.set_focus(gtk::Widget::NONE);
        }
        container.set_start_child(gtk::Widget::NONE);
        container.set_end_child(Some(&root));
        container.set_start_child(Some(&pane));
        container.set_position(own);
    } else {
        container.set_end_child(Some(&pane));
        container.set_position(whole - own);
    }
    container.set_resize_start_child(!before);
    container.set_shrink_start_child(false);
    container.set_resize_end_child(before);
    container.set_shrink_end_child(false);
    panes::focus_later(&pane);
    mark_agent_panes(tabs);
}

/// Move the keyboard between the agent pane and the terminal; open the agent pane if it is not showing.
fn focus_agent_pane(ctx: &Ctx) {
    let Some(page) = ctx.tabs.selected_page() else { return };
    match agent_pane(&page) {
        Some(pane) if pane.is_visible() && pane.has_focus() => {
            if let Some(shell) = active_pane(&ctx.tabs) {
                shell.grab_focus();
            }
        }
        Some(pane) if pane.is_visible() => {
            pane.grab_focus();
        }
        _ => toggle_agent_pane(ctx),
    }
}

/// Switch the agent pane between the chat and the helper's list of agent sessions, showing the
/// pane if it is hidden. The helper draws both; it is only told which one is wanted.
fn toggle_agent_sessions(ctx: &Ctx) {
    let Some(page) = ctx.tabs.selected_page() else { return };
    let Some(root) = pane_root(&page) else { return };
    let tab = tab_id(&root);
    let starting = agent_pane(&page).is_none();
    if !agent_pane(&page).is_some_and(|pane| pane.is_visible()) {
        toggle_agent_pane(ctx);
    }
    let view = if SESSION_VIEWS.with_borrow(|views| views.contains(&tab)) { "chat" } else { "sessions" };
    let event = json!({ "tab_id": tab.to_string(), "window_id": window_id(&ctx.tabs).to_string(), "view": view, "pane_open": true });
    // A helper that is just starting is not listening yet.
    let delay = if starting { 2500 } else { 0 };
    glib::timeout_add_local_once(std::time::Duration::from_millis(delay), move || crate::control::emit("set_agent_state", event));
}

/// Ask the agent about the failed command, or show what it found. What that takes depends on
/// where the helper stands: told of a failure it has not looked at, it is asked to; with an
/// answer ready or in the making, its pane is shown; and with no helper running or nothing
/// reported, the pane is opened and asked to diagnose the terminal (`/fix`).
fn trigger_autofix(ctx: &Ctx) {
    let Some(page) = ctx.tabs.selected_page() else { return };
    let Some(root) = pane_root(&page) else { return };
    let tab = tab_id(&root);
    let showing = agent_pane(&page).is_some_and(|pane| pane.is_visible());
    match FIX_STATES.with_borrow(|states| states.get(&tab).cloned()) {
        Some(FixState::Detected { pane, .. }) => {
            let window = window_id(&ctx.tabs).to_string();
            crate::control::emit(
                "autofix_execute_from_detected",
                json!({ "pane_id": pane, "tab_id": tab.to_string(), "window_id": window }),
            );
        }
        Some(FixState::Pending { .. } | FixState::Review) => {
            if !showing {
                toggle_agent_pane(ctx);
            }
        }
        None => {
            // A helper that is just starting needs a moment to draw its prompt before it can
            // be typed into.
            let delay = if agent_pane(&page).is_some() { 100 } else { 1500 };
            if !showing {
                toggle_agent_pane(ctx);
            }
            let Some(pane) = agent_pane(&page) else { return };
            glib::timeout_add_local_once(std::time::Duration::from_millis(delay), move || pane.send_text("/fix\r"));
        }
    }
}

/// Carry out an action, and say so as an event (`user_action`): the name of what was asked for
/// by key, menu or palette, never what was typed. Returns whether the action applied.
fn run(ctx: &Ctx, action: Action) -> bool {
    let id = action.id();
    let applied = carry_out(ctx, action);
    crate::control::emit("user_action", json!({ "action": id, "applied": applied, "window_id": window_id(&ctx.tabs).to_string() }));
    applied
}

/// Carry out an action. Returns whether it applied; a key whose action does not apply right now
/// (moving focus where there is no pane) goes on to the terminal instead.
fn carry_out(ctx: &Ctx, action: Action) -> bool {
    let current = current_settings();
    let (tabs, settings) = (&ctx.tabs, &current);
    let pane = active_pane(tabs);
    // Moving among the panes, or resizing one, is done in the tab's real layout: a zoomed
    // pane goes back to its place first.
    if matches!(action, Action::MoveFocus(_) | Action::ResizePane(_) | Action::SwapPane(_))
        && let Some(root) = pane.as_ref().and_then(panes::root_of)
    {
        panes::unzoom(&root);
    }
    match action {
        // What is typed in one pane of the tab goes to all of them, until asked for again.
        Action::ToggleBroadcastInput => {
            let Some(root) = pane.as_ref().and_then(panes::root_of) else { return false };
            let tab = tab_id(&root);
            let on = BROADCASTING.with_borrow_mut(|tabs| if tabs.remove(&tab) { false } else { tabs.insert(tab) });
            mark_agent_panes(tabs);
            let panes = panes::terminals(&root).len();
            let said = match (on, panes) {
                (true, 1) => "Broadcast input is on for this tab: what you type will go to every pane it gets".to_string(),
                (true, _) => format!("Broadcast input is on: what you type goes to all {panes} panes of this tab"),
                (false, _) => "Broadcast input is off".to_string(),
            };
            toast(&ctx.toasts, &said, 4);
        }
        // One of the suggestions: a command run before, typed again for the user to send or change.
        Action::SendInput(index) if index >= SUGGESTED_FROM => {
            let text = SUGGESTED.with_borrow(|suggested| suggested.get(usize::from(index - SUGGESTED_FROM)).cloned());
            let (Some(pane), Some(text)) = (pane.as_ref(), text) else { return false };
            pane.send_text(&text);
        }
        Action::SendInput(index) => {
            let (Some(pane), Some(snippet)) = (pane.as_ref(), settings.key_bindings.snippets().get(usize::from(index))) else { return false };
            // (With broadcast input on it goes where typing goes: the pane reports it as typed.)
            pane.send_text(&snippet.input);
        }
        // What could be typed next: the pane's own commands, the latest first, then the texts
        // written down in the settings. One chosen is typed, not sent.
        Action::ShowSuggestions => {
            let Some(pane) = pane.as_ref() else { return false };
            let commands = pane.recent_commands(MOST_SUGGESTIONS);
            let mut rows: Vec<(Action, String, String)> = commands
                .iter()
                .enumerate()
                .map(|(at, command)| (Action::SendInput(SUGGESTED_FROM + at as u16), command.lines().next().unwrap_or_default().to_string(), "ran here".to_string()))
                .collect();
            rows.extend(settings.key_bindings.snippets().iter().enumerate().filter_map(|(at, snippet)| {
                let action = Action::SendInput(u16::try_from(at).ok()?);
                let key = settings.key_bindings.chord_for(&action).map(KeyChord::label).unwrap_or_else(|| "text".into());
                Some((action, snippet.name.clone(), key))
            }));
            if rows.is_empty() {
                toast(&ctx.toasts, "Nothing to suggest yet: no command has been run in this pane that its shell told the terminal of", 6);
                return true;
            }
            SUGGESTED.replace(commands);
            ctx.palette.open_with(rows, "Type to narrow down what to type");
        }
        Action::SwapPane(side) => {
            let Some(pane) = pane.as_ref().filter(|pane| !crate::tmux::owns(pane)) else { return false };
            let Some(other) = panes::neighbour(pane, direction(side)) else { return false };
            panes::swap(pane, &other);
            panes::focus_later(pane);
        }
        // The pane leaves its tab with its program running and becomes a tab.
        Action::MovePaneToNewTab => {
            let Some(pane) = pane.as_ref().filter(|pane| !crate::tmux::owns(pane)) else { return false };
            if panes::root_of(pane).is_none_or(|root| panes::terminals(&root).len() < 2) {
                return false;
            }
            take_out(tabs, pane);
            add_page(tabs, pane.upcast_ref(), pane, None, false);
            show_title(tabs, pane);
        }
        // The pane leaves its tab with its program running and joins another, beside the
        // pane that was active there; its own tab closes if that was its only pane.
        Action::MovePaneToTab(index) => {
            let Some(pane) = pane.as_ref().filter(|pane| !crate::tmux::owns(pane)) else { return false };
            let Some(from) = panes::root_of(pane).and_then(|root| page_of(tabs, &root)) else { return false };
            let Some(target) = i32::try_from(index).ok().filter(|index| *index < tabs.n_pages()).map(|index| tabs.nth_page(index)) else {
                // A place past the last tab is a tab of its own.
                return run(ctx, Action::MovePaneToNewTab);
            };
            let beside = pane_root(&target).and_then(|root| {
                let there = panes::terminals(&root);
                there.iter().find(|pane| pane.has_css_class(ACTIVE)).cloned().or_else(|| there.into_iter().next())
            });
            // A tab that shows a tmux session is laid out by tmux.
            let Some(beside) = beside.filter(|beside| target != from && !crate::tmux::owns(beside)) else { return false };
            // The longer side of the pane it joins is the one that is halved.
            let how = if beside.height() > beside.width() { Split::Down } else { Split::Right };
            tabs.set_selected_page(&target);
            take_out(tabs, pane);
            panes::split(&beside, pane, how);
            panes::focus_later(pane);
            show_title(tabs, pane);
            crate::control::emit("pane_moved", pane_event(tabs, pane, json!({})));
        }
        Action::MovePaneToWindow(window, position) => {
            let Some(pane) = pane else { return false };
            let Some(target) = windows().into_iter().find(|handle| handle.id == u64::from(window)) else {
                toast(&ctx.toasts, &format!("There is no window {window}"), 4);
                return false;
            };
            if target.tabs == *tabs {
                return run(ctx, if position == u32::MAX { Action::MovePaneToNewTab } else { Action::MovePaneToTab(position as usize) });
            }
            return move_pane_to(tabs, &pane, &target.tabs, (position != u32::MAX).then_some(position as i32));
        }
        Action::MovePaneToNewWindow => {
            let Some(pane) = pane.filter(|pane| !crate::tmux::owns(pane) && !crate::remote::owns(pane)) else { return false };
            let Some(to) = ctx.app.upgrade().and_then(|app| open_empty_window(&app)) else { return false };
            return move_pane_to(tabs, &pane, &to, None);
        }
        Action::MoveTabToNewWindow => {
            let Some(page) = tabs.selected_page() else { return false };
            if tabs.n_pages() < 2 {
                return false;
            }
            let Some(to) = ctx.app.upgrade().and_then(|app| open_empty_window(&app)) else { return false };
            tabs.transfer_page(&page, &to, 0);
            if let Some(window) = to.root().and_downcast::<gtk::Window>() {
                window.present();
            }
        }
        Action::MovePaneToAnotherTab => {
            let Some(pane) = pane.as_ref().filter(|pane| !crate::tmux::owns(pane)) else { return false };
            let Some(root) = panes::root_of(pane) else { return false };
            let from = page_of(tabs, &root);
            let mut rows: Vec<(Action, String, String)> = (0..tabs.n_pages())
                .map(|position| (position, tabs.nth_page(position)))
                .filter(|(_, page)| Some(page) != from.as_ref())
                .filter(|(_, page)| pane_root(page).is_some_and(|root| !panes::terminals(&root).iter().any(crate::tmux::owns)))
                .map(|(position, page)| (Action::MovePaneToTab(position as usize), page.title().to_string(), (position + 1).to_string()))
                .collect();
            if panes::terminals(&root).len() > 1 {
                rows.push((Action::MovePaneToNewTab, "A tab of its own".to_string(), String::new()));
            }
            // The tabs of the other windows, then a window of its own.
            let here = window_id(tabs);
            for handle in windows().into_iter().filter(|handle| handle.id != here && quake_window().as_ref() != Some(&handle.window)) {
                let Ok(window) = u32::try_from(handle.id) else { continue };
                for position in 0..handle.tabs.n_pages() {
                    let page = handle.tabs.nth_page(position);
                    if pane_root(&page).is_some_and(|root| panes::terminals(&root).iter().any(crate::tmux::owns)) {
                        continue;
                    }
                    let named = window_name(handle.id).unwrap_or_else(|| format!("window {window}"));
                    rows.push((Action::MovePaneToWindow(window, position as u32), page.title().to_string(), format!("{named}, tab {}", position + 1)));
                }
            }
            rows.push((Action::MovePaneToNewWindow, "A new window".to_string(), String::new()));
            ctx.palette.open_with(rows, "Move the pane to which tab or window?");
        }
        Action::ToggleSplitOrientation => {
            let Some(pane) = pane.as_ref().filter(|pane| !crate::tmux::owns(pane)) else { return false };
            panes::turn_split(pane);
        }
        Action::MoveTab(forward) => {
            let Some(page) = tabs.selected_page() else { return false };
            let moved = if forward { tabs.reorder_forward(&page) } else { tabs.reorder_backward(&page) };
            if !moved {
                return false;
            }
        }
        // Each tab closes as it would by itself: a session's tab only leaves the session, a
        // tab kept running goes to the background.
        Action::CloseOtherTabs => {
            let Some(page) = tabs.selected_page() else { return false };
            tabs.close_other_pages(&page);
        }
        Action::CloseTabsAfter => {
            let Some(page) = tabs.selected_page() else { return false };
            tabs.close_pages_after(&page);
        }
        Action::TogglePaneZoom => {
            let Some(pane) = pane.as_ref().filter(|pane| !crate::tmux::owns(pane)) else { return false };
            let Some(root) = panes::root_of(pane) else { return false };
            if panes::is_zoomed(&root) {
                panes::unzoom(&root);
            } else {
                panes::zoom(pane);
            }
            panes::focus_later(pane);
        }
        // From a tab that shows a tmux session, the new tab is a new window of that session:
        // a tab opened there is meant to live where its neighbours do. A profile named
        // outright (the new-tab menu, Ctrl+Shift+1…) still opens a tab of the terminal's own.
        Action::NewTab(None) | Action::DuplicateTab if pane.as_ref().is_some_and(crate::tmux::owns) => {
            crate::tmux::new_window(pane.as_ref().expect("checked"));
        }
        // From a pane on an SSH host, likewise: the new tab is on that host. The new-tab
        // menu and Ctrl+Shift+1… are the way to a tab of another profile.
        // Beside a shell kept on a host, the new one is kept there too.
        Action::NewTab(None) | Action::DuplicateTab if pane.as_ref().is_some_and(crate::remote::owns) => {
            crate::remote::open_another(tabs, settings, pane.as_ref().expect("checked"), None);
        }
        Action::SplitPane(side) if pane.as_ref().is_some_and(crate::remote::owns) => {
            let how = if side == Side::Down { Split::Down } else { Split::Right };
            crate::remote::open_another(tabs, settings, pane.as_ref().expect("checked"), Some(how));
        }
        Action::NewTab(None) | Action::DuplicateTab if pane.as_ref().is_some_and(|pane| host_profile_of(settings, pane).is_some()) => {
            let pane = pane.as_ref().expect("checked");
            let profile = host_profile_of(settings, pane).expect("checked");
            let title = profile.ssh.as_ref().map(|host| host.name.as_str());
            open_tab(tabs, &command_beside(profile, pane), &options_for(settings, profile), title, false);
        }
        Action::NewTab(None) | Action::DuplicateTab => {
            add_profile_tab(tabs, settings, settings.default_profile());
        }
        Action::NewTab(Some(index)) => match settings.profiles.get(index) {
            Some(profile) => add_profile_tab(tabs, settings, profile),
            None => return false,
        },
        Action::NewWindow => {
            if let Some(app) = ctx.app.upgrade() {
                open(&app, settings, None);
            }
        }
        Action::QuakeMode => {
            if let Some(app) = ctx.app.upgrade() {
                toggle_quake(&app, settings, None);
            }
        }
        Action::NextTab => switch_tabs(ctx, settings, 1),
        Action::PrevTab => switch_tabs(ctx, settings, -1),
        Action::SwitchToTab(index) => {
            let last = tabs.n_pages() - 1;
            let index = if index == usize::MAX { last } else { index as i32 };
            if !(0..=last).contains(&index) {
                return false;
            }
            tabs.set_selected_page(&tabs.nth_page(index));
        }
        // In a tab that shows a tmux session, panes are tmux's to make and to end.
        Action::ClosePane | Action::SplitPane(_) if pane.as_ref().is_some_and(crate::tmux::owns) => {
            let pane = pane.as_ref().expect("checked");
            match action {
                Action::SplitPane(side) => crate::tmux::split(pane, side == Side::Down),
                _ => crate::tmux::kill_pane(pane),
            }
        }
        Action::AttachTmux => crate::tmux::attach(tabs, settings),
        Action::AttachTmuxOnHost => crate::tmux::attach_on_host(tabs, settings, pane.as_ref()),
        Action::AttachSessionsOnHost => crate::remote::attach_on_host(tabs, settings, pane.as_ref()),
        Action::AttachScreen => crate::screen::attach(tabs, settings),
        Action::ClosePane => match pane {
            Some(pane) => {
                // A tab's last pane closes the tab: it is remembered as the tab, name and colour
                // included (the tab is empty by the time it closes, and remembers nothing).
                let root = panes::root_of(&pane);
                let several = root.as_ref().is_some_and(|root| panes::terminals(root).len() > 1);
                if worth_reopening(&pane) && let Some(node) = closed_layout(pane.upcast_ref()) {
                    if several {
                        remember_closed(Closed::Pane(node));
                    } else {
                        let id = root.as_ref().map_or(0, tab_id);
                        let name = TAB_NAMES.with_borrow(|names| names.get(&id).cloned());
                        let color = TAB_COLORS.with_borrow(|colors| colors.get(&id).map(st_settings::Color::hex));
                        remember_closed(Closed::Tab(SavedTab { name, color, panes: node }));
                    }
                }
                close_pane(tabs, &pane);
            }
            None => return false,
        },
        Action::CloseOtherPanes => {
            let Some(pane) = pane.filter(|pane| !crate::tmux::owns(pane)) else { return false };
            let Some(root) = panes::root_of(&pane) else { return false };
            let others: Vec<TerminalView> = panes::terminals(&root).into_iter().filter(|other| *other != pane).collect();
            if others.is_empty() {
                return false;
            }
            for other in others {
                if worth_reopening(&other) && let Some(node) = closed_layout(other.upcast_ref()) {
                    remember_closed(Closed::Pane(node));
                }
                close_pane(tabs, &other);
            }
            panes::focus_later(&pane);
        }
        Action::Quit => {
            for handle in windows() {
                handle.window.close();
            }
        }
        Action::TabSearch => {
            let rows: Vec<(Action, String, String)> = (0..tabs.n_pages())
                .map(|position| (Action::SwitchToTab(position as usize), tabs.nth_page(position).title().to_string(), (position + 1).to_string()))
                .collect();
            let current = tabs.selected_page().map_or(0, |page| tabs.page_position(&page));
            ctx.palette.open_with(rows, "Type to find a tab");
            ctx.palette.select(current);
        }
        Action::SetFocusMode(on) => {
            let Some(window) = ctx.window.upgrade() else { return false };
            set_focus_mode(&window, on);
        }
        Action::SetFullscreen(on) => {
            let Some(window) = ctx.window.upgrade() else { return false };
            window.set_fullscreened(on);
        }
        Action::SetMaximized(on) => {
            let Some(window) = ctx.window.upgrade() else { return false };
            window.set_maximized(on);
        }
        Action::ToggleReadOnly => {
            let Some(pane) = pane else { return false };
            pane.set_read_only(!pane.is_read_only());
            crate::control::emit("pane_read_only", pane_event(tabs, &pane, json!({ "read_only": pane.is_read_only() })));
        }
        Action::RestartConnection => {
            let Some(pane) = pane else { return false };
            return restart_pane(tabs, settings, &pane);
        }
        Action::RestoreLastClosed => {
            if !reopen_closed(tabs, settings) {
                toast(&ctx.toasts, "Nothing closed to reopen", 3);
                return false;
            }
        }
        Action::RenameWindow => {
            if let Some(ctx) = CONTEXTS.with_borrow(|contexts| contexts.iter().filter_map(std::rc::Weak::upgrade).find(|other| other.tabs == ctx.tabs)) {
                rename_window(&ctx);
            }
        }
        Action::SearchWeb => {
            let Some(pane) = pane else { return false };
            return search_web(ctx, &pane, &settings.search_web_url);
        }
        Action::OpenCwd => {
            let Some(pane) = pane else { return false };
            return open_folder(ctx, &pane);
        }
        Action::ExportBuffer => {
            let Some(pane) = pane else { return false };
            let dialog = gtk::FileDialog::builder().title("Save the pane's text").modal(true).initial_name(format!("{}.txt", pane.title().replace('/', "-"))).build();
            let toasts = ctx.toasts.clone();
            dialog.save(ctx.window.upgrade().as_ref(), gio::Cancellable::NONE, move |chosen| {
                if let Some(path) = chosen.ok().and_then(|file| file.path()) {
                    export_text(&toasts, &pane, &path);
                }
            });
        }
        Action::ChooseColorScheme => {
            let Some(pane) = pane else { return false };
            let own = PANE_SCHEMES.with_borrow(|schemes| schemes.get(&pane.id()).cloned());
            let mut rows = vec![(Action::SetColorScheme(u16::MAX), "The profile's own".to_string(), if own.is_none() { "in use".to_string() } else { String::new() })];
            rows.extend(settings.schemes.iter().enumerate().filter_map(|(index, scheme)| {
                let note = if own.as_deref() == Some(scheme.name.as_str()) { "in use" } else { "" };
                Some((Action::SetColorScheme(u16::try_from(index).ok()?), scheme.name.clone(), note.to_string()))
            }));
            ctx.palette.open_with(rows, "Type to find a colour scheme for the pane");
        }
        Action::SetColorScheme(index) => {
            let Some(pane) = pane else { return false };
            let scheme = settings.schemes.get(usize::from(index)).map(|scheme| scheme.name.as_str());
            if index != u16::MAX && scheme.is_none() {
                return false;
            }
            set_pane_scheme(settings, &pane, scheme);
            crate::control::emit("pane_scheme", pane_event(tabs, &pane, json!({ "scheme": scheme.unwrap_or_default() })));
        }
        Action::Launch(index) => {
            let Some(launch) = settings.key_bindings.launches().get(usize::from(index)) else { return false };
            return run_launch(ctx, settings, pane, &launch.what);
        }
        Action::AdjustOpacity(amount, relative) => {
            let Some(pane) = pane else { return false };
            let now = pane.adjust_opacity(i32::from(amount), relative);
            refresh_see_through(tabs);
            crate::control::emit("pane_opacity", pane_event(tabs, &pane, json!({ "opacity": now })));
        }
        Action::CloseWindow => {
            if let Some(window) = ctx.window.upgrade() {
                window.close();
            }
        }
        Action::SplitPane(side) => {
            split_active(tabs, settings, if side == Side::Down { Split::Down } else { Split::Right });
        }
        Action::ResizePane(side) => match pane {
            Some(pane) => panes::resize(&pane, direction(side), RESIZE_STEP),
            None => return false,
        },
        Action::MoveFocus(side) => {
            // With nothing on that side the key belongs to the shell (Alt+Arrow moves by word).
            let Some(next) = pane.and_then(|pane| panes::neighbour(&pane, direction(side))) else { return false };
            next.grab_focus();
        }
        Action::ToggleFullscreen => {
            if let Some(window) = ctx.window.upgrade() {
                window.set_fullscreened(!window.is_fullscreen());
            }
        }
        Action::ToggleFocusMode => {
            if let Some(window) = ctx.window.upgrade() {
                set_focus_mode(&window, !focus_mode(&window));
            }
        }
        Action::CommandPalette => {
            if ctx.palette.is_open() {
                ctx.palette.close();
            } else {
                ctx.palette.open();
            }
        }
        Action::Find => match &pane {
            Some(pane) => ctx.search.open(pane),
            None => return false,
        },
        Action::FindNext | Action::FindPrev if ctx.search.is_open() => ctx.search.step(action == Action::FindNext),
        Action::OpenAgentPane => toggle_agent_pane(ctx),
        Action::FocusAgentPane => focus_agent_pane(ctx),
        Action::TriggerAutofix => trigger_autofix(ctx),
        Action::ToggleAgentSessions => toggle_agent_sessions(ctx),
        Action::OpenNewTabDropdown => ctx.profiles_button.popup(),
        Action::OpenSettingsFile => open_settings_file(ctx.window.upgrade().as_ref()),
        Action::OpenSettings => {
            if let Some(window) = ctx.window.upgrade() {
                let weak = window.downgrade();
                crate::prefs::show(&window, settings, move || open_settings_file(weak.upgrade().as_ref()));
            }
        }
        Action::OpenAbout => crate::about::show(ctx.window.upgrade().as_ref()),
        Action::RenameTab => rename_tab(ctx),
        Action::TabColor => choose_tab_color(ctx, None),
        Action::CloseTab => {
            let Some(page) = tabs.selected_page() else { return false };
            tabs.close_page(&page);
        }
        Action::ToggleKeepRunning => {
            let Some(page) = tabs.selected_page() else { return false };
            toggle_keep_running(tabs, &page);
        }
        Action::CloseBackgroundTabs => {
            let closed = close_background_tabs();
            toast(&ctx.toasts, &format!("{closed} tab{} ended", if closed == 1 { "" } else { "s" }), 3);
        }
        Action::ToggleSidebar => {
            let show = !ctx.sidebar.is_visible();
            ctx.sidebar.set_visible(show);
            // Without the sidebar the tab row is back, unless it shows tabs only when there are several.
            let settings_now = current_settings();
            let several = ctx.tabs.n_pages() > 1 || settings_now.tabs_in_titlebar || settings_now.interaction.always_show_tabs;
            ctx.tab_bar.set_visible(!show && several);
            refresh_sidebar(tabs);
            if show {
                sidebar::refresh_background(&ctx.sidebar, background_sessions());
                refresh_recent_sessions(&ctx.sidebar);
            }
        }
        // The rest act on the active terminal.
        _ => {
            let Some(pane) = pane else { return false };
            match action {
                Action::ToggleMarkMode => pane.toggle_mark_mode(),
                Action::Copy => pane.copy_selection(),
                Action::Paste => pane.paste_clipboard(),
                Action::ScrollUp => pane.scroll_lines(1),
                Action::ScrollDown => pane.scroll_lines(-1),
                Action::ScrollUpPage => pane.scroll_pages(1),
                Action::ScrollDownPage => pane.scroll_pages(-1),
                Action::ScrollToTop => pane.scroll_to_top(),
                Action::ScrollToBottom => pane.scroll_to_bottom(),
                Action::SelectAll => pane.select_all(),
                Action::ClearBuffer => pane.clear_buffer(),
                Action::PrevFailedCommand => return pane.jump_to_failed_command(false),
                Action::NextFailedCommand => return pane.jump_to_failed_command(true),
                Action::PrevPrompt => return pane.jump_to_prompt(false),
                Action::NextPrompt => return pane.jump_to_prompt(true),
                Action::SelectPrevOutput => return pane.select_output(false),
                Action::SelectNextOutput => return pane.select_output(true),
                Action::AdjustFontSize(points) => pane.adjust_font_size(points),
                Action::ResetFontSize => pane.reset_font_size(),
                _ => return false,
            }
        }
    }
    true
}

fn install_style() {
    let Some(display) = gdk::Display::default() else { return };
    let provider = gtk::CssProvider::new();
    provider.load_from_string(STYLE);
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

/// The header bar's main menu: what a menu is for, the rest being in the command palette.
fn main_menu() -> gio::Menu {
    let item = |menu: &gio::Menu, label: &str, action: Action| {
        let item = gio::MenuItem::new(Some(label), None);
        item.set_action_and_target_value(Some("win.run"), Some(&action.id().to_variant()));
        menu.append_item(&item);
    };
    let menu = gio::Menu::new();
    let windows = gio::Menu::new();
    item(&windows, "New Window", Action::NewWindow);
    item(&windows, "Command Palette", Action::CommandPalette);
    item(&windows, "Sidebar", Action::ToggleSidebar);
    item(&windows, "Full Screen", Action::ToggleFullscreen);
    item(&windows, "Focus Mode", Action::ToggleFocusMode);
    item(&windows, "Zoom Pane", Action::TogglePaneZoom);
    item(&windows, "Broadcast Input", Action::ToggleBroadcastInput);
    item(&windows, "Quake Window", Action::QuakeMode);
    menu.append_section(None, &windows);
    let sessions = gio::Menu::new();
    item(&sessions, "Keep Tab Running in the Background", Action::ToggleKeepRunning);
    item(&sessions, "Close Background Tabs", Action::CloseBackgroundTabs);
    item(&sessions, "Attach to tmux", Action::AttachTmux);
    item(&sessions, "Attach to tmux on This Host", Action::AttachTmuxOnHost);
    item(&sessions, "Attach to Kept Sessions on This Host", Action::AttachSessionsOnHost);
    item(&sessions, "Attach to screen", Action::AttachScreen);
    menu.append_section(None, &sessions);
    let settings = gio::Menu::new();
    item(&settings, "Preferences", Action::OpenSettings);
    item(&settings, "Open Settings File", Action::OpenSettingsFile);
    item(&settings, "About smarterterm", Action::OpenAbout);
    menu.append_section(None, &settings);
    menu
}

/// The dropdown next to "+": what `newTabMenu` lays out, which is one entry per profile unless
/// the settings say otherwise.
fn profile_menu(settings: &Settings) -> gio::Menu {
    let names: Vec<&str> = settings.profiles.iter().map(|profile| profile.name.as_str()).collect();
    menu_of(&settings.new_tab_menu, &names)
}

/// A menu of new-tab entries as the settings lay them out: profiles, folders as menus of
/// their own, actions, and a line wherever the layout has a separator.
fn menu_of(entries: &[st_settings::NewTabEntry], names: &[&str]) -> gio::Menu {
    use st_settings::NewTabEntry;
    let menu = gio::Menu::new();
    // A line is drawn between the sections of a menu: a separator starts a new one.
    let parts: Vec<&[NewTabEntry]> = entries.split(|entry| *entry == NewTabEntry::Separator).collect();
    let sectioned = parts.len() > 1;
    for part in parts {
        let into = if sectioned { gio::Menu::new() } else { menu.clone() };
        for entry in part {
            match entry {
                NewTabEntry::Profile(index) => {
                    let item = gio::MenuItem::new(Some(names.get(*index).copied().unwrap_or("Profile")), None);
                    item.set_action_and_target_value(Some("win.new-tab"), Some(&(*index as i32).to_variant()));
                    into.append_item(&item);
                }
                NewTabEntry::Folder { name, entries } => into.append_submenu(Some(name), &menu_of(entries, names)),
                NewTabEntry::Action { action, name } => {
                    let title = name.clone().unwrap_or_else(|| action.title(names));
                    let item = gio::MenuItem::new(Some(&title), None);
                    item.set_action_and_target_value(Some("win.run"), Some(&action.id().to_variant()));
                    into.append_item(&item);
                }
                NewTabEntry::Separator => {}
            }
        }
        if sectioned && into.n_items() > 0 {
            menu.append_section(None, &into);
        }
    }
    menu
}

/// Open a window. Its first tab runs `command` if given (from the command line), else the
/// default profile.
pub fn open(app: &adw::Application, settings: &Rc<Settings>, command: Option<Command>) {
    open_window(app, settings, command, false, None);
}

/// Open a window with what a line of start-up commands asks for (`smarterterm new-tab … ;
/// split-pane …`) instead of one tab of the default profile.
pub fn open_with(app: &adw::Application, settings: &Rc<Settings>, actions: &[st_settings::startup::StartupAction]) {
    open_window(app, settings, None, false, Some(actions));
}

thread_local! {
    /// No window has been opened yet in this run: the first one takes `startupActions`.
    static FIRST_WINDOW: Cell<bool> = const { Cell::new(true) };
}

/// Carry out start-up commands in a window that has no tab yet. Returns whether it has one
/// now: commands that open nothing leave the window to its default tab.
fn run_startup(tabs: &adw::TabView, settings: &Settings, actions: &[st_settings::startup::StartupAction]) -> bool {
    run_startup_beside(tabs, settings, actions, None)
}

/// As [`run_startup`], in a window that may have tabs already: a split before any tab or pane
/// was made splits `beside` (the active pane, for an action asked for from a key).
fn run_startup_beside(tabs: &adw::TabView, settings: &Settings, actions: &[st_settings::startup::StartupAction], beside: Option<TerminalView>) -> bool {
    use st_settings::startup::{Start, StartupAction};
    // The profile and command of a new tab or pane. A profile that is not there is said, and
    // the default takes its place.
    let started = |start: &Start| {
        let named = start.profile.as_deref().map(|name| (name, settings.profiles.iter().chain(&settings.hidden_profiles).find(|profile| profile.name == name)));
        if let Some((name, None)) = named
            && let Some(toasts) = tabs.ancestor(adw::ToastOverlay::static_type()).and_downcast::<adw::ToastOverlay>()
        {
            toast(&toasts, &format!("There is no profile \"{name}\"; the default is used"), 10);
        }
        let profile = named.and_then(|(_, found)| found).unwrap_or(settings.default_profile());
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let directory = start.directory.as_ref().map(|dir| match (dir.strip_prefix("~"), &home) {
            (Ok(rest), Some(home)) => home.join(rest),
            _ => dir.clone(),
        });
        let command = match start.command.split_first() {
            Some((program, arguments)) => {
                let mut command = Command::new(program.as_str()).args(arguments.iter().cloned());
                command.cwd = directory.or_else(|| profile.starting_directory.clone());
                with_control_socket(command)
            }
            None => command_for(profile, directory),
        };
        (profile, command)
    };
    let mut last: Option<TerminalView> = beside;
    for action in actions {
        match action {
            StartupAction::FocusTab(index) => {
                if (*index as i32) < tabs.n_pages() {
                    let page = tabs.nth_page(*index as i32);
                    tabs.set_selected_page(&page);
                    last = active_pane_of(&page).or(last);
                }
            }
            // A split with nothing to split is a tab.
            StartupAction::SplitPane { down, start } if last.is_some() => {
                let (profile, command) = started(start);
                let beside = last.clone().expect("checked");
                if let Some(new) = new_terminal(tabs, &command, &options_for(settings, profile)) {
                    panes::split(&beside, &new, if *down { Split::Down } else { Split::Right });
                    // The window has no size yet: the halves are made equal when it has.
                    if let Some(paned) = new.parent().and_downcast::<gtk::Paned>() {
                        let placed = Cell::new(false);
                        paned.connect_max_position_notify(move |paned| {
                            if paned.max_position() > 0 && !placed.replace(true) {
                                let whole = if paned.orientation() == gtk::Orientation::Vertical { paned.height() } else { paned.width() };
                                paned.set_position(whole / 2);
                            }
                        });
                    }
                    panes::focus_later(&new);
                    last = Some(new);
                }
            }
            StartupAction::NewTab(start) | StartupAction::SplitPane { start, .. } => {
                let (profile, command) = started(start);
                let title = start.title.as_deref().or_else(|| profile.ssh.as_ref().filter(|_| start.command.is_empty()).map(|host| host.name.as_str()));
                last = open_tab(tabs, &command, &options_for(settings, profile), title, false).or(last);
            }
        }
    }
    tabs.n_pages() > 0
}

thread_local! {
    /// The quake window of this process, if it has one.
    static QUAKE: RefCell<glib::WeakRef<adw::ApplicationWindow>> = RefCell::new(glib::WeakRef::new());
}

/// The quake window, while there is one.
pub(crate) fn quake_window() -> Option<adw::ApplicationWindow> {
    QUAKE.with_borrow(|quake| quake.upgrade())
}

/// Show the quake window, or hide it when it is the window in front: a terminal as wide as
/// the screen and half as high, without a title bar, that stays open (with what runs in it)
/// while it is out of view. `token` is the desktop's leave to come to the front, when the
/// request came from a shortcut of the desktop's; without one, a window that is on view but
/// behind is taken out of view and shown anew, which is what brings it forward. Says what
/// was done.
///
/// Where the window appears is the desktop's decision: on Wayland a program cannot place its
/// own windows.
pub(crate) fn toggle_quake(app: &adw::Application, settings: &Rc<Settings>, token: Option<&str>) -> &'static str {
    let Some(window) = quake_window() else {
        open_window(app, settings, None, true, None);
        return "opened";
    };
    if window.is_visible() && window.is_active() {
        hide_quake(&window);
        return "hidden";
    }
    match token {
        Some(token) => window.set_startup_id(token),
        // On view but behind another program's window, and asked for without the desktop's
        // leave: Wayland lets no program bring its own window forward, and the request would
        // do nothing. A window newly shown is put in front, so it goes out of view first.
        None if window.is_visible() => hide_quake(&window),
        None => {}
    }
    window.present();
    let tabs = windows().into_iter().find(|handle| handle.window == window).map(|handle| handle.tabs);
    if let Some(pane) = tabs.as_ref().and_then(active_pane) {
        panes::focus_later(&pane);
    }
    "shown"
}

/// Take the quake window out of view, and its surface with it. GTK would keep the surface for
/// the next time, and a compositor that has not yet let go of its last picture refuses a
/// window shown again on it ("already has a buffer committed"), which ends the program: it
/// happened when the window was shown again within a few hundredths of a second.
fn hide_quake(window: &adw::ApplicationWindow) {
    window.set_visible(false);
    gtk::prelude::WidgetExt::unrealize(window);
}

fn open_window(
    app: &adw::Application,
    settings: &Rc<Settings>,
    command: Option<Command>,
    quake: bool,
    actions: Option<&[st_settings::startup::StartupAction]>,
) {
    let first = FIRST_WINDOW.replace(false);
    // The first window brings the settings read at start; later ones use what is in force.
    SETTINGS.with_borrow_mut(|current| {
        if current.is_none() {
            *current = Some(settings.clone());
        }
    });
    let settings = &current_settings();
    apply_animations(settings);
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
    install_style();

    let tabs = adw::TabView::new();
    let new_tab = gtk::Button::builder()
        .icon_name(if settings.tabs_in_titlebar { "list-add-symbolic" } else { "tab-new-symbolic" })
        .tooltip_text("New tab (Ctrl+Shift+T)")
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    let profiles = gtk::MenuButton::builder()
        .icon_name("pan-down-symbolic")
        .tooltip_text("New tab with a profile (Ctrl+Shift+1…9)")
        .menu_model(&profile_menu(settings))
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    // Two layouts. By default Ubuntu's Terminal's: a header bar with the new-tab buttons at the
    // left, the window's title in the middle, search and the main menu at the right, and under
    // it a row of tabs that share its width, hidden while there is one tab. With
    // `showTabsInTitlebar`, Windows Terminal's: tabs from the left of the title bar, "+" and the
    // profile menu after the last tab, then space to drag the window by.
    let (top_bars, tab_bar, window_title): (Vec<gtk::Widget>, adw::TabBar, Option<adw::WindowTitle>) = if settings.tabs_in_titlebar {
        let tab_bar = adw::TabBar::builder().view(&tabs).autohide(false).expand_tabs(settings.interaction.equal_tabs.unwrap_or(false)).build();
        let strip = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        strip.append(&tab_bar);
        strip.append(&new_tab);
        strip.append(&profiles);
        strip.append(&gtk::Box::builder().hexpand(true).build());
        strip.append(&gtk::WindowControls::new(gtk::PackType::End));
        let title_bar = gtk::WindowHandle::builder().child(&strip).css_classes(["titlebar"]).build();
        (vec![title_bar.upcast()], tab_bar, None)
    } else {
        let title = adw::WindowTitle::new("smarterterm", "");
        let header = adw::HeaderBar::builder().title_widget(&title).build();
        header.pack_start(&new_tab);
        header.pack_start(&profiles);
        let menu = gtk::MenuButton::builder()
            .icon_name("open-menu-symbolic")
            .tooltip_text("Main menu")
            .menu_model(&main_menu())
            .primary(true)
            .build();
        header.pack_end(&menu);
        let find = gtk::Button::builder()
            .icon_name("system-search-symbolic")
            .tooltip_text("Find (Ctrl+Shift+F)")
            .action_name("win.run")
            .action_target(&Action::Find.id().to_variant())
            .build();
        header.pack_end(&find);
        // Shown only with more than one tab, as `autohide` would, but at once: its sliding in
        // would resize every terminal row by row while a program (screen, say) is starting.
        let tab_bar = adw::TabBar::builder().view(&tabs).autohide(false).expand_tabs(settings.interaction.equal_tabs.unwrap_or(true)).visible(false).build();
        for signal in ["page-attached", "page-detached"] {
            tabs.connect_local(signal, false, glib::clone!(
                #[weak]
                tab_bar,
                #[upgrade_or]
                None,
                move |values| {
                    let tabs = values[0].get::<adw::TabView>().ok()?;
                    let sidebar = tab_bar.root().and_then(|root| find_named(root.upcast_ref(), "st-sidebar")).is_some_and(|side| side.is_visible());
                    tab_bar.set_visible((tabs.n_pages() > 1 || current_settings().interaction.always_show_tabs) && !sidebar);
                    None
                }
            ));
        }
        (vec![header.upcast(), tab_bar.clone().upcast()], tab_bar, Some(title))
    };

    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&tabs));
    // The command palette floats over the terminals.
    let palette = CommandPalette::new(settings);
    let content = gtk::Overlay::builder().child(&toasts).build();
    content.add_overlay(palette.widget());
    // So does the search box, at the top right as in Windows Terminal.
    let search = SearchBar::new();
    content.add_overlay(search.widget());
    // The status bar, as in upstream: the error indicator sits at its left.
    let status = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .name("st-statusbar")
        .css_classes(["statusbar"])
        .build();
    let agent_button = gtk::Button::builder()
        .icon_name("view-dual-symbolic")
        .tooltip_text("Agent pane (Ctrl+Shift+.)")
        .css_classes(["flat"])
        .build();
    status.append(&agent_button);
    // The error indicator is a button: pressing it asks the agent about the failure.
    let pill_content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    pill_content.append(&gtk::Image::builder().icon_name("dialog-warning-symbolic").name("st-status-icon").build());
    pill_content.append(&gtk::Label::builder().name("st-status-text").build());
    let pill = gtk::Button::builder()
        .child(&pill_content)
        .name("st-status-pill")
        .css_classes(["flat", "pill"])
        .focus_on_click(false)
        .visible(false)
        .build();
    status.append(&pill);
    // At the right: which agent this tab talks to.
    status.append(&gtk::Box::builder().hexpand(true).build());
    status.append(&gtk::Label::builder().name("st-agent-label").css_classes(["dim-label"]).build());
    // And, as in upstream's status bar, a way to the agent's sessions.
    let sessions_button = gtk::Button::builder()
        .icon_name("view-list-symbolic")
        .tooltip_text("The agent's sessions (Ctrl+Shift+/)")
        .name("st-sessions-button")
        .css_classes(["flat"])
        .focus_on_click(false)
        .build();
    status.append(&sessions_button);

    // The sidebar, when shown, lists the tabs at the left and the tab strip goes away.
    let side = sidebar::build(
        &tabs,
        glib::clone!(
            #[weak]
            tabs,
            move |id| open_background_session(&tabs, &id)
        ),
        glib::clone!(
            #[weak]
            tabs,
            move |id| open_recent_session(&tabs, &id)
        ),
    );
    side.set_widget_name("st-sidebar");
    // Background sessions come and go with other windows: looked for every few seconds while
    // the sidebar shows (asking each session host costs a connection, too much for every change).
    glib::timeout_add_local(
        BACKGROUND_EVERY,
        glib::clone!(
            #[weak]
            side,
            #[upgrade_or]
            glib::ControlFlow::Break,
            move || {
                if side.is_visible() {
                    sidebar::refresh_background(&side, background_sessions());
                    // The agent's sessions cost a run of its helper: asked for less often.
                    let turn = RECENT_TURN.replace(RECENT_TURN.get().wrapping_add(1));
                    if turn.is_multiple_of(RECENT_EVERY) {
                        refresh_recent_sessions(&side);
                    }
                }
                glib::ControlFlow::Continue
            }
        ),
    );
    let body = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    body.append(&side);
    content.set_hexpand(true);
    body.append(&content);
    for signal in ["page-attached", "page-detached", "page-reordered"] {
        tabs.connect_local(signal, true, glib::clone!(
            #[weak]
            tabs,
            #[upgrade_or]
            None,
            move |_| {
                // After the change has been made, not during it.
                glib::idle_add_local_once(glib::clone!(
                    #[weak]
                    tabs,
                    move || refresh_sidebar(&tabs)
                ));
                None
            }
        ));
    }

    let layout = adw::ToolbarView::new();
    for bar in &top_bars {
        layout.add_top_bar(bar);
    }
    layout.add_bottom_bar(&status);
    layout.set_content(Some(&body));

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("smarterterm")
        .default_width(900)
        .default_height(560)
        .content(&layout)
        .build();
    // Added to GTK's own classes, not in their place: without `background` the window paints
    // no background of its own, and the desktop shows through wherever nothing else is drawn.
    window.add_css_class("smarterterm");
    see_through(&window, settings);
    if quake {
        QUAKE.with_borrow(|slot| slot.set(Some(&window)));
        window.add_css_class("quake");
        // Across the screen, and no title bar: the tab strip shows once there are two tabs.
        let monitor = gdk::Display::default().and_then(|display| display.monitors().item(0)).and_downcast::<gdk::Monitor>();
        if let Some(area) = monitor.map(|monitor| monitor.geometry()) {
            let share = f64::from(settings.quake_height_percent) / 100.0;
            window.set_default_size(area.width(), ((area.height() as f64 * share) as i32).max(200));
        }
        if !settings.tabs_in_titlebar && let Some(header) = top_bars.first() {
            header.set_visible(false);
        }
        // With `quakeHideOnFocusLoss`, it goes out of view when another window gets the
        // keyboard (the setting is looked at each time: it can change while the window lives).
        window.connect_is_active_notify(|window| {
            if !window.is_active() && window.is_visible() && current_settings().quake_hide_on_focus_loss {
                hide_quake(window);
            }
        });
    }
    if settings.tabs_in_titlebar {
        window.add_css_class("tabs-in-titlebar");
    }
    // The header bar's title is the tab's, as in Ubuntu's Terminal.
    if let Some(title) = window_title.clone() {
        let binding: Rc<RefCell<Option<glib::Binding>>> = Rc::default();
        tabs.connect_selected_page_notify(move |tabs| {
            if let Some(old) = binding.take() {
                old.unbind();
            }
            match tabs.selected_page().filter(|_| current_settings().interaction.terminal_title_in_titlebar) {
                Some(page) => {
                    binding.replace(Some(page.bind_property("title", &title, "title").sync_create().build()));
                }
                None => title.set_title("smarterterm"),
            }
        });
    }

    new_tab.connect_clicked(glib::clone!(
        #[weak]
        tabs,
        move |_| {
            let settings = current_settings();
            add_profile_tab(&tabs, &settings, settings.default_profile());
        }
    ));
    let new_tab_action = gio::SimpleAction::new("new-tab", Some(glib::VariantTy::INT32));
    new_tab_action.connect_activate(glib::clone!(
        #[weak]
        tabs,
        move |_, index| {
            let settings = current_settings();
            let index = index.and_then(|v| v.get::<i32>()).unwrap_or(0) as usize;
            if let Some(profile) = settings.profiles.get(index) {
                add_profile_tab(&tabs, &settings, profile);
            }
        }
    ));
    window.add_action(&new_tab_action);

    // Closing a tab stops every program in it, unless it is kept running in the background.
    tabs.connect_close_page(|tabs, page| {
        let closed = pane_root(page).map_or(0, |root| tab_id(&root));
        let terminals = panes::terminals(&page.child());
        let hosted = !terminals.is_empty() && terminals.iter().filter(|pane| !pane.has_css_class(AGENT_PANE)).all(crate::hosted::is_hosted);
        if crate::kept::is_marked(closed) && !hosted {
            // Put aside with its programs running, to be shown again from the sidebar.
            let cwd = active_pane_of(page).and_then(|pane| pane.working_directory());
            crate::kept::put_aside(crate::kept::Kept { id: closed, title: page.title().to_string(), cwd, content: page.child() });
            crate::control::emit("tab_kept", json!({ "tab_id": closed.to_string(), "window_id": window_id(tabs).to_string() }));
            tabs.close_page_finish(page, true);
            refresh_background_everywhere();
            return glib::Propagation::Stop;
        }
        // Kept running with its programs under session hosts: they are let go, and run on there.
        let keep_hosted = crate::kept::is_marked(closed) && hosted;
        // A tab whose programs still ran can be opened again (not a tmux session's or a host's
        // kept sessions: those are still there to attach to).
        let live: Vec<&TerminalView> = terminals.iter().filter(|pane| !pane.has_css_class(AGENT_PANE)).collect();
        if !keep_hosted && !live.is_empty() && live.iter().all(|pane| worth_reopening(pane))
            && let Some(panes) = pane_root(page).and_then(|root| root.child()).and_then(|content| closed_layout(&content))
        {
            let name = TAB_NAMES.with_borrow(|names| names.get(&closed).cloned());
            let color = TAB_COLORS.with_borrow(|colors| colors.get(&closed).map(st_settings::Color::hex));
            remember_closed(Closed::Tab(SavedTab { name, color, panes }));
        }
        crate::kept::unmark(closed);
        crate::control::emit("tab_closed", json!({ "tab_id": closed.to_string(), "window_id": window_id(tabs).to_string() }));
        GIVEN_TITLES.with_borrow_mut(|titles| titles.remove(&closed));
        BROADCASTING.with_borrow_mut(|tabs| tabs.remove(&closed));
        TASK_TABS.with_borrow_mut(|tabs| tabs.remove(&closed));
        TAB_NAMES.with_borrow_mut(|names| names.remove(&closed));
        TAB_COLORS.with_borrow_mut(|colors| colors.remove(&closed));
        FIX_STATES.with_borrow_mut(|states| states.remove(&closed));
        AGENTS.with_borrow_mut(|agents| agents.remove(&closed));
        USAGE.with_borrow_mut(|all| all.remove(&closed));
        SESSION_VIEWS.with_borrow_mut(|views| views.remove(&closed));
        // Closing a tab of a tmux session leaves the session: its programs run on in tmux.
        if panes::terminals(&page.child()).iter().any(crate::tmux::owns) {
            crate::tmux::detach(page);
        }
        for pane in panes::terminals(&page.child()) {
            if keep_hosted { pane.release() } else { pane.kill() }
        }
        tabs.close_page_finish(page, true);
        if keep_hosted {
            refresh_background_everywhere();
        }
        glib::Propagation::Stop
    });
    // A tab dragged here from another window: its terminals are this window's now.
    tabs.connect_page_attached(|tabs, page, _| {
        for pane in panes::terminals(&page.child()) {
            if !pane.has_css_class(AGENT_PANE) {
                wire_terminal(tabs, &pane);
            }
        }
        show_tab_color(page, &current_settings());
        refresh_sidebar(tabs);
    });
    tabs.connect_page_detached(|tabs, _, _| refresh_sidebar(tabs));
    // A tab dragged out of every window gets one of its own.
    tabs.connect_create_window(|tabs| app_of(tabs).and_then(|app| open_empty_window(&app)));
    watch_tab_drags(&window);
    // The last tab takes the window with it.
    tabs.connect_n_pages_notify(glib::clone!(
        #[weak]
        window,
        move |tabs| {
            if tabs.n_pages() == 0 {
                window.close();
            }
        }
    ));
    // Switching tabs shows that tab's title on the window and returns focus to its pane.
    tabs.connect_selected_page_notify(glib::clone!(
        #[weak]
        window,
        #[weak]
        search,
        move |tabs| {
            let Some(page) = tabs.selected_page() else { return };
            window.set_title(Some(&window_title_for(&page.title())));
            let selected = pane_root(&page).map_or(0, |root| tab_id(&root));
            crate::control::emit("tab_changed", json!({ "tab_id": selected.to_string(), "window_id": window_id(tabs).to_string() }));
            refresh_status(tabs);
            // A search belongs to the pane it was started in.
            search.close();
            // Coming back to a tab is seeing how its programs' work ended.
            let acknowledged = panes::terminals(&page.child()).iter().filter(|pane| pane.acknowledge_status()).count();
            if acknowledged > 0 {
                refresh_sidebar(tabs);
            }
            let terminals = panes::terminals(&page.child());
            if !terminals.iter().any(|pane| pane.has_focus())
                && let Some(pane) = active_pane(tabs)
            {
                panes::focus_later(&pane);
            }
        }
    ));
    window.connect_close_request(glib::clone!(
        #[weak]
        tabs,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |window| {
            // Tabs kept running: put aside if another window is left; the last window asks first,
            // since what is put aside lives only as long as this process.
            let kept: Vec<adw::TabPage> = (0..tabs.n_pages())
                .map(|index| tabs.nth_page(index))
                .filter(|page| pane_root(page).is_some_and(|root| crate::kept::is_marked(tab_id(&root))))
                .collect();
            let last = windows().len() <= 1;
            if last && (!kept.is_empty() || crate::kept::count() > 0) && !CLOSING_ANYWAY.get() {
                confirm_closing_kept(window.upcast_ref(), kept.len() + crate::kept::count());
                return glib::Propagation::Stop;
            }
            // warning.confirmCloseAllTabs: a window with several tabs asks first.
            if tabs.n_pages() > 1 && current_settings().interaction.confirm_close_all_tabs && !CLOSING_ANYWAY.get() {
                confirm_closing_tabs(window.upcast_ref(), tabs.n_pages() as usize);
                return glib::Propagation::Stop;
            }
            if !last {
                for page in &kept {
                    tabs.close_page(page);
                }
            } else {
                for page in &kept {
                    if let Some(root) = pane_root(page) {
                        crate::kept::unmark(tab_id(&root));
                    }
                }
                for kept in crate::kept::take_all() {
                    for pane in panes::terminals(&kept.content) {
                        pane.kill();
                    }
                }
            }
            // Remember the window before its programs go, if the settings ask for that.
            // (Not the quake window: it is not what "the last window" means.)
            if current_settings().restore_layout
                && let Some(window) = window.downcast_ref::<adw::ApplicationWindow>()
                && quake_window().as_ref() != Some(window)
            {
                layout::save(&snapshot(window, &tabs));
            }
            // Programs that can outlive the window are let go, the others end.
            for pane in panes::terminals(&tabs) {
                pane.release();
            }
            glib::Propagation::Proceed
        }
    ));

    let ctx = Rc::new(Ctx {
        app: app.downgrade(),
        window: window.downgrade(),
        toasts: toasts.clone(),
        tabs: tabs.clone(),
        profiles_button: profiles,
        tab_bar: tab_bar.clone(),
        sidebar: side.clone(),
        palette: palette.clone(),
        search: search.clone(),
        window_title,
        switching: Cell::new(false),
        chord_held: Cell::new(false),
        recent: RefCell::new(Vec::new()),
    });
    tabs.connect_selected_page_notify(glib::clone!(
        #[weak]
        ctx,
        move |tabs| {
            if let Some(id) = tabs.selected_page().and_then(|page| pane_root(&page)).map(|root| tab_id(&root)) {
                let mut recent = ctx.recent.borrow_mut();
                recent.retain(|had| *had != id);
                recent.insert(0, id);
            }
        }
    ));
    CONTEXTS.with_borrow_mut(|contexts| contexts.push(Rc::downgrade(&ctx)));
    // The header bar's buttons and main menu run actions by their ids (`Terminal.Find`).
    let run_action = gio::SimpleAction::new("run", Some(glib::VariantTy::STRING));
    run_action.connect_activate(glib::clone!(
        #[weak]
        ctx,
        move |_, id| {
            if let Some(action) = id.and_then(|v| v.get::<String>()).and_then(|id| Action::from_id(&id)) {
                run(&ctx, action);
            }
        }
    ));
    window.add_action(&run_action);

    // The tab's own right-click menu: keeping it running, its colour, and closing it.
    let tab_menu = gio::Menu::new();
    tabs.set_menu_model(Some(&tab_menu));
    let menu_page: Rc<RefCell<Option<adw::TabPage>>> = Rc::default();
    tabs.connect_setup_menu(glib::clone!(
        #[strong]
        tab_menu,
        #[strong]
        menu_page,
        move |_, page| {
            menu_page.replace(page.cloned());
            let Some(page) = page else { return };
            tab_menu.remove_all();
            let kept = pane_root(page).is_some_and(|root| crate::kept::is_marked(tab_id(&root)));
            tab_menu.append(Some(if kept { "Stop Keeping It Running" } else { "Keep Running in the Background" }), Some("win.keep-menu-tab"));
            tab_menu.append(Some("Colour\u{2026}"), Some("win.color-menu-tab"));
            tab_menu.append(Some("Close Tab"), Some("win.close-menu-tab"));
        }
    ));
    let color_menu_tab = gio::SimpleAction::new("color-menu-tab", None);
    color_menu_tab.connect_activate(glib::clone!(
        #[weak]
        ctx,
        #[strong]
        menu_page,
        move |_, _| choose_tab_color(&ctx, menu_page.borrow().clone())
    ));
    window.add_action(&color_menu_tab);
    let keep_menu_tab = gio::SimpleAction::new("keep-menu-tab", None);
    keep_menu_tab.connect_activate(glib::clone!(
        #[weak]
        tabs,
        #[strong]
        menu_page,
        move |_, _| {
            if let Some(page) = menu_page.borrow().clone() {
                toggle_keep_running(&tabs, &page);
            }
        }
    ));
    window.add_action(&keep_menu_tab);
    let close_menu_tab = gio::SimpleAction::new("close-menu-tab", None);
    close_menu_tab.connect_activate(glib::clone!(
        #[weak]
        tabs,
        #[strong]
        menu_page,
        move |_, _| {
            if let Some(page) = menu_page.borrow().clone() {
                tabs.close_page(&page);
            }
        }
    ));
    window.add_action(&close_menu_tab);
    // A new window says so if tabs are waiting in the background.
    match crate::kept::count() {
        0 => {}
        1 => toast(&toasts, "A tab is kept running in the background: it is in the sidebar (Ctrl+Shift+S)", 6),
        n => toast(&toasts, &format!("{n} tabs are kept running in the background: they are in the sidebar (Ctrl+Shift+S)"), 6),
    }
    search.connect_closed(glib::clone!(
        #[weak]
        ctx,
        move || {
            if let Some(pane) = active_pane(&ctx.tabs) {
                panes::focus_later(&pane);
            }
        }
    ));
    // The palette holds the context weakly: the context owns the palette.
    palette.connect_run(glib::clone!(
        #[weak]
        ctx,
        move |action| {
            run(&ctx, action);
        }
    ));
    palette.connect_ask(glib::clone!(
        #[weak]
        ctx,
        move |task| delegate(&ctx, task)
    ));
    palette.connect_closed(glib::clone!(
        #[weak]
        ctx,
        move || {
            ctx.switching.set(false);
            if let Some(pane) = active_pane(&ctx.tabs) {
                panes::focus_later(&pane);
            }
        }
    ));

    agent_button.connect_clicked(glib::clone!(
        #[weak]
        ctx,
        move |_| toggle_agent_pane(&ctx)
    ));
    sessions_button.connect_clicked(glib::clone!(
        #[weak]
        ctx,
        move |_| {
            run(&ctx, Action::ToggleAgentSessions);
        }
    ));
    pill.connect_clicked(glib::clone!(
        #[weak]
        ctx,
        move |_| trigger_autofix(&ctx)
    ));
    // Any action by its id: what menus use.
    let run_action = gio::SimpleAction::new("run", Some(glib::VariantTy::STRING));
    run_action.connect_activate(glib::clone!(
        #[weak]
        ctx,
        move |_, id| {
            if let Some(action) = id.and_then(|v| v.get::<String>()).and_then(|id| Action::from_id(&id)) {
                run(&ctx, action);
            }
        }
    ));
    window.add_action(&run_action);
    // The output of the command at a place in the active pane: the context menu's entry.
    let select_output = gio::SimpleAction::new("select-output", Some(&<(f64, f64)>::static_variant_type()));
    select_output.connect_activate(glib::clone!(
        #[weak]
        ctx,
        move |_, place| {
            if let Some((x, y)) = place.and_then(|v| v.get::<(f64, f64)>())
                && let Some(pane) = active_pane(&ctx.tabs)
            {
                let applied = pane.select_output_at(x, y);
                crate::control::emit("user_action", json!({ "action": "select-output", "applied": applied, "window_id": window_id(&ctx.tabs).to_string() }));
            }
        }
    ));
    window.add_action(&select_output);

    // Bound keys are looked at before the terminal sees them.
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    // Letting go of the key that holds the list of tabs open goes to the tab selected in it.
    keys.connect_key_released(glib::clone!(
        #[weak]
        ctx,
        move |_, key, _, _| {
            let holds = matches!(key, gdk::Key::Control_L | gdk::Key::Control_R | gdk::Key::Alt_L | gdk::Key::Alt_R | gdk::Key::Meta_L | gdk::Key::Meta_R);
            if holds && ctx.switching.get() && ctx.palette.is_open() {
                ctx.palette.commit();
            }
        }
    ));
    keys.connect_key_pressed(move |controller, key, keycode, state| {
        // A dialog open in the window (the settings, a key being chosen) has the keyboard.
        if ctx.window.upgrade().is_some_and(|window| window.visible_dialog().is_some()) {
            return glib::Propagation::Proceed;
        }
        let chord = chord_for(controller, key, keycode, state);
        let Some(action) = current_settings().key_bindings.action_for(&chord) else {
            return glib::Propagation::Proceed;
        };
        // While the palette is open the keyboard belongs to it, except the key that closes it.
        if ctx.palette.is_open() && action != Action::CommandPalette {
            // The list of tabs is walked through with the keys that opened it.
            if ctx.switching.get() && matches!(action, Action::NextTab | Action::PrevTab) {
                ctx.palette.step(if action == Action::NextTab { 1 } else { -1 });
                return glib::Propagation::Stop;
            }
            return glib::Propagation::Proceed;
        }
        ctx.chord_held.set(chord.ctrl || chord.alt);
        let ran = run(&ctx, action);
        ctx.chord_held.set(false);
        if ran { glib::Propagation::Stop } else { glib::Propagation::Proceed }
    });
    window.add_controller(keys);

    let id = NEXT_WINDOW_ID.replace(NEXT_WINDOW_ID.get() + 1);
    WINDOWS.with_borrow_mut(|windows| {
        windows.push((id, window.downgrade(), tabs.downgrade()));
    });

    let profile = settings.default_profile();
    // A window asked to run nothing in particular can open as the last one was left.
    let empty = OPEN_EMPTY.get();
    let saved = (!empty && command.is_none() && settings.restore_layout && !quake).then(layout::load).flatten();
    let restored = saved.as_ref().is_some_and(|saved| {
        window.set_default_size(saved.width.clamp(300, 8000), saved.height.clamp(200, 8000));
        if saved.sidebar {
            side.set_visible(true);
            tab_bar.set_visible(false);
        }
        restore(&tabs, settings, saved)
    });
    // A default profile that opens in its tmux session does so in a new window too, unless
    // the session is already shown: this window then gets a plain shell on the host.
    // Start-up commands: those the window was opened with, else, for the first window of
    // this run that is asked to run nothing in particular, the settings' `startupActions`.
    let from_settings = (!empty && first && command.is_none() && !quake && !restored && !settings.startup_actions.is_empty()).then(|| settings.startup_actions.as_slice());
    let scripted = actions.or(from_settings).is_some_and(|actions| run_startup(&tabs, settings, actions));
    let in_session =
        !empty && command.is_none() && !restored && !scripted && crate::tmux::opens_in_session(settings, profile) && !crate::tmux::session_known(profile);
    let command = command.map(with_control_socket).unwrap_or_else(|| command_for(profile, None));
    if in_session {
        crate::tmux::open_in_session(&tabs, settings, profile, None);
    }
    if empty {
        // What it is opened for is moved in by the caller.
    } else if restored {
        refresh_sidebar(&tabs);
    } else if scripted || (in_session && tabs.n_pages() > 0) {
        // The connection's tab is there; the session's tabs follow.
    } else if open_tab(&tabs, &command, &options_for(settings, profile), None, false).is_none() {
        // The profile's program could not be started (the toast says why). A window with no
        // tab would be of no use: open a plain shell instead.
        let shell = std::env::var("SHELL").ok().filter(|shell| *shell != command.program).unwrap_or_else(|| "/bin/sh".into());
        add_tab(&tabs, &with_control_socket(Command::new(shell)), &options_for(settings, profile));
    }

    // How the window opens: the size asked for in cells (`initialCols`, `initialRows`), unless
    // it is the quake window or one opened as the last was left, and the launch mode.
    if let (Some((cols, rows)), false, false) = (settings.initial_size, restored, quake)
        && let Some(pane) = active_pane(&tabs)
    {
        // The window's natural size is that of a terminal of the natural grid with everything
        // round it; the difference in cells is added to that.
        let (cell_width, cell_height) = pane.cell_size();
        let (natural_cols, natural_rows) = st_gtk::NATURAL_GRID;
        let width = window.measure(gtk::Orientation::Horizontal, -1).1 as f32 + (f32::from(cols) - natural_cols as f32) * cell_width;
        // (In focus mode the title bar and the tabs are not there to make room for.)
        let hidden_bars: i32 = if settings.launch_mode.focus() {
            top_bars.iter().filter(|bar| bar.is_visible()).map(|bar| bar.measure(gtk::Orientation::Vertical, -1).1).sum()
        } else {
            0
        };
        let height = (window.measure(gtk::Orientation::Vertical, -1).1 - hidden_bars) as f32 + (f32::from(rows) - natural_rows as f32) * cell_height;
        window.set_default_size((width.ceil() as i32).max(200), (height.ceil() as i32).max(120));
        // That is an estimate made before anything is laid out. Once the pane has its real
        // size, what is missing or too much is made up for (not in a window that fills the
        // screen: its size is the screen's).
        glib::timeout_add_local_once(
            std::time::Duration::from_millis(250),
            glib::clone!(
                #[weak]
                window,
                #[weak]
                pane,
                move || {
                    let (has_rows, has_cols) = pane.grid();
                    let (more_cols, more_rows) = (i32::from(cols) - has_cols as i32, i32::from(rows) - has_rows as i32);
                    if (more_cols, more_rows) == (0, 0) || window.is_maximized() || window.is_fullscreen() {
                        return;
                    }
                    let (cell_width, cell_height) = pane.cell_size();
                    // From the size that was asked for, which is not always the size the
                    // window says it has (its own border may be counted in one and not the other).
                    let (asked_width, asked_height) = window.default_size();
                    let width = asked_width + (more_cols as f32 * cell_width).round() as i32;
                    let height = asked_height + (more_rows as f32 * cell_height).round() as i32;
                    window.set_default_size(width.max(200), height.max(120));
                }
            ),
        );
    }
    if !quake {
        if settings.launch_mode.maximized() {
            window.maximize();
        }
        if settings.launch_mode == st_settings::LaunchMode::Fullscreen {
            window.fullscreen();
        }
        if settings.launch_mode.focus() {
            set_focus_mode(&window, true);
        }
    }

    show_warnings(&toasts, settings);
    window.present();
}

/// Focus mode: the title bar and the tab strip out of the way, or back.
fn set_focus_mode(window: &adw::ApplicationWindow, on: bool) {
    if let Some(layout) = window.content().and_downcast::<adw::ToolbarView>() {
        layout.set_reveal_top_bars(!on);
    }
}

/// Whether the window is in focus mode.
pub(crate) fn focus_mode(window: &adw::ApplicationWindow) -> bool {
    window.content().and_downcast::<adw::ToolbarView>().is_some_and(|layout| !layout.reveals_top_bars())
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_shells_directory_url_is_read_as_a_path() {
        assert_eq!(path_of_file_url("file://box/home/u/my%20dir"), Some(std::path::PathBuf::from("/home/u/my dir")));
        assert_eq!(path_of_file_url("file:///tmp"), Some(std::path::PathBuf::from("/tmp")));
        assert_eq!(path_of_file_url("https://example.com/x"), None);
    }

    use super::{agent_label, options_for, path_of_file_url, status_line, url_encoded, usage_label};
    use serde_json::json;
    use st_gtk::{CursorShape, KeepOpen, ProgramState, ProgramStatus, Rgb};
    use st_settings::{Machine, Settings};

    #[test]
    fn a_selection_is_written_into_a_web_address_with_only_safe_bytes_as_they_are() {
        assert_eq!(url_encoded("rust-lang_1.0~x"), "rust-lang_1.0~x");
        assert_eq!(url_encoded("a b&c=d/e?"), "a%20b%26c%3Dd%2Fe%3F");
        assert_eq!(url_encoded("zażółć"), "za%C5%BC%C3%B3%C5%82%C4%87", "UTF-8, byte by byte");
        assert_eq!(url_encoded("%s"), "%25s", "a percent sign cannot become a placeholder");
    }

    #[test]
    fn a_programs_state_is_worded_for_the_sidebar() {
        let status = |state, kind: Option<&str>, message: Option<&str>| ProgramStatus {
            state,
            kind: kind.map(str::to_string),
            message: message.map(str::to_string),
        };
        let text = |s: &ProgramStatus| status_line(s).0;
        assert_eq!(text(&status(ProgramState::Working, None, None)), "Working");
        assert_eq!(text(&status(ProgramState::Blocked, None, None)), "Waiting for input");
        assert_eq!(text(&status(ProgramState::Blocked, Some("question"), None)), "Waiting for input");
        assert_eq!(text(&status(ProgramState::Blocked, Some("approval"), None)), "Waiting: approval");
        assert_eq!(text(&status(ProgramState::Done, None, Some("3 files"))), "Completed: 3 files");
        assert_eq!(text(&status(ProgramState::Error, None, None)), "Failed");
    }

    fn settings(json: &str) -> Settings {
        Settings::parse(json, &Machine::default())
    }

    #[test]
    fn a_profile_becomes_the_options_of_its_terminals() {
        let settings = settings(
            r##"{ "defaultProfile": "Box", "copyOnSelect": true, "rowsToScroll": 7,
                 "profiles": { "list": [ { "name": "Box", "cursorShape": "vintage", "cursorHeight": 40,
                    "opacity": 80, "closeOnExit": "never", "experimental.retroTerminalEffect": true,
                    "bellStyle": ["window"], "historySize": 1234, "foreground": "#102030",
                    "unfocusedAppearance": { "cursorShape": "emptyBox", "opacity": 50 } } ] } }"##,
        );
        let profile = settings.profiles.iter().find(|p| p.name == "Box").expect("the profile");
        let options = options_for(&settings, profile);
        assert_eq!(options.emulator.cursor, (CursorShape::Vintage(40), true));
        assert_eq!(options.emulator.scrollback, 1234);
        assert_eq!(options.emulator.palette.as_ref().unwrap().foreground, Rgb(0x10, 0x20, 0x30));
        assert_eq!(options.opacity, 0.8);
        assert_eq!(options.keep_open, KeepOpen::Always);
        assert!(options.retro);
        assert!(options.behaviour.copy_on_select && options.behaviour.rows_to_scroll == Some(7));
        assert!(options.behaviour.bell_flash && !options.behaviour.bell_sound && !options.behaviour.bell_tells);
        // Without the keyboard: what unfocusedAppearance says, and the profile's for the rest.
        let unfocused = options.unfocused.expect("an unfocused look");
        assert_eq!(unfocused.emulator.cursor, (CursorShape::EmptyBox, true));
        assert_eq!(unfocused.opacity, 0.5);
        assert_eq!(unfocused.emulator.palette.unwrap().foreground, Rgb(0x10, 0x20, 0x30));
        assert_eq!(unfocused.emulator.scrollback, 1234);
    }

    #[test]
    fn each_cursor_shape_of_the_settings_is_drawn_as_its_own() {
        for (name, shape) in [
            ("bar", CursorShape::Bar),
            ("underscore", CursorShape::Underline),
            ("doubleUnderscore", CursorShape::DoubleUnderline),
            ("filledBox", CursorShape::Block),
            ("emptyBox", CursorShape::EmptyBox),
            ("vintage", CursorShape::Vintage(25)),
        ] {
            let settings = settings(&format!(r#"{{ "profiles": {{ "defaults": {{ "cursorShape": "{name}" }} }} }}"#));
            let options = options_for(&settings, &settings.profiles[0]);
            assert_eq!(options.emulator.cursor.0, shape, "{name}");
            assert!(options.unfocused.is_none(), "no unfocused look unless asked for");
        }
    }

    #[test]
    fn usage_is_said_shortly_and_only_for_what_was_reported() {
        // As Claude's adapter reported it in a real session.
        let usage = json!({ "items": [
            { "display_kind": "context", "limit_decimal_text": "1000000", "metric_id": "acp.context.window", "unit_id": "token", "value_decimal_text": "52510" },
            { "display_kind": "billing", "metric_id": "acp.billing.cost", "unit_id": "USD", "value_decimal_text": "0.9116879" },
        ] });
        assert_eq!(usage_label(&usage).as_deref(), Some("context 53k of 1M (5%) · $0.91"));
        let no_limit = json!({ "items": [{ "display_kind": "context", "value_decimal_text": "640" }, { "display_kind": "other", "value_decimal_text": "3" }] });
        assert_eq!(usage_label(&no_limit).as_deref(), Some("context 640"));
        let euros = json!({ "items": [{ "display_kind": "billing", "unit_id": "EUR", "value_decimal_text": "1.5" }] });
        assert_eq!(usage_label(&euros).as_deref(), Some("1.50 EUR"));
        for nothing in [json!(null), json!({ "items": [] }), json!({ "items": [{ "display_kind": "context", "value_decimal_text": "soon" }] })] {
            assert_eq!(usage_label(&nothing), None, "{nothing}");
        }
    }

    #[test]
    fn the_agent_label_says_who_and_adds_the_state_only_when_it_matters() {
        assert_eq!(agent_label("Gemini CLI", "v0.68.0", "", "connected"), "Gemini CLI v0.68.0");
        assert_eq!(agent_label("Claude", "2.1", "opus", "connected"), "Claude 2.1 · opus");
        assert_eq!(agent_label("", "", "", "connecting"), "Agent connecting…");
        assert_eq!(agent_label("Codex", "", "", "failed"), "Codex · could not start");
        assert_eq!(agent_label("", "", "", ""), "");
    }
}
