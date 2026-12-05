//! Port of `main/services/spending-dispatch-ledger.ts`: private provider receipts. Amounts and
//! dispatch identities are saved in one document so a crash cannot publish a charge without its
//! deduplication fence.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, LazyLock};

use aiden_json::{Object, Value};
use aiden_shared::js::is_safe_integer;
use regex::Regex;

use crate::js_record::JsRecord;
use crate::spending_core::{
    BotSpend, ScopeKind, SpendingDocument, SpendingOwner, SpendingOwnerScope, bot_period_key, is_period,
    parse_spending_document,
};

/// `SPENDING_DISPATCH_LIMITS`.
pub const RECEIPTS_LIMIT: usize = 20_000;
/// Budget scopes per owner.
pub const SCOPES_LIMIT: usize = 16;
/// The document's byte limit.
pub const BYTES_LIMIT: usize = 32 * 1024 * 1024;

/// `SpendingDispatchErrorCode`, plus `Error` for a failure that is not a dispatch error in TS
/// (a persistence or settings read throwing its own error).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchErrorCode {
    /// Malformed input.
    Invalid,
    /// A prior request's outcome is unknown.
    Uncertain,
    /// The identity belongs to different work.
    Conflict,
    /// The journal is full.
    Capacity,
    /// The saved document is unusable or could not be saved.
    Storage,
    /// A spending limit refuses the request.
    Limit,
    /// Any other failure.
    Error,
}

/// `SpendingDispatchError`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct SpendingDispatchError {
    /// Code.
    pub code: DispatchErrorCode,
    /// Message.
    pub message: String,
}

impl SpendingDispatchError {
    /// A new error.
    pub fn new(code: DispatchErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

fn storage(message: &str) -> SpendingDispatchError {
    SpendingDispatchError::new(DispatchErrorCode::Storage, message)
}

/// `SpendingDispatchInput`.
#[derive(Debug, Clone, PartialEq)]
pub struct SpendingDispatchInput {
    /// Stable task/phase/checkpoint identity.
    pub dispatch_id: String,
    /// Owner.
    pub owner: SpendingOwner,
    /// Provider.
    pub provider_id: String,
    /// Model.
    pub model_id: String,
    /// False only after the runtime proves local or OAuth billing.
    pub counts: bool,
}

/// A receipt's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchState {
    /// Sent; no result recorded.
    Pending,
    /// The charge is recorded.
    Recorded,
    /// A person acknowledged the unknown cost.
    AcknowledgedUnknown,
}

impl DispatchState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Recorded => "recorded",
            Self::AcknowledgedUnknown => "acknowledged_unknown",
        }
    }
}

/// `SpendingDispatchReceipt`.
#[derive(Debug, Clone, PartialEq)]
pub struct SpendingDispatchReceipt {
    /// The dispatch.
    pub input: SpendingDispatchInput,
    /// Epoch ms.
    pub started_at: f64,
    /// The billing month's start day at dispatch.
    pub month_start_day: i64,
    /// Dispatch-time billing period per Bot scope.
    pub billing_periods: Option<JsRecord<String>>,
    /// State.
    pub state: DispatchState,
    /// Recorded cost.
    pub cost_usd: Option<f64>,
    /// Epoch ms.
    pub finished_at: Option<f64>,
    /// Epoch ms.
    pub acknowledged_at: Option<f64>,
    /// `acknowledgedAt` was set before `costUsd` on this live object (JS key order).
    pub acknowledged_before_cost: bool,
}

impl SpendingDispatchReceipt {
    /// The receipt as `JSON.stringify` sees it.
    pub fn to_value(&self) -> Value {
        let Value::Object(mut o) = dispatch_to_value(&self.input) else { return Value::Null };
        o.insert("startedAt", Value::Number(self.started_at));
        o.insert("monthStartDay", Value::Number(self.month_start_day as f64));
        if let Some(periods) = &self.billing_periods {
            let mut p = Object::new();
            for (k, v) in periods.iter() {
                p.insert(k.clone(), Value::from(v.as_str()));
            }
            o.insert("billingPeriods", Value::Object(p));
        }
        o.insert("state", Value::from(self.state.as_str()));
        let ack = |o: &mut Object| {
            if let Some(at) = self.acknowledged_at {
                o.insert("acknowledgedAt", Value::Number(at));
            }
        };
        if self.acknowledged_before_cost {
            ack(&mut o);
        }
        if let Some(cost) = self.cost_usd {
            o.insert("costUsd", Value::Number(cost));
        }
        if let Some(at) = self.finished_at {
            o.insert("finishedAt", Value::Number(at));
        }
        if !self.acknowledged_before_cost {
            ack(&mut o);
        }
        Value::Object(o)
    }
}

/// `{ dispatchId, owner, providerId, modelId, counts }`.
pub fn dispatch_to_value(input: &SpendingDispatchInput) -> Value {
    let mut o = Object::new();
    o.insert("dispatchId", Value::from(input.dispatch_id.as_str()));
    o.insert("owner", input.owner.to_value());
    o.insert("providerId", Value::from(input.provider_id.as_str()));
    o.insert("modelId", Value::from(input.model_id.as_str()));
    o.insert("counts", Value::Bool(input.counts));
    Value::Object(o)
}

static DISPATCH_ID: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._:-]{1,160}$").ok());
static BILLING_PERIOD: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^\d{4}-(?:0[1-9]|1[0-2])-(?:0[1-9]|1\d|2[0-8])$").ok());

/// `/^[A-Za-z0-9._:-]{1,160}$/u`.
pub fn is_dispatch_id(text: &str) -> bool {
    DISPATCH_ID.as_ref().is_some_and(|r| r.is_match(text))
}

fn is_billing_period(text: &str) -> bool {
    text.is_ascii() && BILLING_PERIOD.as_ref().is_some_and(|r| r.is_match(text))
}

/// `id()`: 1-200 UTF-16 units, no control characters, not a prototype name.
pub fn valid_id(value: &str) -> bool {
    let len = value.encode_utf16().count();
    len > 0
        && len <= 200
        && !value.chars().any(|c| (c as u32) < 32 || c as u32 == 127)
        && !["__proto__", "prototype", "constructor"].contains(&value)
}

fn amount(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(n)) if n.is_finite() && *n >= 0.0 && *n <= 1e9 => Some(*n),
        _ => None,
    }
}

fn time(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(n)) if is_safe_integer(*n) && *n >= 0.0 => Some(*n),
        _ => None,
    }
}

fn invalid_owner() -> SpendingDispatchError {
    SpendingDispatchError::new(DispatchErrorCode::Invalid, "Invalid spending owner.")
}

fn check_scope(scope: &SpendingOwnerScope) -> Result<(), SpendingDispatchError> {
    if !valid_id(&scope.id) {
        return Err(invalid_owner());
    }
    if let Some(run) = &scope.run
        && (scope.kind != ScopeKind::Bot || !valid_id(run))
    {
        return Err(invalid_owner());
    }
    Ok(())
}

fn scope_from_value(value: &Value) -> Result<SpendingOwnerScope, SpendingDispatchError> {
    let Value::Object(o) = value else { return Err(invalid_owner()) };
    if o.keys().any(|k| !["kind", "id", "run"].contains(&k.as_str())) {
        return Err(invalid_owner());
    }
    let kind = match o.get("kind").and_then(Value::as_str) {
        Some("chat") => ScopeKind::Chat,
        Some("bot") => ScopeKind::Bot,
        _ => return Err(invalid_owner()),
    };
    let id = o.get("id").and_then(Value::as_str).ok_or_else(invalid_owner)?;
    let run = match o.get("run") {
        None => None,
        Some(Value::String(s)) => Some(s.as_str().to_owned()),
        Some(_) => return Err(invalid_owner()),
    };
    let scope = SpendingOwnerScope { kind, id: id.into(), run };
    check_scope(&scope)?;
    Ok(scope)
}

/// An owner read from JSON (`{ kind, id, run?, budgetScopes? }`), normalized.
pub fn owner_from_value(value: &Value) -> Result<SpendingOwner, SpendingDispatchError> {
    let Value::Object(o) = value else { return Err(invalid_owner()) };
    if o.keys().any(|k| !["kind", "id", "run", "budgetScopes"].contains(&k.as_str())) {
        return Err(invalid_owner());
    }
    let mut primary = o.clone();
    let scopes = primary.remove("budgetScopes");
    let scope = scope_from_value(&Value::Object(primary))?;
    let budget_scopes = match scopes {
        None => None,
        Some(Value::Array(items)) if items.len() <= SCOPES_LIMIT => {
            Some(items.iter().map(scope_from_value).collect::<Result<Vec<_>, _>>()?)
        }
        Some(_) => return Err(SpendingDispatchError::new(DispatchErrorCode::Invalid, "Too many spending scopes.")),
    };
    normalize_spending_owner(&SpendingOwner { scope, budget_scopes })
}

/// `normalizeSpendingOwner`: canonical scope order makes identity independent of repeated or
/// reordered roots.
pub fn normalize_spending_owner(owner: &SpendingOwner) -> Result<SpendingOwner, SpendingDispatchError> {
    check_scope(&owner.scope)?;
    let Some(scopes) = &owner.budget_scopes else {
        return Ok(SpendingOwner { scope: owner.scope.clone(), budget_scopes: None });
    };
    if scopes.len() > SCOPES_LIMIT {
        return Err(SpendingDispatchError::new(DispatchErrorCode::Invalid, "Too many spending scopes."));
    }
    let primary = aiden_json::to_string(&owner.scope.to_value());
    let mut roots: BTreeMap<Vec<u16>, SpendingOwnerScope> = BTreeMap::new();
    for scope in scopes {
        check_scope(scope)?;
        let key = aiden_json::to_string(&scope.to_value());
        if key != primary {
            roots.insert(key.encode_utf16().collect(), scope.clone());
        }
    }
    Ok(SpendingOwner {
        scope: owner.scope.clone(),
        budget_scopes: (!roots.is_empty()).then(|| roots.into_values().collect()),
    })
}

/// `normalizeSpendingDispatch`.
pub fn normalize_spending_dispatch(
    input: &SpendingDispatchInput,
) -> Result<SpendingDispatchInput, SpendingDispatchError> {
    if !is_dispatch_id(&input.dispatch_id)
        || !valid_id(&input.dispatch_id)
        || !valid_id(&input.provider_id)
        || !valid_id(&input.model_id)
    {
        return Err(SpendingDispatchError::new(DispatchErrorCode::Invalid, "Invalid provider dispatch identity."));
    }
    Ok(SpendingDispatchInput { owner: normalize_spending_owner(&input.owner)?, ..input.clone() })
}

/// `sameSpendingDispatch`.
pub fn same_spending_dispatch(receipt: &SpendingDispatchReceipt, input: &SpendingDispatchInput) -> bool {
    normalize_spending_dispatch(&receipt.input).is_ok_and(|r| r == *input)
}

fn owner_keys(owner: &SpendingOwner) -> HashSet<String> {
    owner.all_scopes().iter().map(|s| format!("{}:{}", s.kind.as_str(), s.id)).collect()
}

/// `pendingSpendingDispatch`: unresolved effects block the recipient and every overlapping root.
pub fn pending_spending_dispatch<'a>(
    document: &'a SpendingDocument,
    owner: &SpendingOwner,
) -> Option<&'a SpendingDispatchReceipt> {
    let wanted = owner_keys(owner);
    document
        .dispatches
        .as_ref()?
        .values()
        .find(|r| r.state == DispatchState::Pending && owner_keys(&r.input.owner).iter().any(|k| wanted.contains(k)))
}

fn table(entry: Option<&Value>) -> Result<Vec<&Value>, SpendingDispatchError> {
    match entry {
        Some(Value::Object(o)) if o.len() <= 20_000 && o.keys().all(|k| valid_id(k)) => Ok(o.values().collect()),
        _ => Err(storage("Saved spending balances are invalid.")),
    }
}

fn only_keys(value: &Value, allowed: &[&str]) -> bool {
    value.as_object().is_some_and(|o| o.keys().all(|k| allowed.contains(&k.as_str())))
}

/// `parseDurableSpendingDocument`: strict for durable money; a malformed or newer journal is an
/// error, never zero. `None` is `undefined` (no file yet).
pub fn parse_durable_spending_document(value: Option<&Value>) -> Result<SpendingDocument, SpendingDispatchError> {
    let Some(value) = value else { return Ok(parse_spending_document(None)) };
    let version = value.get("version").and_then(Value::as_f64);
    let Value::Object(top) = value else {
        return Err(storage(
            "Saved spending data is unavailable. Restore the last valid backup before sending more requests.",
        ));
    };
    if (version != Some(1.0) && version != Some(2.0))
        || top.keys().any(|k| {
            !["version", "chats", "bots", "botLimits", "runs", "dispatches", "botPeriods"].contains(&k.as_str())
        })
    {
        return Err(storage(
            "Saved spending data is unavailable. Restore the last valid backup before sending more requests.",
        ));
    }
    for entry in table(top.get("chats"))? {
        if amount(entry.get("spentUsd")).is_none()
            || amount(entry.get("extraUsd")).is_none()
            || !only_keys(entry, &["spentUsd", "extraUsd"])
        {
            return Err(storage("Saved chat spending is invalid."));
        }
    }
    for entry in table(top.get("bots"))? {
        if !entry.get("period").and_then(Value::as_str).is_some_and(is_period)
            || amount(entry.get("spentUsd")).is_none()
            || amount(entry.get("extraUsd")).is_none()
            || !only_keys(entry, &["period", "spentUsd", "extraUsd"])
        {
            return Err(storage("Saved Bot spending is invalid."));
        }
    }
    for entry in table(top.get("botLimits"))? {
        if !entry.is_null() && !amount(Some(entry)).is_some_and(|a| a > 0.0 && a <= 100_000.0) {
            return Err(storage("Saved spending limits are invalid."));
        }
    }
    for entry in table(top.get("runs"))? {
        if amount(Some(entry)).is_none() {
            return Err(storage("Saved routine spending is invalid."));
        }
    }
    let mut result = parse_spending_document(Some(value));
    if version == Some(1.0) {
        if top.contains_key("dispatches") || top.contains_key("botPeriods") {
            return Err(storage("Saved spending journal version is invalid."));
        }
        return Ok(result);
    }
    let Some(Value::Object(dispatches)) = top.get("dispatches") else {
        return Err(storage("Saved provider receipts are invalid."));
    };
    if dispatches.len() > RECEIPTS_LIMIT {
        return Err(storage("Saved provider receipts are invalid."));
    }
    result.version = 2;
    let mut receipts = JsRecord::new();
    let mut periods = JsRecord::new();
    if let Some(raw) = top.get("botPeriods") {
        let Value::Object(raw) = raw else { return Err(storage("Saved spending periods are invalid.")) };
        if raw.len() > 20_000 {
            return Err(storage("Saved spending periods are invalid."));
        }
        for (key, entry) in raw.iter() {
            let bot_id = entry.get("botId").and_then(Value::as_str).filter(|b| valid_id(b));
            let period = entry.get("period").and_then(Value::as_str).filter(|p| is_period(p));
            let (Some(bot_id), Some(period), Some(spent_usd), Some(extra_usd)) =
                (bot_id, period, amount(entry.get("spentUsd")), amount(entry.get("extraUsd")))
            else {
                return Err(storage("Saved spending period is invalid."));
            };
            if !entry.is_object()
                || *key != bot_period_key(bot_id, period)
                || !only_keys(entry, &["botId", "period", "spentUsd", "extraUsd"])
            {
                return Err(storage("Saved spending period is invalid."));
            }
            periods.insert(
                key.clone(),
                BotSpend { period: period.into(), spent_usd, extra_usd, bot_id: Some((bot_id.into(), true)) },
            );
        }
    }
    for (key, raw) in dispatches.iter() {
        if !raw.is_object()
            || !only_keys(
                raw,
                &[
                    "dispatchId",
                    "owner",
                    "providerId",
                    "modelId",
                    "counts",
                    "startedAt",
                    "monthStartDay",
                    "billingPeriods",
                    "state",
                    "costUsd",
                    "finishedAt",
                    "acknowledgedAt",
                ],
            )
        {
            return Err(storage("Saved provider receipt is invalid."));
        }
        let input = receipt_input(raw).map_err(|_| storage("Saved provider receipt identity is invalid."))?;
        let state = match raw.get("state").and_then(Value::as_str) {
            Some("pending") => Some(DispatchState::Pending),
            Some("recorded") => Some(DispatchState::Recorded),
            Some("acknowledged_unknown") => Some(DispatchState::AcknowledgedUnknown),
            _ => None,
        };
        let month_start_day = raw.get("monthStartDay").and_then(Value::as_f64);
        let has = |k: &str| raw.get(k).is_some();
        let bad = *key != input.dispatch_id
            || time(raw.get("startedAt")).is_none()
            || !month_start_day.is_some_and(|d| d.fract() == 0.0 && (1.0..=28.0).contains(&d))
            || state.is_none()
            || (state == Some(DispatchState::Pending)
                && (has("costUsd") || has("finishedAt") || has("acknowledgedAt")))
            || (state == Some(DispatchState::AcknowledgedUnknown)
                && (has("costUsd") || has("finishedAt") || time(raw.get("acknowledgedAt")).is_none()))
            || (has("acknowledgedAt") && time(raw.get("acknowledgedAt")).is_none())
            || (state == Some(DispatchState::Recorded)
                && (amount(raw.get("costUsd")).is_none()
                    || time(raw.get("finishedAt")).is_none()
                    || (!input.counts && raw.get("costUsd").and_then(Value::as_f64) != Some(0.0))));
        let (Some(state), Some(started_at), Some(month_start_day), false) =
            (state, time(raw.get("startedAt")), month_start_day, bad)
        else {
            return Err(storage("Saved provider receipt state is invalid."));
        };
        let billing_periods = match raw.get("billingPeriods") {
            None => None,
            Some(periods) => {
                let bots: HashSet<&str> = input
                    .owner
                    .all_scopes()
                    .iter()
                    .filter(|s| s.kind == ScopeKind::Bot)
                    .map(|s| s.id.as_str())
                    .collect();
                let Value::Object(periods) = periods else {
                    return Err(storage("Saved dispatch billing periods are invalid."));
                };
                if periods.len() != bots.len()
                    || periods
                        .iter()
                        .any(|(bot, p)| !bots.contains(bot.as_str()) || !p.as_str().is_some_and(is_billing_period))
                {
                    return Err(storage("Saved dispatch billing periods are invalid."));
                }
                let mut record = JsRecord::new();
                for (bot, p) in periods.iter() {
                    record.insert(bot.clone(), p.as_str().unwrap_or_default().to_owned());
                }
                Some(record)
            }
        };
        let recorded = state == DispatchState::Recorded;
        receipts.insert(
            key.clone(),
            SpendingDispatchReceipt {
                input,
                started_at,
                month_start_day: month_start_day as i64,
                billing_periods,
                state,
                cost_usd: if recorded { raw.get("costUsd").and_then(Value::as_f64) } else { None },
                finished_at: if recorded { raw.get("finishedAt").and_then(Value::as_f64) } else { None },
                acknowledged_at: raw.get("acknowledgedAt").and_then(Value::as_f64),
                acknowledged_before_cost: false,
            },
        );
    }
    result.dispatches = Some(receipts);
    result.bot_periods = Some(periods);
    assert_spending_capacity(&result)?;
    Ok(result)
}

fn receipt_input(raw: &Value) -> Result<SpendingDispatchInput, SpendingDispatchError> {
    let text = |k: &str| raw.get(k).and_then(Value::as_str).map(str::to_owned).ok_or_else(invalid_owner);
    let input = SpendingDispatchInput {
        dispatch_id: text("dispatchId")?,
        owner: owner_from_value(raw.get("owner").ok_or_else(invalid_owner)?)?,
        provider_id: text("providerId")?,
        model_id: text("modelId")?,
        counts: raw.get("counts").and_then(Value::as_bool).ok_or_else(invalid_owner)?,
    };
    normalize_spending_dispatch(&input)
}

/// `assertSpendingCapacity`.
pub fn assert_spending_capacity(document: &SpendingDocument) -> Result<(), SpendingDispatchError> {
    let full = document.runs.len() > 20_000
        || document.chats.len() > 20_000
        || document.bots.len() > 20_000
        || document.bot_periods.as_ref().is_some_and(|p| p.len() > 20_000)
        || document.dispatches.as_ref().is_some_and(|d| d.len() > RECEIPTS_LIMIT)
        || document.to_json().len() + 1 > BYTES_LIMIT;
    if full {
        return Err(SpendingDispatchError::new(
            DispatchErrorCode::Capacity,
            "The saved spending journal is full. Preserve the journal and contact support before sending more requests.",
        ));
    }
    Ok(())
}

/// `SpendingUnknownAcknowledgement`: only an explicit, current person Resume may issue one.
/// A token not issued by [`issue_spending_unknown_acknowledgement`] in this process is refused.
///
/// The proof lives inside the token behind a private type, as TS keeps it in a `WeakMap` keyed
/// by the token: it is dropped with the last copy of the token, so nothing accumulates.
#[derive(Debug, Clone)]
pub struct SpendingUnknownAcknowledgement {
    /// The dispatch.
    pub dispatch_id: String,
    proof: Option<Arc<AcknowledgementProof>>,
}

#[derive(Debug)]
struct AcknowledgementProof {
    dispatch_id: String,
    owner: SpendingOwner,
}

impl PartialEq for SpendingUnknownAcknowledgement {
    fn eq(&self, other: &Self) -> bool {
        self.dispatch_id == other.dispatch_id
            && match (&self.proof, &other.proof) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
    }
}

impl Eq for SpendingUnknownAcknowledgement {}

impl SpendingUnknownAcknowledgement {
    /// A token that arrived over an untrusted channel (`{ dispatchId }` in TS); it never verifies.
    pub fn untrusted(dispatch_id: &str) -> Self {
        Self { dispatch_id: dispatch_id.into(), proof: None }
    }
}

/// `issueSpendingUnknownAcknowledgement`.
pub fn issue_spending_unknown_acknowledgement(
    dispatch_id: &str,
    owner: &SpendingOwner,
) -> Result<SpendingUnknownAcknowledgement, SpendingDispatchError> {
    if !is_dispatch_id(dispatch_id) {
        return Err(SpendingDispatchError::new(DispatchErrorCode::Invalid, "Invalid spending acknowledgement."));
    }
    let owner = normalize_spending_owner(owner)?;
    let proof = AcknowledgementProof { dispatch_id: dispatch_id.to_owned(), owner };
    Ok(SpendingUnknownAcknowledgement { dispatch_id: dispatch_id.into(), proof: Some(Arc::new(proof)) })
}

/// `inspectSpendingUnknownAcknowledgement`.
pub fn inspect_spending_unknown_acknowledgement(
    token: &SpendingUnknownAcknowledgement,
) -> Result<(String, SpendingOwner), SpendingDispatchError> {
    token
        .proof
        .as_deref()
        .filter(|proof| proof.dispatch_id == token.dispatch_id)
        .map(|proof| (proof.dispatch_id.clone(), proof.owner.clone()))
        .ok_or_else(|| {
            SpendingDispatchError::new(
                DispatchErrorCode::Invalid,
                "Unknown spending can only be acknowledged by an explicit person Resume.",
            )
        })
}
