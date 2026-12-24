//! OAuth 2 settings of an export, for requests that then get their own token.

use serde_json::Value;

use super::{Converter, is_disabled, list, one_line, setting, str_of, text_of};
use crate::{DEFAULT_CREDENTIALS_ID, KeyValue, OAuth2, OAuth2Params};

/// The lists of extra parameters, and which token request each is for.
const EXTRA: [(&str, &str); 3] = [
    ("authRequestParams", "auth_req"),
    ("tokenRequestParams", "access_token_req"),
    ("refreshRequestParams", "refresh_token_req"),
];

/// Where an extra parameter goes, by its `send_as`.
fn part(item: &Value, step: &str) -> Option<&'static str> {
    match str_of(item, "send_as") {
        "request_url" => Some("queryparams"),
        "request_body" if step != "auth_req" => Some("body"),
        "request_header" if step != "auth_req" => Some("headers"),
        _ => None,
    }
}

/// Whether a browser on this computer can be sent back to `address`.
fn is_local(address: &str) -> bool {
    let rest = address.strip_prefix("http://").unwrap_or_default();
    let host = rest.split([':', '/']).next().unwrap_or_default();
    address.is_empty() || matches!(host, "127.0.0.1" | "localhost")
}

impl Converter {
    /// The settings in `auth`; `None` when they are incomplete, or something in them has no
    /// equivalent.
    pub(super) fn oauth2(&mut self, auth: &Value, location: &str) -> Option<OAuth2> {
        let raw = |name: &str| one_line(&text_of(setting(auth, name)));
        let (signs_in, pkce) = match raw("grant_type").as_str() {
            "client_credentials" => (false, true),
            "authorization_code" => (true, false),
            "authorization_code_with_pkce" => (true, true),
            _ => return None,
        };
        if signs_in && pkce && !matches!(raw("challengeAlgorithm").as_str(), "" | "S256") {
            return None;
        }
        let needed = ["accessTokenUrl", "clientId"];
        if needed.iter().any(|name| raw(name).is_empty()) || (signs_in && raw("authUrl").is_empty())
        {
            return None;
        }
        let credentials_placement = match raw("client_authentication").as_str() {
            "" | "header" => "basic_auth_header",
            "body" => "body",
            _ => return None,
        };
        let mut extra: Vec<(String, &Value)> = Vec::new();
        for (name, step) in EXTRA {
            for item in list(setting(auth, name)).filter(|i| !str_of(i, "key").is_empty()) {
                extra.push((format!("{step}:{}", part(item, step)?), item));
            }
        }

        let mut text = |name: &str| {
            let text = one_line(&self.text(&raw(name)));
            self.secrets.protect_in(&text)
        };
        let mut out = OAuth2 {
            grant_type: String::from(if signs_in {
                "authorization_code"
            } else {
                "client_credentials"
            }),
            access_token_url: text("accessTokenUrl"),
            refresh_token_url: text("refreshTokenUrl"),
            client_id: text("clientId"),
            scope: text("scope"),
            pkce,
            credentials_placement: String::from(credentials_placement),
            ..OAuth2::default()
        };
        if signs_in {
            out.authorization_url = text("authUrl");
            out.callback_url = text("redirect_uri");
            out.state = text("state");
        }
        if let Some(prefix) = setting(auth, "headerPrefix") {
            out.token_header_prefix = one_line(&text_of(Some(prefix)));
        }
        if raw("addTokenTo") == "queryParams" {
            out.token_placement = String::from("url");
            out.token_query_key = String::from("access_token");
        }
        let secret = one_line(&self.text(&raw("clientSecret")));
        out.client_secret = if !secret.is_empty() {
            self.secrets.protect(&secret, "clientSecret")
        } else if signs_in {
            // A public client has none.
            String::new()
        } else {
            self.secrets.missing("clientSecret")
        };
        for (place, item) in extra {
            let key = one_line(&self.text(str_of(item, "key")));
            let value = one_line(&self.text(&text_of(item.get("value"))));
            let value = self.secrets.protect_field(&key, &value);
            let param = KeyValue::new(key, value, !is_disabled(item));
            match out.additional_params.iter_mut().find(|p| p.place == place) {
                Some(block) => block.params.push(param),
                None => out.additional_params.push(OAuth2Params {
                    place,
                    params: vec![param],
                }),
            }
        }
        out.credentials_id = (self.login_number(&out) + 1).to_string();

        if signs_in {
            self.note(
                location,
                "auth",
                "an OAuth 2 sign-in; sign in once in the Auth tab before sending",
            );
            if !is_local(&out.callback_url) {
                self.note(
                    location,
                    "auth",
                    "the OAuth 2 callback URL is not on this computer; change it in the Auth tab, \
                     and allow the new one at the server",
                );
            }
        }
        Some(out)
    }

    /// The place of `settings` among the different ones so far. [`credentials_id`] makes the
    /// token's name of it, so requests with the same settings share a token and others do not
    /// replace it.
    fn login_number(&mut self, settings: &OAuth2) -> usize {
        let at = self.logins.iter().position(|known| known == settings);
        at.unwrap_or_else(|| {
            self.logins.push(settings.clone());
            self.logins.len() - 1
        })
    }
}

/// The name of token `number` in the collection `title`.
pub(super) fn credentials_id(title: &str, number: &str) -> String {
    let words: Vec<String> = title
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(6)
        .map(str::to_lowercase)
        .collect();
    let name = if words.is_empty() {
        String::from(DEFAULT_CREDENTIALS_ID)
    } else {
        words.join("-")
    };
    match number {
        "1" => name,
        n => format!("{name}-{n}"),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::{Value, json};

    use crate::{AuthConfig, CollectionImport, OAuth2, import_postman};

    fn import(settings: &[Value]) -> Result<CollectionImport, String> {
        let items: Vec<Value> = settings
            .iter()
            .map(|settings| {
                json!({"name": "R", "request": {"method": "GET", "url": "https://api.test/r",
                    "header": [{"key": "Authorization", "value": "Bearer fixture-old-1"}],
                    "auth": {"type": "oauth2", "oauth2": settings}}})
            })
            .collect();
        let doc = json!({"info": {"name": "My Shop"}, "item": items});
        import_postman(&[&doc], &BTreeMap::new())
    }

    fn oauth(import: &CollectionImport, at: usize) -> Option<&OAuth2> {
        match &import.requests[at].request.auth {
            AuthConfig::OAuth2(oauth) => Some(oauth),
            _ => None,
        }
    }

    /// Settings as v2.1 lists them.
    fn listed(settings: &Value) -> Value {
        let pairs = settings.as_object().into_iter().flatten();
        pairs
            .map(|(key, value)| json!({"key": key, "value": value}))
            .collect()
    }

    fn client() -> Value {
        json!({"grant_type": "client_credentials", "accessTokenUrl": "{{auth}}/token",
            "clientId": "shop", "clientSecret": "fixture-client-1", "scope": "read write",
            "accessToken": "fixture-access-1", "client_authentication": "body",
            "tokenRequestParams": [
                {"key": "audience", "value": "api", "send_as": "request_body", "enabled": true},
                {"key": "X-Tenant", "value": "t", "send_as": "request_header", "enabled": false}]})
    }

    #[test]
    fn client_credentials_keep_their_settings_and_share_a_token() -> Result<(), String> {
        let mut other = client();
        other["scope"] = json!("admin");
        other["addTokenTo"] = json!("queryParams");
        other["client_authentication"] = json!("header");
        let out = import(&[listed(&client()), client(), listed(&other)])?;
        let first = oauth(&out, 0).ok_or("no OAuth 2")?;
        assert_eq!(first.grant_type, "client_credentials");
        assert_eq!(first.access_token_url, "{{auth}}/token");
        assert_eq!(first.client_secret, "{{clientSecret}}");
        assert_eq!(first.scope, "read write");
        assert_eq!(first.credentials_placement, "body");
        assert_eq!(first.token_header_prefix, "Bearer");
        assert_eq!(first.credentials_id, "my-shop");
        let places: Vec<_> = first
            .additional_params
            .iter()
            .map(|p| (p.place.as_str(), p.params[0].enabled))
            .collect();
        assert_eq!(
            places,
            [
                ("access_token_req:body", true),
                ("access_token_req:headers", false)
            ]
        );
        assert_eq!(oauth(&out, 1), Some(first));
        let third = oauth(&out, 2).ok_or("no OAuth 2")?;
        assert_eq!(third.credentials_id, "my-shop-2");
        assert_eq!(third.token_placement, "url");
        assert_eq!(third.credentials_placement, "basic_auth_header");

        assert_eq!(
            out.environments[0].secrets,
            [
                ("clientSecret", "fixture-client-1"),
                ("authorization", "fixture-old-1")
            ]
            .map(|(name, value)| (name.to_string(), value.to_string()))
        );
        assert!(out.unsupported.is_empty(), "{:?}", out.unsupported);
        assert!(out.requests.iter().all(|r| !r.incomplete));
        assert!(out.requests[0].request.headers.is_empty());
        assert!(!format!("{:?}", out.requests).contains("fixture-"));
        Ok(())
    }

    #[test]
    fn a_sign_in_is_kept_and_has_to_be_done() -> Result<(), String> {
        let code = json!({"grant_type": "authorization_code_with_pkce",
            "authUrl": "https://auth.test/authorize", "accessTokenUrl": "https://auth.test/token",
            "clientId": "shop", "challengeAlgorithm": "S256", "headerPrefix": "",
            "redirect_uri": "http://127.0.0.1:8765/cb",
            "authRequestParams": [{"key": "prompt", "value": "login", "send_as": "request_url"}]});
        let mut remote = code.clone();
        remote["grant_type"] = json!("authorization_code");
        remote["redirect_uri"] = json!("https://oauth.pstmn.io/v1/callback");
        let out = import(&[code, remote])?;
        let first = oauth(&out, 0).ok_or("no OAuth 2")?;
        assert_eq!(first.grant_type, "authorization_code");
        assert!(first.pkce && first.client_secret.is_empty());
        assert_eq!(first.callback_url, "http://127.0.0.1:8765/cb");
        assert_eq!(first.token_header_prefix, "");
        assert_eq!(first.additional_params[0].place, "auth_req:queryparams");
        assert!(!oauth(&out, 1).ok_or("no OAuth 2")?.pkce);
        assert!(out.requests.iter().all(|r| r.incomplete));
        let notes: Vec<&str> = out.unsupported.iter().map(|u| u.detail.as_str()).collect();
        assert_eq!(notes.len(), 3, "{notes:?}");
        assert!(notes[0].contains("sign in once") && notes[2].contains("callback URL"));
        Ok(())
    }

    #[test]
    fn what_does_not_map_keeps_the_exported_token() -> Result<(), String> {
        let changed = |key: &str, value: Value| {
            let mut settings = client();
            settings[key] = value;
            settings
        };
        let cases = [
            changed("grant_type", json!("password_credentials")),
            changed("grant_type", json!("implicit")),
            changed("grant_type", Value::Null),
            changed("accessTokenUrl", json!("")),
            changed("client_authentication", json!("jwt")),
            changed(
                "tokenRequestParams",
                json!([{"key": "a", "value": "b", "send_as": "elsewhere"}]),
            ),
        ];
        let out = import(&cases)?;
        assert_eq!(out.unsupported.len(), cases.len());
        for (request, note) in out.requests.iter().zip(&out.unsupported) {
            assert_eq!(
                request.request.auth,
                AuthConfig::Bearer {
                    token: String::from("{{accessToken}}")
                }
            );
            assert!(note.detail.contains("not fetched or renewed"));
        }
        Ok(())
    }
}
