//! OpenAPI 3.x (and Swagger 2.0) to `.bru` requests: one request per operation, in a folder per
//! first tag, with `{{variables}}` for path parameters, the server URL and credentials, so every
//! imported request runs as soon as an environment fills them in.
//!
//! Written from the OpenAPI Specification (spec.openapis.org); it reads the document as JSON, so
//! the caller parses YAML first.

use serde_json::{Map, Value};

use crate::import::FileNames;
use crate::{
    AuthConfig, BruRequest, HttpMethod, ImportedRequest, KeyValue, MAX_NAME_BYTES, RequestBody,
    cut_name,
};

/// How deep schema examples follow nested objects and `$ref`s.
const MAX_DEPTH: usize = 8;

/// What an OpenAPI document becomes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OpenApiImport {
    pub title: String,
    pub requests: Vec<ImportedRequest>,
    /// Environment variables the requests read: `baseUrl`, then credentials.
    pub env_vars: Vec<KeyValue>,
    /// Which of `env_vars` hold credentials and belong in the secret store.
    pub secret_keys: Vec<String>,
}

const METHODS: [(&str, HttpMethod); 7] = [
    ("get", HttpMethod::Get),
    ("put", HttpMethod::Put),
    ("post", HttpMethod::Post),
    ("delete", HttpMethod::Delete),
    ("options", HttpMethod::Options),
    ("head", HttpMethod::Head),
    ("patch", HttpMethod::Patch),
];

/// Converts an OpenAPI 3.x or Swagger 2.0 document.
///
/// # Errors
/// Fails when `doc` is not an OpenAPI or Swagger document.
pub fn import_openapi(doc: &Value) -> Result<OpenApiImport, String> {
    let swagger2 = doc
        .get("swagger")
        .and_then(Value::as_str)
        .is_some_and(|v| v.starts_with('2'));
    let openapi3 = doc
        .get("openapi")
        .and_then(Value::as_str)
        .is_some_and(|v| v.starts_with('3'));
    if !swagger2 && !openapi3 {
        return Err(String::from(
            "not an OpenAPI 3.x or Swagger 2.0 document (no 'openapi: 3…' or 'swagger: 2.0')",
        ));
    }
    let paths = doc
        .get("paths")
        .and_then(Value::as_object)
        .ok_or_else(|| String::from("the document has no 'paths'"))?;

    let title = doc
        .pointer("/info/title")
        .and_then(Value::as_str)
        .unwrap_or("Imported API")
        .to_string();
    let base_url = if swagger2 {
        swagger_base_url(doc)
    } else {
        server_url(doc)
    };
    let mut out = OpenApiImport {
        title,
        env_vars: vec![KeyValue::new("baseUrl", &base_url, true)],
        ..OpenApiImport::default()
    };
    let mut cut_names = FileNames::default();
    let mut seqs: std::collections::BTreeMap<String, u32> = std::collections::BTreeMap::new();

    for (path, item) in paths {
        let Some(item) = item.as_object() else {
            continue;
        };
        let shared = params_of(doc, item.get("parameters"));
        for (verb, method) in METHODS {
            let Some(op) = item.get(verb).and_then(Value::as_object) else {
                continue;
            };
            let folder = op
                .get("tags")
                .and_then(Value::as_array)
                .and_then(|t| t.first())
                .and_then(Value::as_str)
                .map(|tag| cut_name(&clean_name(tag), MAX_NAME_BYTES).to_string())
                .unwrap_or_default();
            let seq = seqs.entry(folder.clone()).or_insert(0);
            *seq += 1;
            let request = operation(doc, path, method, op, &shared, *seq, swagger2, &mut out);
            let mut file_stem = op
                .get("operationId")
                .and_then(Value::as_str)
                .map_or_else(|| clean_name(&request.meta.name), clean_name);
            // Two long names may be the same up to where they are cut.
            if file_stem.len() > MAX_NAME_BYTES {
                file_stem = cut_names.pick(&folder, &file_stem, "request");
            }
            out.requests.push(ImportedRequest {
                folder,
                file_stem,
                request,
                ..ImportedRequest::default()
            });
        }
    }
    Ok(out)
}

/// A name usable as a file or folder name.
fn clean_name(name: &str) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .map(|c| {
            if matches!(
                c,
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '{' | '}'
            ) || c.is_control()
            {
                '-'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches(['.', '-', ' ']).to_string();
    if cleaned.is_empty() {
        String::from("request")
    } else {
        cleaned
    }
}

/// The first server's URL with its variables' defaults; relative URLs get `http://localhost`.
fn server_url(doc: &Value) -> String {
    let Some(server) = doc.pointer("/servers/0") else {
        return String::from("http://localhost");
    };
    let mut url = server
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if let Some(vars) = server.get("variables").and_then(Value::as_object) {
        for (name, var) in vars {
            let default = var.get("default").and_then(Value::as_str).unwrap_or("");
            url = url.replace(&format!("{{{name}}}"), default);
        }
    }
    let url = url.trim_end_matches('/').to_string();
    if url.starts_with('/') || url.is_empty() {
        format!("http://localhost{url}")
    } else {
        url
    }
}

fn swagger_base_url(doc: &Value) -> String {
    let scheme = doc
        .pointer("/schemes/0")
        .and_then(Value::as_str)
        .unwrap_or("https");
    let host = doc
        .get("host")
        .and_then(Value::as_str)
        .unwrap_or("localhost");
    let base = doc.get("basePath").and_then(Value::as_str).unwrap_or("");
    format!("{scheme}://{host}{}", base.trim_end_matches('/'))
}

/// Follows `$ref`s inside the document (`#/components/...`, `#/definitions/...`).
fn deref<'a>(doc: &'a Value, value: &'a Value) -> &'a Value {
    let mut current = value;
    for _ in 0..MAX_DEPTH {
        let Some(pointer) = current
            .get("$ref")
            .and_then(Value::as_str)
            .and_then(|r| r.strip_prefix('#'))
        else {
            break;
        };
        match doc.pointer(pointer) {
            Some(target) => current = target,
            None => break,
        }
    }
    current
}

/// Parameters by `(in, name)`, references followed.
fn params_of(doc: &Value, list: Option<&Value>) -> Vec<Value> {
    list.and_then(Value::as_array)
        .map(|items| items.iter().map(|p| deref(doc, p).clone()).collect())
        .unwrap_or_default()
}

fn param_key(p: &Value) -> (String, String) {
    let s = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    (s("in"), s("name"))
}

/// The example value of a parameter, as text.
fn param_example(doc: &Value, p: &Value) -> Option<String> {
    let value = p
        .get("example")
        .or_else(|| p.pointer("/schema/example"))
        .or_else(|| p.pointer("/schema/default"))
        .or_else(|| p.get("default"))
        .or_else(|| p.pointer("/schema/enum/0"))
        .or_else(|| p.pointer("/enum/0"))
        .cloned()
        .or_else(|| {
            p.get("schema")
                .map(|s| example(doc, s, 0))
                .filter(|v| !v.is_null() && !v.is_object() && !v.is_array())
        })?;
    Some(match value {
        Value::String(s) => s,
        other => other.to_string(),
    })
}

#[allow(clippy::too_many_arguments)]
fn operation(
    doc: &Value,
    path: &str,
    method: HttpMethod,
    op: &Map<String, Value>,
    shared: &[Value],
    seq: u32,
    swagger2: bool,
    out: &mut OpenApiImport,
) -> BruRequest {
    let mut request = BruRequest {
        method,
        ..BruRequest::default()
    };
    request.meta.seq = seq;
    request.meta.name = op
        .get("summary")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| op.get("operationId").and_then(Value::as_str))
        .map_or_else(
            || format!("{} {path}", method.as_http_verb()),
            |s| s.trim().to_string(),
        );

    // Path-level parameters, replaced by the operation's own of the same name and place.
    let own = params_of(doc, op.get("parameters"));
    let mut params: Vec<Value> = shared
        .iter()
        .filter(|s| !own.iter().any(|o| param_key(o) == param_key(s)))
        .cloned()
        .collect();
    params.extend(own);

    // `{id}` becomes `{{id}}`, so the environment or the caller fills it in.
    request.url = format!(
        "{{{{baseUrl}}}}{}",
        path.replace('{', "{{").replace('}', "}}")
    );
    let mut form = Vec::new();
    for p in &params {
        let (place, name) = param_key(p);
        if name.is_empty() {
            continue;
        }
        let required = p.get("required").and_then(Value::as_bool).unwrap_or(false);
        let value = param_example(doc, p).unwrap_or_default();
        match place.as_str() {
            "query" => request
                .query_params
                .push(KeyValue::new(&name, &value, required)),
            "header" => {
                let skip = ["accept", "content-type", "authorization"];
                if !skip.contains(&name.to_ascii_lowercase().as_str()) {
                    request.headers.push(KeyValue::new(&name, &value, required));
                }
            }
            "body" if swagger2 => {
                if let Some(schema) = p.get("schema") {
                    request.body = json_body(&example(doc, schema, 0));
                }
            }
            "formData" if swagger2 => form.push(KeyValue::new(&name, &value, true)),
            _ => {}
        }
    }
    if !form.is_empty() {
        let multipart = op
            .get("consumes")
            .and_then(Value::as_array)
            .is_some_and(|c| c.iter().any(|v| v.as_str() == Some("multipart/form-data")));
        request.body = if multipart {
            RequestBody::MultipartForm(form)
        } else {
            RequestBody::FormUrlEncoded(form)
        };
    }
    if !swagger2 && let Some(body) = op.get("requestBody") {
        request.body = request_body(doc, deref(doc, body));
    }
    request.auth = auth(doc, op, swagger2, out);
    if let Some(code) = op
        .get("responses")
        .and_then(Value::as_object)
        .and_then(|r| r.keys().find(|k| k.starts_with('2') && k.len() == 3))
    {
        request
            .assertions
            .push(KeyValue::new("res.status", format!("eq {code}"), true));
    }
    let docs = [op.get("summary"), op.get("description")]
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    if !docs.is_empty() {
        request.docs = Some(docs);
    }
    request
}

fn json_body(value: &Value) -> RequestBody {
    RequestBody::Json(serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string()))
}

/// The body of an OpenAPI 3 `requestBody`: JSON first, then forms, then text.
fn request_body(doc: &Value, body: &Value) -> RequestBody {
    let Some(content) = body.get("content").and_then(Value::as_object) else {
        return RequestBody::None;
    };
    let pick = |want: &dyn Fn(&str) -> bool| content.iter().find(|(k, _)| want(k));
    let media_example = |media: &Value| {
        media
            .get("example")
            .cloned()
            .or_else(|| {
                media
                    .get("examples")
                    .and_then(Value::as_object)
                    .and_then(|e| e.values().next())
                    .map(|e| deref(doc, e))
                    .and_then(|e| e.get("value").cloned())
            })
            .or_else(|| media.get("schema").map(|s| example(doc, s, 0)))
            .unwrap_or(Value::Null)
    };
    if let Some((_, media)) = pick(&|k| k.contains("json")) {
        return json_body(&media_example(media));
    }
    for (kind, multipart) in [
        ("application/x-www-form-urlencoded", false),
        ("multipart/form-data", true),
    ] {
        if let Some((_, media)) = pick(&|k| k == kind) {
            let fields: Vec<KeyValue> = match media_example(media) {
                Value::Object(map) => map
                    .iter()
                    .map(|(k, v)| {
                        let text = match v {
                            Value::String(s) => s.clone(),
                            other => other.to_string(),
                        };
                        KeyValue::new(k, &text, true)
                    })
                    .collect(),
                _ => Vec::new(),
            };
            return if multipart {
                RequestBody::MultipartForm(fields)
            } else {
                RequestBody::FormUrlEncoded(fields)
            };
        }
    }
    if let Some((kind, media)) = pick(&|k| k.contains("xml") || k.starts_with("text/")) {
        let text = match media_example(media) {
            Value::String(s) => s,
            Value::Null => String::new(),
            other => other.to_string(),
        };
        return if kind.contains("xml") {
            RequestBody::Xml(text)
        } else {
            RequestBody::Text(text)
        };
    }
    RequestBody::None
}

/// Adds `key` to the environment variables once, as a secret when `secret`.
fn need_var(out: &mut OpenApiImport, key: &str, secret: bool) {
    if !out.env_vars.iter().any(|kv| kv.key == key) && !out.secret_keys.iter().any(|k| k == key) {
        if secret {
            out.secret_keys.push(key.to_string());
        } else {
            out.env_vars.push(KeyValue::new(key, "", true));
        }
    }
}

/// The request's auth from the first security requirement (the operation's, else the
/// document's): bearer, basic, API key, or a bearer access token for OAuth 2 / OpenID Connect.
fn auth(
    doc: &Value,
    op: &Map<String, Value>,
    swagger2: bool,
    out: &mut OpenApiImport,
) -> AuthConfig {
    let requirements = op.get("security").or_else(|| doc.get("security"));
    let Some(name) = requirements
        .and_then(Value::as_array)
        .and_then(|r| r.first())
        .and_then(Value::as_object)
        .and_then(|r| r.keys().next())
    else {
        return AuthConfig::None;
    };
    let pointer = if swagger2 {
        format!("/securityDefinitions/{name}")
    } else {
        format!("/components/securitySchemes/{name}")
    };
    let Some(scheme) = doc.pointer(&pointer).map(|s| deref(doc, s)) else {
        return AuthConfig::None;
    };
    let field = |k: &str| scheme.get(k).and_then(Value::as_str).unwrap_or("");
    match (field("type"), field("scheme").to_ascii_lowercase().as_str()) {
        ("http", "basic") | ("basic", _) => {
            need_var(out, "username", false);
            need_var(out, "password", true);
            AuthConfig::Basic {
                username: String::from("{{username}}"),
                password: String::from("{{password}}"),
            }
        }
        ("http", _) => {
            need_var(out, "bearerToken", true);
            AuthConfig::Bearer {
                token: String::from("{{bearerToken}}"),
            }
        }
        ("apiKey", _) => {
            need_var(out, "apiKey", true);
            AuthConfig::ApiKey {
                key: field("name").to_string(),
                value: String::from("{{apiKey}}"),
                placement: if field("in") == "query" {
                    String::from("queryparams")
                } else {
                    String::from("header")
                },
            }
        }
        ("oauth2" | "openIdConnect", _) => {
            need_var(out, "accessToken", true);
            AuthConfig::Bearer {
                token: String::from("{{accessToken}}"),
            }
        }
        _ => AuthConfig::None,
    }
}

/// An example value for `schema`: its `example`, `default` or first `enum` value, else one
/// built from its type and properties.
#[must_use]
pub fn example(doc: &Value, schema: &Value, depth: usize) -> Value {
    if depth > MAX_DEPTH {
        return Value::Null;
    }
    let schema = deref(doc, schema);
    if let Some(v) = schema
        .get("example")
        .or_else(|| schema.get("default"))
        .or_else(|| schema.pointer("/enum/0"))
    {
        return v.clone();
    }
    if let Some(all) = schema.get("allOf").and_then(Value::as_array) {
        let mut merged = Map::new();
        for part in all {
            if let Value::Object(map) = example(doc, part, depth + 1) {
                merged.extend(map);
            }
        }
        return Value::Object(merged);
    }
    if let Some(first) = ["oneOf", "anyOf"].iter().find_map(|k| {
        schema
            .get(*k)
            .and_then(Value::as_array)
            .and_then(|a| a.first())
    }) {
        return example(doc, first, depth + 1);
    }
    let kind = match schema.get("type") {
        Some(Value::String(s)) => s.as_str(),
        // OpenAPI 3.1 allows a list of types, such as ["string", "null"].
        Some(Value::Array(types)) => types
            .iter()
            .filter_map(Value::as_str)
            .find(|t| *t != "null")
            .unwrap_or("null"),
        _ if schema.get("properties").is_some() => "object",
        _ => "",
    };
    match kind {
        "object" => {
            let mut map = Map::new();
            if let Some(props) = schema.get("properties").and_then(Value::as_object) {
                for (name, prop) in props {
                    if prop.get("readOnly").and_then(Value::as_bool) == Some(true) {
                        continue;
                    }
                    map.insert(name.clone(), example(doc, prop, depth + 1));
                }
            }
            Value::Object(map)
        }
        "array" => schema.get("items").map_or_else(
            || Value::Array(Vec::new()),
            |items| Value::Array(vec![example(doc, items, depth + 1)]),
        ),
        "string" => Value::from(
            match schema.get("format").and_then(Value::as_str).unwrap_or("") {
                "date-time" => "2024-01-01T00:00:00Z",
                "date" => "2024-01-01",
                "email" => "user@example.com",
                "uuid" => "00000000-0000-0000-0000-000000000000",
                "uri" | "url" => "https://example.com",
                _ => "string",
            },
        ),
        "integer" | "number" => Value::from(0),
        "boolean" => Value::from(false),
        _ => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn petstore() -> Value {
        json!({
            "openapi": "3.0.3",
            "info": {"title": "Pets"},
            "servers": [{"url": "https://{env}.pets.dev/v1/", "variables": {"env": {"default": "api"}}}],
            "security": [{"bearer": []}],
            "components": {
                "securitySchemes": {
                    "bearer": {"type": "http", "scheme": "bearer"},
                    "key": {"type": "apiKey", "in": "query", "name": "api_key"}
                },
                "schemas": {
                    "Pet": {"type": "object", "required": ["name"], "properties": {
                        "id": {"type": "integer", "readOnly": true},
                        "name": {"type": "string", "example": "Rex"},
                        "tags": {"type": "array", "items": {"type": "string"}},
                        "born": {"type": "string", "format": "date"}
                    }}
                }
            },
            "paths": {
                "/pets/{petId}": {
                    "parameters": [{"name": "petId", "in": "path", "required": true, "schema": {"type": "integer"}}],
                    "get": {"operationId": "getPet", "summary": "Get a pet", "tags": ["pets"],
                        "parameters": [{"name": "fields", "in": "query", "schema": {"type": "string", "default": "all"}}],
                        "responses": {"200": {"description": "ok"}}},
                    "delete": {"operationId": "deletePet", "tags": ["pets"], "security": [{"key": []}],
                        "responses": {"204": {"description": "gone"}}}
                },
                "/pets": {
                    "post": {"summary": "Add a pet", "tags": ["pets"],
                        "requestBody": {"content": {"application/json": {"schema": {"$ref": "#/components/schemas/Pet"}}}},
                        "responses": {"201": {"description": "made"}}}
                },
                "/health": {"get": {"security": [], "responses": {"default": {"description": "x"}}}}
            }
        })
    }

    #[test]
    fn imports_operations_params_bodies_and_auth() -> Result<(), String> {
        let out = import_openapi(&petstore())?;
        assert_eq!(out.title, "Pets");
        assert_eq!(out.env_vars[0].value, "https://api.pets.dev/v1");
        assert_eq!(out.secret_keys, vec!["bearerToken", "apiKey"]);
        assert_eq!(out.requests.len(), 4);

        let get = out
            .requests
            .iter()
            .find(|r| r.file_stem == "getPet")
            .ok_or("no getPet")?;
        assert_eq!(get.folder, "pets");
        assert_eq!(get.request.url, "{{baseUrl}}/pets/{{petId}}");
        assert_eq!(get.request.query_params[0].key, "fields");
        assert_eq!(get.request.query_params[0].value, "all");
        assert!(!get.request.query_params[0].enabled);
        assert_eq!(
            get.request.auth,
            AuthConfig::Bearer {
                token: String::from("{{bearerToken}}")
            }
        );
        assert_eq!(get.request.assertions[0].value, "eq 200");

        let delete = out
            .requests
            .iter()
            .find(|r| r.file_stem == "deletePet")
            .ok_or("no deletePet")?;
        assert!(
            matches!(&delete.request.auth, AuthConfig::ApiKey { placement, .. } if placement == "queryparams")
        );

        let post = out
            .requests
            .iter()
            .find(|r| r.request.method == HttpMethod::Post)
            .ok_or("no post")?;
        let RequestBody::Json(body) = &post.request.body else {
            return Err(String::from("post body is not JSON"));
        };
        let body: Value = serde_json::from_str(body).map_err(|e| e.to_string())?;
        assert_eq!(
            body,
            json!({"name": "Rex", "tags": ["string"], "born": "2024-01-01"})
        );

        let health = out
            .requests
            .iter()
            .find(|r| r.request.url.ends_with("/health"))
            .ok_or("no health")?;
        assert_eq!(health.folder, "");
        assert_eq!(health.request.auth, AuthConfig::None);
        assert!(health.request.assertions.is_empty());
        Ok(())
    }

    #[test]
    fn reads_swagger_2() -> Result<(), String> {
        let doc = json!({
            "swagger": "2.0", "host": "api.x.io", "basePath": "/v2", "schemes": ["https"],
            "paths": {"/items": {"post": {"operationId": "add",
                "parameters": [{"in": "body", "name": "b", "schema": {"type": "object",
                    "properties": {"n": {"type": "integer"}}}}]}}}
        });
        let out = import_openapi(&doc)?;
        assert_eq!(out.env_vars[0].value, "https://api.x.io/v2");
        assert_eq!(
            out.requests[0].request.body,
            RequestBody::Json(String::from("{\n  \"n\": 0\n}"))
        );
        Ok(())
    }

    #[test]
    fn refuses_other_documents() {
        assert!(import_openapi(&json!({"name": "x"})).is_err());
    }
}
