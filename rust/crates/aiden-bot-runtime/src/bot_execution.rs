//! Durable Bot execution bindings, immutable model/thinking claims, sealed provider
//! response receipts, cost-approval facts, deferred polling/cancellation, and per-reply
//! helper clock tracking (`main/services/bot-runtime/bot-execution.ts` + `bot-response-digest.ts`).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_pi_ai::types::{AssistantMessage, StopReason};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::bot_execution_spending::bot_execution_accountable_response;
use crate::durable_harness::DurableConversation;

/// Input entry metadata key carrying the admitted execution claim id.
pub const BOT_EXECUTION_INPUT_KEY: &str = "executionClaimId";
/// Durable document kind storing per-task execution bindings (`aiden.execution-binding`).
pub const BOT_EXECUTION_DOC_KIND: &str = "aiden.execution-binding";
/// Maximum recorded provider operations per task.
pub const BOT_EXECUTION_MAX_OPERATIONS: usize = 256;
/// Maximum recorded provider dispatch ids per task.
pub const BOT_EXECUTION_MAX_DISPATCHES: usize = 256;
/// Per-reply helper clock duration (60 minutes in ms).
pub const BOT_HELPER_CLOCK_MS: i64 = 60 * 60 * 1_000;

fn sha256_hex(input: &str) -> String {
    let digest = Sha256::digest(input.as_bytes());
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// SHA-256 digest of a provider response as the provider returned it (omitting the harness
/// `thinkingLevel` annotation if present).
pub fn bot_response_digest(message: &AssistantMessage) -> String {
    let mut provider = message.clone();
    provider.thinking_level = None;
    let mut val = serde_json::to_value(&provider).unwrap_or(Value::Null);
    if let Some(obj) = val.as_object_mut() {
        obj.remove("thinkingLevel");
        obj.remove("thinking_level");
    }
    sha256_hex(&serde_json::to_string(&val).unwrap_or_default())
}

/// Immutable model + thinking selection for a Bot execution claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotExecutionModelChoice {
    pub provider: String,
    pub model_id: String,
    #[serde(default = "default_thinking_level")]
    pub thinking_level: String,
}

fn default_thinking_level() -> String {
    "off".to_owned()
}

/// Which slot (`primary` or `fallback`) is active on a claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotExecutionSlot {
    Primary,
    Fallback,
}

/// Reason a pre-dispatch model setup failed and may trigger a configured fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotFallbackReason {
    ModelUnavailable,
    CredentialsUnavailable,
}

/// Durable execution claim binding a request to an immutable primary/fallback model choice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotExecutionClaim {
    pub id: String,
    pub bot_id: String,
    pub request_id: String,
    pub primary: BotExecutionModelChoice,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<BotExecutionModelChoice>,
    pub actual: BotExecutionSlot,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submission_id: Option<String>,
    #[serde(default)]
    pub vision: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connector_server_id: Option<String>,
}

impl BotExecutionClaim {
    /// Active model choice (`fallback` if selected, else `primary`).
    pub fn selected(&self) -> &BotExecutionModelChoice {
        match self.actual {
            BotExecutionSlot::Fallback => self.fallback.as_ref().unwrap_or(&self.primary),
            BotExecutionSlot::Primary => &self.primary,
        }
    }

    /// Whether a typed pre-dispatch failure may switch this claim to its configured fallback.
    ///
    /// Authority, image, and budget errors are never eligible; only `ModelUnavailable` or
    /// `CredentialsUnavailable` before `started_at` while still on `Primary` with a configured
    /// `fallback` in `prepare`/`select` phase.
    pub fn can_select_fallback(&self, phase: &str, reason: Option<BotFallbackReason>) -> bool {
        reason.is_some()
            && matches!(phase, "prepare" | "select")
            && self.fallback.is_some()
            && self.started_at.is_none()
            && self.actual == BotExecutionSlot::Primary
    }
}

/// Persisted owner cost consent binding a Resume decision to an exact dispatch + scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotCostConsent {
    pub version: u32,
    pub request_id: String,
    pub submission_id: String,
    pub dispatch_id: String,
    pub cost_receipt_id: String,
    pub source_claim_id: String,
    pub source_request_id: String,
    pub scope_id: String,
    pub approval_id: String,
    pub from_generation: u32,
    pub to_generation: u32,
}

/// Authenticated facts verified against the authority store for cost approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotCostApprovalFacts {
    pub version: u32,
    pub bot_id: String,
    pub source_claim_id: String,
    pub source_request_id: String,
    pub owner_claim_id: String,
    pub task_id: String,
    pub scope_id: String,
    pub request_id: String,
    pub submission_id: String,
    pub dispatch_id: String,
    pub cost_receipt_id: String,
    pub from_generation: u32,
    pub to_generation: u32,
}

/// Construct [`BotCostApprovalFacts`] from a [`BotCostConsent`] and its owning task/claim.
pub fn bot_cost_approval_facts(
    bot_id: &str,
    task_id: &str,
    owner_claim_id: &str,
    consent: &BotCostConsent,
) -> BotCostApprovalFacts {
    BotCostApprovalFacts {
        version: 1,
        bot_id: bot_id.to_owned(),
        source_claim_id: consent.source_claim_id.clone(),
        source_request_id: consent.source_request_id.clone(),
        owner_claim_id: owner_claim_id.to_owned(),
        task_id: task_id.to_owned(),
        scope_id: consent.scope_id.clone(),
        request_id: consent.request_id.clone(),
        submission_id: consent.submission_id.clone(),
        dispatch_id: consent.dispatch_id.clone(),
        cost_receipt_id: consent.cost_receipt_id.clone(),
        from_generation: consent.from_generation,
        to_generation: consent.to_generation,
    }
}

/// Digest & identity facts sealed in the protected authority store for a provider response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotProviderResponseFacts {
    pub version: u32,
    pub bot_id: String,
    pub task_id: String,
    pub scope_id: String,
    pub memo_key: String,
    pub claim_id: String,
    pub request_id: String,
    pub dispatch_id: String,
    pub envelope_digest: String,
    pub response_digest: String,
}

/// Reservation slot claimed before making a new provider request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotProviderResponseSlot {
    pub version: u32,
    pub bot_id: String,
    pub claim_id: String,
    pub request_id: String,
    pub task_id: String,
    pub scope_id: String,
    pub memo_key: String,
    pub dispatch_id: String,
}

/// One recorded provider operation in `BotExecutionDoc`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotExecutionOperation {
    pub key: String,
    pub request_fingerprint: String,
}

/// Blocked state recorded on a task's `BotExecutionDoc`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotExecutionBlocked {
    pub kind: String,
    pub message: String,
}

/// Per-task durable execution binding document (`aiden.execution-binding`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotExecutionDoc {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default)]
    pub source_inputs: Vec<u64>,
    #[serde(default)]
    pub dispatch_generation: u32,
    #[serde(default)]
    pub dispatch_ids: Vec<String>,
    #[serde(default)]
    pub operations: Vec<BotExecutionOperation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_consent: Option<BotCostConsent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_decision: Option<BotCostConsent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<BotExecutionBlocked>,
}

/// Version-2 SQLite memo envelope for a provider response (SQLite is an untrusted hint;
/// authenticity is always checked against the protected authority store via `BotProviderResponseFacts`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotExecutionResponseReceipt {
    pub version: u32,
    pub claim_id: String,
    pub request_id: String,
    pub dispatch_id: String,
    pub operation_key: String,
    pub request_fingerprint: String,
    pub memo_scope: String,
    pub generation: u32,
    pub message: AssistantMessage,
}

/// Deterministic operation key for a provider request slot.
pub fn operation_key_for(
    bot_id: &str,
    claim_id: &str,
    task_id: &str,
    kind: &str,
    phase: &str,
    attempt: u32,
    index: Option<usize>,
    previous_dispatch: Option<&str>,
    poll_at: Option<i64>,
    poll: Option<u32>,
) -> String {
    let payload = if let Some(prev) = previous_dispatch {
        json!({
            "botId": bot_id,
            "claim": claim_id,
            "taskId": task_id,
            "kind": kind,
            "phase": phase,
            "attempt": attempt,
            "previousDispatch": prev,
            "pollAt": poll_at,
            "poll": poll,
        })
    } else {
        json!({
            "botId": bot_id,
            "claim": claim_id,
            "taskId": task_id,
            "kind": kind,
            "phase": phase,
            "attempt": attempt,
            "index": index,
        })
    };
    sha256_hex(&serde_json::to_string(&payload).unwrap_or_default())
}

/// Deterministic dispatch id (`aiden_bot_<sha256>`).
pub fn dispatch_id_for_operation(operation_key: &str, dispatch_generation: u32) -> String {
    let digest = sha256_hex(
        &serde_json::to_string(&json!({
            "operationKey": operation_key,
            "dispatchGeneration": dispatch_generation,
        }))
        .unwrap_or_default(),
    );
    format!("aiden_bot_{digest}")
}

/// Deterministic SQLite memo key (`aiden.execution.response.<sha256>`).
pub fn memo_key_for_dispatch(dispatch_id: &str, phase: &str, poll_at: Option<i64>, poll: Option<u32>) -> String {
    let digest = sha256_hex(
        &serde_json::to_string(&json!({
            "dispatchId": dispatch_id,
            "phase": phase,
            "pollAt": poll_at,
            "poll": poll,
        }))
        .unwrap_or_default(),
    );
    format!("aiden.execution.response.{digest}")
}

/// Extract authenticated [`BotProviderResponseFacts`] from a SQLite response memo entry.
pub fn response_facts_of(
    bot_id: &str,
    task_id: &str,
    scope_id: &str,
    memo_key: &str,
    raw: &Value,
) -> Option<BotProviderResponseFacts> {
    let suffix = memo_key.strip_prefix("aiden.execution.response.")?;
    if suffix.len() != 64 || !suffix.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let receipt: BotExecutionResponseReceipt = serde_json::from_value(raw.clone()).ok()?;
    if receipt.version != 2
        || receipt.claim_id.is_empty()
        || receipt.request_id.is_empty()
        || receipt.dispatch_id.is_empty()
    {
        return None;
    }
    let envelope_digest = sha256_hex(&serde_json::to_string(raw).unwrap_or_default());
    let response_digest = bot_response_digest(&receipt.message);
    Some(BotProviderResponseFacts {
        version: 1,
        bot_id: bot_id.to_owned(),
        task_id: task_id.to_owned(),
        scope_id: scope_id.to_owned(),
        memo_key: memo_key.to_owned(),
        claim_id: receipt.claim_id,
        request_id: receipt.request_id,
        dispatch_id: receipt.dispatch_id,
        envelope_digest,
        response_digest,
    })
}

/// Stamp `claim` onto `task_id`'s durable `BotExecutionDoc` in `conversation`.
pub fn stamp_bot_execution_task(
    conversation: &DurableConversation,
    task_id: &str,
    claim: &BotExecutionClaim,
) -> Result<(), String> {
    let mut doc = read_bot_execution_doc(conversation, task_id)?;
    doc.claim_id = Some(claim.id.clone());
    doc.request_id = Some(claim.request_id.clone());
    write_bot_execution_doc(conversation, task_id, &doc)
}

/// Read a task's [`BotExecutionDoc`] from `conversation`.
pub fn read_bot_execution_doc(conversation: &DurableConversation, task_id: &str) -> Result<BotExecutionDoc, String> {
    match conversation.read_doc(BOT_EXECUTION_DOC_KIND, task_id).map_err(|e| e.to_string())? {
        None => Ok(BotExecutionDoc::default()),
        Some(v) => serde_json::from_value(v).map_err(|e| format!("Invalid execution doc: {e}")),
    }
}

/// Write a task's [`BotExecutionDoc`] to `conversation`.
pub fn write_bot_execution_doc(
    conversation: &DurableConversation,
    task_id: &str,
    doc: &BotExecutionDoc,
) -> Result<(), String> {
    let val = serde_json::to_value(doc).map_err(|e| e.to_string())?;
    conversation.write_doc(BOT_EXECUTION_DOC_KIND, task_id, &val).map_err(|e| e.to_string())
}

/// Validate and record an operation slot on `doc`, rejecting changed request bodies for an
/// existing slot or history overflow (> 256 operations).
pub fn record_execution_operation(
    doc: &mut BotExecutionDoc,
    operation_key: &str,
    request_fingerprint: &str,
) -> Result<(), String> {
    if let Some(existing) = doc.operations.iter().find(|op| op.key == operation_key) {
        if existing.request_fingerprint != request_fingerprint {
            return Err("A replayed provider operation has a different saved request body.".to_owned());
        }
        return Ok(());
    }
    if doc.operations.len() >= BOT_EXECUTION_MAX_OPERATIONS {
        return Err("This task's provider operation history is full.".to_owned());
    }
    doc.operations.push(BotExecutionOperation {
        key: operation_key.to_owned(),
        request_fingerprint: request_fingerprint.to_owned(),
    });
    Ok(())
}

/// Record a provider dispatch id on `doc` (capped at 256 unique ids).
pub fn record_execution_dispatch(doc: &mut BotExecutionDoc, dispatch_id: &str) -> Result<(), String> {
    if doc.dispatch_ids.iter().any(|d| d == dispatch_id) {
        return Ok(());
    }
    if doc.dispatch_ids.len() >= BOT_EXECUTION_MAX_DISPATCHES {
        return Err("This task's provider receipt history is full.".to_owned());
    }
    doc.dispatch_ids.push(dispatch_id.to_owned());
    Ok(())
}

/// Protected authority store for verifying and reconciling sealed provider responses.
pub trait BotExecutionResponseAuthority: Send + Sync {
    /// Verify whether `facts` matches an authentic sealed response in the authority store.
    fn verify_response(
        &self,
        facts: BotProviderResponseFacts,
    ) -> Pin<Box<dyn Future<Output = Result<bool, String>> + Send>>;
    /// Record an already verified known response for offline cost accounting.
    fn record_known_response(
        &self,
        facts: BotProviderResponseFacts,
        message: AssistantMessage,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>>;
    /// Reconcile any pending response costs for `(bot_id, task_id, scope_id)`.
    fn reconcile_response_costs(
        &self,
        bot_id: String,
        task_id: String,
        scope_id: String,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>>;
}

/// Reconcile all authentic sealed provider responses stored in `memos` for `(bot_id, task_id, scope_id)`.
pub async fn reconcile_bot_execution_responses(
    bot_id: &str,
    task_id: &str,
    scope_id: &str,
    memos: &HashMap<String, Value>,
    authority: &dyn BotExecutionResponseAuthority,
) -> Result<usize, String> {
    authority.reconcile_response_costs(bot_id.to_owned(), task_id.to_owned(), scope_id.to_owned()).await?;
    let mut reconciled = 0;
    for (key, raw) in memos {
        if let Some(facts) = response_facts_of(bot_id, task_id, scope_id, key, raw) {
            if authority.verify_response(facts.clone()).await? {
                if let Ok(receipt) = serde_json::from_value::<BotExecutionResponseReceipt>(raw.clone()) {
                    authority.record_known_response(facts, receipt.message).await?;
                    reconciled += 1;
                }
            }
        }
    }
    Ok(reconciled)
}

/// Whether `message` is a settled accountable response with a finite non-negative cost
/// that can be reused across generations without issuing a new provider dispatch.
pub fn is_reusable_known_response(message: &AssistantMessage) -> bool {
    let Some(known) = bot_execution_accountable_response(message) else {
        return false;
    };
    !matches!(known.stop_reason, StopReason::Deferred | StopReason::Pending)
        && known.usage.cost.total.is_finite()
        && known.usage.cost.total >= 0.0
}

/// Per-reply 60-minute helper clock tracker.
///
/// - Helper calls in one Bot reply share its 60-minute deadline; the next input gets a fresh limit.
/// - A quiet retry keeps the blocked reply's deadline; a person Resume resets it.
/// - A reply that ends while the next message waits still releases its helper clock.
#[derive(Debug, Default)]
pub struct BotHelperClockTracker {
    deadlines: Mutex<HashMap<String, i64>>,
    active_replies: Mutex<HashSet<String>>,
}

impl BotHelperClockTracker {
    /// Create a new tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Return (or initialize) the helper deadline for `claim_id` at `now_ms`.
    pub fn deadline_for(&self, claim_id: &str, now_ms: i64) -> i64 {
        let mut map = self.deadlines.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = *map.entry(claim_id.to_owned()).or_insert(now_ms + BOT_HELPER_CLOCK_MS);
        self.active_replies.lock().unwrap_or_else(|e| e.into_inner()).insert(claim_id.to_owned());
        deadline
    }

    /// Person Resume resets the claim's helper clock to a fresh 60 minutes from `now_ms`.
    pub fn reset_on_person_resume(&self, claim_id: &str, now_ms: i64) -> i64 {
        let next = now_ms + BOT_HELPER_CLOCK_MS;
        self.deadlines.lock().unwrap_or_else(|e| e.into_inner()).insert(claim_id.to_owned(), next);
        next
    }

    /// Release `claim_id`'s helper clock once its reply settles.
    pub fn release(&self, claim_id: &str) {
        self.deadlines.lock().unwrap_or_else(|e| e.into_inner()).remove(claim_id);
        self.active_replies.lock().unwrap_or_else(|e| e.into_inner()).remove(claim_id);
    }

    /// Whether `claim_id` currently holds a live helper clock.
    pub fn is_active(&self, claim_id: &str) -> bool {
        self.active_replies.lock().unwrap_or_else(|e| e.into_inner()).contains(claim_id)
    }

    /// Number of currently held helper clocks.
    pub fn active_count(&self) -> usize {
        self.active_replies.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

/// Protected in-memory + sealable response authority usable both in production and integration tests.
#[derive(Default)]
pub struct SealedResponseRegistry {
    sealed: Mutex<HashMap<String, (BotProviderResponseFacts, Option<f64>)>>,
    known_recorded: Mutex<Vec<(BotProviderResponseFacts, AssistantMessage)>>,
    reconciled_scopes: Mutex<Vec<(String, String, String)>>,
}

impl SealedResponseRegistry {
    /// Create an empty sealed response registry.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Seal a fresh transport observation before writing its SQLite hint.
    pub fn seal(&self, facts: BotProviderResponseFacts, reported_cost_usd: Option<f64>) {
        let key = format!("{}|{}|{}|{}", facts.bot_id, facts.task_id, facts.scope_id, facts.memo_key);
        self.sealed.lock().unwrap_or_else(|e| e.into_inner()).insert(key, (facts, reported_cost_usd));
    }

    /// Return all known responses recorded during reconciliation.
    pub fn known_responses(&self) -> Vec<(BotProviderResponseFacts, AssistantMessage)> {
        self.known_recorded.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl BotExecutionResponseAuthority for SealedResponseRegistry {
    fn verify_response(
        &self,
        facts: BotProviderResponseFacts,
    ) -> Pin<Box<dyn Future<Output = Result<bool, String>> + Send>> {
        let key = format!("{}|{}|{}|{}", facts.bot_id, facts.task_id, facts.scope_id, facts.memo_key);
        let ok =
            self.sealed.lock().unwrap_or_else(|e| e.into_inner()).get(&key).is_some_and(|(stored, _)| stored == &facts);
        Box::pin(async move { Ok(ok) })
    }

    fn record_known_response(
        &self,
        facts: BotProviderResponseFacts,
        message: AssistantMessage,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> {
        self.known_recorded.lock().unwrap_or_else(|e| e.into_inner()).push((facts, message));
        Box::pin(async { Ok(()) })
    }

    fn reconcile_response_costs(
        &self,
        bot_id: String,
        task_id: String,
        scope_id: String,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> {
        self.reconciled_scopes.lock().unwrap_or_else(|e| e.into_inner()).push((bot_id, task_id, scope_id));
        Box::pin(async { Ok(()) })
    }
}
