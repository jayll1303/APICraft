//! Sending a [`PreparedRequest`]: HTTP/1.1 over plain TCP or TLS (`rustls`, with the platform's
//! certificate store), through `ureq`.

use std::fmt;
use std::time::{Duration, Instant};

use apicraft_core::HttpMethod;

use ureq::Agent;
use ureq::http;
use ureq::tls::{RootCerts, TlsConfig};

use crate::cookies::CookieOrigin;
use crate::prepare::PreparedRequest;
use crate::{HttpError, HttpResponse};

/// What a transport sends with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransportOptions {
    pub timeout: Duration,
    pub follow_redirects: bool,
    pub max_redirects: u32,
    /// Check the server's TLS certificate. Turn off only for local self-signed servers.
    pub verify_tls: bool,
    /// The largest response body read, in bytes.
    pub max_body_bytes: u64,
}

impl Default for TransportOptions {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(30),
            follow_redirects: true,
            max_redirects: 10,
            verify_tls: true,
            max_body_bytes: 64 * 1024 * 1024,
        }
    }
}

/// What the caller of a transport decides for each request on the wire, redirects included.
pub trait SendHooks {
    /// Whether the redirect that leads to `next` may be followed. `same_origin` tells whether it
    /// stays on the scheme, host and port of the request that was redirected.
    ///
    /// # Errors
    /// The reason it may not; the send then fails with [`HttpError::Refused`].
    fn allow_redirect(&self, next: &PreparedRequest, same_origin: bool) -> Result<(), String>;

    /// The `Cookie` header for a request to `origin` that has none of its own.
    fn cookie_header(&self, origin: &CookieOrigin) -> Option<String>;

    /// Takes in the `Set-Cookie` headers of a response from `origin`.
    fn store_cookies(&self, origin: &CookieOrigin, set_cookie: &[String]);
}

/// Follows every redirect and keeps no cookies.
struct NoHooks;

impl SendHooks for NoHooks {
    fn allow_redirect(&self, _: &PreparedRequest, _: bool) -> Result<(), String> {
        Ok(())
    }

    fn cookie_header(&self, _: &CookieOrigin) -> Option<String> {
        None
    }

    fn store_cookies(&self, _: &CookieOrigin, _: &[String]) {}
}

/// Something that sends prepared requests. Tests and embedders can supply their own.
pub trait HttpTransport: fmt::Debug + Send + Sync {
    /// Sends `request`, asking `hooks` about every redirect before following it and about the
    /// cookies of every request and response.
    fn send_with(
        &self,
        request: &PreparedRequest,
        hooks: &dyn SendHooks,
    ) -> Result<HttpResponse, HttpError>;

    /// Sends `request` without cookies, following redirects anywhere.
    fn send(&self, request: &PreparedRequest) -> Result<HttpResponse, HttpError> {
        self.send_with(request, &NoHooks)
    }
}

/// The default transport, on `ureq` with `rustls`.
pub struct UreqTransport {
    agent: Agent,
    options: TransportOptions,
}

impl fmt::Debug for UreqTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UreqTransport")
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

impl Default for UreqTransport {
    fn default() -> Self {
        Self::new(TransportOptions::default())
    }
}

impl UreqTransport {
    #[must_use]
    pub fn new(options: TransportOptions) -> Self {
        let tls = TlsConfig::builder()
            .root_certs(RootCerts::PlatformVerifier)
            .disable_verification(!options.verify_tls)
            .build();
        let agent: Agent = Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(options.timeout))
            // Redirects are followed here, not in ureq, so each one can be checked first.
            .max_redirects(0)
            .user_agent(format!("APICraft/{}", env!("CARGO_PKG_VERSION")))
            .tls_config(tls)
            .build()
            .into();
        Self { agent, options }
    }

    #[must_use]
    pub fn options(&self) -> &TransportOptions {
        &self.options
    }
}

fn map_error(err: ureq::Error) -> HttpError {
    match err {
        ureq::Error::Io(e) => HttpError::Io(e),
        ureq::Error::Timeout(t) => HttpError::Timeout(t.to_string()),
        ureq::Error::BadUri(u) => HttpError::InvalidUrl(u),
        ureq::Error::Tls(m) => HttpError::Tls(m.to_string()),
        ureq::Error::Rustls(e) => HttpError::Tls(e.to_string()),
        other => HttpError::Other(other.to_string()),
    }
}

/// One response, and where it came from.
struct Hop {
    response: http::Response<ureq::Body>,
    uri: http::Uri,
}

impl UreqTransport {
    /// Sends `request` alone, without following a redirect, within `timeout`.
    fn send_once(
        &self,
        request: &PreparedRequest,
        cookies: Option<String>,
        timeout: Duration,
    ) -> Result<Hop, HttpError> {
        let mut builder = http::Request::builder()
            .method(request.method.as_http_verb())
            .uri(&request.url);
        for (k, v) in &request.headers {
            builder = builder.header(k.as_str(), v.as_str());
        }
        if let Some(cookies) = cookies {
            // Marked sensitive, so ureq's debug log leaves the value out.
            let mut value = http::HeaderValue::from_str(&cookies)
                .map_err(|_| HttpError::Other(String::from("a stored cookie cannot be sent")))?;
            value.set_sensitive(true);
            builder = builder.header(http::header::COOKIE, value);
        }
        let invalid = |e: http::Error| HttpError::InvalidUrl(format!("{}: {e}", request.url));
        let uri;
        let result = if request.body.is_empty() {
            let req = builder.body(()).map_err(invalid)?;
            uri = req.uri().clone();
            let req = self
                .agent
                .configure_request(req)
                .timeout_global(Some(timeout))
                .build();
            self.agent.run(req)
        } else {
            let req = builder.body(request.body.clone()).map_err(invalid)?;
            uri = req.uri().clone();
            let req = self
                .agent
                .configure_request(req)
                .timeout_global(Some(timeout))
                .build();
            self.agent.run(req)
        };
        Ok(Hop {
            response: result.map_err(map_error)?,
            uri,
        })
    }

    fn read(
        &self,
        hop: Hop,
        earlier: Duration,
        started: Instant,
    ) -> Result<HttpResponse, HttpError> {
        let Hop { mut response, uri } = hop;
        let status = response.status();
        let http_version = format!("{:?}", response.version());
        let headers: Vec<(String, String)> = response
            .headers()
            .iter()
            .map(|(k, v)| (k.as_str().to_string(), header_text(v)))
            .collect();
        let bytes = response
            .body_mut()
            .with_config()
            .limit(self.options.max_body_bytes)
            .read_to_vec()
            .map_err(map_error)?;
        Ok(HttpResponse {
            status: status.as_u16(),
            reason: status.canonical_reason().unwrap_or("").to_string(),
            http_version,
            headers,
            body_bytes: bytes.len(),
            body: String::from_utf8_lossy(&bytes).into_owned(),
            duration_ms: (earlier + started.elapsed()).as_millis(),
            final_url: uri.to_string(),
        })
    }
}

fn header_text(value: &http::HeaderValue) -> String {
    String::from_utf8_lossy(value.as_bytes()).into_owned()
}

/// Where a redirect from `from` to `location` leads. The result is normalised, so whoever checks
/// its host reads the same one the transport connects to.
fn redirect_url(from: &http::Uri, location: &str) -> Result<url::Url, HttpError> {
    let bad = |e: url::ParseError| {
        HttpError::InvalidResponse(format!("location header is malformed: {location}: {e}"))
    };
    let mut next = url::Url::parse(&from.to_string())
        .and_then(|base| base.join(location))
        .map_err(bad)?;
    next.set_fragment(None);
    match next.scheme() {
        "http" | "https" => Ok(next),
        other => Err(HttpError::UnsupportedScheme(other.to_string())),
    }
}

/// The request that follows a `status` redirect to `next`.
///
/// 307 and 308 repeat the method, but a request that changes data is not sent again; the other
/// redirects become a GET (a HEAD stays one). `Authorization` and a written `Cookie` header are
/// not repeated. Another origin (scheme, host or port) gets nothing that came from the auth
/// settings or from secret variables: neither headers, nor query parameters the server copied
/// into the new URL, nor the body.
fn redirected(
    request: &PreparedRequest,
    status: u16,
    next: &url::Url,
    same_origin: bool,
) -> Result<PreparedRequest, HttpError> {
    let method = match (status, request.method) {
        (307 | 308, HttpMethod::Get | HttpMethod::Head | HttpMethod::Options) => request.method,
        (307 | 308, _) => return Err(map_error(ureq::Error::RedirectFailed)),
        (_, HttpMethod::Head) => HttpMethod::Head,
        _ => HttpMethod::Get,
    };
    let body = if matches!(status, 307 | 308) {
        request.body.clone()
    } else {
        Vec::new()
    };
    let mut next = next.clone();
    if !same_origin {
        if !body.is_empty() && request.private.body() {
            return Err(HttpError::Other(String::from(
                "redirect not followed: it leads to another server and the body holds a secret",
            )));
        }
        let query = next.query().and_then(|q| request.private.public_query(q));
        next.set_query(query.as_deref());
    }
    let dropped = |name: &str| {
        ["authorization", "cookie", "content-length"]
            .iter()
            .any(|h| name.eq_ignore_ascii_case(h))
            || (!same_origin && (name.eq_ignore_ascii_case("host") || request.private.header(name)))
    };
    Ok(PreparedRequest {
        method,
        url: next.to_string(),
        headers: request
            .headers
            .iter()
            .filter(|(k, _)| !dropped(k))
            .cloned()
            .collect(),
        body,
        private: request.private.clone(),
    })
}

impl HttpTransport for UreqTransport {
    fn send_with(
        &self,
        request: &PreparedRequest,
        hooks: &dyn SendHooks,
    ) -> Result<HttpResponse, HttpError> {
        let mut request = request.clone();
        // Time on the wire so far: a wait for a person's approval between two requests does not
        // count towards the timeout.
        let mut earlier = Duration::ZERO;
        let mut redirects = 0;
        loop {
            let origin = CookieOrigin::parse(&request.url);
            let cookies = match &origin {
                Some(origin) if request.header("cookie").is_none() => hooks.cookie_header(origin),
                _ => None,
            };
            let left = self.options.timeout.saturating_sub(earlier);
            if left.is_zero() {
                return Err(HttpError::Timeout(String::from("global")));
            }
            let started = Instant::now();
            let hop = self.send_once(&request, cookies, left)?;
            if let Some(origin) = &origin {
                let set_cookie: Vec<String> = hop
                    .response
                    .headers()
                    .get_all(http::header::SET_COOKIE)
                    .iter()
                    .map(header_text)
                    .collect();
                if !set_cookie.is_empty() {
                    hooks.store_cookies(origin, &set_cookie);
                }
            }

            let status = hop.response.status();
            let is_redirect = status.is_redirection() && status != http::StatusCode::NOT_MODIFIED;
            if !is_redirect || !self.options.follow_redirects || self.options.max_redirects == 0 {
                return self.read(hop, earlier, started);
            }
            if redirects >= self.options.max_redirects {
                return Err(map_error(ureq::Error::TooManyRedirects));
            }
            redirects += 1;
            let location = hop
                .response
                .headers()
                .get(http::header::LOCATION)
                .map(header_text)
                .ok_or_else(|| {
                    HttpError::InvalidResponse(String::from("missing a location header"))
                })?;
            let next = redirect_url(&hop.uri, &location)?;
            let same_origin = url::Url::parse(&hop.uri.to_string())
                .is_ok_and(|from| from.origin() == next.origin());
            request = redirected(&request, status.as_u16(), &next, same_origin)?;
            // Reading a short body to its end lets the connection be used again.
            let mut response = hop.response;
            let _ = response
                .body_mut()
                .with_config()
                .limit(16 * 1024)
                .read_to_vec();
            earlier += started.elapsed();
            hooks
                .allow_redirect(&request, same_origin)
                .map_err(HttpError::Refused)?;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::cookies::{CookieJar, unix_now};
    use crate::prepare::PrivateParts;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Reads a request's head from `stream` and answers it with `head`.
    fn answer(stream: &mut (impl Read + Write), head: &str) -> String {
        let mut request = Vec::new();
        let mut byte = [0u8];
        while !request.ends_with(b"\r\n\r\n") && matches!(stream.read(&mut byte), Ok(1)) {
            request.push(byte[0]);
        }
        let _ = write!(
            stream,
            "HTTP/1.1 {head}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let _ = stream.flush();
        String::from_utf8_lossy(&request).to_ascii_lowercase()
    }

    fn get(url: String) -> PreparedRequest {
        PreparedRequest {
            method: HttpMethod::Get,
            url,
            headers: Vec::new(),
            body: Vec::new(),
            private: PrivateParts::default(),
        }
    }

    #[derive(Default)]
    struct JarHooks(Mutex<CookieJar>);

    impl SendHooks for JarHooks {
        fn allow_redirect(&self, _: &PreparedRequest, _: bool) -> Result<(), String> {
            Ok(())
        }

        fn cookie_header(&self, origin: &CookieOrigin) -> Option<String> {
            let jar = self.0.lock().ok()?;
            let pairs: Vec<String> = jar
                .matching(origin, unix_now())
                .iter()
                .map(|c| format!("{}={}", c.name, c.value))
                .collect();
            (!pairs.is_empty()).then(|| pairs.join("; "))
        }

        fn store_cookies(&self, origin: &CookieOrigin, set_cookie: &[String]) {
            if let Ok(mut jar) = self.0.lock() {
                for header in set_cookie {
                    jar.store(origin, header, unix_now());
                }
            }
        }
    }

    #[test]
    fn secure_cookies_go_back_over_https_only() -> TestResult {
        let made = rcgen::generate_simple_self_signed(vec![String::from("127.0.0.1")])?;
        let key = rustls::pki_types::PrivatePkcs8KeyDer::from(made.signing_key.serialize_der());
        // Deprecated for lacking post-quantum algorithms, which this local server does not need.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = Arc::new(
            rustls::ServerConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()?
                .with_no_client_auth()
                .with_single_cert(vec![made.cert.der().clone()], key.into())?,
        );
        let https = TcpListener::bind("127.0.0.1:0")?;
        let http = TcpListener::bind("127.0.0.1:0")?;
        let (https_port, http_port) = (https.local_addr()?.port(), http.local_addr()?.port());
        let server = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for head in ["200 OK\r\nSet-Cookie: sid=1; Secure; Path=/", "200 OK"] {
                if let Ok((socket, _)) = https.accept()
                    && let Ok(connection) = rustls::ServerConnection::new(Arc::clone(&config))
                {
                    let mut tls = rustls::StreamOwned::new(connection, socket);
                    seen.push(answer(&mut tls, head));
                    tls.conn.send_close_notify();
                    let _ = tls.flush();
                }
            }
            if let Ok((mut socket, _)) = http.accept() {
                seen.push(answer(&mut socket, "200 OK"));
            }
            seen
        });
        let transport = UreqTransport::new(TransportOptions {
            verify_tls: false,
            ..TransportOptions::default()
        });
        let hooks = JarHooks::default();
        for url in [
            format!("https://127.0.0.1:{https_port}/login"),
            format!("https://127.0.0.1:{https_port}/me"),
            format!("http://127.0.0.1:{http_port}/me"),
        ] {
            assert_eq!(transport.send_with(&get(url), &hooks)?.status, 200);
        }
        let seen = server.join().map_err(|_| "server")?;
        assert!(!seen[0].contains("cookie:"));
        assert!(seen[1].contains("cookie: sid=1\r\n"), "{}", seen[1]);
        assert!(!seen[2].contains("cookie:"), "{}", seen[2]);
        Ok(())
    }

    #[test]
    fn redirects_change_the_request_as_browsers_do() -> Result<(), HttpError> {
        let post = PreparedRequest {
            method: HttpMethod::Post,
            url: String::from("http://a.test/x"),
            headers: ["Authorization", "Cookie", "Host", "Content-Length", "X-Own"]
                .map(|h| (String::from(h), String::from("1")))
                .to_vec(),
            body: b"data".to_vec(),
            private: PrivateParts::default(),
        };
        let names = |r: &PreparedRequest| -> Vec<String> {
            r.headers.iter().map(|(k, _)| k.clone()).collect()
        };
        let from: http::Uri = post
            .url
            .parse()
            .map_err(|_| HttpError::InvalidUrl(post.url.clone()))?;
        let next = redirect_url(&from, "//b.test/y#part")?;
        assert_eq!(next.as_str(), "http://b.test/y");
        let r = redirected(&post, 303, &next, false)?;
        assert_eq!((r.method, r.body.len()), (HttpMethod::Get, 0));
        assert_eq!(names(&r), ["X-Own"]);
        let r = redirected(&post, 302, &next, true)?;
        assert_eq!(names(&r), ["Host", "X-Own"]);
        // A request that changes data is not repeated somewhere else.
        assert!(redirected(&post, 307, &next, true).is_err());
        assert!(redirect_url(&from, "file:///etc/passwd").is_err());
        Ok(())
    }

    #[test]
    fn private_parts_stay_with_their_origin() -> Result<(), Box<dyn std::error::Error>> {
        let request = apicraft_core::BruRequest {
            url: String::from("http://a.test/x"),
            auth: apicraft_core::AuthConfig::ApiKey {
                key: String::from("X-Api-Key"),
                value: String::from("key-1"),
                placement: String::from("header"),
            },
            body: apicraft_core::RequestBody::Text(String::from("{{pw}}")),
            ..apicraft_core::BruRequest::default()
        };
        let secrets = crate::SecretVars {
            names: [String::from("pw")].into(),
            values: Vec::new(),
        };
        let vars = [(String::from("pw"), String::from("body-secret"))].into();
        let first =
            crate::prepare_with_secrets(&request, &vars, &secrets, std::path::Path::new("."))?;
        let from: http::Uri = first.url.parse()?;
        for other in ["https://a.test", "http://b.test", "http://a.test:81"] {
            let next = redirect_url(&from, &format!("{other}/y?k=key-1&page=2"))?;
            let r = redirected(&first, 302, &next, false)?;
            assert_eq!(r.header("x-api-key"), None);
            assert_eq!(r.url, format!("{other}/y?page=2"));
            // The next redirect, within that origin, still knows what is private.
            let again = redirect_url(&r.url.parse()?, "http://c.test/?k=key-1")?;
            assert_eq!(redirected(&r, 302, &again, false)?.url, "http://c.test/");
            assert!(redirected(&first, 307, &next, false).is_err());
        }
        let next = redirect_url(&from, "/y?k=key-1")?;
        let r = redirected(&first, 307, &next, true)?;
        assert_eq!(r.header("x-api-key"), Some("key-1"));
        assert_eq!(r.url, "http://a.test/y?k=key-1");
        assert_eq!(r.body, first.body);
        Ok(())
    }

    #[test]
    fn stops_after_the_redirect_limit() -> TestResult {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        std::thread::spawn(move || {
            for mut socket in listener.incoming().flatten() {
                answer(&mut socket, "302 Found\r\nLocation: /again");
            }
        });
        let url = format!("http://127.0.0.1:{port}/");
        let limited = |max_redirects, follow_redirects| {
            UreqTransport::new(TransportOptions {
                max_redirects,
                follow_redirects,
                ..TransportOptions::default()
            })
        };
        let looped = limited(3, true).send(&get(url.clone()));
        assert!(looped.is_err_and(|e| e.to_string().contains("too many redirects")));
        assert_eq!(limited(3, false).send(&get(url))?.status, 302);
        Ok(())
    }
}
