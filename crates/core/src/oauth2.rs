//! OAuth 2 settings (`auth:oauth2`): how a request gets its token. Tokens are never part of them.

use serde::{Deserialize, Serialize};

use crate::KeyValue;

/// The name of a token whose settings give it none.
pub const DEFAULT_CREDENTIALS_ID: &str = "credentials";

/// The `auth:oauth2` block, with the names it has in `.bru` files. Texts may hold
/// `{{variables}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OAuth2 {
    /// `client_credentials` or `authorization_code`; others are kept but cannot be used.
    pub grant_type: String,
    pub callback_url: String,
    pub authorization_url: String,
    pub access_token_url: String,
    pub refresh_token_url: String,
    pub client_id: String,
    pub client_secret: String,
    pub scope: String,
    /// Kept for other programs; APICraft makes a new random state for each login.
    pub state: String,
    pub pkce: bool,
    /// `body` or `basic_auth_header`.
    pub credentials_placement: String,
    /// Requests with the same id share a token.
    pub credentials_id: String,
    /// `access_token` (also when empty) or `id_token`.
    pub token_source: String,
    /// `header` or `url`.
    pub token_placement: String,
    pub token_header_prefix: String,
    /// The query parameter for `url`; `access_token` when empty.
    pub token_query_key: String,
    pub auto_fetch_token: bool,
    pub auto_refresh_token: bool,
    /// Settings APICraft does not use.
    pub other: Vec<KeyValue>,
    pub additional_params: Vec<OAuth2Params>,
}

/// An `auth:oauth2:additional_params:<place>` block.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OAuth2Params {
    /// Which request they are added to and where, such as `access_token_req:body`.
    pub place: String,
    pub params: Vec<KeyValue>,
}

impl Default for OAuth2 {
    fn default() -> Self {
        Self {
            grant_type: String::from("client_credentials"),
            callback_url: String::new(),
            authorization_url: String::new(),
            access_token_url: String::new(),
            refresh_token_url: String::new(),
            client_id: String::new(),
            client_secret: String::new(),
            scope: String::new(),
            state: String::new(),
            pkce: true,
            credentials_placement: String::from("body"),
            credentials_id: String::from(DEFAULT_CREDENTIALS_ID),
            token_source: String::new(),
            token_placement: String::from("header"),
            token_header_prefix: String::from("Bearer"),
            token_query_key: String::new(),
            auto_fetch_token: true,
            auto_refresh_token: true,
            other: Vec::new(),
            additional_params: Vec::new(),
        }
    }
}

fn on_off(value: bool) -> String {
    String::from(if value { "true" } else { "false" })
}

impl OAuth2 {
    /// The settings in a block's lines. What is missing gets its default.
    pub(crate) fn from_lines(lines: Vec<KeyValue>) -> Self {
        let mut out = Self::default();
        for kv in lines {
            let text = match kv.key.as_str() {
                _ if !kv.enabled => None,
                "grant_type" => Some(&mut out.grant_type),
                "callback_url" => Some(&mut out.callback_url),
                "authorization_url" => Some(&mut out.authorization_url),
                "access_token_url" => Some(&mut out.access_token_url),
                "refresh_token_url" => Some(&mut out.refresh_token_url),
                "client_id" => Some(&mut out.client_id),
                "client_secret" => Some(&mut out.client_secret),
                "scope" => Some(&mut out.scope),
                "state" => Some(&mut out.state),
                "credentials_placement" => Some(&mut out.credentials_placement),
                "credentials_id" => Some(&mut out.credentials_id),
                "token_source" => Some(&mut out.token_source),
                "token_placement" => Some(&mut out.token_placement),
                "token_header_prefix" => Some(&mut out.token_header_prefix),
                "token_query_key" => Some(&mut out.token_query_key),
                _ => None,
            };
            if let Some(text) = text {
                *text = kv.value;
                continue;
            }
            let on = match kv.key.as_str() {
                _ if !kv.enabled => None,
                "pkce" => Some(&mut out.pkce),
                "auto_fetch_token" => Some(&mut out.auto_fetch_token),
                "auto_refresh_token" => Some(&mut out.auto_refresh_token),
                _ => None,
            };
            match on {
                Some(on) => *on = kv.value != "false",
                None => out.other.push(kv),
            }
        }
        out
    }

    /// The lines of the block, in the order `.bru` files have them.
    pub(crate) fn lines(&self) -> Vec<KeyValue> {
        let signs_in = self.is_authorization_code();
        let in_url = self.token_placement == "url";
        let mut out = Vec::new();
        // A setting the grant does not use is written only when it has a value.
        let mut add = |key: &str, value: &str, always: bool| {
            if always || !value.is_empty() {
                out.push(KeyValue::new(key, value, true));
            }
        };
        add("grant_type", &self.grant_type, true);
        add("callback_url", &self.callback_url, signs_in);
        add("authorization_url", &self.authorization_url, signs_in);
        add("access_token_url", &self.access_token_url, true);
        add("refresh_token_url", &self.refresh_token_url, true);
        add("client_id", &self.client_id, true);
        add("client_secret", &self.client_secret, true);
        add("scope", &self.scope, true);
        add("state", &self.state, signs_in);
        if signs_in || !self.pkce {
            add("pkce", &on_off(self.pkce), true);
        }
        add("credentials_placement", &self.credentials_placement, true);
        add("credentials_id", &self.credentials_id, true);
        add("token_source", &self.token_source, false);
        add("token_placement", &self.token_placement, true);
        add("token_header_prefix", &self.token_header_prefix, !in_url);
        add("token_query_key", &self.token_query_key, in_url);
        add("auto_fetch_token", &on_off(self.auto_fetch_token), true);
        add("auto_refresh_token", &on_off(self.auto_refresh_token), true);
        out.extend(self.other.iter().cloned());
        out
    }

    #[must_use]
    pub fn is_authorization_code(&self) -> bool {
        self.grant_type == "authorization_code"
    }

    /// The name its token is kept under.
    #[must_use]
    pub fn credentials(&self) -> &str {
        match self.credentials_id.trim() {
            "" => DEFAULT_CREDENTIALS_ID,
            id => id,
        }
    }

    /// The enabled extra parameters of `place`, such as `auth_req:queryparams`.
    pub fn params<'a>(&'a self, place: &'a str) -> impl Iterator<Item = &'a KeyValue> {
        self.additional_params
            .iter()
            .filter(move |block| block.place == place)
            .flat_map(|block| &block.params)
            .filter(|kv| kv.enabled && !kv.key.trim().is_empty())
    }

    /// A client secret written out in the settings, not as a `{{variable}}`.
    #[must_use]
    pub fn written_secret(&self) -> Option<&str> {
        let secret = self.client_secret.trim();
        (!secret.is_empty() && !secret.contains("{{")).then_some(secret)
    }
}
