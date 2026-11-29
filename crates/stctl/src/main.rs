//! `stctl`: command-line control of a running smarterterm.
//!
//! The commands, options and `--json` output follow `wtcli`, the control tool of Microsoft's
//! Intelligent Terminal, so that scripts and agent tooling written for it carry over.

use std::collections::HashMap;
use std::path::Path;
use std::process::ExitCode;

use serde_json::{Value, json};

const USAGE: &str = "\
stctl: control a running smarterterm

Usage: stctl [--json] <command> [options]

  list-windows                          windows
  list-tabs    [-w WINDOW]              tabs
  list-panes   [-w WINDOW] [-t TAB]     panes, with their session ids
  list-profiles                         profiles of the new-tab menu
  active-pane                           the pane that has the focus
  capture-pane [-t PANE] [-l LINES]     text of a pane (default: last 200 lines)
  get-pane-context [--target PANE] [--max-lines N] [--max-chars N]
  pane-status  [-t PANE]                whether the pane's program is running
  new-tab      [-c COMMAND] [-p PROFILE] [-d DIRECTORY] [-n TITLE] [--background] [--window-id W]
  split-pane   [-t PANE] [-d right|down|auto] [-c COMMAND] [-p PROFILE]
  kill-pane    -t PANE
  focus-pane   -t PANE
  get-settings [--custom-acp-commands]  the settings file as JSON, or the custom agents in use
  native-profile-resume [--window-id W] EVENT   resume an agent's session in a new tab (for the agent helper)
  send-keys    [-t PANE] [--raw] [--] KEYS...   keys: text, Enter, Tab, Space, Escape, BSpace, C-c
  wait-for     -t PANE [--timeout SECONDS] [--interval MS]
  screenshot   [-w WINDOW] [-o FILE]    a picture of a window as it is drawn now (default: smarterterm.png)
  listen       [-t PANE] [--event NAME|PREFIX*] [--time]   print events as they happen, one JSON per line
  publish      JSON | --stdin           hand an event to everyone listening
  send-event   -e NAME [-p PANE] [JSON] publish an agent event with extra fields
  sidebar      [-w WINDOW] [--agents-only on|off] [--open-session ID]
                                        the sidebar: whether it shows, how many tabs it lists (only
                                        those an agent works in, with --agents-only on) and which
                                        of the agent's sessions; --open-session goes to one of them
  clipboard-image                       the image on the clipboard as a file: prints its path (a copied
                                        image file, or a PNG written for a copied picture)
  press-button [TEXT]                   press the button of the newest notice in the window (the
                                        one whose text contains TEXT), as a click on it would
  quake                                 show the quake window (a terminal across the top of the
                                        screen), or hide it when it is in front; starts smarterterm
                                        if none is running. Give this command a key in the desktop's
                                        keyboard settings to call the terminal from anywhere.
  info                                  connection and protocol

PANE is a session id from list-panes; without -t a command acts on the active pane.
Inside a pane, stctl talks to the smarterterm the pane belongs to ($SMARTERTERM_SOCKET).
--json prints machine-readable output.
";

/// Options of one command: which take a value (by all their spellings) and which are flags.
struct Spec {
    values: &'static [(&'static [&'static str], &'static str)],
    flags: &'static [(&'static [&'static str], &'static str)],
}

#[derive(Debug)]
struct Parsed {
    values: HashMap<&'static str, String>,
    flags: Vec<&'static str>,
    rest: Vec<String>,
}

impl Parsed {
    fn value(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    fn flag(&self, key: &str) -> bool {
        self.flags.contains(&key)
    }

    fn number(&self, key: &str) -> Result<Option<u64>, String> {
        match self.value(key) {
            Some(text) => text.parse().map(Some).map_err(|_| format!("{key}: \"{text}\" is not a number")),
            None => Ok(None),
        }
    }
}

fn parse(args: &[String], spec: &Spec) -> Result<Parsed, String> {
    let mut parsed = Parsed { values: HashMap::new(), flags: Vec::new(), rest: Vec::new() };
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            // Everything after "--" is text, even if it starts with a dash.
            parsed.rest.extend(args[i + 1..].iter().cloned());
            break;
        }
        if let Some((_, key)) = spec.values.iter().find(|(names, _)| names.contains(&arg.as_str())) {
            let value = args.get(i + 1).ok_or_else(|| format!("{arg} needs a value"))?;
            parsed.values.insert(key, value.clone());
            i += 2;
        } else if let Some((_, key)) = spec.flags.iter().find(|(names, _)| names.contains(&arg.as_str())) {
            parsed.flags.push(key);
            i += 1;
        } else if arg.starts_with('-') && arg.len() > 1 {
            return Err(format!("unknown option {arg}"));
        } else {
            parsed.rest.push(arg.clone());
            i += 1;
        }
    }
    Ok(parsed)
}

/// Turn tmux-style key names into the characters they send. Anything else is literal text.
fn keys_to_text(keys: &[String]) -> String {
    let mut text = String::new();
    for key in keys {
        match key.as_str() {
            "Enter" => text.push('\r'),
            "Tab" => text.push('\t'),
            "Space" => text.push(' '),
            "Escape" | "Esc" => text.push('\u{1b}'),
            "BSpace" => text.push('\u{7f}'),
            _ => match key.strip_prefix("C-").map(|rest| rest.chars().collect::<Vec<_>>()).as_deref() {
                // Ctrl with a letter is that letter's control character (C-c is 0x03).
                Some([letter]) if letter.is_ascii_alphabetic() => {
                    text.push((letter.to_ascii_lowercase() as u8 - b'a' + 1) as char);
                }
                _ => text.push_str(key),
            },
        }
    }
    text
}

/// Whether a name matches a pattern: equal, or with a prefix when the pattern ends in `*`.
/// The time of day in UTC as `HH:MM:SS.mmmZ`: enough to line a trace up with what was seen.
fn clock() -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let seconds = now.as_secs() % 86_400;
    format!("{:02}:{:02}:{:02}.{:03}Z", seconds / 3600, seconds / 60 % 60, seconds % 60, now.subsec_millis())
}

fn name_matches(name: &str, pattern: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => name == pattern,
    }
}

/// Whether `listen` should print an event: it is about the wanted pane (if one was given) and
/// its name matches (if a pattern was given). An `agent_event` also matches by the name of the
/// agent event it carries.
fn event_matches(event: &Value, pane: Option<&str>, pattern: Option<&str>) -> bool {
    let params = &event["params"];
    if let Some(pane) = pane {
        let about = params["pane_id"].as_str().or(params["session_id"].as_str()).unwrap_or("");
        if !about.eq_ignore_ascii_case(pane) {
            return false;
        }
    }
    match pattern {
        None => true,
        Some(pattern) => {
            let method = event["method"].as_str().unwrap_or("");
            name_matches(method, pattern)
                || (method == "agent_event" && params["event"].as_str().is_some_and(|name| name_matches(name, pattern)))
        }
    }
}

fn text(value: &Value, key: &str) -> String {
    match &value[key] {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Print rows as aligned columns under headings.
fn table(headings: &[&str], rows: &[Vec<String>]) {
    let width = |column: usize| {
        rows.iter().map(|row| row[column].chars().count()).chain([headings[column].len()]).max().unwrap_or(0)
    };
    let widths: Vec<usize> = (0..headings.len()).map(width).collect();
    let line = |cells: Vec<String>| {
        let padded: Vec<String> = cells.iter().zip(&widths).map(|(cell, w)| format!("{cell:<w$}")).collect();
        println!("{}", padded.join("  ").trim_end());
    };
    line(headings.iter().map(|h| h.to_string()).collect());
    for row in rows {
        line(row.clone());
    }
}

fn marker(value: &Value, key: &str) -> String {
    if value[key].as_bool().unwrap_or(false) { "*".into() } else { String::new() }
}

struct Session<'a> {
    socket: &'a Path,
    json: bool,
}

impl Session<'_> {
    fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        st_proto::call(self.socket, method, params)
    }

    /// Print a result: as JSON, or through `human`.
    fn show(&self, value: &Value, human: impl FnOnce(&Value)) {
        if self.json {
            println!("{value}");
        } else {
            human(value);
        }
    }
}

const NO_OPTIONS: Spec = Spec { values: &[], flags: &[] };
const TARGET: Spec = Spec { values: &[(&["-t", "--target"], "target")], flags: &[] };

fn run(session: &Session, command: &str, args: &[String]) -> Result<(), String> {
    match command {
        "list-windows" | "lsw" => {
            parse(args, &NO_OPTIONS)?;
            let windows = session.call("list_windows", json!({}))?;
            session.show(&json!({ "windows": windows }), |v| {
                let rows: Vec<_> = v["windows"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|w| vec![text(w, "window_id"), marker(w, "is_focused"), text(w, "tab_count"), text(w, "title")])
                    .collect();
                table(&["WINDOW", "", "TABS", "TITLE"], &rows);
            });
        }
        "list-tabs" | "lst" => {
            let spec = Spec { values: &[(&["-w", "--window"], "window")], flags: &[] };
            let opts = parse(args, &spec)?;
            let tabs = session.call("list_tabs", json!({ "window_id": opts.value("window") }))?;
            session.show(&json!({ "tabs": tabs }), |v| {
                let rows: Vec<_> = v["tabs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|t| {
                        vec![text(t, "tab_id"), marker(t, "is_active"), text(t, "window_id"), text(t, "pane_count"), text(t, "title")]
                    })
                    .collect();
                table(&["TAB", "", "WINDOW", "PANES", "TITLE"], &rows);
            });
        }
        "list-panes" | "lsp" => {
            let spec = Spec { values: &[(&["-w", "--window"], "window"), (&["-t", "--tab"], "tab")], flags: &[] };
            let opts = parse(args, &spec)?;
            let params = json!({ "window_id": opts.value("window"), "tab_id": opts.value("tab") });
            let panes = session.call("list_panes", params)?;
            session.show(&json!({ "panes": panes }), |v| {
                let rows: Vec<_> = v["panes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|p| {
                        vec![
                            text(p, "session_id"),
                            marker(p, "is_active"),
                            text(p, "tab_id"),
                            format!("{}x{}", text(p, "columns"), text(p, "rows")),
                            text(p, "shell"),
                            text(p, "cwd"),
                        ]
                    })
                    .collect();
                table(&["PANE", "", "TAB", "SIZE", "PROGRAM", "DIRECTORY"], &rows);
            });
        }
        "list-profiles" => {
            parse(args, &NO_OPTIONS)?;
            let profiles = session.call("list_profiles", json!({}))?;
            session.show(&json!({ "profiles": profiles }), |v| {
                let rows: Vec<_> = v["profiles"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|p| vec![text(p, "name"), marker(p, "is_default"), text(p, "id")])
                    .collect();
                table(&["PROFILE", "", "ID"], &rows);
            });
        }
        "active-pane" => {
            parse(args, &NO_OPTIONS)?;
            let pane = session.call("get_active_pane", json!({}))?;
            session.show(&pane, |p| {
                println!("{}  tab {}  {}x{}  {}  {}", text(p, "session_id"), text(p, "tab_id"), text(p, "columns"), text(p, "rows"), text(p, "shell"), text(p, "cwd"));
            });
        }
        "capture-pane" | "capturep" => {
            let spec = Spec {
                values: &[(&["-t", "--target"], "target"), (&["-l", "--max-lines"], "max-lines")],
                flags: &[(&["--last-prompt"], "last-prompt")],
            };
            let opts = parse(args, &spec)?;
            let params = json!({
                "session_id": opts.value("target"),
                "max_lines": opts.number("max-lines")?.unwrap_or(200),
                "source": if opts.flag("last-prompt") { "last_prompt" } else { "scrollback" },
            });
            let output = session.call("read_pane_output", params)?;
            session.show(&output, |o| println!("{}", text(o, "content")));
        }
        "get-pane-context" => {
            let spec = Spec {
                values: &[(&["-t", "--target"], "target"), (&["--max-lines"], "max-lines"), (&["--max-chars"], "max-chars")],
                flags: &[],
            };
            let opts = parse(args, &spec)?;
            let params = json!({
                "session_id": opts.value("target"),
                "max_lines": opts.number("max-lines")?.unwrap_or(30),
                "max_chars": opts.number("max-chars")?.unwrap_or(4000),
            });
            let context = session.call("get_pane_context", params)?;
            session.show(&context, |c| println!("{}", text(c, "content")));
        }
        "pane-status" => {
            let opts = parse(args, &TARGET)?;
            let status = session.call("get_process_status", json!({ "session_id": opts.value("target") }))?;
            session.show(&status, |s| {
                print!("{} (pid {})", text(s, "state"), text(s, "pid"));
                if s["has_exit_code"].as_bool().unwrap_or(false) {
                    print!(" (code {})", text(s, "exit_code"));
                }
                println!();
            });
        }
        "new-tab" | "neww" => {
            let spec = Spec {
                values: &[
                    (&["--window-id"], "window"),
                    (&["-c", "--command"], "command"),
                    (&["-n", "--name"], "title"),
                    (&["-d", "--cwd"], "cwd"),
                    (&["-p", "--profile"], "profile"),
                    // Accepted for wtcli compatibility; smarterterm has no agent profiles yet.
                    (&["--agent-provider"], "agent-provider"),
                ],
                flags: &[(&["--background"], "background")],
            };
            let opts = parse(args, &spec)?;
            let params = json!({
                "window_id": opts.value("window"),
                "commandline": opts.value("command"),
                "title": opts.value("title"),
                "cwd": opts.value("cwd"),
                "profile": opts.value("profile"),
                "background": opts.flag("background"),
            });
            let created = session.call("create_tab", params)?;
            session.show(&created, |c| println!("Tab {} created, pane {}.", text(c, "tab_id"), text(c, "session_id")));
        }
        "split-pane" | "splitw" => {
            let spec = Spec {
                values: &[
                    (&["-t", "--target"], "target"),
                    (&["-d", "--direction"], "direction"),
                    (&["-s", "--size"], "size"),
                    (&["-c", "--command"], "command"),
                    (&["-p", "--profile"], "profile"),
                    (&["--agent-provider"], "agent-provider"),
                ],
                // Older spellings: -H splits downwards, -v to the right.
                flags: &[(&["-H"], "down"), (&["-v"], "right")],
            };
            let opts = parse(args, &spec)?;
            let direction = match opts.value("direction") {
                Some(direction) => Some(direction.to_string()),
                None if opts.flag("down") => Some("down".into()),
                None if opts.flag("right") => Some("right".into()),
                None => None,
            };
            let params = json!({
                "session_id": opts.value("target"),
                "direction": direction,
                "commandline": opts.value("command"),
                "profile": opts.value("profile"),
            });
            let created = session.call("split_pane", params)?;
            session.show(&created, |c| println!("Pane {} created.", text(c, "session_id")));
        }
        "kill-pane" | "killp" => {
            let opts = parse(args, &TARGET)?;
            let done = session.call("close_pane", json!({ "session_id": opts.value("target") }))?;
            session.show(&done, |d| println!("Session {} closed.", text(d, "session_id")));
        }
        "focus-pane" | "focusp" => {
            let opts = parse(args, &TARGET)?;
            let done = session.call("focus_pane", json!({ "session_id": opts.value("target") }))?;
            session.show(&done, |d| println!("Session {} focused.", text(d, "session_id")));
        }
        // What the agent helper's list of sessions runs to resume a session that ran in a
        // terminal. EVENT is its `resume_in_new_agent_tab` event; the answer is a receipt
        // (`request_id`, `success`, `result`), and a failed one also ends with status 1.
        "get-settings" => {
            let spec = Spec { values: &[], flags: &[(&["--custom-acp-commands"], "custom")] };
            let opts = parse(args, &spec)?;
            let settings = session.call("get_settings", json!({ "custom_acp_commands": opts.flag("custom") }))?;
            // JSON either way: it is for programs.
            println!("{settings}");
        }
        "native-profile-resume" => {
            let spec = Spec { values: &[(&["-w", "--window-id"], "window")], flags: &[] };
            let opts = parse(args, &spec)?;
            let [event] = opts.rest.as_slice() else { return Err("native-profile-resume takes the event as one JSON argument".into()) };
            let event: Value = serde_json::from_str(event).map_err(|err| format!("the event is not JSON: {err}"))?;
            let mut params = event.get("params").cloned().unwrap_or(event);
            if let Some(window) = opts.value("window") {
                params["window_id"] = json!(window);
            }
            let receipt = session.call("native_profile_resume", params)?;
            let ok = receipt["success"].as_bool() == Some(true);
            session.show(&receipt, |r| match ok {
                true => println!("Session resumed in pane {}.", text(&r["result"], "session_id")),
                false => println!("{}", text(r, "error")),
            });
            if !ok {
                std::process::exit(1);
            }
        }
        "screenshot" => {
            let spec = Spec { values: &[(&["-w", "--window-id"], "window"), (&["-o", "--output"], "output")], flags: &[] };
            let opts = parse(args, &spec)?;
            // The terminal writes the file, and it runs somewhere else: give it the whole path.
            let output = Path::new(opts.value("output").unwrap_or("smarterterm.png"));
            let output = std::path::absolute(output).map_err(|err| format!("{}: {err}", output.display()))?;
            let done = session.call("screenshot", json!({ "window_id": opts.value("window"), "path": output }))?;
            session.show(&done, |d| println!("{} ({}x{})", text(d, "path"), d["width"], d["height"]));
        }
        "send-keys" => {
            let spec = Spec { values: &[(&["-t", "--target"], "target")], flags: &[(&["--raw"], "raw")] };
            let opts = parse(args, &spec)?;
            if opts.rest.is_empty() {
                return Err("send-keys needs something to send".into());
            }
            // --raw sends the text as it is; otherwise key names such as Enter are translated.
            let keys = if opts.flag("raw") { opts.rest.join(" ") } else { keys_to_text(&opts.rest) };
            let done = session.call("send_input", json!({ "session_id": opts.value("target"), "text": keys }))?;
            session.show(&done, |_| {});
        }
        "wait-for" => {
            let spec = Spec {
                values: &[(&["-t", "--target"], "target"), (&["--interval"], "interval"), (&["--timeout"], "timeout")],
                flags: &[],
            };
            let opts = parse(args, &spec)?;
            let interval = std::time::Duration::from_millis(opts.number("interval")?.unwrap_or(500).max(10));
            let timeout = opts.number("timeout")?.unwrap_or(0);
            let started = std::time::Instant::now();
            loop {
                let status = match session.call("get_process_status", json!({ "session_id": opts.value("target") })) {
                    Ok(status) => status,
                    // A pane closes when its program ends, so a pane that is gone has exited.
                    Err(err) if err.starts_with("there is no pane") => {
                        json!({ "session_id": opts.value("target"), "state": "exited", "has_exit_code": false })
                    }
                    Err(err) => return Err(err),
                };
                if status["state"] == "exited" {
                    session.show(&status, |s| match s["has_exit_code"].as_bool() {
                        Some(true) => println!("exited (code {})", text(s, "exit_code")),
                        _ => println!("exited"),
                    });
                    break;
                }
                if timeout > 0 && started.elapsed().as_secs() >= timeout {
                    return Err(format!("still running after {timeout} s"));
                }
                std::thread::sleep(interval);
            }
        }
        "info" => {
            parse(args, &NO_OPTIONS)?;
            let methods = session.call("get_capabilities", json!({}));
            let info = json!({
                "socket": session.socket.to_string_lossy(),
                "connected": methods.is_ok(),
                "protocol_version": st_proto::PROTOCOL_VERSION,
                "methods": methods.clone().unwrap_or(json!([])),
            });
            session.show(&info, |i| {
                println!("socket:   {}", text(i, "socket"));
                println!("status:   {}", if i["connected"] == true { "connected" } else { "not connected" });
                println!("protocol: {}", text(i, "protocol_version"));
                let names: Vec<_> = i["methods"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                println!("methods:  {}", names.join(" "));
            });
            methods?;
        }
        "listen" => {
            let spec = Spec {
                values: &[
                    (&["-t", "--target"], "target"),
                    (&["--event"], "event"),
                    (&["--parent-pid"], "parent-pid"),
                    (&["--ready-token"], "ready-token"),
                ],
                // smarterterm is never started just to be listened to, so this changes nothing.
                flags: &[(&["--existing-only"], "existing-only"), (&["--time"], "time")],
            };
            let opts = parse(args, &spec)?;
            if let Some(parent) = opts.number("parent-pid")? {
                // Whoever started us may die without closing our output; do not outlive it.
                std::thread::spawn(move || {
                    while Path::new(&format!("/proc/{parent}")).exists() {
                        std::thread::sleep(std::time::Duration::from_secs(1));
                    }
                    std::process::exit(0);
                });
            }
            let print = |value: &Value| {
                use std::io::Write;
                println!("{value}");
                // Output is usually a pipe, which would otherwise hold events back.
                std::io::stdout().flush().ok();
            };
            st_proto::subscribe(
                session.socket,
                || {
                    if let Some(token) = opts.value("ready-token") {
                        print(&json!({ "_wtcli": "listener_ready", "token": token }));
                    }
                },
                |mut event| {
                    if event_matches(&event, opts.value("target"), opts.value("event")) {
                        // --time: when it arrived here, for reading a trace afterwards.
                        if opts.flag("time") && event.is_object() {
                            event["time"] = json!(clock());
                        }
                        print(&event);
                    }
                    true
                },
            )?;
        }
        "publish" => {
            let spec = Spec { values: &[], flags: &[(&["--existing-only"], "existing-only"), (&["--stdin"], "stdin")] };
            let opts = parse(args, &spec)?;
            let source = match (opts.flag("stdin"), opts.rest.as_slice()) {
                (true, []) => std::io::read_to_string(std::io::stdin()).map_err(|err| err.to_string())?,
                (false, [json]) => json.clone(),
                _ => return Err("publish takes the event as one JSON argument, or --stdin".into()),
            };
            let event: Value = serde_json::from_str(&source).map_err(|err| format!("the event is not JSON: {err}"))?;
            let done = session.call("send_event", event)?;
            session.show(&done, |_| {});
        }
        "send-event" | "se" => {
            let spec = Spec { values: &[(&["-e", "--event"], "event"), (&["-p", "--pane"], "pane")], flags: &[] };
            let opts = parse(args, &spec)?;
            let name = opts.value("event").ok_or("send-event needs -e EVENT")?;
            let mut params = match opts.rest.as_slice() {
                [] => json!({}),
                [json] => serde_json::from_str(json).map_err(|err| format!("the extra fields are not JSON: {err}"))?,
                _ => return Err("send-event takes at most one JSON argument".into()),
            };
            if !params.is_object() {
                return Err("the extra fields must be a JSON object".into());
            }
            params["event"] = json!(name);
            // No pane given means "not known", not "the focused one": guessing would attach the
            // event to the wrong pane.
            params["pane_id"] = json!(opts.value("pane").unwrap_or(""));
            let done = session.call("send_event", st_proto::event("agent_event", params))?;
            session.show(&done, |_| {});
        }
        "sidebar" => {
            let opts = parse(args, &Spec { values: &[(&["-w", "--window"], "window"), (&["--agents-only"], "agents_only"), (&["--open-session"], "open_session")], flags: &[] })?;
            let agents_only = match opts.value("agents_only") {
                Some("on") => Some(true),
                Some("off") => Some(false),
                Some(other) => return Err(format!("--agents-only wants on or off, not \"{other}\"")),
                None => None,
            };
            let state = session.call(
                "sidebar",
                json!({ "window_id": opts.value("window"), "agents_only": agents_only, "open_agent_session": opts.value("open_session") }),
            )?;
            session.show(&state, |v| {
                println!(
                    "{}, {} tab{} listed{}",
                    if v["visible"].as_bool() == Some(true) { "shown" } else { "hidden" },
                    text(v, "tabs_listed"),
                    if v["tabs_listed"].as_u64() == Some(1) { "" } else { "s" },
                    if v["agents_only"].as_bool() == Some(true) { ", agents only" } else { "" }
                );
                for id in v["agent_sessions"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    println!("agent session {id}");
                }
            });
        }
        "clipboard-image" => {
            parse(args, &NO_OPTIONS)?;
            let image = session.call("clipboard_image", json!({}))?;
            session.show(&image, |v| println!("{}", text(v, "path")));
        }
        "press-button" => {
            let opts = parse(args, &NO_OPTIONS)?;
            let done = session.call("press_notice_button", json!({ "text": opts.rest.join(" ") }))?;
            session.show(&done, |v| println!("{}", text(v, "text")));
        }
        "agent-hook" => {
            return Err(format!("\"{command}\" is not available yet"));
        }
        other => return Err(format!("unknown command \"{other}\"; run stctl --help")),
    }
    Ok(())
}

/// Show or hide the quake window. The smarterterm that has one toggles it; if none has, the
/// one this was called from (or the first found) opens it; if none is running, one is started
/// with only that window.
fn quake(json: bool) -> Result<(), String> {
    // What lets the window come to the front when a desktop shortcut ran this command.
    let token = std::env::var("XDG_ACTIVATION_TOKEN").ok().or_else(|| std::env::var("DESKTOP_STARTUP_ID").ok());
    let say = |state: &str| {
        if json {
            println!("{}", json!({ "state": state }));
        } else {
            println!("{state}");
        }
    };
    let sockets = st_proto::live_sockets();
    for socket in &sockets {
        let answer = st_proto::call(socket, "quake", json!({ "only_existing": true, "activation_token": token }));
        if let Ok(answer) = answer
            && answer["found"].as_bool() == Some(true)
        {
            say(answer["state"].as_str().unwrap_or("shown"));
            return Ok(());
        }
    }
    let own = std::env::var_os(st_proto::SOCKET_ENV).filter(|path| !path.is_empty()).map(std::path::PathBuf::from);
    if let Some(socket) = own.as_ref().or(sockets.first()) {
        let answer = st_proto::call(socket, "quake", json!({ "activation_token": token }))?;
        say(answer["state"].as_str().unwrap_or("opened"));
        return Ok(());
    }
    // No smarterterm yet: the one beside this program, else the one on the PATH.
    let beside = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join("smarterterm"))).filter(|path| path.is_file());
    let program = beside.unwrap_or_else(|| "smarterterm".into());
    std::process::Command::new(&program)
        .arg("--quake")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|err| format!("{} could not be started: {err}", program.display()))?;
    say("started");
    Ok(())
}

fn main() -> ExitCode {
    // Like other command-line tools, end quietly when the reader goes away (`stctl ... | grep -q`)
    // instead of panicking on the closed pipe: Rust ignores SIGPIPE by default.
    // SAFETY: setting a signal's disposition to the default, before any other thread exists.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // --json may come before or after the command, but not after "--", where everything is text.
    let limit = args.iter().position(|a| a == "--").unwrap_or(args.len());
    let json = match args[..limit].iter().position(|a| a == "--json") {
        Some(index) => {
            args.remove(index);
            true
        }
        None => false,
    };
    let Some(command) = args.first().cloned() else {
        print!("{USAGE}");
        return ExitCode::from(2);
    };
    if matches!(command.as_str(), "-h" | "--help" | "help") {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }

    // The quake window belongs to whichever smarterterm has it: every one is asked.
    if command == "quake" {
        return match quake(json) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("stctl: {err}");
                ExitCode::FAILURE
            }
        };
    }

    let socket = match st_proto::find_socket() {
        Ok(socket) => socket,
        Err(err) => {
            eprintln!("stctl: {err}");
            return ExitCode::FAILURE;
        }
    };
    match run(&Session { socket: &socket, json }, &command, &args[1..]) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("stctl: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn key_names_become_characters() {
        assert_eq!(keys_to_text(&strings(&["ls -la", "Enter"])), "ls -la\r");
        assert_eq!(keys_to_text(&strings(&["C-c"])), "\u{3}");
        assert_eq!(keys_to_text(&strings(&["C-D", "Tab", "Escape", "Space", "BSpace"])), "\u{4}\t\u{1b} \u{7f}");
        // Not key names: sent as they are.
        assert_eq!(keys_to_text(&strings(&["C-", "C-12", "enter"])), "C-C-12enter");
    }

    #[test]
    fn options_values_flags_and_text() {
        let spec = Spec { values: &[(&["-t", "--target"], "target")], flags: &[(&["--raw"], "raw")] };
        let parsed = parse(&strings(&["--raw", "-t", "abc", "--", "--release", "-x"]), &spec).unwrap();
        assert_eq!(parsed.value("target"), Some("abc"));
        assert!(parsed.flag("raw"));
        assert_eq!(parsed.rest, ["--release", "-x"]);

        assert_eq!(parse(&strings(&["--target", "x", "hello"]), &spec).unwrap().rest, ["hello"]);
        assert!(parse(&strings(&["-t"]), &spec).unwrap_err().contains("needs a value"));
        assert!(parse(&strings(&["--bogus"]), &spec).unwrap_err().contains("unknown option"));
    }

    #[test]
    fn listen_filters_by_pane_and_name() {
        let mark = json!({ "type": "event", "method": "vt_sequence", "params": { "pane_id": "AB-1", "sequence": "osc:133;D;1" } });
        let hook = json!({ "type": "event", "method": "agent_event", "params": { "session_id": "cd-2", "event": "agent.task.completed" } });
        assert!(event_matches(&mark, None, None));
        assert!(event_matches(&mark, Some("ab-1"), Some("vt_sequence")));
        assert!(!event_matches(&mark, Some("cd-2"), None));
        assert!(!event_matches(&mark, None, Some("agent.*")));
        // An agent event matches by its envelope name or by the name it carries.
        assert!(event_matches(&hook, Some("cd-2"), Some("agent.*")));
        assert!(event_matches(&hook, None, Some("agent_event")));
        assert!(!event_matches(&hook, None, Some("agent.session.*")));
        assert!(event_matches(&hook, None, Some("*")));
    }
}
