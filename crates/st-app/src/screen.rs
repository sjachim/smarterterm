//! GNU screen sessions: found with `screen -ls`, and one chosen opened in a new tab running
//! `screen -r` (or `screen -x` for one attached elsewhere, which then shows in both places).
//! Unlike tmux, screen has no control mode, so its windows stay inside the one tab.

use adw::prelude::*;
use gtk::glib;

use st_pty::Command;
use st_settings::Settings;

use crate::window;

/// A session as `screen -ls` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenSession {
    /// `PID.NAME`, which `screen -r` takes.
    pub id: String,
    /// Some other terminal shows it now.
    pub attached: bool,
}

/// Read `screen -ls`: one line per session, `\tPID.NAME\t(date)\t(Attached)` or `(Detached)`.
pub fn parse_list(text: &str) -> Vec<ScreenSession> {
    text.lines()
        .filter(|line| line.starts_with('\t'))
        .filter_map(|line| {
            let mut fields = line.split('\t').filter(|field| !field.is_empty());
            let id = fields.next()?.trim();
            let (pid, name) = id.split_once('.')?;
            if pid.is_empty() || !pid.chars().all(|c| c.is_ascii_digit()) || name.is_empty() {
                return None;
            }
            let state = line.rsplit('\t').next().unwrap_or("").to_ascii_lowercase();
            Some(ScreenSession { id: id.to_string(), attached: state.contains("(attached)") })
        })
        .collect()
}

/// The sessions screen has, as it lists them. Empty when screen is not installed or has none.
fn sessions() -> Vec<ScreenSession> {
    // `screen -ls` exits with 1 when it lists sessions; its output is what counts.
    let listed = std::process::Command::new("screen").arg("-ls").stderr(std::process::Stdio::null()).output();
    listed.map(|out| parse_list(&String::from_utf8_lossy(&out.stdout))).unwrap_or_default()
}

/// Let the user choose a screen session and open it in a new tab.
pub fn attach(tabs: &adw::TabView, settings: &Settings) {
    let found = sessions();
    if found.is_empty() {
        say(tabs, "screen has no sessions to attach to (or is not installed)");
        return;
    }
    if let [only] = found.as_slice() {
        return open(tabs, settings, only);
    }
    let names: Vec<String> = found.iter().map(|s| if s.attached { format!("{} (attached elsewhere)", s.id) } else { s.id.clone() }).collect();
    let list = gtk::DropDown::from_strings(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let dialog = adw::AlertDialog::builder()
        .heading("Attach to screen")
        .body("The session opens in a new tab. One attached elsewhere is shown in both places.")
        .extra_child(&list)
        .default_response("attach")
        .close_response("cancel")
        .build();
    dialog.add_responses(&[("cancel", "Cancel"), ("attach", "Attach")]);
    dialog.set_response_appearance("attach", adw::ResponseAppearance::Suggested);
    dialog.connect_response(None, glib::clone!(
        #[weak]
        tabs,
        #[weak]
        list,
        move |_, response| {
            if response == "attach"
                && let Some(session) = found.get(list.selected() as usize)
            {
                open(&tabs, &window::current_settings(), session);
            }
        }
    ));
    dialog.present(tabs.root().as_ref());
}

fn open(tabs: &adw::TabView, settings: &Settings, session: &ScreenSession) {
    let mut command = Command::new("screen");
    command.args = vec![if session.attached { "-x" } else { "-r" }.to_string(), session.id.clone()];
    let options = window::options_for(settings, settings.default_profile());
    let title = session.id.split_once('.').map_or(session.id.as_str(), |(_, name)| name);
    window::open_tab(tabs, &command, &options, Some(title), false);
    crate::control::emit("user_action", serde_json::json!({ "action": "attach_screen", "applied": true }));
}

fn say(tabs: &adw::TabView, text: &str) {
    if let Some(toasts) = tabs.ancestor(adw::ToastOverlay::static_type()).and_downcast::<adw::ToastOverlay>() {
        window::toast(&toasts, text, 6);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screens_list_is_read() {
        let text = "There are screens on:\n\t2471.work\t(11/27/2026 07:50:01 PM)\t(Detached)\n\t1999.pts-3.box\t(11/27/2026 06:00:00 PM)\t(Attached)\n2 Sockets in /run/screen/S-u.\n";
        assert_eq!(
            parse_list(text),
            [ScreenSession { id: "2471.work".into(), attached: false }, ScreenSession { id: "1999.pts-3.box".into(), attached: true }]
        );
        assert!(parse_list("No Sockets found in /run/screen/S-u.\n").is_empty());
    }
}
