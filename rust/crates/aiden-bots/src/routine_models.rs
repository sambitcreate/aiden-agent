//! Bot routine models, protected execution claims, cost approvals, and response evidence
//! (`main/services/bot-routine-models.ts` + `renderer/shared/bot-routine-models.ts`).

#![allow(clippy::type_complexity)]

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::capability::abort::BotAbortSignal;
use crate::capability::bindings::{
    BindBotProviderModelInput, BoundBotProviderModel, assert_bound_bot_provider_model_current, bind_bot_provider_model,
    parse_bound_bot_provider_model,
};
use crate::capability::catalog_core::BotCapabilityCatalogSnapshot;
use crate::peers::authority::{
    BotPeerExecutionBinding, BotPeerInputOrigin, BotPeerRootBudget, inspect_bot_peer_input_origin,
};

/// Ordered list of thinking levels (`BOT_ROUTINE_THINKING_LEVELS`).
pub const BOT_ROUTINE_THINKING_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

/// Max bytes of routine models protected storage (4 MiB).
pub const BOT_ROUTINE_MODELS_MAX_STORAGE_BYTES: usize = 4 * 1024 * 1024;

/// Max public payload bytes (`BOT_ROUTINE_MODEL_LIMITS.publicBytes`).
pub const BOT_ROUTINE_MODELS_MAX_PUBLIC_BYTES: usize = 900 * 1024;

/// Max mutation payload bytes (`BOT_ROUTINE_MODEL_LIMITS.mutationBytes`).
pub const BOT_ROUTINE_MODELS_MAX_MUTATION_BYTES: usize = 16 * 1024;

/// The level a model runs for a requested one (`effectiveBotThinkingLevel`).
pub fn effective_bot_thinking_level(supported: &[&str], requested: &str) -> Option<String> {
    if supported.contains(&requested) {
        return Some(requested.to_owned());
    }
    let idx = BOT_ROUTINE_THINKING_LEVELS.iter().position(|&l| l == requested)?;
    for &lvl in &BOT_ROUTINE_THINKING_LEVELS[idx + 1..] {
        if supported.contains(&lvl) {
            return Some(lvl.to_owned());
        }
    }
    for &lvl in BOT_ROUTINE_THINKING_LEVELS[..idx].iter().rev() {
        if supported.contains(&lvl) {
            return Some(lvl.to_owned());
        }
    }
    None
}

/// Owned-string variant of `effective_bot_thinking_level`.
pub fn effective_bot_thinking_level_owned(supported: &[String], requested: &str) -> Option<String> {
    let refs: Vec<&str> = supported.iter().map(String::as_str).collect();
    effective_bot_thinking_level(&refs, requested)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    let out = h.finalize();
    let mut hex = String::with_capacity(64);
    for b in out {
        use std::fmt::Write as _;
        let _ = (write!(&mut hex, "{b:02x}")).ok();
    }
    hex
}

fn canonicalize_value(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut btree = BTreeMap::new();
            for (k, val) in map {
                if !val.is_null() {
                    btree.insert(k.clone(), canonicalize_value(val));
                }
            }
            let mut out = serde_json::Map::new();
            for (k, val) in btree {
                out.insert(k, val);
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(canonicalize_value).collect()),
        other => other.clone(),
    }
}

fn digest_json<T: Serialize>(value: &T) -> String {
    let v = serde_json::to_value(value).unwrap_or(Value::Null);
    let canon = canonicalize_value(&v);
    let s = serde_json::to_string(&canon).unwrap_or_else(|_| "null".into());
    sha256_hex(s.as_bytes())
}

fn random_uuid_v4() -> String {
    let mut b = [0u8; 16];
    let _ = (getrandom::fill(&mut b)).ok();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

fn is_valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 160
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

/// Validate a routine model ID (`parseBotRoutineModelId`).
pub fn parse_bot_routine_model_id(value: &str) -> Result<String, String> {
    if !is_valid_id(value) {
        return Err("Invalid routine model identity.".into());
    }
    Ok(value.to_owned())
}

fn is_valid_uuid(value: &str) -> bool {
    let b = value.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (i, &c) in b.iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if c != b'-' {
                return false;
            }
        } else if !c.is_ascii_hexdigit() {
            return false;
        }
    }
    let v = (b[14] as char).to_ascii_lowercase();
    let var = (b[19] as char).to_ascii_lowercase();
    ('1'..='8').contains(&v) && matches!(var, '8' | '9' | 'a' | 'b')
}

fn is_valid_positive_int_str(value: &str) -> bool {
    !value.is_empty() && value.len() <= 32 && value.as_bytes()[0] != b'0' && value.bytes().all(|b| b.is_ascii_digit())
}

fn is_hex64(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_valid_thinking_level(value: &str) -> bool {
    BOT_ROUTINE_THINKING_LEVELS.contains(&value)
}

fn is_valid_label(value: &str) -> bool {
    !value.trim().is_empty() && !value.contains('\0') && value.chars().count() <= 160 && value.len() <= 640
}

fn is_valid_reported_cost(value: f64) -> bool {
    value.is_finite() && (0.0..=1e9).contains(&value)
}

/// Public routine model choice (`BotRoutineModelChoice`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRoutineModelChoice {
    /// Opaque provider ID.
    pub provider_id: String,
    /// Opaque model ID.
    pub model_id: String,
    /// Thinking level.
    pub thinking_level: String,
}

/// Public routine model selection (`BotRoutineModelSelection`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum BotRoutineModelSelection {
    /// Inherit the Bot's default model.
    Inherit,
    /// Explicitly selected primary + optional fallback.
    Selected {
        /// Primary choice.
        primary: BotRoutineModelChoice,
        /// Optional fallback choice.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fallback: Option<BotRoutineModelChoice>,
    },
}

/// Public routine model settings (`BotRoutineModelSettings`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRoutineModelSettings {
    /// Bot ID.
    pub bot_id: String,
    /// Routine ID.
    pub routine_id: String,
    /// Settings revision.
    pub revision: String,
    /// Current selection.
    pub selection: BotRoutineModelSelection,
    /// Updated timestamp (ms).
    pub updated_at: i64,
    /// Last applied mutation ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_mutation_id: Option<String>,
}

/// Save command for routine model settings (`BotRoutineModelSave`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRoutineModelSave {
    /// Bot ID.
    pub bot_id: String,
    /// Routine ID.
    pub routine_id: String,
    /// Idempotent mutation UUID.
    pub mutation_id: String,
    /// Expected settings revision.
    pub expected_revision: String,
    /// Expected catalog revision.
    pub catalog_revision: String,
    /// Desired selection.
    pub selection: BotRoutineModelSelection,
}

/// Public model option in routine model catalog (`BotRoutineModelOption`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRoutineModelOption {
    /// Opaque model ID.
    pub id: String,
    /// Display label.
    pub label: String,
    /// Availability.
    pub available: bool,
    /// Image input support.
    pub supports_images: bool,
    /// Supported thinking levels.
    pub thinking_levels: Vec<String>,
}

/// Public provider option in routine model catalog (`BotRoutineModelProvider`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRoutineModelProvider {
    /// Opaque provider ID.
    pub id: String,
    /// Display label.
    pub label: String,
    /// Availability.
    pub available: bool,
    /// Models offered by this provider.
    pub models: Vec<BotRoutineModelOption>,
}

/// Public routine model catalog (`BotRoutineModelCatalog`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRoutineModelCatalog {
    /// Catalog revision.
    pub revision: String,
    /// Providers.
    pub providers: Vec<BotRoutineModelProvider>,
}

/// Result of saving routine model settings (`BotRoutineModelResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BotRoutineModelResult {
    /// Saved or replayed.
    Ok {
        /// Always true.
        ok: bool,
        /// Current settings.
        settings: BotRoutineModelSettings,
        /// Mutation ID.
        #[serde(rename = "mutationId")]
        mutation_id: String,
        /// True when replayed from receipt.
        replayed: bool,
    },
    /// Rejected or uncertain.
    Err {
        /// Always false.
        ok: bool,
        /// `"conflict" | "invalid" | "unavailable" | "not_found" | "history_full"`.
        code: String,
        /// Human-readable error.
        error: String,
        /// Optional current settings.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        settings: Option<BotRoutineModelSettings>,
    },
}

impl BotRoutineModelResult {
    /// Whether this result succeeded.
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok { ok: true, .. })
    }

    /// Error code if rejected.
    pub fn code(&self) -> Option<&str> {
        match self {
            Self::Err { code, .. } => Some(code.as_str()),
            Self::Ok { .. } => None,
        }
    }
}

/// Run model summary (`BotRoutineRunModel`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRoutineRunModel {
    /// Chosen model.
    pub chosen: BotRoutineModelChoice,
    /// Actual executed model.
    pub actual: BotRoutineModelChoice,
    /// Actual provider label.
    pub provider_label: String,
    /// Actual model label.
    pub model_label: String,
    /// Chosen provider label.
    pub chosen_provider_label: String,
    /// Chosen model label.
    pub chosen_model_label: String,
    /// Optional fallback reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
}

/// Routine run entry (`BotRoutineModelRun`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRoutineModelRun {
    /// Run ID (= request ID).
    pub run_id: String,
    /// Optional submission ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submission_id: Option<String>,
    /// Admission timestamp (ms).
    pub admitted_at: i64,
    /// Optional start timestamp (ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    /// Optional scheduled fire timestamp (ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_for: Option<i64>,
    /// Optional timezone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    /// `"scheduled" | "manual" | "event" | "retry" | "catch_up"`.
    pub trigger_kind: String,
    /// Model summary.
    pub model: BotRoutineRunModel,
}

/// Bound execution model choice (`BotExecutionModelChoice`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotExecutionModelChoice {
    /// Bound provider + model.
    pub binding: BoundBotProviderModel,
    /// Thinking level.
    pub thinking_level: String,
}

/// Routine input origin (`BotRoutineInputOrigin`): version (1), bot/routine/run IDs, kind, and prompt provenance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRoutineInputOrigin {
    pub version: u8,
    pub bot_id: String,
    pub routine_id: String,
    pub run_id: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub model_authored_prompt: bool,
}

/// Peer root expiry record stored on a claim (`peerRoot`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotPeerRootExpiry {
    /// Root ID.
    pub id: String,
    /// Expiry timestamp (ms).
    pub expires_at: i64,
}

/// Protected execution claim (`BotExecutionClaim`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotExecutionClaim {
    /// Always 1.
    pub version: u8,
    /// Claim UUID.
    pub id: String,
    /// Owning Bot ID.
    pub bot_id: String,
    /// Request ID.
    pub request_id: String,
    /// Bot incarnation token.
    pub bot_incarnation: String,
    /// Optional routine ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine_id: Option<String>,
    /// Optional routine incarnation token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine_incarnation: Option<String>,
    /// Optional config revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_revision: Option<String>,
    /// Primary bound model choice.
    pub primary: BotExecutionModelChoice,
    /// Optional fallback bound model choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<BotExecutionModelChoice>,
    /// Optional companion vision model binding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision: Option<BoundBotProviderModel>,
    /// `"primary" | "fallback"`.
    pub actual: String,
    /// Optional `"model_unavailable" | "credentials_unavailable"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
    /// Admission timestamp (ms).
    pub admitted_at: i64,
    /// Optional start timestamp (ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    /// Optional submission ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submission_id: Option<String>,
    /// Optional scheduled fire timestamp (ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_for: Option<i64>,
    /// Optional timezone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    /// Optional trigger kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_kind: Option<String>,
    /// Optional connector server ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connector_server_id: Option<String>,
    /// Optional connector restriction JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connector_restriction: Option<Value>,
    /// Host-owned root budget attribution.
    pub root: BotPeerRootBudget,
    /// Optional peer execution binding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<BotPeerExecutionBinding>,
    /// Write-once root expiry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_root: Option<BotPeerRootExpiry>,
    /// Accepted routine notification preference (`true` when quiet).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_quiet: Option<bool>,
}

/// Root budget attribution for an execution claim (`botExecutionRootBudget`).
pub fn bot_execution_root_budget(claim: &BotExecutionClaim) -> BotPeerRootBudget {
    if let Some(ref peer) = claim.peer { peer.root.clone() } else { claim.root.clone() }
}

/// Spending dispatch owner (`SpendingDispatchInput["owner"]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpendingDispatchOwner {
    /// Always `"bot"`.
    pub kind: String,
    /// Actual executing Bot ID.
    pub id: String,
    /// Optional root Bot ID (when delegated).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_bot_id: Option<String>,
    /// Optional routine run ID (when routine-originated).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine_run_id: Option<String>,
}

/// Budget owner attribution for an execution claim (`botExecutionBudgetOwner` / `botExecutionSpendingOwner`).
pub fn bot_execution_budget_owner(claim: &BotExecutionClaim) -> SpendingDispatchOwner {
    let root = bot_execution_root_budget(claim);
    SpendingDispatchOwner {
        kind: "bot".into(),
        id: claim.bot_id.clone(),
        root_bot_id: if root.bot_id != claim.bot_id { Some(root.bot_id) } else { None },
        routine_run_id: root.routine_run_id,
    }
}

/// Spending dispatch record (`SpendingDispatchInput`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpendingDispatchInput {
    /// Dispatch ID.
    pub dispatch_id: String,
    /// Owner attribution.
    pub owner: SpendingDispatchOwner,
    /// Provider ID.
    pub provider_id: String,
    /// Model ID.
    pub model_id: String,
    /// Whether this dispatch counts toward spending limits.
    pub counts: bool,
}

fn normalize_spending_dispatch(input: &SpendingDispatchInput) -> Result<SpendingDispatchInput, String> {
    if input.dispatch_id.trim().is_empty()
        || input.owner.kind != "bot"
        || input.owner.id.trim().is_empty()
        || input.provider_id.trim().is_empty()
        || input.model_id.trim().is_empty()
    {
        return Err("Invalid spending dispatch.".into());
    }
    Ok(SpendingDispatchInput {
        dispatch_id: input.dispatch_id.clone(),
        owner: SpendingDispatchOwner {
            kind: input.owner.kind.clone(),
            id: input.owner.id.clone(),
            root_bot_id: input.owner.root_bot_id.as_ref().filter(|r| r.as_str() != input.owner.id.as_str()).cloned(),
            routine_run_id: input.owner.routine_run_id.clone(),
        },
        provider_id: input.provider_id.clone(),
        model_id: input.model_id.clone(),
        counts: input.counts,
    })
}

/// Cost approval facts (`BotCostApprovalFacts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotCostApprovalFacts {
    /// Always 1.
    pub version: u8,
    /// Bot ID.
    pub bot_id: String,
    /// Source claim ID.
    pub source_claim_id: String,
    /// Source request ID.
    pub source_request_id: String,
    /// Owner claim ID.
    pub owner_claim_id: String,
    /// Task ID.
    pub task_id: String,
    /// Scope ID.
    pub scope_id: String,
    /// Request ID.
    pub request_id: String,
    /// Submission ID.
    pub submission_id: String,
    /// Dispatch ID.
    pub dispatch_id: String,
    /// Cost receipt ID (`cost_<64 hex>`).
    pub cost_receipt_id: String,
    /// Previous generation.
    pub from_generation: i64,
    /// Next generation (`from_generation + 1`).
    pub to_generation: i64,
}

fn validate_cost_approval_facts(f: &BotCostApprovalFacts) -> Result<(), String> {
    if f.version != 1
        || !is_valid_positive_int_str(&f.task_id)
        || !is_valid_positive_int_str(&f.submission_id)
        || !f.cost_receipt_id.strip_prefix("cost_").is_some_and(is_hex64)
        || f.from_generation < 0
        || f.to_generation != f.from_generation.saturating_add(1)
    {
        return Err("Invalid private cost approval.".into());
    }
    for id in [
        &f.bot_id,
        &f.source_claim_id,
        &f.source_request_id,
        &f.owner_claim_id,
        &f.scope_id,
        &f.request_id,
        &f.dispatch_id,
    ] {
        parse_bot_routine_model_id(id)?;
    }
    Ok(())
}

/// Provider response facts (`BotProviderResponseFacts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotProviderResponseFacts {
    /// Always 1.
    pub version: u8,
    /// Bot ID.
    pub bot_id: String,
    /// Claim ID.
    pub claim_id: String,
    /// Request ID.
    pub request_id: String,
    /// Task ID.
    pub task_id: String,
    /// Scope ID.
    pub scope_id: String,
    /// Memo key (`aiden.execution.response.<64 hex>`).
    pub memo_key: String,
    /// Dispatch ID.
    pub dispatch_id: String,
    /// Envelope SHA-256 hex digest.
    pub envelope_digest: String,
    /// Response SHA-256 hex digest.
    pub response_digest: String,
}

/// Pre-dispatch response reservation slot (`BotProviderResponseSlot`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotProviderResponseSlot {
    /// Always 1.
    pub version: u8,
    /// Bot ID.
    pub bot_id: String,
    /// Claim ID.
    pub claim_id: String,
    /// Request ID.
    pub request_id: String,
    /// Task ID.
    pub task_id: String,
    /// Scope ID.
    pub scope_id: String,
    /// Memo key (`aiden.execution.response.<64 hex>`).
    pub memo_key: String,
    /// Dispatch ID.
    pub dispatch_id: String,
}

impl BotProviderResponseFacts {
    /// Extract the pre-dispatch slot (without envelope/response digests).
    pub fn slot(&self) -> BotProviderResponseSlot {
        BotProviderResponseSlot {
            version: self.version,
            bot_id: self.bot_id.clone(),
            claim_id: self.claim_id.clone(),
            request_id: self.request_id.clone(),
            task_id: self.task_id.clone(),
            scope_id: self.scope_id.clone(),
            memo_key: self.memo_key.clone(),
            dispatch_id: self.dispatch_id.clone(),
        }
    }
}

fn validate_response_facts(f: &BotProviderResponseFacts) -> Result<(), String> {
    if f.version != 1
        || !is_valid_positive_int_str(&f.task_id)
        || !f.memo_key.strip_prefix("aiden.execution.response.").is_some_and(is_hex64)
        || !is_hex64(&f.envelope_digest)
        || !is_hex64(&f.response_digest)
    {
        return Err("Invalid protected provider response evidence.".into());
    }
    for id in [&f.bot_id, &f.claim_id, &f.request_id, &f.scope_id, &f.dispatch_id] {
        parse_bot_routine_model_id(id)?;
    }
    Ok(())
}

/// Authenticated response cost record returned by `response_costs` / `response_cost_for_dispatch`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotResponseCostProof {
    /// Spending dispatch record.
    pub dispatch: SpendingDispatchInput,
    /// Reported cost in USD.
    pub reported_cost_usd: f64,
}

/// Routine model error variants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotRoutineModelError {
    /// `BotRoutineModelPreparationChangedError`.
    PreparationChanged,
    /// `BotRoutineModelUnavailableError`.
    Unavailable {
        /// `"model_unavailable" | "credentials_unavailable"`.
        reason: String,
        /// Human-readable message.
        message: String,
    },
    /// Selection validation error (`BotRoutineModelSelectionError`).
    Selection(String),
    /// Generic error.
    Other(String),
}

impl std::fmt::Display for BotRoutineModelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PreparationChanged => {
                write!(f, "The prepared event's original model choice changed before ownership was saved.")
            }
            Self::Unavailable { message, .. } | Self::Selection(message) | Self::Other(message) => {
                write!(f, "{message}")
            }
        }
    }
}

impl std::error::Error for BotRoutineModelError {}

impl From<String> for BotRoutineModelError {
    fn from(s: String) -> Self {
        Self::Other(s)
    }
}

impl From<&str> for BotRoutineModelError {
    fn from(s: &str) -> Self {
        Self::Other(s.to_owned())
    }
}

/// Host-issued routine model grant (`BotRoutineModelGrant`).
///
/// Only [`BotRoutineModelService::grant`] issues one. The proof lives in the token,
/// so dropping the last copy forgets the authority (the TS `WeakMap`).
#[derive(Clone)]
pub struct BotRoutineModelGrant {
    /// Claim ID.
    pub claim_id: String,
    proof: Option<Arc<BotRoutineModelGrantProof>>,
}

impl std::fmt::Debug for BotRoutineModelGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BotRoutineModelGrant").field("claim_id", &self.claim_id).finish_non_exhaustive()
    }
}

impl BotRoutineModelGrant {
    /// Forge an unissued grant (for negative tests).
    pub fn forged_for_test(claim_id: impl Into<String>) -> Self {
        Self { claim_id: claim_id.into(), proof: None }
    }
}

/// Verified grant proof returned by `inspect_bot_routine_model_grant`.
#[derive(Clone)]
pub struct BotRoutineModelGrantProof {
    /// Frozen execution claim.
    pub claim: BotExecutionClaim,
    /// Selected bound provider model.
    pub binding: BoundBotProviderModel,
    assert_current_fn: Arc<dyn Fn() -> Result<(), BotRoutineModelError> + Send + Sync>,
}

impl BotRoutineModelGrantProof {
    /// Re-verify that the claim and provider model binding are still current.
    pub fn assert_current(&self) -> Result<(), BotRoutineModelError> {
        (self.assert_current_fn)()
    }
}

/// Inspect a host-issued `BotRoutineModelGrant` (`inspectBotRoutineModelGrant`).
pub fn inspect_bot_routine_model_grant(grant: &BotRoutineModelGrant) -> Result<BotRoutineModelGrantProof, String> {
    grant.proof.as_deref().cloned().ok_or_else(|| "Routine model authority was not issued by the host.".into())
}

/// Lifetime guard for `save` (`BotRoutineModelLifetime`).
#[derive(Clone)]
pub struct BotRoutineModelLifetime {
    /// Abort signal.
    pub signal: BotAbortSignal,
    /// Ownership assertion callback.
    pub assert_current: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
}

impl Default for BotRoutineModelLifetime {
    fn default() -> Self {
        Self { signal: BotAbortSignal::new(), assert_current: Arc::new(|| Ok(())) }
    }
}

/// Identity anchor returned by `identity(bot_id, routine_id)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRoutineModelIdentity {
    /// Bot incarnation.
    pub bot_incarnation: String,
    /// Routine incarnation (when `routine_id` was provided).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine_incarnation: Option<String>,
}

/// Persistence port (`BotRoutineModelServiceOptions["persistence"]`).
pub trait BotRoutineModelPersistence: Send + Sync {
    /// Read stored JSON bytes (or `None` when absent).
    fn read(&self) -> Result<Option<String>, String>;
    /// Atomically compare-and-write stored JSON bytes.
    fn write(
        &self,
        previous: Option<&str>,
        next: &str,
        assert_current: &dyn Fn() -> Result<(), String>,
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), String>;
}

/// Claim request input (`service.claim(botId, input)`).
#[derive(Debug, Clone, Default)]
pub struct BotRoutineClaimInput {
    /// Request ID.
    pub request_id: String,
    /// Optional peer origin.
    pub peer_origin: Option<BotPeerInputOrigin>,
    /// Optional routine origin.
    pub routine_origin: Option<BotRoutineInputOrigin>,
    /// Optional connector server ID.
    pub connector_server_id: Option<String>,
    /// Optional connector restriction JSON.
    pub connector_restriction: Option<Value>,
    /// Optional scheduled fire timestamp (ms).
    pub scheduled_for: Option<i64>,
    /// Optional timezone.
    pub timezone: Option<String>,
    /// Optional original request ID being retried.
    pub retry_of: Option<String>,
    /// Optional deny-only prepared choice fingerprint.
    pub expected_choice_hash: Option<String>,
}

/// Options for `BotRoutineModelService` (`BotRoutineModelServiceOptions`).
pub struct BotRoutineModelServiceOptions {
    /// Protected persistence backend.
    pub persistence: Arc<dyn BotRoutineModelPersistence>,
    /// Resolve current `(botIncarnation, routineIncarnation)`.
    pub identity: Arc<dyn Fn(&str, Option<&str>) -> Result<BotRoutineModelIdentity, String> + Send + Sync>,
    /// Build a capability catalog snapshot, optionally retaining `(sourceProviderId, sourceModelId)`.
    pub snapshot: Arc<dyn Fn(&[(String, String)]) -> Result<BotCapabilityCatalogSnapshot, String> + Send + Sync>,
    /// Return supported thinking levels for `(provider_id, model_id)`.
    pub supported_thinking_levels: Arc<dyn Fn(&str, &str) -> Result<Vec<String>, String> + Send + Sync>,
    /// Resolve the Bot's default execution model choice.
    pub default_choice: Arc<dyn Fn(&str) -> Result<BotExecutionModelChoice, String> + Send + Sync>,
    /// Optional routine quiet-delivery preference lookup.
    pub delivery_quiet: Option<Arc<dyn Fn(&str, &str) -> Result<bool, String> + Send + Sync>>,
    /// Optional companion vision model lookup.
    pub companion_choice: Option<Arc<dyn Fn(&str) -> Result<Option<BoundBotProviderModel>, String> + Send + Sync>>,
    /// Optional clock (ms).
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    /// Optional change notification callback.
    pub changed: Option<Arc<dyn Fn(&str) + Send + Sync>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredConfig {
    bot_id: String,
    routine_id: String,
    revision: String,
    selection: BotRoutineModelSelection,
    updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_mutation_id: Option<String>,
    bot_incarnation: String,
    routine_incarnation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    primary: Option<BotExecutionModelChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fallback: Option<BotExecutionModelChoice>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredReceipt {
    id: String,
    signature: String,
    expires_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredCostApproval {
    id: String,
    issued_at: i64,
    bot_incarnation: String,
    facts: BotCostApprovalFacts,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FinancialRoot {
    root: BotPeerRootBudget,
    bot_incarnation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredResponseEvidence {
    bot_incarnation: String,
    facts: BotProviderResponseFacts,
    dispatch: SpendingDispatchInput,
    observed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    financial_root: Option<FinancialRoot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retired: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reported_cost_usd: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredState {
    version: u8,
    configs: Vec<StoredConfig>,
    claims: Vec<BotExecutionClaim>,
    receipts: Vec<StoredReceipt>,
    #[serde(default)]
    cost_approvals: Vec<StoredCostApproval>,
    #[serde(default)]
    response_evidence: Vec<StoredResponseEvidence>,
}

impl Default for StoredState {
    fn default() -> Self {
        Self {
            version: 1,
            configs: Vec::new(),
            claims: Vec::new(),
            receipts: Vec::new(),
            cost_approvals: Vec::new(),
            response_evidence: Vec::new(),
        }
    }
}

fn choice_public(value: &BotExecutionModelChoice) -> BotRoutineModelChoice {
    BotRoutineModelChoice {
        provider_id: value.binding.provider_option.id.clone(),
        model_id: value.binding.model_option.id.clone(),
        thinking_level: value.thinking_level.clone(),
    }
}

fn prepared_choice_hash(
    identity: &BotRoutineModelIdentity,
    primary: &BotExecutionModelChoice,
    vision: Option<&BoundBotProviderModel>,
    fallback: Option<&BotExecutionModelChoice>,
) -> String {
    let route = |b: &BoundBotProviderModel| json!({ "provider": b.source_provider_id, "model": b.source_model_id });
    let choice = |c: &BotExecutionModelChoice| {
        json!({
            "provider": c.binding.source_provider_id,
            "model": c.binding.source_model_id,
            "thinkingLevel": c.thinking_level
        })
    };
    let payload = json!({
        "identity": identity,
        "primary": choice(primary),
        "vision": vision.map(route),
        "fallback": fallback.map(choice),
    });
    digest_json(&payload)
}

fn sorted_by_digest<T: Serialize>(mut values: Vec<T>) -> Vec<T> {
    let mut keyed: Vec<(String, T)> = values.drain(..).map(|v| (digest_json(&v), v)).collect();
    keyed.sort_by(|a, b| a.0.cmp(&b.0));
    keyed.into_iter().map(|(_, v)| v).collect()
}

/// Validate a `BotRoutineModelSave` command (`parseBotRoutineModelSave`).
pub fn parse_bot_routine_model_save(raw: &BotRoutineModelSave) -> Result<BotRoutineModelSave, String> {
    if serde_json::to_string(raw).map_or(true, |s| s.len() > BOT_ROUTINE_MODELS_MAX_MUTATION_BYTES) {
        return Err("Routine model change is too large.".into());
    }
    parse_bot_routine_model_id(&raw.bot_id)?;
    parse_bot_routine_model_id(&raw.routine_id)?;
    if !is_valid_uuid(&raw.mutation_id) {
        return Err("Invalid routine model mutation identity.".into());
    }
    parse_bot_routine_model_id(&raw.expected_revision)?;
    parse_bot_routine_model_id(&raw.catalog_revision)?;
    validate_selection(&raw.selection)?;
    Ok(raw.clone())
}

fn validate_choice(c: &BotRoutineModelChoice) -> Result<(), String> {
    parse_bot_routine_model_id(&c.provider_id)?;
    parse_bot_routine_model_id(&c.model_id)?;
    if !is_valid_thinking_level(&c.thinking_level) {
        return Err("Invalid routine thinking level.".into());
    }
    Ok(())
}

fn validate_selection(sel: &BotRoutineModelSelection) -> Result<(), String> {
    match sel {
        BotRoutineModelSelection::Inherit => Ok(()),
        BotRoutineModelSelection::Selected { primary, fallback } => {
            validate_choice(primary)?;
            if let Some(fb) = fallback {
                validate_choice(fb)?;
            }
            Ok(())
        }
    }
}

/// Validate a `BotRoutineModelCatalog` (`parseBotRoutineModelCatalog`).
pub fn parse_bot_routine_model_catalog(raw: &BotRoutineModelCatalog) -> Result<BotRoutineModelCatalog, String> {
    if serde_json::to_string(raw).map_or(true, |s| s.len() > BOT_ROUTINE_MODELS_MAX_PUBLIC_BYTES) {
        return Err("Routine model response is too large.".into());
    }
    parse_bot_routine_model_id(&raw.revision)?;
    if raw.providers.len() > 64 {
        return Err("Invalid routine model providers.".into());
    }
    let mut total_models = 0usize;
    let mut provider_ids = HashSet::new();
    for p in &raw.providers {
        parse_bot_routine_model_id(&p.id)?;
        if !is_valid_label(&p.label) {
            return Err("Invalid routine model label.".into());
        }
        if !provider_ids.insert(p.id.as_str()) {
            return Err("Duplicate routine providers.".into());
        }
        total_models += p.models.len();
        if total_models > 512 {
            return Err("Invalid routine model list.".into());
        }
        let mut model_ids = HashSet::new();
        for m in &p.models {
            parse_bot_routine_model_id(&m.id)?;
            if !is_valid_label(&m.label) {
                return Err("Invalid routine model label.".into());
            }
            if !model_ids.insert(m.id.as_str()) {
                return Err("Duplicate routine models.".into());
            }
            if m.thinking_levels.len() > 7 {
                return Err("Invalid supported thinking levels.".into());
            }
            let mut seen_lvls = HashSet::new();
            for lvl in &m.thinking_levels {
                if !is_valid_thinking_level(lvl) || !seen_lvls.insert(lvl.as_str()) {
                    return Err("Invalid supported thinking levels.".into());
                }
            }
        }
    }
    Ok(raw.clone())
}

/// Validate `BotRoutineModelRun` list (`parseBotRoutineModelRuns`).
pub fn parse_bot_routine_model_runs(raw: &[BotRoutineModelRun]) -> Result<Vec<BotRoutineModelRun>, String> {
    if serde_json::to_string(raw).map_or(true, |s| s.len() > BOT_ROUTINE_MODELS_MAX_PUBLIC_BYTES) {
        return Err("Routine model response is too large.".into());
    }
    if raw.len() > 64 {
        return Err("Invalid routine model runs.".into());
    }
    let mut run_ids = HashSet::new();
    for r in raw {
        parse_bot_routine_model_id(&r.run_id)?;
        if !run_ids.insert(r.run_id.as_str()) {
            return Err("Duplicate routine runs.".into());
        }
        if r.admitted_at < 0 {
            return Err("Invalid routine model timestamp.".into());
        }
        if !matches!(r.trigger_kind.as_str(), "scheduled" | "manual" | "event" | "retry" | "catch_up") {
            return Err("Invalid routine run identity.".into());
        }
        if let Some(ref sub) = r.submission_id
            && !is_valid_positive_int_str(sub)
        {
            return Err("Invalid routine run identity.".into());
        }
        if r.scheduled_for.is_some() && r.timezone.is_none() {
            return Err("Scheduled routine time requires its timezone.".into());
        }
        validate_choice(&r.model.chosen)?;
        validate_choice(&r.model.actual)?;
    }
    Ok(raw.to_vec())
}

/// Validate a `BotRoutineModelResult` (`parseBotRoutineModelResult`).
pub fn parse_bot_routine_model_result(raw: &BotRoutineModelResult) -> Result<BotRoutineModelResult, String> {
    if serde_json::to_string(raw).map_or(true, |s| s.len() > BOT_ROUTINE_MODELS_MAX_PUBLIC_BYTES) {
        return Err("Routine model response is too large.".into());
    }
    match raw {
        BotRoutineModelResult::Ok { ok, settings, mutation_id, .. } => {
            if !*ok || !is_valid_uuid(mutation_id) {
                return Err("Invalid routine model result.".into());
            }
            parse_bot_routine_model_id(&settings.bot_id)?;
            parse_bot_routine_model_id(&settings.routine_id)?;
            parse_bot_routine_model_id(&settings.revision)?;
            validate_selection(&settings.selection)?;
            Ok(raw.clone())
        }
        BotRoutineModelResult::Err { ok, code, error, .. } => {
            if *ok
                || !matches!(code.as_str(), "conflict" | "invalid" | "unavailable" | "not_found" | "history_full")
                || !is_valid_label(error)
            {
                return Err("Invalid routine model result.".into());
            }
            Ok(raw.clone())
        }
    }
}

/// Bot routine model service (`createBotRoutineModelService`).
#[derive(Clone)]
pub struct BotRoutineModelService {
    opts: Arc<BotRoutineModelServiceOptions>,
    store_lock: Arc<Mutex<()>>,
    revoked_bots: Arc<Mutex<HashSet<String>>>,
}

impl BotRoutineModelService {
    /// Construct a new routine model service.
    pub fn new(opts: BotRoutineModelServiceOptions) -> Self {
        Self {
            opts: Arc::new(opts),
            store_lock: Arc::new(Mutex::new(())),
            revoked_bots: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    fn now(&self) -> Result<i64, String> {
        let val = match &self.opts.now {
            Some(f) => f(),
            None => aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()),
        };
        if val < 0 {
            return Err("The routine model clock is invalid.".into());
        }
        Ok(val)
    }

    fn lifetime_current(lifetime: &BotRoutineModelLifetime) -> Result<(), String> {
        if lifetime.signal.aborted() {
            return Err("Operation aborted.".into());
        }
        (lifetime.assert_current)()?;
        if lifetime.signal.aborted() {
            return Err("Operation aborted.".into());
        }
        Ok(())
    }

    fn anchors(&self, bot_id: &str, routine_id: Option<&str>) -> Result<BotRoutineModelIdentity, String> {
        parse_bot_routine_model_id(bot_id)?;
        if let Some(rid) = routine_id {
            parse_bot_routine_model_id(rid)?;
        }
        if self.revoked_bots.lock().unwrap_or_else(|e| e.into_inner()).contains(bot_id) {
            return Err("This Bot is being deleted.".into());
        }
        let identity = (self.opts.identity)(bot_id, routine_id)?;
        if identity.bot_incarnation.is_empty()
            || (routine_id.is_some() && identity.routine_incarnation.as_deref().is_none_or(str::is_empty))
            || self.revoked_bots.lock().unwrap_or_else(|e| e.into_inner()).contains(bot_id)
        {
            return Err("This routine no longer exists.".into());
        }
        Ok(identity)
    }

    fn load(&self) -> Result<(StoredState, Option<String>), String> {
        let raw = self.opts.persistence.read()?;
        let Some(bytes) = raw else {
            return Ok((StoredState::default(), None));
        };
        if bytes.len() > BOT_ROUTINE_MODELS_MAX_STORAGE_BYTES {
            return Err("Unsafe routine model storage.".into());
        }
        let state: StoredState =
            serde_json::from_str(&bytes).map_err(|_| "Invalid routine model storage.".to_owned())?;
        if state.version != 1
            || state.configs.len() > 1024
            || state.claims.len() > 4096
            || state.receipts.len() > 512
            || state.cost_approvals.len() > 4096
            || state.response_evidence.len() > 4096
        {
            return Err("Invalid routine model storage.".into());
        }
        let mut seen_slots = HashSet::new();
        for ev in &state.response_evidence {
            if ev.bot_incarnation.is_empty()
                || (ev.retired == Some(false))
                || (ev.retired == Some(true) && ev.financial_root.is_none())
                || (ev.reported_cost_usd.is_some()
                    && (!ev.observed || !ev.reported_cost_usd.is_some_and(is_valid_reported_cost)))
            {
                return Err("Invalid saved response evidence.".into());
            }
            validate_response_facts(&ev.facts)?;
            let norm = normalize_spending_dispatch(&ev.dispatch)?;
            if ev.facts.dispatch_id != norm.dispatch_id || norm.owner.kind != "bot" || norm.owner.id != ev.facts.bot_id
            {
                return Err("The saved response evidence belongs to another dispatch.".into());
            }
            if !seen_slots.insert(digest_json(&ev.facts.slot())) {
                return Err("Duplicate saved response evidence.".into());
            }
        }
        let mut seen_approvals = HashSet::new();
        for ap in &state.cost_approvals {
            if ap.id.is_empty() || ap.issued_at < 0 || ap.bot_incarnation.is_empty() {
                return Err("Invalid saved cost approval.".into());
            }
            validate_cost_approval_facts(&ap.facts)?;
            if !seen_approvals.insert(ap.id.as_str()) {
                return Err("Duplicate saved cost approvals.".into());
            }
        }
        for cfg in &state.configs {
            parse_bot_routine_model_id(&cfg.bot_id)?;
            parse_bot_routine_model_id(&cfg.routine_id)?;
            parse_bot_routine_model_id(&cfg.revision)?;
            validate_selection(&cfg.selection)?;
            if cfg.bot_incarnation.is_empty() || cfg.routine_incarnation.is_empty() {
                return Err("Invalid routine model grant anchors.".into());
            }
            match &cfg.selection {
                BotRoutineModelSelection::Inherit => {
                    if cfg.primary.is_some() || cfg.fallback.is_some() {
                        return Err("The routine's public choice and private grant disagree.".into());
                    }
                }
                BotRoutineModelSelection::Selected { primary, fallback } => {
                    let Some(ref p) = cfg.primary else {
                        return Err("Invalid routine model grant anchors.".into());
                    };
                    if digest_json(primary) != digest_json(&choice_public(p))
                        || fallback.is_some() != cfg.fallback.is_some()
                        || fallback
                            .as_ref()
                            .zip(cfg.fallback.as_ref())
                            .is_some_and(|(a, b)| digest_json(a) != digest_json(&choice_public(b)))
                    {
                        return Err("The routine's public choice and private grant disagree.".into());
                    }
                }
            }
        }
        let mut seen_claims = HashSet::new();
        for cl in &state.claims {
            if cl.version != 1
                || cl.id.is_empty()
                || cl.bot_id.is_empty()
                || cl.request_id.is_empty()
                || cl.bot_incarnation.is_empty()
                || cl.admitted_at < 0
                || (cl.peer.is_none() && cl.root.bot_id != cl.bot_id)
                || (cl.actual != "primary" && cl.actual != "fallback")
                || (cl.actual == "fallback" && cl.fallback.is_none())
            {
                return Err("Invalid execution model claim.".into());
            }
            if cl.delivery_quiet == Some(false) {
                return Err("Invalid accepted notification preference.".into());
            }
            if let Some(ref peer) = cl.peer
                && (peer.recipient_bot_id != cl.bot_id || digest_json(&peer.root) != digest_json(&cl.root))
            {
                return Err("The peer claim has a different protected root.".into());
            }
            // Validate bindings via capability parser.
            let _ = parse_bound_bot_provider_model(&serde_json::to_value(&cl.primary.binding).unwrap_or(Value::Null))
                .map_err(|e| e.to_string())?;
            if !seen_claims.insert(cl.id.as_str()) {
                return Err("Invalid routine model receipts.".into());
            }
        }
        for rc in &state.receipts {
            if rc.id.is_empty() || !is_hex64(&rc.signature) || rc.expires_at < 0 {
                return Err("Invalid routine model receipts.".into());
            }
        }
        Ok((state, Some(bytes)))
    }

    fn save_state(
        &self,
        previous: Option<&str>,
        state: &StoredState,
        assert_current: &dyn Fn() -> Result<(), String>,
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        let next = serde_json::to_string(state).map_err(|e| e.to_string())?;
        let unobserved = state.response_evidence.iter().filter(|r| !r.observed).count();
        let unretired = state.response_evidence.iter().filter(|r| r.retired != Some(true)).count();
        if next.len() + unobserved * 48 + unretired * 16 > BOT_ROUTINE_MODELS_MAX_STORAGE_BYTES {
            return Err("Protected provider response storage is full. No prior evidence was discarded.".into());
        }
        self.opts.persistence.write(previous, &next, assert_current, is_current)
    }

    fn public_config(cfg: &StoredConfig) -> BotRoutineModelSettings {
        BotRoutineModelSettings {
            bot_id: cfg.bot_id.clone(),
            routine_id: cfg.routine_id.clone(),
            revision: cfg.revision.clone(),
            selection: cfg.selection.clone(),
            updated_at: cfg.updated_at,
            last_mutation_id: cfg.last_mutation_id.clone(),
        }
    }

    fn current_config(
        state: &StoredState,
        bot_id: &str,
        routine_id: &str,
        identity: &BotRoutineModelIdentity,
    ) -> StoredConfig {
        let r_inc = identity.routine_incarnation.as_deref().unwrap_or("");
        state
            .configs
            .iter()
            .find(|c| {
                c.bot_id == bot_id
                    && c.routine_id == routine_id
                    && c.bot_incarnation == identity.bot_incarnation
                    && c.routine_incarnation == r_inc
            })
            .cloned()
            .unwrap_or_else(|| {
                let rev = format!(
                    "inherit_{}",
                    digest_json(&json!({
                        "botId": bot_id,
                        "routineId": routine_id,
                        "botIncarnation": identity.bot_incarnation,
                        "routineIncarnation": identity.routine_incarnation,
                    }))
                );
                StoredConfig {
                    bot_id: bot_id.to_owned(),
                    routine_id: routine_id.to_owned(),
                    revision: rev,
                    selection: BotRoutineModelSelection::Inherit,
                    updated_at: 0,
                    last_mutation_id: None,
                    bot_incarnation: identity.bot_incarnation.clone(),
                    routine_incarnation: r_inc.to_owned(),
                    primary: None,
                    fallback: None,
                }
            })
    }

    fn bind_choice(
        &self,
        choice: &BotRoutineModelChoice,
        snapshot: &BotCapabilityCatalogSnapshot,
    ) -> Result<BotExecutionModelChoice, BotRoutineModelError> {
        let binding = bind_bot_provider_model(&BindBotProviderModelInput {
            provider_id: &choice.provider_id,
            model_id: &choice.model_id,
            catalog_revision: &snapshot.catalog.revision,
            snapshot,
            require_images: Some(false),
        })
        .map_err(|e| BotRoutineModelError::Other(e.to_string()))?;
        let levels = (self.opts.supported_thinking_levels)(&binding.source_provider_id, &binding.source_model_id)
            .map_err(BotRoutineModelError::Other)?;
        if !levels.iter().any(|l| l == &choice.thinking_level) {
            return Err(BotRoutineModelError::Selection(
                "This model does not support the selected thinking level.".into(),
            ));
        }
        Ok(BotExecutionModelChoice { binding, thinking_level: choice.thinking_level.clone() })
    }

    fn inherited_choice(&self, bot_id: &str) -> Result<BotExecutionModelChoice, String> {
        let choice = (self.opts.default_choice)(bot_id)?;
        let Ok(levels) =
            (self.opts.supported_thinking_levels)(&choice.binding.source_provider_id, &choice.binding.source_model_id)
        else {
            return Ok(choice);
        };
        if levels.iter().any(|l| l == &choice.thinking_level) {
            return Ok(choice);
        }
        let clamped = effective_bot_thinking_level_owned(&levels, &choice.thinking_level)
            .unwrap_or_else(|| choice.thinking_level.clone());
        Ok(BotExecutionModelChoice { binding: choice.binding, thinking_level: clamped })
    }

    /// Read current routine model settings (`read`).
    pub fn read(&self, bot_id: &str, routine_id: &str) -> Result<BotRoutineModelSettings, String> {
        let _guard = self.store_lock.lock().unwrap_or_else(|e| e.into_inner());
        let identity = self.anchors(bot_id, Some(routine_id))?;
        let (state, _) = self.load()?;
        Ok(Self::public_config(&Self::current_config(&state, bot_id, routine_id, &identity)))
    }

    /// Build the routine model catalog (`catalog`).
    pub fn catalog(&self, bot_id: &str, routine_id: &str) -> Result<BotRoutineModelCatalog, String> {
        let identity = self.anchors(bot_id, Some(routine_id))?;
        let (state, _) = self.load()?;
        let cfg = Self::current_config(&state, bot_id, routine_id, &identity);
        let retained: Vec<(String, String)> = [cfg.primary.as_ref(), cfg.fallback.as_ref()]
            .into_iter()
            .flatten()
            .map(|c| (c.binding.source_provider_id.clone(), c.binding.source_model_id.clone()))
            .collect();
        let snapshot = (self.opts.snapshot)(&retained)?;
        let mut providers: Vec<BotRoutineModelProvider> = snapshot
            .resources
            .providers
            .iter()
            .map(|p| {
                let models = p
                    .models
                    .iter()
                    .map(|m| {
                        let (thinking_levels, available) =
                            match (self.opts.supported_thinking_levels)(&p.source_id, &m.source_id) {
                                Ok(lvls) => (lvls, m.option.available),
                                Err(_) => (Vec::new(), false),
                            };
                        BotRoutineModelOption {
                            id: m.option.id.clone(),
                            label: m.option.label.clone(),
                            available,
                            supports_images: m.option.supports_images == Some(true),
                            thinking_levels,
                        }
                    })
                    .collect();
                BotRoutineModelProvider {
                    id: p.option.id.clone(),
                    label: p.option.label.clone(),
                    available: p.option.available,
                    models,
                }
            })
            .collect();
        for retained_choice in [cfg.primary.as_ref(), cfg.fallback.as_ref()].into_iter().flatten() {
            let pid = &retained_choice.binding.provider_option.id;
            let mid = &retained_choice.binding.model_option.id;
            let pos = providers.iter().position(|p| &p.id == pid);
            let idx = match pos {
                Some(i) => i,
                None => {
                    providers.insert(
                        0,
                        BotRoutineModelProvider {
                            id: pid.clone(),
                            label: retained_choice.binding.provider_option.label.clone(),
                            available: false,
                            models: Vec::new(),
                        },
                    );
                    0
                }
            };
            if !providers[idx].models.iter().any(|m| &m.id == mid) {
                providers[idx].models.insert(
                    0,
                    BotRoutineModelOption {
                        id: mid.clone(),
                        label: retained_choice.binding.model_option.label.clone(),
                        available: false,
                        supports_images: retained_choice.binding.model_option.supports_images == Some(true),
                        thinking_levels: vec![retained_choice.thinking_level.clone()],
                    },
                );
            }
        }
        let retained_ids: HashSet<&str> = [cfg.primary.as_ref(), cfg.fallback.as_ref()]
            .into_iter()
            .flatten()
            .map(|c| c.binding.model_option.id.as_str())
            .collect();
        while providers.iter().map(|p| p.models.len()).sum::<usize>() > 512 {
            let Some(p_idx) =
                providers.iter().rposition(|p| p.models.iter().any(|m| !retained_ids.contains(m.id.as_str())))
            else {
                return Err("Too many retained routine choices.".into());
            };
            if let Some(m_idx) = providers[p_idx].models.iter().rposition(|m| !retained_ids.contains(m.id.as_str())) {
                providers[p_idx].models.remove(m_idx);
            }
        }
        while providers.len() > 64 {
            let Some(p_idx) =
                providers.iter().rposition(|p| !p.models.iter().any(|m| retained_ids.contains(m.id.as_str())))
            else {
                return Err("Too many retained routine providers.".into());
            };
            providers.remove(p_idx);
        }
        Ok(BotRoutineModelCatalog { revision: snapshot.catalog.revision, providers })
    }

    /// Save routine model settings with idempotent receipt replay (`save`).
    pub fn save(&self, raw: &BotRoutineModelSave, lifetime: &BotRoutineModelLifetime) -> BotRoutineModelResult {
        let input = match parse_bot_routine_model_save(raw) {
            Ok(v) => v,
            Err(_) => {
                return BotRoutineModelResult::Err {
                    ok: false,
                    code: "invalid".into(),
                    error: "Review the routine's model selection.".into(),
                    settings: None,
                };
            }
        };
        let _guard = self.store_lock.lock().unwrap_or_else(|e| e.into_inner());
        let run = || -> Result<BotRoutineModelResult, BotRoutineModelError> {
            Self::lifetime_current(lifetime)?;
            let identity = self.anchors(&input.bot_id, Some(&input.routine_id))?;
            let (mut state, prev) = self.load()?;
            let cfg = Self::current_config(&state, &input.bot_id, &input.routine_id, &identity);
            let signature = digest_json(&input);
            if let Some(rc) = state.receipts.iter().find(|r| r.id == input.mutation_id) {
                return Ok(if rc.signature == signature {
                    BotRoutineModelResult::Ok {
                        ok: true,
                        settings: Self::public_config(&cfg),
                        mutation_id: input.mutation_id.clone(),
                        replayed: true,
                    }
                } else {
                    BotRoutineModelResult::Err {
                        ok: false,
                        code: "conflict".into(),
                        error: "This action identity was already used for another change.".into(),
                        settings: Some(Self::public_config(&cfg)),
                    }
                });
            }
            if cfg.revision != input.expected_revision {
                return Ok(BotRoutineModelResult::Err {
                    ok: false,
                    code: "conflict".into(),
                    error: "The routine's model settings changed. Review them and try again.".into(),
                    settings: Some(Self::public_config(&cfg)),
                });
            }
            let now = self.now()?;
            state.receipts.retain(|r| r.expires_at > now);
            if state.receipts.len() >= 512 {
                return Ok(BotRoutineModelResult::Err {
                    ok: false,
                    code: "history_full".into(),
                    error: "Recent routine changes are still protected. Try again later.".into(),
                    settings: None,
                });
            }
            let retained: Vec<(String, String)> = [cfg.primary.as_ref(), cfg.fallback.as_ref()]
                .into_iter()
                .flatten()
                .map(|c| (c.binding.source_provider_id.clone(), c.binding.source_model_id.clone()))
                .collect();
            let snapshot = (self.opts.snapshot)(&retained)?;
            Self::lifetime_current(lifetime)?;
            if snapshot.catalog.revision != input.catalog_revision {
                return Ok(BotRoutineModelResult::Err {
                    ok: false,
                    code: "conflict".into(),
                    error: "Model choices changed. Refresh the choices and try again.".into(),
                    settings: Some(Self::public_config(&cfg)),
                });
            }
            let (primary, fallback) = match &input.selection {
                BotRoutineModelSelection::Inherit => (None, None),
                BotRoutineModelSelection::Selected { primary, fallback } => {
                    let p = self.bind_choice(primary, &snapshot)?;
                    let fb = match fallback {
                        Some(f) => Some(self.bind_choice(f, &snapshot)?),
                        None => None,
                    };
                    (Some(p), fb)
                }
            };
            let next = StoredConfig {
                bot_id: cfg.bot_id.clone(),
                routine_id: cfg.routine_id.clone(),
                revision: random_uuid_v4(),
                selection: input.selection.clone(),
                updated_at: now,
                last_mutation_id: Some(input.mutation_id.clone()),
                bot_incarnation: cfg.bot_incarnation.clone(),
                routine_incarnation: cfg.routine_incarnation.clone(),
                primary,
                fallback,
            };
            state.configs.retain(|c| !(c.bot_id == input.bot_id && c.routine_id == input.routine_id));
            state.configs.push(next.clone());
            state.receipts.push(StoredReceipt {
                id: input.mutation_id.clone(),
                signature,
                expires_at: now + 86_400_000,
            });
            let check_current = || -> Result<(), String> {
                Self::lifetime_current(lifetime)?;
                let actual = self.anchors(&input.bot_id, Some(&input.routine_id))?;
                if actual != identity {
                    return Err("Routine ownership changed.".into());
                }
                Ok(())
            };
            self.save_state(prev.as_deref(), &state, &check_current, &|| !lifetime.signal.aborted())?;
            check_current()?;
            if let Some(ref cb) = self.opts.changed {
                cb(&input.bot_id);
            }
            Ok(BotRoutineModelResult::Ok {
                ok: true,
                settings: Self::public_config(&next),
                mutation_id: input.mutation_id,
                replayed: false,
            })
        };
        match run() {
            Ok(res) => res,
            Err(BotRoutineModelError::Selection(msg)) => {
                BotRoutineModelResult::Err { ok: false, code: "invalid".into(), error: msg, settings: None }
            }
            Err(_) => BotRoutineModelResult::Err {
                ok: false,
                code: "unavailable".into(),
                error: "The model change could not be confirmed. Retry this same action to check its outcome.".into(),
                settings: None,
            },
        }
    }

    /// Deny-only fingerprint for event preparation (`prepareRoutineClaim`).
    pub fn prepare_routine_claim(&self, bot_id: &str, routine_id: &str) -> Result<String, String> {
        let _guard = self.store_lock.lock().unwrap_or_else(|e| e.into_inner());
        let (state, _) = self.load()?;
        let identity = self.anchors(bot_id, Some(routine_id))?;
        let cfg = Self::current_config(&state, bot_id, routine_id, &identity);
        let primary = match &cfg.selection {
            BotRoutineModelSelection::Selected { .. } => {
                cfg.primary.clone().ok_or("Missing selected routine primary.")?
            }
            BotRoutineModelSelection::Inherit => self.inherited_choice(bot_id)?,
        };
        let vision = match &self.opts.companion_choice {
            Some(f) => f(bot_id)?,
            None => None,
        };
        Ok(prepared_choice_hash(&identity, &primary, vision.as_ref(), cfg.fallback.as_ref()))
    }

    /// Claim and freeze execution model authority (`claim`).
    pub fn claim(&self, bot_id: &str, input: &BotRoutineClaimInput) -> Result<BotExecutionClaim, BotRoutineModelError> {
        parse_bot_routine_model_id(&input.request_id)?;
        let peer = match &input.peer_origin {
            Some(origin) => Some(inspect_bot_peer_input_origin(origin)?),
            None => None,
        };
        if let Some(ref p) = peer {
            if p.bot_id != bot_id
                || p.request_id != input.request_id
                || input.routine_origin.is_some()
                || input.retry_of.is_some()
            {
                return Err(BotRoutineModelError::Other("Peer execution requires its exact host delivery.".into()));
            }
            (p.assert_current)()?;
        }
        let _guard = self.store_lock.lock().unwrap_or_else(|e| e.into_inner());
        let (mut state, prev) = self.load()?;
        let resumed = peer.as_ref().and_then(|p| p.model_from.as_ref()).and_then(|mf| {
            state
                .claims
                .iter()
                .find(|r| r.bot_id == bot_id && r.id == mf.claim_id && r.request_id == mf.request_id)
                .cloned()
        });
        if let Some(ref p) = peer
            && p.binding.kind == "return"
        {
            let valid = resumed.as_ref().is_some_and(|r| {
                p.model_from.as_ref().is_some_and(|mf| mf.bot_id == bot_id)
                    && digest_json(&bot_execution_root_budget(r)) == digest_json(&p.binding.root)
            });
            if !valid {
                return Err(BotRoutineModelError::Other(
                    "The peer return has no original frozen execution choice.".into(),
                ));
            }
        }
        let routine_id = resumed
            .as_ref()
            .and_then(|r| r.routine_id.as_deref())
            .or_else(|| input.routine_origin.as_ref().map(|o| o.routine_id.as_str()));
        let identity = self.anchors(bot_id, routine_id)?;
        if let Some(ref r) = resumed
            && (r.bot_incarnation != identity.bot_incarnation || r.routine_incarnation != identity.routine_incarnation)
        {
            return Err(BotRoutineModelError::Other("The original peer execution owner changed.".into()));
        }
        // Peer work started by a watch keeps that watch's boundary.
        let connector_restriction = peer
            .as_ref()
            .and_then(|p| p.binding.watch.as_ref().map(|watch| watch.restriction.clone()))
            .or_else(|| input.connector_restriction.clone());
        let connector_server_id =
            peer.as_ref()
                .and_then(|p| {
                    p.binding.watch.as_ref().and_then(|w| {
                        w.restriction.pointer("/binding/serverId").and_then(Value::as_str).map(str::to_owned)
                    })
                })
                .or_else(|| input.connector_server_id.clone());
        if let Some(existing) = state.claims.iter().find(|r| {
            r.bot_id == bot_id && r.request_id == input.request_id && r.bot_incarnation == identity.bot_incarnation
        }) {
            if existing.routine_id.as_deref() != routine_id
                || existing.connector_server_id != connector_server_id
                || digest_json(&existing.connector_restriction) != digest_json(&connector_restriction)
                || digest_json(&existing.peer) != digest_json(&peer.as_ref().map(|p| &p.binding))
            {
                return Err(BotRoutineModelError::Other("This admitted request has different execution facts.".into()));
            }
            if let Some(ref p) = peer {
                (p.assert_current)()?;
            }
            return Ok(existing.clone());
        }
        if state.claims.len() >= 4096 {
            return Err(BotRoutineModelError::Other(
                "Saved execution choices are full. No admitted work was discarded.".into(),
            ));
        }
        let cfg = input.routine_origin.as_ref().map(|o| Self::current_config(&state, bot_id, &o.routine_id, &identity));
        let original = input.retry_of.as_ref().and_then(|retry_id| {
            state
                .claims
                .iter()
                .find(|r| {
                    r.bot_id == bot_id
                        && &r.request_id == retry_id
                        && r.routine_id.as_deref() == input.routine_origin.as_ref().map(|o| o.routine_id.as_str())
                        && r.bot_incarnation == identity.bot_incarnation
                        && r.routine_incarnation == identity.routine_incarnation
                })
                .cloned()
        });
        if input.retry_of.is_some()
            && (original.is_none() || input.routine_origin.as_ref().map(|o| o.kind.as_str()) != Some("retry"))
        {
            return Err(BotRoutineModelError::Other("The retry has no original accepted model binding.".into()));
        }
        let primary = if let Some(ref r) = resumed {
            if r.actual == "fallback" {
                r.fallback.clone().ok_or("Missing resumed fallback.")?
            } else {
                r.primary.clone()
            }
        } else if let Some(ref orig) = original {
            orig.primary.clone()
        } else if let Some(ref c) = cfg {
            match &c.selection {
                BotRoutineModelSelection::Selected { .. } => {
                    c.primary.clone().ok_or("Missing selected routine primary.")?
                }
                BotRoutineModelSelection::Inherit => self.inherited_choice(bot_id)?,
            }
        } else {
            self.inherited_choice(bot_id)?
        };
        let vision = if let Some(ref r) = resumed {
            r.vision.clone()
        } else if let Some(ref orig) = original {
            orig.vision.clone()
        } else if let Some(ref f) = self.opts.companion_choice {
            f(bot_id)?
        } else {
            None
        };
        let fallback = if resumed.is_some() {
            None
        } else if let Some(ref orig) = original {
            orig.fallback.clone()
        } else {
            cfg.as_ref().and_then(|c| c.fallback.clone())
        };
        let delivery_quiet = if let Some(ref r) = resumed {
            r.delivery_quiet
        } else if let Some(ref orig) = original {
            orig.delivery_quiet
        } else if let (Some(ro), Some(dq)) = (&input.routine_origin, &self.opts.delivery_quiet) {
            if dq(bot_id, &ro.routine_id)? { Some(true) } else { None }
        } else {
            None
        };
        if let Some(ref expected_hash) = input.expected_choice_hash
            && (!is_hex64(expected_hash)
                || peer.is_some()
                || original.is_some()
                || prepared_choice_hash(&identity, &primary, vision.as_ref(), fallback.as_ref()) != *expected_hash)
        {
            return Err(BotRoutineModelError::PreparationChanged);
        }
        let root = if let Some(ref p) = peer {
            p.binding.root.clone()
        } else if let Some(ref orig) = original {
            orig.root.clone()
        } else {
            BotPeerRootBudget {
                bot_id: bot_id.to_owned(),
                request_id: input.request_id.clone(),
                routine_run_id: cfg.as_ref().map(|_| input.request_id.clone()),
            }
        };
        let next = BotExecutionClaim {
            version: 1,
            id: random_uuid_v4(),
            bot_id: bot_id.to_owned(),
            request_id: input.request_id.clone(),
            bot_incarnation: identity.bot_incarnation.clone(),
            routine_id: resumed
                .as_ref()
                .and_then(|r| r.routine_id.clone())
                .or_else(|| cfg.as_ref().map(|c| c.routine_id.clone())),
            routine_incarnation: identity.routine_incarnation.clone(),
            config_revision: resumed.as_ref().and_then(|r| r.config_revision.clone()).or_else(|| {
                cfg.as_ref().map(|c| {
                    original.as_ref().and_then(|o| o.config_revision.clone()).unwrap_or_else(|| c.revision.clone())
                })
            }),
            primary,
            fallback,
            vision,
            actual: if resumed.is_some() {
                "primary".into()
            } else {
                original.as_ref().map_or_else(|| "primary".into(), |o| o.actual.clone())
            },
            fallback_reason: if resumed.is_some() {
                None
            } else {
                original.as_ref().and_then(|o| o.fallback_reason.clone())
            },
            admitted_at: self.now()?,
            started_at: None,
            submission_id: None,
            scheduled_for: input.scheduled_for,
            timezone: input.timezone.clone(),
            trigger_kind: if resumed.as_ref().and_then(|r| r.routine_id.as_ref()).is_some() {
                None
            } else {
                input.routine_origin.as_ref().map(|o| o.kind.clone())
            },
            connector_server_id: original.as_ref().and_then(|o| o.connector_server_id.clone()).or(connector_server_id),
            connector_restriction: original
                .as_ref()
                .and_then(|o| o.connector_restriction.clone())
                .or(connector_restriction),
            root,
            peer: peer.as_ref().map(|p| p.binding.clone()),
            peer_root: None,
            delivery_quiet,
        };
        state.claims.push(next.clone());
        self.save_state(
            prev.as_deref(),
            &state,
            &|| {
                if let Some(ref p) = peer {
                    (p.assert_current)()?;
                }
                if self.anchors(bot_id, next.routine_id.as_deref())? != identity {
                    return Err("Execution ownership changed.".into());
                }
                Ok(())
            },
            &|| true,
        )?;
        Ok(next)
    }

    /// Read a claim by `(bot_id, claim_id, request_id)` (`getClaim`).
    pub fn get_claim(&self, bot_id: &str, claim_id: &str, request_id: &str) -> Result<BotExecutionClaim, String> {
        let (state, _) = self.load()?;
        let claim = state
            .claims
            .iter()
            .find(|r| r.id == claim_id && r.bot_id == bot_id && r.request_id == request_id)
            .cloned()
            .ok_or_else(|| "This execution's model binding is unavailable.".to_owned())?;
        let identity = self.anchors(bot_id, claim.routine_id.as_deref())?;
        if identity.bot_incarnation != claim.bot_incarnation
            || identity.routine_incarnation != claim.routine_incarnation
        {
            return Err("This execution's owner changed.".into());
        }
        Ok(claim)
    }

    /// Look up a claim by `(bot_id, request_id)` (`claimByRequest`).
    pub fn claim_by_request(&self, bot_id: &str, request_id: &str) -> Result<Option<BotExecutionClaim>, String> {
        let (state, _) = self.load()?;
        let identity = self.anchors(bot_id, None)?;
        let Some(claim) = state.claims.iter().find(|r| {
            r.bot_id == bot_id && r.request_id == request_id && r.bot_incarnation == identity.bot_incarnation
        }) else {
            return Ok(None);
        };
        Ok(Some(self.get_claim(bot_id, &claim.id, &claim.request_id)?))
    }

    /// Mint an unforgeable host grant for an execution claim (`grant`).
    pub fn grant(
        &self,
        bot_id: &str,
        claim_id: &str,
        request_id: &str,
    ) -> Result<BotRoutineModelGrant, BotRoutineModelError> {
        let claim = self.get_claim(bot_id, claim_id, request_id)?;
        let selected = if claim.actual == "fallback" {
            claim.fallback.clone().ok_or("Missing fallback.")?
        } else {
            claim.primary.clone()
        };
        let svc = self.clone();
        let bot_id_s = bot_id.to_owned();
        let claim_id_s = claim_id.to_owned();
        let request_id_s = request_id.to_owned();
        let claim_clone = claim.clone();
        let selected_clone = selected.clone();
        let assert_current_fn: Arc<dyn Fn() -> Result<(), BotRoutineModelError> + Send + Sync> = Arc::new(move || {
            let actual = svc.get_claim(&bot_id_s, &claim_id_s, &request_id_s)?;
            if digest_json(&actual.primary) != digest_json(&claim_clone.primary) || actual.actual != claim_clone.actual
            {
                return Err(BotRoutineModelError::Other("Execution model authority changed.".into()));
            }
            let snapshot = (svc.opts.snapshot)(&[(
                selected_clone.binding.source_provider_id.clone(),
                selected_clone.binding.source_model_id.clone(),
            )])?;
            if let Some(provider) =
                snapshot.resources.providers.iter().find(|p| p.source_id == selected_clone.binding.source_provider_id)
                && provider.exact_fingerprint == selected_clone.binding.provider_exact_fingerprint
                && provider.option.available
                && !provider
                    .models
                    .iter()
                    .any(|m| m.source_id == selected_clone.binding.source_model_id && m.option.available)
            {
                return Err(BotRoutineModelError::Unavailable {
                    reason: "model_unavailable".into(),
                    message: "This routine's selected model is unavailable. Review its Model settings.".into(),
                });
            }
            assert_bound_bot_provider_model_current(&selected_clone.binding, &snapshot)
                .map_err(|e| BotRoutineModelError::Other(e.to_string()))?;
            Ok(())
        });
        (assert_current_fn)()?;
        let proof = BotRoutineModelGrantProof { claim, binding: selected.binding, assert_current_fn };
        Ok(BotRoutineModelGrant { claim_id: claim_id.to_owned(), proof: Some(Arc::new(proof)) })
    }

    fn update_claim(
        &self,
        bot_id: &str,
        id: &str,
        update: impl FnOnce(&mut BotExecutionClaim) -> Result<(), String>,
    ) -> Result<(), String> {
        let _guard = self.store_lock.lock().unwrap_or_else(|e| e.into_inner());
        let (mut state, prev) = self.load()?;
        let Some(claim) = state.claims.iter_mut().find(|r| r.bot_id == bot_id && r.id == id) else {
            return Err("Execution model binding disappeared.".into());
        };
        let routine_id = claim.routine_id.clone();
        let before = self.anchors(bot_id, routine_id.as_deref())?;
        if before.bot_incarnation != claim.bot_incarnation || before.routine_incarnation != claim.routine_incarnation {
            return Err("Execution owner changed.".into());
        }
        update(claim)?;
        self.save_state(
            prev.as_deref(),
            &state,
            &|| {
                if self.anchors(bot_id, routine_id.as_deref())? != before {
                    return Err("Execution owner changed.".into());
                }
                Ok(())
            },
            &|| true,
        )
    }

    fn approval_owners(&self, state: &StoredState, facts: &BotCostApprovalFacts) -> Result<String, String> {
        let mut incarnation = String::new();
        for id in [&facts.source_claim_id, &facts.owner_claim_id] {
            let Some(claim) = state.claims.iter().find(|r| r.bot_id == facts.bot_id && &r.id == id) else {
                return Err("The cost approval has no protected execution owner.".into());
            };
            if id == &facts.source_claim_id && claim.request_id != facts.source_request_id {
                return Err("The cost approval has no protected execution owner.".into());
            }
            let current = self.anchors(&facts.bot_id, claim.routine_id.as_deref())?;
            if current.bot_incarnation != claim.bot_incarnation
                || current.routine_incarnation != claim.routine_incarnation
            {
                return Err("The cost approval owner changed.".into());
            }
            incarnation = current.bot_incarnation;
        }
        Ok(incarnation)
    }

    fn response_owner(
        &self,
        state: &StoredState,
        facts: &BotProviderResponseFacts,
    ) -> Result<BotExecutionClaim, String> {
        let Some(claim) = state
            .claims
            .iter()
            .find(|r| r.bot_id == facts.bot_id && r.id == facts.claim_id && r.request_id == facts.request_id)
        else {
            return Err("The provider response has no current protected Bot owner.".into());
        };
        if self.anchors(&facts.bot_id, None)?.bot_incarnation != claim.bot_incarnation {
            return Err("The provider response has no current protected Bot owner.".into());
        }
        Ok(claim.clone())
    }

    fn assert_response_dispatch(
        claim: &BotExecutionClaim,
        facts: &BotProviderResponseFacts,
        dispatch: &SpendingDispatchInput,
    ) -> Result<(), String> {
        let owner = bot_execution_budget_owner(claim);
        let selected = if claim.actual == "fallback" {
            claim.fallback.as_ref().ok_or("Missing fallback.")?
        } else {
            &claim.primary
        };
        let model_matches = [Some(&selected.binding), claim.vision.as_ref()]
            .into_iter()
            .flatten()
            .any(|b| b.source_provider_id == dispatch.provider_id && b.source_model_id == dispatch.model_id);
        if dispatch.dispatch_id != facts.dispatch_id
            || digest_json(&dispatch.owner) != digest_json(&owner)
            || !model_matches
        {
            return Err("The provider response does not match its admitted dispatch owner and model.".into());
        }
        Ok(())
    }

    fn financial_root(state: &StoredState, claim: &BotExecutionClaim) -> Result<FinancialRoot, String> {
        let root = bot_execution_root_budget(claim);
        let root_digest = digest_json(&root);
        let Some(owner) = state.claims.iter().find(|r| {
            r.bot_id == root.bot_id
                && r.request_id == root.request_id
                && digest_json(&bot_execution_root_budget(r)) == root_digest
        }) else {
            return Err("The provider reservation has no protected original root.".into());
        };
        Ok(FinancialRoot { root, bot_incarnation: owner.bot_incarnation.clone() })
    }

    fn assert_reserved_financial_owner(state: &StoredState, evidence: &StoredResponseEvidence) -> Result<(), String> {
        if evidence.retired == Some(true) {
            return Ok(());
        }
        let Some(claim) = state.claims.iter().find(|r| {
            r.bot_id == evidence.facts.bot_id
                && r.id == evidence.facts.claim_id
                && r.request_id == evidence.facts.request_id
                && r.bot_incarnation == evidence.bot_incarnation
        }) else {
            return Err("The provider response has no original protected financial owner.".into());
        };
        Self::assert_response_dispatch(claim, &evidence.facts, &evidence.dispatch)
    }

    fn financial_evidence_owner(&self, state: &StoredState, evidence: &StoredResponseEvidence) -> Result<(), String> {
        if evidence.retired == Some(true) {
            return Ok(());
        }
        let claim = self.response_owner(state, &evidence.facts)?;
        if claim.bot_incarnation != evidence.bot_incarnation {
            return Err("The provider response owner changed.".into());
        }
        Ok(())
    }

    /// Check whether a provider response was observed for a live Bot (`observedResponse`).
    pub fn observed_response(
        &self,
        bot_id: &str,
        claim_id: &str,
        task_id: &str,
        response_digest: &str,
    ) -> Result<bool, String> {
        let (state, _) = self.load()?;
        let Some(ev) = state.response_evidence.iter().find(|r| {
            r.observed
                && r.facts.bot_id == bot_id
                && r.facts.claim_id == claim_id
                && r.facts.task_id == task_id
                && r.facts.response_digest == response_digest
        }) else {
            return Ok(false);
        };
        if ev.retired == Some(true) {
            return Ok(false);
        }
        Ok(self.response_owner(&state, &ev.facts)?.bot_incarnation == ev.bot_incarnation)
    }

    /// Write-once reserve a peer root expiry (`reservePeerRoot`).
    pub fn reserve_peer_root(
        &self,
        bot_id: &str,
        claim_id: &str,
        request_id: &str,
    ) -> Result<BotPeerRootExpiry, String> {
        let _guard = self.store_lock.lock().unwrap_or_else(|e| e.into_inner());
        let (mut state, prev) = self.load()?;
        let Some(source) =
            state.claims.iter().find(|r| r.bot_id == bot_id && r.id == claim_id && r.request_id == request_id).cloned()
        else {
            return Err("The peer source has no protected execution claim.".into());
        };
        let identity = self.anchors(bot_id, source.routine_id.as_deref())?;
        if identity.bot_incarnation != source.bot_incarnation
            || identity.routine_incarnation != source.routine_incarnation
        {
            return Err("The peer source owner changed.".into());
        }
        if let Some(ref peer) = source.peer {
            return Ok(BotPeerRootExpiry { id: peer.root_id.clone(), expires_at: peer.expires_at });
        }
        let Some(root_idx) = state.claims.iter().position(|r| {
            r.bot_id == source.root.bot_id
                && r.request_id == source.root.request_id
                && r.bot_incarnation == source.bot_incarnation
        }) else {
            return Err("The original peer budget root disappeared.".into());
        };
        if let Some(ref existing) = state.claims[root_idx].peer_root {
            return Ok(existing.clone());
        }
        let expiry = BotPeerRootExpiry { id: random_uuid_v4(), expires_at: self.now()? + 86_400_000 };
        state.claims[root_idx].peer_root = Some(expiry.clone());
        self.save_state(
            prev.as_deref(),
            &state,
            &|| {
                if self.anchors(bot_id, source.routine_id.as_deref())?.bot_incarnation != identity.bot_incarnation {
                    return Err("The peer source owner changed.".into());
                }
                Ok(())
            },
            &|| true,
        )?;
        Ok(expiry)
    }

    /// Reserve protected response evidence before provider dispatch (`reserveResponseEvidence`).
    pub fn reserve_response_evidence(
        &self,
        raw: &BotProviderResponseSlot,
        input: &SpendingDispatchInput,
    ) -> Result<(), String> {
        let _guard = self.store_lock.lock().unwrap_or_else(|e| e.into_inner());
        let facts = BotProviderResponseFacts {
            version: raw.version,
            bot_id: raw.bot_id.clone(),
            claim_id: raw.claim_id.clone(),
            request_id: raw.request_id.clone(),
            task_id: raw.task_id.clone(),
            scope_id: raw.scope_id.clone(),
            memo_key: raw.memo_key.clone(),
            dispatch_id: raw.dispatch_id.clone(),
            envelope_digest: "0".repeat(64),
            response_digest: "0".repeat(64),
        };
        validate_response_facts(&facts)?;
        let dispatch = normalize_spending_dispatch(input)?;
        let (mut state, prev) = self.load()?;
        let claim = self.response_owner(&state, &facts)?;
        Self::assert_response_dispatch(&claim, &facts, &dispatch)?;
        let slot_digest = digest_json(&facts.slot());
        if let Some(existing) = state.response_evidence.iter().find(|r| digest_json(&r.facts.slot()) == slot_digest) {
            if digest_json(&existing.dispatch) != digest_json(&dispatch) || existing.retired == Some(true) {
                return Err("This response reservation belongs to another dispatch.".into());
            }
            if existing.observed {
                return Err("This provider response was already observed, but its saved body is unavailable. Dismiss this task and send a new request.".into());
            }
            return Ok(());
        }
        if state.response_evidence.len() >= 4096 {
            return Err("Protected provider response history is full. No prior evidence was discarded.".into());
        }
        let fin_root = Self::financial_root(&state, &claim)?;
        state.response_evidence.push(StoredResponseEvidence {
            bot_incarnation: claim.bot_incarnation.clone(),
            facts: facts.clone(),
            dispatch,
            observed: false,
            financial_root: Some(fin_root),
            retired: None,
            reported_cost_usd: None,
        });
        let encoded = serde_json::to_string(&state).map_err(|e| e.to_string())?;
        if encoded.len() > BOT_ROUTINE_MODELS_MAX_STORAGE_BYTES {
            return Err("Protected provider response storage is full. No request was sent.".into());
        }
        self.save_state(
            prev.as_deref(),
            &state,
            &|| {
                let _ = self.response_owner(&state, &facts)?;
                Ok(())
            },
            &|| true,
        )
    }

    /// Seal an observed provider response (`recordResponseEvidence`).
    pub fn record_response_evidence(
        &self,
        raw: &BotProviderResponseFacts,
        input: &SpendingDispatchInput,
        reported_cost_usd: Option<f64>,
    ) -> Result<(), String> {
        let _guard = self.store_lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cost) = reported_cost_usd
            && !is_valid_reported_cost(cost)
        {
            return Err("Invalid protected provider reported cost.".into());
        }
        validate_response_facts(raw)?;
        let dispatch = normalize_spending_dispatch(input)?;
        let (mut state, prev) = self.load()?;
        let slot_digest = digest_json(&raw.slot());
        let Some(idx) = state.response_evidence.iter().position(|r| digest_json(&r.facts.slot()) == slot_digest) else {
            return Err(
                "This provider response has no matching protected pre-dispatch owner and model reservation.".into()
            );
        };
        if digest_json(&state.response_evidence[idx].dispatch) != digest_json(&dispatch) {
            return Err(
                "This provider response has no matching protected pre-dispatch owner and model reservation.".into()
            );
        }
        Self::assert_reserved_financial_owner(&state, &state.response_evidence[idx])?;
        if state.response_evidence[idx].observed {
            if digest_json(&state.response_evidence[idx].facts) != digest_json(raw)
                || state.response_evidence[idx].reported_cost_usd != reported_cost_usd
            {
                return Err("An observed provider response cannot be replaced.".into());
            }
            return Ok(());
        }
        state.response_evidence[idx].facts = raw.clone();
        state.response_evidence[idx].observed = true;
        if let Some(cost) = reported_cost_usd {
            state.response_evidence[idx].reported_cost_usd = Some(cost);
        }
        let check_ev = state.response_evidence[idx].clone();
        self.save_state(prev.as_deref(), &state, &|| Self::assert_reserved_financial_owner(&state, &check_ev), &|| true)
    }

    /// Look up verified response evidence (`responseEvidence`).
    pub fn response_evidence(&self, raw: &BotProviderResponseFacts) -> Result<Option<SpendingDispatchInput>, String> {
        validate_response_facts(raw)?;
        let (state, _) = self.load()?;
        let target = digest_json(raw);
        let Some(ev) = state.response_evidence.iter().find(|r| r.observed && digest_json(&r.facts) == target) else {
            return Ok(None);
        };
        self.financial_evidence_owner(&state, ev)?;
        Ok(Some(ev.dispatch.clone()))
    }

    /// Amount-only recovery for a Bot/task/scope (`responseCosts`).
    pub fn response_costs(
        &self,
        bot_id: &str,
        task_id: &str,
        scope_id: &str,
    ) -> Result<Vec<BotResponseCostProof>, String> {
        parse_bot_routine_model_id(bot_id)?;
        parse_bot_routine_model_id(scope_id)?;
        if !is_valid_positive_int_str(task_id) {
            return Err("Invalid financial response task.".into());
        }
        let (state, _) = self.load()?;
        let rows: Vec<&StoredResponseEvidence> = state
            .response_evidence
            .iter()
            .filter(|r| {
                r.observed
                    && r.reported_cost_usd.is_some()
                    && r.facts.bot_id == bot_id
                    && r.facts.task_id == task_id
                    && r.facts.scope_id == scope_id
            })
            .collect();
        for row in &rows {
            self.financial_evidence_owner(&state, row)?;
        }
        Ok(rows
            .into_iter()
            .map(|r| BotResponseCostProof {
                dispatch: r.dispatch.clone(),
                reported_cost_usd: r.reported_cost_usd.unwrap_or(0.0),
            })
            .collect())
    }

    /// The claim whose request `input` is, when its answer was saved and its Bot is still the same one.
    pub fn claim_of_dispatch(&self, input: &SpendingDispatchInput) -> Result<Option<BotExecutionClaim>, String> {
        let digest = digest_json(&normalize_spending_dispatch(input)?);
        let (state, _) = self.load()?;
        let row = state
            .response_evidence
            .iter()
            .find(|row| row.observed && row.retired != Some(true) && digest_json(&row.dispatch) == digest);
        Ok(row.and_then(|row| self.get_claim(&row.facts.bot_id, &row.facts.claim_id, &row.facts.request_id).ok()))
    }

    /// Look up authenticated cost for a live or retired delegate dispatch (`responseCostForDispatch`).
    pub fn response_cost_for_dispatch(
        &self,
        claim: &BotExecutionClaim,
        input: &SpendingDispatchInput,
    ) -> Result<Option<BotResponseCostProof>, String> {
        let live = self.get_claim(&claim.bot_id, &claim.id, &claim.request_id)?;
        let dispatch = normalize_spending_dispatch(input)?;
        let root = bot_execution_root_budget(&live);
        if live.bot_incarnation != claim.bot_incarnation
            || digest_json(&root) != digest_json(&bot_execution_root_budget(claim))
        {
            return Err("The financial recovery owner changed.".into());
        }
        let (state, _) = self.load()?;
        let d_digest = digest_json(&dispatch);
        let rows: Vec<&StoredResponseEvidence> = state
            .response_evidence
            .iter()
            .filter(|r| {
                r.observed
                    && r.reported_cost_usd.is_some()
                    && digest_json(&r.dispatch) == d_digest
                    && if dispatch.owner.id == live.bot_id {
                        r.retired != Some(true) && r.bot_incarnation == live.bot_incarnation
                    } else {
                        r.retired == Some(true)
                            && root.bot_id == live.bot_id
                            && r.financial_root.as_ref().is_some_and(|fr| {
                                fr.bot_incarnation == live.bot_incarnation && fr.root.bot_id == live.bot_id
                            })
                    }
            })
            .collect();
        if rows.is_empty() {
            return Ok(None);
        }
        let first_cost = rows[0].reported_cost_usd.unwrap_or(0.0);
        if rows.iter().any(|r| r.reported_cost_usd.unwrap_or(0.0) != first_cost) {
            return Err("The authenticated provider amounts disagree for this dispatch.".into());
        }
        Ok(Some(BotResponseCostProof { dispatch, reported_cost_usd: first_cost }))
    }

    /// Digest of owned reservation for a live Bot (`ownedResponseReservation`).
    pub fn owned_response_reservation(
        &self,
        claim: &BotExecutionClaim,
        input: &SpendingDispatchInput,
    ) -> Result<Option<String>, String> {
        let live = self.get_claim(&claim.bot_id, &claim.id, &claim.request_id)?;
        let dispatch = normalize_spending_dispatch(input)?;
        if live.bot_incarnation != claim.bot_incarnation
            || digest_json(&bot_execution_root_budget(&live)) != digest_json(&bot_execution_root_budget(claim))
        {
            return Err("The financial recovery owner changed.".into());
        }
        if dispatch.owner.kind != "bot" || dispatch.owner.id != live.bot_id {
            return Ok(None);
        }
        let (state, _) = self.load()?;
        let d_digest = digest_json(&dispatch);
        let rows: Vec<Value> = state
            .response_evidence
            .iter()
            .filter(|r| {
                r.retired != Some(true)
                    && r.bot_incarnation == live.bot_incarnation
                    && digest_json(&r.dispatch) == d_digest
            })
            .map(|r| {
                json!({
                    "botIncarnation": r.bot_incarnation,
                    "facts": r.facts.slot(),
                    "dispatch": r.dispatch,
                })
            })
            .collect();
        if rows.is_empty() {
            return Ok(None);
        }
        Ok(Some(digest_json(&sorted_by_digest(rows))))
    }

    /// Digest of retired child reservation for its original root Bot (`retiredResponseReservation`).
    pub fn retired_response_reservation(
        &self,
        claim: &BotExecutionClaim,
        input: &SpendingDispatchInput,
    ) -> Result<Option<String>, String> {
        let live = self.get_claim(&claim.bot_id, &claim.id, &claim.request_id)?;
        if live.bot_incarnation != claim.bot_incarnation
            || digest_json(&bot_execution_root_budget(&live)) != digest_json(&bot_execution_root_budget(claim))
        {
            return Err("The financial recovery owner changed.".into());
        }
        let root = bot_execution_root_budget(&live);
        let dispatch = normalize_spending_dispatch(input)?;
        if root.bot_id != live.bot_id || dispatch.owner.kind != "bot" || dispatch.owner.id == live.bot_id {
            return Ok(None);
        }
        let (state, _) = self.load()?;
        let d_digest = digest_json(&dispatch);
        let rows: Vec<Value> = state
            .response_evidence
            .iter()
            .filter(|r| {
                r.retired == Some(true)
                    && r.financial_root
                        .as_ref()
                        .is_some_and(|fr| fr.bot_incarnation == live.bot_incarnation && fr.root.bot_id == live.bot_id)
                    && digest_json(&r.dispatch) == d_digest
            })
            .map(|r| {
                json!({
                    "botIncarnation": r.bot_incarnation,
                    "facts": r.facts.slot(),
                    "dispatch": r.dispatch,
                    "financialRoot": r.financial_root,
                })
            })
            .collect();
        if rows.is_empty() {
            return Ok(None);
        }
        Ok(Some(digest_json(&sorted_by_digest(rows))))
    }

    /// Record an idempotent cost approval (`approveCost`).
    pub fn approve_cost(&self, facts: &BotCostApprovalFacts) -> Result<String, String> {
        let _guard = self.store_lock.lock().unwrap_or_else(|e| e.into_inner());
        validate_cost_approval_facts(facts)?;
        let (mut state, prev) = self.load()?;
        let bot_incarnation = self.approval_owners(&state, facts)?;
        let facts_digest = digest_json(facts);
        if let Some(existing) = state
            .cost_approvals
            .iter()
            .find(|r| r.bot_incarnation == bot_incarnation && digest_json(&r.facts) == facts_digest)
        {
            return Ok(existing.id.clone());
        }
        if state.cost_approvals.len() >= 4096 {
            return Err("Protected cost approvals are full. No prior approval was discarded.".into());
        }
        let id = random_uuid_v4();
        state.cost_approvals.push(StoredCostApproval {
            id: id.clone(),
            issued_at: self.now()?,
            bot_incarnation: bot_incarnation.clone(),
            facts: facts.clone(),
        });
        self.save_state(
            prev.as_deref(),
            &state,
            &|| {
                if self.approval_owners(&state, facts)? != bot_incarnation {
                    return Err("The cost approval owner changed.".into());
                }
                Ok(())
            },
            &|| true,
        )?;
        Ok(id)
    }

    /// Verify a recorded cost approval (`verifyCostApproval`).
    pub fn verify_cost_approval(&self, id: &str, facts: &BotCostApprovalFacts) -> Result<bool, String> {
        validate_cost_approval_facts(facts)?;
        let (state, _) = self.load()?;
        let facts_digest = digest_json(facts);
        let Some(ap) = state.cost_approvals.iter().find(|r| r.id == id && digest_json(&r.facts) == facts_digest) else {
            return Ok(false);
        };
        Ok(ap.bot_incarnation == self.approval_owners(&state, facts)?)
    }

    /// Record a submission ID on a claim (`recordSubmission`).
    pub fn record_submission(&self, bot_id: &str, id: &str, submission_id: &str) -> Result<(), String> {
        self.update_claim(bot_id, id, |claim| {
            if let Some(ref existing) = claim.submission_id
                && existing != submission_id
            {
                return Err("Execution submission mismatch.".into());
            }
            claim.submission_id = Some(submission_id.to_owned());
            Ok(())
        })
    }

    /// Release an unsubmitted non-routine non-peer claim (`releaseUnsubmittedClaim`).
    pub fn release_unsubmitted_claim(&self, bot_id: &str, request_id: &str) -> Result<(), String> {
        let _guard = self.store_lock.lock().unwrap_or_else(|e| e.into_inner());
        let (mut state, prev) = self.load()?;
        let identity = self.anchors(bot_id, None)?;
        let Some(idx) = state.claims.iter().position(|r| {
            r.bot_id == bot_id && r.request_id == request_id && r.bot_incarnation == identity.bot_incarnation
        }) else {
            return Ok(());
        };
        let claim = &state.claims[idx];
        if claim.started_at.is_some()
            || claim.submission_id.is_some()
            || claim.routine_id.is_some()
            || claim.peer.is_some()
            || claim.peer_root.is_some()
            || claim.root.bot_id != bot_id
            || claim.root.request_id != request_id
        {
            return Ok(());
        }
        let cid = claim.id.clone();
        if state.cost_approvals.iter().any(|r| r.facts.owner_claim_id == cid || r.facts.source_claim_id == cid)
            || state.response_evidence.iter().any(|r| r.facts.claim_id == cid)
        {
            return Ok(());
        }
        state.claims.remove(idx);
        self.save_state(prev.as_deref(), &state, &|| Ok(()), &|| true)
    }

    /// Mark a claim as started (`started`).
    pub fn started(&self, bot_id: &str, id: &str) -> Result<(), String> {
        let now = self.now()?;
        self.update_claim(bot_id, id, |claim| {
            if claim.started_at.is_none() {
                claim.started_at = Some(now);
            }
            Ok(())
        })
    }

    /// Switch an unstarted claim to its fallback (`selectFallback`).
    pub fn select_fallback(&self, bot_id: &str, id: &str, reason: &str) -> Result<(), String> {
        self.update_claim(bot_id, id, |claim| {
            if claim.started_at.is_some() || claim.fallback.is_none() {
                return Err("Fallback is not available for dispatched work.".into());
            }
            claim.actual = "fallback".into();
            claim.fallback_reason = Some(reason.to_owned());
            Ok(())
        })
    }

    /// Read up to 64 newest routine runs (`readRuns`).
    pub fn read_runs(&self, bot_id: &str, routine_id: &str) -> Result<Vec<BotRoutineModelRun>, String> {
        let identity = self.anchors(bot_id, Some(routine_id))?;
        let (state, _) = self.load()?;
        let mut matching: Vec<&BotExecutionClaim> = state
            .claims
            .iter()
            .filter(|r| {
                r.peer.is_none()
                    && r.bot_id == bot_id
                    && r.routine_id.as_deref() == Some(routine_id)
                    && r.bot_incarnation == identity.bot_incarnation
                    && r.routine_incarnation == identity.routine_incarnation
            })
            .collect();
        matching.sort_by_key(|a| std::cmp::Reverse(a.admitted_at));
        matching.truncate(64);
        Ok(matching
            .into_iter()
            .map(|r| {
                let selected =
                    if r.actual == "fallback" { r.fallback.as_ref().unwrap_or(&r.primary) } else { &r.primary };
                BotRoutineModelRun {
                    run_id: r.request_id.clone(),
                    submission_id: r.submission_id.clone(),
                    admitted_at: r.admitted_at,
                    started_at: r.started_at,
                    scheduled_for: r.scheduled_for,
                    timezone: r.timezone.clone(),
                    trigger_kind: r.trigger_kind.clone().unwrap_or_else(|| "manual".into()),
                    model: BotRoutineRunModel {
                        chosen: choice_public(&r.primary),
                        actual: choice_public(selected),
                        provider_label: selected.binding.provider_option.label.clone(),
                        model_label: selected.binding.model_option.label.clone(),
                        chosen_provider_label: r.primary.binding.provider_option.label.clone(),
                        chosen_model_label: r.primary.binding.model_option.label.clone(),
                        fallback_reason: r.fallback_reason.clone(),
                    },
                }
            })
            .collect())
    }

    /// Forget a deleted Bot: remove configs/claims/cost approvals, retire response evidence (`forgetBot`).
    pub fn forget_bot(&self, bot_id: &str) -> Result<(), String> {
        self.revoked_bots.lock().unwrap_or_else(|e| e.into_inner()).insert(bot_id.to_owned());
        let _guard = self.store_lock.lock().unwrap_or_else(|e| e.into_inner());
        let (mut state, prev) = self.load()?;
        state.configs.retain(|r| r.bot_id != bot_id);
        state.cost_approvals.retain(|r| r.facts.bot_id != bot_id);
        let claims_snapshot = state.claims.clone();
        for ev in &mut state.response_evidence {
            if ev.facts.bot_id != bot_id {
                continue;
            }
            if ev.financial_root.is_none()
                && let Some(owner) = claims_snapshot
                    .iter()
                    .find(|c| c.id == ev.facts.claim_id && c.bot_id == bot_id && c.request_id == ev.facts.request_id)
            {
                let tmp = StoredState { claims: claims_snapshot.clone(), ..StoredState::default() };
                ev.financial_root = Some(Self::financial_root(&tmp, owner)?);
            }
            if ev.financial_root.is_none() {
                return Err("The retired provider obligation has no protected original root.".into());
            }
            ev.retired = Some(true);
        }
        state.claims.retain(|r| r.bot_id != bot_id);
        self.save_state(prev.as_deref(), &state, &|| Ok(()), &|| true)
    }
}
