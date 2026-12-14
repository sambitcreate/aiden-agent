//! ReDoS-safe structured output (`outputSchema` + `submit_result`) for subagents
//! (`subagent-structured-output.ts`).
//!
//! Schemas go through the shared `result-schema` checks (<= 16 KiB, no regex keywords, local
//! `$ref` only, bounded cost); payloads are plain-JSON clones without prototype-pollution keys
//! (`__proto__`, `constructor`, `prototype`) within depth/value/byte ceilings, with recursive
//! credential redaction and canonical SHA-256 schema digests.

use sha2::{Digest, Sha256};

use crate::run_store_v2::SubagentStructuredOutputStatus;
use crate::safe_text::{
    contains_high_confidence_secret_including_encodings, redact_secret_named_same_line_values,
    redact_sensitive_next_line_blocks, sanitize_credential_text, sanitize_subagent_text,
};

/// TS imports `compileResultSchema` / `isStorableResultSchema` from
/// `chat-orchestration/result-schema.ts`; the Rust port of that module lives in
/// `aiden-chat-orchestration`, which sits above this crate, so the one source file is shared here.
#[allow(dead_code)]
#[path = "../../aiden-chat-orchestration/src/child_chats/result_schema.rs"]
mod result_schema;

pub const SUBMIT_RESULT_TOOL_NAME: &str = "submit_result";
/// `RESULT_SCHEMA_MAX_BYTES as SUBAGENT_OUTPUT_SCHEMA_MAX_BYTES`.
pub const SUBAGENT_OUTPUT_SCHEMA_MAX_BYTES: usize = result_schema::RESULT_SCHEMA_MAX_BYTES;
/// `RESULT_MAX_BYTES as SUBAGENT_STRUCTURED_OUTPUT_MAX_BYTES`.
pub const SUBAGENT_STRUCTURED_OUTPUT_MAX_BYTES: usize = result_schema::RESULT_MAX_BYTES;
/// `RESULT_MAX_DEPTH as SUBAGENT_STRUCTURED_OUTPUT_MAX_DEPTH`.
pub const SUBAGENT_STRUCTURED_OUTPUT_MAX_DEPTH: usize = result_schema::RESULT_MAX_DEPTH;
/// `RESULT_MAX_VALUES as SUBAGENT_STRUCTURED_OUTPUT_MAX_VALUES`.
pub const SUBAGENT_STRUCTURED_OUTPUT_MAX_VALUES: usize = result_schema::RESULT_MAX_VALUES;

const DANGEROUS_KEYS: &[&str] = &["__proto__", "constructor", "prototype"];

fn is_disallowed_control_or_bidi(ch: char, is_key: bool) -> bool {
    let cp = ch as u32;
    if is_key && matches!(cp, 0x09 | 0x0a | 0x0d | 0x2028 | 0x2029) {
        return true;
    }
    matches!(
        cp,
        0x00..=0x08
            | 0x0b
            | 0x0c
            | 0x0e..=0x1f
            | 0x7f..=0x9f
            | 0x061c
            | 0x200e
            | 0x200f
            | 0x202a..=0x202e
            | 0x2066..=0x2069
    )
}

/// Canonical deterministic JSON string for schema digesting (sorted keys).
pub fn canonical_json(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => "null".to_owned(),
        serde_json::Value::Bool(b) => b.to_string(),
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::String(s) => serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_owned()),
        serde_json::Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(canonical_json).collect();
            format!("[{}]", inner.join(","))
        }
        serde_json::Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let inner: Vec<String> = keys
                .into_iter()
                .map(|k| {
                    let ks = serde_json::to_string(k).unwrap_or_else(|_| "\"\"".to_owned());
                    format!("{ks}:{}", canonical_json(&map[k]))
                })
                .collect();
            format!("{{{}}}", inner.join(","))
        }
    }
}

/// Deterministic 64-hex SHA-256 digest of a validated JSON schema's canonical form.
pub fn subagent_output_schema_digest(schema: &serde_json::Value) -> String {
    let mut h = Sha256::new();
    h.update(canonical_json(schema).as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// `toLocaleString("en-US")` for the value-count ceiling.
fn en_us_count(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `safeCloneJsonData`: materializes an untrusted value into a plain JSON clone, rejecting
/// prototype-pollution keys (`__proto__`, `constructor`, `prototype`) and excessive depth or
/// value counts. JS-only hazards (cycles, proxies, getters, `NaN`/`Infinity`, `undefined`,
/// functions) cannot occur in a parsed `serde_json::Value`.
pub fn safe_clone_json_data(input: &serde_json::Value, label: &str) -> Result<serde_json::Value, String> {
    fn visit(
        value: &serde_json::Value,
        depth: usize,
        seen: &mut usize,
        label: &str,
    ) -> Result<serde_json::Value, String> {
        *seen += 1;
        if *seen > SUBAGENT_STRUCTURED_OUTPUT_MAX_VALUES {
            return Err(format!(
                "{label} holds more than {} values.",
                en_us_count(SUBAGENT_STRUCTURED_OUTPUT_MAX_VALUES)
            ));
        }
        if depth > SUBAGENT_STRUCTURED_OUTPUT_MAX_DEPTH {
            return Err(format!("{label} is nested more than {SUBAGENT_STRUCTURED_OUTPUT_MAX_DEPTH} levels deep."));
        }
        match value {
            serde_json::Value::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(visit(item, depth + 1, seen, label)?);
                }
                Ok(serde_json::Value::Array(out))
            }
            serde_json::Value::Object(map) => {
                let mut out = serde_json::Map::new();
                for (key, v) in map {
                    if DANGEROUS_KEYS.contains(&key.as_str()) {
                        return Err(format!("{label} cannot contain reserved property \"{key}\"."));
                    }
                    *seen += 1;
                    if *seen > SUBAGENT_STRUCTURED_OUTPUT_MAX_VALUES {
                        return Err(format!(
                            "{label} holds more than {} values.",
                            en_us_count(SUBAGENT_STRUCTURED_OUTPUT_MAX_VALUES)
                        ));
                    }
                    out.insert(key.clone(), visit(v, depth + 1, seen, label)?);
                }
                Ok(serde_json::Value::Object(out))
            }
            other => Ok(other.clone()),
        }
    }
    let mut seen = 0usize;
    visit(input, 0, &mut seen, label)
}

/// Validates a JSON value's depth, value count, and absence of reserved keys
/// ([`safe_clone_json_data`] without keeping the clone).
pub fn check_json_data_bounds(value: &serde_json::Value, label: &str) -> Result<(), String> {
    safe_clone_json_data(value, label).map(|_| ())
}

/// Validated, frozen subagent output schema + SHA-256 digest.
#[derive(Debug, Clone)]
pub struct ValidatedSubagentOutputSchema {
    pub schema: serde_json::Value,
    pub digest: String,
}

fn to_aiden_json(value: &serde_json::Value) -> aiden_json::Value {
    aiden_json::parse(&value.to_string()).unwrap_or(aiden_json::Value::Null)
}

/// `checkResult(schema, value)` of the shared result schema (host gate JSON stdout).
pub fn check_subagent_result_schema(schema: &serde_json::Value, value: &serde_json::Value) -> Result<(), String> {
    result_schema::check_result(&to_aiden_json(schema), Some(&to_aiden_json(value)))
}

/// `isStorableResult(value)` of the shared result schema.
pub fn is_storable_subagent_result(value: &serde_json::Value) -> bool {
    result_schema::is_storable_result(Some(&to_aiden_json(value)))
}

/// `/\bresult_schema\b/gu` -> `outputSchema`.
fn rename_result_schema(message: &str) -> String {
    static WORD: std::sync::LazyLock<Option<regex::Regex>> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\bresult_schema\b").ok());
    match WORD.as_ref() {
        Some(re) => re.replace_all(message, "outputSchema").into_owned(),
        None => message.to_owned(),
    }
}

/// Validates and freezes a subagent `outputSchema` (`validateAndFreezeSubagentOutputSchema`)
/// via `result-schema.ts` (`<= 16 KiB`, zero regex keywords, local `#/$defs` only, bounded
/// cost). The returned schema is an owned clone, so later caller mutation cannot swap it.
pub fn validate_and_freeze_subagent_output_schema(
    raw: &serde_json::Value,
) -> Result<ValidatedSubagentOutputSchema, String> {
    let cloned =
        safe_clone_json_data(raw, "outputSchema").map_err(|e| format!("Invalid subagent outputSchema: {e}"))?;
    if !cloned.is_object() {
        return Err("Invalid subagent outputSchema: must be a JSON Schema object.".to_owned());
    }
    let schema = to_aiden_json(&cloned);
    if let Err(error) = result_schema::compile_result_schema(&schema) {
        return Err(format!("Invalid subagent outputSchema: {}", rename_result_schema(&error)));
    }
    if !result_schema::is_storable_result_schema(&schema) {
        return Err("Invalid subagent outputSchema: schema failed storage bounds check.".to_owned());
    }
    let digest = subagent_output_schema_digest(&cloned);
    Ok(ValidatedSubagentOutputSchema { schema: cloned, digest })
}

const REDACTED_CREDENTIAL: &str = "[REDACTED CREDENTIAL]";

/// `INLINE_REDACTED_ASSIGNMENT`.
static INLINE_REDACTED_ASSIGNMENT: std::sync::LazyLock<Option<fancy_regex::Regex>> = std::sync::LazyLock::new(|| {
    fancy_regex::Regex::new(
        r#"(?<![A-Za-z0-9_-])(?:\*{1,2}|_{1,2}|~~)?["'`]?[A-Za-z0-9_.-]{1,64}["'`]?(?:\*{1,2}|_{1,2}|~~)?\s*[:=]\s*\[REDACTED(?: [A-Z -]+)?\]"#,
    )
    .ok()
});

fn replace_inline_redacted_assignment(value: &str) -> String {
    match INLINE_REDACTED_ASSIGNMENT.as_ref() {
        Some(re) => re.replace_all(value, REDACTED_CREDENTIAL).into_owned(),
        None => value.to_owned(),
    }
}

fn json_leaf_round_trips_safely(value: &str) -> bool {
    let probe = serde_json::json!({ "v": value }).to_string();
    sanitize_subagent_text(&probe) == probe
}

/// `redactStructuredString`.
fn redact_structured_string(
    raw: &str,
    is_key: bool,
    strip_absolute_paths: bool,
    for_background_report: bool,
) -> String {
    let stripped: String = if is_key {
        raw.chars().map(|c| if is_disallowed_control_or_bidi(c, true) { ' ' } else { c }).collect()
    } else {
        raw.chars().filter(|&c| !is_disallowed_control_or_bidi(c, false)).collect()
    };
    if stripped.is_empty() {
        return String::new();
    }
    // `redactMultilineCredentialBlocks`: the Rust safe-text port redacts PEM / PuTTY private-key
    // blocks inside `sanitize_credential_text`, so the block step folds into it below.
    let mut safe = redact_sensitive_next_line_blocks(&stripped, false);
    safe = redact_secret_named_same_line_values(&sanitize_credential_text(&safe));
    if safe != stripped {
        safe = replace_inline_redacted_assignment(&safe);
    }
    if strip_absolute_paths {
        safe = replace_inline_redacted_assignment(&sanitize_subagent_text(&safe));
    }
    if contains_high_confidence_secret_including_encodings(&safe) {
        safe = REDACTED_CREDENTIAL.to_owned();
    }
    if for_background_report && !is_key && !json_leaf_round_trips_safely(&safe) {
        safe = replace_inline_redacted_assignment(&sanitize_subagent_text(&safe));
        if !json_leaf_round_trips_safely(&safe) {
            safe = REDACTED_CREDENTIAL.to_owned();
        }
    }
    safe
}

/// `pairIndicatesCredentialLeak`.
fn pair_indicates_credential_leak(key: &str, value: &str) -> bool {
    if key.is_empty() || value.is_empty() || value == REDACTED_CREDENTIAL {
        return false;
    }
    let probe = format!("{key}: {value}");
    sanitize_credential_text(&probe) != probe
        || redact_secret_named_same_line_values(&probe) != probe
        || contains_high_confidence_secret_including_encodings(&probe)
}

/// `keyIsSensitiveCredentialName`.
fn key_is_sensitive_credential_name(key: &str) -> bool {
    pair_indicates_credential_leak(key, "sensitive-value-12345")
}

/// `redactStringLeavesRecursively`.
fn redact_string_leaves(node: &serde_json::Value, depth: usize) -> serde_json::Value {
    if depth > SUBAGENT_STRUCTURED_OUTPUT_MAX_DEPTH {
        return serde_json::Value::Null;
    }
    match node {
        serde_json::Value::String(s) => {
            serde_json::Value::String(if s.is_empty() { String::new() } else { REDACTED_CREDENTIAL.to_owned() })
        }
        serde_json::Value::Array(arr) => {
            serde_json::Value::Array(arr.iter().map(|v| redact_string_leaves(v, depth + 1)).collect())
        }
        serde_json::Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                if !DANGEROUS_KEYS.contains(&k.as_str()) {
                    out.insert(k.clone(), redact_string_leaves(v, depth + 1));
                }
            }
            serde_json::Value::Object(out)
        }
        other => other.clone(),
    }
}

/// Options for [`redact_structured_output_value_with`].
#[derive(Debug, Clone, Copy, Default)]
pub struct RedactStructuredOutputOptions {
    pub strip_absolute_paths: bool,
    pub for_background_report: bool,
}

/// Recursively redacts credentials, NUL, control, and bidi characters across every string value
/// AND object key without mutating the input or keeping prototype keys. Secret-named keys also
/// redact string leaves nested under them (`redactStructuredOutputValue`).
pub fn redact_structured_output_value(value: &serde_json::Value) -> serde_json::Value {
    redact_structured_output_value_with(value, RedactStructuredOutputOptions::default())
}

/// [`redact_structured_output_value`] with TS `options`.
pub fn redact_structured_output_value_with(
    value: &serde_json::Value,
    options: RedactStructuredOutputOptions,
) -> serde_json::Value {
    fn walk(node: &serde_json::Value, depth: usize, o: RedactStructuredOutputOptions) -> serde_json::Value {
        if depth > SUBAGENT_STRUCTURED_OUTPUT_MAX_DEPTH {
            return serde_json::Value::Null;
        }
        match node {
            serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => node.clone(),
            serde_json::Value::String(s) => serde_json::Value::String(redact_structured_string(
                s,
                false,
                o.strip_absolute_paths,
                o.for_background_report,
            )),
            serde_json::Value::Array(arr) => {
                serde_json::Value::Array(arr.iter().map(|v| walk(v, depth + 1, o)).collect())
            }
            serde_json::Value::Object(map) => {
                let mut out = serde_json::Map::new();
                for (k, v) in map {
                    if DANGEROUS_KEYS.contains(&k.as_str()) {
                        continue;
                    }
                    let safe_key = redact_structured_string(k, true, o.strip_absolute_paths, o.for_background_report);
                    if safe_key.is_empty() || DANGEROUS_KEYS.contains(&safe_key.as_str()) {
                        continue;
                    }
                    let mut safe_value = walk(v, depth + 1, o);
                    if key_is_sensitive_credential_name(&safe_key) {
                        safe_value = redact_string_leaves(&safe_value, depth + 1);
                    } else if let serde_json::Value::String(text) = &safe_value
                        && pair_indicates_credential_leak(&safe_key, text)
                    {
                        safe_value = serde_json::Value::String(REDACTED_CREDENTIAL.to_owned());
                    }
                    out.insert(safe_key, safe_value);
                }
                serde_json::Value::Object(out)
            }
        }
    }
    walk(value, 0, options)
}

/// `SubagentSubmitResultOutcome`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SubagentSubmitResultOutcome {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accepted: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl SubagentSubmitResultOutcome {
    fn failure(error: String) -> Self {
        Self { ok: false, accepted: None, error: Some(error) }
    }
}

/// `submit(rawParams, hooks)` hooks.
#[derive(Default)]
pub struct SubagentSubmitResultHooks<'a> {
    pub is_reporting_turn: Option<&'a dyn Fn() -> bool>,
    pub signal: Option<&'a tokio_util::sync::CancellationToken>,
}

/// `sanitizeValidationFeedback`.
fn sanitize_validation_feedback(message: &str) -> String {
    let cleaned = redact_structured_string(message, false, false, false);
    let one_line = cleaned.split(['\r', '\n']).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ");
    // `.slice(0, 500)` counts UTF-16 code units.
    let units: Vec<u16> = one_line.trim().encode_utf16().take(500).collect();
    let trimmed = String::from_utf16_lossy(&units);
    if trimmed.is_empty() { "The submitted result does not match outputSchema.".to_owned() } else { trimmed }
}

/// Per-run collector for `submit_result` (`createSubagentStructuredOutputCollector`): validates
/// against the frozen schema, keeps the newest valid submission, and runs recursive secret
/// redaction + the post-redaction 64 KiB cap before storing.
pub struct SubagentStructuredOutputCollector {
    validated: ValidatedSubagentOutputSchema,
    schema: aiden_json::Value,
    status: SubagentStructuredOutputStatus,
    value: Option<serde_json::Value>,
    json: Option<String>,
    last_error: Option<String>,
    attempts: u32,
}

impl SubagentStructuredOutputCollector {
    pub fn new(schema: &serde_json::Value) -> Result<Self, String> {
        let validated = validate_and_freeze_subagent_output_schema(schema)?;
        let schema = to_aiden_json(&validated.schema);
        Ok(Self {
            validated,
            schema,
            status: SubagentStructuredOutputStatus::Missing,
            value: None,
            json: None,
            last_error: None,
            attempts: 0,
        })
    }

    pub fn schema(&self) -> &serde_json::Value {
        &self.validated.schema
    }

    pub fn schema_digest(&self) -> &str {
        &self.validated.digest
    }

    pub fn status(&self) -> SubagentStructuredOutputStatus {
        self.status
    }

    /// The newest accepted (redacted) value, as an owned clone.
    pub fn value(&self) -> Option<serde_json::Value> {
        self.value.clone()
    }

    pub fn json(&self) -> Option<&str> {
        self.json.as_deref()
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn attempts(&self) -> u32 {
        self.attempts
    }

    fn record_failure(&mut self, raw_error: &str) -> SubagentSubmitResultOutcome {
        let error = sanitize_validation_feedback(raw_error);
        if self.status != SubagentStructuredOutputStatus::Validated {
            self.status = SubagentStructuredOutputStatus::Invalid;
            self.last_error = Some(error.clone());
        }
        SubagentSubmitResultOutcome::failure(error)
    }

    /// `submit(rawParams, hooks)`: `raw_params` is the tool's whole argument object.
    pub fn submit_params(
        &mut self,
        raw_params: &serde_json::Value,
        hooks: &SubagentSubmitResultHooks<'_>,
    ) -> SubagentSubmitResultOutcome {
        if hooks.signal.is_some_and(tokio_util::sync::CancellationToken::is_cancelled) {
            return SubagentSubmitResultOutcome::failure(
                "Subagent execution was cancelled before submit_result completed.".to_owned(),
            );
        }
        if hooks.is_reporting_turn.is_some_and(|f| f()) {
            return SubagentSubmitResultOutcome::failure(
                "submit_result is unavailable during the final text-only report turn.".to_owned(),
            );
        }
        self.attempts += 1;
        let Some(params) = raw_params.as_object().filter(|o| o.len() == 1 && o.contains_key("result")) else {
            return self.record_failure("submit_result requires an object with exactly one key: \"result\".");
        };
        let result = &params["result"];
        let cloned = match safe_clone_json_data(result, SUBMIT_RESULT_TOOL_NAME) {
            Ok(v) => v,
            Err(e) => return self.record_failure(&e),
        };
        if let Err(e) = result_schema::check_result(&self.schema, Some(&to_aiden_json(&cloned))) {
            return self.record_failure(&rename_result_schema(&e));
        }
        let redacted = redact_structured_output_value(&cloned);
        let serialized = redacted.to_string();
        if serialized.len() > SUBAGENT_STRUCTURED_OUTPUT_MAX_BYTES
            || !result_schema::is_storable_result(Some(&to_aiden_json(&redacted)))
        {
            return self.record_failure(&format!(
                "Submitted result exceeds the {} KiB limit after safety redaction. Send a shorter result.",
                SUBAGENT_STRUCTURED_OUTPUT_MAX_BYTES / 1024
            ));
        }
        self.status = SubagentStructuredOutputStatus::Validated;
        self.value = Some(redacted);
        self.json = Some(serialized);
        self.last_error = None;
        SubagentSubmitResultOutcome { ok: true, accepted: Some(true), error: None }
    }

    /// Submits `payload` as `{ "result": payload }`; `Ok` carries the stored redacted value.
    pub fn submit(&mut self, payload: &serde_json::Value) -> Result<serde_json::Value, String> {
        let outcome =
            self.submit_params(&serde_json::json!({ "result": payload }), &SubagentSubmitResultHooks::default());
        if outcome.ok {
            Ok(self.value.clone().unwrap_or(serde_json::Value::Null))
        } else {
            Err(outcome.error.unwrap_or_default())
        }
    }

    pub fn result(&self) -> Option<&serde_json::Value> {
        self.value.as_ref()
    }
}

/// JS `string.length`: UTF-16 code units.
pub(crate) fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// JS `string.slice(0, end)` that never splits a surrogate pair (TS backs off one unit then).
pub(crate) fn js_prefix(s: &str, end_units: usize) -> String {
    let mut units = 0;
    let mut out = String::new();
    for ch in s.chars() {
        let len = ch.len_utf16();
        if units + len > end_units {
            break;
        }
        units += len;
        out.push(ch);
    }
    out
}

/// `Number.prototype.toLocaleString("en-US")` for a non-negative integer.
pub(crate) fn en_us_integer(value: usize) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// TS `fitSanitizedSummaryToBudget`.
fn fit_sanitized_summary_to_budget(sanitized_summary: &str, budget: usize) -> Option<String> {
    if budget < 16 || sanitized_summary.is_empty() {
        return None;
    }
    let mut candidate = sanitized_summary.to_owned();
    for attempt in 0..8usize {
        if js_len(&candidate) <= budget && sanitize_subagent_text(&candidate) == candidate {
            return Some(candidate);
        }
        let end = budget.saturating_sub(1).saturating_sub(attempt * 16);
        if end < 15 {
            return None;
        }
        candidate = sanitize_subagent_text(&format!("{}\u{2026}", js_prefix(sanitized_summary, end))).trim().to_owned();
    }
    (js_len(&candidate) <= budget && sanitize_subagent_text(&candidate) == candidate).then_some(candidate)
}

/// TS `formatBackgroundStructuredReport` result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundStructuredReport {
    pub report: String,
    pub report_truncated: bool,
}

/// TS `formatBackgroundStructuredReport`: a background child's terminal report when its
/// structured output was verified. The redacted, path-stripped compact JSON stays 100% intact
/// under `Verified structured output (JSON):` when it fits within `max_chars` (the prose summary
/// is trimmed first); otherwise an explicit omission note replaces it, never JSON sliced
/// mid-object.
pub fn format_background_structured_report(
    summary: &str,
    structured_output: &serde_json::Value,
    max_chars: usize,
) -> BackgroundStructuredReport {
    let background_safe = redact_structured_output_value_with(
        structured_output,
        RedactStructuredOutputOptions { strip_absolute_paths: true, for_background_report: true },
    );
    let compact_json = serde_json::to_string(&background_safe).unwrap_or_else(|_| "null".to_owned());
    let byte_size = compact_json.len();
    let json_block = format!("Verified structured output (JSON):\n{compact_json}");
    let clean_summary = sanitize_subagent_text(&summary.replace('\0', "")).trim().to_owned();
    let fits = |text: &str| js_len(text) <= max_chars && js_len(&sanitize_subagent_text(text)) <= max_chars;
    let safe_json_fits = js_len(&json_block) <= max_chars && sanitize_subagent_text(&json_block) == json_block;
    let done = |report: String, report_truncated: bool| BackgroundStructuredReport { report, report_truncated };

    if safe_json_fits {
        if clean_summary.is_empty() {
            return done(json_block, false);
        }
        let separator = "\n\n";
        let full = format!("{clean_summary}{separator}{json_block}");
        if fits(&full) {
            return done(full, false);
        }
        let summary_budget = max_chars.saturating_sub(separator.len() + js_len(&json_block));
        if let Some(trimmed) = fit_sanitized_summary_to_budget(&clean_summary, summary_budget) {
            let candidate = format!("{trimmed}{separator}{json_block}");
            if fits(&candidate) {
                return done(candidate, true);
            }
        }
        return done(json_block, true);
    }

    let omission_note = format!(
        "Verified structured JSON output ({} bytes) exceeded the {}-character inline background report cap and was omitted rather than truncated mid-JSON.",
        en_us_integer(byte_size),
        en_us_integer(max_chars)
    );
    if clean_summary.is_empty() {
        return done(js_prefix(&omission_note, max_chars), true);
    }
    let combined = format!("{clean_summary}\n\n{omission_note}");
    if fits(&combined) {
        return done(combined, true);
    }
    let summary_budget = max_chars.saturating_sub(js_len(&omission_note) + 2);
    if let Some(trimmed) = fit_sanitized_summary_to_budget(&clean_summary, summary_budget) {
        let candidate = format!("{trimmed}\n\n{omission_note}");
        if fits(&candidate) {
            return done(candidate, true);
        }
    }
    done(js_prefix(&omission_note, max_chars), true)
}
