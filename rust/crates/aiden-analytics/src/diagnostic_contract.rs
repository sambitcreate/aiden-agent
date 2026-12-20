//! The diagnostics contract (`main/services/diagnostics-contract.ts`): the event shape,
//! event-name and field validation, the production export projection, diagnostic text
//! sanitization, error classification/fingerprints, the legacy adapter's event mapping, and ISO
//! timestamps.
//!
//! The JS-runtime-only adversarial cases of `projectDiagnosticError` (proxy traps, getters that
//! throw, a revocable proxy) are modelled by [`DiagnosticError`]: the Rust projection never reads
//! error text, only the typed `name`, `code`, `status` and `cause` fields, so no untrusted object
//! is ever inspected.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use aiden_json::{JsString, Object, Value};
use fancy_regex::Regex as FancyRegex;
use icu_normalizer::ComposingNormalizerBorrowed;
use sha2::{Digest, Sha256};

/// `DIAGNOSTIC_EVENT_VERSION`.
pub const DIAGNOSTIC_EVENT_VERSION: i64 = 1;
/// `MAX_DIAGNOSTIC_EVENT_BYTES`.
pub const MAX_DIAGNOSTIC_EVENT_BYTES: usize = 4_096;
/// `MAX_DIAGNOSTIC_FIELD_LENGTH`.
pub const MAX_DIAGNOSTIC_FIELD_LENGTH: usize = 240;
/// `MAX_DIAGNOSTIC_FIELDS`.
pub const MAX_DIAGNOSTIC_FIELDS: usize = 16;

/// `DiagnosticLevel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
    Fatal,
}

impl Level {
    /// The wire spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
            Self::Fatal => "fatal",
        }
    }

    /// Parse a wire level.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "debug" => Some(Self::Debug),
            "info" => Some(Self::Info),
            "warn" => Some(Self::Warn),
            "error" => Some(Self::Error),
            "fatal" => Some(Self::Fatal),
            _ => None,
        }
    }
}

/// Every `DiagnosticArea`, in the contract's order.
pub const AREAS: [&str; 30] = [
    "app",
    "assistant",
    "attachments",
    "bots",
    "chat",
    "computer-use",
    "config",
    "credentials",
    "diagnostics",
    "dictation",
    "electron",
    "generation",
    "git",
    "ipc",
    "mcp",
    "models",
    "persistence",
    "providers",
    "remote",
    "renderer",
    "schedules",
    "shortcuts",
    "skills",
    "subagents",
    "telegram",
    "terminal",
    "updater",
    "usage",
    "voice",
    "workspaces",
];

/// Stable MCP failure classes, recorded as `mcpFailure` (`MCP_FAILURE_CODES`).
pub const MCP_FAILURE_CODES: [&str; 22] = [
    "auth-required",
    "auth-rejected",
    "auth-refresh-unavailable",
    "oauth-error",
    "oauth-registration-rejected",
    "oauth-issuer-mismatch",
    "oauth-insecure-endpoint",
    "session-expired",
    "http-4xx",
    "http-5xx",
    "timeout",
    "network",
    "tls",
    "protocol",
    "connection-closed",
    "stdio-exit",
    "stdio-spawn",
    "stdio-approval",
    "credentials-unavailable",
    "oversized",
    "cancelled",
    "unknown",
];

/// Category of a remote MCP host that is not a bundled connector's endpoint (`MCP_SERVER_HOST_KINDS`).
pub const MCP_SERVER_HOST_KINDS: [&str; 4] = ["loopback", "private-ip", "public-ip", "custom"];

/// Registered OAuth error codes, recorded as `oauthError` (`MCP_OAUTH_ERROR_CODES`); anything else
/// is `"other"`.
pub const MCP_OAUTH_ERROR_CODES: [&str; 23] = [
    "access_denied",
    "account_selection_required",
    "consent_required",
    "insufficient_scope",
    "interaction_required",
    "invalid_client",
    "invalid_client_metadata",
    "invalid_grant",
    "invalid_redirect_uri",
    "invalid_request",
    "invalid_response",
    "invalid_scope",
    "invalid_software_statement",
    "invalid_target",
    "invalid_token",
    "login_required",
    "server_error",
    "temporarily_unavailable",
    "unapproved_software_statement",
    "unauthorized_client",
    "unsupported_grant_type",
    "unsupported_response_type",
    "other",
];

/// `DiagnosticArea`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Area {
    App,
    Assistant,
    Attachments,
    Bots,
    Chat,
    ComputerUse,
    Config,
    Credentials,
    Diagnostics,
    Dictation,
    Electron,
    Generation,
    Git,
    Ipc,
    Mcp,
    Models,
    Persistence,
    Providers,
    Remote,
    Renderer,
    Schedules,
    Shortcuts,
    Skills,
    Subagents,
    Telegram,
    Terminal,
    Updater,
    Usage,
    Voice,
    Workspaces,
}

impl Area {
    /// The wire spelling.
    pub const fn as_str(self) -> &'static str {
        AREAS[self as usize]
    }

    /// Parse a wire area.
    pub fn parse(value: &str) -> Option<Self> {
        AREAS.iter().position(|candidate| *candidate == value).map(Self::from_index)
    }

    fn from_index(index: usize) -> Self {
        const ALL: [Area; 30] = [
            Area::App,
            Area::Assistant,
            Area::Attachments,
            Area::Bots,
            Area::Chat,
            Area::ComputerUse,
            Area::Config,
            Area::Credentials,
            Area::Diagnostics,
            Area::Dictation,
            Area::Electron,
            Area::Generation,
            Area::Git,
            Area::Ipc,
            Area::Mcp,
            Area::Models,
            Area::Persistence,
            Area::Providers,
            Area::Remote,
            Area::Renderer,
            Area::Schedules,
            Area::Shortcuts,
            Area::Skills,
            Area::Subagents,
            Area::Telegram,
            Area::Terminal,
            Area::Updater,
            Area::Usage,
            Area::Voice,
            Area::Workspaces,
        ];
        ALL[index]
    }
}

/// `DIAGNOSTIC_BASE_EVENT_NAMES`.
pub const BASE_EVENT_NAMES: [&str; 50] = [
    "unknown",
    "session-started",
    "legacy-log",
    "bootstrap-import-failed",
    "main-window-created",
    "renderer-process-gone",
    "renderer-crash-loop",
    "diagnostic-mode-enabled",
    "renderer-recovery",
    "renderer-unresponsive",
    "renderer-responsive",
    "renderer-load-failed",
    "renderer-preload-failed",
    "renderer-ready",
    "renderer-global-error",
    "renderer-unhandled-rejection",
    "renderer-react-uncaught",
    "renderer-react-caught",
    "renderer-react-recoverable",
    "renderer-route-error",
    "renderer-invalidation-listener-failed",
    "child-process-gone",
    "browser-tab-process-gone",
    "electron-ready",
    "startup-reconciled",
    "remote-request-failed",
    "remote-request-slow",
    "tailscale-status-read-unavailable",
    "peer-host-repinned",
    "process-monitor-installed",
    "uncaught-exception",
    "unhandled-rejection",
    "node-warning",
    "process-exit",
    "process-signal",
    "provider-failed",
    "compaction-budget-exceeded",
    "compaction-budget-recovered",
    "compaction-failed",
    "todo-storage-disabled",
    "todo-snapshot-invalid",
    "store-write-failed",
    "memory-indexed",
    "skills-discovery-failed",
    "oversize",
    "rotation-fixture",
    "retention-check",
    "backpressure-fixture",
    "write-failure",
    "mcp-recovered",
];

/// `DiagnosticOutcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Cancelled,
    Completed,
    Degraded,
    Failed,
    Recovered,
    Rejected,
    Started,
    TimedOut,
    Unavailable,
}

impl Outcome {
    /// The wire spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cancelled => "cancelled",
            Self::Completed => "completed",
            Self::Degraded => "degraded",
            Self::Failed => "failed",
            Self::Recovered => "recovered",
            Self::Rejected => "rejected",
            Self::Started => "started",
            Self::TimedOut => "timed-out",
            Self::Unavailable => "unavailable",
        }
    }
}

/// `DIAGNOSTIC_CODES`.
pub const CODES: [&str; 25] = [
    "cancelled",
    "cleanup-failed",
    "contract-rejected",
    "corrupt-data",
    "directory-sync-failed",
    "disk-full",
    "internal-error",
    "invalid-state",
    "io-failed",
    "launch-failed",
    "network-failed",
    "not-found",
    "permission-denied",
    "provider-failed",
    "rate-limited",
    "renderer-crashed",
    "renderer-exception",
    "authentication-failed",
    "invalid-request",
    "service-unavailable",
    "crash-loop",
    "storage-failed",
    "timed-out",
    "unknown",
    "unresponsive",
];

/// `DiagnosticCode` as its wire spelling.
pub type Code = &'static str;

fn valid_code(value: &str) -> Option<Code> {
    CODES.iter().copied().find(|candidate| *candidate == value)
}

const NUMBER_FIELDS: [&str; 21] = [
    "accepted",
    "rejected",
    "evicted",
    "attempt",
    "attempts",
    "backoffMs",
    "contextWindowTokens",
    "crashCount",
    "exitCode",
    "heapUsedBytes",
    "inputTokens",
    "loadErrorCode",
    "outputTokens",
    "overBudgetTokens",
    "pid",
    "ppid",
    "rssBytes",
    "safetyTokens",
    "sequence",
    "suppressed",
    "uptimeSeconds",
];

const BOOLEAN_FIELDS: [&str; 6] =
    ["isMainFrame", "keptLastGood", "retryable", "snapshotFailed", "truncated", "uploadEnabled"];

const EXCLUDED_EXPORT_FIELDS: [&str; 2] = ["legacyScope", "message"];

const DIAGNOSTIC_ERROR_TYPES: [&str; 67] = [
    "AbortError",
    "AggregateError",
    "BotAccessChangedError",
    "BotApplicationUnavailableError",
    "BotAvatarInputError",
    "BotAvatarReplayError",
    "BotAvatarRevisionConflictError",
    "BotAvatarStateError",
    "BotAvatarUnavailableError",
    "BotCapabilityBindingDriftError",
    "BotCapabilityCatalogConflictError",
    "BotCapabilityCommitUncertainError",
    "BotCapabilityNoticeRequiredError",
    "BotCapabilityRevisionConflictError",
    "BotCapabilitySubsetError",
    "BotCapabilityUnavailableError",
    "BotCapabilityValidationError",
    "BotDeletedError",
    "BotHarnessHostClosedError",
    "BotHistoricalChatReadOnlyError",
    "BotIdentityRevisionConflictError",
    "BotInboxProjectionError",
    "BotLifecycleJournalConflictError",
    "BotLifecycleJournalStateError",
    "BotManagedWorkspaceConflictError",
    "BotManagedWorkspaceNotProvisionedError",
    "BotManagedWorkspaceRollbackError",
    "BotManagedWorkspaceStateError",
    "BotPersistentChatDeletionError",
    "BotRuntimeAuthorityError",
    "BotRuntimeInventoryLeaseInvalidError",
    "BotSessionError",
    "DOMException",
    "Error",
    "EvalError",
    "InvalidStateError",
    "McpAuthRequiredError",
    "McpConnectionClosedError",
    "McpError",
    "McpFieldSecretMissingError",
    "McpHttpError",
    "McpOAuthAuthorizationRequiredError",
    "McpOAuthCallbackError",
    "McpOAuthCancelledError",
    "McpOAuthCredentialStorageError",
    "McpOAuthRefreshUnavailableError",
    "McpOAuthSignInRequiredError",
    "McpOAuthVerificationRejectedError",
    "McpSessionExpiredError",
    "McpStdioApprovalRequiredError",
    "McpTimeoutError",
    "NetworkError",
    "NotAllowedError",
    "NotFoundError",
    "OAuthError",
    "OAuthInsecureEndpointError",
    "OAuthIssuerMismatchError",
    "OAuthRegistrationError",
    "RangeError",
    "ReferenceError",
    "SecurityError",
    "SubagentTreeBudgetExhaustedError",
    "SyntaxError",
    "TimeoutError",
    "TypeError",
    "URIError",
    "UnknownError",
];

/// `normalizeDiagnosticErrorType`.
pub fn normalize_error_type(name: &str) -> &'static str {
    DIAGNOSTIC_ERROR_TYPES.iter().copied().find(|candidate| *candidate == name).unwrap_or("UnknownError")
}

/// A `DiagnosticEventInput`.
#[derive(Debug, Clone, PartialEq)]
pub struct EventInput {
    pub level: Level,
    pub area: Area,
    pub event: String,
    pub operation_id: Option<String>,
    pub duration_ms: Option<f64>,
    pub outcome: Option<Outcome>,
    pub code: Option<Code>,
    pub fields: Option<Object>,
}

impl EventInput {
    /// A minimal event.
    pub fn new(level: Level, area: Area, event: &str) -> Self {
        Self {
            level,
            area,
            event: event.to_owned(),
            operation_id: None,
            duration_ms: None,
            outcome: None,
            code: None,
            fields: None,
        }
    }

    /// With fields.
    pub fn fields(mut self, fields: Object) -> Self {
        self.fields = Some(fields);
        self
    }

    /// With an outcome.
    pub fn outcome(mut self, outcome: Outcome) -> Self {
        self.outcome = Some(outcome);
        self
    }

    /// With a code.
    pub fn code(mut self, code: Code) -> Self {
        self.code = Some(code);
        self
    }

    /// With an operation id (only `op-<16 hex>` survives).
    pub fn operation_id(mut self, operation_id: &str) -> Self {
        self.operation_id = Some(operation_id.to_owned());
        self
    }

    /// With a duration.
    pub fn duration_ms(mut self, duration_ms: f64) -> Self {
        self.duration_ms = Some(duration_ms);
        self
    }
}

/// A `DiagnosticEventV1`.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub version: i64,
    pub at: String,
    pub session_id: String,
    pub level: Level,
    pub area: Area,
    pub event: String,
    pub operation_id: Option<String>,
    pub duration_ms: Option<i64>,
    pub outcome: Option<Outcome>,
    pub code: Option<Code>,
    pub fields: Option<Object>,
}

impl Event {
    /// The record as JSON, in the TS property order.
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("version", Value::from(self.version));
        o.insert("at", Value::from(self.at.clone()));
        o.insert("sessionId", Value::from(self.session_id.clone()));
        o.insert("level", Value::from(self.level.as_str()));
        o.insert("area", Value::from(self.area.as_str()));
        o.insert("event", Value::from(self.event.clone()));
        if let Some(operation_id) = &self.operation_id {
            o.insert("operationId", Value::from(operation_id.clone()));
        }
        if let Some(duration_ms) = self.duration_ms {
            o.insert("durationMs", Value::from(duration_ms));
        }
        if let Some(outcome) = self.outcome {
            o.insert("outcome", Value::from(outcome.as_str()));
        }
        if let Some(code) = self.code {
            o.insert("code", Value::from(code));
        }
        if let Some(fields) = &self.fields {
            o.insert("fields", Value::Object(fields.clone()));
        }
        Value::Object(o)
    }

    /// The JSON line the journal writes.
    pub fn line(&self) -> String {
        format!("{}\n", aiden_json::to_string(&self.to_value()))
    }

    /// A field value.
    pub fn field(&self, key: &str) -> Option<&Value> {
        self.fields.as_ref().and_then(|fields| fields.get(key))
    }
}

/// `createDiagnosticOperationId`: `op-` and the first 16 hex digits of a random UUID.
pub fn create_operation_id() -> String {
    let uuid = aiden_core::IdSource::uuid(&aiden_core::RandomIds);
    let hex: String = uuid.chars().filter(|c| *c != '-').take(16).collect();
    format!("op-{hex}")
}

/// `safeOperationId`: only main-generated `op-<16 hex>` ids survive.
pub fn safe_operation_id(value: Option<&str>) -> Option<String> {
    let value = value?;
    let bytes = value.as_bytes();
    if bytes.len() != 19 || !value.starts_with("op-") {
        return None;
    }
    if bytes[3..].iter().all(|b| b.is_ascii_hexdigit()) { Some(value.to_owned()) } else { None }
}

fn is_safe_name(value: &str) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_lowercase()
        && bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

fn valid_event_name(value: &str) -> bool {
    if BASE_EVENT_NAMES.contains(&value) {
        return true;
    }
    let Some((area, suffix)) = value.rsplit_once('-') else {
        return false;
    };
    AREAS.contains(&area) && matches!(suffix, "failed" | "degraded")
}

fn safe_event_name(value: &str) -> String {
    let candidate: String = value
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' })
        .collect::<String>();
    let candidate = candidate.trim_matches('-');
    if is_safe_name(candidate) && valid_event_name(candidate) { candidate.to_owned() } else { "unknown".to_owned() }
}

/// `BARE_CREDENTIAL_TOKEN` (`renderer/shared/credential-tokens.ts`): self-identifying credentials.
const BARE_CREDENTIAL_TOKEN: &str = r"(?<![A-Za-z0-9])(?:(?:AKIA|ASIA)[0-9A-Z]{16}|AIza[0-9A-Za-z_-]{20,}|SG\.[0-9A-Za-z_-]{12,}\.[0-9A-Za-z_-]{12,}|eyJ[0-9A-Za-z_-]{10,}\.[0-9A-Za-z_-]{10,}\.[0-9A-Za-z_-]{10,}|gh[pousr]_[0-9A-Za-z]{16,}|github_pat_[0-9A-Za-z_]{16,}|glpat-[0-9A-Za-z_-]{10,}|hf_[0-9A-Za-z]{10,}|npm_[0-9A-Za-z]{10,}|pypi-[0-9A-Za-z_-]{10,}|sk-[0-9A-Za-z_-]{8,}|(?:sk|rk)_(?:live|test)_[0-9A-Za-z]{12,}|xox[baprs]-[0-9A-Za-z-]{8,}|ya29\.[0-9A-Za-z_-]{10,}|(?:r8_|gsk_|pplx-|csk-|nvapi-)[0-9A-Za-z_-]{16,}|tskey-(?:auth|api)-[0-9A-Za-z_-]{16,}|[0-9A-Fa-f]{8}-(?:[0-9A-Fa-f]{4}-){3}[0-9A-Fa-f]{12}:[0-9A-Za-z_-]{16,})(?![A-Za-z0-9])";

/// `CREDENTIAL_ASSIGNMENT`: `password=…`, `api_key: …`, quoted values included.
const CREDENTIAL_ASSIGNMENT: &str = r#"(?i)((?<![A-Za-z0-9_-])(?:access[._ -]?token|api[._ -]?key|authorization|aws[._ -]?(?:access[._ -]?key[._ -]?id|secret[._ -]?access[._ -]?key|session[._ -]?token)|client[._ -]?secret|connection[._ -]?string|cookie|credential(?:s)?|database[._ -]?url|db[._ -]?url|encryption[._ -]?key|github[._ -]?token|id[._ -]?token|passwd|password|private[._ -]?token|pwd|refresh[._ -]?token|secret(?:[._ -]?(?:key|token))?|session[._ -]?id|set[._ -]?cookie|signing[._ -]?key|token)\s*(?:["']?\s*:\s*|=\s*))(?:(?:Basic|Bearer)\s+[^\s,;]+|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|[^\s,;]+)"#;

/// `AUTHORIZATION_VALUE`: `Basic …` / `Bearer …`.
const AUTHORIZATION_VALUE: &str = r"(?i)(?<![A-Za-z0-9])(?:Basic|Bearer)\s+[A-Za-z0-9._~+/=-]+";
/// `CREDENTIAL_URL`: URL userinfo.
const CREDENTIAL_URL: &str = r"(?i)([a-z][a-z0-9+.-]*://)[^/@\s]+@";
/// `URL_VALUE`. JS `\b` under the `u` flag is the ASCII word boundary (NFKC has already folded
/// the case-folding exceptions), so it is spelled as ASCII lookarounds here: fancy-regex's `\b` is
/// Unicode-aware and would keep an identifier glued to a non-ASCII letter (`日本<32 hex>`) unredacted.
const URL_VALUE: &str = r#"(?i)(?<![0-9A-Za-z_])(?:https?|wss?|file)://[^\s"'`<>]+"#;
/// `WINDOWS_PATH`.
const WINDOWS_PATH: &str = r#"(?<![A-Za-z0-9])[A-Za-z]:[\\/][^\r\n"'`<>;,]+"#;
/// `UNC_PATH`.
const UNC_PATH: &str = r#"(?<![A-Za-z0-9])\\\\[^\r\n"'`<>;,]+"#;
/// `POSIX_PATH`.
const POSIX_PATH: &str = r#"(?m)(^|[\s("'`=:])\/(?:Applications|Library|System|Users|Volumes|bin|dev|etc|home|mnt|opt|private|root|sbin|srv|tmp|usr|var)(?:\/[^\r\n)"'`<>;,]*)?"#;
/// `GENERIC_POSIX_PATH`.
const GENERIC_POSIX_PATH: &str = r#"(?m)(^|[\s("'`=:])\/(?!\/)(?:[^/\s"'`<>;,]+\/)+[^\s)"'`<>;,]*"#;
/// `CONTROL_CHARACTERS`.
const CONTROL_CHARACTERS: &str = "[\u{0000}-\u{0008}\u{000b}\u{000c}\u{000e}-\u{001f}\u{007f}-\u{009f}]";
/// `LONG_IDENTIFIER`.
const LONG_IDENTIFIER: &str = r"(?i)(?<![0-9A-Za-z_])[0-9a-f]{32,}(?![0-9A-Za-z_])";
/// `UUID_VALUE`.
const UUID_VALUE: &str =
    r"(?i)(?<![0-9A-Za-z_])[0-9a-f]{8}-[0-9a-f]{4}-[1-5][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}(?![0-9A-Za-z_])";

struct SanitizerPattern {
    pattern: FancyRegex,
    replacement: &'static str,
}

/// Every pattern compiled, in order; `None` when any failed, so the sanitizer withholds the whole
/// text instead of running with a pattern missing (fail closed: nothing private leaves it).
static SANITIZERS: LazyLock<Option<Vec<SanitizerPattern>>> = LazyLock::new(|| {
    // Order matters: the same order as `sanitizeDiagnosticText`.
    let patterns: [(&str, &'static str); 10] = [
        (CONTROL_CHARACTERS, " "),
        (CREDENTIAL_ASSIGNMENT, "$1[REDACTED]"),
        (AUTHORIZATION_VALUE, "[REDACTED AUTHORIZATION]"),
        (BARE_CREDENTIAL_TOKEN, "[REDACTED TOKEN]"),
        (CREDENTIAL_URL, "$1[REDACTED]@"),
        (URL_VALUE, "[REDACTED URL]"),
        (WINDOWS_PATH, "[REDACTED PATH]"),
        (UNC_PATH, "[REDACTED PATH]"),
        (POSIX_PATH, "$1[REDACTED PATH]"),
        (GENERIC_POSIX_PATH, "$1[REDACTED PATH]"),
    ];
    // Every pattern is a compile-time constant; the sanitizer tests fail if one stops compiling.
    patterns
        .into_iter()
        .chain([(UUID_VALUE, "[REDACTED ID]"), (LONG_IDENTIFIER, "[REDACTED ID]")])
        .map(|(pattern, replacement)| {
            FancyRegex::new(pattern).ok().map(|pattern| SanitizerPattern { pattern, replacement })
        })
        .collect()
});

static WHITESPACE: LazyLock<Option<FancyRegex>> = LazyLock::new(|| FancyRegex::new(r"\s+").ok());

/// The scrubbing half of [`sanitize_diagnostic_text`]: `None` when a pattern is missing or a
/// match fails at run time (fancy-regex's backtrack limit on hostile input), never a panic and
/// never a partly scrubbed text.
fn scrub(value: &str) -> Option<String> {
    let nfkc = ComposingNormalizerBorrowed::new_nfkc().normalize(value);
    let mut text = nfkc.into_owned();
    for sanitizer in SANITIZERS.as_ref()? {
        text = sanitizer.pattern.try_replacen(&text, 0, sanitizer.replacement).ok()?.into_owned();
    }
    Some(WHITESPACE.as_ref()?.try_replacen(&text, 0, " ").ok()?.into_owned())
}

/// `sanitizeDiagnosticText`: NFKC, credential/URL/path/identifier removal, control characters to
/// spaces, whitespace collapse, then `slice(0, maxLength)` in UTF-16 units.
pub fn sanitize_diagnostic_text(value: &str, max_length: usize) -> String {
    // A text the scrubber could not finish is withheld whole (an empty field is dropped).
    let Some(text) = scrub(value) else { return String::new() };
    let text = JsString::from(text.trim());
    if text.utf16_len() > max_length {
        // `String.prototype.slice` can cut a surrogate pair in half; the JSON writer emits U+FFFD.
        JsString::from_utf16(&text.to_utf16()[..max_length]).as_str().to_owned()
    } else {
        text.as_str().to_owned()
    }
}

/// `String.prototype.slice(0, max)` in UTF-16 units, without the full sanitizer.
fn clip_text(value: &str, max_length: usize) -> String {
    let text = JsString::from(value);
    if text.utf16_len() > max_length {
        JsString::from_utf16(&text.to_utf16()[..max_length]).as_str().to_owned()
    } else {
        value.to_owned()
    }
}

fn enumerated(key: &str) -> Option<&'static [&'static str]> {
    match key {
        "causeCode" => Some(&CODES),
        "compactionFailure" => Some(&[
            "summary-budget",
            "summary-provider",
            "budget-recovery",
            "journal",
            "host-inference",
            "host-policy",
            "local-compiler",
            "other",
        ]),
        "compactionReason" => Some(&["threshold", "overflow", "manual"]),
        "localCompilerCause" => Some(&[
            "history_limit",
            "unsafe_boundary",
            "empty_summary",
            "insufficient_reduction",
            "busy",
            "cancelled",
            "timeout",
            "worker_failed",
            "worker_exited",
            "cleanup_failed",
        ]),
        "failurePhase" => Some(&[
            "renderer-script",
            "renderer-promise",
            "renderer-react",
            "renderer-route",
            "mcp-tool-discovery",
            "mcp-recent-failure",
            "mcp-prewarm",
            "mcp-stdio-approval",
            "mcp-bot-inventory",
            "mcp-sign-in",
            "provider-request",
            "provider-compaction",
        ]),
        "mcpFailure" => Some(&MCP_FAILURE_CODES),
        "oauthError" => Some(&MCP_OAUTH_ERROR_CODES),
        "serverHostKind" => Some(&MCP_SERVER_HOST_KINDS),
        "providerCategory" => Some(&[
            "authentication",
            "quota",
            "rate_limit",
            "context_window",
            "context_management",
            "output_limit",
            "interrupted",
            "timeout",
            "service_unavailable",
            "model_unavailable",
            "network",
            "invalid_request",
            "unknown",
        ]),
        "transportCause" => Some(&[
            "connection-error",
            "dns",
            "connection-reset",
            "connection-refused",
            "socket-closed",
            "websocket-closed",
            "fetch-failed",
            "network-unknown",
        ]),
        "arch" => Some(&["arm64", "ia32", "universal", "unknown", "x64"]),
        "failureCategory" => Some(&["command-failed", "invalid-response", "timed-out"]),
        "recoveryStage" => Some(&["local-compiler", "semantic-summary", "checkpoint"]),
        "origin" => Some(&["uncaughtException", "unhandledRejection", "unknown"]),
        "platform" => {
            Some(&["aix", "android", "darwin", "freebsd", "haiku", "linux", "openbsd", "sunos", "unknown", "win32"])
        }
        "processType" => Some(&["Browser", "GPU", "Pepper Plugin", "Renderer", "Utility", "Zygote", "unknown"]),
        "reason" => Some(&[
            "abnormal-exit",
            "busy",
            "clean-exit",
            "crashed",
            "integrity-failure",
            "killed",
            "launch-failed",
            "memory-eviction",
            "not-ready",
            "oom",
            "unknown",
            "unavailable",
        ]),
        "remoteCode" => Some(&[
            "authentication_failed",
            "cancelled",
            "contract_invalid",
            "credential_revoked",
            "forbidden",
            "internal_error",
            "not_found",
            "rate_limited",
            "request_failed",
            "timeout",
            "unavailable",
            "unknown",
        ]),
        "latencyBucket" => Some(&["2s-plus", "5s-plus", "10s-plus"]),
        "method" => Some(&["CONNECT", "DELETE", "GET", "HEAD", "OPTIONS", "PATCH", "POST", "PUT", "TRACE"]),
        "profile" | "runtimeProfile" => Some(&["development", "production"]),
        "rendererContext" => Some(&["root", "router", "subtree", "window"]),
        "routeCategory" => Some(&[
            "bots",
            "chats",
            "files",
            "git",
            "health",
            "pairing",
            "schedules",
            "speech",
            "usage",
            "workspaces",
            "unknown",
        ]),
        "signal" => Some(&["SIGHUP", "SIGINT", "SIGTERM"]),
        "statusClass" => Some(&["2xx", "4xx", "5xx"]),
        "storeClass" => {
            Some(&["cache", "chat", "config", "health", "journal", "settings", "subagent", "unknown", "usage"])
        }
        "tailscalePhase" => Some(&["node", "serve"]),
        "transport" => Some(&["http", "stdio"]),
        _ => None,
    }
}

/// A hostname or bracketed IPv6 literal: never a URL, path, port, query or userinfo.
fn safe_hostname(value: &str) -> bool {
    if let Some(inner) = value.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
        return (2..=45).contains(&inner.len())
            && inner.bytes().all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.');
    }
    if value.is_empty() {
        return false;
    }
    value.split('.').all(|label| {
        let bytes = label.as_bytes();
        let Some(first) = bytes.first() else { return false };
        let Some(last) = bytes.last() else { return false };
        (1..=63).contains(&bytes.len())
            && first.is_ascii_alphanumeric()
            && last.is_ascii_alphanumeric()
            && bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-')
    })
}

fn safe_errno(value: &str) -> bool {
    let bytes = value.as_bytes();
    (2..=48).contains(&bytes.len())
        && bytes[0].is_ascii_uppercase()
        && bytes.iter().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
}

fn hex_fingerprint(value: &str) -> bool {
    value.len() == 16 && value.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn valid_reference_id(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("RD-") else {
        return false;
    };
    let groups: Vec<&str> = rest.split('-').collect();
    if groups.len() != 5 {
        return false;
    }
    let widths = [8, 4, 4, 4, 12];
    for (group, width) in groups.iter().zip(widths) {
        if group.len() != width || !group.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
            return false;
        }
    }
    groups[2].starts_with('4') && matches!(groups[3].bytes().next(), Some(b'8' | b'9' | b'a' | b'b'))
}

fn normalized_route(value: &str) -> Option<String> {
    if value.is_empty() || value.chars().count() > MAX_DIAGNOSTIC_FIELD_LENGTH {
        return None;
    }
    if !value.starts_with('/')
        || value.contains("//")
        || value.chars().any(|c| matches!(c, '?' | '%' | '#' | '@' | '\\') || c.is_whitespace())
    {
        return None;
    }
    for segment in value.split('/') {
        if segment.is_empty() {
            continue;
        }
        if let Some(rest) = segment.strip_prefix(':') {
            let bytes = rest.as_bytes();
            if bytes.is_empty()
                || !bytes[0].is_ascii_lowercase()
                || bytes.len() > 64
                || !bytes.iter().all(|b| b.is_ascii_alphanumeric())
            {
                return None;
            }
        } else {
            let bytes = segment.as_bytes();
            if !bytes[0].is_ascii_lowercase() && !bytes[0].is_ascii_digit() {
                return None;
            }
            if bytes.len() > 128 || !bytes.iter().all(|b| b.is_ascii_alphanumeric() || b"._~-".contains(b)) {
                return None;
            }
        }
    }
    Some(value.to_owned())
}

fn safe_version(value: &str) -> bool {
    let bytes = value.as_bytes();
    (1..=64).contains(&bytes.len())
        && (bytes[0].is_ascii_alphanumeric())
        && bytes.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'_' | b'-'))
}

fn safe_reference(value: &str) -> bool {
    value.strip_prefix("RD-").is_some_and(|rest| {
        (8..=80).contains(&rest.len()) && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

fn normalized_string_field(key: &str, value: &str) -> Option<String> {
    // Route templates are structural constants emitted by the router itself.
    if key == "route" {
        return normalized_route(value);
    }
    if key == "referenceId" && valid_reference_id(value) {
        return Some(value.to_owned());
    }
    let sanitized = sanitize_diagnostic_text(value, MAX_DIAGNOSTIC_FIELD_LENGTH);
    if sanitized.is_empty() {
        return None;
    }
    if let Some(allowed) = enumerated(key) {
        return allowed.contains(&sanitized.as_str()).then_some(sanitized);
    }
    if key == "serverHost" {
        return (sanitized.len() <= 253 && safe_hostname(&sanitized)).then_some(sanitized);
    }
    match key {
        "errorType" => Some(normalize_error_type(&sanitized).to_owned()),
        "fingerprint" | "serverRef" => hex_fingerprint(&sanitized).then_some(sanitized),
        "errno" => safe_errno(&sanitized).then_some(sanitized),
        "legacyScope" => is_safe_name(&sanitized).then_some(sanitized),
        "referenceId" => safe_reference(&sanitized).then_some(sanitized),
        "appVersion" | "chromeVersion" | "electronVersion" | "nodeVersion" => {
            safe_version(&sanitized).then_some(sanitized)
        }
        "message" => Some(sanitized),
        _ => None,
    }
}

fn valid_http_status(value: f64) -> bool {
    value.fract() == 0.0 && (100.0..=599.0).contains(&value)
}

fn bounded_number(value: f64) -> i64 {
    if !value.is_finite() { 0 } else { value.clamp(-9_007_199_254_740_991.0, 9_007_199_254_740_991.0).round() as i64 }
}

/// `normalizeDiagnosticFields`.
pub fn normalize_fields(fields: Option<&Object>) -> Option<Object> {
    let fields = fields?;
    let mut normalized = Object::new();
    for (key, value) in fields.iter() {
        if normalized.len() >= MAX_DIAGNOSTIC_FIELDS {
            break;
        }
        match value {
            Value::String(text) => {
                if let Some(safe) = normalized_string_field(key, text.as_str()) {
                    normalized.insert(key.clone(), Value::from(safe));
                }
            }
            Value::Number(number) => {
                if NUMBER_FIELDS.contains(&key.as_str()) {
                    normalized.insert(key.clone(), Value::from(bounded_number(*number)));
                } else if key == "httpStatus" && valid_http_status(*number) {
                    normalized.insert(key.clone(), Value::from(*number as i64));
                }
            }
            Value::Bool(flag) => {
                if BOOLEAN_FIELDS.contains(&key.as_str()) {
                    normalized.insert(key.clone(), Value::from(*flag));
                }
            }
            Value::Null => {
                if matches!(key.as_str(), "errorType" | "fingerprint" | "remoteCode") {
                    normalized.insert(key.clone(), Value::Null);
                }
            }
            _ => {}
        }
    }
    (!normalized.is_empty()).then_some(normalized)
}

/// `exportableDiagnosticFields`: normalized minus the two development-only fields.
pub fn exportable_fields(fields: Option<&Object>) -> Option<Object> {
    let normalized = normalize_fields(fields)?;
    let mut projected = Object::new();
    for (key, value) in normalized.iter() {
        if !EXCLUDED_EXPORT_FIELDS.contains(&key.as_str()) {
            projected.insert(key.clone(), value.clone());
        }
    }
    (!projected.is_empty()).then_some(projected)
}

/// `createDiagnosticEvent`.
pub fn create_event(input: EventInput, session_id: &str, now_ms: i64) -> Event {
    let operation_id = safe_operation_id(input.operation_id.as_deref());
    let fields = normalize_fields(input.fields.as_ref());
    let mut event = Event {
        version: DIAGNOSTIC_EVENT_VERSION,
        at: iso_from_ms(now_ms),
        session_id: session_id.to_owned(),
        level: input.level,
        area: input.area,
        event: safe_event_name(&input.event),
        operation_id,
        duration_ms: input.duration_ms.map(|value| bounded_number(value).max(0)),
        outcome: input.outcome,
        code: input.code,
        fields,
    };
    let serialized = aiden_json::to_string(&event.to_value());
    if serialized.len() > MAX_DIAGNOSTIC_EVENT_BYTES {
        let mut fields = Object::new();
        fields.insert("truncated", Value::Bool(true));
        event = Event {
            version: DIAGNOSTIC_EVENT_VERSION,
            at: event.at,
            session_id: session_id.to_owned(),
            level: event.level,
            area: event.area,
            event: event.event,
            operation_id: None,
            duration_ms: None,
            outcome: event.outcome,
            code: event.code,
            fields: Some(fields),
        };
    }
    event
}

/// An error the journal may classify. Mirrors the structural fields the TS projection reads
/// (`name`, `code`, `status`/`statusCode`, `cause`) without ever touching message text for output.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiagnosticError {
    pub name: Option<String>,
    pub code: Option<String>,
    pub status: Option<i64>,
    pub cause: Option<Box<DiagnosticError>>,
    /// The envelope has its own string `message` (SDK structural errors).
    pub structural: bool,
}

impl DiagnosticError {
    /// A named error class (`new TypeError`, DOMException, …).
    pub fn named(name: &str) -> Self {
        Self { name: Some(name.to_owned()), ..Self::default() }
    }

    /// A structural SDK envelope with a message and optional cause.
    pub fn structural(cause: Option<Self>) -> Self {
        Self { structural: true, cause: cause.map(Box::new), ..Self::default() }
    }

    /// With an errno-style code.
    pub fn with_code(mut self, code: &str) -> Self {
        self.code = Some(code.to_owned());
        self
    }

    /// With an HTTP status.
    pub fn with_status(mut self, status: i64) -> Self {
        self.status = Some(status);
        self
    }

    /// With a cause.
    pub fn with_cause(mut self, cause: Self) -> Self {
        self.cause = Some(Box::new(cause));
        self
    }
}

/// `DiagnosticErrorProjection`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorProjection {
    pub code: Code,
    pub error_type: &'static str,
    pub cause_code: Option<Code>,
    pub http_status: Option<i64>,
    pub fingerprint: String,
}

fn error_name(error: &DiagnosticError) -> &'static str {
    error.name.as_deref().map_or("UnknownError", normalize_error_type)
}

fn diagnostic_code_for(error: &DiagnosticError) -> Code {
    let name = error.name.as_deref().unwrap_or_default();
    let code = error.code.as_deref().unwrap_or_default().to_ascii_uppercase();
    if name == "AbortError" || code == "ABORT_ERR" {
        return "cancelled";
    }
    if name == "TimeoutError" {
        return "timed-out";
    }
    match code.as_str() {
        "SUBAGENT_TREE_BUDGET_EXHAUSTED" => return "contract-rejected",
        "ENOENT" => return "not-found",
        "EACCES" | "EPERM" => return "permission-denied",
        "ENOSPC" | "EDQUOT" => return "disk-full",
        "ETIMEDOUT" | "ESOCKETTIMEDOUT" => return "timed-out",
        "ECONNREFUSED" | "ECONNRESET" | "ENETUNREACH" | "EHOSTUNREACH" | "EAI_AGAIN" | "ENOTFOUND"
        | "UND_ERR_SOCKET" => {
            return "network-failed";
        }
        _ => {}
    }
    if let Some(status) = error.status {
        match status {
            401 | 403 => return "authentication-failed",
            404 => return "not-found",
            429 => return "rate-limited",
            408 | 504 => return "timed-out",
            400 | 422 => return "invalid-request",
            value if value >= 500 => return "service-unavailable",
            _ => {}
        }
    }
    "unknown"
}

/// `projectDiagnosticError`.
pub fn project_error(error: &DiagnosticError) -> ErrorProjection {
    let error_type = error_name(error);
    let mut chain: Vec<&DiagnosticError> = Vec::new();
    let mut current = Some(error);
    while let Some(candidate) = current {
        if chain.len() >= 5 || chain.iter().any(|seen| std::ptr::eq(*seen, candidate)) {
            break;
        }
        chain.push(candidate);
        current = candidate.cause.as_deref();
    }
    let outer_code = diagnostic_code_for(error);
    let classified_cause = chain.iter().skip(1).find(|cause| diagnostic_code_for(cause) != "unknown").copied();
    let cause_code = classified_cause.map(diagnostic_code_for);
    let code = if outer_code == "unknown" { cause_code.unwrap_or(outer_code) } else { outer_code };
    let source = if outer_code == "unknown" { classified_cause.unwrap_or(error) } else { error };
    let http_status = source.status;
    let safe_source = format!(
        "{error_type}:{code}:{}:{}",
        cause_code.unwrap_or("unknown"),
        http_status.map_or_else(|| "unknown".to_owned(), |s| s.to_string())
    );
    let digest = Sha256::digest(safe_source.as_bytes());
    let fingerprint = digest.iter().take(8).map(|byte| format!("{byte:02x}")).collect();
    ErrorProjection { code, error_type, cause_code, http_status, fingerprint }
}

/// `rendererDiagnosticClassification`.
pub fn renderer_classification(error_type: &str, suppressed: u32) -> (Code, Outcome) {
    if error_type == "AbortError" {
        ("cancelled", Outcome::Cancelled)
    } else if suppressed > 0 {
        ("renderer-exception", Outcome::Degraded)
    } else {
        ("renderer-exception", Outcome::Failed)
    }
}

/// `LEGACY_AREA_MAP`.
pub fn legacy_area(scope: &str) -> Area {
    match scope {
        "app" | "main" => Area::App,
        "assistant" => Area::Assistant,
        "aiden-remote" => Area::Remote,
        "bots" => Area::Bots,
        "chat" => Area::Chat,
        "config" => Area::Config,
        "devlog" | "dev-log" | "process" => Area::Diagnostics,
        "dictation" => Area::Dictation,
        "electron" | "electron-lifecycle" => Area::Electron,
        "git" => Area::Git,
        "handlers" | "ipc" => Area::Ipc,
        "main-window" => Area::Renderer,
        "mcp" | "mcp-oauth" => Area::Mcp,
        "models" | "models-catalog" => Area::Models,
        "pi" => Area::Generation,
        "providers" | "provider-auth" => Area::Providers,
        "renderer-lifecycle" | "renderer" => Area::Renderer,
        "schedule" | "scheduled-tasks" => Area::Schedules,
        "shortcut" => Area::Shortcuts,
        "subagents" => Area::Subagents,
        "telegram" => Area::Telegram,
        "terminal" => Area::Terminal,
        "updater" => Area::Updater,
        "usage" => Area::Usage,
        "voice" => Area::Voice,
        _ => Area::Diagnostics,
    }
}

/// `legacyEventName`.
pub fn legacy_event_name(level: Level, area: Area) -> String {
    let suffix = match level {
        Level::Error => "failed",
        Level::Warn => "degraded",
        _ => return "legacy-log".to_owned(),
    };
    format!("{}-{suffix}", area.as_str())
}

/// The `fields` object a legacy call describes, before the runtime projection.
pub fn legacy_fields(scope: &str, message: Option<String>, projection: Option<&ErrorProjection>) -> Object {
    let mut fields = Object::new();
    let safe_scope = if is_safe_name(scope) { scope } else { "unknown" };
    fields.insert("legacyScope", Value::from(safe_scope));
    if let Some(message) = message
        && !message.is_empty()
    {
        fields.insert("message", Value::from(message));
    }
    if let Some(projection) = projection {
        fields.insert("errorType", Value::from(projection.error_type));
        fields.insert("fingerprint", Value::from(projection.fingerprint.clone()));
        if let Some(cause_code) = projection.cause_code {
            fields.insert("causeCode", Value::from(cause_code));
        }
        if let Some(status) = projection.http_status {
            fields.insert("httpStatus", Value::from(status));
        }
    }
    fields
}

/// `legacyText`: text values joined, error/proxy values omitted, then truncated to 1 024. Free
/// text redacts credentials and paths before it can reach a development journal.
pub fn legacy_text(values: impl IntoIterator<Item = String>) -> String {
    let joined = values.into_iter().collect::<Vec<_>>().join(" ");
    clip_text(&redact_free_text(&joined), 1_024)
}

fn credential_key(token: &str) -> bool {
    let key = token
        .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
        .to_ascii_lowercase()
        .replace('-', "_");
    matches!(
        key.as_str(),
        "password"
            | "passwd"
            | "pwd"
            | "token"
            | "access_token"
            | "refresh_token"
            | "id_token"
            | "api_key"
            | "apikey"
            | "authorization"
            | "cookie"
            | "set_cookie"
            | "secret"
            | "client_secret"
            | "credential"
            | "credentials"
            | "session_id"
            | "private_token"
            | "signing_key"
    )
}

fn redact_free_text(text: &str) -> String {
    let mut out = Vec::new();
    let mut redact_next = false;
    for token in text.split_whitespace() {
        if redact_next {
            out.push("[REDACTED]".to_owned());
            redact_next = false;
            continue;
        }
        let lower = token.to_ascii_lowercase();
        if lower == "bearer" || lower == "basic" {
            out.push(token.to_owned());
            redact_next = true;
            continue;
        }
        let assignment = token.split_once('=').or_else(|| token.split_once(':'));
        if let Some((key, _value)) = assignment
            && credential_key(key)
        {
            out.push(format!("{key}=[REDACTED]"));
            continue;
        }
        if token.contains("://") || token.starts_with('/') || token.contains(":\\") {
            out.push("[REDACTED PATH]".to_owned());
            continue;
        }
        out.push(token.to_owned());
    }
    out.join(" ")
}

/// `valid diagnostic event name`, for the export projection.
pub fn is_diagnostic_event_name(value: &str) -> bool {
    valid_event_name(value)
}

/// A parse helper for export projection: the code list.
pub fn is_diagnostic_code(value: &str) -> bool {
    valid_code(value).is_some()
}

/// A map of string keys to values for tests.
pub fn fields(entries: impl IntoIterator<Item = (&'static str, Value)>) -> Object {
    let mut object = Object::new();
    for (key, value) in entries {
        object.insert(key.to_owned(), value);
    }
    object
}

/// A map of owned string keys to values (field order preserved).
pub type FieldMap = BTreeMap<String, Value>;

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month_prime = (month + 9) % 12;
    let day_of_year = (153 * month_prime + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 { month_prime + 3 } else { month_prime - 9 };
    (year + i64::from(month <= 2), month, day)
}

/// `Date#toISOString` for a UTC instant: `YYYY-MM-DDTHH:MM:SS.mmmZ`.
pub fn iso_from_ms(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let rem = ms.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    let hour = rem / 3_600_000;
    let minute = rem % 3_600_000 / 60_000;
    let second = rem % 60_000 / 1_000;
    let millis = rem % 1_000;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// `Date.parse` for the fixed UTC ISO form the journal writes (fraction optional).
pub fn ms_from_iso(value: &str) -> Option<i64> {
    let value = value.trim();
    let (date, rest) = value.split_once('T')?;
    let rest = rest.strip_suffix('Z')?;
    let mut date_parts = date.split('-');
    let year: i64 = date_parts.next()?.parse().ok()?;
    let month: i64 = date_parts.next()?.parse().ok()?;
    let day: i64 = date_parts.next()?.parse().ok()?;
    if date_parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let (clock, fraction) = rest.split_once('.').map_or((rest, ""), |(clock, fraction)| (clock, fraction));
    let mut clock_parts = clock.split(':');
    let hour: i64 = clock_parts.next()?.parse().ok()?;
    let minute: i64 = clock_parts.next()?.parse().ok()?;
    let second: i64 = clock_parts.next()?.parse().ok()?;
    if clock_parts.next().is_some() || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let millis: i64 = if fraction.is_empty() {
        0
    } else {
        if fraction.len() > 3 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let padded = format!("{fraction:0<3}");
        padded.parse().ok()?
    };
    Some(days_from_civil(year, month, day) * 86_400_000 + hour * 3_600_000 + minute * 60_000 + second * 1_000 + millis)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_round_trips() {
        for ms in [0, 1_767_225_600_000, 1_793_350_800_000, 1_793_435_999_999] {
            let text = iso_from_ms(ms);
            assert_eq!(ms_from_iso(&text), Some(ms), "{text}");
        }
        assert_eq!(iso_from_ms(1_767_225_600_000), "2026-01-01T00:00:00.000Z");
    }

    #[test]
    fn production_projection_drops_development_fields() {
        let fields = fields([
            ("legacyScope", Value::from("providers")),
            ("message", Value::from("secret")),
            ("errorType", Value::from("TypeError")),
        ]);
        let projected = exportable_fields(Some(&fields)).unwrap_or_default();
        assert_eq!(projected.len(), 1);
        assert_eq!(projected.get("errorType").and_then(Value::as_str), Some("TypeError"));
    }

    #[test]
    fn fingerprints_group_closed_causes() {
        let first = project_error(&DiagnosticError::named("BotRuntimeInventoryLeaseInvalidError"));
        let second = project_error(&DiagnosticError::named("BotCapabilityUnavailableError").with_code("ECONNREFUSED"));
        assert_eq!(first.error_type, "BotRuntimeInventoryLeaseInvalidError");
        assert_eq!(second.error_type, "BotCapabilityUnavailableError");
        assert_ne!(first.fingerprint, second.fingerprint);
    }

    #[test]
    fn every_sanitizer_pattern_compiles() {
        assert_eq!(SANITIZERS.as_ref().map(Vec::len), Some(12));
        assert!(WHITESPACE.is_some());
    }

    #[test]
    fn identifiers_glued_to_non_ascii_letters_are_still_redacted() {
        // JS `\b` (u flag) is the ASCII boundary: `日本` is not a word character there.
        let hex = "0123456789abcdef0123456789abcdef";
        assert_eq!(sanitize_diagnostic_text(&format!("日本{hex}"), 500), "日本[REDACTED ID]");
        assert_eq!(sanitize_diagnostic_text("éa1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d", 500), "é[REDACTED ID]");
        assert_eq!(sanitize_diagnostic_text("voirhttps://example.test/x", 500), "voirhttps://example.test/x");
        assert_eq!(sanitize_diagnostic_text("ü https://example.test/x", 500), "ü [REDACTED URL]");
    }

    #[test]
    fn bare_tokens_are_case_sensitive_like_ts() {
        // `BARE_CREDENTIAL_TOKEN` has no `i` flag: `sk-` is a token prefix, `SK-` is not.
        assert_eq!(sanitize_diagnostic_text("key sk-abcdefgh12", 500), "key [REDACTED TOKEN]");
        assert_eq!(sanitize_diagnostic_text("key SK-ABCDEFGH12", 500), "key SK-ABCDEFGH12");
    }

    #[test]
    fn hostile_input_never_panics_and_never_leaks_partly_scrubbed_text() {
        let hostile = format!("/{}", "a/".repeat(200_000));
        let out = sanitize_diagnostic_text(&hostile, 500);
        assert!(out.is_empty() || out == "[REDACTED PATH]", "{out}");
    }

    #[test]
    fn diagnostic_mode_enabled_retains_upload_enabled_false() {
        let mut input_fields = Object::new();
        input_fields.insert("uploadEnabled", Value::from(false));
        let event = create_event(
            EventInput::new(Level::Warn, Area::Diagnostics, "diagnostic-mode-enabled")
                .outcome(Outcome::Started)
                .fields(input_fields),
            "session-test",
            1_767_225_600_000,
        );
        assert_eq!(event.field("uploadEnabled").and_then(Value::as_bool), Some(false));
        let projected = exportable_fields(event.fields.as_ref()).unwrap_or_default();
        assert_eq!(projected.get("uploadEnabled").and_then(Value::as_bool), Some(false));
    }
}
