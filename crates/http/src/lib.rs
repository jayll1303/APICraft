use std::collections::BTreeMap;
use std::fmt;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use apicraft_core::{AuthConfig, BruRequest, RequestBody, interpolate};

#[derive(Debug)]
pub enum HttpError {
    InvalidUrl(String),
    UnsupportedScheme(String),
    Io(std::io::Error),
    InvalidResponse(String),
}

impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl(u) => write!(f, "invalid URL: {u}"),
            Self::UnsupportedScheme(s) => write!(
                f,
                "unsupported URL scheme '{s}' (HTTPS/TLS transport is planned for M4)"
            ),
            Self::Io(e) => write!(f, "network I/O error: {e}"),
            Self::InvalidResponse(msg) => write!(f, "invalid HTTP response: {msg}"),
        }
    }
}

impl std::error::Error for HttpError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssertionOutcome {
    pub expression: String,
    pub expected: String,
    pub passed: bool,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub reason: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
    pub duration_ms: u128,
    pub assertions: Vec<AssertionOutcome>,
}

pub trait HttpTransport: fmt::Debug {
    fn execute(
        &self,
        request: &BruRequest,
        vars: &BTreeMap<String, String>,
    ) -> Result<HttpResponse, HttpError>;
}

#[derive(Debug, Clone)]
pub struct StdHttpTransport {
    pub timeout: Duration,
}

impl Default for StdHttpTransport {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(15),
        }
    }
}

struct ParsedUrl {
    host: String,
    port: u16,
    path_and_query: String,
}

fn parse_http_url(raw: &str) -> Result<ParsedUrl, HttpError> {
    let Some((scheme, remainder)) = raw.split_once("://") else {
        return Err(HttpError::InvalidUrl(raw.to_string()));
    };
    if scheme != "http" {
        return Err(HttpError::UnsupportedScheme(scheme.to_string()));
    }

    let (authority, path_part) = match remainder.find('/') {
        Some(idx) => (&remainder[..idx], &remainder[idx..]),
        None => (remainder, "/"),
    };

    if authority.is_empty() {
        return Err(HttpError::InvalidUrl(raw.to_string()));
    }

    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => {
            let parsed_port = p
                .parse::<u16>()
                .map_err(|_| HttpError::InvalidUrl(raw.to_string()))?;
            (h.to_string(), parsed_port)
        }
        None => (authority.to_string(), 80),
    };

    Ok(ParsedUrl {
        host,
        port,
        path_and_query: path_part.to_string(),
    })
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0;
    while i < input.len() {
        let b0 = input[i];
        let b1 = input.get(i + 1).copied().unwrap_or(0);
        let b2 = input.get(i + 2).copied().unwrap_or(0);

        out.push(char::from(TABLE[usize::from(b0 >> 2)]));
        out.push(char::from(
            TABLE[usize::from(((b0 & 0x03) << 4) | (b1 >> 4))],
        ));
        if i + 1 < input.len() {
            out.push(char::from(
                TABLE[usize::from(((b1 & 0x0f) << 2) | (b2 >> 6))],
            ));
        } else {
            out.push('=');
        }
        if i + 2 < input.len() {
            out.push(char::from(TABLE[usize::from(b2 & 0x3f)]));
        } else {
            out.push('=');
        }
        i += 3;
    }
    out
}

fn build_body(
    body: &RequestBody,
    vars: &BTreeMap<String, String>,
) -> (String, Option<&'static str>) {
    match body {
        RequestBody::None => (String::new(), None),
        RequestBody::Json(s) => (interpolate(s, vars), Some("application/json")),
        RequestBody::Text(s) => (interpolate(s, vars), Some("text/plain; charset=utf-8")),
        RequestBody::Xml(s) => (interpolate(s, vars), Some("application/xml")),
        RequestBody::Graphql(s) => (interpolate(s, vars), Some("application/json")),
        RequestBody::FormUrlEncoded(kvs) => {
            let pairs: Vec<String> = kvs
                .iter()
                .filter(|kv| kv.enabled)
                .map(|kv| {
                    format!(
                        "{}={}",
                        interpolate(&kv.key, vars),
                        interpolate(&kv.value, vars)
                    )
                })
                .collect();
            (pairs.join("&"), Some("application/x-www-form-urlencoded"))
        }
    }
}

fn evaluate_assertions(request: &BruRequest, status: u16, body: &str) -> Vec<AssertionOutcome> {
    let mut outcomes = Vec::new();
    for kv in &request.assertions {
        if !kv.enabled {
            continue;
        }
        let expr = kv.key.trim();
        let expected = kv.value.trim();

        let (passed, detail) = if expr == "res.status" {
            if let Some(target) = expected.strip_prefix("eq ") {
                let actual = status.to_string();
                let ok = actual == target.trim();
                (ok, format!("actual={actual}, expected={}", target.trim()))
            } else {
                (false, format!("unsupported status operator: '{expected}'"))
            }
        } else if expr == "res.body" {
            if let Some(needle) = expected.strip_prefix("contains ") {
                let ok = body.contains(needle.trim());
                (ok, format!("contains '{}': {ok}", needle.trim()))
            } else {
                (false, format!("unsupported body operator: '{expected}'"))
            }
        } else {
            (false, format!("unsupported assertion target: '{expr}'"))
        };

        outcomes.push(AssertionOutcome {
            expression: expr.to_string(),
            expected: expected.to_string(),
            passed,
            detail,
        });
    }
    outcomes
}

impl HttpTransport for StdHttpTransport {
    fn execute(
        &self,
        request: &BruRequest,
        vars: &BTreeMap<String, String>,
    ) -> Result<HttpResponse, HttpError> {
        let mut merged_vars = vars.clone();
        for kv in &request.pre_request_vars {
            if kv.enabled {
                merged_vars.insert(kv.key.clone(), interpolate(&kv.value, vars));
            }
        }

        let mut url_str = interpolate(&request.url, &merged_vars);
        for kv in &request.path_params {
            if kv.enabled {
                let placeholder = format!(":{}", kv.key);
                url_str = url_str.replace(&placeholder, &interpolate(&kv.value, &merged_vars));
            }
        }

        let mut query_parts: Vec<String> = request
            .query_params
            .iter()
            .filter(|kv| kv.enabled)
            .map(|kv| {
                format!(
                    "{}={}",
                    interpolate(&kv.key, &merged_vars),
                    interpolate(&kv.value, &merged_vars)
                )
            })
            .collect();

        let mut headers: Vec<(String, String)> = request
            .headers
            .iter()
            .filter(|kv| kv.enabled)
            .map(|kv| {
                (
                    interpolate(&kv.key, &merged_vars),
                    interpolate(&kv.value, &merged_vars),
                )
            })
            .collect();

        match &request.auth {
            AuthConfig::Bearer { token } => {
                headers.push((
                    String::from("Authorization"),
                    format!("Bearer {}", interpolate(token, &merged_vars)),
                ));
            }
            AuthConfig::Basic { username, password } => {
                let creds = format!(
                    "{}:{}",
                    interpolate(username, &merged_vars),
                    interpolate(password, &merged_vars)
                );
                headers.push((
                    String::from("Authorization"),
                    format!("Basic {}", base64_encode(creds.as_bytes())),
                ));
            }
            AuthConfig::ApiKey {
                key,
                value,
                placement,
            } => {
                let k = interpolate(key, &merged_vars);
                let v = interpolate(value, &merged_vars);
                if placement == "query" {
                    query_parts.push(format!("{k}={v}"));
                } else {
                    headers.push((k, v));
                }
            }
            AuthConfig::None | AuthConfig::Inherit => {}
        }

        if !query_parts.is_empty() {
            let sep = if url_str.contains('?') { '&' } else { '?' };
            url_str.push(sep);
            url_str.push_str(&query_parts.join("&"));
        }

        let parsed = parse_http_url(&url_str)?;
        let (body_str, default_ct) = build_body(&request.body, &merged_vars);
        let has_ct = headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("content-type"));
        if !has_ct && let Some(ct) = default_ct {
            headers.push((String::from("Content-Type"), ct.to_string()));
        }

        let started = Instant::now();
        let addr = format!("{}:{}", parsed.host, parsed.port);
        let mut stream = TcpStream::connect(&addr).map_err(HttpError::Io)?;
        stream
            .set_read_timeout(Some(self.timeout))
            .map_err(HttpError::Io)?;
        stream
            .set_write_timeout(Some(self.timeout))
            .map_err(HttpError::Io)?;

        let mut wire = format!(
            "{} {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: APICraft/0.1\r\nConnection: close\r\n",
            request.method.as_http_verb(),
            parsed.path_and_query,
            parsed.host
        );
        if !body_str.is_empty() {
            wire.push_str(&format!("Content-Length: {}\r\n", body_str.len()));
        }
        for (k, v) in &headers {
            wire.push_str(&format!("{k}: {v}\r\n"));
        }
        wire.push_str("\r\n");
        wire.push_str(&body_str);

        stream.write_all(wire.as_bytes()).map_err(HttpError::Io)?;
        stream.flush().map_err(HttpError::Io)?;

        let mut raw_resp = Vec::new();
        stream.read_to_end(&mut raw_resp).map_err(HttpError::Io)?;
        let duration_ms = started.elapsed().as_millis();

        let text = String::from_utf8_lossy(&raw_resp);
        let Some((head, resp_body)) = text.split_once("\r\n\r\n") else {
            return Err(HttpError::InvalidResponse(String::from(
                "missing header/body separator",
            )));
        };

        let mut head_lines = head.lines();
        let Some(status_line) = head_lines.next() else {
            return Err(HttpError::InvalidResponse(String::from(
                "missing HTTP status line",
            )));
        };

        let mut parts = status_line.splitn(3, ' ');
        let _version = parts.next();
        let status = parts
            .next()
            .and_then(|s| s.parse::<u16>().ok())
            .ok_or_else(|| HttpError::InvalidResponse(format!("bad status line: {status_line}")))?;
        let reason = parts.next().unwrap_or("").to_string();

        let mut resp_headers = Vec::new();
        for line in head_lines {
            if let Some((k, v)) = line.split_once(':') {
                resp_headers.push((k.trim().to_string(), v.trim().to_string()));
            }
        }

        let assertions = evaluate_assertions(request, status, resp_body);
        Ok(HttpResponse {
            status,
            reason,
            headers: resp_headers,
            body: resp_body.to_string(),
            duration_ms,
            assertions,
        })
    }
}
