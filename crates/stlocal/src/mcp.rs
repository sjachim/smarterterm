//! A client for MCP servers: the tool servers the agent helper offers each session, through
//! which the agent acts in the terminal. Servers started as programs (stdio) and servers on
//! this machine over HTTP ("Streamable HTTP", which is how the helper offers its own).

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};

use crate::http::{self, Url};

/// The MCP protocol version asked for; servers answer with the one they speak.
const PROTOCOL_VERSION: &str = "2025-06-18";

/// A tool a server offers.
#[derive(Debug, Clone, PartialEq)]
pub struct Tool {
    pub name: String,
    pub description: String,
    /// JSON Schema of its arguments.
    pub input_schema: Value,
}

enum Transport {
    Stdio { child: Child, stdin: ChildStdin, stdout: BufReader<ChildStdout> },
    Http { url: Url, headers: Vec<(String, String)>, session: Option<String>, version: Option<String> },
}

/// A connected MCP server.
pub struct Server {
    pub name: String,
    transport: Transport,
    next_id: u64,
    pub tools: Vec<Tool>,
}

impl Server {
    /// Start `command` and list its tools.
    pub fn stdio(name: &str, command: &str, args: &[String], env: &[(String, String)], cwd: &Path) -> Result<Self, String> {
        let mut child = Command::new(command)
            .args(args)
            .envs(env.iter().cloned())
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| format!("the tool server {name} could not be started: {err}"))?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = BufReader::new(child.stdout.take().ok_or("no stdout")?);
        Server { name: name.to_string(), transport: Transport::Stdio { child, stdin, stdout }, next_id: 1, tools: Vec::new() }.start()
    }

    /// Connect to a server at an http:// URL, sending `headers` with every request.
    pub fn http(name: &str, url: &str, headers: Vec<(String, String)>) -> Result<Self, String> {
        let url = Url::parse(url, 80).map_err(|err| format!("the tool server {name}: {err}"))?;
        let transport = Transport::Http { url, headers, session: None, version: None };
        Server { name: name.to_string(), transport, next_id: 1, tools: Vec::new() }.start()
    }

    /// The handshake, then the list of tools.
    fn start(mut self) -> Result<Self, String> {
        let init = self.request(
            "initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": { "name": "stlocal", "version": env!("CARGO_PKG_VERSION") },
            }),
        )?;
        if let Transport::Http { version, .. } = &mut self.transport {
            *version = init["protocolVersion"].as_str().map(str::to_string);
        }
        self.notify("notifications/initialized")?;
        let mut cursor: Option<String> = None;
        loop {
            let params = match &cursor {
                Some(cursor) => json!({ "cursor": cursor }),
                None => json!({}),
            };
            let listed = self.request("tools/list", params)?;
            for tool in listed["tools"].as_array().into_iter().flatten() {
                let Some(name) = tool["name"].as_str() else { continue };
                self.tools.push(Tool {
                    name: name.to_string(),
                    description: tool["description"].as_str().unwrap_or_default().to_string(),
                    input_schema: tool.get("inputSchema").cloned().unwrap_or_else(|| json!({ "type": "object" })),
                });
            }
            cursor = listed["nextCursor"].as_str().map(str::to_string);
            if cursor.is_none() {
                return Ok(self);
            }
        }
    }

    /// Call a tool. The text it returns, and whether it says it failed.
    pub fn call(&mut self, tool: &str, arguments: Value) -> Result<(String, bool), String> {
        let result = self.request("tools/call", json!({ "name": tool, "arguments": arguments }))?;
        let mut text: Vec<String> = result["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| item["text"].as_str().map(str::to_string))
            .collect();
        if text.is_empty()
            && let Some(structured) = result.get("structuredContent")
        {
            text.push(structured.to_string());
        }
        Ok((text.join("\n"), result["isError"].as_bool().unwrap_or(false)))
    }

    fn notify(&mut self, method: &str) -> Result<(), String> {
        let message = json!({ "jsonrpc": "2.0", "method": method });
        match &mut self.transport {
            Transport::Stdio { stdin, .. } => write_line(stdin, &message, &self.name),
            Transport::Http { .. } => self.post(&message).map(|_| ()),
        }
    }

    /// Send a request and wait for its answer.
    fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let answer = match &mut self.transport {
            Transport::Stdio { stdin, stdout, .. } => {
                write_line(stdin, &message, &self.name)?;
                read_answer_stdio(stdin, stdout, id, &self.name)?
            }
            Transport::Http { .. } => self.post(&message)?.ok_or_else(|| format!("the tool server {} sent no answer to {method}", self.name))?,
        };
        if let Some(error) = answer.get("error") {
            let text = error["message"].as_str().unwrap_or("error");
            return Err(format!("{method} failed: {text}"));
        }
        Ok(answer.get("result").cloned().unwrap_or(Value::Null))
    }

    /// POST one message to an HTTP server; the answer to it, if it is a request.
    fn post(&mut self, message: &Value) -> Result<Option<Value>, String> {
        let Transport::Http { url, headers, session, version } = &mut self.transport else { unreachable!() };
        let mut all = headers.clone();
        all.push(("Accept".into(), "application/json, text/event-stream".into()));
        if let Some(session) = session.as_ref() {
            all.push(("Mcp-Session-Id".into(), session.clone()));
        }
        if let Some(version) = version.as_ref() {
            all.push(("MCP-Protocol-Version".into(), version.clone()));
        }
        let stream = url.connect().map_err(|err| format!("the tool server {} is not reachable: {err}", self.name))?;
        let mut response = http::post(stream, url, &all, &message.to_string()).map_err(|err| format!("the tool server {}: {err}", self.name))?;
        if let Some(id) = response.header("mcp-session-id") {
            *session = Some(id.to_string());
        }
        let Some(id) = message.get("id").cloned() else {
            return Ok(None); // a notification: 202, nothing to read
        };
        if response.status != 200 {
            let status = response.status;
            return Err(format!("the tool server {} answered {status}: {}", self.name, response.text().trim()));
        }
        let is_stream = response.header("content-type").is_some_and(|t| t.starts_with("text/event-stream"));
        if !is_stream {
            let answer: Value = serde_json::from_str(&response.text()).map_err(|err| format!("the tool server {} sent no JSON: {err}", self.name))?;
            let answers = match answer {
                Value::Array(all) => all,
                one => vec![one],
            };
            return Ok(answers.into_iter().find(|a| a.get("id") == Some(&id) && a.get("method").is_none()));
        }
        // Server-sent events: each event's `data:` lines are one message; ours ends the wait.
        let mut data = String::new();
        let mut line = String::new();
        loop {
            line.clear();
            if response.body.read_line(&mut line).map_err(|err| err.to_string())? == 0 {
                return Ok(None);
            }
            let text = line.trim_end_matches(['\r', '\n']);
            if let Some(chunk) = text.strip_prefix("data:") {
                data.push_str(chunk.strip_prefix(' ').unwrap_or(chunk));
                continue;
            }
            if !text.is_empty() || data.is_empty() {
                continue;
            }
            let event = std::mem::take(&mut data);
            if let Ok(answer) = serde_json::from_str::<Value>(&event)
                && answer.get("id") == Some(&id)
                && answer.get("method").is_none()
            {
                return Ok(Some(answer));
            }
        }
    }
}

fn write_line(stdin: &mut ChildStdin, message: &Value, name: &str) -> Result<(), String> {
    writeln!(stdin, "{message}").and_then(|_| stdin.flush()).map_err(|err| format!("the tool server {name} is gone: {err}"))
}

/// Read until the answer to request `id`. A request the server makes meanwhile is declined;
/// notifications are passed over.
fn read_answer_stdio(stdin: &mut ChildStdin, stdout: &mut BufReader<ChildStdout>, id: u64, name: &str) -> Result<Value, String> {
    let mut line = String::new();
    loop {
        line.clear();
        if stdout.read_line(&mut line).map_err(|err| err.to_string())? == 0 {
            return Err(format!("the tool server {name} ended"));
        }
        let Ok(message) = serde_json::from_str::<Value>(line.trim()) else { continue };
        if message.get("method").is_some() {
            if let Some(request_id) = message.get("id") {
                let decline = json!({ "jsonrpc": "2.0", "id": request_id, "error": { "code": -32601, "message": "not supported" } });
                write_line(stdin, &decline, name)?;
            }
            continue;
        }
        if message["id"].as_u64() == Some(id) {
            return Ok(message);
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Transport::Stdio { child, .. } = &mut self.transport {
            child.kill().ok();
            child.wait().ok();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tool server in a few lines of Python: one tool that echoes, and a request of its own
    /// before it answers, which the client must decline.
    const SERVER: &str = r#"
import json, sys
def send(o): sys.stdout.write(json.dumps(o) + "\n"); sys.stdout.flush()
for line in sys.stdin:
    m = json.loads(line)
    if "id" not in m or "method" not in m: continue
    if m["method"] == "initialize":
        send({"jsonrpc": "2.0", "id": "srv-1", "method": "roots/list"})
        send({"jsonrpc": "2.0", "id": m["id"], "result": {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "t"}}})
    elif m["method"] == "tools/list":
        send({"jsonrpc": "2.0", "id": m["id"], "result": {"tools": [{"name": "echo", "description": "Echo it", "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}}}]}})
    elif m["method"] == "tools/call":
        send({"jsonrpc": "2.0", "id": m["id"], "result": {"content": [{"type": "text", "text": "echo: " + m["params"]["arguments"]["text"]}]}})
"#;

    /// An MCP server over HTTP: answers by method, some as server-sent events, and insists on
    /// the session id it handed out and on the header the client was given.
    fn http_server() -> String {
        use std::io::Read;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for socket in listener.incoming() {
                let mut socket = socket.unwrap();
                let mut request = Vec::new();
                let mut buf = [0; 4096];
                let (head, body) = loop {
                    let n = socket.read(&mut buf).unwrap();
                    request.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&request).into_owned();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let length = head.lines().find_map(|l| l.strip_prefix("Content-Length: ")).and_then(|n| n.parse::<usize>().ok()).unwrap_or(0);
                        if body.len() >= length {
                            break (head.to_string(), body.to_string());
                        }
                    }
                };
                let message: Value = serde_json::from_str(&body).unwrap();
                let method = message["method"].as_str().unwrap_or_default();
                let id = message["id"].clone();
                let event = |v: Value| format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: message\r\ndata: {v}\r\n\r\n");
                let plain = |v: Value| {
                    let v = v.to_string();
                    format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{v}", v.len())
                };
                let answer = if !head.contains("Authorization: Bearer secret") {
                    "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n".to_string()
                } else if method == "initialize" {
                    let v = json!({ "jsonrpc": "2.0", "id": id, "result": { "protocolVersion": "2025-06-18", "capabilities": { "tools": {} } } });
                    format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nMcp-Session-Id: s-1\r\n\r\ndata: {v}\r\n\r\n")
                } else if !head.contains("Mcp-Session-Id: s-1") || !head.contains("MCP-Protocol-Version: 2025-06-18") {
                    "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n".to_string()
                } else if id.is_null() {
                    "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\n\r\n".to_string()
                } else if method == "tools/list" {
                    plain(json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": [{ "name": "run", "description": "Run it" }] } }))
                } else {
                    // A notification first, then the answer, in one stream.
                    let note = json!({ "jsonrpc": "2.0", "method": "notifications/progress", "params": {} });
                    let answer = json!({ "jsonrpc": "2.0", "id": id, "result": { "content": [{ "type": "text", "text": "accepted" }] } });
                    format!("{}data: {answer}\r\n\r\n", event(note))
                };
                socket.write_all(answer.as_bytes()).ok();
            }
        });
        format!("http://127.0.0.1:{port}/mcp")
    }

    #[test]
    fn a_server_over_http_is_used_with_its_session_and_headers() {
        let url = http_server();
        let mut server = Server::http("helper", &url, vec![("Authorization".into(), "Bearer secret".into())]).unwrap();
        assert_eq!(server.tools[0].name, "run");
        assert_eq!(server.tools[0].input_schema, json!({ "type": "object" }));
        assert_eq!(server.call("run", json!({})).unwrap(), ("accepted".to_string(), false));
        assert!(Server::http("helper", &url, vec![]).err().unwrap().contains("401"));
    }

    #[test]
    fn tools_are_listed_and_called() {
        let mut server = Server::stdio("t", "python3", &["-I".into(), "-c".into(), SERVER.into()], &[], Path::new("/")).unwrap();
        assert_eq!(server.tools.len(), 1);
        assert_eq!((server.tools[0].name.as_str(), server.tools[0].description.as_str()), ("echo", "Echo it"));
        assert_eq!(server.call("echo", json!({ "text": "hi" })).unwrap(), ("echo: hi".to_string(), false));
    }
}
