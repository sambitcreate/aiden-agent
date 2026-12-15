//! Port of `main/services/aiden-remote-bot-session.ts`: the Remote Bot session service
//! (`AidenRemoteBotSessionService`) — one live projector per Bot, the `(epoch, seq)` SSE stream,
//! idempotent Send/Resume/Dismiss/Stop/answers through the shared Bot idempotency ledger, waiting
//! questions, approvals, hand-offs, access requests, plans, issues, memory, routines, presets,
//! templates, connection requests and revision-71 UX cards.
//!
//! The service speaks the wire shapes through `aiden_remote_proto::bot`; the runtime adapter
//! [`BotSessionServiceRuntime`] sits over the real `aiden_bot_runtime::bot_session_service::BotSessionService`.

#![allow(
    clippy::type_complexity,
    clippy::expect_used,
    clippy::let_underscore_must_use,
    clippy::if_same_then_else,
    clippy::redundant_closure,
    clippy::collapsible_if,
    clippy::unnecessary_cast,
    clippy::too_many_arguments,
    clippy::question_mark,
    clippy::needless_borrows_for_generic_args,
    clippy::manual_unwrap_or,
    clippy::manual_strip,
    clippy::let_and_return,
    clippy::double_parens,
    clippy::unnecessary_get_then_check,
    clippy::cmp_owned,
    clippy::disallowed_methods,
    dead_code,
    reason = "port of the 3,450-line TS session service: JSON projections, wide callback seams and the home-relative plan display mirror the TS module"
)]

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::service::AidenRemoteBotService;
use aiden_bot_runtime::bot_access_requests::BotAccessRequests;
use aiden_bot_runtime::bot_approvals::{BotApprovalPrompt, BotApprovals};
use aiden_bot_runtime::bot_handoffs::BotHandoffs;
use aiden_bot_runtime::bot_questions::BotQuestions;
use aiden_bot_runtime::bot_resume_operations::BotResumeOperationOptions;
use aiden_bot_runtime::bot_session_service::{
    BotSendInput, BotSessionFailure, BotSessionService, BotSessionState as RuntimeBotSessionState, BotWithdrawResult,
};
use aiden_bot_runtime::contracts::{BotPendingAccessRequest, BotPendingHandoff};
use aiden_bots::plans::model::{BotPlanStatus, BotPlanView, PlanFileAccess};
use aiden_bots::types::BotDefinition;
use aiden_json::{Object, Value, json};
use aiden_remote_host::error::{HostError, HostResult, ServiceError};
use aiden_remote_host::operations::contract::ContractCode;
use aiden_remote_host::operations::{
    ActionError, DurableOwner, IdempotencyLedger, LedgerError, OperationScope, PersistLedger, execute_durable,
};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::ErrorCode;
use aiden_remote_proto::bot::session::{
    parse_bot_access_answer_receipt, parse_bot_access_answer_request, parse_bot_access_request,
    parse_bot_handoff_answer_receipt, parse_bot_handoff_answer_request, parse_bot_handoff_open_on_mac_receipt,
    parse_bot_handoff_wait_id, parse_bot_issue_act_receipt, parse_bot_issue_act_request, parse_bot_message_receipt,
    parse_bot_message_request, parse_bot_plan_id, parse_bot_plan_respond_receipt, parse_bot_plan_respond_request,
    parse_bot_question_answer_receipt, parse_bot_question_answer_request, parse_bot_queued_withdraw_receipt,
    parse_bot_routine_notification_list, parse_bot_routine_proposal_id, parse_bot_routine_proposal_respond_request,
    parse_bot_routine_proposal_respond_result, parse_bot_routine_suggestion_list, parse_bot_session,
    parse_bot_session_entries_page, parse_bot_session_entry_id, parse_bot_submission_id,
};
use aiden_remote_proto::bot::session::{parse_bot_memory, parse_bot_memory_edit_request};
use aiden_remote_proto::bot::ux::{
    BOT_SKILL_ADD_ON_MAC_MESSAGE, BOT_SKILL_PROPOSAL_REMOTE_DECISIONS, parse_bot_template_create_request,
    parse_bot_template_list,
};
use aiden_remote_proto::bot::{
    BOT_ACTIVITY_APP_MAX_CHARS, BOT_MEMORY_TEXT_MAX_CHARS, BOT_MESSAGE_MAX_CHARS, BOT_PRESETS_MAX, BOT_QUEUED_MAX,
    BOT_SESSION_MAX_ENTRIES, BOT_SESSION_MAX_TEXT_CHARS, BOT_SHARED_IMAGE_MAX_BYTES, BOT_SHARED_IMAGE_NAME_MAX_CHARS,
    BOT_TEMPLATE_STALE_MESSAGE, parse_bot_connection_request, parse_bot_connection_request_receipt,
    parse_bot_preset_create_request, parse_bot_preset_create_result, parse_bot_preset_list, parse_bot_routine,
    parse_bot_routine_create_request, parse_bot_routine_list, parse_bot_routine_update_request, parse_empty_request,
};
use aiden_shared::bots::connections::connection_suggestion_for;
use aiden_shared::bots::handoffs::bot_handoff_result_line;
use aiden_shared::bots::messages::bot_message_row_label;
use aiden_shared::js::trim;

use super::handoffs::{BotHandoffAudience, legacy_handoff_notice, state_view_for_audience, to_remote_bot_handoff};
use super::issues::{StoredBotIssue, to_remote_bot_issues};
use super::ux::{bot_approval_card_for_audience, bot_template_fields, project_bot_ux_entry};
use super::{BotImageContent, BotNotificationAudience, BotSessionAudience, RemoteBotSessionHost};
use crate::sse::SseCursor;

// __SESSION_PART2__

// ---------------------------------------------------------------------------
// Wire and JS helpers
// ---------------------------------------------------------------------------

type SjValue = serde_json::Value;

/// `AIDEN_REMOTE_BOT_SESSION_MAX_ENTRIES`.
pub const SESSION_MAX_ENTRIES: usize = BOT_SESSION_MAX_ENTRIES;
/// `AIDEN_REMOTE_BOT_SESSION_MAX_TEXT_CHARS`.
pub const SESSION_MAX_TEXT_CHARS: usize = BOT_SESSION_MAX_TEXT_CHARS;
/// `AIDEN_REMOTE_BOT_SESSION_PAGE_DEFAULT_LIMIT`.
pub const SESSION_PAGE_DEFAULT_LIMIT: u32 = 50;
/// `MAX_SSE_FRAME_BYTES` as a usize.
pub const MAX_SSE_FRAME_BYTES: usize = aiden_remote_proto::limits::MAX_SSE_FRAME_BYTES;
/// `MAX_SESSION_JSON_BYTES`.
const MAX_SESSION_JSON_BYTES: usize = 768 * 1024;
/// `SNAPSHOT_BUDGET_BYTES`.
const SNAPSHOT_BUDGET_BYTES: usize = MAX_SSE_FRAME_BYTES - 64 * 1024;
/// `MAX_QUEUED_JSON_BYTES`.
const MAX_QUEUED_JSON_BYTES: usize = 256 * 1024;
/// `MAX_PENDING_FRAMES`.
const MAX_PENDING_FRAMES: usize = 256;
/// `PROJECTOR_IDLE_MS`.
const PROJECTOR_IDLE_MS: u64 = 60_000;
/// `CLASSIFY_RETRY_MS`.
const CLASSIFY_RETRY_MS: u64 = 1_000;

/// `AIDEN_REMOTE_PROTOCOL_VERSION`.
const PROTOCOL_VERSION: f64 = 1.0;

fn is_wire_submission_id(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

/// `aiden_json::Value` from a `serde_json::Value`.
fn aj(value: &SjValue) -> Value {
    Value::from(value.clone())
}

/// `serde_json::Value` from an `aiden_json::Value`.
fn sj(value: &Value) -> SjValue {
    serde_json::to_value(value).unwrap_or(SjValue::Null)
}

fn service_error(code: ErrorCode, message: impl Into<String>, status: u16) -> HostError {
    HostError::Service(ServiceError::new(code, message, status))
}

fn not_found_endpoint() -> HostError {
    service_error(ErrorCode::NotFound, "This endpoint is unavailable.", 404)
}

fn invalid_request(message: impl Into<String>) -> HostError {
    service_error(ErrorCode::InvalidRequest, message, 400)
}

fn parse_or_invalid<T>(result: Result<T, aiden_remote_proto::ProtoError>, message: &str) -> HostResult<T> {
    result.map_err(|_| invalid_request(message))
}

/// `wireText(text, maximum)`: lone surrogates (already lossy-converted by `JsString`) and a
/// code-point cut that never splits a pair.
pub fn wire_text(text: &str, maximum: usize) -> String {
    let points: Vec<char> = text.chars().collect();
    if points.len() > maximum { points.into_iter().take(maximum).collect() } else { text.to_owned() }
}

fn bounded_text(text: &str) -> String {
    wire_text(text, SESSION_MAX_TEXT_CHARS)
}

/// `isoOf(timestamp)`.
fn iso_of(timestamp: Option<i64>) -> Option<String> {
    timestamp.filter(|t| *t > 0).and_then(iso_js_millis)
}

/// `new Date(ms).toISOString()`, including fractional millis truncation like JS Date.
fn iso_js_millis(ms: i64) -> Option<String> {
    let days = ms.div_euclid(86_400_000);
    let rem = ms.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    let (hour, minute, second) = (rem / 3_600_000, (rem / 60_000) % 60, (rem / 1000) % 60);
    let millis = rem % 1000;
    if !(0..=9999).contains(&year) {
        return None;
    }
    Some(format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z"))
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn wire_entry_id(id: &str) -> String {
    format!("entry_{id}")
}

fn is_wire_entry_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

/// `handoffResultEntryId`: a call id the wire grammar refuses gets a stable digest.
fn handoff_result_entry_id(row_id: &str) -> String {
    use sha2::Digest as _;
    let id = wire_entry_id(row_id);
    if is_wire_entry_id(&id) {
        return id;
    }
    let digest = sha2::Sha256::digest(row_id.as_bytes());
    let hex: String = digest.iter().take(16).map(|b| format!("{b:02x}")).collect();
    format!("entry_handoff_{hex}")
}

/// `photoCaption`.
fn photo_caption(image_count: Option<u32>) -> String {
    match image_count {
        None | Some(0) => String::new(),
        Some(1) => "Sent a photo".to_owned(),
        Some(n) => format!("Sent {n} photos"),
    }
}

/// `redactRemoteText`.
pub fn redact_remote_text(text: &str, maximum: usize) -> String {
    let redacted = redact_paths_and_keys(text);
    wire_text(trim(&redacted), maximum).trim().to_owned()
}

/// `redactRemoteError`.
pub fn redact_remote_error(message: &str) -> String {
    let redacted = redact_remote_text(message, 500);
    if redacted.is_empty() { "This routine failed.".to_owned() } else { redacted }
}

fn redact_paths_and_keys(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        // Unix-like paths with a known root prefix: (file://)? (~ | /(Users|home|private|var|tmp|Volumes|Library|opt))
        let rest: String = chars[i..].iter().collect();
        let lower = rest.to_ascii_lowercase();
        let mut path_len = 0usize;
        if lower.starts_with("file://") {
            let after = &lower[7..];
            if starts_root(after) {
                path_len = 7 + root_run_len(&lower[7..]);
            }
        } else if starts_root(&lower) && (i == 0 || !is_word_char(chars[i - 1])) {
            path_len = root_run_len(&lower);
        }
        if path_len > 0 {
            out.push_str("[path]");
            i += path_len;
            continue;
        }
        // Windows drive path: \b[A-Za-z]:\\[^\s'"`)\]]+
        if chars[i].is_ascii_alphabetic()
            && chars.get(i + 1) == Some(&':')
            && chars.get(i + 2) == Some(&'\\')
            && (i == 0 || !is_word_char(chars[i - 1]))
        {
            let mut end = i + 3;
            while end < chars.len() && !is_path_stop(chars[end]) {
                end += 1;
            }
            out.push_str("[path]");
            i = end;
            continue;
        }
        // Key-shaped tokens: (sk|pk|rk|xox[abpr]|gh[pousr]|AIza)[-_A-Za-z0-9]{12,}
        if i == 0 || !is_word_char(chars[i - 1]) {
            let candidates =
                ["sk", "pk", "rk", "xoxa", "xoxb", "xoxp", "xoxr", "ghp", "gho", "ghu", "ghs", "ghr", "AIza"];
            let mut matched = None;
            for prefix in candidates {
                if rest.starts_with(prefix) {
                    let mut end = i + prefix.len();
                    while end < chars.len()
                        && (chars[end].is_ascii_alphanumeric() || chars[end] == '-' || chars[end] == '_')
                    {
                        end += 1;
                    }
                    if end - (i + prefix.len()) >= 12 {
                        matched = Some(end);
                        break;
                    }
                }
            }
            if let Some(end) = matched {
                out.push_str("[redacted]");
                i = end;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn is_path_stop(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\'' | '"' | '`' | ')' | ']')
}

fn starts_root(text: &str) -> bool {
    if text.starts_with('~') && (text.len() == 1 || text.starts_with("~/")) {
        return true;
    }
    let roots = ["users", "home", "private", "var", "tmp", "volumes", "library", "opt"];
    text.strip_prefix('/')
        .map(|tail| roots.iter().any(|root| tail == *root || tail.starts_with(&format!("{root}/"))))
        .unwrap_or(false)
}

fn root_run_len(text: &str) -> usize {
    let chars: Vec<char> = text.chars().collect();
    let mut end = 0usize;
    while end < chars.len() && !is_path_stop(chars[end]) {
        end += 1;
    }
    end
}

/// `projectBotSessionActivity`.
pub fn project_bot_session_activity(phase: &str, app: Option<&str>, started_at: f64) -> HostResult<Value> {
    let app_text = if phase == "app" {
        app.map(|a| wire_text(a, BOT_ACTIVITY_APP_MAX_CHARS)).map(|s| trim(&s).to_owned()).unwrap_or_default()
    } else {
        String::new()
    };
    let started = if started_at.is_finite() { started_at.floor().clamp(0.0, 9_007_199_254_740_991.0) } else { 0.0 };
    let mut obj = Object::new();
    obj.insert("phase", phase.into());
    if !app_text.is_empty() {
        obj.insert("app", app_text.into());
    }
    obj.insert("startedAt", Value::from(started));
    Ok(Value::Object(obj))
}

/// `tailWithinJsonBytes`.
pub fn tail_within_json_bytes(text: &str, budget_bytes: usize) -> String {
    if json_content_bytes(text) <= budget_bytes {
        return text.to_owned();
    }
    let points: Vec<char> = text.chars().collect();
    let mut bytes = 0usize;
    let mut start = points.len();
    while start > 0 {
        let size = json_content_bytes(&points[start - 1].to_string());
        if bytes + size > budget_bytes {
            break;
        }
        bytes += size;
        start -= 1;
    }
    points[start..].iter().collect()
}

fn json_content_bytes(text: &str) -> usize {
    aiden_json::to_string(&Value::from(text)).len().saturating_sub(2)
}

fn member_bytes(key: &str, value: &Value) -> usize {
    let mut obj = Object::new();
    obj.insert(key, value.clone());
    aiden_json::to_string(&Value::Object(obj)).len().saturating_sub(2)
}

/// `oldestThatFit`.
fn oldest_that_fit(items: Vec<Value>, budget_bytes: usize) -> Vec<Value> {
    let mut kept = Vec::new();
    let mut bytes = 2usize;
    for item in items {
        let size = aiden_json::to_string(&item).len() + usize::from(!kept.is_empty());
        if bytes + size > budget_bytes {
            break;
        }
        kept.push(item);
        bytes += size;
    }
    kept
}

/// `windowed`.
fn windowed(entries: Vec<Value>, budget_bytes: usize, max_entries: u32) -> (Vec<Value>, bool) {
    let limit = MAX_SESSION_JSON_BYTES.min(budget_bytes);
    let cap = max_entries.min(SESSION_MAX_ENTRIES as u32) as usize;
    let start = entries.len().saturating_sub(cap);
    let mut start = start;
    let mut window = entries[start..].to_vec();
    while !window.is_empty() && aiden_json::to_string(&Value::Array(window.clone())).len() > limit {
        start = entries.len().min(start + (window.len() / 4).max(1));
        window = entries[start..].to_vec();
    }
    (window, start > 0)
}

/// The `Audience` struct of the TS projector.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Audience {
    pub cards: bool,
    pub activity: bool,
    pub handoffs: bool,
    pub notes: bool,
    pub on_mac: bool,
    pub images: bool,
    pub issues: bool,
    pub peers: bool,
    pub access_requests: bool,
    pub plans: bool,
    pub allowed: bool,
    pub approval_cards: bool,
    pub approval_plain_words: bool,
    pub settings_changes: bool,
    pub suggestions: bool,
    pub memory_text: bool,
}

impl Audience {
    fn key(&self) -> String {
        format!(
            "{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}",
            self.cards,
            self.activity,
            self.handoffs,
            self.notes,
            self.on_mac,
            self.images,
            self.issues,
            self.peers,
            self.access_requests,
            self.plans,
            self.allowed,
            self.peers,
            self.approval_cards,
            self.approval_plain_words,
            self.settings_changes,
            self.suggestions
        ) + if self.memory_text { ":1" } else { ":0" }
    }
}

/// The opt-ins a route was called with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AudienceOptions {
    pub cards: bool,
    pub activity: bool,
    pub handoffs: bool,
    pub handoff_notes: bool,
    pub handoff_on_mac: bool,
    pub images: bool,
    pub issues: bool,
    pub peers: bool,
    pub access_requests: bool,
    pub plans: bool,
    pub allowed: bool,
    pub approval_cards: bool,
    pub approval_plain_words: bool,
    pub settings_changes: bool,
    pub suggestions: bool,
    pub memory_text: bool,
}

impl From<BotSessionAudience> for AudienceOptions {
    fn from(a: BotSessionAudience) -> Self {
        Self {
            cards: a.cards,
            activity: a.activity,
            handoffs: a.handoffs,
            handoff_notes: a.handoff_notes,
            handoff_on_mac: a.handoff_on_mac,
            images: a.images,
            issues: a.issues,
            peers: a.peers,
            access_requests: a.access_requests,
            plans: a.plans,
            allowed: a.allowed,
            approval_cards: a.approval_cards,
            approval_plain_words: a.approval_plain_words,
            settings_changes: a.settings_changes,
            suggestions: a.suggestions,
            memory_text: a.memory_text,
        }
    }
}

// ---------------------------------------------------------------------------
// Domain state, errors and runtime ports
// ---------------------------------------------------------------------------

/// `BotSessionState` (the runtime's durable view). `unavailable` exists on the wire too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotSessionState {
    Idle,
    Running { submission_id: String },
    Interrupted { submission_id: String, blocked: Option<String> },
    NeedsModel,
    ModelError { message: String },
    Unavailable { reason: Option<String> },
    Paused { since: i64, by: String, interrupted: Option<String> },
}

impl BotSessionState {
    /// `state.kind`.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Running { .. } => "running",
            Self::Interrupted { .. } => "interrupted",
            Self::NeedsModel => "needs_model",
            Self::ModelError { .. } => "model_error",
            Self::Unavailable { .. } => "unavailable",
            Self::Paused { .. } => "paused",
        }
    }
}

/// `BotSessionError` thrown by the runtime port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotSessionError {
    pub reason: String,
    pub message: String,
}

impl BotSessionError {
    pub fn new(reason: impl Into<String>) -> Self {
        let reason = reason.into();
        Self { message: default_session_error_message(&reason), reason }
    }

    pub fn with_message(reason: impl Into<String>, message: impl Into<String>) -> Self {
        Self { reason: reason.into(), message: message.into() }
    }
}

fn default_session_error_message(reason: &str) -> String {
    match reason {
        "spending_unconfirmed" => "The prior provider request may have incurred charges, but its cost is unknown. Confirm that you accept this uncertainty before resuming; a new attempt may incur charges again.".to_owned(),
        "bot_busy" => "This Bot is busy.".to_owned(),
        "needs_model" => "This Bot needs an AI model.".to_owned(),
        "model_error" => "This Bot's AI model is not available right now.".to_owned(),
        "unavailable" => "Bots are open in another Aiden window.".to_owned(),
        "access_changed" => "This Bot's access changed. Review it in Settings.".to_owned(),
        "bot_missing" | "bot_deleted" => "This Bot no longer exists.".to_owned(),
        "bot_paused" => "I got interrupted while working on this.".to_owned(),
        "paused_by_person" => "This Bot is paused. Resume it to continue.".to_owned(),
        "spending_limit" => "This Bot reached its spending limit for this month. Allow more to keep going.".to_owned(),
        _ => reason.to_owned(),
    }
}

/// Runtime state from the real `BotSessionService` enum.
pub fn state_from_runtime(state: &RuntimeBotSessionState) -> BotSessionState {
    match state {
        RuntimeBotSessionState::Idle => BotSessionState::Idle,
        RuntimeBotSessionState::NeedsModel => BotSessionState::NeedsModel,
        RuntimeBotSessionState::ModelError { message } => BotSessionState::ModelError { message: message.clone() },
        RuntimeBotSessionState::Running { submission_id } => {
            BotSessionState::Running { submission_id: submission_id.clone() }
        }
        RuntimeBotSessionState::Interrupted { submission_id } => {
            BotSessionState::Interrupted { submission_id: submission_id.clone(), blocked: None }
        }
        RuntimeBotSessionState::Paused { since, by, interrupted } => {
            BotSessionState::Paused { since: *since, by: by.clone(), interrupted: interrupted.clone() }
        }
    }
}

/// One image attached to a send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeImage {
    pub mime_type: String,
    pub data: String,
}

/// `runtime.send` input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeSendInput {
    pub text: String,
    pub request_id: String,
    pub when_busy: Option<String>,
    pub attachments: Vec<RuntimeImage>,
}

/// `runtime.send` result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeSendResult {
    pub submission_id: String,
    pub deduped: bool,
}

/// `runtime.resume` options.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuntimeResumeOptions {
    pub acknowledge_unknown_cost: bool,
    pub expected_submission_id: Option<String>,
    pub expected_cost_receipt_id: Option<String>,
}

/// The conversation frame a projector reads.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ConversationView {
    pub entries: Vec<SjValue>,
    pub docs: HashMap<String, SjValue>,
}

/// A conversation watch (`conversation.watch()`).
pub trait RuntimeConversationWatch: Send + Sync {
    /// Latest frame.
    fn value(&self) -> ConversationView;
    /// Install the frame listener once.
    fn start(&self, listener: Arc<dyn Fn(ConversationView) -> BoxFut<'static, ()> + Send + Sync>);
    /// Stop the watch.
    fn stop(&self) -> BoxFut<'static, ()>;
    /// Resolves when the watch ended (harness closed / Bot deleted).
    fn closed(&self) -> BoxFut<'static, ()>;
}

/// `runtime.conversation()`.
pub trait RuntimeConversation: Send + Sync {
    /// Open a watch on this conversation.
    fn watch(&self) -> BoxFut<'static, Result<Arc<dyn RuntimeConversationWatch>, String>>;
}

/// `AidenRemoteBotSessionRuntime`: the session operations the service drives.
pub trait AidenRemoteBotSessionRuntime: Send + Sync {
    fn send(
        &self,
        bot_id: String,
        input: RuntimeSendInput,
    ) -> BoxFut<'static, Result<RuntimeSendResult, BotSessionError>>;
    fn resume(
        &self,
        bot_id: String,
        request_id: String,
        options: RuntimeResumeOptions,
    ) -> BoxFut<'static, Result<BotSessionState, BotSessionError>>;
    fn dismiss(&self, bot_id: String, request_id: String) -> BoxFut<'static, Result<BotSessionState, BotSessionError>>;
    fn stop(&self, bot_id: String) -> BoxFut<'static, Result<BotSessionState, BotSessionError>>;
    fn pause(&self, bot_id: String, by: String) -> BoxFut<'static, Result<BotSessionState, BotSessionError>>;
    fn unpause(&self, bot_id: String) -> BoxFut<'static, Result<BotSessionState, BotSessionError>>;
    fn state(&self, bot_id: String) -> BoxFut<'static, Result<BotSessionState, BotSessionError>>;
    fn conversation(&self, bot_id: String) -> BoxFut<'static, Result<Arc<dyn RuntimeConversation>, BotSessionError>>;
    fn quiet_inputs(
        &self,
        bot_id: String,
        submission_ids: Vec<String>,
    ) -> BoxFut<'static, Result<HashMap<String, bool>, BotSessionError>>;
    fn placed_submissions(&self, bot_id: String) -> BoxFut<'static, Result<HashMap<String, String>, BotSessionError>>;
    fn withdraw(
        &self,
        bot_id: String,
        submission_id: String,
        person_only: bool,
    ) -> BoxFut<'static, Result<String, BotSessionError>>;
}

/// `runtime(): Promise<AidenRemoteBotSessionRuntime>`.
pub type RuntimeFn = Arc<dyn Fn() -> BoxFut<'static, HostResult<Arc<dyn AidenRemoteBotSessionRuntime>>> + Send + Sync>;

/// How one idempotent Bot session action failed (`ActionError` + the Bot mutation error mapping).
pub enum BotsActionError {
    /// An ordinary failure: recorded as a rejection.
    Failed(super::service::BotServiceError),
    /// The action refused before it changed anything; the ledger forgets the key.
    NotExecuted(HostError),
    /// The action reconciles its own durable receipt on retry.
    ReplaySafeRetry(HostError),
    /// A durable operation contract failure.
    Contract(ContractCode),
}

/// `bots`: the live Bot lookup and shared idempotency ledger.
pub trait BotSessionBots: Send + Sync {
    fn supports_chat_activity(&self) -> bool {
        false
    }
    fn bot(&self, bot_id: String) -> BoxFut<'static, HostResult<BotDefinition>>;
    fn summary_of(&self, bot_id: String) -> BoxFut<'static, HostResult<Value>>;
    fn execute_idempotent(
        &self,
        scope: OperationScope,
        input: Value,
        action: BoxFut<'static, Result<Value, BotsActionError>>,
    ) -> BoxFut<'static, HostResult<Value>>;
}

/// The production Bot registry bridge: the real [`AidenRemoteBotService`] plus the shared
/// durable operation owner the Bot routes and the session service both record into.
pub struct SessionBotRegistry {
    service: Arc<AidenRemoteBotService>,
    durable: DurableOwner,
    supports_chat_activity: bool,
}

impl SessionBotRegistry {
    /// Build over the real Bot registry and the shared ledger.
    pub fn new(
        service: Arc<AidenRemoteBotService>,
        ledger: IdempotencyLedger,
        persist: Option<PersistLedger>,
        supports_chat_activity: bool,
    ) -> Self {
        Self {
            service,
            durable: DurableOwner::new(
                ledger,
                persist,
                "Aiden could not durably prepare this Bot request.",
                "The Bot change may have completed, but Aiden could not record its outcome.",
            ),
            supports_chat_activity,
        }
    }
}

fn map_ledger_error(error: LedgerError) -> HostError {
    match error {
        LedgerError::Action(error) => error,
        LedgerError::Contract(contract) | LedgerError::Replayed(contract) => {
            let code = contract.error_code();
            let full = code == ErrorCode::IdempotencyCapacity;
            let status = if full {
                429
            } else if code == ErrorCode::InternalError {
                500
            } else {
                409
            };
            let error = ServiceError::new(code, "This Bot request cannot be safely repeated.", status);
            if full { error.retryable().into() } else { error.into() }
        }
    }
}

impl BotSessionBots for SessionBotRegistry {
    fn supports_chat_activity(&self) -> bool {
        self.supports_chat_activity
    }
    fn bot(&self, bot_id: String) -> BoxFut<'static, HostResult<BotDefinition>> {
        let service = Arc::clone(&self.service);
        Box::pin(async move { service.bot(&bot_id).await })
    }
    fn summary_of(&self, bot_id: String) -> BoxFut<'static, HostResult<Value>> {
        let service = Arc::clone(&self.service);
        Box::pin(async move { service.summary_of(&bot_id).await })
    }
    fn execute_idempotent(
        &self,
        scope: OperationScope,
        input: Value,
        action: BoxFut<'static, Result<Value, BotsActionError>>,
    ) -> BoxFut<'static, HostResult<Value>> {
        let durable = self.durable.clone();
        Box::pin(async move {
            if !(16..=128).contains(&scope.key.len()) || !scope.key.bytes().all(|byte| (0x21..=0x7e).contains(&byte)) {
                return Err(service_error(ErrorCode::InvalidRequest, "Idempotency-Key is invalid.", 400));
            }
            execute_durable(&durable, &scope, &input, async {
                match action.await {
                    Ok(value) => Ok(value),
                    Err(BotsActionError::Failed(error)) => {
                        Err(ActionError::Failed(super::service::map_bot_mutation_error(error)))
                    }
                    Err(BotsActionError::NotExecuted(error)) => Err(ActionError::NotExecuted(error)),
                    Err(BotsActionError::ReplaySafeRetry(error)) => Err(ActionError::ReplaySafeRetry(error)),
                    Err(BotsActionError::Contract(code)) => Err(ActionError::Contract(code)),
                }
            })
            .await
            .map_err(map_ledger_error)
        })
    }
}

/// A subscription handle (`() => void`).
pub struct Subscription(Option<Box<dyn FnOnce() + Send>>);

impl Subscription {
    pub fn new(f: impl FnOnce() + Send + 'static) -> Self {
        Self(Some(Box::new(f)))
    }
    pub fn noop() -> Self {
        Self(None)
    }
    pub fn call(mut self) {
        if let Some(f) = self.0.take() {
            f();
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            f();
        }
    }
}

/// `questions`: the Bot's waiting A–E questions.
pub trait QuestionsPort: Send + Sync {
    fn pending(&self, bot_id: Option<&str>) -> Vec<aiden_bot_runtime::bot_questions::BotQuestionPrompt>;
    fn answer(&self, bot_id: &str, wait_id: &str, value: &Value) -> String;
    fn on_change(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Subscription;
}

impl QuestionsPort for BotQuestions {
    fn pending(&self, bot_id: Option<&str>) -> Vec<aiden_bot_runtime::bot_questions::BotQuestionPrompt> {
        BotQuestions::pending(self, bot_id)
    }
    fn answer(&self, bot_id: &str, wait_id: &str, value: &Value) -> String {
        match BotQuestions::answer(self, bot_id, wait_id, value) {
            aiden_bot_runtime::bot_questions::BotQuestionAnswerOutcome::Answered => "answered".to_owned(),
            aiden_bot_runtime::bot_questions::BotQuestionAnswerOutcome::NotWaiting => "not_waiting".to_owned(),
            aiden_bot_runtime::bot_questions::BotQuestionAnswerOutcome::Invalid => "invalid".to_owned(),
        }
    }
    fn on_change(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Subscription {
        let unsubscribe = BotQuestions::on_change(self, move |bot_id| listener(bot_id));
        Subscription::new(move || unsubscribe.call())
    }
}

/// `approvals`: the Bot's waiting tool approvals.
pub trait ApprovalsPort: Send + Sync {
    fn pending(&self, bot_id: Option<&str>) -> Vec<BotApprovalPrompt>;
    fn decide(&self, wait_id: &str, decision: &str, always: bool) -> bool;
    fn on_change(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Subscription;
}

impl ApprovalsPort for BotApprovals {
    fn pending(&self, bot_id: Option<&str>) -> Vec<BotApprovalPrompt> {
        BotApprovals::pending(self, bot_id)
    }
    fn decide(&self, wait_id: &str, decision: &str, always: bool) -> bool {
        BotApprovals::decide(self, wait_id, decision, always.then_some("always"), None)
    }
    fn on_change(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Subscription {
        let unsubscribe = BotApprovals::on_change(self, move |bot_id| listener(bot_id));
        Subscription::new(move || unsubscribe.call())
    }
}

/// `handoffs`: the Bot's waiting hand-off cards.
pub trait HandoffsPort: Send + Sync {
    fn pending(&self, bot_id: Option<&str>) -> Vec<BotPendingHandoff>;
    fn get(&self, bot_id: &str, wait_id: &str) -> Option<BotPendingHandoff>;
    fn answer(&self, bot_id: &str, wait_id: &str, value: &Value) -> String;
    fn on_change(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Subscription;
}

impl HandoffsPort for BotHandoffs {
    fn pending(&self, bot_id: Option<&str>) -> Vec<BotPendingHandoff> {
        BotHandoffs::pending(self, bot_id)
    }
    fn get(&self, bot_id: &str, wait_id: &str) -> Option<BotPendingHandoff> {
        BotHandoffs::get(self, bot_id, wait_id)
    }
    fn answer(&self, bot_id: &str, wait_id: &str, value: &Value) -> String {
        aiden_bot_runtime::bot_handoffs::answer_outcome_str(BotHandoffs::answer(self, bot_id, wait_id, &sj(value)))
            .to_owned()
    }
    fn on_change(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Subscription {
        let unsubscribe = BotHandoffs::on_change(self, move |bot_id| listener(bot_id));
        Subscription::new(move || unsubscribe.call())
    }
}

/// `accessRequests`: pending access prompts.
pub trait AccessRequestsPort: Send + Sync {
    fn pending(&self, bot_id: Option<&str>) -> Vec<BotPendingAccessRequest>;
    fn get(&self, bot_id: &str, wait_id: &str) -> Option<BotPendingAccessRequest>;
    fn on_change(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Subscription;
}

impl AccessRequestsPort for BotAccessRequests {
    fn pending(&self, bot_id: Option<&str>) -> Vec<BotPendingAccessRequest> {
        BotAccessRequests::pending(self, bot_id)
    }
    fn get(&self, bot_id: &str, wait_id: &str) -> Option<BotPendingAccessRequest> {
        BotAccessRequests::get(self, bot_id, wait_id)
    }
    fn on_change(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Subscription {
        let unsubscribe = BotAccessRequests::on_change(self, move |bot_id| listener(bot_id));
        Subscription::new(move || unsubscribe.call())
    }
}

/// `answerAccessRequest(botId, waitId, choice)` receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessAnswerReceipt {
    pub answered: bool,
    pub saved_for_future: bool,
}

pub type AnswerAccessRequestFn = Arc<
    dyn Fn(String, String, String) -> BoxFut<'static, Result<AccessAnswerReceipt, AccessAnswerFailure>> + Send + Sync,
>;
pub type OpenHandoffOnMacFn = Arc<dyn Fn(String, String) -> BoxFut<'static, HostResult<String>> + Send + Sync>;
pub type StateChangesFn = Arc<dyn Fn(Arc<dyn Fn(&str) + Send + Sync>) -> Subscription + Send + Sync>;
pub type ConnectCardStatusFn =
    Arc<dyn Fn(String, String, String, String) -> BoxFut<'static, HostResult<String>> + Send + Sync>;
pub type ConnectionRequestedFn = Arc<dyn Fn(String, String, String) -> BoxFut<'static, HostResult<()>> + Send + Sync>;
pub type NotifyBotsChangedFn = Arc<dyn Fn(Option<&str>) + Send + Sync>;
pub type OnReportFn = Arc<dyn Fn(&str, HostError) + Send + Sync>;
pub type NowFn = Arc<dyn Fn() -> i64 + Send + Sync>;

/// `settingsChanges.respond` result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsChangeRespond {
    Ok { status: String, message: Option<String> },
    Refused { message: String },
}

/// `settingsChanges`: the desktop's settings-from-chat service.
pub trait SettingsChangesPort: Send + Sync {
    fn respond(
        &self,
        bot_id: String,
        change_id: String,
        decision: String,
    ) -> BoxFut<'static, HostResult<SettingsChangeRespond>>;
}

/// Skill answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillProposalRespond {
    Ok(String),
    Code(String),
}

/// Lesson answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LessonRespond {
    Ok(String),
    Code(String),
}

/// Learning undo answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UndoLearningRespond {
    Ok,
    Code(String),
}

/// `suggestions`: the desktop's skill, lesson and learning services.
pub trait SuggestionsPort: Send + Sync {
    fn respond_skill(
        &self,
        bot_id: String,
        proposal_id: String,
        decision: String,
    ) -> BoxFut<'static, HostResult<SkillProposalRespond>>;
    fn respond_lesson(
        &self,
        bot_id: String,
        lesson_id: String,
        decision: String,
    ) -> BoxFut<'static, HostResult<LessonRespond>>;
    fn remove_lesson(&self, bot_id: String, lesson_id: String) -> BoxFut<'static, HostResult<bool>>;
    fn undo_learning(&self, bot_id: String, change_id: String) -> BoxFut<'static, HostResult<UndoLearningRespond>>;
}

/// `plans`: the Bot plan core (`BotPlans`).
pub trait PlansPort: Send + Sync {
    fn current(&self, bot_id: String, plan_id: Option<String>) -> BoxFut<'static, HostResult<Option<BotPlanView>>>;
    fn respond(&self, bot_id: String, plan_id: String, decision: String) -> BoxFut<'static, HostResult<String>>;
    fn on_change(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Subscription;
}

/// `issues`: the Bot issue service.
pub trait IssuesPort: Send + Sync {
    fn list(&self, bot_id: String) -> BoxFut<'static, HostResult<Vec<StoredBotIssue>>>;
    fn act(&self, bot_id: String, issue_id: String, action: Value) -> BoxFut<'static, HostResult<String>>;
    fn on_change(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Subscription;
}

/// One memory entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryEntry {
    pub id: String,
    pub text: String,
}

/// One memory store view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryStoreView {
    pub entries: Vec<MemoryEntry>,
    pub used_chars: usize,
    pub limit_chars: usize,
    pub over_budget: bool,
}

/// `BotMemoryView`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryView {
    pub bot_id: String,
    pub revision: String,
    pub readable: bool,
    pub memory: MemoryStoreView,
    pub user: MemoryStoreView,
    pub updated_at: Option<i64>,
}

impl From<&aiden_bots::memory::types::BotMemoryView> for MemoryView {
    fn from(view: &aiden_bots::memory::types::BotMemoryView) -> Self {
        let store = |s: &aiden_bots::memory::types::BotMemoryStoreView| MemoryStoreView {
            entries: s.entries.iter().map(|e| MemoryEntry { id: e.id.clone(), text: e.text.clone() }).collect(),
            used_chars: s.used_chars,
            limit_chars: s.limit_chars,
            over_budget: s.over_budget,
        };
        Self {
            bot_id: view.bot_id.clone(),
            revision: view.revision.clone(),
            readable: view.readable,
            memory: store(&view.memory),
            user: store(&view.user),
            updated_at: view.updated_at,
        }
    }
}

/// A memory edit operation (`BotMemoryEdit`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryEdit {
    Replace { target: String, entry_id: String, text: String },
    Remove { target: String, entry_id: String },
    Clear,
}

/// `BotMemoryEditResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryEditResult {
    pub ok: bool,
    pub code: Option<String>,
    pub message: Option<String>,
    pub view: MemoryView,
}

/// `memory`: the same service the desktop Memory page uses.
pub trait MemoryPort: Send + Sync {
    fn view(&self, bot_id: String) -> BoxFut<'static, HostResult<MemoryView>>;
    fn edit(&self, bot_id: String, edit: MemoryEdit) -> BoxFut<'static, HostResult<MemoryEditResult>>;
}

/// A Bot routine row.
#[derive(Debug, Clone, PartialEq)]
pub struct RoutineData {
    pub id: String,
    pub bot_id: String,
    pub name: String,
    pub prompt: String,
    pub schedule: SjValue,
    pub timezone: String,
    pub label: String,
    pub enabled: bool,
    pub next_run_at: Option<i64>,
    pub last_run_at: Option<i64>,
    pub last_result: Option<String>,
    pub last_error: Option<String>,
    pub updated_at: i64,
}

/// Routine create/update input.
#[derive(Debug, Clone, Default)]
pub struct RoutinePatch {
    pub bot_id: String,
    pub id: Option<String>,
    pub name: Option<String>,
    pub prompt: Option<String>,
    pub schedule: Option<SjValue>,
    pub timezone: Option<String>,
    pub enabled: Option<bool>,
    pub expected_updated_at: Option<i64>,
}

/// `routines`: the Bot routines service.
pub trait RoutinesPort: Send + Sync {
    fn list(&self, bot_id: String) -> BoxFut<'static, HostResult<Vec<RoutineData>>>;
    fn create(&self, input: RoutinePatch) -> BoxFut<'static, HostResult<RoutineData>>;
    fn update(&self, input: RoutinePatch) -> BoxFut<'static, HostResult<RoutineData>>;
    fn delete(&self, input: RoutinePatch) -> BoxFut<'static, HostResult<()>>;
}

/// A starter preset.
#[derive(Debug, Clone)]
pub struct PresetData {
    pub id: String,
    pub version: u64,
    pub name: String,
    pub subtitle: String,
    pub avatar_shape: String,
    pub avatar_color: String,
    pub instructions: String,
    pub sample: Vec<String>,
    pub suggested_connections: Vec<String>,
    pub suggested_routine: Option<(String, aiden_schedule::types::BotRoutineSchedule)>,
}

/// `builtin_presets()`: the real `BOT_PRESETS` static list.
pub fn builtin_presets() -> Vec<PresetData> {
    aiden_bot_runtime::bot_starter::BOT_PRESETS
        .iter()
        .map(|preset| PresetData {
            id: preset.id.to_owned(),
            version: u64::from(preset.version),
            name: preset.name.to_owned(),
            subtitle: preset.subtitle.to_owned(),
            avatar_shape: preset.avatar.shape.as_str().to_owned(),
            avatar_color: preset.avatar.color.as_str().to_owned(),
            instructions: preset.instructions.to_owned(),
            sample: preset.sample.iter().map(|s| (*s).to_owned()).collect(),
            suggested_connections: preset.suggested_connections.iter().map(|s| (*s).to_owned()).collect(),
            suggested_routine: preset.suggested_routine.map(|r| {
                let routine = r.routine();
                (routine.name, routine.schedule)
            }),
        })
        .collect()
}

/// The result of `presets.create`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresetCreateOutcome {
    pub bot_id: String,
    pub created: bool,
}

/// `presets`: the starter Bot service.
pub trait PresetsPort: Send + Sync {
    fn list(&self) -> Vec<PresetData>;
    fn create(
        &self,
        preset_id: String,
        audience_id: String,
        version: Option<u64>,
    ) -> BoxFut<'static, HostResult<PresetCreateOutcome>>;
    fn preset_bots(&self) -> Option<BoxFut<'static, HostResult<HashMap<String, String>>>> {
        None
    }
    fn introduce(&self, _bot_id: String) {}
}

/// `proposals.respond` input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposalRespondInput {
    pub bot_id: String,
    pub proposal_id: String,
    pub decision: String,
}

/// `proposals.respond` result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposalRespondResult {
    pub status: String,
    pub routine_id: Option<String>,
}

/// Proposal respond error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposalsError {
    pub code: Option<String>,
    pub message: String,
}

impl ProposalsError {
    pub fn message(message: impl Into<String>) -> Self {
        Self { code: None, message: message.into() }
    }
    pub fn code(code: &str, message: impl Into<String>) -> Self {
        Self { code: Some(code.to_owned()), message: message.into() }
    }
}

/// `proposals`: routine proposal answers.
pub trait ProposalsPort: Send + Sync {
    fn respond(&self, input: ProposalRespondInput) -> BoxFut<'static, Result<ProposalRespondResult, ProposalsError>>;
}

/// What `routineNotifications.list` may include.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NotificationOptions {
    pub issues: bool,
    pub peers: bool,
    pub messaging: bool,
    pub access_requests: bool,
}

/// `routineNotifications`.
pub trait RoutineNotificationsPort: Send + Sync {
    fn list(&self, since_ms: Option<i64>, options: NotificationOptions) -> BoxFut<'static, HostResult<Value>>;
}

/// `BotTurnIntent`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotTurnIntent {
    Stopping,
    StopCancelled,
    Resuming,
}

/// `BotTurnIntents`: Stop and Resume shared by every surface.
#[derive(Clone, Default)]
pub struct BotTurnIntents {
    listeners: Arc<Mutex<Vec<Arc<dyn Fn(&str, BotTurnIntent) + Send + Sync>>>>,
}

impl BotTurnIntents {
    /// `createBotTurnIntents()`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Tell every listener, synchronously and in order.
    pub fn announce(&self, bot_id: &str, intent: BotTurnIntent) {
        let listeners: Vec<_> = self.listeners.lock().unwrap_or_else(|e| e.into_inner()).clone();
        for listener in listeners {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener(bot_id, intent)));
        }
    }

    /// Listen for intents; the subscription unsubscribes.
    pub fn on_intent(&self, listener: Arc<dyn Fn(&str, BotTurnIntent) + Send + Sync>) -> Subscription {
        let listeners = Arc::clone(&self.listeners);
        {
            let mut guard = listeners.lock().unwrap_or_else(|e| e.into_inner());
            guard.push(Arc::clone(&listener));
        }
        Subscription::new(move || {
            let mut guard = listeners.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(index) = guard.iter().position(|l| Arc::ptr_eq(l, &listener)) {
                guard.remove(index);
            }
        })
    }
}

/// `stopWithIntents`.
pub async fn stop_with_intents<F, Fut, T>(intents: &BotTurnIntents, bot_id: &str, stop: F) -> Result<T, BotSessionError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<T, BotSessionError>>,
{
    intents.announce(bot_id, BotTurnIntent::Stopping);
    match stop().await {
        Ok(value) => Ok(value),
        Err(error) => {
            intents.announce(bot_id, BotTurnIntent::StopCancelled);
            Err(error)
        }
    }
}

/// `BotRunStarts`: when each Bot's current run started, shared with the desktop projection.
#[derive(Clone, Default)]
pub struct BotRunStarts {
    runs: Arc<Mutex<HashMap<String, (Option<String>, i64)>>>,
}

impl BotRunStarts {
    /// `createBotRunStarts()`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// `startedAt(botId, runKey, now)`.
    pub fn started_at(&self, bot_id: &str, run_key: Option<&str>, now: impl FnOnce() -> i64) -> i64 {
        let mut runs = self.runs.lock().unwrap_or_else(|e| e.into_inner());
        let key = run_key.map(str::to_owned);
        if let Some((known_key, at)) = runs.get_mut(bot_id) {
            if *known_key == key || known_key.is_none() || key.is_none() {
                if known_key.is_none() {
                    *known_key = key;
                }
                return *at;
            }
        }
        let at = now();
        runs.insert(bot_id.to_owned(), (key, at));
        at
    }

    /// `ended(botId)`.
    pub fn ended(&self, bot_id: &str) {
        self.runs.lock().unwrap_or_else(|e| e.into_inner()).remove(bot_id);
    }
}

/// Connections and attachments hooks.
pub type ClassifyRetryMs = u64;

/// `AidenRemoteBotSessionServiceOptions`.
#[derive(Clone)]
pub struct AidenRemoteBotSessionOptions {
    pub bots: Arc<dyn BotSessionBots>,
    pub runtime: RuntimeFn,
    pub questions: Option<Arc<dyn QuestionsPort>>,
    pub approvals: Option<Arc<dyn ApprovalsPort>>,
    pub settings_changes: Option<Arc<dyn SettingsChangesPort>>,
    pub suggestions: Option<Arc<dyn SuggestionsPort>>,
    pub handoffs: Option<Arc<dyn HandoffsPort>>,
    pub plans: Option<Arc<dyn PlansPort>>,
    pub access_requests: Option<Arc<dyn AccessRequestsPort>>,
    pub answer_access_request: Option<AnswerAccessRequestFn>,
    pub open_handoff_on_mac: Option<OpenHandoffOnMacFn>,
    pub issues: Option<Arc<dyn IssuesPort>>,
    pub state_changes: Option<StateChangesFn>,
    pub turn_intents: Option<BotTurnIntents>,
    pub on_report: Option<OnReportFn>,
    pub classify_retry_ms: Option<u64>,
    pub attachments: Option<Arc<aiden_remote_host::attachments::AttachmentStore>>,
    pub run_starts: Option<BotRunStarts>,
    pub routines: Option<Arc<dyn RoutinesPort>>,
    pub presets: Option<Arc<dyn PresetsPort>>,
    pub connect_card_status: Option<ConnectCardStatusFn>,
    pub connection_requested: Option<ConnectionRequestedFn>,
    pub default_timezone: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    pub notify_bots_changed: Option<NotifyBotsChangedFn>,
    pub memory: Option<Arc<dyn MemoryPort>>,
    pub proposals: Option<Arc<dyn ProposalsPort>>,
    pub routine_notifications: Option<Arc<dyn RoutineNotificationsPort>>,
    pub now: Option<NowFn>,
    pub projector_idle_ms: Option<u64>,
}

impl AidenRemoteBotSessionOptions {
    /// Required ports only.
    pub fn new(bots: Arc<dyn BotSessionBots>, runtime: RuntimeFn) -> Self {
        Self {
            bots,
            runtime,
            questions: None,
            approvals: None,
            settings_changes: None,
            suggestions: None,
            handoffs: None,
            plans: None,
            access_requests: None,
            answer_access_request: None,
            open_handoff_on_mac: None,
            issues: None,
            state_changes: None,
            turn_intents: None,
            on_report: None,
            classify_retry_ms: None,
            attachments: None,
            run_starts: None,
            routines: None,
            presets: None,
            connect_card_status: None,
            connection_requested: None,
            default_timezone: None,
            notify_bots_changed: None,
            memory: None,
            proposals: None,
            routine_notifications: None,
            now: None,
            projector_idle_ms: None,
        }
    }

    pub fn with_questions(mut self, value: Arc<dyn QuestionsPort>) -> Self {
        self.questions = Some(value);
        self
    }
    pub fn with_approvals(mut self, value: Arc<dyn ApprovalsPort>) -> Self {
        self.approvals = Some(value);
        self
    }
    pub fn with_settings_changes(mut self, value: Arc<dyn SettingsChangesPort>) -> Self {
        self.settings_changes = Some(value);
        self
    }
    pub fn with_suggestions(mut self, value: Arc<dyn SuggestionsPort>) -> Self {
        self.suggestions = Some(value);
        self
    }
    pub fn with_handoffs(mut self, value: Arc<dyn HandoffsPort>, open: OpenHandoffOnMacFn) -> Self {
        self.handoffs = Some(value);
        self.open_handoff_on_mac = Some(open);
        self
    }
    pub fn with_plans(mut self, value: Arc<dyn PlansPort>) -> Self {
        self.plans = Some(value);
        self
    }
    pub fn with_access_requests(mut self, value: Arc<dyn AccessRequestsPort>, answer: AnswerAccessRequestFn) -> Self {
        self.access_requests = Some(value);
        self.answer_access_request = Some(answer);
        self
    }
    pub fn with_issues(mut self, value: Arc<dyn IssuesPort>) -> Self {
        self.issues = Some(value);
        self
    }
    pub fn with_state_changes(mut self, value: StateChangesFn) -> Self {
        self.state_changes = Some(value);
        self
    }
    pub fn with_turn_intents(mut self, value: BotTurnIntents) -> Self {
        self.turn_intents = Some(value);
        self
    }
    pub fn with_on_report(mut self, value: OnReportFn) -> Self {
        self.on_report = Some(value);
        self
    }
    pub fn with_classify_retry_ms(mut self, value: u64) -> Self {
        self.classify_retry_ms = Some(value);
        self
    }
    pub fn with_attachments(mut self, value: Arc<aiden_remote_host::attachments::AttachmentStore>) -> Self {
        self.attachments = Some(value);
        self
    }
    pub fn with_run_starts(mut self, value: BotRunStarts) -> Self {
        self.run_starts = Some(value);
        self
    }
    pub fn with_routines(mut self, value: Arc<dyn RoutinesPort>) -> Self {
        self.routines = Some(value);
        self
    }
    pub fn with_presets(mut self, value: Arc<dyn PresetsPort>) -> Self {
        self.presets = Some(value);
        self
    }
    pub fn with_connect_card_status(mut self, value: ConnectCardStatusFn) -> Self {
        self.connect_card_status = Some(value);
        self
    }
    pub fn with_connection_requested(mut self, value: ConnectionRequestedFn) -> Self {
        self.connection_requested = Some(value);
        self
    }
    pub fn with_default_timezone(mut self, value: Arc<dyn Fn() -> String + Send + Sync>) -> Self {
        self.default_timezone = Some(value);
        self
    }
    pub fn with_notify_bots_changed(mut self, value: NotifyBotsChangedFn) -> Self {
        self.notify_bots_changed = Some(value);
        self
    }
    pub fn with_memory(mut self, value: Arc<dyn MemoryPort>) -> Self {
        self.memory = Some(value);
        self
    }
    pub fn with_proposals(mut self, value: Arc<dyn ProposalsPort>) -> Self {
        self.proposals = Some(value);
        self
    }
    pub fn with_routine_notifications(mut self, value: Arc<dyn RoutineNotificationsPort>) -> Self {
        self.routine_notifications = Some(value);
        self
    }
    pub fn with_now(mut self, value: NowFn) -> Self {
        self.now = Some(value);
        self
    }
    pub fn with_projector_idle_ms(mut self, value: u64) -> Self {
        self.projector_idle_ms = Some(value);
        self
    }
}

// ---------------------------------------------------------------------------
// Pure projections
// ---------------------------------------------------------------------------

/// `projectBotSessionState`.
pub fn project_bot_session_state(state: &BotSessionState, audience: BotHandoffAudience) -> Value {
    match state {
        BotSessionState::Interrupted { blocked, .. } => {
            let mut obj = Object::new();
            obj.insert("state", "interrupted".into());
            obj.insert("interrupted", true.into());
            if let Some(blocked) = blocked {
                obj.insert("blocked", blocked.as_str().into());
            }
            Value::Object(obj)
        }
        BotSessionState::ModelError { .. } => {
            json!({ "state": "unavailable", "interrupted": false })
        }
        BotSessionState::Paused { .. } => {
            if audience.handoffs {
                json!({ "state": "paused", "interrupted": false })
            } else {
                json!({ "state": "unavailable", "interrupted": false })
            }
        }
        other => json!({ "state": other.kind(), "interrupted": false }),
    }
}

/// `wireText` with hand-off controls stripped and redaction, for plan text.
fn plan_text(value: &str, maximum: usize) -> String {
    let cleaned = aiden_shared::bots::handoffs::without_bot_handoff_controls(value);
    let redacted = redact_remote_text(&cleaned, maximum);
    if redacted.is_empty() { "[unavailable]".to_owned() } else { redacted }
}

fn elide_plan_location(value: &str, maximum: usize) -> String {
    let points: Vec<char> = value.chars().collect();
    if points.len() <= maximum {
        return value.to_owned();
    }
    let tail = (maximum.saturating_sub(1)) / 2;
    let head = maximum.saturating_sub(tail).saturating_sub(1);
    let mut out: String = points[..head].iter().collect();
    out.push('…');
    out.extend(points[points.len() - tail..].iter());
    out
}

fn safe_plan_location_text(value: &str) -> bool {
    aiden_shared::bots::handoffs::without_bot_handoff_controls(value) == value
        && wire_text(value, usize::MAX) == value
        && !value.chars().any(|c| {
            let code = c as u32;
            code < 32 || (127..=159).contains(&code)
        })
}

fn remote_plan_file_scope(scope: &aiden_bots::plans::model::BotPlanFileScopeView) -> (String, Vec<String>, bool) {
    let home = std::env::var("HOME").unwrap_or_default();
    let place = if scope.path == home {
        "~".to_owned()
    } else if scope.path.starts_with(&format!("{home}/")) {
        format!("~{}", &scope.path[home.len()..])
    } else {
        scope.path.clone()
    };
    let safe = safe_plan_location_text(&place) && (place.starts_with('/') || place == "~" || place.starts_with("~/"));
    let access = match scope.access {
        PlanFileAccess::Write => "change",
        PlanFileAccess::Read => "read",
    };
    let prefix = format!("Files · {access} ");
    let suffix = if scope.grant { " for this plan" } else { "" };
    let lifetime: Vec<String> = if scope.grant {
        vec![format!(
            "{} · allowed once, for this plan only",
            if scope.access == PlanFileAccess::Write { "Read and change" } else { "Read only" }
        )]
    } else {
        Vec::new()
    };
    let path_points: Vec<char> = place.chars().collect();
    let chunks: Vec<String> = path_points.chunks(160).map(|chunk| chunk.iter().collect()).collect();
    let complete = safe
        && !chunks.is_empty()
        && chunks.len() + lifetime.len() <= 6
        && chunks.iter().all(|chunk| !trim(chunk).is_empty());
    let available = 120usize.saturating_sub(prefix.chars().count() + suffix.chars().count());
    let without_trailing = place.trim_end_matches('/');
    let basename = without_trailing.rsplit('/').next().unwrap_or("");
    let short_place = if path_points.len() <= available {
        place.clone()
    } else if basename.chars().count() + 2 <= available {
        format!("…/{basename}")
    } else {
        format!("…/{}", elide_plan_location(basename, available.saturating_sub(2)))
    };
    let summary = if safe {
        short_place
    } else if !trim(basename).is_empty() && safe_plan_location_text(basename) {
        format!("…/{}", elide_plan_location(basename, available.saturating_sub(2)))
    } else {
        "[folder location unavailable]".to_owned()
    };
    let mut details: Vec<String> = if complete {
        chunks
    } else {
        vec!["Review the full folder location in Aiden Agent on your computer.".to_owned()]
    };
    details.extend(lifetime);
    (format!("{prefix}{summary}{suffix}"), details, complete)
}

/// `projectAidenRemoteBotPlan`: bounds and redacts every member, or `None` for an
/// unrepresentable pending folder scope.
pub fn project_aiden_remote_bot_plan(view: &BotPlanView) -> Option<Value> {
    let text = |value: &str, maximum: usize| {
        let out = plan_text(value, maximum);
        out
    };
    let mut items: Vec<Value> = Vec::new();
    for item in &view.items {
        if let Some(scope) = &item.file_scope {
            let (line, details, complete) = remote_plan_file_scope(scope);
            if !complete && view.status == BotPlanStatus::Pending {
                return None;
            }
            items.push(json!({ "line": line, "details": details }));
        } else {
            let mut line = text(&item.line, usize::MAX);
            if let Some(max) = item.max {
                let suffix = format!(" (up to {max})");
                if line.ends_with(&suffix) {
                    line = line[..line.len() - suffix.len()].to_owned();
                }
                let available = 120usize.saturating_sub(suffix.chars().count());
                if line.chars().count() > available {
                    line = format!("{}…", wire_text(&line, available.saturating_sub(1)));
                }
                line.push_str(&suffix);
            } else {
                line = wire_text(&line, 120);
            }
            let details: Vec<String> = item.details.iter().map(|d| text(d, 160)).collect();
            let mut obj = Object::new();
            obj.insert("line", line.into());
            obj.insert("details", Value::Array(details.into_iter().map(Value::from).collect()));
            if let Some(used) = item.used {
                obj.insert("used", Value::from(used as f64));
            }
            if let Some(max) = item.max {
                obj.insert("max", Value::from(max as f64));
            }
            items.push(Value::Object(obj));
        }
    }
    let steps: Vec<Value> = view
        .steps
        .iter()
        .map(|step| {
            json!({
                "text": text(&step.text, 200),
                "status": step.status.as_str(),
            })
        })
        .collect();
    let mut obj = Object::new();
    obj.insert("planId", view.plan_id.as_str().into());
    obj.insert("status", view.status.as_str().into());
    obj.insert("title", text(&view.title, 80).into());
    obj.insert("why", text(&view.why, 300).into());
    obj.insert("steps", Value::Array(steps));
    obj.insert("items", Value::Array(items));
    if let Some(expires_at) = view.expires_at {
        let iso = iso_js_millis(expires_at)?;
        obj.insert("expiresAt", iso.into());
    }
    if let Some(from) = &view.from {
        obj.insert("from", text(from, 120).into());
    }
    aiden_remote_proto::bot::session::parse_bot_plan(&Value::Object(obj)).ok()
}

/// `projectAidenRemoteBotMemory`.
pub fn project_aiden_remote_bot_memory(view: &MemoryView) -> HostResult<Value> {
    let store = |store: &MemoryStoreView| {
        json!({
            "entries": store.entries.iter().map(|e| json!({ "id": e.id.as_str(), "text": e.text.as_str() })).collect::<Vec<_>>(),
            "usedChars": store.used_chars as f64,
            "limitChars": store.limit_chars as f64,
            "overBudget": store.over_budget,
        })
    };
    let updated_at = match view.updated_at {
        None => Value::Null,
        Some(ms) => iso_js_millis(ms).ok_or_else(|| HostError::msg("The memory timestamp is invalid."))?.into(),
    };
    parse_bot_memory(&json!({
        "botId": view.bot_id.as_str(),
        "revision": view.revision.as_str(),
        "readable": view.readable,
        "memory": store(&view.memory),
        "user": store(&view.user),
        "updatedAt": updated_at,
    }))
    .map_err(|error| HostError::msg(error.message()))
}

/// `routineRevision`.
fn routine_revision(updated_at: i64) -> String {
    format!("routine_revision_{updated_at}")
}

/// `projectAidenRemoteBotRoutine`.
pub fn project_aiden_remote_bot_routine(routine: &RoutineData) -> HostResult<Value> {
    let mut obj = Object::new();
    obj.insert("id", routine.id.as_str().into());
    obj.insert("botId", routine.bot_id.as_str().into());
    obj.insert("name", routine.name.as_str().into());
    obj.insert("message", routine.prompt.as_str().into());
    obj.insert("schedule", aj(&routine.schedule));
    obj.insert("timezone", routine.timezone.as_str().into());
    obj.insert("label", routine.label.as_str().into());
    obj.insert("enabled", routine.enabled.into());
    if let Some(ms) = routine.next_run_at
        && let Some(iso) = iso_js_millis(ms)
    {
        obj.insert("nextRunAt", iso.into());
    }
    if let Some(ms) = routine.last_run_at
        && let Some(iso) = iso_js_millis(ms)
    {
        obj.insert("lastRunAt", iso.into());
    }
    if let Some(result) = &routine.last_result {
        obj.insert("lastResult", result.as_str().into());
    }
    if let Some(error) = &routine.last_error {
        obj.insert("lastError", redact_remote_error(error).into());
    }
    obj.insert("updatedAt", iso_js_millis(routine.updated_at).unwrap_or_default().into());
    obj.insert("revision", routine_revision(routine.updated_at).into());
    parse_bot_routine(&Value::Object(obj)).map_err(|error| HostError::msg(error.message()))
}

// ---------------------------------------------------------------------------
// Transcript projection (`projectBotTranscript` / `projectBotSessionEntries`)
// ---------------------------------------------------------------------------

fn sv_str<'a>(value: &'a SjValue, key: &str) -> Option<&'a str> {
    value.get(key).and_then(SjValue::as_str)
}

fn sv_i64(value: &SjValue, key: &str) -> Option<i64> {
    value
        .get(key)
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().filter(|n| n.is_finite() && n.fract() == 0.0).map(|n| n as i64)))
}

fn sv_num(value: &SjValue, key: &str) -> Option<f64> {
    value.get(key).and_then(SjValue::as_f64)
}

fn sv_bool(value: &SjValue, key: &str) -> Option<bool> {
    value.get(key).and_then(SjValue::as_bool)
}

fn entry_kind(entry: &SjValue) -> &str {
    sv_str(entry, "kind").unwrap_or("")
}

fn entry_data(entry: &SjValue) -> Option<&SjValue> {
    entry.get("data")
}

fn entry_model(entry: &SjValue) -> &[SjValue] {
    entry.get("model").and_then(SjValue::as_array).map(Vec::as_slice).unwrap_or(&[])
}

fn first_message(entry: &SjValue) -> Option<&SjValue> {
    entry_model(entry).first()
}

fn text_of_content(content: Option<&SjValue>) -> String {
    match content {
        Some(SjValue::String(text)) => text.clone(),
        Some(SjValue::Array(parts)) => parts
            .iter()
            .filter(|part| sv_str(part, "type") == Some("text"))
            .filter_map(|part| sv_str(part, "text"))
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

fn image_count_of(content: Option<&SjValue>) -> u64 {
    match content {
        Some(SjValue::Array(parts)) => parts.iter().filter(|part| sv_str(part, "type") == Some("image")).count() as u64,
        _ => 0,
    }
}

fn message_content(message: Option<&SjValue>) -> Option<&SjValue> {
    message.and_then(|m| m.get("content"))
}

fn message_timestamp(message: Option<&SjValue>) -> Option<i64> {
    message.and_then(|m| sv_i64(m, "timestamp").or_else(|| sv_num(m, "timestamp").map(|n| n as i64)))
}

fn stop_reason_of(message: &SjValue) -> String {
    match sv_str(message, "stopReason") {
        Some(v @ ("stop" | "length" | "toolUse" | "error" | "aborted")) => v.to_owned(),
        _ => "other".to_owned(),
    }
}

fn is_bot_input_kind(kind: &str) -> bool {
    matches!(
        kind,
        "pi.user" | "aiden.person-input" | "aiden.routine-input" | "aiden.peer-input" | "aiden.bot-message-input"
    )
}

fn memory_targets_of(value: Option<&SjValue>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(SjValue::Array(items)) = value {
        for item in items {
            if let Some(target @ ("memory" | "user")) = item.as_str()
                && !out.iter().any(|t| t == target)
            {
                out.push(target.to_owned());
            }
        }
    }
    out
}

fn json_slice_utf16(text: &str, max: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().take(max).collect();
    String::from_utf16_lossy(&units)
}

fn memory_text_of(args: Option<&SjValue>) -> String {
    let Some(SjValue::Array(operations)) = args.and_then(|a| a.get("operations")) else { return String::new() };
    let written: Vec<String> = operations
        .iter()
        .filter_map(|op| {
            let action = sv_str(op, "action")?;
            if action != "add" && action != "replace" {
                return None;
            }
            let content = sv_str(op, "content")?.trim().to_owned();
            if content.is_empty() { None } else { Some(content) }
        })
        .collect();
    let joined = written.join("\n");
    trim(&joined.chars().take(500).collect::<String>()).to_owned()
}

fn proposal_of(data: Option<&SjValue>) -> Option<SjValue> {
    let data = data?;
    for key in ["proposalId", "name", "prompt", "label"] {
        sv_str(data, key)?;
    }
    if data.get("reason").is_some_and(|r| !r.is_null() && !r.is_string()) {
        return None;
    }
    let trigger = data.get("trigger").is_some_and(SjValue::is_object);
    let schedule =
        data.get("schedule").is_some_and(SjValue::is_object) && data.get("timezone").is_some_and(SjValue::is_string);
    if trigger == schedule {
        return None;
    }
    if trigger
        && (data.get("schedule").is_some_and(|v| !v.is_null()) || data.get("timezone").is_some_and(|v| !v.is_null()))
    {
        return None;
    }
    Some(data.clone())
}

fn proposal_status_of(data: Option<&SjValue>) -> Option<SjValue> {
    let data = data?;
    let proposal_id = sv_str(data, "proposalId")?;
    let status = sv_str(data, "status")?;
    if status != "accepted" && status != "dismissed" {
        return None;
    }
    if data.get("routineId").is_some_and(|v| !v.is_null() && !v.is_string()) {
        return None;
    }
    if data.get("supersededBy").is_some_and(|v| !v.is_null() && !v.is_string()) {
        return None;
    }
    let mut out = serde_json::Map::new();
    out.insert("proposalId".into(), SjValue::String(proposal_id.to_owned()));
    out.insert("status".into(), SjValue::String(status.to_owned()));
    if let Some(routine_id) = sv_str(data, "routineId") {
        out.insert("routineId".into(), SjValue::String(routine_id.to_owned()));
    }
    if status == "dismissed"
        && let Some(superseded) = sv_str(data, "supersededBy")
    {
        out.insert("supersededBy".into(), SjValue::String(superseded.to_owned()));
    }
    Some(SjValue::Object(out))
}

fn connect_card_of(data: Option<&SjValue>) -> Option<SjValue> {
    let data = data?;
    let plugin_id = sv_str(data, "pluginId")?;
    let reason = sv_str(data, "reason")?;
    let status = match sv_str(data, "status") {
        Some(v @ ("connected" | "dismissed")) => v,
        _ => "pending",
    };
    Some(serde_json::json!({
        "type": "connect_card", "pluginId": plugin_id, "reason": reason, "status": status,
    }))
}

fn shared_image_of(data: Option<&SjValue>) -> Option<SjValue> {
    let data = data?;
    let name = sv_str(data, "name")?;
    let mime = sv_str(data, "mimeType")?;
    let bytes = sv_str(data, "data")?;
    let size = sv_num(data, "size")?;
    if !mime.starts_with("image/") {
        return None;
    }
    Some(serde_json::json!({ "name": name, "mimeType": mime, "size": size, "data": bytes }))
}

fn memory_review_of(data: Option<&SjValue>) -> Option<(String, Vec<String>)> {
    let data = data?;
    let source = sv_str(data, "source")?;
    if source != "review" && source != "compaction" {
        return None;
    }
    let added = sv_num(data, "added")?;
    if added <= 0.0 {
        return None;
    }
    Some((source.to_owned(), memory_targets_of(data.get("targets"))))
}

fn memory_save_of(details: Option<&SjValue>) -> Option<Vec<String>> {
    let details = details?;
    let changed = sv_num(details, "changed")?;
    if changed <= 0.0 {
        return None;
    }
    Some(memory_targets_of(details.get("targets")))
}

fn bot_message_input_of(data: Option<&SjValue>) -> Option<SjValue> {
    let data = data?;
    let kind = sv_str(data, "kind")?;
    if kind != "request" && kind != "reply" {
        return None;
    }
    for key in ["deliveryId", "botId", "botName", "text"] {
        if sv_str(data, key).is_none() {
            return None;
        }
    }
    if sv_num(data, "deadline").is_none_or(|n| !n.is_finite()) {
        return None;
    }
    let limit = if kind == "request" { 4_000 } else { 8_000 };
    Some(serde_json::json!({
        "type": "bot_message",
        "kind": kind,
        "botId": sv_str(data, "botId"),
        "botName": json_slice_utf16(sv_str(data, "botName").unwrap_or(""), 80),
        "text": json_slice_utf16(sv_str(data, "text").unwrap_or(""), limit),
    }))
}

fn bot_message_status_of(data: Option<&SjValue>) -> Option<SjValue> {
    let data = data?;
    let delivery_id = sv_str(data, "deliveryId")?;
    let bot_id = sv_str(data, "botId")?;
    let bot_name = sv_str(data, "botName")?;
    let outcome = sv_str(data, "outcome")?;
    if !["waiting_approval", "silent", "expired", "gave_up", "failed", "replied_while_paused"].contains(&outcome) {
        return None;
    }
    if data.get("waitId").is_some_and(|v| !v.is_null() && !v.is_string()) {
        return None;
    }
    let mut out = serde_json::Map::new();
    out.insert("deliveryId".into(), delivery_id.into());
    out.insert("botId".into(), bot_id.into());
    out.insert("botName".into(), json_slice_utf16(bot_name, 80).into());
    out.insert("outcome".into(), outcome.into());
    if let Some(wait_id) = sv_str(data, "waitId") {
        out.insert("waitId".into(), wait_id.into());
    }
    if let Some(summary) = sv_str(data, "summary") {
        out.insert("summary".into(), json_slice_utf16(summary, 160).into());
    }
    if let Some(text) = sv_str(data, "text") {
        out.insert("text".into(), json_slice_utf16(text, 8_000).into());
    }
    Some(SjValue::Object(out))
}

fn tool_result_status(record: &SjValue, is_error: bool) -> &'static str {
    if !is_error {
        return "ok";
    }
    if let Some(SjValue::Array(diags)) = entry_data(record).and_then(|d| d.get("diagnostics")) {
        let has = |code: &str| diags.iter().any(|d| sv_str(d, "code") == Some(code));
        if has("blocked") {
            return "blocked";
        }
        if has("aborted") || has("interrupted") {
            return "stopped";
        }
    }
    "failed"
}

/// `botLessonCardOf` / `botLessonStatusOf` / `botSkillProposalStatusOf`.
fn lesson_card_of(data: Option<&SjValue>) -> Option<SjValue> {
    let data = data?;
    let id = sv_str(data, "lessonId")?;
    let lesson = sv_str(data, "lesson")?;
    let mut out = serde_json::Map::new();
    out.insert("lessonId".into(), id.into());
    out.insert("lesson".into(), json_slice_utf16(lesson, 400).into());
    if let Some(rn) = sv_str(data, "routineName") {
        out.insert("routineName".into(), json_slice_utf16(rn, 200).into());
    }
    if let Some(runs) = sv_num(data, "runs").filter(|n| n.fract() == 0.0) {
        out.insert("runs".into(), serde_json::Number::from_f64(runs).map(SjValue::Number).unwrap_or(SjValue::Null));
    }
    Some(SjValue::Object(out))
}

fn lesson_status_of(data: Option<&SjValue>) -> Option<(String, String)> {
    let data = data?;
    let id = sv_str(data, "lessonId")?;
    let status = sv_str(data, "status")?;
    if !matches!(status, "active" | "dismissed" | "retired") {
        return None;
    }
    Some((id.to_owned(), status.to_owned()))
}

fn skill_proposal_status_of(data: Option<&SjValue>) -> Option<(String, String)> {
    let data = data?;
    let id = sv_str(data, "proposalId")?;
    let status = sv_str(data, "status")?;
    if status != "added" && status != "dismissed" {
        return None;
    }
    Some((id.to_owned(), status.to_owned()))
}

fn settings_change_status_of(data: Option<&SjValue>) -> Option<(String, String)> {
    let data = data?;
    let id = sv_str(data, "changeId")?;
    let status = sv_str(data, "status")?;
    if !["restored", "undo_refused", "applied", "edited", "dismissed"].contains(&status) {
        return None;
    }
    Some((id.to_owned(), status.to_owned()))
}

fn bot_settings_change_of(data: Option<&SjValue>) -> Option<SjValue> {
    let data = data?;
    let change_id = sv_str(data, "changeId")?;
    let mode = sv_str(data, "mode")?;
    if mode != "applied" && mode != "held" {
        return None;
    }
    let fields = data.get("fields")?.as_array()?;
    if !fields.iter().all(|f| matches!(f.as_str(), Some("name" | "purpose" | "instructions" | "avatar"))) {
        return None;
    }
    let lines = data.get("lines")?.as_array()?;
    if !lines.iter().all(SjValue::is_string) {
        return None;
    }
    if data.get("instructions").is_some_and(|v| !v.is_string() && !v.is_null()) {
        return None;
    }
    if data.get("previousInstructions").is_some_and(|v| !v.is_string() && !v.is_null()) {
        return None;
    }
    if let Some(reason) = data.get("heldReason")
        && !reason.is_null()
        && !matches!(reason.as_str(), Some("not_owner" | "outside_content" | "widens"))
    {
        return None;
    }
    if data.get("undoable").is_some_and(|v| !v.is_null() && *v != SjValue::Bool(false)) {
        return None;
    }
    let mut out = serde_json::Map::new();
    out.insert("changeId".into(), change_id.into());
    out.insert("mode".into(), mode.into());
    out.insert("fields".into(), SjValue::Array(fields.clone()));
    out.insert("lines".into(), SjValue::Array(lines.clone()));
    for key in ["instructions", "previousInstructions"] {
        if let Some(v) = data.get(key).filter(|v| v.is_string()) {
            out.insert(key.into(), v.clone());
        }
    }
    if let Some(v) = data.get("heldReason").filter(|v| v.is_string()) {
        out.insert("heldReason".into(), v.clone());
    }
    if sv_bool(data, "undoable") == Some(false) {
        out.insert("undoable".into(), SjValue::Bool(false));
    }
    Some(SjValue::Object(out))
}

fn skill_proposal_of(data: Option<&SjValue>) -> Option<SjValue> {
    let data = data?;
    let id = sv_str(data, "proposalId")?;
    let name = sv_str(data, "name")?;
    let description = sv_str(data, "description")?;
    let origin = sv_str(data, "origin")?;
    if origin != "bot" && origin != "folder" {
        return None;
    }
    let preview = sv_str(data, "preview")?;
    let update = sv_bool(data, "update")?;
    if data.get("reason").is_some_and(|r| !r.is_null() && !r.is_string()) {
        return None;
    }
    let mut out = serde_json::Map::new();
    out.insert("proposalId".into(), id.into());
    out.insert("name".into(), json_slice_utf16(name, 200).into());
    out.insert("description".into(), json_slice_utf16(description, 400).into());
    if let Some(reason) = sv_str(data, "reason") {
        out.insert("reason".into(), json_slice_utf16(reason, 400).into());
    }
    out.insert("origin".into(), origin.into());
    out.insert("preview".into(), json_slice_utf16(preview, 64 * 1024).into());
    out.insert("update".into(), update.into());
    Some(SjValue::Object(out))
}

fn issue_status_of(data: Option<&SjValue>) -> Option<(String, String)> {
    let data = data?;
    let id = sv_str(data, "issueId")?;
    let resolution = sv_str(data, "resolution")?;
    Some((id.to_owned(), resolution.to_owned()))
}

fn peer_data_of(record: &SjValue, is_input: bool) -> Option<SjValue> {
    let raw = if is_input { entry_data(record)?.get("peer")? } else { entry_data(record)? };
    let obj = raw.as_object()?;
    let allowed = ["exchangeId", "direction", "peerBotId", "peerName", "messageKind", "at", "final"];
    if obj.keys().any(|k| !allowed.contains(&k.as_str())) {
        return None;
    }
    let exchange_id = sv_str(raw, "exchangeId")?;
    let direction = sv_str(raw, "direction")?;
    let peer_bot_id = sv_str(raw, "peerBotId")?;
    let peer_name = sv_str(raw, "peerName")?;
    let message_kind = sv_str(raw, "messageKind")?;
    if !matches!(direction, "sent" | "received")
        || !["request", "question", "status", "fyi", "result"].contains(&message_kind)
        || peer_name.is_empty()
        || peer_name.chars().count() > 160
        || peer_name.contains('\0')
        || !is_bot_id_like(exchange_id)
        || !is_bot_id_like(peer_bot_id)
    {
        return None;
    }
    if let Some(final_flag) = raw.get("final")
        && (*final_flag != SjValue::Bool(true) || message_kind != "result")
    {
        return None;
    }
    let at = match raw.get("at") {
        None => None,
        Some(v) => {
            let n = v.as_i64()?;
            if n < 0 {
                return None;
            }
            Some(n)
        }
    };
    let mut out = serde_json::Map::new();
    out.insert("exchangeId".into(), exchange_id.into());
    out.insert("direction".into(), direction.into());
    out.insert("peerBotId".into(), peer_bot_id.into());
    out.insert("peerName".into(), peer_name.into());
    out.insert("messageKind".into(), message_kind.into());
    if raw.get("final") == Some(&SjValue::Bool(true)) {
        out.insert("final".into(), SjValue::Bool(true));
    }
    if let Some(at) = at {
        out.insert("at".into(), SjValue::Number(at.into()));
    }
    Some(SjValue::Object(out))
}

fn is_bot_id_like(value: &str) -> bool {
    (1..=160).contains(&value.len())
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn bot_question_answer_text(details: Option<&SjValue>) -> Option<String> {
    let text = details?.get("answerText")?.as_str()?;
    let trimmed = trim(text);
    if trimmed.is_empty() { None } else { Some(trimmed.to_owned()) }
}

fn rule_handoff_of(record: &SjValue) -> Option<SjValue> {
    let details = entry_data(record)?;
    let result = aiden_shared::bots::handoffs::bot_handoff_result_of(&aj(details))?;
    if result.tool_call_id.is_none() || result.rule.is_none() {
        return None;
    }
    Some(sj(&result.to_value()))
}

const OUTLIVES_SILENT_TURN: [&str; 10] = [
    "bot_message_status",
    "connect_card",
    "memory_update",
    "routine_proposal",
    "skill_proposal",
    "settings_change",
    "lesson_proposal",
    "lesson_learned",
    "memory_tidy",
    "wake_up",
];

struct TurnState {
    silent: bool,
    retry_text: Option<String>,
    entries: Vec<(usize, SjValue)>,
}

/// `projectBotTranscript(entries)`: raw durable entries to transcript entries (no cache).
pub fn project_bot_transcript(entries: &[SjValue]) -> Vec<SjValue> {
    // Pass 1: status maps, rule handoffs, result call keys, issued calls.
    let mut proposal_statuses: HashMap<String, SjValue> = HashMap::new();
    let mut skill_statuses: HashMap<String, String> = HashMap::new();
    let mut settings_statuses: HashMap<String, String> = HashMap::new();
    let mut lesson_statuses: HashMap<String, String> = HashMap::new();
    let mut issue_statuses: HashMap<String, String> = HashMap::new();
    let mut rule_handoffs: HashMap<String, (SjValue, SjValue)> = HashMap::new();
    let mut result_call_keys: HashSet<String> = HashSet::new();
    let mut issued: HashMap<String, u64> = HashMap::new();
    for record in entries {
        let kind = entry_kind(record);
        if kind == "aiden.lesson-status" {
            if let Some((id, status)) = lesson_status_of(entry_data(record)) {
                lesson_statuses.insert(id, status);
            }
            continue;
        }
        if kind == "aiden.routine-proposal-status" {
            if let Some(status) = proposal_status_of(entry_data(record))
                && let Some(id) = status.get("proposalId").and_then(SjValue::as_str)
            {
                proposal_statuses.insert(id.to_owned(), status);
            }
        } else if kind == "aiden.skill-proposal-status" {
            if let Some((id, status)) = skill_proposal_status_of(entry_data(record)) {
                skill_statuses.insert(id, status);
            }
        } else if kind == "aiden.bot-settings-change-status" {
            if let Some((id, status)) = settings_change_status_of(entry_data(record)) {
                settings_statuses.insert(id, status);
            }
        } else if kind == "aiden.bot-issue-status" {
            if let Some((id, status)) = issue_status_of(entry_data(record)) {
                issue_statuses.insert(id, status);
            }
        } else if kind == "aiden.handoff-result" {
            if let Some(result) = rule_handoff_of(record)
                && let Some(tool_call_id) = result.get("toolCallId").and_then(SjValue::as_str)
            {
                let count = issued.get(tool_call_id).copied().unwrap_or(0);
                rule_handoffs.insert(format!("{count}:{tool_call_id}"), (record.clone(), result));
            }
        } else if kind == "pi.tool-result" {
            if let Some(message) = first_message(record)
                && sv_str(message, "role") == Some("toolResult")
                && let Some(call_id) = sv_str(message, "toolCallId")
            {
                let count = issued.get(call_id).copied().unwrap_or(0);
                result_call_keys.insert(format!("{count}:{call_id}"));
            }
        } else if kind == "pi.assistant" {
            if let Some(message) = first_message(record)
                && sv_str(message, "role") == Some("assistant")
                && let Some(SjValue::Array(parts)) = message.get("content")
            {
                for part in parts {
                    if sv_str(part, "type") == Some("toolCall")
                        && let Some(id) = sv_str(part, "id")
                    {
                        *issued.entry(id.to_owned()).or_insert(0) += 1;
                    }
                }
            }
        }
    }

    // Pass 2.
    let mut mapped: Vec<(SjValue, Option<usize>)> = Vec::new();
    let mut turns: Vec<TurnState> = Vec::new();
    let mut current_turn: Option<usize> = None;
    let mut pending_routine: Option<String> = None;
    let mut pending_hidden = false;
    let mut seen_bot_statuses: HashSet<String> = HashSet::new();
    let mut handoff_row_ids: HashSet<String> = HashSet::new();
    let mut issued_in_pass2: HashMap<String, u64> = issued.clone();
    let mut memory_call_text: HashMap<String, String> = HashMap::new();

    let handoff_row_id = |tool_call_id: &str, record_id: &str, row_ids: &mut HashSet<String>| -> String {
        let base = format!("handoff:{tool_call_id}");
        let id = if row_ids.contains(&base) { format!("{base}:{record_id}") } else { base };
        row_ids.insert(id.clone());
        id
    };

    for record in entries {
        let id = record
            .get("id")
            .and_then(|v| match v {
                SjValue::Number(n) => Some(n.as_i64().map(|i| i.to_string()).unwrap_or_else(|| n.to_string())),
                SjValue::String(s) => Some(s.clone()),
                _ => None,
            })
            .unwrap_or_default();
        let kind = entry_kind(record);
        let data = entry_data(record);
        let message = first_message(record);
        if kind == "aiden.bot-notice" {
            if let Some(data) = data {
                match sv_str(data, "notice") {
                    Some("routine") => {
                        pending_routine = Some(sv_str(data, "label").unwrap_or("Routine").to_owned());
                    }
                    Some("hidden_input") => pending_hidden = true,
                    Some(notice @ ("interrupted" | "session_reset")) => {
                        mapped
                            .push((serde_json::json!({ "id": id, "type": "notice", "notice": notice }), current_turn));
                    }
                    Some("routines_skipped") => {
                        if let (Some(since), Some(routines)) =
                            (sv_num(data, "since"), data.get("routines").and_then(SjValue::as_array))
                        {
                            let parsed: Vec<SjValue> = routines
                                .iter()
                                .filter_map(|routine| {
                                    let routine_id = sv_str(routine, "routineId")?;
                                    let name = sv_str(routine, "name")?;
                                    let count = sv_num(routine, "count")?;
                                    if count < 1.0 || count.fract() != 0.0 {
                                        return None;
                                    }
                                    Some(serde_json::json!({ "routineId": routine_id, "name": name, "count": count }))
                                })
                                .collect();
                            if !parsed.is_empty() {
                                mapped.push((serde_json::json!({ "id": id, "type": "routines_skipped", "since": since, "routines": parsed }), None));
                            }
                        }
                    }
                    _ => {}
                }
            }
            continue;
        }
        if kind == "aiden.bot-message-status" {
            if let Some(status) = bot_message_status_of(data) {
                let key = serde_json::json!([
                    sv_str(&status, "deliveryId"),
                    sv_str(&status, "outcome"),
                    sv_str(&status, "waitId").unwrap_or("")
                ])
                .to_string();
                if seen_bot_statuses.insert(key) {
                    mapped.push((serde_json::json!({ "id": id, "type": "bot_message_status", "data": status }), None));
                }
            }
            continue;
        }
        if kind == "aiden.connect-card" {
            if let Some(card) = connect_card_of(data) {
                mapped.push((serde_json::json!({ "id": id, "type": "connect_card", "card": card }), current_turn));
            }
            continue;
        }
        if kind == "aiden.bot-shared-image" {
            if let Some(image) = shared_image_of(data) {
                let mut entry = image.as_object().cloned().unwrap_or_default();
                entry.insert("id".into(), id.into());
                entry.insert("type".into(), "shared_image".into());
                mapped.push((SjValue::Object(entry), current_turn));
            }
            continue;
        }
        if kind == "aiden.memory-review" {
            if let Some((source, targets)) = memory_review_of(data) {
                mapped.push((
                    serde_json::json!({ "id": id, "type": "memory_update", "targets": targets, "source": source }),
                    current_turn,
                ));
            }
            continue;
        }
        if kind == "aiden.routine-proposal" {
            if let Some(proposal) = proposal_of(data) {
                let pid = sv_str(&proposal, "proposalId").unwrap_or("");
                let decided = proposal_statuses.get(pid);
                let status = decided.and_then(|d| sv_str(d, "status")).unwrap_or("pending");
                let mut entry = serde_json::Map::new();
                entry.insert("id".into(), id.into());
                entry.insert("type".into(), "routine_proposal".into());
                entry.insert("proposal".into(), proposal);
                entry.insert("status".into(), status.into());
                if let Some(decided) = decided {
                    if let Some(rid) = sv_str(decided, "routineId") {
                        entry.insert("routineId".into(), rid.into());
                    }
                    if let Some(by) = sv_str(decided, "supersededBy") {
                        entry.insert("supersededBy".into(), by.into());
                    }
                }
                mapped.push((SjValue::Object(entry), current_turn));
            }
            continue;
        }
        if kind == "aiden.routine-proposal-status" {
            continue;
        }
        if kind == "aiden.skill-proposal" {
            if let Some(proposal) = skill_proposal_of(data) {
                let pid = sv_str(&proposal, "proposalId").unwrap_or("");
                let status = skill_statuses.get(pid).map(String::as_str).unwrap_or("pending");
                mapped.push((
                    serde_json::json!({ "id": id, "type": "skill_proposal", "proposal": proposal, "status": status }),
                    current_turn,
                ));
            }
            continue;
        }
        if kind == "aiden.skill-proposal-status" {
            continue;
        }
        if kind == "aiden.bot-settings-change" {
            if let Some(change) = bot_settings_change_of(data) {
                let cid = sv_str(&change, "changeId").unwrap_or("");
                let status = settings_statuses.get(cid).map(String::as_str).unwrap_or("pending");
                mapped.push((
                    serde_json::json!({ "id": id, "type": "settings_change", "change": change, "status": status }),
                    current_turn,
                ));
            }
            continue;
        }
        if kind == "aiden.bot-settings-change-status" {
            continue;
        }
        if kind == "aiden.lesson-proposal" || kind == "aiden.lesson-learned" {
            if let Some(lesson) = lesson_card_of(data) {
                let proposal = kind == "aiden.lesson-proposal";
                let lid = sv_str(&lesson, "lessonId").unwrap_or("");
                let default = if proposal { "pending" } else { "active" };
                let status = lesson_statuses.get(lid).map(String::as_str).unwrap_or(default);
                mapped.push((
                    serde_json::json!({
                        "id": id,
                        "type": if proposal { "lesson_proposal" } else { "lesson_learned" },
                        "lesson": lesson, "status": status,
                    }),
                    None,
                ));
            }
            continue;
        }
        if kind == "aiden.lesson-status" {
            continue;
        }
        if kind == "aiden.wake-up" {
            if let Some(data) = data
                && let (Some(wake_up_id), Some(fire_at)) = (sv_str(data, "wakeUpId"), sv_num(data, "fireAt"))
                && fire_at.is_finite()
            {
                mapped.push((
                    serde_json::json!({ "id": id, "type": "wake_up", "wakeUpId": wake_up_id, "fireAt": fire_at }),
                    current_turn,
                ));
            }
            continue;
        }
        if kind == "aiden.memory-tidy" {
            let change_id = data.and_then(|d| sv_str(d, "changeId"));
            let mut entry = serde_json::Map::new();
            entry.insert("id".into(), id.into());
            entry.insert("type".into(), "memory_tidy".into());
            if let Some(cid) = change_id {
                entry.insert("changeId".into(), cid.into());
            }
            mapped.push((SjValue::Object(entry), None));
            continue;
        }
        if kind == "aiden.bot-issue" {
            if let Some(data) = data
                && let Some(issue) = aiden_shared::bots::issues::bot_issue_of(&aj(data), None)
            {
                let issue_value = issue_to_value(&issue);
                let issue_id = issue.id.clone();
                let resolution = issue.resolution.map(|r| r.as_str().to_owned());
                let status = issue_statuses.get(&issue_id).cloned().or(resolution).unwrap_or_else(|| "open".to_owned());
                mapped.push((
                    serde_json::json!({ "id": id, "type": "issue", "issue": issue_value, "status": status, "at": issue.created_at }),
                    None,
                ));
            }
            continue;
        }
        if kind == "aiden.bot-issue-status" {
            continue;
        }
        if kind == "aiden.handoff-result" {
            // Read after the blocked call's result; here only when that result never landed.
            if let Some(result) = rule_handoff_of(record)
                && let Some(tool_call_id) = result.get("toolCallId").and_then(SjValue::as_str)
            {
                let count = issued_in_pass2.get(tool_call_id).copied().unwrap_or(0);
                let key = format!("{count}:{tool_call_id}");
                if !result_call_keys.contains(&key) && rule_handoffs.get(&key).is_some() {
                    let row_id = handoff_row_id(tool_call_id, &id, &mut handoff_row_ids);
                    let mut entry = serde_json::Map::new();
                    entry.insert("id".into(), row_id.into());
                    entry.insert("type".into(), "handoff_result".into());
                    for field in ["kind", "outcome", "action", "note", "origin"] {
                        if let Some(v) = result.get(field) {
                            entry.insert(field.into(), v.clone());
                        }
                    }
                    mapped.push((SjValue::Object(entry), current_turn));
                }
            }
            continue;
        }
        if kind == "aiden.peer-message" || kind == "aiden.peer-input" {
            if kind == "aiden.peer-input" {
                current_turn = Some(turns.len());
                turns.push(TurnState { silent: false, retry_text: None, entries: Vec::new() });
                pending_hidden = false;
                pending_routine = None;
            }
            if let Some(peer) = peer_data_of(record, kind == "aiden.peer-input") {
                let mut entry = serde_json::Map::new();
                entry.insert("id".into(), id.into());
                entry.insert("type".into(), "peer".into());
                for (k, v) in peer.as_object().cloned().unwrap_or_default() {
                    entry.insert(k, v);
                }
                if !entry.contains_key("at")
                    && let Some(ts) = message_timestamp(message)
                {
                    entry.insert("at".into(), SjValue::from(ts));
                }
                mapped.push((SjValue::Object(entry), current_turn));
            }
            continue;
        }
        if is_bot_input_kind(kind) && message.is_some_and(|m| sv_str(m, "role") == Some("user")) {
            let content = message_content(message);
            let text = text_of_content(content);
            let turn_index = turns.len();
            turns.push(TurnState {
                silent: false,
                retry_text: if pending_hidden
                    || pending_routine.is_some()
                    || kind == "aiden.bot-message-input"
                    || text.trim().is_empty()
                {
                    None
                } else {
                    Some(text.clone())
                },
                entries: Vec::new(),
            });
            current_turn = Some(turn_index);
            if kind == "aiden.bot-message-input" {
                let input = bot_message_input_of(data);
                pending_routine = None;
                pending_hidden = false;
                if let Some(input) = input {
                    let mut entry = input.as_object().cloned().unwrap_or_default();
                    entry.insert("id".into(), id.into());
                    if let Some(ts) = message_timestamp(message) {
                        entry.insert("at".into(), SjValue::from(ts));
                    }
                    mapped.push((SjValue::Object(entry), current_turn));
                }
                continue;
            }
            if pending_hidden {
                pending_hidden = false;
                pending_routine = None;
                continue;
            }
            if let Some(label) = pending_routine.take() {
                mapped.push((
                    serde_json::json!({
                        "id": id, "type": "routine", "label": label, "text": text,
                        "at": message_timestamp(message),
                    }),
                    current_turn,
                ));
                continue;
            }
            mapped.push((
                serde_json::json!({
                    "id": id, "type": "user", "text": text, "imageCount": image_count_of(content),
                    "at": message_timestamp(message),
                }),
                current_turn,
            ));
            continue;
        }
        if kind == "pi.assistant"
            && let Some(message) = message
            && sv_str(message, "role") == Some("assistant")
        {
            let parts = message.get("content").and_then(SjValue::as_array).cloned().unwrap_or_default();
            let calls: Vec<&SjValue> = parts.iter().filter(|p| sv_str(p, "type") == Some("toolCall")).collect();
            for call in &calls {
                if let Some(call_id) = sv_str(call, "id") {
                    *issued_in_pass2.entry(call_id.to_owned()).or_insert(0) += 1;
                    if sv_str(call, "name") == Some("bot_memory") {
                        let written = memory_text_of(call.get("arguments"));
                        if !written.is_empty() {
                            memory_call_text.insert(call_id.to_owned(), written);
                        }
                    }
                }
            }
            let tool_calls: Vec<SjValue> = calls
                .iter()
                .map(|call| {
                    let id = sv_str(call, "id").unwrap_or("");
                    let name = sv_str(call, "name").unwrap_or("");
                    let args = call.get("arguments").cloned().unwrap_or(SjValue::Null);
                    let descriptor =
                        serde_json::to_value(aiden_bot_runtime::bot_activity_detail::bot_step_descriptor(name, &args))
                            .unwrap_or(SjValue::Null);
                    let mut out = serde_json::Map::new();
                    out.insert("id".into(), id.into());
                    out.insert("name".into(), name.into());
                    for field in ["kind", "label", "detail", "app"] {
                        if let Some(value) = descriptor.get(field) {
                            out.insert(field.into(), value.clone());
                        }
                    }
                    SjValue::Object(out)
                })
                .collect();
            let stop_reason = stop_reason_of(message);
            let text = text_of_content(message.get("content"));
            let at = message_timestamp(Some(message));
            let error_message = sv_str(message, "errorMessage");
            if stop_reason == "error" {
                if !text.trim().is_empty() || !tool_calls.is_empty() {
                    let mut entry = serde_json::Map::new();
                    entry.insert("id".into(), id.clone().into());
                    entry.insert("type".into(), "assistant".into());
                    entry.insert("text".into(), text.into());
                    entry.insert("toolCalls".into(), SjValue::Array(tool_calls));
                    entry.insert("stopReason".into(), stop_reason.into());
                    if let Some(at) = at {
                        entry.insert("at".into(), at.into());
                    }
                    mapped.push((SjValue::Object(entry), current_turn));
                }
                let mut failed = serde_json::Map::new();
                failed.insert("id".into(), format!("{id}:failed").into());
                failed.insert("type".into(), "failed_turn".into());
                failed.insert(
                    "retryText".into(),
                    current_turn
                        .and_then(|t| turns[t].retry_text.clone())
                        .map(SjValue::String)
                        .unwrap_or(SjValue::Null),
                );
                if let Some(err) = error_message {
                    failed.insert("errorMessage".into(), err.into());
                }
                if let Some(at) = at {
                    failed.insert("at".into(), at.into());
                }
                mapped.push((SjValue::Object(failed), current_turn));
                continue;
            }
            let mut entry = serde_json::Map::new();
            entry.insert("id".into(), id.into());
            entry.insert("type".into(), "assistant".into());
            entry.insert("text".into(), text.clone().into());
            entry.insert("toolCalls".into(), SjValue::Array(tool_calls.clone()));
            entry.insert("stopReason".into(), stop_reason.into());
            if let Some(err) = error_message {
                entry.insert("errorMessage".into(), err.into());
            }
            if let Some(at) = at {
                entry.insert("at".into(), at.into());
            }
            let silent_answer = tool_calls.is_empty() && text.trim() == "[SILENT]";
            if silent_answer && let Some(t) = current_turn {
                turns[t].silent = true;
            }
            mapped.push((SjValue::Object(entry), current_turn));
            continue;
        }
        if kind == "pi.tool-result"
            && let Some(message) = message
            && sv_str(message, "role") == Some("toolResult")
        {
            let tool_name = sv_str(message, "toolName").unwrap_or("");
            let tool_call_id = sv_str(message, "toolCallId").unwrap_or("");
            let is_error = sv_bool(message, "isError").unwrap_or(false);
            let at = message_timestamp(Some(message));
            if tool_name == aiden_composer_core::ask_user_question::ASK_USER_QUESTION_TOOL_NAME
                && !is_error
                && let Some(answer) = bot_question_answer_text(message.get("details"))
            {
                mapped.push((
                    serde_json::json!({ "id": id, "type": "question_answer", "text": answer, "at": at }),
                    current_turn,
                ));
                continue;
            }
            if (tool_name == "hand_off" || tool_name == "sign_in")
                && !is_error
                && let Some(details) = message.get("details")
                && let Some(result) = aiden_shared::bots::handoffs::bot_handoff_result_of(&aj(details))
            {
                let row_id = handoff_row_id(tool_call_id, &id, &mut handoff_row_ids);
                let mut entry = serde_json::Map::new();
                entry.insert("id".into(), row_id.into());
                entry.insert("type".into(), "handoff_result".into());
                entry.insert("kind".into(), result.kind.as_str().into());
                entry.insert("outcome".into(), result.outcome.as_str().into());
                entry.insert("action".into(), result.action.clone().into());
                if let Some(note) = &result.note {
                    entry.insert("note".into(), note.clone().into());
                }
                if let Some(origin) = &result.origin {
                    entry.insert("origin".into(), origin.clone().into());
                }
                if let Some(at) = at {
                    entry.insert("at".into(), at.into());
                }
                mapped.push((SjValue::Object(entry), current_turn));
                continue;
            }
            let mut entry = serde_json::Map::new();
            entry.insert("id".into(), id.clone().into());
            entry.insert("type".into(), "tool_result".into());
            entry.insert("toolCallId".into(), tool_call_id.into());
            entry.insert("toolName".into(), tool_name.into());
            entry.insert("isError".into(), is_error.into());
            entry.insert("status".into(), tool_result_status(record, is_error).into());
            if let Some(at) = at {
                entry.insert("at".into(), at.into());
            }
            mapped.push((SjValue::Object(entry), current_turn));
            // Rule-driven hand-off result follows the blocked call's result.
            if let Some((_, result)) = {
                let count = issued_in_pass2.get(tool_call_id).copied().unwrap_or(0);
                rule_handoffs.get(&format!("{count}:{tool_call_id}")).cloned()
            } {
                let row_id = handoff_row_id(tool_call_id, &id, &mut handoff_row_ids);
                let mut row = serde_json::Map::new();
                row.insert("id".into(), row_id.into());
                row.insert("type".into(), "handoff_result".into());
                for field in ["kind", "outcome", "action", "note", "origin"] {
                    if let Some(v) = result.get(field) {
                        row.insert(field.into(), v.clone());
                    }
                }
                if let Some(at) = at {
                    row.insert("at".into(), at.into());
                }
                mapped.push((SjValue::Object(row), current_turn));
            }
            // The Bot saved something itself: a quiet "Memory updated" line.
            if tool_name == "bot_memory"
                && !is_error
                && let Some(targets) = memory_save_of(message.get("details"))
            {
                let mut saved = serde_json::Map::new();
                saved.insert("id".into(), format!("{id}:memory").into());
                saved.insert("type".into(), "memory_update".into());
                saved.insert("targets".into(), SjValue::from(targets));
                saved.insert("source".into(), "turn".into());
                if let Some(text) = memory_call_text.get(tool_call_id).filter(|t| !t.is_empty()) {
                    saved.insert("text".into(), text.clone().into());
                }
                if let Some(at) = at {
                    saved.insert("at".into(), at.into());
                }
                mapped.push((SjValue::Object(saved), current_turn));
            }
            continue;
        }
    }

    // Attach turns and filter silent turns.
    let mut out: Vec<SjValue> = Vec::new();
    for (entry, owner) in mapped {
        let entry_type = sv_str(&entry, "type").unwrap_or("");
        let silent_owner = owner.is_some_and(|index| turns[index].silent);
        if silent_owner && !OUTLIVES_SILENT_TURN.contains(&entry_type) {
            continue;
        }
        if entry_type == "assistant"
            && sv_str(&entry, "text").is_some_and(|t| t.trim() == "[SILENT]")
            && entry.get("toolCalls").and_then(SjValue::as_array).is_some_and(Vec::is_empty)
        {
            continue;
        }
        out.push(entry);
    }
    out
}

fn issue_to_value(issue: &aiden_shared::bots::issues::BotIssue) -> SjValue {
    let mut out = serde_json::Map::new();
    out.insert("id".into(), issue.id.clone().into());
    out.insert("botId".into(), issue.bot_id.clone().into());
    out.insert("kind".into(), issue.kind.as_str().into());
    out.insert("dedupeKey".into(), issue.dedupe_key.clone().into());
    out.insert("title".into(), issue.title.clone().into());
    out.insert("body".into(), issue.body.clone().into());
    if let Some(routine_id) = &issue.routine_id {
        out.insert("routineId".into(), routine_id.clone().into());
    }
    out.insert("actions".into(), SjValue::Array(issue.actions.iter().map(|a| sj(&a.to_value())).collect()));
    out.insert("createdAt".into(), serde_json::json!(issue.created_at));
    if let Some(resolved_at) = issue.resolved_at {
        out.insert("resolvedAt".into(), serde_json::json!(resolved_at));
    }
    if let Some(resolution) = issue.resolution {
        out.insert("resolution".into(), resolution.as_str().into());
    }
    if let Some(access) = &issue.access {
        let mut access_value = serde_json::Map::new();
        access_value.insert("label".into(), access.label.clone().into());
        if let Some(path) = &access.folder_path {
            access_value.insert("folderPath".into(), path.clone().into());
        }
        if let Some(root_id) = &access.root_id {
            access_value.insert("rootId".into(), root_id.clone().into());
        }
        out.insert("access".into(), SjValue::Object(access_value));
    }
    SjValue::Object(out)
}

// ---------------------------------------------------------------------------
// Wire entry projection
// ---------------------------------------------------------------------------

fn transcript_at(entry: &SjValue) -> Option<String> {
    iso_of(sv_num(entry, "at").map(|n| n.trunc() as i64))
}

/// `sharedImageWireOf`.
fn shared_image_wire_of(entry: &SjValue) -> Option<(String, String, f64)> {
    let mime = sv_str(entry, "mimeType")?;
    if !matches!(mime, "image/png" | "image/jpeg") {
        return None;
    }
    let size = sv_num(entry, "size")?;
    if !size.is_finite() || size.fract() != 0.0 || size < 1.0 || size > BOT_SHARED_IMAGE_MAX_BYTES as f64 {
        return None;
    }
    let name = wire_text(sv_str(entry, "name").unwrap_or(""), BOT_SHARED_IMAGE_NAME_MAX_CHARS);
    let name = trim(&name).to_owned();
    Some((if name.is_empty() { "image".to_owned() } else { name }, mime.to_owned(), size))
}

/// `botRoutineProposalWhen`.
fn routine_proposal_when(proposal: &SjValue) -> String {
    let label = sv_str(proposal, "label").unwrap_or("");
    let has_trigger = proposal.get("trigger").is_some_and(|v| !v.is_null());
    let timezone = sv_str(proposal, "timezone");
    if has_trigger || timezone.is_none() {
        return label.to_owned();
    }
    let zone = timezone.unwrap_or("UTC");
    format!("{label} · {}", aiden_bots::routine_label::bot_routine_timezone_name(zone))
}

/// `projectSingleSessionEntry`: one transcript entry as the wire carries it.
fn project_single_session_entry(entry: &SjValue, submissions: &HashMap<String, String>) -> Option<Value> {
    let ty = sv_str(entry, "type")?;
    let id = sv_str(entry, "id")?;
    let wire_id = wire_entry_id(id);
    let created_at = transcript_at(entry);
    let with_created = |obj: &mut Object, value: Option<&String>| {
        if let Some(created_at) = value {
            obj.insert("createdAt", created_at.as_str().into());
        }
    };
    let mut obj = Object::new();
    match ty {
        "peer" => {
            obj.insert("type", "peer".into());
            obj.insert("id", wire_id.into());
            obj.insert("exchangeId", sv_str(entry, "exchangeId").unwrap_or("").into());
            obj.insert("direction", sv_str(entry, "direction").unwrap_or("").into());
            obj.insert("peerBotId", sv_str(entry, "peerBotId").unwrap_or("").into());
            obj.insert("peerName", wire_text(sv_str(entry, "peerName").unwrap_or(""), 160).into());
            obj.insert("messageKind", sv_str(entry, "messageKind").unwrap_or("").into());
            with_created(&mut obj, created_at.as_ref());
            if sv_bool(entry, "final") == Some(true) {
                obj.insert("final", true.into());
            }
        }
        "bot_message" | "bot_message_status" => {
            let label = if ty == "bot_message" {
                bot_message_row_label(
                    sv_str(entry, "kind").unwrap_or("request"),
                    sv_str(entry, "botName").unwrap_or(""),
                )
            } else {
                sv_str(entry.get("data").unwrap_or(&SjValue::Null), "botName").unwrap_or("").to_owned()
            };
            let text = if ty == "bot_message" {
                sv_str(entry, "text").unwrap_or("").to_owned()
            } else {
                let data = entry.get("data").cloned().unwrap_or(SjValue::Null);
                let status = bot_message_status_line_for(&data);
                let saved = if sv_str(&data, "outcome") == Some("replied_while_paused") {
                    sv_str(&data, "text").filter(|t| !t.is_empty()).map(str::to_owned)
                } else {
                    None
                };
                match saved {
                    Some(saved) => format!("{status}\n\n{saved}"),
                    None => status,
                }
            };
            obj.insert("type", "message".into());
            obj.insert("id", wire_id.into());
            obj.insert("role", "user".into());
            obj.insert("label", wire_text(&label, 120).into());
            obj.insert("text", bounded_text(&text).into());
            with_created(&mut obj, created_at.as_ref());
        }
        "user" | "routine" => {
            let is_routine = ty == "routine";
            let label = if is_routine {
                trim(&wire_text(sv_str(entry, "label").unwrap_or(""), 120)).to_owned()
            } else {
                String::new()
            };
            let text = if is_routine {
                aiden_bots::scheduled_routines::bot_routine_prompt_of(sv_str(entry, "text").unwrap_or("")).to_owned()
            } else {
                let raw = sv_str(entry, "text").unwrap_or("");
                if trim(raw).is_empty() {
                    photo_caption(sv_num(entry, "imageCount").map(|n| n as u32))
                } else {
                    raw.to_owned()
                }
            };
            obj.insert("type", "message".into());
            obj.insert("id", wire_id.into());
            obj.insert("role", "user".into());
            obj.insert("text", bounded_text(&text).into());
            with_created(&mut obj, created_at.as_ref());
            if !label.is_empty() {
                obj.insert("label", label.into());
            }
            if !is_routine
                && let Some(submission_id) = submissions.get(id)
                && is_wire_submission_id(submission_id)
            {
                obj.insert("submissionId", submission_id.as_str().into());
            }
        }
        "assistant" => {
            let raw = sv_str(entry, "text").unwrap_or("");
            if trim(raw).is_empty() {
                return None;
            }
            obj.insert("type", "message".into());
            obj.insert("id", wire_id.into());
            obj.insert("role", "assistant".into());
            obj.insert("text", bounded_text(raw).into());
            with_created(&mut obj, created_at.as_ref());
            if sv_str(entry, "stopReason") == Some("aborted") {
                obj.insert("interrupted", true.into());
            }
        }
        "failed_turn" => {
            obj.insert("type", "failed_turn".into());
            obj.insert("id", wire_id.into());
            with_created(&mut obj, created_at.as_ref());
            let retry = match entry.get("retryText") {
                None | Some(SjValue::Null) => String::new(),
                Some(SjValue::String(text)) => bounded_text(text),
                Some(other) => bounded_text(&other.to_string()),
            };
            if !trim(&retry).is_empty() {
                obj.insert("retryText", retry.into());
            }
        }
        "question_answer" => {
            obj.insert("type", "message".into());
            obj.insert("id", wire_id.into());
            obj.insert("role", "user".into());
            obj.insert("text", bounded_text(sv_str(entry, "text").unwrap_or("")).into());
            with_created(&mut obj, created_at.as_ref());
        }
        "handoff_result" => {
            let kind = match sv_str(entry, "kind") {
                Some("sign_in") => aiden_shared::bots::handoffs::BotHandoffKind::SignIn,
                _ => aiden_shared::bots::handoffs::BotHandoffKind::Action,
            };
            let outcome = match sv_str(entry, "outcome") {
                Some("skipped") => aiden_shared::bots::handoffs::BotHandoffOutcome::Skipped,
                _ => aiden_shared::bots::handoffs::BotHandoffOutcome::Done,
            };
            let line =
                bot_handoff_result_line(kind, outcome, sv_str(entry, "action").unwrap_or(""), sv_str(entry, "origin"));
            let note = sv_str(entry, "note").map(trim).filter(|n| !n.is_empty());
            let text = match note {
                Some(note) => format!("{line}\n\n{note}"),
                None => line,
            };
            obj.insert("type", "message".into());
            obj.insert("id", handoff_result_entry_id(id).into());
            obj.insert("role", "user".into());
            obj.insert("text", bounded_text(&text).into());
            with_created(&mut obj, created_at.as_ref());
        }
        "memory_update" => {
            obj.insert("type", "memory_update".into());
            obj.insert("id", wire_id.into());
            with_created(&mut obj, created_at.as_ref());
            let text = match entry.get("text") {
                Some(SjValue::String(text)) => trim(&wire_text(text, BOT_MEMORY_TEXT_MAX_CHARS)).to_owned(),
                _ => String::new(),
            };
            if !text.is_empty() {
                obj.insert("text", text.into());
            }
        }
        "routine_proposal" => {
            if entry.get("supersededBy").is_some_and(|v| !v.is_null()) {
                return None;
            }
            let proposal = entry.get("proposal").cloned().unwrap_or(SjValue::Null);
            let name_raw = wire_text(sv_str(&proposal, "name").unwrap_or(""), 120);
            let name = trim(&name_raw).to_owned();
            let prompt_raw = bounded_text(sv_str(&proposal, "prompt").unwrap_or(""));
            let prompt_trimmed = trim(&prompt_raw).to_owned();
            let label_raw = wire_text(&routine_proposal_when(&proposal), 120);
            let label_trimmed = trim(&label_raw).to_owned();
            let label = if !label_trimmed.is_empty() {
                label_trimmed
            } else if proposal.get("trigger").is_some_and(|v| !v.is_null()) {
                "When something happens".to_owned()
            } else {
                "On a schedule".to_owned()
            };
            obj.insert("type", "routine_proposal".into());
            obj.insert("id", wire_id.into());
            obj.insert("proposalId", sv_str(&proposal, "proposalId").unwrap_or("").into());
            obj.insert("name", if name.is_empty() { "Routine".to_owned() } else { name }.into());
            obj.insert(
                "prompt",
                if prompt_trimmed.is_empty() {
                    sv_str(&proposal, "name").unwrap_or("Routine").to_owned()
                } else {
                    prompt_trimmed
                }
                .into(),
            );
            obj.insert("label", label.into());
            let status = sv_str(entry, "status").unwrap_or("pending");
            obj.insert("status", status.into());
            if status == "accepted"
                && let Some(routine_id) = sv_str(entry, "routineId")
            {
                obj.insert("routineId", wire_text(routine_id, 160).into());
            }
            with_created(&mut obj, created_at.as_ref());
        }
        "settings_change" | "skill_proposal" | "lesson_proposal" | "lesson_learned" | "memory_tidy" => {
            let entry_value = aj(entry);
            let projected = project_bot_ux_entry(&entry_value, &wire_id, created_at.as_deref())?;
            return Some(projected);
        }
        "shared_image" => {
            let (name, mime_type, size) = shared_image_wire_of(entry)?;
            obj.insert("type", "shared_image".into());
            obj.insert("id", wire_id.into());
            obj.insert("name", name.into());
            obj.insert("mimeType", mime_type.into());
            obj.insert("size", Value::from(size));
        }
        _ => return None,
    }
    Some(Value::Object(obj))
}

fn bot_message_status_line_for(data: &SjValue) -> String {
    // `botMessageStatusLine` over a status object.
    let bot = sv_str(data, "botName").unwrap_or("");
    let summary = sv_str(data, "summary").unwrap_or("this action");
    match sv_str(data, "outcome") {
        Some("waiting_approval") => format!("{bot} is waiting for you to approve: {summary}"),
        Some("silent") => format!("{bot} had nothing to add."),
        Some("expired") => format!("{bot} didn't answer within 30 minutes."),
        Some("gave_up") => format!("{bot} gave up: nobody approved {summary}."),
        Some("failed") => format!("{bot} couldn't answer."),
        Some("replied_while_paused") => format!("{bot} replied"),
        _ => String::new(),
    }
}

/// `projectBotSessionEntriesDetailed`.
pub fn project_bot_session_entries_detailed(
    entries: &[SjValue],
    submissions: &HashMap<String, String>,
) -> (Vec<Value>, HashMap<String, SjValue>) {
    let transcript = project_bot_transcript(entries);
    let mut output: Vec<Value> = Vec::new();
    let mut cards: HashMap<String, usize> = HashMap::new();
    let mut shared_images: HashMap<String, SjValue> = HashMap::new();
    for entry in &transcript {
        let ty = sv_str(entry, "type").unwrap_or("");
        let id = sv_str(entry, "id").unwrap_or("");
        let wire_id = wire_entry_id(id);
        if ty == "shared_image" {
            shared_images.insert(wire_id.clone(), entry.clone());
        }
        if ty == "notice" {
            if sv_str(entry, "notice") == Some("session_reset") {
                output.push(json!({ "type": "notice", "id": wire_id, "notice": "session_reset" }));
            } else {
                for index in (0..output.len()).rev() {
                    let item = &mut output[index];
                    let is_message = item.get("type").and_then(Value::as_str) == Some("message");
                    if is_message {
                        if item.get("role").and_then(Value::as_str) == Some("assistant")
                            && item.get("interrupted").and_then(Value::as_bool) != Some(true)
                            && let Some(obj) = item.as_object_mut()
                        {
                            obj.insert("interrupted", true.into());
                        }
                        break;
                    }
                }
            }
            continue;
        }
        if ty == "connect_card" {
            let card = entry.get("card").cloned().unwrap_or(SjValue::Null);
            let plugin_id = sv_str(&card, "pluginId").unwrap_or("");
            let Some(suggestion) = connection_suggestion_for(plugin_id) else { continue };
            let reason_raw = trim(sv_str(&card, "reason").unwrap_or("")).to_owned();
            let reason = wire_text(&reason_raw, 280);
            let reason = if reason.is_empty() { format!("Connect {}.", suggestion.name) } else { reason };
            let status = match sv_str(&card, "status") {
                Some("needs_access") => "pending",
                Some(v @ ("connected" | "dismissed")) => v,
                _ => "pending",
            };
            let projected = json!({
                "type": "connect_card",
                "id": wire_id,
                "pluginId": suggestion.plugin_id.as_str(),
                "name": suggestion.name.as_str(),
                "iconId": suggestion.icon_id.as_str(),
                "reason": reason,
                "status": status,
            });
            if let Some(&index) = cards.get(&suggestion.plugin_id) {
                let old_id = output[index].get("id").cloned().unwrap_or(Value::Null);
                let mut merged = projected;
                if let Some(obj) = merged.as_object_mut() {
                    obj.insert("id", old_id);
                }
                output[index] = merged;
            } else {
                cards.insert(suggestion.plugin_id.clone(), output.len());
                output.push(projected);
            }
            continue;
        }
        if let Some(projected) = project_single_session_entry(entry, submissions) {
            output.push(projected);
        }
    }
    (output, shared_images)
}

/// `projectBotSessionEntries`.
pub fn project_bot_session_entries(entries: &[SjValue], submissions: &HashMap<String, String>) -> Vec<Value> {
    project_bot_session_entries_detailed(entries, submissions).0
}

/// `botSharedImageLegacyText`.
pub fn bot_shared_image_legacy_text(name: &str) -> String {
    format!("I shared an image: {name}. Open this chat on your computer to see it.")
}

fn without_shared_image(entry: &Value) -> Value {
    if entry.get("type").and_then(Value::as_str) != Some("shared_image") {
        return entry.clone();
    }
    let id = entry.get("id").cloned().unwrap_or(Value::Null);
    let name = entry.get("name").and_then(Value::as_str).unwrap_or("image");
    json!({
        "type": "message",
        "id": id,
        "role": "assistant",
        "text": bot_shared_image_legacy_text(name),
    })
}

fn without_bot_cards(entries: &[Value]) -> Vec<Value> {
    entries
        .iter()
        .filter(|entry| {
            !matches!(entry.get("type").and_then(Value::as_str), Some("memory_update" | "routine_proposal"))
        })
        .cloned()
        .collect()
}

fn bot_ux_entry_visible(entry: Option<&Value>, audience: &Audience) -> bool {
    let Some(entry) = entry else { return true };
    match entry.get("type").and_then(Value::as_str) {
        Some("settings_change") => audience.settings_changes,
        Some("skill_proposal" | "lesson" | "memory_tidy") => audience.suggestions,
        _ => true,
    }
}

fn without_submission_id(entry: &Value) -> Value {
    if entry.get("type").and_then(Value::as_str) != Some("message") || entry.get("submissionId").is_none() {
        return entry.clone();
    }
    let mut out = entry.clone();
    if let Some(obj) = out.as_object_mut() {
        obj.remove("submissionId");
    }
    out
}

fn without_memory_text(entry: &Value) -> Value {
    if entry.get("type").and_then(Value::as_str) != Some("memory_update") || entry.get("text").is_none() {
        return entry.clone();
    }
    let mut out = entry.clone();
    if let Some(obj) = out.as_object_mut() {
        obj.remove("text");
    }
    out
}

/// `entriesFor`.
fn entries_for(entries: &[Value], audience: &Audience) -> Vec<Value> {
    let mut peered: Vec<Value> = entries
        .iter()
        .filter(|entry| audience.peers || entry.get("type").and_then(Value::as_str) != Some("peer"))
        .filter(|entry| bot_ux_entry_visible(Some(entry), audience))
        .cloned()
        .collect();
    let carded = if audience.cards { peered } else { without_bot_cards(&peered) };
    peered = if audience.images { carded } else { carded.iter().map(without_shared_image).collect() };
    let shown: Vec<Value> =
        if audience.memory_text { peered } else { peered.iter().map(without_memory_text).collect() };
    if audience.activity { shown } else { shown.iter().map(without_submission_id).collect() }
}

// ---------------------------------------------------------------------------
// Live projection helpers
// ---------------------------------------------------------------------------

fn js_string_of(value: Option<&SjValue>) -> String {
    match value {
        None | Some(SjValue::Null) => "null".to_owned(),
        Some(SjValue::Bool(b)) => b.to_string(),
        Some(SjValue::String(s)) => s.clone(),
        Some(SjValue::Number(n)) => n.to_string(),
        Some(other) => other.to_string(),
    }
}

/// `livePartialText`.
pub fn live_partial_text(docs: &HashMap<String, SjValue>) -> Option<String> {
    let live = docs.get("pi.live")?;
    let content = live.get("generation")?.get("message")?.get("content")?;
    if !content.is_array() {
        return None;
    }
    let text = text_of_content(Some(content));
    let trimmed = trim(&text);
    if trimmed.is_empty() {
        return None;
    }
    if "[SILENT]".starts_with(trimmed) {
        return None;
    }
    Some(text)
}

/// `liveRunKey`.
pub fn live_run_key(docs: &HashMap<String, SjValue>) -> Option<String> {
    let live = docs.get("pi.live")?;
    let run = live.get("run")?;
    if run.is_null() {
        return None;
    }
    let first = run.get("inputs").and_then(SjValue::as_array).and_then(|a| a.first());
    Some(js_string_of(first))
}

/// `liveQueuedInputIds`.
fn live_queued_input_ids(docs: &HashMap<String, SjValue>) -> Vec<String> {
    let Some(items) = docs.get("pi.inbox").and_then(|i| i.get("items")).and_then(SjValue::as_array) else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for item in items {
        let mode = sv_str(item, "mode");
        if mode != Some("steer") && mode != Some("followUp") {
            continue;
        }
        let id = item.get("id");
        if matches!(id, Some(SjValue::Number(_) | SjValue::String(_))) {
            ids.push(js_string_of(id));
        }
    }
    ids
}

/// A queued message from `liveQueuedMessages`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveQueuedMessage {
    pub submission_id: String,
    pub mode: String,
    pub text: String,
}

/// `liveQueuedMessages`.
pub fn live_queued_messages(docs: &HashMap<String, SjValue>, personal: &HashSet<String>) -> Vec<LiveQueuedMessage> {
    let Some(items) = docs.get("pi.inbox").and_then(|i| i.get("items")).and_then(SjValue::as_array) else {
        return Vec::new();
    };
    let mut queued = Vec::new();
    for item in items {
        let mode = sv_str(item, "mode");
        if mode != Some("steer") && mode != Some("followUp") {
            continue;
        }
        let id = item.get("id");
        if !matches!(id, Some(SjValue::Number(_) | SjValue::String(_))) {
            continue;
        }
        let submission_id = js_string_of(id);
        if !personal.contains(&submission_id) {
            continue;
        }
        let Some(content) = item.get("content") else { continue };
        if content.is_null() {
            continue;
        }
        queued.push(LiveQueuedMessage {
            submission_id,
            mode: mode.unwrap_or("followUp").to_owned(),
            text: text_of_content(Some(content)),
        });
    }
    queued
}

/// `projectBotSessionQueued`.
pub fn project_bot_session_queued(docs: &HashMap<String, SjValue>, personal: &HashSet<String>) -> Vec<Value> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut valid: Vec<Value> = Vec::new();
    for message in live_queued_messages(docs, personal) {
        let text = wire_text(&message.text, BOT_MESSAGE_MAX_CHARS);
        if trim(&text).is_empty()
            || !is_wire_submission_id(&message.submission_id)
            || !seen.insert(message.submission_id.clone())
        {
            continue;
        }
        valid.push(json!({
            "submissionId": message.submission_id,
            "mode": if message.mode == "steer" { "steer" } else { "queue" },
            "text": text,
        }));
        if valid.len() == BOT_QUEUED_MAX {
            break;
        }
    }
    oldest_that_fit(valid, MAX_QUEUED_JSON_BYTES)
}

/// `projectBotSessionPartial`.
pub fn project_bot_session_partial(docs: &HashMap<String, SjValue>) -> Option<String> {
    live_partial_text(docs).map(|text| bounded_text(&text))
}

/// `liveBotActivity`: the §5 phase from `pi.live`. Returns `(phase, app)` plus startedAt is
/// supplied by the caller.
pub fn live_bot_activity(
    entries: &[SjValue],
    docs: &HashMap<String, SjValue>,
    waiting: bool,
    stopping: bool,
    resuming: bool,
    resumed_from: Option<&str>,
    _started_at: i64,
) -> Option<(String, Option<String>)> {
    let live = docs.get("pi.live")?;
    if live.get("run").is_none_or(SjValue::is_null) {
        return None;
    }
    let at = |phase: &str| Some((phase.to_owned(), None));
    if stopping {
        return at("stopping");
    }
    if waiting {
        return at("waiting");
    }
    if resuming && resumed_from.is_some_and(|from| from == live.to_string()) {
        return at("resuming");
    }
    if live
        .get("compactions")
        .and_then(SjValue::as_array)
        .is_some_and(|items| items.iter().any(|c| c.get("blocking") == Some(&SjValue::Bool(true))))
    {
        return at("tidying");
    }
    let tools = live.get("tools").and_then(SjValue::as_array);
    let active = tools.and_then(|slots| {
        slots
            .iter()
            .rev()
            .find(|slot| sv_str(slot, "status") == Some("running"))
            .or_else(|| slots.iter().find(|slot| sv_str(slot, "status") == Some("pending")))
    });
    if let Some(slot) = active {
        let name = sv_str(slot, "name").unwrap_or("");
        let call_id = sv_str(slot, "callId").unwrap_or("");
        let args = call_arguments(entries, call_id);
        let descriptor = aiden_bot_runtime::bot_activity_detail::bot_step_descriptor(name, &args);
        let kind = match serde_json::to_value(&descriptor.kind) {
            Ok(SjValue::String(kind)) => kind,
            _ => "working".to_owned(),
        };
        let step = serde_json::to_value(&descriptor).unwrap_or(SjValue::Null);
        let app = step.get("app").and_then(SjValue::as_str).map(str::to_owned);
        return Some((kind, app));
    }
    if let Some(content) = live.get("generation").and_then(|g| g.get("message")).and_then(|m| m.get("content"))
        && !trim(&text_of_content(Some(content))).is_empty()
    {
        return at("writing");
    }
    if resuming {
        return at("resuming");
    }
    let has_content = live
        .get("generation")
        .and_then(|g| g.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(SjValue::as_array)
        .is_some_and(|a| !a.is_empty());
    if has_content {
        return at("thinking");
    }
    let answered = input_answered(entries);
    Some((if answered { "thinking" } else { "preparing" }.to_owned(), None))
}

fn input_answered(entries: &[SjValue]) -> bool {
    for entry in entries.iter().rev() {
        let kind = entry_kind(entry);
        if kind == "pi.assistant" {
            return true;
        }
        if is_bot_input_kind(kind) {
            return false;
        }
    }
    false
}

fn call_arguments(entries: &[SjValue], call_id: &str) -> SjValue {
    for entry in entries.iter().rev() {
        let Some(message) = first_message(entry) else { continue };
        if sv_str(message, "role") != Some("assistant") {
            continue;
        }
        if let Some(SjValue::Array(parts)) = message.get("content") {
            for part in parts {
                if sv_str(part, "type") == Some("toolCall") && sv_str(part, "id") == Some(call_id) {
                    return part.get("arguments").cloned().unwrap_or(SjValue::Null);
                }
            }
        }
    }
    SjValue::Null
}

// ---------------------------------------------------------------------------
// Approval / state helpers
// ---------------------------------------------------------------------------

fn is_computer_use_capability_tool(name: &str) -> bool {
    aiden_bots::tool_authority::is_computer_use_capability_tool(name)
}

fn bot_approval_offers_always(prompt: &BotApprovalPrompt) -> bool {
    !is_computer_use_capability_tool(&prompt.tool_name) && prompt.always.is_some()
}

/// `wireApproval`.
fn wire_approval(prompt: &BotApprovalPrompt) -> Value {
    let always_offered = bot_approval_offers_always(prompt);
    let always_count = prompt
        .always
        .as_ref()
        .and_then(|always| (always_offered && (3..=20).contains(&always.count)).then_some(always.count));
    let summary = {
        let text = wire_text(&prompt.summary, 2_000);
        if text.is_empty() { "Aiden needs approval.".to_owned() } else { text }
    };
    let can_allow = !is_computer_use_capability_tool(&prompt.tool_name);
    let mut input = aiden_approvals::card_model::ApprovalCardInput::new(&prompt.tool_name, &summary, can_allow);
    if always_offered {
        input.scopes = vec!["always".to_owned()];
        input.always_label = Some("Always allow this tool".to_owned());
    }
    if let Some(count) = always_count {
        input.notes = vec![format!("You’ve allowed this {count} times in the last 2 weeks.")];
    }
    input.reading = prompt.reading.as_ref().map(aj);
    input.plain_words = true;
    let card = aiden_remote_host::host_runs::card_value(&aiden_approvals::card_model::build_approval_card(&input));
    let mut obj = Object::new();
    obj.insert("waitId", prompt.wait_id.as_str().into());
    obj.insert("toolCallId", wire_text(&prompt.tool_call_id, 128).into());
    obj.insert("toolName", wire_text(&prompt.tool_name, 120).into());
    obj.insert("summary", summary.into());
    obj.insert("canAllow", can_allow.into());
    if let Some(count) = always_count {
        obj.insert("alwaysCount", Value::from(count as f64));
    }
    obj.insert("card", card);
    Value::Object(obj)
}

fn without_plain_words(card: &Value, plain_words: bool) -> Value {
    if plain_words {
        return card.clone();
    }
    let mut out = card.clone();
    if let Some(obj) = out.as_object_mut() {
        obj.remove("explanation");
        obj.remove("tags");
    }
    out
}

/// `approvalForAudience`.
fn approval_for_audience(approval: &Value, allowed: bool, cards: bool, plain_words: bool) -> Value {
    if approval.is_null() {
        return approval.clone();
    }
    let Some(obj) = approval.as_object() else { return approval.clone() };
    let mut out = Object::new();
    for (key, value) in obj {
        if key == "alwaysCount" || key == "card" {
            continue;
        }
        out.insert(key.clone(), value.clone());
    }
    if allowed && let Some(count) = obj.get("alwaysCount") {
        out.insert("alwaysCount", count.clone());
    }
    if cards && let Some(card) = obj.get("card").filter(|c| !c.is_null()) {
        let card = without_plain_words(card, plain_words);
        out.insert("card", bot_approval_card_for_audience(&card, allowed));
    }
    Value::Object(out)
}

/// `accessForAudience`.
fn access_for_audience(card: &Value, allowed: bool) -> Value {
    if card.is_null() || allowed {
        return card.clone();
    }
    let mut out = card.clone();
    if let Some(obj) = out.as_object_mut() {
        obj.remove("approvalCount");
    }
    out
}

/// `handoffForAudience`.
fn handoff_for_audience(handoff: &Value, audience: &Audience) -> Value {
    if handoff.is_null() {
        return handoff.clone();
    }
    let Some(obj) = handoff.as_object() else { return handoff.clone() };
    let mut out = Object::new();
    for (key, value) in obj {
        if key == "takesNote" || key == "onMac" {
            continue;
        }
        out.insert(key.clone(), value.clone());
    }
    if audience.notes
        && let Some(takes_note) = obj.get("takesNote")
    {
        out.insert("takesNote", takes_note.clone());
    }
    if audience.on_mac
        && let Some(on_mac) = obj.get("onMac")
    {
        out.insert("onMac", on_mac.clone());
    }
    Value::Object(out)
}

// ---------------------------------------------------------------------------
// Live projector
// ---------------------------------------------------------------------------

/// A projected hand-off: the holder's card and the legacy notice line.
#[derive(Clone)]
struct ProjectedHandoff {
    handoff: Value,
    notice: Value,
}

#[derive(Clone)]
struct ProjectedAccess {
    card: Value,
    notice: Value,
}

struct ActivityDeps {
    classify: Arc<
        dyn Fn(String, Vec<String>) -> BoxFut<'static, Result<HashMap<String, bool>, BotSessionError>> + Send + Sync,
    >,
    placed: Arc<dyn Fn(String) -> BoxFut<'static, Result<HashMap<String, String>, BotSessionError>> + Send + Sync>,
    bot_id: String,
    now: NowFn,
    run_starts: BotRunStarts,
    retry_ms: u64,
    report: Arc<dyn Fn(HostError) + Send + Sync>,
    on_retry: Arc<dyn Fn() + Send + Sync>,
}

struct ProjectorDeps {
    bot_id: String,
    idle_ms: u64,
    read_state: Arc<dyn Fn() -> BoxFut<'static, HostResult<Value>> + Send + Sync>,
    resolve_entries: Arc<dyn Fn(Vec<Value>) -> BoxFut<'static, HostResult<Vec<Value>>> + Send + Sync>,
    read_question: Arc<dyn Fn() -> Option<Value> + Send + Sync>,
    read_approval: Arc<dyn Fn() -> Option<Value> + Send + Sync>,
    activity: Option<Arc<ActivityDeps>>,
    read_handoff: Arc<dyn Fn() -> BoxFut<'static, HostResult<Option<ProjectedHandoff>>> + Send + Sync>,
    read_issues: Option<Arc<dyn Fn() -> BoxFut<'static, HostResult<(Vec<Value>, Vec<Value>)>> + Send + Sync>>,
    read_access: Arc<dyn Fn() -> BoxFut<'static, HostResult<Option<ProjectedAccess>>> + Send + Sync>,
    read_plan: Arc<dyn Fn() -> BoxFut<'static, HostResult<(Option<Value>, bool)>> + Send + Sync>,
    on_closed: Arc<dyn Fn() + Send + Sync>,
}

struct Subscriber {
    audience: Audience,
    frames: Mutex<VecDeque<String>>,
    overflowed: AtomicBool,
    wake: Arc<tokio::sync::Notify>,
}

impl Subscriber {
    fn new(audience: Audience) -> Arc<Self> {
        Arc::new(Self {
            audience,
            frames: Mutex::new(VecDeque::new()),
            overflowed: AtomicBool::new(false),
            wake: Arc::new(tokio::sync::Notify::new()),
        })
    }
    fn wake(&self) {
        self.wake.notify_waiters();
    }
}

#[derive(Clone)]
enum LegacyFrame {
    Entry(Value),
    Snapshot,
}

struct ClassifierState {
    kinds: HashMap<String, bool>,
    failing: bool,
    not_before: i64,
    closed: bool,
    armed: bool,
}

struct ProjectorInner {
    epoch: String,
    seq: u64,
    entries: Vec<Value>,
    partial: Option<String>,
    state: Value,
    question: Option<Value>,
    approval: Option<Value>,
    handoff: Option<ProjectedHandoff>,
    access_request: Option<ProjectedAccess>,
    issues: Vec<Value>,
    legacy_issues: Vec<Value>,
    plan: Option<Value>,
    activity: Option<Value>,
    queued: Vec<Value>,
    subscribers: Vec<Arc<Subscriber>>,
    view: Option<ConversationView>,
    idle_generation: u64,
    closed: bool,
    submission_of: HashMap<String, String>,
    placed_through: i64,
    placed_failing: bool,
    submissions_version: u64,
    cached_entries: Option<Vec<SjValue>>,
    cached_submissions_version: Option<u64>,
    cached_base_entries: Vec<Value>,
    has_pending_connect_card: bool,
    shared_images_entries: Option<Vec<SjValue>>,
    shared_images: HashMap<String, SjValue>,
    shared_image_bytes_cache: HashMap<String, Option<BotImageContent>>,
    previous_digests: HashMap<String, String>,
    run_started_at: i64,
    run_key: Option<String>,
    stopping: bool,
    stop_requested: bool,
    resuming: bool,
    resumed_from: Option<String>,
    resume_requested: bool,
    classifier: Option<Mutex<ClassifierState>>,
}

/// `BotLiveProjector`: one per Bot, shared by every client.
pub struct BotLiveProjector {
    deps: ProjectorDeps,
    inner: Mutex<ProjectorInner>,
    lane: tokio::sync::Mutex<()>,
    watch_stop: Mutex<Option<Arc<dyn RuntimeConversationWatch>>>,
}

impl BotLiveProjector {
    fn new(deps: ProjectorDeps) -> Arc<Self> {
        let epoch = format!("epoch_{}", uuid::Uuid::new_v4().simple());
        let classifier = deps.activity.as_ref().map(|_| {
            Mutex::new(ClassifierState {
                kinds: HashMap::new(),
                failing: false,
                not_before: 0,
                closed: false,
                armed: false,
            })
        });
        Arc::new(Self {
            deps,
            inner: Mutex::new(ProjectorInner {
                epoch,
                seq: 0,
                entries: Vec::new(),
                partial: None,
                state: json!({ "state": "idle", "interrupted": false }),
                question: None,
                approval: None,
                handoff: None,
                access_request: None,
                issues: Vec::new(),
                legacy_issues: Vec::new(),
                plan: None,
                activity: None,
                queued: Vec::new(),
                subscribers: Vec::new(),
                view: None,
                idle_generation: 0,
                closed: false,
                submission_of: HashMap::new(),
                placed_through: -1,
                placed_failing: false,
                submissions_version: 0,
                cached_entries: None,
                cached_submissions_version: None,
                cached_base_entries: Vec::new(),
                has_pending_connect_card: false,
                shared_images_entries: None,
                shared_images: HashMap::new(),
                shared_image_bytes_cache: HashMap::new(),
                previous_digests: HashMap::new(),
                run_started_at: 0,
                run_key: None,
                stopping: false,
                stop_requested: false,
                resuming: false,
                resumed_from: None,
                resume_requested: false,
                classifier,
            }),
            lane: tokio::sync::Mutex::new(()),
            watch_stop: Mutex::new(None),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ProjectorInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `epoch`.
    pub fn epoch(&self) -> String {
        self.lock().epoch.clone()
    }

    fn is_closed(&self) -> bool {
        self.lock().closed
    }

    async fn attach(self: &Arc<Self>, conversation: Arc<dyn RuntimeConversation>) -> HostResult<()> {
        let watch = conversation.watch().await.map_err(|message| HostError::msg(message))?;
        *self.watch_stop.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&watch));
        let initial = watch.value();
        let (projected_entries, _) = self.project_entries_for_view(initial.entries.clone()).await?;
        let shared_images_map = self.lock().shared_images.clone();
        let partial = project_bot_session_partial(&initial.docs);
        let state = (self.deps.read_state)().await?;
        let question = (self.deps.read_question)();
        let approval = (self.deps.read_approval)();
        let handoff = (self.deps.read_handoff)().await?;
        let access_request = (self.deps.read_access)().await?;
        let (plan, plan_pending) = (self.deps.read_plan)().await?;
        let issues = match &self.deps.read_issues {
            Some(read) => read().await.unwrap_or_else(|_| (Vec::new(), Vec::new())),
            None => (Vec::new(), Vec::new()),
        };
        self.prune_submissions(&projected_entries);
        let previous_digests: HashMap<String, String> = projected_entries
            .iter()
            .filter_map(|e| {
                let id = e.get("id").and_then(Value::as_str)?.to_owned();
                Some((id, digest_of(e)))
            })
            .collect();
        {
            let mut inner = self.lock();
            inner.view = Some(initial.clone());
            inner.entries = projected_entries.clone();
            inner.previous_digests = previous_digests;
            inner.partial = partial.clone();
            inner.state = state.clone();
            inner.question = question.clone();
            inner.approval = approval.clone();
            inner.handoff = handoff.clone();
            inner.access_request = access_request.clone();
            inner.plan = plan.clone();
            inner.issues = issues.0.clone();
            inner.legacy_issues = issues.1.clone();
        }
        let (activity, queued) = if self.deps.activity.is_some() {
            self.track_run(&json!({ "state": "idle", "interrupted": false }), &state, &initial.docs);
            let waiting = question.is_some()
                || approval.is_some()
                || handoff.is_some()
                || access_request.is_some()
                || plan_pending;
            let activity = self.derive_activity(&initial, &state, waiting);
            let queued = self.queued_for(&initial.docs).await;
            (activity, queued)
        } else {
            (None, Vec::new())
        };
        {
            let mut inner = self.lock();
            inner.shared_images = shared_images_map;
            inner.shared_images_entries = Some(initial.entries.clone());
            inner.activity = activity;
            inner.queued = queued;
        }
        let projector = Arc::clone(self);
        watch.start(Arc::new(move |view| {
            let projector = Arc::clone(&projector);
            Box::pin(async move {
                let _ = projector.advance(view).await;
            })
        }));
        let projector = Arc::clone(self);
        let watch_clone = Arc::clone(&watch);
        tokio::spawn(async move {
            watch_clone.closed().await;
            projector.close().await;
        });
        self.arm_idle();
        Ok(())
    }

    async fn advance(self: &Arc<Self>, view: ConversationView) -> HostResult<()> {
        let _lane = self.lane.lock().await;
        self.lock().view = Some(view.clone());
        self.publish(view, false).await
    }

    /// Re-project the latest view and re-read the state.
    pub async fn refresh(self: &Arc<Self>) -> HostResult<()> {
        let _lane = self.lane.lock().await;
        let view = self.lock().view.clone();
        if let Some(view) = view {
            self.publish(view, false).await?;
        }
        Ok(())
    }

    async fn note_intent(self: &Arc<Self>, intent: BotTurnIntent) -> HostResult<()> {
        let _lane = self.lane.lock().await;
        if self.deps.activity.is_none() {
            return Ok(());
        }
        {
            let mut inner = self.lock();
            match intent {
                BotTurnIntent::Stopping => inner.stop_requested = true,
                BotTurnIntent::StopCancelled => {
                    inner.stop_requested = false;
                    inner.stopping = false;
                }
                BotTurnIntent::Resuming => inner.resume_requested = true,
            }
        }
        let view = self.lock().view.clone();
        if let Some(view) = view {
            self.publish(view, false).await?;
        }
        Ok(())
    }

    fn track_run(&self, previous: &Value, next: &Value, docs: &HashMap<String, SjValue>) {
        let Some(activity) = &self.deps.activity else { return };
        let run_key = live_run_key(docs);
        let next_state = next.get("state").and_then(Value::as_str).unwrap_or("idle");
        let mut inner = self.lock();
        if next_state == "running" {
            let replaced = run_key.is_some() && inner.run_key.is_some() && run_key != inner.run_key;
            let prev_state = previous.get("state").and_then(Value::as_str).unwrap_or("idle");
            if prev_state != "running" || replaced {
                inner.stopping = false;
                inner.resuming = false;
            }
            let now = activity.now.clone();
            let started = activity.run_starts.started_at(&activity.bot_id, run_key.as_deref(), || now());
            inner.run_started_at = started;
            if inner.resume_requested {
                inner.resume_requested = false;
                inner.resuming = true;
                inner.resumed_from = docs.get("pi.live").map(serde_json::to_string).transpose().ok().flatten();
            }
            if inner.stop_requested {
                inner.stopping = true;
            }
        } else {
            inner.stopping = false;
            inner.resuming = false;
            activity.run_starts.ended(&activity.bot_id);
            if next_state != "interrupted" {
                inner.resume_requested = false;
            }
        }
        inner.stop_requested = false;
        inner.run_key = run_key;
    }

    fn derive_activity(&self, view: &ConversationView, state: &Value, waiting: bool) -> Option<Value> {
        if state.get("state").and_then(Value::as_str) != Some("running") {
            return None;
        }
        let inner = self.lock();
        let (stopping, resuming, resumed_from, started_at) =
            (inner.stopping, inner.resuming, inner.resumed_from.clone(), inner.run_started_at);
        drop(inner);
        let live = live_bot_activity(
            &view.entries,
            &view.docs,
            waiting,
            stopping,
            resuming,
            resumed_from.as_deref(),
            started_at,
        )
        .unwrap_or_else(|| ("preparing".to_owned(), None));
        if live.0 != "resuming" {
            self.lock().resuming = false;
        }
        project_bot_session_activity(&live.0, live.1.as_deref(), started_at as f64).ok()
    }

    async fn queued_for(self: &Arc<Self>, docs: &HashMap<String, SjValue>) -> Vec<Value> {
        if self.deps.activity.is_none() {
            return Vec::new();
        }
        let personal = self.classifier_personal(docs).await;
        project_bot_session_queued(docs, &personal)
    }

    async fn classifier_personal(self: &Arc<Self>, docs: &HashMap<String, SjValue>) -> HashSet<String> {
        let Some(activity) = &self.deps.activity else { return HashSet::new() };
        let ids = live_queued_input_ids(docs);
        let (unknown, now, not_before) = {
            let inner = self.lock();
            let Some(classifier) = &inner.classifier else { return HashSet::new() };
            let mut c = classifier.lock().unwrap_or_else(|e| e.into_inner());
            let id_set: HashSet<&String> = ids.iter().collect();
            c.kinds.retain(|id, _| id_set.contains(id));
            let unknown: Vec<String> = ids.iter().filter(|id| !c.kinds.contains_key(*id)).cloned().collect();
            let now = (activity.now)();
            let not_before = c.not_before;
            drop(c);
            (unknown, now, not_before)
        };
        let mut should_retry = false;
        if !unknown.is_empty() && now >= not_before {
            match (activity.classify)(activity.bot_id.clone(), unknown.clone()).await {
                Ok(answers) => {
                    let inner = self.lock();
                    if let Some(classifier) = &inner.classifier {
                        let mut c = classifier.lock().unwrap_or_else(|e| e.into_inner());
                        for id in &unknown {
                            if let Some(quiet) = answers.get(id) {
                                c.kinds.insert(id.clone(), *quiet);
                            }
                        }
                        c.failing = false;
                    }
                }
                Err(error) => {
                    let first = {
                        let inner = self.lock();
                        let Some(classifier) = &inner.classifier else { return HashSet::new() };
                        let mut c = classifier.lock().unwrap_or_else(|e| e.into_inner());
                        let first = !c.failing;
                        c.failing = true;
                        first
                    };
                    if first {
                        (activity.report)(HostError::msg(error.message));
                    }
                }
            }
            let incomplete = {
                let inner = self.lock();
                inner
                    .classifier
                    .as_ref()
                    .map(|classifier| {
                        let c = classifier.lock().unwrap_or_else(|e| e.into_inner());
                        unknown.iter().any(|id| !c.kinds.contains_key(id))
                    })
                    .unwrap_or(false)
            };
            if incomplete {
                let inner = self.lock();
                if let Some(classifier) = &inner.classifier {
                    let mut c = classifier.lock().unwrap_or_else(|e| e.into_inner());
                    c.not_before = now + activity.retry_ms as i64;
                }
                should_retry = true;
            }
        } else if !unknown.is_empty() {
            should_retry = true;
        }
        if should_retry {
            self.arm_classify_retry();
        }
        let inner = self.lock();
        let Some(classifier) = &inner.classifier else { return HashSet::new() };
        let c = classifier.lock().unwrap_or_else(|e| e.into_inner());
        ids.into_iter().filter(|id| c.kinds.get(id) == Some(&false)).collect()
    }

    fn arm_classify_retry(self: &Arc<Self>) {
        let Some(activity) = &self.deps.activity else { return };
        {
            let inner = self.lock();
            let Some(classifier) = &inner.classifier else { return };
            let mut c = classifier.lock().unwrap_or_else(|e| e.into_inner());
            if c.armed || c.closed {
                return;
            }
            c.armed = true;
        }
        let weak = Arc::downgrade(self);
        let retry_ms = activity.retry_ms;
        let now = Arc::clone(&activity.now);
        let on_retry = Arc::clone(&activity.on_retry);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(retry_ms)).await;
            let Some(projector) = weak.upgrade() else { return };
            {
                let inner = projector.lock();
                let Some(classifier) = &inner.classifier else { return };
                let mut c = classifier.lock().unwrap_or_else(|e| e.into_inner());
                c.armed = false;
                if c.closed {
                    return;
                }
                if now() < c.not_before {
                    drop(c);
                    projector.arm_classify_retry();
                    return;
                }
            }
            on_retry();
        });
    }

    async fn submissions_for(&self, entries: &[SjValue]) -> HashMap<String, String> {
        let Some(activity) = &self.deps.activity else {
            return self.lock().submission_of.clone();
        };
        {
            let inner = self.lock();
            if inner.cached_entries.as_ref() == Some(&entries.to_vec()) && !inner.placed_failing {
                return inner.submission_of.clone();
            }
        }
        let mut newest = self.lock().placed_through;
        for record in entries {
            if is_bot_input_kind(entry_kind(record))
                && let Some(id) = sv_i64(record, "id")
                && id > newest
            {
                newest = id;
            }
        }
        if newest <= self.lock().placed_through {
            return self.lock().submission_of.clone();
        }
        self.lock().placed_through = newest;
        match (activity.placed)(activity.bot_id.clone()).await {
            Ok(placed) => {
                let mut inner = self.lock();
                inner.placed_failing = false;
                for (entry_id, submission_id) in placed {
                    if is_wire_submission_id(&submission_id)
                        && inner.submission_of.get(&entry_id) != Some(&submission_id)
                    {
                        inner.submission_of.insert(entry_id, submission_id);
                        inner.submissions_version += 1;
                    }
                }
            }
            Err(error) => {
                let first = {
                    let mut inner = self.lock();
                    let first = !inner.placed_failing;
                    inner.placed_failing = true;
                    first
                };
                if first {
                    (activity.report)(HostError::msg(error.message));
                }
            }
        }
        self.lock().submission_of.clone()
    }

    async fn project_entries_for_view(&self, entries: Vec<SjValue>) -> HostResult<(Vec<Value>, bool)> {
        let submissions = self.submissions_for(&entries).await;
        let cached_case = {
            let inner = self.lock();
            if inner.cached_entries.as_ref() == Some(&entries)
                && inner.cached_submissions_version == Some(inner.submissions_version)
            {
                if !inner.has_pending_connect_card {
                    return Ok((inner.entries.clone(), true));
                }
                Some((inner.cached_base_entries.clone(), inner.entries.clone()))
            } else {
                None
            }
        };
        if let Some((base, previous)) = cached_case {
            let resolved = (self.deps.resolve_entries)(base).await?;
            let unchanged = resolved.len() == previous.len()
                && resolved.iter().zip(previous.iter()).all(|(entry, prev)| {
                    entry == prev || (entry.get("id") == prev.get("id") && digest_of(entry) == digest_of(prev))
                });
            return Ok(if unchanged { (previous, true) } else { (resolved, false) });
        }
        let (projected, shared_images) = project_bot_session_entries_detailed(&entries, &submissions);
        {
            let mut inner = self.lock();
            inner.cached_entries = Some(entries.clone());
            inner.cached_submissions_version = Some(inner.submissions_version);
            inner.cached_base_entries = projected.clone();
            inner.has_pending_connect_card = projected.iter().any(|entry| {
                entry.get("type").and_then(Value::as_str) == Some("connect_card")
                    && entry.get("status").and_then(Value::as_str) == Some("pending")
            });
            inner.shared_images_entries = Some(entries);
            inner.shared_images = shared_images;
            inner.shared_image_bytes_cache.clear();
        }
        let resolved = (self.deps.resolve_entries)(projected).await?;
        Ok((resolved, false))
    }

    fn prune_submissions(&self, entries: &[Value]) {
        let mut inner = self.lock();
        if inner.submission_of.is_empty() {
            return;
        }
        let tail = |items: &[Value]| -> Vec<String> {
            let start = items.len().saturating_sub(SESSION_MAX_ENTRIES);
            items[start..].iter().filter_map(|e| e.get("id").and_then(Value::as_str).map(str::to_owned)).collect()
        };
        let mut in_view: HashSet<String> = HashSet::new();
        for id in tail(entries) {
            in_view.insert(id);
        }
        let without_cards = without_bot_cards(entries);
        for id in tail(&without_cards) {
            in_view.insert(id);
        }
        inner.submission_of.retain(|entry_id, _| in_view.contains(&wire_entry_id(entry_id)));
    }

    /// `sharedImage(entryId)`.
    pub fn shared_image(&self, entry_id: &str) -> Option<BotImageContent> {
        let view = self.lock().view.clone()?;
        {
            let mut inner = self.lock();
            if inner.shared_images_entries.as_ref() != Some(&view.entries) {
                let mut images = HashMap::new();
                for entry in project_bot_transcript(&view.entries) {
                    if sv_str(&entry, "type") == Some("shared_image")
                        && let Some(id) = sv_str(&entry, "id")
                    {
                        images.insert(wire_entry_id(id), entry);
                    }
                }
                inner.shared_images_entries = Some(view.entries.clone());
                inner.shared_images = images;
                inner.shared_image_bytes_cache.clear();
            }
            if let Some(cached) = inner.shared_image_bytes_cache.get(entry_id) {
                return cached.clone();
            }
            let entry = inner.shared_images.get(entry_id).cloned();
            let Some(entry) = entry else {
                inner.shared_image_bytes_cache.insert(entry_id.to_owned(), None);
                return None;
            };
            let Some((_, mime, _)) = shared_image_wire_of(&entry) else {
                inner.shared_image_bytes_cache.insert(entry_id.to_owned(), None);
                return None;
            };
            let Some(bytes) = base64_decode(sv_str(&entry, "data").unwrap_or("")) else {
                inner.shared_image_bytes_cache.insert(entry_id.to_owned(), None);
                return None;
            };
            let size = sv_num(&entry, "size").unwrap_or(0.0) as usize;
            if bytes.len() != size || bytes.len() > BOT_SHARED_IMAGE_MAX_BYTES {
                inner.shared_image_bytes_cache.insert(entry_id.to_owned(), None);
                return None;
            }
            if !image_bytes_match_mime(&bytes, &mime) {
                inner.shared_image_bytes_cache.insert(entry_id.to_owned(), None);
                return None;
            }
            let result = BotImageContent { mime_type: mime, bytes };
            inner.shared_image_bytes_cache.insert(entry_id.to_owned(), Some(result.clone()));
            Some(result)
        }
    }

    /// Test seam: how many bubble tags the projector remembers.
    pub fn submission_tag_count(&self) -> usize {
        self.lock().submission_of.len()
    }

    async fn publish(self: &Arc<Self>, view: ConversationView, snapshot_changes: bool) -> HostResult<()> {
        if self.lock().closed {
            return Ok(());
        }
        let (projected_entries, unchanged) = self.project_entries_for_view(view.entries.clone()).await?;
        let partial = project_bot_session_partial(&view.docs);
        let state = match (self.deps.read_state)().await {
            Ok(state) => state,
            Err(_) => self.lock().state.clone(),
        };
        let question = (self.deps.read_question)();
        let approval = (self.deps.read_approval)();
        let handoff = (self.deps.read_handoff)().await.ok().flatten();
        let access_request = (self.deps.read_access)().await.ok().flatten();
        let (plan, plan_pending) = (self.deps.read_plan)().await.unwrap_or((None, false));
        let (issues, legacy_issues) = match &self.deps.read_issues {
            Some(read) => match read().await {
                Ok(value) => value,
                Err(_) => {
                    let inner = self.lock();
                    (inner.issues.clone(), inner.legacy_issues.clone())
                }
            },
            None => (Vec::new(), Vec::new()),
        };
        let queued = if self.deps.activity.is_some() { self.queued_for(&view.docs).await } else { Vec::new() };
        if self.lock().closed {
            return Ok(());
        }
        let mut activity: Option<Value> = None;
        if self.deps.activity.is_some() {
            let previous_state = self.lock().state.clone();
            self.track_run(&previous_state, &state, &view.docs);
            let waiting = question.is_some()
                || approval.is_some()
                || handoff.is_some()
                || access_request.is_some()
                || plan_pending;
            activity = self.derive_activity(&view, &state, waiting);
        }
        let mut rewritten = false;
        if !unchanged {
            let previous = self.lock().entries.clone();
            self.prune_submissions(&projected_entries);
            let next = projected_entries;
            let previous_by_id: HashMap<String, String> = self.lock().previous_digests.clone();
            let mut next_digests = HashMap::new();
            for entry in &next {
                if let Some(id) = entry.get("id").and_then(Value::as_str) {
                    next_digests.insert(id.to_owned(), digest_of(entry));
                }
            }
            let kept: Vec<String> = previous
                .iter()
                .filter(|e| e.get("id").and_then(Value::as_str).is_some_and(|id| next_digests.contains_key(id)))
                .filter_map(|e| e.get("id").and_then(Value::as_str).map(str::to_owned))
                .collect();
            let order: Vec<String> = next
                .iter()
                .filter(|e| e.get("id").and_then(Value::as_str).is_some_and(|id| previous_by_id.contains_key(id)))
                .filter_map(|e| e.get("id").and_then(Value::as_str).map(str::to_owned))
                .collect();
            let rewritten_now = kept.len() != previous.len()
                || kept.iter().zip(order.iter()).any(|(k, o)| k != o)
                || (snapshot_changes
                    && next.iter().any(|entry| {
                        let Some(id) = entry.get("id").and_then(Value::as_str) else { return false };
                        previous_by_id.get(id) != next_digests.get(id)
                    }));
            {
                let mut inner = self.lock();
                inner.entries = next.clone();
                inner.previous_digests = next_digests.clone();
                if rewritten_now {
                    inner.partial = partial.clone();
                    inner.state = state.clone();
                    inner.question = question.clone();
                    inner.approval = approval.clone();
                    inner.handoff = handoff.clone();
                    inner.access_request = access_request.clone();
                    inner.plan = plan.clone();
                    inner.activity = activity.clone();
                    inner.queued = queued.clone();
                    inner.issues = issues.clone();
                    inner.legacy_issues = legacy_issues.clone();
                    inner.seq += 1;
                }
            }
            if rewritten_now {
                let projector = Arc::clone(self);
                self.broadcast(&mut |audience| projector.snapshot_frame(&audience));
                return Ok(());
            }
            rewritten = false;
            for entry in &next {
                let Some(id) = entry.get("id").and_then(Value::as_str) else { continue };
                if previous_by_id.get(id) == next_digests.get(id) {
                    continue;
                }
                self.frame("entry", json!({ "entry": entry.clone() }), None);
            }
        }
        let _ = rewritten;
        {
            let mut inner = self.lock();
            if partial != inner.partial {
                inner.partial = partial.clone();
                let text = partial.clone().unwrap_or_default();
                drop(inner);
                self.frame("partial", json!({ "text": text }), None);
            }
        }
        if state != self.lock().state {
            self.lock().state = state.clone();
            self.frame("state", state.clone(), None);
        }
        {
            let current = self.lock().question.clone();
            if question.as_ref().and_then(|q| q.get("waitId")).cloned()
                != current.as_ref().and_then(|q| q.get("waitId")).cloned()
            {
                self.lock().question = question.clone();
                let value = question.clone().unwrap_or(Value::Null);
                self.frame("question", json!({ "question": value }), None);
            }
        }
        {
            let current = self.lock().approval.clone();
            if approval.as_ref().and_then(|q| q.get("waitId")).cloned()
                != current.as_ref().and_then(|q| q.get("waitId")).cloned()
            {
                self.lock().approval = approval.clone();
                let value = approval.clone().unwrap_or(Value::Null);
                self.frame("approval", json!({ "approval": value }), None);
            }
        }
        {
            let current = self.lock().handoff.clone();
            if handoff.as_ref().map(|h| key_of_value(&h.handoff)) != current.as_ref().map(|h| key_of_value(&h.handoff))
            {
                let shown = self.lock().handoff.is_some();
                let legacy = if shown {
                    Some(LegacyFrame::Snapshot)
                } else {
                    handoff.as_ref().map(|h| LegacyFrame::Entry(h.notice.clone()))
                };
                self.lock().handoff = handoff.clone();
                let value = handoff.as_ref().map(|h| h.handoff.clone()).unwrap_or(Value::Null);
                self.frame("handoff", json!({ "handoff": value }), legacy);
            }
        }
        {
            let current = self.lock().access_request.clone();
            if access_request.as_ref().map(|h| key_of_value(&h.card)) != current.as_ref().map(|h| key_of_value(&h.card))
            {
                let shown = self.lock().access_request.is_some();
                let legacy = if shown {
                    Some(LegacyFrame::Snapshot)
                } else {
                    access_request.as_ref().map(|h| LegacyFrame::Entry(h.notice.clone()))
                };
                self.lock().access_request = access_request.clone();
                let value = access_request.as_ref().map(|h| h.card.clone()).unwrap_or(Value::Null);
                self.frame("access_request", json!({ "accessRequest": value }), legacy);
            }
        }
        if plan != self.lock().plan {
            self.lock().plan = plan.clone();
            let value = plan.clone().unwrap_or(Value::Null);
            self.frame("plan", json!({ "plan": value }), None);
        }
        if activity != self.lock().activity {
            self.lock().activity = activity.clone();
            let value = activity.clone().unwrap_or(Value::Null);
            self.frame("activity", json!({ "activity": value }), None);
        }
        if queued != self.lock().queued {
            self.lock().queued = queued.clone();
            self.frame("queued", json!({ "queued": queued }), None);
        }
        {
            let changed = {
                let inner = self.lock();
                issues != inner.issues || legacy_issues != inner.legacy_issues
            };
            if changed {
                let mut inner = self.lock();
                inner.issues = issues.clone();
                inner.legacy_issues = legacy_issues;
                drop(inner);
                self.frame("issues", json!({ "issues": issues }), None);
            }
        }
        Ok(())
    }

    fn frame(&self, event_type: &str, payload: Value, legacy: Option<LegacyFrame>) {
        let (epoch, seq, bot_id, state) = {
            let mut inner = self.lock();
            inner.seq += 1;
            (inner.epoch.clone(), inner.seq, self.deps.bot_id.clone(), inner.state.clone())
        };
        let mut data = Object::new();
        data.insert("protocolVersion", Value::from(PROTOCOL_VERSION));
        data.insert("botId", bot_id.into());
        data.insert("epoch", epoch.as_str().into());
        data.insert("seq", Value::from(seq as f64));
        data.insert("type", event_type.into());
        data.insert("payload", payload.clone());
        let data = Value::Object(data);
        let id = format!("{epoch}:{seq}");
        let text = sse_frame(Some(&id), event_type, &data);
        let payload_obj = payload.as_object();
        let entry = if event_type == "entry" { payload_obj.and_then(|p| p.get("entry")).cloned() } else { None };
        let card = event_type == "entry"
            && entry
                .as_ref()
                .and_then(|e| e.get("type"))
                .and_then(Value::as_str)
                .is_some_and(|t| matches!(t, "memory_update" | "routine_proposal"));
        let activity_only = matches!(event_type, "activity" | "queued");
        let handoff_only = event_type == "handoff";
        let access_only = event_type == "access_request";
        let issues_only = event_type == "issues";
        let bare = entry.as_ref().map(without_submission_id);
        let untagged = match (&entry, &bare) {
            (Some(entry), Some(bare)) if bare != entry => {
                let mut d = data.clone();
                if let Some(obj) = d.as_object_mut() {
                    obj.insert("type", "entry".into());
                    obj.insert("payload", json!({ "entry": bare.clone() }));
                }
                sse_frame(Some(&id), "entry", &d)
            }
            _ => text.clone(),
        };
        let image_line = entry.as_ref().and_then(|entry| {
            (entry.get("type").and_then(Value::as_str) == Some("shared_image")).then(|| {
                let mut d = data.clone();
                if let Some(obj) = d.as_object_mut() {
                    obj.insert("type", "entry".into());
                    obj.insert("payload", json!({ "entry": without_shared_image(entry) }));
                }
                sse_frame(Some(&id), "entry", &d)
            })
        });
        let memory_line = entry.as_ref().and_then(|entry| {
            (entry.get("type").and_then(Value::as_str) == Some("memory_update") && entry.get("text").is_some()).then(
                || {
                    let mut d = data.clone();
                    if let Some(obj) = d.as_object_mut() {
                        obj.insert("type", "entry".into());
                        obj.insert("payload", json!({ "entry": without_memory_text(entry) }));
                    }
                    sse_frame(Some(&id), "entry", &d)
                },
            )
        });
        let projector = self;
        let mut rendered: HashMap<String, String> = HashMap::new();
        let subscribers: Vec<Arc<Subscriber>> = {
            let inner = self.lock();
            inner.subscribers.clone()
        };
        for subscriber in subscribers {
            let audience = &subscriber.audience;
            let no_op = |audience: &Audience| {
                let view = state_view_for_audience(&state, BotHandoffAudience { handoffs: audience.handoffs });
                let mut d = data.clone();
                if let Some(obj) = d.as_object_mut() {
                    obj.insert("type", "state".into());
                    obj.insert("payload", view);
                }
                sse_frame(Some(&id), "state", &d)
            };
            let entry_ref = entry.as_ref();
            let frame_text = if (card && !audience.cards) || (activity_only && !audience.activity) {
                no_op(audience)
            } else if entry_ref.and_then(|e| e.get("type")).and_then(Value::as_str) == Some("peer") && !audience.peers {
                no_op(audience)
            } else if !bot_ux_entry_visible(entry_ref, audience) {
                no_op(audience)
            } else if event_type == "approval" {
                let approval = payload_obj.and_then(|p| p.get("approval")).cloned().unwrap_or(Value::Null);
                let shown = approval_for_audience(
                    &approval,
                    audience.allowed,
                    audience.approval_cards,
                    audience.approval_plain_words,
                );
                let mut d = data.clone();
                if let Some(obj) = d.as_object_mut() {
                    obj.insert("type", "approval".into());
                    obj.insert("payload", json!({ "approval": shown }));
                }
                sse_frame(Some(&id), "approval", &d)
            } else if event_type == "access_request" && audience.access_requests {
                let card = payload_obj.and_then(|p| p.get("accessRequest")).cloned().unwrap_or(Value::Null);
                let shown = access_for_audience(&card, audience.allowed);
                let mut d = data.clone();
                if let Some(obj) = d.as_object_mut() {
                    obj.insert("type", "access_request".into());
                    obj.insert("payload", json!({ "accessRequest": shown }));
                }
                sse_frame(Some(&id), "access_request", &d)
            } else if event_type == "plan" && !audience.plans {
                no_op(audience)
            } else if issues_only && !audience.issues {
                no_op(audience)
            } else if issues_only && !audience.access_requests {
                let inner = self.lock();
                let issues = if audience.access_requests { &inner.issues } else { &inner.legacy_issues };
                let mut d = data.clone();
                if let Some(obj) = d.as_object_mut() {
                    obj.insert("type", "issues".into());
                    obj.insert("payload", json!({ "issues": issues.clone() }));
                }
                sse_frame(Some(&id), "issues", &d)
            } else if access_only && !audience.access_requests {
                match &legacy {
                    Some(LegacyFrame::Snapshot) => projector.snapshot_frame(audience),
                    Some(LegacyFrame::Entry(entry)) => {
                        let mut d = data.clone();
                        if let Some(obj) = d.as_object_mut() {
                            obj.insert("type", "entry".into());
                            obj.insert("payload", json!({ "entry": entry.clone() }));
                        }
                        sse_frame(Some(&id), "entry", &d)
                    }
                    None => no_op(audience),
                }
            } else if let Some(line) = &image_line
                && !audience.images
            {
                line.clone()
            } else if let Some(line) = &memory_line
                && !audience.memory_text
            {
                line.clone()
            } else if handoff_only && !audience.handoffs {
                match &legacy {
                    Some(LegacyFrame::Snapshot) => projector.snapshot_frame(audience),
                    Some(LegacyFrame::Entry(entry)) => {
                        let mut d = data.clone();
                        if let Some(obj) = d.as_object_mut() {
                            obj.insert("type", "entry".into());
                            obj.insert("payload", json!({ "entry": entry.clone() }));
                        }
                        sse_frame(Some(&id), "entry", &d)
                    }
                    None => no_op(audience),
                }
            } else if handoff_only {
                let handoff = payload_obj.and_then(|p| p.get("handoff")).cloned().unwrap_or(Value::Null);
                let shown = handoff_for_audience(&handoff, audience);
                if shown == handoff {
                    text.clone()
                } else {
                    let mut d = data.clone();
                    if let Some(obj) = d.as_object_mut() {
                        obj.insert("type", "handoff".into());
                        obj.insert("payload", json!({ "handoff": shown }));
                    }
                    sse_frame(Some(&id), "handoff", &d)
                }
            } else if event_type == "state" && !audience.handoffs {
                let payload_state = payload.clone();
                let shown = state_view_for_audience(&payload_state, BotHandoffAudience { handoffs: audience.handoffs });
                if shown == payload_state {
                    text.clone()
                } else {
                    let mut d = data.clone();
                    if let Some(obj) = d.as_object_mut() {
                        obj.insert("type", "state".into());
                        obj.insert("payload", shown);
                    }
                    sse_frame(Some(&id), "state", &d)
                }
            } else if audience.activity {
                text.clone()
            } else {
                untagged.clone()
            };
            {
                let mut frames = subscriber.frames.lock().unwrap_or_else(|e| e.into_inner());
                if frames.len() >= MAX_PENDING_FRAMES {
                    subscriber.overflowed.store(true, Ordering::SeqCst);
                } else {
                    frames.push_back(frame_text);
                }
            }
            subscriber.wake();
        }
        let _ = &mut rendered;
    }

    fn broadcast(&self, render: &mut dyn FnMut(Audience) -> String) {
        let subscribers = self.lock().subscribers.clone();
        for subscriber in subscribers {
            if subscriber.frames.lock().unwrap_or_else(|e| e.into_inner()).len() >= MAX_PENDING_FRAMES {
                subscriber.overflowed.store(true, Ordering::SeqCst);
            } else {
                let text = render(subscriber.audience);
                subscriber.frames.lock().unwrap_or_else(|e| e.into_inner()).push_back(text);
            }
            subscriber.wake();
        }
    }

    fn issues_for<'a>(&'a self, inner: &'a ProjectorInner, audience: &Audience) -> &'a Vec<Value> {
        if audience.access_requests { &inner.issues } else { &inner.legacy_issues }
    }

    /// The session as one device sees it, inside the snapshot budget.
    pub fn snapshot(&self, audience: &Audience) -> Value {
        let inner = self.lock();
        let bot_id = self.deps.bot_id.clone();
        let show_activity = audience.activity && self.deps.activity.is_some();
        let state = state_view_for_audience(&inner.state, BotHandoffAudience { handoffs: audience.handoffs });
        let handoff = inner.handoff.as_ref().map(|h| handoff_for_audience(&h.handoff, audience)).unwrap_or(Value::Null);
        let issues_value = Value::Array(self.issues_for(&inner, audience).clone());
        let approval = inner
            .approval
            .as_ref()
            .map(|a| approval_for_audience(a, audience.allowed, audience.approval_cards, audience.approval_plain_words))
            .unwrap_or(Value::Null);
        let access_card = inner
            .access_request
            .as_ref()
            .map(|a| access_for_audience(&a.card, audience.allowed))
            .unwrap_or(Value::Null);
        let question_value = inner.question.clone().unwrap_or(Value::Null);
        let plan_value = inner.plan.clone().unwrap_or(Value::Null);
        let activity_value = inner.activity.clone().unwrap_or(Value::Null);
        let mut used = 2
            + member_bytes("botId", &bot_id.as_str().into())
            + member_bytes("epoch", &inner.epoch.as_str().into())
            + member_bytes("seq", &Value::from(inner.seq as f64));
        if let Some(state_obj) = state.as_object() {
            for (key, value) in state_obj {
                used += member_bytes(key, value);
            }
        }
        used += member_bytes("question", &question_value);
        used += member_bytes("approval", &approval);
        if audience.handoffs {
            used += member_bytes("handoff", &handoff);
        }
        if audience.issues {
            used += member_bytes("issues", &issues_value);
        }
        if audience.access_requests {
            used += member_bytes("accessRequest", &access_card);
        }
        if audience.plans {
            used += member_bytes("plan", &plan_value);
        }
        if show_activity {
            used += member_bytes("activity", &activity_value);
        }
        let mut partial = None;
        if let Some(this_partial) = &inner.partial {
            let budget = SNAPSHOT_BUDGET_BYTES.saturating_sub(used + member_bytes("partial", &Value::from("")));
            let cut = tail_within_json_bytes(this_partial, budget);
            used += member_bytes("partial", &cut.as_str().into());
            partial = Some(cut);
        }
        let mut queued_value: Option<Vec<Value>> = None;
        if show_activity {
            let empty_queued: Value = Value::Array(Vec::new());
            let array_budget = SNAPSHOT_BUDGET_BYTES.saturating_sub(used + member_bytes("queued", &empty_queued)) + 2;
            let kept = oldest_that_fit(inner.queued.clone(), MAX_QUEUED_JSON_BYTES.min(array_budget));
            let kept_value = Value::Array(kept.clone());
            used += member_bytes("queued", &kept_value);
            queued_value = Some(kept);
        }
        let empty_entries: Value = Value::Array(Vec::new());
        let transcript_budget = SNAPSHOT_BUDGET_BYTES.saturating_sub(
            used + member_bytes("entries", &empty_entries) + member_bytes("hasOlder", &Value::from(false)),
        ) + 2;
        let mut shown = entries_for(&inner.entries, audience);
        if !audience.handoffs
            && let Some(handoff) = &inner.handoff
        {
            shown.push(handoff.notice.clone());
        }
        if !audience.access_requests
            && let Some(access) = &inner.access_request
        {
            shown.push(access.notice.clone());
        }
        let (entries, has_older) = windowed(shown, transcript_budget, SESSION_MAX_ENTRIES as u32);
        let mut out = Object::new();
        out.insert("botId", bot_id.into());
        out.insert("epoch", inner.epoch.as_str().into());
        out.insert("seq", Value::from(inner.seq as f64));
        if let Some(state_obj) = state.as_object() {
            for (key, value) in state_obj {
                out.insert(key.clone(), value.clone());
            }
        }
        if let Some(partial) = partial {
            out.insert("partial", partial.into());
        }
        out.insert("entries", Value::Array(entries));
        out.insert("hasOlder", has_older.into());
        out.insert("question", question_value);
        out.insert("approval", approval);
        if show_activity {
            out.insert("activity", activity_value);
            out.insert("queued", Value::Array(queued_value.unwrap_or_default()));
        }
        if audience.handoffs {
            out.insert("handoff", handoff);
        }
        if audience.issues {
            out.insert("issues", issues_value);
        }
        if audience.access_requests {
            out.insert("accessRequest", access_card);
        }
        if audience.plans {
            out.insert("plan", plan_value);
        }
        let built = Value::Object(out);
        parse_bot_session(&built).unwrap_or(built)
    }

    /// `olderEntries`.
    pub fn older_entries(&self, audience: &Audience, before: &str, limit: u32) -> Option<(Vec<Value>, bool)> {
        let inner = self.lock();
        let shown = entries_for(&inner.entries, audience);
        let index = shown.iter().position(|entry| entry.get("id").and_then(Value::as_str) == Some(before))?;
        let slice = shown[..index].to_vec();
        Some(windowed(slice, MAX_SESSION_JSON_BYTES, limit))
    }

    /// `snapshotFrame`.
    pub fn snapshot_frame(&self, audience: &Audience) -> String {
        let session = self.snapshot(audience);
        let epoch = session.get("epoch").and_then(Value::as_str).unwrap_or("").to_owned();
        let seq = session.get("seq").and_then(Value::as_f64).unwrap_or(0.0) as u64;
        let bot_id = session.get("botId").cloned().unwrap_or(Value::Null);
        let id = format!("{epoch}:{seq}");
        let data = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "botId": bot_id,
            "epoch": epoch,
            "seq": seq as f64,
            "type": "snapshot",
            "payload": { "session": session },
        });
        sse_frame(Some(&id), "snapshot", &data)
    }

    fn subscribe(self: &Arc<Self>, subscriber: Arc<Subscriber>) -> Subscription {
        {
            let mut inner = self.lock();
            inner.idle_generation += 1;
            inner.subscribers.push(Arc::clone(&subscriber));
        }
        let projector = Arc::clone(self);
        Subscription::new(move || {
            let mut inner = projector.lock();
            inner.subscribers.retain(|s| !Arc::ptr_eq(s, &subscriber));
            drop(inner);
            projector.arm_idle();
        })
    }

    fn arm_idle(self: &Arc<Self>) {
        let (generation, should_arm, idle_ms) = {
            let mut inner = self.lock();
            inner.idle_generation += 1;
            (inner.idle_generation, !inner.closed && inner.subscribers.is_empty(), self.deps.idle_ms)
        };
        if !should_arm {
            return;
        }
        let projector = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(idle_ms)).await;
            let generation_now = {
                let inner = projector.lock();
                if inner.closed || !inner.subscribers.is_empty() || inner.idle_generation != generation {
                    return;
                }
                inner.idle_generation
            };
            let _ = generation_now;
            projector.close().await;
        });
    }

    /// `refreshCards`.
    pub async fn refresh_cards(self: &Arc<Self>) -> HostResult<()> {
        let _lane = self.lane.lock().await;
        let view = {
            let inner = self.lock();
            if inner.closed { None } else { inner.view.clone() }
        };
        if let Some(view) = view {
            self.lock().cached_entries = None;
            self.publish(view, true).await?;
        }
        Ok(())
    }

    /// `close`.
    pub async fn close(self: &Arc<Self>) {
        let already = {
            let mut inner = self.lock();
            if inner.closed {
                return;
            }
            inner.closed = true;
            if let Some(classifier) = &inner.classifier {
                classifier.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
            }
            inner.idle_generation += 1;
            false
        };
        let _ = already;
        self.frame("closed", json!({}), None);
        (self.deps.on_closed)();
        let watch = self.watch_stop.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(watch) = watch {
            let _ = watch.stop().await;
        }
    }
}

fn value_noop(value: Value) -> Value {
    value
}

fn key_of_value(value: &Value) -> Option<String> {
    value.get("waitId").and_then(Value::as_str).map(str::to_owned)
}

fn digest_of(entry: &Value) -> String {
    aiden_json::to_string(&without_submission_id(entry))
}

fn sse_frame(id: Option<&str>, event: &str, data: &Value) -> String {
    let id_line = match id {
        Some(id) => format!("id: {id}\n"),
        None => String::new(),
    };
    format!("{id_line}event: {event}\ndata: {}\n\n", aiden_json::to_string(data))
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.decode(text).ok()
}

fn image_bytes_match_mime(bytes: &[u8], mime: &str) -> bool {
    match mime {
        "image/png" => bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
        "image/jpeg" => bytes.starts_with(&[0xFF, 0xD8, 0xFF]),
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Session service
// ---------------------------------------------------------------------------

fn map_session_error(error: BotSessionError, handoffs: bool) -> HostError {
    match error.reason.as_str() {
        "bot_missing" | "bot_deleted" => service_error(ErrorCode::NotFound, "This Bot no longer exists.", 404),
        "access_changed" => service_error(ErrorCode::CapabilityDenied, error.message, 403),
        "paused_by_person" => {
            if handoffs {
                service_error(ErrorCode::BotPaused, error.message, 409)
            } else {
                service_error(ErrorCode::OperationStale, error.message, 409)
            }
        }
        "needs_model" | "model_error" | "unavailable" | "bot_paused" | "spending_limit" | "spending_unconfirmed" => {
            service_error(ErrorCode::OperationStale, error.message, 409)
        }
        _ => HostError::msg(error.message),
    }
}

fn refused_before_running(reason: &str) -> bool {
    matches!(
        reason,
        "needs_model"
            | "model_error"
            | "unavailable"
            | "bot_paused"
            | "paused_by_person"
            | "spending_limit"
            | "spending_unconfirmed"
    )
}

fn action_failed(error: HostError) -> BotsActionError {
    BotsActionError::Failed(super::service::BotServiceError::Host(error))
}

fn runtime_error_action(error: BotSessionError, handoffs: bool) -> BotsActionError {
    let mapped = map_session_error(error.clone(), handoffs);
    if refused_before_running(&error.reason) { BotsActionError::NotExecuted(mapped) } else { action_failed(mapped) }
}

fn action_refuse(error: HostError) -> BotsActionError {
    answer_refuse(error)
}

fn answer_refuse(error: HostError) -> BotsActionError {
    if error.code().is_some() { BotsActionError::NotExecuted(error) } else { action_failed(error) }
}

fn handoff_expired() -> HostError {
    service_error(ErrorCode::HandoffExpired, "This hand-off is no longer waiting.", 409)
}

const SKILL_GONE: &str = "This skill suggestion is no longer available.";
const LESSON_GONE: &str = "This lesson is no longer waiting for an answer.";

struct CursorControl {
    closed: AtomicBool,
    notify: Arc<tokio::sync::Notify>,
    close_fn: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl CursorControl {
    fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(f) = self.close_fn.lock().unwrap_or_else(|e| e.into_inner()).take() {
            f();
        }
        self.notify.notify_waiters();
    }
}

struct BotSessionCursor {
    subscriber: Arc<Subscriber>,
    control: Arc<CursorControl>,
    epoch: String,
    ended: bool,
    notify: Arc<tokio::sync::Notify>,
}

impl SseCursor for BotSessionCursor {
    fn pull(&mut self) -> aiden_remote_host::streams::service::Pull {
        use aiden_remote_host::streams::service::Pull;
        if self.subscriber.overflowed.load(Ordering::SeqCst) {
            return Pull::Abort;
        }
        let frames: Vec<String> = {
            let mut queue = self.subscriber.frames.lock().unwrap_or_else(|e| e.into_inner());
            queue.drain(..).collect()
        };
        if frames.is_empty() {
            if self.control.closed.load(Ordering::SeqCst) || self.ended {
                return Pull::End;
            }
            return Pull::Wait;
        }
        let prefix = format!("id: {}:", self.epoch);
        let ended =
            self.ended || frames.iter().any(|frame| frame.starts_with(&prefix) && frame.contains("\nevent: closed\n"));
        if ended {
            self.ended = true;
        }
        Pull::Frames(frames)
    }

    fn changed(&mut self) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send + '_>> {
        Box::pin(async move {
            loop {
                let notified = self.notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                let has_frames = !self.subscriber.frames.lock().unwrap_or_else(|e| e.into_inner()).is_empty();
                if has_frames || self.subscriber.overflowed.load(Ordering::SeqCst) || self.ended {
                    return true;
                }
                if self.control.closed.load(Ordering::SeqCst) {
                    return false;
                }
                notified.await;
            }
        })
    }

    fn close(&mut self, _finished: bool) {
        self.control.close();
    }
}

struct SessionInner {
    options: AidenRemoteBotSessionOptions,
    projectors: Mutex<HashMap<String, Arc<BotLiveProjector>>>,
    projector_create: tokio::sync::Mutex<()>,
    subscriptions: Mutex<HashMap<String, Vec<Arc<CursorControl>>>>,
    answered_approvals: Mutex<VecDeque<String>>,
    run_starts: BotRunStarts,
    stops: Mutex<Vec<Subscription>>,
}

/// `AidenRemoteBotSessionService`.
#[derive(Clone)]
pub struct AidenRemoteBotSessionService {
    inner: Arc<SessionInner>,
}

impl AidenRemoteBotSessionService {
    /// Build the session service over its ports and register the change listeners.
    pub fn new(options: AidenRemoteBotSessionOptions) -> Self {
        let run_starts = options.run_starts.clone().unwrap_or_default();
        let inner = Arc::new(SessionInner {
            options,
            projectors: Mutex::new(HashMap::new()),
            projector_create: tokio::sync::Mutex::new(()),
            subscriptions: Mutex::new(HashMap::new()),
            answered_approvals: Mutex::new(VecDeque::new()),
            run_starts,
            stops: Mutex::new(Vec::new()),
        });
        let weak = Arc::downgrade(&inner);
        let refresh = Arc::new(move |bot_id: &str| {
            let weak = weak.clone();
            let bot_id = bot_id.to_owned();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let Some(inner) = weak.upgrade() else { return };
                    let projector = inner.projectors.lock().unwrap_or_else(|e| e.into_inner()).get(&bot_id).cloned();
                    if let Some(projector) = projector {
                        let _ = projector.refresh().await;
                    }
                });
            }
        });
        let mut stops = Vec::new();
        let opts = inner.options.clone();
        if let Some(questions) = &opts.questions {
            let listener = Arc::clone(&refresh);
            let sub = questions.on_change(Arc::new(move |bot_id| listener(bot_id)));
            stops.push(sub);
        }
        if let Some(approvals) = &opts.approvals {
            let listener = Arc::clone(&refresh);
            let sub = approvals.on_change(Arc::new(move |bot_id| listener(bot_id)));
            stops.push(sub);
        }
        if let Some(handoffs) = &opts.handoffs {
            let listener = Arc::clone(&refresh);
            let sub = handoffs.on_change(Arc::new(move |bot_id| listener(bot_id)));
            stops.push(sub);
        }
        if let Some(access) = &opts.access_requests {
            let listener = Arc::clone(&refresh);
            let sub = access.on_change(Arc::new(move |bot_id| listener(bot_id)));
            stops.push(sub);
        }
        if let Some(plans) = &opts.plans {
            let listener = Arc::clone(&refresh);
            let sub = plans.on_change(Arc::new(move |bot_id| listener(bot_id)));
            stops.push(sub);
        }
        if let Some(issues) = &opts.issues {
            let listener = Arc::clone(&refresh);
            let sub = issues.on_change(Arc::new(move |bot_id| listener(bot_id)));
            stops.push(sub);
        }
        if let Some(state_changes) = &opts.state_changes {
            let listener = Arc::clone(&refresh);
            let sub = state_changes(Arc::new(move |bot_id| listener(bot_id)));
            stops.push(sub);
        }
        if opts.turn_intents.is_some()
            && opts.bots.supports_chat_activity()
            && let Some(intents) = &opts.turn_intents
        {
            let weak = Arc::downgrade(&inner);
            let sub = intents.on_intent(Arc::new(move |bot_id, intent| {
                let weak = weak.clone();
                let bot_id = bot_id.to_owned();
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        let Some(inner) = weak.upgrade() else { return };
                        let projector =
                            inner.projectors.lock().unwrap_or_else(|e| e.into_inner()).get(&bot_id).cloned();
                        if let Some(projector) = projector {
                            let _ = projector.note_intent(intent).await;
                        }
                    });
                }
            }));
            stops.push(sub);
        }
        inner.stops.lock().unwrap_or_else(|e| e.into_inner()).extend(stops);
        Self { inner }
    }

    fn options(&self) -> &AidenRemoteBotSessionOptions {
        &self.inner.options
    }

    fn now_ms(&self) -> i64 {
        match &self.options().now {
            Some(now) => now(),
            None => aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()),
        }
    }

    /// `supportsRoutines`.
    pub fn supports_routines(&self) -> bool {
        self.options().routines.is_some()
    }
    /// `supportsPresets`.
    pub fn supports_presets(&self) -> bool {
        self.options().presets.is_some()
    }
    /// `supportsConnectionRequests`.
    pub fn supports_connection_requests(&self) -> bool {
        self.options().connection_requested.is_some()
    }
    /// `supportsMemory`.
    pub fn supports_memory(&self) -> bool {
        self.options().memory.is_some()
    }
    /// `supportsActivity`.
    pub fn supports_activity(&self) -> bool {
        self.options().turn_intents.is_some() && self.options().bots.supports_chat_activity()
    }
    /// `supportsPlans`.
    pub fn supports_plans(&self) -> bool {
        self.options().plans.is_some()
    }
    /// `supportsAccessRequests`.
    pub fn supports_access_requests(&self) -> bool {
        self.options().access_requests.is_some() && self.options().answer_access_request.is_some()
    }
    /// `supportsHandoffs`.
    pub fn supports_handoffs(&self) -> bool {
        self.options().handoffs.is_some() && self.options().open_handoff_on_mac.is_some()
    }
    /// `supportsSharedImages`.
    pub fn supports_shared_images(&self) -> bool {
        true
    }
    /// `supportsAttachments`.
    pub fn supports_attachments(&self) -> bool {
        self.options().attachments.is_some()
    }
    /// `supportsIssues`.
    pub fn supports_issues(&self) -> bool {
        self.options().issues.is_some()
    }
    /// `supportsProactive`.
    pub fn supports_proactive(&self) -> bool {
        self.options().proposals.is_some()
            && self.options().routine_notifications.is_some()
            && self.options().routines.is_some()
    }
    /// `supportsSettingsChanges`.
    pub fn supports_settings_changes(&self) -> bool {
        self.options().settings_changes.is_some()
    }
    /// `supportsSuggestions`.
    pub fn supports_suggestions(&self) -> bool {
        self.options().suggestions.is_some()
    }
    /// `supportsTemplates`.
    pub fn supports_templates(&self) -> bool {
        self.options().presets.as_ref().is_some_and(|p| p.preset_bots().is_some())
    }

    fn audience(&self, options: AudienceOptions) -> Audience {
        Audience {
            cards: options.cards,
            activity: options.activity && self.supports_activity(),
            handoffs: options.handoffs && self.supports_handoffs(),
            notes: options.handoffs && options.handoff_notes && self.supports_handoffs(),
            on_mac: options.handoffs && options.handoff_on_mac && self.supports_handoffs(),
            images: options.images,
            issues: options.issues && self.supports_issues(),
            peers: options.peers,
            access_requests: options.access_requests && self.supports_access_requests(),
            plans: options.plans && self.supports_plans(),
            allowed: options.allowed,
            approval_cards: options.approval_cards,
            approval_plain_words: options.approval_cards && options.approval_plain_words,
            settings_changes: options.settings_changes && self.options().settings_changes.is_some(),
            suggestions: options.suggestions && self.options().suggestions.is_some(),
            memory_text: options.cards && options.memory_text,
        }
    }

    fn notify_bots_changed(&self, bot_id: Option<&str>) {
        if let Some(notify) = &self.options().notify_bots_changed {
            notify(bot_id);
        }
    }

    async fn state_view(&self, bot_id: &str) -> HostResult<Value> {
        let runtime = (self.options().runtime)().await?;
        let state = runtime.state(bot_id.to_owned()).await.map_err(|e| map_session_error(e, true))?;
        Ok(project_bot_session_state(&state, BotHandoffAudience { handoffs: true }))
    }

    fn question_value(&self, bot_id: &str) -> Option<Value> {
        let questions = self.options().questions.clone()?;
        let prompt = questions.pending(Some(bot_id)).into_iter().next()?;
        let questions_json: Vec<SjValue> = prompt
            .questions
            .iter()
            .map(|q| {
                serde_json::json!({
                    "question": q.question.as_str(),
                    "header": q.header.as_str(),
                    "multiSelect": q.multi_select,
                    "options": q.options.iter().map(|o| serde_json::json!({
                        "label": o.label.as_str(), "description": o.description.as_str(),
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        let raw = serde_json::json!({
            "waitId": prompt.wait_id.as_str(),
            "toolCallId": prompt.tool_call_id.as_str(),
            "questions": questions_json,
        });
        Some(aj(&raw))
    }

    fn approval_value(&self, bot_id: &str) -> Option<Value> {
        let approvals = self.options().approvals.clone()?;
        let prompt = approvals.pending(Some(bot_id)).into_iter().next()?;
        Some(wire_approval(&prompt))
    }

    async fn handoff_of(&self, bot_id: &str) -> HostResult<Option<ProjectedHandoff>> {
        let Some(handoffs) = &self.options().handoffs else { return Ok(None) };
        let Some(prompt) = handoffs.pending(Some(bot_id)).into_iter().next() else { return Ok(None) };
        let server_prompt = runtime_handoff_to_server(&prompt);
        let handoff = match to_remote_bot_handoff(&server_prompt) {
            Ok(handoff) => handoff,
            Err(_) => return Ok(None),
        };
        let name = self.options().bots.bot(bot_id.to_owned()).await.ok().map(|bot| bot.name).unwrap_or_default();
        let notice = legacy_handoff_notice(&name, &server_prompt);
        Ok(Some(ProjectedHandoff { handoff, notice }))
    }

    async fn access_request_of(&self, bot_id: &str) -> HostResult<Option<ProjectedAccess>> {
        if !self.supports_access_requests() {
            return Ok(None);
        }
        let access = self.options().access_requests.clone().expect("checked");
        let Some(prompt) = access.pending(Some(bot_id)).into_iter().next() else { return Ok(None) };
        let raw = prompt.to_value();
        let mut fields = serde_json::Map::new();
        for key in ["waitId", "target", "label", "why", "choices", "place", "approvalCount"] {
            if let Some(value) = raw.get(key) {
                fields.insert(key.to_owned(), value.clone());
            }
        }
        let card = parse_or_invalid(
            parse_bot_access_request(&aj(&SjValue::Object(fields))),
            "The access request is invalid.",
        )?;
        let name = self.options().bots.bot(bot_id.to_owned()).await?.name;
        let wait_id = card.get("waitId").and_then(Value::as_str).unwrap_or("");
        let label = card.get("label").and_then(Value::as_str).unwrap_or("");
        let notice = json!({
            "type": "message",
            "id": format!("access-notice:{wait_id}"),
            "role": "assistant",
            "text": format!("{name} needs you on your computer: allow access to {label}"),
        });
        Ok(Some(ProjectedAccess { card, notice }))
    }

    async fn issues_of(&self, bot_id: &str) -> (Vec<Value>, Vec<Value>) {
        let Some(issues) = &self.options().issues else { return (Vec::new(), Vec::new()) };
        match issues.list(bot_id.to_owned()).await {
            Ok(rows) => (to_remote_bot_issues(&rows, true), to_remote_bot_issues(&rows, false)),
            Err(_) => (Vec::new(), Vec::new()),
        }
    }

    async fn resolve_cards(&self, bot_id: &str, entries: Vec<Value>) -> HostResult<Vec<Value>> {
        let Some(resolve) = self.options().connect_card_status.clone() else { return Ok(entries) };
        let mut out = Vec::with_capacity(entries.len());
        for entry in entries {
            let is_pending_card = entry.get("type").and_then(Value::as_str) == Some("connect_card")
                && entry.get("status").and_then(Value::as_str) == Some("pending");
            if !is_pending_card {
                out.push(entry);
                continue;
            }
            let plugin_id = entry.get("pluginId").and_then(Value::as_str).unwrap_or("").to_owned();
            let reason = entry.get("reason").and_then(Value::as_str).unwrap_or("").to_owned();
            let current = entry.get("status").and_then(Value::as_str).unwrap_or("pending").to_owned();
            let resolved = resolve(bot_id.to_owned(), plugin_id, reason, current.clone())
                .await
                .map(|status| if status == "needs_access" { "pending".to_owned() } else { status })
                .unwrap_or_else(|_| current.clone());
            if resolved == current {
                out.push(entry);
            } else {
                let mut updated = entry;
                if let Some(obj) = updated.as_object_mut() {
                    obj.insert("status", resolved.into());
                }
                out.push(updated);
            }
        }
        Ok(out)
    }

    async fn projector(&self, bot_id: &str) -> HostResult<Arc<BotLiveProjector>> {
        if let Some(existing) = self.inner.projectors.lock().unwrap_or_else(|e| e.into_inner()).get(bot_id).cloned() {
            return Ok(existing);
        }
        let _create = self.inner.projector_create.lock().await;
        if let Some(existing) = self.inner.projectors.lock().unwrap_or_else(|e| e.into_inner()).get(bot_id).cloned() {
            return Ok(existing);
        }
        let runtime = (self.options().runtime)().await?;
        let conversation = runtime.conversation(bot_id.to_owned()).await.map_err(|e| map_session_error(e, false))?;
        let inner = Arc::clone(&self.inner);
        let bot_id_owned = bot_id.to_owned();
        let weak_for_state = Arc::downgrade(&self.inner);
        let read_state: Arc<dyn Fn() -> BoxFut<'static, HostResult<Value>> + Send + Sync> = {
            let bot_id = bot_id_owned.clone();
            Arc::new(move || {
                let bot_id = bot_id.clone();
                let weak = weak_for_state.clone();
                Box::pin(async move {
                    let Some(inner) = weak.upgrade() else { return Ok(Value::Null) };
                    let service = AidenRemoteBotSessionService { inner };
                    service.state_view(&bot_id).await
                })
            })
        };
        let weak_for_resolve = Arc::downgrade(&self.inner);
        let resolve_entries: Arc<dyn Fn(Vec<Value>) -> BoxFut<'static, HostResult<Vec<Value>>> + Send + Sync> = {
            let bot_id = bot_id_owned.clone();
            Arc::new(move |entries| {
                let bot_id = bot_id.clone();
                let weak = weak_for_resolve.clone();
                Box::pin(async move {
                    let Some(inner) = weak.upgrade() else { return Ok(entries) };
                    let service = AidenRemoteBotSessionService { inner };
                    service.resolve_cards(&bot_id, entries).await
                })
            })
        };
        let weak_q = Arc::downgrade(&self.inner);
        let read_question: Arc<dyn Fn() -> Option<Value> + Send + Sync> = {
            let bot_id = bot_id_owned.clone();
            Arc::new(move || {
                let inner = weak_q.upgrade()?;
                let service = AidenRemoteBotSessionService { inner };
                service.question_value(&bot_id)
            })
        };
        let weak_a = Arc::downgrade(&self.inner);
        let read_approval: Arc<dyn Fn() -> Option<Value> + Send + Sync> = {
            let bot_id = bot_id_owned.clone();
            Arc::new(move || {
                let inner = weak_a.upgrade()?;
                let service = AidenRemoteBotSessionService { inner };
                service.approval_value(&bot_id)
            })
        };
        let weak_h = Arc::downgrade(&self.inner);
        let read_handoff: Arc<dyn Fn() -> BoxFut<'static, HostResult<Option<ProjectedHandoff>>> + Send + Sync> = {
            let bot_id = bot_id_owned.clone();
            Arc::new(move || {
                let bot_id = bot_id.clone();
                let weak = weak_h.clone();
                Box::pin(async move {
                    let Some(inner) = weak.upgrade() else { return Ok(None) };
                    let service = AidenRemoteBotSessionService { inner };
                    service.handoff_of(&bot_id).await
                })
            })
        };
        let weak_i = Arc::downgrade(&self.inner);
        let read_issues = if self.supports_issues() {
            let bot_id = bot_id_owned.clone();
            Some(Arc::new(move || {
                let bot_id = bot_id.clone();
                let weak = weak_i.clone();
                Box::pin(async move {
                    let Some(inner) = weak.upgrade() else { return Ok((Vec::new(), Vec::new())) };
                    let service = AidenRemoteBotSessionService { inner };
                    Ok(service.issues_of(&bot_id).await)
                }) as BoxFut<'static, HostResult<(Vec<Value>, Vec<Value>)>>
            }) as Arc<dyn Fn() -> BoxFut<'static, HostResult<(Vec<Value>, Vec<Value>)>> + Send + Sync>)
        } else {
            None
        };
        let weak_ar = Arc::downgrade(&self.inner);
        let read_access: Arc<dyn Fn() -> BoxFut<'static, HostResult<Option<ProjectedAccess>>> + Send + Sync> = {
            let bot_id = bot_id_owned.clone();
            Arc::new(move || {
                let bot_id = bot_id.clone();
                let weak = weak_ar.clone();
                Box::pin(async move {
                    let Some(inner) = weak.upgrade() else { return Ok(None) };
                    let service = AidenRemoteBotSessionService { inner };
                    service.access_request_of(&bot_id).await
                })
            })
        };
        let weak_pl = Arc::downgrade(&self.inner);
        let read_plan: Arc<dyn Fn() -> BoxFut<'static, HostResult<(Option<Value>, bool)>> + Send + Sync> = {
            let bot_id = bot_id_owned.clone();
            Arc::new(move || {
                let bot_id = bot_id.clone();
                let weak = weak_pl.clone();
                Box::pin(async move {
                    let Some(inner) = weak.upgrade() else { return Ok((None, false)) };
                    let service = AidenRemoteBotSessionService { inner };
                    let Some(plans) = &service.options().plans else { return Ok((None, false)) };
                    let view = plans.current(bot_id, None).await.map_err(|e| action_host(e))?;
                    let pending = view.as_ref().is_some_and(|v| v.status == BotPlanStatus::Pending);
                    Ok((view.as_ref().and_then(project_aiden_remote_bot_plan), pending))
                })
            })
        };
        let weak_on = Arc::downgrade(&self.inner);
        let bot_for_close = bot_id_owned.clone();
        let on_closed: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if let Some(inner) = weak_on.upgrade() {
                let mut map = inner.projectors.lock().unwrap_or_else(|e| e.into_inner());
                if map.get(&bot_for_close).is_some_and(|p| p.is_closed()) {
                    map.remove(&bot_for_close);
                }
            }
        });
        let activity = if self.supports_activity() {
            let weak_act = Arc::downgrade(&self.inner);
            let bot_for_activity = bot_id_owned.clone();
            let classify = Arc::new(move |bot_id: String, ids: Vec<String>| {
                let weak = weak_act.clone();
                Box::pin(async move {
                    let Some(inner) = weak.upgrade() else {
                        return Err(BotSessionError::new("unavailable"));
                    };
                    let service = AidenRemoteBotSessionService { inner };
                    let runtime = (service.options().runtime)()
                        .await
                        .map_err(|e| BotSessionError::with_message("unavailable", e.to_string()))?;
                    runtime.quiet_inputs(bot_id, ids).await
                }) as BoxFut<'static, Result<HashMap<String, bool>, BotSessionError>>
            });
            let weak_placed = Arc::downgrade(&self.inner);
            let placed = Arc::new(move |bot_id: String| {
                let weak = weak_placed.clone();
                Box::pin(async move {
                    let Some(inner) = weak.upgrade() else {
                        return Err(BotSessionError::new("unavailable"));
                    };
                    let service = AidenRemoteBotSessionService { inner };
                    let runtime = (service.options().runtime)()
                        .await
                        .map_err(|e| BotSessionError::with_message("unavailable", e.to_string()))?;
                    runtime.placed_submissions(bot_id).await
                }) as BoxFut<'static, Result<HashMap<String, String>, BotSessionError>>
            });
            let weak_report = Arc::downgrade(&self.inner);
            let report_bot = bot_for_activity.clone();
            let report: Arc<dyn Fn(HostError) + Send + Sync> = Arc::new(move |error| {
                if let Some(inner) = weak_report.upgrade() {
                    if let Some(on_report) = &inner.options.on_report {
                        on_report(&report_bot, error);
                    }
                }
            });
            let weak_retry = Arc::downgrade(&self.inner);
            let retry_bot = bot_for_activity.clone();
            let on_retry: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                let weak = weak_retry.clone();
                let bot_id = retry_bot.clone();
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        let Some(inner) = weak.upgrade() else { return };
                        let projector =
                            inner.projectors.lock().unwrap_or_else(|e| e.into_inner()).get(&bot_id).cloned();
                        if let Some(projector) = projector {
                            let view = projector.lock().view.clone();
                            if let Some(view) = view {
                                let _ = projector.publish(view, false).await;
                            }
                        }
                    });
                }
            });
            let now: NowFn = match &self.options().now {
                Some(now) => now.clone(),
                None => Arc::new(|| aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())),
            };
            Some(Arc::new(ActivityDeps {
                classify,
                placed,
                bot_id: bot_for_activity,
                now,
                run_starts: self.inner.run_starts.clone(),
                retry_ms: self.options().classify_retry_ms.unwrap_or(CLASSIFY_RETRY_MS),
                report,
                on_retry,
            }))
        } else {
            None
        };
        let deps = ProjectorDeps {
            bot_id: bot_id_owned.clone(),
            idle_ms: self.options().projector_idle_ms.unwrap_or(PROJECTOR_IDLE_MS),
            read_state,
            resolve_entries,
            read_question,
            read_approval,
            activity,
            read_handoff,
            read_issues,
            read_access,
            read_plan,
            on_closed,
        };
        let projector = BotLiveProjector::new(deps);
        if let Err(error) = projector.attach(conversation).await {
            let _ = inner;
            return Err(error);
        }
        self.inner.projectors.lock().unwrap_or_else(|e| e.into_inner()).insert(bot_id_owned, Arc::clone(&projector));
        Ok(projector)
    }

    async fn live_projector(&self, bot_id: &str) -> HostResult<Arc<BotLiveProjector>> {
        let projector = self.projector(bot_id).await?;
        if projector.is_closed() { self.projector(bot_id).await } else { Ok(projector) }
    }

    /// `submissionTagsHeld`.
    pub async fn submission_tags_held(&self, bot_id: &str) -> usize {
        let projector = self.inner.projectors.lock().unwrap_or_else(|e| e.into_inner()).get(bot_id).cloned();
        projector.map(|p| p.submission_tag_count()).unwrap_or(0)
    }

    /// `refreshConnectCards`.
    pub async fn refresh_connect_cards(&self) {
        let projectors: Vec<Arc<BotLiveProjector>> =
            self.inner.projectors.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect();
        for projector in projectors {
            let _ = projector.refresh_cards().await;
        }
    }

    /// `revokeDevice`: close every stream owned by the device.
    pub fn revoke_device(&self, device_id: &str) {
        let owned = self.inner.subscriptions.lock().unwrap_or_else(|e| e.into_inner()).remove(device_id);
        if let Some(owned) = owned {
            for control in owned {
                control.close();
            }
        }
    }

    /// `close`.
    pub async fn close(&self) {
        let stops: Vec<Subscription> = {
            let mut stops = self.inner.stops.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *stops)
        };
        for stop in stops {
            stop.call();
        }
        let device_ids: Vec<String> =
            self.inner.subscriptions.lock().unwrap_or_else(|e| e.into_inner()).keys().cloned().collect();
        for device_id in device_ids {
            self.revoke_device(&device_id);
        }
        let projectors: Vec<Arc<BotLiveProjector>> =
            self.inner.projectors.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect();
        for projector in projectors {
            projector.close().await;
        }
    }

    async fn after_action(&self, bot_id: &str) {
        let projector = self.inner.projectors.lock().unwrap_or_else(|e| e.into_inner()).get(bot_id).cloned();
        if let Some(projector) = projector {
            let _ = projector.refresh().await;
        }
        self.notify_bots_changed(Some(bot_id));
    }

    async fn execute_idempotent<F>(&self, scope: OperationScope, input: Value, action: F) -> HostResult<Value>
    where
        F: FnOnce() -> BoxFut<'static, Result<Value, BotsActionError>> + Send + 'static,
    {
        self.options().bots.execute_idempotent(scope, input, action()).await
    }

    /// `sharedImage`.
    pub async fn shared_image(&self, bot_id: &str, entry_id: &str) -> HostResult<BotImageContent> {
        let bot = self
            .options()
            .bots
            .bot(bot_id.to_owned())
            .await
            .map_err(|e| map_session_error(BotSessionError::with_message("bot_missing", e.to_string()), false))?;
        let projector = match self.live_projector(&bot.id).await {
            Ok(projector) => projector,
            Err(error) => {
                if error.code().is_some() {
                    return Err(error);
                }
                return Err(error);
            }
        };
        projector
            .shared_image(entry_id)
            .ok_or_else(|| service_error(ErrorCode::NotFound, "This image is no longer in the Bot's chat.", 404))
    }

    /// `session(botId, options)`.
    pub async fn session(&self, bot_id: &str, options: AudienceOptions) -> HostResult<Value> {
        let bot = self
            .options()
            .bots
            .bot(bot_id.to_owned())
            .await
            .map_err(|e| map_session_error(BotSessionError::with_message("bot_missing", e.to_string()), false))?;
        let audience = self.audience(options);
        let runtime = (self.options().runtime)()
            .await
            .map_err(|e| map_session_error(BotSessionError::with_message("unavailable", e.to_string()), false))?;
        let raw = runtime.state(bot.id.clone()).await.map_err(|e| map_session_error(e, audience.handoffs))?;
        let state = project_bot_session_state(&raw, BotHandoffAudience { handoffs: audience.handoffs });
        if state.get("state").and_then(Value::as_str) == Some("unavailable") && raw.kind() != "paused" {
            let mut out = Object::new();
            out.insert("botId", bot.id.clone().into());
            out.insert("epoch", "epoch_unavailable".into());
            out.insert("seq", 0.into());
            if let Some(obj) = state.as_object() {
                for (k, v) in obj {
                    out.insert(k.clone(), v.clone());
                }
            }
            out.insert("entries", Value::Array(Vec::new()));
            out.insert("hasOlder", false.into());
            out.insert("question", Value::Null);
            out.insert("approval", Value::Null);
            if audience.activity {
                out.insert("activity", Value::Null);
                out.insert("queued", Value::Array(Vec::new()));
            }
            if audience.handoffs {
                out.insert("handoff", Value::Null);
            }
            if audience.issues {
                out.insert("issues", Value::Array(Vec::new()));
            }
            if audience.access_requests {
                out.insert("accessRequest", Value::Null);
            }
            if audience.plans {
                out.insert("plan", Value::Null);
            }
            let built = Value::Object(out);
            return parse_bot_session(&built).map_err(|e| HostError::msg(e.message()));
        }
        let service = AidenRemoteBotSessionService { inner: self.inner.clone() };
        let projector = service.live_projector(&bot.id).await.map_err(|e| {
            map_session_error(BotSessionError::with_message("unavailable", e.to_string()), audience.handoffs)
        })?;
        projector.refresh().await.map_err(|e| {
            map_session_error(BotSessionError::with_message("unavailable", e.to_string()), audience.handoffs)
        })?;
        Ok(projector.snapshot(&audience))
    }

    /// `olderEntries`.
    pub async fn older_entries(
        &self,
        bot_id: &str,
        before: &str,
        limit: Option<u32>,
        options: AudienceOptions,
    ) -> HostResult<Value> {
        let before = parse_or_invalid(
            parse_bot_session_entry_id(Some(&Value::from(before))),
            "The session page cursor is invalid.",
        )?;
        let limit = limit.unwrap_or(SESSION_PAGE_DEFAULT_LIMIT);
        if limit < 1 || limit > SESSION_MAX_ENTRIES as u32 {
            return Err(invalid_request("The session page limit is invalid."));
        }
        let bot = self
            .options()
            .bots
            .bot(bot_id.to_owned())
            .await
            .map_err(|e| map_session_error(BotSessionError::with_message("bot_missing", e.to_string()), false))?;
        let audience = self.audience(options);
        let service = AidenRemoteBotSessionService { inner: self.inner.clone() };
        let projector = service
            .live_projector(&bot.id)
            .await
            .map_err(|_| service_error(ErrorCode::OperationStale, "This Bot's chat changed. Read it again.", 409))?;
        let (entries, has_older) = projector
            .older_entries(&audience, &before, limit)
            .ok_or_else(|| service_error(ErrorCode::OperationStale, "This Bot's chat changed. Read it again.", 409))?;
        let page = json!({
            "botId": bot.id.as_str(),
            "epoch": projector.epoch().as_str(),
            "entries": entries,
            "hasOlder": has_older,
        });
        parse_bot_session_entries_page(&page).map_err(|e| HostError::msg(e.message()))
    }
}

fn action_host(error: HostError) -> HostError {
    error
}

fn runtime_handoff_to_server(prompt: &BotPendingHandoff) -> super::handoffs::BotPendingHandoff {
    super::handoffs::BotPendingHandoff {
        bot_id: prompt.bot_id.clone(),
        wait_id: prompt.wait_id.clone(),
        tool_call_id: prompt.tool_call_id.clone(),
        kind: prompt.kind.as_str().to_owned(),
        action: prompt.action.clone(),
        why: prompt.why.clone(),
        open_url: prompt.open.as_ref().map(|open| open.url.clone()),
        source: prompt.source.as_str().to_owned(),
        rule_id: prompt.rule.as_ref().map(|rule| rule.id.clone()),
        takes_note: prompt.takes_note,
        target: prompt.target.map(|target| target.as_str().to_owned()),
    }
}

fn runtime_handoff_takes_note(prompt: &BotPendingHandoff) -> bool {
    let server = runtime_handoff_to_server(prompt);
    super::handoffs::bot_handoff_takes_note(&server)
}

// `BotHandoffKind::as_str` etc. are provided by aiden-bot-runtime's contracts.

impl AidenRemoteBotSessionService {
    // --- Memory (contract revision 27) ---------------------------------------------

    /// `memory(botId)`.
    pub async fn memory(&self, bot_id: &str) -> HostResult<Value> {
        let Some(memory) = self.options().memory.clone() else {
            return Err(service_error(ErrorCode::NotFound, "This endpoint is unavailable.", 404));
        };
        let bot = self.options().bots.bot(bot_id.to_owned()).await?;
        let view = memory.view(bot.id.clone()).await.map_err(action_failed_host)?;
        project_aiden_remote_bot_memory(&view)
    }

    /// `editMemory(deviceId, botId, key, input)`.
    pub async fn edit_memory(&self, device_id: &str, bot_id: &str, key: &str, input: &Value) -> HostResult<Value> {
        let Some(memory) = self.options().memory.clone() else {
            return Err(service_error(ErrorCode::NotFound, "This endpoint is unavailable.", 404));
        };
        let parsed = parse_or_invalid(parse_bot_memory_edit_request(input), "The memory edit is invalid.")?;
        let edit_value = parsed.get("edit").and_then(Value::as_str).map(str::to_owned);
        let _ = edit_value;
        let edit_obj = parsed
            .get("edit")
            .and_then(Value::as_object)
            .ok_or_else(|| invalid_request("The memory edit is invalid."))?;
        let kind = edit_obj.get("kind").and_then(Value::as_str).unwrap_or("");
        let edit = match kind {
            "replace" => MemoryEdit::Replace {
                target: edit_obj.get("target").and_then(Value::as_str).unwrap_or("memory").to_owned(),
                entry_id: edit_obj.get("entryId").and_then(Value::as_str).unwrap_or("").to_owned(),
                text: edit_obj.get("text").and_then(Value::as_str).unwrap_or("").to_owned(),
            },
            "remove" => MemoryEdit::Remove {
                target: edit_obj.get("target").and_then(Value::as_str).unwrap_or("memory").to_owned(),
                entry_id: edit_obj.get("entryId").and_then(Value::as_str).unwrap_or("").to_owned(),
            },
            _ => MemoryEdit::Clear,
        };
        let bot = self.options().bots.bot(bot_id.to_owned()).await?;
        let input_for_ledger = parsed.clone();
        let scope = OperationScope::new(device_id, "POST /bots/{id}/memory/edits", &bot.id, key);
        self.execute_idempotent(scope, input_for_ledger, move || {
            let memory = memory.clone();
            let bot_id = bot.id.clone();
            Box::pin(async move {
                let result = memory.edit(bot_id, edit).await.map_err(action_failed)?;
                if result.ok {
                    let view = project_aiden_remote_bot_memory(&result.view).map_err(|e| action_failed(e))?;
                    return Ok(json!({ "ok": true, "view": view }));
                }
                let code = result.code.clone().unwrap_or_default();
                let message = result.message.clone().unwrap_or_default();
                let error = match code.as_str() {
                    "entry_not_found" => service_error(
                        ErrorCode::MemoryEntryNotFound,
                        "This memory changed. Refresh it before trying again.",
                        404,
                    ),
                    "over_budget" => service_error(ErrorCode::MemoryOverBudget, message, 422),
                    "blocked" => service_error(
                        ErrorCode::MemoryBlocked,
                        "This can't be saved because it looks like a password or an instruction to the Bot.",
                        422,
                    ),
                    _ => service_error(ErrorCode::InvalidRequest, message, 422),
                };
                Err(action_failed(error))
            })
        })
        .await
    }

    // --- Proactivity (contract revision 27) ----------------------------------------

    fn proactive(&self) -> HostResult<()> {
        if self.options().proposals.is_none()
            || self.options().routine_notifications.is_none()
            || self.options().routines.is_none()
        {
            return Err(service_error(ErrorCode::NotFound, "This endpoint is unavailable.", 404));
        }
        Ok(())
    }

    /// `respondRoutineProposal`.
    pub async fn respond_routine_proposal(
        &self,
        device_id: &str,
        bot_id: &str,
        proposal_id: &str,
        key: &str,
        input: &Value,
    ) -> HostResult<Value> {
        self.proactive()?;
        let proposals = self.options().proposals.clone().expect("checked");
        let id = parse_or_invalid(
            parse_bot_routine_proposal_id(Some(&Value::from(proposal_id))),
            "The routine suggestion is invalid.",
        )?;
        let decision = parse_or_invalid(
            parse_bot_routine_proposal_respond_request(input),
            "The routine suggestion answer is invalid.",
        )?
        .to_owned();
        let bot = self.options().bots.bot(bot_id.to_owned()).await?;
        let scope = OperationScope::new(
            device_id,
            "POST /bots/{id}/routine-proposals/{proposalId}/respond",
            &format!("{}:{id}", bot.id),
            key,
        );
        let parsed_input = json!({ "decision": decision.as_str() });
        let bot_id_for_action = bot.id.clone();
        let result = self
            .execute_idempotent(scope, parsed_input, move || {
                Box::pin(async move {
                    match proposals
                        .respond(ProposalRespondInput {
                            bot_id: bot_id_for_action.clone(),
                            proposal_id: id.clone(),
                            decision: decision.clone(),
                        })
                        .await
                    {
                        Ok(settled) => {
                            let mut out = Object::new();
                            out.insert("status", settled.status.into());
                            if let Some(routine_id) = settled.routine_id {
                                out.insert("routineId", routine_id.into());
                            }
                            Ok(Value::Object(out))
                        }
                        Err(error) => {
                            if error.code.as_deref() == Some("routine_proposal_not_found") {
                                Err(action_failed(service_error(
                                    ErrorCode::RoutineProposalNotFound,
                                    "This routine suggestion is no longer available.",
                                    404,
                                )))
                            } else {
                                Err(action_failed(routine_error(&error.message)))
                            }
                        }
                    }
                })
            })
            .await;
        match result {
            Ok(value) => {
                self.notify_bots_changed(Some(&bot.id));
                parse_bot_routine_proposal_respond_result(&value).map_err(|e| HostError::msg(e.message()))
            }
            Err(error) => Err(routine_error_host(error)),
        }
    }

    /// `routineSuggestions`.
    pub async fn routine_suggestions(&self, bot_id: &str) -> HostResult<Value> {
        self.proactive()?;
        let routines = self.options().routines.clone().expect("checked");
        let bot = self.options().bots.bot(bot_id.to_owned()).await?;
        if !routines.list(bot.id.clone()).await.map_err(routine_error_host)?.is_empty() {
            return Ok(json!({ "suggestions": [] }));
        }
        let schedule: aiden_schedule::types::BotRoutineSchedule =
            serde_json::from_value(serde_json::json!({ "kind": "daily", "time": "09:00" }))
                .map_err(|e| HostError::msg(e.to_string()))?;
        let zone = self.options().default_timezone.as_ref().map(|f| f()).unwrap_or_else(|| "UTC".to_owned());
        let now = self.now_ms();
        let label = aiden_bots::scheduled_routines::bot_routine_label(&schedule, &zone, now);
        let schedule_json: SjValue = serde_json::to_value(&schedule).map_err(|e| HostError::msg(e.to_string()))?;
        let built = json!({
            "suggestions": [{
                "id": "daily-check-in",
                "name": "Daily check-in",
                "prompt": "Check in briefly. Using what you remember about me and anything new you can see, share one or two things worth knowing today.",
                "schedule": schedule_json,
                "label": label,
            }],
        });
        parse_bot_routine_suggestion_list(&built).map_err(|e| HostError::msg(e.message()))
    }

    /// `routineNotificationFeed`.
    pub async fn routine_notification_feed(
        &self,
        since: Option<&str>,
        options: NotificationOptions,
    ) -> HostResult<Value> {
        self.proactive()?;
        let notifications = self.options().routine_notifications.clone().expect("checked");
        let since_ms = match since {
            None => None,
            Some(since) => {
                let shaped = since.len() >= 11
                    && since.as_bytes()[..4].iter().all(u8::is_ascii_digit)
                    && since.as_bytes()[4] == b'-'
                    && since.as_bytes()[7] == b'-'
                    && since.as_bytes()[10] == b'T';
                let parsed = aiden_remote_proto::time::parse_rfc3339(since, "since").ok();
                match parsed {
                    Some(ms) if shaped => Some(ms),
                    _ => return Err(invalid_request("since must be an ISO-8601 time.")),
                }
            }
        };
        let effective = NotificationOptions {
            issues: options.issues && self.supports_issues(),
            peers: options.peers,
            messaging: options.messaging,
            access_requests: options.access_requests && self.supports_access_requests(),
        };
        let list = notifications.list(since_ms, effective).await.map_err(action_failed_host)?;
        parse_bot_routine_notification_list(&list).map_err(|e| HostError::msg(e.message()))
    }

    // --- Revision 61 UX cards -------------------------------------------------------

    /// `respondSettingsChange`.
    pub async fn respond_settings_change(&self, bot_id: &str, change_id: &str, input: &Value) -> HostResult<Value> {
        let Some(port) = self.options().settings_changes.clone() else {
            return Err(service_error(ErrorCode::NotFound, "This endpoint is unavailable.", 404));
        };
        let decision = parse_or_invalid(
            aiden_remote_proto::bot::ux::parse_bot_ux_decision(
                input,
                &aiden_remote_proto::bot::ux::BOT_SETTINGS_CHANGE_REMOTE_DECISIONS,
                "Settings change response",
            ),
            "The settings change response is invalid.",
        )?
        .to_owned();
        self.options().bots.bot(bot_id.to_owned()).await?;
        match port.respond(bot_id.to_owned(), change_id.to_owned(), decision).await.map_err(action_failed_host)? {
            SettingsChangeRespond::Ok { status, message } => {
                let mut out = Object::new();
                out.insert("changeId", change_id.into());
                out.insert("status", status.into());
                if let Some(message) = message {
                    out.insert("message", message.into());
                }
                Ok(Value::Object(out))
            }
            SettingsChangeRespond::Refused { message } => Err(service_error(ErrorCode::RevisionConflict, message, 409)),
        }
    }

    fn suggestions_or_not_found(&self) -> HostResult<Arc<dyn SuggestionsPort>> {
        self.options()
            .suggestions
            .clone()
            .ok_or_else(|| service_error(ErrorCode::NotFound, "This endpoint is unavailable.", 404))
    }

    /// `respondSkillProposal`.
    pub async fn respond_skill_proposal(&self, bot_id: &str, proposal_id: &str, input: &Value) -> HostResult<Value> {
        let port = self.suggestions_or_not_found()?;
        let decision = parse_or_invalid(
            aiden_remote_proto::bot::ux::parse_bot_ux_decision(
                input,
                &BOT_SKILL_PROPOSAL_REMOTE_DECISIONS,
                "Skill response",
            ),
            "The skill response is invalid.",
        )?
        .to_owned();
        self.options().bots.bot(bot_id.to_owned()).await?;
        if decision == "add" {
            let projector = self.projector(bot_id).await?;
            let shown = {
                let inner = projector.lock();
                inner
                    .entries
                    .iter()
                    .find(|entry| {
                        entry.get("type").and_then(Value::as_str) == Some("skill_proposal")
                            && entry.get("proposalId").and_then(Value::as_str) == Some(proposal_id)
                    })
                    .cloned()
            };
            let Some(shown) = shown else {
                return Err(service_error(ErrorCode::NotFound, SKILL_GONE, 404));
            };
            if shown.get("previewTruncated").and_then(Value::as_bool) == Some(true) {
                return Err(service_error(ErrorCode::RevisionConflict, BOT_SKILL_ADD_ON_MAC_MESSAGE, 409));
            }
        }
        let result = port
            .respond_skill(bot_id.to_owned(), proposal_id.to_owned(), decision)
            .await
            .map_err(action_failed_host)?;
        match result {
            SkillProposalRespond::Ok(status) => Ok(json!({ "proposalId": proposal_id, "status": status })),
            SkillProposalRespond::Code(_) => Err(service_error(ErrorCode::NotFound, SKILL_GONE, 404)),
        }
    }

    /// `respondLesson`.
    pub async fn respond_lesson(&self, bot_id: &str, lesson_id: &str, input: &Value) -> HostResult<Value> {
        let port = self.suggestions_or_not_found()?;
        let decision = parse_or_invalid(
            aiden_remote_proto::bot::ux::parse_bot_ux_decision(
                input,
                &aiden_remote_proto::bot::ux::BOT_LESSON_REMOTE_DECISIONS,
                "Lesson response",
            ),
            "The lesson response is invalid.",
        )?
        .to_owned();
        self.options().bots.bot(bot_id.to_owned()).await?;
        let result =
            port.respond_lesson(bot_id.to_owned(), lesson_id.to_owned(), decision).await.map_err(action_failed_host)?;
        match result {
            LessonRespond::Ok(status) => Ok(json!({ "lessonId": lesson_id, "status": status })),
            LessonRespond::Code(_) => Err(service_error(ErrorCode::NotFound, LESSON_GONE, 404)),
        }
    }

    /// `removeLesson`.
    pub async fn remove_lesson(&self, bot_id: &str, lesson_id: &str, input: &Value) -> HostResult<Value> {
        let port = self.suggestions_or_not_found()?;
        parse_or_invalid(parse_empty_request(input, "Lesson undo"), "The lesson undo is invalid.")?;
        self.options().bots.bot(bot_id.to_owned()).await?;
        if !port.remove_lesson(bot_id.to_owned(), lesson_id.to_owned()).await.map_err(action_failed_host)? {
            return Err(service_error(ErrorCode::NotFound, LESSON_GONE, 404));
        }
        Ok(json!({ "lessonId": lesson_id, "status": "retired" }))
    }

    /// `undoLearning`.
    pub async fn undo_learning(&self, bot_id: &str, change_id: &str, input: &Value) -> HostResult<Value> {
        let port = self.suggestions_or_not_found()?;
        parse_or_invalid(parse_empty_request(input, "Learning undo"), "The learning undo is invalid.")?;
        self.options().bots.bot(bot_id.to_owned()).await?;
        match port.undo_learning(bot_id.to_owned(), change_id.to_owned()).await.map_err(action_failed_host)? {
            UndoLearningRespond::Ok => Ok(json!({ "changeId": change_id, "undone": true })),
            UndoLearningRespond::Code(code) => {
                if code == "not_found" {
                    Err(service_error(ErrorCode::NotFound, "This change is no longer available.", 404))
                } else if code == "already_undone" {
                    Err(service_error(ErrorCode::RevisionConflict, "This change was already undone.", 409))
                } else {
                    Err(service_error(
                        ErrorCode::RevisionConflict,
                        "This change can’t be undone any more. Its memory changed since.",
                        409,
                    ))
                }
            }
        }
    }

    // --- Approvals ------------------------------------------------------------------

    /// `ownsApproval(waitId)`.
    pub fn owns_approval(&self, wait_id: &str) -> bool {
        let answered =
            self.inner.answered_approvals.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|id| id == wait_id);
        answered
            || self
                .options()
                .approvals
                .as_ref()
                .is_some_and(|approvals| approvals.pending(None).iter().any(|p| p.wait_id == wait_id))
    }

    /// `respondApproval`.
    pub async fn respond_approval(
        &self,
        device_id: &str,
        wait_id: &str,
        decision: &str,
        key: &str,
        scope: Option<&str>,
        allowed: bool,
    ) -> HostResult<Value> {
        let Some(approvals) = self.options().approvals.clone() else {
            return Err(service_error(ErrorCode::NotFound, "This endpoint is unavailable.", 404));
        };
        if decision != "allow" && decision != "deny" {
            return Err(invalid_request("The approval decision is invalid."));
        }
        let mut input = Object::new();
        input.insert("approvalId", wait_id.into());
        input.insert("decision", decision.into());
        if let Some(scope) = scope {
            input.insert("scope", scope.into());
        }
        let scope = scope.map(str::to_owned);
        let decision = decision.to_owned();
        let bots = self.options().bots.clone();
        let inner = Arc::clone(&self.inner);
        let now = Arc::clone(&self.options().now.clone().unwrap_or_else(|| Arc::new(|| 0)));
        let wait_for_action = wait_id.to_owned();
        let scope_ref = scope.clone();
        let decision_for_action = decision.clone();
        let scope_op = OperationScope::new(device_id, "POST /approvals/{id}/respond", wait_id, key);
        self.execute_idempotent(scope_op, Value::Object(input), move || {
            Box::pin(async move {
                let prompt = approvals.pending(None).into_iter().find(|candidate| candidate.wait_id == wait_for_action);
                let Some(prompt) = prompt else {
                    return Err(action_refuse(service_error(
                        ErrorCode::ApprovalExpired,
                        "This approval is no longer available.",
                        409,
                    )));
                };
                if let Err(error) = bots.bot(prompt.bot_id.clone()).await {
                    return Err(answer_refuse(error));
                }
                if let Some(scope) = &scope_ref
                    && scope != "once"
                    && (scope != "always"
                        || decision_for_action != "allow"
                        || !allowed
                        || !bot_approval_offers_always(&prompt))
                {
                    return Err(action_refuse(invalid_request("This approval cannot be remembered with that scope.")));
                }
                let wire = wire_approval(&prompt);
                if decision_for_action == "allow" && wire.get("canAllow").and_then(Value::as_bool) != Some(true) {
                    return Err(action_refuse(service_error(
                        ErrorCode::CapabilityDenied,
                        "Allow this in Aiden Agent on your computer.",
                        403,
                    )));
                }
                let always = scope_ref.as_deref() == Some("always");
                if !approvals.decide(&wait_for_action, &decision_for_action, always) {
                    return Err(action_refuse(service_error(
                        ErrorCode::ApprovalAlreadyResolved,
                        "This approval was already resolved.",
                        409,
                    )));
                }
                {
                    let mut answered = inner.answered_approvals.lock().unwrap_or_else(|e| e.into_inner());
                    answered.push_back(wait_for_action.clone());
                    while answered.len() > 256 {
                        answered.pop_front();
                    }
                }
                let now_ms =
                    if now() == 0 { aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()) } else { now() };
                let resolved_at = iso_js_millis(now_ms).unwrap_or_default();
                let mut out = Object::new();
                out.insert("approvalId", wait_for_action.clone().into());
                out.insert("decision", decision_for_action.clone().into());
                out.insert("resolvedAt", resolved_at.into());
                Ok(Value::Object(out))
            })
        })
        .await
    }

    // --- Questions ------------------------------------------------------------------

    fn question_service(&self) -> HostResult<Arc<dyn QuestionsPort>> {
        self.options()
            .questions
            .clone()
            .ok_or_else(|| service_error(ErrorCode::NotFound, "This endpoint is unavailable.", 404))
    }

    /// `answerQuestion`.
    pub async fn answer_question(
        &self,
        device_id: &str,
        bot_id: &str,
        wait_id: &str,
        key: &str,
        input: &Value,
        options: AudienceOptions,
    ) -> HostResult<Value> {
        let questions = self.question_service()?;
        let parsed = parse_or_invalid(parse_bot_question_answer_request(input), "The question answer is invalid.")?;
        let bot = self.options().bots.bot(bot_id.to_owned()).await?;
        let cancellations = parsed.get("cancelled").and_then(Value::as_bool).unwrap_or(false);
        let answers = parsed.get("answers").cloned().unwrap_or(Value::Array(Vec::new()));
        let mut action_input = Object::new();
        action_input.insert("waitId", wait_id.into());
        if let Some(obj) = parsed.as_object() {
            for (k, v) in obj {
                action_input.insert(k.clone(), v.clone());
            }
        }
        let scope = OperationScope::new(
            device_id,
            "POST /bots/{id}/questions/{waitId}/answer",
            &format!("{}:{wait_id}", bot.id),
            key,
        );
        let bot_id_action = bot.id.clone();
        let wait_action = wait_id.to_owned();
        let inner = Arc::clone(&self.inner);
        let handoffs = self.audience(options).handoffs;
        let result = self
            .execute_idempotent(scope, Value::Object(action_input), move || {
                Box::pin(async move {
                    let mut envelope = Object::new();
                    envelope.insert("version", Value::from(1.0));
                    envelope.insert("promptId", wait_action.clone().into());
                    envelope.insert("cancelled", cancellations.into());
                    envelope.insert("answers", answers);
                    let outcome = questions.answer(&bot_id_action, &wait_action, &Value::Object(envelope));
                    match outcome.as_str() {
                        "invalid" => Err(action_refuse(invalid_request("The answer does not match the question."))),
                        "not_waiting" => Err(action_refuse(service_error(
                            ErrorCode::QuestionExpired,
                            "This question prompt is no longer available.",
                            409,
                        ))),
                        _ => {
                            let _ = &inner;
                            let mut out = Object::new();
                            out.insert("waitId", wait_action.clone().into());
                            Ok(Value::Object(out))
                        }
                    }
                })
            })
            .await;
        let factor = parse_bot_question_answer_receipt;
        match result {
            Ok(value) => factor(&value).map_err(|e| HostError::msg(e.message())),
            Err(error) => {
                if error.code().is_some() { Err(error) } else { Err(error) }.map_err(|e| map_plain_host(e, handoffs))
            }
        }
    }

    // --- Plans ----------------------------------------------------------------------

    /// `respondPlan`.
    pub async fn respond_plan(
        &self,
        device_id: &str,
        bot_id: &str,
        plan_id: &str,
        key: &str,
        input: &Value,
    ) -> HostResult<Value> {
        let Some(plans) = self.options().plans.clone() else {
            return Err(service_error(ErrorCode::NotFound, "This endpoint is unavailable.", 404));
        };
        let id = parse_or_invalid(parse_bot_plan_id(Some(&Value::from(plan_id))), "The plan is invalid.")?;
        let parsed =
            parse_or_invalid(parse_bot_plan_respond_request(input), "The plan response is invalid.")?.to_owned();
        let bot = self.options().bots.bot(bot_id.to_owned()).await?;
        let scope =
            OperationScope::new(device_id, "POST /bots/{id}/plans/{planId}/respond", &format!("{}:{id}", bot.id), key);
        let action_input = json!({ "planId": id, "decision": parsed });
        let bot_id_action = bot.id.clone();
        let id_action = id.clone();
        let decision_action = parsed.clone();
        let expired = || service_error(ErrorCode::PlanExpired, "This plan is no longer waiting.", 409);
        let result = self
            .execute_idempotent(scope, action_input, move || {
                Box::pin(async move {
                    let before = match plans.current(bot_id_action.clone(), Some(id_action.clone())).await {
                        Ok(value) => value,
                        Err(error) => return Err(BotsActionError::ReplaySafeRetry(error)),
                    };
                    let expected_status =
                        if decision_action == "stop" { BotPlanStatus::Active } else { BotPlanStatus::Pending };
                    if before.as_ref().is_none_or(|view| view.status != expected_status) {
                        return Err(BotsActionError::NotExecuted(expired()));
                    }
                    if decision_action == "approve"
                        && before.as_ref().is_none_or(|view| project_aiden_remote_bot_plan(view).is_none())
                    {
                        return Err(BotsActionError::NotExecuted(service_error(
                            ErrorCode::PlanExpired,
                            "Review this plan in Aiden Agent on your computer.",
                            409,
                        )));
                    }
                    let result =
                        match plans.respond(bot_id_action.clone(), id_action.clone(), decision_action.clone()).await {
                            Ok(result) => result,
                            Err(error) => return Err(BotsActionError::ReplaySafeRetry(error)),
                        };
                    if result != "done" {
                        return Err(BotsActionError::NotExecuted(expired()));
                    }
                    let after = match plans.current(bot_id_action.clone(), Some(id_action.clone())).await {
                        Ok(value) => value,
                        Err(error) => return Err(BotsActionError::ReplaySafeRetry(error)),
                    };
                    if decision_action == "not_now" && after.is_none() {
                        return Ok(json!({ "planId": id_action, "status": "stopped" }));
                    }
                    let Some(after) = after else {
                        return Err(BotsActionError::NotExecuted(expired()));
                    };
                    if after.status == BotPlanStatus::Pending {
                        return Err(BotsActionError::NotExecuted(expired()));
                    }
                    Ok(json!({ "planId": id_action, "status": after.status.as_str() }))
                })
            })
            .await?;
        self.after_action(&bot.id).await;
        parse_bot_plan_respond_receipt(&result).map_err(|e| HostError::msg(e.message()))
    }

    // --- Access requests ------------------------------------------------------------

    /// `answerAccessRequest`.
    pub async fn answer_access_request(
        &self,
        device_id: &str,
        bot_id: &str,
        wait_id: &str,
        key: &str,
        input: &Value,
    ) -> HostResult<Value> {
        if !self.supports_access_requests() {
            return Err(service_error(ErrorCode::NotFound, "This endpoint is unavailable.", 404));
        }
        let id = parse_or_invalid(
            parse_bot_handoff_wait_id(Some(&Value::from(wait_id)), "Bot hand-off waitId"),
            "The access request is invalid.",
        )?;
        let choice =
            parse_or_invalid(parse_bot_access_answer_request(input), "The access answer is invalid.")?.to_owned();
        let bot = self.options().bots.bot(bot_id.to_owned()).await?;
        let access_requests = self.options().access_requests.clone().expect("checked");
        let answer = self.options().answer_access_request.clone().expect("checked");
        let scope = OperationScope::new(
            device_id,
            "POST /bots/{id}/access-requests/{waitId}/answer",
            &format!("{}:{id}", bot.id),
            key,
        );
        let action_input = json!({ "waitId": id, "choice": choice });
        let bot_id_action = bot.id.clone();
        let id_action = id.clone();
        let choice_action = choice.clone();
        let result = self
            .execute_idempotent(scope, action_input, move || {
                Box::pin(async move {
                    let prompt = access_requests.get(&bot_id_action, &id_action);
                    let expired = || {
                        service_error(ErrorCode::AccessRequestExpired, "This access request is no longer waiting.", 409)
                    };
                    if prompt.is_none() && choice_action != "always" {
                        return Err(BotsActionError::ReplaySafeRetry(expired()));
                    }
                    if let Some(prompt) = &prompt {
                        let raw = prompt.to_value();
                        let offered = raw
                            .get("choices")
                            .and_then(|c| c.as_array())
                            .is_some_and(|choices| choices.iter().any(|c| c.as_str() == Some(choice_action.as_str())));
                        if !offered {
                            return Err(BotsActionError::ReplaySafeRetry(invalid_request(
                                "That answer doesn't match the card.",
                            )));
                        }
                    }
                    let receipt = match answer(bot_id_action.clone(), id_action.clone(), choice_action.clone()).await {
                        Ok(receipt) => receipt,
                        Err(AccessAnswerFailure::Stale(message)) => {
                            return Err(BotsActionError::ReplaySafeRetry(
                                ServiceError::new(ErrorCode::AccessRequestExpired, message, 409).retryable().into(),
                            ));
                        }
                        Err(AccessAnswerFailure::Other(error)) => {
                            // Access settlement reconciles its own receipt; a transport or journal error
                            // retries the same key instead of replaying internal_error.
                            if error.code() == Some(ErrorCode::AccessRequestExpired) {
                                let mut service = error.as_service_error();
                                service.retryable = true;
                                return Err(BotsActionError::ReplaySafeRetry(service.into()));
                            }
                            return Err(BotsActionError::ReplaySafeRetry(error));
                        }
                    };
                    if !receipt.answered {
                        return Err(BotsActionError::ReplaySafeRetry(expired()));
                    }
                    let mut out = Object::new();
                    out.insert("answered", true.into());
                    if receipt.saved_for_future {
                        out.insert("savedForFuture", true.into());
                    }
                    Ok(Value::Object(out))
                })
            })
            .await?;
        parse_bot_access_answer_receipt(&result).map_err(|e| HostError::msg(e.message()))
    }

    // --- Hand-offs ------------------------------------------------------------------

    fn handoff_service(&self) -> HostResult<Arc<dyn HandoffsPort>> {
        if !self.supports_handoffs() {
            return Err(service_error(ErrorCode::NotFound, "This endpoint is unavailable.", 404));
        }
        Ok(self.options().handoffs.clone().expect("checked"))
    }

    fn issue_service(&self) -> HostResult<Arc<dyn IssuesPort>> {
        self.options()
            .issues
            .clone()
            .ok_or_else(|| service_error(ErrorCode::NotFound, "This endpoint is unavailable.", 404))
    }

    /// `answerHandoff`.
    pub async fn answer_handoff(
        &self,
        device_id: &str,
        bot_id: &str,
        wait_id: &str,
        key: &str,
        input: &Value,
        options: AudienceOptions,
    ) -> HostResult<Value> {
        let handoffs = self.handoff_service()?;
        let id = parse_or_invalid(
            parse_bot_handoff_wait_id(Some(&Value::from(wait_id)), "Bot hand-off waitId"),
            "The hand-off is invalid.",
        )?;
        let (outcome, note) =
            parse_or_invalid(parse_bot_handoff_answer_request(input), "The hand-off answer is invalid.")?;
        let bot = self.options().bots.bot(bot_id.to_owned()).await?;
        let scope = OperationScope::new(
            device_id,
            "POST /bots/{id}/handoffs/{waitId}/answer",
            &format!("{}:{id}", bot.id),
            key,
        );
        let mut action_input = Object::new();
        action_input.insert("waitId", id.clone().into());
        action_input.insert("outcome", outcome.clone().into());
        if let Some(note) = &note {
            action_input.insert("note", note.clone().into());
        }
        let bot_id_action = bot.id.clone();
        let id_action = id.clone();
        let outcome_action = outcome.clone();
        let note_action = note.clone();
        let result = self
            .execute_idempotent(scope, Value::Object(action_input), move || {
                Box::pin(async move {
                    let prompt = handoffs.get(&bot_id_action, &id_action);
                    let Some(prompt) = prompt else {
                        return Err(action_refuse(handoff_expired()));
                    };
                    if prompt.kind == aiden_bot_runtime::contracts::BotHandoffKind::SignIn && outcome_action == "done" {
                        return Err(action_refuse(invalid_request("Finish signing in on your computer, or skip it.")));
                    }
                    let mut answer = Object::new();
                    answer.insert("outcome", outcome_action.clone().into());
                    if let Some(note) = &note_action {
                        answer.insert("note", note.clone().into());
                    }
                    match handoffs.answer(&bot_id_action, &id_action, &Value::Object(answer)).as_str() {
                        "invalid" => Err(action_refuse(invalid_request("The hand-off answer is invalid."))),
                        "not_waiting" => Err(action_refuse(handoff_expired())),
                        _ => Ok(json!({ "waitId": id_action })),
                    }
                })
            })
            .await;
        match result {
            Ok(value) => parse_bot_handoff_answer_receipt(&value).map_err(|e| HostError::msg(e.message())),
            Err(error) => if error.code().is_some() { Err(error) } else { Err(error) }
                .map_err(|e| map_plain_host(e, self.audience(options).handoffs)),
        }
    }

    /// `openHandoffOnMac`.
    pub async fn open_handoff_on_mac(
        &self,
        device_id: &str,
        bot_id: &str,
        wait_id: &str,
        key: &str,
        input: &Value,
    ) -> HostResult<Value> {
        let handoffs = self.handoff_service()?;
        let id = parse_or_invalid(
            parse_bot_handoff_wait_id(Some(&Value::from(wait_id)), "Bot hand-off waitId"),
            "The hand-off is invalid.",
        )?;
        let empty = if input.is_null() { json!({}) } else { input.clone() };
        parse_or_invalid(parse_empty_request(&empty, "Bot hand-off request"), "The hand-off request is invalid.")?;
        let bot = self.options().bots.bot(bot_id.to_owned()).await?;
        let opener = self.options().open_handoff_on_mac.clone().expect("checked");
        let scope = OperationScope::new(
            device_id,
            "POST /bots/{id}/handoffs/{waitId}/open-on-mac",
            &format!("{}:{id}", bot.id),
            key,
        );
        let action_input = json!({ "waitId": id });
        let bot_id_action = bot.id.clone();
        let id_action = id.clone();
        let result = self
            .execute_idempotent(scope, action_input, move || {
                Box::pin(async move {
                    if handoffs.get(&bot_id_action, &id_action).is_none() {
                        return Err(BotsActionError::NotExecuted(handoff_expired()));
                    }
                    match opener(bot_id_action, id_action.clone()).await {
                        Ok(opened) => Ok(json!({ "waitId": id_action, "opened": opened != "none" })),
                        Err(error) => Err(action_failed(error)),
                    }
                })
            })
            .await?;
        let receipt = parse_bot_handoff_open_on_mac_receipt_for(&result)?;
        Ok(receipt)
    }

    // --- Issues ---------------------------------------------------------------------

    /// `openIssueCount`.
    pub async fn open_issue_count(&self, bot_id: &str, options: AccessCountOptions) -> HostResult<u64> {
        let issues = self.issue_service()?;
        let rows = issues.list(bot_id.to_owned()).await?;
        Ok(rows
            .iter()
            .filter(|issue| {
                issue.resolved_at_ms.is_none() && (options.access_requests || issue.kind != "access_needed")
            })
            .count() as u64)
    }

    /// `actIssue`.
    pub async fn act_issue(
        &self,
        device_id: &str,
        bot_id: &str,
        issue_id: &str,
        key: &str,
        input: &Value,
        options: ActIssueOptions,
    ) -> HostResult<Value> {
        let issues = self.issue_service()?;
        let parsed = parse_or_invalid(parse_bot_issue_act_request(input), "The issue action is invalid.")?;
        let action_kind = parsed.get("action").and_then(|a| a.get("kind")).and_then(Value::as_str).unwrap_or("");
        if !options.access_requests {
            let mut forbidden = matches!(action_kind, "allow_folder" | "dismiss_access");
            if !forbidden {
                let rows = issues.list(bot_id.to_owned()).await?;
                forbidden = rows.iter().any(|issue| issue.id == issue_id && issue.kind == "access_needed");
            }
            if forbidden {
                return Err(service_error(ErrorCode::CapabilityDenied, "This card requires bot:access-requests.", 403));
            }
        }
        if !aiden_shared::bots::issues::is_bot_issue_id(issue_id) {
            return Err(invalid_request("The Bot issue is invalid."));
        }
        let id = issue_id.to_owned();
        let bot = self.options().bots.bot(bot_id.to_owned()).await?;
        let scope =
            OperationScope::new(device_id, "POST /bots/{id}/issues/{issueId}/act", &format!("{}:{id}", bot.id), key);
        let action_for_issue = parsed.get("action").cloned().unwrap_or(Value::Null);
        let bot_id_action = bot.id.clone();
        let id_action = id.clone();
        let is_access_action = matches!(action_kind, "allow_folder" | "dismiss_access");
        let result = self
            .execute_idempotent(scope, parsed, move || {
                Box::pin(async move {
                    let action = sj(&action_for_issue);
                    match issues.act(bot_id_action, id_action, action_for_issue.clone()).await {
                        Ok(result) => {
                            if result == "invalid" {
                                return Err(BotsActionError::NotExecuted(
                                    ServiceError::new(
                                        ErrorCode::OperationStale,
                                        "This card changed. Refresh it before trying again.",
                                        409,
                                    )
                                    .retryable()
                                    .into(),
                                ));
                            }
                            let _ = action;
                            Ok(json!({ "result": result }))
                        }
                        Err(error) => {
                            let is_stale =
                                error.code() == Some(ErrorCode::OperationStale) && error.as_service_error().retryable;
                            if is_stale {
                                return Err(BotsActionError::NotExecuted(error));
                            }
                            if is_access_action {
                                return Err(BotsActionError::ReplaySafeRetry(error));
                            }
                            Err(action_failed(error))
                        }
                    }
                })
            })
            .await?;
        parse_bot_issue_act_receipt(&result).map_err(|e| HostError::msg(e.message()))
    }
}

/// `openIssueCount` options.
#[derive(Debug, Clone, Copy, Default)]
pub struct AccessCountOptions {
    pub access_requests: bool,
}

/// `actIssue` options.
#[derive(Debug, Clone, Copy, Default)]
pub struct ActIssueOptions {
    pub access_requests: bool,
}

/// `answerAccessRequest` failure from the host port.
#[derive(Debug)]
pub enum AccessAnswerFailure {
    /// `BotAccessRequestStaleError`.
    Stale(String),
    /// Any other failure.
    Other(HostError),
}

impl From<HostError> for AccessAnswerFailure {
    fn from(error: HostError) -> Self {
        Self::Other(error)
    }
}

fn action_failed_host(error: HostError) -> HostError {
    error
}

fn map_plain_host(error: HostError, _handoffs: bool) -> HostError {
    error
}

fn routine_error(message: &str) -> HostError {
    if message.contains("no longer exists") {
        service_error(ErrorCode::NotFound, "This routine no longer exists.", 404)
    } else if message.contains("changed") {
        service_error(ErrorCode::RevisionConflict, "This routine changed. Refresh it before trying again.", 409)
    } else if message.starts_with("Invalid ") {
        invalid_request("The routine is invalid.")
    } else {
        HostError::msg(message)
    }
}

fn routine_error_host(error: HostError) -> HostError {
    match error {
        HostError::Message(message) => routine_error(&message),
        other => other,
    }
}

fn parse_bot_handoff_open_on_mac_receipt_for(value: &Value) -> HostResult<Value> {
    parse_bot_handoff_open_on_mac_receipt(value).map_err(|e| HostError::msg(e.message()))
}

impl AidenRemoteBotSessionService {
    /// `withdrawQueued`.
    pub async fn withdraw_queued(
        &self,
        device_id: &str,
        bot_id: &str,
        submission_id: &str,
        key: &str,
        input: &Value,
    ) -> HostResult<Value> {
        if !self.supports_activity() {
            return Err(service_error(ErrorCode::NotFound, "This endpoint is unavailable.", 404));
        }
        let id = parse_or_invalid(
            parse_bot_submission_id(Some(&Value::from(submission_id))),
            "The queued message is invalid.",
        )?;
        let empty = if input.is_null() { json!({}) } else { input.clone() };
        parse_or_invalid(parse_empty_request(&empty, "Bot request"), "The Bot request is invalid.")?;
        let bot = self.options().bots.bot(bot_id.to_owned()).await?;
        let scope = OperationScope::new(
            device_id,
            "POST /bots/{id}/queued/{submissionId}/withdraw",
            &format!("{}:{id}", bot.id),
            key,
        );
        let bot_id_action = bot.id.clone();
        let id_action = id.clone();
        let runtime_fn = self.options().runtime.clone();
        let receipt = self
            .execute_idempotent(scope, json!({}), move || {
                Box::pin(async move {
                    let runtime = runtime_fn().await.map_err(action_failed)?;
                    let outcome = runtime
                        .withdraw(bot_id_action.clone(), id_action.clone(), true)
                        .await
                        .map_err(|e| action_failed(map_session_error(e, false)))?;
                    Ok(json!({ "submissionId": id_action, "outcome": outcome }))
                })
            })
            .await;
        let receipt = match receipt {
            Ok(value) => value,
            Err(error) => return Err(error),
        };
        self.after_action(&bot.id).await;
        parse_bot_queued_withdraw_receipt(&receipt).map_err(|e| HostError::msg(e.message()))
    }

    /// `send`.
    pub async fn send(
        &self,
        device_id: &str,
        bot_id: &str,
        key: &str,
        input: &Value,
        options: AudienceOptions,
    ) -> HostResult<Value> {
        let audience = self.audience(options);
        let parsed = parse_or_invalid(
            parse_bot_message_request(input, self.supports_activity(), self.supports_attachments()),
            "The Bot message is invalid.",
        )?;
        let bot = self.options().bots.bot(bot_id.to_owned()).await?;
        let text = parsed.get("text").and_then(Value::as_str).unwrap_or("").to_owned();
        let when_busy = parsed.get("whenBusy").and_then(Value::as_str).map(str::to_owned);
        let attachment_ids = parsed.get("attachmentIds").and_then(Value::as_array).map(|ids| Value::Array(ids.clone()));
        let scope = OperationScope::new(device_id, "POST /bots/{id}/messages", &bot.id, key);
        let input_for_ledger = parsed.clone();
        let bot_id_action = bot.id.clone();
        let attachments_store = self.options().attachments.clone();
        let runtime_fn = self.options().runtime.clone();
        let device = device_id.to_owned();
        let key_owned = key.to_owned();
        let handoffs = audience.handoffs;
        let receipt = self
            .execute_idempotent(scope, input_for_ledger, move || {
                Box::pin(async move {
                    let runtime = runtime_fn().await.map_err(action_failed)?;
                    let taken = match (&attachments_store, &attachment_ids) {
                        (Some(store), Some(ids)) => {
                            let scope_key = format!("bots/{bot_id_action}");
                            Some(store.reserve(&device, &scope_key, ids).map_err(action_failed)?)
                        }
                        _ => None,
                    };
                    let attached: Vec<Object> = taken.as_ref().map(|t| t.attachments.clone()).unwrap_or_default();
                    let images: Vec<RuntimeImage> = attached
                        .iter()
                        .filter(|a| a.get("kind").and_then(Value::as_str) == Some("image"))
                        .filter_map(|a| {
                            let data = a.get("data").and_then(Value::as_str)?;
                            if data.is_empty() {
                                return None;
                            }
                            Some(RuntimeImage {
                                mime_type: a.get("mimeType").and_then(Value::as_str).unwrap_or("").to_owned(),
                                data: data.to_owned(),
                            })
                        })
                        .collect();
                    let text_with_files = bot_message_text(&text, &attached);
                    let send_input = RuntimeSendInput {
                        text: text_with_files,
                        request_id: format!("remote:{device}:{key_owned}"),
                        when_busy: when_busy
                            .as_ref()
                            .map(|mode| if mode == "steer" { "steer".to_owned() } else { "followUp".to_owned() }),
                        attachments: images,
                    };
                    let sent = match runtime.send(bot_id_action.clone(), send_input).await {
                        Ok(sent) => sent,
                        Err(error) => {
                            if let Some(taken) = &taken {
                                if refused_before_running(&error.reason) {
                                    taken.restore();
                                } else {
                                    taken.commit();
                                }
                            }
                            return Err(runtime_error_action(error, handoffs));
                        }
                    };
                    if let Some(taken) = &taken {
                        taken.commit();
                    }
                    let state = runtime
                        .state(bot_id_action.clone())
                        .await
                        .map_err(|e| action_failed(map_session_error(e, handoffs)))?;
                    let state_view = project_bot_session_state(&state, BotHandoffAudience { handoffs: true });
                    let mut out = Object::new();
                    out.insert("submissionId", sent.submission_id.into());
                    out.insert("deduped", sent.deduped.into());
                    if let Some(state_obj) = state_view.as_object() {
                        for (k, v) in state_obj {
                            out.insert(k.clone(), v.clone());
                        }
                    }
                    Ok(Value::Object(out))
                })
            })
            .await?;
        self.after_action(&bot.id).await;
        let mut state_obj = Object::new();
        if let Some(obj) = receipt.as_object() {
            for (k, v) in obj {
                if k != "submissionId" && k != "deduped" {
                    state_obj.insert(k.clone(), v.clone());
                }
            }
        }
        let state_view =
            state_view_for_audience(&Value::Object(state_obj), BotHandoffAudience { handoffs: audience.handoffs });
        let mut response = Object::new();
        response.insert("submissionId", receipt.get("submissionId").cloned().unwrap_or(Value::Null));
        response.insert("deduped", receipt.get("deduped").cloned().unwrap_or(Value::from(false)));
        if let Some(obj) = state_view.as_object() {
            for (k, v) in obj {
                response.insert(k.clone(), v.clone());
            }
        }
        parse_bot_message_receipt(&Value::Object(response)).map_err(|e| HostError::msg(e.message()))
    }

    /// `uploadAttachment`.
    pub async fn upload_attachment(&self, device_id: &str, bot_id: &str, input: &Value) -> HostResult<Value> {
        let Some(store) = self.options().attachments.clone() else {
            return Err(service_error(ErrorCode::NotFound, "This endpoint is unavailable.", 404));
        };
        let bot = self.options().bots.bot(bot_id.to_owned()).await?;
        store.upload(device_id, &format!("bots/{}", bot.id), input)
    }

    /// `removeAttachment`.
    pub async fn remove_attachment(&self, device_id: &str, bot_id: &str, attachment_id: &str) -> HostResult<()> {
        let Some(store) = self.options().attachments.clone() else {
            return Err(service_error(ErrorCode::NotFound, "This endpoint is unavailable.", 404));
        };
        let bot = self.options().bots.bot(bot_id.to_owned()).await?;
        store.remove(device_id, &format!("bots/{}", bot.id), attachment_id)
    }

    async fn control(
        &self,
        action: &str,
        device_id: &str,
        bot_id: &str,
        key: &str,
        input: &Value,
        options: AudienceOptions,
        routine_models: bool,
    ) -> HostResult<Value> {
        if action == "pause" || action == "unpause" {
            self.handoff_service()?;
        }
        let mut acknowledge: Option<RuntimeResumeOptions> = None;
        if action == "resume" && routine_models {
            let raw = if input.is_null() { json!({}) } else { input.clone() };
            acknowledge =
                Some(parse_or_invalid(parse_bot_resume_acknowledgement(&raw), "Invalid Bot resume acknowledgement.")?);
        } else {
            let empty = if input.is_null() { json!({}) } else { input.clone() };
            parse_or_invalid(parse_empty_request(&empty, "Bot request"), "The Bot request is invalid.")?;
        }
        let audience = self.audience(options);
        let bot = self.options().bots.bot(bot_id.to_owned()).await?;
        let route = match action {
            "resume" => "POST /bots/{id}/resume",
            "dismiss" => "POST /bots/{id}/dismiss",
            "stop" => "POST /bots/{id}/stop",
            "pause" => "POST /bots/{id}/pause",
            _ => "DELETE /bots/{id}/pause",
        };
        let scope = OperationScope::new(device_id, route, &bot.id, key);
        let input_for_ledger = match &acknowledge {
            Some(ack) if ack.acknowledge_unknown_cost => {
                let mut obj = Object::new();
                obj.insert("acknowledgeUnknownCost", true.into());
                if let Some(value) = &ack.expected_submission_id {
                    obj.insert("expectedSubmissionId", value.as_str().into());
                }
                if let Some(value) = &ack.expected_cost_receipt_id {
                    obj.insert("expectedCostReceiptId", value.as_str().into());
                }
                Value::Object(obj)
            }
            _ => json!({}),
        };
        let bot_id_action = bot.id.clone();
        let runtime_fn = self.options().runtime.clone();
        let action_owned = action.to_owned();
        let device_owned = device_id.to_owned();
        let key_owned = key.to_owned();
        let turn_intents = self.options().turn_intents.clone();
        let handoffs = audience.handoffs;
        let view = self
            .execute_idempotent(scope, input_for_ledger, move || {
                Box::pin(async move {
                    let runtime = runtime_fn().await.map_err(action_failed)?;
                    let request_id = format!("remote:{device_owned}:{key_owned}");
                    let holder = |state: &BotSessionState| {
                        project_bot_session_state(state, BotHandoffAudience { handoffs: true })
                    };
                    match action_owned.as_str() {
                        "resume" => {
                            let options = acknowledge.clone().unwrap_or_default();
                            let state = runtime
                                .resume(bot_id_action.clone(), request_id, options)
                                .await
                                .map_err(|e| runtime_error_action(e.clone(), handoffs))?;
                            Ok(holder(&state))
                        }
                        "dismiss" => {
                            let state = runtime
                                .dismiss(bot_id_action.clone(), request_id)
                                .await
                                .map_err(|e| runtime_error_action(e, handoffs))?;
                            Ok(holder(&state))
                        }
                        "pause" => {
                            let state = runtime
                                .pause(bot_id_action.clone(), "phone".to_owned())
                                .await
                                .map_err(|e| runtime_error_action(e, handoffs))?;
                            Ok(holder(&state))
                        }
                        "unpause" => {
                            let state = runtime
                                .unpause(bot_id_action.clone())
                                .await
                                .map_err(|e| runtime_error_action(e, handoffs))?;
                            Ok(holder(&state))
                        }
                        _ => {
                            let bot_for_stop = bot_id_action.clone();
                            let runtime_for_stop = Arc::clone(&runtime);
                            let stop = || async move {
                                runtime_for_stop
                                    .stop(bot_for_stop.clone())
                                    .await
                                    .map_err(|e| runtime_error_action(e, handoffs))
                            };
                            let result = match &turn_intents {
                                Some(intents) => {
                                    intents.announce(&bot_id_action, BotTurnIntent::Stopping);
                                    match stop().await {
                                        Ok(state) => Ok(state),
                                        Err(error) => {
                                            intents.announce(&bot_id_action, BotTurnIntent::StopCancelled);
                                            Err(error)
                                        }
                                    }
                                }
                                None => stop().await,
                            };
                            let state = result?;
                            Ok(holder(&state))
                        }
                    }
                })
            })
            .await?;
        self.after_action(&bot.id).await;
        Ok(state_view_for_audience(&view, BotHandoffAudience { handoffs: audience.handoffs }))
    }

    /// `resume`.
    pub async fn resume(
        &self,
        device_id: &str,
        bot_id: &str,
        key: &str,
        input: &Value,
        options: AudienceOptions,
        routine_models: bool,
    ) -> HostResult<Value> {
        self.control("resume", device_id, bot_id, key, input, options, routine_models).await
    }

    /// `dismiss`.
    pub async fn dismiss(
        &self,
        device_id: &str,
        bot_id: &str,
        key: &str,
        input: &Value,
        options: AudienceOptions,
    ) -> HostResult<Value> {
        self.control("dismiss", device_id, bot_id, key, input, options, false).await
    }

    /// `stop`.
    pub async fn stop(
        &self,
        device_id: &str,
        bot_id: &str,
        key: &str,
        input: &Value,
        options: AudienceOptions,
    ) -> HostResult<Value> {
        self.control("stop", device_id, bot_id, key, input, options, false).await
    }

    /// `pause`.
    pub async fn pause(
        &self,
        device_id: &str,
        bot_id: &str,
        key: &str,
        input: &Value,
        options: AudienceOptions,
    ) -> HostResult<Value> {
        self.control("pause", device_id, bot_id, key, input, options, false).await
    }

    /// `unpause`.
    pub async fn unpause(
        &self,
        device_id: &str,
        bot_id: &str,
        key: &str,
        options: AudienceOptions,
    ) -> HostResult<Value> {
        self.control("unpause", device_id, bot_id, key, &json!({}), options, false).await
    }

    // --- Routines -------------------------------------------------------------------

    fn routine_service(&self) -> HostResult<Arc<dyn RoutinesPort>> {
        self.options()
            .routines
            .clone()
            .ok_or_else(|| service_error(ErrorCode::NotFound, "This endpoint is unavailable.", 404))
    }

    /// `listRoutines`.
    pub async fn list_routines(&self, bot_id: &str) -> HostResult<Value> {
        let routines = self.routine_service()?;
        let bot = self.options().bots.bot(bot_id.to_owned()).await?;
        let list = routines.list(bot.id.clone()).await.map_err(routine_error_host)?;
        let rows: Result<Vec<Value>, HostError> = list.iter().map(project_aiden_remote_bot_routine).collect();
        let built = json!({ "routines": rows? });
        parse_bot_routine_list(&built).map_err(|e| routine_error_host(HostError::msg(e.message())))
    }

    /// `createRoutine`.
    pub async fn create_routine(&self, device_id: &str, bot_id: &str, key: &str, input: &Value) -> HostResult<Value> {
        let routines = self.routine_service()?;
        let parsed = parse_or_invalid(parse_bot_routine_create_request(input), "The routine is invalid.")?;
        let bot = self.options().bots.bot(bot_id.to_owned()).await?;
        let schedule_value = parsed.get("schedule").cloned().unwrap_or(Value::Null);
        let schedule: aiden_schedule::types::BotRoutineSchedule =
            serde_json::from_value(sj(&schedule_value)).map_err(|_| routine_error("Invalid routine schedule."))?;
        aiden_schedule::bot_routine::bot_routine_cron(&schedule).map_err(|e| routine_error(&e))?;
        let scope = OperationScope::new(device_id, "POST /bots/{id}/routines", &bot.id, key);
        let bot_id_action = bot.id.clone();
        let name = parsed.get("name").and_then(Value::as_str).unwrap_or("").trim().to_owned();
        let prompt = parsed.get("message").and_then(Value::as_str).unwrap_or("").trim().to_owned();
        let timezone = parsed.get("timezone").and_then(Value::as_str).map(str::to_owned);
        let schedule_sj = sj(&schedule_value);
        let result = self
            .execute_idempotent(scope, parsed, move || {
                Box::pin(async move {
                    let routine = routines
                        .create(RoutinePatch {
                            bot_id: bot_id_action,
                            name: Some(name),
                            prompt: Some(prompt),
                            schedule: Some(schedule_sj),
                            timezone,
                            ..RoutinePatch::default()
                        })
                        .await
                        .map_err(action_failed)?;
                    project_aiden_remote_bot_routine(&routine).map_err(action_failed)
                })
            })
            .await;
        match result {
            Ok(value) => parse_bot_routine(&value).map_err(|e| routine_error_host(HostError::msg(e.message()))),
            Err(error) => Err(routine_error_host(error)),
        }
    }

    async fn owned_routine(
        &self,
        routines: &Arc<dyn RoutinesPort>,
        bot_id: &str,
        routine_id: &str,
        expected_revision: &str,
    ) -> HostResult<RoutineData> {
        let list = routines.list(bot_id.to_owned()).await.map_err(routine_error_host)?;
        let Some(routine) = list.into_iter().find(|candidate| candidate.id == routine_id) else {
            return Err(service_error(ErrorCode::NotFound, "This routine no longer exists.", 404));
        };
        let current = routine_revision(routine.updated_at);
        if current != expected_revision {
            return Err(ServiceError::new(
                ErrorCode::RevisionConflict,
                "This routine changed. Refresh it before trying again.",
                409,
            )
            .detail("currentRevision", current)
            .into());
        }
        Ok(routine)
    }

    /// `updateRoutine`.
    pub async fn update_routine(
        &self,
        bot_id: &str,
        routine_id: &str,
        expected_revision: &str,
        input: &Value,
    ) -> HostResult<Value> {
        let routines = self.routine_service()?;
        let parsed = parse_or_invalid(parse_bot_routine_update_request(input), "The routine change is invalid.")?;
        let bot = self.options().bots.bot(bot_id.to_owned()).await?;
        let existing = self.owned_routine(&routines, &bot.id, routine_id, expected_revision).await?;
        let patch = RoutinePatch {
            bot_id: bot.id.clone(),
            id: Some(existing.id.clone()),
            name: parsed.get("name").and_then(Value::as_str).map(|s| s.trim().to_owned()),
            prompt: parsed.get("message").and_then(Value::as_str).map(|s| s.trim().to_owned()),
            schedule: parsed.get("schedule").map(sj),
            timezone: parsed.get("timezone").and_then(Value::as_str).map(str::to_owned),
            enabled: parsed.get("enabled").and_then(Value::as_bool),
            expected_updated_at: Some(existing.updated_at),
        };
        let updated = routines.update(patch).await.map_err(routine_error_host)?;
        project_aiden_remote_bot_routine(&updated)
            .and_then(|value| parse_bot_routine(&value).map_err(|e| routine_error_host(HostError::msg(e.message()))))
    }

    /// `deleteRoutine`.
    pub async fn delete_routine(&self, bot_id: &str, routine_id: &str, expected_revision: &str) -> HostResult<()> {
        let routines = self.routine_service()?;
        let bot = self.options().bots.bot(bot_id.to_owned()).await?;
        let existing = self.owned_routine(&routines, &bot.id, routine_id, expected_revision).await?;
        routines
            .delete(RoutinePatch {
                bot_id: bot.id,
                id: Some(existing.id),
                expected_updated_at: Some(existing.updated_at),
                ..RoutinePatch::default()
            })
            .await
            .map_err(routine_error_host)
    }

    // --- Connection requests --------------------------------------------------------

    /// `requestConnection`.
    pub async fn request_connection(
        &self,
        device_id: &str,
        bot_id: &str,
        key: &str,
        input: &Value,
    ) -> HostResult<Value> {
        let Some(connection_requested) = self.options().connection_requested.clone() else {
            return Err(service_error(ErrorCode::NotFound, "This endpoint is unavailable.", 404));
        };
        let plugin_id = parse_or_invalid(parse_bot_connection_request(input), "The connection request is invalid.")?;
        let Some(suggestion) = connection_suggestion_for(&plugin_id) else {
            return Err(service_error(ErrorCode::NotFound, "Aiden can't connect that app.", 404));
        };
        let bot = self.options().bots.bot(bot_id.to_owned()).await?;
        let scope = OperationScope::new(device_id, "POST /bots/{id}/connection-requests", &bot.id, key);
        let bot_id_action = bot.id.clone();
        let plugin_action = suggestion.plugin_id.clone();
        let name_action = suggestion.name.clone();
        let parsed_input = json!({ "pluginId": plugin_id });
        let result = self
            .execute_idempotent(scope, parsed_input, move || {
                Box::pin(async move {
                    connection_requested(bot_id_action, plugin_action.clone(), name_action.clone())
                        .await
                        .map_err(action_failed)?;
                    Ok(json!({ "pluginId": plugin_action, "name": name_action, "status": "sent" }))
                })
            })
            .await?;
        parse_bot_connection_request_receipt(&result).map_err(|e| HostError::msg(e.message()))
    }

    // --- Presets ---------------------------------------------------------------------

    /// `presets`.
    pub fn presets(&self) -> HostResult<Value> {
        let Some(presets) = self.options().presets.clone() else {
            return Err(service_error(ErrorCode::NotFound, "This endpoint is unavailable.", 404));
        };
        let now = self.now_ms();
        let days = now.div_euclid(86_400_000);
        let current_year = civil_from_days(days).0;
        let rows: Vec<Value> = presets
            .list()
            .into_iter()
            .take(BOT_PRESETS_MAX)
            .map(|preset| {
                let chips: Vec<Value> = preset
                    .suggested_connections
                    .iter()
                    .filter_map(|plugin| connection_suggestion_for(plugin))
                    .take(8)
                    .map(|chip| json!({ "pluginId": chip.plugin_id, "name": chip.name, "iconId": chip.icon_id }))
                    .collect();
                let mut row = Object::new();
                row.insert("id", preset.id.into());
                row.insert("name", preset.name.into());
                row.insert("subtitle", preset.subtitle.into());
                row.insert(
                    "avatar",
                    json!({ "version": 1, "shape": preset.avatar_shape, "color": preset.avatar_color }),
                );
                row.insert("suggestedConnections", Value::Array(chips));
                if let Some((name, schedule)) = &preset.suggested_routine {
                    let label =
                        aiden_bots::routine_label::format_bot_routine_label(schedule, Some(current_year as i32));
                    row.insert("suggestedRoutine", json!({ "name": name, "label": label }));
                }
                Value::Object(row)
            })
            .collect();
        parse_bot_preset_list(&json!({ "presets": rows })).map_err(|e| HostError::msg(e.message()))
    }

    /// `templates`.
    pub async fn templates(&self) -> HostResult<Value> {
        let Some(presets) = self.options().presets.clone() else {
            return Err(service_error(ErrorCode::NotFound, "This endpoint is unavailable.", 404));
        };
        let Some(made_fut) = presets.preset_bots() else {
            return Err(service_error(ErrorCode::NotFound, "This endpoint is unavailable.", 404));
        };
        let made = made_fut.await.map_err(action_failed_host)?;
        let list = self.presets()?;
        let all = presets.list();
        let mut rows = Vec::new();
        if let Some(rows_arr) = list.get("presets").and_then(Value::as_array) {
            for row in rows_arr {
                let id = row.get("id").and_then(Value::as_str).unwrap_or("");
                if let Some(preset) = all.iter().find(|candidate| candidate.id == id) {
                    let mut merged = row.clone();
                    if let Some(obj) = merged.as_object_mut() {
                        let fields = bot_template_fields(
                            preset.version,
                            &preset.instructions,
                            &preset.sample,
                            made.get(id).map(String::as_str),
                        );
                        for (k, v) in fields {
                            obj.insert(k, v);
                        }
                    }
                    rows.push(merged);
                }
            }
        }
        parse_bot_template_list(&json!({ "presets": rows })).map_err(|e| HostError::msg(e.message()))
    }

    /// `introduceCreated`.
    pub fn introduce_created(&self, bot_id: &str) {
        if let Some(presets) = &self.options().presets {
            presets.introduce(bot_id.to_owned());
        }
    }

    /// `createFromPreset`.
    pub async fn create_from_preset(
        &self,
        device_id: &str,
        key: &str,
        input: &Value,
        templates: bool,
    ) -> HostResult<Value> {
        let Some(presets) = self.options().presets.clone() else {
            return Err(service_error(ErrorCode::NotFound, "This endpoint is unavailable.", 404));
        };
        let versioned = templates && input.as_object().is_some_and(|obj| obj.contains_key("version"));
        let (preset_id, version, parsed_input) = if versioned {
            let (preset_id, version) =
                parse_or_invalid(parse_bot_template_create_request(input), "The template request is invalid.")?;
            (preset_id.clone(), Some(version), json!({ "presetId": preset_id, "version": version }))
        } else {
            let preset_id =
                parse_or_invalid(parse_bot_preset_create_request(input), "The starter Bot request is invalid.")?;
            (preset_id.clone(), None, json!({ "presetId": preset_id }))
        };
        if !presets.list().iter().any(|preset| preset.id == preset_id) {
            return Err(service_error(ErrorCode::NotFound, "That starter Bot isn't available.", 404));
        }
        let scope = OperationScope::new(device_id, "POST /bots/from-preset", &preset_id, key);
        let preset_action = preset_id.clone();
        let device_action = device_id.to_owned();
        let outcome = self
            .execute_idempotent(scope, parsed_input, move || {
                Box::pin(async move {
                    match presets.create(preset_action, device_action, version).await {
                        Ok(outcome) => Ok(json!({
                            "botId": outcome.bot_id,
                            "created": outcome.created,
                        })),
                        Err(error) => {
                            if let HostError::Message(message) = &error
                                && message == BOT_TEMPLATE_STALE_MESSAGE
                            {
                                return Err(action_failed(service_error(
                                    ErrorCode::RevisionConflict,
                                    BOT_TEMPLATE_STALE_MESSAGE,
                                    409,
                                )));
                            }
                            Err(action_failed(error))
                        }
                    }
                })
            })
            .await?;
        let bot_id = outcome.get("botId").and_then(Value::as_str).unwrap_or("").to_owned();
        let created = outcome.get("created").and_then(Value::as_bool).unwrap_or(false);
        if created {
            self.notify_bots_changed(Some(&bot_id));
        }
        let bot = self.options().bots.summary_of(bot_id).await?;
        parse_bot_preset_create_result(&json!({ "created": created, "bot": bot }))
            .map_err(|e| HostError::msg(e.message()))
    }

    /// `openEvents`: the session's SSE cursor.
    pub async fn open_events_cursor(
        &self,
        device_id: &str,
        bot_id: &str,
        options: AudienceOptions,
        admit: &(dyn Fn() -> HostResult<()> + Send + Sync),
    ) -> HostResult<Box<dyn SseCursor>> {
        let bot = self
            .options()
            .bots
            .bot(bot_id.to_owned())
            .await
            .map_err(|e| map_session_error(BotSessionError::with_message("bot_missing", e.to_string()), false))?;
        let audience = self.audience(options);
        let projector = self.live_projector(&bot.id).await.map_err(|e| {
            map_session_error(BotSessionError::with_message("unavailable", e.to_string()), audience.handoffs)
        })?;
        projector.refresh().await.map_err(|e| {
            map_session_error(BotSessionError::with_message("unavailable", e.to_string()), audience.handoffs)
        })?;
        if projector.is_closed() {
            self.options().bots.bot(bot.id.clone()).await?;
            return Err(ServiceError::new(ErrorCode::OperationStale, "This Bot's chat closed. Try again.", 409)
                .retryable()
                .into());
        }
        admit()?;
        let subscriber = Subscriber::new(audience);
        subscriber.frames.lock().unwrap_or_else(|e| e.into_inner()).push_back(projector.snapshot_frame(&audience));
        let unsubscribe = projector.subscribe(Arc::clone(&subscriber));
        let control = Arc::new(CursorControl {
            closed: AtomicBool::new(false),
            notify: Arc::clone(&subscriber.wake),
            close_fn: Mutex::new(None),
        });
        let inner = Arc::clone(&self.inner);
        let device_owned = device_id.to_owned();
        let control_for_close = Arc::clone(&control);
        *control.close_fn.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(move || {
            unsubscribe.call();
            let mut subs = inner.subscriptions.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(owned) = subs.get_mut(&device_owned) {
                owned.retain(|handle| !Arc::ptr_eq(handle, &control_for_close));
                if owned.is_empty() {
                    subs.remove(&device_owned);
                }
            }
            control_for_close.notify.notify_waiters();
        }));
        {
            let mut subs = self.inner.subscriptions.lock().unwrap_or_else(|e| e.into_inner());
            subs.entry(device_id.to_owned()).or_default().push(Arc::clone(&control));
        }
        subscriber.wake();
        let cursor_wake = Arc::clone(&subscriber.wake);
        Ok(Box::new(BotSessionCursor {
            subscriber,
            control,
            epoch: projector.epoch(),
            ended: false,
            notify: cursor_wake,
        }))
    }
}

fn parse_bot_resume_acknowledgement(value: &Value) -> Result<RuntimeResumeOptions, aiden_remote_proto::ProtoError> {
    let Some(obj) = value.as_object() else {
        return Err(aiden_remote_proto::ProtoError::new("Invalid Bot resume acknowledgement."));
    };
    if obj
        .keys()
        .any(|k| !matches!(k.as_str(), "acknowledgeUnknownCost" | "expectedSubmissionId" | "expectedCostReceiptId"))
    {
        return Err(aiden_remote_proto::ProtoError::new("Invalid Bot resume acknowledgement."));
    }
    let ack = obj.get("acknowledgeUnknownCost");
    let submission = obj.get("expectedSubmissionId");
    let receipt = obj.get("expectedCostReceiptId");
    if ack.is_none() && submission.is_none() && receipt.is_none() {
        return Ok(RuntimeResumeOptions::default());
    }
    let source_ok = submission
        .and_then(Value::as_str)
        .is_some_and(|s| (1..=32).contains(&s.len()) && !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit()));
    let receipt_ok = receipt.and_then(Value::as_str).is_some_and(|s| {
        s.strip_prefix("cost_")
            .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
    });
    if ack.and_then(Value::as_bool) != Some(true) || !source_ok || !receipt_ok {
        return Err(aiden_remote_proto::ProtoError::new(
            "Cost acknowledgement must name the interrupted work and exact unconfirmed cost.",
        ));
    }
    Ok(RuntimeResumeOptions {
        acknowledge_unknown_cost: true,
        expected_submission_id: submission.and_then(Value::as_str).map(str::to_owned),
        expected_cost_receipt_id: receipt.and_then(Value::as_str).map(str::to_owned),
    })
}

/// `botMessageText`: text files follow the words the way the desktop Bot chat sends them.
pub fn bot_message_text(text: &str, attachments: &[Object]) -> String {
    let mut body = text.to_owned();
    for attachment in attachments {
        if attachment.get("kind").and_then(Value::as_str) == Some("text")
            && let Some(file_text) = attachment.get("text").and_then(Value::as_str).filter(|t| !t.is_empty())
        {
            let name = attachment.get("name").and_then(Value::as_str).unwrap_or("");
            body = format!("{body}\n\n{name}:\n{file_text}");
        }
    }
    body
}

impl RemoteBotSessionHost for AidenRemoteBotSessionService {
    fn session<'a>(&'a self, bot_id: &'a str, audience: BotSessionAudience) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move { AidenRemoteBotSessionService::session(self, bot_id, audience.into()).await })
    }

    fn open_events<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        audience: BotSessionAudience,
        admit: &'a (dyn Fn() -> HostResult<()> + Send + Sync),
    ) -> BoxFut<'a, HostResult<Box<dyn SseCursor>>> {
        Box::pin(async move { self.open_events_cursor(device_id, bot_id, audience.into(), admit).await })
    }

    fn send<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        key: &'a str,
        body: &'a Value,
        handoffs: bool,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            AidenRemoteBotSessionService::send(
                self,
                device_id,
                bot_id,
                key,
                body,
                AudienceOptions { handoffs, ..AudienceOptions::default() },
            )
            .await
        })
    }

    fn resume<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        key: &'a str,
        body: &'a Value,
        handoffs: bool,
        routine_models: bool,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            AidenRemoteBotSessionService::resume(
                self,
                device_id,
                bot_id,
                key,
                body,
                AudienceOptions { handoffs, ..AudienceOptions::default() },
                routine_models,
            )
            .await
        })
    }

    fn dismiss<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        key: &'a str,
        body: &'a Value,
        handoffs: bool,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            AidenRemoteBotSessionService::dismiss(
                self,
                device_id,
                bot_id,
                key,
                body,
                AudienceOptions { handoffs, ..AudienceOptions::default() },
            )
            .await
        })
    }

    fn stop<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        key: &'a str,
        body: &'a Value,
        handoffs: bool,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            AidenRemoteBotSessionService::stop(
                self,
                device_id,
                bot_id,
                key,
                body,
                AudienceOptions { handoffs, ..AudienceOptions::default() },
            )
            .await
        })
    }

    fn answer_question<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        wait_id: &'a str,
        key: &'a str,
        body: &'a Value,
        handoffs: bool,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            AidenRemoteBotSessionService::answer_question(
                self,
                device_id,
                bot_id,
                wait_id,
                key,
                body,
                AudienceOptions { handoffs, ..AudienceOptions::default() },
            )
            .await
        })
    }

    fn owns_approval(&self, approval_id: &str) -> bool {
        AidenRemoteBotSessionService::owns_approval(self, approval_id)
    }

    fn respond_approval<'a>(
        &'a self,
        device_id: &'a str,
        approval_id: &'a str,
        decision: &'a str,
        key: &'a str,
        scope: Option<&'a str>,
        allowed: bool,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            AidenRemoteBotSessionService::respond_approval(self, device_id, approval_id, decision, key, scope, allowed)
                .await
        })
    }

    fn list_routines<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move { AidenRemoteBotSessionService::list_routines(self, bot_id).await })
    }

    fn create_routine<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move { AidenRemoteBotSessionService::create_routine(self, device_id, bot_id, key, body).await })
    }

    fn update_routine<'a>(
        &'a self,
        bot_id: &'a str,
        routine_id: &'a str,
        revision: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(
            async move { AidenRemoteBotSessionService::update_routine(self, bot_id, routine_id, revision, body).await },
        )
    }

    fn delete_routine<'a>(
        &'a self,
        bot_id: &'a str,
        routine_id: &'a str,
        revision: &'a str,
    ) -> BoxFut<'a, HostResult<()>> {
        Box::pin(async move { AidenRemoteBotSessionService::delete_routine(self, bot_id, routine_id, revision).await })
    }

    fn supports_routines(&self) -> bool {
        AidenRemoteBotSessionService::supports_routines(self)
    }

    fn request_connection<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(
            async move { AidenRemoteBotSessionService::request_connection(self, device_id, bot_id, key, body).await },
        )
    }

    fn supports_connection_requests(&self) -> bool {
        AidenRemoteBotSessionService::supports_connection_requests(self)
    }

    fn presets(&self) -> BoxFut<'_, HostResult<Value>> {
        Box::pin(async move { AidenRemoteBotSessionService::presets(self) })
    }

    fn create_from_preset<'a>(
        &'a self,
        device_id: &'a str,
        key: &'a str,
        body: &'a Value,
        templates: bool,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            AidenRemoteBotSessionService::create_from_preset(self, device_id, key, body, templates).await
        })
    }

    fn supports_presets(&self) -> bool {
        AidenRemoteBotSessionService::supports_presets(self)
    }

    fn supports_templates(&self) -> bool {
        AidenRemoteBotSessionService::supports_templates(self)
    }

    fn templates(&self) -> BoxFut<'_, HostResult<Value>> {
        Box::pin(async move { AidenRemoteBotSessionService::templates(self).await })
    }

    fn introduce_created(&self, bot_id: &str) {
        AidenRemoteBotSessionService::introduce_created(self, bot_id);
    }

    fn supports_older_entries(&self) -> bool {
        true
    }

    fn older_entries<'a>(
        &'a self,
        bot_id: &'a str,
        before: &'a str,
        limit: Option<u32>,
        audience: BotSessionAudience,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            AidenRemoteBotSessionService::older_entries(self, bot_id, before, limit, audience.into()).await
        })
    }

    fn supports_activity(&self) -> bool {
        AidenRemoteBotSessionService::supports_activity(self)
    }

    fn supports_withdraw_queued(&self) -> bool {
        AidenRemoteBotSessionService::supports_activity(self)
    }

    fn withdraw_queued<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        submission_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            AidenRemoteBotSessionService::withdraw_queued(self, device_id, bot_id, submission_id, key, body).await
        })
    }

    fn supports_images(&self) -> bool {
        true
    }

    fn shared_image<'a>(&'a self, bot_id: &'a str, entry_id: &'a str) -> BoxFut<'a, HostResult<BotImageContent>> {
        Box::pin(async move { AidenRemoteBotSessionService::shared_image(self, bot_id, entry_id).await })
    }

    fn supports_attachments(&self) -> bool {
        AidenRemoteBotSessionService::supports_attachments(self)
    }

    fn upload_attachment<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move { AidenRemoteBotSessionService::upload_attachment(self, device_id, bot_id, body).await })
    }

    fn remove_attachment<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        attachment_id: &'a str,
    ) -> BoxFut<'a, HostResult<()>> {
        Box::pin(async move {
            AidenRemoteBotSessionService::remove_attachment(self, device_id, bot_id, attachment_id).await
        })
    }

    fn supports_handoffs(&self) -> bool {
        AidenRemoteBotSessionService::supports_handoffs(self)
    }

    fn answer_handoff<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        wait_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            AidenRemoteBotSessionService::answer_handoff(
                self,
                device_id,
                bot_id,
                wait_id,
                key,
                body,
                AudienceOptions { handoffs: true, ..AudienceOptions::default() },
            )
            .await
        })
    }

    fn open_handoff_on_mac<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        wait_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            AidenRemoteBotSessionService::open_handoff_on_mac(self, device_id, bot_id, wait_id, key, body).await
        })
    }

    fn pause<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            AidenRemoteBotSessionService::pause(
                self,
                device_id,
                bot_id,
                key,
                body,
                AudienceOptions { handoffs: true, ..AudienceOptions::default() },
            )
            .await
        })
    }

    fn unpause<'a>(&'a self, device_id: &'a str, bot_id: &'a str, key: &'a str) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            AidenRemoteBotSessionService::unpause(
                self,
                device_id,
                bot_id,
                key,
                AudienceOptions { handoffs: true, ..AudienceOptions::default() },
            )
            .await
        })
    }

    fn supports_access_requests(&self) -> bool {
        AidenRemoteBotSessionService::supports_access_requests(self)
    }

    fn answer_access_request<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        wait_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            AidenRemoteBotSessionService::answer_access_request(self, device_id, bot_id, wait_id, key, body).await
        })
    }

    fn supports_plans(&self) -> bool {
        AidenRemoteBotSessionService::supports_plans(self)
    }

    fn respond_plan<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        plan_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            AidenRemoteBotSessionService::respond_plan(self, device_id, bot_id, plan_id, key, body).await
        })
    }

    fn supports_issues(&self) -> bool {
        AidenRemoteBotSessionService::supports_issues(self)
    }

    fn act_issue<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        issue_id: &'a str,
        key: &'a str,
        body: &'a Value,
        access_requests: bool,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            AidenRemoteBotSessionService::act_issue(
                self,
                device_id,
                bot_id,
                issue_id,
                key,
                body,
                ActIssueOptions { access_requests },
            )
            .await
        })
    }

    fn open_issue_count<'a>(&'a self, bot_id: &'a str, access_requests: bool) -> Option<BoxFut<'a, HostResult<u64>>> {
        Some(Box::pin(async move {
            AidenRemoteBotSessionService::open_issue_count(self, bot_id, AccessCountOptions { access_requests }).await
        }))
    }

    fn supports_memory(&self) -> bool {
        AidenRemoteBotSessionService::supports_memory(self)
    }

    fn memory<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move { AidenRemoteBotSessionService::memory(self, bot_id).await })
    }

    fn edit_memory<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move { AidenRemoteBotSessionService::edit_memory(self, device_id, bot_id, key, body).await })
    }

    fn supports_proactive(&self) -> bool {
        AidenRemoteBotSessionService::supports_proactive(self)
    }

    fn respond_routine_proposal<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        proposal_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            AidenRemoteBotSessionService::respond_routine_proposal(self, device_id, bot_id, proposal_id, key, body)
                .await
        })
    }

    fn routine_suggestions<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move { AidenRemoteBotSessionService::routine_suggestions(self, bot_id).await })
    }

    fn routine_notification_feed<'a>(
        &'a self,
        since: Option<&'a str>,
        audience: BotNotificationAudience,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            AidenRemoteBotSessionService::routine_notification_feed(
                self,
                since,
                NotificationOptions {
                    issues: audience.issues,
                    peers: audience.peers,
                    messaging: audience.messaging,
                    access_requests: audience.access_requests,
                },
            )
            .await
        })
    }

    fn supports_settings_changes(&self) -> bool {
        AidenRemoteBotSessionService::supports_settings_changes(self)
    }

    fn respond_settings_change<'a>(
        &'a self,
        bot_id: &'a str,
        change_id: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(
            async move { AidenRemoteBotSessionService::respond_settings_change(self, bot_id, change_id, body).await },
        )
    }

    fn supports_suggestions(&self) -> bool {
        AidenRemoteBotSessionService::supports_suggestions(self)
    }

    fn respond_skill_proposal<'a>(
        &'a self,
        bot_id: &'a str,
        proposal_id: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(
            async move { AidenRemoteBotSessionService::respond_skill_proposal(self, bot_id, proposal_id, body).await },
        )
    }

    fn respond_lesson<'a>(
        &'a self,
        bot_id: &'a str,
        lesson_id: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move { AidenRemoteBotSessionService::respond_lesson(self, bot_id, lesson_id, body).await })
    }

    fn remove_lesson<'a>(
        &'a self,
        bot_id: &'a str,
        lesson_id: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move { AidenRemoteBotSessionService::remove_lesson(self, bot_id, lesson_id, body).await })
    }

    fn undo_learning<'a>(
        &'a self,
        bot_id: &'a str,
        receipt_id: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move { AidenRemoteBotSessionService::undo_learning(self, bot_id, receipt_id, body).await })
    }
}

// ---------------------------------------------------------------------------
// Runtime adapter over the real BotSessionService
// ---------------------------------------------------------------------------

fn durable_view_to_runtime(
    view: &aiden_bot_runtime::active_transcript_watch::ActiveConversationView,
) -> ConversationView {
    ConversationView {
        entries: view.entries.iter().filter_map(|entry| serde_json::to_value(entry).ok()).collect(),
        docs: view.docs.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
    }
}

struct RealConversationWatch {
    active: Arc<aiden_bot_runtime::active_transcript_watch::ActiveConversationWatch>,
    conversation: aiden_bot_runtime::durable_harness::DurableConversation,
    closed: Arc<tokio::sync::Notify>,
    is_closed: Arc<AtomicBool>,
    started: AtomicBool,
}

impl RuntimeConversationWatch for RealConversationWatch {
    fn value(&self) -> ConversationView {
        durable_view_to_runtime(&self.active.value())
    }

    fn start(&self, listener: Arc<dyn Fn(ConversationView) -> BoxFut<'static, ()> + Send + Sync>) {
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }
        self.active.start(move |view| {
            let frame = durable_view_to_runtime(&view);
            listener(frame)
        });
    }

    fn stop(&self) -> BoxFut<'static, ()> {
        let active = Arc::clone(&self.active);
        let is_closed = Arc::clone(&self.is_closed);
        let closed = Arc::clone(&self.closed);
        Box::pin(async move {
            let _ = active.stop().await;
            is_closed.store(true, Ordering::SeqCst);
            closed.notify_waiters();
        })
    }

    fn closed(&self) -> BoxFut<'static, ()> {
        let closed = Arc::clone(&self.closed);
        let is_closed = Arc::clone(&self.is_closed);
        let conversation = self.conversation.clone();
        Box::pin(async move {
            loop {
                let notified = closed.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if is_closed.load(Ordering::SeqCst) || conversation.is_closed() {
                    return;
                }
                tokio::select! {
                    _ = notified => {
                        return;
                    }
                    () = tokio::time::sleep(Duration::from_millis(25)) => {}
                }
            }
        })
    }
}

struct RealConversation {
    conversation: aiden_bot_runtime::durable_harness::DurableConversation,
}

impl RuntimeConversation for RealConversation {
    fn watch(&self) -> BoxFut<'static, Result<Arc<dyn RuntimeConversationWatch>, String>> {
        let conversation = self.conversation.clone();
        Box::pin(async move {
            let active = aiden_bot_runtime::active_transcript_watch::watch_active_conversation(conversation.clone())
                .await
                .map_err(|e| e.to_string())?;
            Ok(Arc::new(RealConversationWatch {
                active: Arc::new(active),
                conversation,
                closed: Arc::new(tokio::sync::Notify::new()),
                is_closed: Arc::new(AtomicBool::new(false)),
                started: AtomicBool::new(false),
            }) as Arc<dyn RuntimeConversationWatch>)
        })
    }
}

/// The real runtime adapter: `AidenRemoteBotSessionRuntime` over [`BotSessionService`].
pub struct BotSessionServiceRuntime {
    pub service: BotSessionService,
}

impl BotSessionServiceRuntime {
    pub fn new(service: BotSessionService) -> Self {
        Self { service }
    }

    fn map_failure(error: String) -> BotSessionError {
        let lower = error.to_lowercase();
        let reason = if lower.contains("paused") {
            "paused_by_person"
        } else if lower.contains("needs an ai model") {
            "needs_model"
        } else if lower.contains("not available right now") {
            "model_error"
        } else if lower.contains("another aiden") {
            "unavailable"
        } else if lower.contains("access changed") {
            "access_changed"
        } else if lower.contains("no longer exists") {
            "bot_missing"
        } else if lower.contains("interrupted while working") {
            "bot_paused"
        } else if lower.contains("spending limit") {
            "spending_limit"
        } else {
            ""
        };
        if reason.is_empty() {
            BotSessionError::with_message("", error)
        } else {
            BotSessionError::with_message(reason, error)
        }
    }

    fn map_runtime_failure(failure: BotSessionFailure) -> BotSessionError {
        match failure.reason {
            Some(reason) => {
                let text = reason.as_str();
                // The desktop service has no spending_unconfirmed reason; report it as spending_limit's
                // sibling when the message names unconfirmed cost.
                if failure.message.to_lowercase().contains("unconfirmed") {
                    BotSessionError::with_message("spending_unconfirmed", failure.message)
                } else {
                    BotSessionError::with_message(text, failure.message)
                }
            }
            None => Self::map_failure(failure.message),
        }
    }

    fn state_from_service(&self, state: RuntimeBotSessionState, bot_id: &str) -> BotSessionState {
        let mut mapped = state_from_runtime(&state);
        if matches!(mapped, BotSessionState::Interrupted { .. })
            && let Some(blocked) = self.service.blocked(bot_id)
            && let BotSessionState::Interrupted { blocked: slot, .. } = &mut mapped
        {
            *slot = Some(blocked);
        }
        mapped
    }
}

impl AidenRemoteBotSessionRuntime for BotSessionServiceRuntime {
    fn send(
        &self,
        bot_id: String,
        input: RuntimeSendInput,
    ) -> BoxFut<'static, Result<RuntimeSendResult, BotSessionError>> {
        self.send_inner(bot_id, input)
    }

    fn resume(
        &self,
        bot_id: String,
        request_id: String,
        options: RuntimeResumeOptions,
    ) -> BoxFut<'static, Result<BotSessionState, BotSessionError>> {
        self.resume_inner(bot_id, request_id, options)
    }

    fn dismiss(&self, bot_id: String, request_id: String) -> BoxFut<'static, Result<BotSessionState, BotSessionError>> {
        self.dismiss_inner(bot_id, request_id)
    }

    fn stop(&self, bot_id: String) -> BoxFut<'static, Result<BotSessionState, BotSessionError>> {
        self.stop_inner(bot_id)
    }

    fn pause(&self, bot_id: String, by: String) -> BoxFut<'static, Result<BotSessionState, BotSessionError>> {
        self.pause_inner(bot_id, by)
    }

    fn unpause(&self, bot_id: String) -> BoxFut<'static, Result<BotSessionState, BotSessionError>> {
        self.unpause_inner(bot_id)
    }

    fn state(&self, bot_id: String) -> BoxFut<'static, Result<BotSessionState, BotSessionError>> {
        self.state_inner(bot_id)
    }

    fn conversation(&self, bot_id: String) -> BoxFut<'static, Result<Arc<dyn RuntimeConversation>, BotSessionError>> {
        self.conversation_inner(bot_id)
    }

    fn quiet_inputs(
        &self,
        bot_id: String,
        submission_ids: Vec<String>,
    ) -> BoxFut<'static, Result<HashMap<String, bool>, BotSessionError>> {
        self.quiet_inputs_inner(bot_id, submission_ids)
    }

    fn placed_submissions(&self, bot_id: String) -> BoxFut<'static, Result<HashMap<String, String>, BotSessionError>> {
        let service = self.service.clone();
        Box::pin(
            async move { service.placed_submissions(&bot_id).await.map_err(BotSessionServiceRuntime::map_failure) },
        )
    }

    fn withdraw(
        &self,
        bot_id: String,
        submission_id: String,
        person_only: bool,
    ) -> BoxFut<'static, Result<String, BotSessionError>> {
        let service = self.service.clone();
        Box::pin(async move {
            let outcome = service
                .withdraw(&bot_id, &submission_id, person_only)
                .await
                .map_err(BotSessionServiceRuntime::map_failure)?;
            Ok(match outcome {
                BotWithdrawResult::Withdrawn => "withdrawn",
                BotWithdrawResult::Started => "started",
                BotWithdrawResult::Gone => "gone",
            }
            .to_owned())
        })
    }
}

impl BotSessionServiceRuntime {
    fn send_inner(
        &self,
        bot_id: String,
        input: RuntimeSendInput,
    ) -> BoxFut<'static, Result<RuntimeSendResult, BotSessionError>> {
        // Clone the service handle: it is an Arc internally.
        let service = self.service.clone();
        Box::pin(async move {
            let mut send = BotSendInput::new(input.text);
            send.request_id = Some(input.request_id);
            send.when_busy = input.when_busy;
            send.attachments = input
                .attachments
                .into_iter()
                .map(|image| aiden_bot_runtime::bot_session_service::BotInputAttachment {
                    mime_type: image.mime_type,
                    data: image.data,
                })
                .collect();
            match service.try_send(&bot_id, send).await {
                Ok(result) => Ok(RuntimeSendResult { submission_id: result.submission_id, deduped: result.deduped }),
                Err(failure) => Err(BotSessionServiceRuntime::map_runtime_failure(failure)),
            }
        })
    }

    fn resume_inner(
        &self,
        bot_id: String,
        request_id: String,
        options: RuntimeResumeOptions,
    ) -> BoxFut<'static, Result<BotSessionState, BotSessionError>> {
        let runtime = BotSessionServiceRuntime { service: self.service.clone() };
        Box::pin(async move {
            let operation_id = if request_id.is_empty() { None } else { Some(request_id.as_str()) };
            let resume_options = if options.acknowledge_unknown_cost {
                Some(BotResumeOperationOptions {
                    acknowledge_unknown_cost: true,
                    expected_submission_id: options.expected_submission_id,
                    expected_cost_receipt_id: options.expected_cost_receipt_id,
                })
            } else {
                None
            };
            let result =
                runtime.service.resume_with_options(&bot_id, operation_id, resume_options.as_ref()).await.map_err(
                    |message| {
                        let error = BotSessionServiceRuntime::map_failure(message);
                        if error.reason.is_empty() {
                            BotSessionError::with_message("spending_unconfirmed", error.message)
                        } else {
                            error
                        }
                    },
                );
            match result {
                Ok(_) => {
                    let state = runtime.service.state(&bot_id).await.map_err(BotSessionServiceRuntime::map_failure)?;
                    Ok(runtime.state_from_service(state, &bot_id))
                }
                Err(error) => Err(error),
            }
        })
    }

    fn dismiss_inner(
        &self,
        bot_id: String,
        request_id: String,
    ) -> BoxFut<'static, Result<BotSessionState, BotSessionError>> {
        let runtime = BotSessionServiceRuntime { service: self.service.clone() };
        Box::pin(async move {
            match runtime.service.dismiss_request(&bot_id, &request_id).await {
                Ok(state) => Ok(runtime.state_from_service(state, &bot_id)),
                Err(message) => Err(BotSessionServiceRuntime::map_failure(message)),
            }
        })
    }

    fn stop_inner(&self, bot_id: String) -> BoxFut<'static, Result<BotSessionState, BotSessionError>> {
        let runtime = BotSessionServiceRuntime { service: self.service.clone() };
        Box::pin(async move {
            runtime.service.stop(&bot_id).await.map_err(BotSessionServiceRuntime::map_failure)?;
            let state = runtime.service.state(&bot_id).await.map_err(BotSessionServiceRuntime::map_failure)?;
            Ok(runtime.state_from_service(state, &bot_id))
        })
    }

    fn pause_inner(&self, bot_id: String, by: String) -> BoxFut<'static, Result<BotSessionState, BotSessionError>> {
        let runtime = BotSessionServiceRuntime { service: self.service.clone() };
        Box::pin(async move {
            let origin = match by.as_str() {
                "phone" => aiden_bots::pause_store::BotPauseOrigin::Phone,
                _ => aiden_bots::pause_store::BotPauseOrigin::Mac,
            };
            runtime.service.pause(&bot_id, origin).await.map_err(BotSessionServiceRuntime::map_failure)?;
            let state = runtime.service.state(&bot_id).await.map_err(BotSessionServiceRuntime::map_failure)?;
            Ok(runtime.state_from_service(state, &bot_id))
        })
    }

    fn unpause_inner(&self, bot_id: String) -> BoxFut<'static, Result<BotSessionState, BotSessionError>> {
        let runtime = BotSessionServiceRuntime { service: self.service.clone() };
        Box::pin(async move {
            runtime.service.unpause(&bot_id).await.map_err(BotSessionServiceRuntime::map_failure)?;
            let state = runtime.service.state(&bot_id).await.map_err(BotSessionServiceRuntime::map_failure)?;
            Ok(runtime.state_from_service(state, &bot_id))
        })
    }

    fn state_inner(&self, bot_id: String) -> BoxFut<'static, Result<BotSessionState, BotSessionError>> {
        let runtime = BotSessionServiceRuntime { service: self.service.clone() };
        Box::pin(async move {
            let state = runtime.service.state(&bot_id).await.map_err(BotSessionServiceRuntime::map_failure)?;
            Ok(runtime.state_from_service(state, &bot_id))
        })
    }

    fn conversation_inner(
        &self,
        bot_id: String,
    ) -> BoxFut<'static, Result<Arc<dyn RuntimeConversation>, BotSessionError>> {
        let service = self.service.clone();
        Box::pin(async move {
            let conversation = service.conversation(&bot_id).await.map_err(BotSessionServiceRuntime::map_failure)?;
            Ok(Arc::new(RealConversation { conversation }) as Arc<dyn RuntimeConversation>)
        })
    }

    fn quiet_inputs_inner(
        &self,
        bot_id: String,
        submission_ids: Vec<String>,
    ) -> BoxFut<'static, Result<HashMap<String, bool>, BotSessionError>> {
        let service = self.service.clone();
        Box::pin(async move {
            let quiet = service.quiet_inputs(&bot_id, &submission_ids);
            Ok(submission_ids
                .into_iter()
                .map(|id| {
                    let is_quiet = quiet.contains(&id);
                    (id, is_quiet)
                })
                .collect())
        })
    }
}

// ---------------------------------------------------------------------------
// Production adapters for the real domain services
// ---------------------------------------------------------------------------

impl PlansPort for Arc<aiden_bots::plans::plans::BotPlans> {
    fn current(&self, bot_id: String, plan_id: Option<String>) -> BoxFut<'static, HostResult<Option<BotPlanView>>> {
        let plans = Arc::clone(self);
        Box::pin(async move {
            aiden_bots::plans::plans::BotPlans::current(plans.as_ref(), &bot_id, plan_id.as_deref())
                .wait()
                .map_err(|error| HostError::msg(error.to_string()))
        })
    }

    fn respond(&self, bot_id: String, plan_id: String, decision: String) -> BoxFut<'static, HostResult<String>> {
        let plans = Arc::clone(self);
        Box::pin(async move {
            let decision = match decision.as_str() {
                "approve" => aiden_bots::plans::model::BotPlanDecision::Approve,
                "not_now" => aiden_bots::plans::model::BotPlanDecision::NotNow,
                "stop" => aiden_bots::plans::model::BotPlanDecision::Stop,
                _ => return Err(invalid_request("The plan response is invalid.")),
            };
            let outcome = aiden_bots::plans::plans::BotPlans::respond(plans.as_ref(), &bot_id, &plan_id, decision)
                .wait()
                .map_err(|error| HostError::msg(error.to_string()))?;
            Ok(match outcome {
                aiden_bots::plans::plans::BotPlanRespondOutcome::Done => "done",
                aiden_bots::plans::plans::BotPlanRespondOutcome::NotWaiting => "not_waiting",
            }
            .to_owned())
        })
    }

    fn on_change(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Subscription {
        let subscription = aiden_bots::plans::plans::BotPlans::on_change(
            self.as_ref(),
            Arc::new(move |bot_id: &str| listener(bot_id)),
        );
        Subscription::new(move || subscription.off())
    }
}

impl MemoryPort for Arc<dyn aiden_bots::memory::service::BotMemoryRuntime> {
    fn view(&self, bot_id: String) -> BoxFut<'static, HostResult<MemoryView>> {
        let service = Arc::clone(self);
        Box::pin(async move {
            let view = aiden_bots::memory::service::BotMemoryService::view(service.as_ref(), &bot_id)
                .map_err(|error| HostError::msg(error.to_string()))?;
            Ok(MemoryView::from(&view))
        })
    }

    fn edit(&self, bot_id: String, edit: MemoryEdit) -> BoxFut<'static, HostResult<MemoryEditResult>> {
        let service = Arc::clone(self);
        Box::pin(async move {
            let edit = match edit {
                MemoryEdit::Replace { target, entry_id, text } => aiden_bots::memory::types::BotMemoryEdit::Replace {
                    target: aiden_bots::memory::types::BotMemoryTarget::parse(&target)
                        .ok_or_else(|| HostError::msg("The memory target is invalid."))?,
                    entry_id,
                    text,
                },
                MemoryEdit::Remove { target, entry_id } => aiden_bots::memory::types::BotMemoryEdit::Remove {
                    target: aiden_bots::memory::types::BotMemoryTarget::parse(&target)
                        .ok_or_else(|| HostError::msg("The memory target is invalid."))?,
                    entry_id,
                },
                MemoryEdit::Clear => aiden_bots::memory::types::BotMemoryEdit::Clear,
            };
            let input = aiden_bots::memory::types::BotMemoryEditInput { bot_id, edit };
            let result = aiden_bots::memory::service::BotMemoryService::edit(service.as_ref(), &input)
                .map_err(|error| HostError::msg(error.to_string()))?;
            Ok(MemoryEditResult {
                ok: result.ok,
                code: result.code.map(|code| code.as_str().to_owned()),
                message: result.message,
                view: MemoryView::from(&result.view),
            })
        })
    }
}

fn routine_data_from_real(routine: aiden_bots::scheduled_routines::BotRoutine) -> RoutineData {
    RoutineData {
        id: routine.id,
        bot_id: routine.bot_id,
        name: routine.name,
        prompt: routine.prompt,
        schedule: routine
            .schedule
            .as_ref()
            .and_then(|schedule| serde_json::to_value(schedule).ok())
            .unwrap_or(SjValue::Null),
        timezone: routine.timezone,
        label: routine.label,
        enabled: routine.enabled,
        next_run_at: routine.next_run_at,
        last_run_at: routine.last_run_at,
        last_result: routine.last_result,
        last_error: routine.last_error,
        updated_at: routine.updated_at,
    }
}

fn routine_schedule_from_value(value: &SjValue) -> HostResult<aiden_schedule::types::BotRoutineSchedule> {
    serde_json::from_value(value.clone()).map_err(|_| HostError::msg("Invalid routine schedule."))
}

impl RoutinesPort for aiden_bots::scheduled_routines::BotRoutineService {
    fn list(&self, bot_id: String) -> BoxFut<'static, HostResult<Vec<RoutineData>>> {
        let service = self.clone();
        Box::pin(async move { Ok(service.list(&bot_id).into_iter().map(routine_data_from_real).collect()) })
    }

    fn create(&self, input: RoutinePatch) -> BoxFut<'static, HostResult<RoutineData>> {
        let service = self.clone();
        Box::pin(async move {
            let schedule = routine_schedule_from_value(&input.schedule.unwrap_or(SjValue::Null))?;
            let routine = service
                .create(aiden_bots::scheduled_routines::BotRoutineCreateInput {
                    bot_id: input.bot_id,
                    name: input.name.unwrap_or_default(),
                    schedule,
                    prompt: input.prompt.unwrap_or_default(),
                    timezone: input.timezone,
                    source_proposal_id: None,
                    wake_up: None,
                    enabled: input.enabled,
                })
                .map_err(HostError::msg)?;
            Ok(routine_data_from_real(routine))
        })
    }

    fn update(&self, input: RoutinePatch) -> BoxFut<'static, HostResult<RoutineData>> {
        let service = self.clone();
        Box::pin(async move {
            let schedule = match input.schedule {
                Some(value) => Some(routine_schedule_from_value(&value)?),
                None => None,
            };
            let routine = service
                .update(aiden_bots::scheduled_routines::BotRoutineUpdateInput {
                    bot_id: input.bot_id,
                    id: input.id.unwrap_or_default(),
                    expected_updated_at: input.expected_updated_at.unwrap_or_default(),
                    name: input.name,
                    schedule,
                    prompt: input.prompt,
                    timezone: input.timezone,
                    enabled: input.enabled,
                })
                .map_err(HostError::msg)?;
            Ok(routine_data_from_real(routine))
        })
    }

    fn delete(&self, input: RoutinePatch) -> BoxFut<'static, HostResult<()>> {
        let service = self.clone();
        Box::pin(async move {
            service
                .delete(aiden_bots::scheduled_routines::BotRoutineDeleteInput {
                    bot_id: input.bot_id,
                    id: input.id.unwrap_or_default(),
                    expected_updated_at: input.expected_updated_at,
                })
                .map_err(HostError::msg)
        })
    }
}

impl IssuesPort for aiden_bots::issues::BotIssueService {
    fn list(&self, bot_id: String) -> BoxFut<'static, HostResult<Vec<StoredBotIssue>>> {
        let service = self.clone();
        Box::pin(async move {
            let rows = service.list(&bot_id, false).map_err(HostError::msg)?;
            Ok(rows
                .into_iter()
                .map(|issue| StoredBotIssue {
                    id: issue.id,
                    kind: serde_json::to_value(issue.kind)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .unwrap_or_default(),
                    title: issue.title,
                    body: issue.body,
                    routine_id: issue.routine_id,
                    actions: issue
                        .actions
                        .iter()
                        .map(|action| aj(&serde_json::to_value(action).unwrap_or(SjValue::Null)))
                        .collect(),
                    created_at_ms: issue.created_at as i64,
                    resolved_at_ms: issue.resolved_at.map(|v| v as i64),
                })
                .collect())
        })
    }

    fn act(&self, bot_id: String, issue_id: String, action: Value) -> BoxFut<'static, HostResult<String>> {
        let service = self.clone();
        Box::pin(async move {
            let parsed: aiden_bots::issues::store::BotIssueAction =
                serde_json::from_value(sj(&action)).map_err(|_| invalid_request("The issue action is invalid."))?;
            match service.act(&bot_id, &issue_id, &parsed) {
                Ok(result) => Ok(match result {
                    aiden_bots::issues::service::BotIssueActResult::Done => "done",
                    aiden_bots::issues::service::BotIssueActResult::NotOpen => "not_open",
                    aiden_bots::issues::service::BotIssueActResult::Invalid => "invalid",
                }
                .to_owned()),
                Err(aiden_bots::issues::service::BotIssueAllowFolderError::Stale(error)) => {
                    Err(ServiceError::new(ErrorCode::OperationStale, error.0, 409).retryable().into())
                }
                Err(aiden_bots::issues::service::BotIssueAllowFolderError::ReplayStale(error)) => {
                    Err(ServiceError::new(ErrorCode::OperationStale, error.to_string(), 409).retryable().into())
                }
                Err(aiden_bots::issues::service::BotIssueAllowFolderError::Other(message)) => {
                    Err(HostError::msg(message))
                }
            }
        })
    }

    fn on_change(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Subscription {
        let service = self.clone();
        let (tx, rx) = std::sync::mpsc::channel::<Box<dyn FnOnce() + Send>>();
        let _ = tx;
        let _ = rx;
        let off = service.on_change(move |bot_id| listener(bot_id));
        Subscription::new(move || off())
    }
}
