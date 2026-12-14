//! Subagent runtime diagnostic journal and sanitization
//! (`main/services/subagents/subagent-runtime-journal.ts` and `subagent-runtime-diagnostics.ts`).
//!
//! Owned single-writer queue modeled after [`crate::diagnostic_journal::Journal`]: writes,
//! retention sweeps, export snapshots and deletions share one FIFO queue so an export snapshots
//! every record accepted before its queue barrier and a deletion runs strictly after already
//! accepted writes.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, UNIX_EPOCH};

use aiden_core::{Clock, IdSource, RandomIds, SystemClock};
use aiden_json::{Object, Value};
use fancy_regex::Regex as FancyRegex;
use serde::{Deserialize, Serialize};

use crate::diagnostic_contract::{self as contract, sanitize_diagnostic_text};
use crate::diagnostic_journal::JournalError;

/// `MAX_SUBAGENT_RUNTIME_LOG_BYTES` (2 MiB).
pub const MAX_SUBAGENT_RUNTIME_LOG_BYTES: u64 = 2 * 1024 * 1024;
/// `MAX_SUBAGENT_RUNTIME_LOG_AGE_MS` (7 days).
pub const MAX_SUBAGENT_RUNTIME_LOG_AGE_MS: i64 = 7 * 24 * 60 * 60 * 1_000;
/// `MAX_SUBAGENT_STARTUP_STDERR_BYTES` (16 KiB).
pub const MAX_SUBAGENT_STARTUP_STDERR_BYTES: usize = 16 * 1024;
/// `SUBAGENT_RUNTIME_LOG_FILENAME`.
pub const SUBAGENT_RUNTIME_LOG_FILENAME: &str = "subagent-runtime.log";

const MAX_FIELD_CHARS: usize = 240;
const MAX_DETAIL_CHARS: usize = 1_024;
const MAX_SANITIZED_CHARS: usize = 2_048;

/// `SUBAGENT_RUNTIME_DIAGNOSTIC_STAGES`.
pub const SUBAGENT_RUNTIME_DIAGNOSTIC_STAGES: [&str; 7] =
    ["launch", "bootstrap", "protocol", "provider_hook", "provider", "runtime", "cleanup"];

/// `SUBAGENT_RUNTIME_DIAGNOSTIC_CODES`.
pub const SUBAGENT_RUNTIME_DIAGNOSTIC_CODES: [&str; 13] = [
    "launch_failed",
    "pre_ready_exit",
    "worker_fatal",
    "invalid_message",
    "ipc_budget_exceeded",
    "readiness_ack_failed",
    "terminal_ack_failed",
    "provider_hook_failed",
    "provider_failure",
    "stream_reconstruction_failed",
    "worker_exit",
    "cleanup_failed",
    "unknown",
];

/// `SUBAGENT_RUNTIME_FAILURES`.
pub const SUBAGENT_RUNTIME_FAILURES: [&str; 4] = ["inference-startup", "inference", "policy", "provider"];

/// `PROVIDER_FAILURE_CATEGORIES` (`renderer/shared/provider-failure.ts`).
pub const PROVIDER_FAILURE_CATEGORIES: [&str; 11] = [
    "authentication",
    "authorization",
    "rate_limit",
    "quota",
    "context_overflow",
    "invalid_request",
    "model_unavailable",
    "timeout",
    "network",
    "server",
    "unknown",
];

#[cfg(any(target_os = "macos", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd"))]
const O_NOFOLLOW_FLAG: i32 = 0x0100;
#[cfg(target_os = "linux")]
const O_NOFOLLOW_FLAG: i32 = 0o400_000;
#[cfg(not(any(
    target_os = "macos",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "linux"
)))]
const O_NOFOLLOW_FLAG: i32 = 0;

/// One structured subagent runtime diagnostic item (`SubagentProcessDiagnostic`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentProcessDiagnostic {
    pub stage: String,
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<Option<i64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// One failure record accepted by the subagent runtime journal (`SubagentRuntimeFailureRecord`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentRuntimeFailureRecord {
    pub diagnostic_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_id: Option<String>,
    pub provider_id: String,
    pub model_id: String,
    pub failure: String,
    pub attempts: i64,
    pub diagnostics: Vec<SubagentProcessDiagnostic>,
}

/// `createSubagentDiagnosticId()`.
pub fn create_subagent_diagnostic_id() -> String {
    format!("SA-{}", RandomIds.uuid())
}

// ---------------------------------------------------------------------------------------------
// Sanitization (`sanitizeSubagentDiagnosticText` + `BoundedSubagentDiagnosticCapture`)

static ANSI_ESCAPE_RE: LazyLock<Option<FancyRegex>> =
    LazyLock::new(|| FancyRegex::new(r"\x1b\[[0-?]*[ -/]*[@-~]").ok());

static PRIVATE_KEY_BLOCK_RE: LazyLock<Option<FancyRegex>> = LazyLock::new(|| {
    FancyRegex::new(
        r"(?is)-----BEGIN (?:[A-Z0-9 ]*PRIVATE KEY|OPENSSH PRIVATE KEY|SSH2 ENCRYPTED PRIVATE KEY|PGP PRIVATE KEY BLOCK)-----[\s\S]*?(?:-----END (?:[A-Z0-9 ]*PRIVATE KEY|OPENSSH PRIVATE KEY|SSH2 ENCRYPTED PRIVATE KEY|PGP PRIVATE KEY BLOCK)-----|$)",
    )
    .ok()
});

static YAML_BLOCK_SCALAR_SECRET_RE: LazyLock<Option<FancyRegex>> = LazyLock::new(|| {
    FancyRegex::new(
        r#"(?i)((?<![A-Za-z0-9_-])(?:\*{1,2}|_{1,2}|~~)?["'`]?(?:[a-z0-9_-]{0,32}(?:api|auth|access|client|encryption|github|id|private|refresh|secret|signing|session|aws|db|database)[._-]?)?(?:key|token|secret|password|passwd|pwd|cookie|credential|credentials|authorization|connection_string|database_url|db_url)["'`]?(?:\*{1,2}|_{1,2}|~~)?\s*:\s*)[>|][+-]?[1-9]?[^\r\n]*(?:\r?\n(?:[ \t]+[^\r\n]*|(?=\r?\n|$)))+"#,
    )
    .ok()
});

static BARE_CREDENTIAL_TOKEN_RE: LazyLock<Option<FancyRegex>> = LazyLock::new(|| {
    FancyRegex::new(
        r"(?<![A-Za-z0-9])(?:(?:AKIA|ASIA)[0-9A-Z]{16}|AIza[0-9A-Za-z_-]{20,}|SG\.[0-9A-Za-z_-]{12,}\.[0-9A-Za-z_-]{12,}|eyJ[0-9A-Za-z_-]{10,}\.[0-9A-Za-z_-]{10,}\.[0-9A-Za-z_-]{10,}|gh[pousr]_[0-9A-Za-z]{16,}|github_pat_[0-9A-Za-z_]{16,}|glpat-[0-9A-Za-z_-]{10,}|hf_[0-9A-Za-z]{10,}|npm_[0-9A-Za-z]{10,}|pypi-[0-9A-Za-z_-]{10,}|sk-[0-9A-Za-z_-]{8,}|(?:sk|rk)_(?:live|test)_[0-9A-Za-z]{12,}|xox[baprs]-[0-9A-Za-z-]{8,}|ya29\.[0-9A-Za-z_-]{10,}|(?:r8_|gsk_|pplx-|csk-|nvapi-)[0-9A-Za-z_-]{16,}|tskey-(?:auth|api)-[0-9A-Za-z_-]{16,}|[0-9a-fA-F]{8}-(?:[0-9a-fA-F]{4}-){3}[0-9a-fA-F]{12}:[0-9A-Za-z_-]{16,})(?![A-Za-z0-9])",
    )
    .ok()
});

static BEARER_RE: LazyLock<Option<FancyRegex>> =
    LazyLock::new(|| FancyRegex::new(r"(?i)(?<![A-Za-z0-9])Bearer\s+[A-Za-z0-9._~+/=-]+").ok());

static BASIC_RE: LazyLock<Option<FancyRegex>> =
    LazyLock::new(|| FancyRegex::new(r"(?i)(?<![A-Za-z0-9])Basic\s+[A-Za-z0-9+/=]+").ok());

static ASSIGNED_SECRET_RE: LazyLock<Option<FancyRegex>> = LazyLock::new(|| {
    FancyRegex::new(
        r#"(?i)((?<![A-Za-z0-9_-])(?:[A-Za-z0-9._-]{0,32}(?:api|auth|access|aws|client|db|database|encryption|github|id|private|refresh|secret|session|signing|x)[._-]?)?(?:api[._-]?key|auth(?:orization)?(?:[._-]?token)?|access[._-]?token|aws[._-]?(?:access[._-]?key[._-]?id|secret[._-]?access[._-]?key|session[._-]?token)|client[._-]?secret|connection[._-]?string|cookie|credentials?|database[._-]?url|db[._-]?url|encryption[._-]?key|github[._-]?token|id[._-]?token|passwd|password|private[._-]?token|pwd|refresh[._-]?token|secret(?:[._-]?(?:key|token))?|session(?:[._-]?id)?|set[._-]?cookie|signing[._-]?key|token)\s*[:=]\s*)([^\s,;'"`<>]+|'[^']*'|`[^`]*`|"[^"]*")"#,
    )
    .ok()
});

static URL_RE: LazyLock<Option<FancyRegex>> =
    LazyLock::new(|| FancyRegex::new(r#"(?i)\b(?:https?|wss?)://[^\s"'<>]+"#).ok());

static FILE_URL_RE: LazyLock<Option<FancyRegex>> =
    LazyLock::new(|| FancyRegex::new(r#"(?i)\bfile:///[^\s"'<>]+"#).ok());

static POSIX_PATH_RE: LazyLock<Option<FancyRegex>> = LazyLock::new(|| {
    FancyRegex::new(
        r#"(^|[\s"'(\[=:])/(?:Users|home|private|tmp|var|etc|opt|usr|Volumes|Applications|Library|System|root|srv|mnt)/[^\s"'<>)\],;]+"#,
    )
    .ok()
});

static WIN_PATH_RE: LazyLock<Option<FancyRegex>> =
    LazyLock::new(|| FancyRegex::new(r#"(^|[\s"'(\[=:])[A-Za-z]:[\\/][^\s"'<>)\],;]+"#).ok());

fn is_c0_or_c1_non_newline(ch: char) -> bool {
    let c = ch as u32;
    (c <= 0x08) || c == 0x0b || c == 0x0c || (0x0e..=0x1f).contains(&c) || (0x7f..=0x9f).contains(&c)
}

fn replace_re(re: &Option<FancyRegex>, input: &str, replacement: &str) -> String {
    match re {
        Some(pattern) => pattern.replace_all(input, replacement).into_owned(),
        None => "[REDACTED DIAGNOSTIC]".to_owned(),
    }
}

fn contains_secret_shape(text: &str) -> bool {
    BARE_CREDENTIAL_TOKEN_RE.as_ref().is_none_or(|r| r.is_match(text).unwrap_or(true))
        || BEARER_RE.as_ref().is_none_or(|r| r.is_match(text).unwrap_or(true))
        || BASIC_RE.as_ref().is_none_or(|r| r.is_match(text).unwrap_or(true))
        || ASSIGNED_SECRET_RE.as_ref().is_none_or(|r| r.is_match(text).unwrap_or(true))
        || PRIVATE_KEY_BLOCK_RE.as_ref().is_none_or(|r| r.is_match(text).unwrap_or(true))
}

fn percent_decode_once(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut changed = false;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            changed = true;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    if !changed {
        return None;
    }
    String::from_utf8(out).ok()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn redact_single_pass(input: &str) -> String {
    let mut s = replace_re(&PRIVATE_KEY_BLOCK_RE, input, "[REDACTED PRIVATE KEY]");
    s = replace_re(&YAML_BLOCK_SCALAR_SECRET_RE, &s, "${1}[REDACTED]");
    s = replace_re(&BEARER_RE, &s, "Bearer [REDACTED]");
    s = replace_re(&BASIC_RE, &s, "Basic [REDACTED]");
    s = replace_re(&ASSIGNED_SECRET_RE, &s, "${1}[REDACTED]");
    s = replace_re(&BARE_CREDENTIAL_TOKEN_RE, &s, "[REDACTED]");
    s = replace_re(&URL_RE, &s, "[REDACTED URL]");
    s = replace_re(&FILE_URL_RE, &s, "[REDACTED PATH]");
    s = replace_re(&POSIX_PATH_RE, &s, "${1}[REDACTED PATH]");
    s = replace_re(&WIN_PATH_RE, &s, "${1}[REDACTED PATH]");
    s
}

fn inspect_and_redact_line(line: &str) -> String {
    let has_ctrl = line.chars().any(is_c0_or_c1_non_newline);
    let has_pct = line.contains('%');

    // Inspect percent-encoded payloads (e.g. `encodeURIComponent("x-api-key: r8_...\n...")` or `%00` inside a secret).
    if has_pct && let Some(decoded) = percent_decode_once(line) {
        let stripped_decoded: String = decoded.chars().filter(|c| !is_c0_or_c1_non_newline(*c)).collect();
        if contains_secret_shape(&decoded) || contains_secret_shape(&stripped_decoded) {
            // Re-run redaction line by line on decoded form so benign lines survive while secrets vanish.
            let cleaned: Vec<String> = decoded
                .split('\n')
                .map(|sub| {
                    let sub_stripped: String = sub.chars().filter(|c| !is_c0_or_c1_non_newline(*c)).collect();
                    if sub.chars().any(is_c0_or_c1_non_newline) && contains_secret_shape(&sub_stripped) {
                        redact_control_split_tokens(sub)
                    } else {
                        redact_single_pass(sub)
                    }
                })
                .collect();
            return cleaned.join(" ");
        }
    }

    if has_ctrl {
        // Check if stripping control chars exposes a credential split across controls (e.g. `r8_Replica\0te...` or `Bearer Foo\0Bar`).
        let stripped: String = line.chars().filter(|c| !is_c0_or_c1_non_newline(*c)).collect();
        if contains_secret_shape(&stripped) {
            return redact_control_split_tokens(line);
        }
        // Benign control-bearing line: replace controls with spaces and run normal redaction.
        let spaced: String = line.chars().map(|c| if is_c0_or_c1_non_newline(c) { ' ' } else { c }).collect();
        return redact_single_pass(&spaced);
    }

    redact_single_pass(line)
}

/// Redacts tokens/clauses containing embedded control characters when stripping those controls
/// reveals a credential, while preserving unrelated plain words on the same line.
fn redact_control_split_tokens(line: &str) -> String {
    // Split on ASCII space/tab (preserving control characters inside whitespace-delimited tokens!).
    let tokens: Vec<&str> = line.split([' ', '\t']).collect();
    let mut out = Vec::with_capacity(tokens.len());
    let mut i = 0;
    while i < tokens.len() {
        let tok = tokens[i];
        let tok_stripped: String = tok.chars().filter(|c| !is_c0_or_c1_non_newline(*c)).collect();
        // Check `Bearer <ctrl-split-token>` or `Basic <ctrl-split-token>` across two space-separated tokens.
        if (tok_stripped.eq_ignore_ascii_case("Bearer") || tok_stripped.eq_ignore_ascii_case("Basic"))
            && i + 1 < tokens.len()
        {
            let next_stripped: String = tokens[i + 1].chars().filter(|c| !is_c0_or_c1_non_newline(*c)).collect();
            let combined = format!("{tok_stripped} {next_stripped}");
            if contains_secret_shape(&combined) {
                out.push("[REDACTED CONTROL-SPLIT TEXT]".to_owned());
                i += 2;
                continue;
            }
        }
        if tok.chars().any(is_c0_or_c1_non_newline) {
            if contains_secret_shape(&tok_stripped) {
                out.push("[REDACTED CONTROL-SPLIT TEXT]".to_owned());
            } else {
                let spaced: String = tok.chars().map(|c| if is_c0_or_c1_non_newline(c) { ' ' } else { c }).collect();
                out.push(redact_single_pass(&spaced));
            }
        } else {
            out.push(redact_single_pass(tok));
        }
        i += 1;
    }
    out.join(" ")
}

/// `sanitizeSubagentDiagnosticText(value)`.
pub fn sanitize_subagent_diagnostic_text(value: &str) -> String {
    let without_ansi = replace_re(&ANSI_ESCAPE_RE, value, "");
    // Multiline credential blocks (private keys, YAML block scalars) must be redacted whole before
    // any per-line split can detach their header line from their body lines.
    let mut multiline_safe = replace_re(&PRIVATE_KEY_BLOCK_RE, &without_ansi, "[REDACTED PRIVATE KEY]");
    multiline_safe = replace_re(&YAML_BLOCK_SCALAR_SECRET_RE, &multiline_safe, "${1}[REDACTED]");

    let inspected = multiline_safe.split('\n').map(inspect_and_redact_line).collect::<Vec<_>>().join("\n");
    let no_controls: String = inspected.chars().map(|c| if is_c0_or_c1_non_newline(c) { ' ' } else { c }).collect();
    let dev_redacted = sanitize_diagnostic_text(&no_controls, no_controls.len().max(4_096));
    let urls_and_paths = redact_single_pass(&dev_redacted);
    let collapsed = urls_and_paths.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(MAX_SANITIZED_CHARS).collect()
}

/// Retain only a bounded tail of startup stderr (`BoundedSubagentDiagnosticCapture`).
#[derive(Debug, Clone)]
pub struct BoundedSubagentDiagnosticCapture {
    max_bytes: usize,
    value: Vec<u8>,
    enabled: bool,
}

impl BoundedSubagentDiagnosticCapture {
    /// Creates a new capture bounded to `max_bytes` (must be >= 1).
    pub fn new(max_bytes: usize) -> Result<Self, String> {
        if max_bytes < 1 {
            return Err("Invalid subagent diagnostic capture budget.".to_owned());
        }
        Ok(Self { max_bytes, value: Vec::new(), enabled: true })
    }

    /// Creates a capture with the default [`MAX_SUBAGENT_STARTUP_STDERR_BYTES`] budget.
    pub fn default_budget() -> Self {
        Self { max_bytes: MAX_SUBAGENT_STARTUP_STDERR_BYTES, value: Vec::new(), enabled: true }
    }

    /// Appends bytes if capture is still enabled, retaining only the last `max_bytes`.
    pub fn append(&mut self, chunk: &[u8]) {
        if !self.enabled {
            return;
        }
        self.value.extend_from_slice(chunk);
        if self.value.len() > self.max_bytes {
            let drain = self.value.len() - self.max_bytes;
            self.value.drain(..drain);
        }
    }

    /// Freezes capture once startup readiness is acknowledged.
    pub fn stop(&mut self) {
        self.enabled = false;
    }

    /// Returns the sanitized captured text, or `None` if empty.
    pub fn text(&self) -> Option<String> {
        let raw = String::from_utf8_lossy(&self.value);
        let text = sanitize_subagent_diagnostic_text(&raw);
        if text.is_empty() { None } else { Some(text) }
    }
}

// ---------------------------------------------------------------------------------------------
// Export projection (`projectSubagentRecord`)

const SUBAGENT_RECORD_KEYS: [&str; 10] = [
    "at",
    "diagnosticId",
    "runId",
    "generationId",
    "childId",
    "providerId",
    "modelId",
    "failure",
    "attempts",
    "diagnostics",
];

const SUBAGENT_DIAG_ITEM_KEYS: [&str; 6] = ["stage", "code", "durationMs", "exitCode", "providerCategory", "detail"];

fn is_safe_int(n: f64) -> bool {
    n.is_finite() && n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0
}

/// Projects and validates a single subagent runtime journal line for export
/// (`projectSubagentRecord` in `main/services/diagnostic-support.ts`).
///
/// Strips `diagnosticId`, `runId`, `generationId`, `childId`, `providerId`, `modelId`, and `detail`
/// and rejects any open-string categorical field or unknown key.
pub fn project_subagent_record(value: &Value) -> Option<Value> {
    let record = value.as_object()?;
    if record.keys().any(|k| !SUBAGENT_RECORD_KEYS.contains(&k.as_str())) {
        return None;
    }
    let at = record.get("at").and_then(Value::as_str)?;
    if at.len() > 32 || contract::ms_from_iso(at).is_none() {
        return None;
    }
    let diagnostic_id = record.get("diagnosticId").and_then(Value::as_str)?;
    if diagnostic_id.len() > 80 {
        return None;
    }
    let provider_id = record.get("providerId").and_then(Value::as_str)?;
    if provider_id.len() > 240 {
        return None;
    }
    let model_id = record.get("modelId").and_then(Value::as_str)?;
    if model_id.len() > 240 {
        return None;
    }
    let failure = record.get("failure").and_then(Value::as_str)?;
    if !SUBAGENT_RUNTIME_FAILURES.contains(&failure) {
        return None;
    }
    let attempts = record.get("attempts").and_then(Value::as_f64)?;
    if !is_safe_int(attempts) || !(1.0..=16.0).contains(&attempts) {
        return None;
    }
    for key in ["runId", "generationId", "childId"] {
        if let Some(v) = record.get(key) {
            let s = v.as_str()?;
            if s.len() > 240 {
                return None;
            }
        }
    }
    let raw_diags = record.get("diagnostics").and_then(Value::as_array)?;
    if raw_diags.len() > 4 {
        return None;
    }
    let mut diagnostics = Vec::with_capacity(raw_diags.len());
    for entry in raw_diags {
        let item = entry.as_object()?;
        if item.keys().any(|k| !SUBAGENT_DIAG_ITEM_KEYS.contains(&k.as_str())) {
            return None;
        }
        let stage = item.get("stage").and_then(Value::as_str)?;
        if !SUBAGENT_RUNTIME_DIAGNOSTIC_STAGES.contains(&stage) {
            return None;
        }
        let code = item.get("code").and_then(Value::as_str)?;
        if !SUBAGENT_RUNTIME_DIAGNOSTIC_CODES.contains(&code) {
            return None;
        }
        let mut projected_item = Object::new();
        projected_item.insert("stage", Value::from(stage));
        projected_item.insert("code", Value::from(code));
        if let Some(v) = item.get("durationMs") {
            let n = v.as_f64()?;
            if !is_safe_int(n) || n < 0.0 {
                return None;
            }
            projected_item.insert("durationMs", Value::from(n));
        }
        if let Some(v) = item.get("exitCode") {
            if v.is_null() {
                projected_item.insert("exitCode", Value::Null);
            } else {
                let n = v.as_f64()?;
                if !is_safe_int(n) {
                    return None;
                }
                projected_item.insert("exitCode", Value::from(n));
            }
        }
        if let Some(v) = item.get("providerCategory") {
            let cat = v.as_str()?;
            if !PROVIDER_FAILURE_CATEGORIES.contains(&cat) {
                return None;
            }
            projected_item.insert("providerCategory", Value::from(cat));
        }
        if let Some(v) = item.get("detail") {
            let d = v.as_str()?;
            if d.len() > 2_048 {
                return None;
            }
            // Deliberately stripped from exported projection.
        }
        diagnostics.push(Value::Object(projected_item));
    }

    let mut out = Object::new();
    out.insert("at", Value::from(at));
    out.insert("failure", Value::from(failure));
    out.insert("attempts", Value::from(attempts));
    out.insert("diagnostics", Value::Array(diagnostics));
    Some(Value::Object(out))
}

// ---------------------------------------------------------------------------------------------
// Owned single-writer SubagentRuntimeJournal

fn previous_log_path(target: &Path) -> PathBuf {
    let s = target.to_string_lossy();
    if let Some(stem) = s.strip_suffix(".log") {
        PathBuf::from(format!("{stem}.prev.log"))
    } else {
        PathBuf::from(format!("{s}.prev"))
    }
}

fn nlink(meta: &std::fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.nlink()
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        1
    }
}

fn mtime_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn ensure_private_diagnostic_dir(directory: &Path) -> Result<(), JournalError> {
    if let Ok(meta) = std::fs::symlink_metadata(directory) {
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err(JournalError::UnusablePath("Invalid diagnostic directory.".to_owned()));
        }
    } else {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(directory)?;
        let meta = std::fs::symlink_metadata(directory)?;
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err(JournalError::UnusablePath("Invalid diagnostic directory.".to_owned()));
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn open_nofollow_rw_create(path: &Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(O_NOFOLLOW_FLAG);
    }
    opts.open(path)
}

fn open_nofollow_append_create(path: &Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(O_NOFOLLOW_FLAG);
    }
    opts.open(path)
}

fn open_nofollow_read(path: &Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(O_NOFOLLOW_FLAG);
    }
    opts.open(path)
}

fn bounded_record_line(record: &SubagentRuntimeFailureRecord, now_ms: i64) -> String {
    let start = record.diagnostics.len().saturating_sub(4);
    let mut diags = Vec::with_capacity(record.diagnostics.len() - start);
    for d in &record.diagnostics[start..] {
        let mut obj = Object::new();
        obj.insert("stage", Value::from(d.stage.as_str()));
        obj.insert("code", Value::from(d.code.as_str()));
        if let Some(ms) = d.duration_ms {
            let rounded = ms.round().max(0.0);
            obj.insert("durationMs", Value::from(rounded));
        }
        if let Some(exit) = d.exit_code {
            obj.insert("exitCode", exit.map_or(Value::Null, Value::from));
        }
        if let Some(cat) = &d.provider_category {
            obj.insert("providerCategory", Value::from(cat.as_str()));
        }
        if let Some(detail) = &d.detail
            && !detail.is_empty()
            && d.stage != "provider"
            && d.stage != "provider_hook"
        {
            let clean: String = sanitize_subagent_diagnostic_text(detail).chars().take(MAX_DETAIL_CHARS).collect();
            if !clean.is_empty() {
                obj.insert("detail", Value::from(clean));
            }
        }
        diags.push(Value::Object(obj));
    }

    let mut root = Object::new();
    root.insert("at", Value::from(contract::iso_from_ms(now_ms)));
    root.insert("diagnosticId", Value::from(record.diagnostic_id.as_str()));
    if let Some(run_id) = &record.run_id
        && !run_id.is_empty()
    {
        root.insert("runId", Value::from(run_id.as_str()));
    }
    if let Some(gen_id) = &record.generation_id
        && !gen_id.is_empty()
    {
        root.insert("generationId", Value::from(gen_id.as_str()));
    }
    if let Some(child_id) = &record.child_id
        && !child_id.is_empty()
    {
        root.insert("childId", Value::from(child_id.as_str()));
    }
    let provider_clean: String =
        sanitize_subagent_diagnostic_text(&record.provider_id).chars().take(MAX_FIELD_CHARS).collect();
    let model_clean: String =
        sanitize_subagent_diagnostic_text(&record.model_id).chars().take(MAX_FIELD_CHARS).collect();
    root.insert("providerId", Value::from(provider_clean));
    root.insert("modelId", Value::from(model_clean));
    root.insert("failure", Value::from(record.failure.as_str()));
    root.insert("attempts", Value::from(record.attempts.max(1)));
    root.insert("diagnostics", Value::Array(diags));

    let mut line = aiden_json::to_string(&Value::Object(root));
    line.push('\n');
    line
}

enum SubagentWork {
    Append(String),
    Flush(Arc<Barrier<()>>),
    Prune { now_ms: i64, done: Arc<Barrier<Result<(), JournalError>>> },
    Snapshot { destination: PathBuf, now_ms: i64, done: Arc<Barrier<Result<Vec<PathBuf>, JournalError>>> },
    Delete { done: Arc<Barrier<Result<(), JournalError>>> },
    Shutdown,
}

struct Barrier<T> {
    state: Mutex<Option<T>>,
    cv: Condvar,
}

impl<T> Barrier<T> {
    fn new() -> Arc<Self> {
        Arc::new(Self { state: Mutex::new(None), cv: Condvar::new() })
    }

    fn complete(&self, value: T) {
        let mut guard = lock(&self.state);
        *guard = Some(value);
        self.cv.notify_all();
    }

    fn wait(&self) -> T {
        let mut guard = lock(&self.state);
        loop {
            if let Some(val) = guard.take() {
                return val;
            }
            guard = self.cv.wait(guard).unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn wait_timeout(&self, timeout: Duration) -> Option<T> {
        let mut guard = lock(&self.state);
        if let Some(val) = guard.take() {
            return Some(val);
        }
        let (mut guard, _) = self.cv.wait_timeout(guard, timeout).unwrap_or_else(PoisonError::into_inner);
        guard.take()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct QueueState {
    items: VecDeque<SubagentWork>,
    closed: bool,
}

/// Owned FIFO queue-backed subagent runtime diagnostic journal (`subagent-runtime.log`).
pub struct SubagentRuntimeJournal {
    target_path: Option<PathBuf>,
    clock: Arc<dyn Clock>,
    sink_failed: Arc<AtomicBool>,
    queue: Arc<(Mutex<QueueState>, Condvar)>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl SubagentRuntimeJournal {
    /// Initializes a subagent runtime diagnostic journal at `target_path`.
    /// Never panics: unusable paths (e.g. symlinked parent dir) mark `sink_failed() == true` and
    /// drop subsequent writes cleanly.
    pub fn open(target_path: impl Into<PathBuf>, clock: Arc<dyn Clock>) -> Self {
        let target = target_path.into();
        let sink_failed = Arc::new(AtomicBool::new(false));
        let now_ms = clock.now_ms();
        let init_ok = initialize_journal_files(&target, now_ms).is_ok();
        if !init_ok {
            sink_failed.store(true, Ordering::SeqCst);
        }
        let queue = Arc::new((Mutex::new(QueueState { items: VecDeque::new(), closed: false }), Condvar::new()));
        let active_target = if init_ok { Some(target.clone()) } else { None };
        let worker = if init_ok {
            let q = Arc::clone(&queue);
            let sf = Arc::clone(&sink_failed);
            let clk = Arc::clone(&clock);
            let t = target;
            Some(std::thread::spawn(move || worker_loop(t, clk, now_ms, sf, q)))
        } else {
            None
        };
        Self { target_path: active_target, clock, sink_failed, queue, worker: Mutex::new(worker) }
    }

    /// Initializes with the system clock.
    pub fn open_default(target_path: impl Into<PathBuf>) -> Self {
        Self::open(target_path, Arc::new(SystemClock::new()))
    }

    /// The active target file path, or `None` if initialization failed.
    pub fn target_path(&self) -> Option<&Path> {
        self.target_path.as_deref()
    }

    /// Whether the sink encountered a failure.
    pub fn sink_failed(&self) -> bool {
        self.sink_failed.load(Ordering::SeqCst)
    }

    fn push(&self, work: SubagentWork) {
        let (mtx, cv) = &*self.queue;
        let mut guard = lock(mtx);
        if !guard.closed {
            guard.items.push_back(work);
            cv.notify_one();
        }
    }

    /// Enqueues a sanitized failure record (`writeSubagentRuntimeFailure`).
    pub fn write_failure(&self, record: &SubagentRuntimeFailureRecord) {
        if self.target_path.is_none() {
            return;
        }
        let line = bounded_record_line(record, self.clock.now_ms());
        self.push(SubagentWork::Append(line));
    }

    /// Waits for all queued operations up to this barrier (`flushSubagentRuntimeDiagnostics`).
    pub fn flush(&self, timeout: Option<Duration>) -> bool {
        if self.target_path.is_none() {
            return true;
        }
        let barrier = Barrier::new();
        self.push(SubagentWork::Flush(Arc::clone(&barrier)));
        match timeout {
            None => {
                barrier.wait();
                true
            }
            Some(dur) => barrier.wait_timeout(dur).is_some(),
        }
    }

    /// Queues a retention sweep at `now_ms` (`pruneSubagentRuntimeDiagnosticRetention`).
    pub fn prune_retention(&self, now_ms: i64) -> Result<(), JournalError> {
        if self.target_path.is_none() {
            return Ok(());
        }
        let barrier = Barrier::new();
        self.push(SubagentWork::Prune { now_ms, done: Arc::clone(&barrier) });
        barrier.wait()
    }

    /// Snapshots retained subagent journal files into `destination_dir` strictly after all writes
    /// accepted before this call (`snapshotSubagentRuntimeDiagnostics`).
    pub fn snapshot_files(&self, destination_dir: &Path, now_ms: i64) -> Result<Vec<PathBuf>, JournalError> {
        if self.target_path.is_none() {
            return Ok(Vec::new());
        }
        let barrier = Barrier::new();
        self.push(SubagentWork::Snapshot {
            destination: destination_dir.to_path_buf(),
            now_ms,
            done: Arc::clone(&barrier),
        });
        barrier.wait()
    }

    /// Deletes the subagent journal files strictly after all writes accepted before this call
    /// (`deleteSubagentRuntimeDiagnostics`).
    pub fn delete_files(&self) -> Result<(), JournalError> {
        if self.target_path.is_none() {
            return Ok(());
        }
        let barrier = Barrier::new();
        self.push(SubagentWork::Delete { done: Arc::clone(&barrier) });
        barrier.wait()
    }
}

impl Drop for SubagentRuntimeJournal {
    fn drop(&mut self) {
        {
            let (mtx, cv) = &*self.queue;
            let mut guard = lock(mtx);
            guard.items.push_back(SubagentWork::Shutdown);
            guard.closed = true;
            cv.notify_one();
        }
        if let Some(handle) = lock(&self.worker).take() {
            drop(handle.join());
        }
    }
}

fn initialize_journal_files(target: &Path, now_ms: i64) -> Result<(), JournalError> {
    let dir = target.parent().ok_or_else(|| JournalError::UnusablePath("Invalid diagnostic directory.".to_owned()))?;
    ensure_private_diagnostic_dir(dir)?;
    match std::fs::symlink_metadata(target) {
        Ok(meta) => {
            if !meta.is_file() || meta.file_type().is_symlink() || nlink(&meta) != 1 {
                return Err(JournalError::UnusablePath("Invalid subagent journal.".to_owned()));
            }
            if meta.len() > MAX_SUBAGENT_RUNTIME_LOG_BYTES {
                drop(std::fs::remove_file(target));
            } else if meta.len() > 0 {
                let prev = previous_log_path(target);
                drop(std::fs::remove_file(&prev));
                std::fs::rename(target, &prev)?;
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(JournalError::Io(e)),
    }
    let prev = previous_log_path(target);
    match std::fs::symlink_metadata(&prev) {
        Ok(meta) => {
            let stale = mtime_ms(&meta) < now_ms - MAX_SUBAGENT_RUNTIME_LOG_AGE_MS;
            if !meta.is_file()
                || meta.file_type().is_symlink()
                || nlink(&meta) != 1
                || meta.len() > MAX_SUBAGENT_RUNTIME_LOG_BYTES
                || stale
            {
                drop(std::fs::remove_file(&prev));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(JournalError::Io(e)),
    }
    let file = open_nofollow_rw_create(target)?;
    let meta = file.metadata()?;
    if !meta.is_file() || nlink(&meta) != 1 {
        return Err(JournalError::UnusablePath("Invalid subagent journal.".to_owned()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn rotate_before_append(
    target: &Path,
    incoming_bytes: u64,
    now_ms: i64,
    active_segment_started_ms: &mut i64,
) -> Result<(), JournalError> {
    let existing_bytes = match std::fs::symlink_metadata(target) {
        Ok(meta) => {
            if !meta.is_file() || meta.file_type().is_symlink() || nlink(&meta) != 1 {
                return Err(JournalError::UnusablePath("Invalid subagent journal.".to_owned()));
            }
            meta.len()
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
        Err(e) => return Err(JournalError::Io(e)),
    };
    let age_expired = now_ms - *active_segment_started_ms >= MAX_SUBAGENT_RUNTIME_LOG_AGE_MS;
    if existing_bytes + incoming_bytes <= MAX_SUBAGENT_RUNTIME_LOG_BYTES && !age_expired {
        return Ok(());
    }
    let prev = previous_log_path(target);
    if age_expired {
        drop(std::fs::remove_file(target));
    } else {
        drop(std::fs::remove_file(&prev));
    }
    if !age_expired && existing_bytes > 0 {
        std::fs::rename(target, &prev)?;
    }
    *active_segment_started_ms = now_ms;
    Ok(())
}

fn append_line(
    target: &Path,
    line: &str,
    now_ms: i64,
    active_segment_started_ms: &mut i64,
) -> Result<(), JournalError> {
    let dir = target.parent().ok_or_else(|| JournalError::UnusablePath("Invalid diagnostic directory.".to_owned()))?;
    ensure_private_diagnostic_dir(dir)?;
    rotate_before_append(target, line.len() as u64, now_ms, active_segment_started_ms)?;
    let mut file = open_nofollow_append_create(target)?;
    let meta = file.metadata()?;
    if !meta.is_file() || nlink(&meta) != 1 {
        return Err(JournalError::UnusablePath("Invalid subagent journal.".to_owned()));
    }
    file.write_all(line.as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn prune_files(target: &Path, now_ms: i64) -> Result<(), JournalError> {
    let dir = target.parent().ok_or_else(|| JournalError::UnusablePath("Invalid diagnostic directory.".to_owned()))?;
    match std::fs::symlink_metadata(dir) {
        Ok(meta) => {
            if !meta.is_dir() || meta.file_type().is_symlink() {
                return Err(JournalError::UnusablePath("Invalid subagent diagnostic directory.".to_owned()));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(JournalError::Io(e)),
    }
    let cutoff = now_ms - MAX_SUBAGENT_RUNTIME_LOG_AGE_MS;
    for candidate in [target.to_path_buf(), previous_log_path(target)] {
        match std::fs::symlink_metadata(&candidate) {
            Ok(meta) => {
                if !meta.is_file()
                    || meta.file_type().is_symlink()
                    || nlink(&meta) != 1
                    || meta.len() > MAX_SUBAGENT_RUNTIME_LOG_BYTES
                    || (meta.len() > 0 && mtime_ms(&meta) < cutoff)
                {
                    drop(std::fs::remove_file(&candidate));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(JournalError::Io(e)),
        }
    }
    let file = open_nofollow_rw_create(target)?;
    let meta = file.metadata()?;
    if !meta.is_file() || nlink(&meta) != 1 {
        return Err(JournalError::UnusablePath("Invalid subagent journal.".to_owned()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn copy_subagent_file(source: &Path, destination: &Path) -> Result<bool, JournalError> {
    let mut src = match open_nofollow_read(source) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        #[cfg(unix)]
        Err(e) if e.raw_os_error() == Some(62) || e.raw_os_error() == Some(40) => return Ok(false), // ELOOP macOS=62, Linux=40
        Err(e) => return Err(JournalError::Io(e)),
    };
    let meta = src.metadata()?;
    if !meta.is_file() || nlink(&meta) != 1 {
        return Err(JournalError::UnusablePath("Invalid subagent diagnostic source.".to_owned()));
    }
    let mut bytes = Vec::new();
    src.read_to_end(&mut bytes)?;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(O_NOFOLLOW_FLAG);
    }
    let mut dst = opts.open(destination)?;
    dst.write_all(&bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        dst.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(true)
}

fn worker_loop(
    target: PathBuf,
    clock: Arc<dyn Clock>,
    initial_now_ms: i64,
    sink_failed: Arc<AtomicBool>,
    queue: Arc<(Mutex<QueueState>, Condvar)>,
) {
    let mut active_segment_started_ms = initial_now_ms;
    loop {
        let item = {
            let (mtx, cv) = &*queue;
            let mut guard = lock(mtx);
            while guard.items.is_empty() {
                guard = cv.wait(guard).unwrap_or_else(PoisonError::into_inner);
            }
            guard.items.pop_front()
        };
        let Some(work) = item else { continue };
        match work {
            SubagentWork::Append(line) => {
                if append_line(&target, &line, clock.now_ms(), &mut active_segment_started_ms).is_err() {
                    sink_failed.store(true, Ordering::SeqCst);
                }
            }
            SubagentWork::Flush(done) => {
                done.complete(());
            }
            SubagentWork::Prune { now_ms, done } => {
                let res = prune_files(&target, now_ms);
                if res.is_err() {
                    sink_failed.store(true, Ordering::SeqCst);
                }
                done.complete(res);
            }
            SubagentWork::Snapshot { destination, now_ms, done } => {
                let res = (|| -> Result<Vec<PathBuf>, JournalError> {
                    prune_files(&target, now_ms)?;
                    ensure_private_diagnostic_dir(&destination)?;
                    let mut copied = Vec::new();
                    for src in [target.clone(), previous_log_path(&target)] {
                        if let Some(name) = src.file_name() {
                            let dst = destination.join(name);
                            if copy_subagent_file(&src, &dst)? {
                                copied.push(dst);
                            }
                        }
                    }
                    Ok(copied)
                })();
                if res.is_err() {
                    sink_failed.store(true, Ordering::SeqCst);
                }
                done.complete(res);
            }
            SubagentWork::Delete { done } => {
                let res = (|| -> Result<(), JournalError> {
                    for p in [&target, &previous_log_path(&target)] {
                        if let Err(e) = std::fs::remove_file(p)
                            && e.kind() != std::io::ErrorKind::NotFound
                        {
                            return Err(JournalError::Io(e));
                        }
                    }
                    Ok(())
                })();
                if res.is_err() {
                    sink_failed.store(true, Ordering::SeqCst);
                }
                done.complete(res);
            }
            SubagentWork::Shutdown => break,
        }
    }
}
