//! Remote mode of the CLI: the same capabilities, called on a running server over HTTP.
//!
//! `sotun --server http://host:8700 --token stn_... call crm.lead.create --tenant acme --data '{...}'`
//!
//! No HTTP/TLS client crate is in the dependency set (see docs/DECISIONS.md `D-M3-http-client`):
//! - `http://` is spoken by a small HTTP/1.1 client over a tokio TCP stream (`Connection: close`);
//! - `https://` is delegated to the system `curl`, fed through a config on stdin so the token never
//!   appears in the process list. Put a TLS-terminating proxy in front of the server and use
//!   `https://` (curl) for anything that crosses a network you do not trust.

use std::time::Duration;

use serde_json::Value;
use sotun_types::{Error, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Where to send requests and who we are.
#[derive(Debug, Clone)]
pub struct Remote {
    scheme: String,
    authority: String,
    prefix: String,
    token: Option<String>,
}

pub struct Resp {
    pub status: u16,
    pub body: Vec<u8>,
}

fn cli_err(code: &str, detail: impl Into<String>) -> Error {
    Error::bad_request(code).detail(detail)
}

impl Remote {
    /// `server` = `http://host:port` or `https://host` (an optional path prefix is kept).
    pub fn new(server: &str, token: Option<String>) -> Result<Self> {
        let (scheme, rest) = server.trim().split_once("://").ok_or_else(|| {
            cli_err(
                "cli.bad_server",
                format!("`{server}` must start with http:// or https://"),
            )
        })?;
        if scheme != "http" && scheme != "https" {
            return Err(cli_err(
                "cli.bad_server",
                format!("unsupported scheme `{scheme}`; use http:// or https://"),
            ));
        }
        let (authority, prefix) = match rest.find('/') {
            Some(i) => (&rest[..i], rest[i..].trim_end_matches('/')),
            None => (rest, ""),
        };
        if authority.is_empty() {
            return Err(cli_err("cli.bad_server", "the server URL has no host"));
        }
        Ok(Self {
            scheme: scheme.into(),
            authority: authority.into(),
            prefix: prefix.into(),
            token: token.filter(|t| !t.trim().is_empty()),
        })
    }

    pub fn with_token(&self, token: Option<String>) -> Self {
        Self {
            token,
            ..self.clone()
        }
    }

    fn host_port(&self) -> (String, u16) {
        let default = if self.scheme == "https" { 443 } else { 80 };
        let a = &self.authority;
        if let Some(rest) = a.strip_prefix('[') {
            // [::1]:8700
            if let Some((h, tail)) = rest.split_once(']') {
                return (
                    h.to_string(),
                    tail.strip_prefix(':')
                        .and_then(|p| p.parse().ok())
                        .unwrap_or(default),
                );
            }
        }
        match a.rsplit_once(':') {
            Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty() => {
                (h.to_string(), p.parse().unwrap_or(default))
            }
            _ => (a.to_string(), default),
        }
    }

    fn url(&self, path: &str) -> String {
        format!(
            "{}://{}{}{}",
            self.scheme, self.authority, self.prefix, path
        )
    }

    /// One request. `headers` are extra; `Authorization` comes from the token.
    pub async fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        headers: &[(&str, String)],
    ) -> Result<Resp> {
        let payload = body.map(|b| serde_json::to_vec(b).unwrap_or_default());
        let mut hs: Vec<(String, String)> = vec![
            ("Accept".into(), "application/json".into()),
            (
                "User-Agent".into(),
                format!("sotun-cli/{}", env!("CARGO_PKG_VERSION")),
            ),
        ];
        if let Some(t) = &self.token {
            hs.push(("Authorization".into(), format!("Bearer {t}")));
        }
        if payload.is_some() {
            hs.push(("Content-Type".into(), "application/json".into()));
        }
        for (k, v) in headers {
            hs.push((k.to_string(), v.clone()));
        }
        let fut = async {
            if self.scheme == "https" {
                self.via_curl(method, path, &hs, payload.as_deref()).await
            } else {
                self.via_tcp(method, path, &hs, payload.as_deref()).await
            }
        };
        tokio::time::timeout(Duration::from_secs(120), fut)
            .await
            .map_err(|_| {
                Error::unavailable().detail("the server did not answer within 120 seconds")
            })?
    }

    /// Request that must succeed (2xx) and return JSON; a problem response becomes the CLI error.
    pub async fn json(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        headers: &[(&str, String)],
    ) -> Result<Value> {
        let r = self.send(method, path, body, headers).await?;
        let parsed = serde_json::from_slice::<Value>(&r.body);
        if (200..300).contains(&r.status) {
            return Ok(parsed.unwrap_or(Value::Null));
        }
        Err(r.error())
    }

    async fn via_tcp(
        &self,
        method: &str,
        path: &str,
        hs: &[(String, String)],
        payload: Option<&[u8]>,
    ) -> Result<Resp> {
        let (host, port) = self.host_port();
        let mut stream = tokio::net::TcpStream::connect((host.as_str(), port))
            .await
            .map_err(|e| {
                Error::unavailable().detail(format!("cannot connect to {host}:{port}: {e}"))
            })?;
        let mut req = format!(
            "{method} {}{} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nAccept-Encoding: identity\r\n",
            self.prefix, path, self.authority
        );
        for (k, v) in hs {
            if v.contains(['\r', '\n']) {
                return Err(cli_err(
                    "cli.bad_header",
                    format!("header `{k}` contains a line break"),
                ));
            }
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        req.push_str(&format!(
            "Content-Length: {}\r\n\r\n",
            payload.map_or(0, <[u8]>::len)
        ));
        let io = |e: std::io::Error| {
            Error::unavailable().detail(format!("connection to {host}:{port} failed: {e}"))
        };
        stream.write_all(req.as_bytes()).await.map_err(io)?;
        if let Some(p) = payload {
            stream.write_all(p).await.map_err(io)?;
        }
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.map_err(io)?;
        parse_response(&raw)
    }

    async fn via_curl(
        &self,
        method: &str,
        path: &str,
        hs: &[(String, String)],
        payload: Option<&[u8]>,
    ) -> Result<Resp> {
        let quote = |s: &str| {
            let mut o = String::from("\"");
            for c in s.chars() {
                match c {
                    '\\' => o.push_str("\\\\"),
                    '"' => o.push_str("\\\""),
                    '\n' => o.push_str("\\n"),
                    '\r' => o.push_str("\\r"),
                    '\t' => o.push_str("\\t"),
                    c => o.push(c),
                }
            }
            o.push('"');
            o
        };
        let mut cfg = format!(
            "silent\nshow-error\nrequest = {}\nurl = {}\nwrite-out = \"\\n%{{http_code}}\"\n",
            quote(method),
            quote(&self.url(path))
        );
        for (k, v) in hs {
            cfg.push_str(&format!("header = {}\n", quote(&format!("{k}: {v}"))));
        }
        if let Some(p) = payload {
            cfg.push_str(&format!(
                "data-binary = {}\n",
                quote(&String::from_utf8_lossy(p))
            ));
        }
        let mut child = tokio::process::Command::new("curl")
            .arg("--config")
            .arg("-")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| Error::unavailable().detail(format!("https:// needs the `curl` program ({e}); install curl or use an http:// URL behind a local TLS proxy")))?;
        if let Some(mut si) = child.stdin.take() {
            si.write_all(cfg.as_bytes())
                .await
                .map_err(|e| Error::internal().detail(e.to_string()))?;
        }
        let out = child
            .wait_with_output()
            .await
            .map_err(|e| Error::internal().detail(e.to_string()))?;
        if !out.status.success() {
            return Err(Error::unavailable().detail(format!(
                "curl failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        let text = out.stdout;
        let no_status = || Error::internal().detail("curl returned no status");
        let nl = text
            .iter()
            .rposition(|b| *b == b'\n')
            .ok_or_else(no_status)?;
        let status = std::str::from_utf8(&text[nl + 1..])
            .ok()
            .and_then(|s| s.trim().parse::<u16>().ok())
            .ok_or_else(no_status)?;
        Ok(Resp {
            status,
            body: text[..nl].to_vec(),
        })
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn parse_response(raw: &[u8]) -> Result<Resp> {
    let bad = |m: &str| Error::unavailable().detail(format!("unreadable HTTP response: {m}"));
    let split = find(raw, b"\r\n\r\n").ok_or_else(|| bad("no header end"))?;
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| bad("no status line"))?;
    let chunked = lines.any(|l| {
        l.to_ascii_lowercase()
            .replace(' ', "")
            .starts_with("transfer-encoding:chunked")
    });
    let rest = &raw[split + 4..];
    let body = if chunked {
        dechunk(rest).ok_or_else(|| bad("bad chunked body"))?
    } else {
        rest.to_vec()
    };
    Ok(Resp { status, body })
}

fn dechunk(mut b: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let eol = find(b, b"\r\n")?;
        let size = usize::from_str_radix(
            std::str::from_utf8(&b[..eol])
                .ok()?
                .split(';')
                .next()?
                .trim(),
            16,
        )
        .ok()?;
        b = &b[eol + 2..];
        if size == 0 {
            return Some(out);
        }
        if b.len() < size + 2 {
            return None;
        }
        out.extend_from_slice(&b[..size]);
        b = &b[size + 2..];
    }
}

impl Resp {
    /// The error a non-2xx response stands for: the server's problem+json when it sent one.
    pub fn error(&self) -> Error {
        if let Ok(e) = serde_json::from_slice::<Error>(&self.body)
            && !e.code.is_empty()
        {
            return e;
        }
        let text = String::from_utf8_lossy(&self.body);
        Error::new(self.status, format!("remote.http_{}", self.status))
            .detail(text.chars().take(300).collect::<String>())
    }
}
