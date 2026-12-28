use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum HttpMethod {
    Get,
    Post,
    Put,
    Delete,
    Patch,
    Head,
    Options,
}

impl HttpMethod {
    /// Every method, in the order an editor offers them.
    pub const ALL: &'static [Self] = &[
        Self::Get,
        Self::Post,
        Self::Put,
        Self::Patch,
        Self::Delete,
        Self::Head,
        Self::Options,
    ];

    #[must_use]
    pub fn as_bru_block(self) -> &'static str {
        match self {
            Self::Get => "get",
            Self::Post => "post",
            Self::Put => "put",
            Self::Delete => "delete",
            Self::Patch => "patch",
            Self::Head => "head",
            Self::Options => "options",
        }
    }

    #[must_use]
    pub fn as_http_verb(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Delete => "DELETE",
            Self::Patch => "PATCH",
            Self::Head => "HEAD",
            Self::Options => "OPTIONS",
        }
    }

    #[must_use]
    pub fn from_bru_block(name: &str) -> Option<Self> {
        match name {
            "get" => Some(Self::Get),
            "post" => Some(Self::Post),
            "put" => Some(Self::Put),
            "delete" => Some(Self::Delete),
            "patch" => Some(Self::Patch),
            "head" => Some(Self::Head),
            "options" => Some(Self::Options),
            _ => None,
        }
    }
}

impl fmt::Display for HttpMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_http_verb())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyValue {
    pub key: String,
    pub value: String,
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
}

fn enabled_by_default() -> bool {
    true
}

impl KeyValue {
    #[must_use]
    pub fn new(key: impl Into<String>, value: impl Into<String>, enabled: bool) -> Self {
        Self {
            key: key.into(),
            value: value.into(),
            enabled,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RequestMeta {
    pub name: String,
    pub request_type: String,
    pub seq: u32,
}

impl Default for RequestMeta {
    fn default() -> Self {
        Self {
            name: String::from("Untitled Request"),
            request_type: String::from("http"),
            seq: 1,
        }
    }
}

/// One message a WebSocket request sends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WsMessage {
    pub name: String,
    /// What the text is, for an editor: `json`, `text` or `xml`. It is sent as text either way.
    #[serde(rename = "type")]
    pub kind: String,
    /// Kept as another client wrote it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected: Option<bool>,
    pub content: String,
}

impl WsMessage {
    /// Every type of message, in the order an editor offers them.
    pub const KINDS: &'static [&'static str] = &["json", "text", "xml"];

    /// An empty message named `name`.
    #[must_use]
    pub fn named(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            kind: String::from("json"),
            selected: None,
            content: String::new(),
        }
    }
}

impl Default for WsMessage {
    fn default() -> Self {
        Self {
            kind: String::from("text"),
            ..Self::named("")
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "mode", content = "content", rename_all = "camelCase")]
pub enum RequestBody {
    #[default]
    None,
    Json(String),
    Text(String),
    Xml(String),
    Graphql {
        query: String,
        variables: String,
    },
    FormUrlEncoded(Vec<KeyValue>),
    /// `multipart/form-data`; a value written as `@file(path)` uploads that file.
    MultipartForm(Vec<KeyValue>),
    /// The messages of a WebSocket request, in the order they are sent.
    Ws(Vec<WsMessage>),
}

impl RequestBody {
    #[must_use]
    pub fn mode_name(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Json(_) => "json",
            Self::Text(_) => "text",
            Self::Xml(_) => "xml",
            Self::Graphql { .. } => "graphql",
            Self::FormUrlEncoded(_) => "formUrlEncoded",
            Self::MultipartForm(_) => "multipartForm",
            Self::Ws(_) => "ws",
        }
    }

    /// Every body mode of an HTTP request, in the order an editor offers them.
    pub const MODE_NAMES: &'static [&'static str] = &[
        "none",
        "json",
        "text",
        "xml",
        "graphql",
        "formUrlEncoded",
        "multipartForm",
    ];

    /// An empty body of the mode named `mode` (see [`RequestBody::mode_name`]).
    #[must_use]
    pub fn empty_of_mode(mode: &str) -> Option<Self> {
        match mode {
            "none" => Some(Self::None),
            "json" => Some(Self::Json(String::new())),
            "text" => Some(Self::Text(String::new())),
            "xml" => Some(Self::Xml(String::new())),
            "graphql" => Some(Self::Graphql {
                query: String::new(),
                variables: String::new(),
            }),
            "formUrlEncoded" => Some(Self::FormUrlEncoded(Vec::new())),
            "multipartForm" => Some(Self::MultipartForm(Vec::new())),
            "ws" => Some(Self::Ws(Vec::new())),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "lowercase")]
pub enum AuthConfig {
    #[default]
    None,
    Inherit,
    Bearer {
        token: String,
    },
    Basic {
        username: String,
        password: String,
    },
    ApiKey {
        key: String,
        value: String,
        placement: String,
    },
    OAuth2(Box<crate::OAuth2>),
}

impl AuthConfig {
    #[must_use]
    pub fn mode_name(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Inherit => "inherit",
            Self::Bearer { .. } => "bearer",
            Self::Basic { .. } => "basic",
            Self::ApiKey { .. } => "apikey",
            Self::OAuth2(_) => "oauth2",
        }
    }

    /// Every auth mode, in the order an editor offers them.
    pub const MODE_NAMES: &'static [&'static str] =
        &["none", "inherit", "bearer", "basic", "apikey", "oauth2"];

    /// An empty auth config of the mode named `mode` (see [`AuthConfig::mode_name`]).
    #[must_use]
    pub fn empty_of_mode(mode: &str) -> Option<Self> {
        match mode {
            "none" => Some(Self::None),
            "inherit" => Some(Self::Inherit),
            "bearer" => Some(Self::Bearer {
                token: String::new(),
            }),
            "basic" => Some(Self::Basic {
                username: String::new(),
                password: String::new(),
            }),
            "apikey" => Some(Self::ApiKey {
                key: String::new(),
                value: String::new(),
                placement: String::from("header"),
            }),
            "oauth2" => Some(Self::OAuth2(Box::default())),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BruRequest {
    pub meta: RequestMeta,
    pub method: HttpMethod,
    pub url: String,
    pub query_params: Vec<KeyValue>,
    pub path_params: Vec<KeyValue>,
    pub headers: Vec<KeyValue>,
    pub auth: AuthConfig,
    pub body: RequestBody,
    pub pre_request_vars: Vec<KeyValue>,
    pub post_response_vars: Vec<KeyValue>,
    pub assertions: Vec<KeyValue>,
    pub pre_request_script: Option<String>,
    pub post_response_script: Option<String>,
    pub tests_script: Option<String>,
    pub docs: Option<String>,
    /// The `settings` of a WebSocket request, unknown ones included.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ws_settings: Vec<KeyValue>,
}

impl BruRequest {
    /// Whether this opens a WebSocket instead of sending an HTTP request.
    #[must_use]
    pub fn is_websocket(&self) -> bool {
        matches!(self.body, RequestBody::Ws(_))
    }

    /// The method as lists show it: `GET`, or `WS` for a WebSocket.
    #[must_use]
    pub fn method_name(&self) -> &'static str {
        if self.is_websocket() {
            "WS"
        } else {
            self.method.as_http_verb()
        }
    }

    /// A WebSocket setting in milliseconds; `None` when it is missing, off or `0`.
    #[must_use]
    pub fn ws_millis(&self, name: &str) -> Option<std::time::Duration> {
        self.ws_settings
            .iter()
            .find(|kv| kv.enabled && kv.key == name)
            .and_then(|kv| kv.value.parse().ok())
            .filter(|ms| *ms > 0)
            .map(std::time::Duration::from_millis)
    }
}

impl Default for BruRequest {
    fn default() -> Self {
        Self {
            meta: RequestMeta::default(),
            method: HttpMethod::Get,
            url: String::new(),
            query_params: Vec::new(),
            path_params: Vec::new(),
            headers: Vec::new(),
            auth: AuthConfig::None,
            body: RequestBody::None,
            pre_request_vars: Vec::new(),
            post_response_vars: Vec::new(),
            assertions: Vec::new(),
            pre_request_script: None,
            post_response_script: None,
            tests_script: None,
            docs: None,
            ws_settings: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BruEnvironment {
    pub name: String,
    pub vars: Vec<KeyValue>,
    pub secret_keys: Vec<String>,
}

impl BruEnvironment {
    #[must_use]
    pub fn to_enabled_map(&self) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        for kv in &self.vars {
            if kv.enabled {
                map.insert(kv.key.clone(), kv.value.clone());
            }
        }
        map
    }
}

/// Shared settings of a folder (`folder.bru`) or of the whole collection (`collection.bru`):
/// headers, auth, variables and scripts that every request inside inherits.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FolderConfig {
    pub name: Option<String>,
    pub seq: Option<u32>,
    pub headers: Vec<KeyValue>,
    pub auth: AuthConfig,
    pub pre_request_vars: Vec<KeyValue>,
    pub post_response_vars: Vec<KeyValue>,
    pub pre_request_script: Option<String>,
    pub post_response_script: Option<String>,
    pub tests_script: Option<String>,
    pub docs: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectionItem {
    pub relative_path: PathBuf,
    pub absolute_path: PathBuf,
    pub request: BruRequest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Collection {
    pub name: String,
    pub root: PathBuf,
    pub items: Vec<CollectionItem>,
    pub environments: Vec<BruEnvironment>,
    /// Every folder below the root that may hold requests, relative to the root, sorted.
    pub folders: Vec<PathBuf>,
    /// `collection.bru` at the root, if any.
    pub root_config: FolderConfig,
    /// `folder.bru` of each folder that has one, keyed by the folder's relative path.
    pub folder_configs: BTreeMap<PathBuf, FolderConfig>,
    /// Values of the collection's `.env` file, read as `{{process.env.NAME}}`.
    pub dotenv: BTreeMap<String, String>,
}

impl Collection {
    /// The item at `relative_path`, if the collection has one.
    #[must_use]
    pub fn item(&self, relative_path: &std::path::Path) -> Option<&CollectionItem> {
        self.items.iter().find(|i| i.relative_path == relative_path)
    }

    /// The configs that apply to a request at `relative_path`, outermost first: the collection's,
    /// then each enclosing folder's.
    #[must_use]
    pub fn configs_for(&self, relative_path: &std::path::Path) -> Vec<&FolderConfig> {
        let mut out = vec![&self.root_config];
        let mut prefix = PathBuf::new();
        if let Some(parent) = relative_path.parent() {
            for comp in parent.components() {
                prefix.push(comp);
                if let Some(cfg) = self.folder_configs.get(&prefix) {
                    out.push(cfg);
                }
            }
        }
        out
    }

    /// `request` with the headers, inherited auth and variables of its folders and collection
    /// applied, as it is sent. Request-level values win over folder values, which win over the
    /// collection's.
    #[must_use]
    pub fn effective_request(
        &self,
        relative_path: &std::path::Path,
        request: &BruRequest,
    ) -> BruRequest {
        let configs = self.configs_for(relative_path);
        let mut out = request.clone();

        let mut headers: Vec<KeyValue> = Vec::new();
        for cfg in &configs {
            merge_kv(&mut headers, &cfg.headers);
        }
        merge_kv(&mut headers, &request.headers);
        out.headers = headers;

        let mut vars: Vec<KeyValue> = Vec::new();
        for cfg in &configs {
            merge_kv(&mut vars, &cfg.pre_request_vars);
        }
        merge_kv(&mut vars, &request.pre_request_vars);
        out.pre_request_vars = vars;

        if out.auth == AuthConfig::Inherit {
            out.auth = configs
                .iter()
                .rev()
                .map(|c| &c.auth)
                .find(|a| !matches!(a, AuthConfig::Inherit | AuthConfig::None))
                .cloned()
                .unwrap_or(AuthConfig::None);
        }
        out
    }
}

/// Adds `overrides` to `base`; an enabled entry replaces an earlier entry with the same key
/// (compared case-insensitively).
fn merge_kv(base: &mut Vec<KeyValue>, overrides: &[KeyValue]) {
    for kv in overrides {
        if kv.enabled
            && let Some(existing) = base
                .iter_mut()
                .find(|b| b.enabled && b.key.eq_ignore_ascii_case(&kv.key))
        {
            existing.value.clone_from(&kv.value);
            continue;
        }
        base.push(kv.clone());
    }
}
