//! `main/services/mcp-failure-diagnostics.ts`: MCP failures as diagnostic events. A small stable
//! classification of the error (Pi's MCP/OAuth classes and Aiden's own MCP errors and their
//! causes), the server's host for remote servers, and per-(server, failure) coalescing so a
//! failing server writes one line per window instead of several per second.
//!
//! Only fixed vocabularies and grammar-checked values leave this module: never URLs, paths, query
//! strings, headers, tokens, client secrets, response bodies, or a stdio server's command,
//! arguments or env.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use aiden_analytics::diagnostic_contract::{
    Area, Code, EventInput, Level, MCP_OAUTH_ERROR_CODES, Outcome, project_error,
};

pub use aiden_analytics::diagnostic_contract::{
    EventInput as McpDiagnosticEvent, MCP_FAILURE_CODES, MCP_SERVER_HOST_KINDS,
};
use aiden_json::{Object, Value};

use crate::diagnostics::{diagnostic_error_from_mcp_error, project_diagnostic_error};
use crate::presets::mcp_presets;
use crate::rpc::McpError;
use crate::server::McpTransport;

/// Stable MCP failure classes (`McpFailureCode`).
pub type McpFailureCode = &'static str;

/// Category of a remote host that is not a bundled connector's endpoint (`McpServerHostKind`).
pub type McpServerHostKind = &'static str;

/// `classifyMcpFailure`'s answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpFailureClassification {
    /// The stable failure class.
    pub failure: McpFailureCode,
    /// The journal's generic code for the same failure.
    pub code: Code,
    /// Error class of the outermost error (a fixed name, `UnknownError` otherwise).
    pub error_class: String,
    /// HTTP status when one is known.
    pub http_status: Option<u16>,
    /// Registered OAuth `error` code, or `other`.
    pub oauth_error: Option<String>,
    /// OS/undici error code from the error or its causes (`ECONNREFUSED`, `ENOTFOUND`, …).
    pub errno: Option<String>,
}

/// The error classes `errorType` may name (see `DIAGNOSTIC_ERROR_TYPES`), subclasses first.
const ERROR_CLASSES: [&str; 20] = [
    "McpAuthRequiredError",
    "McpSessionExpiredError",
    "McpHttpError",
    "McpError",
    "McpConnectionClosedError",
    "McpTimeoutError",
    "OAuthError",
    "OAuthIssuerMismatchError",
    "OAuthInsecureEndpointError",
    "OAuthRegistrationError",
    "McpOAuthAuthorizationRequiredError",
    "McpOAuthSignInRequiredError",
    "McpOAuthRefreshUnavailableError",
    "McpOAuthVerificationRejectedError",
    "McpOAuthCancelledError",
    "McpOAuthCallbackError",
    "McpOAuthCredentialStorageError",
    "McpFieldSecretMissingError",
    "McpStdioApprovalRequiredError",
    "AbortError",
];

const NETWORK_ERRNOS: [&str; 14] = [
    "ECONNABORTED",
    "ECONNREFUSED",
    "ECONNRESET",
    "EAI_AGAIN",
    "EAI_FAIL",
    "EHOSTDOWN",
    "EHOSTUNREACH",
    "ENETDOWN",
    "ENETRESET",
    "ENETUNREACH",
    "ENOTFOUND",
    "EPIPE",
    "UND_ERR_CLOSED",
    "UND_ERR_SOCKET",
];
const TIMEOUT_ERRNOS: [&str; 5] =
    ["ETIMEDOUT", "ESOCKETTIMEDOUT", "UND_ERR_CONNECT_TIMEOUT", "UND_ERR_HEADERS_TIMEOUT", "UND_ERR_BODY_TIMEOUT"];
const SPAWN_ERRNOS: [&str; 5] = ["ENOENT", "EACCES", "EPERM", "ENOEXEC", "E2BIG"];
const STDIO_EXIT_ERRNOS: [&str; 5] =
    ["EPIPE", "EOF", "ECONNRESET", "ERR_STREAM_DESTROYED", "ERR_STREAM_WRITE_AFTER_END"];

fn tls_errno(errno: &str) -> bool {
    errno.starts_with("ERR_TLS_")
        || errno.starts_with("ERR_SSL_")
        || errno.starts_with("CERT_")
        || errno.starts_with("UNABLE_TO_")
        || errno.starts_with("ERR_OSSL_")
        || errno == "DEPTH_ZERO_SELF_SIGNED_CERT"
        || errno == "SELF_SIGNED_CERT_IN_CHAIN"
        || errno == "HOSTNAME_MISMATCH"
}

fn errno_grammar(errno: &str) -> bool {
    let bytes = errno.as_bytes();
    (2..=48).contains(&bytes.len())
        && bytes[0].is_ascii_uppercase()
        && bytes.iter().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
}

fn oversized_message(message: &str) -> bool {
    message.contains("exceeds the transport limit")
        || message.contains("exceeded the transport limit")
        || message
            .split_whitespace()
            .zip(message.split_whitespace().skip(1))
            .any(|(word, next)| (word == "exceeds" || word == "exceeded") && next.chars().all(|c| c.is_ascii_digit()))
}

fn cause_chain(error: &McpError) -> Vec<&McpError> {
    let mut chain: Vec<&McpError> = Vec::new();
    let mut current = Some(error);
    while let Some(level) = current {
        if chain.len() >= 6 || chain.iter().any(|seen| std::ptr::eq(*seen, level)) {
            break;
        }
        chain.push(level);
        current = level.cause();
    }
    chain
}

fn errno_of(error: &McpError) -> Option<String> {
    error.errno().filter(|errno| errno_grammar(errno)).map(str::to_owned)
}

fn status_of(error: &McpError) -> Option<u16> {
    error.status().filter(|status| (100..=599).contains(status))
}

fn oauth_error_code(value: Option<&str>) -> Option<String> {
    let value = value.filter(|value| !value.is_empty())?;
    Some(if MCP_OAUTH_ERROR_CODES.contains(&value) { value } else { "other" }.to_owned())
}

fn status_failure(status: u16) -> McpFailureCode {
    // Pi also raises McpHttpError for a 2xx it cannot use (202 without a response, an unsupported
    // content type): a protocol failure, not HTTP.
    if status < 400 {
        return "protocol";
    }
    if status == 401 {
        return "auth-required";
    }
    if status == 403 {
        return "auth-rejected";
    }
    if status == 408 || status == 504 {
        return "timeout";
    }
    if status >= 500 { "http-5xx" } else { "http-4xx" }
}

/// One level of the cause chain, or `None` when it says nothing specific.
fn classify_level(error: &McpError, transport: Option<McpTransport>) -> Option<McpFailureCode> {
    let class = error.class_name();
    match class {
        "McpOAuthCancelledError" | "McpAbortError" | "AbortError" => return Some("cancelled"),
        "McpOAuthSignInRequiredError" | "McpOAuthAuthorizationRequiredError" => return Some("auth-required"),
        "McpOAuthVerificationRejectedError" => return Some("auth-rejected"),
        "McpOAuthRefreshUnavailableError" => return Some("auth-refresh-unavailable"),
        "OAuthRegistrationError" => return Some("oauth-registration-rejected"),
        "OAuthIssuerMismatchError" => return Some("oauth-issuer-mismatch"),
        "OAuthInsecureEndpointError" => return Some("oauth-insecure-endpoint"),
        "OAuthError" | "McpOAuthCallbackError" => return Some("oauth-error"),
        "McpSessionExpiredError" => return Some("session-expired"),
        "McpHttpError" => {
            return Some(status_of(error).map_or("protocol", status_failure));
        }
        "McpTimeoutError" | "TimeoutError" => return Some("timeout"),
        "McpStdioApprovalRequiredError" => return Some("stdio-approval"),
        "McpOAuthCredentialStorageError" | "McpFieldSecretMissingError" => return Some("credentials-unavailable"),
        "McpError" | "SyntaxError" => return Some("protocol"),
        "McpConnectionClosedError" => {
            return Some(if transport == Some(McpTransport::Stdio) { "stdio-exit" } else { "connection-closed" });
        }
        _ => {}
    }
    if oversized_message(error.message()) {
        return Some("oversized");
    }
    if let Some(errno) = errno_of(error) {
        if tls_errno(&errno) {
            return Some("tls");
        }
        if TIMEOUT_ERRNOS.contains(&errno.as_str()) {
            return Some("timeout");
        }
        if transport == Some(McpTransport::Stdio) && STDIO_EXIT_ERRNOS.contains(&errno.as_str()) {
            return Some("stdio-exit");
        }
        if NETWORK_ERRNOS.contains(&errno.as_str()) {
            return Some("network");
        }
        if SPAWN_ERRNOS.contains(&errno.as_str())
            && (transport == Some(McpTransport::Stdio) || error.message().starts_with("spawn"))
        {
            return Some("stdio-spawn");
        }
    }
    if let Some(status) = status_of(error).filter(|status| *status >= 400) {
        return Some(status_failure(status));
    }
    None
}

fn generic_code(failure: McpFailureCode) -> Option<Code> {
    Some(match failure {
        "auth-required" | "auth-rejected" | "oauth-error" | "oauth-registration-rejected" | "oauth-issuer-mismatch" => {
            "authentication-failed"
        }
        "auth-refresh-unavailable" => "service-unavailable",
        "oauth-insecure-endpoint" => "contract-rejected",
        "session-expired" => "invalid-state",
        "http-4xx" => "invalid-request",
        "http-5xx" | "stdio-exit" => "service-unavailable",
        "timeout" => "timed-out",
        "network" | "tls" | "connection-closed" => "network-failed",
        "protocol" | "oversized" => "contract-rejected",
        "stdio-spawn" => "launch-failed",
        "stdio-approval" => "permission-denied",
        "credentials-unavailable" => "storage-failed",
        "cancelled" => "cancelled",
        _ => return None,
    })
}

fn error_class_of(error: &McpError) -> String {
    let class = error.class_name();
    if ERROR_CLASSES.contains(&class) {
        return class.to_owned();
    }
    // Fixed built-in names only; anything else becomes "UnknownError" downstream.
    project_error(&diagnostic_error_from_mcp_error(error)).error_type.to_owned()
}

/// Classify an MCP failure. The outermost level that says something specific wins (a refresh that
/// was unavailable because of `ECONNREFUSED` stays `auth-refresh-unavailable`, with `errno` from
/// its cause).
pub fn classify_mcp_failure(error: &McpError, transport: Option<McpTransport>) -> McpFailureClassification {
    let chain = cause_chain(error);
    let mut failure: McpFailureCode = "unknown";
    for level in &chain {
        if let Some(classified) = classify_level(level, transport) {
            failure = classified;
            break;
        }
    }
    let mut http_status = None;
    let mut oauth_error = None;
    let mut errno = None;
    for level in &chain {
        http_status = http_status.or_else(|| status_of(level));
        errno = errno.or_else(|| errno_of(level));
        if oauth_error.is_none()
            && matches!(level.class_name(), "OAuthError" | "McpOAuthCallbackError" | "OAuthRegistrationError")
        {
            oauth_error = oauth_error_code(level.code());
        }
    }
    let code = generic_code(failure).unwrap_or_else(|| project_diagnostic_error(error).code);
    McpFailureClassification { failure, code, error_class: error_class_of(error), http_status, oauth_error, errno }
}

fn hostname_of(url: Option<&str>) -> Option<String> {
    let url = url?;
    url::Url::parse(url).ok().and_then(|url| url.host_str().map(str::to_lowercase))
}

fn ipv4_private(address: &str) -> bool {
    let mut parts = address.split('.').map(|part| part.parse::<u8>().unwrap_or(0));
    let a = parts.next().unwrap_or(0);
    let b = parts.next().unwrap_or(0);
    a == 10
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 168)
        || (a == 169 && b == 254)
        || (a == 100 && (64..=127).contains(&b))
        || a == 0
}

/// Where a remote server lives, without naming a host that could identify a person or tenant.
pub fn mcp_diagnostic_host_kind(host: &str) -> McpServerHostKind {
    let bare = host.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')).unwrap_or(host);
    if bare == "localhost" || bare.ends_with(".localhost") {
        return "loopback";
    }
    if let Ok(address) = bare.parse::<std::net::IpAddr>() {
        return match address {
            std::net::IpAddr::V4(v4) => {
                let text = v4.to_string();
                if text.starts_with("127.") {
                    "loopback"
                } else if ipv4_private(&text) {
                    "private-ip"
                } else {
                    "public-ip"
                }
            }
            std::net::IpAddr::V6(v6) => {
                let text = v6.to_string();
                if text == "::1" {
                    "loopback"
                } else if let Some(mapped) = v6.to_ipv4_mapped() {
                    mcp_diagnostic_host_kind(&mapped.to_string())
                } else if text.starts_with("fc")
                    || text.starts_with("fd")
                    || ["fe8", "fe9", "fea", "feb"].iter().any(|prefix| text.starts_with(prefix))
                {
                    "private-ip"
                } else {
                    "public-ip"
                }
            }
        };
    }
    // `::ffff:1.2.3.4` in dotted form is not what `IpAddr` parses on every toolchain.
    if let Some(mapped) = bare.strip_prefix("::ffff:") {
        return mcp_diagnostic_host_kind(mapped);
    }
    "custom"
}

fn bundled_preset_hosts() -> &'static BTreeSet<String> {
    static PRESET_HOSTS: OnceLock<BTreeSet<String>> = OnceLock::new();
    PRESET_HOSTS.get_or_init(|| {
        mcp_presets()
            .into_iter()
            .filter(|preset| preset.transport() != "stdio")
            .filter_map(|preset| hostname_of(preset.url.as_deref()))
            // Local presets (Figma desktop on 127.0.0.1) are recorded by category like any local
            // host.
            .filter(|host| mcp_diagnostic_host_kind(host) == "custom")
            .collect()
    })
}

/// Where a server's host may be recorded: its name for a bundled connector, a category otherwise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpDiagnosticHost {
    /// The bundled connector's own public endpoint.
    Host(String),
    /// A host category.
    Kind(McpServerHostKind),
}

/// `mcpDiagnosticServerHost`.
pub fn mcp_diagnostic_server_host(server: &McpDiagnosticServer) -> Option<McpDiagnosticHost> {
    if server.transport == McpTransport::Stdio {
        return None;
    }
    let host = hostname_of(server.url.as_deref())?;
    Some(if bundled_preset_hosts().contains(&host) {
        McpDiagnosticHost::Host(host)
    } else {
        McpDiagnosticHost::Kind(mcp_diagnostic_host_kind(&host))
    })
}

/// A salt for diagnostic references (`diagnostic-ref-salt.ts`): persisted beside the diagnostic
/// journal so a server's references stay stable across restarts, random per process before one is
/// bound or when the file cannot be written.
fn diagnostic_ref_salt() -> String {
    aiden_analytics::diagnostic_ref_salt::diagnostic_ref_salt()
}

/// A stable reference for one configured server, so its degraded and recovered lines can be
/// matched without naming it (`mcpDiagnosticServerRef`).
pub fn mcp_diagnostic_server_ref(server_id: &str) -> String {
    let mut data = Vec::new();
    data.extend_from_slice(diagnostic_ref_salt().as_bytes());
    data.extend_from_slice(b"\0mcp-server\0");
    data.extend_from_slice(server_id.as_bytes());
    aiden_fs::sha256::sha256_hex(&data)[..16].to_owned()
}

/// `McpDiagnosticPhase`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpDiagnosticPhase {
    /// Tool discovery for a chat.
    ToolDiscovery,
    /// Reconnecting after a recent failure.
    RecentFailure,
    /// Background prewarm.
    Prewarm,
    /// A Bot's inventory read.
    BotInventory,
    /// An attended sign-in from Settings.
    SignIn,
}

impl McpDiagnosticPhase {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ToolDiscovery => "mcp-tool-discovery",
            Self::RecentFailure => "mcp-recent-failure",
            Self::Prewarm => "mcp-prewarm",
            Self::BotInventory => "mcp-bot-inventory",
            Self::SignIn => "mcp-sign-in",
        }
    }
}

/// The part of a configured server diagnostics may see (`McpDiagnosticServer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpDiagnosticServer {
    /// Configured id.
    pub id: String,
    /// Transport.
    pub transport: McpTransport,
    /// Remote endpoint.
    pub url: Option<String>,
}

impl McpDiagnosticServer {
    /// A remote server.
    pub fn http(id: impl Into<String>, url: impl Into<String>) -> Self {
        Self { id: id.into(), transport: McpTransport::Http, url: Some(url.into()) }
    }

    /// A local server.
    pub fn stdio(id: impl Into<String>) -> Self {
        Self { id: id.into(), transport: McpTransport::Stdio, url: None }
    }
}

impl From<&crate::server::McpServer> for McpDiagnosticServer {
    fn from(server: &crate::server::McpServer) -> Self {
        Self { id: server.id.clone(), transport: server.transport, url: server.url.clone() }
    }
}

/// One failure's report (`McpFailureReport`).
#[derive(Debug, Clone, PartialEq)]
pub struct McpFailureReport {
    /// Where the failure happened.
    pub phase: McpDiagnosticPhase,
    /// Overrides the outcome derived from the classification.
    pub outcome: Option<Outcome>,
    /// Caller extras; they can never replace the classification.
    pub extra: Option<Object>,
}

impl McpFailureReport {
    /// A report for `phase`.
    pub fn new(phase: McpDiagnosticPhase) -> Self {
        Self { phase, outcome: None, extra: None }
    }

    /// With caller extras.
    pub fn extra(mut self, extra: Object) -> Self {
        self.extra = Some(extra);
        self
    }
}

/// Which event a failure writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpFailureEvent {
    /// A background failure.
    Degraded,
    /// An attended failure.
    Failed,
}

impl McpFailureEvent {
    fn as_str(self) -> &'static str {
        match self {
            Self::Degraded => "mcp-degraded",
            Self::Failed => "mcp-failed",
        }
    }
}

fn server_fields(server: Option<&McpDiagnosticServer>) -> Object {
    let mut fields = Object::new();
    let Some(server) = server else { return fields };
    fields.insert("transport", Value::from(server.transport.as_str()));
    fields.insert("serverRef", Value::from(mcp_diagnostic_server_ref(&server.id)));
    match mcp_diagnostic_server_host(server) {
        Some(McpDiagnosticHost::Host(host)) => {
            fields.insert("serverHost", Value::from(host));
        }
        Some(McpDiagnosticHost::Kind(kind)) => {
            fields.insert("serverHostKind", Value::from(kind));
        }
        None => {}
    }
    fields
}

/// The diagnostic event for one MCP failure. Pure: nothing is written.
pub fn mcp_failure_event(
    event: McpFailureEvent,
    server: Option<&McpDiagnosticServer>,
    error: &McpError,
    report: &McpFailureReport,
) -> EventInput {
    mcp_failure_event_with(event, server, error, report, mcp_diagnostic_server_ref)
}

fn mcp_failure_event_with(
    event: McpFailureEvent,
    server: Option<&McpDiagnosticServer>,
    error: &McpError,
    report: &McpFailureReport,
    server_ref: impl Fn(&str) -> String,
) -> EventInput {
    let classified = classify_mcp_failure(error, server.map(|server| server.transport));
    let projected = project_diagnostic_error(error);
    // An unapproved local command is a distinct, expected state, not a failure to connect.
    let failure_phase = if classified.failure == "stdio-approval" && report.phase != McpDiagnosticPhase::SignIn {
        "mcp-stdio-approval"
    } else {
        report.phase.as_str()
    };
    let outcome = report.outcome.unwrap_or(match classified.failure {
        "cancelled" => Outcome::Cancelled,
        "timeout" => Outcome::TimedOut,
        _ if event == McpFailureEvent::Failed => Outcome::Failed,
        _ => Outcome::Degraded,
    });
    let mut fields = Object::new();
    if let Some(extra) = &report.extra {
        for (key, value) in extra {
            fields.insert(key.clone(), value.clone());
        }
    }
    let mut classified_fields = Object::new();
    if let Some(server) = server {
        classified_fields.insert("transport", Value::from(server.transport.as_str()));
        classified_fields.insert("serverRef", Value::from(server_ref(&server.id)));
        match mcp_diagnostic_server_host(server) {
            Some(McpDiagnosticHost::Host(host)) => {
                classified_fields.insert("serverHost", Value::from(host));
            }
            Some(McpDiagnosticHost::Kind(kind)) => {
                classified_fields.insert("serverHostKind", Value::from(kind));
            }
            None => {}
        }
    }
    classified_fields.insert("mcpFailure", Value::from(classified.failure));
    classified_fields.insert("errorType", Value::from(classified.error_class.clone()));
    if let Some(status) = classified.http_status {
        classified_fields.insert("httpStatus", Value::from(i64::from(status)));
    }
    if let Some(oauth_error) = &classified.oauth_error {
        classified_fields.insert("oauthError", Value::from(oauth_error.clone()));
    }
    if let Some(errno) = &classified.errno {
        classified_fields.insert("errno", Value::from(errno.clone()));
    }
    if let Some(cause_code) = projected.cause_code {
        classified_fields.insert("causeCode", Value::from(cause_code));
    }
    if !projected.fingerprint.is_empty() {
        classified_fields.insert("fingerprint", Value::from(projected.fingerprint.clone()));
    }
    classified_fields.insert("failurePhase", Value::from(failure_phase));
    // Caller extras first: they can never replace the classification.
    for (key, value) in classified_fields {
        fields.insert(key, value);
    }
    let mut input = EventInput::new(Level::Warn, Area::Mcp, event.as_str());
    input.code = Some(classified.code);
    input.outcome = Some(outcome);
    input.fields = Some(fields);
    input
}

/// Coalescing window for identical (server, failure) degraded events.
pub const MCP_DIAGNOSTIC_WINDOW_MS: u64 = 60_000;

/// A timer seam: the reporter only needs "call back later" and "cancel".
pub trait McpTimers: Send + Sync {
    /// Arm `callback` after `delay`; return a handle for [`Self::clear`].
    fn set(&self, delay: Duration, callback: Arc<dyn Fn() + Send + Sync>) -> u64;
    /// Cancel a timer that has not fired.
    fn clear(&self, handle: u64);
}

/// The production timer: one tokio task per window (needs a runtime).
#[derive(Debug, Default)]
pub struct TokioTimers {
    next: AtomicU64,
    handles: Mutex<BTreeMap<u64, tokio::task::JoinHandle<()>>>,
}

impl McpTimers for TokioTimers {
    fn set(&self, delay: Duration, callback: Arc<dyn Fn() + Send + Sync>) -> u64 {
        let handle = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        let task = tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            callback();
        });
        self.handles.lock().unwrap_or_else(PoisonError::into_inner).insert(handle, task);
        handle
    }

    fn clear(&self, handle: u64) {
        if let Some(task) = self.handles.lock().unwrap_or_else(PoisonError::into_inner).remove(&handle) {
            task.abort();
        }
    }
}

struct CoalescingWindow {
    server_id: String,
    timer: u64,
    /// Repeats seen since the window's last written line.
    suppressed: u64,
    last: EventInput,
}

type WriteEvent = Arc<dyn Fn(&EventInput) + Send + Sync>;

struct ReporterInner {
    write: WriteEvent,
    timers: Arc<dyn McpTimers>,
    window_ms: u64,
    windows: Mutex<BTreeMap<String, CoalescingWindow>>,
    degraded_servers: Mutex<BTreeSet<String>>,
    closed: AtomicBool,
}

/// `McpDiagnosticsReporter`: writes MCP degraded/recovered events. The first failure of a
/// (server, failure) pair is written at once; repeats inside the window are counted and written
/// as one line carrying `suppressed` when the window closes, when the server recovers, or on
/// shutdown. Windows for different failures of one server coexist. A window that saw no repeats
/// closes silently. Recovery is written once per degraded episode.
#[derive(Clone)]
pub struct McpDiagnosticsReporter {
    inner: Arc<ReporterInner>,
}

impl std::fmt::Debug for McpDiagnosticsReporter {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("McpDiagnosticsReporter")
            .field("window_ms", &self.inner.window_ms)
            .field("closed", &self.inner.closed.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}

impl McpDiagnosticsReporter {
    /// A reporter writing through `write` with the production window and timers.
    pub fn new(write: impl Fn(&EventInput) + Send + Sync + 'static) -> Self {
        Self::with_timers(write, Arc::new(TokioTimers::default()), MCP_DIAGNOSTIC_WINDOW_MS)
    }

    /// A reporter with explicit timers and window (tests).
    pub fn with_timers(
        write: impl Fn(&EventInput) + Send + Sync + 'static,
        timers: Arc<dyn McpTimers>,
        window_ms: u64,
    ) -> Self {
        Self {
            inner: Arc::new(ReporterInner {
                write: Arc::new(write),
                timers,
                window_ms,
                windows: Mutex::new(BTreeMap::new()),
                degraded_servers: Mutex::new(BTreeSet::new()),
                closed: AtomicBool::new(false),
            }),
        }
    }

    /// A background failure: coalesced per (server, failure).
    pub fn degraded(&self, server: Option<&McpDiagnosticServer>, error: &McpError, report: &McpFailureReport) {
        let event = mcp_failure_event(McpFailureEvent::Degraded, server, error, report);
        let Some(server) = server.filter(|_| !self.inner.closed.load(Ordering::SeqCst)) else {
            (self.inner.write)(&event);
            return;
        };
        let key = format!("{}\0{}", server.id, field_text(&event, "mcpFailure"));
        {
            let mut windows = self.inner.windows.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(open) = windows.get_mut(&key) {
                open.suppressed += 1;
                open.last = event;
                return;
            }
        }
        self.inner.degraded_servers.lock().unwrap_or_else(PoisonError::into_inner).insert(server.id.clone());
        (self.inner.write)(&event);
        let timer = arm_window(&self.inner, &key);
        self.inner
            .windows
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key, CoalescingWindow { server_id: server.id.clone(), timer, suppressed: 0, last: event });
    }

    /// An attended sign-in failure: written at once, never coalesced.
    pub fn sign_in_failed(&self, server: &McpDiagnosticServer, error: &McpError) {
        (self.inner.write)(&mcp_failure_event(
            McpFailureEvent::Failed,
            Some(server),
            error,
            &McpFailureReport::new(McpDiagnosticPhase::SignIn),
        ));
    }

    /// The server works again; written once if it was degraded.
    pub fn recovered(&self, server: &McpDiagnosticServer) {
        flush_server(&self.inner, &server.id);
        if !self.inner.degraded_servers.lock().unwrap_or_else(PoisonError::into_inner).remove(&server.id) {
            return;
        }
        let mut input = EventInput::new(Level::Info, Area::Mcp, "mcp-recovered");
        input.outcome = Some(Outcome::Recovered);
        input.fields = Some(server_fields(Some(server)));
        (self.inner.write)(&input);
    }

    /// Write pending repeat counts and stop every timer; later lines are written uncoalesced.
    pub fn shutdown(&self) {
        self.inner.closed.store(true, Ordering::SeqCst);
        let keys: Vec<String> =
            self.inner.windows.lock().unwrap_or_else(PoisonError::into_inner).keys().cloned().collect();
        for key in keys {
            close_window(&self.inner, &key);
        }
        self.inner.degraded_servers.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }
}

/// Arm one window's timer; the callback upgrades a weak reporter handle, so a dropped reporter
/// stops every window without a cycle.
fn arm_window(inner: &Arc<ReporterInner>, key: &str) -> u64 {
    let weak = Arc::downgrade(inner);
    let key = key.to_owned();
    inner.timers.set(
        Duration::from_millis(inner.window_ms),
        Arc::new(move || {
            if let Some(inner) = weak.upgrade() {
                window_elapsed(&inner, &key);
            }
        }),
    )
}

fn window_elapsed(inner: &Arc<ReporterInner>, key: &str) {
    let summary = {
        let mut windows = inner.windows.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(window) = windows.get_mut(key) else { return };
        if window.suppressed == 0 {
            windows.remove(key);
            return;
        }
        // Still failing: write the summary and keep coalescing for another window.
        let suppressed = window.suppressed;
        window.suppressed = 0;
        (window.last.clone(), suppressed)
    };
    write_summary(inner, &summary.0, summary.1);
    let timer = arm_window(inner, key);
    if let Some(window) = inner.windows.lock().unwrap_or_else(PoisonError::into_inner).get_mut(key) {
        window.timer = timer;
    }
}

fn flush_server(inner: &ReporterInner, server_id: &str) {
    let keys: Vec<String> = inner
        .windows
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|(_, window)| window.server_id == server_id)
        .map(|(key, _)| key.clone())
        .collect();
    for key in keys {
        close_window(inner, &key);
    }
}

fn close_window(inner: &ReporterInner, key: &str) {
    let Some(window) = inner.windows.lock().unwrap_or_else(PoisonError::into_inner).remove(key) else {
        return;
    };
    inner.timers.clear(window.timer);
    if window.suppressed > 0 {
        write_summary(inner, &window.last, window.suppressed);
    }
}

fn write_summary(inner: &ReporterInner, last: &EventInput, suppressed: u64) {
    let mut summary = last.clone();
    let mut fields = summary.fields.clone().unwrap_or_default();
    fields.insert("suppressed", Value::from(suppressed as i64));
    summary.fields = Some(fields);
    (inner.write)(&summary);
}

fn field_text(event: &EventInput, key: &str) -> String {
    event.fields.as_ref().and_then(|fields| fields.get(key)).and_then(Value::as_str).unwrap_or_default().to_owned()
}
