//! Minimal blocking HTTP/1.1 JSON client (plain http only).
//!
//! Used by the real model providers so Cognyx can talk to a local Ollama or
//! OpenAI-compatible server without pulling in an HTTP client dependency.

use serde_json::Value;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

struct Url {
    host: String,
    port: u16,
    path: String,
}

fn parse_url(url: &str) -> Result<Url, String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| format!("only http:// endpoints are supported, got '{url}'"))?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => {
            let port: u16 = p
                .parse()
                .map_err(|_| format!("invalid port in endpoint '{url}'"))?;
            (h.to_string(), port)
        }
        None => (authority.to_string(), 80),
    };
    if host.is_empty() {
        return Err(format!("missing host in endpoint '{url}'"));
    }
    Ok(Url {
        host,
        port,
        path: path.to_string(),
    })
}

fn decode_chunked(mut body: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let line_end = body
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| "malformed chunked response".to_string())?;
        let size_line = String::from_utf8_lossy(&body[..line_end]);
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|_| format!("bad chunk size '{size_hex}'"))?;
        body = &body[line_end + 2..];
        if size == 0 {
            break;
        }
        if body.len() < size {
            return Err("truncated chunked response".into());
        }
        out.extend_from_slice(&body[..size]);
        body = &body[size..];
        if body.starts_with(b"\r\n") {
            body = &body[2..];
        }
    }
    Ok(out)
}

/// Send a JSON HTTP request and parse the JSON response body.
///
/// bearer, when set, is sent as an Authorization: Bearer header and is never logged.
pub fn http_json(
    url: &str,
    method: &str,
    payload: Option<&Value>,
    timeout_seconds: f64,
    bearer: Option<&str>,
) -> Result<Value, String> {
    let parsed = parse_url(url)?;
    let timeout = Duration::from_secs_f64(timeout_seconds.max(1.0));
    let addrs: Vec<_> = (parsed.host.as_str(), parsed.port)
        .to_socket_addrs()
        .map_err(|e| format!("cannot resolve {}: {e}", parsed.host))?
        .collect();
    let mut stream = None;
    let mut last_err = String::new();
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, timeout.min(Duration::from_secs(10))) {
            Ok(s) => {
                stream = Some(s);
                break;
            }
            Err(e) => last_err = e.to_string(),
        }
    }
    let mut stream = stream.ok_or_else(|| {
        format!(
            "cannot connect to {}:{}: {last_err}",
            parsed.host, parsed.port
        )
    })?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|e| e.to_string())?;

    let body = payload.map(|p| p.to_string()).unwrap_or_default();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}:{port}\r\nAccept: application/json\r\nConnection: close\r\n",
        path = parsed.path,
        host = parsed.host,
        port = parsed.port
    );
    if payload.is_some() {
        req.push_str("Content-Type: application/json\r\n");
    }
    if let Some(token) = bearer {
        req.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    req.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
    req.push_str(&body);
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("write to {url} failed: {e}"))?;

    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("read from {url} failed: {e}"))?;
    let header_end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| format!("malformed HTTP response from {url}"))?;
    let headers = String::from_utf8_lossy(&raw[..header_end]).to_string();
    let mut lines = headers.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("bad HTTP status line '{status_line}'"))?;
    let chunked = lines.clone().any(|l| {
        let l = l.to_ascii_lowercase();
        l.starts_with("transfer-encoding:") && l.contains("chunked")
    });
    let body_bytes = &raw[header_end + 4..];
    let decoded = if chunked {
        decode_chunked(body_bytes)?
    } else {
        body_bytes.to_vec()
    };
    let text = String::from_utf8_lossy(&decoded).to_string();
    if !(200..300).contains(&status) {
        let snippet: String = text.chars().take(300).collect();
        return Err(format!("HTTP {status} from {url}: {snippet}"));
    }
    serde_json::from_str(&text).map_err(|e| format!("invalid JSON from {url}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::net::TcpListener;
    use std::thread;

    fn serve_once(response: &'static str) -> (String, thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 8192];
            let n = s.read(&mut buf).unwrap();
            s.write_all(response.as_bytes()).unwrap();
            String::from_utf8_lossy(&buf[..n]).to_string()
        });
        (format!("http://{addr}"), handle)
    }

    #[test]
    fn posts_json_and_parses_content_length_response() {
        let (base, h) = serve_once(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\n{\"ok\":true}",
        );
        let v = http_json(
            &format!("{base}/api/generate"),
            "POST",
            Some(&json!({"a": 1})),
            5.0,
            None,
        )
        .unwrap();
        assert_eq!(v["ok"], true);
        let req = h.join().unwrap();
        assert!(req.starts_with("POST /api/generate HTTP/1.1"));
        assert!(req.contains("{\"a\":1}"));
    }

    #[test]
    fn decodes_chunked_response() {
        let (base, h) = serve_once(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n7\r\n{\"ok\":t\r\n4\r\nrue}\r\n0\r\n\r\n",
        );
        let v = http_json(&format!("{base}/api/tags"), "GET", None, 5.0, None).unwrap();
        assert_eq!(v["ok"], true);
        h.join().unwrap();
    }

    #[test]
    fn reports_http_errors() {
        let (base, h) = serve_once(
            "HTTP/1.1 404 Not Found\r\nContent-Length: 25\r\n\r\n{\"error\":\"model missing\"}",
        );
        let err = http_json(&format!("{base}/x"), "GET", None, 5.0, None).unwrap_err();
        assert!(err.contains("404"), "{err}");
        assert!(err.contains("model missing"), "{err}");
        h.join().unwrap();
    }

    #[test]
    fn rejects_https_endpoints() {
        let err = http_json("https://example.com/v1", "GET", None, 1.0, None).unwrap_err();
        assert!(err.contains("only http://"));
    }
}
