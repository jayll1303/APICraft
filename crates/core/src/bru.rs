use std::fmt;

use crate::model::{
    AuthConfig, BruEnvironment, BruRequest, FolderConfig, HttpMethod, KeyValue, RequestBody,
    WsMessage,
};
use crate::oauth2::{OAuth2, OAuth2Params};

/// How the blocks with additional OAuth 2 parameters start.
const OAUTH2_PARAMS: &str = "auth:oauth2:additional_params:";

/// What stands around the text of a WebSocket message.
const TEXT_FENCE: &str = "'''";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BruParseError {
    pub line: usize,
    pub message: String,
}

impl fmt::Display for BruParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "bru parse error at line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for BruParseError {}

#[derive(Debug)]
struct RawBlock {
    name: String,
    start_line: usize,
    is_list: bool,
    lines: Vec<String>,
}

fn parse_blocks(input: &str) -> Result<Vec<RawBlock>, BruParseError> {
    let mut blocks = Vec::new();
    let mut current: Option<RawBlock> = None;

    for (idx, raw_line) in input.lines().enumerate() {
        let line_no = idx + 1;
        // Tolerate CRLF checkouts (`core.autocrlf` on Windows).
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let trimmed = line.trim();

        if let Some(block) = current.as_mut() {
            // A block closes at its closer in column 0. Content is always indented, so braces or
            // brackets inside JSON bodies and scripts never end a block early.
            let closer = if block.is_list { "]" } else { "}" };
            if line.trim_end() == closer {
                if let Some(finished) = current.take() {
                    blocks.push(finished);
                }
            } else {
                block.lines.push(line.to_string());
            }
            continue;
        }

        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        let (header, is_list) = if let Some(h) = trimmed.strip_suffix('{') {
            (h, false)
        } else if let Some(h) = trimmed.strip_suffix('[') {
            (h, true)
        } else {
            return Err(BruParseError {
                line: line_no,
                message: format!("unexpected top-level line: '{trimmed}'"),
            });
        };
        let name = header.trim().to_string();
        if name.is_empty() {
            return Err(BruParseError {
                line: line_no,
                message: String::from("empty block name"),
            });
        }
        current = Some(RawBlock {
            name,
            start_line: line_no,
            is_list,
            lines: Vec::new(),
        });
    }

    if let Some(unclosed) = current {
        return Err(BruParseError {
            line: unclosed.start_line,
            message: format!("unclosed block '{}'", unclosed.name),
        });
    }

    Ok(blocks)
}

fn parse_kv_lines(lines: &[String]) -> Vec<KeyValue> {
    let mut result = Vec::new();
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (enabled, rest) = match trimmed.strip_prefix('~') {
            Some(stripped) => (false, stripped),
            None => (true, trimmed),
        };
        if let Some((k, v)) = rest.split_once(':') {
            result.push(KeyValue::new(k.trim(), v.trim(), enabled));
        }
    }
    result
}

fn dedent_raw_block(lines: &[String]) -> String {
    let dedented: Vec<&str> = lines
        .iter()
        .map(|l| l.strip_prefix("  ").unwrap_or(l.as_str()))
        .collect();
    dedented.join("\n")
}

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

/// One `body:ws` block. Its text stands between two `'''` lines, or after `content:`.
fn parse_ws_message(lines: &[String]) -> WsMessage {
    let mut message = WsMessage::default();
    let mut rest = lines.iter();
    while let Some(line) = rest.next() {
        let Some((key, value)) = line.trim().split_once(':') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "name" => message.name = value.to_string(),
            "type" => message.kind = value.to_string(),
            "selected" => message.selected = value.parse().ok(),
            "content" if value == TEXT_FENCE => {
                let indent = indent_of(line);
                let text: Vec<&str> = rest
                    .by_ref()
                    .take_while(|l| l.trim() != TEXT_FENCE || indent_of(l) > indent)
                    .map(|l| &l[indent_of(l).min(indent + 2)..])
                    .collect();
                message.content = text.join("\n");
            }
            "content" => {
                message.content = value
                    .strip_prefix(TEXT_FENCE)
                    .and_then(|v| v.strip_suffix(TEXT_FENCE))
                    .unwrap_or(value)
                    .to_string();
            }
            _ => {}
        }
    }
    message
}

/// Parses a Bruno-compatible `.bru` request file into a [`BruRequest`].
pub fn parse_bru_request(input: &str) -> Result<BruRequest, BruParseError> {
    let blocks = parse_blocks(input)?;
    let mut req = BruRequest::default();
    let mut auth_mode: Option<String> = None;
    let mut oauth_params: Vec<OAuth2Params> = Vec::new();
    let mut websocket = false;
    let mut ws_messages: Vec<WsMessage> = Vec::new();
    let mut settings: Vec<KeyValue> = Vec::new();

    for block in blocks {
        let method = HttpMethod::from_bru_block(&block.name);
        if method.is_some() || block.name == "ws" {
            // A WebSocket starts as a GET request.
            websocket = method.is_none();
            req.method = method.unwrap_or(HttpMethod::Get);
            for kv in parse_kv_lines(&block.lines) {
                match kv.key.as_str() {
                    "url" => req.url = kv.value,
                    "auth" => {
                        if kv.value == "inherit" {
                            req.auth = AuthConfig::Inherit;
                        }
                        auth_mode = Some(kv.value);
                    }
                    _ => {}
                }
            }
            continue;
        }

        match block.name.as_str() {
            "meta" => {
                for kv in parse_kv_lines(&block.lines) {
                    match kv.key.as_str() {
                        "name" => req.meta.name = kv.value,
                        "type" => req.meta.request_type = kv.value,
                        "seq" => {
                            if let Ok(seq) = kv.value.parse::<u32>() {
                                req.meta.seq = seq;
                            }
                        }
                        _ => {}
                    }
                }
            }
            "params:query" | "query" => req.query_params = parse_kv_lines(&block.lines),
            "params:path" => req.path_params = parse_kv_lines(&block.lines),
            "headers" => req.headers = parse_kv_lines(&block.lines),
            "vars:pre-request" => req.pre_request_vars = parse_kv_lines(&block.lines),
            "vars:post-response" => req.post_response_vars = parse_kv_lines(&block.lines),
            "assert" => req.assertions = parse_kv_lines(&block.lines),
            // Settings that stay in the file while the request uses another mode.
            "auth:oauth2" if auth_mode.as_deref().is_some_and(|m| m != "oauth2") => {}
            name if name.starts_with("auth:") => {
                if let Some(params) = parse_oauth2_params(name, &block.lines) {
                    oauth_params.push(params);
                } else if let Some(auth) = parse_auth_block(name, &block.lines) {
                    req.auth = auth;
                }
            }
            "body:ws" => ws_messages.push(parse_ws_message(&block.lines)),
            "settings" => settings = parse_kv_lines(&block.lines),
            "body:json" => req.body = RequestBody::Json(dedent_raw_block(&block.lines)),
            "body:text" => req.body = RequestBody::Text(dedent_raw_block(&block.lines)),
            "body:xml" => req.body = RequestBody::Xml(dedent_raw_block(&block.lines)),
            "body:graphql" => {
                let query = dedent_raw_block(&block.lines);
                match &mut req.body {
                    RequestBody::Graphql { query: q, .. } => *q = query,
                    other => {
                        *other = RequestBody::Graphql {
                            query,
                            variables: String::new(),
                        };
                    }
                }
            }
            "body:graphql:vars" => {
                let variables = dedent_raw_block(&block.lines);
                match &mut req.body {
                    RequestBody::Graphql { variables: v, .. } => *v = variables,
                    other => {
                        *other = RequestBody::Graphql {
                            query: String::new(),
                            variables,
                        };
                    }
                }
            }
            "body:form-urlencoded" => {
                req.body = RequestBody::FormUrlEncoded(parse_kv_lines(&block.lines));
            }
            "body:multipart-form" => {
                req.body = RequestBody::MultipartForm(parse_kv_lines(&block.lines));
            }
            "script:pre-request" => {
                req.pre_request_script = Some(dedent_raw_block(&block.lines));
            }
            "script:post-response" => {
                req.post_response_script = Some(dedent_raw_block(&block.lines));
            }
            "tests" => req.tests_script = Some(dedent_raw_block(&block.lines)),
            "docs" => req.docs = Some(dedent_raw_block(&block.lines)),
            _ => {
                // Forward-compatible: ignore unknown extension blocks without crashing.
            }
        }
    }

    if let AuthConfig::OAuth2(oauth) = &mut req.auth {
        oauth.additional_params = oauth_params;
    }
    if websocket {
        req.body = RequestBody::Ws(ws_messages);
        req.ws_settings = settings;
    }
    Ok(req)
}

/// The block that adds parameters to an OAuth 2 request, if `name` is one.
fn parse_oauth2_params(name: &str, lines: &[String]) -> Option<OAuth2Params> {
    let place = name.strip_prefix(OAUTH2_PARAMS)?;
    Some(OAuth2Params {
        place: place.to_string(),
        params: parse_kv_lines(lines),
    })
}

/// The auth config of an `auth:<mode>` block, or `None` for a mode APICraft does not know.
fn parse_auth_block(name: &str, lines: &[String]) -> Option<AuthConfig> {
    let kvs = parse_kv_lines(lines);
    let get = |key: &str| {
        kvs.iter()
            .find(|kv| kv.key == key)
            .map(|kv| kv.value.clone())
            .unwrap_or_default()
    };
    match name {
        "auth:oauth2" => Some(AuthConfig::OAuth2(Box::new(OAuth2::from_lines(kvs)))),
        "auth:bearer" => Some(AuthConfig::Bearer {
            token: get("token"),
        }),
        "auth:basic" => Some(AuthConfig::Basic {
            username: get("username"),
            password: get("password"),
        }),
        "auth:apikey" => {
            let placement = get("placement");
            Some(AuthConfig::ApiKey {
                key: get("key"),
                value: get("value"),
                placement: if placement.is_empty() {
                    String::from("header")
                } else {
                    placement
                },
            })
        }
        _ => None,
    }
}

/// Parses a `folder.bru` or `collection.bru` file: the settings every request inside inherits.
pub fn parse_bru_folder(input: &str) -> Result<FolderConfig, BruParseError> {
    let blocks = parse_blocks(input)?;
    let mut cfg = FolderConfig::default();
    let mut auth_mode: Option<String> = None;
    let mut auth_blocks: Vec<AuthConfig> = Vec::new();
    let mut oauth_params: Vec<OAuth2Params> = Vec::new();

    for block in blocks {
        match block.name.as_str() {
            "meta" => {
                for kv in parse_kv_lines(&block.lines) {
                    match kv.key.as_str() {
                        "name" => cfg.name = Some(kv.value),
                        "seq" => cfg.seq = kv.value.parse().ok(),
                        _ => {}
                    }
                }
            }
            "headers" => cfg.headers = parse_kv_lines(&block.lines),
            "auth" => {
                auth_mode = parse_kv_lines(&block.lines)
                    .into_iter()
                    .find(|kv| kv.key == "mode")
                    .map(|kv| kv.value);
            }
            name if name.starts_with("auth:") => {
                if let Some(params) = parse_oauth2_params(name, &block.lines) {
                    oauth_params.push(params);
                } else if let Some(auth) = parse_auth_block(name, &block.lines) {
                    auth_blocks.push(auth);
                }
            }
            "vars:pre-request" => cfg.pre_request_vars = parse_kv_lines(&block.lines),
            "vars:post-response" => cfg.post_response_vars = parse_kv_lines(&block.lines),
            "script:pre-request" => cfg.pre_request_script = Some(dedent_raw_block(&block.lines)),
            "script:post-response" => {
                cfg.post_response_script = Some(dedent_raw_block(&block.lines));
            }
            "tests" => cfg.tests_script = Some(dedent_raw_block(&block.lines)),
            "docs" => cfg.docs = Some(dedent_raw_block(&block.lines)),
            _ => {}
        }
    }

    cfg.auth = match auth_mode.as_deref() {
        Some("inherit") => AuthConfig::Inherit,
        Some("none") => AuthConfig::None,
        Some(mode) => auth_blocks
            .into_iter()
            .find(|a| a.mode_name() == mode)
            .unwrap_or(AuthConfig::None),
        None => auth_blocks.into_iter().next().unwrap_or(AuthConfig::None),
    };
    if let AuthConfig::OAuth2(oauth) = &mut cfg.auth {
        oauth.additional_params = oauth_params;
    }
    Ok(cfg)
}

/// Parses a Bruno-compatible environment `.bru` file (`environments/*.bru`).
pub fn parse_bru_environment(
    name: impl Into<String>,
    input: &str,
) -> Result<BruEnvironment, BruParseError> {
    let blocks = parse_blocks(input)?;
    let mut env = BruEnvironment {
        name: name.into(),
        vars: Vec::new(),
        secret_keys: Vec::new(),
    };

    for block in blocks {
        match block.name.as_str() {
            "vars" => env.vars = parse_kv_lines(&block.lines),
            "vars:secret" => {
                for line in block.lines {
                    let key = line.trim().trim_end_matches(',').trim();
                    if !key.is_empty() {
                        env.secret_keys.push(key.to_string());
                    }
                }
            }
            _ => {}
        }
    }

    Ok(env)
}

fn push_kv_block(out: &mut String, title: &str, items: &[KeyValue]) {
    if items.is_empty() {
        return;
    }
    out.push('\n');
    out.push_str(title);
    out.push_str(" {\n");
    for kv in items {
        out.push_str("  ");
        if !kv.enabled {
            out.push('~');
        }
        out.push_str(&kv.key);
        out.push_str(": ");
        out.push_str(&kv.value);
        out.push('\n');
    }
    out.push_str("}\n");
}

fn push_raw_block(out: &mut String, title: &str, body: &str) {
    out.push('\n');
    out.push_str(title);
    out.push_str(" {\n");
    for line in body.lines() {
        out.push_str("  ");
        out.push_str(line);
        out.push('\n');
    }
    out.push_str("}\n");
}

fn push_ws_message(out: &mut String, message: &WsMessage) {
    out.push_str(&format!(
        "\nbody:ws {{\n  name: {}\n  type: {}\n",
        message.name, message.kind
    ));
    if let Some(selected) = message.selected {
        out.push_str(&format!("  selected: {selected}\n"));
    }
    out.push_str(&format!("  content: {TEXT_FENCE}\n"));
    for line in message.content.split('\n') {
        if !line.is_empty() {
            out.push_str("    ");
            out.push_str(line);
        }
        out.push('\n');
    }
    out.push_str(&format!("  {TEXT_FENCE}\n}}\n"));
}

/// Serializes a [`BruRequest`] back to canonical plain-text `.bru` format.
#[must_use]
pub fn serialize_bru_request(req: &BruRequest) -> String {
    let mut out = String::new();
    out.push_str("meta {\n");
    out.push_str(&format!("  name: {}\n", req.meta.name));
    let websocket = req.is_websocket();
    let kind = if websocket {
        "ws"
    } else {
        &req.meta.request_type
    };
    out.push_str(&format!("  type: {kind}\n"));
    out.push_str(&format!("  seq: {}\n", req.meta.seq));
    out.push_str("}\n\n");

    let block = if websocket {
        "ws"
    } else {
        req.method.as_bru_block()
    };
    out.push_str(&format!("{block} {{\n"));
    out.push_str(&format!("  url: {}\n", req.url));
    out.push_str(&format!("  body: {}\n", req.body.mode_name()));
    out.push_str(&format!("  auth: {}\n", req.auth.mode_name()));
    out.push_str("}\n");

    push_kv_block(&mut out, "params:query", &req.query_params);
    push_kv_block(&mut out, "params:path", &req.path_params);
    push_kv_block(&mut out, "headers", &req.headers);

    push_auth_blocks(&mut out, &req.auth);

    match &req.body {
        RequestBody::None => {}
        RequestBody::Json(s) => push_raw_block(&mut out, "body:json", s),
        RequestBody::Text(s) => push_raw_block(&mut out, "body:text", s),
        RequestBody::Xml(s) => push_raw_block(&mut out, "body:xml", s),
        RequestBody::Graphql { query, variables } => {
            push_raw_block(&mut out, "body:graphql", query);
            if !variables.trim().is_empty() {
                push_raw_block(&mut out, "body:graphql:vars", variables);
            }
        }
        RequestBody::FormUrlEncoded(kvs) => push_kv_block(&mut out, "body:form-urlencoded", kvs),
        RequestBody::MultipartForm(kvs) => push_kv_block(&mut out, "body:multipart-form", kvs),
        RequestBody::Ws(messages) => {
            for message in messages {
                push_ws_message(&mut out, message);
            }
        }
    }
    push_kv_block(&mut out, "settings", &req.ws_settings);

    push_kv_block(&mut out, "vars:pre-request", &req.pre_request_vars);
    push_kv_block(&mut out, "vars:post-response", &req.post_response_vars);
    push_kv_block(&mut out, "assert", &req.assertions);
    push_scripts(
        &mut out,
        req.pre_request_script.as_deref(),
        req.post_response_script.as_deref(),
        req.tests_script.as_deref(),
        req.docs.as_deref(),
    );
    out
}

fn push_scripts(
    out: &mut String,
    pre: Option<&str>,
    post: Option<&str>,
    tests: Option<&str>,
    docs: Option<&str>,
) {
    for (title, text) in [
        ("script:pre-request", pre),
        ("script:post-response", post),
        ("tests", tests),
        ("docs", docs),
    ] {
        if let Some(text) = text
            && !text.trim().is_empty()
        {
            push_raw_block(out, title, text);
        }
    }
}

fn push_auth_blocks(out: &mut String, auth: &AuthConfig) {
    match auth {
        AuthConfig::None | AuthConfig::Inherit => {}
        AuthConfig::OAuth2(oauth) => {
            push_kv_block(out, "auth:oauth2", &oauth.lines());
            for block in &oauth.additional_params {
                push_kv_block(
                    out,
                    &format!("{OAUTH2_PARAMS}{}", block.place),
                    &block.params,
                );
            }
        }
        AuthConfig::Bearer { token } => {
            push_kv_block(out, "auth:bearer", &[KeyValue::new("token", token, true)]);
        }
        AuthConfig::Basic { username, password } => {
            push_kv_block(
                out,
                "auth:basic",
                &[
                    KeyValue::new("username", username, true),
                    KeyValue::new("password", password, true),
                ],
            );
        }
        AuthConfig::ApiKey {
            key,
            value,
            placement,
        } => {
            push_kv_block(
                out,
                "auth:apikey",
                &[
                    KeyValue::new("key", key, true),
                    KeyValue::new("value", value, true),
                    KeyValue::new("placement", placement, true),
                ],
            );
        }
    }
}

/// Serializes a folder or collection config back to `.bru` (`folder.bru`, `collection.bru`).
#[must_use]
pub fn serialize_bru_folder(cfg: &FolderConfig) -> String {
    let mut out = String::new();
    if cfg.name.is_some() || cfg.seq.is_some() {
        out.push_str("meta {\n");
        if let Some(name) = &cfg.name {
            out.push_str(&format!("  name: {name}\n"));
        }
        if let Some(seq) = cfg.seq {
            out.push_str(&format!("  seq: {seq}\n"));
        }
        out.push_str("}\n");
    }
    push_kv_block(&mut out, "headers", &cfg.headers);
    if cfg.auth != AuthConfig::None {
        push_kv_block(
            &mut out,
            "auth",
            &[KeyValue::new("mode", cfg.auth.mode_name(), true)],
        );
        push_auth_blocks(&mut out, &cfg.auth);
    }
    push_kv_block(&mut out, "vars:pre-request", &cfg.pre_request_vars);
    push_kv_block(&mut out, "vars:post-response", &cfg.post_response_vars);
    push_scripts(
        &mut out,
        cfg.pre_request_script.as_deref(),
        cfg.post_response_script.as_deref(),
        cfg.tests_script.as_deref(),
        cfg.docs.as_deref(),
    );
    out.trim_start_matches('\n').to_string()
}

/// Serializes an environment back to `environments/<name>.bru`. Secret variables are written
/// without their values: only their names, in `vars:secret`.
#[must_use]
pub fn serialize_bru_environment(env: &BruEnvironment) -> String {
    let mut out = String::new();
    let public: Vec<KeyValue> = env
        .vars
        .iter()
        .filter(|kv| !env.secret_keys.contains(&kv.key))
        .cloned()
        .collect();
    out.push_str("vars {\n");
    for kv in &public {
        out.push_str("  ");
        if !kv.enabled {
            out.push('~');
        }
        out.push_str(&format!("{}: {}\n", kv.key, kv.value));
    }
    out.push_str("}\n");
    if !env.secret_keys.is_empty() {
        out.push_str("\nvars:secret [\n");
        let n = env.secret_keys.len();
        for (i, key) in env.secret_keys.iter().enumerate() {
            out.push_str("  ");
            out.push_str(key);
            if i + 1 < n {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str("]\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_post_json_request() -> Result<(), BruParseError> {
        let sample = r#"meta {
  name: Create User
  type: http
  seq: 2
}

post {
  url: {{baseUrl}}/users
  body: json
  auth: bearer
}

headers {
  Content-Type: application/json
  ~X-Debug: true
}

auth:bearer {
  token: {{apiToken}}
}

body:json {
  {
    "name": "Ada",
    "role": "admin"
  }
}

assert {
  res.status: eq 201
}
"#;
        let parsed = parse_bru_request(sample)?;
        assert_eq!(parsed.meta.name, "Create User");
        assert_eq!(parsed.meta.seq, 2);
        assert_eq!(parsed.method, HttpMethod::Post);
        assert_eq!(parsed.url, "{{baseUrl}}/users");
        assert_eq!(parsed.headers.len(), 2);
        assert!(parsed.headers[0].enabled);
        assert!(!parsed.headers[1].enabled);
        assert_eq!(parsed.headers[1].key, "X-Debug");
        assert_eq!(
            parsed.auth,
            AuthConfig::Bearer {
                token: String::from("{{apiToken}}"),
            }
        );

        let serialized = serialize_bru_request(&parsed);
        let reparsed = parse_bru_request(&serialized)?;
        assert_eq!(parsed, reparsed);
        Ok(())
    }

    #[test]
    fn parses_environment_with_secrets() -> Result<(), BruParseError> {
        let sample = r#"vars {
  baseUrl: http://127.0.0.1:8080
  ~unused: nope
}

vars:secret [
  apiToken
]
"#;
        let env = parse_bru_environment("local", sample)?;
        assert_eq!(env.name, "local");
        assert_eq!(env.vars.len(), 2);
        assert_eq!(env.secret_keys, vec!["apiToken"]);
        let map = env.to_enabled_map();
        assert_eq!(
            map.get("baseUrl").map(String::as_str),
            Some("http://127.0.0.1:8080")
        );
        assert!(!map.contains_key("unused"));
        Ok(())
    }

    #[test]
    fn braces_inside_bodies_and_scripts_do_not_close_blocks() -> Result<(), BruParseError> {
        let sample = "meta {\r\n  name: Q\r\n  type: graphql\r\n  seq: 3\r\n}\r\n\r\npost {\r\n  url: http://x/graphql\r\n  body: graphql\r\n  auth: inherit\r\n}\r\n\r\nbody:graphql {\r\n  query { user(id: 1) { name } }\r\n}\r\n\r\nbody:graphql:vars {\r\n  {\r\n    \"id\": 1\r\n  }\r\n}\r\n\r\nscript:post-response {\r\n  if res.status == 200 { bru.setVar(\"x\", \"}\"); }\r\n}\r\n";
        let req = parse_bru_request(sample)?;
        assert_eq!(req.auth, AuthConfig::Inherit);
        assert_eq!(
            req.body,
            RequestBody::Graphql {
                query: String::from("query { user(id: 1) { name } }"),
                variables: String::from("{\n  \"id\": 1\n}"),
            }
        );
        assert!(req.post_response_script.is_some());
        let again = parse_bru_request(&serialize_bru_request(&req))?;
        assert_eq!(req, again);
        Ok(())
    }

    #[test]
    fn multipart_and_folder_round_trip() -> Result<(), BruParseError> {
        let req = BruRequest {
            body: RequestBody::MultipartForm(vec![
                KeyValue::new("file", "@file(a.png)", true),
                KeyValue::new("note", "hi", false),
            ]),
            ..BruRequest::default()
        };
        let again = parse_bru_request(&serialize_bru_request(&req))?;
        assert_eq!(req, again);

        let folder = "meta {\n  name: Users\n  seq: 2\n}\n\nheaders {\n  X-Team: core\n}\n\nauth {\n  mode: bearer\n}\n\nauth:bearer {\n  token: {{t}}\n}\n";
        let cfg = parse_bru_folder(folder)?;
        assert_eq!(cfg.name.as_deref(), Some("Users"));
        assert_eq!(
            cfg.auth,
            AuthConfig::Bearer {
                token: String::from("{{t}}")
            }
        );
        assert_eq!(parse_bru_folder(&serialize_bru_folder(&cfg))?, cfg);
        Ok(())
    }

    #[test]
    fn environment_round_trip_keeps_secrets_out_of_file() -> Result<(), BruParseError> {
        let env = BruEnvironment {
            name: String::from("dev"),
            vars: vec![
                KeyValue::new("host", "http://h", true),
                KeyValue::new("token", "s3cret", true),
            ],
            secret_keys: vec![String::from("token")],
        };
        let text = serialize_bru_environment(&env);
        assert!(!text.contains("s3cret"));
        let back = parse_bru_environment("dev", &text)?;
        assert_eq!(back.secret_keys, vec![String::from("token")]);
        assert_eq!(back.vars.len(), 1);
        Ok(())
    }

    #[test]
    fn rejects_unclosed_block_without_panicking() {
        let broken = "meta {\n  name: Broken\n";
        let err = parse_bru_request(broken);
        assert!(err.is_err());
    }

    const OAUTH2: &str = "auth:oauth2 {\n  grant_type: authorization_code\n  callback_url: http://127.0.0.1:8765/cb\n  authorization_url: {{auth}}/authorize\n  access_token_url: {{auth}}/token\n  refresh_token_url: \n  client_id: app\n  client_secret: {{client_secret}}\n  scope: openid read\n  state: \n  pkce: true\n  credentials_placement: basic_auth_header\n  credentials_id: mine\n  token_source: id_token\n  token_placement: header\n  token_header_prefix: \n  auto_fetch_token: true\n  auto_refresh_token: false\n  something_new: kept\n}\n\nauth:oauth2:additional_params:auth_req:queryparams {\n  audience: x\n  ~off: y\n}\n";

    #[test]
    fn oauth2_settings_survive_a_round_trip() -> Result<(), BruParseError> {
        let sample = format!(
            "meta {{\n  name: A\n  type: http\n  seq: 1\n}}\n\nget {{\n  url: http://h/\n  body: none\n  auth: oauth2\n}}\n\n{OAUTH2}"
        );
        let req = parse_bru_request(&sample)?;
        assert_eq!(serialize_bru_request(&req), sample);
        let AuthConfig::OAuth2(oauth) = &req.auth else {
            return Err(BruParseError {
                line: 0,
                message: format!("{:?}", req.auth),
            });
        };
        assert!(oauth.pkce && !oauth.auto_refresh_token);
        assert_eq!(oauth.credentials(), "mine");
        assert_eq!(oauth.params("auth_req:queryparams").count(), 1);

        // The request uses another mode; the block does not switch it back.
        let inherits = parse_bru_request(&sample.replace("auth: oauth2", "auth: inherit"))?;
        assert_eq!(inherits.auth, AuthConfig::Inherit);

        let folder = format!("auth {{\n  mode: oauth2\n}}\n\n{OAUTH2}");
        let cfg = parse_bru_folder(&folder)?;
        assert_eq!(cfg.auth, req.auth);
        assert_eq!(serialize_bru_folder(&cfg), folder);
        Ok(())
    }

    #[test]
    fn other_oauth2_grants_are_kept() -> Result<(), BruParseError> {
        let folder = "auth {\n  mode: oauth2\n}\n\nauth:oauth2 {\n  grant_type: password\n  access_token_url: u\n  username: me\n}\n";
        let cfg = parse_bru_folder(folder)?;
        let text = serialize_bru_folder(&cfg);
        assert!(text.contains("grant_type: password") && text.contains("username: me"));
        assert!(!text.contains("authorization_url") && !text.contains("pkce"));
        assert_eq!(parse_bru_folder(&text)?, cfg);
        Ok(())
    }

    const WEBSOCKET: &str = "meta {\n  name: Live\n  type: ws\n  seq: 2\n}\n\nws {\n  url: ws://h/live\n  body: ws\n  auth: none\n}\n\nheaders {\n  a: b\n}\n\nbody:ws {\n  name: first\n  type: json\n  selected: true\n  content: '''\n    {\n      \"a\": \"{{b}}\"\n    }\n  '''\n}\n\nbody:ws {\n  name: second\n  type: text\n  content: '''\n\n    '''\n    }\n      name: x\n\n  '''\n}\n\nsettings {\n  timeout: 500\n  keepAliveInterval: 0\n  ~another: kept\n}\n";

    #[test]
    fn a_websocket_survives_a_round_trip() -> Result<(), BruParseError> {
        let req = parse_bru_request(WEBSOCKET)?;
        assert_eq!(serialize_bru_request(&req), WEBSOCKET);
        assert!(req.is_websocket() && req.method_name() == "WS");
        assert_eq!(req.ws_millis("timeout").map(|t| t.as_millis()), Some(500));
        assert_eq!(req.ws_millis("keepAliveInterval"), None);
        assert_eq!(req.ws_millis("another"), None);
        let RequestBody::Ws(messages) = &req.body else {
            return Err(BruParseError {
                line: 0,
                message: format!("{:?}", req.body),
            });
        };
        assert_eq!(messages[0].content, "{\n  \"a\": \"{{b}}\"\n}");
        assert_eq!(messages[1].content, "\n'''\n}\n  name: x\n");

        // Any text comes back as it was.
        for content in [
            "",
            "\n",
            " ",
            "a\n",
            "'''",
            "  '''\n}",
            "}\n]\nws {",
            "content: '''",
        ] {
            let mut other = req.clone();
            other.body = RequestBody::Ws(vec![WsMessage {
                content: content.to_string(),
                ..WsMessage::named("a: b")
            }]);
            assert_eq!(parse_bru_request(&serialize_bru_request(&other))?, other);
        }
        // Text next to its key, and a request without messages.
        let short = parse_bru_request("ws {\n  url: x\n}\nbody:ws {\n  content: {\"a\": 1}\n}\n")?;
        let RequestBody::Ws(messages) = &short.body else {
            return Ok(());
        };
        assert_eq!(messages[0].content, "{\"a\": 1}");
        assert!(parse_bru_request("ws {\n  url: x\n}\n")?.is_websocket());
        Ok(())
    }

    #[test]
    fn a_file_without_a_ws_block_stays_an_http_request() -> Result<(), BruParseError> {
        let req = parse_bru_request(
            "meta {\n  name: A\n  type: ws\n}\n\nget {\n  url: x\n}\n\nbody:ws {\n  content: 1\n}\n\nsettings {\n  timeout: 1\n}\n",
        )?;
        assert!(!req.is_websocket() && req.ws_settings.is_empty());
        assert_eq!(req.body, RequestBody::None);
        Ok(())
    }
}
