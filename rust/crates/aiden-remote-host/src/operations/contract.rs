//! `aiden-remote-operation-contract.ts`: the idempotency ledger and its durable snapshot.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};

use aiden_json::{Object, Value};
use tokio::sync::watch;

use crate::error::HostError;
use crate::util::{b64url, sha256};

/// `MAX_DURABLE_OPERATION_ENTRIES`.
pub const MAX_ENTRIES: usize = 10_000;
/// `MAX_DURABLE_JSON_DEPTH`.
pub const MAX_JSON_DEPTH: usize = 128;
/// `MAX_DURABLE_JSON_NODES`.
pub const MAX_JSON_NODES: usize = 100_000;
/// `MAX_DURABLE_JSON_KEYS`.
pub const MAX_JSON_KEYS: usize = 16_384;
/// `MAX_DURABLE_JSON_ARRAY_LENGTH`.
pub const MAX_JSON_ARRAY_LENGTH: usize = 16_384;
/// `MAX_DURABLE_JSON_STRING_LENGTH` (code points).
pub const MAX_JSON_STRING_LENGTH: usize = 1_048_576;
/// `MAX_DURABLE_JSON_RESULT_BYTES`.
pub const MAX_RESULT_BYTES: usize = 1_048_576;
/// `MAX_DURABLE_LEDGER_SNAPSHOT_BYTES`.
pub const MAX_SNAPSHOT_BYTES: usize = 16 * 1_048_576;
const DEFAULT_TTL_MS: i64 = 24 * 60 * 60 * 1_000;

/// `AidenOperationContractErrorCode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContractCode {
    /// `idempotency_conflict`.
    IdempotencyConflict,
    /// `idempotency_capacity`.
    IdempotencyCapacity,
    /// `idempotency_in_flight`.
    IdempotencyInFlight,
    /// `revision_conflict`.
    RevisionConflict,
    /// `capability_denied`.
    CapabilityDenied,
    /// `internal_error`.
    InternalError,
}

impl ContractCode {
    /// Wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::IdempotencyConflict => "idempotency_conflict",
            Self::IdempotencyCapacity => "idempotency_capacity",
            Self::IdempotencyInFlight => "idempotency_in_flight",
            Self::RevisionConflict => "revision_conflict",
            Self::CapabilityDenied => "capability_denied",
            Self::InternalError => "internal_error",
        }
    }

    /// Parses a wire name.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "idempotency_conflict" => Self::IdempotencyConflict,
            "idempotency_capacity" => Self::IdempotencyCapacity,
            "idempotency_in_flight" => Self::IdempotencyInFlight,
            "revision_conflict" => Self::RevisionConflict,
            "capability_denied" => Self::CapabilityDenied,
            "internal_error" => Self::InternalError,
            _ => return None,
        })
    }

    /// The matching remote error code.
    pub const fn error_code(self) -> aiden_remote_proto::ErrorCode {
        use aiden_remote_proto::ErrorCode as E;
        match self {
            Self::IdempotencyConflict => E::IdempotencyConflict,
            Self::IdempotencyCapacity => E::IdempotencyCapacity,
            Self::IdempotencyInFlight => E::IdempotencyInFlight,
            Self::RevisionConflict => E::RevisionConflict,
            Self::CapabilityDenied => E::CapabilityDenied,
            Self::InternalError => E::InternalError,
        }
    }
}

/// How an idempotent action failed.
#[derive(Debug, Clone, PartialEq)]
pub enum ActionError {
    /// An ordinary failure: recorded as a rejection, the caller sees the error.
    Failed(HostError),
    /// `AidenOperationContractError(code)` thrown by the action.
    Contract(ContractCode),
    /// `AidenOperationUnknownOutcomeError`: may have committed; the key never expires into a retry.
    UnknownOutcome,
    /// `AidenOperationNotExecutedError(cause)`: nothing changed; the key is forgotten.
    NotExecuted(HostError),
    /// `AidenOperationReplaySafeRetryError(cause)`: the action reconciles its own receipt.
    ReplaySafeRetry(HostError),
}

impl From<HostError> for ActionError {
    fn from(error: HostError) -> Self {
        Self::Failed(error)
    }
}

/// What a ledger call returns on failure.
#[derive(Debug, Clone, PartialEq)]
pub enum LedgerError {
    /// `AidenOperationContractError(code)`.
    Contract(ContractCode),
    /// `AidenOperationReplayedRejection(code)`.
    Replayed(ContractCode),
    /// The action's own error, first time only.
    Action(HostError),
}

impl LedgerError {
    /// The contract code, when there is one.
    pub fn contract_code(&self) -> Option<ContractCode> {
        match self {
            Self::Contract(code) | Self::Replayed(code) => Some(*code),
            Self::Action(_) => None,
        }
    }
}

/// `{ deviceId, route, resourceId, key }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationScope {
    /// Device id.
    pub device_id: String,
    /// Route label.
    pub route: String,
    /// Resource id.
    pub resource_id: String,
    /// `Idempotency-Key`.
    pub key: String,
}

impl OperationScope {
    /// Builds a scope.
    pub fn new(device_id: &str, route: &str, resource_id: &str, key: &str) -> Self {
        Self { device_id: device_id.into(), route: route.into(), resource_id: resource_id.into(), key: key.into() }
    }

    fn to_value(&self) -> Value {
        let mut object = Object::new();
        object.insert("deviceId", self.device_id.as_str().into());
        object.insert("route", self.route.as_str().into());
        object.insert("resourceId", self.resource_id.as_str().into());
        object.insert("key", self.key.as_str().into());
        Value::Object(object)
    }
}

/// `canonical(value)`: sorted-key JSON (keys compared like `localeCompare` on ASCII keys).
pub fn canonical(value: &Value) -> String {
    match value {
        Value::Array(items) => format!("[{}]", items.iter().map(canonical).collect::<Vec<_>>().join(",")),
        Value::Object(object) => {
            let mut entries: Vec<(&String, &Value)> = object.iter().collect();
            entries.sort_by(|a, b| locale_compare(a.0, b.0));
            let body: Vec<String> = entries
                .into_iter()
                .map(|(key, child)| {
                    format!("{}:{}", aiden_json::to_string(&Value::from(key.as_str())), canonical(child))
                })
                .collect();
            format!("{{{}}}", body.join(","))
        }
        other => aiden_json::to_string(other),
    }
}

/// An approximation of ICU root-collation `localeCompare` for identifier-like keys: case-insensitive
/// first, lowercase before uppercase on ties.
fn locale_compare(left: &str, right: &str) -> std::cmp::Ordering {
    let fold = |s: &str| s.to_lowercase();
    fold(left).cmp(&fold(right)).then_with(|| right.cmp(left))
}

fn digest(value: &Value) -> String {
    b64url(&sha256(canonical(value).as_bytes()))
}

fn internal() -> ContractCode {
    ContractCode::InternalError
}

/// Validates a durable JSON value (`cloneDurableJson` limits) and its serialized size.
pub fn assert_durable_result(value: &Value) -> Result<(), ContractCode> {
    struct Walk {
        nodes: usize,
        keys: usize,
    }
    fn string_ok(text: &aiden_json::JsString) -> bool {
        !text.has_lone_surrogates() && text.as_str().chars().count() <= MAX_JSON_STRING_LENGTH
    }
    fn visit(value: &Value, depth: usize, walk: &mut Walk, snapshot: bool) -> Result<(), ContractCode> {
        let (max_nodes, max_keys, max_array) = if snapshot {
            (MAX_JSON_NODES + MAX_ENTRIES, MAX_JSON_KEYS + MAX_ENTRIES * 8, MAX_ENTRIES)
        } else {
            (MAX_JSON_NODES, MAX_JSON_KEYS, MAX_JSON_ARRAY_LENGTH)
        };
        if depth > MAX_JSON_DEPTH {
            return Err(internal());
        }
        walk.nodes += 1;
        if walk.nodes > max_nodes {
            return Err(internal());
        }
        match value {
            Value::Null | Value::Bool(_) => Ok(()),
            Value::Number(n) => {
                if !n.is_finite() || (*n == 0.0 && n.is_sign_negative()) {
                    return Err(internal());
                }
                Ok(())
            }
            Value::String(text) => string_ok(text).then_some(()).ok_or_else(internal),
            Value::Array(items) => {
                if items.len() > max_array {
                    return Err(internal());
                }
                items.iter().try_for_each(|item| visit(item, depth + 1, walk, snapshot))
            }
            Value::Object(object) => {
                for (key, child) in object.iter() {
                    if key.chars().count() > MAX_JSON_STRING_LENGTH {
                        return Err(internal());
                    }
                    walk.keys += 1;
                    if walk.keys > max_keys {
                        return Err(internal());
                    }
                    visit(child, depth + 1, walk, snapshot)?;
                }
                Ok(())
            }
        }
    }
    visit(value, 0, &mut Walk { nodes: 0, keys: 0 }, false)?;
    if aiden_json::to_string(value).len() > MAX_RESULT_BYTES {
        return Err(internal());
    }
    Ok(())
}

/// `AidenOperationPhase`: the lifecycle of one idempotent Remote operation.
///
/// `Executing` is the only phase with a live owner in this process. `Unknown` has none: the effect
/// may or may not have committed, so nothing short of an authoritative reconciliation may leave it,
/// and neither time nor a repeated request reopens execution. Both serialize as the wire-stable
/// `in_flight`, so a restart turns `executing` into `unknown` without changing the stored shape.
#[derive(Debug, Clone, PartialEq)]
pub enum OperationPhase {
    /// The action runs in this process.
    Executing,
    /// The effect may have committed; only reconciliation settles it.
    Unknown,
    /// The settled result, replayable until `expires_at`.
    Fulfilled {
        /// Stored result.
        value: Value,
        /// Expiry.
        expires_at: i64,
    },
    /// The settled rejection, replayable until `expires_at`.
    Rejected {
        /// Durable contract code.
        code: ContractCode,
        /// Expiry.
        expires_at: i64,
    },
}

impl OperationPhase {
    /// Only a terminal outcome expires; unresolved work is kept indefinitely.
    pub fn expiry(&self) -> Option<i64> {
        match self {
            Self::Fulfilled { expires_at, .. } | Self::Rejected { expires_at, .. } => Some(*expires_at),
            _ => None,
        }
    }
}

/// `AidenOperationEvent`: one lifecycle event for [`advance_operation`].
#[derive(Debug, Clone, PartialEq)]
pub enum OperationEvent {
    /// The action fulfilled.
    ActionFulfilled {
        /// Stored result.
        value: Value,
        /// Expiry.
        expires_at: i64,
    },
    /// The action rejected.
    ActionRejected {
        /// Durable contract code.
        code: ContractCode,
        /// Expiry.
        expires_at: i64,
    },
    /// The result could not be durably represented.
    OutcomeLost,
    /// The outcome write failed after the in-memory phase settled.
    OutcomeUnrecorded,
    /// Reconciliation settled an unknown operation as fulfilled.
    ReconciledFulfilled {
        /// Stored result.
        value: Value,
        /// Expiry.
        expires_at: i64,
    },
    /// Reconciliation settled an unknown operation as rejected.
    ReconciledRejected {
        /// Durable contract code.
        code: ContractCode,
        /// Expiry.
        expires_at: i64,
    },
}

/// `advanceAidenOperation(phase, event)`: an event the phase does not accept changes nothing, so a
/// late or duplicate completion can never reopen or rewrite a settled outcome.
pub fn advance_operation(phase: OperationPhase, event: OperationEvent) -> OperationPhase {
    match event {
        OperationEvent::ActionFulfilled { value, expires_at } => match phase {
            OperationPhase::Executing => OperationPhase::Fulfilled { value, expires_at },
            other => other,
        },
        OperationEvent::ActionRejected { code, expires_at } => match phase {
            OperationPhase::Executing => OperationPhase::Rejected { code, expires_at },
            other => other,
        },
        OperationEvent::OutcomeLost => match phase {
            OperationPhase::Executing => OperationPhase::Unknown,
            other => other,
        },
        OperationEvent::OutcomeUnrecorded => match phase {
            OperationPhase::Fulfilled { .. } | OperationPhase::Rejected { .. } => OperationPhase::Unknown,
            other => other,
        },
        OperationEvent::ReconciledFulfilled { value, expires_at } => match phase {
            OperationPhase::Unknown => OperationPhase::Fulfilled { value, expires_at },
            other => other,
        },
        OperationEvent::ReconciledRejected { code, expires_at } => match phase {
            OperationPhase::Unknown => OperationPhase::Rejected { code, expires_at },
            other => other,
        },
    }
}

type Outcome = Result<Value, LedgerError>;

struct Entry {
    serial: u64,
    request_digest: String,
    operation_id: String,
    created_at: i64,
    phase: OperationPhase,
    waiters: Option<watch::Receiver<Option<Outcome>>>,
    being_recorded: bool,
}

struct Inner {
    entries: indexmap::IndexMap<String, Entry>,
    last_observed_at: i64,
    rollback: bool,
    serial: u64,
}

/// Ledger options.
#[derive(Clone)]
pub struct LedgerOptions {
    /// Entry cap (clamped to 1..=10,000).
    pub max_entries: usize,
    /// Settled-entry lifetime.
    pub ttl_ms: i64,
    /// Snapshot byte cap.
    pub max_snapshot_bytes: usize,
    /// Wall clock.
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// `op_…` id source (24 random bytes, base64url).
    pub operation_id: Arc<dyn Fn() -> String + Send + Sync>,
}

impl LedgerOptions {
    /// Defaults over a clock and an id source.
    pub fn new(now: Arc<dyn Fn() -> i64 + Send + Sync>, operation_id: Arc<dyn Fn() -> String + Send + Sync>) -> Self {
        Self {
            max_entries: MAX_ENTRIES,
            ttl_ms: DEFAULT_TTL_MS,
            max_snapshot_bytes: MAX_SNAPSHOT_BYTES,
            now,
            operation_id,
        }
    }
}

/// `AidenIdempotencyLedger`.
#[derive(Clone)]
pub struct IdempotencyLedger {
    inner: Arc<Mutex<Inner>>,
    options: LedgerOptions,
    /// Operations whose owner has not finished writing: every owner over this ledger sees them.
    pub(super) unfinished: Unfinished,
    /// Reads the saved entries in first, when they could not be read yet; false while they still
    /// cannot be.
    pub(super) ready: Option<ReadyCheck>,
}

/// See [`IdempotencyLedger::ready`].
pub(super) type ReadyCheck = Arc<dyn Fn(&IdempotencyLedger) -> bool + Send + Sync>;

fn is_operation_id(value: &str) -> bool {
    !value.is_empty() && value.encode_utf16().count() <= 128
}

fn snapshot_string(value: Option<&Value>) -> Result<String, ContractCode> {
    let text = value.and_then(Value::as_js_string).ok_or_else(internal)?;
    if text.as_str().is_empty() || text.has_lone_surrogates() || text.as_str().chars().count() > MAX_JSON_STRING_LENGTH
    {
        return Err(internal());
    }
    Ok(text.as_str().to_owned())
}

fn finite(value: Option<&Value>) -> Result<i64, ContractCode> {
    let number = value.and_then(Value::as_f64).filter(|n| n.is_finite()).ok_or_else(internal)?;
    #[allow(clippy::cast_possible_truncation, reason = "ledger timestamps are millisecond integers")]
    Ok(number as i64)
}

struct RestoredEntry {
    scope_digest: String,
    request_digest: String,
    operation_id: String,
    phase: OperationPhase,
    created_at: i64,
}

fn parse_entry(value: &Value) -> Result<RestoredEntry, ContractCode> {
    let record = value.as_object().ok_or_else(internal)?;
    let state = record.get("state").and_then(Value::as_str).ok_or_else(internal)?;
    let expected: &[&str] = match state {
        "in_flight" => &["scopeDigest", "requestDigest", "operationId", "state", "createdAt", "expiresAt"],
        "fulfilled" => &["scopeDigest", "requestDigest", "operationId", "state", "result", "createdAt", "expiresAt"],
        "rejected" => &["scopeDigest", "requestDigest", "operationId", "state", "errorCode", "createdAt", "expiresAt"],
        _ => return Err(internal()),
    };
    if record.len() != expected.len() || !expected.iter().all(|k| record.contains_key(k)) {
        return Err(internal());
    }
    let scope_digest = snapshot_string(record.get("scopeDigest"))?;
    let request_digest = snapshot_string(record.get("requestDigest"))?;
    let operation_id =
        record.get("operationId").and_then(Value::as_str).filter(|id| is_operation_id(id)).ok_or_else(internal)?;
    let created_at = finite(record.get("createdAt"))?;
    let expires = record.get("expiresAt").ok_or_else(internal)?;
    let phase = if state == "in_flight" {
        if !expires.is_null() {
            return Err(internal());
        }
        OperationPhase::Unknown
    } else {
        let expires_at = finite(Some(expires))?;
        if created_at > expires_at {
            return Err(internal());
        }
        if state == "fulfilled" {
            let result = record.get("result").ok_or_else(internal)?;
            assert_durable_result(result)?;
            OperationPhase::Fulfilled { value: result.clone(), expires_at }
        } else {
            let code =
                record.get("errorCode").and_then(Value::as_str).and_then(ContractCode::parse).ok_or_else(internal)?;
            OperationPhase::Rejected { code, expires_at }
        }
    };
    Ok(RestoredEntry { scope_digest, request_digest, operation_id: operation_id.to_owned(), phase, created_at })
}

/// What `begin` decided.
enum Begin {
    Replay(Value),
    Wait(watch::Receiver<Option<Outcome>>),
    Admitted { key: String, serial: u64, sender: watch::Sender<Option<Outcome>> },
}

fn lock(inner: &Mutex<Inner>) -> MutexGuard<'_, Inner> {
    inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl IdempotencyLedger {
    /// A ledger that holds nothing yet.
    pub fn empty(mut options: LedgerOptions) -> Self {
        options.max_entries = options.max_entries.clamp(1, MAX_ENTRIES);
        options.max_snapshot_bytes = options.max_snapshot_bytes.clamp(1, MAX_SNAPSHOT_BYTES);
        options.ttl_ms = options.ttl_ms.max(1);
        let last_observed_at = (options.now)();
        let inner = Inner { entries: indexmap::IndexMap::new(), last_observed_at, rollback: false, serial: 0 };
        Self { inner: Arc::new(Mutex::new(inner)), options, unfinished: Unfinished::default(), ready: None }
    }

    /// `new AidenIdempotencyLedger(snapshot?, options)`.
    pub fn new(snapshot: Option<&Value>, options: LedgerOptions) -> Result<Self, ContractCode> {
        let ledger = Self::empty(options);
        let options = &ledger.options;
        let mut inner = lock(&ledger.inner);
        let now = inner.last_observed_at;
        if let Some(snapshot) = snapshot {
            let record = snapshot.as_object().ok_or_else(internal)?;
            if record.len() != 3
                || record.get("version").and_then(Value::as_f64) != Some(1.0)
                || !record.contains_key("lastObservedAt")
            {
                return Err(internal());
            }
            let entries = record
                .get("entries")
                .and_then(Value::as_array)
                .filter(|e| e.len() <= MAX_ENTRIES)
                .ok_or_else(internal)?;
            let last = finite(record.get("lastObservedAt"))?;
            let parsed: Vec<RestoredEntry> = entries.iter().map(parse_entry).collect::<Result<_, _>>()?;
            if aiden_json::to_string(snapshot).len() > MAX_SNAPSHOT_BYTES.min(options.max_snapshot_bytes) {
                return Err(internal());
            }
            inner.last_observed_at = last;
            if now < last {
                inner.rollback = true;
            } else {
                inner.last_observed_at = now;
            }
            let retained: Vec<RestoredEntry> = parsed
                .into_iter()
                .filter(|e| {
                    matches!(e.phase, OperationPhase::Unknown)
                        || inner.rollback
                        || e.phase.expiry().is_some_and(|x| x > now)
                })
                .collect();
            if retained.len() > options.max_entries {
                return Err(ContractCode::IdempotencyCapacity);
            }
            for entry in retained {
                if inner.entries.values().any(|e| e.operation_id == entry.operation_id)
                    || inner.entries.contains_key(&entry.scope_digest)
                {
                    return Err(ContractCode::IdempotencyConflict);
                }
                inner.serial += 1;
                let serial = inner.serial;
                inner.entries.insert(
                    entry.scope_digest,
                    Entry {
                        serial,
                        request_digest: entry.request_digest,
                        operation_id: entry.operation_id,
                        created_at: entry.created_at,
                        phase: entry.phase,
                        waiters: None,
                        being_recorded: false,
                    },
                );
            }
        }
        let snapshot = ledger.build_snapshot(&inner);
        ledger.assert_budget(&snapshot)?;
        drop(inner);
        Ok(ledger)
    }

    /// Takes over the entries of `loaded`: everyone who holds this ledger now has them.
    pub(super) fn adopt(&self, loaded: &Self) {
        std::mem::swap(&mut *lock(&self.inner), &mut *lock(&loaded.inner));
    }

    fn observe(&self, inner: &mut Inner) -> i64 {
        let now = (self.options.now)();
        if now < inner.last_observed_at {
            inner.rollback = true;
        } else if now > inner.last_observed_at {
            inner.last_observed_at = now;
            inner.rollback = false;
        }
        now
    }

    fn prune(inner: &mut Inner, now: i64) {
        if inner.rollback {
            return;
        }
        inner.entries.retain(|_, e| e.being_recorded || e.phase.expiry().is_none_or(|x| x > now));
    }

    fn build_snapshot(&self, inner: &Inner) -> Value {
        let entries: Vec<Value> = inner
            .entries
            .iter()
            .map(|(scope_digest, entry)| {
                let mut o = Object::new();
                o.insert("scopeDigest", scope_digest.as_str().into());
                o.insert("requestDigest", entry.request_digest.as_str().into());
                o.insert("operationId", entry.operation_id.as_str().into());
                let state = match entry.phase {
                    OperationPhase::Fulfilled { .. } => "fulfilled",
                    OperationPhase::Rejected { .. } => "rejected",
                    _ => "in_flight",
                };
                o.insert("state", state.into());
                match &entry.phase {
                    OperationPhase::Rejected { code, .. } => {
                        o.insert("errorCode", code.as_str().into());
                    }
                    OperationPhase::Fulfilled { value, .. } => {
                        o.insert("result", value.clone());
                    }
                    _ => {}
                }
                o.insert("createdAt", entry.created_at.into());
                o.insert("expiresAt", entry.phase.expiry().map_or(Value::Null, Value::from));
                Value::Object(o)
            })
            .collect();
        let mut o = Object::new();
        o.insert("version", 1.into());
        o.insert("lastObservedAt", inner.last_observed_at.into());
        o.insert("entries", Value::Array(entries));
        Value::Object(o)
    }

    fn assert_budget(&self, snapshot: &Value) -> Result<(), ContractCode> {
        if aiden_json::to_string(snapshot).len() > self.options.max_snapshot_bytes {
            return Err(internal());
        }
        Ok(())
    }

    /// `snapshot()`.
    pub fn snapshot(&self) -> Result<Value, ContractCode> {
        let mut inner = lock(&self.inner);
        let now = self.observe(&mut inner);
        Self::prune(&mut inner, now);
        let snapshot = self.build_snapshot(&inner);
        self.assert_budget(&snapshot)?;
        Ok(snapshot)
    }

    /// `sizeForTesting()`.
    pub fn len(&self) -> usize {
        let mut inner = lock(&self.inner);
        let now = self.observe(&mut inner);
        Self::prune(&mut inner, now);
        inner.entries.len()
    }

    /// Whether the ledger holds nothing.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// `holds(scope)`.
    pub fn holds(&self, scope: &OperationScope) -> bool {
        let mut inner = lock(&self.inner);
        let now = self.observe(&mut inner);
        Self::prune(&mut inner, now);
        inner.entries.contains_key(&digest(&scope.to_value()))
    }

    fn begin(
        &self,
        scope: &OperationScope,
        input: &Value,
        recording: bool,
        reference: Option<&str>,
    ) -> Result<Begin, LedgerError> {
        let mut inner = lock(&self.inner);
        let now = self.observe(&mut inner);
        Self::prune(&mut inner, now);
        let key = digest(&scope.to_value());
        let request = digest(input);
        if let Some(existing) = inner.entries.get(&key) {
            if existing.request_digest != request {
                return Err(LedgerError::Contract(ContractCode::IdempotencyConflict));
            }
            return match &existing.phase {
                OperationPhase::Rejected { code, .. } => Err(LedgerError::Replayed(*code)),
                OperationPhase::Unknown => Err(LedgerError::Contract(ContractCode::IdempotencyInFlight)),
                OperationPhase::Fulfilled { value, .. } => Ok(Begin::Replay(value.clone())),
                OperationPhase::Executing => existing
                    .waiters
                    .clone()
                    .map(Begin::Wait)
                    .ok_or(LedgerError::Contract(ContractCode::IdempotencyInFlight)),
            };
        }
        if inner.rollback {
            return Err(LedgerError::Contract(ContractCode::IdempotencyInFlight));
        }
        if inner.entries.len() >= self.options.max_entries {
            return Err(LedgerError::Contract(ContractCode::IdempotencyCapacity));
        }
        let operation_id = reference.map_or_else(|| (self.options.operation_id)(), str::to_owned);
        if !is_operation_id(&operation_id) {
            return Err(LedgerError::Contract(ContractCode::InternalError));
        }
        if inner.entries.values().any(|e| e.operation_id == operation_id) {
            return Err(LedgerError::Contract(ContractCode::IdempotencyConflict));
        }
        let (sender, receiver) = watch::channel(None);
        inner.serial += 1;
        let serial = inner.serial;
        let created_at = now.max(inner.last_observed_at);
        inner.entries.insert(
            key.clone(),
            Entry {
                serial,
                request_digest: request,
                operation_id,
                created_at,
                phase: OperationPhase::Unknown,
                waiters: Some(receiver),
                being_recorded: recording,
            },
        );
        let snapshot = self.build_snapshot(&inner);
        if let Err(code) = self.assert_budget(&snapshot) {
            inner.entries.shift_remove(&key);
            return Err(LedgerError::Contract(code));
        }
        if let Some(entry) = inner.entries.get_mut(&key) {
            entry.phase = OperationPhase::Executing;
        }
        Ok(Begin::Admitted { key, serial, sender })
    }

    fn with_entry<R>(&self, key: &str, serial: u64, f: impl FnOnce(&mut Inner, &str) -> R) -> Option<R> {
        let mut inner = lock(&self.inner);
        if inner.entries.get(key).is_some_and(|e| e.serial == serial) { Some(f(&mut inner, key)) } else { None }
    }

    fn settle(
        &self,
        key: &str,
        serial: u64,
        event_for: impl FnOnce(&OperationPhase, i64) -> OperationEvent,
    ) -> Result<(), ContractCode> {
        self.with_entry(key, serial, |inner, key| {
            let now = self.observe(inner);
            let expires = now.max(inner.last_observed_at) + self.options.ttl_ms;
            let previous = inner.entries.get(key).map(|e| e.phase.clone());
            if let Some(previous) = previous.clone()
                && let Some(entry) = inner.entries.get_mut(key)
            {
                let event = event_for(&previous, expires);
                entry.phase = advance_operation(previous, event);
            }
            let snapshot = self.build_snapshot(inner);
            if let Err(code) = self.assert_budget(&snapshot) {
                if let (Some(entry), Some(previous)) = (inner.entries.get_mut(key), previous) {
                    // The outcome could not be recorded, so it is not a settled phase either.
                    entry.phase = advance_operation(previous, OperationEvent::OutcomeLost);
                }
                return Err(code);
            }
            Ok(())
        })
        .unwrap_or(Ok(()))
    }

    fn lose(&self, key: &str, serial: u64) {
        self.with_entry(key, serial, |inner, key| {
            if let Some(entry) = inner.entries.get_mut(key) {
                entry.phase = advance_operation(entry.phase.clone(), OperationEvent::OutcomeLost);
            }
        });
    }

    fn forget(&self, key: &str, serial: u64) {
        self.with_entry(key, serial, |inner, key| {
            inner.entries.shift_remove(key);
        });
    }

    async fn run<F>(&self, key: &str, serial: u64, action: F) -> Outcome
    where
        F: Future<Output = Result<Value, ActionError>>,
    {
        match action.await {
            Ok(value) => {
                if let Err(code) = assert_durable_result(&value) {
                    self.lose(key, serial);
                    return Err(LedgerError::Contract(code));
                }
                let stored = value.clone();
                match self.settle(key, serial, move |_, expires_at| OperationEvent::ActionFulfilled {
                    value: stored,
                    expires_at,
                }) {
                    Ok(()) => Ok(value),
                    Err(code) => {
                        self.lose(key, serial);
                        Err(LedgerError::Contract(code))
                    }
                }
            }
            Err(ActionError::UnknownOutcome) => {
                self.lose(key, serial);
                Err(LedgerError::Contract(ContractCode::IdempotencyInFlight))
            }
            Err(ActionError::NotExecuted(cause) | ActionError::ReplaySafeRetry(cause)) => {
                self.forget(key, serial);
                Err(LedgerError::Action(cause))
            }
            Err(error) => {
                let code = match &error {
                    ActionError::Contract(code) => *code,
                    _ => ContractCode::InternalError,
                };
                if self
                    .settle(key, serial, |_, expires_at| OperationEvent::ActionRejected { code, expires_at })
                    .is_err()
                {
                    self.lose(key, serial);
                    return Err(LedgerError::Contract(ContractCode::IdempotencyInFlight));
                }
                Err(match error {
                    ActionError::Failed(error) => LedgerError::Action(error),
                    _ => LedgerError::Contract(code),
                })
            }
        }
    }

    /// `execute(scope, input, action, reference?)`.
    pub async fn execute<F>(&self, scope: &OperationScope, input: &Value, action: F) -> Outcome
    where
        F: Future<Output = Result<Value, ActionError>>,
    {
        self.execute_with_reference(scope, input, action, None).await
    }

    /// `execute` with an explicit operation id (`AidenIdempotencyOperationReference`).
    pub async fn execute_with_reference<F>(
        &self,
        scope: &OperationScope,
        input: &Value,
        action: F,
        reference: Option<&str>,
    ) -> Outcome
    where
        F: Future<Output = Result<Value, ActionError>>,
    {
        match self.begin(scope, input, false, reference)? {
            Begin::Replay(value) => Ok(value),
            Begin::Wait(receiver) => wait(receiver).await,
            Begin::Admitted { key, serial, sender } => {
                let outcome = self.run(&key, serial, action).await;
                sender.send_replace(Some(outcome.clone()));
                outcome
            }
        }
    }

    /// Outcome-recording begin for [`super::durable::execute_durable`].
    pub(crate) fn begin_recorded(&self, scope: &OperationScope, input: &Value) -> Result<Recorded, LedgerError> {
        Ok(match self.begin(scope, input, true, None)? {
            Begin::Replay(value) => Recorded::Done(Ok(value)),
            Begin::Wait(receiver) => Recorded::Wait(receiver),
            Begin::Admitted { key, serial, sender } => {
                Recorded::Admitted(Ownership { ledger: self.clone(), key, serial, sender })
            }
        })
    }

    /// `reconcile(operationId, outcome)` / `finalize`.
    pub fn reconcile(&self, operation_id: &str, outcome: Result<Value, ContractCode>) -> Result<(), ContractCode> {
        if !is_operation_id(operation_id) {
            return Err(internal());
        }
        let found = {
            let mut inner = lock(&self.inner);
            let now = self.observe(&mut inner);
            Self::prune(&mut inner, now);
            inner
                .entries
                .iter()
                .find(|(_, e)| e.operation_id == operation_id)
                .map(|(k, e)| (k.clone(), e.serial, e.phase.clone()))
        };
        let Some((key, serial, phase)) = found else { return Err(ContractCode::IdempotencyInFlight) };
        match (&phase, &outcome) {
            (OperationPhase::Fulfilled { value, .. }, Ok(result)) => {
                assert_durable_result(result)?;
                return if canonical(value) == canonical(result) {
                    Ok(())
                } else {
                    Err(ContractCode::IdempotencyConflict)
                };
            }
            (OperationPhase::Rejected { code, .. }, Err(other)) => {
                return if code == other { Ok(()) } else { Err(ContractCode::IdempotencyConflict) };
            }
            (OperationPhase::Fulfilled { .. } | OperationPhase::Rejected { .. }, _) => {
                return Err(ContractCode::IdempotencyConflict);
            }
            (OperationPhase::Executing, _) => return Err(ContractCode::IdempotencyInFlight),
            (OperationPhase::Unknown, _) => {}
        }
        match outcome {
            Ok(value) => {
                assert_durable_result(&value)?;
                self.settle(&key, serial, |_, expires_at| OperationEvent::ReconciledFulfilled { value, expires_at })
            }
            Err(code) => self
                .settle(&key, serial, |_, expires_at| OperationEvent::ReconciledRejected { code, expires_at })
                .map_err(|_| internal()),
        }
    }
}

async fn wait(mut receiver: watch::Receiver<Option<Outcome>>) -> Outcome {
    loop {
        if let Some(outcome) = receiver.borrow().clone() {
            return outcome;
        }
        if receiver.changed().await.is_err() {
            return receiver.borrow().clone().unwrap_or(Err(LedgerError::Contract(ContractCode::IdempotencyInFlight)));
        }
    }
}

/// A recorded begin's result.
pub(crate) enum Recorded {
    Done(Outcome),
    Wait(watch::Receiver<Option<Outcome>>),
    Admitted(Ownership),
}

/// `AidenOperationOwnership` for an admitted, owner-recorded operation.
pub(crate) struct Ownership {
    ledger: IdempotencyLedger,
    key: String,
    serial: u64,
    sender: watch::Sender<Option<Outcome>>,
}

impl Ownership {
    pub(crate) fn receiver(&self) -> watch::Receiver<Option<Outcome>> {
        self.sender.subscribe()
    }

    pub(crate) async fn run<F>(&self, action: F) -> Outcome
    where
        F: Future<Output = Result<Value, ActionError>>,
    {
        self.ledger.run(&self.key, self.serial, action).await
    }

    pub(crate) fn forget(&self) {
        self.ledger.forget(&self.key, self.serial);
    }

    /// Marks a half-run action's outcome unknown (`Executing` -> `Unknown`).
    pub(crate) fn lose(&self) {
        self.ledger.lose(&self.key, self.serial);
    }

    pub(crate) fn recorded(&self) {
        self.ledger.with_entry(&self.key, self.serial, |inner, key| {
            if let Some(entry) = inner.entries.get_mut(key) {
                entry.being_recorded = false;
            }
        });
    }

    pub(crate) fn unrecorded(&self) {
        self.ledger.with_entry(&self.key, self.serial, |inner, key| {
            if let Some(entry) = inner.entries.get_mut(key) {
                entry.being_recorded = false;
                entry.phase = advance_operation(entry.phase.clone(), OperationEvent::OutcomeUnrecorded);
            }
        });
    }

    pub(crate) fn outcome_unknown(&self) -> bool {
        self.ledger
            .with_entry(&self.key, self.serial, |inner, key| {
                inner.entries.get(key).is_some_and(|e| matches!(e.phase, OperationPhase::Unknown))
            })
            .unwrap_or(false)
    }

    pub(crate) fn publish(&self, outcome: Outcome) {
        self.sender.send_replace(Some(outcome));
    }
}

/// `assertRevision(expected, current)`.
pub fn assert_revision(expected: &str, current: &str) -> Result<(), ContractCode> {
    if expected == current { Ok(()) } else { Err(ContractCode::RevisionConflict) }
}

/// `AidenDurableOperationRegistry`: which device owns each durable operation.
#[derive(Debug, Default, Clone)]
pub struct DurableOperationRegistry {
    owners: indexmap::IndexMap<String, String>,
}

impl DurableOperationRegistry {
    /// Restores `{ operationId, deviceId }[]`.
    pub fn new(entries: &[(String, String)]) -> Result<Self, ContractCode> {
        if entries.len() > MAX_ENTRIES {
            return Err(internal());
        }
        let mut owners = indexmap::IndexMap::new();
        for (operation_id, device_id) in entries {
            if !is_operation_id(operation_id) || !is_operation_id(device_id) || owners.contains_key(operation_id) {
                return Err(internal());
            }
            owners.insert(operation_id.clone(), device_id.clone());
        }
        Ok(Self { owners })
    }

    /// `start`.
    pub fn start(&mut self, operation_id: &str, device_id: &str) -> Result<(), ContractCode> {
        if !is_operation_id(operation_id) || !is_operation_id(device_id) {
            return Err(internal());
        }
        match self.owners.get(operation_id) {
            Some(existing) if existing != device_id => Err(ContractCode::CapabilityDenied),
            Some(_) => Ok(()),
            None if self.owners.len() >= MAX_ENTRIES => Err(ContractCode::IdempotencyCapacity),
            None => {
                self.owners.insert(operation_id.to_owned(), device_id.to_owned());
                Ok(())
            }
        }
    }

    /// `assertOwner`.
    pub fn assert_owner(&self, operation_id: &str, device_id: &str) -> Result<(), ContractCode> {
        if !is_operation_id(operation_id) || !is_operation_id(device_id) {
            return Err(internal());
        }
        if self.owners.get(operation_id).map(String::as_str) != Some(device_id) {
            return Err(ContractCode::CapabilityDenied);
        }
        Ok(())
    }

    /// `complete` / `remove`.
    pub fn complete(&mut self, operation_id: &str, device_id: &str) -> Result<(), ContractCode> {
        self.assert_owner(operation_id, device_id)?;
        self.owners.shift_remove(operation_id);
        Ok(())
    }

    /// `snapshot()`.
    pub fn snapshot(&self) -> Vec<(String, String)> {
        self.owners.iter().map(|(o, d)| (o.clone(), d.clone())).collect()
    }
}

/// Map used by [`super::durable`] for unfinished durable operations.
type Unfinished = Arc<Mutex<HashMap<String, watch::Receiver<Option<Outcome>>>>>;
