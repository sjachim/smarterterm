//! A terminal window: tabs in the title bar, each tab a tree of panes.

use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use st_gtk::{CursorShape, EmulatorOptions, Palette, Rgb, TerminalOptions, TerminalView};
use st_pty::Command;
use st_settings::{Profile, Settings};

use crate::panes::{self, Direction, Removed, Split};

/// Pixels a pane edge moves per resize key press.
const RESIZE_STEP: i32 = 24;

const STYLE: &str = "
window.smarterterm .titlebar { background: #202020; min-height: 40px; }
window.smarterterm tabbar .box { background: transparent; box-shadow: none; padding: 0; min-height: 40px; }
window.smarterterm tabbar tab { min-height: 32px; margin: 6px 0 0 0; border-radius: 6px 6px 0 0; }
window.smarterterm tabbar tab:selected { background: #0c0c0c; }
window.smarterterm windowcontrols { margin: 0 6px; }
window.smarterterm paned > separator { background: #2b2b2b; min-width: 1px; min-height: 1px; }
";

/// What a profile runs. `cwd` is where the pane it is opened from currently is; without one the
/// profile's own starting directory applies.
fn command_for(profile: &Profile, cwd: Option<PathBuf>) -> Command {
    let (program, args) = profile.command().unwrap_or_else(|| {
        (std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into()), Vec::new())
    });
    let mut command = Command::new(program).args(args);
    command.cwd = cwd.or_else(|| profile.starting_directory.clone());
    command
}

/// How a profile's terminals look: its font, colour scheme, history size and cursor.
fn options_for(settings: &Settings, profile: &Profile) -> TerminalOptions {
    let scheme = settings.scheme(&profile.color_scheme);
    let rgb = |c: st_settings::Color| Rgb(c.0, c.1, c.2);
    // Windows Terminal's cursor names, mapped to the three shapes terminals have in common.
    let cursor = match profile.cursor_shape {
        st_settings::CursorShape::Bar => (CursorShape::Bar, true),
        st_settings::CursorShape::Underscore
        | st_settings::CursorShape::DoubleUnderscore
        | st_settings::CursorShape::Vintage => (CursorShape::Underline, true),
        st_settings::CursorShape::FilledBox | st_settings::CursorShape::EmptyBox => {
            (CursorShape::Block, true)
        }
    };
    TerminalOptions {
        font: format!("{} {}", profile.font.face, profile.font.size),
        emulator: EmulatorOptions {
            palette: Some(Palette {
                foreground: rgb(scheme.foreground),
                background: rgb(scheme.background),
                cursor: rgb(scheme.cursor),
                ansi: scheme.ansi.map(rgb),
            }),
            scrollback: profile.history_size,
            cursor,
        },
    }
}

/// What to show for a pane in its tab: the title its program set, else where it is.
fn title_for(pane: &TerminalView) -> String {
    let title = pane.title();
    if !title.is_empty() {
        return title;
    }
    pane.working_directory()
        .and_then(|dir| dir.file_name().map(|name| name.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "Terminal".into())
}

/// Show `pane`'s title on its tab, and on the window if that tab is the selected one.
fn show_title(tabs: &adw::TabView, pane: &TerminalView) {
    let Some(root) = panes::root_of(pane) else { return };
    let page = tabs.page(&root);
    let title = title_for(pane);
    page.set_title(&title);
    if tabs.selected_page().as_ref() == Some(&page)
        && let Some(window) = tabs.root().and_downcast::<gtk::Window>()
    {
        window.set_title(Some(&title));
    }
}

/// Start `command` in a new terminal wired to this window's tabs.
fn new_terminal(tabs: &adw::TabView, command: &Command, options: &TerminalOptions) -> Option<TerminalView> {
    let pane = match TerminalView::spawn(command, options) {
        Ok(pane) => pane,
        Err(err) => {
            eprintln!("smarterterm: {err:#}");
            return None;
        }
    };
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
    pane.connect_focused(glib::clone!(
        #[weak]
        tabs,
        #[weak]
        pane,
        move || show_title(&tabs, &pane)
    ));
    pane.connect_exited(glib::clone!(
        #[weak]
        tabs,
        #[weak]
        pane,
        move |_code| close_pane(&tabs, &pane)
    ));
    Some(pane)
}

fn add_tab(tabs: &adw::TabView, command: &Command, options: &TerminalOptions) {
    let Some(pane) = new_terminal(tabs, command, options) else { return };
    let root = adw::Bin::builder().child(&pane).build();
    let page = tabs.append(&root);
    page.set_title(&title_for(&pane));
    tabs.set_selected_page(&page);
    panes::focus_later(&pane);
}

/// Open a tab running a profile, in the directory of the pane the user is in.
fn add_profile_tab(tabs: &adw::TabView, settings: &Settings, profile: &Profile) {
    let cwd = active_pane(tabs).and_then(|pane| pane.working_directory());
    add_tab(tabs, &command_for(profile, cwd), &options_for(settings, profile));
}

/// The pane with the keyboard focus, else the first pane of the selected tab.
fn active_pane(tabs: &adw::TabView) -> Option<TerminalView> {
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
        });
    focused.or_else(|| panes::terminals(&tabs.selected_page()?.child()).into_iter().next())
}

/// Split the active pane; the new pane runs the default profile in the same directory.
fn split_active(tabs: &adw::TabView, settings: &Settings, how: Split) {
    let Some(active) = active_pane(tabs) else { return };
    let profile = settings.default_profile();
    let command = command_for(profile, active.working_directory());
    let Some(new) = new_terminal(tabs, &command, &options_for(settings, profile)) else { return };
    panes::split(&active, &new, how);
    panes::focus_later(&new);
}

/// Remove a pane and stop its program; a tab left without panes is closed.
fn close_pane(tabs: &adw::TabView, pane: &TerminalView) {
    // Already taken out of the tree: this is the program's exit arriving after the pane closed.
    let Some(root) = panes::root_of(pane) else { return };
    let page = tabs.page(&root);
    let removed = panes::remove(pane);
    pane.kill();
    match removed {
        Removed::FocusNext(next) => panes::focus_later(&next),
        Removed::TabEmpty => tabs.close_page(&page),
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

/// The digit of a number-row key, whether or not Shift turned it into its symbol (US layout).
fn number_key(key: gdk::Key) -> Option<usize> {
    let c = key.to_unicode()?;
    c.to_digit(10)
        .map(|d| d as usize)
        .or_else(|| "!@#$%^&*(".chars().position(|symbol| symbol == c).map(|i| i + 1))
        .filter(|&n| n >= 1)
}

/// Window-level shortcuts, with Windows Terminal's default bindings. Returns whether the key
/// was used; anything else goes on to the terminal.
fn shortcut(
    app: &adw::Application,
    tabs: &adw::TabView,
    settings: &Rc<Settings>,
    key: gdk::Key,
    state: gdk::ModifierType,
) -> bool {
    use gdk::Key as K;
    let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
    let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
    let alt = state.contains(gdk::ModifierType::ALT_MASK);

    match key {
        K::T | K::t if ctrl && shift && !alt => {
            add_profile_tab(tabs, settings, settings.default_profile());
        }
        K::N | K::n if ctrl && shift && !alt => open(app, settings, None),
        K::W | K::w if ctrl && shift && !alt => {
            if let Some(pane) = active_pane(tabs) {
                close_pane(tabs, &pane);
            }
        }
        K::Tab | K::ISO_Left_Tab if ctrl && !alt => select_relative(tabs, if shift { -1 } else { 1 }),
        K::Page_Down if ctrl && !shift && !alt => select_relative(tabs, 1),
        K::Page_Up if ctrl && !shift && !alt => select_relative(tabs, -1),
        K::plus | K::equal if alt && shift && !ctrl => split_active(tabs, settings, Split::Right),
        K::minus | K::underscore if alt && shift && !ctrl => split_active(tabs, settings, Split::Down),
        K::Left | K::Right | K::Up | K::Down if alt && !ctrl => {
            let direction = match key {
                K::Left => Direction::Left,
                K::Right => Direction::Right,
                K::Up => Direction::Up,
                _ => Direction::Down,
            };
            let Some(pane) = active_pane(tabs) else { return false };
            if shift {
                panes::resize(&pane, direction, RESIZE_STEP);
            } else {
                // With nothing on that side the key belongs to the shell (word movement).
                let Some(next) = panes::neighbour(&pane, direction) else { return false };
                next.grab_focus();
            }
        }
        K::F11 if !ctrl && !alt => {
            if let Some(window) = tabs.root().and_downcast::<gtk::Window>() {
                window.set_fullscreened(!window.is_fullscreen());
            }
        }
        _ => match number_key(key) {
            // Ctrl+Shift+1..9 opens a tab with that profile.
            Some(n) if ctrl && shift && !alt && n <= settings.profiles.len() => {
                add_profile_tab(tabs, settings, &settings.profiles[n - 1]);
            }
            // Ctrl+Alt+1..9 selects a tab by position.
            Some(n) if ctrl && alt && !shift && n as i32 <= tabs.n_pages() => {
                tabs.set_selected_page(&tabs.nth_page(n as i32 - 1));
            }
            _ => return false,
        },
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

/// The dropdown next to "+": one entry per profile.
fn profile_menu(settings: &Settings) -> gio::Menu {
    let menu = gio::Menu::new();
    for (index, profile) in settings.profiles.iter().enumerate() {
        let item = gio::MenuItem::new(Some(&profile.name), None);
        item.set_action_and_target_value(Some("win.new-tab"), Some(&(index as i32).to_variant()));
        menu.append_item(&item);
    }
    menu
}

/// Open a window. Its first tab runs `command` if given (from the command line), else the
/// default profile.
pub fn open(app: &adw::Application, settings: &Rc<Settings>, command: Option<Command>) {
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
    install_style();

    let tabs = adw::TabView::new();
    let tab_bar = adw::TabBar::builder().view(&tabs).autohide(false).expand_tabs(false).build();
    let new_tab = gtk::Button::builder()
        .icon_name("list-add-symbolic")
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
    // The title bar, as in Windows Terminal: tabs from the left, "+" and the profile menu after
    // the last tab, then empty space to drag the window by, and the window buttons.
    let strip = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    strip.append(&tab_bar);
    strip.append(&new_tab);
    strip.append(&profiles);
    strip.append(&gtk::Box::builder().hexpand(true).build());
    strip.append(&gtk::WindowControls::new(gtk::PackType::End));
    let title_bar = gtk::WindowHandle::builder().child(&strip).css_classes(["titlebar"]).build();

    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&tabs));
    let layout = adw::ToolbarView::new();
    layout.add_top_bar(&title_bar);
    layout.set_content(Some(&toasts));

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("smarterterm")
        .default_width(900)
        .default_height(560)
        .content(&layout)
        .css_classes(["smarterterm"])
        .build();

    new_tab.connect_clicked(glib::clone!(
        #[weak]
        tabs,
        #[strong]
        settings,
        move |_| add_profile_tab(&tabs, &settings, settings.default_profile())
    ));
    let new_tab_action = gio::SimpleAction::new("new-tab", Some(glib::VariantTy::INT32));
    new_tab_action.connect_activate(glib::clone!(
        #[weak]
        tabs,
        #[strong]
        settings,
        move |_, index| {
            let index = index.and_then(|v| v.get::<i32>()).unwrap_or(0) as usize;
            if let Some(profile) = settings.profiles.get(index) {
                add_profile_tab(&tabs, &settings, profile);
            }
        }
    ));
    window.add_action(&new_tab_action);

    // Closing a tab stops every program in it.
    tabs.connect_close_page(|tabs, page| {
        for pane in panes::terminals(&page.child()) {
            pane.kill();
        }
        tabs.close_page_finish(page, true);
        glib::Propagation::Stop
    });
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
        move |tabs| {
            let Some(page) = tabs.selected_page() else { return };
            window.set_title(Some(&page.title()));
            let terminals = panes::terminals(&page.child());
            if !terminals.iter().any(|pane| pane.has_focus())
                && let Some(first) = terminals.first()
            {
                panes::focus_later(first);
            }
        }
    ));
    window.connect_close_request(glib::clone!(
        #[weak]
        tabs,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_| {
            for pane in panes::terminals(&tabs) {
                pane.kill();
            }
            glib::Propagation::Proceed
        }
    ));

    // Shortcuts are looked at before the terminal sees the key.
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        app,
        #[weak]
        tabs,
        #[strong]
        settings,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, state| {
            if shortcut(&app, &tabs, &settings, key, state) {
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        }
    ));
    window.add_controller(keys);

    let profile = settings.default_profile();
    let command = command.unwrap_or_else(|| command_for(profile, None));
    add_tab(&tabs, &command, &options_for(settings, profile));

    // Problems in the settings file are shown, not just logged: the user may never see stderr.
    let file = settings.file.as_deref().map(|path| path.display().to_string()).unwrap_or_default();
    for warning in &settings.warnings {
        eprintln!("smarterterm: {file}: {warning}");
        // The toast leads with the problem; the full path would push it out of sight.
        let text = format!("settings.json: {warning}");
        toasts.add_toast(adw::Toast::builder().title(text.as_str()).timeout(15).build());
    }
    window.present();
}
