//! Turns a `.bru` request and a variable map into the exact request that goes on the wire.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;
use std::time::Duration;

use apicraft_core::{AuthConfig, BruRequest, HttpMethod, KeyValue, RequestBody, interpolate};

use crate::HttpError;
use crate::encode::{base64_encode, percent_encode};

/// A request with every variable filled in, ready to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedRequest {
    pub method: HttpMethod,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Set when the request opens a WebSocket. The method is GET and the body empty then.
    pub socket: Option<SocketPlan>,
}

/// What happens on a WebSocket once it is open.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SocketPlan {
    /// Sent one after the other as soon as it is open.
    pub messages: Vec<String>,
    /// How long opening may take, if less than the time of a request.
    pub connect_time: Option<Duration>,
    /// How often a ping goes out.
    pub keep_alive: Option<Duration>,
}

impl PreparedRequest {
    /// The method as lists show it: `GET`, or `WS` for a WebSocket.
    #[must_use]
    pub fn method_name(&self) -> &'static str {
        if self.socket.is_some() {
            "WS"
        } else {
            self.method.as_http_verb()
        }
    }

    /// The first header named `name` (case-insensitive).
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// The body as text (invalid UTF-8 replaced).
    #[must_use]
    pub fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// A `curl` command line that sends the same request (POSIX shell quoting).
    #[must_use]
    pub fn to_curl(&self) -> String {
        let mut out = format!(
            "curl -X {} {}",
            self.method.as_http_verb(),
            shell_quote(&self.url)
        );
        for (k, v) in &self.headers {
            let _ = write!(out, " \\\n  -H {}", shell_quote(&format!("{k}: {v}")));
        }
        if !self.body.is_empty() {
            let _ = write!(
                out,
                " \\\n  --data-binary {}",
                shell_quote(&self.body_text())
            );
        }
        out
    }
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn enabled_pairs<'a>(
    items: &'a [KeyValue],
    vars: &'a BTreeMap<String, String>,
) -> impl Iterator<Item = (String, String)> + 'a {
    items
        .iter()
        .filter(|kv| kv.enabled && !kv.key.trim().is_empty())
        .map(|kv| (interpolate(&kv.key, vars), interpolate(&kv.value, vars)))
}

/// Replaces `:name` path segments of `url`'s path with the enabled path params.
fn apply_path_params(url: &str, params: &[(String, String)]) -> String {
    if params.is_empty() {
        return url.to_string();
    }
    let (head, path_and_query) = match url.find("://") {
        Some(i) => {
            let after = &url[i + 3..];
            match after.find('/') {
                Some(j) => url.split_at(i + 3 + j),
                None => return url.to_string(),
            }
        }
        None => ("", url),
    };
    let (path, query) = match path_and_query.find(['?', '#']) {
        Some(q) => path_and_query.split_at(q),
        None => (path_and_query, ""),
    };
    let replaced: Vec<String> = path
        .split('/')
        .map(|seg| {
            seg.strip_prefix(':')
                .and_then(|name| params.iter().find(|(k, _)| k == name))
                .map_or_else(|| seg.to_string(), |(_, v)| percent_encode(v))
        })
        .collect();
    format!("{head}{}{query}", replaced.join("/"))
}

fn mime_for(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "json" => "application/json",
        "txt" => "text/plain",
        "html" | "htm" => "text/html",
        "csv" => "text/csv",
        "xml" => "application/xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

fn multipart_body(
    fields: &[(String, String)],
    base_dir: &Path,
) -> Result<(Vec<u8>, String), HttpError> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let boundary = format!("----apicraft{nanos:x}");
    let mut out: Vec<u8> = Vec::new();
    for (name, value) in fields {
        out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        let file = value
            .trim()
            .strip_prefix("@file(")
            .and_then(|r| r.strip_suffix(')'));
        if let Some(file) = file {
            let path = base_dir.join(file);
            let bytes = std::fs::read(&path).map_err(|source| HttpError::BodyFile {
                path: path.display().to_string(),
                source,
            })?;
            let filename = Path::new(file)
                .file_name()
                .map_or_else(|| file.to_string(), |n| n.to_string_lossy().into_owned());
            out.extend_from_slice(
                format!(
                    "Content-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\nContent-Type: {}\r\n\r\n",
                    mime_for(file)
                )
                .as_bytes(),
            );
            out.extend_from_slice(&bytes);
        } else {
            out.extend_from_slice(
                format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}")
                    .as_bytes(),
            );
        }
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    Ok((out, format!("multipart/form-data; boundary={boundary}")))
}

fn graphql_body(query: &str, variables: &str) -> Result<Vec<u8>, HttpError> {
    let vars = if variables.trim().is_empty() {
        serde_json::Value::Object(serde_json::Map::new())
    } else {
        serde_json::from_str(variables)
            .map_err(|e| HttpError::Other(format!("GraphQL variables are not valid JSON: {e}")))?
    };
    let payload = serde_json::json!({ "query": query, "variables": vars });
    serde_json::to_vec(&payload).map_err(|e| HttpError::Other(e.to_string()))
}

/// Fills `request` with `vars` and builds the request to send. `base_dir` resolves the files of a
/// multipart body (`@file(path)`), normally the collection root.
pub fn prepare(
    request: &BruRequest,
    vars: &BTreeMap<String, String>,
    base_dir: &Path,
) -> Result<PreparedRequest, HttpError> {
    let raw_url = interpolate(request.url.trim(), vars);
    if raw_url.is_empty() {
        return Err(HttpError::InvalidUrl(String::from("(empty)")));
    }
    let socket = match &request.body {
        RequestBody::Ws(messages) => Some(SocketPlan {
            messages: messages
                .iter()
                .map(|m| interpolate(&m.content, vars))
                .collect(),
            connect_time: request.ws_millis("timeout"),
            keep_alive: request.ws_millis("keepAliveInterval"),
        }),
        _ => None,
    };
    let mut url = match raw_url.split_once("://") {
        Some((scheme, rest)) => {
            let scheme = scheme.to_ascii_lowercase();
            match (scheme.as_str(), socket.is_some()) {
                ("ws" | "wss", true) => format!("{scheme}://{rest}"),
                ("http", true) => format!("ws://{rest}"),
                ("https", true) => format!("wss://{rest}"),
                ("http" | "https", false) => raw_url,
                _ => return Err(HttpError::UnsupportedScheme(scheme)),
            }
        }
        None if socket.is_some() => format!("ws://{raw_url}"),
        None => format!("http://{raw_url}"),
    };
    let path_params: Vec<(String, String)> = enabled_pairs(&request.path_params, vars).collect();
    url = apply_path_params(&url, &path_params);

    let mut query: Vec<String> = enabled_pairs(&request.query_params, vars)
        .map(|(k, v)| format!("{}={}", percent_encode(&k), percent_encode(&v)))
        .collect();
    let mut headers: Vec<(String, String)> = enabled_pairs(&request.headers, vars).collect();

    match &request.auth {
        AuthConfig::Bearer { token } => headers.push((
            String::from("Authorization"),
            format!("Bearer {}", interpolate(token, vars)),
        )),
        AuthConfig::Basic { username, password } => {
            let creds = format!(
                "{}:{}",
                interpolate(username, vars),
                interpolate(password, vars)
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
            let k = interpolate(key, vars);
            let v = interpolate(value, vars);
            if placement.eq_ignore_ascii_case("query") || placement == "queryparams" {
                query.push(format!("{}={}", percent_encode(&k), percent_encode(&v)));
            } else {
                headers.push((k, v));
            }
        }
        // A token is put into the request before it is prepared.
        AuthConfig::None | AuthConfig::Inherit | AuthConfig::OAuth2(_) => {}
    }

    if !query.is_empty() {
        let (base, fragment) = match url.find('#') {
            Some(i) => (url[..i].to_string(), url[i..].to_string()),
            None => (url.clone(), String::new()),
        };
        let sep = if base.contains('?') { '&' } else { '?' };
        url = format!("{base}{sep}{}{fragment}", query.join("&"));
    }

    let (body, content_type): (Vec<u8>, Option<String>) = match &request.body {
        RequestBody::None | RequestBody::Ws(_) => (Vec::new(), None),
        RequestBody::Json(s) => (
            interpolate(s, vars).into_bytes(),
            Some(String::from("application/json")),
        ),
        RequestBody::Text(s) => (
            interpolate(s, vars).into_bytes(),
            Some(String::from("text/plain; charset=utf-8")),
        ),
        RequestBody::Xml(s) => (
            interpolate(s, vars).into_bytes(),
            Some(String::from("application/xml")),
        ),
        RequestBody::Graphql { query, variables } => (
            graphql_body(&interpolate(query, vars), &interpolate(variables, vars))?,
            Some(String::from("application/json")),
        ),
        RequestBody::FormUrlEncoded(kvs) => {
            let pairs: Vec<String> = enabled_pairs(kvs, vars)
                .map(|(k, v)| format!("{}={}", percent_encode(&k), percent_encode(&v)))
                .collect();
            (
                pairs.join("&").into_bytes(),
                Some(String::from("application/x-www-form-urlencoded")),
            )
        }
        RequestBody::MultipartForm(kvs) => {
            let fields: Vec<(String, String)> = enabled_pairs(kvs, vars).collect();
            let (bytes, ct) = multipart_body(&fields, base_dir)?;
            (bytes, Some(ct))
        }
    };

    let has_ct = headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("content-type"));
    if let Some(ct) = content_type {
        if !has_ct {
            headers.push((String::from("Content-Type"), ct));
        } else if ct.starts_with("multipart/") {
            // The boundary is ours, so our content type must win.
            headers.retain(|(k, _)| !k.eq_ignore_ascii_case("content-type"));
            headers.push((String::from("Content-Type"), ct));
        }
    }

    Ok(PreparedRequest {
        method: if socket.is_some() {
            HttpMethod::Get
        } else {
            request.method
        },
        url,
        headers,
        body,
        socket,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use apicraft_core::WsMessage;

    fn vars(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    #[test]
    fn builds_url_query_path_and_auth() -> Result<(), HttpError> {
        let mut req = BruRequest {
            url: String::from("{{host}}/users/:id/posts?x=1"),
            ..BruRequest::default()
        };
        req.path_params = vec![KeyValue::new("id", "4 2", true)];
        req.query_params = vec![
            KeyValue::new("q", "a&b", true),
            KeyValue::new("off", "1", false),
        ];
        req.auth = AuthConfig::ApiKey {
            key: String::from("k"),
            value: String::from("{{key}}"),
            placement: String::from("query"),
        };
        let p = prepare(
            &req,
            &vars(&[("host", "https://api.test:8443"), ("key", "s")]),
            Path::new("."),
        )?;
        assert_eq!(
            p.url,
            "https://api.test:8443/users/4%202/posts?x=1&q=a%26b&k=s"
        );
        Ok(())
    }

    #[test]
    fn graphql_and_form_bodies() -> Result<(), HttpError> {
        let req = BruRequest {
            method: HttpMethod::Post,
            url: String::from("localhost:4000/graphql"),
            body: RequestBody::Graphql {
                query: String::from("query { me { id } }"),
                variables: String::from("{\"a\": {{n}}}"),
            },
            ..BruRequest::default()
        };
        let p = prepare(&req, &vars(&[("n", "3")]), Path::new("."))?;
        assert_eq!(p.url, "http://localhost:4000/graphql");
        let v: serde_json::Value =
            serde_json::from_slice(&p.body).map_err(|e| HttpError::Other(e.to_string()))?;
        assert_eq!(v["variables"]["a"], 3);
        assert_eq!(p.header("content-type"), Some("application/json"));

        let form = BruRequest {
            body: RequestBody::FormUrlEncoded(vec![KeyValue::new("a b", "c=d", true)]),
            url: String::from("http://h/"),
            ..BruRequest::default()
        };
        let p = prepare(&form, &BTreeMap::new(), Path::new("."))?;
        assert_eq!(p.body_text(), "a%20b=c%3Dd");
        assert!(p.to_curl().contains("--data-binary 'a%20b=c%3Dd'"));
        Ok(())
    }

    #[test]
    fn a_websocket_has_messages_instead_of_a_body() -> Result<(), HttpError> {
        let mut req = BruRequest {
            // Not from a file; an upgrade is a GET request whatever stands here.
            method: HttpMethod::Post,
            url: String::from("{{host}}/live"),
            body: RequestBody::Ws(vec![WsMessage {
                content: String::from("{\"n\": {{n}}}"),
                ..WsMessage::named("one")
            }]),
            ws_settings: vec![
                KeyValue::new("timeout", "250", true),
                KeyValue::new("keepAliveInterval", "0", true),
            ],
            ..BruRequest::default()
        };
        for (host, url) in [
            ("ws://h", "ws://h/live"),
            ("WSS://h:1", "wss://h:1/live"),
            ("https://h", "wss://h/live"),
            ("h:1", "ws://h:1/live"),
        ] {
            let p = prepare(&req, &vars(&[("host", host), ("n", "3")]), Path::new("."))?;
            assert_eq!((p.url.as_str(), p.method), (url, HttpMethod::Get));
            assert!(p.body.is_empty() && p.headers.is_empty());
            let socket = p.socket.unwrap_or_default();
            assert_eq!(socket.messages, ["{\"n\": 3}"]);
            assert_eq!(socket.connect_time, Some(Duration::from_millis(250)));
            assert_eq!(socket.keep_alive, None);
        }
        req.body = RequestBody::None;
        assert!(matches!(
            prepare(&req, &vars(&[("host", "ws://h")]), Path::new(".")),
            Err(HttpError::UnsupportedScheme(_))
        ));
        Ok(())
    }

    #[test]
    fn rejects_unknown_scheme() {
        let req = BruRequest {
            url: String::from("ftp://x"),
            ..BruRequest::default()
        };
        assert!(matches!(
            prepare(&req, &BTreeMap::new(), Path::new(".")),
            Err(HttpError::UnsupportedScheme(_))
        ));
    }
}
