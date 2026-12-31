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
        return Err(format!("the Ollama address is {value}: only plain http is supported"));
    }
    let url = if value.starts_with("http://") { value.to_string() } else { format!("http://{value}") };
    let mut url = Url::parse(url.trim_end_matches('/'), 11434).map_err(|err| format!("the Ollama address: {err}"))?;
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

/// A model Ollama has in memory (`GET /api/ps`): the context it was loaded with, and how many
/// seconds it stays loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    pub context: Option<u64>,
    pub seconds_left: Option<u64>,
}

/// The model `model` as Ollama has it loaded, if it does (`gemma4` is `gemma4:latest`).
/// Another client (another program on this machine) may have loaded it: asking for it with
/// another context size would make Ollama load it again, which it may not have room for.
pub fn loaded(chat: &Url, model: &str, now_unix: i64) -> Result<Option<Loaded>, String> {
    let url = Url { path: "/api/ps".into(), ..chat.clone() };
    let stream = connect(&url)?;
    stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).ok();
    let response = http::get(stream, &url).map_err(|err| format!("Ollama: {err}"))?;
    if response.status != 200 {
        return Err(format!("Ollama answered {}", response.status));
    }
    let value: Value = serde_json::from_str(&response.text()).map_err(|err| format!("Ollama sent something that is not JSON: {err}"))?;
    let full = |name: &str| if name.contains(':') { name.to_string() } else { format!("{name}:latest") };
    let wanted = full(model);
    Ok(value["models"].as_array().into_iter().flatten().find(|m| m["name"].as_str().or_else(|| m["model"].as_str()).map(full).as_deref() == Some(wanted.as_str())).map(|m| {
        Loaded {
            context: m["context_length"].as_u64().filter(|&n| n > 0),
            seconds_left: m["expires_at"].as_str().and_then(unix_seconds).map(|at| at.saturating_sub(now_unix).max(0) as u64),
        }
    }))
}

/// Seconds since 1970 of an RFC 3339 time (`2026-12-31T02:19:22.19+01:00`, `…Z`).
fn unix_seconds(text: &str) -> Option<i64> {
    let number = |s: &str| s.parse::<i64>().ok();
    let (date, rest) = text.split_once('T')?;
    let mut ymd = date.splitn(3, '-').map(number);
    let (y, m, d) = (ymd.next()??, ymd.next()??, ymd.next()??);
    let (time, offset) = rest.split_at(rest.find(['Z', 'z', '+', '-'])?);
    let mut hms = time.splitn(3, ':');
    let (h, min) = (number(hms.next()?)?, number(hms.next()?)?);
    let s = number(hms.next()?.split('.').next()?)?;
    let offset = match offset.chars().next()? {
        'Z' | 'z' => 0,
        sign => {
            let (oh, om) = offset[1..].split_once(':')?;
            let minutes = number(oh)? * 60 + number(om)?;
            if sign == '-' { -minutes } else { minutes }
        }
    };
    // Days from the civil date (H. Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    Some(days * 86_400 + h * 3600 + min * 60 + s - offset * 60)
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
    fn times_are_read_with_their_offset() {
        assert_eq!(unix_seconds("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(unix_seconds("2026-12-31T02:19:22.197247607+01:00"), Some(1_798_679_962));
        assert_eq!(unix_seconds("2026-12-31T01:19:22Z"), Some(1_798_679_962));
        assert_eq!(unix_seconds("2000-02-29T12:00:00-05:30"), Some(951_845_400));
        assert_eq!(unix_seconds("yesterday"), None);
    }

    #[test]
    fn a_loaded_model_is_found_with_its_context_and_time_left() {
        let body = r#"{"models":[{"name":"embed:latest","context_length":2048},{"name":"gemma4:latest","context_length":65536,"expires_at":"1970-01-01T00:30:00Z"}]}"#;
        let answer = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        let (url, server) = serve(answer.clone());
        assert_eq!(loaded(&url, "gemma4", 600).unwrap(), Some(Loaded { context: Some(65536), seconds_left: Some(1200) }));
        assert!(server.join().unwrap().starts_with("GET /api/ps HTTP/1.1\r\n"));
        let (url, _server) = serve(answer);
        assert_eq!(loaded(&url, "qwen4:35b", 0).unwrap(), None);
    }

    #[test]
    fn an_error_answer_says_what_ollama_said() {
        let answer = "HTTP/1.1 404 Not Found\r\nContent-Length: 32\r\n\r\n{\"error\":\"model 'x' not found\"}";
        let (url, _server) = serve(answer.to_string());
        let err = chat(connect(&url).unwrap(), &url, &Value::Null, |_| Ok(())).unwrap_err();
        assert_eq!(err, "Ollama answered 404: model 'x' not found");
    }
}
