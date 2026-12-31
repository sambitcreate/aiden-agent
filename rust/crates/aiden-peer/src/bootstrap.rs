//! Port of `main/services/peer-bootstrap-transport.ts`: unauthenticated JSON client for pairing
//! and discovery routes, pinning the first observed leaf SPKI across the entire session.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_json::Value;
use async_trait::async_trait;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error as RustlsError, SignatureScheme};
use tokio::io::{AsyncWriteExt as _, BufReader};
use tokio_rustls::TlsConnector;
use tokio_util::sync::CancellationToken;

use crate::lan_addresses::system_lookup;
use crate::transport::{
    BodyReadError, MAX_ERROR_BYTES, PeerIdentityErrorSource, PeerTransportError, PeerTransportErrorCode,
    build_webpki_verifier, connect_tcp, header_lookup, is_rustls_identity_error, parse_peer_error_envelope,
    peer_request_url, peer_spki_fingerprint, peer_status_error, read_bounded_body, read_http_head,
    resolve_socket_addrs, run_with_timeout_and_cancel, tls_connect_error,
};

const MAX_BODY_BYTES: usize = 262_144;
const DEFAULT_TIMEOUT_MS: u64 = 15_000;
const MAX_TIMEOUT_MS: u64 = 60_000;

/// How a bootstrap session verifies the first connection (`PeerBootstrapMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerBootstrapMode {
    /// System roots (or test `ca`) + exact hostname (e.g. Tailscale MagicDNS).
    Webpki,
    /// Any certificate on the first connection; subsequent connections must match the first SPKI.
    Unverified,
}

/// Options for constructing [`PeerBootstrapTransport`].
#[derive(Debug, Clone)]
pub struct PeerBootstrapOptions {
    /// Target endpoint (`https://.../api/aiden/v1`).
    pub endpoint: String,
    /// Certificate verification mode.
    pub mode: PeerBootstrapMode,
    /// Optional PEM CA certificate replacing system roots in `Webpki` mode (tests).
    pub ca_pem: Option<String>,
}

/// One bootstrap JSON request (`PeerBootstrapRequest`).
#[derive(Clone, Default)]
pub struct PeerBootstrapRequest {
    /// `"GET"`, `"POST"`, or `"DELETE"`.
    pub method: Option<String>,
    /// Route path under the API prefix.
    pub path: String,
    /// Optional JSON body.
    pub body: Option<Value>,
    /// Optional bearer credential.
    pub credential: Option<String>,
    /// Optional `Aiden-Pairing-Secret` header (43 base64url chars).
    pub pairing_secret: Option<String>,
    /// Optional abort signal.
    pub signal: Option<CancellationToken>,
    /// Optional timeout override (ms, clamped to `1..=60_000`).
    pub timeout_ms: Option<u64>,
}

/// Abstract bootstrap client surface (`PeerBootstrapClient`).
#[async_trait]
pub trait PeerBootstrapClient: Send + Sync {
    /// Sends one JSON request.
    async fn json(&self, input: PeerBootstrapRequest) -> Result<Value, PeerTransportError>;
    /// The leaf SPKI pinned by the first completed connection, if any.
    fn observed_spki(&self) -> Option<String>;
}

/// Factory for bootstrap clients (`PeerBootstrapFactory`).
pub type PeerBootstrapFactory =
    Arc<dyn Fn(PeerBootstrapOptions) -> Result<Arc<dyn PeerBootstrapClient>, String> + Send + Sync>;

/// Production bootstrap factory.
pub fn create_peer_bootstrap_transport() -> PeerBootstrapFactory {
    Arc::new(|options| Ok(Arc::new(PeerBootstrapTransport::new(options)?)))
}

#[derive(Debug)]
struct SessionPinVerifier {
    mode: PeerBootstrapMode,
    webpki: Option<Arc<dyn ServerCertVerifier>>,
    pinned_spki: Arc<Mutex<Option<String>>>,
    identity_mismatch: Arc<Mutex<bool>>,
    ring_schemes: Vec<SignatureScheme>,
}

impl ServerCertVerifier for SessionPinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        if self.mode == PeerBootstrapMode::Webpki
            && let Some(verifier) = &self.webpki
            && let Err(err) = verifier.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
        {
            if is_rustls_identity_error(&err) {
                *self.identity_mismatch.lock().unwrap_or_else(PoisonError::into_inner) = true;
            }
            return Err(err);
        }
        let Ok(fingerprint) = peer_spki_fingerprint(end_entity.as_ref()) else {
            *self.identity_mismatch.lock().unwrap_or_else(PoisonError::into_inner) = true;
            return Err(RustlsError::General("Invalid server identity.".to_owned()));
        };
        let mut slot = self.pinned_spki.lock().unwrap_or_else(PoisonError::into_inner);
        match slot.as_deref() {
            Some(expected) if expected != fingerprint => {
                *self.identity_mismatch.lock().unwrap_or_else(PoisonError::into_inner) = true;
                return Err(RustlsError::General("Server identity changed.".to_owned()));
            }
            None => *slot = Some(fingerprint),
            Some(_) => {}
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        if let Some(verifier) = &self.webpki {
            verifier.verify_tls12_signature(message, cert, dss)
        } else {
            rustls::crypto::verify_tls12_signature(
                message,
                cert,
                dss,
                &aiden_remote_tls::ring_provider().signature_verification_algorithms,
            )
        }
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        if let Some(verifier) = &self.webpki {
            verifier.verify_tls13_signature(message, cert, dss)
        } else {
            rustls::crypto::verify_tls13_signature(
                message,
                cert,
                dss,
                &aiden_remote_tls::ring_provider().signature_verification_algorithms,
            )
        }
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.ring_schemes.clone()
    }
}

fn bootstrap_headers(input: &PeerBootstrapRequest, body_len: Option<usize>) -> Result<Vec<(String, String)>, String> {
    let mut headers = Vec::new();
    let is_pairing_requests = input.path == "/pairing/requests" || input.path.starts_with("/pairing/requests/");
    if !is_pairing_requests {
        headers.push(("Aiden-Protocol-Version".to_owned(), "1".to_owned()));
    }
    headers.push(("Accept".to_owned(), "application/json".to_owned()));
    headers.push(("Accept-Encoding".to_owned(), "identity".to_owned()));
    if let Some(cred) = &input.credential {
        if !(32..=256).contains(&cred.len())
            || !cred.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err("Invalid peer credential.".to_owned());
        }
        headers.push(("Authorization".to_owned(), format!("Bearer {cred}")));
    }
    if let Some(secret) = &input.pairing_secret {
        if secret.len() != 43 || !secret.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
            return Err("Invalid pairing secret.".to_owned());
        }
        headers.push(("Aiden-Pairing-Secret".to_owned(), secret.clone()));
    }
    if let Some(len) = body_len {
        headers.push(("Content-Type".to_owned(), "application/json".to_owned()));
        headers.push(("Content-Length".to_owned(), len.to_string()));
    }
    Ok(headers)
}

/// Real TLS bootstrap client (`PeerBootstrapTransport`).
pub struct PeerBootstrapTransport {
    options: PeerBootstrapOptions,
    host: String,
    host_header: String,
    port: u16,
    spki: Arc<Mutex<Option<String>>>,
}

impl PeerBootstrapTransport {
    /// Creates a new bootstrap transport validating `options.endpoint`.
    pub fn new(options: PeerBootstrapOptions) -> Result<Self, String> {
        let url = peer_request_url(&options.endpoint, "/health")?;
        let host_raw = url.host_str().unwrap_or_default();
        let host = host_raw.trim_start_matches('[').trim_end_matches(']').to_owned();
        let port = url.port().unwrap_or(443);
        let host_header = match url.port() {
            Some(p) => format!("{host_raw}:{p}"),
            None => host_raw.to_owned(),
        };
        Ok(Self { options, host, host_header, port, spki: Arc::new(Mutex::new(None)) })
    }
}

#[async_trait]
impl PeerBootstrapClient for PeerBootstrapTransport {
    fn observed_spki(&self) -> Option<String> {
        self.spki.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    async fn json(&self, input: PeerBootstrapRequest) -> Result<Value, PeerTransportError> {
        let target = peer_request_url(&self.options.endpoint, &input.path).map_err(|_| {
            PeerTransportError::new(PeerTransportErrorCode::InvalidResponse, None, None, None, None, None)
        })?;
        let body = input.body.as_ref().map(|v| aiden_json::to_string(v).into_bytes());
        if body.as_ref().is_some_and(|b| b.len() > MAX_BODY_BYTES) {
            return Err(PeerTransportError::new(PeerTransportErrorCode::RequestFailed, None, None, None, None, None));
        }
        let headers = bootstrap_headers(&input, body.as_ref().map(Vec::len)).map_err(|_| {
            PeerTransportError::new(PeerTransportErrorCode::InvalidResponse, None, None, None, None, None)
        })?;
        if input.signal.as_ref().is_some_and(CancellationToken::is_cancelled) {
            return Err(PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None));
        }
        let timeout_ms = input.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS).clamp(1, MAX_TIMEOUT_MS);
        let timeout = Duration::from_millis(timeout_ms);
        let cancel = input.signal.clone().unwrap_or_default();

        let webpki = if self.options.mode == PeerBootstrapMode::Webpki {
            let ca_der = if let Some(pem) = &self.options.ca_pem {
                let cert = CertificateDer::from_pem_slice(pem.as_bytes()).map_err(|_| {
                    PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None)
                })?;
                Some(cert.as_ref().to_vec())
            } else {
                None
            };
            Some(build_webpki_verifier(ca_der.as_deref()).map_err(|_| {
                PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None)
            })?)
        } else {
            None
        };
        let identity_mismatch = Arc::new(Mutex::new(false));
        let ring_schemes = aiden_remote_tls::ring_provider().signature_verification_algorithms.supported_schemes();
        let verifier = Arc::new(SessionPinVerifier {
            mode: self.options.mode,
            webpki,
            pinned_spki: Arc::clone(&self.spki),
            identity_mismatch: Arc::clone(&identity_mismatch),
            ring_schemes,
        });

        let mut tls_config = ClientConfig::builder_with_provider(Arc::new(aiden_remote_tls::ring_provider()))
            .with_safe_default_protocol_versions()
            .map_err(|_| PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None))?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth();
        tls_config.alpn_protocols = vec![b"http/1.1".to_vec()];
        let connector = TlsConnector::from(Arc::new(tls_config));
        let server_name = ServerName::try_from(self.host.clone())
            .map_err(|_| PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None))?;
        let socket_addrs = resolve_socket_addrs(&self.host, self.port, &system_lookup())?;

        let tls_stream = run_with_timeout_and_cancel(timeout, &cancel, async {
            let tcp = connect_tcp(&socket_addrs).await?;
            connector.connect(server_name, tcp).await.map_err(|err| {
                let mapped = tls_connect_error(&err, &identity_mismatch);
                if mapped.code == PeerTransportErrorCode::IdentityChanged {
                    PeerTransportError::new(
                        PeerTransportErrorCode::IdentityChanged,
                        None,
                        None,
                        None,
                        Some(PeerIdentityErrorSource::Tls),
                        None,
                    )
                } else {
                    PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None)
                }
            })
        })
        .await?;

        let method = input.method.as_deref().unwrap_or("GET");
        let path_and_query = match target.query() {
            Some(q) => format!("{}?{q}", target.path()),
            None => target.path().to_owned(),
        };
        let mut req_buf =
            format!("{method} {path_and_query} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n", self.host_header);
        for (k, v) in &headers {
            req_buf.push_str(&format!("{k}: {v}\r\n"));
        }
        req_buf.push_str("\r\n");

        let mut reader = BufReader::new(tls_stream);
        let (status, resp_headers) = run_with_timeout_and_cancel(timeout, &cancel, async {
            reader.get_mut().write_all(req_buf.as_bytes()).await.map_err(|_| {
                PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None)
            })?;
            if let Some(bytes) = &body {
                reader.get_mut().write_all(bytes).await.map_err(|_| {
                    PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None)
                })?;
            }
            reader.get_mut().flush().await.map_err(|_| {
                PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None)
            })?;
            read_http_head(&mut reader).await
        })
        .await?;

        let content_encoding = header_lookup(&resp_headers, "content-encoding");
        let mime =
            header_lookup(&resp_headers, "content-type").and_then(|v| v.split(';').next()).map(str::trim).unwrap_or("");
        let success = (200..300).contains(&status);
        if content_encoding.is_some_and(|enc| !enc.eq_ignore_ascii_case("identity")) || mime != "application/json" {
            return Err(if success {
                PeerTransportError::new(PeerTransportErrorCode::InvalidResponse, Some(status), None, None, None, None)
            } else {
                peer_status_error(status, None)
            });
        }
        let chunked = header_lookup(&resp_headers, "transfer-encoding")
            .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
        let content_length = header_lookup(&resp_headers, "content-length").and_then(|v| v.parse::<usize>().ok());
        let limit = if success { MAX_BODY_BYTES } else { MAX_ERROR_BYTES };
        let raw =
            read_bounded_body(&mut reader, chunked, content_length, limit, timeout, &cancel).await.map_err(|err| {
                match err {
                    // The answer was cut or stalled: nothing is known about it, and a poll asks again.
                    BodyReadError::Timeout | BodyReadError::Cancelled | BodyReadError::Io => {
                        PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None)
                    }
                    BodyReadError::TooLarge | BodyReadError::Malformed if success => PeerTransportError::new(
                        PeerTransportErrorCode::InvalidResponse,
                        Some(status),
                        None,
                        None,
                        None,
                        None,
                    ),
                    BodyReadError::TooLarge | BodyReadError::Malformed => peer_status_error(status, None),
                }
            })?;
        let text = String::from_utf8(raw).map_err(|_| {
            PeerTransportError::new(PeerTransportErrorCode::InvalidResponse, Some(status), None, None, None, None)
        })?;
        if !success {
            return Err(peer_status_error(status, parse_peer_error_envelope(&text)));
        }
        aiden_remote_proto::strict_json::parse_remote_json(&text, "peer response").map_err(|_| {
            PeerTransportError::new(PeerTransportErrorCode::InvalidResponse, Some(status), None, None, None, None)
        })
    }
}
