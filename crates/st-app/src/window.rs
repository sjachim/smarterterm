//! A terminal window: tabs in the title bar, each tab a tree of panes.

use adw::prelude::*;
use gtk::{gdk, glib};

use st_gtk::TerminalView;
use st_pty::Command;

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

/// The user's shell, started in `cwd` when given.
fn shell(cwd: Option<std::path::PathBuf>) -> Command {
    let mut command = Command::new(std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into()));
    command.cwd = cwd;
    command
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
fn new_terminal(tabs: &adw::TabView, command: &Command) -> Option<TerminalView> {
    let pane = match TerminalView::spawn(command) {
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

fn add_tab(tabs: &adw::TabView, command: &Command) {
    let Some(pane) = new_terminal(tabs, command) else { return };
    let root = adw::Bin::builder().child(&pane).build();
    let page = tabs.append(&root);
    page.set_title(&title_for(&pane));
    tabs.set_selected_page(&page);
    panes::focus_later(&pane);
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

fn split_active(tabs: &adw::TabView, how: Split) {
    let Some(active) = active_pane(tabs) else { return };
    let Some(new) = new_terminal(tabs, &shell(active.working_directory())) else { return };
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

/// Window-level shortcuts, with Windows Terminal's default bindings. Returns whether the key
/// was used; anything else goes on to the terminal.
fn shortcut(app: &adw::Application, tabs: &adw::TabView, key: gdk::Key, state: gdk::ModifierType) -> bool {
    use gdk::Key as K;
    let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
    let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
    let alt = state.contains(gdk::ModifierType::ALT_MASK);
    let new_shell = || shell(active_pane(tabs).and_then(|pane| pane.working_directory()));

    match key {
        K::T | K::t if ctrl && shift && !alt => add_tab(tabs, &new_shell()),
        K::N | K::n if ctrl && shift && !alt => open(app, None),
        K::W | K::w if ctrl && shift && !alt => {
            if let Some(pane) = active_pane(tabs) {
                close_pane(tabs, &pane);
            }
        }
        K::Tab | K::ISO_Left_Tab if ctrl && !alt => select_relative(tabs, if shift { -1 } else { 1 }),
        K::Page_Down if ctrl && !shift && !alt => select_relative(tabs, 1),
        K::Page_Up if ctrl && !shift && !alt => select_relative(tabs, -1),
        K::plus | K::equal if alt && shift && !ctrl => split_active(tabs, Split::Right),
        K::minus | K::underscore if alt && shift && !ctrl => split_active(tabs, Split::Down),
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
        _ => {
            // Ctrl+Alt+1..9 selects a tab by position.
            let digit = key.to_unicode().and_then(|c| c.to_digit(10));
            match digit {
                Some(d @ 1..=9) if ctrl && alt && (d as i32) <= tabs.n_pages() => {
                    tabs.set_selected_page(&tabs.nth_page(d as i32 - 1));
                }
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

/// Open a window with one tab running `command`, or the shell.
pub fn open(app: &adw::Application, command: Option<Command>) {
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
    // The title bar, as in Windows Terminal: tabs from the left, "+" after the last tab, then
    // empty space to drag the window by, and the window buttons.
    let strip = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    strip.append(&tab_bar);
    strip.append(&new_tab);
    strip.append(&gtk::Box::builder().hexpand(true).build());
    strip.append(&gtk::WindowControls::new(gtk::PackType::End));
    let title_bar = gtk::WindowHandle::builder().child(&strip).css_classes(["titlebar"]).build();

    let layout = adw::ToolbarView::new();
    layout.add_top_bar(&title_bar);
    layout.set_content(Some(&tabs));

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
        move |_| add_tab(&tabs, &shell(active_pane(&tabs).and_then(|pane| pane.working_directory())))
    ));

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
            let in_page = |pane: &TerminalView| pane.has_focus();
            let terminals = panes::terminals(&page.child());
            if !terminals.iter().any(in_page)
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
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, state| {
            if shortcut(&app, &tabs, key, state) {
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        }
    ));
    window.add_controller(keys);

    add_tab(&tabs, &command.unwrap_or_else(|| shell(None)));
    window.present();
}
