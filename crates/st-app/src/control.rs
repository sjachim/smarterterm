//! The control socket: how `stctl` and agent tooling inspect and drive this smarterterm.
//!
//! Connections are served on their own threads, which only pass lines along; every request is
//! carried out on the main loop, where the windows live. The protocol is in `st_proto`.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;
use serde_json::{Value, json};

use st_gtk::TerminalView;
use st_proto::{Request, Response};
use st_settings::Profile;

use crate::panes::{self, Split};
use crate::window::{self, WindowHandle};

/// Where this process listens, once [`start`] has succeeded.
static SOCKET: OnceLock<PathBuf> = OnceLock::new();

/// One sender per `subscribe` connection; each carries event lines to that client's thread.
static SUBSCRIBERS: Mutex<Vec<std::sync::mpsc::Sender<String>>> = Mutex::new(Vec::new());

type Outcome = Result<Value, String>;

/// Send an event to every subscriber. Safe to call from any thread.
pub fn publish(event: &Value) {
    let Ok(mut line) = serde_json::to_string(event) else { return };
    line.push('\n');
    // A sender whose client has gone fails; drop it.
    SUBSCRIBERS.lock().unwrap().retain(|subscriber| subscriber.send(line.clone()).is_ok());
}

/// Publish an event of the terminal itself.
pub fn emit(method: &str, params: Value) {
    publish(&st_proto::event(method, params));
}

/// The path of this smarterterm's control socket, if it has one.
pub fn socket() -> Option<&'static Path> {
    SOCKET.get().map(PathBuf::as_path)
}

/// Start listening. Without a per-user runtime directory there is no safe place for the socket,
/// and the terminal simply runs without one.
pub fn start() {
    let Some(path) = st_proto::socket_path(std::process::id()) else { return };
    let listener = match bind(&path) {
        Ok(listener) => listener,
        Err(err) => {
            eprintln!("smarterterm: no control socket at {}: {err}", path.display());
            return;
        }
    };
    if SOCKET.set(path).is_err() {
        return;
    }

    let (requests, incoming) = async_channel::unbounded::<(Request, std::sync::mpsc::Sender<Response>)>();
    std::thread::Builder::new()
        .name("control-accept".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let requests = requests.clone();
                // One thread per client: clients are few and short-lived (`stctl` runs).
                let _ = std::thread::Builder::new().name("control-client".into()).spawn(move || serve(stream, requests));
            }
        })
        .expect("spawning the control socket thread");

    glib::spawn_future_local(async move {
        while let Ok((request, reply)) = incoming.recv().await {
            let outcome = handle(&request.method, &request.params);
            // The client may have gone away; then nobody needs the answer.
            reply.send(Response::from(request.id, outcome)).ok();
        }
    });
}

/// Remove the socket file; called when the application shuts down.
pub fn stop() {
    if let Some(path) = SOCKET.get() {
        std::fs::remove_file(path).ok();
    }
}

/// Bind the socket in a directory, and with a mode, that only this user can use.
fn bind(path: &Path) -> std::io::Result<UnixListener> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        // Sockets of smarterterms that were killed are still lying around; nobody answers on
        // them, so remove them. That includes one left by an earlier process with our pid.
        for entry in std::fs::read_dir(dir)?.flatten() {
            let old = entry.path();
            if old.extension().is_some_and(|ext| ext == "sock") && UnixStream::connect(&old).is_err() {
                std::fs::remove_file(&old).ok();
            }
        }
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Read requests from one client and write back the answers the main loop gives.
fn serve(stream: UnixStream, requests: async_channel::Sender<(Request, std::sync::mpsc::Sender<Response>)>) {
    let Ok(read_half) = stream.try_clone() else { return };
    let mut write_half = stream;
    for line in BufReader::new(read_half).lines() {
        let Ok(line) = line else { return };
        if line.trim().is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Request>(&line) {
            // Events need no access to the windows: they are handled right here.
            Ok(request) if request.method == "subscribe" => {
                let ack = Response::from(request.id, Ok(json!({ "subscribed": true })));
                let Ok(mut text) = serde_json::to_string(&ack) else { return };
                text.push('\n');
                if write_half.write_all(text.as_bytes()).is_ok() {
                    stream_events(write_half);
                }
                return;
            }
            Ok(request) => {
                let (reply, answer) = std::sync::mpsc::channel();
                let id = request.id;
                if requests.send_blocking((request, reply)).is_err() {
                    return;
                }
                answer.recv().unwrap_or_else(|_| Response::from(id, Err("smarterterm is shutting down".into())))
            }
            Err(err) => Response::from(0, Err(format!("not a request: {err}"))),
        };
        let Ok(mut text) = serde_json::to_string(&response) else { return };
        text.push('\n');
        if write_half.write_all(text.as_bytes()).is_err() {
            return;
        }
    }
}

/// Write events to a subscriber until it disconnects.
fn stream_events(mut stream: UnixStream) {
    let (sender, events) = std::sync::mpsc::channel();
    SUBSCRIBERS.lock().unwrap().push(sender);
    // With no events to write, a closed connection would go unnoticed; look for it now and then.
    stream.set_nonblocking(true).ok();
    loop {
        match events.recv_timeout(Duration::from_millis(500)) {
            Ok(line) => {
                stream.set_nonblocking(false).ok();
                if stream.write_all(line.as_bytes()).is_err() {
                    return;
                }
                stream.set_nonblocking(true).ok();
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                // Reading zero bytes means the client closed its end.
                let mut probe = [0u8; 1];
                if matches!(std::io::Read::read(&mut stream, &mut probe), Ok(0)) {
                    return;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

// ---- carrying out requests (main loop) ----

/// A pane together with the window and tab it is in.
struct Located {
    window: WindowHandle,
    root: adw::Bin,
    pane: TerminalView,
    /// The tab's agent pane rather than one of its panes.
    is_agent: bool,
}

fn all_panes() -> Vec<Located> {
    let mut found = Vec::new();
    for window in window::windows() {
        for index in 0..window.tabs.n_pages() {
            let page = window.tabs.nth_page(index);
            let Some(root) = window::pane_root(&page) else { continue };
            for pane in panes::terminals(&root) {
                found.push(Located { window: window.clone(), root: root.clone(), pane, is_agent: false });
            }
            if let Some(pane) = window::agent_pane(&page) {
                found.push(Located { window: window.clone(), root: root.clone(), pane, is_agent: true });
            }
        }
    }
    found
}

/// The window the user is in: the one with the focus, else the newest.
fn current_window() -> Result<WindowHandle, String> {
    let windows = window::windows();
    windows
        .iter()
        .find(|w| w.window.is_active())
        .or(windows.last())
        .cloned()
        .ok_or_else(|| "there is no window".to_string())
}

fn window_by_id(params: &Value) -> Result<WindowHandle, String> {
    match id_param(params, "window_id") {
        Some(id) => window::windows()
            .into_iter()
            .find(|w| w.id.to_string() == id)
            .ok_or_else(|| format!("there is no window {id}")),
        None => current_window(),
    }
}

/// An id parameter, which clients send as a number or as a string. Empty and zero mean "not given".
fn id_param(params: &Value, key: &str) -> Option<String> {
    let text = match params.get(key)? {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    (!text.is_empty() && text != "0").then_some(text)
}

fn text_param<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// The pane a request is about: the one with the given `session_id`, else the active pane of
/// the current window.
fn target(params: &Value) -> Result<Located, String> {
    match id_param(params, "session_id") {
        Some(id) => all_panes()
            .into_iter()
            .find(|located| located.pane.id().eq_ignore_ascii_case(id.trim_matches(|c| c == '{' || c == '}')))
            .ok_or_else(|| format!("there is no pane {id}")),
        None => {
            let window = current_window()?;
            let pane = window::active_pane(&window.tabs).ok_or("the window has no pane")?;
            let root = panes::root_of(&pane).ok_or("the pane is not in a tab")?;
            Ok(Located { window, root, pane, is_agent: false })
        }
    }
}

fn pane_json(located: &Located) -> Value {
    let pane = &located.pane;
    let (rows, columns) = pane.grid();
    let pid = pane.process_id();
    // The name of the program we started, as the kernel has it ("bash", "zsh", "python3").
    let shell = pid
        .and_then(|pid| std::fs::read_to_string(format!("/proc/{pid}/comm")).ok())
        .map(|name| name.trim().to_string())
        .unwrap_or_default();
    let active_in_tab = !located.is_agent
        && (window::active_pane(&located.window.tabs).as_ref() == Some(pane)
            || (pane.has_css_class("active") && panes::terminals(&located.root).len() > 1)
            || panes::terminals(&located.root).len() == 1);
    json!({
        "session_id": pane.id(),
        "tab_id": window::tab_id(&located.root),
        "window_id": located.window.id,
        "title": pane.title(),
        "profile": pane.profile(),
        "is_active": active_in_tab,
        "is_agent_pane": located.is_agent,
        "native_agent_provider_id": "",
        "pid": pid.unwrap_or(0),
        "rows": rows,
        "columns": columns,
        "cwd": pane.working_directory().map(|dir| dir.to_string_lossy().into_owned()).unwrap_or_default(),
        "shell": shell,
        "shell_version": "",
    })
}

fn profile_for<'a>(window: &'a WindowHandle, params: &Value) -> Result<&'a Profile, String> {
    match text_param(params, "profile") {
        Some(wanted) => window
            .settings
            .profiles
            .iter()
            .find(|p| p.name == wanted || p.guid.as_deref() == Some(wanted))
            .ok_or_else(|| format!("there is no profile \"{wanted}\"")),
        None => Ok(window.settings.default_profile()),
    }
}

/// The command a `create_tab` or `split_pane` request asks for: its own command line if given,
/// else the profile's; in the requested directory, else that of `beside`.
fn command_for(profile: &Profile, params: &Value, beside: Option<&TerminalView>) -> Result<st_pty::Command, String> {
    let cwd = text_param(params, "cwd")
        .map(std::path::PathBuf::from)
        .or_else(|| beside.and_then(|pane| pane.working_directory()));
    match text_param(params, "commandline") {
        Some(line) => {
            let (program, args) = st_settings::split_command_line(line)
                .ok_or_else(|| format!("the command line cannot be split: {line}"))?;
            let mut command = st_pty::Command::new(program).args(args);
            command.cwd = cwd.or_else(|| profile.starting_directory.clone());
            Ok(window::with_control_socket(command))
        }
        None => Ok(window::command_for(profile, cwd)),
    }
}

/// The command that resumes an agent's session in a terminal (`claude --resume ID`), for
/// `native_profile_resume`: `{ "agent_id": "claude", "session_id": "…", "cwd": "…" }`.
fn resume_command(params: &Value, beside: Option<&TerminalView>) -> Result<st_pty::Command, String> {
    let agent_id = text_param(params, "agent_id").unwrap_or_default();
    let session = text_param(params, "session_id").unwrap_or_default();
    let agent = st_settings::KnownAgent::by_helper_id(agent_id)
        .ok_or_else(|| format!("smarterterm does not know how to resume a session of \"{agent_id}\""))?;
    let line = agent.resume_command(agent.program, session).ok_or_else(|| format!("\"{session}\" is not a session id"))?;
    let mut command = st_pty::Command::new(&line[0]).args(line[1..].iter().cloned());
    command.cwd = text_param(params, "cwd")
        .map(std::path::PathBuf::from)
        .filter(|dir| dir.is_dir())
        .or_else(|| beside.and_then(|pane| pane.working_directory()));
    Ok(window::with_control_socket(command))
}

fn created(window: &WindowHandle, pane: &TerminalView) -> Value {
    json!({
        "tab_id": panes::root_of(pane).map_or(0, |root| window::tab_id(&root)),
        "session_id": pane.id(),
        "window_id": window.id,
        "pid": pane.process_id().unwrap_or(0),
    })
}

/// Draw `window` into a PNG file. Menus and other popups are surfaces of their own and are not
/// in the picture.
fn shoot(window: &adw::ApplicationWindow, path: &Path) -> Result<(i32, i32), String> {
    let (width, height) = (window.width(), window.height());
    if width <= 0 || height <= 0 {
        return Err("the window is not on screen".to_string());
    }
    let snapshot = gtk::Snapshot::new();
    gtk::WidgetPaintable::new(Some(window)).snapshot(&snapshot, f64::from(width), f64::from(height));
    // GTK does not draw a window nobody can see, and then there is nothing to take a picture of.
    let node = snapshot
        .to_node()
        .ok_or("the window is not being drawn right now (hidden behind another window, minimised or on another workspace); bring it to the front and try again")?;
    let renderer = window.renderer().ok_or("the window has no renderer")?;
    let area = gtk::graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
    let texture = renderer.render_texture(&node, Some(&area));
    texture
        .save_to_png(path)
        .map_err(|err| format!("the picture could not be written to {}: {err}", path.display()))?;
    Ok((width, height))
}

fn handle(method: &str, params: &Value) -> Outcome {
    match method {
        // An event from a tool (the agent helper, mostly): subscribers get it, and so does the
        // window, which shows some of them.
        "send_event" => {
            if !params.is_object() {
                return Err("send_event needs the event as a JSON object".to_string());
            }
            publish(params);
            window::on_event(params);
            Ok(json!({ "ok": true }))
        }

        "get_capabilities" => Ok(json!(st_proto::METHODS)),

        // For the agent helper: the settings file, or (`custom_acp_commands`) the agents it is
        // to run as custom ones, `{ "custom:NAME": "COMMAND" }`. That is the agent in use when
        // the helper does not know it (a custom agent, or Grok); the master lists the sessions
        // of the agents named here.
        "get_settings" => {
            if params.get("custom_acp_commands").and_then(Value::as_bool) == Some(true) {
                let settings = window::current_settings();
                let mut commands = serde_json::Map::new();
                if let Ok(agent) = crate::agent::resolve_agent(&settings)
                    && agent.id.starts_with("custom:")
                {
                    commands.insert(agent.id, json!(agent.command));
                }
                Ok(Value::Object(commands))
            } else {
                Ok(st_settings::Settings::file_json())
            }
        }

        // A picture of a window as it is drawn right now, for looking at a running terminal
        // from outside: a test, or someone helping to find out what went wrong. The terminal
        // draws it itself, so it works where nothing else may look at a window (Wayland).
        "screenshot" => {
            let window = window_by_id(params)?;
            let path = Path::new(text_param(params, "path").ok_or("screenshot needs the path of the file to write")?);
            if !path.is_absolute() {
                return Err("screenshot needs an absolute path".to_string());
            }
            let (width, height) = shoot(&window.window, path)?;
            Ok(json!({ "path": path, "width": width, "height": height, "window_id": window.id }))
        }

        "list_windows" => Ok(Value::Array(
            window::windows()
                .iter()
                .map(|w| {
                    json!({
                        "window_id": w.id,
                        "title": w.window.title().map(|t| t.to_string()).unwrap_or_default(),
                        "is_focused": w.window.is_active(),
                        "tab_count": w.tabs.n_pages(),
                    })
                })
                .collect(),
        )),

        "list_tabs" => {
            let only = id_param(params, "window_id");
            let mut tabs = Vec::new();
            for w in window::windows() {
                if only.as_ref().is_some_and(|id| *id != w.id.to_string()) {
                    continue;
                }
                let selected = w.tabs.selected_page();
                for index in 0..w.tabs.n_pages() {
                    let page = w.tabs.nth_page(index);
                    let Some(root) = window::pane_root(&page) else { continue };
                    tabs.push(json!({
                        "tab_id": window::tab_id(&root),
                        "window_id": w.id,
                        "title": page.title().to_string(),
                        "is_active": selected.as_ref() == Some(&page),
                        "pane_count": panes::terminals(&root).len(),
                    }));
                }
            }
            Ok(Value::Array(tabs))
        }

        "list_panes" => {
            let window_id = id_param(params, "window_id");
            let tab = id_param(params, "tab_id");
            Ok(Value::Array(
                all_panes()
                    .iter()
                    .filter(|l| window_id.as_ref().is_none_or(|id| *id == l.window.id.to_string()))
                    .filter(|l| tab.as_ref().is_none_or(|id| *id == window::tab_id(&l.root).to_string()))
                    .map(pane_json)
                    .collect(),
            ))
        }

        "get_active_pane" => Ok(pane_json(&target(&Value::Null)?)),

        "list_profiles" => {
            let window = current_window()?;
            let default = window.settings.default_profile().name.clone();
            Ok(Value::Array(
                window
                    .settings
                    .profiles
                    .iter()
                    .map(|p| {
                        json!({
                            "id": p.guid.clone().unwrap_or_else(|| p.name.clone()),
                            "name": p.name,
                            "is_default": p.name == default,
                        })
                    })
                    .collect(),
            ))
        }

        "read_pane_output" => {
            let located = target(params)?;
            let max_lines = params.get("max_lines").and_then(Value::as_u64).unwrap_or(200) as usize;
            // "last_prompt" is the last command that ended, prompt and output, when the shell
            // marks its prompts; without marks it gets the end of the output like any request.
            let last_command = (text_param(params, "source") == Some("last_prompt"))
                .then(|| located.pane.last_command_text())
                .flatten();
            let has_marks = last_command.is_some();
            let exit_code = has_marks.then(|| located.pane.last_command_ended_with()).flatten();
            // One more than asked for shows whether anything was cut off.
            let text = last_command.unwrap_or_else(|| located.pane.tail_text(max_lines.saturating_add(1)));
            let mut lines: Vec<&str> = text.lines().collect();
            let truncated = lines.len() > max_lines;
            if truncated {
                // The end is what matters: errors come last.
                lines.drain(..lines.len() - max_lines);
            }
            let mut output = json!({
                "session_id": located.pane.id(),
                "content": lines.join("\n"),
                "line_count": lines.len(),
                "truncated": truncated,
                "has_marks": has_marks,
            });
            // How the command that is shown ended, when the shell said.
            if let Some(code) = exit_code {
                output["exit_code"] = json!(code);
            }
            Ok(output)
        }

        "get_pane_context" => {
            let located = target(params)?;
            let max_lines = params.get("max_lines").and_then(Value::as_u64).unwrap_or(30) as usize;
            let max_chars = params.get("max_chars").and_then(Value::as_u64).unwrap_or(4000) as usize;
            let text = located.pane.tail_text(max_lines.saturating_add(1));
            let mut lines: Vec<&str> = text.lines().collect();
            let mut truncated = lines.len() > max_lines;
            if truncated {
                lines.remove(0);
            }
            // Keep the end of the text when it is too long: the newest output matters most.
            while lines.len() > 1 && lines.iter().map(|l| l.chars().count() + 1).sum::<usize>() > max_chars {
                lines.remove(0);
                truncated = true;
            }
            Ok(json!({
                "pane": pane_json(&located),
                "content": lines.join("\n"),
                "output_source": "scrollback",
                "fallback_reason": "",
                "line_count": lines.len(),
                "truncated": truncated,
                "has_marks": false,
            }))
        }

        "get_process_status" => {
            let located = target(params)?;
            let exit_code = located.pane.exit_code();
            let mut status = json!({
                "session_id": located.pane.id(),
                "state": if exit_code.is_some() { "exited" } else { "running" },
                "pid": located.pane.process_id().unwrap_or(0),
                "has_exit_code": exit_code.is_some(),
            });
            if let Some(code) = exit_code {
                status["exit_code"] = json!(code);
            }
            Ok(status)
        }

        "create_tab" => {
            let window = window_by_id(params)?;
            let profile = profile_for(&window, params)?;
            let beside = window::active_pane(&window.tabs);
            let command = command_for(profile, params, beside.as_ref())?;
            let background = params.get("background").and_then(Value::as_bool).unwrap_or(false);
            let options = window::options_for(&window.settings, profile);
            let pane = window::open_tab(&window.tabs, &command, &options, text_param(params, "title"), background)
                .ok_or("the program could not be started")?;
            Ok(created(&window, &pane))
        }

        // The helper's list of sessions resuming one that ran in a terminal: a new tab runs the
        // agent's own program on it (`claude --resume ID`). The answer is a receipt the helper
        // matches to its request by `request_id`; it wants the new pane's and tab's ids as UUIDs.
        "native_profile_resume" => {
            let request_id = text_param(params, "request_id").unwrap_or_default();
            let made = (|| -> Result<Value, String> {
                let window = window_by_id(params)?;
                let beside = window::active_pane(&window.tabs);
                let command = resume_command(params, beside.as_ref())?;
                let options = window::options_for(&window.settings, window.settings.default_profile());
                // The session's title is the agent's; a long one is cut, and the program usually
                // sets its own.
                let title: Option<String> = text_param(params, "title").map(|title| {
                    let short: String = title.chars().take(40).collect();
                    if short.len() < title.len() { format!("{short}…") } else { short }
                });
                let pane = window::open_tab(&window.tabs, &command, &options, title.as_deref(), false)
                    .ok_or("the program could not be started")?;
                let made = created(&window, &pane);
                let tab = made["tab_id"].as_u64().unwrap_or_default();
                Ok(json!({ "session_id": made["session_id"], "tab_id": format!("00000000-0000-4000-8000-{tab:012x}") }))
            })();
            Ok(match made {
                Ok(result) => json!({ "request_id": request_id, "success": true, "result": result }),
                Err(error) => json!({ "request_id": request_id, "success": false, "error": error }),
            })
        }

        "split_pane" => {
            let located = target(params)?;
            if located.is_agent {
                return Err("the agent pane cannot be split".into());
            }
            // Beside a pane on an SSH host, a split that names neither a profile nor a command
            // opens on that host, as the split made with the keyboard does.
            let named = text_param(params, "profile").is_some() || text_param(params, "commandline").is_some();
            let host = if named { None } else { window::host_profile_of(&located.window.settings, &located.pane) };
            let (profile, command) = match host {
                Some(profile) => (profile, window::command_beside(profile, &located.pane)),
                None => {
                    let profile = profile_for(&located.window, params)?;
                    (profile, command_for(profile, params, Some(&located.pane))?)
                }
            };
            let how = match text_param(params, "direction").unwrap_or("auto") {
                "down" | "up" | "horizontal" => Split::Down,
                "right" | "left" | "vertical" => Split::Right,
                // Automatic: split along the longer side, as Windows Terminal does.
                _ if located.pane.height() > located.pane.width() => Split::Down,
                _ => Split::Right,
            };
            let options = window::options_for(&located.window.settings, profile);
            let pane = window::new_terminal(&located.window.tabs, &command, &options)
                .ok_or("the program could not be started")?;
            panes::split(&located.pane, &pane, how);
            panes::focus_later(&pane);
            Ok(created(&located.window, &pane))
        }

        "close_pane" => {
            let located = target(params)?;
            let id = located.pane.id();
            if located.is_agent {
                // Ending its program removes the agent pane.
                located.pane.kill();
            } else if crate::tmux::owns(&located.pane) {
                // A pane of a tmux session is ended by tmux, which then reports the new layout.
                crate::tmux::kill_pane(&located.pane);
            } else {
                window::close_pane(&located.window.tabs, &located.pane);
            }
            Ok(json!({ "ok": true, "session_id": id }))
        }

        "focus_pane" => {
            let located = target(params)?;
            let page = window::page_of(&located.window.tabs, &located.root).ok_or("the pane is not in a tab")?;
            located.window.tabs.set_selected_page(&page);
            located.window.window.present();
            panes::focus_later(&located.pane);
            Ok(json!({ "ok": true, "session_id": located.pane.id() }))
        }

        "send_input" => {
            let text = params.get("text").and_then(Value::as_str).ok_or("send_input needs a \"text\" string")?;
            let located = target(params)?;
            if !text.is_empty() {
                located.pane.send_text(text);
            }
            Ok(json!({ "ok": true, "session_id": located.pane.id() }))
        }

        other => Err(format!("smarterterm has no method \"{other}\"")),
    }
}
