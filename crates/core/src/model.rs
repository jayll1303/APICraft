use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyValue {
    pub key: String,
    pub value: String,
    pub enabled: bool,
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

#[derive(Debug, Clone, PartialEq, Eq)]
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

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum RequestBody {
    #[default]
    None,
    Json(String),
    Text(String),
    Xml(String),
    Graphql(String),
    FormUrlEncoded(Vec<KeyValue>),
}

impl RequestBody {
    #[must_use]
    pub fn mode_name(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Json(_) => "json",
            Self::Text(_) => "text",
            Self::Xml(_) => "xml",
            Self::Graphql(_) => "graphql",
            Self::FormUrlEncoded(_) => "formUrlEncoded",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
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
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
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
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectionItem {
    pub relative_path: PathBuf,
    pub absolute_path: PathBuf,
    pub request: BruRequest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collection {
    pub name: String,
    pub root: PathBuf,
    pub items: Vec<CollectionItem>,
    pub environments: Vec<BruEnvironment>,
}
