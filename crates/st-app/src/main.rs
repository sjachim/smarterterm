//! The smarterterm application.
//!
//! Usage: `smarterterm [-e PROGRAM [ARGS...]]`. Without `-e` it runs `$SHELL`.

use gtk::prelude::*;
use gtk::{gio, glib};

use st_gtk::TerminalView;
use st_pty::Command;

const APP_ID: &str = "dev.smarterterm.Smarterterm";

/// The program to run: what follows `-e`, or the user's shell.
fn command_from_args() -> Command {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("-e")
        && let Some(program) = args.next()
    {
        return Command::new(program).args(args);
    }
    Command::new(std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into()))
}

fn build_window(app: &gtk::Application) {
    if let Some(settings) = gtk::Settings::default() {
        settings.set_gtk_application_prefer_dark_theme(true);
    }

    let view = match TerminalView::spawn(&command_from_args()) {
        Ok(view) => view,
        Err(err) => {
            eprintln!("smarterterm: {err:#}");
            app.quit();
            return;
        }
    };

    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("smarterterm")
        .child(&view)
        .build();

    view.connect_title_changed(glib::clone!(
        #[weak]
        window,
        move |title| window.set_title(Some(if title.is_empty() { "smarterterm" } else { title }))
    ));
    view.connect_exited(glib::clone!(
        #[weak]
        window,
        move |_code| window.close()
    ));

    window.present();
    view.grab_focus();
}

fn main() -> glib::ExitCode {
    let app = gtk::Application::builder()
        .application_id(APP_ID)
        // Every launch is its own process for now; one shared process comes with the daemon.
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(build_window);
    // We parse our own arguments; GTK gets none.
    app.run_with_args::<&str>(&[])
}
