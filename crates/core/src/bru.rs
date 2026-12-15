use std::fmt;

use crate::model::{AuthConfig, BruEnvironment, BruRequest, HttpMethod, KeyValue, RequestBody};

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
    let mut brace_depth: usize = 0;

    for (idx, raw_line) in input.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw_line.trim();

        if let Some(ref mut block) = current {
            if block.is_list {
                if trimmed == "]" {
                    if let Some(finished) = current.take() {
                        blocks.push(finished);
                    }
                } else {
                    block.lines.push(raw_line.to_string());
                }
                continue;
            }

            if trimmed == "}" && brace_depth == 1 {
                brace_depth = 0;
                if let Some(finished) = current.take() {
                    blocks.push(finished);
                }
                continue;
            }

            // Track nested braces inside raw body/script blocks (e.g., JSON or JS).
            for ch in raw_line.chars() {
                if ch == '{' {
                    brace_depth = brace_depth.saturating_add(1);
                } else if ch == '}' {
                    brace_depth = brace_depth.saturating_sub(1);
                }
            }

            if brace_depth == 0 {
                if let Some(finished) = current.take() {
                    blocks.push(finished);
                }
            } else {
                block.lines.push(raw_line.to_string());
            }
            continue;
        }

        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        if let Some(header) = trimmed.strip_suffix('{') {
            let name = header.trim().to_string();
            if name.is_empty() {
                return Err(BruParseError {
                    line: line_no,
                    message: String::from("empty block name before '{'"),
                });
            }
            brace_depth = 1;
            current = Some(RawBlock {
                name,
                start_line: line_no,
                is_list: false,
                lines: Vec::new(),
            });
        } else if let Some(header) = trimmed.strip_suffix('[') {
            let name = header.trim().to_string();
            if name.is_empty() {
                return Err(BruParseError {
                    line: line_no,
                    message: String::from("empty list block name before '['"),
                });
            }
            current = Some(RawBlock {
                name,
                start_line: line_no,
                is_list: true,
                lines: Vec::new(),
            });
        } else {
            return Err(BruParseError {
                line: line_no,
                message: format!("unexpected top-level line: '{trimmed}'"),
            });
        }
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

/// Parses a Bruno-compatible `.bru` request file into a [`BruRequest`].
pub fn parse_bru_request(input: &str) -> Result<BruRequest, BruParseError> {
    let blocks = parse_blocks(input)?;
    let mut req = BruRequest::default();

    for block in blocks {
        if let Some(method) = HttpMethod::from_bru_block(&block.name) {
            req.method = method;
            for kv in parse_kv_lines(&block.lines) {
                match kv.key.as_str() {
                    "url" => req.url = kv.value,
                    "auth" if kv.value == "inherit" => {
                        req.auth = AuthConfig::Inherit;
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
            "auth:bearer" => {
                let mut token = String::new();
                for kv in parse_kv_lines(&block.lines) {
                    if kv.key == "token" {
                        token = kv.value;
                    }
                }
                req.auth = AuthConfig::Bearer { token };
            }
            "auth:basic" => {
                let mut username = String::new();
                let mut password = String::new();
                for kv in parse_kv_lines(&block.lines) {
                    if kv.key == "username" {
                        username = kv.value;
                    } else if kv.key == "password" {
                        password = kv.value;
                    }
                }
                req.auth = AuthConfig::Basic { username, password };
            }
            "auth:apikey" => {
                let mut key = String::new();
                let mut value = String::new();
                let mut placement = String::from("header");
                for kv in parse_kv_lines(&block.lines) {
                    match kv.key.as_str() {
                        "key" => key = kv.value,
                        "value" => value = kv.value,
                        "placement" => placement = kv.value,
                        _ => {}
                    }
                }
                req.auth = AuthConfig::ApiKey {
                    key,
                    value,
                    placement,
                };
            }
            "body:json" => req.body = RequestBody::Json(dedent_raw_block(&block.lines)),
            "body:text" => req.body = RequestBody::Text(dedent_raw_block(&block.lines)),
            "body:xml" => req.body = RequestBody::Xml(dedent_raw_block(&block.lines)),
            "body:graphql" => req.body = RequestBody::Graphql(dedent_raw_block(&block.lines)),
            "body:form-urlencoded" => {
                req.body = RequestBody::FormUrlEncoded(parse_kv_lines(&block.lines));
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

    Ok(req)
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

/// Serializes a [`BruRequest`] back to canonical plain-text `.bru` format.
#[must_use]
pub fn serialize_bru_request(req: &BruRequest) -> String {
    let mut out = String::new();
    out.push_str("meta {\n");
    out.push_str(&format!("  name: {}\n", req.meta.name));
    out.push_str(&format!("  type: {}\n", req.meta.request_type));
    out.push_str(&format!("  seq: {}\n", req.meta.seq));
    out.push_str("}\n\n");

    out.push_str(&format!("{} {{\n", req.method.as_bru_block()));
    out.push_str(&format!("  url: {}\n", req.url));
    out.push_str(&format!("  body: {}\n", req.body.mode_name()));
    out.push_str(&format!("  auth: {}\n", req.auth.mode_name()));
    out.push_str("}\n");

    push_kv_block(&mut out, "params:query", &req.query_params);
    push_kv_block(&mut out, "params:path", &req.path_params);
    push_kv_block(&mut out, "headers", &req.headers);

    match &req.auth {
        AuthConfig::None | AuthConfig::Inherit => {}
        AuthConfig::Bearer { token } => {
            push_kv_block(
                &mut out,
                "auth:bearer",
                &[KeyValue::new("token", token, true)],
            );
        }
        AuthConfig::Basic { username, password } => {
            push_kv_block(
                &mut out,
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
                &mut out,
                "auth:apikey",
                &[
                    KeyValue::new("key", key, true),
                    KeyValue::new("value", value, true),
                    KeyValue::new("placement", placement, true),
                ],
            );
        }
    }

    match &req.body {
        RequestBody::None => {}
        RequestBody::Json(s) => push_raw_block(&mut out, "body:json", s),
        RequestBody::Text(s) => push_raw_block(&mut out, "body:text", s),
        RequestBody::Xml(s) => push_raw_block(&mut out, "body:xml", s),
        RequestBody::Graphql(s) => push_raw_block(&mut out, "body:graphql", s),
        RequestBody::FormUrlEncoded(kvs) => push_kv_block(&mut out, "body:form-urlencoded", kvs),
    }

    push_kv_block(&mut out, "vars:pre-request", &req.pre_request_vars);
    push_kv_block(&mut out, "vars:post-response", &req.post_response_vars);
    push_kv_block(&mut out, "assert", &req.assertions);

    if let Some(script) = &req.pre_request_script {
        push_raw_block(&mut out, "script:pre-request", script);
    }
    if let Some(script) = &req.post_response_script {
        push_raw_block(&mut out, "script:post-response", script);
    }
    if let Some(tests) = &req.tests_script {
        push_raw_block(&mut out, "tests", tests);
    }
    if let Some(docs) = &req.docs {
        push_raw_block(&mut out, "docs", docs);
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
    fn rejects_unclosed_block_without_panicking() {
        let broken = "meta {\n  name: Broken\n";
        let err = parse_bru_request(broken);
        assert!(err.is_err());
    }
}
