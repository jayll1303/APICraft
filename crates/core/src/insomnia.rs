//! Insomnia exports (v5 YAML, and the JSON of v3 and v4) to `.bru`.
//!
//! Written from Insomnia's published file schema (`insomnia.schema.5.1.json`) and import/export
//! documentation. An export is first put into the shape of a Postman collection, whose converter
//! then does the rest, so secrets, names and the report work the same for both.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use crate::postman::{Parts, convert, list, str_of, text_of};
use crate::{CollectionImport, Unsupported};

/// The name an environment gets when the export has none.
const UNNAMED: &str = "insomnia";
/// Where an environment keeps its encrypted vault.
const VAULT_DATA: &str = "__insomnia_vault";

/// Whether `doc` is an Insomnia export.
///
/// # Errors
/// Fails for the Insomnia files that hold no requests or environments.
pub fn insomnia_file(doc: &Value) -> Result<bool, String> {
    if str_of(doc, "_type") == "export" && doc.get("resources").is_some_and(Value::is_array) {
        return match doc.get("__export_format").and_then(Value::as_u64) {
            Some(3 | 4) => Ok(true),
            _ => Err(String::from(
                "this Insomnia export is too old; export it again with a current Insomnia",
            )),
        };
    }
    let kind = str_of(doc, "type");
    let Some((what, version)) = kind
        .split_once(".insomnia.rest/")
        .or_else(|| kind.split_once(".insomnia/"))
    else {
        return Ok(false);
    };
    match what {
        "collection" | "spec" | "environment" if version.starts_with("5.") => Ok(true),
        _ => Err(format!("'{kind}' files of Insomnia cannot be imported")),
    }
}

/// Where a v5 node is among its siblings.
fn sort_key(node: &Value) -> f64 {
    node.pointer("/meta/sortKey")
        .and_then(Value::as_f64)
        .unwrap_or_default()
}

/// The resources of a v4 export as the tree a v5 file has.
fn as_v5(doc: &Value) -> Result<Value, String> {
    let resources: Vec<&Value> = list(doc.get("resources")).collect();
    let of_type = |kind: &str| -> Vec<&Value> {
        resources
            .iter()
            .filter(|r| str_of(r, "_type") == kind)
            .copied()
            .collect()
    };
    let workspaces = of_type("workspace");
    if workspaces.len() > 1 {
        return Err(String::from(
            "the export holds several collections; export and import them one at a time",
        ));
    }
    let workspace = workspaces.first().copied().unwrap_or(&Value::Null);

    let groups = of_type("request_group");
    let group_ids: BTreeSet<&str> = groups.iter().map(|g| str_of(g, "_id")).collect();
    let mut inside: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
    for item in &resources {
        if !matches!(
            str_of(item, "_type"),
            "request"
                | "request_group"
                | "grpc_request"
                | "websocket_request"
                | "socket_io_request"
        ) {
            continue;
        }
        let parent = str_of(item, "parentId");
        // Whatever is in no folder is at the top; the workspace itself can be left out.
        let parent = if group_ids.contains(parent) {
            parent
        } else {
            ""
        };
        inside.entry(parent).or_default().push(item);
    }

    fn node(item: &Value, inside: &BTreeMap<&str, Vec<&Value>>, depth: usize) -> Value {
        let mut out = item.clone();
        out["meta"] = json!({
            "id": item.get("_id"),
            "sortKey": item.get("metaSortKey"),
            "description": item.get("description"),
        });
        out["scripts"] = json!({
            "preRequest": item.get("preRequestScript"),
            "afterResponse": item.get("afterResponseScript"),
        });
        out["settings"] = json!({
            "followRedirects": item.get("settingFollowRedirects"),
            "encodeUrl": item.get("settingEncodeUrl"),
            "cookies": {"send": item.get("settingSendCookies")},
        });
        match str_of(item, "_type") {
            "request_group" => out["children"] = nodes(str_of(item, "_id"), inside, depth + 1),
            "request" => {}
            // What is not HTTP has no method in v5.
            _ => {
                if let Some(map) = out.as_object_mut() {
                    map.remove("method");
                }
            }
        }
        out
    }

    fn nodes(parent: &str, inside: &BTreeMap<&str, Vec<&Value>>, depth: usize) -> Value {
        // A folder that is its own ancestor would never end.
        if depth > 64 {
            return json!([]);
        }
        inside
            .get(parent)
            .into_iter()
            .flatten()
            .map(|item| node(item, inside, depth))
            .collect()
    }

    let environments = of_type("environment");
    let is_environment = |id: &str| environments.iter().any(|e| str_of(e, "_id") == id);
    let mut base = environments
        .iter()
        .find(|e| !is_environment(str_of(e, "parentId")))
        .map_or(Value::Null, |e| (*e).clone());
    if base.is_object() {
        base["subEnvironments"] = environments
            .iter()
            .filter(|e| is_environment(str_of(e, "parentId")))
            .map(|e| {
                let mut sub = (*e).clone();
                sub["meta"] = json!({"sortKey": e.get("metaSortKey")});
                sub
            })
            .collect();
    }
    Ok(json!({
        "type": "collection.insomnia.rest/5.0",
        "name": workspace.get("name"),
        "meta": {"description": workspace.get("description")},
        "collection": nodes("", &inside, 0),
        "environments": base,
        "cookieJar": of_type("cookie_jar").first(),
        "certificates": of_type("ca_certificate"),
        "testSuites": of_type("unit_test_suite"),
        "spec": of_type("api_spec").first(),
    }))
}

/// `text` with Insomnia's templates as `{{name}}`. A tag or a filter becomes `{{$tag}}`, which
/// is reported like Postman's own variables.
fn template(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    loop {
        // Both kinds in one search: one that is missing is not looked for again and again.
        let mut braces = rest.match_indices('{').map(|(at, _)| at);
        let found = braces.find_map(|at| match rest.as_bytes().get(at + 1) {
            Some(b'{') => Some((at, "}}")),
            Some(b'%') => Some((at, "%}")),
            _ => None,
        });
        let Some((start, close)) = found else {
            break;
        };
        let Some(len) = rest[start..].find(close) else {
            break;
        };
        let inner = rest[start + 2..start + len].trim_matches(['-', ' ', '\n', '\t']);
        out.push_str(&rest[..start]);
        if close == "%}" {
            let name: String = inner
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            out.push_str(&format!("{{{{${name}}}}}"));
        } else {
            out.push_str(&format!("{{{{{}}}}}", variable_path(inner)));
        }
        rest = &rest[start + len + 2..];
    }
    out.push_str(rest);
    out
}

/// `_.a['b-c'][0]` as `a.b-c.0`, the name the value has after [`flatten`].
fn variable_path(expression: &str) -> String {
    let path = expression.strip_prefix("_.").unwrap_or(expression);
    let path = match path.strip_prefix('_') {
        Some(rest) if rest.starts_with('[') => rest,
        _ => path,
    };
    let mut out = String::new();
    for c in path.chars() {
        match c {
            '[' if !out.is_empty() => out.push('.'),
            '[' | ']' | '\'' | '"' => {}
            c if c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '$') => out.push(c),
            // A filter, a calculation or a function call.
            _ => return String::from("$filter"),
        }
    }
    if out.is_empty() {
        String::from("$filter")
    } else {
        out
    }
}

/// The text of `value`, templates converted.
fn text(value: Option<&Value>) -> String {
    template(&text_of(value))
}

/// Nested values by their path: `{"a": {"b": 1}}` has `a.b`.
fn flatten(prefix: &str, value: &Value, out: &mut Vec<(String, String)>) {
    let at = |key: &str| {
        if prefix.is_empty() {
            key.to_string()
        } else {
            format!("{prefix}.{key}")
        }
    };
    match value {
        Value::Object(map) => map.iter().for_each(|(k, v)| flatten(&at(k), v, out)),
        Value::Array(items) => {
            for (i, v) in items.iter().enumerate() {
                flatten(&at(&i.to_string()), v, out);
            }
        }
        other => out.push((prefix.to_string(), text(Some(other)))),
    }
}

/// The variables of an environment or folder, as Postman lists them. `data` holds the values.
fn variables(holder: &Value, data: &str) -> Vec<Value> {
    let pairs = || list(holder.get("kvPairData"));
    let mut secret: Vec<String> = list(holder.get("confidentialKeys"))
        .map(|k| text_of(Some(k)))
        .collect();
    secret.extend(
        pairs()
            .filter(|p| p.get("isConfidential").and_then(Value::as_bool) == Some(true))
            .map(|p| str_of(p, "name").to_string()),
    );
    let mut values = Vec::new();
    if let Some(data) = holder.get(data) {
        flatten("", data, &mut values);
    }
    values.retain(|(key, _)| !key.starts_with(VAULT_DATA));
    // The table form lists what is switched off as well, which `data` leaves out.
    for pair in pairs() {
        let name = str_of(pair, "name");
        if str_of(pair, "type") == "secret" {
            // Read as `vault.name`. The value is encrypted with a key only Insomnia has.
            let name = format!("vault.{name}");
            secret.push(name.clone());
            values.push((name, String::new()));
            continue;
        }
        let off = pair.get("enabled").and_then(Value::as_bool) == Some(false);
        let known = values
            .iter()
            .any(|(k, _)| k == name || k.starts_with(&format!("{name}.")));
        if !off && !known {
            values.push((name.to_string(), text(pair.get("value"))));
        }
    }
    values
        .into_iter()
        .map(|(key, value)| {
            let hidden = secret
                .iter()
                .any(|s| *s == key || key.starts_with(&format!("{s}.")));
            json!({
                "key": key,
                "value": value,
                "type": if hidden { "secret" } else { "default" },
            })
        })
        .collect()
}

/// Names and values (headers, parameters, form fields).
fn pairs(items: Option<&Value>, value_of: impl Fn(&Value) -> String) -> Vec<Value> {
    list(items)
        .map(|item| {
            json!({
                "key": text(item.get("name")),
                "value": value_of(item),
                "disabled": item.get("disabled"),
            })
        })
        .collect()
}

/// `outer`'s headers with those of `item` added, which win.
fn headers(outer: &[Value], item: &Value) -> Vec<Value> {
    let own = pairs(item.get("headers"), |h| text(h.get("value")));
    let mut out: Vec<Value> = outer
        .iter()
        .filter(|h| {
            !own.iter().any(|o| {
                o["disabled"] != true && str_of(o, "key").eq_ignore_ascii_case(str_of(h, "key"))
            })
        })
        .cloned()
        .collect();
    out.extend(own);
    out
}

/// OAuth 2 settings by Postman's names.
fn oauth2(auth: &Value) -> Value {
    let get = |key: &str| text(auth.get(key));
    let is_on = |key: &str| get(key) == "true";
    let or = |value: String, default: &str| {
        if value.is_empty() {
            String::from(default)
        } else {
            value
        }
    };
    let grant = match get("grantType").as_str() {
        "authorization_code" if is_on("usePkce") => String::from("authorization_code_with_pkce"),
        other => other.to_string(),
    };
    let extra = |place: &str| -> Vec<Value> {
        ["audience", "resource"]
            .into_iter()
            .filter(|key| !get(key).is_empty())
            .map(|key| json!({"key": key, "value": get(key), "send_as": place}))
            .collect()
    };
    let prefix = match or(get("tokenPrefix"), "Bearer").as_str() {
        "NO_PREFIX" => String::new(),
        other => other.to_string(),
    };
    json!({
        "accessToken": get("accessToken"),
        "grant_type": grant,
        "authUrl": get("authorizationUrl"),
        "accessTokenUrl": get("accessTokenUrl"),
        "clientId": get("clientId"),
        "clientSecret": get("clientSecret"),
        "client_authentication": if is_on("credentialsInBody") { "body" } else { "header" },
        "challengeAlgorithm": or(get("pkceMethod"), "S256"),
        "redirect_uri": get("redirectUrl"),
        "scope": get("scope"),
        "state": get("state"),
        "headerPrefix": prefix,
        "authRequestParams": extra("request_url"),
        "tokenRequestParams": extra("request_body"),
    })
}

/// The auth of a request or folder; nothing when it takes that of the folder around it.
fn auth(item: &Value) -> Option<Value> {
    let auth = item.get("authentication")?;
    let kind = str_of(auth, "type");
    if kind.is_empty() {
        return None;
    }
    if kind == "none" || auth.get("disabled").and_then(Value::as_bool) == Some(true) {
        return Some(json!({"type": "noauth"}));
    }
    let get = |key: &str| text(auth.get(key));
    let api_key = |key: String, value: String, place: &str| json!({"type": "apikey", "apikey": {"key": key, "value": value, "in": place}});
    let prefix = get("prefix");
    Some(match kind {
        "bearer" if !prefix.is_empty() && !prefix.eq_ignore_ascii_case("bearer") => api_key(
            String::from("Authorization"),
            format!("{prefix} {}", get("token")),
            "header",
        ),
        "apikey" => match str_of(auth, "addTo") {
            "queryParams" => api_key(get("key"), get("value"), "query"),
            "cookie" => api_key(
                String::from("Cookie"),
                format!("{}={}", get("key"), get("value")),
                "header",
            ),
            _ => api_key(get("key"), get("value"), "header"),
        },
        "basic" => {
            json!({"type": kind, kind: {"username": get("username"), "password": get("password")}})
        }
        "bearer" => json!({"type": kind, kind: {"token": get("token")}}),
        "oauth2" => json!({"type": kind, kind: oauth2(auth)}),
        other => json!({"type": other}),
    })
}

fn body(item: &Value, headers: &mut Vec<Value>) -> Value {
    let Some(body) = item.get("body").filter(|b| b.is_object()) else {
        return Value::Null;
    };
    let kind = str_of(body, "mimeType");
    let raw = text(body.get("text"));
    let fields = || {
        list(body.get("params"))
            .map(|p| {
                let file = str_of(p, "type") == "file";
                json!({
                    "key": text(p.get("name")),
                    "value": text(p.get("value")),
                    "type": if file { "file" } else { "text" },
                    "src": text(p.get("fileName")),
                    "disabled": p.get("disabled"),
                })
            })
            .collect::<Vec<_>>()
    };
    match kind {
        "application/x-www-form-urlencoded" if body.get("params").is_some() => {
            json!({"mode": "urlencoded", "urlencoded": fields()})
        }
        "multipart/form-data" => {
            // The export has the header without the boundary, which is made when sending.
            headers.retain(|h| !str_of(h, "key").eq_ignore_ascii_case("content-type"));
            json!({"mode": "formdata", "formdata": fields()})
        }
        "application/graphql" => match serde_json::from_str::<Value>(&raw) {
            Ok(graphql) => json!({"mode": "graphql", "graphql": graphql}),
            // A variable outside quotes: send the JSON as it is written.
            Err(_) => json!({"mode": "raw", "raw": raw, "options": {"raw": {"language": "json"}}}),
        },
        _ if !str_of(body, "fileName").is_empty() => json!({"mode": "file"}),
        _ => {
            let typed = headers
                .iter()
                .any(|h| str_of(h, "key").eq_ignore_ascii_case("content-type"));
            if !typed && !kind.is_empty() && !raw.trim().is_empty() {
                headers.push(json!({"key": "Content-Type", "value": kind}));
            }
            json!({"mode": "raw", "raw": raw})
        }
    }
}

fn events(item: &Value) -> Value {
    let script = |key: &str, listen: &str| json!({"listen": listen, "script": {"exec": item.pointer(&format!("/scripts/{key}"))}});
    json!([
        script("preRequest", "prerequest"),
        script("afterResponse", "test")
    ])
}

/// The settings that make a request behave other than usual.
fn settings(item: &Value) -> Value {
    let off = |path: &str| match item.pointer(path) {
        Some(Value::Bool(on)) => !on,
        Some(Value::String(choice)) => choice == "off",
        _ => false,
    };
    [
        ("/settings/followRedirects", "redirects are not followed"),
        ("/settings/cookies/send", "cookies are not sent"),
        ("/settings/encodeUrl", "the URL is not encoded"),
    ]
    .into_iter()
    .filter(|(path, _)| off(path))
    .map(|(_, what)| (String::from(what), Value::Bool(true)))
    .collect::<Map<String, Value>>()
    .into()
}

/// Requests that are not plain HTTP requests, by what marks them in the file.
fn other_kind(item: &Value) -> &'static str {
    let id = item.pointer("/meta/id").and_then(Value::as_str);
    let id = id.unwrap_or_default();
    if id.starts_with("ws-req") || str_of(item, "_type") == "websocket_request" {
        "a WebSocket request; not imported"
    } else if id.starts_with("socketio-req") || str_of(item, "_type") == "socket_io_request" {
        "a Socket.IO request; not imported"
    } else {
        "a gRPC request; not imported"
    }
}

/// The folders and requests in `nodes` as Postman items.
fn items(
    nodes: Option<&Value>,
    outer: &[Value],
    location: &str,
    left_out: &mut Vec<Unsupported>,
) -> Vec<Value> {
    let mut nodes: Vec<&Value> = list(nodes).collect();
    nodes.sort_by(|a, b| sort_key(a).total_cmp(&sort_key(b)));
    let mut out = Vec::new();
    for item in nodes {
        let name = str_of(item, "name");
        let path = if location.is_empty() {
            name.to_string()
        } else {
            format!("{location} / {name}")
        };
        let mut headers = headers(outer, item);
        let mut converted = json!({
            "name": name,
            "description": item.pointer("/meta/description"),
            "event": events(item),
        });
        if item.get("children").is_some() {
            converted["variable"] = Value::Array(variables(item, "environment"));
            converted["item"] =
                Value::Array(items(item.get("children"), &headers, &path, left_out));
            if let Some(auth) = auth(item) {
                converted["auth"] = auth;
            }
        } else if item.get("method").is_some() {
            let query = pairs(item.get("parameters"), |p| {
                // A plus sign is itself here, while Postman sends it as a space.
                text(p.get("value")).replace('+', "%2B")
            });
            let url = text(item.get("url"));
            let mut query_in_url: Vec<Value> = url
                .split_once('?')
                .map(|(_, q)| q.split('&'))
                .into_iter()
                .flatten()
                .filter(|pair| !pair.is_empty())
                .map(|pair| {
                    let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
                    json!({"key": key, "value": value})
                })
                .collect();
            query_in_url.extend(query);
            let body = body(item, &mut headers);
            converted["request"] = json!({
                "method": item.get("method"),
                "url": {
                    "raw": url,
                    "query": query_in_url,
                    "variable": pairs(item.get("pathParameters"), |p| text(p.get("value"))),
                },
                "header": headers,
                "body": body,
            });
            if let Some(auth) = auth(item) {
                converted["request"]["auth"] = auth;
            }
            converted["protocolProfileBehavior"] = settings(item);
            converted["response"] = item.get("examples").cloned().unwrap_or_default();
        } else {
            left_out.push(Unsupported {
                location: path,
                kind: "method",
                detail: String::from(other_kind(item)),
            });
            continue;
        }
        out.push(converted);
    }
    out
}

/// An environment as Postman exports it: its own variables, then those of the base environment
/// it does not set.
fn environment(own: &Value, base: Option<&Value>) -> Value {
    let mut values = variables(own, "data");
    for variable in base.map(|b| variables(b, "data")).unwrap_or_default() {
        if !values.iter().any(|v| v["key"] == variable["key"]) {
            values.push(variable);
        }
    }
    let name = match str_of(own, "name").trim() {
        "" => UNNAMED,
        name => name,
    };
    json!({"name": name, "values": values})
}

fn sub_environments(doc: &Value) -> Vec<&Value> {
    let mut subs: Vec<&Value> = list(doc.pointer("/environments/subEnvironments")).collect();
    subs.sort_by(|a, b| sort_key(a).total_cmp(&sort_key(b)));
    subs
}

/// What is around the requests and has no `.bru` equivalent.
fn surroundings(doc: &Value, title: &str, out: &mut Vec<Unsupported>) {
    let count = |path: &str| list(doc.pointer(path)).count();
    let tests: usize = list(doc.get("testSuites"))
        .map(|s| list(s.get("tests")).count().max(1))
        .sum();
    let described = ["contents", "file"].iter().any(|key| {
        doc.pointer(&format!("/spec/{key}"))
            .is_some_and(|v| !text_of(Some(v)).is_empty())
    });
    for (number, kind, what) in [
        (count("/cookieJar/cookies"), "setting", "stored cookies"),
        (count("/certificates"), "setting", "certificates"),
        (tests, "script", "tests in test suites"),
        (
            usize::from(described),
            "setting",
            "API description; import it as an OpenAPI file",
        ),
    ] {
        if number > 0 {
            out.push(Unsupported {
                location: title.to_string(),
                kind,
                detail: format!("{number} {what}"),
            });
        }
    }
}

/// Converts an Insomnia collection, with the global environments exported beside it, or
/// environments alone. `existing` is as for [`crate::import_postman`].
///
/// # Errors
/// Fails when a document is not what [`insomnia_file`] accepts, or there is more than one
/// collection.
pub fn import_insomnia(
    docs: &[&Value],
    existing: &BTreeMap<String, Option<String>>,
) -> Result<CollectionImport, String> {
    let mut parts = Parts {
        own_variable: "Insomnia's template tag or filter",
        ..Parts::default()
    };
    for doc in docs {
        if !insomnia_file(doc)? {
            return Err(String::from("not an Insomnia export"));
        }
        let doc = &if doc.get("resources").is_some() {
            as_v5(doc)?
        } else {
            (*doc).clone()
        };
        let base = doc.get("environments").filter(|e| e.is_object());
        let subs = sub_environments(doc);
        if str_of(doc, "type").starts_with("environment.") {
            match base {
                Some(base) if subs.is_empty() => {
                    let mut base = base.clone();
                    base["name"] = doc.get("name").cloned().unwrap_or_default();
                    parts.environments.push(environment(&base, None));
                }
                _ => parts
                    .environments
                    .extend(subs.iter().map(|sub| environment(sub, base))),
            }
            continue;
        }
        if parts.collection.is_some() {
            return Err(String::from("import one Insomnia collection at a time"));
        }
        parts
            .environments
            .extend(subs.iter().map(|sub| environment(sub, None)));
        let title = match str_of(doc, "name").trim() {
            "" => "Insomnia",
            name => name,
        };
        surroundings(doc, title, &mut parts.left_out);
        let mut collection = json!({
            "info": {"name": title, "description": doc.pointer("/meta/description")},
            "event": events(doc),
            // The base environment applies below every other.
            "variable": base.map(|b| variables(b, "data")),
            "item": items(
                doc.get("collection"),
                &headers(&[], doc),
                "",
                &mut parts.left_out,
            ),
        });
        if let Some(auth) = auth(doc) {
            collection["auth"] = auth;
        }
        parts.collection = Some(collection);
    }
    Ok(convert(parts, existing))
}

/// The names of the environments in the Insomnia exports `docs`, in the order
/// [`import_insomnia`] returns them.
#[must_use]
pub fn insomnia_environment_names(docs: &[&Value]) -> Vec<String> {
    // Names do not depend on what the target environments hold.
    import_insomnia(docs, &BTreeMap::new())
        .map(|import| import.environments.into_iter().map(|e| e.name))
        .into_iter()
        .flatten()
        .filter(|name| !name.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_become_variables() {
        for (from, to) in [
            ("{{ _.base_url }}/x", "{{base_url}}/x"),
            ("{{base_url}}", "{{base_url}}"),
            ("{{ _['a-b'].c[0] }}", "{{a-b.c.0}}"),
            ("{{ _.name | upper }}", "{{$filter}}"),
            ("a {% uuid 'v4' %} b {{ _.c }}", "a {{$uuid}} b {{c}}"),
            ("{{ open", "{{ open"),
        ] {
            assert_eq!(template(from), to);
        }
    }

    #[test]
    fn tells_insomnia_files_apart() {
        assert_eq!(insomnia_file(&json!({"openapi": "3.0"})), Ok(false));
        assert_eq!(
            insomnia_file(&json!({"type": "collection.insomnia.rest/5.0"})),
            Ok(true)
        );
        assert!(insomnia_file(&json!({"type": "mock.insomnia.rest/5.0"})).is_err());
        assert!(
            insomnia_file(&json!({"_type": "export", "__export_format": 2, "resources": []}))
                .is_err()
        );
    }
}
