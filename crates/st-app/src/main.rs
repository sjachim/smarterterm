//! The smarterterm application.
//!
//! Usage: `smarterterm [-e PROGRAM [ARGS...]]`. Without `-e` the first tab runs `$SHELL`.

mod panes;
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
    app.connect_activate(|app| window::open(app, command_from_args()));
    // We parse our own arguments; GTK gets none.
    app.run_with_args::<&str>(&[])
}
