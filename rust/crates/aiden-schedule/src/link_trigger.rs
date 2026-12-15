//! Link (webhook) triggers for chat tasks: `POST /hooks/tasks/<token>` on Aiden On The Go's
//! listener (`main/services/scheduled-task-link-trigger.ts`).
//!
//! The router asks [`TaskLinkWebhook::admit`] before it reads a body (unknown or disabled link
//! 404, 60 calls a minute 429, wrong content type 415; nothing on that path writes), reads at
//! most 256 KB (413, through [`TaskLinkWebhook::too_large`]), then [`TaskLinkWebhook::deliver`]
//! checks the optional signature, the filters and repeats and hands the call to the shared event
//! core. Accepted calls answer 202 with no body, whatever happened to them, so a caller learns
//! nothing about the task.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::{Mutex, PoisonError};

use async_trait::async_trait;
use fancy_regex::Regex as FancyRegex;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::trigger::ScheduledTaskTrigger;
use crate::trigger_book::{TaskLinkLogEntry, TaskTriggerRoutine};

const BATCH_MARK: &str = "\u{0}aiden-link-batch:";

/// A held batch of calls: the newest 20, and how many older ones were dropped.
struct LinkBatch {
    calls: Vec<String>,
    dropped: u64,
}

fn read_batch(payload: &str) -> LinkBatch {
    if let Some(rest) = payload.strip_prefix(BATCH_MARK)
        && let Ok(parsed) = serde_json::from_str::<Value>(rest)
        && let Some(record) = parsed.as_object()
    {
        let calls = record
            .get("calls")
            .and_then(Value::as_array)
            .map(|calls| calls.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        let dropped = record
            .get("dropped")
            .and_then(Value::as_u64)
            .filter(|dropped| *dropped <= 9_007_199_254_740_991)
            .unwrap_or(0);
        return LinkBatch { calls, dropped };
    }
    LinkBatch { calls: vec![payload.to_owned()], dropped: 0 }
}

/// JS string `.length` (UTF-16 code units).
fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

/// JS `slice(0, n)` over UTF-16 units, never splitting a scalar.
fn utf16_slice(value: &str, n: usize) -> String {
    let mut used = 0usize;
    let mut out = String::new();
    for character in value.chars() {
        let width = character.len_utf16();
        if used + width > n {
            break;
        }
        out.push(character);
        used += width;
    }
    out
}

/// The first of the longest calls, as the spec's `>` scan picks it.
fn longest_call(calls: &[String]) -> Option<usize> {
    let mut longest = None;
    for (index, call) in calls.iter().enumerate() {
        let length = utf16_len(call);
        if longest.is_none_or(|(_, best)| length > best) {
            longest = Some((index, length));
        }
    }
    longest.map(|(index, _)| index)
}

fn shorten_call(call: &str) -> String {
    let length = utf16_len(call);
    let keep = if length > 0 { length.saturating_mul(4) / 5 } else { 0 }.saturating_sub(1);
    format!("{}…", utf16_slice(call, keep))
}

/// Two held payloads as one batch, older calls first: up to 20 calls, the oldest dropped beyond
/// that, the whole batch kept under `maxChars` by shortening the longest calls.
pub fn merge_link_batches(older: &str, newer: &str, max_chars: usize) -> String {
    let first = read_batch(older);
    let second = read_batch(newer);
    let calls: Vec<String> = first.calls.into_iter().chain(second.calls).collect();
    let batch = crate::trigger::LINK_BATCH;
    let over = calls.len().saturating_sub(batch);
    let mut kept: Vec<String> = calls[over..].to_vec();
    let dropped = first.dropped + second.dropped + over as u64;
    let encode = |kept: &[String]| {
        let mut object = Map::new();
        object.insert("calls".to_owned(), Value::Array(kept.iter().cloned().map(Value::String).collect()));
        object.insert("dropped".to_owned(), Value::from(dropped));
        format!("{BATCH_MARK}{}", Value::Object(object))
    };
    let mut encoded = encode(&kept);
    while utf16_len(&encoded) > max_chars {
        let Some(longest) = longest_call(&kept) else { break };
        let call = &kept[longest];
        if utf16_len(call) <= 1 {
            return cut(&encoded, max_chars);
        }
        kept[longest] = shorten_call(call);
        encoded = encode(&kept);
    }
    encoded
}

fn cut(text: &str, chars: usize) -> String {
    let prefix = utf16_slice(text, chars.saturating_mul(2));
    let shown: Vec<char> = prefix.chars().collect();
    if shown.len() > chars {
        let mut out: String = shown.iter().take(chars.saturating_sub(1)).collect();
        out.push('…');
        out
    } else {
        prefix
    }
}

/// What the run sees for an event: one call as it is, or a batch spelled out under a line saying
/// how many calls arrived and how many were dropped. The whole text fits `maxChars`: the longest
/// calls are shortened, never the heading or the earliest calls.
pub fn link_event_text(payload: &str, max_chars: usize) -> String {
    if !payload.starts_with(BATCH_MARK) {
        return cut(payload, max_chars);
    }
    let batch = read_batch(payload);
    let dropped_text = if batch.dropped > 0 {
        format!(" {} more {} dropped.", batch.dropped, if batch.dropped == 1 { "call was" } else { "calls were" })
    } else {
        String::new()
    };
    let head = format!("{} calls arrived while the task waited.{dropped_text}", batch.calls.len());
    let mut kept = batch.calls;
    let spell = |kept: &[String]| {
        let mut parts = vec![head.clone()];
        for (index, call) in kept.iter().enumerate() {
            parts.push(format!("Call {}:\n{call}", index + 1));
        }
        parts.join("\n\n")
    };
    let mut text = spell(&kept);
    while utf16_len(&text) > max_chars {
        let Some(longest) = longest_call(&kept) else { break };
        if utf16_len(&kept[longest]) <= 1 {
            return cut(&text, max_chars);
        }
        let call = kept[longest].clone();
        kept[longest] = shorten_call(&call);
        text = spell(&kept);
    }
    text
}

static SECRET_KEY: OnceLock<Regex> = OnceLock::new();
fn secret_key_regex() -> &'static Regex {
    SECRET_KEY.get_or_init(|| {
        #[allow(clippy::expect_used, reason = "compile-time constant regex")]
        Regex::new(r"(?i)^(?:authorization|cookie|set-cookie|password|passwd|secret|client_secret|token|access_token|refresh_token|id_token|api[-_]?key|x-api-key|private[-_]?key|signature)$")
            .expect("valid secret key regex")
    })
}

/// JSON nested deeper than this is refused: turning it back into text would overflow the stack.
const MAX_JSON_DEPTH: usize = 32;

/// Values under credential-looking keys are withheld, at any depth.
fn withhold_secrets(value: &Value, depth: usize) -> Value {
    if depth > MAX_JSON_DEPTH {
        return Value::String("[withheld]".to_owned());
    }
    match value {
        Value::Array(items) => Value::Array(items.iter().map(|item| withhold_secrets(item, depth + 1)).collect()),
        Value::Object(object) => {
            let mut out = Map::new();
            for (key, item) in object {
                let next = if secret_key_regex().is_match(key) {
                    Value::String("[withheld]".to_owned())
                } else {
                    withhold_secrets(item, depth + 1)
                };
                out.insert(key.clone(), next);
            }
            Value::Object(out)
        }
        Value::String(text) => Value::String(redact_credential_text(text)),
        other => other.clone(),
    }
}

/// Whether parsed JSON nests deeper than `limit`, checked without recursion.
fn nests_deeper(value: &Value, limit: usize) -> bool {
    let mut stack: Vec<(&Value, usize)> = vec![(value, 0)];
    while let Some((current, depth)) = stack.pop() {
        match current {
            Value::Array(items) => {
                if depth >= limit {
                    return true;
                }
                for child in items {
                    if child.is_array() || child.is_object() {
                        stack.push((child, depth + 1));
                    }
                }
            }
            Value::Object(object) => {
                if depth >= limit {
                    return true;
                }
                for child in object.values() {
                    if child.is_array() || child.is_object() {
                        stack.push((child, depth + 1));
                    }
                }
            }
            _ => {}
        }
    }
    false
}

/// A JSON path's value, over own properties as JavaScript sees them: an array index is canonical
/// (`1`, never `01` or `+1`) and an array has a `length`.
fn value_at<'a>(value: &'a Value, path: &str) -> Option<Cow<'a, Value>> {
    let mut current = value;
    let mut parts = path.split('.').peekable();
    while let Some(part) = parts.next() {
        match current {
            Value::Array(items) if part == "length" => {
                return parts.peek().is_none().then(|| Cow::Owned(Value::from(items.len())));
            }
            Value::Array(items) => {
                let index: usize = part.parse().ok()?;
                if index.to_string() != part {
                    return None;
                }
                current = items.get(index)?;
            }
            Value::Object(object) => current = object.get(part)?,
            _ => return None,
        }
    }
    Some(Cow::Borrowed(current))
}

/// `JSON.stringify(value)`, with numbers spelled as JavaScript does (`1.0` is `1`). Integers keep
/// every digit, so two long ids never read as the same repeat.
fn as_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(other) => js_numbers(other).to_string(),
        None => String::new(),
    }
}

/// Whether a call's JSON carries every filter's value, compared as text.
pub fn link_filters_match(json: &Value, filters: &[crate::trigger::ScheduledTaskLinkFilter]) -> bool {
    filters.iter().all(|filter| as_text(value_at(json, &filter.path).as_deref()) == filter.equals)
}

/// The value with its fractional-notation numbers as JavaScript reads them back.
fn js_numbers(value: &Value) -> Value {
    match value {
        Value::Number(number) if !number.is_i64() && !number.is_u64() => number
            .as_f64()
            .filter(|float| float.fract() == 0.0 && float.abs() <= 9_007_199_254_740_991.0)
            .map_or_else(|| value.clone(), |float| Value::from(float as i64)),
        Value::Array(items) => Value::Array(items.iter().map(js_numbers).collect()),
        Value::Object(object) => {
            Value::Object(object.iter().map(|(key, item)| (key.clone(), js_numbers(item))).collect())
        }
        other => other.clone(),
    }
}

fn preview_of(text: &str) -> String {
    let limit = crate::trigger_book::TASK_LINK_PREVIEW_MAX;
    if text.len() <= limit {
        return text.to_owned();
    }
    let prefix = String::from_utf8_lossy(&text.as_bytes()[..limit.saturating_sub(3)]);
    let trimmed = prefix.trim_end_matches('\u{FFFD}');
    format!("{trimmed}…")
}

fn link_fields(
    trigger: &ScheduledTaskTrigger,
) -> (Option<Vec<String>>, Option<String>, Option<Vec<crate::trigger::ScheduledTaskLinkFilter>>) {
    match trigger {
        ScheduledTaskTrigger::Webhook { signature_header: _, filters, dedupe_path, include_fields, .. } => {
            (include_fields.clone(), dedupe_path.clone(), filters.clone())
        }
        _ => (None, None, None),
    }
}

/// The body as the model and the log see it: credentials withheld, NULs removed.
pub fn link_call_text(trigger: &ScheduledTaskTrigger, json: Option<&Value>, text: &str) -> String {
    let (include_fields, _, _) = link_fields(trigger);
    let Some(json) = json else {
        let redacted = redact_credential_text(text).replace('\0', "");
        return cut(&redacted, crate::trigger::LINK_PAYLOAD_CHARS);
    };
    let safe = withhold_secrets(json, 0);
    let shown = if let Some(fields) = include_fields.filter(|fields| !fields.is_empty()) {
        let mut out = Map::new();
        for path in fields {
            let value = value_at(&safe, &path).map_or(Value::Null, Cow::into_owned);
            out.insert(path, value);
        }
        Value::Object(out)
    } else {
        safe
    };
    let pretty = serde_json::to_string_pretty(&js_numbers(&shown)).unwrap_or_default();
    cut(&pretty.replace('\0', ""), crate::trigger::LINK_PAYLOAD_CHARS)
}

static CREDENTIAL_ASSIGNMENT: OnceLock<FancyRegex> = OnceLock::new();
static AUTHORIZATION_VALUE: OnceLock<FancyRegex> = OnceLock::new();
static BARE_CREDENTIAL_TOKEN: OnceLock<FancyRegex> = OnceLock::new();
static CREDENTIAL_URL: OnceLock<FancyRegex> = OnceLock::new();

fn compile(pattern: &str) -> FancyRegex {
    #[allow(clippy::expect_used, reason = "compile-time constant regex")]
    FancyRegex::new(pattern).expect("valid credential regex")
}

fn bare_credential_token() -> &'static FancyRegex {
    BARE_CREDENTIAL_TOKEN.get_or_init(|| {
        compile(
            r"(?<![A-Za-z0-9])(?:(?:AKIA|ASIA)[0-9A-Z]{16}|AIza[0-9A-Za-z_-]{20,}|SG\.[0-9A-Za-z_-]{12,}\.[0-9A-Za-z_-]{12,}|eyJ[0-9A-Za-z_-]{10,}\.[0-9A-Za-z_-]{10,}\.[0-9A-Za-z_-]{10,}|gh[pousr]_[0-9A-Za-z]{16,}|github_pat_[0-9A-Za-z_]{16,}|glpat-[0-9A-Za-z_-]{10,}|hf_[0-9A-Za-z]{10,}|npm_[0-9A-Za-z]{10,}|pypi-[0-9A-Za-z_-]{10,}|sk-[0-9A-Za-z_-]{8,}|(?:sk|rk)_(?:live|test)_[0-9A-Za-z]{12,}|xox[baprs]-[0-9A-Za-z-]{8,}|ya29\.[0-9A-Za-z_-]{10,}|(?:r8_|gsk_|pplx-|csk-|nvapi-)[0-9A-Za-z_-]{16,}|tskey-(?:auth|api)-[0-9A-Za-z_-]{16,}|[0-9a-fA-F]{8}-(?:[0-9a-fA-F]{4}-){3}[0-9a-fA-F]{12}:[0-9A-Za-z_-]{16,})(?![A-Za-z0-9])",
        )
    })
}

/// `redactCredentialText(value, replacement = "[withheld]")` (`diagnostics-contract.ts`).
pub fn redact_credential_text(value: &str) -> String {
    redact_credential_text_with(value, "[withheld]")
}

/// `redactCredentialTokens(value, replacement)`: only the tokens that identify themselves.
pub fn redact_credential_tokens(value: &str, replacement: &str) -> String {
    bare_credential_token()
        .try_replacen(value, 0, replacement)
        .map_or_else(|_| replacement.to_owned(), std::borrow::Cow::into_owned)
}

/// `redactCredentialText(value, replacement)`.
pub fn redact_credential_text_with(value: &str, replacement: &str) -> String {
    let assignment = CREDENTIAL_ASSIGNMENT.get_or_init(|| {
        compile(
            r#"(?i)((?<![A-Za-z0-9_-])(?:access[._ -]?token|api[._ -]?key|authorization|aws[._ -]?(?:access[._ -]?key[._ -]?id|secret[._ -]?access[._ -]?key|session[._ -]?token)|client[._ -]?secret|connection[._ -]?string|cookie|credential(?:s)?|database[._ -]?url|db[._ -]?url|encryption[._ -]?key|github[._ -]?token|id[._ -]?token|passwd|password|private[._ -]?token|pwd|refresh[._ -]?token|secret(?:[._ -]?(?:key|token))?|session[._ -]?id|set[._ -]?cookie|signing[._ -]?key|token)\s*(?:["']?\s*:\s*|=\s*))(?:(?:Basic|Bearer)\s+[^\s,;]+|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|[^\s,;]+)"#,
        )
    });
    let authorization =
        AUTHORIZATION_VALUE.get_or_init(|| compile(r"(?i)(?<![A-Za-z0-9])(?:Basic|Bearer)\s+[A-Za-z0-9._~+/=-]+"));
    let url = CREDENTIAL_URL.get_or_init(|| compile(r"(?i)([a-z][a-z0-9+.-]*:\/\/)[^/@\s]+@"));

    let assignment_replaced = assignment
        .try_replacen(value, 0, format!("${{1}}{replacement}"))
        .unwrap_or_else(|_| std::borrow::Cow::Owned(replacement.to_owned()))
        .into_owned();
    let authorization_replaced = authorization
        .try_replacen(&assignment_replaced, 0, replacement)
        .unwrap_or_else(|_| std::borrow::Cow::Owned(replacement.to_owned()))
        .into_owned();
    let bare_replaced = redact_credential_tokens(&authorization_replaced, replacement);
    url.try_replacen(&bare_replaced, 0, format!("${{1}}{replacement}@"))
        .unwrap_or_else(|_| std::borrow::Cow::Owned(replacement.to_owned()))
        .into_owned()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn sha256_hex(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut k_pad = [0u8; BLOCK];
    if key.len() > BLOCK {
        let digest = Sha256::digest(key);
        k_pad[..32].copy_from_slice(&digest);
    } else {
        k_pad[..key.len()].copy_from_slice(key);
    }
    let mut i_key_pad = [0x36u8; BLOCK];
    let mut o_key_pad = [0x5cu8; BLOCK];
    for i in 0..BLOCK {
        i_key_pad[i] ^= k_pad[i];
        o_key_pad[i] ^= k_pad[i];
    }
    let mut inner = Sha256::new();
    inner.update(i_key_pad);
    inner.update(data);
    let inner_hash = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(o_key_pad);
    outer.update(inner_hash);
    let out = outer.finalize();
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&out);
    arr
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right) {
        diff |= a ^ b;
    }
    std::hint::black_box(diff) == 0
}

/// `signatureMatches`: `sha256=<hex>` (case-insensitive prefix), constant-time HMAC comparison.
pub fn signature_matches(secret: &str, body: &[u8], header: Option<&str>) -> bool {
    let Some(header) = header else { return false };
    let trimmed = header.trim();
    // `get` rather than a slice: the header is the caller's, and byte 7 may sit inside a character.
    let given = match trimmed.get(..7) {
        Some(prefix) if prefix.eq_ignore_ascii_case("sha256=") => &trimmed[7..],
        _ => trimmed,
    };
    if given.len() != 64 || !given.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return false;
    }
    let expected = hmac_sha256(secret.as_bytes(), body);
    let Some(actual) = decode_hex(given) else { return false };
    actual.len() == expected.len() && constant_time_eq(&actual, &expected)
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.as_chunks::<2>().0 {
        let high = (pair[0] as char).to_digit(16)?;
        let low = (pair[1] as char).to_digit(16)?;
        out.push(u8::try_from(high * 16 + low).ok()?);
    }
    Some(out)
}

/// Calls with a token no task has, across every link, before further unknown tokens get 429.
pub const UNKNOWN_LINK_CALLS_PER_MINUTE: usize = 120;
/// Calls one link refuses (bad signature, not JSON, wrong content type, too large) counted in a
/// minute; only refusals with a body worth showing are logged, and later ones are answered
/// without a log entry. They never use the link's 60, so a properly signed sender keeps getting
/// through.
pub const REFUSED_LINK_CALLS_PER_MINUTE: usize = 30;

/// What one admitted call got: a refusal status, or the reservation and optional signature header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkAdmission {
    Status(u16),
    Accepted { admission: String, signature_header: Option<String> },
}

/// The event core's outcome for a delivered call (`BotRoutineEventOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkEmitOutcome {
    Queued,
    Held,
    Duplicate,
    DailyLimit,
    Disabled,
    Unknown,
}

impl LinkEmitOutcome {
    fn log_outcome(self) -> &'static str {
        match self {
            Self::Queued => "ran",
            Self::Held => "batched",
            Self::Duplicate => "duplicate",
            Self::DailyLimit => "daily_limit",
            Self::Disabled | Self::Unknown => "off",
        }
    }
}

/// What [`TaskLinkWebhookDeps::log`] was asked to do.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LinkLogOptions {
    pub coalesce: bool,
}

/// What the link webhook reads and changes (`TaskLinkWebhookDependencies`).
#[async_trait]
pub trait TaskLinkWebhookDeps: Send + Sync {
    /// Only while trigger tasks are running (Aiden open, scheduled tasks on).
    fn active(&self) -> bool;
    /// The task id a token belongs to, from memory only: no task read, no write.
    async fn token_task(&self, token: &str) -> Option<String>;
    /// The task a token opens, read-only (disabled tasks too).
    async fn find_by_token(&self, token: &str) -> Option<TaskTriggerRoutine>;
    /// The link's signing secret (`aiden-internal:task-hook:<taskId>`).
    async fn secret(&self, task_id: &str) -> Option<String>;
    async fn emit(&self, task_id: &str, event_id: &str, payload: &str) -> Result<LinkEmitOutcome, String>;
    async fn log(&self, task_id: &str, entry: TaskLinkLogEntry, options: LinkLogOptions) -> Result<(), String>;
    fn now_ms(&self) -> u64;
}

/// One call's place in a link's 60 a minute.
struct AdmissionSlot {
    at: u64,
    id: String,
}

#[derive(Default)]
struct WebhookState {
    recent: HashMap<String, Vec<AdmissionSlot>>,
    admissions: u64,
    refused: HashMap<String, Vec<u64>>,
    unknown: Vec<u64>,
}

/// `createTaskLinkWebhook`.
pub struct TaskLinkWebhook<D: TaskLinkWebhookDeps + ?Sized> {
    deps: std::sync::Arc<D>,
    state: Mutex<WebhookState>,
}

fn within(times: Option<&Vec<u64>>, now: u64) -> Vec<u64> {
    times.into_iter().flatten().copied().filter(|at| *at > now.saturating_sub(60_000)).collect()
}

fn admitted_within(calls: Option<&Vec<AdmissionSlot>>, now: u64) -> Vec<AdmissionSlot> {
    calls
        .into_iter()
        .flatten()
        .filter(|call| call.at > now.saturating_sub(60_000))
        .map(|call| AdmissionSlot { at: call.at, id: call.id.clone() })
        .collect()
}

fn media_type(content_type: Option<&str>) -> String {
    let raw = content_type.unwrap_or("text/plain");
    raw.split(';').next().unwrap_or(raw).trim().to_ascii_lowercase()
}

fn accepted_type(content_type: Option<&str>) -> bool {
    matches!(media_type(content_type).as_str(), "application/json" | "text/plain")
}

fn webhook_trigger(routine: &TaskTriggerRoutine) -> Option<&ScheduledTaskTrigger> {
    match &routine.task.trigger {
        Some(trigger @ ScheduledTaskTrigger::Webhook { .. }) => Some(trigger),
        _ => None,
    }
}

impl<D: TaskLinkWebhookDeps + ?Sized> TaskLinkWebhook<D> {
    pub fn new(deps: std::sync::Arc<D>) -> Self {
        Self { deps, state: Mutex::new(WebhookState::default()) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, WebhookState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The task behind a link, read-only, if it is on and still a link task.
    async fn open(&self, token: &str) -> Option<TaskTriggerRoutine> {
        let routine = self.deps.find_by_token(token).await?;
        if !routine.enabled || webhook_trigger(&routine).is_none() {
            return None;
        }
        Some(routine)
    }

    /// A refused call gives back its place in the 60 a minute. Whether it is logged: only the
    /// first 30 refusals a minute are, so a flood of bad calls neither blocks the real sender nor
    /// keeps writing the log.
    fn refuse(&self, task_id: &str, admission: Option<&str>) -> bool {
        let now = self.deps.now_ms();
        let mut state = self.lock();
        if let Some(admission) = admission
            && let Some(calls) = state.recent.get_mut(task_id)
            && let Some(index) = calls.iter().position(|call| call.id == admission)
        {
            calls.remove(index);
        }
        let lately = within(state.refused.get(task_id), now);
        if lately.len() >= REFUSED_LINK_CALLS_PER_MINUTE {
            state.refused.insert(task_id.to_owned(), lately);
            return false;
        }
        let mut next = lately;
        next.push(now);
        state.refused.insert(task_id.to_owned(), next);
        true
    }

    /// Before the body is read: 404, 429 or 415, or the header the signature comes in.
    pub async fn admit(&self, token: &str, content_type: Option<&str>) -> LinkAdmission {
        if !self.deps.active() {
            return LinkAdmission::Status(404);
        }
        let now = self.deps.now_ms();
        // The in-memory index first: only a miss counts as an unknown token, so a flood of
        // made-up tokens never puts a real link on 429.
        let Some(task_id) = self.deps.token_task(token).await else {
            let mut state = self.lock();
            state.unknown = within(Some(&state.unknown), now);
            if state.unknown.len() >= UNKNOWN_LINK_CALLS_PER_MINUTE {
                return LinkAdmission::Status(429);
            }
            state.unknown.push(now);
            return LinkAdmission::Status(404);
        };
        let type_accepted = accepted_type(content_type);
        {
            let state = self.lock();
            // A wrong content type never uses the link's 60. Once a minute's worth of refusals
            // is reached it is answered without reading the task.
            if !type_accepted && within(state.refused.get(&task_id), now).len() >= REFUSED_LINK_CALLS_PER_MINUTE {
                return LinkAdmission::Status(415);
            }
        }
        // A known token, even one whose task is off, uses its link's 60 a minute before anything
        // else is read.
        let admission = {
            let mut state = self.lock();
            let mut calls = admitted_within(state.recent.get(&task_id), now);
            if calls.len() >= crate::trigger::LINK_CALLS_PER_MINUTE {
                state.recent.insert(task_id.clone(), calls);
                return LinkAdmission::Status(429);
            }
            state.admissions += 1;
            let admission = format!("a{}", base36(state.admissions));
            calls.push(AdmissionSlot { at: now, id: admission.clone() });
            state.recent.insert(task_id.clone(), calls);
            admission
        };
        let Some(routine) = self.open(token).await else {
            return LinkAdmission::Status(404);
        };
        if !type_accepted {
            self.refuse(&task_id, Some(&admission));
            return LinkAdmission::Status(415);
        }
        let header = match webhook_trigger(&routine) {
            Some(ScheduledTaskTrigger::Webhook { signature_header, .. }) => signature_header.clone(),
            _ => None,
        };
        LinkAdmission::Accepted { admission, signature_header: header }
    }

    /// The router stopped reading a body over 256 KB: answer 413 and give the call's place in the
    /// 60 a minute back, as any refusal does.
    pub async fn too_large(&self, token: &str, admission: Option<&str>) -> u16 {
        if !self.deps.active() {
            return 404;
        }
        if let Some(task_id) = self.deps.token_task(token).await {
            self.refuse(&task_id, admission);
        }
        413
    }

    /// The call itself: signature, filters, repeats, then the event core. A book that can't be
    /// written is the caller's 500, so a sender that retries gets its call through later.
    pub async fn deliver(
        &self,
        token: &str,
        admission: Option<&str>,
        content_type: Option<&str>,
        signature: Option<&str>,
        body: &[u8],
    ) -> u16 {
        self.try_deliver(token, admission, content_type, signature, body).await.unwrap_or(500)
    }

    async fn log_call(&self, task_id: &str, outcome: &str, shown: &str, options: LinkLogOptions) -> Result<(), String> {
        let entry = TaskLinkLogEntry {
            at: self.deps.now_ms(),
            outcome: outcome.to_owned(),
            preview: preview_of(shown),
            repeats: None,
        };
        self.deps.log(task_id, entry, options).await
    }

    async fn try_deliver(
        &self,
        token: &str,
        admission: Option<&str>,
        content_type: Option<&str>,
        signature: Option<&str>,
        body: &[u8],
    ) -> Result<u16, String> {
        if !self.deps.active() {
            return Ok(404);
        }
        let Some(routine) = self.open(token).await else {
            return Ok(404);
        };
        let body_limit = crate::trigger::LINK_BODY_BYTES;
        if body.len() > body_limit || !accepted_type(content_type) {
            self.refuse(&routine.id, admission);
            return Ok(if body.len() > body_limit { 413 } else { 415 });
        }
        let media = media_type(content_type);
        let Some(trigger) = webhook_trigger(&routine).cloned() else {
            return Ok(404);
        };
        // `TextDecoder` drops a leading byte order mark; the signature and the repeat check below
        // still cover the bytes as they came.
        let decoded = String::from_utf8_lossy(body);
        let text = decoded.strip_prefix('\u{FEFF}').unwrap_or(&decoded).to_owned();
        let now = self.deps.now_ms();
        let (signature_header, filters, dedupe_path) = match &trigger {
            ScheduledTaskTrigger::Webhook { signature_header, filters, dedupe_path, .. } => {
                (signature_header.clone(), filters.clone().unwrap_or_default(), dedupe_path.clone())
            }
            _ => (None, Vec::new(), None),
        };
        if signature_header.is_some() {
            let secret = self.deps.secret(&routine.id).await;
            let matches = secret.is_some_and(|secret| signature_matches(&secret, body, signature));
            if !matches {
                if self.refuse(&routine.id, admission) {
                    let shown = cut(&redact_credential_text(&text), 2_048);
                    self.log_call(&routine.id, "bad_signature", &shown, LinkLogOptions { coalesce: true }).await?;
                }
                return Ok(401);
            }
        }
        let mut json: Option<Value> = None;
        if media == "application/json" {
            let parsed =
                serde_json::from_str::<Value>(&text).ok().filter(|parsed| !nests_deeper(parsed, MAX_JSON_DEPTH));
            match parsed {
                Some(parsed) => json = Some(parsed),
                None => {
                    if self.refuse(&routine.id, admission) {
                        let shown = cut(&redact_credential_text(&text), 2_048);
                        self.log_call(&routine.id, "invalid", &shown, LinkLogOptions { coalesce: true }).await?;
                    }
                    return Ok(400);
                }
            }
        }
        let payload = link_call_text(&trigger, json.as_ref(), &text);
        let matches = filters.is_empty() || json.as_ref().is_some_and(|json| link_filters_match(json, &filters));
        if !matches {
            self.log_call(&routine.id, "filtered", &payload, LinkLogOptions::default()).await?;
            return Ok(202);
        }
        // The same repeat value is one event; without one, identical bodies within a minute are.
        let repeat = dedupe_path
            .as_deref()
            .filter(|_| json.is_some())
            .and_then(|path| json.as_ref().and_then(|json| value_at(json, path)));
        let event_id = match repeat {
            Some(repeat) => sha256_hex(format!("d\u{0}{}", as_text(Some(&repeat))).as_bytes())[..32].to_owned(),
            None => {
                let mut hasher = Sha256::new();
                hasher.update(format!("{}\u{0}", now / 60_000).as_bytes());
                hasher.update(body);
                hex(&hasher.finalize())[..32].to_owned()
            }
        };
        let outcome = self.deps.emit(&routine.id, &event_id, &payload).await?;
        self.log_call(&routine.id, outcome.log_outcome(), &payload, LinkLogOptions::default()).await?;
        Ok(202)
    }
}

fn base36(mut value: u64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if value == 0 {
        return "0".to_owned();
    }
    let mut out = Vec::new();
    while value > 0 {
        out.push(DIGITS[(value % 36) as usize]);
        value /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// A stored link log entry's fields (`TaskLinkLogEntry` mirrors them).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkLogRecord {
    pub at: u64,
    pub outcome: String,
    pub preview: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeats: Option<u32>,
}
