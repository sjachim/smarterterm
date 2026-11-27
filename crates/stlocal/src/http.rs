//! Just enough HTTP/1.1 for servers on this machine (Ollama, the agent helper's tool server):
//! one POST per connection, the answer read as it arrives. No TLS.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;

/// Where a server listens, and the path of a URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    pub host: String,
    pub port: u16,
    pub path: String,
}

impl Url {
    /// `http://host[:port][/path]`; `default_port` when none is written.
    pub fn parse(url: &str, default_port: u16) -> Result<Self, String> {
        let rest = url.strip_prefix("http://").ok_or_else(|| format!("{url}: only http:// URLs are supported"))?;
        let (authority, path) = match rest.find('/') {
            Some(at) => (&rest[..at], &rest[at..]),
            None => (rest, "/"),
        };
        let (host, port) = if let Some(inner) = authority.strip_prefix('[') {
            // [v6-address]:port
            let (host, after) = inner.split_once(']').ok_or_else(|| format!("{url}: unclosed ["))?;
            let port = after.strip_prefix(':').map(str::parse::<u16>).transpose().map_err(|_| format!("{url}: bad port"))?;
            (host, port)
        } else {
            match authority.rsplit_once(':') {
                Some((host, port)) => (host, Some(port.parse::<u16>().map_err(|_| format!("{url}: bad port"))?)),
                None => (authority, None),
            }
        };
        Ok(Url { host: host.to_string(), port: port.unwrap_or(default_port), path: path.to_string() })
    }

    pub fn connect(&self) -> std::io::Result<TcpStream> {
        TcpStream::connect((self.host.as_str(), self.port))
    }
}

/// An answer whose head has been read; the body is read from `body`.
pub struct Response {
    pub status: u16,
    headers: Vec<(String, String)>,
    pub body: BufReader<Body<BufReader<TcpStream>>>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// The rest of the body as text.
    pub fn text(mut self) -> String {
        let mut text = String::new();
        self.body.read_to_string(&mut text).ok();
        text
    }
}

/// POST `body` (JSON) to `url` over `stream`, with extra `headers`, and read the answer's head.
pub fn post(stream: TcpStream, url: &Url, headers: &[(String, String)], body: &str) -> Result<Response, String> {
    request(stream, "POST", url, headers, body)
}

/// GET `url` over `stream` and read the answer's head.
pub fn get(stream: TcpStream, url: &Url) -> Result<Response, String> {
    request(stream, "GET", url, &[], "")
}

fn request(stream: TcpStream, method: &str, url: &Url, headers: &[(String, String)], body: &str) -> Result<Response, String> {
    let host = if url.host.contains(':') { format!("[{}]", url.host) } else { url.host.clone() };
    let mut request = format!(
        "{method} {} HTTP/1.1\r\nHost: {host}:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        url.path,
        url.port,
        body.len()
    );
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body);
    let mut writer = stream.try_clone().map_err(|err| err.to_string())?;
    writer.write_all(request.as_bytes()).and_then(|_| writer.flush()).map_err(|err| format!("could not send the request: {err}"))?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).map_err(|err| format!("no answer: {err}"))?;
    let status = line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| format!("the answer does not start like HTTP: {:?}", line.trim()))?;
    let mut headers = Vec::new();
    loop {
        line.clear();
        reader.read_line(&mut line).map_err(|err| err.to_string())?;
        let header = line.trim();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            headers.push((name.trim().to_string(), value.trim().to_string()));
        }
    }
    let find = |name: &str| headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone());
    let chunked = find("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    let length = if chunked { None } else { find("content-length").and_then(|v| v.parse::<usize>().ok()) };
    let body = BufReader::new(Body { inner: reader, chunked, left: length.unwrap_or(0), limited: length.is_some(), done: false });
    Ok(Response { status, headers, body })
}

/// An HTTP body: undoes chunked transfer encoding, and stops at Content-Length.
pub struct Body<R> {
    inner: R,
    chunked: bool,
    /// Bytes left in the current chunk, or of the Content-Length.
    left: usize,
    /// Whether `left` counts down a Content-Length.
    limited: bool,
    done: bool,
}

impl<R: BufRead> Read for Body<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.done {
            return Ok(0);
        }
        if !self.chunked {
            if !self.limited {
                return self.inner.read(buf);
            }
            if self.left == 0 {
                self.done = true;
                return Ok(0);
            }
            let wanted = buf.len().min(self.left);
            let read = self.inner.read(&mut buf[..wanted])?;
            self.left -= read;
            if read == 0 {
                self.done = true;
            }
            return Ok(read);
        }
        if self.left == 0 {
            let mut size = String::new();
            if self.inner.read_line(&mut size)? == 0 {
                self.done = true;
                return Ok(0);
            }
            let hex = size.trim().split(';').next().unwrap_or("");
            self.left = usize::from_str_radix(hex, 16)
                .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, format!("bad chunk size {hex:?}")))?;
            if self.left == 0 {
                self.done = true;
                return Ok(0);
            }
        }
        let wanted = buf.len().min(self.left);
        let read = self.inner.read(&mut buf[..wanted])?;
        if read == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        self.left -= read;
        if self.left == 0 {
            // The line end after each chunk's data.
            let mut end = String::new();
            self.inner.read_line(&mut end)?;
        }
        Ok(read)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn urls_are_split() {
        assert_eq!(Url::parse("http://127.0.0.1:39721/mcp", 80).unwrap(), Url { host: "127.0.0.1".into(), port: 39721, path: "/mcp".into() });
        assert_eq!(Url::parse("http://box", 11434).unwrap(), Url { host: "box".into(), port: 11434, path: "/".into() });
        assert_eq!(Url::parse("http://[::1]:5/x?y", 80).unwrap(), Url { host: "::1".into(), port: 5, path: "/x?y".into() });
        assert!(Url::parse("https://box", 80).is_err());
    }

    /// A one-shot HTTP server that answers with `answer` and returns the whole request it got.
    pub fn serve(answer: String) -> (Url, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buf = [0; 4096];
            loop {
                let n = socket.read(&mut buf).unwrap();
                request.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&request).into_owned();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let length = head.lines().find_map(|l| l.strip_prefix("Content-Length: ")).and_then(|n| n.parse::<usize>().ok()).unwrap_or(0);
                    if body.len() >= length || n == 0 {
                        break;
                    }
                }
            }
            socket.write_all(answer.as_bytes()).unwrap();
            String::from_utf8_lossy(&request).into_owned()
        });
        (Url { host: "127.0.0.1".into(), port, path: "/".into() }, handle)
    }

    #[test]
    fn a_body_stops_at_its_content_length() {
        let (url, _server) = serve("HTTP/1.1 202 Accepted\r\nContent-Length: 2\r\nX-A: b\r\n\r\nokEXTRA".into());
        let response = post(url.connect().unwrap(), &url, &[("X-Q".into(), "1".into())], "{}").unwrap();
        assert_eq!((response.status, response.header("x-a")), (202, Some("b")));
        assert_eq!(response.text(), "ok");
    }
}
