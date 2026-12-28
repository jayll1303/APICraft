//! Postman collections (v2.1, and v2.0, which differs little) and environments to `.bru`.
//!
//! Written from the published collection schema (schema.postman.com). Auth is resolved while
//! importing: each request gets the auth it inherits, because a Postman folder can switch off its
//! parent's auth and a `.bru` folder cannot. Values that look like credentials become secret
//! variables (see `secret_text`), and whatever has no `.bru` equivalent is listed.

mod oauth2;

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::import::FileNames;
use crate::secret_text::{Secrets, pieces, variable_name, variables_in};
use crate::{
    AuthConfig, BruRequest, CollectionImport, FolderConfig, HttpMethod, ImportedEnvironment,
    ImportedRequest, KeyValue, RequestBody, Unsupported,
};

/// How often a variable's value is filled in with other variables.
const MAX_NESTING: usize = 8;

/// What a Postman export file holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostmanFile {
    Collection,
    Environment,
    Globals,
}

/// Exports through Postman's API have the collection or environment one level down.
fn unwrapped(doc: &Value) -> &Value {
    ["collection", "environment"]
        .iter()
        .filter_map(|key| doc.get(*key))
        .find(|inner| inner.is_object())
        .unwrap_or(doc)
}

/// What `doc` is, or `None` when it does not come from Postman.
///
/// # Errors
/// Fails for a Postman collection in the old v1 format.
pub fn postman_file(doc: &Value) -> Result<Option<PostmanFile>, String> {
    let doc = unwrapped(doc);
    if doc.get("item").is_some_and(Value::is_array) && doc.get("info").is_some() {
        return Ok(Some(PostmanFile::Collection));
    }
    if doc.get("values").is_some_and(Value::is_array) {
        let globals = str_of(doc, "_postman_variable_scope") == "globals";
        return Ok(Some(if globals {
            PostmanFile::Globals
        } else {
            PostmanFile::Environment
        }));
    }
    if doc.get("requests").is_some_and(Value::is_array) && doc.get("order").is_some() {
        return Err(String::from(
            "this is a Postman v1 collection; export it again as Collection v2.1",
        ));
    }
    Ok(None)
}

/// The name of a Postman environment.
#[must_use]
pub fn postman_environment_name(doc: &Value) -> String {
    let name = str_of(unwrapped(doc), "name").trim().to_string();
    if name.is_empty() {
        String::from("postman")
    } else {
        one_line(&name)
    }
}

pub(crate) fn str_of<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// A value as text: strings as they are, nothing for `null`, the JSON otherwise.
pub(crate) fn text_of(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

/// A setting of `auth`. v2.1 lists them, v2.0 has them in an object.
fn setting<'a>(auth: &'a Value, name: &str) -> Option<&'a Value> {
    match auth.get(str_of(auth, "type"))? {
        Value::Array(items) => items
            .iter()
            .find(|i| str_of(i, "key") == name)?
            .get("value"),
        settings => settings.get(name),
    }
}

fn is_disabled(value: &Value) -> bool {
    value.get("disabled").and_then(Value::as_bool) == Some(true)
        || value.get("enabled").and_then(Value::as_bool) == Some(false)
}

pub(crate) fn list(value: Option<&Value>) -> impl Iterator<Item = &Value> {
    value.and_then(Value::as_array).into_iter().flatten()
}

/// A description: text, or an object with the text in `content`.
fn description(value: &Value) -> String {
    match value.get("description") {
        Some(Value::Object(_)) => str_of(&value["description"], "content").to_string(),
        other => text_of(other),
    }
}

/// `.bru` keeps names and most values on one line.
fn one_line(text: &str) -> String {
    text.split(['\r', '\n'])
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// A variable name `.bru` can store: `:` ends a name there and `,` separates secrets.
fn safe_variable(name: &str) -> String {
    let name: String = name
        .trim()
        .chars()
        .map(|c| {
            if ":,{}[]".contains(c) || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    name.trim_start_matches('~').to_string()
}

/// `text` with every part outside `{{variables}}` changed by `change`.
fn outside_variables(text: &str, change: impl Fn(&str) -> String) -> String {
    pieces(text)
        .into_iter()
        .map(|(variable, piece)| {
            if variable {
                piece.to_string()
            } else {
                change(piece)
            }
        })
        .collect()
}

/// Splits `text` before the first of `marks` that is not inside a `{{variable}}`.
fn split_outside<'a>(text: &'a str, marks: &[char]) -> (&'a str, &'a str) {
    let mut at = 0;
    for (variable, piece) in pieces(text) {
        if !variable && let Some(i) = piece.find(marks) {
            return text.split_at(at + i);
        }
        at += piece.len();
    }
    (text, "")
}

/// A query name or value as it was typed. Postman keeps escapes that are there already, while a
/// `.bru` parameter is escaped when it is sent.
fn unescape_query(text: &str) -> String {
    outside_variables(text, |piece| {
        let bytes = piece.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut at = 0;
        while let Some(b) = bytes.get(at) {
            let escaped = bytes
                .get(at + 1..at + 3)
                .filter(|_| *b == b'%')
                .and_then(|hex| std::str::from_utf8(hex).ok())
                .filter(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()))
                .and_then(|hex| u8::from_str_radix(hex, 16).ok());
            if let Some(decoded) = escaped {
                out.push(decoded);
                at += 3;
            } else {
                out.push(if *b == b'+' { b' ' } else { *b });
                at += 1;
            }
        }
        String::from_utf8(out).unwrap_or_else(|_| piece.to_string())
    })
}

fn escape_query(text: &str) -> String {
    outside_variables(text, |piece| {
        piece
            .bytes()
            .map(|b| {
                if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                    char::from(b).to_string()
                } else {
                    format!("%{b:02X}")
                }
            })
            .collect()
    })
}

/// Whether a `.bru` line can hold this name and value and read them back unchanged.
fn fits_a_line(key: &str, value: &str) -> bool {
    !key.is_empty()
        && !key.contains([':', '\n', '\r'])
        && !key.starts_with('~')
        && key.trim() == key
        && !value.contains(['\n', '\r'])
        && value.trim() == value
}

/// A variable of an environment, of the globals or of the collection.
#[derive(Clone)]
struct Variable {
    key: String,
    value: String,
    enabled: bool,
    secret: bool,
}

struct FolderNode {
    parent: Option<usize>,
    name: String,
    docs: String,
}

struct RequestNode {
    folder: Option<usize>,
    name: String,
    docs: String,
    request: BruRequest,
    scripts: bool,
    incomplete: bool,
}

/// What a folder hands down to the requests in it.
#[derive(Clone, Default)]
struct Inherited {
    folder: Option<usize>,
    /// `Users / Admin`; empty at the collection's root.
    location: String,
    auth: AuthConfig,
    /// The auth could not be converted.
    auth_missing: bool,
    scripts: bool,
}

#[derive(Default)]
struct Converter {
    secrets: Secrets,
    title: String,
    folders: Vec<FolderNode>,
    requests: Vec<RequestNode>,
    /// Variables of the collection and its folders.
    variables: Vec<Variable>,
    /// Where each of `variables` is, by name.
    variable_places: BTreeMap<String, usize>,
    /// Postman's own variables (`{{$guid}}`), with how often they are used.
    dynamic: BTreeMap<String, usize>,
    /// The different OAuth 2 settings so far.
    logins: BTreeMap<String, usize>,
    unsupported: Vec<Unsupported>,
    /// What the report calls those of `dynamic`.
    own_variable: &'static str,
    /// Whether the request at hand lost something it needs.
    incomplete: bool,
}

impl Converter {
    fn note(&mut self, location: &str, kind: &'static str, detail: impl Into<String>) {
        self.unsupported.push(Unsupported {
            location: if location.is_empty() {
                self.title.clone()
            } else {
                location.to_string()
            },
            kind,
            detail: detail.into(),
        });
    }

    /// Like [`Self::note`], for something without which the request is not sent as before.
    fn lost(&mut self, location: &str, kind: &'static str, detail: impl Into<String>) {
        self.incomplete = true;
        self.note(location, kind, detail);
    }

    /// `text` with its variables named as `.bru` can store them.
    fn text(&mut self, text: &str) -> String {
        pieces(text)
            .into_iter()
            .map(|(variable, piece)| {
                if !variable || piece.contains(['"', '\n']) {
                    return piece.to_string();
                }
                let name = variable_name(piece);
                if name.starts_with('$') {
                    *self.dynamic.entry(name.to_string()).or_default() += 1;
                }
                let safe = safe_variable(name);
                // Postman's vault holds nothing but secrets.
                if name.starts_with("vault:") {
                    self.secrets.missing(&safe);
                }
                if safe == name {
                    piece.to_string()
                } else {
                    format!("{{{{{safe}}}}}")
                }
            })
            .collect()
    }

    /// A header or form field.
    fn field(&mut self, item: &Value, location: &str, what: &str) -> Option<KeyValue> {
        let key = one_line(&self.text(&text_of(item.get("key"))));
        if key.is_empty() {
            return None;
        }
        let value = self.text(&text_of(item.get("value")));
        let mut value = self.secrets.protect_field(&key, &value);
        if key.contains(':') || key.starts_with('~') {
            self.lost(
                location,
                "value",
                format!("a {what} whose name has a ':' or starts with '~'"),
            );
            return None;
        }
        if value.contains(['\n', '\r']) {
            // JSON means the same on one line.
            if serde_json::from_str::<Value>(&value).is_err() {
                self.lost(
                    location,
                    "value",
                    format!("line breaks in the {what} '{key}' became spaces"),
                );
            }
            value = one_line(&value);
        }
        Some(KeyValue::new(key, value, !is_disabled(item)))
    }

    fn headers(&mut self, request: &Value, location: &str) -> Vec<KeyValue> {
        match request.get("header") {
            // The v2.0 schema allows one text with a header per line.
            Some(Value::String(lines)) => lines
                .lines()
                .filter_map(|line| line.split_once(':'))
                .filter_map(|(key, value)| {
                    let item = serde_json::json!({"key": key.trim(), "value": value.trim()});
                    self.field(&item, location, "header")
                })
                .collect(),
            other => list(other)
                .filter_map(|item| self.field(item, location, "header"))
                .collect(),
        }
    }

    /// Fills in the URL, its parameters, and the login a URL can hold.
    fn url(&mut self, url: Option<&Value>, request: &mut BruRequest) {
        let Some(url) = url else { return };
        let raw = match url {
            Value::String(raw) => raw.clone(),
            other => match str_of(other, "raw") {
                "" => built_url(other),
                raw => raw.to_string(),
            },
        };
        let raw = self.text(&one_line(&raw));
        let (address, _fragment) = split_outside(&raw, &['#']);
        let (base, query) = split_outside(address, &['?']);

        let pairs: Vec<(String, String, bool)> = match url.get("query").and_then(Value::as_array) {
            Some(items) => items
                .iter()
                .map(|q| {
                    (
                        self.text(&text_of(q.get("key"))),
                        self.text(&text_of(q.get("value"))),
                        !is_disabled(q),
                    )
                })
                .collect(),
            None => query
                .trim_start_matches('?')
                .split('&')
                .map(|pair| {
                    let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
                    (key.to_string(), value.to_string(), true)
                })
                .collect(),
        };
        let mut in_url = Vec::new();
        for (key, value, enabled) in pairs {
            let key = unescape_query(&key);
            let value = self.secrets.protect_field(&key, &unescape_query(&value));
            if fits_a_line(&key, &value) {
                request
                    .query_params
                    .push(KeyValue::new(key, value, enabled));
            } else if enabled && !(key.is_empty() && value.is_empty()) {
                in_url.push(format!("{}={}", escape_query(&key), escape_query(&value)));
            }
        }

        let mut base = self.url_login(base, request);
        base = self.secrets.protect_in(&base);
        for segment in path_segments(&base) {
            let Some(name) = segment.strip_prefix(':').filter(|n| !n.is_empty()) else {
                continue;
            };
            if request.path_params.iter().any(|kv| kv.key == name) || !fits_a_line(name, "") {
                continue;
            }
            let given = list(url.get("variable"))
                .find(|v| text_of(v.get("key").or_else(|| v.get("id"))) == name)
                .map(|v| one_line(&text_of(v.get("value"))))
                .unwrap_or_default();
            let value = if given.is_empty() {
                format!("{{{{{}}}}}", safe_variable(name))
            } else {
                let given = self.text(&given);
                self.secrets.protect_field(name, &given)
            };
            request.path_params.push(KeyValue::new(name, value, true));
        }
        request.url = outside_variables(&base, |piece| piece.replace(' ', "%20"));
        if !in_url.is_empty() {
            request.url.push('?');
            request.url.push_str(&in_url.join("&"));
        }
    }

    /// Takes `user:password@` out of `base`; it becomes basic auth when the request has none.
    fn url_login(&mut self, base: &str, request: &mut BruRequest) -> String {
        let Some((scheme, rest)) = base.split_once("://") else {
            return base.to_string();
        };
        let (authority, path) = split_outside(rest, &['/']);
        let Some((login, host)) = authority.rsplit_once('@') else {
            return base.to_string();
        };
        let (user, password) = split_outside(login, &[':']);
        let password = password.strip_prefix(':').unwrap_or_default();
        if request.auth == AuthConfig::None {
            request.auth = AuthConfig::Basic {
                username: unescape_query(user),
                password: self.secrets.protect(&unescape_query(password), "password"),
            };
        }
        format!("{scheme}://{host}{path}")
    }

    /// The auth in `auth`; `None` when it could not be converted.
    fn auth(&mut self, auth: &Value, location: &str) -> Option<AuthConfig> {
        let kind = str_of(auth, "type").to_string();
        let setting = |name: &str| text_of(setting(auth, name));
        let credential = |this: &mut Self, name: &str, fallback: &str| {
            let value = one_line(&this.text(&setting(name)));
            if value.is_empty() {
                this.secrets.missing(fallback)
            } else {
                this.secrets.protect(&value, fallback)
            }
        };
        match kind.as_str() {
            "noauth" | "" => Some(AuthConfig::None),
            "bearer" => Some(AuthConfig::Bearer {
                token: credential(self, "token", "bearerToken"),
            }),
            "basic" => {
                let password = one_line(&self.text(&setting("password")));
                Some(AuthConfig::Basic {
                    username: one_line(&self.text(&setting("username"))),
                    password: self.secrets.protect(&password, "basicPassword"),
                })
            }
            "apikey" => Some(AuthConfig::ApiKey {
                value: credential(self, "value", "apiKey"),
                key: one_line(&self.text(&setting("key"))),
                placement: String::from(if setting("in") == "query" {
                    "queryparams"
                } else {
                    "header"
                }),
            }),
            "oauth2" => {
                if let Some(oauth) = self.oauth2(auth, location) {
                    return Some(AuthConfig::OAuth2(Box::new(oauth)));
                }
                self.note(
                    location,
                    "auth",
                    "OAuth 2 settings; the access token is sent, but not fetched or renewed",
                );
                let token = credential(self, "accessToken", "accessToken");
                Some(if setting("addTokenTo") == "queryParams" {
                    AuthConfig::ApiKey {
                        key: String::from("access_token"),
                        value: token,
                        placement: String::from("queryparams"),
                    }
                } else {
                    AuthConfig::Bearer { token }
                })
            }
            other => {
                let other = Secrets::remove(&one_line(other));
                self.note(location, "auth", format!("'{other}' authentication"));
                None
            }
        }
    }

    fn body(&mut self, body: &Value, headers: &mut Vec<KeyValue>, location: &str) -> RequestBody {
        let mode = str_of(body, "mode");
        if is_disabled(body) {
            if !mode.is_empty() {
                self.note(location, "body", "a body that is switched off");
            }
            return RequestBody::None;
        }
        let sent_type = headers
            .iter()
            .find(|h| h.enabled && h.key.eq_ignore_ascii_case("content-type"))
            .map(|h| h.value.to_ascii_lowercase());
        match mode {
            "raw" => {
                let raw = self.text(&text_of(body.get("raw")));
                if raw.trim().is_empty() {
                    return RequestBody::None;
                }
                let raw = self.secrets.protect_in(&raw);
                let language = body
                    .pointer("/options/raw/language")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                // The header decides, as it does when the request is sent.
                match (sent_type.as_deref(), language) {
                    (Some(t), _) if t.contains("json") => RequestBody::Json(raw),
                    (Some(t), _) if t.contains("xml") => RequestBody::Xml(raw),
                    (None, "json") => RequestBody::Json(raw),
                    (None, "xml") => RequestBody::Xml(raw),
                    (None, "html" | "javascript") => {
                        let kind = if language == "html" {
                            "text/html"
                        } else {
                            "application/javascript"
                        };
                        headers.push(KeyValue::new("Content-Type", kind, true));
                        RequestBody::Text(raw)
                    }
                    _ => RequestBody::Text(raw),
                }
            }
            "urlencoded" => RequestBody::FormUrlEncoded(
                list(body.get("urlencoded"))
                    .filter_map(|item| self.field(item, location, "form field"))
                    .collect(),
            ),
            "formdata" => {
                let mut fields = Vec::new();
                for item in list(body.get("formdata")) {
                    if !str_of(item, "contentType").is_empty() {
                        self.note(location, "body", "the content type of a form field");
                    }
                    if str_of(item, "type") != "file" {
                        fields.extend(self.field(item, location, "form field"));
                        continue;
                    }
                    self.files(item, &mut fields, location);
                }
                RequestBody::MultipartForm(fields)
            }
            "graphql" => {
                let graphql = body.get("graphql").cloned().unwrap_or_default();
                let query = self.text(str_of(&graphql, "query"));
                let variables = self.text(&text_of(graphql.get("variables")));
                RequestBody::Graphql {
                    query: self.secrets.protect_in(&query),
                    variables: self.secrets.protect_in(&variables),
                }
            }
            "file" => {
                self.lost(location, "body", "a file sent as the body");
                RequestBody::None
            }
            "" => RequestBody::None,
            _ => {
                self.lost(location, "body", "a body of an unknown kind");
                RequestBody::None
            }
        }
    }

    /// A form field that uploads files. The export has their paths on the computer it was made
    /// on, so only the names are kept.
    fn files(&mut self, item: &Value, fields: &mut Vec<KeyValue>, location: &str) {
        let paths: Vec<String> = match item.get("src") {
            Some(Value::Array(paths)) => paths.iter().map(|p| text_of(Some(p))).collect(),
            src => vec![text_of(src)],
        };
        for path in paths {
            let name = one_line(path.rsplit(['/', '\\']).next().unwrap_or_default());
            let named = serde_json::json!({
                "key": item.get("key"),
                "value": format!("@file({name})"),
                "disabled": is_disabled(item),
            });
            if let Some(field) = self.field(&named, location, "form field") {
                let detail = if name.is_empty() {
                    format!("the form field '{}' has no file chosen", field.key)
                } else {
                    format!(
                        "the form field '{}' uploads '{name}'; copy that file to the collection's folder",
                        field.key
                    )
                };
                if field.enabled {
                    self.lost(location, "body", detail);
                }
                fields.push(field);
            }
        }
    }

    /// Lists the scripts of an item. Returns whether there are any.
    fn scripts(&mut self, item: &Value, location: &str) -> bool {
        let mut any = false;
        for event in list(item.get("event")) {
            let Some(script) = event.get("script").filter(|_| !is_disabled(event)) else {
                continue;
            };
            let code = match script.get("exec").unwrap_or(script) {
                Value::Array(lines) => lines
                    .iter()
                    .map(|l| text_of(Some(l)))
                    .collect::<Vec<_>>()
                    .join("\n"),
                Value::String(code) => code.clone(),
                _ => String::new(),
            };
            let lines = code.lines().filter(|l| !l.trim().is_empty()).count();
            if lines == 0 && str_of(script, "src").is_empty() {
                continue;
            }
            let when = if str_of(event, "listen") == "prerequest" {
                "pre-request"
            } else {
                "test"
            };
            self.note(
                location,
                "script",
                format!("{when} script, {lines} lines of JavaScript"),
            );
            any = true;
        }
        any
    }

    fn add_variables(&mut self, holder: &Value, location: &str) {
        for variable in read_variables(holder, "variable") {
            let place = self.variable_places.get(&variable.key);
            match place.and_then(|i| self.variables.get(*i)) {
                None => {
                    let place = self.variables.len();
                    self.variable_places.insert(variable.key.clone(), place);
                    self.variables.push(variable);
                }
                Some(known) if known.value != variable.value => {
                    let detail =
                        format!("the folder's own value for the variable '{}'", variable.key);
                    self.note(location, "variable", detail);
                }
                Some(_) => {}
            }
        }
    }

    /// What `item` (the collection or a folder) hands down, given what it inherits itself.
    fn inherit(&mut self, item: &Value, mut from: Inherited) -> Inherited {
        let location = from.location.clone();
        self.add_variables(item, &location);
        from.scripts |= self.scripts(item, &location);
        if let Some(auth) = item.get("auth").filter(|a| a.is_object()) {
            let auth = self.auth(auth, &location);
            from.auth_missing = auth.is_none();
            from.auth = auth.unwrap_or_default();
        }
        from
    }

    fn items(&mut self, items: Option<&Value>, from: &Inherited) {
        for item in list(items) {
            let request = item.get("request");
            let mut name = one_line(str_of(item, "name"));
            if name.is_empty() {
                let url = request.and_then(|r| r.get("url")).or(request);
                name = one_line(
                    url.and_then(|u| u.as_str().or_else(|| u.get("raw")?.as_str()))
                        .unwrap_or("Untitled"),
                );
            }
            let name = Secrets::remove(&name);
            let location = if from.location.is_empty() {
                name.clone()
            } else {
                format!("{} / {name}", from.location)
            };
            if item.get("item").is_some_and(Value::is_array) {
                self.folders.push(FolderNode {
                    parent: from.folder,
                    name,
                    docs: Secrets::remove(&description(item)),
                });
                let inside = self.inherit(
                    item,
                    Inherited {
                        folder: Some(self.folders.len() - 1),
                        location,
                        ..from.clone()
                    },
                );
                self.items(item.get("item"), &inside);
            } else if let Some(request) = request {
                self.request(item, request, name, &location, from);
            }
        }
    }

    fn request(
        &mut self,
        item: &Value,
        source: &Value,
        name: String,
        location: &str,
        from: &Inherited,
    ) {
        let verb = match str_of(source, "method") {
            "" => String::from("get"),
            verb => verb.to_ascii_lowercase(),
        };
        let Some(method) = HttpMethod::from_bru_block(&verb) else {
            let verb: String = verb.chars().filter(char::is_ascii_alphabetic).collect();
            self.note(
                location,
                "method",
                format!("the method {}; not imported", verb.to_ascii_uppercase()),
            );
            return;
        };
        self.incomplete = false;
        let mut request = BruRequest {
            method,
            ..BruRequest::default()
        };
        match source.get("auth").filter(|a| a.is_object()) {
            Some(own) => match self.auth(own, location) {
                Some(auth) => request.auth = auth,
                None => self.incomplete = true,
            },
            None => {
                request.auth = from.auth.clone();
                self.incomplete |= from.auth_missing;
            }
        }
        // Somebody has to sign in first.
        self.incomplete |=
            matches!(&request.auth, AuthConfig::OAuth2(o) if o.is_authorization_code());
        request.headers = self.headers(source, location);
        // A request can be just its URL.
        self.url(
            if source.is_string() {
                Some(source)
            } else {
                source.get("url")
            },
            &mut request,
        );
        // Postman's auth replaces an Authorization header that is written out.
        if matches!(
            request.auth,
            AuthConfig::Bearer { .. } | AuthConfig::Basic { .. } | AuthConfig::OAuth2(_)
        ) {
            request
                .headers
                .retain(|h| !h.enabled || !h.key.eq_ignore_ascii_case("authorization"));
        }
        if let Some(body) = source.get("body") {
            request.body = self.body(body, &mut request.headers, location);
        }

        let scripts = self.scripts(item, location) || from.scripts;
        self.add_variables(item, location);
        for (key, what) in [
            ("proxy", "a proxy"),
            ("certificate", "a client certificate"),
        ] {
            if source
                .get(key)
                .is_some_and(|v| v.is_object() && !is_disabled(v))
            {
                self.lost(location, "setting", format!("{what} for this request"));
            }
        }
        if let Some(settings) = item
            .get("protocolProfileBehavior")
            .and_then(Value::as_object)
        {
            let names: Vec<&str> = settings
                .keys()
                .map(String::as_str)
                // APICraft always sends the body a request has.
                .filter(|k| *k != "disableBodyPruning")
                .collect();
            if !names.is_empty() {
                self.note(location, "setting", names.join(", "));
            }
        }
        let examples = list(item.get("response")).count();
        if examples > 0 {
            self.note(location, "example", format!("{examples} saved responses"));
        }

        let mut docs = description(source);
        if docs.trim().is_empty() {
            docs = description(item);
        }
        self.requests.push(RequestNode {
            folder: from.folder,
            name,
            docs: Secrets::remove(&docs),
            request,
            scripts,
            incomplete: self.incomplete,
        });
    }

    /// The variables of one environment: its own, then those of the collection and the globals it
    /// does not set, with variables inside values filled in, as Postman does when it sends.
    fn environment(
        &mut self,
        name: String,
        own: &[Variable],
        shared: &[Variable],
    ) -> ImportedEnvironment {
        let mut all: Vec<Variable> = own.to_vec();
        let mut places: BTreeMap<String, usize> = BTreeMap::new();
        for (i, v) in all.iter().enumerate() {
            places.entry(v.key.clone()).or_insert(i);
        }
        for variable in shared {
            let next = all.len();
            let place = *places.entry(variable.key.clone()).or_insert(next);
            match all.get_mut(place) {
                Some(known) if !known.enabled && variable.enabled => *known = variable.clone(),
                Some(_) => {}
                None => all.push(variable.clone()),
            }
        }
        let known = self.secrets.known_in_sent(&[]);
        for v in &mut all {
            v.value = self.text(&v.value);
            v.secret |= self.secrets.is_secret(&v.key, &v.value, &known);
        }
        for _ in 0..MAX_NESTING {
            let known: BTreeMap<String, (String, bool)> = all
                .iter()
                .filter(|v| v.enabled)
                .map(|v| (v.key.clone(), (v.value.clone(), v.secret)))
                .collect();
            let mut changed = false;
            for v in &mut all {
                let mut secret = v.secret;
                let filled: String = pieces(&v.value)
                    .into_iter()
                    .map(|(variable, piece)| {
                        match known.get(variable_name(piece)).filter(|_| variable) {
                            // A variable that names itself stays as it is.
                            Some((value, hidden)) if !value.contains(piece) => {
                                secret |= hidden;
                                value.clone()
                            }
                            _ => piece.to_string(),
                        }
                    })
                    .collect();
                changed |= filled != v.value;
                v.value = filled;
                v.secret = secret;
            }
            if !changed {
                break;
            }
        }

        let mut env = ImportedEnvironment {
            name,
            ..ImportedEnvironment::default()
        };
        for v in all {
            // The secret store keeps line breaks, which a `.bru` line cannot.
            if v.secret || v.value.contains(['\n', '\r']) {
                if v.enabled {
                    env.secrets.push((v.key, v.value));
                } else {
                    let location = env.name.clone();
                    self.note(
                        &location,
                        "variable",
                        format!("the switched-off secret variable '{}'", v.key),
                    );
                }
            } else {
                env.vars.push(KeyValue::new(v.key, v.value, v.enabled));
            }
        }
        for (key, value) in &self.secrets.made {
            env.secrets.push((key.clone(), value.clone()));
        }
        let secrets = env.secrets.iter().map(|(key, _)| key);
        let known: BTreeSet<&String> = secrets.chain(env.vars.iter().map(|v| &v.key)).collect();
        let missing: Vec<(String, String)> = (self.secrets.used.iter())
            .filter(|key| !known.contains(key) && !key.starts_with('$'))
            .map(|key| (key.clone(), String::new()))
            .collect();
        env.secrets.extend(missing);
        env
    }

    /// Names the files and takes out the secret values that turned up elsewhere in the source.
    fn finish(mut self, environments: Vec<ImportedEnvironment>, docs: &str) -> CollectionImport {
        let known: Vec<(String, String)> = environments
            .iter()
            .flat_map(|e| e.secrets.iter().cloned())
            .collect();
        for (name, count) in std::mem::take(&mut self.dynamic) {
            let detail = format!("{} {{{{{name}}}}}, used {count} times", self.own_variable);
            self.note("", "variable", detail);
        }
        let in_sent = self.secrets.known_in_sent(&known);
        let in_unsent = self.secrets.known_in_unsent(&known);
        let unsent = |text: &str| in_unsent.removed(text);
        let settings = |name: Option<String>, docs: String| FolderConfig {
            name,
            docs: Some(docs),
            ..FolderConfig::default()
        };

        let mut names = FileNames::default();
        let mut folders = Vec::new();
        let docs = unsent(&Secrets::remove(docs));
        if !docs.trim().is_empty() {
            folders.push((String::new(), settings(None, docs)));
        }
        let mut paths: Vec<String> = Vec::new();
        for folder in &self.folders {
            let parent = folder
                .parent
                .and_then(|i| paths.get(i).cloned())
                .unwrap_or_default();
            let name = unsent(&folder.name);
            let stem = names.pick(&parent, &name, "folder");
            let path = if parent.is_empty() {
                stem
            } else {
                format!("{parent}/{stem}")
            };
            if !folder.docs.trim().is_empty() {
                folders.push((path.clone(), settings(Some(name), unsent(&folder.docs))));
            }
            paths.push(path);
        }

        let title = unsent(&self.title);
        let mut requests = Vec::new();
        for (seq, node) in (1u32..).zip(self.requests) {
            let folder = node
                .folder
                .and_then(|i| paths.get(i).cloned())
                .unwrap_or_default();
            let mut request = node.request;
            for_each_text(&mut request, |text| {
                *text = in_sent.as_variables(text);
            });
            if let AuthConfig::OAuth2(oauth) = &mut request.auth {
                oauth.credentials_id = oauth2::credentials_id(&title, &oauth.credentials_id);
            }
            request.meta.name = unsent(&node.name);
            // Counted over the whole collection, so a run keeps Postman's order.
            request.meta.seq = seq;
            let docs = unsent(&node.docs);
            request.docs = (!docs.trim().is_empty()).then_some(docs);
            requests.push(ImportedRequest {
                file_stem: names.pick(&folder, &request.meta.name, "request"),
                folder,
                request,
                scripts: node.scripts,
                incomplete: node.incomplete,
            });
        }
        let mut unsupported = self.unsupported;
        for item in &mut unsupported {
            item.location = unsent(&item.location);
            item.detail = unsent(&item.detail);
        }
        CollectionImport {
            title,
            requests,
            folders,
            environments,
            unsupported,
        }
    }
}

/// Every text of `request` that is sent.
fn for_each_text(request: &mut BruRequest, mut change: impl FnMut(&mut String)) {
    change(&mut request.url);
    let body = match &mut request.body {
        RequestBody::Json(text) | RequestBody::Text(text) | RequestBody::Xml(text) => {
            change(text);
            None
        }
        RequestBody::Graphql { query, variables } => {
            change(query);
            change(variables);
            None
        }
        RequestBody::FormUrlEncoded(fields) | RequestBody::MultipartForm(fields) => Some(fields),
        RequestBody::Ws(messages) => {
            for message in messages {
                change(&mut message.content);
            }
            None
        }
        RequestBody::None => None,
    };
    for kv in request
        .query_params
        .iter_mut()
        .chain(&mut request.path_params)
        .chain(&mut request.headers)
        .chain(body.into_iter().flatten())
    {
        change(&mut kv.value);
    }
    match &mut request.auth {
        AuthConfig::Basic { username, .. } => change(username),
        AuthConfig::ApiKey { key, .. } => change(key),
        AuthConfig::OAuth2(oauth) => {
            for text in [
                &mut oauth.access_token_url,
                &mut oauth.refresh_token_url,
                &mut oauth.authorization_url,
                &mut oauth.callback_url,
                &mut oauth.client_id,
                &mut oauth.scope,
                &mut oauth.state,
                &mut oauth.token_header_prefix,
            ] {
                change(text);
            }
            let params = oauth.additional_params.iter_mut();
            params
                .flat_map(|p| &mut p.params)
                .for_each(|kv| change(&mut kv.value));
        }
        _ => {}
    }
}

/// The path segments of a URL, its scheme and host left out.
fn path_segments(url: &str) -> Vec<String> {
    let path = url.split_once("://").map_or(url, |(_, rest)| rest);
    path.split('/').skip(1).map(String::from).collect()
}

/// A URL from its parts, for exports without `raw`.
fn built_url(url: &Value) -> String {
    let joined = |key: &str, sep: &str| match url.get(key) {
        Some(Value::Array(parts)) => parts
            .iter()
            .map(|p| match p {
                Value::Object(_) => str_of(p, "value").to_string(),
                other => text_of(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(sep),
        other => text_of(other),
    };
    let mut out = String::new();
    let protocol = str_of(url, "protocol").trim_end_matches("://");
    if !protocol.is_empty() {
        out.push_str(&format!("{protocol}://"));
    }
    out.push_str(&joined("host", "."));
    let port = text_of(url.get("port"));
    if !port.is_empty() {
        out.push_str(&format!(":{port}"));
    }
    let path = joined("path", "/");
    if !path.is_empty() {
        out.push_str(&format!("/{}", path.trim_start_matches('/')));
    }
    out
}

/// The variables listed under `key`: a collection's or folder's `variable`, an environment's
/// `values`.
fn read_variables(holder: &Value, key: &str) -> Vec<Variable> {
    let mut out: Vec<Variable> = Vec::new();
    for item in list(holder.get(key)) {
        let name = safe_variable(&text_of(item.get("key").or_else(|| item.get("id"))));
        if name.is_empty() {
            continue;
        }
        let variable = Variable {
            key: name,
            value: text_of(item.get("value")),
            enabled: !is_disabled(item),
            secret: str_of(item, "type") == "secret",
        };
        // Of two with the same name Postman uses the last that is on.
        match out.iter_mut().find(|v| v.key == variable.key) {
            Some(known) if variable.enabled || !known.enabled => *known = variable,
            Some(_) => {}
            None => out.push(variable),
        }
    }
    out
}

/// What a source holds, each part in the shape of a Postman export. Other formats are imported by
/// putting them into this shape.
#[derive(Default)]
pub(crate) struct Parts {
    pub collection: Option<Value>,
    pub environments: Vec<Value>,
    /// Shaped like an environment; its variables apply below all others.
    pub globals: Vec<Value>,
    /// What was left out already.
    pub left_out: Vec<Unsupported>,
    /// What the report calls a variable whose name starts with `$`.
    pub own_variable: &'static str,
}

/// Converts a Postman collection with the environments and globals exported beside it, or
/// environments alone.
///
/// `existing` holds the variables the target environments already have, with the value when they
/// all have the same one; a new secret variable does not reuse such a name for another value.
///
/// # Errors
/// Fails when a document is not what [`postman_file`] accepts, or there is more than one
/// collection.
pub fn import_postman(
    docs: &[&Value],
    existing: &BTreeMap<String, Option<String>>,
) -> Result<CollectionImport, String> {
    let mut parts = Parts {
        own_variable: "Postman's own variable",
        ..Parts::default()
    };
    for doc in docs {
        let inner = unwrapped(doc).clone();
        match postman_file(doc)? {
            Some(PostmanFile::Collection) if parts.collection.is_none() => {
                parts.collection = Some(inner);
            }
            Some(PostmanFile::Collection) => {
                return Err(String::from("import one Postman collection at a time"));
            }
            Some(PostmanFile::Environment) => parts.environments.push(inner),
            Some(PostmanFile::Globals) => parts.globals.push(inner),
            None => return Err(String::from("not a Postman collection or environment")),
        }
    }
    Ok(convert(parts, existing))
}

/// Converts `parts`; `existing` is as for [`import_postman`].
pub(crate) fn convert(
    parts: Parts,
    existing: &BTreeMap<String, Option<String>>,
) -> CollectionImport {
    let globals: Vec<Variable> = parts
        .globals
        .iter()
        .flat_map(|doc| read_variables(doc, "values"))
        .collect();

    // A made-up name must not stand for a variable the source uses or defines.
    let mut taken = BTreeSet::new();
    for doc in parts
        .collection
        .iter()
        .chain(&parts.environments)
        .chain(&parts.globals)
    {
        taken.extend(variables_in(&doc.to_string()).map(safe_variable));
    }
    taken.extend(globals.iter().map(|v| v.key.clone()));
    let own: Vec<(String, Vec<Variable>)> = parts
        .environments
        .iter()
        .map(|e| (postman_environment_name(e), read_variables(e, "values")))
        .collect();
    taken.extend(
        own.iter()
            .flat_map(|(_, vars)| vars.iter().map(|v| v.key.clone())),
    );
    if let Some(col) = &parts.collection {
        taken.extend(read_variables(col, "variable").into_iter().map(|v| v.key));
    }

    let mut convert = Converter {
        secrets: Secrets::new(taken, existing),
        own_variable: parts.own_variable,
        ..Converter::default()
    };
    let mut about = String::new();
    if let Some(col) = &parts.collection {
        let info = &col["info"];
        convert.title = Secrets::remove(&one_line(str_of(info, "name")));
        about = description(info);
        let top = convert.inherit(col, Inherited::default());
        convert.items(col.get("item"), &top);
    }
    for item in parts.left_out {
        let location = Secrets::remove(&item.location);
        convert.note(&location, item.kind, item.detail);
    }
    if convert.title.is_empty() {
        convert.title = own
            .first()
            .map_or_else(|| String::from("Postman"), |(name, _)| name.clone());
    }

    let mut shared = convert.variables.clone();
    for global in globals {
        if !shared.iter().any(|v| v.key == global.key && v.enabled) {
            shared.retain(|v| v.key != global.key);
            shared.push(global);
        }
    }
    let environments = if own.is_empty() {
        vec![convert.environment(String::new(), &[], &shared)]
    } else {
        own.into_iter()
            .map(|(name, vars)| convert.environment(name, &vars, &shared))
            .collect()
    };
    convert.finish(environments, &about)
}
