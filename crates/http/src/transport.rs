//! Sending a [`PreparedRequest`]: HTTP/1.1 over plain TCP or TLS (`rustls`, with the platform's
//! certificate store), through `ureq`.

use std::fmt;
use std::time::{Duration, Instant};

use ureq::http;
use ureq::tls::{RootCerts, TlsConfig};
use ureq::{Agent, ResponseExt as _};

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

/// Something that sends prepared requests. Tests and embedders can supply their own.
pub trait HttpTransport: fmt::Debug + Send + Sync {
    fn send(&self, request: &PreparedRequest) -> Result<HttpResponse, HttpError>;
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
            .max_redirects(if options.follow_redirects {
                options.max_redirects
            } else {
                0
            })
            .save_redirect_history(true)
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

impl HttpTransport for UreqTransport {
    fn send(&self, request: &PreparedRequest) -> Result<HttpResponse, HttpError> {
        let mut builder = http::Request::builder()
            .method(request.method.as_http_verb())
            .uri(&request.url);
        for (k, v) in &request.headers {
            builder = builder.header(k.as_str(), v.as_str());
        }
        let started = Instant::now();
        let result = if request.body.is_empty() {
            let req = builder
                .body(())
                .map_err(|e| HttpError::InvalidUrl(format!("{}: {e}", request.url)))?;
            self.agent.run(req)
        } else {
            let req = builder
                .body(request.body.clone())
                .map_err(|e| HttpError::InvalidUrl(format!("{}: {e}", request.url)))?;
            self.agent.run(req)
        };
        let mut response = result.map_err(map_error)?;

        let status = response.status();
        let http_version = format!("{:?}", response.version());
        let headers: Vec<(String, String)> = response
            .headers()
            .iter()
            .map(|(k, v)| {
                (
                    k.as_str().to_string(),
                    String::from_utf8_lossy(v.as_bytes()).into_owned(),
                )
            })
            .collect();
        let final_url = response
            .get_redirect_history()
            .and_then(|h| h.last().map(ToString::to_string))
            .unwrap_or_else(|| request.url.clone());
        let bytes = response
            .body_mut()
            .with_config()
            .limit(self.options.max_body_bytes)
            .read_to_vec()
            .map_err(map_error)?;
        let duration_ms = started.elapsed().as_millis();

        Ok(HttpResponse {
            status: status.as_u16(),
            reason: status.canonical_reason().unwrap_or("").to_string(),
            http_version,
            headers,
            body_bytes: bytes.len(),
            body: String::from_utf8_lossy(&bytes).into_owned(),
            duration_ms,
            final_url,
        })
    }
}
