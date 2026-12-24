//! Port of `main/services/peer-transport.ts`: pinned HTTPS/1.1 client with SPKI fingerprint and
//! private-CA / system-root verification, strict status/envelope/size limits, and linear-time
//! bounded SSE frame scanner (`PeerEventFrames`).

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_json::Value;
use aiden_remote_proto::ErrorCode;
use aiden_remote_tls::spki_pin_of_der;
use base64::Engine as _;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error as RustlsError, RootCertStore, SignatureScheme};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_util::sync::CancellationToken;
use x509_parser::prelude::FromDer as _;

use crate::lan_addresses::{LookupError, LookupFn, LookupOptions, system_lookup};
use crate::transport_codec::{PeerJsonResponse, parse_response_etag, read_bounded_gzip_body, validate_if_none_match};
use crate::types::{PeerConnectionFailure, PeerOperationErrorDetails};

/// Maximum JSON request/response body (1 MiB).
pub const MAX_JSON_BYTES: usize = 1_048_576;
/// Maximum single SSE frame size (1 MiB).
pub const MAX_FRAME_BYTES: usize = 1_048_576;
/// Maximum error envelope body (16 KiB).
pub const MAX_ERROR_BYTES: usize = 16_384;
/// Maximum binary download size (8 MiB).
pub const MAX_PEER_BINARY_BYTES: usize = 8 * 1024 * 1024;
/// Maximum request upload size (12 MiB).
pub const MAX_PEER_UPLOAD_BYTES: usize = 12 * 1024 * 1024;
/// Default unary JSON / SSE inter-frame deadline (30 s).
pub const DEADLINE_MS: u64 = 30_000;
/// Maximum unary JSON timeout override (240 s).
pub const MAX_PEER_TIMEOUT_MS: u64 = 240_000;
/// Maximum lifetime of a single SSE session (5 minutes).
pub const PEER_STREAM_SESSION_MS: u64 = 300_000;

const PEER_IDENTITY_ERROR: &str = "ERR_AIDEN_PEER_IDENTITY";

/// Trust anchor for one paired installation (`PeerTrust`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerTrust {
    /// Canonical endpoint (`https://.../api/aiden/v1`).
    pub endpoint: String,
    /// Leaf SPKI pin (`sha256/<43 base64 chars>=`).
    pub server_spki_sha256: String,
    /// Optional private CA DER in standard base64 (for LAN hosts).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ca_certificate_der_base64: Option<String>,
}

/// Raw image body sent under `attachments:raw` (`PeerRawBody`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerRawBody {
    /// `"image/png"` or `"image/jpeg"`.
    pub content_type: String,
    /// Percent-encoded attachment name (`Aiden-Attachment-Name`).
    pub encoded_name: String,
    /// Raw picture bytes.
    pub data: Vec<u8>,
}

/// One request sent over [`PeerTransport`] (`PeerRequest`).
#[derive(Clone, Default)]
pub struct PeerRequest {
    /// `"GET"`, `"POST"`, `"PATCH"`, or `"DELETE"`.
    pub method: Option<String>,
    /// Route path under the endpoint prefix (must start with `/`).
    pub path: String,
    /// Bearer credential (32–256 base64url chars).
    pub credential: Option<String>,
    /// Optional JSON body.
    pub body: Option<Value>,
    /// Optional `Idempotency-Key` header.
    pub idempotency_key: Option<String>,
    /// Optional `If-Match` header.
    pub revision: Option<String>,
    /// Optional cancellation signal.
    pub signal: Option<CancellationToken>,
    /// Optional unary timeout override (ms, clamped to `1..=MAX_PEER_TIMEOUT_MS`).
    pub timeout_ms: Option<u64>,
    /// Optional request body cap override (bytes, clamped to `MAX_PEER_UPLOAD_BYTES`).
    pub max_body_bytes: Option<usize>,
    /// Optional raw picture body (mutually exclusive with `body`).
    pub raw_body: Option<PeerRawBody>,
    /// Optional `Last-Event-ID` header for SSE resume.
    pub last_event_id: Option<String>,
    /// Optional `If-None-Match` header for conditional GET revalidation.
    pub if_none_match: Option<String>,
    /// Sends `Aiden-Run-Checkpoint: 1` when true.
    pub run_checkpoint: bool,
    /// Invoked once an SSE stream is accepted (status 200), before any frame.
    pub on_open: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Streams only: invoked on every completed SSE frame and heartbeat comment.
    pub on_activity: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl fmt::Debug for PeerRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PeerRequest")
            .field("method", &self.method)
            .field("path", &self.path)
            .field("has_credential", &self.credential.is_some())
            .field("has_body", &self.body.is_some())
            .field("has_raw_body", &self.raw_body.is_some())
            .field("idempotency_key", &self.idempotency_key)
            .field("revision", &self.revision)
            .field("last_event_id", &self.last_event_id)
            .field("run_checkpoint", &self.run_checkpoint)
            .finish()
    }
}

/// How an SSE stream ended cleanly (`PeerStreamEnd`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerStreamEndReason {
    /// The server closed the stream.
    Eof,
    /// The 5-minute session cap fired (caller resumes from cursor).
    Capped,
}

impl PeerStreamEndReason {
    /// Wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Eof => "eof",
            Self::Capped => "capped",
        }
    }
}

/// Clean stream completion (`PeerStreamEnd`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerStreamEnd {
    pub reason: PeerStreamEndReason,
}

/// Bounded binary response (`PeerBinary`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerBinary {
    pub mime_type: String,
    pub data: Vec<u8>,
}

/// Sanitized remote error envelope (`PeerRemoteError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerRemoteError {
    pub code: String,
    pub retryable: bool,
    pub message: Option<String>,
    pub details: Option<PeerOperationErrorDetails>,
}

/// Typed transport error code (`PeerTransportErrorCode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PeerTransportErrorCode {
    Unavailable,
    InvalidResponse,
    AuthenticationRequired,
    RequestFailed,
    IdentityChanged,
    UnsupportedProtocol,
}

impl PeerTransportErrorCode {
    /// Wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unavailable => "unavailable",
            Self::InvalidResponse => "invalid_response",
            Self::AuthenticationRequired => "authentication_required",
            Self::RequestFailed => "request_failed",
            Self::IdentityChanged => "identity_changed",
            Self::UnsupportedProtocol => "unsupported_protocol",
        }
    }
}

/// Provenance for `identity_changed` (`PeerIdentityErrorSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PeerIdentityErrorSource {
    Tls,
    Instance,
}

/// Typed peer transport error (`PeerTransportError`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct PeerTransportError {
    pub code: PeerTransportErrorCode,
    pub status: Option<u16>,
    pub remote: Option<PeerRemoteError>,
    pub failure: Option<PeerConnectionFailure>,
    pub identity_source: Option<PeerIdentityErrorSource>,
    pub retryable_identity: Option<bool>,
    pub message: String,
}

impl PeerTransportError {
    /// Creates a new transport error with the canonical user-facing message.
    pub fn new(
        code: PeerTransportErrorCode,
        status: Option<u16>,
        remote: Option<PeerRemoteError>,
        failure: Option<PeerConnectionFailure>,
        identity_source: Option<PeerIdentityErrorSource>,
        retryable_identity: Option<bool>,
    ) -> Self {
        let message = match code {
            PeerTransportErrorCode::AuthenticationRequired => "Pair this device again to reconnect.".to_owned(),
            PeerTransportErrorCode::IdentityChanged => "The other device's identity changed. Pair it again.".to_owned(),
            PeerTransportErrorCode::UnsupportedProtocol => {
                "The other device runs an incompatible Aiden version.".to_owned()
            }
            PeerTransportErrorCode::RequestFailed => remote
                .as_ref()
                .and_then(|r| r.message.clone())
                .unwrap_or_else(|| "The other device could not complete this request.".to_owned()),
            PeerTransportErrorCode::Unavailable | PeerTransportErrorCode::InvalidResponse => {
                "The other device could not complete this request.".to_owned()
            }
        };
        Self { code, status, remote, failure, identity_source, retryable_identity, message }
    }

    /// Returns a copy with `retryable_identity` set.
    #[must_use]
    pub fn with_retryable_identity(mut self, retryable: bool) -> Self {
        self.retryable_identity = Some(retryable);
        self
    }
}

/// Returns true for OS/TLS error codes indicating peer identity mismatch rather than unreachability.
pub fn is_peer_identity_tls_code(code: &str) -> bool {
    matches!(
        code,
        PEER_IDENTITY_ERROR
            | "ERR_TLS_CERT_ALTNAME_INVALID"
            | "UNABLE_TO_VERIFY_LEAF_SIGNATURE"
            | "SELF_SIGNED_CERT_IN_CHAIN"
            | "DEPTH_ZERO_SELF_SIGNED_CERT"
            | "UNABLE_TO_GET_ISSUER_CERT"
            | "UNABLE_TO_GET_ISSUER_CERT_LOCALLY"
            | "CERT_SIGNATURE_FAILURE"
    )
}

/// Classifies a raw OS/TLS error code without forwarding any error text (`peerConnectionFailure`).
pub fn peer_connection_failure(code: Option<&str>) -> PeerConnectionFailure {
    let Some(code) = code else {
        return PeerConnectionFailure::Unreachable;
    };
    if is_peer_identity_tls_code(code) {
        return PeerConnectionFailure::Tls;
    }
    match code {
        "ENOTFOUND" | "EAI_AGAIN" => PeerConnectionFailure::Dns,
        "ECONNREFUSED" => PeerConnectionFailure::Refused,
        "ETIMEDOUT" | "ESOCKETTIMEDOUT" => PeerConnectionFailure::Timeout,
        "ENETUNREACH" | "EHOSTUNREACH" | "ENETDOWN" => PeerConnectionFailure::Network,
        _ if code.starts_with("ERR_TLS_") || code.starts_with("ERR_SSL_") || code.starts_with("CERT_") => {
            PeerConnectionFailure::Tls
        }
        _ => PeerConnectionFailure::Unreachable,
    }
}

/// Computes `sha256/<base64>` of a DER certificate's SubjectPublicKeyInfo (`peerSpkiFingerprint`).
pub fn peer_spki_fingerprint(certificate_der: &[u8]) -> Result<String, String> {
    let (_, cert) =
        x509_parser::parse_x509_certificate(certificate_der).map_err(|_| "Invalid server identity.".to_owned())?;
    Ok(spki_pin_of_der(cert.public_key().raw))
}

fn is_spki_pin(pin: &str) -> bool {
    let Some(body) = pin.strip_prefix("sha256/") else {
        return false;
    };
    body.len() == 44
        && body.ends_with('=')
        && body[..43].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
}

/// Validates endpoint syntax, SPKI pin, and optional private CA certificate (`validatePeerTrust`).
pub fn validate_peer_trust(trust: &PeerTrust) -> Result<PeerTrust, String> {
    validate_aiden_remote_endpoint(&trust.endpoint)?;
    if !is_spki_pin(&trust.server_spki_sha256) {
        return Err("Invalid server identity.".to_owned());
    }
    if let Some(ca_b64) = &trust.ca_certificate_der_base64 {
        if ca_b64.is_empty()
            || ca_b64.len() > 8192
            || !ca_b64.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
        {
            return Err("Invalid server trust certificate.".to_owned());
        }
        let der = base64::engine::general_purpose::STANDARD
            .decode(ca_b64)
            .map_err(|_| "Invalid server trust certificate.".to_owned())?;
        let (_, cert) = x509_parser::certificate::X509Certificate::from_der(&der)
            .map_err(|_| "Invalid server trust certificate.".to_owned())?;
        let is_ca = cert.basic_constraints().ok().flatten().is_some_and(|bc| bc.value.ca);
        if !is_ca {
            return Err("Server trust certificate must be a CA.".to_owned());
        }
    }
    Ok(trust.clone())
}

/// Validates `assertAidenRemoteEndpoint`: HTTPS URL with no credentials/query/fragment, path `/api/aiden/v1`.
pub fn validate_aiden_remote_endpoint(endpoint: &str) -> Result<url::Url, String> {
    if endpoint.is_empty() || endpoint.len() > 2048 {
        return Err("Invalid peer endpoint.".to_owned());
    }
    let parsed = url::Url::parse(endpoint).map_err(|_| "Invalid peer endpoint.".to_owned())?;
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || parsed.host_str().is_none()
        || parsed.path() != aiden_remote_proto::BASE_PATH
    {
        return Err("Invalid peer endpoint.".to_owned());
    }
    Ok(parsed)
}

/// Joins an endpoint with a route path without allowing origin or base-path escapes (`peerRequestUrl`).
pub fn peer_request_url(endpoint: &str, route: &str) -> Result<url::Url, String> {
    let base = validate_aiden_remote_endpoint(endpoint)?;
    if route.len() > 4096
        || !route.starts_with('/')
        || route.starts_with("//")
        || route.bytes().any(|b| matches!(b, b'\\' | b'#' | b'\r' | b'\n'))
    {
        return Err("Invalid peer operation path.".to_owned());
    }
    let joined = format!("{endpoint}{route}");
    let result = url::Url::parse(&joined).map_err(|_| "Invalid peer operation path.".to_owned())?;
    if result.origin() != base.origin() || !result.path().starts_with(&format!("{}/", base.path())) {
        return Err("Peer operation escaped its API endpoint.".to_owned());
    }
    Ok(result)
}

fn strip_control_and_format(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for ch in text.chars() {
        let forbidden = ch.is_control()
            || matches!(
                ch,
                '\u{00ad}'
                    | '\u{061c}'
                    | '\u{180e}'
                    | '\u{200b}'..='\u{200f}'
                    | '\u{202a}'..='\u{202e}'
                    | '\u{2060}'..='\u{206f}'
                    | '\u{feff}'
            );
        if forbidden || ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
        } else {
            if pending_space {
                out.push(' ');
                pending_space = false;
            }
            out.push(ch);
        }
    }
    out
}

/// Parses a bounded `{error:{code,...}}` envelope (`parsePeerErrorEnvelope`).
pub fn parse_peer_error_envelope(text: &str) -> Option<PeerRemoteError> {
    let value = aiden_remote_proto::strict_json::parse_remote_json(text, "peer error").ok()?;
    let error = value.as_object()?.get("error")?.as_object()?;
    let code = error.get("code")?.as_str()?;
    // Verify `code` is in `AIDEN_REMOTE_ERROR_CODES`.
    let _ignored = ErrorCode::parse(code)?;
    let mut details = PeerOperationErrorDetails::default();
    let mut has_details = false;
    if let Some(raw) = error.get("details").and_then(Value::as_object) {
        if let Some(decision @ ("allow" | "deny")) = raw.get("decision").and_then(Value::as_str) {
            details.decision = Some(decision.to_owned());
            has_details = true;
        }
        if let Some(outcome @ ("answered" | "expired")) = raw.get("outcome").and_then(Value::as_str) {
            details.outcome = Some(outcome.to_owned());
            has_details = true;
        }
        for (key, slot) in
            [("resolvedAt", &mut details.resolved_at), ("currentRevision", &mut details.current_revision)]
        {
            if let Some(field) = raw.get(key).and_then(Value::as_str)
                && (1..=128).contains(&field.len())
                && field.bytes().all(|b| (0x21..=0x7e).contains(&b))
            {
                *slot = Some(field.to_owned());
                has_details = true;
            }
        }
        if let Some(retry_after) = raw.get("retryAfterSeconds").and_then(Value::as_f64)
            && retry_after.is_finite()
            && retry_after.fract() == 0.0
            && (1.0..=3600.0).contains(&retry_after)
        {
            details.retry_after_seconds = Some(retry_after as u64);
            has_details = true;
        }
    }
    let cleaned = error
        .get("message")
        .and_then(Value::as_str)
        .map(strip_control_and_format)
        .filter(|s| !s.is_empty() && s.chars().count() <= 300);
    Some(PeerRemoteError {
        code: code.to_owned(),
        retryable: error.get("retryable").and_then(Value::as_bool) == Some(true),
        message: cleaned,
        details: has_details.then_some(details),
    })
}

/// Maps a non-2xx HTTP status and parsed error envelope to a typed error (`peerStatusError`).
pub fn peer_status_error(status: u16, remote: Option<PeerRemoteError>) -> PeerTransportError {
    let auth_failure = status == 401
        || (status == 403
            && !matches!(
                remote.as_ref().map(|r| r.code.as_str()),
                Some("capability_denied" | "git_capability_denied")
            ));
    PeerTransportError::new(
        if auth_failure {
            PeerTransportErrorCode::AuthenticationRequired
        } else {
            PeerTransportErrorCode::RequestFailed
        },
        Some(status),
        remote,
        None,
        None,
        None,
    )
}

/// Linear-time bounded SSE frame scanner (`PeerEventFrames`).
pub struct PeerEventFrames {
    buffer: Vec<u8>,
    previous_lf: bool,
    between_cr: bool,
    total: usize,
    frames: usize,
}

impl Default for PeerEventFrames {
    fn default() -> Self {
        Self::new()
    }
}

impl PeerEventFrames {
    /// Creates a new SSE frame scanner.
    pub fn new() -> Self {
        Self { buffer: Vec::new(), previous_lf: false, between_cr: false, total: 0, frames: 0 }
    }

    /// Feeds `chunk`, calling `on_frame` for every non-comment frame and `on_boundary` on every
    /// double-newline boundary (including heartbeats).
    pub fn push(
        &mut self,
        chunk: &[u8],
        on_frame: &mut dyn FnMut(&str),
        on_boundary: &mut dyn FnMut(),
    ) -> Result<(), String> {
        for &byte in chunk {
            self.total += 1;
            if self.total > 16 * MAX_FRAME_BYTES {
                return Err("Stream byte budget exceeded.".to_owned());
            }
            if self.buffer.len() >= MAX_FRAME_BYTES + 4 {
                return Err("Frame too large.".to_owned());
            }
            self.buffer.push(byte);
            if byte == b'\n' && self.previous_lf {
                self.frames += 1;
                if self.frames > 16_384 {
                    return Err("Stream frame budget exceeded.".to_owned());
                }
                let raw = std::str::from_utf8(&self.buffer).map_err(|_| "Invalid UTF-8 in SSE frame.".to_owned())?;
                let frame = strip_trailing_sse_boundary(raw);
                if frame.len() > MAX_FRAME_BYTES {
                    return Err("Frame too large.".to_owned());
                }
                let frame_owned = frame.to_owned();
                self.buffer.clear();
                self.previous_lf = false;
                self.between_cr = false;
                on_boundary();
                if !frame_owned.is_empty()
                    && !frame_owned.split('\n').all(|line| line.trim_end_matches('\r').starts_with(':'))
                {
                    on_frame(&frame_owned);
                    if frame_owned.split('\n').any(|line| line.trim_end_matches('\r').starts_with("id:")) {
                        self.total = 0;
                        self.frames = 0;
                    }
                }
            } else if byte == b'\n' {
                self.previous_lf = true;
                self.between_cr = false;
            } else if byte == b'\r' && self.previous_lf && !self.between_cr {
                self.between_cr = true;
            } else {
                self.previous_lf = false;
                self.between_cr = false;
            }
        }
        Ok(())
    }

    /// Asserts that no incomplete trailing frame remains at EOF.
    pub fn end(&self) -> Result<(), String> {
        if !self.buffer.is_empty() {
            return Err("Incomplete SSE frame.".to_owned());
        }
        Ok(())
    }
}

fn strip_trailing_sse_boundary(raw: &str) -> &str {
    let s = raw.strip_suffix('\n').unwrap_or(raw);
    let s = s.strip_suffix('\r').unwrap_or(s);
    let s = s.strip_suffix('\n').unwrap_or(s);
    s.strip_suffix('\r').unwrap_or(s)
}

/// Custom rustls verifier enforcing root/CA + hostname + exact SPKI pin.
#[derive(Debug)]
pub(crate) struct PinnedServerVerifier {
    inner: Arc<dyn ServerCertVerifier>,
    expected_spki: String,
    identity_mismatch: Arc<Mutex<bool>>,
}

impl ServerCertVerifier for PinnedServerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        if let Err(err) = self.inner.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now) {
            if is_rustls_identity_error(&err) {
                *self.identity_mismatch.lock().unwrap_or_else(PoisonError::into_inner) = true;
            }
            return Err(err);
        }
        let Ok(actual) = peer_spki_fingerprint(end_entity.as_ref()) else {
            *self.identity_mismatch.lock().unwrap_or_else(PoisonError::into_inner) = true;
            return Err(RustlsError::General("Invalid server identity.".to_owned()));
        };
        if actual != self.expected_spki {
            *self.identity_mismatch.lock().unwrap_or_else(PoisonError::into_inner) = true;
            return Err(RustlsError::General("Server identity changed.".to_owned()));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

pub(crate) fn is_rustls_identity_error(err: &RustlsError) -> bool {
    matches!(
        err,
        RustlsError::InvalidCertificate(
            rustls::CertificateError::UnknownIssuer
                | rustls::CertificateError::NotValidForName
                | rustls::CertificateError::NotValidForNameContext { .. }
                | rustls::CertificateError::BadSignature
        ) | RustlsError::General(_)
    )
}

pub(crate) fn build_webpki_verifier(ca_der: Option<&[u8]>) -> Result<Arc<dyn ServerCertVerifier>, String> {
    let provider = Arc::new(aiden_remote_tls::ring_provider());
    let roots = if let Some(der) = ca_der {
        let mut store = RootCertStore::empty();
        store.add(CertificateDer::from(der.to_vec())).map_err(|_| "Invalid server trust certificate.".to_owned())?;
        Arc::new(store)
    } else {
        aiden_net_trust::root_cert_store()
    };
    let verifier = rustls::client::WebPkiServerVerifier::builder_with_provider(roots, provider)
        .build()
        .map_err(|_| "Unable to construct TLS verifier.".to_owned())?;
    Ok(verifier)
}

#[derive(Clone, Copy)]
enum ReadMode {
    Json,
    Events,
    Binary,
}

fn build_headers(input: &PeerRequest, mode: ReadMode) -> Result<Vec<(String, String)>, String> {
    let accept = match mode {
        ReadMode::Events => "text/event-stream",
        ReadMode::Binary => "image/png, image/jpeg",
        ReadMode::Json => "application/json",
    };
    let accept_encoding = match mode {
        ReadMode::Json => "gzip",
        ReadMode::Events | ReadMode::Binary => "identity",
    };
    let mut out = vec![
        ("Aiden-Protocol-Version".to_owned(), "1".to_owned()),
        ("Accept".to_owned(), accept.to_owned()),
        ("Accept-Encoding".to_owned(), accept_encoding.to_owned()),
    ];
    if let Some(cred) = &input.credential {
        if !(32..=256).contains(&cred.len())
            || !cred.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err("Invalid peer credential.".to_owned());
        }
        out.push(("Authorization".to_owned(), format!("Bearer {cred}")));
    }
    if input.run_checkpoint {
        out.push(("Aiden-Run-Checkpoint".to_owned(), "1".to_owned()));
    }
    for (name, value) in [
        ("Idempotency-Key", input.idempotency_key.as_deref()),
        ("If-Match", input.revision.as_deref()),
        ("Last-Event-ID", input.last_event_id.as_deref()),
    ] {
        if let Some(v) = value {
            if !(1..=128).contains(&v.len()) || !v.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
                return Err("Invalid peer operation metadata.".to_owned());
            }
            out.push((name.to_owned(), v.to_owned()));
        }
    }
    if let Some(etag) = input.if_none_match.as_deref() {
        validate_if_none_match(etag)?;
        out.push(("If-None-Match".to_owned(), etag.to_owned()));
    }
    Ok(out)
}

/// Pinned HTTPS/1.1 transport for one paired installation (`PeerTransport`).
#[derive(Clone)]
pub struct PeerTransport {
    trust: PeerTrust,
    lookup: LookupFn,
}

impl PeerTransport {
    /// Creates a new transport validating `trust`.
    pub fn new(trust: PeerTrust) -> Result<Self, String> {
        Self::with_lookup(trust, system_lookup())
    }

    /// Creates a transport with a custom DNS resolver (e.g. [`crate::lan_addresses::PeerLanAddresses::lookup_for`]).
    pub fn with_lookup(trust: PeerTrust, lookup: LookupFn) -> Result<Self, String> {
        let trust = validate_peer_trust(&trust)?;
        Ok(Self { trust, lookup })
    }

    /// The validated trust anchor.
    pub fn trust(&self) -> &PeerTrust {
        &self.trust
    }

    /// Performs a JSON request returning `ETag` and `304 Not Modified` metadata (`jsonResponse`).
    pub async fn json_response(&self, input: PeerRequest) -> Result<PeerJsonResponse, PeerTransportError> {
        match self.execute(input, ReadMode::Json, None).await? {
            TransportResponse::Json(response) => Ok(response),
            _ => Err(PeerTransportError::new(PeerTransportErrorCode::InvalidResponse, None, None, None, None, None)),
        }
    }

    /// Performs a JSON request (returning `Value::Null` on 204 No Content, rejecting 304).
    pub async fn json(&self, input: PeerRequest) -> Result<Value, PeerTransportError> {
        match self.json_response(input).await? {
            PeerJsonResponse::NotModified { .. } => Err(invalid_response_error(304)),
            PeerJsonResponse::Modified { value, .. } => Ok(value),
        }
    }

    /// Performs a bounded binary image download.
    pub async fn binary(&self, input: PeerRequest) -> Result<PeerBinary, PeerTransportError> {
        match self.execute(input, ReadMode::Binary, None).await? {
            TransportResponse::Binary(bin) => Ok(bin),
            _ => Err(PeerTransportError::new(PeerTransportErrorCode::InvalidResponse, None, None, None, None, None)),
        }
    }

    /// Opens an SSE stream, invoking `on_frame` for each non-comment frame until EOF or the
    /// 5-minute session cap.
    pub async fn events<F>(&self, input: PeerRequest, mut on_frame: F) -> Result<PeerStreamEnd, PeerTransportError>
    where
        F: FnMut(&str) + Send,
    {
        match self.execute(input, ReadMode::Events, Some(&mut on_frame)).await? {
            TransportResponse::Events(end) => Ok(end),
            _ => Err(PeerTransportError::new(PeerTransportErrorCode::InvalidResponse, None, None, None, None, None)),
        }
    }

    async fn execute<'a>(
        &self,
        input: PeerRequest,
        mode: ReadMode,
        on_frame: Option<&'a mut (dyn FnMut(&str) + Send)>,
    ) -> Result<TransportResponse, PeerTransportError> {
        let streaming = matches!(mode, ReadMode::Events);
        let target = peer_request_url(&self.trust.endpoint, &input.path).map_err(|_| {
            PeerTransportError::new(PeerTransportErrorCode::InvalidResponse, None, None, None, None, None)
        })?;
        let mut headers = build_headers(&input, mode).map_err(|_| {
            PeerTransportError::new(PeerTransportErrorCode::InvalidResponse, None, None, None, None, None)
        })?;
        let body_bytes: Option<Vec<u8>> = if let Some(raw) = &input.raw_body {
            let valid_name = (1..=2048).contains(&raw.encoded_name.len())
                && raw
                    .encoded_name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'%' | b'.' | b'_' | b'~' | b'-'));
            if input.body.is_some()
                || !matches!(raw.content_type.as_str(), "image/png" | "image/jpeg")
                || !valid_name
                || raw.data.is_empty()
            {
                return Err(PeerTransportError::new(
                    PeerTransportErrorCode::RequestFailed,
                    None,
                    Some(PeerRemoteError {
                        code: "invalid_request".to_owned(),
                        retryable: false,
                        message: Some("Invalid peer picture upload.".to_owned()),
                        details: None,
                    }),
                    None,
                    None,
                    None,
                ));
            }
            Some(raw.data.clone())
        } else {
            input.body.as_ref().map(|v| aiden_json::to_string(v).into_bytes())
        };

        let max_body_bytes = input.max_body_bytes.unwrap_or(MAX_JSON_BYTES).min(MAX_PEER_UPLOAD_BYTES);
        if let Some(bytes) = &body_bytes {
            if bytes.len() > max_body_bytes {
                return Err(PeerTransportError::new(
                    PeerTransportErrorCode::RequestFailed,
                    None,
                    Some(PeerRemoteError {
                        code: "payload_too_large".to_owned(),
                        retryable: false,
                        message: Some("Peer request is too large.".to_owned()),
                        details: None,
                    }),
                    None,
                    None,
                    None,
                ));
            }
            let ct = input.raw_body.as_ref().map_or("application/json", |r| r.content_type.as_str());
            headers.push(("Content-Type".to_owned(), ct.to_owned()));
            headers.push(("Content-Length".to_owned(), bytes.len().to_string()));
        }
        if let Some(raw) = &input.raw_body {
            headers.push(("Aiden-Attachment-Name".to_owned(), raw.encoded_name.clone()));
        }
        if input.signal.as_ref().is_some_and(CancellationToken::is_cancelled) {
            return Err(PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None));
        }

        let deadline_ms = if !streaming {
            input.timeout_ms.map_or(DEADLINE_MS, |ms| ms.clamp(1, MAX_PEER_TIMEOUT_MS))
        } else {
            DEADLINE_MS
        };
        let deadline = Duration::from_millis(deadline_ms);

        let host_raw = target.host_str().unwrap_or_default();
        let host = host_raw.trim_start_matches('[').trim_end_matches(']');
        let port = target.port().unwrap_or(443);
        let socket_addrs = resolve_socket_addrs(host, port, &self.lookup)?;

        let ca_der = self
            .trust
            .ca_certificate_der_base64
            .as_deref()
            .map(|b64| base64::engine::general_purpose::STANDARD.decode(b64).unwrap_or_default());
        let base_verifier = build_webpki_verifier(ca_der.as_deref()).map_err(|_| {
            PeerTransportError::new(
                PeerTransportErrorCode::Unavailable,
                None,
                None,
                Some(PeerConnectionFailure::Tls),
                None,
                None,
            )
        })?;
        let identity_mismatch = Arc::new(Mutex::new(false));
        let verifier = Arc::new(PinnedServerVerifier {
            inner: base_verifier,
            expected_spki: self.trust.server_spki_sha256.clone(),
            identity_mismatch: Arc::clone(&identity_mismatch),
        });
        let mut tls_config = ClientConfig::builder_with_provider(Arc::new(aiden_remote_tls::ring_provider()))
            .with_safe_default_protocol_versions()
            .map_err(|_| {
                PeerTransportError::new(
                    PeerTransportErrorCode::Unavailable,
                    None,
                    None,
                    Some(PeerConnectionFailure::Tls),
                    None,
                    None,
                )
            })?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth();
        tls_config.alpn_protocols = vec![b"http/1.1".to_vec()];
        let connector = TlsConnector::from(Arc::new(tls_config));
        let server_name = ServerName::try_from(host.to_owned()).map_err(|_| {
            PeerTransportError::new(
                PeerTransportErrorCode::Unavailable,
                None,
                None,
                Some(PeerConnectionFailure::InvalidResponse),
                None,
                None,
            )
        })?;

        let cancel = input.signal.clone().unwrap_or_default();
        let connect_timeout = if streaming { Duration::from_secs(60) } else { deadline };
        let tls_stream = run_with_timeout_and_cancel(connect_timeout, &cancel, async {
            let tcp = connect_tcp(&socket_addrs).await?;
            connector.connect(server_name, tcp).await.map_err(|err| tls_connect_error(&err, &identity_mismatch))
        })
        .await?;

        let method = input.method.as_deref().unwrap_or("GET");
        let path_and_query = match target.query() {
            Some(q) => format!("{}?{q}", target.path()),
            None => target.path().to_owned(),
        };
        let host_header = match target.port() {
            Some(p) => format!("{host_raw}:{p}"),
            None => host_raw.to_owned(),
        };
        let mut req_buf = format!("{method} {path_and_query} HTTP/1.1\r\nHost: {host_header}\r\nConnection: close\r\n");
        for (k, v) in &headers {
            req_buf.push_str(&format!("{k}: {v}\r\n"));
        }
        req_buf.push_str("\r\n");

        let mut reader = BufReader::new(tls_stream);
        let session_sleep = tokio::time::sleep(Duration::from_millis(PEER_STREAM_SESSION_MS));
        tokio::pin!(session_sleep);

        // Send request + read status line & headers within deadline.
        let (status, resp_headers) = run_with_timeout_and_cancel(deadline, &cancel, async {
            reader.get_mut().write_all(req_buf.as_bytes()).await.map_err(|_| unavailable_error(None))?;
            if let Some(bytes) = &body_bytes {
                reader.get_mut().write_all(bytes).await.map_err(|_| unavailable_error(None))?;
            }
            reader.get_mut().flush().await.map_err(|_| unavailable_error(None))?;
            read_http_head(&mut reader).await
        })
        .await?;

        let raw_encoding = header_lookup(&resp_headers, "content-encoding").map(|enc| enc.trim().to_ascii_lowercase());
        let gzipped = matches!(raw_encoding.as_deref(), Some("gzip" | "x-gzip"));
        if raw_encoding.as_deref().is_some_and(|enc| !enc.is_empty() && enc != "identity")
            && !(gzipped && matches!(mode, ReadMode::Json))
        {
            return Err(invalid_response_error(status));
        }
        let etag = if matches!(mode, ReadMode::Json) {
            parse_response_etag(header_lookup(&resp_headers, "etag"))
        } else {
            None
        };
        let mime =
            header_lookup(&resp_headers, "content-type").and_then(|v| v.split(';').next()).map(str::trim).unwrap_or("");
        let chunked = header_lookup(&resp_headers, "transfer-encoding")
            .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
        let content_length = header_lookup(&resp_headers, "content-length").and_then(|v| v.parse::<usize>().ok());

        if matches!(mode, ReadMode::Json) && status == 304 {
            if input.if_none_match.is_none() {
                return Err(invalid_response_error(304));
            }
            return Ok(TransportResponse::Json(PeerJsonResponse::NotModified { etag }));
        }

        if !(200..300).contains(&status) {
            if mime != "application/json" {
                return Err(peer_status_error(status, None));
            }
            let err_bytes = if gzipped {
                read_bounded_gzip_body(&mut reader, chunked, content_length, MAX_ERROR_BYTES, deadline, &cancel).await
            } else {
                read_bounded_body(&mut reader, chunked, content_length, MAX_ERROR_BYTES, deadline, &cancel).await
            };
            let remote = err_bytes
                .ok()
                .and_then(|b| String::from_utf8(b).ok())
                .and_then(|text| parse_peer_error_envelope(&text));
            return Err(peer_status_error(status, remote));
        }

        let binary_mime = matches!(mime, "image/png" | "image/jpeg");
        if status != 204 {
            let expected_ok = match mode {
                ReadMode::Binary => binary_mime,
                ReadMode::Events => mime == "text/event-stream",
                ReadMode::Json => mime == "application/json",
            };
            if !expected_ok {
                return Err(invalid_response_error(status));
            }
        }

        match mode {
            ReadMode::Json => {
                if status == 204 {
                    return Ok(TransportResponse::Json(PeerJsonResponse::Modified {
                        value: Value::Null,
                        etag,
                        bytes: 0,
                    }));
                }
                let raw = if gzipped {
                    read_bounded_gzip_body(&mut reader, chunked, content_length, MAX_JSON_BYTES, deadline, &cancel)
                        .await
                } else {
                    read_bounded_body(&mut reader, chunked, content_length, MAX_JSON_BYTES, deadline, &cancel).await
                }
                .map_err(|err| map_body_error(err, status))?;
                let bytes = raw.len();
                let text = String::from_utf8(raw).map_err(|_| invalid_response_error(status))?;
                let parsed = aiden_remote_proto::strict_json::parse_remote_json(&text, "peer response")
                    .map_err(|_| invalid_response_error(status))?;
                Ok(TransportResponse::Json(PeerJsonResponse::Modified { value: parsed, etag, bytes }))
            }
            ReadMode::Binary => {
                if status == 204 || mime.is_empty() {
                    return Err(invalid_response_error(status));
                }
                let raw =
                    read_bounded_body(&mut reader, chunked, content_length, MAX_PEER_BINARY_BYTES, deadline, &cancel)
                        .await
                        .map_err(|err| map_body_error(err, status))?;
                Ok(TransportResponse::Binary(PeerBinary { mime_type: mime.to_owned(), data: raw }))
            }
            ReadMode::Events => {
                if let Some(cb) = &input.on_open {
                    let _ignored = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cb()));
                }
                let mut frames = PeerEventFrames::new();
                let mut callback = on_frame;
                let end = read_sse_stream(
                    &mut reader,
                    chunked,
                    content_length,
                    &mut frames,
                    &mut callback,
                    input.on_activity.as_deref(),
                    &cancel,
                    &mut session_sleep,
                    status,
                )
                .await?;
                Ok(TransportResponse::Events(end))
            }
        }
    }
}

enum TransportResponse {
    Json(PeerJsonResponse),
    Binary(PeerBinary),
    Events(PeerStreamEnd),
}

pub(crate) fn resolve_socket_addrs(
    host: &str,
    port: u16,
    lookup: &LookupFn,
) -> Result<Vec<SocketAddr>, PeerTransportError> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let resolved = lookup(host, LookupOptions { all: true, family: None }).map_err(|err: LookupError| {
        PeerTransportError::new(
            PeerTransportErrorCode::Unavailable,
            None,
            None,
            Some(peer_connection_failure(Some(&err.code))),
            None,
            None,
        )
    })?;
    let mut v4 = Vec::new();
    let mut v6 = Vec::new();
    for entry in resolved {
        if let Ok(ip) = entry.address.parse::<IpAddr>() {
            let addr = SocketAddr::new(ip, port);
            if ip.is_ipv4() {
                v4.push(addr);
            } else {
                v6.push(addr);
            }
        }
    }
    v4.extend(v6);
    if v4.is_empty() {
        return Err(PeerTransportError::new(
            PeerTransportErrorCode::Unavailable,
            None,
            None,
            Some(PeerConnectionFailure::Dns),
            None,
            None,
        ));
    }
    Ok(v4)
}

pub(crate) async fn connect_tcp(addrs: &[SocketAddr]) -> Result<TcpStream, PeerTransportError> {
    let mut last_err = None;
    for &addr in addrs {
        match TcpStream::connect(addr).await {
            Ok(stream) => return Ok(stream),
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.map_or_else(
        || {
            PeerTransportError::new(
                PeerTransportErrorCode::Unavailable,
                None,
                None,
                Some(PeerConnectionFailure::Dns),
                None,
                None,
            )
        },
        io_connect_error,
    ))
}

pub(crate) fn io_connect_error(err: std::io::Error) -> PeerTransportError {
    let code = match err.kind() {
        std::io::ErrorKind::ConnectionRefused => Some("ECONNREFUSED"),
        std::io::ErrorKind::TimedOut => Some("ETIMEDOUT"),
        std::io::ErrorKind::HostUnreachable => Some("EHOSTUNREACH"),
        std::io::ErrorKind::NetworkUnreachable => Some("ENETUNREACH"),
        std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted => Some("ECONNRESET"),
        _ => None,
    };
    PeerTransportError::new(
        PeerTransportErrorCode::Unavailable,
        None,
        None,
        Some(peer_connection_failure(code)),
        None,
        None,
    )
}

pub(crate) fn tls_connect_error(err: &std::io::Error, identity_mismatch: &Mutex<bool>) -> PeerTransportError {
    let flagged = *identity_mismatch.lock().unwrap_or_else(PoisonError::into_inner);
    let rustls_identity =
        err.get_ref().and_then(|inner| inner.downcast_ref::<RustlsError>()).is_some_and(is_rustls_identity_error);
    if flagged || rustls_identity {
        return PeerTransportError::new(
            PeerTransportErrorCode::IdentityChanged,
            None,
            None,
            Some(PeerConnectionFailure::Tls),
            Some(PeerIdentityErrorSource::Tls),
            None,
        );
    }
    PeerTransportError::new(
        PeerTransportErrorCode::Unavailable,
        None,
        None,
        Some(PeerConnectionFailure::Tls),
        None,
        None,
    )
}

fn unavailable_error(failure: Option<PeerConnectionFailure>) -> PeerTransportError {
    PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, failure, None, None)
}

fn invalid_response_error(status: u16) -> PeerTransportError {
    PeerTransportError::new(PeerTransportErrorCode::InvalidResponse, Some(status), None, None, None, None)
}

fn map_body_error(err: BodyReadError, status: u16) -> PeerTransportError {
    match err {
        BodyReadError::Timeout => unavailable_error(Some(PeerConnectionFailure::Timeout)),
        BodyReadError::Cancelled | BodyReadError::Io => unavailable_error(None),
        BodyReadError::TooLarge | BodyReadError::Malformed => invalid_response_error(status),
    }
}

pub(crate) async fn run_with_timeout_and_cancel<F, T>(
    timeout: Duration,
    cancel: &CancellationToken,
    fut: F,
) -> Result<T, PeerTransportError>
where
    F: std::future::Future<Output = Result<T, PeerTransportError>>,
{
    tokio::select! {
        () = cancel.cancelled() => Err(unavailable_error(None)),
        () = tokio::time::sleep(timeout) => Err(unavailable_error(Some(PeerConnectionFailure::Timeout))),
        result = fut => result,
    }
}

pub(crate) fn header_lookup<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

pub(crate) async fn read_http_head<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
) -> Result<(u16, Vec<(String, String)>), PeerTransportError> {
    let mut status_line = String::new();
    let n = reader.read_line(&mut status_line).await.map_err(|_| unavailable_error(None))?;
    if n == 0 {
        return Err(unavailable_error(None));
    }
    let status = status_line.split_whitespace().nth(1).and_then(|s| s.parse::<u16>().ok()).ok_or_else(|| {
        PeerTransportError::new(PeerTransportErrorCode::InvalidResponse, None, None, None, None, None)
    })?;
    let mut headers = Vec::new();
    let mut header_bytes = status_line.len();
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line).await.map_err(|_| unavailable_error(None))?;
        if read == 0 {
            return Err(unavailable_error(None));
        }
        header_bytes += read;
        if header_bytes > 64 * 1024 {
            return Err(invalid_response_error(status));
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
        }
    }
    Ok((status, headers))
}

pub(crate) enum BodyReadError {
    Timeout,
    Cancelled,
    Io,
    TooLarge,
    Malformed,
}

pub(crate) async fn read_bounded_body<R: AsyncBufReadExt + AsyncReadExt + Unpin>(
    reader: &mut R,
    chunked: bool,
    content_length: Option<usize>,
    limit: usize,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, BodyReadError> {
    tokio::select! {
        () = cancel.cancelled() => Err(BodyReadError::Cancelled),
        () = tokio::time::sleep(timeout) => Err(BodyReadError::Timeout),
        res = read_bounded_body_inner(reader, chunked, content_length, limit) => res,
    }
}

async fn read_bounded_body_inner<R: AsyncBufReadExt + AsyncReadExt + Unpin>(
    reader: &mut R,
    chunked: bool,
    content_length: Option<usize>,
    limit: usize,
) -> Result<Vec<u8>, BodyReadError> {
    let mut out = Vec::new();
    if chunked {
        loop {
            let mut line = String::new();
            let n = reader.read_line(&mut line).await.map_err(|_| BodyReadError::Io)?;
            if n == 0 {
                return Err(BodyReadError::Malformed);
            }
            let hex = line.trim().split(';').next().unwrap_or("");
            let size = usize::from_str_radix(hex, 16).map_err(|_| BodyReadError::Malformed)?;
            if size == 0 {
                // Consume trailing CRLF/trailers.
                let mut trailer = String::new();
                let _ignored = reader.read_line(&mut trailer).await;
                break;
            }
            if out.len().saturating_add(size) > limit {
                return Err(BodyReadError::TooLarge);
            }
            let start = out.len();
            out.resize(start + size, 0);
            reader.read_exact(&mut out[start..]).await.map_err(|_| BodyReadError::Io)?;
            let mut crlf = [0u8; 2];
            reader.read_exact(&mut crlf).await.map_err(|_| BodyReadError::Io)?;
        }
        return Ok(out);
    }
    if let Some(len) = content_length {
        if len > limit {
            return Err(BodyReadError::TooLarge);
        }
        out.resize(len, 0);
        reader.read_exact(&mut out).await.map_err(|_| BodyReadError::Io)?;
        return Ok(out);
    }
    let mut buf = [0u8; 8192];
    loop {
        let n = reader.read(&mut buf).await.map_err(|_| BodyReadError::Io)?;
        if n == 0 {
            break;
        }
        if out.len().saturating_add(n) > limit {
            return Err(BodyReadError::TooLarge);
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
async fn read_sse_stream<'a, R: AsyncBufReadExt + AsyncReadExt + Unpin>(
    reader: &mut R,
    chunked: bool,
    content_length: Option<usize>,
    frames: &mut PeerEventFrames,
    on_frame: &mut Option<&'a mut (dyn FnMut(&str) + Send)>,
    on_activity: Option<&(dyn Fn() + Send + Sync)>,
    cancel: &CancellationToken,
    session_sleep: &mut std::pin::Pin<&mut tokio::time::Sleep>,
    status: u16,
) -> Result<PeerStreamEnd, PeerTransportError> {
    let mut frame_deadline = tokio::time::Instant::now() + Duration::from_millis(DEADLINE_MS);
    let mut remaining_cl = content_length;
    let mut chunk_rem: usize = 0;
    let mut need_chunk_crlf = false;
    let mut buf = [0u8; 8192];

    loop {
        if chunked && chunk_rem == 0 {
            if need_chunk_crlf {
                let mut crlf = [0u8; 2];
                let res = tokio::select! {
                    () = cancel.cancelled() => return Err(unavailable_error(None)),
                    () = session_sleep.as_mut() => return Ok(PeerStreamEnd { reason: PeerStreamEndReason::Capped }),
                    () = tokio::time::sleep_until(frame_deadline) => {
                        return Err(unavailable_error(Some(PeerConnectionFailure::Timeout)));
                    }
                    r = reader.read_exact(&mut crlf) => r,
                };
                if res.is_err() {
                    return Err(unavailable_error(None));
                }
            }
            let mut size_line = String::new();
            let res = tokio::select! {
                () = cancel.cancelled() => return Err(unavailable_error(None)),
                () = session_sleep.as_mut() => return Ok(PeerStreamEnd { reason: PeerStreamEndReason::Capped }),
                () = tokio::time::sleep_until(frame_deadline) => {
                    return Err(unavailable_error(Some(PeerConnectionFailure::Timeout)));
                }
                r = reader.read_line(&mut size_line) => r,
            };
            let n = res.map_err(|_| unavailable_error(None))?;
            if n == 0 {
                break;
            }
            let hex = size_line.trim().split(';').next().unwrap_or("");
            let size = usize::from_str_radix(hex, 16).map_err(|_| invalid_response_error(status))?;
            if size == 0 {
                break;
            }
            chunk_rem = size;
            need_chunk_crlf = true;
        }

        let max_read = if chunked {
            chunk_rem.min(buf.len())
        } else if let Some(rem) = remaining_cl {
            if rem == 0 {
                break;
            }
            rem.min(buf.len())
        } else {
            buf.len()
        };

        let n = tokio::select! {
            () = cancel.cancelled() => return Err(unavailable_error(None)),
            () = session_sleep.as_mut() => return Ok(PeerStreamEnd { reason: PeerStreamEndReason::Capped }),
            () = tokio::time::sleep_until(frame_deadline) => {
                return Err(unavailable_error(Some(PeerConnectionFailure::Timeout)));
            }
            r = reader.read(&mut buf[..max_read]) => r.map_err(|_| unavailable_error(None))?,
        };
        if n == 0 {
            break;
        }
        if chunked {
            chunk_rem -= n;
        } else if let Some(rem) = remaining_cl.as_mut() {
            *rem -= n;
        }
        let mut boundary_hit = false;
        let mut emit = |frame: &str| {
            if let Some(cb) = on_frame.as_mut() {
                cb(frame);
            }
        };
        let mut boundary = || {
            boundary_hit = true;
            if let Some(cb) = on_activity {
                let _ignored = std::panic::catch_unwind(std::panic::AssertUnwindSafe(cb));
            }
        };
        frames.push(&buf[..n], &mut emit, &mut boundary).map_err(|_| invalid_response_error(status))?;
        if boundary_hit {
            frame_deadline = tokio::time::Instant::now() + Duration::from_millis(DEADLINE_MS);
        }
    }

    frames.end().map_err(|_| invalid_response_error(status))?;
    Ok(PeerStreamEnd { reason: PeerStreamEndReason::Eof })
}
