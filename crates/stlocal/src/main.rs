//! stlocal: an agent for smarterterm's agent pane that runs a model on this machine.
//!
//! It speaks the Agent Client Protocol (ACP) on standard input and output, as the agent pane's
//! helper expects of an agent, and asks Ollama's chat API for each answer. The model gets only
//! the tools of the MCP servers the helper offers the session (putting a command into the
//! terminal, opening a tab, asking the user), which keeps what a local model must follow small.
//!
//! Usage: `stlocal --model NAME [--num-ctx N] [--think]`; `OLLAMA_HOST` says where Ollama is.

mod http;
mod mcp;
mod ollama;

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::net::{Shutdown, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

/// Rounds of tool calls in one turn before the agent gives up on the model.
const MAX_ROUNDS: usize = 12;

const SYSTEM_PROMPT: &str = "You are the assistant in the agent pane of smarterterm, a terminal for Linux. \
You run on a model on the user's own machine. Answer briefly and plainly. \
When the instructions in the user's message say to act in the terminal, do it by calling one of the tools offered; \
never write a tool call as text.";

#[derive(Debug, Clone)]
struct Options {
    model: String,
    num_ctx: Option<u64>,
    think: bool,
    endpoint: http::Url,
}

impl Options {
    fn parse(args: &[String], ollama_host: Option<&str>) -> Result<Self, String> {
        let mut model = None;
        let mut num_ctx = None;
        let mut think = false;
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--model" | "-m" => model = args.next().cloned(),
                "--num-ctx" => num_ctx = Some(args.next().and_then(|n| n.parse().ok()).ok_or("--num-ctx takes a number")?),
                "--think" => think = true,
                other => return Err(format!("unknown argument {other:?}; usage: stlocal --model NAME [--num-ctx N] [--think]")),
            }
        }
        let model = model.filter(|m| !m.trim().is_empty()).ok_or("stlocal needs --model NAME (an Ollama model, see `ollama list`)")?;
        Ok(Options { model, num_ctx, think, endpoint: ollama::endpoint(ollama_host)? })
    }
}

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

/// A conversation: what was said, the tool servers, and what stops its turn.
struct Session {
    messages: Vec<Value>,
    servers: Vec<mcp::Server>,
    /// Tool name as the model sees it -> (server index, the server's name for it).
    tools: HashMap<String, (usize, String)>,
    tool_specs: Vec<Value>,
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
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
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
        let Some(method) = message["method"].as_str() else { return }; // an answer: we ask nothing
        let id = message.get("id").cloned();
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        match (method, id) {
            ("initialize", Some(id)) => self.out.reply(
                &id,
                json!({
                    "protocolVersion": 1,
                    "agentCapabilities": { "loadSession": false, "promptCapabilities": {}, "mcpCapabilities": { "http": true, "sse": false } },
                    "agentInfo": { "name": "stlocal", "title": format!("{} (Ollama)", self.options.model), "version": env!("CARGO_PKG_VERSION") },
                    "authMethods": [],
                }),
            ),
            ("authenticate", Some(id)) => self.out.reply(&id, json!({})),
            ("session/new", Some(id)) => match self.new_session(&params) {
                Ok(session) => self.out.reply(&id, json!({ "sessionId": session })),
                Err(err) => self.out.fail(&id, -32603, &err),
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
        let (tools, tool_specs) = tool_table(&servers);
        let session = Session { messages: vec![json!({ "role": "system", "content": SYSTEM_PROMPT })], servers, tools, tool_specs };
        let id = format!("stlocal-{}-{}", std::process::id(), self.next_session.fetch_add(1, Ordering::SeqCst));
        self.sessions.lock().unwrap_or_else(|e| e.into_inner()).insert(id.clone(), Arc::new(Mutex::new(session)));
        Ok(id)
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
        match outcome {
            _ if control.cancelled.load(Ordering::SeqCst) => self.out.reply(&id, json!({ "stopReason": "cancelled" })),
            Ok(usage) => self.out.reply(&id, json!({ "stopReason": "end_turn", "usage": usage })),
            Err(err) => self.out.fail(&id, -32603, &err),
        }
    }

    /// Ask the model until it answers without calling a tool. Returns the token counts.
    fn turn(&self, session_id: &str, session: &mut Session, control: &TurnControl) -> Result<Value, String> {
        let (mut input, mut output) = (0u64, 0u64);
        for _ in 0..MAX_ROUNDS {
            let mut body = json!({
                "model": self.options.model,
                "messages": session.messages,
                "stream": true,
            });
            if !session.tool_specs.is_empty() {
                body["tools"] = Value::Array(session.tool_specs.clone());
            }
            if let Some(num_ctx) = self.options.num_ctx {
                body["options"] = json!({ "num_ctx": num_ctx });
            }
            if self.options.think {
                body["think"] = json!(true);
            }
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
                self.out.update(
                    session_id,
                    json!({ "sessionUpdate": "tool_call", "toolCallId": call_id, "title": name, "kind": "other", "status": "in_progress", "rawInput": arguments }),
                );
                let (text, failed) = match session.tools.get(&name).cloned() {
                    Some((server, tool)) => session.servers[server].call(&tool, arguments).unwrap_or_else(|err| (err, true)),
                    None => (format!("There is no tool named {name:?}. The tools are: {}.", session.tools.keys().cloned().collect::<Vec<_>>().join(", ")), true),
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
