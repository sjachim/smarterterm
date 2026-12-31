//! stlocal: an agent for smarterterm's agent pane that runs a model on this machine.
//!
//! It speaks the Agent Client Protocol (ACP) on standard input and output, as the agent pane's
//! helper expects of an agent, and asks Ollama's chat API for each answer. The model gets the
//! tools of the MCP servers the helper offers the session (putting a command into the terminal,
//! opening a tab, asking the user) and a few of stlocal's own (`tools.rs`): reading, listing and
//! searching files, and, once the user allows it on the pane's permission card, running a command
//! for its output or changing a file. Few and plain, so that a local model can follow them.
//!
//! Usage: `stlocal --model NAME [--host ADDRESS] [--num-ctx N] [--think] [--read-only]`.
//! `--host` says where Ollama is (as `OLLAMA_HOST` does, which it overrides; by default
//! 127.0.0.1:11434). `--read-only` leaves out the tools that run commands or change files.
//! Without `--num-ctx`, a model Ollama already has loaded (for another program, say) is asked
//! with the context it was loaded with, so that Ollama does not load it again, and is not let go
//! of sooner than it would have been. Thinking is off unless `--think` turns it on.
//! `stlocal --list-models [--host ADDRESS]` prints the models Ollama has, one a line (for the
//! settings window).

mod http;
mod mcp;
mod ollama;
mod store;
mod tools;

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Write};
use std::net::{Shutdown, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use serde_json::{Value, json};

/// Rounds of tool calls in one turn before the agent gives up on the model.
const MAX_ROUNDS: usize = 12;

const SYSTEM_PROMPT: &str = "You are the assistant in the agent pane of smarterterm, a terminal for Linux. \
You run on a model on the user's own machine. Answer briefly and plainly. \
To find something out, look for yourself; do not ask the user for what you can look up. \
Use read_file, list_directory and search_files for files and folders: they need no permission. \
Use run_command_for_output only for what they cannot tell you (git, a build, a test run): the user must allow each command. \
When the instructions in the user's message say to act in the terminal, do it by calling one of the tools offered; \
never write a tool call as text.";

const READ_ONLY_PROMPT: &str = " You can read and search files, but not run commands or change files.";

#[derive(Debug, Clone)]
struct Options {
    model: String,
    num_ctx: Option<u64>,
    think: bool,
    /// Leave out the tools that run commands or change files.
    read_only: bool,
    endpoint: http::Url,
}

impl Options {
    fn parse(args: &[String], ollama_host: Option<&str>) -> Result<Self, String> {
        let mut model = None;
        let mut num_ctx = None;
        let mut think = false;
        let mut read_only = false;
        let mut host = ollama_host.map(str::to_string);
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--model" | "-m" => model = args.next().cloned(),
                "--num-ctx" => num_ctx = Some(args.next().and_then(|n| n.parse().ok()).ok_or("--num-ctx takes a number")?),
                "--think" => think = true,
                "--read-only" => read_only = true,
                "--host" => host = Some(args.next().cloned().ok_or("--host takes an address, such as 127.0.0.1:11434")?),
                other => return Err(format!("unknown argument {other:?}; usage: {USAGE}")),
            }
        }
        let model = model.filter(|m| !m.trim().is_empty()).ok_or("stlocal needs --model NAME (an Ollama model, see `ollama list`)")?;
        Ok(Options { model, num_ctx, think, read_only, endpoint: ollama::endpoint(host.as_deref())? })
    }
}

const USAGE: &str = "stlocal --model NAME [--host ADDRESS] [--num-ctx N] [--think] [--read-only]";

/// The Ollama address of `--list-models [--host ADDRESS]`: `--host`, else `OLLAMA_HOST`.
fn list_host(args: &[String], ollama_host: Option<String>) -> Result<Option<String>, String> {
    match args {
        [] => Ok(ollama_host),
        [flag, host] if flag == "--host" => Ok(Some(host.clone())),
        _ => Err("usage: stlocal --list-models [--host ADDRESS]".into()),
    }
}

/// Seconds since 1970, now.
fn now_unix() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// How long Ollama keeps a model after a request that names no `keep_alive`, unless the server
/// was started with another `OLLAMA_KEEP_ALIVE`.
const OLLAMA_KEEP_ALIVE: u64 = 300;

/// Writes messages to the helper, one JSON object per line, from any thread.
#[derive(Clone)]
struct Out(Arc<Mutex<Box<dyn Write + Send>>>);

impl Out {
    fn send(&self, message: Value) {
        let mut out = self.0.lock().unwrap_or_else(|e| e.into_inner());
        // The helper gone means we are done; nothing to report it to.
        let _ = writeln!(out, "{message}").and_then(|_| out.flush());
    }
    fn reply(&self, id: &Value, result: Value) {
        self.send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }
    fn fail(&self, id: &Value, code: i64, message: &str) {
        self.send(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }));
    }
    fn update(&self, session: &str, update: Value) {
        self.send(json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": session, "update": update } }));
    }
}

/// Requests stlocal sends the helper (a permission), waiting for their answers.
#[derive(Default)]
struct Requests {
    next: AtomicU64,
    waiting: Mutex<HashMap<u64, mpsc::Sender<Value>>>,
}

impl Requests {
    /// Send a request; its answer (the whole message) arrives on the receiver.
    fn send(&self, out: &Out, method: &str, params: Value) -> mpsc::Receiver<Value> {
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        let (tx, rx) = mpsc::channel();
        self.waiting.lock().unwrap_or_else(|e| e.into_inner()).insert(id, tx);
        out.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        rx
    }

    fn answered(&self, message: Value) {
        let Some(id) = message["id"].as_u64() else { return };
        if let Some(tx) = self.waiting.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
            let _ = tx.send(message);
        }
    }
}

/// What the user said to a permission card.
#[derive(Debug, PartialEq)]
enum Answer {
    Allowed,
    AllowedAlways,
    Refused,
    /// The turn was cancelled, or the card went away.
    Cancelled,
}

/// A conversation: what was said, the tool servers, and what stops its turn.
struct Session {
    cwd: PathBuf,
    /// What the session list shows: the user's first words.
    title: String,
    messages: Vec<Value>,
    servers: Vec<mcp::Server>,
    /// Tool name as the model sees it -> (server index, the server's name for it).
    tools: HashMap<String, (usize, String)>,
    tool_specs: Vec<Value>,
    /// Commands the user allowed for the rest of the session.
    allowed_commands: HashSet<String>,
}

/// What a running turn can be stopped by.
#[derive(Default)]
struct TurnControl {
    cancelled: AtomicBool,
    stream: Mutex<Option<TcpStream>>,
}

impl TurnControl {
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(stream) = self.stream.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            stream.shutdown(Shutdown::Both).ok();
        }
    }
}

struct Agent {
    options: Options,
    out: Out,
    sessions: Mutex<HashMap<String, Arc<Mutex<Session>>>>,
    turns: Mutex<HashMap<String, Arc<TurnControl>>>,
    next_session: AtomicU64,
    requests: Requests,
    /// Where sessions are kept on disk; None keeps nothing (no home to keep them in).
    store: Option<PathBuf>,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--list-models") {
        // For the settings window: the models Ollama has, one name a line.
        let listed = list_host(&args[1..], std::env::var("OLLAMA_HOST").ok()).and_then(|host| ollama::endpoint(host.as_deref())).and_then(|url| ollama::models(&url));
        match listed {
            Ok(models) => models.iter().for_each(|model| println!("{model}")),
            Err(message) => {
                eprintln!("stlocal: {message}");
                std::process::exit(1);
            }
        }
        return;
    }
    let options = match Options::parse(&args, std::env::var("OLLAMA_HOST").ok().as_deref()) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("stlocal: {message}");
            std::process::exit(2);
        }
    };
    let agent = Arc::new(Agent {
        options,
        out: Out(Arc::new(Mutex::new(Box::new(std::io::stdout())))),
        sessions: Mutex::new(HashMap::new()),
        turns: Mutex::new(HashMap::new()),
        next_session: AtomicU64::new(1),
        requests: Requests::default(),
        store: store::default_dir(),
    });
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(message) = serde_json::from_str::<Value>(line.trim()) else { continue };
        agent.handle(message);
    }
}

impl Agent {
    fn handle(self: &Arc<Self>, message: Value) {
        let Some(method) = message["method"].as_str() else {
            return self.requests.answered(message);
        };
        let id = message.get("id").cloned();
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        match (method, id) {
            ("initialize", Some(id)) => self.out.reply(
                &id,
                json!({
                    "protocolVersion": 1,
                    "agentCapabilities": {
                        "loadSession": self.store.is_some(),
                        "promptCapabilities": {},
                        "mcpCapabilities": { "http": true, "sse": false },
                        "sessionCapabilities": if self.store.is_some() { json!({ "list": {} }) } else { json!({}) },
                    },
                    "agentInfo": { "name": "stlocal", "title": format!("{} (Ollama)", self.options.model), "version": env!("CARGO_PKG_VERSION") },
                    "authMethods": [],
                }),
            ),
            ("authenticate", Some(id)) => self.out.reply(&id, json!({})),
            ("session/new", Some(id)) => match self.new_session(&params) {
                Ok(session) => self.out.reply(&id, json!({ "sessionId": session })),
                Err(err) => self.out.fail(&id, -32603, &err),
            },
            ("session/list", Some(id)) => self.out.reply(&id, self.list_sessions(&params)),
            ("session/load", Some(id)) => match self.load_session(&params) {
                Ok(()) => self.out.reply(&id, json!({})),
                Err(err) => self.out.fail(&id, -32602, &err),
            },
            ("session/prompt", Some(id)) => {
                let agent = Arc::clone(self);
                std::thread::spawn(move || agent.prompt(id, params));
            }
            ("session/cancel", _) => {
                let session = params["sessionId"].as_str().unwrap_or_default();
                if let Some(turn) = self.turns.lock().unwrap_or_else(|e| e.into_inner()).get(session) {
                    turn.cancel();
                }
            }
            (other, Some(id)) => self.out.fail(&id, -32601, &format!("Method not found: {other}")),
            _ => {}
        }
    }

    fn new_session(&self, params: &Value) -> Result<String, String> {
        let id = store::new_id(self.next_session.fetch_add(1, Ordering::SeqCst));
        self.open_session(&id, params, Vec::new(), String::new());
        Ok(id)
    }

    /// The sessions kept, newest first, a page at a time (`cursor` is where the page starts).
    fn list_sessions(&self, params: &Value) -> Value {
        const PAGE: usize = 50;
        let Some(dir) = &self.store else { return json!({ "sessions": [] }) };
        let cwd = params["cwd"].as_str().map(Path::new);
        let start = params["cursor"].as_str().and_then(|c| c.parse::<usize>().ok()).unwrap_or(0);
        let all = store::list(dir, cwd);
        let page: Vec<Value> = all
            .iter()
            .skip(start)
            .take(PAGE)
            .map(|s| json!({ "sessionId": s.id, "cwd": s.cwd, "title": s.title, "updatedAt": s.updated_at }))
            .collect();
        let mut result = json!({ "sessions": page });
        if start + PAGE < all.len() {
            result["nextCursor"] = json!((start + PAGE).to_string());
        }
        result
    }

    /// Open a kept session again: replay what was said to the client, then carry on from it.
    fn load_session(&self, params: &Value) -> Result<(), String> {
        let dir = self.store.as_ref().ok_or("sessions are not kept: there is no home folder")?;
        let id = params["sessionId"].as_str().unwrap_or_default();
        let saved = store::load(dir, id)?;
        // In the folder the client asks for, else where the session was.
        let mut params = params.clone();
        if !params["cwd"].as_str().is_some_and(|dir| Path::new(dir).is_dir()) {
            params["cwd"] = json!(saved.cwd);
        }
        for update in replay(&saved.messages) {
            self.out.update(id, update);
        }
        self.open_session(id, &params, saved.messages, saved.title);
        Ok(())
    }

    /// Set up a session's tools and register it; `history` is what was said before.
    fn open_session(&self, id: &str, params: &Value, history: Vec<Value>, title: String) {
        let cwd = params["cwd"].as_str().map(PathBuf::from).filter(|dir| dir.is_dir()).unwrap_or_else(|| PathBuf::from("/"));
        let mut servers = Vec::new();
        for entry in params["mcpServers"].as_array().into_iter().flatten() {
            let name = entry["name"].as_str().unwrap_or("tools");
            let pairs = |key: &str| -> Vec<(String, String)> {
                entry[key]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|e| Some((e["name"].as_str()?.to_string(), e["value"].as_str()?.to_string())))
                    .collect()
            };
            // A program (stdio), or a URL (Streamable HTTP; the helper offers its own that way).
            let server = match (entry["command"].as_str(), entry["url"].as_str()) {
                (Some(command), _) => {
                    let args: Vec<String> = entry["args"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(str::to_string)).collect();
                    mcp::Server::stdio(name, command, &args, &pairs("env"), &cwd)
                }
                (None, Some(url)) if entry["type"].as_str() != Some("sse") => mcp::Server::http(name, url, pairs("headers")),
                _ => Err(format!("tool server {name}: neither a program nor an http URL; left out")),
            };
            match server {
                Ok(server) => servers.push(server),
                Err(err) => eprintln!("stlocal: {err}"),
            }
        }
        let (tools, mut tool_specs) = tool_table(&servers);
        // stlocal's own tools, unless a server offers one of the same name.
        let read_only = self.options.read_only;
        tool_specs.extend(tools::specs().into_iter().filter(|spec| {
            let name = spec["function"]["name"].as_str().unwrap_or_default();
            !tools.contains_key(name) && !(read_only && tools::changes_things(name))
        }));
        let prompt = if read_only { format!("{SYSTEM_PROMPT}{READ_ONLY_PROMPT}") } else { SYSTEM_PROMPT.to_string() };
        let mut messages = vec![json!({ "role": "system", "content": prompt })];
        messages.extend(history);
        let session = Session { cwd, title, messages, servers, tools, tool_specs, allowed_commands: HashSet::new() };
        self.sessions.lock().unwrap_or_else(|e| e.into_inner()).insert(id.to_string(), Arc::new(Mutex::new(session)));
    }

    /// Keep a session on disk, as it is after a turn.
    fn save(&self, id: &str, session: &mut Session) {
        let Some(dir) = &self.store else { return };
        if session.title.is_empty() {
            let first = session.messages.iter().find(|m| m["role"] == "user").and_then(|m| m["content"].as_str()).unwrap_or_default();
            session.title = store::title_of(first);
        }
        let saved = store::Saved {
            id: id.to_string(),
            cwd: session.cwd.clone(),
            title: session.title.clone(),
            updated_at: store::now_rfc3339(),
            model: self.options.model.clone(),
            messages: session.messages.iter().filter(|m| m["role"] != "system").cloned().collect(),
        };
        if let Err(err) = store::save(dir, &saved) {
            eprintln!("stlocal: the session could not be kept: {err}");
        }
    }

    fn prompt(&self, id: Value, params: Value) {
        let session_id = params["sessionId"].as_str().unwrap_or_default().to_string();
        let Some(session) = self.sessions.lock().unwrap_or_else(|e| e.into_inner()).get(&session_id).cloned() else {
            return self.out.fail(&id, -32602, &format!("there is no session {session_id}"));
        };
        let control = Arc::new(TurnControl::default());
        self.turns.lock().unwrap_or_else(|e| e.into_inner()).insert(session_id.clone(), Arc::clone(&control));
        let mut session = session.lock().unwrap_or_else(|e| e.into_inner());
        session.messages.push(json!({ "role": "user", "content": prompt_text(&params["prompt"]) }));
        let outcome = self.turn(&session_id, &mut session, &control);
        self.turns.lock().unwrap_or_else(|e| e.into_inner()).remove(&session_id);
        self.save(&session_id, &mut session);
        match outcome {
            _ if control.cancelled.load(Ordering::SeqCst) => self.out.reply(&id, json!({ "stopReason": "cancelled" })),
            Ok(usage) => self.out.reply(&id, json!({ "stopReason": "end_turn", "usage": usage })),
            Err(err) => self.out.fail(&id, -32603, &err),
        }
    }

    /// Ask the model until it answers without calling a tool. Returns the token counts.
    fn turn(&self, session_id: &str, session: &mut Session, control: &TurnControl) -> Result<Value, String> {
        let (mut input, mut output) = (0u64, 0u64);
        // A model already loaded is asked for as it is loaded (see the top of this file).
        let loaded = ollama::loaded(&self.options.endpoint, &self.options.model, now_unix()).ok().flatten();
        let num_ctx = self.options.num_ctx.or_else(|| loaded.as_ref().and_then(|l| l.context));
        let keep_alive = loaded.and_then(|l| l.seconds_left).filter(|&left| left > OLLAMA_KEEP_ALIVE);
        for _ in 0..MAX_ROUNDS {
            let mut body = json!({
                "model": self.options.model,
                "messages": session.messages,
                "stream": true,
            });
            if !session.tool_specs.is_empty() {
                body["tools"] = Value::Array(session.tool_specs.clone());
            }
            if let Some(num_ctx) = num_ctx {
                body["options"] = json!({ "num_ctx": num_ctx });
            }
            if let Some(seconds) = keep_alive {
                body["keep_alive"] = json!(seconds);
            }
            // Explicitly off: a model that can think does so unless told not to.
            body["think"] = json!(self.options.think);
            let stream = ollama::connect(&self.options.endpoint)?;
            *control.stream.lock().unwrap_or_else(|e| e.into_inner()) = stream.try_clone().ok();
            let (mut content, mut calls) = (String::new(), Vec::new());
            let result = ollama::chat(stream, &self.options.endpoint, &body, |line| {
                let message = &line["message"];
                if let Some(text) = message["thinking"].as_str().filter(|t| !t.is_empty()) {
                    self.out.update(session_id, json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": text } }));
                }
                if let Some(text) = message["content"].as_str().filter(|t| !t.is_empty()) {
                    content.push_str(text);
                    self.out.update(session_id, json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } }));
                }
                calls.extend(message["tool_calls"].as_array().into_iter().flatten().cloned());
                if line["done"].as_bool() == Some(true) {
                    input += line["prompt_eval_count"].as_u64().unwrap_or(0);
                    output += line["eval_count"].as_u64().unwrap_or(0);
                }
                Ok(())
            });
            *control.stream.lock().unwrap_or_else(|e| e.into_inner()) = None;
            if control.cancelled.load(Ordering::SeqCst) {
                return Ok(Value::Null);
            }
            result?;
            let mut said = json!({ "role": "assistant", "content": content });
            if !calls.is_empty() {
                said["tool_calls"] = Value::Array(calls.clone());
            }
            session.messages.push(said);
            if calls.is_empty() {
                return Ok(json!({ "inputTokens": input, "outputTokens": output, "totalTokens": input + output }));
            }
            for (n, call) in calls.iter().enumerate() {
                if control.cancelled.load(Ordering::SeqCst) {
                    return Ok(Value::Null);
                }
                let name = call["function"]["name"].as_str().unwrap_or_default().to_string();
                let arguments = match &call["function"]["arguments"] {
                    Value::String(text) => serde_json::from_str(text).unwrap_or(json!({})),
                    Value::Null => json!({}),
                    other => other.clone(),
                };
                let call_id = call["id"].as_str().map(str::to_string).unwrap_or_else(|| format!("call-{}-{n}", session.messages.len()));
                let offered = session.tool_specs.iter().any(|spec| spec["function"]["name"] == name.as_str());
                let (text, failed) = match session.tools.get(&name).cloned() {
                    Some((server, tool)) => {
                        self.out.update(
                            session_id,
                            json!({ "sessionUpdate": "tool_call", "toolCallId": call_id, "title": name, "kind": "other", "status": "in_progress", "rawInput": arguments }),
                        );
                        session.servers[server].call(&tool, arguments).unwrap_or_else(|err| (err, true))
                    }
                    None if offered && tools::is_own(&name) => match self.own_tool(session_id, session, control, &call_id, &name, &arguments) {
                        Some(result) => result,
                        None => return Ok(Value::Null), // cancelled
                    },
                    None => {
                        self.out.update(
                            session_id,
                            json!({ "sessionUpdate": "tool_call", "toolCallId": call_id, "title": name, "kind": "other", "status": "in_progress", "rawInput": arguments }),
                        );
                        let names: Vec<&str> = session.tool_specs.iter().filter_map(|spec| spec["function"]["name"].as_str()).collect();
                        (format!("There is no tool named {name:?}. The tools are: {}.", names.join(", ")), true)
                    }
                };
                self.out.update(
                    session_id,
                    json!({
                        "sessionUpdate": "tool_call_update",
                        "toolCallId": call_id,
                        "status": if failed { "failed" } else { "completed" },
                        "content": [{ "type": "content", "content": { "type": "text", "text": text } }],
                    }),
                );
                session.messages.push(json!({ "role": "tool", "content": text, "tool_name": name }));
            }
        }
        Err(format!("the model kept calling tools for {MAX_ROUNDS} rounds; stopped"))
    }

    /// Call one of stlocal's own tools, asking the user first where it must. None when the turn
    /// was cancelled meanwhile.
    fn own_tool(&self, session_id: &str, session: &mut Session, control: &TurnControl, call_id: &str, name: &str, args: &Value) -> Option<(String, bool)> {
        let plan = match tools::plan(name, args, &session.cwd) {
            Ok(plan) => plan,
            Err(err) => {
                self.out.update(
                    session_id,
                    json!({ "sessionUpdate": "tool_call", "toolCallId": call_id, "title": name, "kind": "other", "status": "in_progress", "rawInput": args }),
                );
                return Some((err, true));
            }
        };
        let call = tool_call_fields(call_id, &plan, args);
        let mut update = call.clone();
        update["sessionUpdate"] = json!("tool_call");
        update["status"] = json!(if plan.needs_permission { "pending" } else { "in_progress" });
        self.out.update(session_id, update);
        let command = plan.command.clone().unwrap_or_default();
        if plan.needs_permission && !(plan.kind == "execute" && session.allowed_commands.contains(&command)) {
            // The reason is shown with the call already; the card shows the command.
            let mut asked = call;
            if plan.kind == "execute" {
                asked.as_object_mut().map(|fields| fields.remove("content"));
            }
            match self.ask(session_id, control, asked, plan.kind == "execute") {
                Answer::Allowed => {}
                Answer::AllowedAlways => {
                    session.allowed_commands.insert(command);
                }
                Answer::Refused => return Some(("The user did not allow this. Do not try it again; say what you wanted to do, or ask.".into(), true)),
                Answer::Cancelled => return None,
            }
            self.out.update(session_id, json!({ "sessionUpdate": "tool_call_update", "toolCallId": call_id, "status": "in_progress" }));
        }
        Some(tools::run(name, args, &plan, &session.cwd))
    }

    /// Put a tool call to the user on the pane's permission card and wait for the answer.
    fn ask(&self, session_id: &str, control: &TurnControl, tool_call: Value, is_command: bool) -> Answer {
        let mut options = vec![json!({ "optionId": "allow", "name": "Allow", "kind": "allow_once" })];
        if is_command {
            options.push(json!({ "optionId": "always", "name": "Allow this command for the session", "kind": "allow_always" }));
        }
        options.push(json!({ "optionId": "reject", "name": "Don't allow", "kind": "reject_once" }));
        let answer = self.requests.send(&self.out, "session/request_permission", json!({ "sessionId": session_id, "toolCall": tool_call, "options": options }));
        loop {
            if control.cancelled.load(Ordering::SeqCst) {
                return Answer::Cancelled;
            }
            match answer.recv_timeout(Duration::from_millis(100)) {
                Ok(message) => return permission_answer(&message),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return Answer::Cancelled,
            }
        }
    }
}

/// What was said in a kept session, as the updates that show it: the user's words (without the
/// helper's instructions), the model's answers, and the tools it called.
fn replay(messages: &[Value]) -> Vec<Value> {
    let text = |kind: &str, text: &str| json!({ "sessionUpdate": kind, "content": { "type": "text", "text": text } });
    let mut updates = Vec::new();
    for (n, message) in messages.iter().enumerate() {
        let content = message["content"].as_str().unwrap_or_default();
        match message["role"].as_str() {
            Some("user") => updates.push(text("user_message_chunk", store::user_words(content))),
            Some("assistant") => {
                if !content.is_empty() {
                    updates.push(text("agent_message_chunk", content));
                }
                for (k, call) in message["tool_calls"].as_array().into_iter().flatten().enumerate() {
                    updates.push(json!({
                        "sessionUpdate": "tool_call",
                        "toolCallId": format!("replay-{n}-{k}"),
                        "title": call["function"]["name"],
                        "kind": "other",
                        "status": "completed",
                        "rawInput": call["function"]["arguments"],
                    }));
                }
            }
            _ => {}
        }
    }
    updates
}

/// The fields ACP gives a tool call: title, kind, the file concerned, and the change to it.
fn tool_call_fields(call_id: &str, plan: &tools::Plan, args: &Value) -> Value {
    let mut call = json!({ "toolCallId": call_id, "title": plan.title, "kind": plan.kind, "rawInput": args });
    if let Some(path) = &plan.path {
        call["locations"] = json!([{ "path": path }]);
    }
    if let (Some(path), Some((old, new))) = (&plan.path, &plan.diff) {
        call["content"] = json!([{ "type": "diff", "path": path, "oldText": old, "newText": new }]);
    }
    if let Some(command) = &plan.command {
        // Where the card looks for a command to show.
        call["rawInput"]["command"] = json!(command);
    }
    if let Some(reason) = &plan.reason {
        call["content"] = json!([{ "type": "content", "content": { "type": "text", "text": reason } }]);
    }
    call
}

fn permission_answer(message: &Value) -> Answer {
    let outcome = &message["result"]["outcome"];
    match (outcome["outcome"].as_str(), outcome["optionId"].as_str()) {
        (Some("selected"), Some("allow")) => Answer::Allowed,
        (Some("selected"), Some("always")) => Answer::AllowedAlways,
        (Some("selected"), _) => Answer::Refused,
        _ => Answer::Cancelled,
    }
}

/// The tools as the model is offered them, named as their servers name them; a name two
/// servers share gets its server's name in front.
fn tool_table(servers: &[mcp::Server]) -> (HashMap<String, (usize, String)>, Vec<Value>) {
    let mut count: HashMap<&str, usize> = HashMap::new();
    for tool in servers.iter().flat_map(|s| &s.tools) {
        *count.entry(tool.name.as_str()).or_default() += 1;
    }
    let mut table = HashMap::new();
    let mut specs = Vec::new();
    for (index, server) in servers.iter().enumerate() {
        for tool in &server.tools {
            let name = if count[tool.name.as_str()] > 1 { format!("{}_{}", server.name, tool.name) } else { tool.name.clone() };
            specs.push(json!({
                "type": "function",
                "function": { "name": name, "description": tool.description, "parameters": tool.input_schema },
            }));
            table.insert(name, (index, tool.name.clone()));
        }
    }
    (table, specs)
}

/// The text of an ACP prompt: its text blocks, and the text of resources it carries.
fn prompt_text(blocks: &Value) -> String {
    blocks
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| match block["type"].as_str() {
            Some("text") => block["text"].as_str().map(str::to_string),
            Some("resource") => block["resource"]["text"].as_str().map(|text| {
                let uri = block["resource"]["uri"].as_str().unwrap_or("resource");
                format!("{uri}:\n{text}")
            }),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_need_a_model() {
        assert!(Options::parse(&[], None).is_err());
        let options = Options::parse(&["--model".into(), "gemma4:26b".into(), "--num-ctx".into(), "16384".into()], Some("box:1234")).unwrap();
        assert_eq!((options.model.as_str(), options.num_ctx, options.think), ("gemma4:26b", Some(16384), false));
        assert_eq!((options.endpoint.host.as_str(), options.endpoint.port), ("box", 1234));
    }

    /// Sends each line written to it, parsed, to a channel.
    struct Lines(mpsc::Sender<Value>, Vec<u8>);

    impl Write for Lines {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.1.extend_from_slice(buf);
            while let Some(end) = self.1.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = self.1.drain(..=end).collect();
                let _ = self.0.send(serde_json::from_slice(&line).unwrap());
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// An Ollama that gives `answers` in turn, one per chat request, and returns the requests' bodies.
    /// It has no model loaded (`GET /api/ps`).
    fn scripted_ollama(answers: Vec<Vec<Value>>) -> (http::Url, std::thread::JoinHandle<Vec<Value>>) {
        scripted_ollama_with(json!({ "models": [] }), answers)
    }

    /// The same, with `running` as its answer to `GET /api/ps`.
    fn scripted_ollama_with(running: Value, answers: Vec<Vec<Value>>) -> (http::Url, std::thread::JoinHandle<Vec<Value>>) {
        use std::io::Read;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let mut bodies = Vec::new();
            let mut answers = answers.into_iter().peekable();
            while answers.peek().is_some() {
                let (mut socket, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut buf = [0; 8192];
                let body = loop {
                    let n = socket.read(&mut buf).unwrap();
                    request.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&request).into_owned();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let length = head.lines().find_map(|l| l.strip_prefix("Content-Length: ")).and_then(|n| n.parse::<usize>().ok()).unwrap_or(0);
                        if body.len() >= length {
                            break body.to_string();
                        }
                    }
                };
                if request.starts_with(b"GET /api/ps ") {
                    let data = running.to_string();
                    write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{data}", data.len()).unwrap();
                    continue;
                }
                let lines = answers.next().unwrap();
                bodies.push(serde_json::from_str(&body).unwrap());
                let data: String = lines.iter().map(|line| format!("{line}\n")).collect();
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\n\r\n{data}", data.len()).unwrap();
            }
            bodies
        });
        (http::Url { host: "127.0.0.1".into(), port, path: "/api/chat".into() }, handle)
    }

    /// An agent writing to a channel, keeping its sessions in `store`.
    fn test_agent(endpoint: http::Url, store: &Path) -> (Arc<Agent>, mpsc::Receiver<Value>) {
        let (tx, rx) = mpsc::channel();
        let options = Options { model: "m".into(), num_ctx: None, think: false, read_only: false, endpoint };
        let agent = Arc::new(Agent {
            options,
            out: Out(Arc::new(Mutex::new(Box::new(Lines(tx, Vec::new()))))),
            sessions: Mutex::new(HashMap::new()),
            turns: Mutex::new(HashMap::new()),
            next_session: AtomicU64::new(1),
            requests: Requests::default(),
            store: Some(store.to_path_buf()),
        });
        (agent, rx)
    }

    /// Everything the agent sends up to and including its answer to request `id`.
    fn until_answer(rx: &mpsc::Receiver<Value>, id: u64) -> Vec<Value> {
        let mut sent = Vec::new();
        loop {
            let message = rx.recv_timeout(Duration::from_secs(10)).expect("the agent went quiet");
            sent.push(message.clone());
            if message["id"] == id && message.get("method").is_none() {
                return sent;
            }
        }
    }

    #[test]
    fn a_session_is_kept_listed_and_carried_on_in_another_agent() {
        let dir = std::env::temp_dir().join(format!("stlocal-agent-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = dir.join(".sessions");
        let answer = |text: &str| vec![json!({ "message": { "role": "assistant", "content": text }, "done": true })];
        let (endpoint, ollama) = scripted_ollama(vec![answer("Blue."), answer("You asked about the sky.")]);

        let (agent, rx) = test_agent(endpoint.clone(), &store);
        agent.handle(json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }));
        let init = until_answer(&rx, 1).pop().unwrap();
        assert_eq!((init["result"]["agentCapabilities"]["loadSession"].as_bool(), init["result"]["agentCapabilities"]["sessionCapabilities"]["list"].is_object()), (Some(true), true));
        agent.handle(json!({ "jsonrpc": "2.0", "id": 2, "method": "session/new", "params": { "cwd": dir, "mcpServers": [] } }));
        let id = until_answer(&rx, 2).pop().unwrap()["result"]["sessionId"].as_str().unwrap().to_string();
        let prompt = "What colour is the sky?\n\n---\n\n# Working in smarterterm\nInstructions.";
        agent.handle(json!({ "jsonrpc": "2.0", "id": 3, "method": "session/prompt", "params": { "sessionId": id, "prompt": [{ "type": "text", "text": prompt }] } }));
        until_answer(&rx, 3);

        // Another agent (the next run of the app) lists it and loads it.
        let (agent, rx) = test_agent(endpoint, &store);
        agent.handle(json!({ "jsonrpc": "2.0", "id": 1, "method": "session/list", "params": {} }));
        let listed = until_answer(&rx, 1).pop().unwrap();
        assert_eq!(listed["result"]["sessions"][0]["sessionId"], id.as_str());
        assert_eq!(listed["result"]["sessions"][0]["title"], "What colour is the sky?");
        assert_eq!(listed["result"]["sessions"][0]["cwd"], dir.to_str().unwrap());
        agent.handle(json!({ "jsonrpc": "2.0", "id": 2, "method": "session/load", "params": { "sessionId": id, "cwd": dir, "mcpServers": [] } }));
        let replayed: Vec<(String, String)> = until_answer(&rx, 2)
            .iter()
            .filter(|m| m["method"] == "session/update")
            .map(|m| (m["params"]["update"]["sessionUpdate"].as_str().unwrap().to_string(), m["params"]["update"]["content"]["text"].as_str().unwrap_or_default().to_string()))
            .collect();
        assert_eq!(replayed, [("user_message_chunk".to_string(), "What colour is the sky?".to_string()), ("agent_message_chunk".to_string(), "Blue.".to_string())]);
        agent.handle(json!({ "jsonrpc": "2.0", "id": 3, "method": "session/prompt", "params": { "sessionId": id, "prompt": [{ "type": "text", "text": "What did I ask?" }] } }));
        assert_eq!(until_answer(&rx, 3).last().unwrap()["result"]["stopReason"], "end_turn");

        // The model saw the whole conversation, the earlier instructions included.
        let bodies = ollama.join().unwrap();
        let said: Vec<&str> = bodies[1]["messages"].as_array().unwrap().iter().map(|m| m["role"].as_str().unwrap()).collect();
        assert_eq!(said, ["system", "user", "assistant", "user"]);
        assert_eq!(bodies[1]["messages"][1]["content"], prompt);
        agent.handle(json!({ "jsonrpc": "2.0", "id": 4, "method": "session/load", "params": { "sessionId": "nope" } }));
        assert!(until_answer(&rx, 4).last().unwrap()["error"]["message"].as_str().unwrap().contains("no session"));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_model_another_program_loaded_is_asked_for_as_it_is_loaded() {
        let dir = std::env::temp_dir().join(format!("stlocal-agent-loaded-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Loaded with a 64k context for another half an hour.
        let expires = now_unix() + 1800;
        let running = json!({ "models": [{ "name": "m:latest", "context_length": 65536, "expires_at": store::rfc3339(expires as u64) }] });
        let answer = vec![json!({ "message": { "role": "assistant", "content": "Hi." }, "done": true })];
        let (endpoint, ollama) = scripted_ollama_with(running, vec![answer]);
        let (agent, rx) = test_agent(endpoint, &dir.join(".sessions"));
        agent.handle(json!({ "jsonrpc": "2.0", "id": 1, "method": "session/new", "params": { "cwd": dir, "mcpServers": [] } }));
        let id = until_answer(&rx, 1).pop().unwrap()["result"]["sessionId"].as_str().unwrap().to_string();
        agent.handle(json!({ "jsonrpc": "2.0", "id": 2, "method": "session/prompt", "params": { "sessionId": id, "prompt": [{ "type": "text", "text": "Hello" }] } }));
        until_answer(&rx, 2);
        let body = &ollama.join().unwrap()[0];
        assert_eq!(body["options"]["num_ctx"], 65536);
        let kept = body["keep_alive"].as_u64().unwrap();
        assert!((1790..=1800).contains(&kept), "keep_alive {kept}");
        assert_eq!(body["think"], false);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn the_address_can_be_given_on_the_command_line() {
        let options = Options::parse(&["--model".into(), "m".into(), "--host".into(), "127.0.0.1:11435".into()], Some("box:1234")).unwrap();
        assert_eq!((options.endpoint.host.as_str(), options.endpoint.port), ("127.0.0.1", 11435));
        assert_eq!(list_host(&["--host".into(), "a:1".into()], Some("b:2".into())).unwrap().as_deref(), Some("a:1"));
        assert_eq!(list_host(&[], Some("b:2".into())).unwrap().as_deref(), Some("b:2"));
        assert!(list_host(&["--nope".into()], None).is_err());
    }

    /// One prompt through the agent, with the model asking to run `command` and the user giving
    /// `answer` to the card. Returns what the agent sent, what Ollama was sent, and the folder.
    fn run_with_permission(name: &str, command: &str, answer: &str) -> (Vec<Value>, Vec<Value>, PathBuf) {
        let dir = std::env::temp_dir().join(format!("stlocal-agent-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let call = json!({ "function": { "name": tools::RUN_COMMAND, "arguments": { "command": command, "reason": "to try" } } });
        let (endpoint, ollama) = scripted_ollama(vec![
            vec![json!({ "message": { "role": "assistant", "content": "", "tool_calls": [call] }, "done": true })],
            vec![json!({ "message": { "role": "assistant", "content": "Finished." }, "done": true })],
        ]);
        let (agent, rx) = test_agent(endpoint, &dir.join(".sessions"));
        agent.handle(json!({ "jsonrpc": "2.0", "id": 1, "method": "session/new", "params": { "cwd": dir, "mcpServers": [] } }));
        let session = rx.recv().unwrap()["result"]["sessionId"].as_str().unwrap().to_string();
        agent.handle(json!({ "jsonrpc": "2.0", "id": 2, "method": "session/prompt", "params": { "sessionId": session, "prompt": [{ "type": "text", "text": "go" }] } }));
        let mut sent = Vec::new();
        loop {
            let message = rx.recv_timeout(Duration::from_secs(10)).expect("the agent went quiet");
            sent.push(message.clone());
            if message["method"] == "session/request_permission" {
                let outcome = json!({ "outcome": "selected", "optionId": answer });
                agent.handle(json!({ "jsonrpc": "2.0", "id": message["id"], "result": { "outcome": outcome } }));
            }
            if message["id"] == 2 {
                break;
            }
        }
        (sent, ollama.join().unwrap(), dir)
    }

    #[test]
    fn a_command_runs_once_the_user_allows_it() {
        let (sent, bodies, dir) = run_with_permission("allow", "echo made > made.txt; echo it is made", "allow");
        let asked = sent.iter().find(|m| m["method"] == "session/request_permission").expect("the user was asked");
        let call = &asked["params"]["toolCall"];
        assert_eq!((call["kind"].as_str(), call["title"].as_str()), (Some("execute"), Some("echo made > made.txt; echo it is made")));
        assert_eq!(call["rawInput"]["command"], "echo made > made.txt; echo it is made");
        let options: Vec<&str> = asked["params"]["options"].as_array().unwrap().iter().filter_map(|o| o["kind"].as_str()).collect();
        assert_eq!(options, ["allow_once", "allow_always", "reject_once"]);
        assert!(dir.join("made.txt").exists());
        // Ollama saw the tool's output, and stlocal's own tools on offer.
        let tool_message = bodies[1]["messages"].as_array().unwrap().iter().find(|m| m["role"] == "tool").unwrap();
        assert_eq!(tool_message["content"].as_str().unwrap().trim(), "it is made");
        let offered: Vec<&str> = bodies[0]["tools"].as_array().unwrap().iter().filter_map(|t| t["function"]["name"].as_str()).collect();
        assert!(offered.contains(&tools::READ_FILE) && offered.contains(&tools::RUN_COMMAND));
        assert_eq!(sent.last().unwrap()["result"]["stopReason"], "end_turn");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_command_the_user_refuses_does_not_run() {
        let (_, bodies, dir) = run_with_permission("refuse", "echo made > made.txt", "reject");
        assert!(!dir.join("made.txt").exists());
        let tool_message = bodies[1]["messages"].as_array().unwrap().iter().find(|m| m["role"] == "tool").unwrap();
        assert!(tool_message["content"].as_str().unwrap().contains("did not allow"));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_prompt_is_its_text_and_resources() {
        let blocks = json!([
            { "type": "text", "text": "fix this" },
            { "type": "image", "data": "..." },
            { "type": "resource", "resource": { "uri": "file:///a.txt", "text": "hello" } },
        ]);
        assert_eq!(prompt_text(&blocks), "fix this\n\nfile:///a.txt:\nhello");
    }
}
