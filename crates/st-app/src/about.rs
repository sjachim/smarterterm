//! The About box (Windows Terminal's `openAbout`): what this is, its version, its licence, and
//! what it carries from others, as `NOTICE.md` lists it.

use adw::prelude::*;


/// Show the About box over `window`.
pub fn show(window: Option<&adw::ApplicationWindow>) {
    let about = adw::AboutDialog::builder()
        .application_name("smarterterm")
        .application_icon(crate::APP_ID)
        .version(env!("CARGO_PKG_VERSION"))
        .comments("A terminal for GNOME with AI agents built in: a pane beside each tab that talks to Claude, Codex, Gemini, Grok or a local model over ACP.")
        .copyright("Copyright © 2026 Szymon Jachim")
        .license_type(gtk::License::MitX11)
        .debug_info(debug_info())
        .debug_info_filename("smarterterm-debug-info.txt")
        .build();
    about.add_legal_section(
        "Agent helper and colour schemes",
        Some("Copyright © Microsoft Corporation. The agent helper is Intelligent Terminal's orchestrator, changed to run on Linux; the built-in colour schemes come from Windows Terminal."),
        gtk::License::MitX11,
        None,
    );
    about.add_legal_section("tmux layout checksum", Some("Copyright © 2010 Nicholas Marriott"), gtk::License::Custom, Some("Licensed under the ISC licence."));
    about.add_legal_section(
        "KaTeX fonts",
        Some("Copyright © 2009–2010 Design Science, Inc.; Copyright © 2014–2018 Khan Academy"),
        gtk::License::Custom,
        Some("Licensed under the SIL Open Font License 1.1. Used by stex to draw formulas."),
    );
    about.present(window);
}

/// What a bug report wants to know: the versions of this and of the libraries it runs on.
fn debug_info() -> String {
    let display = gtk::gdk::Display::default().map(|display| display.type_().name().trim_start_matches("Gdk").trim_end_matches("Display").to_string());
    format!(
        "smarterterm {}\nGTK {}.{}.{}\nlibadwaita {}.{}.{}\nDisplay: {}\n",
        env!("CARGO_PKG_VERSION"),
        gtk::major_version(),
        gtk::minor_version(),
        gtk::micro_version(),
        adw::major_version(),
        adw::minor_version(),
        adw::micro_version(),
        display.unwrap_or_else(|| "none".into()),
    )
}

