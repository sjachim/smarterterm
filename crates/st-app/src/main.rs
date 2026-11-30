//! The smarterterm application.
//!
//! Usage: `smarterterm [-e PROGRAM [ARGS...] | --quake | new-tab … ; split-pane …]`. Without
//! any of them the first tab runs the default profile.

mod about;
mod agent;
mod control;
mod hosted;
mod kept;
mod layout;
mod palette;
mod panes;
mod prefs;
mod remote;
mod screen;
mod search;
mod secrets;
mod sidebar;
mod ssh;
mod tmux;
mod shell_integration;
mod window;

use adw::prelude::*;
use gtk::{gio, glib};

use st_pty::Command;

pub(crate) const APP_ID: &str = "dev.smarterterm.Smarterterm";

/// The program for the first tab: what follows `-e`, if anything.
const USAGE: &str = "usage: smarterterm [-e PROGRAM [ARGS...] | --quake | COMMANDS]

  -e PROGRAM [ARGS...]   run PROGRAM in the first tab instead of the default profile
  --quake                open only the quake window: a terminal across the top of the screen,
                         which `stctl quake` then hides and shows
  COMMANDS               what the window opens with, as Windows Terminal's command line says it,
                         commands separated by ';' (quote it for the shell):
                           new-tab [-p PROFILE] [-d DIRECTORY] [--title TITLE] [PROGRAM [ARGS...]]
                           split-pane [-H | -V] [-p PROFILE] [-d DIRECTORY] [PROGRAM [ARGS...]]
                           focus-tab -t INDEX
                         as in: smarterterm new-tab -p Zsh ';' split-pane -H htop
  -h, --help             show this and exit
  -V, --version          show the version and exit

Settings: ~/.config/smarterterm/settings.json (Ctrl+Shift+, opens it).
From a pane or a script, `stctl` inspects and drives the running terminal.";

/// What the command line asks for.
#[derive(Debug, PartialEq)]
enum Invocation {
    /// Open a window, running this program in its first tab if one was given.
    Window(Option<(String, Vec<String>)>),
    /// Open the quake window and nothing else.
    Quake,
    /// Open a window with what these start-up commands ask for.
    Actions(Vec<st_settings::startup::StartupAction>),
    /// Print this and leave, with this exit code.
    Say(String, u8),
}

fn invocation(args: impl Iterator<Item = String>) -> Invocation {
    let mut args = args.peekable();
    if args.peek().is_some_and(|first| st_settings::startup::is_command(first)) {
        let words: Vec<String> = args.collect();
        return match st_settings::startup::parse_words(&words) {
            Ok(actions) => Invocation::Actions(actions),
            Err(err) => Invocation::Say(format!("smarterterm: {err}\n{USAGE}"), 2),
        };
    }
    match args.next().as_deref() {
        None => Invocation::Window(None),
        Some("-e") => match args.next() {
            Some(program) => Invocation::Window(Some((program, args.collect()))),
            None => Invocation::Say(format!("smarterterm: -e needs a program to run\n{USAGE}"), 2),
        },
        Some("--quake") => Invocation::Quake,
        Some("-h" | "--help") => Invocation::Say(USAGE.to_string(), 0),
        Some("-V" | "--version") => Invocation::Say(format!("smarterterm {}", env!("CARGO_PKG_VERSION")), 0),
        Some(other) => Invocation::Say(format!("smarterterm: unknown option {other}\n{USAGE}"), 2),
    }
}

fn main() -> glib::ExitCode {
    let (program, quake, actions) = match invocation(std::env::args().skip(1)) {
        Invocation::Window(program) => (program, false, None),
        Invocation::Quake => (None, true, None),
        Invocation::Actions(actions) => (None, false, Some(actions)),
        Invocation::Say(text, code) => {
            if code == 0 { println!("{text}") } else { eprintln!("{text}") }
            return glib::ExitCode::from(code);
        }
    };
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
    app.connect_activate(move |app| {
        if quake {
            window::toggle_quake(app, &settings, None);
            return;
        }
        if let Some(actions) = &actions {
            window::open_with(app, &settings, actions);
            return;
        }
        let command = program.clone().map(|(program, args)| Command::new(program).args(args));
        window::open(app, &settings, command);
    });
    // We parse our own arguments; GTK gets none.
    app.run_with_args::<&str>(&[])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Invocation {
        invocation(args.iter().map(|arg| arg.to_string()))
    }

    #[test]
    fn the_command_line_is_a_program_to_run_or_a_question() {
        assert_eq!(parse(&[]), Invocation::Window(None));
        assert_eq!(parse(&["-e", "htop", "-d", "5"]), Invocation::Window(Some(("htop".into(), vec!["-d".into(), "5".into()]))));
        assert!(matches!(parse(&["--version"]), Invocation::Say(text, 0) if text.starts_with("smarterterm ")));
        assert!(matches!(parse(&["--help"]), Invocation::Say(text, 0) if text.contains("-e PROGRAM")));
        assert!(matches!(parse(&["-e"]), Invocation::Say(_, 2)));
        assert_eq!(parse(&["--quake"]), Invocation::Quake);
        // Start-up commands, as the shell hands them over: the semicolon a word of its own or not.
        let Invocation::Actions(actions) = parse(&["new-tab", "-p", "Zsh", ";", "split-pane", "-H", "htop;", "ft", "-t", "0"]) else { panic!("not read as commands") };
        assert_eq!(actions.len(), 3);
        assert!(matches!(parse(&["new-tab", "--frobnicate"]), Invocation::Say(text, 2) if text.contains("--frobnicate")));
        assert!(matches!(parse(&["--frobnicate"]), Invocation::Say(text, 2) if text.contains("--frobnicate")));
    }
}
