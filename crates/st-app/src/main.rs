//! The smarterterm application.
//!
//! Usage: `smarterterm [-e PROGRAM [ARGS...]]`. Without `-e` the first tab runs `$SHELL`.

mod agent;
mod control;
mod hosted;
mod layout;
mod palette;
mod panes;
mod search;
mod sidebar;
mod tmux;
mod shell_integration;
mod window;

use adw::prelude::*;
use gtk::{gio, glib};

use st_pty::Command;

const APP_ID: &str = "dev.smarterterm.Smarterterm";

/// The program for the first tab: what follows `-e`, if anything.
fn command_from_args() -> Option<Command> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("-e")
        && let Some(program) = args.next()
    {
        return Some(Command::new(program).args(args));
    }
    None
}

fn main() -> glib::ExitCode {
    let app = adw::Application::builder()
        .application_id(APP_ID)
        // Every launch is its own process for now; one shared process comes with the daemon.
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    // Read at start, and again whenever the file changes (`window::watch_settings`).
    let settings = std::rc::Rc::new(st_settings::Settings::load());
    // The control socket must exist before the first pane starts, so its program is told of it.
    app.connect_startup(|_| {
        // Found once the icon is installed (tools/install-local.sh); the theme's default until then.
        gtk::Window::set_default_icon_name(APP_ID);
        control::start();
        window::watch_settings();
    });
    app.connect_shutdown(|_| {
        agent::stop();
        control::stop();
    });
    app.connect_activate(move |app| window::open(app, &settings, command_from_args()));
    // We parse our own arguments; GTK gets none.
    app.run_with_args::<&str>(&[])
}
