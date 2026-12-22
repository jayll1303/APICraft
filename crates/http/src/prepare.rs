//! Turns a `.bru` request and a variable map into the exact request that goes on the wire.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use apicraft_core::{
    AuthConfig, BruRequest, HttpMethod, KeyValue, RequestBody, interpolate, unresolved_variables,
};

use crate::HttpError;
use crate::encode::{base64_encode, percent_decode, percent_encode};

/// A request with every variable filled in, ready to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedRequest {
    pub method: HttpMethod,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// What must not follow a redirect to another origin.
    pub private: PrivateParts,
}

/// The shortest secret looked for inside other text; a shorter one would match ordinary values.
const MIN_SECRET: usize = 4;

/// The variables of a run that hold secrets.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SecretVars {
    /// Their names. Whatever a `{{name}}` of these fills in is private.
    pub names: BTreeSet<String>,
    /// Secret values to find where they were written without a `{{name}}`, as by a script.
    pub values: Vec<String>,
}

impl SecretVars {
    fn referenced(&self, template: &str) -> Vec<String> {
        unresolved_variables(template, &BTreeMap::new())
            .into_iter()
            .filter(|name| self.names.contains(name))
            .collect()
    }
}

/// The parts of a [`PreparedRequest`] that came from its auth settings or from secret variables.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PrivateParts {
    headers: BTreeSet<String>,
    /// Decoded names and values.
    query: Vec<(String, String)>,
    values: BTreeSet<String>,
    body: bool,
}

/// `text` with every layer of percent-encoding removed. A `+` may mean a space or itself, so
/// both read as a space.
fn decode_fully(text: &str) -> String {
    let mut text = text.to_string();
    for _ in 0..8 {
        let next = percent_decode(&text);
        if next == text {
            break;
        }
        text = next;
    }
    text.replace('+', " ")
}

impl PrivateParts {
    /// Notes that `text` was filled in from `template`, and returns whether that makes it
    /// private.
    fn note(
        &mut self,
        template: &str,
        text: &str,
        vars: &BTreeMap<String, String>,
        secrets: &SecretVars,
    ) -> bool {
        let mut private = false;
        for name in secrets.referenced(template) {
            private = true;
            self.add_value(vars.get(&name).map_or("", String::as_str));
        }
        for value in &secrets.values {
            if value.len() >= MIN_SECRET && text.contains(value.as_str()) {
                private = true;
                self.add_value(value);
            }
        }
        private
    }

    fn add_value(&mut self, value: &str) {
        if value.len() >= MIN_SECRET {
            self.values.insert(decode_fully(value));
        }
    }

    fn add_header(&mut self, name: &str) {
        self.headers.insert(name.to_ascii_lowercase());
    }

    fn add_query(&mut self, name: &str, value: &str) {
        self.query.push((decode_fully(name), decode_fully(value)));
    }

    /// Whether the header `name` must stay with the origin it was written for.
    #[must_use]
    pub fn header(&self, name: &str) -> bool {
        self.headers.contains(&name.to_ascii_lowercase())
    }

    /// Whether the body holds a secret.
    #[must_use]
    pub fn body(&self) -> bool {
        self.body
    }

    /// `query` without the parameters that carry a private value; none when nothing is left.
    #[must_use]
    pub fn public_query(&self, query: &str) -> Option<String> {
        let kept: Vec<&str> = query
            .split('&')
            .filter(|pair| {
                let text = decode_fully(pair);
                let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
                let (name, value) = (decode_fully(name), decode_fully(value));
                !self.values.iter().any(|v| text.contains(v.as_str()))
                    && !self.query.iter().any(|(n, v)| *n == name && *v == value)
            })
            .collect();
        (!kept.is_empty()).then(|| kept.join("&"))
    }
}

impl PreparedRequest {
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

/// Every text of the body that may hold a `{{variable}}`.
fn body_template(body: &RequestBody) -> String {
    match body {
        RequestBody::None => String::new(),
        RequestBody::Json(s) | RequestBody::Text(s) | RequestBody::Xml(s) => s.clone(),
        RequestBody::Graphql { query, variables } => format!("{query}\n{variables}"),
        RequestBody::FormUrlEncoded(kvs) | RequestBody::MultipartForm(kvs) => kvs
            .iter()
            .filter(|kv| kv.enabled)
            .map(|kv| format!("{}\n{}\n", kv.key, kv.value))
            .collect(),
    }
}

/// [`prepare_with_secrets`] for a caller that knows no secret variables.
pub fn prepare(
    request: &BruRequest,
    vars: &BTreeMap<String, String>,
    base_dir: &Path,
) -> Result<PreparedRequest, HttpError> {
    prepare_with_secrets(request, vars, &SecretVars::default(), base_dir)
}

/// Fills `request` with `vars` and builds the request to send. `base_dir` resolves the files of a
/// multipart body (`@file(path)`), normally the collection root. What comes from the auth
/// settings or from `secrets` is noted in [`PreparedRequest::private`].
pub fn prepare_with_secrets(
    request: &BruRequest,
    vars: &BTreeMap<String, String>,
    secrets: &SecretVars,
    base_dir: &Path,
) -> Result<PreparedRequest, HttpError> {
    let mut private = PrivateParts::default();
    let raw_url = interpolate(request.url.trim(), vars);
    if raw_url.is_empty() {
        return Err(HttpError::InvalidUrl(String::from("(empty)")));
    }
    let mut url = match raw_url.split_once("://") {
        Some((scheme, _)) => {
            let scheme = scheme.to_ascii_lowercase();
            if scheme != "http" && scheme != "https" {
                return Err(HttpError::UnsupportedScheme(scheme));
            }
            raw_url
        }
        None => format!("http://{raw_url}"),
    };
    let path_params: Vec<(String, String)> = enabled_pairs(&request.path_params, vars).collect();
    url = apply_path_params(&url, &path_params);

    // Parameters written into the URL itself, then the lists.
    private.note(&request.url, &url, vars, secrets);
    let in_url = request.url.split_once('?').map_or("", |(_, q)| q);
    for pair in in_url.split('#').next().unwrap_or_default().split('&') {
        let text = interpolate(pair, vars);
        if private.note(pair, &text, vars, secrets) {
            let (name, value) = text.split_once('=').unwrap_or((&text, ""));
            private.add_query(name, value);
        }
    }
    for (kv, in_headers) in (request.path_params.iter().map(|kv| (kv, None)))
        .chain(request.query_params.iter().map(|kv| (kv, Some(false))))
        .chain(request.headers.iter().map(|kv| (kv, Some(true))))
        .filter(|(kv, _)| kv.enabled)
    {
        let (name, value) = (interpolate(&kv.key, vars), interpolate(&kv.value, vars));
        let template = format!("{}\n{}", kv.key, kv.value);
        if private.note(&template, &format!("{name}\n{value}"), vars, secrets) {
            match in_headers {
                Some(true) => private.add_header(&name),
                Some(false) => private.add_query(&name, &value),
                None => {}
            }
        }
    }

    let mut query: Vec<String> = enabled_pairs(&request.query_params, vars)
        .map(|(k, v)| format!("{}={}", percent_encode(&k), percent_encode(&v)))
        .collect();
    let mut headers: Vec<(String, String)> = enabled_pairs(&request.headers, vars).collect();

    match &request.auth {
        AuthConfig::Bearer { token } => {
            let token = interpolate(token, vars);
            private.add_header("Authorization");
            private.add_value(&token);
            headers.push((String::from("Authorization"), format!("Bearer {token}")));
        }
        AuthConfig::Basic { username, password } => {
            let password = interpolate(password, vars);
            let creds = format!("{}:{password}", interpolate(username, vars));
            let encoded = base64_encode(creds.as_bytes());
            private.add_header("Authorization");
            private.add_value(&password);
            private.add_value(&encoded);
            headers.push((String::from("Authorization"), format!("Basic {encoded}")));
        }
        AuthConfig::ApiKey {
            key,
            value,
            placement,
        } => {
            let k = interpolate(key, vars);
            let v = interpolate(value, vars);
            private.add_value(&v);
            if placement.eq_ignore_ascii_case("query") || placement == "queryparams" {
                private.add_query(&k, &v);
                query.push(format!("{}={}", percent_encode(&k), percent_encode(&v)));
            } else {
                private.add_header(&k);
                headers.push((k, v));
            }
        }
        AuthConfig::None | AuthConfig::Inherit => {}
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
        RequestBody::None => (Vec::new(), None),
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

    private.body = private.note(
        &body_template(&request.body),
        &String::from_utf8_lossy(&body),
        vars,
        secrets,
    );
    // The server's own address is no secret, even when a `.env` value holds it; a login redirect
    // names it in its query.
    let start = url.find("://").map_or(0, |i| i + 3);
    let end = url[start..]
        .find(['/', '?', '#'])
        .map_or(url.len(), |i| start + i);
    let host = url[start..end].rsplit('@').next().unwrap_or_default();
    let address = decode_fully(&format!("{}{host}", &url[..start]));
    private.values.retain(|v| !address.contains(v.as_str()));
    Ok(PreparedRequest {
        method: request.method,
        url,
        headers,
        body,
        private,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn knows_which_parts_are_private() -> Result<(), HttpError> {
        let req = BruRequest {
            url: String::from("http://h/?a={{pin}}&page=2"),
            query_params: vec![KeyValue::new("t", "{{key}}", true)],
            headers: vec![
                KeyValue::new("X-Mine", "v {{key}}", true),
                KeyValue::new("X-Script", "written s/cret", true),
                KeyValue::new("X-Plain", "{{page}}", true),
            ],
            body: RequestBody::Text(String::from("{{key}}")),
            auth: AuthConfig::ApiKey {
                key: String::from("X-Api-Key"),
                value: String::from("plain-key"),
                placement: String::from("header"),
            },
            ..BruRequest::default()
        };
        let secrets = SecretVars {
            names: ["key", "pin"].map(String::from).into(),
            values: vec![String::from("s/cret")],
        };
        let vars = vars(&[("key", "s/cret"), ("pin", "42"), ("page", "2")]);
        let private = prepare_with_secrets(&req, &vars, &secrets, Path::new("."))?.private;
        assert!(private.header("x-mine") && private.header("X-Script"));
        assert!(private.header("x-api-key") && !private.header("x-plain"));
        assert!(private.body());
        // Any spelling of a value goes; a short one only as the parameter it was sent as.
        let query = "page=2&a=42&b=42&t=s%2Fcret&next=%2Fx%3Ft%3Ds%252fcret&k=plain-key";
        assert_eq!(private.public_query(query).as_deref(), Some("page=2&b=42"));
        assert_eq!(private.public_query("t=s/cret"), None);

        let req = BruRequest {
            url: String::from("{{base}}/login?k={{plus}}"),
            ..BruRequest::default()
        };
        let vars = [("base", "http://localhost:3000"), ("plus", "a+b/c")]
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .into();
        let secrets = SecretVars {
            names: ["base", "plus"].map(String::from).into(),
            values: Vec::new(),
        };
        let private = prepare_with_secrets(&req, &vars, &secrets, Path::new("."))?.private;
        let query = "back=http%3A%2F%2Flocalhost%3A3000%2Fcb&x=a%2Bb%2Fc&y=a+b/c";
        assert_eq!(
            private.public_query(query).as_deref(),
            Some("back=http%3A%2F%2Flocalhost%3A3000%2Fcb")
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
