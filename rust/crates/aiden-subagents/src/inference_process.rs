//! Subagent inference worker process protocol validation, outbound payload budget,
//! and process-owner lifecycle with zero-activity startup retry
//! (1:1 port of `main/services/subagents/subagent-inference-process-core.ts`).

use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::{Notify, mpsc, oneshot};
pub use tokio_util::sync::CancellationToken;

use crate::safe_text::is_safe_subagent_identifier;

pub const SUBAGENT_INFERENCE_PROTOCOL_VERSION: u8 = 1;
pub const DEFAULT_SUBAGENT_INFERENCE_OUTBOUND_BUDGET_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_SUBAGENT_INFERENCE_MESSAGE_BYTES: usize = 32 * 1024 * 1024;
pub const SUBAGENT_STARTUP_RETRY_DELAYS_MS: &[u64] = &[250, 750, 1_500];
pub const MAX_SUBAGENT_STARTUP_FAILURE_DURATION_MS: u64 = 2_000;

pub const PROVIDER_FAILURE_CATEGORIES: &[&str] = &[
    "network",
    "timeout",
    "service_unavailable",
    "rate_limit",
    "authentication",
    "quota",
    "invalid_request",
    "context_window",
    "output_limit",
    "interrupted",
    "context_management",
    "unknown",
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SubagentInferenceParentMessage {
    Start {
        version: u8,
        #[serde(rename = "runId")]
        run_id: String,
        #[serde(rename = "childId")]
        child_id: String,
        #[serde(rename = "readyToken")]
        ready_token: String,
        payload: Value,
    },
    Steer {
        version: u8,
        #[serde(rename = "runId")]
        run_id: String,
        instruction: String,
    },
    Cancel {
        version: u8,
        #[serde(rename = "runId")]
        run_id: String,
        reason: String,
    },
    Shutdown {
        version: u8,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SubagentInferenceWorkerMessage {
    Ready {
        version: u8,
        #[serde(rename = "readyToken")]
        ready_token: String,
    },
    Event {
        version: u8,
        #[serde(rename = "runId")]
        run_id: String,
        event: Value,
    },
    Result {
        version: u8,
        #[serde(rename = "runId")]
        run_id: String,
        summary: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<Value>,
    },
    Error {
        version: u8,
        #[serde(rename = "runId")]
        run_id: String,
        message: String,
        #[serde(default)]
        retryable: bool,
    },
}

fn check_allowed_keys(obj: &serde_json::Map<String, Value>, allowed: &[&str]) -> Result<(), String> {
    let set: HashSet<&str> = allowed.iter().copied().collect();
    for k in obj.keys() {
        if !set.contains(k.as_str()) {
            return Err(format!("Unexpected inference protocol field '{k}'."));
        }
    }
    Ok(())
}

/// `parseSubagentInferenceParentMessage`.
pub fn parse_subagent_inference_parent_message(raw: &Value) -> Result<SubagentInferenceParentMessage, String> {
    let obj = raw.as_object().ok_or_else(|| "Inference parent message must be a JSON object.".to_owned())?;
    let version = obj
        .get("version")
        .and_then(Value::as_u64)
        .ok_or_else(|| "Inference parent message requires version: 1.".to_owned())?;
    if version != u64::from(SUBAGENT_INFERENCE_PROTOCOL_VERSION) {
        return Err(format!("Unsupported inference protocol version {version}."));
    }
    let msg_type = obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| "Inference parent message requires a type.".to_owned())?;
    match msg_type {
        "start" => {
            check_allowed_keys(obj, &["type", "version", "runId", "childId", "readyToken", "payload"])?;
            let run_id = obj.get("runId").and_then(Value::as_str).unwrap_or("");
            let child_id = obj.get("childId").and_then(Value::as_str).unwrap_or("");
            let ready_token = obj.get("readyToken").and_then(Value::as_str).unwrap_or("");
            if !is_safe_subagent_identifier(run_id) || !is_safe_subagent_identifier(child_id) {
                return Err("Invalid runId or childId in inference start message.".to_owned());
            }
            if ready_token.len() < 16 || ready_token.len() > 128 {
                return Err("Invalid readyToken in inference start message.".to_owned());
            }
            let payload =
                obj.get("payload").cloned().ok_or_else(|| "Inference start message requires payload.".to_owned())?;
            Ok(SubagentInferenceParentMessage::Start {
                version: 1,
                run_id: run_id.to_owned(),
                child_id: child_id.to_owned(),
                ready_token: ready_token.to_owned(),
                payload,
            })
        }
        "steer" => {
            check_allowed_keys(obj, &["type", "version", "runId", "instruction"])?;
            let run_id = obj.get("runId").and_then(Value::as_str).unwrap_or("");
            let instruction = obj.get("instruction").and_then(Value::as_str).unwrap_or("");
            if !is_safe_subagent_identifier(run_id) || instruction.trim().is_empty() || instruction.len() > 8_000 {
                return Err("Invalid inference steer message.".to_owned());
            }
            Ok(SubagentInferenceParentMessage::Steer {
                version: 1,
                run_id: run_id.to_owned(),
                instruction: instruction.to_owned(),
            })
        }
        "cancel" => {
            check_allowed_keys(obj, &["type", "version", "runId", "reason"])?;
            let run_id = obj.get("runId").and_then(Value::as_str).unwrap_or("");
            let reason = obj.get("reason").and_then(Value::as_str).unwrap_or("");
            if !is_safe_subagent_identifier(run_id) || reason.trim().is_empty() {
                return Err("Invalid inference cancel message.".to_owned());
            }
            Ok(SubagentInferenceParentMessage::Cancel {
                version: 1,
                run_id: run_id.to_owned(),
                reason: reason.to_owned(),
            })
        }
        "shutdown" => {
            check_allowed_keys(obj, &["type", "version"])?;
            Ok(SubagentInferenceParentMessage::Shutdown { version: 1 })
        }
        other => Err(format!("Unsupported inference parent message type '{other}'.")),
    }
}

/// `parseSubagentInferenceWorkerMessage`.
pub fn parse_subagent_inference_worker_message(raw: &Value) -> Result<SubagentInferenceWorkerMessage, String> {
    let obj = raw.as_object().ok_or_else(|| "Inference worker message must be a JSON object.".to_owned())?;
    let version = obj
        .get("version")
        .and_then(Value::as_u64)
        .ok_or_else(|| "Inference worker message requires version: 1.".to_owned())?;
    if version != u64::from(SUBAGENT_INFERENCE_PROTOCOL_VERSION) {
        return Err(format!("Unsupported inference protocol version {version}."));
    }
    let msg_type = obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| "Inference worker message requires a type.".to_owned())?;
    match msg_type {
        "ready" => {
            check_allowed_keys(obj, &["type", "version", "readyToken"])?;
            let ready_token = obj.get("readyToken").and_then(Value::as_str).unwrap_or("");
            if ready_token.len() < 16 || ready_token.len() > 128 {
                return Err("Invalid readyToken in inference ready message.".to_owned());
            }
            Ok(SubagentInferenceWorkerMessage::Ready { version: 1, ready_token: ready_token.to_owned() })
        }
        "event" => {
            check_allowed_keys(obj, &["type", "version", "runId", "event"])?;
            let run_id = obj.get("runId").and_then(Value::as_str).unwrap_or("");
            if !is_safe_subagent_identifier(run_id) {
                return Err("Invalid runId in inference event message.".to_owned());
            }
            let event =
                obj.get("event").cloned().ok_or_else(|| "Inference event message requires event.".to_owned())?;
            Ok(SubagentInferenceWorkerMessage::Event { version: 1, run_id: run_id.to_owned(), event })
        }
        "result" => {
            check_allowed_keys(obj, &["type", "version", "runId", "summary", "usage"])?;
            let run_id = obj.get("runId").and_then(Value::as_str).unwrap_or("");
            let summary = obj
                .get("summary")
                .and_then(Value::as_str)
                .ok_or_else(|| "Inference result message requires summary.".to_owned())?;
            if !is_safe_subagent_identifier(run_id) {
                return Err("Invalid runId in inference result message.".to_owned());
            }
            Ok(SubagentInferenceWorkerMessage::Result {
                version: 1,
                run_id: run_id.to_owned(),
                summary: summary.to_owned(),
                usage: obj.get("usage").cloned(),
            })
        }
        "error" => {
            check_allowed_keys(obj, &["type", "version", "runId", "message", "retryable"])?;
            let run_id = obj.get("runId").and_then(Value::as_str).unwrap_or("");
            let message = obj
                .get("message")
                .and_then(Value::as_str)
                .ok_or_else(|| "Inference error message requires message.".to_owned())?;
            if !is_safe_subagent_identifier(run_id) {
                return Err("Invalid runId in inference error message.".to_owned());
            }
            let retryable = obj.get("retryable").and_then(Value::as_bool).unwrap_or(false);
            Ok(SubagentInferenceWorkerMessage::Error {
                version: 1,
                run_id: run_id.to_owned(),
                message: message.to_owned(),
                retryable,
            })
        }
        other => Err(format!("Unsupported inference worker message type '{other}'.")),
    }
}

/// Bounded outbound byte budget for parent -> worker inference messages.
#[derive(Debug)]
pub struct SubagentInferenceOutboundBudget {
    limit_bytes: usize,
    used_bytes: AtomicUsize,
}

impl SubagentInferenceOutboundBudget {
    pub fn new(limit_bytes: usize) -> Result<Self, String> {
        if limit_bytes == 0 {
            return Err("Inference outbound budget must be positive.".to_owned());
        }
        Ok(Self { limit_bytes, used_bytes: AtomicUsize::new(0) })
    }

    pub fn try_consume(&self, bytes: usize) -> Result<usize, String> {
        if bytes > MAX_SUBAGENT_INFERENCE_MESSAGE_BYTES {
            return Err("Inference outbound message exceeds per-message byte limit.".to_owned());
        }
        loop {
            let current = self.used_bytes.load(Ordering::Acquire);
            let next = current.saturating_add(bytes);
            if next > self.limit_bytes {
                return Err("Inference outbound byte budget exceeded.".to_owned());
            }
            if self.used_bytes.compare_exchange(current, next, Ordering::AcqRel, Ordering::Acquire).is_ok() {
                return Ok(next);
            }
        }
    }

    pub fn used(&self) -> usize {
        self.used_bytes.load(Ordering::Acquire)
    }

    pub fn limit(&self) -> usize {
        self.limit_bytes
    }

    /// JSON byte-accounting equivalent of TS `SubagentInferenceOutboundBudget.consume(message)`.
    pub fn consume_value(&self, message: &Value) -> Result<usize, String> {
        let encoded = serde_json::to_string(message)
            .map_err(|_| "The isolated provider request could not be serialized.".to_owned())?;
        let bytes = encoded.len();
        if bytes > self.limit_bytes {
            return Err("The isolated provider stream exceeded its IPC budget.".to_owned());
        }
        loop {
            let current = self.used_bytes.load(Ordering::Acquire);
            let next = current.saturating_add(bytes);
            if next > self.limit_bytes {
                return Err("The isolated provider stream exceeded its IPC budget.".to_owned());
            }
            if self.used_bytes.compare_exchange(current, next, Ordering::AcqRel, Ordering::Acquire).is_ok() {
                return Ok(next);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InferenceWorkerExit {
    Completed { summary: String },
    CrashedBeforeActivity { reason: String },
    CrashedAfterActivity { reason: String },
    Terminated,
    Indeterminate { reason: String },
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait InferenceWorkerSpawnPort: Send + Sync {
    fn launch_once<'a>(
        &'a self,
        run_id: &'a str,
        ready_token: &'a str,
    ) -> BoxFuture<'a, Result<InferenceWorkerExit, String>>;

    fn kill_hard<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Result<(), String>>;
}

/// `SubagentInferenceProcessOwner`: owns worker launch, ready-token verification,
/// single zero-activity startup retry, hard-kill cleanup, and indeterminate exit fencing.
pub struct SubagentInferenceProcessOwner {
    port: Arc<dyn InferenceWorkerSpawnPort>,
    max_startup_retries: usize,
    terminated: AtomicBool,
    attempts: AtomicUsize,
}

impl SubagentInferenceProcessOwner {
    pub fn new(port: Arc<dyn InferenceWorkerSpawnPort>, max_startup_retries: usize) -> Self {
        Self { port, max_startup_retries, terminated: AtomicBool::new(false), attempts: AtomicUsize::new(0) }
    }

    pub fn attempts(&self) -> usize {
        self.attempts.load(Ordering::Acquire)
    }

    pub async fn run(&self, run_id: &str, ready_token: &str) -> Result<InferenceWorkerExit, String> {
        if !is_safe_subagent_identifier(run_id) {
            return Err("Invalid inference runId.".to_owned());
        }
        if ready_token.len() < 16 || ready_token.len() > 128 {
            return Err("Invalid inference readyToken.".to_owned());
        }
        let mut retries_left = self.max_startup_retries;
        loop {
            if self.terminated.load(Ordering::Acquire) {
                return Ok(InferenceWorkerExit::Terminated);
            }
            self.attempts.fetch_add(1, Ordering::AcqRel);
            let exit = self.port.launch_once(run_id, ready_token).await?;
            match exit {
                InferenceWorkerExit::CrashedBeforeActivity { .. } if retries_left > 0 => {
                    retries_left -= 1;
                    continue;
                }
                // After any provider/tool activity, NEVER retry automatically (prevents duplicate effects).
                other => return Ok(other),
            }
        }
    }

    pub async fn terminate(&self, run_id: &str) -> Result<(), String> {
        self.terminated.store(true, Ordering::Release);
        self.port.kill_hard(run_id).await
    }
}

// ============================================================================
// 1:1 TS inference wire protocol, process owner, and startup retry
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrivateRuntimeFailureKind {
    InferenceStartup,
    Inference,
    Policy,
}

impl PrivateRuntimeFailureKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InferenceStartup => "inference-startup",
            Self::Inference => "inference",
            Self::Policy => "policy",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SubagentProcessDiagnostic {
    pub stage: String,
    pub code: String,
    pub duration_ms: Option<f64>,
    pub exit_code: Option<i32>,
    pub detail: Option<String>,
}

/// Assistant message carrying private main-process-only failure metadata
/// (`#[serde(skip)]`, matching TS `WeakMap` in `pi-runtime-failure.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InferenceAssistantMessage {
    pub role: String,
    pub content: Vec<Value>,
    pub api: String,
    pub provider: String,
    pub model: String,
    pub usage: Value,
    #[serde(rename = "stopReason")]
    pub stop_reason: String,
    #[serde(rename = "errorMessage", default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    pub timestamp: u64,
    #[serde(skip)]
    pub private_failure: Option<PrivateRuntimeFailureKind>,
    #[serde(skip)]
    pub private_diagnostic: Option<SubagentProcessDiagnostic>,
    /// Every other pi `AssistantMessage` field (`responseId`, `thinkingLevel`, `diagnostics`,
    /// `durationMs`, ...): TS passes the provider's message object through whole.
    #[serde(flatten, default)]
    pub extra: Map<String, Value>,
}

impl InferenceAssistantMessage {
    pub fn error_for_model(model: &Value, reason: &str, message: &str) -> Self {
        Self {
            role: "assistant".to_owned(),
            content: Vec::new(),
            api: model.get("api").and_then(Value::as_str).unwrap_or("openai-completions").to_owned(),
            provider: model.get("provider").and_then(Value::as_str).unwrap_or("").to_owned(),
            model: model.get("id").and_then(Value::as_str).unwrap_or("").to_owned(),
            usage: json!({
                "input": 0,
                "output": 0,
                "cacheRead": 0,
                "cacheWrite": 0,
                "totalTokens": 0,
                "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 }
            }),
            stop_reason: reason.to_owned(),
            error_message: Some(message.to_owned()),
            timestamp: 0,
            private_failure: None,
            private_diagnostic: None,
            extra: Map::new(),
        }
    }

    pub fn with_private_failure(
        mut self,
        failure: PrivateRuntimeFailureKind,
        diagnostic: Option<SubagentProcessDiagnostic>,
    ) -> Self {
        self.private_failure = Some(failure);
        self.private_diagnostic = diagnostic;
        self
    }

    pub fn from_wire_value(value: &Value, fallback_model: &Value, fallback_reason: &str) -> Self {
        serde_json::from_value::<Self>(value.clone()).unwrap_or_else(|_| {
            Self::error_for_model(fallback_model, fallback_reason, "The isolated provider request failed.")
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InferenceStreamEvent {
    Start {
        partial: Value,
    },
    TextStart {
        #[serde(rename = "contentIndex")]
        content_index: usize,
        partial: Value,
    },
    TextDelta {
        #[serde(rename = "contentIndex")]
        content_index: usize,
        delta: String,
        partial: Value,
    },
    TextEnd {
        #[serde(rename = "contentIndex")]
        content_index: usize,
        content: String,
        partial: Value,
    },
    ThinkingStart {
        #[serde(rename = "contentIndex")]
        content_index: usize,
        partial: Value,
    },
    ThinkingDelta {
        #[serde(rename = "contentIndex")]
        content_index: usize,
        delta: String,
        partial: Value,
    },
    ThinkingEnd {
        #[serde(rename = "contentIndex")]
        content_index: usize,
        content: String,
        partial: Value,
    },
    ToolcallStart {
        #[serde(rename = "contentIndex")]
        content_index: usize,
        partial: Value,
    },
    ToolcallDelta {
        #[serde(rename = "contentIndex")]
        content_index: usize,
        delta: String,
        partial: Value,
    },
    ToolcallEnd {
        #[serde(rename = "contentIndex")]
        content_index: usize,
        #[serde(rename = "toolCall")]
        tool_call: Value,
        partial: Value,
    },
    Done {
        reason: String,
        message: InferenceAssistantMessage,
    },
    Error {
        reason: String,
        error: InferenceAssistantMessage,
    },
}

impl InferenceStreamEvent {
    pub fn event_type(&self) -> &'static str {
        match self {
            Self::Start { .. } => "start",
            Self::TextStart { .. } => "text_start",
            Self::TextDelta { .. } => "text_delta",
            Self::TextEnd { .. } => "text_end",
            Self::ThinkingStart { .. } => "thinking_start",
            Self::ThinkingDelta { .. } => "thinking_delta",
            Self::ThinkingEnd { .. } => "thinking_end",
            Self::ToolcallStart { .. } => "toolcall_start",
            Self::ToolcallDelta { .. } => "toolcall_delta",
            Self::ToolcallEnd { .. } => "toolcall_end",
            Self::Done { .. } => "done",
            Self::Error { .. } => "error",
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Done { .. } | Self::Error { .. })
    }
}

fn has_exact_keys(obj: &Map<String, Value>, expected: &[&str]) -> bool {
    if obj.len() != expected.len() {
        return false;
    }
    expected.iter().all(|key| obj.contains_key(*key))
}

fn is_non_negative_safe_int(value: Option<&Value>) -> bool {
    match value.and_then(Value::as_i64) {
        Some(n) => (0..=9_007_199_254_740_991).contains(&n),
        None => value.and_then(Value::as_u64).is_some_and(|n| n <= 9_007_199_254_740_991),
    }
}

fn is_wire_assistant_event(value: &Value) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    let Some(kind) = obj.get("type").and_then(Value::as_str) else {
        return false;
    };
    let idx_ok = is_non_negative_safe_int(obj.get("contentIndex"));
    match kind {
        "start" => has_exact_keys(obj, &["type", "partial"]) && obj.get("partial").is_some_and(Value::is_object),
        "text_start" | "thinking_start" | "toolcall_start" => {
            has_exact_keys(obj, &["type", "contentIndex", "partial"])
                && idx_ok
                && obj.get("partial").is_some_and(Value::is_object)
        }
        "text_delta" | "thinking_delta" | "toolcall_delta" => {
            has_exact_keys(obj, &["type", "contentIndex", "delta"])
                && idx_ok
                && obj.get("delta").is_some_and(Value::is_string)
        }
        "text_end" | "thinking_end" => {
            has_exact_keys(obj, &["type", "contentIndex", "content"])
                && idx_ok
                && obj.get("content").is_some_and(Value::is_string)
        }
        "toolcall_end" => {
            has_exact_keys(obj, &["type", "contentIndex", "toolCall"])
                && idx_ok
                && obj.get("toolCall").is_some_and(Value::is_object)
        }
        "done" => {
            has_exact_keys(obj, &["type", "reason", "message"]) && obj.get("message").is_some_and(Value::is_object)
        }
        "error" => has_exact_keys(obj, &["type", "reason", "error"]) && obj.get("error").is_some_and(Value::is_object),
        _ => false,
    }
}

/// 1:1 port of TS `isSubagentInferenceParentMessage`.
pub fn is_subagent_inference_parent_message(value: &Value) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    if obj.get("version").and_then(Value::as_u64) != Some(u64::from(SUBAGENT_INFERENCE_PROTOCOL_VERSION)) {
        return false;
    }
    let Some(request_id) = obj.get("requestId").and_then(Value::as_str) else {
        return false;
    };
    if request_id.is_empty() {
        return false;
    }
    let Some(kind) = obj.get("kind").and_then(Value::as_str) else {
        return false;
    };
    match kind {
        "cancel" | "ready-ack" | "terminal-ack" => obj.len() == 3,
        "hook-result" => {
            (obj.len() == 4 || (obj.len() == 5 && obj.contains_key("payload")))
                && is_non_negative_safe_int(obj.get("callId"))
        }
        "start" => {
            obj.len() == 6
                && obj.get("model").and_then(Value::as_object).is_some_and(|m| {
                    m.get("id").is_some_and(Value::is_string)
                        && m.get("provider").is_some_and(Value::is_string)
                        && m.get("api").is_some_and(Value::is_string)
                })
                && obj
                    .get("context")
                    .and_then(Value::as_object)
                    .is_some_and(|c| c.get("messages").is_some_and(Value::is_array))
                && obj.get("options").is_some_and(Value::is_object)
        }
        _ => false,
    }
}

/// 1:1 port of TS `isSubagentInferenceWorkerMessage`.
pub fn is_subagent_inference_worker_message(value: &Value) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    if obj.get("version").and_then(Value::as_u64) != Some(u64::from(SUBAGENT_INFERENCE_PROTOCOL_VERSION)) {
        return false;
    }
    let Some(request_id) = obj.get("requestId").and_then(Value::as_str) else {
        return false;
    };
    if request_id.is_empty() {
        return false;
    }
    let Some(kind) = obj.get("kind").and_then(Value::as_str) else {
        return false;
    };
    match kind {
        "ready" => {
            has_exact_keys(obj, &["kind", "version", "requestId", "launchToken"])
                && obj.get("launchToken").and_then(Value::as_str).is_some_and(|tok| {
                    !tok.is_empty()
                        && tok.len() <= 128
                        && tok.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                })
        }
        "failure" => {
            has_exact_keys(obj, &["kind", "version", "requestId", "message"])
                && obj.get("message").is_some_and(Value::is_string)
        }
        "hook" => {
            obj.len() == 6
                && is_non_negative_safe_int(obj.get("callId"))
                && matches!(obj.get("hook").and_then(Value::as_str), Some("payload" | "response"))
                && obj.contains_key("payload")
        }
        "event" => {
            let auth_fail = obj.get("authenticationFailure").and_then(Value::as_bool) == Some(true);
            let prov_cat = obj
                .get("providerFailureCategory")
                .and_then(Value::as_str)
                .is_some_and(|c| PROVIDER_FAILURE_CATEGORIES.contains(&c));
            let expected_keys = 5 + usize::from(auth_fail) + usize::from(prov_cat);
            let Some(ev) = obj.get("event") else {
                return false;
            };
            let is_error_ev = ev.get("type").and_then(Value::as_str) == Some("error");
            obj.len() == expected_keys
                && is_non_negative_safe_int(obj.get("sequence"))
                && (!obj.contains_key("authenticationFailure") || (auth_fail && is_error_ev))
                && (!obj.contains_key("providerFailureCategory") || (prov_cat && is_error_ev))
                && is_wire_assistant_event(ev)
        }
        _ => false,
    }
}

/// 1:1 port of TS `prepareSubagentInferenceContext`.
pub fn prepare_subagent_inference_context(context: &Value) -> Value {
    let mut out = Map::new();
    if let Some(obj) = context.as_object() {
        if let Some(sp) = obj.get("systemPrompt")
            && !sp.is_null()
        {
            out.insert("systemPrompt".to_owned(), sp.clone());
        }
        out.insert("messages".to_owned(), obj.get("messages").cloned().unwrap_or_else(|| Value::Array(Vec::new())));
        if let Some(tools) = obj.get("tools").and_then(Value::as_array) {
            let projected_tools: Vec<Value> = tools
                .iter()
                .map(|tool| {
                    let mut t = Map::new();
                    if let Some(v) = tool.get("name") {
                        t.insert("name".to_owned(), v.clone());
                    }
                    if let Some(v) = tool.get("description") {
                        t.insert("description".to_owned(), v.clone());
                    }
                    if let Some(v) = tool.get("parameters") {
                        t.insert("parameters".to_owned(), v.clone());
                    }
                    Value::Object(t)
                })
                .collect();
            out.insert("tools".to_owned(), Value::Array(projected_tools));
        }
    } else {
        out.insert("messages".to_owned(), Value::Array(Vec::new()));
    }
    Value::Object(out)
}

const DOCUMENTED_PROVIDER_OPTION_KEYS: &[&str] = &[
    "temperature",
    "maxTokens",
    "apiKey",
    "transport",
    "cacheRetention",
    "sessionId",
    "headers",
    "timeoutMs",
    "websocketConnectTimeoutMs",
    "maxRetries",
    "maxRetryDelayMs",
    "metadata",
    "env",
    "reasoning",
    "thinkingBudgets",
];

/// 1:1 port of TS `prepareSubagentInferenceOptions`.
pub fn prepare_subagent_inference_options(options: &Value) -> Value {
    let mut projected = Map::new();
    if let Some(obj) = options.as_object() {
        for key in DOCUMENTED_PROVIDER_OPTION_KEYS {
            if let Some(value) = obj.get(*key)
                && !value.is_null()
            {
                projected.insert((*key).to_owned(), value.clone());
            }
        }
    }
    Value::Object(projected)
}

/// Checks if a dynamic/recursive provider metadata tree contains a cycle or non-serializable node.
#[derive(Debug, Clone)]
pub enum DynamicWireValue {
    Json(Value),
    Object(Vec<(String, Arc<Mutex<DynamicWireValue>>)>),
}

impl DynamicWireValue {
    pub fn to_json_checked(&self, ancestors: &mut HashSet<usize>) -> Result<Value, String> {
        match self {
            Self::Json(v) => Ok(v.clone()),
            Self::Object(entries) => {
                let mut map = Map::new();
                for (k, cell) in entries {
                    let ptr = Arc::as_ptr(cell) as usize;
                    if !ancestors.insert(ptr) {
                        return Err("The isolated provider request could not be serialized.".to_owned());
                    }
                    let child = cell
                        .lock()
                        .map_err(|_| "The isolated provider request could not be serialized.".to_owned())?
                        .clone();
                    let val = child.to_json_checked(ancestors)?;
                    ancestors.remove(&ptr);
                    map.insert(k.clone(), val);
                }
                Ok(Value::Object(map))
            }
        }
    }
}

fn check_wire_depth(value: &Value, depth: usize) -> Result<(), String> {
    if depth > 64 {
        return Err("The isolated provider request could not be serialized.".to_owned());
    }
    match value {
        Value::Array(items) => {
            for item in items {
                check_wire_depth(item, depth + 1)?;
            }
        }
        Value::Object(map) => {
            for item in map.values() {
                check_wire_depth(item, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// 1:1 port of TS `toSubagentInferenceWireMessage`.
pub fn to_subagent_inference_wire_message(value: &Value) -> Result<Value, String> {
    check_wire_depth(value, 0)?;
    let projected = if value.get("kind").and_then(Value::as_str) == Some("start") {
        let mut obj = value.as_object().cloned().unwrap_or_default();
        let ctx = obj.get("context").cloned().unwrap_or_else(|| json!({ "messages": [] }));
        let opts = obj.get("options").cloned().unwrap_or_else(|| json!({}));
        obj.insert("context".to_owned(), prepare_subagent_inference_context(&ctx));
        obj.insert("options".to_owned(), prepare_subagent_inference_options(&opts));
        Value::Object(obj)
    } else {
        value.clone()
    };
    let encoded = serde_json::to_string(&projected)
        .map_err(|_| "The isolated provider request could not be serialized.".to_owned())?;
    let decoded: Value = serde_json::from_str(&encoded)
        .map_err(|_| "The isolated provider request could not be serialized.".to_owned())?;
    if !is_subagent_inference_parent_message(&decoded) {
        return Err("The isolated provider request did not match its wire contract.".to_owned());
    }
    Ok(decoded)
}

/// 1:1 port of TS `compactAssistantMessageEvent`.
pub fn compact_assistant_message_event(event: &Value) -> Value {
    let Some(obj) = event.as_object() else {
        return event.clone();
    };
    let kind = obj.get("type").and_then(Value::as_str).unwrap_or("");
    if matches!(kind, "text_delta" | "text_end" | "thinking_delta" | "thinking_end" | "toolcall_delta" | "toolcall_end")
    {
        let mut compact = obj.clone();
        compact.remove("partial");
        return Value::Object(compact);
    }
    event.clone()
}

/// 1:1 port of TS `expandAssistantMessageEvent`.
pub fn expand_assistant_message_event(wire: &Value, current: Option<Value>) -> Result<(Value, Option<Value>), String> {
    let obj = wire.as_object().ok_or_else(|| "Provider wire event must be an object.".to_owned())?;
    let kind = obj.get("type").and_then(Value::as_str).unwrap_or("");
    if kind == "start" {
        let partial = obj.get("partial").cloned();
        return Ok((wire.clone(), partial));
    }
    if kind == "done" || kind == "error" {
        return Ok((wire.clone(), current));
    }
    let supplied = obj.get("partial").cloned();
    let mut partial =
        supplied.or(current).ok_or_else(|| "Provider delta arrived before its start event.".to_owned())?;
    let content_index = obj
        .get("contentIndex")
        .and_then(Value::as_u64)
        .ok_or_else(|| "Provider delta missing contentIndex.".to_owned())? as usize;
    if let Some(content_arr) = partial.get_mut("content").and_then(Value::as_array_mut) {
        match kind {
            "text_delta" => {
                if let Some(block) = content_arr.get_mut(content_index).and_then(Value::as_object_mut)
                    && block.get("type").and_then(Value::as_str) == Some("text")
                {
                    let existing = block.get("text").and_then(Value::as_str).unwrap_or("").to_owned();
                    let delta = obj.get("delta").and_then(Value::as_str).unwrap_or("");
                    block.insert("text".to_owned(), Value::String(format!("{existing}{delta}")));
                }
            }
            "text_end" => {
                if let Some(block) = content_arr.get_mut(content_index).and_then(Value::as_object_mut)
                    && block.get("type").and_then(Value::as_str) == Some("text")
                {
                    let content = obj.get("content").and_then(Value::as_str).unwrap_or("");
                    block.insert("text".to_owned(), Value::String(content.to_owned()));
                }
            }
            "thinking_delta" => {
                if let Some(block) = content_arr.get_mut(content_index).and_then(Value::as_object_mut)
                    && block.get("type").and_then(Value::as_str) == Some("thinking")
                {
                    let existing = block.get("thinking").and_then(Value::as_str).unwrap_or("").to_owned();
                    let delta = obj.get("delta").and_then(Value::as_str).unwrap_or("");
                    block.insert("thinking".to_owned(), Value::String(format!("{existing}{delta}")));
                }
            }
            "thinking_end" => {
                if let Some(block) = content_arr.get_mut(content_index).and_then(Value::as_object_mut)
                    && block.get("type").and_then(Value::as_str) == Some("thinking")
                {
                    let content = obj.get("content").and_then(Value::as_str).unwrap_or("");
                    block.insert("thinking".to_owned(), Value::String(content.to_owned()));
                }
            }
            "toolcall_end" => {
                if let Some(tc) = obj.get("toolCall") {
                    if content_index < content_arr.len() {
                        content_arr[content_index] = tc.clone();
                    } else if content_index == content_arr.len() {
                        content_arr.push(tc.clone());
                    }
                }
            }
            _ => {}
        }
    }
    let mut expanded_event = obj.clone();
    expanded_event.insert("partial".to_owned(), partial.clone());
    Ok((Value::Object(expanded_event), Some(partial)))
}

/// 1:1 port of TS `ambientProviderEnv`.
pub fn ambient_provider_env(provider_id: &str, source: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut names: Vec<&str> = match provider_id {
        "amazon-bedrock" => vec![
            "HOME",
            "AWS_ACCESS_KEY_ID",
            "AWS_BEARER_TOKEN_BEDROCK",
            "AWS_BEDROCK_FORCE_CACHE",
            "AWS_BEDROCK_FORCE_HTTP1",
            "AWS_BEDROCK_SKIP_AUTH",
            "AWS_SECRET_ACCESS_KEY",
            "AWS_SESSION_TOKEN",
            "AWS_PROFILE",
            "AWS_REGION",
            "AWS_DEFAULT_REGION",
            "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
            "AWS_CONTAINER_CREDENTIALS_FULL_URI",
            "AWS_CONTAINER_AUTHORIZATION_TOKEN",
            "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE",
            "AWS_WEB_IDENTITY_TOKEN_FILE",
            "AWS_ROLE_ARN",
            "AWS_ROLE_SESSION_NAME",
            "AWS_CONFIG_FILE",
            "AWS_SHARED_CREDENTIALS_FILE",
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "NO_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
            "no_proxy",
        ],
        "azure" => vec![
            "AZURE_OPENAI_BASE_URL",
            "AZURE_OPENAI_RESOURCE_NAME",
            "AZURE_OPENAI_API_VERSION",
            "AZURE_OPENAI_DEPLOYMENT_NAME_MAP",
        ],
        "google-vertex" => vec![
            "HOME",
            "GOOGLE_APPLICATION_CREDENTIALS",
            "GOOGLE_CLOUD_PROJECT",
            "GCLOUD_PROJECT",
            "GOOGLE_CLOUD_LOCATION",
        ],
        "cloudflare-workers-ai" | "cloudflare-ai-gateway" => {
            vec!["CLOUDFLARE_ACCOUNT_ID", "CLOUDFLARE_GATEWAY_ID"]
        }
        _ => Vec::new(),
    };
    names.push("PI_CACHE_RETENTION");
    let mut out = BTreeMap::new();
    for name in names {
        if let Some(val) = source.get(name)
            && !val.is_empty()
        {
            out.insert(name.to_owned(), val.clone());
        }
    }
    out
}

/// Worker subprocess lockdown invariant: the isolated worker process never permits spawning
/// child processes or ambient shell execution regardless of dynamic resolution path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerSubprocessLockdownPolicy {
    pub blocked_entry_points: Vec<&'static str>,
}

impl Default for WorkerSubprocessLockdownPolicy {
    fn default() -> Self {
        Self {
            blocked_entry_points: vec!["spawn", "spawnSync", "exec", "execSync", "execFile", "execFileSync", "fork"],
        }
    }
}

impl WorkerSubprocessLockdownPolicy {
    pub fn check_spawn_allowed(&self, entry_point: &str) -> Result<(), String> {
        if self.blocked_entry_points.contains(&entry_point) {
            return Err(format!("Worker subprocess lockdown blocks '{entry_point}' across all import bindings."));
        }
        Ok(())
    }
}

/// Listener disposal callback.
pub type ListenerDispose = Box<dyn FnOnce() + Send>;

/// 1:1 port of TS `KillableInferenceProcess`.
pub trait KillableInferenceProcess: Send + Sync {
    fn is_launch_verified(&self) -> bool;
    fn verify_ready_identity(&self, launch_token: &str) -> bool;
    fn post_message(&self, message: Value) -> Result<(), String>;
    fn terminate(&self) -> Result<bool, String>;
    fn kill_hard(&self) -> BoxFuture<'_, Result<(), String>>;
    fn has_exited(&self) -> BoxFuture<'_, Result<bool, String>>;
    fn on_message(&self, listener: Arc<dyn Fn(Value) + Send + Sync>) -> ListenerDispose;
    fn on_exit(&self, listener: Arc<dyn Fn(Option<i32>) + Send + Sync>) -> ListenerDispose;
    fn on_error(&self, listener: Arc<dyn Fn(String) + Send + Sync>) -> ListenerDispose;
    fn startup_diagnostic(&self) -> Option<String> {
        None
    }
}

#[derive(Debug, Clone, Copy)]
pub struct InferenceProcessTiming {
    pub term_grace_ms: u64,
    pub kill_grace_ms: u64,
    pub stop_recovery_first_interval_ms: u64,
    pub stop_recovery_max_interval_ms: u64,
    pub stop_recovery_attempts: usize,
}

impl Default for InferenceProcessTiming {
    fn default() -> Self {
        Self {
            term_grace_ms: 250,
            kill_grace_ms: 750,
            stop_recovery_first_interval_ms: 1_000,
            stop_recovery_max_interval_ms: 10_000,
            stop_recovery_attempts: 10,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InferenceTerminalMetadata {
    pub authentication_failure: bool,
    pub provider_failure_category: Option<String>,
}

pub type OnPayloadHook = Arc<dyn Fn(Value, Value) -> BoxFuture<'static, Result<Option<Value>, String>> + Send + Sync>;
pub type OnResponseHook = Arc<dyn Fn(Value, Value) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;
pub type OnTerminalHook = Arc<dyn Fn(&InferenceAssistantMessage, &InferenceTerminalMetadata) + Send + Sync>;

#[derive(Clone)]
pub struct InferenceStreamHooks {
    pub model: Value,
    pub on_payload: Option<OnPayloadHook>,
    pub on_response: Option<OnResponseHook>,
    pub on_terminal: Option<OnTerminalHook>,
}

pub struct InferenceEventStream {
    rx: mpsc::UnboundedReceiver<InferenceStreamEvent>,
    result_rx: Option<oneshot::Receiver<InferenceAssistantMessage>>,
}

impl InferenceEventStream {
    pub fn channel() -> (InferenceEventStreamSender, Self) {
        let (tx, rx) = mpsc::unbounded_channel();
        let (result_tx, result_rx) = oneshot::channel();
        (
            InferenceEventStreamSender { tx, result_tx: Arc::new(Mutex::new(Some(result_tx))) },
            Self { rx, result_rx: Some(result_rx) },
        )
    }

    pub async fn next(&mut self) -> Option<InferenceStreamEvent> {
        self.rx.recv().await
    }

    pub async fn collect_all(mut self) -> Vec<InferenceStreamEvent> {
        let mut events = Vec::new();
        while let Some(ev) = self.rx.recv().await {
            let terminal = ev.is_terminal();
            events.push(ev);
            if terminal {
                break;
            }
        }
        events
    }

    pub async fn result(mut self) -> InferenceAssistantMessage {
        if let Some(rx) = self.result_rx.take()
            && let Ok(msg) = rx.await
        {
            return msg;
        }
        let mut last_msg = None;
        while let Some(ev) = self.rx.recv().await {
            match ev {
                InferenceStreamEvent::Done { message, .. } => {
                    last_msg = Some(message);
                    break;
                }
                InferenceStreamEvent::Error { error, .. } => {
                    last_msg = Some(error);
                    break;
                }
                _ => {}
            }
        }
        last_msg.unwrap_or_else(|| {
            InferenceAssistantMessage::error_for_model(&json!({}), "error", "Stream closed without terminal event.")
        })
    }
}

#[derive(Clone)]
pub struct InferenceEventStreamSender {
    tx: mpsc::UnboundedSender<InferenceStreamEvent>,
    result_tx: Arc<Mutex<Option<oneshot::Sender<InferenceAssistantMessage>>>>,
}

impl InferenceEventStreamSender {
    pub fn push(&self, event: InferenceStreamEvent) {
        let terminal_msg = match &event {
            InferenceStreamEvent::Done { message, .. } => Some(message.clone()),
            InferenceStreamEvent::Error { error, .. } => Some(error.clone()),
            _ => None,
        };
        drop(self.tx.send(event));
        if let Some(msg) = terminal_msg
            && let Some(tx) = self.result_tx.lock().unwrap_or_else(PoisonError::into_inner).take()
        {
            drop(tx.send(msg));
        }
    }
}

pub type LaunchKillableProcessFn = Arc<
    dyn Fn(Value, CancellationToken) -> BoxFuture<'static, Result<Arc<dyn KillableInferenceProcess>, String>>
        + Send
        + Sync,
>;
pub type OnCleanupFailureFn = Arc<dyn Fn(String) + Send + Sync>;

struct ActiveStreamRun {
    cancel: CancellationToken,
    done_notify: Arc<Notify>,
    done: Arc<AtomicBool>,
}

/// Full 1:1 streaming port of TS `SubagentInferenceProcessOwner`
/// (`main/services/subagents/subagent-inference-process-core.ts`).
pub struct InferenceProcessStreamOwner {
    launch: LaunchKillableProcessFn,
    timing: InferenceProcessTiming,
    on_cleanup_failure: OnCleanupFailureFn,
    cleanup_healthy: Arc<AtomicBool>,
    active: Arc<Mutex<Vec<(u64, ActiveStreamRun)>>>,
    next_id: AtomicUsize,
}

impl InferenceProcessStreamOwner {
    pub fn new(
        launch: LaunchKillableProcessFn,
        timing: InferenceProcessTiming,
        on_cleanup_failure: Option<OnCleanupFailureFn>,
    ) -> Self {
        Self {
            launch,
            timing,
            on_cleanup_failure: on_cleanup_failure.unwrap_or_else(|| Arc::new(|_| {})),
            cleanup_healthy: Arc::new(AtomicBool::new(true)),
            active: Arc::new(Mutex::new(Vec::new())),
            next_id: AtomicUsize::new(1),
        }
    }

    pub fn stream(
        &self,
        request: Value,
        hooks: InferenceStreamHooks,
        signal: Option<CancellationToken>,
    ) -> InferenceEventStream {
        let (output, stream) = InferenceEventStream::channel();
        let cancellation = CancellationToken::new();
        let done_notify = Arc::new(Notify::new());
        let done = Arc::new(AtomicBool::new(false));
        if let Some(parent_sig) = signal {
            let child_cancel = cancellation.clone();
            if parent_sig.is_cancelled() {
                child_cancel.cancel();
            } else {
                let done_notify = Arc::clone(&done_notify);
                let done = Arc::clone(&done);
                tokio::spawn(async move {
                    // Also stop watching when the stream finishes normally: a parent token can
                    // outlive one stream (and is often never cancelled), so an unguarded
                    // `parent_sig.cancelled().await` would park this task forever.
                    let finished = async move {
                        loop {
                            if done.load(Ordering::Acquire) {
                                break;
                            }
                            let notified = done_notify.notified();
                            if done.load(Ordering::Acquire) {
                                break;
                            }
                            notified.await;
                        }
                    };
                    tokio::select! {
                        () = parent_sig.cancelled() => child_cancel.cancel(),
                        () = finished => {}
                    }
                });
            }
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) as u64;
        self.active.lock().unwrap_or_else(PoisonError::into_inner).push((
            id,
            ActiveStreamRun {
                cancel: cancellation.clone(),
                done_notify: Arc::clone(&done_notify),
                done: Arc::clone(&done),
            },
        ));

        let launch = Arc::clone(&self.launch);
        let timing = self.timing;
        let on_cleanup_failure = Arc::clone(&self.on_cleanup_failure);
        let cleanup_healthy = Arc::clone(&self.cleanup_healthy);
        let active = Arc::clone(&self.active);

        tokio::spawn(async move {
            run_owned_inference_stream(
                launch,
                timing,
                on_cleanup_failure,
                cleanup_healthy,
                request,
                output,
                hooks,
                cancellation,
            )
            .await;
            done.store(true, Ordering::Release);
            done_notify.notify_waiters();
            active.lock().unwrap_or_else(PoisonError::into_inner).retain(|(entry_id, _)| *entry_id != id);
        });

        stream
    }

    pub async fn shutdown(&self) -> bool {
        let snapshot: Vec<(CancellationToken, Arc<Notify>, Arc<AtomicBool>)> = {
            let guard = self.active.lock().unwrap_or_else(PoisonError::into_inner);
            guard.iter().map(|(_, r)| (r.cancel.clone(), Arc::clone(&r.done_notify), Arc::clone(&r.done))).collect()
        };
        for (cancel, _, _) in &snapshot {
            cancel.cancel();
        }
        let wait_ms = self.timing.term_grace_ms + self.timing.kill_grace_ms * 2 + 250;
        drop(
            tokio::time::timeout(Duration::from_millis(wait_ms), async {
                for (_, notify, done) in &snapshot {
                    while !done.load(Ordering::Acquire) {
                        let notified = notify.notified();
                        if done.load(Ordering::Acquire) {
                            break;
                        }
                        notified.await;
                    }
                }
            })
            .await,
        );
        self.active.lock().unwrap_or_else(PoisonError::into_inner).is_empty()
            && self.cleanup_healthy.load(Ordering::Acquire)
    }
}

struct StreamRunSharedState {
    terminal: bool,
    terminal_event: Option<InferenceStreamEvent>,
    terminal_auth_failure: bool,
    terminal_provider_failure_category: Option<String>,
    expected_sequence: u64,
    partial_message: Option<Value>,
    wire_bytes: usize,
    worker_message_observed: bool,
    exit_code: Option<i32>,
    exited: bool,
    stopping_started: bool,
}

#[allow(clippy::too_many_arguments)]
async fn run_owned_inference_stream(
    launch: LaunchKillableProcessFn,
    timing: InferenceProcessTiming,
    on_cleanup_failure: OnCleanupFailureFn,
    cleanup_healthy: Arc<AtomicBool>,
    request: Value,
    output: InferenceEventStreamSender,
    hooks: InferenceStreamHooks,
    cancellation: CancellationToken,
) {
    let started_at = tokio::time::Instant::now();
    let request_id = request.get("requestId").and_then(Value::as_str).unwrap_or("").to_owned();
    let request_model = request.get("model").cloned().unwrap_or_else(|| hooks.model.clone());
    // The default limit is a positive constant, so the budget's zero check cannot fail here.
    let outbound_budget = Arc::new(SubagentInferenceOutboundBudget {
        limit_bytes: MAX_SUBAGENT_INFERENCE_MESSAGE_BYTES,
        used_bytes: AtomicUsize::new(0),
    });
    let state = Arc::new(Mutex::new(StreamRunSharedState {
        terminal: false,
        terminal_event: None,
        terminal_auth_failure: false,
        terminal_provider_failure_category: None,
        expected_sequence: 0,
        partial_message: None,
        wire_bytes: 0,
        worker_message_observed: false,
        exit_code: None,
        exited: false,
        stopping_started: false,
    }));
    let exit_notify = Arc::new(Notify::new());
    let stop_done_notify = Arc::new(Notify::new());
    let stop_done = Arc::new(AtomicBool::new(false));
    let mut disposers: Vec<ListenerDispose> = Vec::new();
    let mut owned_process: Option<Arc<dyn KillableInferenceProcess>> = None;

    let set_failure = |st: &mut StreamRunSharedState,
                       message: &str,
                       reason: &str,
                       private_failure: Option<PrivateRuntimeFailureKind>,
                       diagnostic: Option<SubagentProcessDiagnostic>| {
        st.terminal = true;
        let mut err = InferenceAssistantMessage::error_for_model(&request_model, reason, message);
        if let Some(pf) = private_failure {
            err = err.with_private_failure(pf, diagnostic);
        }
        st.terminal_event = Some(InferenceStreamEvent::Error { reason: reason.to_owned(), error: err });
    };

    let fail_if_not_terminal = |st: &mut StreamRunSharedState,
                                message: &str,
                                private_failure: Option<PrivateRuntimeFailureKind>,
                                diagnostic: Option<SubagentProcessDiagnostic>| {
        if st.terminal {
            return;
        }
        let aborted = cancellation.is_cancelled();
        set_failure(
            st,
            message,
            if aborted { "aborted" } else { "error" },
            if aborted { None } else { private_failure },
            if aborted { None } else { diagnostic },
        );
    };

    let post_to_worker = |proc_ref: &Arc<dyn KillableInferenceProcess>, msg: Value| -> Result<(), String> {
        let wire = to_subagent_inference_wire_message(&msg)?;
        outbound_budget.consume_value(&wire)?;
        proc_ref.post_message(wire)
    };

    let spawn_stop_owned_process = {
        let state = Arc::clone(&state);
        let exit_notify = Arc::clone(&exit_notify);
        let stop_done_notify = Arc::clone(&stop_done_notify);
        let stop_done = Arc::clone(&stop_done);
        let on_cleanup_failure = Arc::clone(&on_cleanup_failure);
        let cleanup_healthy = Arc::clone(&cleanup_healthy);
        let outbound_budget = Arc::clone(&outbound_budget);
        let request_id = request_id.clone();
        move |proc_ref: Arc<dyn KillableInferenceProcess>| {
            {
                let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
                if guard.stopping_started {
                    return;
                }
                guard.stopping_started = true;
            }
            let state = Arc::clone(&state);
            let exit_notify = Arc::clone(&exit_notify);
            let stop_done_notify = Arc::clone(&stop_done_notify);
            let stop_done = Arc::clone(&stop_done);
            let on_cleanup_failure = Arc::clone(&on_cleanup_failure);
            let cleanup_healthy = Arc::clone(&cleanup_healthy);
            let outbound_budget = Arc::clone(&outbound_budget);
            let request_id = request_id.clone();
            tokio::spawn(async move {
                let wait_exit_or = |ms: u64| {
                    let state = Arc::clone(&state);
                    let exit_notify = Arc::clone(&exit_notify);
                    async move {
                        if state.lock().unwrap_or_else(PoisonError::into_inner).exited {
                            return;
                        }
                        drop(
                            tokio::time::timeout(Duration::from_millis(ms), async {
                                loop {
                                    let notified = exit_notify.notified();
                                    if state.lock().unwrap_or_else(PoisonError::into_inner).exited {
                                        break;
                                    }
                                    notified.await;
                                }
                            })
                            .await,
                        );
                    }
                };

                let mut failed_err: Option<String> = None;
                if !state.lock().unwrap_or_else(PoisonError::into_inner).exited {
                    let cancel_msg = json!({
                        "kind": "cancel",
                        "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
                        "requestId": request_id,
                    });
                    if let Ok(wire) = to_subagent_inference_wire_message(&cancel_msg)
                        && outbound_budget.consume_value(&wire).is_ok()
                    {
                        drop(proc_ref.post_message(wire));
                    }
                    wait_exit_or(timing.term_grace_ms).await;
                    if !state.lock().unwrap_or_else(PoisonError::into_inner).exited {
                        drop(proc_ref.terminate());
                    }
                    wait_exit_or(timing.kill_grace_ms).await;
                    if !state.lock().unwrap_or_else(PoisonError::into_inner).exited {
                        drop(proc_ref.kill_hard().await);
                    }
                    wait_exit_or(timing.kill_grace_ms).await;
                    if !state.lock().unwrap_or_else(PoisonError::into_inner).exited {
                        match proc_ref.has_exited().await {
                            Ok(true) => {
                                state.lock().unwrap_or_else(PoisonError::into_inner).exited = true;
                                exit_notify.notify_waiters();
                            }
                            Ok(false) => {
                                failed_err =
                                    Some("The isolated subagent inference process could not be stopped.".to_owned());
                            }
                            Err(err) => {
                                failed_err = Some(err);
                            }
                        }
                    }
                }

                if let Some(err_msg) = failed_err {
                    cleanup_healthy.store(false, Ordering::Release);
                    let cb = Arc::clone(&on_cleanup_failure);
                    drop(std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                        cb(err_msg);
                    })));
                    // Spawn bounded recovery retries so a transient identity read failure still settles.
                    let state_rec = Arc::clone(&state);
                    let exit_notify_rec = Arc::clone(&exit_notify);
                    let proc_rec = Arc::clone(&proc_ref);
                    tokio::spawn(async move {
                        let mut interval = timing.stop_recovery_first_interval_ms;
                        for _ in 0..timing.stop_recovery_attempts {
                            if state_rec.lock().unwrap_or_else(PoisonError::into_inner).exited {
                                return;
                            }
                            drop(
                                tokio::time::timeout(Duration::from_millis(interval), async {
                                    loop {
                                        let notified = exit_notify_rec.notified();
                                        if state_rec.lock().unwrap_or_else(PoisonError::into_inner).exited {
                                            break;
                                        }
                                        notified.await;
                                    }
                                })
                                .await,
                            );
                            if state_rec.lock().unwrap_or_else(PoisonError::into_inner).exited {
                                return;
                            }
                            interval = (interval.saturating_mul(2)).min(timing.stop_recovery_max_interval_ms);
                            drop(proc_rec.kill_hard().await);
                            if let Ok(true) = proc_rec.has_exited().await {
                                state_rec.lock().unwrap_or_else(PoisonError::into_inner).exited = true;
                                exit_notify_rec.notify_waiters();
                                return;
                            }
                        }
                    });
                }

                stop_done.store(true, Ordering::Release);
                stop_done_notify.notify_waiters();
            });
        }
    };

    let run_result: Result<(), String> = async {
        if cancellation.is_cancelled() {
            return Err("Subagent inference cancelled.".to_owned());
        }
        let proc_ref = launch(request.clone(), cancellation.clone()).await?;
        owned_process = Some(Arc::clone(&proc_ref));
        if !proc_ref.is_launch_verified() {
            return Err("The isolated inference process launch identity could not be verified.".to_owned());
        }

        // Attach exit listener
        {
            let state = Arc::clone(&state);
            let exit_notify = Arc::clone(&exit_notify);
            disposers.push(proc_ref.on_exit(Arc::new(move |code| {
                let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
                guard.exit_code = code;
                if !guard.exited {
                    guard.exited = true;
                    drop(guard);
                    exit_notify.notify_waiters();
                }
            })));
        }

        // Attach error listener
        {
            let state = Arc::clone(&state);
            let cancellation = cancellation.clone();
            let request_model = request_model.clone();
            let proc_for_err = Arc::clone(&proc_ref);
            let spawn_stop = spawn_stop_owned_process.clone();
            disposers.push(proc_ref.on_error(Arc::new(move |err_msg| {
                {
                    let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
                    if !guard.terminal {
                        let aborted = cancellation.is_cancelled();
                        let stage = if guard.worker_message_observed { "runtime" } else { "bootstrap" };
                        let diag = SubagentProcessDiagnostic {
                            stage: stage.to_owned(),
                            code: "worker_fatal".to_owned(),
                            duration_ms: Some(started_at.elapsed().as_secs_f64() * 1000.0),
                            exit_code: None,
                            detail: proc_for_err.startup_diagnostic().or_else(|| Some(err_msg.clone())),
                        };
                        guard.terminal = true;
                        let reason = if aborted { "aborted" } else { "error" };
                        let mut err = InferenceAssistantMessage::error_for_model(&request_model, reason, &err_msg);
                        if !aborted {
                            err = err.with_private_failure(PrivateRuntimeFailureKind::Inference, Some(diag));
                        }
                        guard.terminal_event =
                            Some(InferenceStreamEvent::Error { reason: reason.to_owned(), error: err });
                    }
                }
                spawn_stop(Arc::clone(&proc_for_err));
            })));
        }

        // Attach message listener
        {
            let state = Arc::clone(&state);
            let cancellation = cancellation.clone();
            let request_id = request_id.clone();
            let request_model = request_model.clone();
            let proc_for_msg = Arc::clone(&proc_ref);
            let outbound_budget = Arc::clone(&outbound_budget);
            let output_for_msg = output.clone();
            let hooks_for_msg = hooks.clone();
            let spawn_stop = spawn_stop_owned_process.clone();

            disposers.push(proc_ref.on_message(Arc::new(move |raw| {
                let fail_msg = |st: &mut StreamRunSharedState,
                                msg: &str,
                                pf: PrivateRuntimeFailureKind,
                                code: &str,
                                stage: &str| {
                    if st.terminal {
                        return;
                    }
                    let aborted = cancellation.is_cancelled();
                    let reason = if aborted { "aborted" } else { "error" };
                    st.terminal = true;
                    let mut err = InferenceAssistantMessage::error_for_model(&request_model, reason, msg);
                    if !aborted {
                        err = err.with_private_failure(
                            pf,
                            Some(SubagentProcessDiagnostic {
                                stage: stage.to_owned(),
                                code: code.to_owned(),
                                duration_ms: Some(started_at.elapsed().as_secs_f64() * 1000.0),
                                exit_code: None,
                                detail: None,
                            }),
                        );
                    }
                    st.terminal_event = Some(InferenceStreamEvent::Error { reason: reason.to_owned(), error: err });
                };

                {
                    let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
                    if cancellation.is_cancelled() || guard.terminal {
                        return;
                    }
                    guard.worker_message_observed = true;
                    if !is_subagent_inference_worker_message(&raw)
                        || raw.get("requestId").and_then(Value::as_str) != Some(request_id.as_str())
                    {
                        fail_msg(
                            &mut guard,
                            "The isolated subagent inference process sent an invalid message.",
                            PrivateRuntimeFailureKind::Inference,
                            "invalid_message",
                            "protocol",
                        );
                        drop(guard);
                        spawn_stop(Arc::clone(&proc_for_msg));
                        return;
                    }
                    let raw_bytes = match serde_json::to_string(&raw) {
                        Ok(s) => s.len(),
                        Err(_) => {
                            fail_msg(
                                &mut guard,
                                "The isolated subagent inference process sent an invalid message.",
                                PrivateRuntimeFailureKind::Inference,
                                "invalid_message",
                                "protocol",
                            );
                            drop(guard);
                            spawn_stop(Arc::clone(&proc_for_msg));
                            return;
                        }
                    };
                    guard.wire_bytes = guard.wire_bytes.saturating_add(raw_bytes);
                    if guard.wire_bytes > MAX_SUBAGENT_INFERENCE_MESSAGE_BYTES {
                        fail_msg(
                            &mut guard,
                            "The isolated subagent inference stream exceeded its IPC budget.",
                            PrivateRuntimeFailureKind::Inference,
                            "ipc_budget_exceeded",
                            "protocol",
                        );
                        drop(guard);
                        spawn_stop(Arc::clone(&proc_for_msg));
                        return;
                    }
                }

                let kind = raw.get("kind").and_then(Value::as_str).unwrap_or("");
                match kind {
                    "ready" => {
                        let token = raw.get("launchToken").and_then(Value::as_str).unwrap_or("");
                        if !proc_for_msg.verify_ready_identity(token) {
                            let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
                            fail_msg(
                                &mut guard,
                                "The isolated subagent inference process sent an invalid readiness identity.",
                                PrivateRuntimeFailureKind::Inference,
                                "invalid_message",
                                "protocol",
                            );
                            drop(guard);
                            spawn_stop(Arc::clone(&proc_for_msg));
                            return;
                        }
                        let ack = json!({
                            "kind": "ready-ack",
                            "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
                            "requestId": request_id,
                        });
                        let ack_res = to_subagent_inference_wire_message(&ack)
                            .and_then(|w| outbound_budget.consume_value(&w).map(|_| w))
                            .and_then(|w| proc_for_msg.post_message(w));
                        if ack_res.is_err() {
                            let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
                            fail_msg(
                                &mut guard,
                                "The isolated inference readiness acknowledgement failed.",
                                PrivateRuntimeFailureKind::Inference,
                                "readiness_ack_failed",
                                "protocol",
                            );
                            drop(guard);
                            spawn_stop(Arc::clone(&proc_for_msg));
                        }
                    }
                    "failure" => {
                        let msg = raw
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("The isolated provider request failed.");
                        {
                            let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
                            guard.terminal_provider_failure_category = None;
                            fail_msg(&mut guard, msg, PrivateRuntimeFailureKind::Inference, "worker_fatal", "runtime");
                        }
                        let ack = json!({
                            "kind": "terminal-ack",
                            "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
                            "requestId": request_id,
                        });
                        let ack_res = to_subagent_inference_wire_message(&ack)
                            .and_then(|w| outbound_budget.consume_value(&w).map(|_| w))
                            .and_then(|w| proc_for_msg.post_message(w));
                        if ack_res.is_err() {
                            let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
                            guard.terminal = true;
                            let err = InferenceAssistantMessage::error_for_model(
                                &request_model,
                                "error",
                                "The isolated inference terminal acknowledgement failed.",
                            )
                            .with_private_failure(
                                PrivateRuntimeFailureKind::Inference,
                                Some(SubagentProcessDiagnostic {
                                    stage: "protocol".to_owned(),
                                    code: "terminal_ack_failed".to_owned(),
                                    duration_ms: Some(started_at.elapsed().as_secs_f64() * 1000.0),
                                    exit_code: None,
                                    detail: None,
                                }),
                            );
                            guard.terminal_event =
                                Some(InferenceStreamEvent::Error { reason: "error".to_owned(), error: err });
                        }
                        spawn_stop(Arc::clone(&proc_for_msg));
                    }
                    "hook" => {
                        let hook_name = raw.get("hook").and_then(Value::as_str).unwrap_or("").to_owned();
                        let call_id = raw.get("callId").and_then(Value::as_u64).unwrap_or(0);
                        let payload_val = raw.get("payload").cloned().unwrap_or(Value::Null);
                        let state = Arc::clone(&state);
                        let cancellation = cancellation.clone();
                        let request_id = request_id.clone();
                        let request_model = request_model.clone();
                        let proc_for_hook = Arc::clone(&proc_for_msg);
                        let outbound_budget = Arc::clone(&outbound_budget);
                        let hooks = hooks_for_msg.clone();
                        let spawn_stop = spawn_stop.clone();
                        tokio::spawn(async move {
                            let res: Result<Option<Value>, String> = if hook_name == "payload" {
                                if let Some(cb) = &hooks.on_payload {
                                    cb(payload_val, hooks.model.clone()).await
                                } else {
                                    Ok(None)
                                }
                            } else if let Some(cb) = &hooks.on_response {
                                cb(payload_val, hooks.model.clone()).await.map(|()| None)
                            } else {
                                Ok(None)
                            };
                            let send_res = match res {
                                Ok(maybe_payload) => {
                                    let mut reply = json!({
                                        "kind": "hook-result",
                                        "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
                                        "requestId": request_id,
                                        "callId": call_id,
                                    });
                                    if let Some(p) = maybe_payload
                                        && let Some(obj) = reply.as_object_mut()
                                    {
                                        obj.insert("payload".to_owned(), p);
                                    }
                                    to_subagent_inference_wire_message(&reply)
                                        .and_then(|w| outbound_budget.consume_value(&w).map(|_| w))
                                        .and_then(|w| proc_for_hook.post_message(w))
                                }
                                Err(err) => Err(err),
                            };
                            if send_res.is_err() {
                                let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
                                if !guard.terminal {
                                    let aborted = cancellation.is_cancelled();
                                    let reason = if aborted { "aborted" } else { "error" };
                                    guard.terminal = true;
                                    let mut err = InferenceAssistantMessage::error_for_model(
                                        &request_model,
                                        reason,
                                        "A main-owned provider hook failed.",
                                    );
                                    if !aborted {
                                        err = err.with_private_failure(
                                            PrivateRuntimeFailureKind::Policy,
                                            Some(SubagentProcessDiagnostic {
                                                stage: "provider_hook".to_owned(),
                                                code: "provider_hook_failed".to_owned(),
                                                duration_ms: Some(started_at.elapsed().as_secs_f64() * 1000.0),
                                                exit_code: None,
                                                detail: None,
                                            }),
                                        );
                                    }
                                    guard.terminal_event =
                                        Some(InferenceStreamEvent::Error { reason: reason.to_owned(), error: err });
                                }
                                drop(guard);
                                spawn_stop(proc_for_hook);
                            }
                        });
                    }
                    "event" => {
                        let seq = raw.get("sequence").and_then(Value::as_u64).unwrap_or(u64::MAX);
                        let wire_ev = raw.get("event").cloned().unwrap_or(Value::Null);
                        let auth_failure = raw.get("authenticationFailure").and_then(Value::as_bool) == Some(true);
                        let prov_cat = raw.get("providerFailureCategory").and_then(Value::as_str).map(str::to_owned);

                        let expanded_event_opt = {
                            let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
                            let expected = guard.expected_sequence;
                            guard.expected_sequence = expected.saturating_add(1);
                            if seq != expected {
                                fail_msg(
                                    &mut guard,
                                    "The isolated subagent inference stream was out of sequence.",
                                    PrivateRuntimeFailureKind::Inference,
                                    "invalid_message",
                                    "protocol",
                                );
                                drop(guard);
                                spawn_stop(Arc::clone(&proc_for_msg));
                                return;
                            }
                            let current = guard.partial_message.clone();
                            match expand_assistant_message_event(&wire_ev, current) {
                                Ok((expanded, next_partial)) => {
                                    guard.partial_message = next_partial;
                                    Some(expanded)
                                }
                                Err(_) => {
                                    fail_msg(
                                        &mut guard,
                                        "The isolated provider stream could not be reconstructed.",
                                        PrivateRuntimeFailureKind::Inference,
                                        "stream_reconstruction_failed",
                                        "protocol",
                                    );
                                    drop(guard);
                                    spawn_stop(Arc::clone(&proc_for_msg));
                                    return;
                                }
                            }
                        };

                        let Some(expanded_val) = expanded_event_opt else {
                            return;
                        };
                        let ev_type = expanded_val.get("type").and_then(Value::as_str).unwrap_or("");
                        if ev_type == "done" || ev_type == "error" {
                            let parsed_terminal = if ev_type == "done" {
                                let reason =
                                    expanded_val.get("reason").and_then(Value::as_str).unwrap_or("stop").to_owned();
                                let msg = InferenceAssistantMessage::from_wire_value(
                                    expanded_val.get("message").unwrap_or(&Value::Null),
                                    &request_model,
                                    &reason,
                                );
                                InferenceStreamEvent::Done { reason, message: msg }
                            } else {
                                let reason =
                                    expanded_val.get("reason").and_then(Value::as_str).unwrap_or("error").to_owned();
                                let err = InferenceAssistantMessage::from_wire_value(
                                    expanded_val.get("error").unwrap_or(&Value::Null),
                                    &request_model,
                                    &reason,
                                );
                                InferenceStreamEvent::Error { reason, error: err }
                            };
                            {
                                let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
                                guard.terminal = true;
                                guard.terminal_event = Some(parsed_terminal);
                                guard.terminal_auth_failure = auth_failure;
                                guard.terminal_provider_failure_category = prov_cat;
                            }
                            let ack = json!({
                                "kind": "terminal-ack",
                                "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
                                "requestId": request_id,
                            });
                            let ack_res = to_subagent_inference_wire_message(&ack)
                                .and_then(|w| outbound_budget.consume_value(&w).map(|_| w))
                                .and_then(|w| proc_for_msg.post_message(w));
                            if ack_res.is_err() {
                                let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
                                guard.terminal_auth_failure = false;
                                guard.terminal_provider_failure_category = None;
                                guard.terminal = true;
                                let err = InferenceAssistantMessage::error_for_model(
                                    &request_model,
                                    "error",
                                    "The isolated inference terminal acknowledgement failed.",
                                )
                                .with_private_failure(
                                    PrivateRuntimeFailureKind::Inference,
                                    Some(SubagentProcessDiagnostic {
                                        stage: "protocol".to_owned(),
                                        code: "terminal_ack_failed".to_owned(),
                                        duration_ms: Some(started_at.elapsed().as_secs_f64() * 1000.0),
                                        exit_code: None,
                                        detail: None,
                                    }),
                                );
                                guard.terminal_event =
                                    Some(InferenceStreamEvent::Error { reason: "error".to_owned(), error: err });
                            }
                            spawn_stop(Arc::clone(&proc_for_msg));
                        } else if let Ok(ev) = serde_json::from_value::<InferenceStreamEvent>(expanded_val) {
                            output_for_msg.push(ev);
                        }
                    }
                    _ => {}
                }
            })));
        }

        // Check if process already exited asynchronously before exit listener attached
        match proc_ref.has_exited().await {
            Ok(true) => {
                state.lock().unwrap_or_else(PoisonError::into_inner).exited = true;
                exit_notify.notify_waiters();
            }
            Ok(false) => {}
            Err(err) => return Err(err),
        }

        // Spawn abort watcher
        {
            let cancellation_watch = cancellation.clone();
            let state_watch = Arc::clone(&state);
            let request_model_watch = request_model.clone();
            let proc_watch = Arc::clone(&proc_ref);
            let spawn_stop = spawn_stop_owned_process.clone();
            tokio::spawn(async move {
                cancellation_watch.cancelled().await;
                {
                    let mut guard = state_watch.lock().unwrap_or_else(PoisonError::into_inner);
                    guard.terminal_auth_failure = false;
                    guard.terminal = true;
                    guard.terminal_event = Some(InferenceStreamEvent::Error {
                        reason: "aborted".to_owned(),
                        error: InferenceAssistantMessage::error_for_model(
                            &request_model_watch,
                            "aborted",
                            "Subagent inference cancelled.",
                        ),
                    });
                }
                spawn_stop(proc_watch);
            });
        }

        if cancellation.is_cancelled() {
            spawn_stop_owned_process(Arc::clone(&proc_ref));
            return Err("Subagent inference cancelled.".to_owned());
        }

        post_to_worker(&proc_ref, request.clone())?;

        // Wait until process exit is verified
        loop {
            let notified = exit_notify.notified();
            if state.lock().unwrap_or_else(PoisonError::into_inner).exited {
                break;
            }
            notified.await;
        }

        let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
        if !guard.terminal {
            let duration_ms = started_at.elapsed().as_secs_f64() * 1000.0;
            let retryable_startup_exit = !guard.worker_message_observed
                && guard.exit_code.is_some_and(|code| code != 0)
                && duration_ms >= 0.0
                && duration_ms <= MAX_SUBAGENT_STARTUP_FAILURE_DURATION_MS as f64
                && !cancellation.is_cancelled();
            let aborted = cancellation.is_cancelled();
            let reason = if aborted { "aborted" } else { "error" };
            let pf = if aborted {
                None
            } else if retryable_startup_exit {
                Some(PrivateRuntimeFailureKind::InferenceStartup)
            } else {
                Some(PrivateRuntimeFailureKind::Inference)
            };
            let diag = if aborted {
                None
            } else {
                Some(SubagentProcessDiagnostic {
                    stage: if guard.worker_message_observed { "runtime" } else { "bootstrap" }.to_owned(),
                    code: if retryable_startup_exit { "pre_ready_exit" } else { "worker_exit" }.to_owned(),
                    duration_ms: Some(duration_ms),
                    exit_code: guard.exit_code,
                    detail: proc_ref.startup_diagnostic(),
                })
            };
            set_failure(
                &mut guard,
                "The isolated subagent inference process exited before completion.",
                reason,
                pf,
                diag,
            );
        }
        Ok(())
    }
    .await;

    if let Err(err_msg) = run_result {
        let diag = SubagentProcessDiagnostic {
            stage: "launch".to_owned(),
            code: "launch_failed".to_owned(),
            duration_ms: Some(started_at.elapsed().as_secs_f64() * 1000.0),
            exit_code: None,
            detail: owned_process.as_ref().and_then(|p| p.startup_diagnostic()).or_else(|| Some(err_msg.clone())),
        };
        {
            let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
            fail_if_not_terminal(&mut guard, &err_msg, Some(PrivateRuntimeFailureKind::Inference), Some(diag));
        }
        if let Some(proc_ref) = &owned_process {
            spawn_stop_owned_process(Arc::clone(proc_ref));
            while !stop_done.load(Ordering::Acquire) {
                let notified = stop_done_notify.notified();
                if stop_done.load(Ordering::Acquire) {
                    break;
                }
                notified.await;
            }
        }
    }

    // Deliver terminal event & invoke on_terminal hook
    let (terminal_ev, auth_fail, prov_cat) = {
        let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
        (guard.terminal_event.take(), guard.terminal_auth_failure, guard.terminal_provider_failure_category.take())
    };
    if let Some(ev) = terminal_ev {
        let meta = InferenceTerminalMetadata { authentication_failure: auth_fail, provider_failure_category: prov_cat };
        if let Some(cb) = &hooks.on_terminal {
            let msg_ref = match &ev {
                InferenceStreamEvent::Done { message, .. } => Some(message),
                InferenceStreamEvent::Error { error, .. } => Some(error),
                _ => None,
            };
            if let Some(m) = msg_ref {
                drop(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cb(m, &meta))));
            }
        }
        output.push(ev);
    }

    // Dispose all listeners
    for dispose in disposers {
        drop(std::panic::catch_unwind(std::panic::AssertUnwindSafe(dispose)));
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StartupRetryPrivateFailureReport {
    pub failure: PrivateRuntimeFailureKind,
    pub attempts: usize,
    pub diagnostics: Vec<SubagentProcessDiagnostic>,
}

pub fn is_retryable_subagent_startup_failure(
    message: &InferenceAssistantMessage,
    observed_model_activity: bool,
) -> bool {
    !observed_model_activity
        && message.stop_reason == "error"
        && message.private_failure == Some(PrivateRuntimeFailureKind::InferenceStartup)
}

/// 1:1 port of TS `withZeroActivityStartupRetry` (`main/services/subagents/subagent-inference-process.ts`).
pub fn with_zero_activity_startup_retry<F, R>(
    model: Value,
    create_attempt: F,
    signal: Option<CancellationToken>,
    enabled: bool,
    retry_delays_ms: Vec<u64>,
    on_private_failure: Option<R>,
) -> InferenceEventStream
where
    F: Fn() -> Result<InferenceEventStream, String> + Send + 'static,
    R: Fn(StartupRetryPrivateFailureReport) + Send + 'static,
{
    let (output, stream) = InferenceEventStream::channel();
    tokio::spawn(async move {
        let mut diagnostics: Vec<SubagentProcessDiagnostic> = Vec::new();
        for attempt in 0usize.. {
            let attempts = attempt + 1;
            let mut observed_model_activity = false;
            let mut retry = false;
            let mut saw_terminal = false;
            let mut attempt_stream = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(&create_attempt)) {
                Ok(Ok(s)) => s,
                Ok(Err(err_msg)) => {
                    let aborted = signal.as_ref().is_some_and(CancellationToken::is_cancelled);
                    let reason = if aborted { "aborted" } else { "error" };
                    let mut error = InferenceAssistantMessage::error_for_model(
                        &model,
                        reason,
                        if aborted {
                            "The isolated provider request was cancelled."
                        } else {
                            "The isolated provider request failed."
                        },
                    );
                    if !aborted {
                        let diag = SubagentProcessDiagnostic {
                            stage: "runtime".to_owned(),
                            code: "unknown".to_owned(),
                            duration_ms: None,
                            exit_code: None,
                            detail: Some(err_msg),
                        };
                        diagnostics.push(diag.clone());
                        error = error.with_private_failure(PrivateRuntimeFailureKind::Inference, Some(diag));
                        if let Some(cb) = &on_private_failure {
                            cb(StartupRetryPrivateFailureReport {
                                failure: PrivateRuntimeFailureKind::Inference,
                                attempts: attempts.max(1),
                                diagnostics,
                            });
                        }
                    }
                    output.push(InferenceStreamEvent::Error { reason: reason.to_owned(), error });
                    return;
                }
                Err(_) => {
                    let aborted = signal.as_ref().is_some_and(CancellationToken::is_cancelled);
                    let reason = if aborted { "aborted" } else { "error" };
                    let mut error = InferenceAssistantMessage::error_for_model(
                        &model,
                        reason,
                        "The isolated provider request failed.",
                    );
                    if !aborted {
                        let diag = SubagentProcessDiagnostic {
                            stage: "runtime".to_owned(),
                            code: "unknown".to_owned(),
                            duration_ms: None,
                            exit_code: None,
                            detail: Some("attempt wrapper panicked".to_owned()),
                        };
                        diagnostics.push(diag.clone());
                        error = error.with_private_failure(PrivateRuntimeFailureKind::Inference, Some(diag));
                        if let Some(cb) = &on_private_failure {
                            cb(StartupRetryPrivateFailureReport {
                                failure: PrivateRuntimeFailureKind::Inference,
                                attempts: attempts.max(1),
                                diagnostics,
                            });
                        }
                    }
                    output.push(InferenceStreamEvent::Error { reason: reason.to_owned(), error });
                    return;
                }
            };

            while let Some(ev) = attempt_stream.next().await {
                if ev.is_terminal() {
                    saw_terminal = true;
                    if let InferenceStreamEvent::Error { ref error, .. } = ev {
                        if let Some(diag) = &error.private_diagnostic {
                            diagnostics.push(diag.clone());
                        }
                        retry = enabled
                            && attempt < retry_delays_ms.len()
                            && is_retryable_subagent_startup_failure(error, observed_model_activity);
                    }
                    if !retry {
                        if let InferenceStreamEvent::Error { ref error, .. } = ev
                            && let Some(pf) = error.private_failure
                            && let Some(cb) = &on_private_failure
                        {
                            cb(StartupRetryPrivateFailureReport { failure: pf, attempts: attempt + 1, diagnostics });
                        }
                        output.push(ev);
                        return;
                    }
                    break;
                }
                observed_model_activity = true;
                output.push(ev);
            }

            if !retry {
                if !saw_terminal {
                    let aborted = signal.as_ref().is_some_and(CancellationToken::is_cancelled);
                    let reason = if aborted { "aborted" } else { "error" };
                    let error = InferenceAssistantMessage::error_for_model(
                        &model,
                        reason,
                        if aborted {
                            "The isolated provider request was cancelled."
                        } else {
                            "The isolated provider request failed."
                        },
                    );
                    output.push(InferenceStreamEvent::Error { reason: reason.to_owned(), error });
                }
                return;
            }

            let delay_ms = retry_delays_ms.get(attempt).copied().unwrap_or(0);
            if let Some(sig) = &signal {
                if sig.is_cancelled() {
                    let error = InferenceAssistantMessage::error_for_model(
                        &model,
                        "aborted",
                        "The isolated provider request was cancelled.",
                    );
                    output.push(InferenceStreamEvent::Error { reason: "aborted".to_owned(), error });
                    return;
                }
                if delay_ms > 0 {
                    tokio::select! {
                        () = sig.cancelled() => {
                            let error = InferenceAssistantMessage::error_for_model(
                                &model,
                                "aborted",
                                "The isolated provider request was cancelled.",
                            );
                            output.push(InferenceStreamEvent::Error { reason: "aborted".to_owned(), error });
                            return;
                        }
                        () = tokio::time::sleep(Duration::from_millis(delay_ms)) => {}
                    }
                }
            } else if delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            }
        }
    });
    stream
}
