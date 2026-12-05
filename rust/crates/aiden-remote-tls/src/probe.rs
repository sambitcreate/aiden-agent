//! TLS endpoint probe (`fetchTlsServerSpkiSha256`) and failure classification
//! (`classifyAidenRemoteTlsEndpointFailure`) with the existing user-visible copy.

use std::io::{ErrorKind, Read as _, Write as _};
use std::net::{TcpStream, ToSocketAddrs as _};
use std::sync::Arc;
use std::time::Duration;

use rustls_pki_types::ServerName;

use crate::cert::parse_certificate_der;

/// How long the probe waits for each connect, read and write.
pub const TLS_PROBE_TIMEOUT_MS: u64 = 5_000;

const INVALID_ENDPOINT: &str = "The Tailscale DNS name is invalid.";
const TIMED_OUT: &str = "The Tailscale HTTPS endpoint did not respond. Confirm Serve still points at this Aiden profile, then try pairing again.";
const UNREACHABLE: &str =
    "Aiden couldn't reach the Tailscale HTTPS endpoint. Confirm Tailscale is connected and the Serve route is current.";
const UNTRUSTED: &str =
    "The Tailscale HTTPS certificate could not be verified. Check HTTPS on this Tailscale name, then try again.";

/// `AidenRemoteTlsEndpointErrorCode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsEndpointErrorCode {
    /// `timed_out`.
    TimedOut,
    /// `unreachable`.
    Unreachable,
    /// `untrusted`.
    Untrusted,
    /// `invalid_endpoint`.
    InvalidEndpoint,
}

impl TlsEndpointErrorCode {
    /// The wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TimedOut => "timed_out",
            Self::Unreachable => "unreachable",
            Self::Untrusted => "untrusted",
            Self::InvalidEndpoint => "invalid_endpoint",
        }
    }
}

/// `AidenRemoteTlsEndpointError`: a classified failure with its user-visible copy.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct TlsEndpointError {
    /// Stable code.
    pub code: TlsEndpointErrorCode,
    /// User-visible message.
    pub message: String,
}

impl TlsEndpointError {
    /// A classified error.
    pub fn new(code: TlsEndpointErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }

    fn of(code: TlsEndpointErrorCode) -> Self {
        let message = match code {
            TlsEndpointErrorCode::TimedOut => TIMED_OUT,
            TlsEndpointErrorCode::Unreachable => UNREACHABLE,
            TlsEndpointErrorCode::Untrusted => UNTRUSTED,
            TlsEndpointErrorCode::InvalidEndpoint => INVALID_ENDPOINT,
        };
        Self::new(code, message)
    }
}

/// An unclassified failure: the Node-style `code` (`ECONNREFUSED`, `ERR_TLS_…`, may be empty)
/// and message, or an already classified error (classification keeps it as is).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeFailure {
    /// A raw failure.
    Raw {
        /// Node-style error code, or empty.
        code: String,
        /// Error message.
        message: String,
    },
    /// Already classified.
    Classified(TlsEndpointError),
}

impl ProbeFailure {
    /// A raw failure.
    pub fn raw(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Raw { code: code.into(), message: message.into() }
    }
}

const UNREACHABLE_SYSTEM_CODES: [&str; 7] =
    ["ECONNREFUSED", "ECONNRESET", "EHOSTUNREACH", "ENETUNREACH", "ENOTFOUND", "EPIPE", "ETIMEDOUT"];

/// `classifyAidenRemoteTlsEndpointFailure`.
pub fn classify_tls_endpoint_failure(failure: ProbeFailure) -> TlsEndpointError {
    let (code, message) = match failure {
        ProbeFailure::Classified(error) => return error,
        ProbeFailure::Raw { code, message } => (code, message),
    };
    if code == "ERR_INVALID_ARG" || message.contains("TLS endpoint is invalid") {
        return TlsEndpointError::of(TlsEndpointErrorCode::InvalidEndpoint);
    }
    if message.to_lowercase().contains("timed out") || code == "ETIMEDOUT" {
        return TlsEndpointError::of(TlsEndpointErrorCode::TimedOut);
    }
    if UNREACHABLE_SYSTEM_CODES.contains(&code.as_str())
        || ["ECONNREFUSED", "ENOTFOUND", "EHOSTUNREACH", "ENETUNREACH", "ECONNRESET"]
            .iter()
            .any(|needle| message.contains(needle))
    {
        return TlsEndpointError::of(TlsEndpointErrorCode::Unreachable);
    }
    // /certificate|UNABLE_TO_VERIFY|CERT_|ERR_TLS|altname|self[- ]signed/iu over "code message".
    let combined = format!("{code} {message}").to_lowercase();
    if ["certificate", "unable_to_verify", "cert_", "err_tls", "altname", "self-signed", "self signed"]
        .iter()
        .any(|needle| combined.contains(needle))
        || message.contains("has no certificate")
    {
        return TlsEndpointError::of(TlsEndpointErrorCode::Untrusted);
    }
    TlsEndpointError::of(TlsEndpointErrorCode::Unreachable)
}

/// The probe's input check: a lowercase DNS-style host and a port in 1..=65535. Fails before any
/// socket is opened.
pub fn validate_tls_endpoint(hostname: &str, port: u32) -> Result<(), TlsEndpointError> {
    let bytes = hostname.as_bytes();
    let host_ok = !bytes.is_empty()
        && bytes[0].is_ascii_lowercase() | bytes[0].is_ascii_digit()
        && bytes[bytes.len() - 1].is_ascii_lowercase() | bytes[bytes.len() - 1].is_ascii_digit()
        && bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'.' || *b == b'-');
    if !host_ok || !(1..=65_535).contains(&port) {
        return Err(TlsEndpointError::of(TlsEndpointErrorCode::InvalidEndpoint));
    }
    Ok(())
}

fn io_code(error: &std::io::Error) -> &'static str {
    match error.kind() {
        ErrorKind::ConnectionRefused => "ECONNREFUSED",
        ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted => "ECONNRESET",
        ErrorKind::HostUnreachable => "EHOSTUNREACH",
        ErrorKind::NetworkUnreachable => "ENETUNREACH",
        ErrorKind::BrokenPipe => "EPIPE",
        ErrorKind::TimedOut | ErrorKind::WouldBlock => "ETIMEDOUT",
        _ => "",
    }
}

fn io_failure(error: &std::io::Error) -> ProbeFailure {
    if let Some(tls) = error.get_ref().and_then(|inner| inner.downcast_ref::<rustls::Error>()) {
        return ProbeFailure::raw("ERR_TLS_CERT", format!("certificate: {tls}"));
    }
    ProbeFailure::raw(io_code(error), error.to_string())
}

/// `fetchTlsServerSpkiSha256`: connect with the system trust store (the ring provider through
/// `aiden-net-trust`), verify the certificate for `hostname`, and return the leaf's pin.
/// Network only on the person's explicit pairing action (Tailscale).
pub fn fetch_tls_server_spki_sha256(hostname: &str, port: u32) -> Result<String, TlsEndpointError> {
    validate_tls_endpoint(hostname, port)?;
    probe(hostname, port).map_err(classify_tls_endpoint_failure)
}

fn probe(hostname: &str, port: u32) -> Result<String, ProbeFailure> {
    let timeout = Duration::from_millis(TLS_PROBE_TIMEOUT_MS);
    let port = u16::try_from(port).map_err(|_| ProbeFailure::raw("ERR_INVALID_ARG", "TLS endpoint is invalid"))?;
    let addresses = (hostname, port)
        .to_socket_addrs()
        .map_err(|e| ProbeFailure::raw("ENOTFOUND", format!("getaddrinfo ENOTFOUND {hostname}: {e}")))?;
    let mut last = ProbeFailure::raw("ENOTFOUND", format!("getaddrinfo ENOTFOUND {hostname}"));
    let mut socket = None;
    for address in addresses {
        match TcpStream::connect_timeout(&address, timeout) {
            Ok(stream) => {
                socket = Some(stream);
                break;
            }
            Err(error) => last = io_failure(&error),
        }
    }
    let socket = socket.ok_or(last)?;
    socket.set_read_timeout(Some(timeout)).map_err(|e| io_failure(&e))?;
    socket.set_write_timeout(Some(timeout)).map_err(|e| io_failure(&e))?;
    let config = aiden_net_trust::rustls_client_config()
        .ok_or_else(|| ProbeFailure::raw("ERR_TLS_CERT", "certificate store is unavailable"))?;
    let name = ServerName::try_from(hostname.to_owned())
        .map_err(|_| ProbeFailure::raw("ERR_INVALID_ARG", "TLS endpoint is invalid"))?;
    let connection = rustls::ClientConnection::new(Arc::clone(&config), name)
        .map_err(|e| ProbeFailure::raw("ERR_TLS", e.to_string()))?;
    let mut stream = rustls::StreamOwned::new(connection, socket);
    while stream.conn.is_handshaking() {
        stream.conn.complete_io(&mut stream.sock).map_err(|e| io_failure(&e))?;
    }
    let leaf = stream
        .conn
        .peer_certificates()
        .and_then(|chain| chain.first())
        .ok_or_else(|| ProbeFailure::Classified(TlsEndpointError::of(TlsEndpointErrorCode::Untrusted)))?;
    let parsed = parse_certificate_der(leaf.as_ref(), "endpoint")
        .map_err(|_| ProbeFailure::Classified(TlsEndpointError::of(TlsEndpointErrorCode::Untrusted)))?;
    stream.conn.send_close_notify();
    let _flushed = stream.flush();
    let mut sink = [0_u8; 1];
    let _drained = stream.read(&mut sink);
    Ok(parsed.spki_pin)
}
