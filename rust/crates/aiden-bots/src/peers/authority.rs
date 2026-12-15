//! Host-only peer provenance & validation (`main/services/bot-peers/authority.ts`,
//! `renderer/shared/bot-peers.ts`).

use std::fmt;
use std::sync::{Arc, OnceLock};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::capability::abort::BotAbortSignal;

/// `BOT_PEER_LIMITS`.
pub mod limits {
    /// Max approved pairs per Bot.
    pub const PAIRS: usize = 128;
    /// Max catalog entries.
    pub const CATALOG: usize = 128;
    /// Max visible exchanges per Bot.
    pub const EXCHANGES: usize = 128;
    /// Max protected mutation receipts.
    pub const RECEIPTS: usize = 512;
    /// Max delegation hop depth.
    pub const HOPS: u32 = 3;
    /// Max activating requests per root.
    pub const REQUESTS: usize = 8;
    /// Max unfinished inbound requests per recipient Bot.
    pub const INBOUND: usize = 8;
    /// Pending window (24 hours in ms).
    pub const PENDING_MS: i64 = 86_400_000;
    /// Max mutation payload bytes.
    pub const MUTATION_BYTES: usize = 16 * 1024;
    /// Max public payload bytes.
    pub const PUBLIC_BYTES: usize = 900 * 1024;
    /// Max message bytes.
    pub const MESSAGE_BYTES: usize = 8 * 1024;
    /// Max result bytes.
    pub const RESULT_BYTES: usize = 16 * 1024;
    /// Max evidence bytes.
    pub const EVIDENCE_BYTES: usize = 32 * 1024;
    /// Max routing description bytes.
    pub const DESCRIPTION_BYTES: usize = 2048;
}

/// Validate a peer identifier (`parseBotPeerId`).
#[allow(clippy::expect_used, reason = "compile-time constant regex")]
pub fn parse_bot_peer_id(raw: &str) -> Result<String, String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9._:-]{1,160}$").expect("regex"));
    if re.is_match(raw) { Ok(raw.to_owned()) } else { Err("Invalid peer identity.".to_owned()) }
}

/// Validate a UUID string.
#[allow(clippy::expect_used, reason = "compile-time constant regex")]
pub fn parse_bot_peer_uuid(raw: &str) -> Result<String, String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"(?i)^[a-f0-9]{8}-[a-f0-9]{4}-[1-8][a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$").expect("regex")
    });
    if re.is_match(raw) { Ok(raw.to_owned()) } else { Err("Invalid peer action identity.".to_owned()) }
}

/// Host-owned root budget attribution (`BotPeerRootBudget`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotPeerRootBudget {
    /// Initiating Bot ID.
    pub bot_id: String,
    /// Initiating request ID.
    pub request_id: String,
    /// Optional routine run ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine_run_id: Option<String>,
}

/// Optional watch execution restriction carried on peer provenance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotPeerWatchProvenance {
    /// Watch owner Bot ID.
    pub bot_id: String,
    /// Frozen watch restriction JSON (`{ routineId, revision, binding }`).
    pub restriction: Value,
}

/// Protected peer execution binding (`BotPeerExecutionBinding`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotPeerExecutionBinding {
    /// Schema version (always 1).
    pub version: u32,
    /// Exchange ID.
    pub exchange_id: String,
    /// Delivery or return ID.
    pub delivery_id: String,
    /// Root ID.
    pub root_id: String,
    /// Named pair ID.
    pub pair_id: String,
    /// Pair generation.
    pub pair_generation: u64,
    /// `"request" | "question" | "return"`.
    pub kind: String,
    /// Sender Bot ID.
    pub sender_bot_id: String,
    /// Recipient Bot ID.
    pub recipient_bot_id: String,
    /// Hop depth (0..=3).
    pub depth: u32,
    /// Root expiry (ms).
    pub expires_at: i64,
    /// Source claim ID.
    pub source_claim_id: String,
    /// Source request ID.
    pub source_request_id: String,
    /// Logical receiving branch ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_id: Option<String>,
    /// Root budget attribution.
    pub root: BotPeerRootBudget,
    /// Optional watch provenance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch: Option<BotPeerWatchProvenance>,
}

/// Public wire-shaped peer input origin (`BotPeerInputOrigin`).
/// Host admission requires an opaque issued token ID, never plain parsed JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotPeerInputOrigin {
    /// Version (always 1).
    pub version: u32,
    /// Exchange ID.
    pub exchange_id: String,
    /// Delivery ID.
    pub delivery_id: String,
    /// `"request" | "question" | "return"`.
    pub kind: String,
    /// The host proof this exact value was issued with: none once serialized, parsed or rebuilt.
    #[serde(skip)]
    proof: HostProof,
}

/// The authority an issued origin carries. It lives as long as the origin does (the TS `WeakMap`)
/// and is not part of what the origin says, so it never takes part in comparison.
#[derive(Clone, Default)]
struct HostProof(Option<Arc<BotPeerDeliveryAuthority>>);

impl fmt::Debug for HostProof {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0.is_some() { "issued" } else { "none" })
    }
}

impl PartialEq for HostProof {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for HostProof {}

const PEER_KINDS: [&str; 3] = ["request", "question", "return"];

/// Parse a stored or received origin (`parseBotPeerInputOrigin`). The result proves nothing: only
/// [`issue_bot_peer_input_origin`] gives an origin its host authority.
pub fn parse_bot_peer_input_origin(raw: &Value) -> Option<BotPeerInputOrigin> {
    let row = raw.as_object()?;
    if row.len() != 4 || row.get("version").and_then(Value::as_f64) != Some(1.0) {
        return None;
    }
    let text = |key: &str| row.get(key).and_then(Value::as_str);
    let kind = text("kind").filter(|kind| PEER_KINDS.contains(kind))?;
    let exchange_id = parse_bot_peer_id(text("exchangeId")?).ok()?;
    let delivery_id = parse_bot_peer_id(text("deliveryId")?).ok()?;
    Some(BotPeerInputOrigin::new(exchange_id, delivery_id, kind))
}

/// Parse stored peer provenance (`parseBotPeerExecutionBinding`): exact keys, then the same checks
/// [`validate_bot_peer_execution_binding`] makes.
pub fn parse_bot_peer_execution_binding(raw: &Value) -> Result<BotPeerExecutionBinding, String> {
    const KEYS: [&str; 16] = [
        "version",
        "exchangeId",
        "deliveryId",
        "rootId",
        "pairId",
        "pairGeneration",
        "kind",
        "senderBotId",
        "recipientBotId",
        "depth",
        "expiresAt",
        "sourceClaimId",
        "sourceRequestId",
        "branchId",
        "root",
        "watch",
    ];
    let invalid = || "Invalid protected peer execution provenance.".to_owned();
    let row = raw.as_object().ok_or_else(invalid)?;
    if row.keys().any(|key| !KEYS.contains(&key.as_str())) {
        return Err(invalid());
    }
    let root = row.get("root").and_then(Value::as_object);
    if !root.is_some_and(|root| root.keys().all(|key| ["botId", "requestId", "routineRunId"].contains(&key.as_str()))) {
        return Err("Invalid protected peer root.".to_owned());
    }
    if let Some(watch) = row.get("watch").filter(|watch| !watch.is_null())
        && !watch.as_object().is_some_and(|watch| watch.len() == 2 && watch.contains_key("restriction"))
    {
        return Err("Invalid protected watch origin.".to_owned());
    }
    let binding: BotPeerExecutionBinding = serde_json::from_value(raw.clone()).map_err(|_| invalid())?;
    validate_bot_peer_execution_binding(&binding)?;
    Ok(binding)
}

/// The value checks of `parseBotPeerExecutionBinding`.
pub fn validate_bot_peer_execution_binding(binding: &BotPeerExecutionBinding) -> Result<(), String> {
    const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;
    if binding.version != 1
        || binding.pair_generation < 1
        || binding.pair_generation > MAX_SAFE_INTEGER as u64
        || binding.depth > limits::HOPS
        || !(0..=MAX_SAFE_INTEGER).contains(&binding.expires_at)
        || !PEER_KINDS.contains(&binding.kind.as_str())
    {
        return Err("Invalid protected peer execution provenance.".to_owned());
    }
    for id in [
        &binding.exchange_id,
        &binding.delivery_id,
        &binding.root_id,
        &binding.pair_id,
        &binding.sender_bot_id,
        &binding.recipient_bot_id,
        &binding.source_claim_id,
        &binding.source_request_id,
    ]
    .into_iter()
    .chain(&binding.branch_id)
    {
        parse_bot_peer_id(id)?;
    }
    if binding.sender_bot_id == binding.recipient_bot_id {
        return Err("Invalid protected peer root.".to_owned());
    }
    for id in [&binding.root.bot_id, &binding.root.request_id].into_iter().chain(&binding.root.routine_run_id) {
        parse_bot_peer_id(id)?;
    }
    if let Some(watch) = &binding.watch {
        parse_bot_peer_id(&watch.bot_id)?;
        let invalid = || "Invalid protected watch restriction.".to_owned();
        let restriction = watch.restriction.as_object().filter(|row| row.len() == 3).ok_or_else(invalid)?;
        let revision = restriction.get("revision").and_then(Value::as_i64);
        let server = restriction.get("binding").and_then(|binding| binding.get("serverId")).and_then(Value::as_str);
        let routine = restriction.get("routineId").ok_or_else(invalid)?;
        if !revision.is_some_and(|revision| (0..=MAX_SAFE_INTEGER).contains(&revision))
            || server.is_none_or(str::is_empty)
        {
            return Err(invalid());
        }
        parse_bot_peer_id(routine.as_str().unwrap_or_default())?;
    }
    Ok(())
}

impl BotPeerInputOrigin {
    /// Construct an unissued wire payload (minted via `issue_bot_peer_input_origin`).
    pub fn new(exchange_id: impl Into<String>, delivery_id: impl Into<String>, kind: impl Into<String>) -> Self {
        Self {
            version: 1,
            exchange_id: exchange_id.into(),
            delivery_id: delivery_id.into(),
            kind: kind.into(),
            proof: HostProof::default(),
        }
    }
}

/// Frozen return model reference (`modelFrom`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotPeerReturnModelRef {
    /// Bot ID.
    pub bot_id: String,
    /// Claim ID.
    pub claim_id: String,
    /// Request ID.
    pub request_id: String,
}

/// Host delivery authority (`BotPeerDeliveryAuthority`).
#[derive(Clone)]
pub struct BotPeerDeliveryAuthority {
    /// Wire origin.
    pub origin: BotPeerInputOrigin,
    /// Target Bot ID.
    pub bot_id: String,
    /// Target request ID.
    pub request_id: String,
    /// Protected execution binding.
    pub binding: BotPeerExecutionBinding,
    /// Peer display name.
    pub peer_name: String,
    /// Return continuation model ref.
    pub model_from: Option<BotPeerReturnModelRef>,
    /// Live currentness check.
    pub assert_current: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
}

/// Source facts for an outbound peer tool call (`BotPeerSourceFacts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotPeerSourceFacts {
    /// Initiating Bot ID.
    pub bot_id: String,
    /// Initiating Bot incarnation.
    pub bot_incarnation: String,
    /// Claim ID.
    pub claim_id: String,
    /// Request ID.
    pub request_id: String,
    /// Scope ID.
    pub scope_id: String,
    /// Task ID.
    pub task_id: String,
    /// Tool call ID.
    pub call_id: String,
    /// Submission ID.
    pub submission_id: String,
    /// Entry ID.
    pub entry_id: String,
    /// Quiet delivery flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet: Option<bool>,
    /// Root budget attribution.
    pub root: BotPeerRootBudget,
    /// Optional parent peer binding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<BotPeerExecutionBinding>,
    /// Optional watch provenance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch: Option<BotPeerWatchProvenance>,
}

/// Host source authority (`BotPeerSourceAuthority`).
#[derive(Clone)]
pub struct BotPeerSourceAuthority {
    /// Frozen source facts.
    pub facts: BotPeerSourceFacts,
    /// Abort signal.
    pub signal: BotAbortSignal,
    /// Currentness assertion.
    pub assert_current: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
}

/// Opaque host-issued source token (`BotPeerSourceToken`). Only [`issue_bot_peer_source`] makes
/// one, and the authority lives exactly as long as the token.
#[derive(Clone)]
pub struct BotPeerSourceToken(Arc<BotPeerSourceAuthority>);

impl fmt::Debug for BotPeerSourceToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("BotPeerSourceToken(host)")
    }
}

/// Issue a host-owned peer source token (`issueBotPeerSource`).
pub fn issue_bot_peer_source(proof: BotPeerSourceAuthority) -> BotPeerSourceToken {
    BotPeerSourceToken(Arc::new(proof))
}

/// Read a host-issued peer source token (`inspectBotPeerSource`).
pub fn inspect_bot_peer_source(token: &BotPeerSourceToken) -> BotPeerSourceAuthority {
    (*token.0).clone()
}

/// Issue a host-owned peer input origin (`issueBotPeerInputOrigin`). The peer host calls this only
/// after its protected delivery, root and pair checks.
pub fn issue_bot_peer_input_origin(mut proof: BotPeerDeliveryAuthority) -> Result<BotPeerInputOrigin, String> {
    let no_authority = || "This peer delivery has no exact host authority.".to_owned();
    validate_bot_peer_execution_binding(&proof.binding)?;
    let origin = &proof.origin;
    if origin.version != 1
        || parse_bot_peer_id(&origin.exchange_id).is_err()
        || parse_bot_peer_id(&origin.delivery_id).is_err()
        || origin.exchange_id != proof.binding.exchange_id
        || origin.delivery_id != proof.binding.delivery_id
        || origin.kind != proof.binding.kind
        || proof.bot_id != proof.binding.recipient_bot_id
    {
        return Err(no_authority());
    }
    parse_bot_peer_id(&proof.request_id)?;
    if proof.peer_name.is_empty() || proof.peer_name.chars().count() > 160 || proof.peer_name.len() > 640 {
        return Err("Invalid peer display name.".to_owned());
    }
    proof.origin.proof = HostProof::default();
    let mut origin = proof.origin.clone();
    origin.proof = HostProof(Some(Arc::new(proof)));
    Ok(origin)
}

/// Read a host-issued peer input origin (`inspectBotPeerInputOrigin`). An origin that was parsed
/// or rebuilt carries no proof and is always refused.
pub fn inspect_bot_peer_input_origin(origin: &BotPeerInputOrigin) -> Result<BotPeerDeliveryAuthority, String> {
    let proof = origin.proof.0.as_ref().ok_or("Peer input authority was not issued by the host.")?;
    let mut proof = BotPeerDeliveryAuthority::clone(proof);
    proof.origin = origin.clone();
    Ok(proof)
}
