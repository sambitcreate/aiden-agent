//! Owned Gemini Live WebSocket connector (port of `main/services/gemini-live/owned-sdk-connector.ts`).
//!
//! Pure-Rust RFC 6455 client over TLS (plain text only to a loopback host) with a
//! validated, bounded upgrade, fixed content-free error classification, a raw
//! message size cap across fragments, a non-recursive JSON depth guard, a bounded
//! outgoing queue, and `AbortSignal` teardown.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use aiden_json::{Object, Value};
use regex::Regex;
use sha1::Digest as _;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};

use crate::b64;
use crate::gemini_live::protocol::{
    GeminiLiveConnectionError, GeminiLiveConnectionErrorCode, GeminiLiveConnector, GeminiLiveWireSession,
    LiveConnectError, LiveConnectParams, LiveWireCallbacks,
};

/// Maximum raw WebSocket payload bytes accepted from the wire (1 MiB).
pub const GEMINI_LIVE_MAX_RAW_WEBSOCKET_PAYLOAD_BYTES: usize = 1_048_576;

/// The Gemini Developer API host the pinned SDK uses when no base URL is set.
pub const GEMINI_LIVE_DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com";
/// The API version the pinned SDK uses when none is set.
pub const GEMINI_LIVE_DEFAULT_API_VERSION: &str = "v1beta";

const MAX_JSON_NESTING_DEPTH: usize = 128;
/// Upgrade response head cap (Node's default HTTP header limit).
const MAX_UPGRADE_HEAD_BYTES: u64 = 16 * 1_024;
/// Frames that may wait for the socket; a stalled peer fails the call instead of growing memory.
const MAX_QUEUED_OUTGOING_FRAMES: usize = 512;
const CLOSE_FLUSH_TIMEOUT: Duration = Duration::from_secs(2);
const WEBSOCKET_ACCEPT_GUID: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// Options for [`create_owned_google_genai_connector`].
#[derive(Clone)]
pub struct OwnedGoogleGenAiConnectorOptions {
    /// API key sent on the query string.
    pub api_key: String,
    /// API version (empty means `"v1beta"`).
    pub api_version: String,
    /// Base URL (empty means Google's). Plain `http:`/`ws:` is accepted for loopback hosts only.
    pub base_url: String,
}

impl std::fmt::Debug for OwnedGoogleGenAiConnectorOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OwnedGoogleGenAiConnectorOptions")
            .field("api_key", &"[redacted]")
            .field("api_version", &self.api_version)
            .field("base_url", &self.base_url)
            .finish()
    }
}

fn network_error() -> GeminiLiveConnectionError {
    GeminiLiveConnectionError { code: GeminiLiveConnectionErrorCode::Network }
}

fn pattern(source: &str) -> Regex {
    Regex::new(source).unwrap_or_else(|_| unreachable!("fixed classification pattern"))
}

static AUTHENTICATION: LazyLock<Regex> =
    LazyLock::new(|| pattern("api.?key|unauthenticated|permission.?denied|credential|reported as leaked|blocked"));
static POLICY_AUTHENTICATION: LazyLock<Regex> = LazyLock::new(|| pattern("access|authoriz"));
static QUOTA: LazyLock<Regex> = LazyLock::new(|| pattern("quota|resource.?exhausted|rate.?limit|billing"));
static MODEL_UNAVAILABLE: LazyLock<Regex> =
    LazyLock::new(|| pattern("model[^.]{0,80}(?:not found|unavailable|unsupported)|not found"));
static UNSUPPORTED: LazyLock<Regex> =
    LazyLock::new(|| pattern("not implemented|not supported|not enabled|invalid[ _]argument|failed[ _]precondition"));
static SERVICE_UNAVAILABLE: LazyLock<Regex> =
    LazyLock::new(|| pattern("service.?unavailable|internal|deadline|temporar"));

/// Collapses provider close codes and reasons to fixed content-free categories.
pub fn classify_gemini_live_connection_failure(close_code: Option<u16>, reason: &str) -> GeminiLiveConnectionErrorCode {
    let normalized = reason.to_lowercase();
    if AUTHENTICATION.is_match(&normalized) || (close_code == Some(1008) && POLICY_AUTHENTICATION.is_match(&normalized))
    {
        return GeminiLiveConnectionErrorCode::Authentication;
    }
    if QUOTA.is_match(&normalized) {
        return GeminiLiveConnectionErrorCode::Quota;
    }
    if MODEL_UNAVAILABLE.is_match(&normalized) {
        return GeminiLiveConnectionErrorCode::ModelUnavailable;
    }
    if UNSUPPORTED.is_match(&normalized) {
        return GeminiLiveConnectionErrorCode::UnsupportedConfiguration;
    }
    if SERVICE_UNAVAILABLE.is_match(&normalized) || close_code == Some(1011) {
        return GeminiLiveConnectionErrorCode::ServiceUnavailable;
    }
    GeminiLiveConnectionErrorCode::Network
}

/// Collapses HTTP upgrade status codes to fixed content-free categories.
pub fn classify_gemini_live_upgrade_failure(status_code: Option<u16>) -> GeminiLiveConnectionErrorCode {
    match status_code {
        Some(401 | 403) => GeminiLiveConnectionErrorCode::Authentication,
        Some(429) => GeminiLiveConnectionErrorCode::Quota,
        Some(code) if code >= 500 => GeminiLiveConnectionErrorCode::ServiceUnavailable,
        Some(400) => GeminiLiveConnectionErrorCode::UnsupportedConfiguration,
        _ => GeminiLiveConnectionErrorCode::Network,
    }
}

fn exceeds_json_depth(text: &str, max_depth: usize) -> bool {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for byte in text.bytes() {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth += 1;
                if depth > max_depth {
                    return true;
                }
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
    }
    false
}

fn provider_error_classification_text(error: &Value) -> String {
    let Some(obj) = error.as_object() else { return String::new() };
    let mut parts = Vec::new();
    for key in ["code", "status", "message"] {
        match obj.get(key) {
            Some(Value::String(s)) => parts.push(s.as_str().chars().take(1_024).collect::<String>()),
            Some(Value::Number(n)) => parts.push(format!("{n}")),
            _ => {}
        }
    }
    parts.join(" ")
}

fn random_bytes<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(|_| "No secure random source.".to_owned())?;
    Ok(bytes)
}

/// Encodes one final client frame, masked with a fresh random key (RFC 6455 §5.3).
fn encode_client_frame(opcode: u8, payload: &[u8]) -> Result<Vec<u8>, String> {
    let key = random_bytes::<4>()?;
    let mut out = Vec::with_capacity(payload.len() + 14);
    out.push(0x80 | (opcode & 0x0f));
    let len = payload.len();
    if len <= 125 {
        out.push(0x80 | len as u8);
    } else if len <= 65_535 {
        out.push(0x80 | 126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(0x80 | 127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    out.extend_from_slice(&key);
    out.extend(payload.iter().enumerate().map(|(index, byte)| byte ^ key[index & 3]));
    Ok(out)
}

const OP_CONTINUATION: u8 = 0x0;
const OP_TEXT: u8 = 0x1;
const OP_BINARY: u8 = 0x2;
const OP_CLOSE: u8 = 0x8;
const OP_PING: u8 = 0x9;
const OP_PONG: u8 = 0xA;

/// Reads server frames and reassembles fragmented messages under one size cap.
struct MessageReader<R> {
    reader: R,
    max_payload: usize,
    fragments: Option<Vec<u8>>,
}

/// One whole message or control frame.
enum Incoming {
    Message(Vec<u8>),
    Ping(Vec<u8>),
    Close(Option<u16>, String),
}

/// The wire ended or broke the protocol; nothing about why leaves this module.
struct WireBroken;

impl<R: AsyncRead + Unpin> MessageReader<R> {
    fn new(reader: R, max_payload: usize) -> Self {
        Self { reader, max_payload, fragments: None }
    }

    async fn exact<const N: usize>(&mut self) -> Result<[u8; N], WireBroken> {
        let mut bytes = [0u8; N];
        self.reader.read_exact(&mut bytes).await.map_err(|_| WireBroken)?;
        Ok(bytes)
    }

    async fn next(&mut self) -> Result<Incoming, WireBroken> {
        loop {
            let [first, second] = self.exact::<2>().await?;
            let fin = first & 0x80 != 0;
            let opcode = first & 0x0f;
            // No extension is negotiated, and a server never masks (RFC 6455 §5.1, §5.2).
            if first & 0x70 != 0 || second & 0x80 != 0 {
                return Err(WireBroken);
            }
            let len = match second & 0x7f {
                126 => u64::from(u16::from_be_bytes(self.exact::<2>().await?)),
                127 => u64::from_be_bytes(self.exact::<8>().await?),
                short => u64::from(short),
            };
            let control = opcode & 0x8 != 0;
            if control && (!fin || len > 125) {
                return Err(WireBroken);
            }
            let held = self.fragments.as_ref().map_or(0, Vec::len);
            let room = if control { self.max_payload } else { self.max_payload.saturating_sub(held) };
            let len = usize::try_from(len).map_err(|_| WireBroken)?;
            if len > room {
                return Err(WireBroken);
            }
            let mut payload = vec![0u8; len];
            self.reader.read_exact(&mut payload).await.map_err(|_| WireBroken)?;
            match opcode {
                OP_TEXT | OP_BINARY => {
                    if self.fragments.is_some() {
                        return Err(WireBroken);
                    }
                    if fin {
                        return Ok(Incoming::Message(payload));
                    }
                    self.fragments = Some(payload);
                }
                OP_CONTINUATION => {
                    let mut whole = self.fragments.take().ok_or(WireBroken)?;
                    whole.extend_from_slice(&payload);
                    if fin {
                        return Ok(Incoming::Message(whole));
                    }
                    self.fragments = Some(whole);
                }
                OP_CLOSE => {
                    return match payload.as_slice() {
                        [] => Ok(Incoming::Close(None, String::new())),
                        [_] => Err(WireBroken),
                        [high, low, reason @ ..] => Ok(Incoming::Close(
                            Some(u16::from_be_bytes([*high, *low])),
                            String::from_utf8_lossy(reason).into_owned(),
                        )),
                    };
                }
                OP_PING => return Ok(Incoming::Ping(payload)),
                OP_PONG => {}
                _ => return Err(WireBroken),
            }
        }
    }
}

/// Where the socket goes.
#[derive(Debug, PartialEq, Eq)]
struct Endpoint {
    tls: bool,
    /// Host without IPv6 brackets.
    host: String,
    port: u16,
    /// `Host` header value.
    authority: String,
    /// Path before `/ws/...`, without a trailing slash.
    prefix: String,
}

fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<std::net::IpAddr>().is_ok_and(|address| address.is_loopback())
}

/// Parses a base URL. The API key travels in the request line, so plain text is for loopback only.
fn parse_endpoint(base_url: &str) -> Option<Endpoint> {
    let base_url = if base_url.trim().is_empty() { GEMINI_LIVE_DEFAULT_BASE_URL } else { base_url.trim() };
    let (scheme, rest) = base_url.split_once("://")?;
    let tls = match scheme.to_ascii_lowercase().as_str() {
        "https" | "wss" => true,
        "http" | "ws" => false,
        _ => return None,
    };
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let safe = |text: &str| text.bytes().all(|byte| byte.is_ascii_graphic() && !b"?#@\\".contains(&byte));
    if authority.is_empty() || !safe(authority) || !safe(path) {
        return None;
    }
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        (host, if after.is_empty() { None } else { Some(after.strip_prefix(':')?) })
    } else if let Some((host, port)) = authority.split_once(':') {
        (host, Some(port))
    } else {
        (authority, None)
    };
    let port = match port {
        Some(port) => port.parse::<u16>().ok()?,
        None if tls => 443,
        None => 80,
    };
    if host.is_empty() || (!tls && !is_loopback_host(host)) {
        return None;
    }
    let path = path.trim_end_matches('/');
    Some(Endpoint {
        tls,
        host: host.to_owned(),
        port,
        authority: authority.to_owned(),
        prefix: if path.is_empty() { String::new() } else { format!("/{path}") },
    })
}

/// Percent-encodes anything that could end the query value or the request line.
fn encode_query_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/:".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

trait Duplex: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Duplex for T {}

type WireReader = BufReader<tokio::io::ReadHalf<Box<dyn Duplex>>>;
type WireWriter = tokio::io::WriteHalf<Box<dyn Duplex>>;

async fn open_stream(endpoint: &Endpoint) -> Result<Box<dyn Duplex>, GeminiLiveConnectionError> {
    let stream = TcpStream::connect((endpoint.host.as_str(), endpoint.port)).await.map_err(|_| network_error())?;
    drop(stream.set_nodelay(true));
    if !endpoint.tls {
        return Ok(Box::new(stream));
    }
    // The first call reads the system root store from disk.
    let config = tokio::task::spawn_blocking(aiden_net_trust::rustls_client_config)
        .await
        .ok()
        .flatten()
        .ok_or_else(network_error)?;
    let name = rustls_pki_types::ServerName::try_from(endpoint.host.clone()).map_err(|_| network_error())?;
    let stream = tokio_rustls::TlsConnector::from(config).connect(name, stream).await.map_err(|_| network_error())?;
    Ok(Box::new(stream))
}

/// Opens the socket and completes the upgrade, or reports a fixed category.
async fn upgrade(
    endpoint: &Endpoint,
    options: &OwnedGoogleGenAiConnectorOptions,
) -> Result<(WireReader, WireWriter), GeminiLiveConnectionError> {
    let (read_half, mut writer) = tokio::io::split(open_stream(endpoint).await?);
    let key = b64::encode(&random_bytes::<16>().map_err(|_| network_error())?);
    let version = match options.api_version.trim() {
        "" => GEMINI_LIVE_DEFAULT_API_VERSION,
        version => version,
    };
    let request = format!(
        "GET {}/ws/google.ai.generativelanguage.{}.GenerativeService.BidiGenerateContent?key={} HTTP/1.1\r\n\
         Host: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n",
        endpoint.prefix,
        encode_query_value(version),
        encode_query_value(&options.api_key),
        endpoint.authority,
    );
    writer.write_all(request.as_bytes()).await.map_err(|_| network_error())?;
    writer.flush().await.map_err(|_| network_error())?;

    let mut reader = BufReader::new(read_half);
    let mut head = (&mut reader).take(MAX_UPGRADE_HEAD_BYTES);
    let mut lines = Vec::new();
    loop {
        let mut line = Vec::new();
        head.read_until(b'\n', &mut line).await.map_err(|_| network_error())?;
        // End of stream, or the head cap, before the blank line.
        if line.last() != Some(&b'\n') {
            return Err(network_error());
        }
        let line = String::from_utf8_lossy(&line).trim_end().to_owned();
        if lines.is_empty() {
            let status = line.split_whitespace().nth(1).and_then(|status| status.parse::<u16>().ok());
            if status != Some(101) {
                return Err(GeminiLiveConnectionError { code: classify_gemini_live_upgrade_failure(status) });
            }
        } else if line.is_empty() {
            break;
        }
        lines.push(line);
    }
    let header = |name: &str| {
        lines.iter().skip(1).find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.trim().eq_ignore_ascii_case(name).then(|| value.trim())
        })
    };
    let mut accept = sha1::Sha1::new();
    accept.update(key.as_bytes());
    accept.update(WEBSOCKET_ACCEPT_GUID);
    let accepted = header("upgrade").is_some_and(|value| value.eq_ignore_ascii_case("websocket"))
        && header("sec-websocket-accept") == Some(b64::encode(&accept.finalize()).as_str())
        && header("sec-websocket-extensions").is_none()
        && header("sec-websocket-protocol").is_none();
    if accepted { Ok((reader, writer)) } else { Err(network_error()) }
}

enum Outgoing {
    Frame(Vec<u8>),
    Close,
}

/// Writes queued frames. A failed write drops the queue, so the next send fails; the reader
/// is the one that reports a lost socket.
async fn write_frames(mut writer: WireWriter, mut queue: mpsc::Receiver<Outgoing>) {
    while let Some(Outgoing::Frame(frame)) = queue.recv().await {
        if writer.write_all(&frame).await.is_err() || writer.flush().await.is_err() {
            return;
        }
    }
    let goodbye = async {
        if let Ok(frame) = encode_client_frame(OP_CLOSE, &1000u16.to_be_bytes()) {
            drop(writer.write_all(&frame).await);
        }
        drop(writer.shutdown().await);
    };
    drop(tokio::time::timeout(CLOSE_FLUSH_TIMEOUT, goodbye).await);
}

type SetupSender = oneshot::Sender<Result<(), LiveConnectError>>;

/// Delivers server messages until the wire ends, then reports why once.
async fn read_messages(
    reader: WireReader,
    callbacks: LiveWireCallbacks,
    setup: SetupSender,
    queue: mpsc::Sender<Outgoing>,
    closed: Arc<AtomicBool>,
) {
    let mut messages = MessageReader::new(reader, GEMINI_LIVE_MAX_RAW_WEBSOCKET_PAYLOAD_BYTES);
    let mut setup = Some(setup);
    let (error, close) = loop {
        match messages.next().await {
            Ok(Incoming::Message(payload)) => {
                let parsed = String::from_utf8(payload)
                    .ok()
                    .filter(|text| !exceeds_json_depth(text, MAX_JSON_NESTING_DEPTH))
                    .and_then(|text| aiden_json::parse(&text).ok());
                let Some(parsed) = parsed else { break (network_error(), None) };
                if let Some(error) = parsed.get("error") {
                    let code =
                        classify_gemini_live_connection_failure(None, &provider_error_classification_text(error));
                    break (GeminiLiveConnectionError { code }, None);
                }
                let setup_complete = parsed.get("setupComplete").is_some();
                (callbacks.on_message)(parsed);
                if setup_complete && let Some(setup) = setup.take() {
                    drop(setup.send(Ok(())));
                }
            }
            Ok(Incoming::Ping(payload)) => {
                if let Ok(frame) = encode_client_frame(OP_PONG, &payload) {
                    drop(queue.try_send(Outgoing::Frame(frame)));
                }
            }
            Ok(Incoming::Close(code, reason)) => {
                let error = GeminiLiveConnectionError { code: classify_gemini_live_connection_failure(code, &reason) };
                break (error, Some((i32::from(code.unwrap_or(1005)), reason, code == Some(1000))));
            }
            Err(WireBroken) => break (network_error(), Some((1006, String::new(), false))),
        }
    };
    if closed.swap(true, Ordering::SeqCst) {
        return;
    }
    drop(queue.try_send(Outgoing::Close));
    if let Some(setup) = setup.take() {
        drop(setup.send(Err(LiveConnectError::Connection(error.clone()))));
    }
    (callbacks.on_error)(Some(error));
    if let Some((code, reason, clean)) = close {
        (callbacks.on_close)(code, reason, clean);
    }
}

/// Drops both halves of an attempt-owned socket without a closing handshake.
struct SocketTasks {
    reader: tokio::task::AbortHandle,
    writer: tokio::task::AbortHandle,
}

impl SocketTasks {
    fn terminate(&self) {
        self.reader.abort();
        self.writer.abort();
    }
}

struct OwnedWsWireSession {
    queue: mpsc::Sender<Outgoing>,
    closed: Arc<AtomicBool>,
    tasks: Arc<SocketTasks>,
}

impl OwnedWsWireSession {
    fn send_json(&self, member: &str, value: Value) -> Result<(), String> {
        if self.closed.load(Ordering::SeqCst) {
            return Err("The Live WebSocket is not open.".to_owned());
        }
        let mut envelope = Object::new();
        envelope.insert(member, value);
        let frame = encode_client_frame(OP_TEXT, aiden_json::to_string(&Value::Object(envelope)).as_bytes())?;
        self.queue
            .try_send(Outgoing::Frame(frame))
            .map_err(|_| "The Live WebSocket is not accepting messages.".to_owned())
    }
}

impl GeminiLiveWireSession for OwnedWsWireSession {
    fn send_client_content(&self, value: &Value) -> Result<(), String> {
        self.send_json("clientContent", value.clone())
    }

    fn send_realtime_input(&self, value: &Value) -> Result<(), String> {
        self.send_json("realtimeInput", value.clone())
    }

    fn send_tool_response(&self, value: &Value) -> Result<(), String> {
        let mut normalized = value.clone();
        if let Some(object) = normalized.as_object_mut()
            && let Some(response) = object.get("functionResponses").cloned()
            && response.as_object().is_some()
        {
            object.insert("functionResponses", Value::Array(vec![response]));
        }
        self.send_json("toolResponse", normalized)
    }

    fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        self.tasks.reader.abort();
        // A full queue means the peer stopped reading: drop the socket instead of waiting on it.
        if self.queue.try_send(Outgoing::Close).is_err() {
            self.tasks.writer.abort();
        }
    }
}

impl Drop for OwnedWsWireSession {
    fn drop(&mut self) {
        self.close();
    }
}

fn cancellation_error() -> LiveConnectError {
    LiveConnectError::Other("AbortError".to_owned())
}

/// Builds a [`GeminiLiveConnector`] backed by the owned WebSocket transport.
pub fn create_owned_google_genai_connector(options: OwnedGoogleGenAiConnectorOptions) -> GeminiLiveConnector {
    Arc::new(move |params: LiveConnectParams| {
        let options = options.clone();
        Box::pin(async move {
            let signal = params.config.abort_signal.clone();
            if signal.is_aborted() {
                return Err(cancellation_error());
            }
            let endpoint =
                parse_endpoint(&options.base_url).ok_or_else(|| LiveConnectError::Connection(network_error()))?;
            let (reader, writer) = tokio::select! {
                () = signal.cancelled() => return Err(cancellation_error()),
                upgraded = upgrade(&endpoint, &options) => upgraded.map_err(LiveConnectError::Connection)?,
            };
            (params.callbacks.on_open)();

            let (queue, outgoing) = mpsc::channel(MAX_QUEUED_OUTGOING_FRAMES);
            let mut setup = Object::new();
            setup.insert("setup", params.setup_json());
            let setup = encode_client_frame(OP_TEXT, aiden_json::to_string(&Value::Object(setup)).as_bytes())
                .map_err(|_| LiveConnectError::Connection(network_error()))?;
            drop(queue.try_send(Outgoing::Frame(setup)));

            let closed = Arc::new(AtomicBool::new(false));
            let (setup_tx, setup_rx) = oneshot::channel();
            let writer = tokio::spawn(write_frames(writer, outgoing));
            let reader = tokio::spawn(read_messages(
                reader,
                params.callbacks.clone(),
                setup_tx,
                queue.clone(),
                Arc::clone(&closed),
            ));
            let tasks = Arc::new(SocketTasks { reader: reader.abort_handle(), writer: writer.abort_handle() });
            // Owning the session here closes the socket on every early return, a dropped
            // connect future included.
            let session =
                Arc::new(OwnedWsWireSession { queue, closed: Arc::clone(&closed), tasks: Arc::clone(&tasks) });
            signal.on_abort(move || {
                closed.store(true, Ordering::SeqCst);
                tasks.terminate();
            });
            tokio::select! {
                () = signal.cancelled() => Err(cancellation_error()),
                complete = setup_rx => match complete {
                    Ok(Ok(())) => Ok(session as Arc<dyn GeminiLiveWireSession>),
                    Ok(Err(error)) => Err(error),
                    Err(_) => Err(LiveConnectError::Connection(network_error())),
                },
            }
        })
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]
    use super::*;

    fn server_frame(first: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![first, payload.len() as u8];
        out.extend_from_slice(payload);
        out
    }

    async fn read(bytes: Vec<u8>, max: usize) -> Result<Incoming, WireBroken> {
        MessageReader::new(bytes.as_slice(), max).next().await
    }

    #[test]
    fn the_api_key_never_travels_in_plain_text_off_this_computer() {
        let google = parse_endpoint("").unwrap();
        assert!(google.tls);
        assert_eq!((google.host.as_str(), google.port), ("generativelanguage.googleapis.com", 443));
        assert!(parse_endpoint("http://generativelanguage.googleapis.com").is_none());
        assert!(parse_endpoint("ws://10.0.0.4:8080").is_none());
        assert!(parse_endpoint("generativelanguage.googleapis.com").is_none());
        assert!(parse_endpoint("http://127.0.0.1.example.com").is_none());
        assert!(!parse_endpoint("http://127.0.0.1:4000").unwrap().tls);
        assert_eq!(parse_endpoint("ws://[::1]:9").unwrap().host, "::1");
        assert_eq!(parse_endpoint("https://proxy.example/gemini/").unwrap().prefix, "/gemini");
    }

    #[test]
    fn a_key_cannot_add_request_lines_and_debug_hides_it() {
        assert_eq!(encode_query_value("a b\r\nX: 1&y"), "a%20b%0D%0AX:%201%26y");
        let options = OwnedGoogleGenAiConnectorOptions {
            api_key: "SECRET".to_owned(),
            api_version: String::new(),
            base_url: String::new(),
        };
        assert!(!format!("{options:?}").contains("SECRET"));
    }

    #[test]
    fn every_client_frame_has_its_own_mask() {
        let frames: Vec<Vec<u8>> = (0..4).map(|_| encode_client_frame(OP_TEXT, b"hello").unwrap()).collect();
        assert!(frames.iter().any(|frame| frame[2..6] != frames[0][2..6]));
    }

    #[tokio::test]
    async fn fragments_join_around_control_frames_under_one_cap() {
        let mut wire = server_frame(0x01, b"{\"a\":");
        wire.extend(server_frame(0x8A, b""));
        wire.extend(server_frame(0x80, b"1}"));
        assert!(matches!(read(wire.clone(), 64).await, Ok(Incoming::Message(body)) if body == b"{\"a\":1}"));
        assert!(read(wire, 6).await.is_err());
    }

    #[tokio::test]
    async fn protocol_violations_end_the_wire() {
        // Reserved bit, masked server frame, orphan continuation, fragmented ping, unknown opcode, 1-byte close.
        for wire in [
            server_frame(0xC1, b"{}"),
            vec![0x81, 0x82, 0, 0, 0, 0, b'{', b'}'],
            server_frame(0x80, b"{}"),
            server_frame(0x09, b""),
            server_frame(0x83, b""),
            server_frame(0x88, b"x"),
        ] {
            assert!(read(wire, 64).await.is_err());
        }
    }
}
