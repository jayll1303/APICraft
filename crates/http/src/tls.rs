//! The TLS step of a connection. `ureq` does everything else to open one (name lookup, proxies,
//! TCP), but it does not offer HTTP/2, so the handshake is done here.

use std::collections::BTreeSet;
use std::fmt;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex, PoisonError};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned};
use ureq::http::Uri;
use ureq::unversioned::transport::time::{Duration, Instant};
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, Either, LazyBuffers, NextTimeout, Transport,
    TransportAdapter,
};

/// The name of HTTP/2 in a TLS handshake.
const H2: &[u8] = b"h2";

/// Host and port, as connections are told apart.
pub(crate) fn authority(uri: &Uri) -> String {
    let port = uri.port_u16().unwrap_or(match uri.scheme_str() {
        Some("http") => 80,
        _ => 443,
    });
    format!(
        "{}:{port}",
        uri.host().unwrap_or_default().to_ascii_lowercase()
    )
}

/// The servers that are not offered HTTP/2, by [`authority`].
#[derive(Debug, Clone, Default)]
pub(crate) struct Http1Only(Arc<Mutex<BTreeSet<String>>>);

impl Http1Only {
    pub(crate) fn add(&self, uri: &Uri) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(authority(uri));
    }

    fn has(&self, uri: &Uri) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&authority(uri))
    }
}

/// The server chose HTTP/2, which `ureq` does not speak. It comes back as an error, with the open
/// connection in it.
#[derive(Debug)]
pub(crate) struct Http2Chosen {
    pub transport: Box<dyn Transport>,
}

impl fmt::Display for Http2Chosen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the server chose HTTP/2")
    }
}

impl std::error::Error for Http2Chosen {}

/// Wraps connections to `https` addresses in TLS, offering HTTP/2 and HTTP/1.1.
pub(crate) struct TlsConnector {
    /// Fails when the platform's certificate store cannot be used.
    configs: Result<Configs, rustls::Error>,
    http1_only: Http1Only,
}

struct Configs {
    both: Arc<ClientConfig>,
    http1: Arc<ClientConfig>,
}

impl fmt::Debug for TlsConnector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TlsConnector").finish_non_exhaustive()
    }
}

impl TlsConnector {
    /// Checks certificates with the platform's certificate store, unless `verify` is off.
    pub(crate) fn new(verify: bool, http1_only: Http1Only) -> Self {
        Self {
            configs: Configs::new(verify),
            http1_only,
        }
    }
}

impl TlsConnector {
    /// Like [`TlsConnector::new`], but offers no server HTTP/2.
    pub(crate) fn http1(verify: bool) -> Self {
        let mut connector = Self::new(verify, Http1Only::default());
        if let Ok(configs) = &mut connector.configs {
            configs.both = Arc::clone(&configs.http1);
        }
        connector
    }
}

impl Configs {
    fn new(verify: bool) -> Result<Self, rustls::Error> {
        // Deprecated for lacking post-quantum algorithms. It is what ureq uses as well.
        #[allow(deprecated)]
        let provider = CryptoProvider::get_default()
            .cloned()
            .unwrap_or_else(|| Arc::new(rustls::crypto::ring::default_provider()));
        let verifier: Arc<dyn ServerCertVerifier> = if verify {
            Arc::new(rustls_platform_verifier::Verifier::new(Arc::clone(
                &provider,
            ))?)
        } else {
            Arc::new(AnyCertificate(Arc::clone(&provider)))
        };
        let http1 = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(rustls::ALL_VERSIONS)?
            // The platform's verifier, or none because the user asked for that.
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth();
        let mut both = http1.clone();
        both.alpn_protocols = vec![H2.to_vec(), b"http/1.1".to_vec()];
        Ok(Self {
            both: Arc::new(both),
            http1: Arc::new(http1),
        })
    }
}

impl<In: Transport> Connector<In> for TlsConnector {
    type Out = Either<In, TlsTransport>;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<In>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        let Some(transport) = chained else {
            return Ok(None);
        };
        if !details.needs_tls() || transport.is_tls() {
            return Ok(Some(Either::A(transport)));
        }
        let configs = self.configs.as_ref().map_err(Clone::clone)?;
        let host = details.uri.host().unwrap_or_default();
        let name = ServerName::try_from(host.trim_start_matches('[').trim_end_matches(']'))
            .map_err(|_| ureq::Error::Tls("Rustls invalid dns name error"))?
            .to_owned();
        let config = if self.http1_only.has(details.uri) {
            &configs.http1
        } else {
            &configs.both
        };
        let mut conn = ClientConnection::new(Arc::clone(config), name)?;
        let mut sock = TransportAdapter::new(Box::new(transport) as Box<dyn Transport>, {
            Arc::clone(&details.current_time)
        });
        sock.set_timeout(remaining(details));
        conn.complete_io(&mut sock)?;
        let http2 = conn.alpn_protocol() == Some(H2);
        let transport = TlsTransport {
            buffers: LazyBuffers::new(
                details.config.input_buffer_size(),
                details.config.output_buffer_size(),
            ),
            stream: StreamOwned { conn, sock },
        };
        if http2 {
            return Err(ureq::Error::Other(Box::new(Http2Chosen {
                transport: Box::new(transport),
            })));
        }
        Ok(Some(Either::B(transport)))
    }
}

/// What the steps before this one left of the time to connect.
fn remaining(details: &ConnectionDetails) -> NextTimeout {
    let mut timeout = details.timeout;
    if let (Duration::Exact(all), Instant::Exact(started)) = (timeout.after, details.now) {
        timeout.after = Duration::Exact(all.saturating_sub(started.elapsed()));
    }
    timeout
}

/// A connection inside TLS.
pub(crate) struct TlsTransport {
    buffers: LazyBuffers,
    stream: StreamOwned<ClientConnection, TransportAdapter>,
}

impl fmt::Debug for TlsTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TlsTransport").finish_non_exhaustive()
    }
}

impl Transport for TlsTransport {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        self.stream.sock.set_timeout(timeout);
        self.stream.write_all(&self.buffers.output()[..amount])?;
        Ok(())
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        self.stream.sock.set_timeout(timeout);
        let amount = self.stream.read(self.buffers.input_append_buf())?;
        self.buffers.input_appended(amount);
        Ok(amount > 0)
    }

    fn is_open(&mut self) -> bool {
        self.stream.sock.get_mut().is_open()
    }

    fn is_tls(&self) -> bool {
        true
    }
}

/// Accepts every certificate, for `verify_tls: false`.
#[derive(Debug)]
struct AnyCertificate(Arc<CryptoProvider>);

impl ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}
