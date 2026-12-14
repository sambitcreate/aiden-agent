//! Deterministic Workspace LSP Pre-Pass Diagnostic Ledger
//! (1:1 port of `main/services/subagents/watchdog/lsp-prepass-core.ts`).

use std::collections::{HashMap, HashSet};

use aiden_json::Value;
use aiden_subagents::safe_text::{normalize_subagent_model_text, sanitize_subagent_text};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const LSP_PREPASS_TIMEOUT_MS: u64 = 10_000;
pub const MAX_LSP_FILES: usize = 32;
pub const MAX_LSP_FILE_BYTES: usize = 200 * 1024;
pub const MAX_LSP_DIAGNOSTICS_PER_FILE: usize = 25;
pub const MAX_LSP_DIAGNOSTICS_TOTAL: usize = 100;
pub const MAX_LSP_DIAGNOSTIC_MESSAGE_CHARS: usize = 240;
pub const MAX_LSP_DIAGNOSTIC_META_CHARS: usize = 64;
const MAX_LSP_BASELINE_KEYS: usize = 4_096;
const MAX_LSP_RELATIVE_PATH_CHARS: usize = 1_024;

pub const LSP_SUPPORTED_EXTENSIONS: &[&str] = &[".ts", ".tsx", ".js", ".jsx", ".mts", ".cts"];
const FORBIDDEN_PATH_SEGMENTS: &[&str] = &[".git", ".aiden", "node_modules"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentLspSeverity {
    Blocker,
    Concern,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RawLspPosition {
    pub line: Option<f64>,
    pub character: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RawLspRange {
    pub start: Option<RawLspPosition>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RawLspDiagnostic {
    pub range: Option<RawLspRange>,
    pub severity: Option<u32>,
    pub code: Option<Value>,
    pub source: Option<String>,
    pub message: Option<String>,
}

impl RawLspDiagnostic {
    pub fn from_json(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        let range = obj.get("range").and_then(Value::as_object).map(|r| {
            let start = r.get("start").and_then(Value::as_object).map(|s| RawLspPosition {
                line: s.get("line").and_then(Value::as_f64),
                character: s.get("character").and_then(Value::as_f64),
            });
            RawLspRange { start }
        });
        let severity = obj
            .get("severity")
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite() && *n >= 0.0 && n.fract() == 0.0)
            .map(|n| n as u32);
        let code = obj.get("code").cloned();
        let source = obj.get("source").and_then(Value::as_str).map(str::to_owned);
        let message = obj.get("message").and_then(Value::as_str).map(str::to_owned);
        Some(Self { range, severity, code, source, message })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentLspFinding {
    pub relative_path: String,
    pub line: u32,
    pub column: u32,
    pub severity: SubagentLspSeverity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub message: String,
    pub key: String,
}

fn is_disallowed_control_or_bidi(c: char) -> bool {
    let p = c as u32;
    p <= 0x1f
        || (0x7f..=0x9f).contains(&p)
        || p == 0x061c
        || p == 0x200e
        || p == 0x200f
        || (0x2028..=0x202e).contains(&p)
        || (0x2066..=0x2069).contains(&p)
}

fn collapse_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Redact secrets and absolute local filesystem paths while preserving relative paths and prose.
pub(crate) fn sanitize_subagent_text_with_paths(value: &str) -> String {
    use regex::Regex;
    use std::sync::LazyLock;

    static RE_FILE_URL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)\bfile://[^\s\r\n)\]}"'`<>;,]+"#).unwrap_or_else(|_| unreachable!()));
    static RE_POSIX_ABS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?P<p>^|[\s(\["'`=,;:])/(?:Users|home|etc|var|tmp|opt|usr|bin|sbin|Applications|Library|System|Volumes|root|srv|mnt|proc|dev|run)(?:/[^\s\r\n)\]}"'`<>;,]*)?"#,
        )
        .unwrap_or_else(|_| unreachable!())
    });
    static RE_WIN_ABS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)(?P<p>^|[\s(\["'`=,;:])[A-Z]:\\[^\s\r\n)\]}"'`<>;,]+"#).unwrap_or_else(|_| unreachable!())
    });
    static RE_UNC_ABS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?P<p>^|[\s(\["'`=,;:])\\\\[^\s\r\n)\]}"'`<>;,]+"#).unwrap_or_else(|_| unreachable!())
    });

    let s = sanitize_subagent_text(value);
    let s = RE_FILE_URL.replace_all(&s, "[REDACTED ABSOLUTE PATH]");
    let s = RE_POSIX_ABS.replace_all(&s, "${p}[REDACTED ABSOLUTE PATH]");
    let s = RE_WIN_ABS.replace_all(&s, "${p}[REDACTED ABSOLUTE PATH]");
    let s = RE_UNC_ABS.replace_all(&s, "${p}[REDACTED ABSOLUTE PATH]");
    s.into_owned()
}

/// `sanitizeLspDiagnosticText`.
pub fn sanitize_lsp_diagnostic_text(value: &str, max_chars: usize) -> String {
    if value.is_empty() {
        return String::new();
    }
    let normalized = normalize_subagent_model_text(value);
    let cleaned: String = normalized
        .chars()
        .map(|c| {
            if matches!(c, '\r' | '\n' | '\u{2028}' | '\u{2029}') || is_disallowed_control_or_bidi(c) { ' ' } else { c }
        })
        .collect();
    if cleaned.trim().is_empty() {
        return String::new();
    }
    let safe_raw = sanitize_subagent_text_with_paths(&cleaned);
    let no_ctrl: String = safe_raw
        .chars()
        .filter(|&c| !is_disallowed_control_or_bidi(c))
        .map(|c| if matches!(c, '\r' | '\n' | '\u{2028}' | '\u{2029}') { ' ' } else { c })
        .collect();
    let safe = collapse_whitespace(&no_ctrl);
    if safe.is_empty() {
        return String::new();
    }
    let limit = max_chars.max(1);
    let count = safe.chars().count();
    if count <= limit {
        return safe;
    }
    if limit == 1 {
        "…".to_owned()
    } else {
        let prefix: String = safe.chars().take(limit - 1).collect();
        format!("{prefix}…")
    }
}

/// `canonicalLspRelativePath`.
pub fn canonical_lsp_relative_path(raw_path: &str) -> Option<String> {
    if raw_path.is_empty() || raw_path.chars().count() > MAX_LSP_RELATIVE_PATH_CHARS {
        return None;
    }
    if raw_path.contains('\0') || raw_path.chars().any(is_disallowed_control_or_bidi) {
        return None;
    }
    if raw_path.starts_with('/') || raw_path.starts_with('\\') {
        return None;
    }
    let bytes = raw_path.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return None;
    }
    let slash_norm = raw_path.replace('\\', "/");
    let mut trimmed = slash_norm.as_str();
    while let Some(rest) = trimmed.strip_prefix("./") {
        trimmed = rest;
    }
    if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.ends_with('/') {
        return None;
    }
    let segments: Vec<&str> = trimmed.split('/').collect();
    for seg in &segments {
        if seg.is_empty() || *seg == "." || *seg == ".." {
            return None;
        }
        let lower = seg.to_ascii_lowercase();
        if FORBIDDEN_PATH_SEGMENTS.contains(&lower.as_str()) {
            return None;
        }
    }
    let canonical = segments.join("/");
    let dot_idx = canonical.rfind('.')?;
    let slash_idx = canonical.rfind('/').map_or(0, |i| i + 1);
    if dot_idx <= slash_idx {
        return None;
    }
    let ext = canonical[dot_idx..].to_ascii_lowercase();
    if !LSP_SUPPORTED_EXTENSIONS.contains(&ext.as_str()) {
        return None;
    }
    Some(canonical)
}

/// `lspLanguageIdForPath`.
pub fn lsp_language_id_for_path(relative_path: &str) -> &'static str {
    let ext = relative_path.rfind('.').map(|i| relative_path[i..].to_ascii_lowercase());
    match ext.as_deref() {
        Some(".tsx") => "typescriptreact",
        Some(".js") => "javascript",
        Some(".jsx") => "javascriptreact",
        _ => "typescript",
    }
}

/// `mapLspDiagnosticSeverity`.
pub fn map_lsp_diagnostic_severity(severity: Option<u32>) -> Option<SubagentLspSeverity> {
    match severity {
        Some(1) => Some(SubagentLspSeverity::Blocker),
        Some(2) => Some(SubagentLspSeverity::Concern),
        _ => None,
    }
}

fn normalize_code(code: Option<&Value>) -> Option<String> {
    match code? {
        Value::Number(n) if n.is_finite() => {
            let s = if n.fract() == 0.0 { format!("{}", *n as i64) } else { n.to_string() };
            let out = sanitize_lsp_diagnostic_text(&s, MAX_LSP_DIAGNOSTIC_META_CHARS);
            if out.is_empty() { None } else { Some(out) }
        }
        Value::String(s) => {
            let out = sanitize_lsp_diagnostic_text(s.as_str(), MAX_LSP_DIAGNOSTIC_META_CHARS);
            if out.is_empty() { None } else { Some(out) }
        }
        _ => None,
    }
}

fn normalize_one_based_pos(val: Option<f64>) -> u32 {
    match val {
        Some(n) if n.is_finite() && n >= 0.0 => (n.floor() as u32).saturating_add(1),
        _ => 1,
    }
}

/// `normalizeLspDiagnostic`.
pub fn normalize_lsp_diagnostic(relative_path: &str, diagnostic: &RawLspDiagnostic) -> Option<SubagentLspFinding> {
    let canonical = canonical_lsp_relative_path(relative_path)?;
    let severity = map_lsp_diagnostic_severity(diagnostic.severity)?;
    let safe_path = sanitize_lsp_diagnostic_text(&canonical, MAX_LSP_RELATIVE_PATH_CHARS);
    if safe_path.is_empty() {
        return None;
    }
    let start = diagnostic.range.as_ref().and_then(|r| r.start.as_ref());
    let line = normalize_one_based_pos(start.and_then(|s| s.line));
    let column = normalize_one_based_pos(start.and_then(|s| s.character));
    let code = normalize_code(diagnostic.code.as_ref());
    let source = diagnostic
        .source
        .as_deref()
        .map(|s| sanitize_lsp_diagnostic_text(s, MAX_LSP_DIAGNOSTIC_META_CHARS))
        .filter(|s| !s.is_empty());
    let raw_msg = diagnostic.message.as_deref().unwrap_or("");
    let sanitized_msg = sanitize_lsp_diagnostic_text(raw_msg, MAX_LSP_DIAGNOSTIC_MESSAGE_CHARS);
    let message = if sanitized_msg.is_empty() { "[diagnostic]".to_owned() } else { sanitized_msg };
    let msg_digest: String = Sha256::digest(message.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    let key = format!(
        "{}\0{}\0{}\0{}\0{}\0{}",
        safe_path,
        line,
        column,
        code.as_deref().unwrap_or(""),
        source.as_deref().unwrap_or(""),
        msg_digest
    );
    Some(SubagentLspFinding { relative_path: safe_path, line, column, severity, code, source, message, key })
}

/// `formatSubagentLspFindingLine`.
pub fn format_subagent_lsp_finding_line(finding: &SubagentLspFinding) -> String {
    let tag = match (finding.source.as_deref(), finding.code.as_deref()) {
        (Some(s), Some(c)) => format!(" [{s} {c}]"),
        (None, Some(c)) => format!(" [{c}]"),
        (Some(s), None) => format!(" [{s}]"),
        (None, None) => String::new(),
    };
    sanitize_lsp_diagnostic_text(
        &format!("{}:{}:{}{} {}", finding.relative_path, finding.line, finding.column, tag, finding.message),
        MAX_LSP_DIAGNOSTIC_MESSAGE_CHARS,
    )
}

/// `SubagentDiagnosticLedger`.
pub struct SubagentDiagnosticLedger {
    max_per_file: usize,
    max_total: usize,
    baseline_keys: HashSet<String>,
    seen_keys: HashSet<String>,
    count_by_file: HashMap<String, usize>,
    findings: Vec<SubagentLspFinding>,
}

impl Default for SubagentDiagnosticLedger {
    fn default() -> Self {
        Self::new(None, None)
    }
}

impl SubagentDiagnosticLedger {
    pub fn new(max_per_file: Option<usize>, max_total: Option<usize>) -> Self {
        Self {
            max_per_file: max_per_file.unwrap_or(MAX_LSP_DIAGNOSTICS_PER_FILE).max(1),
            max_total: max_total.unwrap_or(MAX_LSP_DIAGNOSTICS_TOTAL).max(1),
            baseline_keys: HashSet::new(),
            seen_keys: HashSet::new(),
            count_by_file: HashMap::new(),
            findings: Vec::new(),
        }
    }

    pub fn baseline_size(&self) -> usize {
        self.baseline_keys.len()
    }

    pub fn record_baseline(&mut self, relative_path: &str, diagnostics: &[RawLspDiagnostic]) {
        let Some(canonical) = canonical_lsp_relative_path(relative_path) else {
            return;
        };
        for d in diagnostics {
            if self.baseline_keys.len() >= MAX_LSP_BASELINE_KEYS {
                break;
            }
            if let Some(f) = normalize_lsp_diagnostic(&canonical, d) {
                self.baseline_keys.insert(f.key);
            }
        }
    }

    pub fn record_post_edit(&mut self, relative_path: &str, diagnostics: &[RawLspDiagnostic]) {
        let Some(canonical) = canonical_lsp_relative_path(relative_path) else {
            return;
        };
        let mut normalized: Vec<SubagentLspFinding> = diagnostics
            .iter()
            .filter_map(|d| normalize_lsp_diagnostic(&canonical, d))
            .filter(|f| !self.baseline_keys.contains(&f.key) && !self.seen_keys.contains(&f.key))
            .collect();
        normalized.sort_by(|a, b| {
            let sev_a = u8::from(a.severity != SubagentLspSeverity::Blocker);
            let sev_b = u8::from(b.severity != SubagentLspSeverity::Blocker);
            sev_a
                .cmp(&sev_b)
                .then_with(|| a.line.cmp(&b.line))
                .then_with(|| a.column.cmp(&b.column))
                .then_with(|| a.key.cmp(&b.key))
        });

        for finding in normalized {
            let file_count = self.count_by_file.get(&finding.relative_path).copied().unwrap_or(0);
            if file_count >= self.max_per_file || self.seen_keys.contains(&finding.key) {
                continue;
            }
            if self.findings.len() >= self.max_total {
                if finding.severity != SubagentLspSeverity::Blocker {
                    break;
                }
                let Some(evict_idx) = self.findings.iter().rposition(|f| f.severity == SubagentLspSeverity::Concern)
                else {
                    break;
                };
                let evicted = self.findings.remove(evict_idx);
                self.seen_keys.remove(&evicted.key);
                if let Some(cnt) = self.count_by_file.get_mut(&evicted.relative_path) {
                    if *cnt <= 1 {
                        self.count_by_file.remove(&evicted.relative_path);
                    } else {
                        *cnt -= 1;
                    }
                }
            }
            let refreshed = self.count_by_file.get(&finding.relative_path).copied().unwrap_or(0);
            if refreshed >= self.max_per_file {
                continue;
            }
            self.seen_keys.insert(finding.key.clone());
            self.count_by_file.insert(finding.relative_path.clone(), refreshed + 1);
            self.findings.push(finding);
        }
    }

    pub fn findings(&self) -> Vec<SubagentLspFinding> {
        let mut out = self.findings.clone();
        out.sort_by(|a, b| {
            let sev_a = u8::from(a.severity != SubagentLspSeverity::Blocker);
            let sev_b = u8::from(b.severity != SubagentLspSeverity::Blocker);
            sev_a
                .cmp(&sev_b)
                .then_with(|| a.relative_path.cmp(&b.relative_path))
                .then_with(|| a.line.cmp(&b.line))
                .then_with(|| a.column.cmp(&b.column))
                .then_with(|| a.key.cmp(&b.key))
        });
        out
    }

    pub fn blockers(&self) -> Vec<SubagentLspFinding> {
        self.findings().into_iter().filter(|f| f.severity == SubagentLspSeverity::Blocker).collect()
    }

    pub fn concerns(&self) -> Vec<SubagentLspFinding> {
        self.findings().into_iter().filter(|f| f.severity == SubagentLspSeverity::Concern).collect()
    }

    pub fn blocker_lines(&self) -> Vec<String> {
        self.blockers().iter().map(format_subagent_lsp_finding_line).filter(|s| !s.is_empty()).collect()
    }
}
