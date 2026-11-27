//! Ollama's chat API (`POST /api/chat`), streamed: one JSON object per line.

use std::io::BufRead;
use std::net::TcpStream;

use serde_json::Value;

use crate::http::{self, Url};

/// Where Ollama listens, from `OLLAMA_HOST` as Ollama reads it: `host`, `host:port` or
/// `http://host:port`; unset means 127.0.0.1:11434. An address Ollama listens on for every
/// interface (`0.0.0.0`) is reached on 127.0.0.1.
pub fn endpoint(value: Option<&str>) -> Result<Url, String> {
    let value = value.map(str::trim).filter(|v| !v.is_empty()).unwrap_or("127.0.0.1:11434");
    if value.starts_with("https://") {
        return Err(format!("OLLAMA_HOST is {value}: only plain http is supported"));
    }
    let url = if value.starts_with("http://") { value.to_string() } else { format!("http://{value}") };
    let mut url = Url::parse(url.trim_end_matches('/'), 11434).map_err(|err| format!("OLLAMA_HOST: {err}"))?;
    url.host = match url.host.as_str() {
        "" | "0.0.0.0" => "127.0.0.1".into(),
        "::" => "::1".into(),
        other => other.into(),
    };
    url.path = "/api/chat".into();
    Ok(url)
}

/// Open a connection for one request. The caller may keep a clone of the stream to shut it down,
/// which ends a read in progress: that is how a turn is cancelled.
pub fn connect(url: &Url) -> Result<TcpStream, String> {
    url.connect().map_err(|err| format!("Ollama is not reachable at {}:{} ({err}). Is it running (`ollama serve`)?", url.host, url.port))
}

/// Send `body` and hand each line of the answer, parsed, to `on_line`. Stops at the end of the
/// answer, at the first error, or when `on_line` returns an error.
pub fn chat(stream: TcpStream, url: &Url, body: &Value, mut on_line: impl FnMut(Value) -> Result<(), String>) -> Result<(), String> {
    let mut response = http::post(stream, url, &[], &body.to_string()).map_err(|err| format!("Ollama: {err}"))?;
    if response.status != 200 {
        let status = response.status;
        let text = response.text();
        // Ollama's errors are `{"error": "..."}`.
        let message = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_string))
            .unwrap_or(text);
        return Err(format!("Ollama answered {status}: {}", message.trim()));
    }
    let mut line = String::new();
    loop {
        line.clear();
        match response.body.read_line(&mut line) {
            Ok(0) => return Ok(()),
            Ok(_) => {}
            Err(err) => return Err(format!("the answer from Ollama broke off: {err}")),
        }
        if line.trim().is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(line.trim()).map_err(|err| format!("Ollama sent something that is not JSON: {err}"))?;
        if let Some(error) = value.get("error").and_then(Value::as_str) {
            return Err(format!("Ollama: {error}"));
        }
        on_line(value)?;
    }
}

/// The models Ollama has (`GET /api/tags`), by name, in its order.
pub fn models(chat: &Url) -> Result<Vec<String>, String> {
    let url = Url { path: "/api/tags".into(), ..chat.clone() };
    let stream = connect(&url)?;
    stream.set_read_timeout(Some(std::time::Duration::from_secs(10))).ok();
    let response = http::get(stream, &url).map_err(|err| format!("Ollama: {err}"))?;
    let status = response.status;
    let text = response.text();
    if status != 200 {
        return Err(format!("Ollama answered {status}: {}", text.trim()));
    }
    let value: Value = serde_json::from_str(&text).map_err(|err| format!("Ollama sent something that is not JSON: {err}"))?;
    Ok(value["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|model| model["name"].as_str().or_else(|| model["model"].as_str()))
        .map(str::to_string)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::tests::serve;

    #[test]
    fn the_host_is_read_as_ollama_reads_it() {
        let at = |v: Option<&str>| {
            let url = endpoint(v).unwrap();
            (url.host, url.port, url.path)
        };
        assert_eq!(at(None), ("127.0.0.1".into(), 11434, "/api/chat".into()));
        assert_eq!(at(Some("http://gpu-box:8080/")), ("gpu-box".into(), 8080, "/api/chat".into()));
        assert_eq!(at(Some("0.0.0.0")), ("127.0.0.1".into(), 11434, "/api/chat".into()));
        assert_eq!(at(Some("[::1]:11500")), ("::1".into(), 11500, "/api/chat".into()));
        assert!(endpoint(Some("https://remote")).is_err());
    }

    #[test]
    fn a_chunked_stream_is_read_line_by_line() {
        // Chunk boundaries fall inside a line, as they may.
        let chunk = |data: &str| format!("{:x}\r\n{data}\r\n", data.len());
        let answer = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nTransfer-Encoding: chunked\r\n\r\n{}{}0\r\n\r\n",
            chunk("{\"message\":\"he\"}\n{\""),
            chunk("message\":\"llo\",\"done\":1}\n"),
        );
        let (mut url, server) = serve(answer);
        url.path = "/api/chat".into();
        let mut seen = Vec::new();
        chat(connect(&url).unwrap(), &url, &serde_json::json!({"model": "m"}), |line| {
            seen.push(line);
            Ok(())
        })
        .unwrap();
        assert_eq!(seen, [serde_json::json!({"message": "he"}), serde_json::json!({"message": "llo", "done": 1})]);
        let request = server.join().unwrap();
        assert!(request.starts_with("POST /api/chat HTTP/1.1\r\n"));
        assert!(request.ends_with("{\"model\":\"m\"}"));
    }

    #[test]
    fn the_models_are_listed_by_name() {
        let body = r#"{"models":[{"name":"gemma4:26b","model":"gemma4:26b"},{"model":"qwen3:8b"}]}"#;
        let (url, server) = serve(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()));
        assert_eq!(models(&url).unwrap(), ["gemma4:26b", "qwen3:8b"]);
        assert!(server.join().unwrap().starts_with("GET /api/tags HTTP/1.1\r\n"));
    }

    #[test]
    fn an_error_answer_says_what_ollama_said() {
        let answer = "HTTP/1.1 404 Not Found\r\nContent-Length: 32\r\n\r\n{\"error\":\"model 'x' not found\"}";
        let (url, _server) = serve(answer.to_string());
        let err = chat(connect(&url).unwrap(), &url, &Value::Null, |_| Ok(())).unwrap_err();
        assert_eq!(err, "Ollama answered 404: model 'x' not found");
    }
}
