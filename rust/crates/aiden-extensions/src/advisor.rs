//! Port of `main/services/advisor-{attempt-store,context,runtime}.ts`:
//! durable no-replay advisor attempt journal, redacted/repaired context projection,
//! candidate catalog/shortlist, Ask-User-Question chooser, and `AdvisorRuntime`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_agent_core::{AgentMessage, AgentTool, AgentToolResult, CancelSignal, ToolFailure, ToolUpdates};
use aiden_agent_runtime::harness_context::{GenerationContextOptions, compact_generation_context};
use aiden_agent_runtime::ports::RuntimeExtension;
use aiden_agent_runtime::side_call_prefix::{
    SideCallContinuationOptions, SideCallContinuationRequestOptions, SideCallPrefix, side_call_continuation,
    side_call_model_key,
};
use aiden_composer_core::ask_user_question::{
    ASK_USER_MAX_LABEL_LENGTH, AskUserQuestion, AskUserQuestionAnswer, AskUserQuestionOption, AskUserQuestionResponse,
    parse_ask_user_questions,
};
use aiden_json::{Object, Value, json};
use aiden_pi_ai::{
    AssistantMessage, Content, ImageContent, Message, MessageContent, Model, StopReason, TextContent, ToolCall,
    ToolResultMessage, TranscriptContext, UserMessage,
};
use aiden_tools::seam::{ExecutionMode, ReplayPolicy};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::advisor_shared::{AdvisorSelectionV1, parse_advisor_selection};

// ===========================================================================
// Part 1: AdvisorAttemptStore (`main/services/advisor-attempt-store.ts`)
// ===========================================================================

/// `MAX_ADVISOR_ATTEMPTS`.
pub const MAX_ADVISOR_ATTEMPTS: usize = 512;

/// `AdvisorAttemptState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdvisorAttemptState {
    /// Prepared before dispatch.
    Prepared,
    /// Dispatch started.
    DispatchStarted,
    /// Completed with usable guidance.
    Completed,
    /// Failed.
    Failed,
    /// Cancelled or timed out.
    Cancelled,
    /// Process crashed after dispatch started.
    Unknown,
}

impl AdvisorAttemptState {
    fn is_terminal(self) -> bool {
        !matches!(self, Self::Prepared | Self::DispatchStarted)
    }
}

/// `AdvisorAttemptFailure`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdvisorAttemptFailure {
    /// No failure.
    None,
    /// Auth failure.
    Auth,
    /// Model unavailable.
    ModelUnavailable,
    /// Context failure.
    Context,
    /// Provider failure.
    Provider,
    /// Request timed out.
    Timeout,
    /// Caller cancelled.
    Cancelled,
    /// Host crash / unknown.
    Host,
}

/// `AdvisorAttemptV1`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdvisorAttemptV1 {
    /// Always 1.
    pub version: u32,
    /// Unique attempt id.
    pub attempt_id: String,
    /// Provider id.
    pub provider_id: String,
    /// Model id.
    pub model_id: String,
    /// Lifecycle state.
    pub state: AdvisorAttemptState,
    /// Failure classification.
    pub failure: AdvisorAttemptFailure,
    /// Epoch ms when prepared.
    pub prepared_at: f64,
    /// Epoch ms of last transition.
    pub updated_at: f64,
    /// Whether usage was durably recorded.
    pub usage_recorded: bool,
}

/// `AdvisorAttemptDatabaseV1`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdvisorAttemptDatabaseV1 {
    /// Always 1.
    pub version: u32,
    /// Monotonic revision.
    pub revision: u64,
    /// Bounded attempt log.
    pub attempts: Vec<AdvisorAttemptV1>,
}

impl Default for AdvisorAttemptDatabaseV1 {
    fn default() -> Self {
        Self { version: 1, revision: 0, attempts: Vec::new() }
    }
}

fn is_safe_attempt_id(s: &str) -> bool {
    let len = s.chars().count();
    (1..=256).contains(&len) && !s.chars().any(char::is_control)
}

/// `parseAdvisorAttempt`.
pub fn parse_advisor_attempt(value: &Value) -> Option<AdvisorAttemptV1> {
    let obj = value.as_object()?;
    let expected = [
        "version",
        "attemptId",
        "providerId",
        "modelId",
        "state",
        "failure",
        "preparedAt",
        "updatedAt",
        "usageRecorded",
    ];
    if obj.len() != expected.len() || !expected.iter().all(|k| obj.contains_key(k)) {
        return None;
    }
    let attempt: AdvisorAttemptV1 = aiden_json::from_value(value.clone()).ok()?;
    if attempt.version != 1
        || !is_safe_attempt_id(&attempt.attempt_id)
        || !is_safe_attempt_id(&attempt.provider_id)
        || !is_safe_attempt_id(&attempt.model_id)
        || !attempt.prepared_at.is_finite()
        || attempt.prepared_at < 0.0
        || !attempt.updated_at.is_finite()
        || attempt.updated_at < attempt.prepared_at
    {
        return None;
    }
    Some(attempt)
}

/// `parseAdvisorAttemptDatabase`.
pub fn parse_advisor_attempt_database(value: &Value) -> Option<AdvisorAttemptDatabaseV1> {
    let obj = value.as_object()?;
    if obj.len() != 3 || !obj.contains_key("version") || !obj.contains_key("revision") || !obj.contains_key("attempts")
    {
        return None;
    }
    if obj.get("version")?.as_f64()? != 1.0 {
        return None;
    }
    let rev = obj.get("revision")?.as_f64()?;
    if !rev.is_finite() || rev < 0.0 || rev.fract() != 0.0 {
        return None;
    }
    let arr = obj.get("attempts")?.as_array()?;
    if arr.len() > MAX_ADVISOR_ATTEMPTS {
        return None;
    }
    let mut attempts = Vec::with_capacity(arr.len());
    let mut seen = HashSet::with_capacity(arr.len());
    for item in arr {
        let parsed = parse_advisor_attempt(item)?;
        if !seen.insert(parsed.attempt_id.clone()) {
            return None;
        }
        attempts.push(parsed);
    }
    Some(AdvisorAttemptDatabaseV1 { version: 1, revision: rev as u64, attempts })
}

/// Async journal interface used by [`AdvisorRuntime`].
#[async_trait]
pub trait AdvisorAttemptJournal: Send + Sync {
    /// Initializes and reconciles any in-flight attempts from prior runs.
    async fn initialize(&self) -> Result<(), String>;
    /// Records a `prepared` attempt.
    async fn prepare(&self, attempt_id: &str, provider_id: &str, model_id: &str) -> Result<AdvisorAttemptV1, String>;
    /// Transitions `prepared` -> `dispatch_started`.
    async fn mark_dispatch_started(&self, attempt_id: &str) -> Result<AdvisorAttemptV1, String>;
    /// Transitions `dispatch_started` -> terminal state.
    async fn settle(
        &self,
        attempt_id: &str,
        state: AdvisorAttemptState,
        failure: AdvisorAttemptFailure,
    ) -> Result<AdvisorAttemptV1, String>;
    /// Marks usage recorded for a settled attempt.
    async fn mark_usage_recorded(&self, attempt_id: &str) -> Result<AdvisorAttemptV1, String>;
    /// Lists all attempts.
    async fn list(&self) -> Result<Vec<AdvisorAttemptV1>, String>;
}

/// File-backed `AdvisorAttemptStore`.
pub struct AdvisorAttemptStore {
    path: PathBuf,
    now: Arc<dyn Fn() -> f64 + Send + Sync>,
    state: Mutex<AdvisorAttemptStoreState>,
}

struct AdvisorAttemptStoreState {
    initialized: bool,
    db: AdvisorAttemptDatabaseV1,
}

fn default_now_ms() -> f64 {
    aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()) as f64
}

impl AdvisorAttemptStore {
    /// Creates a store rooted at `root_dir` using `filename` (default `"advisor-attempts.json"`).
    pub fn new(root_dir: PathBuf, filename: Option<&str>, now: Option<Arc<dyn Fn() -> f64 + Send + Sync>>) -> Self {
        let path = root_dir.join(filename.unwrap_or("advisor-attempts.json"));
        Self {
            path,
            now: now.unwrap_or_else(|| Arc::new(default_now_ms)),
            state: Mutex::new(AdvisorAttemptStoreState { initialized: false, db: AdvisorAttemptDatabaseV1::default() }),
        }
    }

    fn timestamp(&self) -> Result<f64, String> {
        let v = (self.now)();
        if !v.is_finite() || v < 0.0 {
            return Err("Invalid advisor attempt clock.".to_owned());
        }
        Ok(v)
    }

    fn persist_locked(&self, db: &AdvisorAttemptDatabaseV1) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let bytes = serde_json::to_vec_pretty(db).map_err(|e| e.to_string())?;
        if bytes.len() > 512 * 1024 {
            return Err("Advisor attempt storage exceeded maximum size.".to_owned());
        }
        let tmp = self.path.with_extension(format!("tmp-{}", Uuid::new_v4()));
        std::fs::write(&tmp, &bytes).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)).ok();
        }
        std::fs::rename(&tmp, &self.path).map_err(|e| e.to_string())?;
        Ok(())
    }
}

#[async_trait]
impl AdvisorAttemptJournal for AdvisorAttemptStore {
    async fn initialize(&self) -> Result<(), String> {
        let mut guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.initialized {
            return Ok(());
        }
        let mut db = if self.path.exists() {
            let raw = std::fs::read_to_string(&self.path)
                .map_err(|_| "Advisor attempt storage is unreadable and was preserved.".to_owned())?;
            let val = aiden_json::parse(&raw)
                .map_err(|_| "Advisor attempt storage is unreadable and was preserved.".to_owned())?;
            parse_advisor_attempt_database(&val)
                .ok_or_else(|| "Advisor attempt storage has an unsupported shape and was preserved.".to_owned())?
        } else {
            AdvisorAttemptDatabaseV1::default()
        };

        let restarted_at = self.timestamp()?;
        let mut changed = false;
        for attempt in &mut db.attempts {
            if attempt.state.is_terminal() {
                continue;
            }
            changed = true;
            if attempt.state == AdvisorAttemptState::Prepared {
                attempt.state = AdvisorAttemptState::Cancelled;
                attempt.failure = AdvisorAttemptFailure::Cancelled;
            } else {
                attempt.state = AdvisorAttemptState::Unknown;
                attempt.failure = AdvisorAttemptFailure::Host;
            }
            attempt.updated_at = attempt.updated_at.max(restarted_at);
        }
        if changed {
            db.revision += 1;
            self.persist_locked(&db)?;
        }
        guard.db = db;
        guard.initialized = true;
        Ok(())
    }

    async fn prepare(&self, attempt_id: &str, provider_id: &str, model_id: &str) -> Result<AdvisorAttemptV1, String> {
        let mut guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !guard.initialized {
            return Err("Advisor attempt storage is not initialized.".to_owned());
        }
        if !is_safe_attempt_id(attempt_id) || !is_safe_attempt_id(provider_id) || !is_safe_attempt_id(model_id) {
            return Err("Invalid advisor attempt identity.".to_owned());
        }
        let prepared_at = self.timestamp()?;
        if guard.db.attempts.iter().any(|a| a.attempt_id == attempt_id) {
            return Err("Advisor attempt identity was reused.".to_owned());
        }
        while guard.db.attempts.len() >= MAX_ADVISOR_ATTEMPTS {
            let Some(idx) = guard.db.attempts.iter().position(|a| a.state.is_terminal()) else {
                return Err("Advisor attempt history is at capacity.".to_owned());
            };
            guard.db.attempts.remove(idx);
        }
        let attempt = AdvisorAttemptV1 {
            version: 1,
            attempt_id: attempt_id.to_owned(),
            provider_id: provider_id.to_owned(),
            model_id: model_id.to_owned(),
            state: AdvisorAttemptState::Prepared,
            failure: AdvisorAttemptFailure::None,
            prepared_at,
            updated_at: prepared_at,
            usage_recorded: false,
        };
        guard.db.attempts.push(attempt.clone());
        guard.db.revision += 1;
        self.persist_locked(&guard.db)?;
        Ok(attempt)
    }

    async fn mark_dispatch_started(&self, attempt_id: &str) -> Result<AdvisorAttemptV1, String> {
        let mut guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !guard.initialized {
            return Err("Advisor attempt storage is not initialized.".to_owned());
        }
        let updated_at = self.timestamp()?;
        let Some(attempt) = guard.db.attempts.iter_mut().find(|a| a.attempt_id == attempt_id) else {
            return Err("Advisor attempt was not found.".to_owned());
        };
        if attempt.state != AdvisorAttemptState::Prepared {
            return Err("Advisor attempt was already dispatched.".to_owned());
        }
        attempt.state = AdvisorAttemptState::DispatchStarted;
        attempt.updated_at = attempt.updated_at.max(updated_at);
        let cloned = attempt.clone();
        guard.db.revision += 1;
        self.persist_locked(&guard.db)?;
        Ok(cloned)
    }

    async fn settle(
        &self,
        attempt_id: &str,
        state: AdvisorAttemptState,
        failure: AdvisorAttemptFailure,
    ) -> Result<AdvisorAttemptV1, String> {
        let mut guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !guard.initialized {
            return Err("Advisor attempt storage is not initialized.".to_owned());
        }
        let updated_at = self.timestamp()?;
        let Some(attempt) = guard.db.attempts.iter_mut().find(|a| a.attempt_id == attempt_id) else {
            return Err("Advisor attempt was not found.".to_owned());
        };
        if attempt.state != AdvisorAttemptState::DispatchStarted {
            return Err("Advisor attempt dispatch evidence is unavailable.".to_owned());
        }
        attempt.state = state;
        attempt.failure = failure;
        attempt.updated_at = attempt.updated_at.max(updated_at);
        let cloned = attempt.clone();
        guard.db.revision += 1;
        self.persist_locked(&guard.db)?;
        Ok(cloned)
    }

    async fn mark_usage_recorded(&self, attempt_id: &str) -> Result<AdvisorAttemptV1, String> {
        let mut guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !guard.initialized {
            return Err("Advisor attempt storage is not initialized.".to_owned());
        }
        let updated_at = self.timestamp()?;
        let Some(attempt) = guard.db.attempts.iter_mut().find(|a| a.attempt_id == attempt_id) else {
            return Err("Advisor attempt was not found.".to_owned());
        };
        if !attempt.state.is_terminal() {
            return Err("Advisor attempt is not settled.".to_owned());
        }
        attempt.usage_recorded = true;
        attempt.updated_at = attempt.updated_at.max(updated_at);
        let cloned = attempt.clone();
        guard.db.revision += 1;
        self.persist_locked(&guard.db)?;
        Ok(cloned)
    }

    async fn list(&self) -> Result<Vec<AdvisorAttemptV1>, String> {
        let guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !guard.initialized {
            return Err("Advisor attempt storage is not initialized.".to_owned());
        }
        Ok(guard.db.attempts.clone())
    }
}

// ===========================================================================
// Part 2: Advisor Context Projection (`main/services/advisor-context.ts`)
// ===========================================================================

/// `ADVISOR_INVENTORY_MAX_CHARS`.
pub const ADVISOR_INVENTORY_MAX_CHARS: usize = 64 * 1024;
/// `ADVISOR_RESULT_MAX_CHARS`.
pub const ADVISOR_RESULT_MAX_CHARS: usize = 32 * 1024;
/// `ADVISOR_MAX_IMAGES`.
pub const ADVISOR_MAX_IMAGES: usize = 3;
/// `ADVISOR_MAX_IMAGE_DATA_CHARS`.
pub const ADVISOR_MAX_IMAGE_DATA_CHARS: usize = 8 * 1024 * 1024;
/// `ADVISOR_TEXT_MAX_CHARS`.
pub const ADVISOR_TEXT_MAX_CHARS: usize = 2 * 1024 * 1024;
/// `ADVISOR_CONTEXT_NUDGE`.
pub const ADVISOR_CONTEXT_NUDGE: &str = "Please advise on the executor's situation above.";

const OMITTED_IMAGE: &str = "[Image omitted from the advisor request because of reviewer modality or request bounds.]";
const REDACTED: &str = "[credential redacted]";

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn redact_pem_blocks(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(begin_pos) = rest.to_ascii_uppercase().find("-----BEGIN ") {
        let after_begin = &rest[begin_pos..];
        let Some(nl_or_end) = after_begin.find(" PRIVATE KEY-----") else {
            out.push_str(&rest[..begin_pos + 11]);
            rest = &rest[begin_pos + 11..];
            continue;
        };
        // Header must not contain newline or extra dash before PRIVATE KEY
        let label_part = &after_begin[11..nl_or_end];
        if label_part.is_empty() || label_part.contains('\n') || label_part.contains('-') {
            out.push_str(&rest[..begin_pos + 11]);
            rest = &rest[begin_pos + 11..];
            continue;
        }
        let header_end = nl_or_end + " PRIVATE KEY-----".len();
        let tail = &after_begin[header_end..];
        let tail_upper = tail.to_ascii_uppercase();
        if let Some(end_marker) = tail_upper.find("-----END ") {
            let after_end = &tail[end_marker..];
            if let Some(end_close) = after_end.find(" PRIVATE KEY-----") {
                out.push_str(&rest[..begin_pos]);
                out.push_str(REDACTED);
                rest = &after_end[end_close + " PRIVATE KEY-----".len()..];
                continue;
            }
        }
        out.push_str(&rest[..begin_pos + 11]);
        rest = &rest[begin_pos + 11..];
    }
    out.push_str(rest);
    out
}

fn redact_kv_and_bearer(input: &str) -> String {
    let bytes = input.as_bytes();
    let lower = input.to_ascii_lowercase();
    let lbytes = lower.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;

    let prefixes: &[&[u8]] = &[
        b"authorization",
        b"api_key",
        b"api-key",
        b"api key",
        b"apikey",
        b"access_token",
        b"access-token",
        b"access token",
        b"accesstoken",
        b"password",
        b"secret",
    ];

    while i < bytes.len() {
        let at_word_start = i == 0 || !is_word_byte(bytes[i - 1]);
        let mut matched_end: Option<usize> = None;

        if at_word_start {
            // Check Authorization: Bearer <token>
            if lbytes[i..].starts_with(b"authorization") {
                let mut j = i + b"authorization".len();
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b':' {
                    j += 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if lbytes[j..].starts_with(b"bearer") {
                        let mut k = j + b"bearer".len();
                        let ws_start = k;
                        while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                            k += 1;
                        }
                        if k > ws_start && k < bytes.len() {
                            let val_start = k;
                            while k < bytes.len() && !bytes[k].is_ascii_whitespace() && !matches!(bytes[k], b',' | b';')
                            {
                                k += 1;
                            }
                            if k > val_start {
                                matched_end = Some(k);
                            }
                        }
                    }
                }
            }

            if matched_end.is_none() {
                for &pref in &prefixes[1..] {
                    if lbytes[i..].starts_with(pref) {
                        let mut j = i + pref.len();
                        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                            j += 1;
                        }
                        if j < bytes.len() && matches!(bytes[j], b':' | b'=') {
                            j += 1;
                            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                                j += 1;
                            }
                            if j < bytes.len() && matches!(bytes[j], b'"' | b'\'') {
                                j += 1;
                            }
                            let val_start = j;
                            while j < bytes.len()
                                && !bytes[j].is_ascii_whitespace()
                                && !matches!(bytes[j], b',' | b';' | b'\'' | b'"' | b'}')
                            {
                                j += 1;
                            }
                            if j > val_start {
                                if j < bytes.len() && matches!(bytes[j], b'"' | b'\'') {
                                    j += 1;
                                }
                                matched_end = Some(j);
                                break;
                            }
                        }
                    }
                }
            }
        }

        if let Some(end) = matched_end {
            out.push_str(REDACTED);
            i = end;
        } else if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn redact_token_families(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;

    while i < bytes.len() {
        let at_word_start = i == 0 || !is_word_byte(bytes[i - 1]);
        let mut matched_end: Option<usize> = None;

        if at_word_start {
            // sk-[A-Za-z0-9_-]{16,}
            if bytes[i..].starts_with(b"sk-") {
                let mut j = i + 3;
                while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || matches!(bytes[j], b'_' | b'-')) {
                    j += 1;
                }
                if j - (i + 3) >= 16 && (j == bytes.len() || !is_word_byte(bytes[j])) {
                    matched_end = Some(j);
                }
            }
            // gh[pousr]_[A-Za-z0-9]{20,}
            if matched_end.is_none()
                && bytes.len() >= i + 4
                && &bytes[i..i + 2] == b"gh"
                && matches!(bytes[i + 2], b'p' | b'o' | b'u' | b's' | b'r')
                && bytes[i + 3] == b'_'
            {
                let mut j = i + 4;
                while j < bytes.len() && bytes[j].is_ascii_alphanumeric() {
                    j += 1;
                }
                if j - (i + 4) >= 20 && (j == bytes.len() || !is_word_byte(bytes[j])) {
                    matched_end = Some(j);
                }
            }
            // github_pat_[A-Za-z0-9_]{20,}
            if matched_end.is_none() && bytes[i..].starts_with(b"github_pat_") {
                let mut j = i + 11;
                while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                    j += 1;
                }
                if j - (i + 11) >= 20 && (j == bytes.len() || !is_word_byte(bytes[j])) {
                    matched_end = Some(j);
                }
            }
            // (AKIA|ASIA)[A-Z0-9]{16}
            if matched_end.is_none()
                && bytes.len() >= i + 20
                && (&bytes[i..i + 4] == b"AKIA" || &bytes[i..i + 4] == b"ASIA")
                && bytes[i + 4..i + 20].iter().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                && (i + 20 == bytes.len() || !is_word_byte(bytes[i + 20]))
            {
                matched_end = Some(i + 20);
            }
            // AIza[0-9A-Za-z_-]{30,}
            if matched_end.is_none() && bytes[i..].starts_with(b"AIza") {
                let mut j = i + 4;
                while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || matches!(bytes[j], b'_' | b'-')) {
                    j += 1;
                }
                if j - (i + 4) >= 30 && (j == bytes.len() || !is_word_byte(bytes[j])) {
                    matched_end = Some(j);
                }
            }
            // xox[baprs]-[A-Za-z0-9-]{20,}
            if matched_end.is_none()
                && bytes.len() >= i + 5
                && &bytes[i..i + 3] == b"xox"
                && matches!(bytes[i + 3], b'b' | b'a' | b'p' | b'r' | b's')
                && bytes[i + 4] == b'-'
            {
                let mut j = i + 5;
                while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'-') {
                    j += 1;
                }
                if j - (i + 5) >= 20 && (j == bytes.len() || !is_word_byte(bytes[j])) {
                    matched_end = Some(j);
                }
            }
        }

        if let Some(end) = matched_end {
            out.push_str(REDACTED);
            i = end;
        } else if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

/// Redacts bounded high-confidence credential families before advisor transfer.
pub fn redact_advisor_text(value: &str) -> String {
    let bounded = if value.len() > ADVISOR_TEXT_MAX_CHARS {
        let mut end = ADVISOR_TEXT_MAX_CHARS;
        while !value.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}\n[Text truncated before advisor transfer.]", &value[..end])
    } else {
        value.to_owned()
    };
    let step1 = redact_pem_blocks(&bounded);
    let step2 = redact_kv_and_bearer(&step1);
    redact_token_families(&step2)
}

fn has_tool_call(message: &AgentMessage, tool_call_id: &str) -> bool {
    match message {
        AgentMessage::Assistant(a) => {
            a.content.iter().any(|p| matches!(p, Content::ToolCall(tc) if tc.id == tool_call_id))
        }
        _ => false,
    }
}

/// `snapshotAdvisorRuntimeMessages`.
pub fn snapshot_advisor_runtime_messages(
    messages: &[AgentMessage],
    streaming_message: Option<&AgentMessage>,
    tool_call_id: &str,
) -> Vec<AgentMessage> {
    let mut out = messages.to_vec();
    if !out.iter().any(|m| has_tool_call(m, tool_call_id))
        && let Some(streaming) = streaming_message
        && has_tool_call(streaming, tool_call_id)
    {
        out.push(streaming.clone());
    }
    out
}

fn stable_json(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(b) => if *b { "true" } else { "false" }.to_owned(),
        Value::Number(n) => aiden_json::to_string(&Value::Number(*n)),
        Value::String(s) => aiden_json::to_string(&Value::String(s.clone())),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(stable_json).collect();
            format!("[{}]", parts.join(","))
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .filter_map(|k| {
                    map.get(k)
                        .map(|v| format!("{}:{}", aiden_json::to_string(&Value::from(k.as_str())), stable_json(v)))
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
    }
}

/// `AdvisorInventory`.
#[derive(Debug, Clone)]
pub struct AdvisorInventory {
    /// SHA-256 hex digest of canonical sorted tool schemas.
    pub hash: String,
    /// Rendered markdown inventory text.
    pub text: String,
    /// Whether some tool schemas were omitted to fit `ADVISOR_INVENTORY_MAX_CHARS`.
    pub truncated: bool,
    /// Stable user message carrying the inventory.
    pub message: UserMessage,
}

/// `buildAdvisorInventory`.
pub fn build_advisor_inventory(tools: &[Arc<dyn AgentTool>], timestamp: f64) -> Option<AdvisorInventory> {
    let mut sorted: Vec<(String, String, String)> = tools
        .iter()
        .filter(|t| t.name() != ADVISOR_TOOL_NAME)
        .map(|t| {
            (
                redact_advisor_text(t.name()),
                redact_advisor_text(t.description()),
                redact_advisor_text(&stable_json(t.parameters())),
            )
        })
        .collect();
    if sorted.is_empty() {
        return None;
    }
    sorted.sort_by(|a, b| a.0.cmp(&b.0));

    let canonical_items: Vec<Value> = sorted
        .iter()
        .map(|(name, description, parameters)| {
            json!({ "name": name, "description": description, "parameters": parameters })
        })
        .collect();
    let canonical = stable_json(&Value::Array(canonical_items));
    let mut hasher = Sha256::new();
    hasher.update(canonical.as_bytes());
    let hash: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();

    let header = format!("## Available Executor Tools\nInventory SHA-256: {hash}\n\n");
    let mut body = String::new();
    let mut truncated = false;
    for (name, description, parameters) in &sorted {
        let desc_slice: String = description.chars().take(4_096).collect();
        let block = format!("### {name}\n{desc_slice}\n\nParameters: {parameters}\n\n");
        if header.len() + body.len() + block.len() > ADVISOR_INVENTORY_MAX_CHARS {
            truncated = true;
            break;
        }
        body.push_str(&block);
    }
    if truncated {
        body.push_str("[Additional executor tool schemas omitted to stay within bounds.]");
    }
    let full = format!("{header}{body}");
    let text: String = full.chars().take(ADVISOR_INVENTORY_MAX_CHARS).collect();
    let message = UserMessage { content: MessageContent::Text(text.clone()), timestamp };
    Some(AdvisorInventory { hash, text, truncated, message })
}

struct ImageBudget {
    count: usize,
    chars: usize,
}

fn sanitize_blocks(parts: &[Content], images: &mut ImageBudget, supports_images: bool) -> Vec<Content> {
    let mut sanitized: Vec<Content> = Vec::new();
    let mut omitted = false;
    for part in parts {
        match part {
            Content::Text(t) => {
                sanitized.push(Content::Text(TextContent { text: redact_advisor_text(&t.text), text_signature: None }));
            }
            Content::Image(img) => {
                let allowed = supports_images
                    && images.count < ADVISOR_MAX_IMAGES
                    && images.chars + img.data.len() <= ADVISOR_MAX_IMAGE_DATA_CHARS;
                if allowed {
                    sanitized.push(Content::Image(ImageContent {
                        data: img.data.clone(),
                        mime_type: img.mime_type.clone(),
                    }));
                    images.count += 1;
                    images.chars += img.data.len();
                } else {
                    omitted = true;
                }
            }
            _ => {}
        }
    }
    if omitted {
        sanitized.push(Content::text(OMITTED_IMAGE));
    }
    sanitized
}

fn sanitize_agent_message(message: &AgentMessage, images: &mut ImageBudget, supports_images: bool) -> Option<Message> {
    match message {
        AgentMessage::User(u) => {
            let content = match &u.content {
                MessageContent::Text(t) => MessageContent::Text(redact_advisor_text(t)),
                MessageContent::Blocks(parts) => {
                    MessageContent::Blocks(sanitize_blocks(parts, images, supports_images))
                }
            };
            Some(Message::User(UserMessage { content, timestamp: u.timestamp }))
        }
        AgentMessage::Assistant(a) => {
            let mut content: Vec<Content> = Vec::new();
            for part in &a.content {
                match part {
                    Content::Text(t) => {
                        content.push(Content::Text(TextContent {
                            text: redact_advisor_text(&t.text),
                            text_signature: None,
                        }));
                    }
                    Content::ToolCall(tc) => {
                        content.push(Content::ToolCall(ToolCall {
                            id: tc.id.clone(),
                            name: tc.name.clone(),
                            arguments: Object::new(),
                            thought_signature: None,
                            namespace: None,
                            arguments_error: None,
                        }));
                    }
                    Content::Thinking(_) | Content::Image(_) => {}
                }
            }
            if content.is_empty() {
                return None;
            }
            let mut out = a.clone();
            out.content = content;
            out.diagnostics = None;
            out.deferred = None;
            Some(Message::Assistant(out))
        }
        AgentMessage::ToolResult(tr) => Some(Message::ToolResult(ToolResultMessage {
            tool_call_id: tr.tool_call_id.clone(),
            tool_name: tr.tool_name.clone(),
            content: sanitize_blocks(&tr.content, images, supports_images),
            details: None,
            is_error: tr.is_error,
            timestamp: tr.timestamp,
        })),
        _ => None,
    }
}

/// `repairAdvisorToolProtocol`: removes the exact in-flight call and every orphan call/result pair.
pub fn repair_advisor_tool_protocol(messages: &[Message], inflight_tool_call_id: &str) -> Vec<Message> {
    let result_names: HashMap<&str, &str> = messages
        .iter()
        .filter_map(|m| match m {
            Message::ToolResult(tr) => Some((tr.tool_call_id.as_str(), tr.tool_name.as_str())),
            _ => None,
        })
        .collect();
    let mut seen_calls: HashMap<String, String> = HashMap::new();
    let mut repaired: Vec<Message> = Vec::new();

    for message in messages {
        match message {
            Message::Assistant(a) => {
                let mut content = Vec::new();
                for part in &a.content {
                    match part {
                        Content::ToolCall(tc) => {
                            if tc.id == inflight_tool_call_id
                                || result_names.get(tc.id.as_str()).copied() != Some(tc.name.as_str())
                            {
                                continue;
                            }
                            seen_calls.insert(tc.id.clone(), tc.name.clone());
                            content.push(part.clone());
                        }
                        _ => content.push(part.clone()),
                    }
                }
                if !content.is_empty() {
                    let mut next = a.clone();
                    next.content = content;
                    repaired.push(Message::Assistant(next));
                }
            }
            Message::ToolResult(tr) => {
                if seen_calls.get(&tr.tool_call_id).map(String::as_str) == Some(tr.tool_name.as_str()) {
                    repaired.push(Message::ToolResult(tr.clone()));
                }
            }
            other => repaired.push(other.clone()),
        }
    }
    repaired
}

/// `ensureAdvisorUserTail`.
pub fn ensure_advisor_user_tail(messages: &[Message], timestamp: f64) -> Vec<Message> {
    let mut out = messages.to_vec();
    if !matches!(out.last(), Some(Message::User(_))) {
        out.push(Message::User(UserMessage {
            content: MessageContent::Text(ADVISOR_CONTEXT_NUDGE.to_owned()),
            timestamp,
        }));
    }
    out
}

/// Input for [`project_advisor_context`].
pub struct ProjectAdvisorContextInput<'a> {
    /// Live runtime messages.
    pub live_messages: &'a [AgentMessage],
    /// In-flight advisor tool call id.
    pub inflight_tool_call_id: &'a str,
    /// Executor tools snapshot.
    pub executor_tools: &'a [Arc<dyn AgentTool>],
    /// Reviewer context window.
    pub reviewer_context_window: f64,
    /// Whether the reviewer supports image input.
    pub reviewer_supports_images: bool,
    /// Reviewer system prompt.
    pub reviewer_system_prompt: &'a str,
    /// Optional timestamp for inventory / nudge messages.
    pub timestamp: Option<f64>,
}

/// `AdvisorContextProjection`.
#[derive(Debug, Clone)]
pub struct AdvisorContextProjection {
    /// Projected reviewer messages.
    pub messages: Vec<Message>,
    /// Inventory SHA-256 hash when tools exist.
    pub inventory_hash: Option<String>,
    /// Whether inventory was truncated.
    pub inventory_truncated: bool,
    /// Whether context compaction ran.
    pub compacted: bool,
    /// Whether fallback compaction was used.
    pub used_context_fallback: bool,
}

/// `projectAdvisorContext`.
pub fn project_advisor_context(input: ProjectAdvisorContextInput<'_>) -> AdvisorContextProjection {
    let ts = input.timestamp.unwrap_or_else(default_now_ms);
    let mut images = ImageBudget { count: 0, chars: 0 };
    let sanitized: Vec<Message> = input
        .live_messages
        .iter()
        .filter_map(|m| sanitize_agent_message(m, &mut images, input.reviewer_supports_images))
        .collect();
    let repaired = ensure_advisor_user_tail(&repair_advisor_tool_protocol(&sanitized, input.inflight_tool_call_id), ts);
    let inventory = build_advisor_inventory(input.executor_tools, input.timestamp.unwrap_or(0.0));
    let agent_repaired: Vec<AgentMessage> = repaired.into_iter().map(AgentMessage::from).collect();
    let compacted = compact_generation_context(
        &agent_repaired,
        &GenerationContextOptions {
            context_window: input.reviewer_context_window,
            system_prompt: format!(
                "{}\n\n{}",
                input.reviewer_system_prompt,
                inventory.as_ref().map_or("", |i| i.text.as_str())
            ),
            tools: vec![],
            supports_images: input.reviewer_supports_images,
            compaction_reserve_tokens: None,
            provider_id: None,
            model_id: None,
            retains_system_updates: false,
            ..GenerationContextOptions::default()
        },
    );
    let compacted_msgs: Vec<Message> = compacted
        .messages
        .into_iter()
        .filter_map(|m| match m {
            AgentMessage::User(u) => Some(Message::User(u)),
            AgentMessage::Assistant(a) => Some(Message::Assistant(a)),
            AgentMessage::ToolResult(tr) => Some(Message::ToolResult(ToolResultMessage {
                tool_call_id: tr.tool_call_id,
                tool_name: tr.tool_name,
                content: tr.content,
                details: None,
                is_error: tr.is_error,
                timestamp: tr.timestamp,
            })),
            AgentMessage::System(s) => Some(Message::System(s)),
            _ => None,
        })
        .collect();
    let final_branch =
        ensure_advisor_user_tail(&repair_advisor_tool_protocol(&compacted_msgs, input.inflight_tool_call_id), ts);
    let (messages, inventory_hash, inventory_truncated) = match inventory {
        Some(inv) => {
            let mut all = Vec::with_capacity(final_branch.len() + 1);
            all.push(Message::User(inv.message));
            all.extend(final_branch);
            (all, Some(inv.hash), inv.truncated)
        }
        None => (final_branch, None, false),
    };
    AdvisorContextProjection {
        messages,
        inventory_hash,
        inventory_truncated,
        compacted: compacted.compacted,
        used_context_fallback: compacted.used_context_fallback,
    }
}

/// `boundedAdvisorText`.
pub fn bounded_advisor_text(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= ADVISOR_RESULT_MAX_CHARS {
        return trimmed.to_owned();
    }
    let slice: String = trimmed.chars().take(ADVISOR_RESULT_MAX_CHARS).collect();
    format!("{slice}\n\n[Advisor response truncated by Aiden.]")
}

// ===========================================================================
// Part 3: AdvisorRuntime (`main/services/advisor-runtime.ts`)
// ===========================================================================

/// `ADVISOR_EXTENSION_ID`.
pub const ADVISOR_EXTENSION_ID: &str = "aiden.rpiv.advisor";
/// `ADVISOR_TOOL_NAME`.
pub const ADVISOR_TOOL_NAME: &str = "advisor";
/// `ADVISOR_TIMEOUT_MS`.
pub const ADVISOR_TIMEOUT_MS: u64 = 90_000;
/// `MAX_ADVISOR_CANDIDATES`.
pub const MAX_ADVISOR_CANDIDATES: usize = 64;
/// `MAX_ADVISOR_QUESTION_OPTIONS`.
pub const MAX_ADVISOR_QUESTION_OPTIONS: usize = 4;
/// `MAX_ADVISOR_PROMPT_CANDIDATES`.
pub const MAX_ADVISOR_PROMPT_CANDIDATES: usize = 12;

/// `ADVISOR_REVIEWER_SYSTEM_PROMPT`.
pub const ADVISOR_REVIEWER_SYSTEM_PROMPT: &str = "You are a tool-free advisor to another model that is executing the user's task. Read the surviving conversation and executor-tool evidence. Return exactly one concise, directive response: a concrete plan, a correction to the current approach, or a stop signal requiring user input. Never call tools, never address the user, never claim to have performed work, and do not reveal hidden reasoning. Ground guidance in the supplied evidence.";

/// `ADVISOR_TRANSFER_NOTICE`.
pub const ADVISOR_TRANSFER_NOTICE: &str = "Advisor sends bounded surviving conversation, completed tool evidence, a sanitized tool inventory, and supported images to the selected provider in a separate tool-free request. When the reviewer is the model already running this chat, the review instead continues that model's own request, so the same provider receives the conversation and tool list it already has, and no tool runs; if that review fails, the separate tool-free request is sent instead. Aiden never attaches provider credentials and applies best-effort credential redaction to a separate request, but remaining content may still be sensitive.";

/// `ADVISOR_CONTINUATION_INSTRUCTION`.
pub const ADVISOR_CONTINUATION_INSTRUCTION: &str = "Advisor review. The model executing this task, in the turns above, asked for a second opinion with the advisor tool, and the task is paused while you give it. Act as a tool-free advisor: review the conversation and tool evidence above and return exactly one concise, directive response: a concrete plan, a correction to the current approach, or a stop signal requiring user input. Do not call any tool, since none runs during this review. Never address the user, never claim to have performed work, and do not reveal hidden reasoning. Ground guidance in the evidence above.";

/// `ADVISOR_NO_CHOOSER_TURN_NOTE`.
pub const ADVISOR_NO_CHOOSER_TURN_NOTE: &str = "The Advisor model chooser cannot be shown for this message. Call advisor only when the latest user request explicitly names both exact reviewer IDs; first state the Advisor transfer notice visibly, then pass both IDs. Otherwise do not call advisor.";

const ADVISOR_EXECUTOR_GUIDANCE: &str = "An advisor tool is available for one optional second opinion during this response. Use it only when stronger judgment would materially reduce risk—for a consequential ambiguity, a non-converging approach, or before an irreversible decision. Never silently choose a reviewer. After a successful consultation, briefly attribute and restate both the material guidance and the Advisor transfer notice in your visible reply; never expose hidden reasoning or dump the raw advisor response.";

const THINKING_EFFORTS: &[&str] = &["minimal", "low", "medium", "high", "xhigh"];

/// `AdvisorCandidate`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdvisorCandidate {
    /// Provider id.
    pub provider_id: String,
    /// Human-readable provider label.
    pub provider_label: String,
    /// Model id.
    pub model_id: String,
    /// Human-readable model label.
    pub model_label: String,
    /// Supported non-off thinking efforts.
    pub efforts: Vec<String>,
}

/// Model metadata projection for [`advisor_candidates_from_providers`].
#[derive(Debug, Clone, Default)]
pub struct AdvisorModelMetadata {
    /// Display name.
    pub name: Option<String>,
    /// Model type (`"llm"`, `"image"`, etc.).
    pub model_type: Option<String>,
    /// Supported thinking levels.
    pub thinking_levels: Vec<String>,
}

/// Provider projection for [`advisor_candidates_from_providers`].
#[derive(Debug, Clone, Default)]
pub struct AdvisorProviderInfo {
    /// Provider id.
    pub id: String,
    /// Provider label.
    pub label: String,
    /// Configured model ids.
    pub models: Vec<String>,
    /// Optional default model id.
    pub default_model: Option<String>,
    /// Optional per-model metadata.
    pub model_metadata: BTreeMap<String, AdvisorModelMetadata>,
    /// Whether this provider requires an API key/auth.
    pub needs_key: bool,
    /// Whether a key/auth is currently present.
    pub has_key: bool,
    /// Whether this is a Pi builtin provider.
    pub is_builtin: bool,
}

fn is_disallowed_label_char(c: char) -> bool {
    let cp = c as u32;
    c.is_control()
        || matches!(
            cp,
            0x00AD
                | 0x061C
                | 0x180E
                | 0x200B..=0x200F
                | 0x2028..=0x202E
                | 0x2060..=0x206F
                | 0xFEFF
                | 0xFFF9..=0xFFFB
        )
}

fn bounded_label(value: &str, fallback: &str, maximum: usize) -> String {
    let replaced: String = value.chars().map(|c| if is_disallowed_label_char(c) { ' ' } else { c }).collect();
    let normalized = replaced.split_whitespace().collect::<Vec<_>>().join(" ");
    let source = if normalized.is_empty() { fallback } else { &normalized };
    let count = source.chars().count();
    if count <= maximum {
        source.to_owned()
    } else {
        let prefix: String = source.chars().take(maximum.saturating_sub(1)).collect();
        format!("{prefix}…")
    }
}

fn bounded_unique_label(value: &str, suffix: &str, maximum: usize) -> String {
    let suffix_len = suffix.chars().count();
    let available = maximum.saturating_sub(suffix_len).max(1);
    let prefix: String = value.chars().take(available).collect();
    format!("{prefix}{suffix}")
}

fn advisor_candidate_key(provider_id: &str, model_id: &str) -> String {
    aiden_json::to_string(&json!([provider_id, model_id]))
}

fn candidate_shorthand(candidate: &AdvisorCandidate) -> String {
    format!("{}/{}", candidate.provider_id, candidate.model_id)
}

fn candidate_descriptor(provider_id: &str, model_id: &str) -> String {
    format!(
        "providerId={} modelId={}",
        aiden_json::to_string(&Value::from(provider_id)),
        aiden_json::to_string(&Value::from(model_id)),
    )
}

fn is_non_chat_model(model_id: &str, metadata_type: Option<&str>) -> bool {
    if let Some(t) = metadata_type
        && !t.eq_ignore_ascii_case("llm")
        && !t.eq_ignore_ascii_case("chat")
    {
        return true;
    }
    let lower = model_id.to_ascii_lowercase();
    lower.contains("embedding")
        || lower.contains("whisper")
        || lower.contains("tts")
        || lower.contains("dall-e")
        || lower.contains("imagen")
}

fn is_acp_harness_provider(provider_id: &str) -> bool {
    provider_id.starts_with("acp:") || provider_id == "claude-code" || provider_id == "codex-acp"
}

fn normalize_advisor_candidate(candidate: &AdvisorCandidate) -> Option<AdvisorCandidate> {
    let selection = parse_advisor_selection(&json!({
        "providerId": candidate.provider_id,
        "modelId": candidate.model_id,
    }))?;
    Some(AdvisorCandidate {
        provider_id: selection.provider_id.clone(),
        provider_label: bounded_label(&candidate.provider_label, &selection.provider_id, ASK_USER_MAX_LABEL_LENGTH),
        model_id: selection.model_id.clone(),
        model_label: bounded_label(&candidate.model_label, &selection.model_id, ASK_USER_MAX_LABEL_LENGTH),
        efforts: candidate.efforts.iter().filter(|e| THINKING_EFFORTS.contains(&e.as_str())).cloned().collect(),
    })
}

/// `advisorCandidatesFromProviders`.
pub fn advisor_candidates_from_providers(providers: &[AdvisorProviderInfo]) -> Vec<AdvisorCandidate> {
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();
    for provider in providers {
        if provider.needs_key && !provider.has_key {
            continue;
        }
        if is_acp_harness_provider(&provider.id) {
            continue;
        }
        let mut models = provider.models.clone();
        if let Some(def) = &provider.default_model {
            models.sort_by(|a, b| {
                if a == def && b != def {
                    std::cmp::Ordering::Less
                } else if b == def && a != def {
                    std::cmp::Ordering::Greater
                } else {
                    std::cmp::Ordering::Equal
                }
            });
        }
        for model_id in models {
            let Some(selection) = parse_advisor_selection(&json!({
                "providerId": provider.id,
                "modelId": model_id,
            })) else {
                continue;
            };
            let key = advisor_candidate_key(&selection.provider_id, &selection.model_id);
            if seen.contains(&key) {
                continue;
            }
            let meta = provider.model_metadata.get(&model_id);
            if is_non_chat_model(&model_id, meta.and_then(|m| m.model_type.as_deref())) {
                continue;
            }
            seen.insert(key);
            let efforts: Vec<String> = meta
                .map(|m| m.thinking_levels.iter().filter(|l| THINKING_EFFORTS.contains(&l.as_str())).cloned().collect())
                .unwrap_or_default();
            let model_label = meta
                .and_then(|m| m.name.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&model_id)
                .to_owned();
            if let Some(candidate) = normalize_advisor_candidate(&AdvisorCandidate {
                provider_id: provider.id.clone(),
                provider_label: provider.label.clone(),
                model_id,
                model_label,
                efforts,
            }) {
                candidates.push(candidate);
                if candidates.len() >= MAX_ADVISOR_CANDIDATES {
                    return candidates;
                }
            }
        }
    }
    candidates
}

/// `AdvisorGenerationScope`.
#[derive(Debug, Clone, Default)]
pub struct AdvisorGenerationScope {
    /// Usage source (`"chat"`).
    pub usage_source: Option<String>,
    /// Interaction surface (`"desktop"`, `"telegram"`, etc.).
    pub interaction_surface: Option<String>,
    /// Optional assistant mode (`"assistant"`, `"assistant-unattended"`, `"assistant-automation"`).
    pub mode: Option<String>,
    /// Bot chat.
    pub bot: bool,
    /// Child run.
    pub child: bool,
    /// Whether renderer owns the chat.
    pub renderer_owner: bool,
    /// Whether `advisor` tool is excluded.
    pub excluded: bool,
}

/// `advisorAllowedForGeneration`.
pub fn advisor_allowed_for_generation(scope: &AdvisorGenerationScope) -> bool {
    scope.usage_source.as_deref() == Some("chat")
        && scope.interaction_surface.as_deref() != Some("telegram")
        && !matches!(scope.mode.as_deref(), Some("assistant-unattended" | "assistant-automation"))
        && !scope.bot
        && !scope.child
        && scope.renderer_owner
        && !scope.excluded
}

/// Executor identity passed to [`AdvisorExtensionInput`] and [`advisor_candidate_shortlist`].
#[derive(Debug, Clone)]
pub struct AdvisorExecutor {
    /// Executor provider id.
    pub provider_id: String,
    /// Executor model id.
    pub model_id: String,
    /// Optional executor thinking effort.
    pub effort: Option<String>,
}

/// `advisorCandidateShortlist`.
pub fn advisor_candidate_shortlist(
    candidates: &[AdvisorCandidate],
    executor: &AdvisorExecutor,
    partial_provider_id: Option<&str>,
    partial_model_id: Option<&str>,
) -> Vec<AdvisorCandidate> {
    let mut seen = HashSet::new();
    let mut alternatives = Vec::new();
    let mut current = Vec::new();
    for candidate in candidates {
        if let Some(p) = partial_provider_id
            && candidate.provider_id != p
        {
            continue;
        }
        if let Some(m) = partial_model_id
            && candidate.model_id != m
        {
            continue;
        }
        let key = advisor_candidate_key(&candidate.provider_id, &candidate.model_id);
        if !seen.insert(key) {
            continue;
        }
        if candidate.provider_id != executor.provider_id || candidate.model_id != executor.model_id {
            alternatives.push(candidate.clone());
        } else {
            current.push(candidate.clone());
        }
    }
    alternatives.extend(current);
    alternatives.truncate(MAX_ADVISOR_QUESTION_OPTIONS);
    alternatives
}

/// `AdvisorToolDetails`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdvisorToolDetails {
    /// `"running" | "completed" | "failed" | "cancelled" | "blocked"`.
    pub status: String,
    /// Descriptor of chosen advisor model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advisor_model: Option<String>,
    /// Selected thinking effort.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

/// Options passed to the reviewer stream call.
#[derive(Debug, Clone, Default)]
pub struct AdvisorStreamOptions {
    /// Pinned API key.
    pub api_key: Option<String>,
    /// Pinned headers.
    pub headers: Option<BTreeMap<String, String>>,
    /// Thinking effort.
    pub reasoning: Option<String>,
    /// Cache retention (`"none"` for one-off reviews).
    pub cache_retention: Option<String>,
    /// Retry budget (always 0).
    pub max_retries: u32,
    /// Timeout (ms).
    pub timeout_ms: u64,
    /// A same-model review sent as the continuation of the executor's request
    /// (`sideCallContinuation(prefix, messages, callOptions).options`): the context is the
    /// executor's whole request (system head and tool declarations included) and goes out as is
    /// with these replayed options (`cacheRetention: "short"`, `disableContinuation: true`).
    pub continuation: Option<SideCallContinuationRequestOptions>,
}

/// Resolved reviewer model runtime.
#[async_trait]
pub trait AdvisorResolvedRuntime: Send + Sync {
    /// Provider info.
    fn provider(&self) -> &AdvisorProviderInfo;
    /// Pi model.
    fn model(&self) -> &Model;
    /// Optional resolved API key.
    fn api_key(&self) -> Option<&str>;
    /// Optional resolved headers.
    fn headers(&self) -> Option<&BTreeMap<String, String>>;
    /// Whether the provider owns an isolated stream preflight (e.g. Codex).
    fn has_isolated_stream_preflight(&self) -> bool {
        false
    }
    /// Pi-native auth preflight (`runtime.models.getAuth(runtime.model)`).
    async fn preflight_native_auth(&self) -> Result<bool, String> {
        Ok(true)
    }
    /// Dispatches the single tool-free reviewer request.
    async fn consult(
        &self,
        context: TranscriptContext,
        options: AdvisorStreamOptions,
        signal: CancelSignal,
    ) -> Result<AssistantMessage, String>;
}

/// `AdvisorRuntimeDependencies`.
#[async_trait]
pub trait AdvisorRuntimeDependencies: Send + Sync {
    /// Durable attempt journal.
    fn attempts(&self) -> &Arc<dyn AdvisorAttemptJournal>;
    /// Lists configured reviewer candidates.
    async fn list_candidates(&self) -> Result<Vec<AdvisorCandidate>, String>;
    /// Resolves a reviewer runtime for `(provider_id, model_id)`.
    async fn resolve_runtime(
        &self,
        provider_id: &str,
        model_id: &str,
        signal: CancelSignal,
        conversation_id: &str,
    ) -> Result<Arc<dyn AdvisorResolvedRuntime>, String>;
    /// Records usage for a completed/returned response.
    async fn record_usage(
        &self,
        message: &AssistantMessage,
        runtime: &dyn AdvisorResolvedRuntime,
        attempt_id: &str,
    ) -> Result<(), String>;
    /// Records unreported usage when dispatch failed or was cancelled before a response.
    async fn record_unreported_usage(
        &self,
        runtime: &dyn AdvisorResolvedRuntime,
        status: &str,
        attempt_id: &str,
    ) -> Result<(), String>;
    /// Optional failure reporter `(area, message)`.
    fn report_failure(&self, _area: &str, _error: &str) {}
}

/// Future returned by [`AdvisorQuestionnaireFn`].
pub type AdvisorQuestionnaireFuture =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<AskUserQuestionResponse, String>> + Send>>;

/// Async questionnaire callback for the advisor chooser.
pub type AdvisorQuestionnaireFn =
    Arc<dyn Fn(String, Vec<AskUserQuestion>, CancelSignal) -> AdvisorQuestionnaireFuture + Send + Sync>;

/// Snapshot provider for live runtime messages.
pub type AdvisorLiveMessagesFn = Arc<dyn Fn(&str) -> Vec<AgentMessage> + Send + Sync>;

/// `AdvisorExtensionInput`.
pub struct AdvisorExtensionInput {
    /// Generation scope.
    pub scope: AdvisorGenerationScope,
    /// Active executor model.
    pub executor: AdvisorExecutor,
    /// Executor tools snapshot (before advisor).
    pub executor_tools: Vec<Arc<dyn AgentTool>>,
    /// Snapshot of live messages for a tool call.
    pub get_live_messages: AdvisorLiveMessagesFn,
    /// Optional Ask User Question chooser callback.
    pub request_questionnaire: Option<AdvisorQuestionnaireFn>,
    /// Whether chooser availability can change per turn.
    pub chooser_by_turn: bool,
    /// `sideCallPrefix()`: the chat's last foreground request while its prompt cache is live.
    /// When the reviewer is the executor's own model and that request's reply holds this advisor
    /// call, the review continues it instead of sending a separate request.
    pub side_call_prefix: Option<AdvisorSideCallPrefixFn>,
}

/// Reads the chat's live side-call prefix ([`AdvisorExtensionInput::side_call_prefix`]).
pub type AdvisorSideCallPrefixFn =
    Arc<dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<SideCallPrefix>> + Send>> + Send + Sync>;

/// `advisorContinuationMessages(prefix, toolCallId, liveMessages)`: the messages a same-model
/// review appends to the executor's request: a result for each tool call in its reply and the
/// review instruction. Tools run in order and the advisor runs alone, so each call before it has
/// finished and gets its real result from the live turn; a call after it has not run. `None`
/// when an earlier call's result is missing.
pub fn advisor_continuation_messages(
    prefix: &SideCallPrefix,
    tool_call_id: &str,
    live_messages: &[AgentMessage],
    timestamp: f64,
) -> Option<Vec<Message>> {
    let mut completed: HashMap<&str, Message> = HashMap::new();
    for message in live_messages {
        if let AgentMessage::ToolResult(result) = message {
            completed.insert(
                result.tool_call_id.as_str(),
                Message::ToolResult(ToolResultMessage {
                    tool_call_id: result.tool_call_id.clone(),
                    tool_name: result.tool_name.clone(),
                    content: result.content.clone(),
                    details: None,
                    is_error: result.is_error,
                    timestamp: result.timestamp,
                }),
            );
        }
    }
    let calls: Vec<&ToolCall> = prefix
        .response
        .content
        .iter()
        .filter_map(|part| match part {
            Content::ToolCall(call) => Some(call),
            _ => None,
        })
        .collect();
    // `findIndex` (-1 when absent): every call is then after the advisor.
    let advisor_at = calls.iter().position(|call| call.id == tool_call_id).map_or(-1, |i| i as i64);
    let mut out: Vec<Message> = Vec::with_capacity(calls.len() + 1);
    for (index, call) in calls.iter().enumerate() {
        let index = index as i64;
        if index < advisor_at {
            out.push(completed.get(call.id.as_str())?.clone());
            continue;
        }
        out.push(Message::ToolResult(ToolResultMessage {
            tool_call_id: call.id.clone(),
            tool_name: call.name.clone(),
            content: vec![Content::Text(TextContent {
                text: if index == advisor_at {
                    "Advisor review requested; the instruction follows."
                } else {
                    "Not run: the task is paused for an advisor review."
                }
                .to_owned(),
                text_signature: None,
            })],
            details: None,
            is_error: false,
            timestamp,
        }));
    }
    out.push(Message::User(UserMessage {
        content: MessageContent::Blocks(vec![Content::Text(TextContent {
            text: ADVISOR_CONTINUATION_INSTRUCTION.to_owned(),
            text_signature: None,
        })]),
        timestamp,
    }));
    Some(out)
}

/// `continuableAdvisorPrefix(input, selection, toolCallId)`: the executor's request this review
/// may continue: the reviewer is the executor's model at the executor's effort, and that
/// request's reply holds this advisor call. A different effort changes the thinking settings the
/// cached prefix was written with, so that review is a separate request.
async fn continuable_advisor_prefix(
    input: &AdvisorExtensionInput,
    selection: &AdvisorSelectionV1,
    tool_call_id: &str,
) -> Option<SideCallPrefix> {
    if selection.provider_id != input.executor.provider_id || selection.model_id != input.executor.model_id {
        return None;
    }
    let prefix = (input.side_call_prefix.as_ref()?)().await?;
    if !prefix.response.content.iter().any(|part| matches!(part, Content::ToolCall(call) if call.id == tool_call_id)) {
        return None;
    }
    if let Some(effort) = &selection.effort
        && prefix.options.reasoning.as_deref() != Some(effort.as_str())
    {
        return None;
    }
    Some(prefix)
}

fn questionnaire_selection(
    response: &AskUserQuestionResponse,
    choices: &HashMap<String, AdvisorCandidate>,
    candidates: &[AdvisorCandidate],
    effort: Option<String>,
) -> Option<AdvisorSelectionV1> {
    if response.cancelled {
        return None;
    }
    let answer = response.answers.iter().find(|a| match a {
        AskUserQuestionAnswer::Option { question_index, .. }
        | AskUserQuestionAnswer::Custom { question_index, .. }
        | AskUserQuestionAnswer::Multi { question_index, .. } => *question_index == 0,
    })?;
    match answer {
        AskUserQuestionAnswer::Multi { .. } => None,
        AskUserQuestionAnswer::Option { answer, .. } => {
            let cand = choices.get(answer)?;
            Some(AdvisorSelectionV1 { provider_id: cand.provider_id.clone(), model_id: cand.model_id.clone(), effort })
        }
        AskUserQuestionAnswer::Custom { answer, .. } => {
            let custom = answer.trim();
            let shorthand_matches: Vec<&AdvisorCandidate> =
                candidates.iter().filter(|c| candidate_shorthand(c).eq_ignore_ascii_case(custom)).collect();
            if shorthand_matches.len() == 1 {
                let c = shorthand_matches[0];
                return Some(AdvisorSelectionV1 {
                    provider_id: c.provider_id.clone(),
                    model_id: c.model_id.clone(),
                    effort,
                });
            }
            if shorthand_matches.len() > 1 {
                return None;
            }
            if let Ok(Value::Array(tuple)) = aiden_json::parse(custom)
                && tuple.len() == 2
            {
                let mut obj = json!({
                    "providerId": tuple[0],
                    "modelId": tuple[1],
                });
                if let Some(ref eff) = effort
                    && let Some(map) = obj.as_object_mut()
                {
                    map.insert("effort", Value::from(eff.as_str()));
                }
                return parse_advisor_selection(&obj);
            }
            let first_slash = custom.find('/')?;
            if first_slash == 0 || first_slash != custom.rfind('/')? {
                return None;
            }
            let mut obj = json!({
                "providerId": custom[..first_slash].trim(),
                "modelId": custom[first_slash + 1..].trim(),
            });
            if let Some(ref eff) = effort
                && let Some(map) = obj.as_object_mut()
            {
                map.insert("effort", Value::from(eff.as_str()));
            }
            parse_advisor_selection(&obj)
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum ChooserMode {
    Always,
    ByTurn,
    Never,
}

fn executor_prompt(candidates: &[AdvisorCandidate], chooser: ChooserMode) -> String {
    let catalog = candidates
        .iter()
        .take(MAX_ADVISOR_PROMPT_CANDIDATES)
        .map(|c| format!("- {}", candidate_descriptor(&c.provider_id, &c.model_id)))
        .collect::<Vec<_>>()
        .join("\n");
    let selection_guidance = match chooser {
        ChooserMode::Never => {
            "This surface cannot show the Advisor model chooser. Call advisor only when the latest user request explicitly names both exact reviewer IDs; first state the Advisor transfer notice visibly, then pass both IDs. Otherwise do not call advisor.".to_owned()
        }
        ChooserMode::Always => {
            "If the latest user request explicitly names an available reviewer provider and model, first state the Advisor transfer notice visibly, then pass both exact IDs to advisor. Otherwise call advisor without either ID: Aiden will pause and use Ask User Question so the user chooses for this consultation.".to_owned()
        }
        ChooserMode::ByTurn => {
            "If the latest user request explicitly names an available reviewer provider and model, first state the Advisor transfer notice visibly, then pass both exact IDs to advisor. Otherwise call advisor without either ID: Aiden will pause and use Ask User Question so the user chooses for this consultation. When a note after the user's message says the chooser cannot be shown for that message, follow the note instead.".to_owned()
        }
    };
    let omitted = candidates.len().saturating_sub(MAX_ADVISOR_PROMPT_CANDIDATES);
    let omitted_notice =
        if omitted > 0 { format!("\n- …and {omitted} more configured targets") } else { String::new() };
    format!(
        "{ADVISOR_EXECUTOR_GUIDANCE}\n\nAdvisor transfer notice: {ADVISOR_TRANSFER_NOTICE}\n\n{selection_guidance}\n\nConfigured reviewer targets (exact provider/model IDs):\n{catalog}{omitted_notice}"
    )
}

fn normal_result(text: impl Into<String>, details: AdvisorToolDetails) -> AgentToolResult {
    let details_val = aiden_json::to_value(&details).ok();
    AgentToolResult {
        content: vec![Content::text(text.into())],
        details: details_val,
        is_error: None,
        structured_content: None,
        terminate: None,
        usage: None,
    }
}

fn response_text(response: &AssistantMessage) -> String {
    let joined = response
        .content
        .iter()
        .filter_map(|p| match p {
            Content::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    bounded_advisor_text(&joined)
}

struct AdvisorTool {
    deps: Arc<dyn AdvisorRuntimeDependencies>,
    candidates: Vec<AdvisorCandidate>,
    input: Arc<AdvisorExtensionInput>,
    used: AtomicBool,
    parameters: Value,
}

#[async_trait]
impl AgentTool for AdvisorTool {
    fn name(&self) -> &str {
        ADVISOR_TOOL_NAME
    }
    fn description(&self) -> &str {
        "Request one tool-free second opinion. Pass providerId and modelId only when the user explicitly named the reviewer; otherwise omit them and Aiden will ask the user to choose through Ask User Question."
    }
    fn parameters(&self) -> &Value {
        &self.parameters
    }
    fn execution_mode(&self) -> Option<ExecutionMode> {
        Some(ExecutionMode::Sequential)
    }
    fn replay(&self) -> Option<ReplayPolicy> {
        Some(ReplayPolicy::Never)
    }
    async fn execute(
        &self,
        tool_call_id: &str,
        arguments: Object,
        signal: CancelSignal,
        updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        if self.used.swap(true, Ordering::AcqRel) {
            return Ok(normal_result(
                "The advisor is limited to one consultation in this response.",
                AdvisorToolDetails { status: "blocked".into(), advisor_model: None, effort: None },
            ));
        }

        let params_val = Value::Object(arguments.clone());
        let selection = match parse_advisor_selection(&params_val) {
            Some(direct) => Some(direct),
            None => {
                let has_provider = arguments.contains_key("providerId");
                let has_model = arguments.contains_key("modelId");
                if has_provider || has_model {
                    None
                } else if let Some(req_q) = &self.input.request_questionnaire {
                    let effort = arguments
                        .get("effort")
                        .and_then(Value::as_str)
                        .filter(|e| THINKING_EFFORTS.contains(e))
                        .map(str::to_owned);
                    let shortlist = advisor_candidate_shortlist(&self.candidates, &self.input.executor, None, None);
                    if shortlist.is_empty() {
                        None
                    } else {
                        let mut labels: HashSet<String> =
                            ["Continue without Advisor", "Other", "Type something.", "Next"]
                                .into_iter()
                                .map(str::to_owned)
                                .collect();
                        let mut choices: HashMap<String, AdvisorCandidate> = HashMap::new();
                        let mut options: Vec<AskUserQuestionOption> = Vec::new();
                        for (idx, cand) in shortlist.iter().enumerate() {
                            let desc_id = candidate_descriptor(&cand.provider_id, &cand.model_id);
                            let base_label = bounded_label(
                                &format!("{} · {}", cand.provider_label, cand.model_label),
                                &desc_id,
                                ASK_USER_MAX_LABEL_LENGTH,
                            );
                            let mut label = base_label.clone();
                            let mut suffix = idx + 2;
                            while labels.contains(&label) {
                                label = bounded_unique_label(
                                    &base_label,
                                    &format!(" · {suffix}"),
                                    ASK_USER_MAX_LABEL_LENGTH,
                                );
                                suffix += 1;
                            }
                            labels.insert(label.clone());
                            choices.insert(label.clone(), cand.clone());
                            options.push(AskUserQuestionOption {
                                label,
                                description: format!("{desc_id} · One tool-free reviewer request."),
                            });
                        }
                        if options.len() == 1 {
                            options.push(AskUserQuestionOption {
                                label: "Continue without Advisor".into(),
                                description: "Skip this consultation and let the active model continue on its own."
                                    .into(),
                            });
                        }
                        let options_json: Vec<Value> =
                            options.iter().map(|o| json!({ "label": o.label, "description": o.description })).collect();
                        let raw_q = json!([{
                            "question": format!("Which provider and model should Aiden use for this one Advisor consultation? {ADVISOR_TRANSFER_NOTICE}"),
                            "header": "Advisor model",
                            "multiSelect": false,
                            "options": options_json,
                        }]);
                        match parse_ask_user_questions(&raw_q) {
                            Some(questions) => match req_q(tool_call_id.to_owned(), questions, signal.clone()).await {
                                Ok(resp) => questionnaire_selection(&resp, &choices, &self.candidates, effort),
                                Err(_) => None,
                            },
                            None => None,
                        }
                    }
                } else {
                    None
                }
            }
        };

        let Some(selection) = selection else {
            let msg = if self.input.request_questionnaire.is_some() {
                "The user did not choose an advisor provider and model. Continue without a consultation and do not ask again in this response."
            } else {
                "The Advisor model chooser cannot be shown in this turn, and this call did not name both exact reviewer IDs. Continue without a consultation and do not ask again in this response."
            };
            return Ok(normal_result(
                msg,
                AdvisorToolDetails {
                    status: if signal.is_cancelled() { "cancelled" } else { "blocked" }.into(),
                    advisor_model: None,
                    effort: None,
                },
            ));
        };

        let advisor_label = candidate_descriptor(&selection.provider_id, &selection.model_id);
        updates.update(normal_result(
            format!("Consulting {}… {ADVISOR_TRANSFER_NOTICE}", selection.model_id),
            AdvisorToolDetails {
                status: "running".into(),
                advisor_model: Some(advisor_label.clone()),
                effort: selection.effort.clone(),
            },
        ));

        let mut parent_prefix = continuable_advisor_prefix(&self.input, &selection, tool_call_id).await;
        let continuation = match &parent_prefix {
            Some(prefix) => advisor_continuation_messages(
                prefix,
                tool_call_id,
                &(self.input.get_live_messages)(tool_call_id),
                default_now_ms(),
            ),
            None => None,
        };
        if continuation.is_none() {
            parent_prefix = None;
        }

        // Resolve runtime & preflight auth
        let runtime = match async {
            if is_acp_harness_provider(&selection.provider_id) {
                return Err("Agent-backed models cannot review another model's work.".to_owned());
            }
            // A review that continues the executor's request uses the chat's conversation id, as
            // that request did. A separate review is a one-shot call; a fresh id still satisfies
            // gateway per-request attribution.
            let conversation_id =
                parent_prefix.as_ref().map_or_else(|| Uuid::new_v4().to_string(), |p| p.conversation_id.clone());
            let rt = self
                .deps
                .resolve_runtime(&selection.provider_id, &selection.model_id, signal.clone(), &conversation_id)
                .await?;
            if rt.provider().id != selection.provider_id || rt.model().id != selection.model_id {
                return Err("The resolved advisor identity does not match the selection.".to_owned());
            }
            let meta_type = rt.provider().model_metadata.get(&selection.model_id).and_then(|m| m.model_type.as_deref());
            if is_non_chat_model(&selection.model_id, meta_type) {
                return Err("Advisor requires a chat model.".to_owned());
            }
            if selection.effort.is_some() && !rt.model().reasoning {
                return Err("The selected advisor model does not support that effort level.".to_owned());
            }
            if rt.api_key().is_none() && rt.provider().needs_key && !rt.has_isolated_stream_preflight() {
                if signal.is_cancelled() {
                    return Err("Advisor call cancelled.".to_owned());
                }
                if !rt.preflight_native_auth().await? {
                    return Err("The selected advisor provider is not authenticated.".to_owned());
                }
            }
            Ok(rt)
        }
        .await
        {
            Ok(rt) => rt,
            Err(err) => {
                self.deps.report_failure("resolve", &err);
                return Ok(normal_result(
                    "The selected advisor model is unavailable. Continue without it and tell the user they may need to reconnect or choose another reviewer.",
                    AdvisorToolDetails { status: "failed".into(), advisor_model: Some(advisor_label), effort: None },
                ));
            }
        };
        if parent_prefix.as_ref().is_some_and(|prefix| prefix.model_key != side_call_model_key(runtime.model())) {
            parent_prefix = None;
        }

        // A same-model review continues the executor's request. When that fails or answers
        // nothing, the separate tool-free review follows, as if there had been no prefix; a
        // cancelled or timed-out one does not, since the time is spent.
        let mut outcome: Option<ConsultOutcome> = None;
        let continued = match (&parent_prefix, &continuation) {
            (Some(prefix), Some(append)) => {
                let request = side_call_continuation(
                    prefix,
                    append,
                    &SideCallContinuationOptions {
                        api_key: runtime.api_key().map(str::to_owned),
                        headers: runtime
                            .headers()
                            .map(|headers| headers.iter().map(|(k, v)| (k.clone(), Some(v.clone()))).collect())
                            .unwrap_or_default(),
                        timeout_ms: Some(ADVISOR_TIMEOUT_MS as f64),
                        max_retries: Some(0),
                        max_retry_delay_ms: Some(0.0),
                        ..SideCallContinuationOptions::default()
                    },
                );
                let options = AdvisorStreamOptions {
                    api_key: runtime.api_key().map(str::to_owned),
                    headers: runtime.headers().cloned(),
                    reasoning: request.options.stream.reasoning.clone(),
                    cache_retention: Some("short".into()),
                    max_retries: 0,
                    timeout_ms: ADVISOR_TIMEOUT_MS,
                    continuation: Some(request.options),
                };
                outcome = self
                    .consult_once(runtime.as_ref(), TranscriptContext { messages: request.messages }, options, &signal)
                    .await;
                true
            }
            _ => false,
        };
        if !continued || outcome.as_ref().is_some_and(|o| o.state == AdvisorAttemptState::Failed) {
            let live_messages = (self.input.get_live_messages)(tool_call_id);
            let projection = project_advisor_context(ProjectAdvisorContextInput {
                live_messages: &live_messages,
                inflight_tool_call_id: tool_call_id,
                executor_tools: &self.input.executor_tools,
                reviewer_context_window: runtime.model().context_window,
                reviewer_supports_images: runtime.model().input.iter().any(|i| i == "image"),
                reviewer_system_prompt: ADVISOR_REVIEWER_SYSTEM_PROMPT,
                timestamp: None,
            });
            let options = AdvisorStreamOptions {
                api_key: runtime.api_key().map(str::to_owned),
                headers: runtime.headers().cloned(),
                reasoning: selection.effort.clone(),
                cache_retention: Some("none".into()),
                max_retries: 0,
                timeout_ms: ADVISOR_TIMEOUT_MS,
                continuation: None,
            };
            outcome = self
                .consult_once(runtime.as_ref(), TranscriptContext { messages: projection.messages }, options, &signal)
                .await;
        }
        let Some(outcome) = outcome else {
            return Ok(normal_result(
                "Aiden could not durably begin the advisor consultation, so no reviewer request was sent.",
                AdvisorToolDetails { status: "failed".into(), advisor_model: Some(advisor_label), effort: None },
            ));
        };

        if outcome.state == AdvisorAttemptState::Completed
            && let Some(resp) = outcome.response
        {
            return Ok(normal_result(
                format!(
                    "Advisor transfer notice for the visible reply: {ADVISOR_TRANSFER_NOTICE}\n\nAdvisor guidance:\n{}",
                    response_text(&resp)
                ),
                AdvisorToolDetails {
                    status: "completed".into(),
                    advisor_model: Some(advisor_label),
                    effort: selection.effort,
                },
            ));
        }
        if outcome.state == AdvisorAttemptState::Cancelled {
            return Ok(normal_result(
                "The advisor consultation was cancelled before it completed.",
                AdvisorToolDetails { status: "cancelled".into(), advisor_model: Some(advisor_label), effort: None },
            ));
        }
        Ok(normal_result(
            "The advisor could not return usable guidance. Continue without it.",
            AdvisorToolDetails { status: "failed".into(), advisor_model: Some(advisor_label), effort: None },
        ))
    }
}

/// One consultation's result (`consult(request)`).
struct ConsultOutcome {
    state: AdvisorAttemptState,
    response: Option<AssistantMessage>,
}

impl AdvisorTool {
    /// `consult(request)`: one consultation, with its own attempt record and usage, whatever it
    /// returns. `None` when the attempt could not be durably begun (no request was sent).
    async fn consult_once(
        &self,
        runtime: &dyn AdvisorResolvedRuntime,
        context: TranscriptContext,
        options: AdvisorStreamOptions,
        signal: &CancelSignal,
    ) -> Option<ConsultOutcome> {
        let attempt_id = Uuid::new_v4().to_string();
        if let Err(err) = self.deps.attempts().prepare(&attempt_id, &runtime.provider().id, &runtime.model().id).await {
            self.deps.report_failure("journal", &err);
            return None;
        }
        if let Err(err) = self.deps.attempts().mark_dispatch_started(&attempt_id).await {
            self.deps.report_failure("journal", &err);
            return None;
        }

        let timeout_fut = tokio::time::timeout(
            Duration::from_millis(ADVISOR_TIMEOUT_MS),
            runtime.consult(context, options, signal.clone()),
        );
        let mut response: Option<AssistantMessage> = None;
        let state: AdvisorAttemptState;
        let failure: AdvisorAttemptFailure;
        match timeout_fut.await {
            Err(_) => {
                self.deps.report_failure("dispatch", "Advisor call timed out.");
                state = AdvisorAttemptState::Cancelled;
                failure = AdvisorAttemptFailure::Timeout;
            }
            Ok(Err(err)) => {
                self.deps.report_failure("dispatch", &err);
                if signal.is_cancelled() {
                    state = AdvisorAttemptState::Cancelled;
                    failure = AdvisorAttemptFailure::Cancelled;
                } else {
                    state = AdvisorAttemptState::Failed;
                    failure = AdvisorAttemptFailure::Provider;
                }
            }
            Ok(Ok(mut resp)) => {
                // Providers can turn an abort into a synthetic error response. Preserve the
                // caller's cancellation in both the attempt and usage ledger.
                if signal.is_cancelled() {
                    resp.stop_reason = StopReason::Aborted;
                }
                if resp.stop_reason == StopReason::Aborted {
                    state = AdvisorAttemptState::Cancelled;
                    failure = if signal.is_cancelled() {
                        AdvisorAttemptFailure::Cancelled
                    } else {
                        AdvisorAttemptFailure::Timeout
                    };
                } else if matches!(resp.stop_reason, StopReason::Error | StopReason::Length)
                    || response_text(&resp).is_empty()
                {
                    state = AdvisorAttemptState::Failed;
                    failure = AdvisorAttemptFailure::Provider;
                } else {
                    state = AdvisorAttemptState::Completed;
                    failure = AdvisorAttemptFailure::None;
                }
                response = Some(resp);
            }
        }

        if let Err(err) = self.deps.attempts().settle(&attempt_id, state, failure).await {
            self.deps.report_failure("settle", &err);
        }
        let usage_res = match &response {
            Some(resp) => self.deps.record_usage(resp, runtime, &attempt_id).await,
            None => {
                let status = if state == AdvisorAttemptState::Cancelled { "cancelled" } else { "failed" };
                self.deps.record_unreported_usage(runtime, status, &attempt_id).await
            }
        };
        match usage_res {
            Ok(()) => {
                if let Err(err) = self.deps.attempts().mark_usage_recorded(&attempt_id).await {
                    self.deps.report_failure("usage", &err);
                }
            }
            Err(err) => self.deps.report_failure("usage", &err),
        }
        Some(ConsultOutcome { state, response })
    }
}

struct AdvisorExtension {
    system_prompt: String,
    tool: Arc<dyn AgentTool>,
}

#[async_trait]
impl RuntimeExtension for AdvisorExtension {
    fn id(&self) -> &str {
        ADVISOR_EXTENSION_ID
    }
    fn system_prompt(&self) -> Option<String> {
        Some(self.system_prompt.clone())
    }
    fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        vec![self.tool.clone()]
    }
}

/// `AdvisorRuntime`.
pub struct AdvisorRuntime {
    deps: Arc<dyn AdvisorRuntimeDependencies>,
}

impl AdvisorRuntime {
    /// Creates a new `AdvisorRuntime`.
    pub fn new(deps: Arc<dyn AdvisorRuntimeDependencies>) -> Self {
        Self { deps }
    }

    /// Initializes the underlying attempt journal.
    pub async fn initialize(&self) -> Result<(), String> {
        self.deps.attempts().initialize().await
    }

    /// Builds a per-generation `RuntimeExtension` if advisor is admitted and healthy.
    pub async fn extension_for_generation(&self, input: AdvisorExtensionInput) -> Option<Arc<dyn RuntimeExtension>> {
        if !advisor_allowed_for_generation(&input.scope) {
            return None;
        }
        let raw_candidates = match self.deps.list_candidates().await {
            Ok(c) => c,
            Err(err) => {
                self.deps.report_failure("catalog", &err);
                return None;
            }
        };
        let mut seen = HashSet::new();
        let mut candidates = Vec::new();
        for raw in &raw_candidates {
            if let Some(norm) = normalize_advisor_candidate(raw) {
                let key = advisor_candidate_key(&norm.provider_id, &norm.model_id);
                if seen.insert(key) {
                    candidates.push(norm);
                    if candidates.len() >= MAX_ADVISOR_CANDIDATES {
                        break;
                    }
                }
            }
        }
        if candidates.is_empty() {
            return None;
        }
        if let Err(err) = self.initialize().await {
            self.deps.report_failure("journal", &err);
            return None;
        }

        let chooser_mode = if input.chooser_by_turn {
            ChooserMode::ByTurn
        } else if input.request_questionnaire.is_some() {
            ChooserMode::Always
        } else {
            ChooserMode::Never
        };
        let prompt = executor_prompt(&candidates, chooser_mode);
        let parameters = json!({
            "type": "object",
            "properties": {
                "providerId": { "type": "string", "minLength": 1, "maxLength": 256 },
                "modelId": { "type": "string", "minLength": 1, "maxLength": 256 },
                "effort": { "type": "string", "enum": THINKING_EFFORTS }
            },
            "additionalProperties": false
        });
        let tool: Arc<dyn AgentTool> = Arc::new(AdvisorTool {
            deps: self.deps.clone(),
            candidates,
            input: Arc::new(input),
            used: AtomicBool::new(false),
            parameters,
        });
        Some(Arc::new(AdvisorExtension { system_prompt: prompt, tool }))
    }
}
