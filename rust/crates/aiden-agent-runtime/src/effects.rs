//! Tool-effect evidence outside the chat journal (`pi-runtime-effect-core.ts`,
//! `pi-runtime-effect-store.ts`): one record per run operation and per effectful tool call,
//! kept in `pi-runtime-effects.json` under `<userData>/rust-runs/` (plan D11) so a crash never
//! repeats an effect that may have escaped.
//!
//! The port keeps the TS store's contract:
//! - startup recovery is single-flight: concurrent callers share one recovery sweep, a failed
//!   startup stays closed and may retry, and a corrupt or unsupported store is quarantined
//!   without overwriting its bytes;
//! - preparation is durable before dispatch, and a failed terminal write leaves local unknown
//!   evidence that the next write or restart preserves;
//! - byte/count pressure prunes only terminal operations whose effects are recovered (or were
//!   never dispatched) and never evicts unknown evidence;
//! - chat deletion refuses live work and then removes terminal and unknown records, and chat
//!   reconciliation removes orphan history while keeping visible chats.
//!
//! Verification receipts ([`crate::verification`]) and workflow evidence
//! ([`crate::workflow_evidence`]) hang off this store and follow its chat deletion and
//! reconciliation; a failure there never fails the effect store.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use aiden_core::Clock;
use aiden_fs::store::{AccessHook, CacheFence};
use aiden_fs::{DataStore, DataStoreOptions, StoreError};
use aiden_json::{Object, Value};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// `MAX_PI_RUNTIME_OPERATIONS`.
pub const MAX_OPERATIONS: usize = 256;
/// `MAX_PI_RUNTIME_EFFECTS`.
pub const MAX_EFFECTS: usize = 2_048;
/// `MAX_PI_RUNTIME_SAFE_ARGUMENT_BYTES`.
pub const MAX_SAFE_ARGUMENT_BYTES: usize = 64 * 1024;
/// `MAX_PI_RUNTIME_JSON_NODES`.
pub const MAX_JSON_NODES: usize = 8_192;
/// `MAX_PI_RUNTIME_JSON_DEPTH`.
pub const MAX_JSON_DEPTH: usize = 32;
/// The store file.
pub const EFFECTS_FILE: &str = "pi-runtime-effects.json";
/// `MAX_STORE_BYTES` of the store.
pub const MAX_STORE_BYTES: u64 = 8 * 1024 * 1024;
/// `STORE_WRITE_HEADROOM_BYTES`: the room a write keeps free below [`MAX_STORE_BYTES`].
pub const STORE_WRITE_HEADROOM_BYTES: usize = 256 * 1024;
/// `STARTUP_CANCELLED`: recovery digest of a `prepared` effect (it never dispatched).
pub const STARTUP_CANCELLED_LABEL: &str = "startup_cancelled_before_dispatch";
/// `STARTUP_UNKNOWN`: recovery digest of a started never-replay effect.
pub const STARTUP_UNKNOWN_LABEL: &str = "startup_never_replay_outcome_unknown";
/// `STARTUP_INTERRUPTED`: recovery digest of a started replay-safe effect (not resumed).
pub const STARTUP_INTERRUPTED_LABEL: &str = "startup_safe_replay_not_resumed";
/// `EXPLICIT_CANCELLED`: digest of an explicit cancel before dispatch.
pub const EXPLICIT_CANCELLED_LABEL: &str = "cancelled_before_dispatch";
/// `TERMINAL_WRITE_UNKNOWN`: digest of a terminal write that could not be published.
pub const TERMINAL_WRITE_UNKNOWN_LABEL: &str = "terminal_persistence_failed_unknown";
/// The `rust-runs/` folder under the app's userData (plan D11).
pub const RUST_RUNS_DIR: &str = "rust-runs";

/// Replay policy (`never` unless a tool declares `safe`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Replay {
    /// Never replayed.
    #[default]
    Never,
    /// Safe to replay.
    Safe,
}

impl Replay {
    /// `piRuntimeReplayPolicy`: only an explicit `safe` declaration replays; anything else
    /// (absent, `never`, or an unknown word) is `never`.
    pub fn from_declaration(declared: Option<&str>) -> Self {
        if declared == Some("safe") { Self::Safe } else { Self::Never }
    }
}

/// `DurablePiRuntimeOperationState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationState {
    /// `running`.
    Running,
    /// `completed`.
    Completed,
    /// `app_cancelled`.
    AppCancelled,
    /// `provider_failed`.
    ProviderFailed,
    /// `host_failed`.
    HostFailed,
    /// `interrupted`.
    Interrupted,
}

impl OperationState {
    /// `isPiRuntimeOperationTerminal`.
    pub fn is_terminal(self) -> bool {
        self != Self::Running
    }
}

/// `DurablePiRuntimeEffectState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectState {
    /// `prepared`.
    Prepared,
    /// `dispatch_started`.
    DispatchStarted,
    /// `completed`.
    Completed,
    /// `remote_error`.
    RemoteError,
    /// `cancelled_before_dispatch`.
    CancelledBeforeDispatch,
    /// `unknown`.
    Unknown,
    /// `interrupted`.
    Interrupted,
}

impl EffectState {
    /// The wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Prepared => "prepared",
            Self::DispatchStarted => "dispatch_started",
            Self::Completed => "completed",
            Self::RemoteError => "remote_error",
            Self::CancelledBeforeDispatch => "cancelled_before_dispatch",
            Self::Unknown => "unknown",
            Self::Interrupted => "interrupted",
        }
    }

    /// `isPiRuntimeEffectTerminal`.
    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Prepared | Self::DispatchStarted)
    }
}

/// `"foreground" | "child"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Lane {
    /// The chat's own run.
    #[default]
    Foreground,
    /// A sub-agent.
    Child,
}

/// `DurablePiRuntimeOperation`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Operation {
    /// Always 1.
    pub version: u32,
    /// Operation id.
    pub operation_id: String,
    /// Run id.
    pub run_id: String,
    /// Session id.
    pub session_id: String,
    /// Chat id.
    pub chat_id: String,
    /// Lane.
    pub lane: Lane,
    /// Contribution revision.
    pub contribution_revision: u64,
    /// State.
    pub state: OperationState,
    /// Epoch ms.
    pub started_at: f64,
    /// Epoch ms.
    pub updated_at: f64,
}

/// `DurablePiRuntimeEffect`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Effect {
    /// Always 1.
    pub version: u32,
    /// Effect id.
    pub effect_id: String,
    /// Operation id.
    pub operation_id: String,
    /// Run id.
    pub run_id: String,
    /// Session id.
    pub session_id: String,
    /// Chat id.
    pub chat_id: String,
    /// Lane.
    pub lane: Lane,
    /// Turn id.
    pub turn_id: String,
    /// Provider call id.
    pub tool_call_id: String,
    /// Tool.
    pub tool_name: String,
    /// Replay policy.
    pub replay: Replay,
    /// State.
    pub state: EffectState,
    /// [`digest_arguments`] (or the snapshot digest when `arguments` is kept).
    pub argument_digest: String,
    /// Canonical arguments, kept only for `safe` replays.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<Value>,
    /// Epoch ms.
    pub prepared_at: f64,
    /// Epoch ms.
    pub updated_at: f64,
    /// [`terminal_digest`] of the outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_digest: Option<String>,
    /// When the recovery boundary was journaled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_recorded_at: Option<f64>,
}

impl Effect {
    /// Whether this record is terminal.
    pub fn is_terminal(&self) -> bool {
        self.state.is_terminal()
    }
}

/// `DurablePiRuntimeEffectDatabase`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EffectDatabase {
    /// Always 1.
    pub version: u32,
    /// Bumped on every write.
    pub revision: u64,
    /// Operations.
    pub operations: Vec<Operation>,
    /// Effects.
    pub effects: Vec<Effect>,
}

impl Default for EffectDatabase {
    fn default() -> Self {
        Self { version: 1, revision: 0, operations: Vec::new(), effects: Vec::new() }
    }
}

/// `isSafePiRuntimeIdentity`.
pub fn is_safe_identity(value: &str) -> bool {
    let len = value.encode_utf16().count();
    (1..=256).contains(&len) && value.trim() == value && !value.chars().any(|c| (c as u32) <= 0x1f || c as u32 == 0x7f)
}

/// `^[a-f0-9]{64}$`.
pub fn is_hex_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// An argument snapshot failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ArgumentError(pub &'static str);

fn utf16_sorted_keys(object: &Object) -> Vec<&String> {
    let mut keys: Vec<&String> = object.keys().collect();
    keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    keys
}

fn snapshot(value: &Value, nodes: &mut usize, depth: usize) -> Result<Value, ArgumentError> {
    if depth > MAX_JSON_DEPTH {
        return Err(ArgumentError("Pi runtime effect arguments are too deeply nested."));
    }
    *nodes += 1;
    if *nodes > MAX_JSON_NODES {
        return Err(ArgumentError("Pi runtime effect arguments contain too many values."));
    }
    Ok(match value {
        Value::Number(n) if !n.is_finite() => {
            return Err(ArgumentError("Pi runtime effect arguments are not JSON-safe."));
        }
        Value::Array(items) => {
            Value::Array(items.iter().map(|i| snapshot(i, nodes, depth + 1)).collect::<Result<_, _>>()?)
        }
        Value::Object(object) => {
            let mut out = Object::new();
            for key in utf16_sorted_keys(object) {
                if let Some(v) = object.get(key) {
                    out.insert(key.clone(), snapshot(v, nodes, depth + 1)?);
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    })
}

/// `snapshotPiRuntimeEffectArguments`: sorted, bounded, with its v1 digest.
pub fn snapshot_arguments(value: &Value) -> Result<(Value, String, String), ArgumentError> {
    let mut nodes = 0;
    let snap = snapshot(value, &mut nodes, 0)?;
    let canonical = aiden_json::to_string(&snap);
    if canonical.len() > MAX_SAFE_ARGUMENT_BYTES {
        return Err(ArgumentError("Pi runtime effect arguments exceed the durable replay limit."));
    }
    let mut hash = Sha256::new();
    hash.update(b"aiden-pi-runtime-effect-arguments-v1\0");
    hash.update(canonical.as_bytes());
    Ok((snap, canonical, hex(&hash.finalize())))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `digestPiRuntimeEffectArguments`: the v3 streaming digest, bounded but not size limited.
pub fn digest_arguments(value: &Value) -> Result<String, ArgumentError> {
    fn visit(hash: &mut Sha256, value: &Value, nodes: &mut usize, depth: usize) -> Result<(), ArgumentError> {
        if depth > MAX_JSON_DEPTH {
            return Err(ArgumentError("Pi runtime effect arguments are too deeply nested."));
        }
        *nodes += 1;
        if *nodes > MAX_JSON_NODES {
            return Err(ArgumentError("Pi runtime effect arguments contain too many values."));
        }
        match value {
            Value::Null => hash.update(b"n;"),
            Value::Bool(b) => hash.update(if *b { b"b1;" } else { b"b0;" }),
            Value::Number(n) => {
                if !n.is_finite() {
                    return Err(ArgumentError("Pi runtime effect arguments are not JSON-safe."));
                }
                hash.update(format!("d{};", aiden_json::to_string(value)).as_bytes());
            }
            Value::String(_) => {
                let encoded = aiden_json::to_string(value);
                hash.update(format!("s{}:", encoded.len()).as_bytes());
                hash.update(encoded.as_bytes());
                hash.update(b";");
            }
            Value::Array(items) => {
                hash.update(format!("a{}[", items.len()).as_bytes());
                for item in items {
                    visit(hash, item, nodes, depth + 1)?;
                }
                hash.update(b"]");
            }
            Value::Object(object) => {
                let keys = utf16_sorted_keys(object);
                hash.update(format!("o{}{{", keys.len()).as_bytes());
                for key in keys {
                    let encoded = aiden_json::to_string(&Value::String(key.clone().into()));
                    hash.update(format!("k{}:", encoded.len()).as_bytes());
                    hash.update(encoded.as_bytes());
                    hash.update(b";");
                    if let Some(v) = object.get(key) {
                        visit(hash, v, nodes, depth + 1)?;
                    }
                }
                hash.update(b"}");
            }
        }
        Ok(())
    }
    let mut hash = Sha256::new();
    hash.update(b"aiden-pi-runtime-effect-arguments-v3\0");
    let mut nodes = 0;
    visit(&mut hash, value, &mut nodes, 0)?;
    Ok(hex(&hash.finalize()))
}

/// `piRuntimeTerminalDigest(label)`.
pub fn terminal_digest(label: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(b"aiden-pi-runtime-effect-terminal-v1\0");
    hash.update(label.as_bytes());
    hex(&hash.finalize())
}

/// `StartPiRuntimeOperationInput`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartOperation {
    /// Operation id.
    pub operation_id: String,
    /// Run id.
    pub run_id: String,
    /// Session id.
    pub session_id: String,
    /// Chat id.
    pub chat_id: String,
    /// Lane.
    pub lane: Lane,
    /// Contribution revision.
    pub contribution_revision: u64,
}

/// `PreparePiRuntimeEffectInput`.
#[derive(Debug, Clone, PartialEq)]
pub struct PrepareEffect {
    /// The operation.
    pub operation: StartOperation,
    /// Effect id.
    pub effect_id: String,
    /// Turn id.
    pub turn_id: String,
    /// Provider call id.
    pub tool_call_id: String,
    /// Tool.
    pub tool_name: String,
    /// Replay policy.
    pub replay: Replay,
    /// Arguments.
    pub arguments: Value,
}

/// `DurablePiRuntimeEffectOwner`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectOwner {
    /// Effect id.
    pub effect_id: String,
    /// Operation id.
    pub operation_id: String,
    /// Run id.
    pub run_id: String,
    /// Chat id.
    pub chat_id: String,
}

/// An effect store failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EffectError {
    /// Invalid input or transition.
    #[error("{0}")]
    Invalid(String),
    /// The file failed.
    #[error("{0}")]
    Store(String),
}

impl From<StoreError> for EffectError {
    fn from(error: StoreError) -> Self {
        Self::Store(error.to_string())
    }
}

impl From<ArgumentError> for EffectError {
    fn from(error: ArgumentError) -> Self {
        Self::Invalid(error.0.to_owned())
    }
}

fn invalid(message: &str) -> EffectError {
    EffectError::Invalid(message.to_owned())
}

// --- Strict parsers (`parseDurablePiRuntime*`) -------------------------------------------------

fn number(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(n)) => Some(*n),
        _ => None,
    }
}

fn text<'a>(record: &'a Object, key: &str) -> Option<&'a str> {
    match record.get(key) {
        Some(Value::String(s)) => Some(s.as_str()),
        _ => None,
    }
}

fn timestamp(record: &Object, key: &str) -> Option<f64> {
    let value = number(record.get(key))?;
    (value.is_finite() && value >= 0.0).then_some(value)
}

fn nonnegative_integer(record: &Object, key: &str) -> Option<f64> {
    let value = number(record.get(key))?;
    let safe = value.is_finite() && value.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(&value);
    safe.then_some(value)
}

fn lane(record: &Object) -> Option<Lane> {
    match text(record, "lane")? {
        "foreground" => Some(Lane::Foreground),
        "child" => Some(Lane::Child),
        _ => None,
    }
}

fn operation_state(record: &Object) -> Option<OperationState> {
    match text(record, "state")? {
        "running" => Some(OperationState::Running),
        "completed" => Some(OperationState::Completed),
        "app_cancelled" => Some(OperationState::AppCancelled),
        "provider_failed" => Some(OperationState::ProviderFailed),
        "host_failed" => Some(OperationState::HostFailed),
        "interrupted" => Some(OperationState::Interrupted),
        _ => None,
    }
}

fn effect_state(record: &Object) -> Option<EffectState> {
    match text(record, "state")? {
        "prepared" => Some(EffectState::Prepared),
        "dispatch_started" => Some(EffectState::DispatchStarted),
        "completed" => Some(EffectState::Completed),
        "remote_error" => Some(EffectState::RemoteError),
        "cancelled_before_dispatch" => Some(EffectState::CancelledBeforeDispatch),
        "unknown" => Some(EffectState::Unknown),
        "interrupted" => Some(EffectState::Interrupted),
        _ => None,
    }
}

fn replay(record: &Object) -> Option<Replay> {
    match text(record, "replay")? {
        "safe" => Some(Replay::Safe),
        "never" => Some(Replay::Never),
        _ => None,
    }
}

fn exact_keys(record: &Object, required: &[&str], optional: &[&str]) -> bool {
    required.iter().all(|key| record.contains_key(key))
        && record.keys().all(|key| {
            let key = key.as_str();
            required.contains(&key) || optional.contains(&key)
        })
}

fn safe_identities(record: &Object, keys: &[&str]) -> bool {
    keys.iter().all(|key| text(record, key).is_some_and(is_safe_identity))
}

/// `parseDurablePiRuntimeEffectOwner`.
pub fn parse_owner(value: &Value) -> Option<EffectOwner> {
    let Value::Object(record) = value else { return None };
    if !exact_keys(record, &["effectId", "operationId", "runId", "chatId"], &[])
        || !safe_identities(record, &["effectId", "operationId", "runId", "chatId"])
    {
        return None;
    }
    Some(EffectOwner {
        effect_id: text(record, "effectId")?.to_owned(),
        operation_id: text(record, "operationId")?.to_owned(),
        run_id: text(record, "runId")?.to_owned(),
        chat_id: text(record, "chatId")?.to_owned(),
    })
}

/// `parseDurablePiRuntimeOperation`.
pub fn parse_operation(value: &Value) -> Option<Operation> {
    let Value::Object(record) = value else { return None };
    if !exact_keys(
        record,
        &[
            "version",
            "operationId",
            "runId",
            "sessionId",
            "chatId",
            "lane",
            "contributionRevision",
            "state",
            "startedAt",
            "updatedAt",
        ],
        &[],
    ) || number(record.get("version")) != Some(1.0)
        || !safe_identities(record, &["operationId", "runId", "sessionId", "chatId"])
    {
        return None;
    }
    let lane = lane(record)?;
    let contribution_revision = nonnegative_integer(record, "contributionRevision")?;
    let state = operation_state(record)?;
    let started_at = timestamp(record, "startedAt")?;
    let updated_at = timestamp(record, "updatedAt")?;
    if updated_at < started_at {
        return None;
    }
    Some(Operation {
        version: 1,
        operation_id: text(record, "operationId")?.to_owned(),
        run_id: text(record, "runId")?.to_owned(),
        session_id: text(record, "sessionId")?.to_owned(),
        chat_id: text(record, "chatId")?.to_owned(),
        lane,
        contribution_revision: contribution_revision as u64,
        state,
        started_at,
        updated_at,
    })
}

/// `parseDurablePiRuntimeEffect`.
pub fn parse_effect(value: &Value) -> Option<Effect> {
    let Value::Object(record) = value else { return None };
    if !exact_keys(
        record,
        &[
            "version",
            "effectId",
            "operationId",
            "runId",
            "sessionId",
            "chatId",
            "lane",
            "turnId",
            "toolCallId",
            "toolName",
            "replay",
            "state",
            "argumentDigest",
            "preparedAt",
            "updatedAt",
        ],
        &["arguments", "terminalDigest", "recoveryRecordedAt"],
    ) || number(record.get("version")) != Some(1.0)
        || !safe_identities(
            record,
            &["effectId", "operationId", "runId", "sessionId", "chatId", "turnId", "toolCallId", "toolName"],
        )
    {
        return None;
    }
    let lane = lane(record)?;
    let replay = replay(record)?;
    let state = effect_state(record)?;
    let argument_digest = text(record, "argumentDigest")?;
    if !is_hex_digest(argument_digest) {
        return None;
    }
    let prepared_at = timestamp(record, "preparedAt")?;
    let updated_at = timestamp(record, "updatedAt")?;
    if updated_at < prepared_at {
        return None;
    }
    let recovery_recorded_at = match record.get("recoveryRecordedAt") {
        None => None,
        Some(_) => {
            let recorded = timestamp(record, "recoveryRecordedAt")?;
            if recorded < updated_at {
                return None;
            }
            Some(recorded)
        }
    };
    let terminal = state.is_terminal();
    let terminal_digest = match record.get("terminalDigest") {
        None => {
            if terminal {
                return None;
            }
            None
        }
        Some(_) => {
            let digest = text(record, "terminalDigest")?;
            if !terminal || !is_hex_digest(digest) {
                return None;
            }
            Some(digest.to_owned())
        }
    };
    let arguments = match (replay, record.get("arguments")) {
        (Replay::Never, None) => None,
        (Replay::Never, Some(_)) => return None,
        (Replay::Safe, None) => return None,
        (Replay::Safe, Some(arguments)) => {
            let (snapshot, _, digest) = snapshot_arguments(arguments).ok()?;
            if digest != argument_digest {
                return None;
            }
            Some(snapshot)
        }
    };
    Some(Effect {
        version: 1,
        effect_id: text(record, "effectId")?.to_owned(),
        operation_id: text(record, "operationId")?.to_owned(),
        run_id: text(record, "runId")?.to_owned(),
        session_id: text(record, "sessionId")?.to_owned(),
        chat_id: text(record, "chatId")?.to_owned(),
        lane,
        turn_id: text(record, "turnId")?.to_owned(),
        tool_call_id: text(record, "toolCallId")?.to_owned(),
        tool_name: text(record, "toolName")?.to_owned(),
        replay,
        state,
        argument_digest: argument_digest.to_owned(),
        arguments,
        prepared_at,
        updated_at,
        terminal_digest,
        recovery_recorded_at,
    })
}

/// `parseDurablePiRuntimeEffectDatabase`: exact schema plus cross-record invariants.
pub fn parse_database(value: &Value) -> Option<EffectDatabase> {
    let Value::Object(record) = value else { return None };
    if !exact_keys(record, &["version", "revision", "operations", "effects"], &[])
        || number(record.get("version")) != Some(1.0)
    {
        return None;
    }
    nonnegative_integer(record, "revision")?;
    let Value::Array(operation_values) = record.get("operations")? else { return None };
    let Value::Array(effect_values) = record.get("effects")? else { return None };
    if operation_values.len() > MAX_OPERATIONS || effect_values.len() > MAX_EFFECTS {
        return None;
    }
    let operations: Vec<Operation> = operation_values.iter().map(parse_operation).collect::<Option<_>>()?;
    let effects: Vec<Effect> = effect_values.iter().map(parse_effect).collect::<Option<_>>()?;
    let operation_ids: HashSet<&str> = operations.iter().map(|o| o.operation_id.as_str()).collect();
    if operation_ids.len() != operations.len() {
        return None;
    }
    let effect_ids: HashSet<&str> = effects.iter().map(|e| e.effect_id.as_str()).collect();
    if effect_ids.len() != effects.len() {
        return None;
    }
    let operations_by_id: BTreeMap<&str, &Operation> =
        operations.iter().map(|o| (o.operation_id.as_str(), o)).collect();
    let mut tool_calls: HashSet<(&str, &str, &str)> = HashSet::new();
    for effect in &effects {
        let operation = operations_by_id.get(effect.operation_id.as_str())?;
        if operation.run_id != effect.run_id
            || operation.session_id != effect.session_id
            || operation.chat_id != effect.chat_id
            || operation.lane != effect.lane
        {
            return None;
        }
        if !tool_calls.insert((effect.operation_id.as_str(), effect.turn_id.as_str(), effect.tool_call_id.as_str())) {
            return None;
        }
    }
    Some(EffectDatabase { version: 1, revision: nonnegative_integer(record, "revision")? as u64, operations, effects })
}

// --- The store --------------------------------------------------------------------------------

struct Startup {
    running: bool,
    attempt: u64,
    outcome: Option<(u64, Result<(), EffectError>)>,
    initialized: bool,
    waiters: usize,
}

impl Startup {
    fn new() -> Self {
        Self { running: false, attempt: 0, outcome: None, initialized: false, waiters: 0 }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Byte size the store's writes produce: `JSON.stringify(database, null, 2) + "\n"`.
pub fn serialized_database_bytes(database: &EffectDatabase) -> usize {
    let value = aiden_json::to_value(database).unwrap_or(Value::Null);
    aiden_json::to_string_pretty(&value).len() + 1
}

/// `pruneOneTerminalOperation`: the least-recently updated terminal operation whose effects are
/// all recovered (or were never dispatched). Unknown effects without a recovery marker block
/// their operation from ever being pruned.
fn prune_one_terminal_operation(database: &mut EffectDatabase) -> bool {
    let candidate = database
        .operations
        .iter()
        .filter(|operation| operation.state.is_terminal())
        .filter(|operation| {
            !database.effects.iter().any(|effect| {
                effect.operation_id == operation.operation_id
                    && effect.state != EffectState::CancelledBeforeDispatch
                    && effect.recovery_recorded_at.is_none()
            })
        })
        .min_by(|left, right| {
            left.updated_at.total_cmp(&right.updated_at).then_with(|| left.operation_id.cmp(&right.operation_id))
        })
        .map(|operation| operation.operation_id.clone());
    let Some(operation_id) = candidate else { return false };
    database.operations.retain(|operation| operation.operation_id != operation_id);
    database.effects.retain(|effect| effect.operation_id != operation_id);
    true
}

/// `pruneToWritableSize`: keep the write below the store ceiling.
fn prune_to_writable_size(database: &mut EffectDatabase) -> Result<(), EffectError> {
    while serialized_database_bytes(database) > MAX_STORE_BYTES as usize - STORE_WRITE_HEADROOM_BYTES {
        if !prune_one_terminal_operation(database) {
            return Err(invalid("Pi runtime effect history is at byte capacity."));
        }
    }
    Ok(())
}

/// `makeDataStore`, with the DataStore's own hooks exposed as test seams.
pub fn effect_data_store(
    root: impl Into<PathBuf>,
    clock: Arc<dyn Clock>,
    before_access: Option<AccessHook>,
    before_write_publish: Option<CacheFence<EffectDatabase>>,
) -> DataStore<EffectDatabase> {
    let options = DataStoreOptions {
        before_access,
        max_bytes: Some(MAX_STORE_BYTES),
        file_mode: Some(0o600),
        normalize: Some(Arc::new(|value: &Value| parse_database(value).unwrap_or_default())),
        is_safe: Some(Arc::new(|value: &Value| parse_database(value).is_some())),
        reload_before_write: false,
        reject_corrupt_write: true,
        reject_unsafe_write: true,
        before_write_publish,
        clock,
        ..DataStoreOptions::default()
    };
    DataStore::at(EFFECTS_FILE, EffectDatabase::default(), root, options)
}

/// `PiRuntimeEffectStore`: process-owned durable effect evidence for foreground and child runs.
/// It stores replay arguments only for explicitly safe tools and never retries an effect by
/// itself; whether an operation resumes remains a harness policy decision.
pub struct EffectStore {
    store: DataStore<EffectDatabase>,
    clock: Arc<dyn Clock>,
    verification: Arc<crate::verification::PiVerificationStore>,
    workflow_evidence: Arc<crate::workflow_evidence::WorkflowEvidenceStore>,
    receipt_catch_up: Mutex<Option<std::thread::JoinHandle<()>>>,
    startup: Mutex<Startup>,
    wake: Condvar,
    /// A terminal write that could not be published: same-process unknown evidence.
    local_unknown: Mutex<BTreeMap<String, Effect>>,
    /// Completed startup sweeps (observability for the single-flight contract).
    startup_sweeps: AtomicUsize,
    /// Startup recovery attempts, failed ones included (TS `loadCalls`).
    startup_attempts: AtomicUsize,
}

impl EffectStore {
    /// A store rooted at `root` (use [`EffectStore::open`] for the app profile).
    pub fn new(root: impl Into<PathBuf>, clock: Arc<dyn Clock>) -> Self {
        let root = root.into();
        let verification = Arc::new(crate::verification::PiVerificationStore::open(&root, clock.clone()));
        Self::from_data_store_with_verification(
            effect_data_store(root.clone(), clock.clone(), None, None),
            &root,
            clock,
            verification,
        )
    }

    /// The app's store under `<userData>/rust-runs/` (plan D11).
    pub fn open(user_data: impl AsRef<Path>, clock: Arc<dyn Clock>) -> Self {
        Self::new(user_data.as_ref().join(RUST_RUNS_DIR), clock)
    }

    /// A store over a caller-built `DataStore` (fault injection, alternate roots).
    pub fn from_data_store(store: DataStore<EffectDatabase>, clock: Arc<dyn Clock>) -> Self {
        let root =
            store.path().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_else(|| PathBuf::from("."));
        let verification = Arc::new(crate::verification::PiVerificationStore::open(&root, clock.clone()));
        Self::from_data_store_with_verification(store, &root, clock, verification)
    }

    fn from_data_store_with_verification(
        store: DataStore<EffectDatabase>,
        root: &Path,
        clock: Arc<dyn Clock>,
        verification: Arc<crate::verification::PiVerificationStore>,
    ) -> Self {
        let workflow_evidence = Arc::new(crate::workflow_evidence::WorkflowEvidenceStore::open(
            Arc::clone(&verification),
            root,
            clock.clone(),
        ));
        Self {
            store,
            clock,
            verification,
            workflow_evidence,
            receipt_catch_up: Mutex::new(None),
            startup: Mutex::new(Startup::new()),
            wake: Condvar::new(),
            local_unknown: Mutex::new(BTreeMap::new()),
            startup_sweeps: AtomicUsize::new(0),
            startup_attempts: AtomicUsize::new(0),
        }
    }

    /// Private host verification receipt store (`PiRuntimeEffectStore.verification`).
    #[must_use]
    pub fn verification(&self) -> &Arc<crate::verification::PiVerificationStore> {
        &self.verification
    }

    /// Private workflow lessons backed by those receipts (`PiRuntimeEffectStore.workflowEvidence`).
    #[must_use]
    pub fn workflow_evidence(&self) -> &Arc<crate::workflow_evidence::WorkflowEvidenceStore> {
        &self.workflow_evidence
    }

    /// Wait for any startup verification-receipt catch-up to finish; failures are absorbed.
    pub fn settle_verification_receipts(&self) {
        let handle = lock(&self.receipt_catch_up).take();
        if let Some(h) = handle {
            drop(h.join());
        }
    }

    fn publish_operation_verification(verification: &crate::verification::PiVerificationStore, finished: &Operation) {
        let scope = crate::verification::verification_run_scope(&finished.run_id, &finished.session_id);
        let snapshot_bytes = serde_json::to_vec(finished).unwrap_or_default();
        let result = match finished.state {
            OperationState::Completed => crate::verification::VerificationResult::Passed,
            OperationState::AppCancelled => crate::verification::VerificationResult::NotRun,
            _ => crate::verification::VerificationResult::Inconclusive,
        };
        drop(verification.record(
            &finished.chat_id,
            &scope,
            crate::verification::HostVerificationInput {
                check_id: crate::verification::verification_identity("check", &finished.operation_id),
                run_id: crate::verification::verification_identity("run", &finished.run_id),
                turn_id: crate::verification::verification_identity("turn", &finished.operation_id),
                artifact_id: crate::verification::verification_identity("artifact", &finished.operation_id),
                kind: crate::verification::VerificationKind::ResponseEnded,
                snapshot: crate::verification::verification_snapshot(&snapshot_bytes),
                result,
                evidence: None,
                cancelled: false,
            },
        ));
    }

    /// `currentTime()`: a non-negative finite clock reading.
    fn current_time(&self) -> Result<f64, EffectError> {
        let value = self.clock.now_ms() as f64;
        if !value.is_finite() || value < 0.0 {
            return Err(invalid("Invalid Pi effect-store clock."));
        }
        Ok(value)
    }

    fn require_initialized(&self) -> Result<(), EffectError> {
        if lock(&self.startup).initialized {
            Ok(())
        } else {
            Err(invalid("Pi runtime effect storage is not initialized."))
        }
    }

    /// A snapshot of the database (including same-process local unknown evidence).
    pub fn database(&self) -> Result<EffectDatabase, EffectError> {
        let mut database = self.store.load()?;
        let local = lock(&self.local_unknown);
        for effect in &mut database.effects {
            if let Some(known) = local.get(&effect.effect_id) {
                *effect = known.clone();
            }
        }
        Ok(database)
    }

    /// Startup recovery sweeps that committed (successful attempts only).
    pub fn startup_sweeps(&self) -> usize {
        self.startup_sweeps.load(Ordering::SeqCst)
    }

    /// Startup recovery attempts this store ran, failed ones included. Concurrent callers that
    /// share one attempt count once.
    pub fn startup_attempts(&self) -> usize {
        self.startup_attempts.load(Ordering::SeqCst)
    }

    /// Callers currently waiting on another caller's startup recovery.
    pub fn waiting_startup_callers(&self) -> usize {
        lock(&self.startup).waiters
    }

    /// `initialize()`: every caller crosses one startup boundary. Concurrent callers share a
    /// single recovery sweep; a failed attempt stays closed for its waiters and later callers
    /// may retry; corrupt or unsafe snapshots stay quarantined in the store's cache, so
    /// repairing the file needs a fresh store.
    pub fn initialize(&self) -> Result<(), EffectError> {
        loop {
            let mut guard = lock(&self.startup);
            if guard.initialized {
                return Ok(());
            }
            if guard.running {
                let seen = guard.attempt;
                guard.waiters += 1;
                while guard.running && guard.attempt == seen {
                    guard = self.wake.wait(guard).unwrap_or_else(std::sync::PoisonError::into_inner);
                }
                guard.waiters -= 1;
                if guard.initialized {
                    return Ok(());
                }
                if let Some((attempt, outcome)) = &guard.outcome
                    && *attempt == seen
                {
                    return outcome.clone();
                }
                continue;
            }
            guard.running = true;
            guard.attempt += 1;
            let attempt = guard.attempt;
            drop(guard);
            let outcome = self.initialize_once();
            let mut guard = lock(&self.startup);
            guard.running = false;
            guard.outcome = Some((attempt, outcome.clone()));
            if outcome.is_ok() {
                guard.initialized = true;
            }
            self.wake.notify_all();
            drop(guard);
            return outcome;
        }
    }

    /// `initializeOnce()`: recover one interrupted run, then release evidence.
    fn initialize_once(&self) -> Result<(), EffectError> {
        self.startup_attempts.fetch_add(1, Ordering::SeqCst);
        self.store.load()?;
        if self.store.loaded_from_corrupt_file()? {
            return Err(invalid("Pi runtime effect storage is unreadable and was preserved."));
        }
        if self.store.loaded_from_unsafe_file()? {
            return Err(invalid("Pi runtime effect storage has an unsupported shape and was preserved."));
        }
        let restart_at = self.current_time()?;
        self.store.mutate(|database| {
            let mut changed = false;
            for effect in &mut database.effects {
                if effect.state.is_terminal() {
                    continue;
                }
                changed = true;
                let updated_at = effect.updated_at.max(restart_at);
                let (state, label) = match effect.state {
                    EffectState::Prepared => (EffectState::CancelledBeforeDispatch, STARTUP_CANCELLED_LABEL),
                    _ if effect.replay == Replay::Never => (EffectState::Unknown, STARTUP_UNKNOWN_LABEL),
                    _ => (EffectState::Interrupted, STARTUP_INTERRUPTED_LABEL),
                };
                effect.state = state;
                effect.updated_at = updated_at;
                effect.terminal_digest = Some(terminal_digest(label));
            }
            for operation in &mut database.operations {
                if operation.state == OperationState::Running {
                    changed = true;
                    operation.state = OperationState::Interrupted;
                    operation.updated_at = operation.updated_at.max(restart_at);
                }
            }
            if changed {
                database.revision += 1;
            }
            Ok(())
        })?;
        self.startup_sweeps.fetch_add(1, Ordering::SeqCst);
        // Terminal operations are the durable publication outbox for verification receipts,
        // retried off the startup path. Failures are absorbed so unreadable receipts never
        // block startup.
        if let Ok(database) = self.store.load() {
            let terminal: Vec<Operation> =
                database.operations.into_iter().filter(|op| op.state != OperationState::Running).collect();
            if !terminal.is_empty() {
                let verification = Arc::clone(&self.verification);
                if let Ok(handle) =
                    std::thread::Builder::new().name("aiden-verification-catchup".into()).spawn(move || {
                        for op in &terminal {
                            Self::publish_operation_verification(&verification, op);
                        }
                    })
                {
                    *lock(&self.receipt_catch_up) = Some(handle);
                }
            }
        }
        Ok(())
    }

    fn mutate<R>(&self, f: impl FnOnce(&mut EffectDatabase, f64) -> Result<R, EffectError>) -> Result<R, EffectError> {
        let now = self.current_time()?;
        let mut outcome: Option<Result<R, EffectError>> = None;
        let written = self.store.mutate(|database| {
            let mut next = database.clone();
            match f(&mut next, now) {
                Ok(value) => {
                    *database = next;
                    outcome = Some(Ok(value));
                    Ok(())
                }
                Err(error) => {
                    outcome = Some(Err(error.clone()));
                    Err(StoreError::other(error.to_string()))
                }
            }
        });
        match outcome {
            Some(Err(error)) => Err(error),
            Some(Ok(value)) => {
                written.map_err(EffectError::from)?;
                Ok(value)
            }
            None => {
                written.map_err(EffectError::from)?;
                Err(invalid("The effect store did not run the update."))
            }
        }
    }

    /// `startOperation`.
    pub fn start_operation(&self, input: &StartOperation) -> Result<Operation, EffectError> {
        self.require_initialized()?;
        for id in [&input.operation_id, &input.run_id, &input.session_id, &input.chat_id] {
            if !is_safe_identity(id) {
                return Err(invalid("Invalid Pi runtime operation preparation."));
            }
        }
        self.mutate(|database, now| {
            if let Some(existing) = database.operations.iter().find(|o| o.operation_id == input.operation_id) {
                let same = existing.run_id == input.run_id
                    && existing.session_id == input.session_id
                    && existing.chat_id == input.chat_id
                    && existing.lane == input.lane
                    && existing.contribution_revision == input.contribution_revision;
                return if same {
                    Ok(existing.clone())
                } else {
                    Err(invalid("Pi runtime operation identity was reused."))
                };
            }
            while database.operations.len() >= MAX_OPERATIONS {
                if !prune_one_terminal_operation(database) {
                    return Err(invalid("Pi runtime operation history is at capacity."));
                }
            }
            let operation = Operation {
                version: 1,
                operation_id: input.operation_id.clone(),
                run_id: input.run_id.clone(),
                session_id: input.session_id.clone(),
                chat_id: input.chat_id.clone(),
                lane: input.lane,
                contribution_revision: input.contribution_revision,
                state: OperationState::Running,
                started_at: now,
                updated_at: now,
            };
            database.operations.push(operation.clone());
            database.revision += 1;
            prune_to_writable_size(database)?;
            Ok(operation)
        })
    }

    /// `finishOperation`: every effect of the operation must already be terminal.
    pub fn finish_operation(&self, operation_id: &str, state: OperationState) -> Result<Operation, EffectError> {
        self.require_initialized()?;
        if !is_safe_identity(operation_id) || state == OperationState::Running {
            return Err(invalid("Invalid Pi runtime operation completion."));
        }
        let now = self.current_time()?;
        let local = lock(&self.local_unknown).clone();
        let local_terminal: Vec<Effect> =
            local.values().filter(|effect| effect.operation_id == operation_id).cloned().collect();
        let finished = self.mutate(|database, _| {
            let Some(index) = database.operations.iter().position(|o| o.operation_id == operation_id) else {
                return Err(invalid("Pi runtime operation was not found."));
            };
            for effect in &mut database.effects {
                if let Some(known) = local.get(&effect.effect_id)
                    && known.operation_id == operation_id
                {
                    *effect = known.clone();
                }
            }
            if database.operations[index].state.is_terminal() {
                if database.operations[index].state == state {
                    if !local_terminal.is_empty() {
                        database.revision += 1;
                    }
                    return Ok(database.operations[index].clone());
                }
                return Err(invalid("Pi runtime operation is already terminal."));
            }
            if database.effects.iter().any(|effect| effect.operation_id == operation_id && !effect.is_terminal()) {
                return Err(invalid("Pi runtime operation has an unsettled effect."));
            }
            let operation = &mut database.operations[index];
            operation.state = state;
            operation.updated_at = operation.updated_at.max(now);
            database.revision += 1;
            Ok(operation.clone())
        })?;
        for effect in &local_terminal {
            lock(&self.local_unknown).remove(&effect.effect_id);
        }
        Self::publish_operation_verification(&self.verification, &finished);
        Ok(finished)
    }

    /// The harness's finish (`finishEffectOperation`): live effects of the operation close with
    /// it the way the TS harness closes its tracked effects (a prepared one is cancelled before
    /// dispatch, a started `never` effect is `unknown`, a `safe` one `interrupted`, each with the
    /// same terminal digest), then the operation finishes.
    pub fn finish_operation_closing(
        &self,
        operation_id: &str,
        state: OperationState,
    ) -> Result<Operation, EffectError> {
        self.require_initialized()?;
        if !is_safe_identity(operation_id) || state == OperationState::Running {
            return Err(invalid("Invalid Pi runtime operation completion."));
        }
        let local = lock(&self.local_unknown).clone();
        let finished = self.mutate(|database, now| {
            for effect in &mut database.effects {
                if let Some(known) = local.get(&effect.effect_id) {
                    *effect = known.clone();
                }
            }
            let Some(operation) = database.operations.iter_mut().find(|o| o.operation_id == operation_id) else {
                return Err(invalid("Pi runtime operation was not found."));
            };
            if operation.state.is_terminal() {
                return if operation.state == state {
                    Ok(operation.clone())
                } else {
                    Err(invalid("Pi runtime operation is already terminal."))
                };
            }
            operation.state = state;
            operation.updated_at = operation.updated_at.max(now);
            let finished = operation.clone();
            for effect in database.effects.iter_mut().filter(|e| e.operation_id == operation_id && !e.is_terminal()) {
                let (next, label) = match effect.state {
                    EffectState::Prepared => (EffectState::CancelledBeforeDispatch, EXPLICIT_CANCELLED_LABEL),
                    _ if effect.replay == Replay::Safe => (EffectState::Interrupted, "interrupted"),
                    _ => (EffectState::Unknown, "unknown"),
                };
                effect.state = next;
                effect.updated_at = effect.updated_at.max(now);
                effect.terminal_digest = Some(terminal_digest(label));
            }
            database.revision += 1;
            Ok(finished)
        })?;
        let closed: Vec<String> = lock(&self.local_unknown)
            .values()
            .filter(|effect| effect.operation_id == operation_id)
            .map(|effect| effect.effect_id.clone())
            .collect();
        for effect_id in closed {
            lock(&self.local_unknown).remove(&effect_id);
        }
        Ok(finished)
    }

    /// `prepareEffect`: records the call before it can dispatch.
    pub fn prepare_effect(&self, input: &PrepareEffect) -> Result<Effect, EffectError> {
        self.require_initialized()?;
        for id in [&input.effect_id, &input.turn_id, &input.tool_call_id, &input.tool_name] {
            if !is_safe_identity(id) {
                return Err(invalid("Invalid Pi runtime effect identity."));
            }
        }
        let (argument_digest, arguments) = match input.replay {
            Replay::Safe => {
                let (snapshot, _, digest) = snapshot_arguments(&input.arguments)?;
                (digest, Some(snapshot))
            }
            Replay::Never => (digest_arguments(&input.arguments)?, None),
        };
        self.mutate(|database, now| {
            let operation = database
                .operations
                .iter()
                .find(|o| o.operation_id == input.operation.operation_id)
                .ok_or_else(|| invalid("Pi runtime effect does not belong to an active operation."))?;
            if operation.state != OperationState::Running
                || operation.run_id != input.operation.run_id
                || operation.chat_id != input.operation.chat_id
                || operation.session_id != input.operation.session_id
                || operation.lane != input.operation.lane
                || operation.contribution_revision != input.operation.contribution_revision
            {
                return Err(invalid("Pi runtime effect does not belong to an active operation."));
            }
            if let Some(existing) = database.effects.iter().find(|e| e.effect_id == input.effect_id) {
                let same = existing.operation_id == input.operation.operation_id
                    && existing.run_id == input.operation.run_id
                    && existing.chat_id == input.operation.chat_id
                    && existing.session_id == input.operation.session_id
                    && existing.lane == input.operation.lane
                    && existing.turn_id == input.turn_id
                    && existing.tool_call_id == input.tool_call_id
                    && existing.tool_name == input.tool_name
                    && existing.replay == input.replay
                    && existing.argument_digest == argument_digest;
                return if same {
                    Ok(existing.clone())
                } else {
                    Err(invalid("Pi runtime effect identity was reused."))
                };
            }
            if database.effects.iter().any(|e| {
                e.operation_id == input.operation.operation_id
                    && e.turn_id == input.turn_id
                    && e.tool_call_id == input.tool_call_id
            }) {
                return Err(invalid("Pi runtime tool-call identity was reused."));
            }
            while database.effects.len() >= MAX_EFFECTS {
                if !prune_one_terminal_operation(database) {
                    return Err(invalid("Pi runtime effect history is at capacity."));
                }
            }
            let effect = Effect {
                version: 1,
                effect_id: input.effect_id.clone(),
                operation_id: input.operation.operation_id.clone(),
                run_id: input.operation.run_id.clone(),
                session_id: input.operation.session_id.clone(),
                chat_id: input.operation.chat_id.clone(),
                lane: input.operation.lane,
                turn_id: input.turn_id.clone(),
                tool_call_id: input.tool_call_id.clone(),
                tool_name: input.tool_name.clone(),
                replay: input.replay,
                state: EffectState::Prepared,
                argument_digest,
                arguments,
                prepared_at: now,
                updated_at: now,
                terminal_digest: None,
                recovery_recorded_at: None,
            };
            database.effects.push(effect.clone());
            database.revision += 1;
            prune_to_writable_size(database)?;
            Ok(effect)
        })
    }

    fn ownership(effect: &Effect, owner: &EffectOwner) -> bool {
        effect.effect_id == owner.effect_id
            && effect.operation_id == owner.operation_id
            && effect.run_id == owner.run_id
            && effect.chat_id == owner.chat_id
    }

    fn transition(
        &self,
        owner: &EffectOwner,
        from: EffectState,
        to: EffectState,
        digest: Option<&str>,
    ) -> Result<Effect, EffectError> {
        self.require_initialized()?;
        self.mutate(|database, now| {
            let Some(effect) = database
                .effects
                .iter_mut()
                .find(|e| e.effect_id == owner.effect_id)
                .filter(|e| Self::ownership(e, owner))
            else {
                return Err(invalid("Pi runtime effect ownership mismatch."));
            };
            if effect.state != from {
                return if effect.state == to {
                    Ok(effect.clone())
                } else {
                    Err(EffectError::Invalid(format!(
                        "Pi runtime effect cannot move from {} to {}.",
                        effect.state.as_str(),
                        to.as_str()
                    )))
                };
            }
            effect.state = to;
            effect.updated_at = effect.updated_at.max(now);
            if let Some(digest) = digest {
                effect.terminal_digest = Some(digest.to_owned());
            }
            database.revision += 1;
            Ok(effect.clone())
        })
    }

    /// `markEffectDispatchStarted`.
    pub fn mark_dispatch_started(&self, owner: &EffectOwner) -> Result<Effect, EffectError> {
        self.transition(owner, EffectState::Prepared, EffectState::DispatchStarted, None)
    }

    /// `cancelEffectBeforeDispatch`.
    pub fn cancel_before_dispatch(&self, owner: &EffectOwner) -> Result<Effect, EffectError> {
        self.transition(
            owner,
            EffectState::Prepared,
            EffectState::CancelledBeforeDispatch,
            Some(&terminal_digest(EXPLICIT_CANCELLED_LABEL)),
        )
    }

    /// `finishEffect`: a failed publication after the terminal mutation leaves same-process
    /// unknown evidence instead of losing the fact that the call may have escaped.
    pub fn finish_effect(&self, owner: &EffectOwner, state: EffectState, digest: &str) -> Result<Effect, EffectError> {
        self.require_initialized()?;
        for id in [&owner.effect_id, &owner.operation_id, &owner.run_id, &owner.chat_id] {
            if !is_safe_identity(id) {
                return Err(invalid("Invalid Pi runtime effect completion."));
            }
        }
        if !matches!(
            state,
            EffectState::Completed | EffectState::RemoteError | EffectState::Unknown | EffectState::Interrupted
        ) || !is_hex_digest(digest)
        {
            return Err(invalid("Invalid Pi runtime effect completion."));
        }
        let now = self.current_time()?;
        let mut dispatched_prior: Option<Effect> = None;
        let outcome = self.mutate(|database, _| {
            let Some(effect) = database
                .effects
                .iter_mut()
                .find(|e| e.effect_id == owner.effect_id)
                .filter(|e| Self::ownership(e, owner))
            else {
                return Err(invalid("Pi runtime effect was not found or ownership changed."));
            };
            if effect.state != EffectState::DispatchStarted {
                return if effect.state == state && effect.terminal_digest.as_deref() == Some(digest) {
                    Ok(effect.clone())
                } else {
                    Err(invalid("Pi runtime effect was not dispatch-started."))
                };
            }
            dispatched_prior = Some(effect.clone());
            effect.state = state;
            effect.updated_at = effect.updated_at.max(now);
            effect.terminal_digest = Some(digest.to_owned());
            database.revision += 1;
            Ok(effect.clone())
        });
        match outcome {
            Ok(finished) => {
                lock(&self.local_unknown).remove(&owner.effect_id);
                Ok(finished)
            }
            Err(error) => {
                if let Some(prior) = dispatched_prior {
                    let unknown = Effect {
                        state: EffectState::Unknown,
                        updated_at: prior.updated_at.max(now),
                        terminal_digest: Some(terminal_digest(TERMINAL_WRITE_UNKNOWN_LABEL)),
                        ..prior
                    };
                    lock(&self.local_unknown).insert(owner.effect_id.clone(), unknown);
                }
                Err(error)
            }
        }
    }

    /// `getEffect(effectId)` without an owner check (inspection).
    pub fn effect(&self, effect_id: &str) -> Result<Option<Effect>, EffectError> {
        if let Some(known) = lock(&self.local_unknown).get(effect_id) {
            return Ok(Some(known.clone()));
        }
        Ok(self.store.load()?.effects.into_iter().find(|e| e.effect_id == effect_id))
    }

    /// `getEffect(owner)`: `None` when the owner does not own the record.
    pub fn effect_for_owner(&self, owner: &EffectOwner) -> Result<Option<Effect>, EffectError> {
        self.require_initialized()?;
        if let Some(known) = lock(&self.local_unknown).get(&owner.effect_id) {
            return Ok(Self::ownership(known, owner).then(|| known.clone()));
        }
        Ok(self
            .store
            .load()?
            .effects
            .into_iter()
            .find(|effect| effect.effect_id == owner.effect_id && Self::ownership(effect, owner)))
    }

    /// `listOperationsByChat`.
    pub fn operations_by_chat(&self, chat_id: &str) -> Result<Vec<Operation>, EffectError> {
        self.require_initialized()?;
        if !is_safe_identity(chat_id) {
            return Ok(Vec::new());
        }
        Ok(self.store.load()?.operations.into_iter().filter(|o| o.chat_id == chat_id).collect())
    }

    /// `listEffectsByChat`.
    pub fn effects_by_chat(&self, chat_id: &str) -> Result<Vec<Effect>, EffectError> {
        self.require_initialized()?;
        if !is_safe_identity(chat_id) {
            return Ok(Vec::new());
        }
        let local = lock(&self.local_unknown);
        Ok(self
            .store
            .load()?
            .effects
            .into_iter()
            .filter(|e| e.chat_id == chat_id)
            .map(|e| local.get(&e.effect_id).cloned().unwrap_or(e))
            .collect())
    }

    /// `listEffectsNeedingRecoveryByChat`: terminal effects whose result may be absent from the
    /// recovered branch and that no journaled boundary has covered yet.
    pub fn effects_needing_recovery(&self, chat_id: &str) -> Result<Vec<Effect>, EffectError> {
        self.require_initialized()?;
        if !is_safe_identity(chat_id) {
            return Ok(Vec::new());
        }
        let local = lock(&self.local_unknown);
        Ok(self
            .store
            .load()?
            .effects
            .into_iter()
            .map(|e| local.get(&e.effect_id).cloned().unwrap_or(e))
            .filter(|effect| {
                effect.chat_id == chat_id
                    && effect.recovery_recorded_at.is_none()
                    && matches!(
                        effect.state,
                        EffectState::Completed
                            | EffectState::RemoteError
                            | EffectState::Unknown
                            | EffectState::Interrupted
                    )
            })
            .collect())
    }

    /// `markRecoveryRecorded`: publish only after the Pi recovery boundary and its idempotency
    /// marker commit.
    pub fn mark_recovery_recorded(&self, owner: &EffectOwner) -> Result<Effect, EffectError> {
        self.require_initialized()?;
        for id in [&owner.effect_id, &owner.operation_id, &owner.run_id, &owner.chat_id] {
            if !is_safe_identity(id) {
                return Err(invalid("Invalid Pi runtime effect recovery owner."));
            }
        }
        let recorded_at = self.current_time()?;
        let local = lock(&self.local_unknown).get(&owner.effect_id).cloned();
        let recovered = self.mutate(|database, _| {
            let Some(index) = database.effects.iter().position(|e| e.effect_id == owner.effect_id) else {
                return Err(invalid("Pi runtime effect recovery ownership mismatch."));
            };
            let durable = &database.effects[index];
            if !Self::ownership(durable, owner) || local.as_ref().is_some_and(|effect| !Self::ownership(effect, owner))
            {
                return Err(invalid("Pi runtime effect recovery ownership mismatch."));
            }
            let effect = local.clone().unwrap_or_else(|| durable.clone());
            if effect.recovery_recorded_at.is_some() {
                return Ok(effect);
            }
            if !effect.state.is_terminal() {
                return Err(invalid("An active Pi runtime effect cannot be recovery-recorded."));
            }
            let recovered = Effect { recovery_recorded_at: Some(effect.updated_at.max(recorded_at)), ..effect };
            database.effects[index] = recovered.clone();
            database.revision += 1;
            Ok(recovered)
        })?;
        lock(&self.local_unknown).remove(&owner.effect_id);
        Ok(recovered)
    }

    /// `acknowledgeChatEffectsDurable`: a visible foreground commit proves only foreground-lane
    /// effects have a durable Pi result; child effects stay pending until their own boundary.
    pub fn acknowledge_chat_effects_durable(&self, chat_id: &str) -> Result<(), EffectError> {
        self.require_initialized()?;
        if !is_safe_identity(chat_id) {
            return Err(invalid("Invalid Pi runtime effect chat acknowledgement."));
        }
        let recorded_at = self.current_time()?;
        self.mutate(|database, _| {
            let mut changed = false;
            for effect in &mut database.effects {
                if effect.chat_id != chat_id
                    || effect.lane != Lane::Foreground
                    || effect.recovery_recorded_at.is_some()
                    || !effect.state.is_terminal()
                    || effect.state == EffectState::CancelledBeforeDispatch
                {
                    continue;
                }
                changed = true;
                effect.recovery_recorded_at = Some(effect.updated_at.max(recorded_at));
            }
            if changed {
                database.revision += 1;
            }
            Ok(())
        })
    }

    /// `deleteChat`: refuses live work (same-process unknown evidence counts as terminal), then
    /// removes every operation and effect record of the chat. This is the wave-2 desktop delete.
    pub fn delete_chat(&self, chat_id: &str) -> Result<(), EffectError> {
        self.require_initialized()?;
        if !is_safe_identity(chat_id) {
            return Ok(());
        }
        let local = lock(&self.local_unknown).clone();
        self.mutate(|database, _| {
            let live_operation = database.operations.iter().any(|operation| {
                if operation.chat_id != chat_id || operation.state != OperationState::Running {
                    return false;
                }
                let local_terminal = local.values().any(|effect| effect.operation_id == operation.operation_id);
                if !local_terminal {
                    return true;
                }
                database.effects.iter().any(|effect| {
                    if effect.operation_id != operation.operation_id {
                        return false;
                    }
                    let effective = local.get(&effect.effect_id).unwrap_or(effect);
                    !effective.state.is_terminal()
                })
            });
            let live_effect = database.effects.iter().any(|effect| {
                let effective = local.get(&effect.effect_id).unwrap_or(effect);
                effective.chat_id == chat_id && !effective.state.is_terminal()
            });
            if live_operation || live_effect {
                return Err(invalid("Pi runtime chat has active durable effects and cannot be deleted."));
            }
            let operation_ids: HashSet<String> = database
                .operations
                .iter()
                .filter(|operation| operation.chat_id == chat_id)
                .map(|operation| operation.operation_id.clone())
                .collect();
            let prior_operations = database.operations.len();
            let prior_effects = database.effects.len();
            database.operations.retain(|operation| operation.chat_id != chat_id);
            database
                .effects
                .retain(|effect| effect.chat_id != chat_id && !operation_ids.contains(effect.operation_id.as_str()));
            if database.operations.len() != prior_operations || database.effects.len() != prior_effects {
                database.revision += 1;
            }
            Ok(())
        })?;
        lock(&self.local_unknown).retain(|_, effect| effect.chat_id != chat_id);
        drop(self.verification.delete_by_chat(chat_id));
        drop(self.workflow_evidence.delete_by_chat(chat_id));
        Ok(())
    }

    /// `reconcileChats`: remove private effect evidence whose visible chat no longer exists.
    pub fn reconcile_chats(&self, valid: &BTreeSet<String>) -> Result<(), EffectError> {
        self.require_initialized()?;
        let valid: BTreeSet<String> = valid.iter().filter(|chat_id| is_safe_identity(chat_id)).cloned().collect();
        let mut orphan_chats: Vec<String> = Vec::new();
        self.mutate(|database, _| {
            let orphan_ids: BTreeSet<String> = database
                .operations
                .iter()
                .filter(|operation| !valid.contains(&operation.chat_id))
                .map(|operation| {
                    orphan_chats.push(operation.chat_id.clone());
                    operation.operation_id.clone()
                })
                .collect();
            if orphan_ids.is_empty() {
                return Ok(());
            }
            database.operations.retain(|operation| !orphan_ids.contains(&operation.operation_id));
            database.effects.retain(|effect| !orphan_ids.contains(&effect.operation_id));
            database.revision += 1;
            Ok(())
        })?;
        lock(&self.local_unknown).retain(|_, effect| valid.contains(&effect.chat_id));
        self.verification.revoke_chats(&orphan_chats);
        self.workflow_evidence.revoke_chats(&orphan_chats);
        let valid_set: HashSet<String> = valid.into_iter().collect();
        drop(self.verification.reconcile_chats(&valid_set));
        drop(self.workflow_evidence.reconcile_chats(&valid_set));
        Ok(())
    }
}
