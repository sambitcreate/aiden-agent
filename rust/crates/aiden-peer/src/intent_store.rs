//! Port of `main/services/peer-intent-store.ts` and `renderer/shared/chat-intent.ts`: durable,
//! identity-bound local intent store preventing duplicate sends and cross-pairing replay.

use std::sync::Arc;

use aiden_json::{Object, Value, json};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::types::host_identifier;

const MAX_RECORDS: usize = 128;
const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_INTENT_BYTES: usize = 512 * 1024;

/// Retry window before the host's 24-hour settlement retention expires (23 h).
pub const CHAT_INTENT_RETRY_WINDOW_MS: i64 = 23 * 60 * 60 * 1_000;

/// Returns true iff an intent created at `created_at` is still within the retry window.
pub fn chat_intent_retry_allowed(created_at: i64, now_ms: i64) -> bool {
    created_at > 0 && now_ms >= created_at && (now_ms - created_at) < CHAT_INTENT_RETRY_WINDOW_MS
}

/// One saved intent bound to a host's credential identity (`BoundIntent`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoundIntent {
    pub identity: String,
    pub intent: Value,
}

/// Validates a `SavedChatIntent` JSON value (`parseSavedChatIntent`).
pub fn parse_saved_chat_intent(value: &Value) -> Result<Value, String> {
    let invalid = || "Invalid saved request.".to_owned();
    let obj = value.as_object().ok_or_else(invalid)?;
    let host_id = obj.get("hostId").and_then(Value::as_str).ok_or_else(invalid)?;
    let chat_id = obj.get("chatId").and_then(Value::as_str).ok_or_else(invalid)?;
    host_identifier(host_id).map_err(|_| invalid())?;
    host_identifier(chat_id).map_err(|_| invalid())?;
    let key = obj.get("idempotencyKey").and_then(Value::as_str).ok_or_else(invalid)?;
    if !(8..=128).contains(&key.len()) || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
        return Err(invalid());
    }
    let created_at = obj.get("createdAt").and_then(Value::as_f64).ok_or_else(invalid)?;
    if !created_at.is_finite() || created_at.fract() != 0.0 || created_at <= 0.0 {
        return Err(invalid());
    }
    let request = obj.get("request").and_then(Value::as_object).ok_or_else(invalid)?;
    let kind = request.get("kind").and_then(Value::as_str).ok_or_else(invalid)?;
    if !matches!(kind, "send" | "cancel" | "respondApproval" | "answerQuestion" | "submitInput" | "fork") {
        return Err(invalid());
    }
    let input = request.get("input").and_then(Value::as_object).ok_or_else(invalid)?;
    if input.get("idempotencyKey").and_then(Value::as_str) != Some(key) {
        return Err(invalid());
    }
    if aiden_json::to_string(value).len() > MAX_INTENT_BYTES {
        return Err(invalid());
    }
    Ok(value.clone())
}

fn intent_key(intent: &Value) -> String {
    let host_id = intent.get("hostId").and_then(Value::as_str).unwrap_or_default();
    let chat_id = intent.get("chatId").and_then(Value::as_str).unwrap_or_default();
    let key = intent.get("idempotencyKey").and_then(Value::as_str).unwrap_or_default();
    aiden_json::to_string(&json!([host_id, chat_id, key]))
}

/// Computes the exact wire peer operation represented by a saved intent (`savedOperation`).
pub fn saved_operation(intent: &Value) -> Option<Value> {
    let chat_id = intent.get("chatId")?.as_str()?;
    let idempotency_key = intent.get("idempotencyKey")?.as_str()?;
    let request = intent.get("request")?.as_object()?;
    let kind = request.get("kind")?.as_str()?;
    let input = request.get("input")?.as_object()?;
    match kind {
        "send" => {
            let mut body = Object::new();
            if let Some(text) = input.get("text") {
                body.insert("text", text.clone());
            }
            if let Some(att) = input.get("attachmentIds").and_then(Value::as_array)
                && !att.is_empty()
            {
                body.insert("attachmentIds", Value::Array(att.clone()));
            }
            if let Some(skill) = input.get("skill")
                && !skill.is_null()
            {
                body.insert("skill", skill.clone());
            }
            if let Some(model) = input.get("model").and_then(Value::as_object) {
                if let Some(p) = model.get("providerId") {
                    body.insert("providerId", p.clone());
                }
                if let Some(m) = model.get("modelId") {
                    body.insert("modelId", m.clone());
                }
            }
            if let Some(tl) = input.get("thinkingLevel")
                && !tl.is_null()
            {
                body.insert("thinkingLevel", tl.clone());
            }
            Some(json!({
                "operation": "send",
                "resourceId": chat_id,
                "idempotencyKey": idempotency_key,
                "body": Value::Object(body),
            }))
        }
        "cancel" => Some(json!({
            "operation": "runCancel",
            "resourceId": input.get("runId").cloned().unwrap_or(Value::Null),
            "idempotencyKey": idempotency_key,
            "body": {},
        })),
        "respondApproval" => {
            let decision = input.get("decision").and_then(Value::as_str).unwrap_or_default();
            let mut body = Object::new();
            body.insert("decision", decision.into());
            if decision == "allow"
                && let Some(scope) = input.get("scope")
                && !scope.is_null()
            {
                body.insert("scope", scope.clone());
            }
            Some(json!({
                "operation": "runRespondApproval",
                "resourceId": input.get("runId").cloned().unwrap_or(Value::Null),
                "itemId": input.get("approvalId").cloned().unwrap_or(Value::Null),
                "idempotencyKey": idempotency_key,
                "body": Value::Object(body),
            }))
        }
        "answerQuestion" => {
            let resp = input.get("response").and_then(Value::as_object)?;
            let cancelled = resp.get("cancelled").and_then(Value::as_bool).unwrap_or(false);
            let answers = if cancelled {
                Value::Array(Vec::new())
            } else {
                resp.get("answers").cloned().unwrap_or_else(|| Value::Array(Vec::new()))
            };
            Some(json!({
                "operation": "runRespondQuestion",
                "resourceId": input.get("runId").cloned().unwrap_or(Value::Null),
                "itemId": input.get("promptId").cloned().unwrap_or(Value::Null),
                "idempotencyKey": idempotency_key,
                "body": { "cancelled": cancelled, "answers": answers },
            }))
        }
        "submitInput" => Some(json!({
            "operation": "runInputs",
            "resourceId": input.get("runId").cloned().unwrap_or(Value::Null),
            "idempotencyKey": idempotency_key,
            "body": {
                "mode": input.get("mode").cloned().unwrap_or(Value::Null),
                "text": input.get("text").cloned().unwrap_or(Value::Null),
            },
        })),
        "fork" => {
            let mut body = Object::new();
            if let Some(m) = input.get("messageId") {
                body.insert("messageId", m.clone());
            }
            if let Some(p) = input.get("position") {
                body.insert("position", p.clone());
            }
            if let Some(summary) = input.get("summary").and_then(Value::as_object) {
                let mut s_out = Object::new();
                if let Some(instr) = summary.get("instructions").and_then(Value::as_str)
                    && !instr.is_empty()
                {
                    s_out.insert("focus", instr.into());
                }
                body.insert("summary", Value::Object(s_out));
            }
            Some(json!({
                "operation": "forkChat",
                "resourceId": chat_id,
                "idempotencyKey": idempotency_key,
                "revision": input.get("revision").cloned().unwrap_or(Value::Null),
                "body": Value::Object(body),
            }))
        }
        _ => None,
    }
}

/// Deep JSON equality ignoring object key order (`isDeepStrictEqual`).
fn json_deep_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => x == y,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y.iter()).all(|(l, r)| json_deep_eq(l, r))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|rv| json_deep_eq(v, rv)))
        }
        _ => false,
    }
}

/// Storage backend for [`PeerIntentStore`].
#[async_trait]
pub trait PeerIntentStorage: Send + Sync {
    async fn load(&self) -> Result<Vec<BoundIntent>, String>;
    async fn save(&self, value: Vec<BoundIntent>) -> Result<(), String>;
}

/// Credential-identity lookup for a paired host.
#[async_trait]
pub trait PeerIdentityLookup: Send + Sync {
    async fn identity(&self, host_id: &str) -> Result<Option<String>, String>;
}

/// Serialized, identity-bound durable intent store (`PeerIntentStore`).
pub struct PeerIntentStore {
    storage: Arc<dyn PeerIntentStorage>,
    identity: Arc<dyn PeerIdentityLookup>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    serial: Mutex<()>,
}

impl PeerIntentStore {
    /// Creates a new intent store.
    pub fn new(storage: Arc<dyn PeerIntentStorage>, identity: Arc<dyn PeerIdentityLookup>) -> Self {
        Self::with_clock(storage, identity, Arc::new(crate::system_now_ms))
    }

    /// Creates an intent store with a custom clock (tests).
    pub fn with_clock(
        storage: Arc<dyn PeerIntentStorage>,
        identity: Arc<dyn PeerIdentityLookup>,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self { storage, identity, now, serial: Mutex::new(()) }
    }

    async fn load_checked(&self) -> Result<Vec<BoundIntent>, String> {
        let rows = self.storage.load().await?;
        let serialized_len = serde_json::to_string(&rows).map_or(MAX_BYTES + 1, |s| s.len());
        if rows.len() > MAX_RECORDS || serialized_len > MAX_BYTES {
            return Err("Saved requests need recovery.".to_owned());
        }
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            if row.identity.is_empty() {
                return Err("Saved requests need recovery.".to_owned());
            }
            let intent =
                parse_saved_chat_intent(&row.intent).map_err(|_| "Saved requests need recovery.".to_owned())?;
            out.push(BoundIntent { identity: row.identity, intent });
        }
        Ok(out)
    }

    /// Lists saved intents for `(host_id, chat_id)`, pruning any bound to a superseded pairing.
    pub async fn list(&self, host_id: &str, chat_id: &str) -> Result<Vec<Value>, String> {
        host_identifier(host_id)?;
        host_identifier(chat_id)?;
        let _guard = self.serial.lock().await;
        let current_identity = self.identity.identity(host_id).await?;
        let rows = self.load_checked().await?;
        let kept: Vec<BoundIntent> = rows
            .iter()
            .filter(|row| {
                row.intent.get("hostId").and_then(Value::as_str) != Some(host_id)
                    || current_identity.as_deref() == Some(row.identity.as_str())
            })
            .cloned()
            .collect();
        if kept.len() != rows.len() {
            self.storage.save(kept.clone()).await?;
        }
        Ok(kept
            .into_iter()
            .filter(|row| {
                row.intent.get("hostId").and_then(Value::as_str) == Some(host_id)
                    && row.intent.get("chatId").and_then(Value::as_str) == Some(chat_id)
            })
            .map(|row| row.intent)
            .collect())
    }

    /// Saves an intent bound to the host's current credential identity.
    pub async fn put(&self, value: &Value) -> Result<(), String> {
        let intent = parse_saved_chat_intent(value)?;
        let host_id = intent.get("hostId").and_then(Value::as_str).unwrap_or_default().to_owned();
        let _guard = self.serial.lock().await;
        let Some(identity) = self.identity.identity(&host_id).await? else {
            return Err("Pair this computer before sending.".to_owned());
        };
        let rows: Vec<BoundIntent> = self
            .load_checked()
            .await?
            .into_iter()
            .filter(|row| {
                row.intent.get("hostId").and_then(Value::as_str) != Some(host_id.as_str()) || row.identity == identity
            })
            .collect();
        let target_key = intent_key(&intent);
        if let Some(prev) = rows.iter().find(|row| intent_key(&row.intent) == target_key) {
            if aiden_json::to_string(&prev.intent) != aiden_json::to_string(&intent) {
                return Err("This saved request cannot be changed.".to_owned());
            }
            return Ok(());
        }
        let mut next = rows;
        next.push(BoundIntent { identity: identity.clone(), intent });
        let serialized_len = serde_json::to_string(&next).map_or(MAX_BYTES + 1, |s| s.len());
        if next.len() > MAX_RECORDS || serialized_len > MAX_BYTES {
            return Err("Resolve saved requests before sending more.".to_owned());
        }
        self.storage.save(next).await?;
        if self.identity.identity(&host_id).await?.as_deref() != Some(identity.as_str()) {
            return Err("The computer's pairing changed.".to_owned());
        }
        Ok(())
    }

    /// Verifies that `operation` matches a saved intent within its retry window and returns its
    /// bound credential identity (`admissionIdentity`).
    pub async fn admission_identity(&self, host_id: &str, operation: &Value) -> Result<String, String> {
        host_identifier(host_id)?;
        let _guard = self.serial.lock().await;
        let rows = self.load_checked().await?;
        let op_key = operation.get("idempotencyKey").and_then(Value::as_str);
        let row = rows.into_iter().find(|r| {
            r.intent.get("hostId").and_then(Value::as_str) == Some(host_id)
                && r.intent.get("idempotencyKey").and_then(Value::as_str) == op_key
        });
        let Some(row) = row else {
            return Err("This saved request is no longer available. Check delivery on that computer.".to_owned());
        };
        let expected = saved_operation(&row.intent)
            .ok_or_else(|| "The saved request cannot be changed during recovery.".to_owned())?;
        if !json_deep_eq(&expected, operation) {
            return Err("The saved request cannot be changed during recovery.".to_owned());
        }
        let created_at = row.intent.get("createdAt").and_then(Value::as_f64).unwrap_or(0.0) as i64;
        if !chat_intent_retry_allowed(created_at, (self.now)()) {
            return Err("The saved request retry window has ended.".to_owned());
        }
        Ok(row.identity)
    }

    /// Removes one saved intent.
    pub async fn remove(&self, host_id: &str, chat_id: &str, idempotency_key: &str) -> Result<(), String> {
        host_identifier(host_id)?;
        host_identifier(chat_id)?;
        let _guard = self.serial.lock().await;
        let rows = self.load_checked().await?;
        let filtered: Vec<BoundIntent> = rows
            .into_iter()
            .filter(|row| {
                row.intent.get("hostId").and_then(Value::as_str) != Some(host_id)
                    || row.intent.get("chatId").and_then(Value::as_str) != Some(chat_id)
                    || row.intent.get("idempotencyKey").and_then(Value::as_str) != Some(idempotency_key)
            })
            .collect();
        self.storage.save(filtered).await
    }
}
