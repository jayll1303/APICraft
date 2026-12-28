//! The texts of OAuth 2 (RFC 6749, RFC 7636, RFC 8252): forms, the sign-in address and the
//! answers of the authorization server. Nothing here sends anything.

use serde_json::Value;
use sha2::{Digest, Sha256};
use url::form_urlencoded;

use crate::encode::base64_encode;

/// Base64 for URLs, without padding.
#[must_use]
pub fn base64_url(bytes: &[u8]) -> String {
    base64_encode(bytes)
        .replace('+', "-")
        .replace('/', "_")
        .replace('=', "")
}

/// The SHA-256 of `text`, as Base64 for URLs.
#[must_use]
pub fn sha256(text: &str) -> String {
    base64_url(&Sha256::digest(text.as_bytes()))
}

/// The S256 code challenge of a PKCE `verifier`.
#[must_use]
pub fn code_challenge(verifier: &str) -> String {
    sha256(verifier)
}

/// `pairs` as a form body.
#[must_use]
pub fn form(pairs: &[(String, String)]) -> String {
    form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish()
}

/// The `Authorization` value for a client, each part form-encoded first (RFC 6749, 2.3.1).
#[must_use]
pub fn basic_client(id: &str, secret: &str) -> String {
    let part = |s: &str| form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>();
    let pair = format!("{}:{}", part(id), part(secret));
    format!("Basic {}", base64_encode(pair.as_bytes()))
}

/// `address` with `pairs` added to its query; none when it is not an `http` or `https` address.
#[must_use]
pub fn with_query(address: &str, pairs: &[(String, String)]) -> Option<String> {
    let mut url = url::Url::parse(address.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    url.set_fragment(None);
    if !pairs.is_empty() {
        url.query_pairs_mut().extend_pairs(pairs);
    }
    Some(url.to_string())
}

/// The path and query parameters of a request line's target, such as `/callback?code=1`.
#[must_use]
pub fn target_parts(target: &str) -> (String, Vec<(String, String)>) {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let pairs = form_urlencoded::parse(query.as_bytes()).into_owned();
    (path.to_string(), pairs.collect())
}

/// An address on this computer that a browser can be sent back to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopbackUrl {
    /// `127.0.0.1` or `localhost`, as written.
    pub host: String,
    /// None when any free port will do.
    pub port: Option<u16>,
    pub path: String,
}

impl LoopbackUrl {
    /// Reads `address`; none when it is not a plain `http` address of this computer.
    #[must_use]
    pub fn parse(address: &str) -> Option<Self> {
        let url = url::Url::parse(address.trim()).ok()?;
        let host = url.host_str()?;
        let plain = url.scheme() == "http"
            && matches!(host, "127.0.0.1" | "localhost")
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none();
        plain.then(|| Self {
            host: host.to_string(),
            port: url
                .port()
                .or_else(|| names_port(address).then_some(80))
                .filter(|p| *p != 0),
            path: url.path().to_string(),
        })
    }
}

/// Whether the plain `http` address `address` has a port written out. The parser leaves out the
/// default one, 80.
fn names_port(address: &str) -> bool {
    let rest = address.trim().split_once(':').map_or("", |(_, rest)| rest);
    let authority = rest
        .trim_start_matches(['/', '\\'])
        .split(['/', '\\', '?', '#'])
        .next()
        .unwrap_or_default();
    let port = authority.rsplit_once(':').map(|(_, port)| port);
    port.is_some_and(|p| p.contains(|c: char| c.is_ascii_digit()))
}

/// What an authorization server grants.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct TokenGrant {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub id_token: Option<String>,
    pub scope: Option<String>,
    /// Seconds from now.
    pub expires_in: Option<u64>,
}

/// Leaves the tokens out.
impl std::fmt::Debug for TokenGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenGrant").finish_non_exhaustive()
    }
}

/// `text` from a server, short and on one line, to show in a message.
#[must_use]
pub fn short(text: &str) -> String {
    let clean = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = clean
        .chars()
        .filter(|c| !c.is_control())
        .take(200)
        .collect();
    if clean.chars().count() > 200 {
        out.push('…');
    }
    out
}

/// `code: description`, from the two fields every OAuth 2 error has.
#[must_use]
pub fn error_text(code: &str, description: Option<&str>) -> String {
    match description.map(short).filter(|d| !d.is_empty()) {
        Some(description) => format!("{}: {description}", short(code)),
        None => short(code),
    }
}

impl TokenGrant {
    /// Reads the answer to a token request.
    ///
    /// # Errors
    /// What the server refused, or why its answer is no token. The answer itself is not quoted,
    /// because it may hold one. What the server says about an error goes through `clean` before it
    /// is shortened: half a secret at the end would not be recognised any more.
    pub fn read(status: u16, body: &str, clean: impl Fn(&str) -> String) -> Result<Self, String> {
        // Some servers answer with a form, whatever the request accepts.
        let json = serde_json::from_str::<Value>(body)
            .ok()
            .filter(Value::is_object)
            .unwrap_or_else(|| {
                let pairs = form_urlencoded::parse(body.trim().as_bytes());
                pairs
                    .map(|(k, v)| (k.into_owned(), Value::from(v.into_owned())))
                    .collect::<serde_json::Map<_, _>>()
                    .into()
            });
        let text = |key: &str| {
            let value = json.get(key).and_then(Value::as_str);
            value.filter(|v| !v.is_empty()).map(str::to_string)
        };
        if let Some(code) = text("error") {
            let description = text("error_description").map(|d| clean(&d));
            return Err(error_text(&clean(&code), description.as_deref()));
        }
        if !(200..300).contains(&status) {
            return Err(format!("the server answered with status {status}"));
        }
        let Some(access_token) = text("access_token") else {
            return Err(String::from("the server's answer has no access_token"));
        };
        if !access_token.chars().all(|c| c.is_ascii_graphic()) {
            return Err(String::from("the server's access_token cannot be sent"));
        }
        let expires_in = json.get("expires_in").and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
        });
        Ok(Self {
            access_token,
            refresh_token: text("refresh_token"),
            id_token: text("id_token"),
            scope: text("scope"),
            expires_in,
        })
    }
}

/// The tokens in `body`, if it is the answer of a token endpoint: a JSON object with
/// `access_token` and `token_type`, which every such answer has.
#[must_use]
pub fn tokens_in(body: &str) -> Vec<(String, String)> {
    if !(body.contains("access_token") && body.contains("token_type")) {
        return Vec::new();
    }
    let json: Value = serde_json::from_str(body).unwrap_or_default();
    let text = |key: &str| json.get(key).and_then(Value::as_str);
    if text("access_token").is_none() || text("token_type").is_none() {
        return Vec::new();
    }
    ["access_token", "refresh_token", "id_token"]
        .into_iter()
        .filter_map(|key| Some((key.to_string(), text(key)?.to_string())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_challenge_matches_the_example_of_rfc_7636() {
        assert_eq!(
            code_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn forms_and_addresses_are_encoded() {
        let pairs = [(String::from("scope"), String::from("a b&c%41"))];
        assert_eq!(form(&pairs), "scope=a+b%26c%2541");
        assert_eq!(
            with_query("https://x.test/a?b=1#c", &pairs).as_deref(),
            Some("https://x.test/a?b=1&scope=a+b%26c%2541")
        );
        assert_eq!(with_query("file:///etc/x", &pairs), None);
        assert_eq!(with_query("javascript:alert(1)", &[]), None);
        assert_eq!(
            target_parts("/cb?code=a%20b&state=c+d"),
            (
                String::from("/cb"),
                vec![
                    (String::from("code"), String::from("a b")),
                    (String::from("state"), String::from("c d")),
                ]
            )
        );
        // "a:b" and "c d" in the two parts, so the colon between them stays the only one.
        assert_eq!(basic_client("a:b", "c d"), "Basic YSUzQWI6Yytk");
    }

    #[test]
    fn only_this_computer_is_a_callback() {
        let port = |url: &str| LoopbackUrl::parse(url).map(|u| u.port);
        assert_eq!(port("http://127.0.0.1:81/cb"), Some(Some(81)));
        assert_eq!(port("http://127.0.0.1/cb"), Some(None));
        // The default port, written out, is a wish like any other.
        assert_eq!(port("http://127.0.0.1:80/cb"), Some(Some(80)));
        assert_eq!(port(" HTTP://localhost:80"), Some(Some(80)));
        assert_eq!(port("http://localhost:0080/a:80"), Some(Some(80)));
        assert_eq!(port("http://localhost:0/cb"), Some(None));
        assert_eq!(port("http://localhost:/cb"), Some(None));
        assert_eq!(port("http://localhost/cb:80"), Some(None));
        assert_eq!(port("http://localhost:8080"), Some(Some(8080)));
        for bad in [
            "https://127.0.0.1/cb",
            "http://127.0.0.1.evil.test/cb",
            "http://127.0.0.1@evil.test/",
            "http://example.com/cb",
            "http://0.0.0.0:80/",
            "",
        ] {
            assert_eq!(LoopbackUrl::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn grants_are_read_and_errors_do_not_quote_them() -> Result<(), String> {
        let grant = TokenGrant::read(
            200,
            r#"{"access_token":"t1","refresh_token":"r1","expires_in":"60","scope":""}"#,
            str::to_string,
        )?;
        assert_eq!(grant.expires_in, Some(60));
        assert_eq!(grant.refresh_token.as_deref(), Some("r1"));
        assert_eq!(grant.scope, None);
        let form = TokenGrant::read(200, "access_token=t2&token_type=bearer", str::to_string)?;
        assert_eq!(form.access_token, "t2");

        let error = |status, body: &str| TokenGrant::read(status, body, str::to_string).err();
        assert_eq!(
            error(
                400,
                r#"{"error":"invalid_grant","error_description":"no\nmore"}"#
            )
            .as_deref(),
            Some("invalid_grant: no more")
        );
        for (status, body) in [
            (500, r#"{"access_token":"hidden-1"}"#),
            (200, r#"{"token":"hidden-2"}"#),
            (200, "hidden-3"),
            (200, "{\"access_token\":\"hidden-4\\r\\nX: y\"}"),
        ] {
            let e = error(status, body).ok_or("no error")?;
            assert!(!e.contains("hidden"), "{e}");
        }
        Ok(())
    }

    #[test]
    fn errors_are_cleaned_before_they_are_shortened() -> Result<(), String> {
        // The first half of the secret is within what is shown, the second is not.
        let body = serde_json::json!({
            "error": "invalid_client",
            "error_description": format!("{} fixture-secret-value", "x".repeat(185)),
        })
        .to_string();
        let clean = |text: &str| text.replace("fixture-secret-value", "[secret]");
        let error = TokenGrant::read(401, &body, clean)
            .err()
            .ok_or("no error")?;
        assert!(error.contains("[secret]"), "{error}");
        assert!(!error.contains("fixture"), "{error}");
        Ok(())
    }

    #[test]
    fn a_token_answer_is_recognised() {
        let body = r#"{"access_token":"a","token_type":"Bearer","refresh_token":"r"}"#;
        assert_eq!(tokens_in(body).len(), 2);
        assert!(tokens_in(r#"{"access_token":"a"}"#).is_empty());
        assert!(tokens_in("access_token token_type").is_empty());
    }
}
