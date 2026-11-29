//! smarterterm's control protocol.
//!
//! A running smarterterm listens on a Unix socket. A client sends one JSON object per line,
//! `{"id": 1, "method": "list_tabs", "params": {...}}`, and reads one line back,
//! `{"id": 1, "result": {...}}` or `{"id": 1, "error": "..."}`.
//!
//! Method names, parameters and result shapes follow the terminal protocol of Microsoft's
//! Intelligent Terminal (its `IProtocolServer` and `wtcli`), so that its agent tooling can talk
//! to smarterterm with few changes. Windows have numeric ids, tabs have numeric ids, and a pane
//! is identified by its `session_id`, a GUID string.
//!
//! Events: after a `subscribe` request the connection stays open and the terminal writes one
//! event per line, `{"type": "event", "method": "vt_sequence", "params": {...}}`. `send_event`
//! hands an event to every subscriber.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The upstream protocol version whose shapes this follows.
pub const PROTOCOL_VERSION: &str = "2.4";
/// Environment variable naming the socket of the smarterterm a program runs in.
pub const SOCKET_ENV: &str = "SMARTERTERM_SOCKET";
/// Environment variable holding the `session_id` of the pane a program runs in.
pub const PANE_ENV: &str = "SMARTERTERM_PANE";

/// The methods a smarterterm of this version answers.
pub const METHODS: &[&str] = &[
    "get_capabilities",
    "get_active_pane",
    "list_windows",
    "list_tabs",
    "list_panes",
    "list_profiles",
    "read_pane_output",
    "get_pane_context",
    "get_process_status",
    "get_settings",
    "create_tab",
    "split_pane",
    "close_pane",
    "focus_pane",
    "native_profile_resume",
    "send_input",
    "screenshot",
    "subscribe",
    "send_event",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Response {
    pub fn from(id: u64, outcome: Result<Value, String>) -> Self {
        match outcome {
            Ok(result) => Response { id, result: Some(result), error: None },
            Err(error) => Response { id, result: None, error: Some(error) },
        }
    }
}

/// The per-user directory that holds control sockets: `$XDG_RUNTIME_DIR/smarterterm`.
/// `None` without `XDG_RUNTIME_DIR`: there is then no directory only this user can reach.
pub fn socket_dir() -> Option<PathBuf> {
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    runtime.is_absolute().then(|| runtime.join("smarterterm"))
}

/// The socket a smarterterm process with this pid listens on.
pub fn socket_path(pid: u32) -> Option<PathBuf> {
    Some(socket_dir()?.join(format!("{pid}.sock")))
}

/// Find the socket to talk to: the one named by [`SOCKET_ENV`] (set inside every pane), else
/// the only one in [`socket_dir`]. With several smarterterms running and no variable, there is
/// no way to know which one is meant.
pub fn find_socket() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os(SOCKET_ENV).filter(|p| !p.is_empty()) {
        return Ok(PathBuf::from(path));
    }
    socket_dir().ok_or("XDG_RUNTIME_DIR is not set, so there is nowhere to look for smarterterm")?;
    let mut sockets = live_sockets();
    match sockets.len() {
        0 => Err("smarterterm is not running".into()),
        1 => Ok(sockets.remove(0)),
        n => Err(format!("{n} smarterterms are running; set {SOCKET_ENV} to the socket of the one you mean")),
    }
}

/// The sockets of the smarterterms that are running, in the order of their names.
pub fn live_sockets() -> Vec<PathBuf> {
    let Some(dir) = socket_dir() else { return Vec::new() };
    let mut sockets: Vec<PathBuf> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "sock"))
        // A socket file can outlive a smarterterm that crashed; only count live ones.
        .filter(|path| UnixStream::connect(path).is_ok())
        .collect();
    sockets.sort();
    sockets
}

/// Send one request and wait for its answer.
pub fn call(socket: &Path, method: &str, params: Value) -> Result<Value, String> {
    let stream = UnixStream::connect(socket)
        .map_err(|err| format!("cannot reach smarterterm at {}: {err}", socket.display()))?;
    let request = Request { id: 1, method: method.to_string(), params };
    let mut line = serde_json::to_string(&request).map_err(|err| err.to_string())?;
    line.push('\n');
    (&stream).write_all(line.as_bytes()).map_err(|err| err.to_string())?;

    let mut answer = String::new();
    BufReader::new(&stream).read_line(&mut answer).map_err(|err| err.to_string())?;
    if answer.is_empty() {
        return Err("smarterterm closed the connection without answering".into());
    }
    let response: Response = serde_json::from_str(&answer).map_err(|err| format!("unreadable answer: {err}"))?;
    match (response.result, response.error) {
        (_, Some(error)) => Err(error),
        (Some(result), None) => Ok(result),
        (None, None) => Ok(Value::Null),
    }
}

/// Build an event as subscribers receive it.
pub fn event(method: &str, params: Value) -> Value {
    serde_json::json!({ "type": "event", "method": method, "params": params })
}

/// Subscribe to the terminal's events and call `on_event` for each until it returns `false` or
/// the terminal goes away. `on_ready` runs once the subscription is in place.
pub fn subscribe(socket: &Path, on_ready: impl FnOnce(), mut on_event: impl FnMut(Value) -> bool) -> Result<(), String> {
    let stream = UnixStream::connect(socket)
        .map_err(|err| format!("cannot reach smarterterm at {}: {err}", socket.display()))?;
    let request = Request { id: 1, method: "subscribe".into(), params: Value::Null };
    let mut line = serde_json::to_string(&request).map_err(|err| err.to_string())?;
    line.push('\n');
    (&stream).write_all(line.as_bytes()).map_err(|err| err.to_string())?;

    let mut lines = BufReader::new(&stream).lines();
    let answer = lines.next().ok_or("smarterterm closed the connection without answering")?.map_err(|e| e.to_string())?;
    let response: Response = serde_json::from_str(&answer).map_err(|err| format!("unreadable answer: {err}"))?;
    if let Some(error) = response.error {
        return Err(error);
    }
    on_ready();
    for line in lines {
        let Ok(line) = line else { break };
        // A line that is not JSON would be a bug in the terminal; skip it rather than stop.
        if let Ok(event) = serde_json::from_str::<Value>(&line)
            && !on_event(event)
        {
            break;
        }
    }
    Ok(())
}

/// A new pane id: a random GUID in braces-free lower-case form, as upstream writes session ids.
pub fn new_session_id() -> String {
    let mut bytes = [0u8; 16];
    // /dev/urandom is always there on Linux; should reading fail, fall back to the clock and
    // the pid, which still gives distinct ids within one machine.
    let read = std::fs::File::open("/dev/urandom").and_then(|mut f| std::io::Read::read_exact(&mut f, &mut bytes));
    if read.is_err() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        bytes[..8].copy_from_slice(&(nanos as u64).to_le_bytes());
        bytes[8..12].copy_from_slice(&std::process::id().to_le_bytes());
    }
    // Mark it as a version-4 (random) UUID.
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    #[test]
    fn session_ids_are_distinct_guids() {
        let (a, b) = (new_session_id(), new_session_id());
        assert_ne!(a, b);
        assert_eq!(a.len(), 36);
        assert_eq!(a.split('-').map(str::len).collect::<Vec<_>>(), [8, 4, 4, 4, 12]);
        assert_eq!(&a[14..15], "4", "version 4");
        assert!(a.chars().all(|c| c == '-' || c.is_ascii_hexdigit()));
    }

    #[test]
    fn call_round_trips_over_a_socket() {
        let dir = std::env::temp_dir().join(format!("st-proto-test-{}", new_session_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (stream, _) = listener.accept().unwrap();
                let mut line = String::new();
                BufReader::new(&stream).read_line(&mut line).unwrap();
                let request: Request = serde_json::from_str(&line).unwrap();
                let outcome = match request.method.as_str() {
                    "echo" => Ok(request.params),
                    other => Err(format!("no method {other}")),
                };
                let mut answer = serde_json::to_string(&Response::from(request.id, outcome)).unwrap();
                answer.push('\n');
                (&stream).write_all(answer.as_bytes()).unwrap();
            }
        });
        assert_eq!(call(&path, "echo", serde_json::json!({ "a": [1, "ż"] })), Ok(serde_json::json!({ "a": [1, "ż"] })));
        assert_eq!(call(&path, "nope", Value::Null), Err("no method nope".into()));
        server.join().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(call(&path, "echo", Value::Null).unwrap_err().starts_with("cannot reach smarterterm"));
    }
}
