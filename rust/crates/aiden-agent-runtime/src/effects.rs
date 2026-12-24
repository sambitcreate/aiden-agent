//! Tool-effect evidence outside the chat journal (`pi-runtime-effect-core.ts`,
//! `pi-runtime-effect-store.ts`): one record per run operation and per effectful tool call, so a
//! crash never repeats an effect that may have escaped.
//!
//! The records are rows of `<userData>/pi-runtime-effects-v1.sqlite`, the Electron app's own
//! journal (plan D11, amended): either app shows and settles the runs the other one left behind.
//! Rows of the JSON journals before it, the profile's and the one Rust kept under `rust-runs/`,
//! are taken over once (see the `journal` module for the file itself).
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
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use aiden_core::Clock;
use aiden_generation_core::runtime_events::{PiRuntimeIdentity, PiRuntimeLane};
use aiden_json::{Object, Value};
use rusqlite::{Connection, Transaction, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::verification::{self, HostVerificationInput, PiVerificationStore, VerificationKind, VerificationResult};
use crate::workflow_evidence::{WORKFLOW_EVIDENCE_FILE, WorkflowEvidenceStore};

mod journal;

use journal::Journal;
pub use journal::{CommitHook, EFFECTS_DB_FILE, LEGACY_EFFECTS_FILE};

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
/// `MAX_STORE_BYTES` of the store.
pub const MAX_STORE_BYTES: u64 = 8 * 1024 * 1024;
/// `STORE_WRITE_HEADROOM_BYTES`: the room a write keeps free below [`MAX_STORE_BYTES`].
pub const STORE_WRITE_HEADROOM_BYTES: i64 = 256 * 1024;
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
/// The evidence files beside the journal; receipts name evidence, so they move together.
const EVIDENCE_FILES: [&str; 5] = [
    verification::EVIDENCE_BLOBS_FOLDER,
    verification::EVIDENCE_INDEX_FILE,
    verification::EVIDENCE_FILE,
    WORKFLOW_EVIDENCE_FILE,
    verification::RECEIPTS_FILE,
];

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

    fn as_str(self) -> &'static str {
        match self {
            Self::Never => "never",
            Self::Safe => "safe",
        }
    }

    fn from_word(word: &str) -> Option<Self> {
        Some(match word {
            "never" => Self::Never,
            "safe" => Self::Safe,
            _ => return None,
        })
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

    fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::AppCancelled => "app_cancelled",
            Self::ProviderFailed => "provider_failed",
            Self::HostFailed => "host_failed",
            Self::Interrupted => "interrupted",
        }
    }

    fn from_word(word: &str) -> Option<Self> {
        Some(match word {
            "running" => Self::Running,
            "completed" => Self::Completed,
            "app_cancelled" => Self::AppCancelled,
            "provider_failed" => Self::ProviderFailed,
            "host_failed" => Self::HostFailed,
            "interrupted" => Self::Interrupted,
            _ => return None,
        })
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

    /// Ended after dispatch, so the call may have changed something.
    fn may_have_escaped(self) -> bool {
        self.is_terminal() && self != Self::CancelledBeforeDispatch
    }

    fn from_word(word: &str) -> Option<Self> {
        Some(match word {
            "prepared" => Self::Prepared,
            "dispatch_started" => Self::DispatchStarted,
            "completed" => Self::Completed,
            "remote_error" => Self::RemoteError,
            "cancelled_before_dispatch" => Self::CancelledBeforeDispatch,
            "unknown" => Self::Unknown,
            "interrupted" => Self::Interrupted,
            _ => return None,
        })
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

impl Lane {
    /// The lane of the run a host names; a run without a host identity is the chat's own.
    pub(crate) fn of(identity: Option<&PiRuntimeIdentity>) -> Self {
        match identity.map(|identity| identity.lane) {
            Some(PiRuntimeLane::Child) => Self::Child,
            _ => Self::Foreground,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Foreground => "foreground",
            Self::Child => "child",
        }
    }

    fn from_word(word: &str) -> Option<Self> {
        Some(match word {
            "foreground" => Self::Foreground,
            "child" => Self::Child,
            _ => return None,
        })
    }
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

    fn settle(&mut self, state: EffectState, now: f64, terminal_digest: String) {
        self.state = state;
        self.updated_at = self.updated_at.max(now);
        self.terminal_digest = Some(terminal_digest);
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

impl StartOperation {
    /// `operationMatches`.
    fn describes(&self, operation: &Operation) -> bool {
        operation.operation_id == self.operation_id
            && operation.run_id == self.run_id
            && operation.session_id == self.session_id
            && operation.chat_id == self.chat_id
            && operation.lane == self.lane
            && operation.contribution_revision == self.contribution_revision
    }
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

impl From<&Effect> for EffectOwner {
    fn from(effect: &Effect) -> Self {
        Self {
            effect_id: effect.effect_id.clone(),
            operation_id: effect.operation_id.clone(),
            run_id: effect.run_id.clone(),
            chat_id: effect.chat_id.clone(),
        }
    }
}

impl EffectOwner {
    /// `ownerMatches`.
    fn owns(&self, effect: &Effect) -> bool {
        effect.effect_id == self.effect_id
            && effect.operation_id == self.operation_id
            && effect.run_id == self.run_id
            && effect.chat_id == self.chat_id
    }

    fn is_safe(&self) -> bool {
        [&self.effect_id, &self.operation_id, &self.run_id, &self.chat_id].into_iter().all(|id| is_safe_identity(id))
    }
}

/// An effect store failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EffectError {
    /// Invalid input or transition.
    #[error("{0}")]
    Invalid(String),
    /// Storage this store will not touch: damaged, from a newer app, or not a private file.
    #[error("{0}")]
    Quarantined(&'static str),
    /// Storage out of reach for now (busy, full, read-only); a later try may work.
    #[error("{0}")]
    Unavailable(String),
    /// Any other storage failure.
    #[error("{0}")]
    Store(String),
}

impl From<ArgumentError> for EffectError {
    fn from(error: ArgumentError) -> Self {
        Self::Invalid(error.0.to_owned())
    }
}

fn invalid(message: &str) -> EffectError {
    EffectError::Invalid(message.to_owned())
}

fn not_initialized() -> EffectError {
    invalid("Pi runtime effect storage is not initialized.")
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
    let lane = Lane::from_word(text(record, "lane")?)?;
    let contribution_revision = nonnegative_integer(record, "contributionRevision")?;
    let state = OperationState::from_word(text(record, "state")?)?;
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
    let lane = Lane::from_word(text(record, "lane")?)?;
    let replay = Replay::from_word(text(record, "replay")?)?;
    let state = EffectState::from_word(text(record, "state")?)?;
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
            if !state.is_terminal() || recorded < updated_at {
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

#[derive(Default)]
struct Startup {
    running: bool,
    attempt: u64,
    outcome: Option<(u64, Result<(), EffectError>)>,
    initialized: bool,
    /// Preserved storage this store will never open; repairing it needs a fresh store.
    quarantined: Option<EffectError>,
    waiters: usize,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `pruneOneTerminalOperation`: the least-recently updated terminal operation whose effects are
/// all recovered (or were never dispatched). Unknown effects without a recovery marker block
/// their operation from ever being pruned.
fn prune_one_terminal_operation(transaction: &Transaction<'_>) -> Result<bool, EffectError> {
    let deleted = transaction.execute(
        "DELETE FROM operations WHERE operation_id = (
           SELECT o.operation_id
           FROM operations o
           WHERE o.state <> 'running'
             AND NOT EXISTS (
               SELECT 1 FROM effects e
               WHERE e.operation_id = o.operation_id
                 AND e.state <> 'cancelled_before_dispatch'
                 AND e.recovery_recorded_at IS NULL
             )
           ORDER BY o.updated_at ASC, o.operation_id ASC
           LIMIT 1
         )",
        [],
    )?;
    Ok(deleted > 0)
}

/// Prune until `used` drops below `limit`.
fn prune_until(
    transaction: &Transaction<'_>,
    limit: i64,
    used: impl Fn(&Transaction<'_>) -> Result<i64, EffectError>,
    full: &str,
) -> Result<(), EffectError> {
    while used(transaction)? >= limit {
        if !prune_one_terminal_operation(transaction)? {
            return Err(invalid(full));
        }
    }
    Ok(())
}

/// `pruneToWritableSize`: keep the write below the store ceiling.
fn prune_to_writable_size(transaction: &Transaction<'_>) -> Result<(), EffectError> {
    let ceiling = i64::try_from(MAX_STORE_BYTES).unwrap_or(i64::MAX) - STORE_WRITE_HEADROOM_BYTES;
    let full = "Pi runtime effect history is at byte capacity.";
    prune_until(transaction, ceiling + 1, |transaction| journal::live_bytes(transaction), full)
}

fn operation_by_id(connection: &Connection, operation_id: &str) -> Result<Option<Operation>, EffectError> {
    let sql = "SELECT * FROM operations WHERE operation_id = ?";
    Ok(journal::rows(connection, sql, [operation_id], journal::operation_row)?.pop())
}

fn effect_by_id(connection: &Connection, effect_id: &str) -> Result<Option<Effect>, EffectError> {
    let sql = "SELECT * FROM effects WHERE effect_id = ?";
    Ok(journal::rows(connection, sql, [effect_id], journal::effect_row)?.pop())
}

/// Write an effect's state, clock and digests back to its row.
fn save_outcome(connection: &Connection, effect: &Effect) -> Result<(), EffectError> {
    connection.execute(
        "UPDATE effects SET state = ?, updated_at = ?, terminal_digest = ?, recovery_recorded_at = ?
         WHERE effect_id = ? AND operation_id = ?",
        params![
            effect.state.as_str(),
            effect.updated_at,
            effect.terminal_digest,
            effect.recovery_recorded_at,
            effect.effect_id,
            effect.operation_id,
        ],
    )?;
    Ok(())
}

fn save_operation_state(connection: &Connection, operation: &Operation) -> Result<(), EffectError> {
    connection.execute(
        "UPDATE operations SET state = ?, updated_at = ? WHERE operation_id = ?",
        params![operation.state.as_str(), operation.updated_at, operation.operation_id],
    )?;
    Ok(())
}

/// Runs before a startup attempt opens storage; an error fails that attempt.
pub type StartupHook = Arc<dyn Fn() -> Result<(), EffectError> + Send + Sync>;

/// Seams around the journal's startup and its commits.
#[derive(Clone, Default)]
pub struct EffectStoreOptions {
    /// The folder earlier Rust builds kept this store's files in, taken over at startup.
    pub interim_root: Option<PathBuf>,
    /// Runs before each startup attempt opens storage.
    pub before_initialize: Option<StartupHook>,
    /// Runs just before a write commits; an error rolls the write back.
    pub before_commit: Option<CommitHook>,
}

/// The start-up thread that publishes the receipts of finished operations.
struct ReceiptCatchUp {
    thread: std::thread::JoinHandle<()>,
    /// Read before each operation.
    stop: Arc<AtomicBool>,
}

/// `PiRuntimeEffectStore`: process-owned durable effect evidence for foreground and child runs.
/// It stores replay arguments only for explicitly safe tools and never retries an effect by
/// itself; whether an operation resumes remains a harness policy decision.
pub struct EffectStore {
    root: PathBuf,
    options: EffectStoreOptions,
    clock: Arc<dyn Clock>,
    journal: Mutex<Option<Journal>>,
    verification: Arc<PiVerificationStore>,
    workflow_evidence: Arc<WorkflowEvidenceStore>,
    /// Interim evidence files the profile already had its own version of: only cleaned up.
    interim_evidence: Mutex<Option<(Arc<PiVerificationStore>, WorkflowEvidenceStore)>>,
    receipt_catch_up: Mutex<Option<ReceiptCatchUp>>,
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
        Self::with_options(root, clock, EffectStoreOptions::default())
    }

    /// The profile's store, shared with the Electron app: `<userData>/pi-runtime-effects-v1.sqlite`.
    pub fn open(user_data: impl AsRef<Path>, clock: Arc<dyn Clock>) -> Self {
        let user_data = user_data.as_ref();
        let interim_root = Some(user_data.join(RUST_RUNS_DIR));
        Self::with_options(user_data, clock, EffectStoreOptions { interim_root, ..EffectStoreOptions::default() })
    }

    /// [`EffectStore::new`] with its startup and commit seams.
    pub fn with_options(root: impl Into<PathBuf>, clock: Arc<dyn Clock>, options: EffectStoreOptions) -> Self {
        let root = root.into();
        let verification = Arc::new(PiVerificationStore::open(&root, clock.clone()));
        let workflow_evidence = Arc::new(WorkflowEvidenceStore::open(Arc::clone(&verification), &root, clock.clone()));
        Self {
            root,
            options,
            clock,
            journal: Mutex::new(None),
            verification,
            workflow_evidence,
            interim_evidence: Mutex::new(None),
            receipt_catch_up: Mutex::new(None),
            startup: Mutex::new(Startup::default()),
            wake: Condvar::new(),
            local_unknown: Mutex::new(BTreeMap::new()),
            startup_sweeps: AtomicUsize::new(0),
            startup_attempts: AtomicUsize::new(0),
        }
    }

    /// Private host verification receipt store (`PiRuntimeEffectStore.verification`).
    #[must_use]
    pub fn verification(&self) -> &Arc<PiVerificationStore> {
        &self.verification
    }

    /// Private workflow lessons backed by those receipts (`PiRuntimeEffectStore.workflowEvidence`).
    #[must_use]
    pub fn workflow_evidence(&self) -> &Arc<WorkflowEvidenceStore> {
        &self.workflow_evidence
    }

    /// Wait for any startup verification-receipt catch-up to finish; failures are absorbed.
    pub fn settle_verification_receipts(&self) {
        let catch_up = lock(&self.receipt_catch_up).take();
        if let Some(catch_up) = catch_up {
            drop(catch_up.thread.join());
        }
    }

    /// `close()`: checkpoint the journal, give freed pages back and close its files. Later writes
    /// are refused until [`Self::initialize`] runs again. The start-up receipts are not waited for:
    /// their thread ends before its next operation, and the next launch publishes what is left.
    pub fn close(&self) {
        if let Some(catch_up) = lock(&self.receipt_catch_up).take() {
            catch_up.stop.store(true, Ordering::SeqCst);
        }
        // Refuse new work first. A quarantined store stays refused.
        lock(&self.startup).initialized = false;
        let journal = lock(&self.journal).take();
        drop(journal);
    }

    fn publish_operation_verification(verification: &PiVerificationStore, finished: &Operation) {
        let scope = verification::verification_run_scope(&finished.run_id, &finished.session_id);
        // The bytes `JSON.stringify(finished)` hashes, so either app publishes the same receipt.
        let snapshot = aiden_json::to_string(&aiden_json::to_value(finished).unwrap_or(Value::Null));
        let result = match finished.state {
            OperationState::Completed => VerificationResult::Passed,
            OperationState::AppCancelled => VerificationResult::NotRun,
            _ => VerificationResult::Inconclusive,
        };
        drop(verification.record(
            &finished.chat_id,
            &scope,
            HostVerificationInput {
                check_id: verification::verification_identity("check", &finished.operation_id),
                run_id: verification::verification_identity("run", &finished.run_id),
                turn_id: verification::verification_identity("turn", &finished.operation_id),
                artifact_id: verification::verification_identity("artifact", &finished.operation_id),
                kind: VerificationKind::ResponseEnded,
                snapshot: verification::verification_snapshot(snapshot.as_bytes()),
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
        if lock(&self.startup).initialized { Ok(()) } else { Err(not_initialized()) }
    }

    fn read<T>(&self, read: impl FnOnce(&Connection) -> Result<T, EffectError>) -> Result<T, EffectError> {
        self.require_initialized()?;
        read(lock(&self.journal).as_ref().ok_or_else(not_initialized)?.connection())
    }

    fn mutate<T>(&self, body: impl FnOnce(&Transaction<'_>) -> Result<T, EffectError>) -> Result<T, EffectError> {
        lock(&self.journal).as_mut().ok_or_else(not_initialized)?.transaction(self.options.before_commit.as_ref(), body)
    }

    /// Same-process unknown evidence hides the durable record it supersedes.
    fn with_local(&self, effects: Vec<Effect>) -> Vec<Effect> {
        let local = lock(&self.local_unknown);
        effects.into_iter().map(|effect| local.get(&effect.effect_id).cloned().unwrap_or(effect)).collect()
    }

    fn local_effects(&self, matches: impl Fn(&Effect) -> bool) -> Vec<Effect> {
        lock(&self.local_unknown).values().filter(|effect| matches(effect)).cloned().collect()
    }

    /// Every record (including same-process local unknown evidence).
    pub fn database(&self) -> Result<EffectDatabase, EffectError> {
        let (revision, operations, effects) = self.read(|connection| {
            let revision = journal::count(connection, "SELECT revision FROM metadata WHERE id = 1")?;
            let operations =
                journal::rows(connection, "SELECT * FROM operations ORDER BY rowid", [], journal::operation_row)?;
            let effects = journal::rows(connection, "SELECT * FROM effects ORDER BY rowid", [], journal::effect_row)?;
            Ok((revision, operations, effects))
        })?;
        let revision = u64::try_from(revision).unwrap_or_default();
        Ok(EffectDatabase { version: 1, revision, operations, effects: self.with_local(effects) })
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
    /// may retry; preserved storage stays refused by this store, so repairing the file needs a
    /// fresh one.
    pub fn initialize(&self) -> Result<(), EffectError> {
        loop {
            let mut guard = lock(&self.startup);
            if guard.initialized {
                return Ok(());
            }
            if let Some(error) = &guard.quarantined {
                return Err(error.clone());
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
            guard.initialized = outcome.is_ok();
            if let Err(error @ EffectError::Quarantined(_)) = &outcome {
                guard.quarantined = Some(error.clone());
            }
            self.wake.notify_all();
            drop(guard);
            return outcome;
        }
    }

    /// `initializeOnce()`: recover one interrupted run, then release evidence.
    fn initialize_once(&self) -> Result<(), EffectError> {
        self.startup_attempts.fetch_add(1, Ordering::SeqCst);
        if let Some(hook) = &self.options.before_initialize {
            hook()?;
        }
        let restart_at = self.current_time()?;
        let interim = self.options.interim_root.as_ref().map(|folder| folder.join(LEGACY_EFFECTS_FILE));
        let journal = Journal::open(&self.root, interim.as_deref(), restart_at, self.options.before_commit.as_ref())?;
        self.startup_sweeps.fetch_add(1, Ordering::SeqCst);
        self.adopt_interim_evidence();
        // Terminal operations are the durable publication outbox for verification receipts,
        // retried off the startup path. Failures are absorbed so unreadable receipts never
        // block startup. Operations past receipt retention would only be pruned again.
        let pending = journal::rows(
            journal.connection(),
            "SELECT * FROM operations WHERE state <> 'running' AND updated_at > ? ORDER BY rowid ASC",
            [restart_at - verification::VERIFICATION_RETENTION_MS as f64],
            journal::operation_row,
        )?;
        *lock(&self.journal) = Some(journal);
        if !pending.is_empty() {
            let verification = Arc::clone(&self.verification);
            let stop = Arc::new(AtomicBool::new(false));
            let stopped = Arc::clone(&stop);
            if let Ok(thread) = std::thread::Builder::new().name("aiden-verification-catchup".into()).spawn(move || {
                for operation in pending.iter().take_while(|_| !stopped.load(Ordering::SeqCst)) {
                    Self::publish_operation_verification(&verification, operation);
                }
            }) {
                *lock(&self.receipt_catch_up) = Some(ReceiptCatchUp { thread, stop });
            }
        }
        Ok(())
    }

    /// Move the evidence files of earlier Rust builds to where both apps read them. When the
    /// profile already has its own, theirs stay where they are and only follow chat deletion.
    fn adopt_interim_evidence(&self) {
        let Some(interim) = &self.options.interim_root else { return };
        let present = |root: &Path| EVIDENCE_FILES.iter().any(|name| root.join(name).symlink_metadata().is_ok());
        if !present(interim) {
            return;
        }
        if !present(&self.root) {
            for name in EVIDENCE_FILES {
                drop(std::fs::rename(interim.join(name), self.root.join(name)));
            }
        }
        if present(interim) {
            let verification = Arc::new(PiVerificationStore::open(interim, self.clock.clone()));
            let workflow = WorkflowEvidenceStore::open(Arc::clone(&verification), interim, self.clock.clone());
            *lock(&self.interim_evidence) = Some((verification, workflow));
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
        let now = self.current_time()?;
        self.mutate(|transaction| {
            if let Some(existing) = operation_by_id(transaction, &input.operation_id)? {
                return if input.describes(&existing) {
                    Ok(existing)
                } else {
                    Err(invalid("Pi runtime operation identity was reused."))
                };
            }
            prune_until(
                transaction,
                MAX_OPERATIONS as i64,
                |transaction| journal::count(transaction, "SELECT COUNT(*) FROM operations"),
                "Pi runtime operation history is at capacity.",
            )?;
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
            journal::insert_operation(transaction, &operation)?;
            journal::bump_revision(transaction)?;
            prune_to_writable_size(transaction)?;
            Ok(operation)
        })
    }

    /// `finishOperation`: every effect of the operation must already be terminal.
    pub fn finish_operation(&self, operation_id: &str, state: OperationState) -> Result<Operation, EffectError> {
        self.finish(operation_id, state, false)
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
        self.finish(operation_id, state, true)
    }

    fn finish(&self, operation_id: &str, state: OperationState, close_live: bool) -> Result<Operation, EffectError> {
        self.require_initialized()?;
        if !is_safe_identity(operation_id) || state == OperationState::Running {
            return Err(invalid("Invalid Pi runtime operation completion."));
        }
        let now = self.current_time()?;
        let local = self.local_effects(|effect| effect.operation_id == operation_id);
        let finished = self.mutate(|transaction| {
            let Some(mut operation) = operation_by_id(transaction, operation_id)? else {
                return Err(invalid("Pi runtime operation was not found."));
            };
            for effect in &local {
                save_outcome(transaction, effect)?;
            }
            if operation.state.is_terminal() {
                if operation.state != state {
                    return Err(invalid("Pi runtime operation is already terminal."));
                }
                if !local.is_empty() {
                    journal::bump_revision(transaction)?;
                }
                return Ok(operation);
            }
            let live = journal::rows(
                transaction,
                "SELECT * FROM effects WHERE operation_id = ? AND state IN ('prepared', 'dispatch_started')",
                [operation_id],
                journal::effect_row,
            )?;
            if !close_live && !live.is_empty() {
                return Err(invalid("Pi runtime operation has an unsettled effect."));
            }
            for mut effect in live {
                let (next, label) = match effect.state {
                    EffectState::Prepared => (EffectState::CancelledBeforeDispatch, EXPLICIT_CANCELLED_LABEL),
                    _ if effect.replay == Replay::Safe => (EffectState::Interrupted, "interrupted"),
                    _ => (EffectState::Unknown, "unknown"),
                };
                effect.settle(next, now, terminal_digest(label));
                save_outcome(transaction, &effect)?;
            }
            operation.state = state;
            operation.updated_at = operation.updated_at.max(now);
            save_operation_state(transaction, &operation)?;
            journal::bump_revision(transaction)?;
            Ok(operation)
        })?;
        lock(&self.local_unknown).retain(|_, effect| effect.operation_id != operation_id);
        Self::publish_operation_verification(&self.verification, &finished);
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
        let now = self.current_time()?;
        self.mutate(|transaction| {
            let operation_id = &input.operation.operation_id;
            operation_by_id(transaction, operation_id)?
                .filter(|operation| operation.state == OperationState::Running && input.operation.describes(operation))
                .ok_or_else(|| invalid("Pi runtime effect does not belong to an active operation."))?;
            if let Some(existing) = effect_by_id(transaction, &input.effect_id)? {
                let same = existing.operation_id == *operation_id
                    && existing.run_id == input.operation.run_id
                    && existing.chat_id == input.operation.chat_id
                    && existing.session_id == input.operation.session_id
                    && existing.lane == input.operation.lane
                    && existing.turn_id == input.turn_id
                    && existing.tool_call_id == input.tool_call_id
                    && existing.tool_name == input.tool_name
                    && existing.replay == input.replay
                    && existing.argument_digest == argument_digest;
                return if same { Ok(existing) } else { Err(invalid("Pi runtime effect identity was reused.")) };
            }
            if journal::exists(
                transaction,
                "SELECT 1 FROM effects WHERE operation_id = ? AND turn_id = ? AND tool_call_id = ? LIMIT 1",
                [operation_id, &input.turn_id, &input.tool_call_id],
            )? {
                return Err(invalid("Pi runtime tool-call identity was reused."));
            }
            prune_until(
                transaction,
                MAX_EFFECTS as i64,
                |transaction| journal::count(transaction, "SELECT COUNT(*) FROM effects"),
                "Pi runtime effect history is at capacity.",
            )?;
            let effect = Effect {
                version: 1,
                effect_id: input.effect_id.clone(),
                operation_id: operation_id.clone(),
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
            journal::insert_effect(transaction, &effect)?;
            journal::bump_revision(transaction)?;
            prune_to_writable_size(transaction)?;
            Ok(effect)
        })
    }

    fn transition(&self, owner: &EffectOwner, to: EffectState, terminal: Option<&str>) -> Result<Effect, EffectError> {
        self.require_initialized()?;
        let now = self.current_time()?;
        self.mutate(|transaction| {
            let mut effect = effect_by_id(transaction, &owner.effect_id)?
                .filter(|effect| owner.owns(effect))
                .ok_or_else(|| invalid("Pi runtime effect ownership mismatch."))?;
            if effect.state == to {
                return Ok(effect);
            }
            if effect.state != EffectState::Prepared {
                return Err(EffectError::Invalid(format!(
                    "Pi runtime effect cannot move from {} to {}.",
                    effect.state.as_str(),
                    to.as_str()
                )));
            }
            effect.state = to;
            effect.updated_at = effect.updated_at.max(now);
            effect.terminal_digest = terminal.map(terminal_digest);
            save_outcome(transaction, &effect)?;
            journal::bump_revision(transaction)?;
            Ok(effect)
        })
    }

    /// `markEffectDispatchStarted`.
    pub fn mark_dispatch_started(&self, owner: &EffectOwner) -> Result<Effect, EffectError> {
        self.transition(owner, EffectState::DispatchStarted, None)
    }

    /// `cancelEffectBeforeDispatch`.
    pub fn cancel_before_dispatch(&self, owner: &EffectOwner) -> Result<Effect, EffectError> {
        self.transition(owner, EffectState::CancelledBeforeDispatch, Some(EXPLICIT_CANCELLED_LABEL))
    }

    /// `finishEffect`: a failed publication after the terminal mutation leaves same-process
    /// unknown evidence instead of losing the fact that the call may have escaped.
    pub fn finish_effect(&self, owner: &EffectOwner, state: EffectState, digest: &str) -> Result<Effect, EffectError> {
        self.require_initialized()?;
        if !owner.is_safe() || !state.may_have_escaped() || !is_hex_digest(digest) {
            return Err(invalid("Invalid Pi runtime effect completion."));
        }
        let now = self.current_time()?;
        let mut dispatched: Option<Effect> = None;
        let outcome = self.mutate(|transaction| {
            let mut effect = effect_by_id(transaction, &owner.effect_id)?
                .filter(|effect| owner.owns(effect))
                .ok_or_else(|| invalid("Pi runtime effect was not found or ownership changed."))?;
            if effect.state != EffectState::DispatchStarted {
                return if effect.state == state && effect.terminal_digest.as_deref() == Some(digest) {
                    Ok(effect)
                } else {
                    Err(invalid("Pi runtime effect was not dispatch-started."))
                };
            }
            dispatched = Some(effect.clone());
            effect.settle(state, now, digest.to_owned());
            save_outcome(transaction, &effect)?;
            journal::bump_revision(transaction)?;
            Ok(effect)
        });
        match (&outcome, dispatched) {
            (Ok(_), _) => {
                lock(&self.local_unknown).remove(&owner.effect_id);
            }
            (Err(_), Some(mut unknown)) => {
                unknown.settle(EffectState::Unknown, now, terminal_digest(TERMINAL_WRITE_UNKNOWN_LABEL));
                lock(&self.local_unknown).insert(owner.effect_id.clone(), unknown);
            }
            (Err(_), None) => {}
        }
        outcome
    }

    /// `getEffect(owner)`: `None` when the owner does not own the record.
    pub fn effect_for_owner(&self, owner: &EffectOwner) -> Result<Option<Effect>, EffectError> {
        self.require_initialized()?;
        let local = lock(&self.local_unknown).get(&owner.effect_id).cloned();
        let effect = match local {
            Some(known) => Some(known),
            None => self.read(|connection| effect_by_id(connection, &owner.effect_id))?,
        };
        Ok(effect.filter(|effect| owner.owns(effect)))
    }

    /// `listOperationsByChat`.
    pub fn operations_by_chat(&self, chat_id: &str) -> Result<Vec<Operation>, EffectError> {
        self.require_initialized()?;
        if !is_safe_identity(chat_id) {
            return Ok(Vec::new());
        }
        let sql = "SELECT * FROM operations WHERE chat_id = ? ORDER BY rowid ASC";
        self.read(|connection| journal::rows(connection, sql, [chat_id], journal::operation_row))
    }

    /// `listEffectsByChat`.
    pub fn effects_by_chat(&self, chat_id: &str) -> Result<Vec<Effect>, EffectError> {
        self.require_initialized()?;
        if !is_safe_identity(chat_id) {
            return Ok(Vec::new());
        }
        let sql = "SELECT * FROM effects WHERE chat_id = ? ORDER BY rowid ASC";
        let effects = self.read(|connection| journal::rows(connection, sql, [chat_id], journal::effect_row))?;
        Ok(self.with_local(effects))
    }

    /// `listEffectsNeedingRecoveryByChat`: terminal effects whose result may be absent from the
    /// recovered branch and that no journaled boundary has covered yet.
    pub fn effects_needing_recovery(&self, chat_id: &str) -> Result<Vec<Effect>, EffectError> {
        let mut effects = self.effects_by_chat(chat_id)?;
        effects.retain(|effect| effect.recovery_recorded_at.is_none() && effect.state.may_have_escaped());
        Ok(effects)
    }

    /// `markRecoveryRecordedBatch`: publish only after the Pi recovery boundary and its
    /// idempotency marker commit. All of `owners` are recorded, or none.
    pub fn mark_recovery_recorded(&self, owners: &[EffectOwner]) -> Result<Vec<Effect>, EffectError> {
        self.require_initialized()?;
        if owners.is_empty() {
            return Ok(Vec::new());
        }
        if !owners.iter().all(EffectOwner::is_safe) {
            return Err(invalid("Invalid Pi runtime effect recovery owner."));
        }
        let recorded_at = self.current_time()?;
        let local = lock(&self.local_unknown).clone();
        let recovered = self.mutate(|transaction| {
            let mut recovered = Vec::with_capacity(owners.len());
            let mut changed = false;
            for owner in owners {
                let known = local.get(&owner.effect_id);
                let durable = effect_by_id(transaction, &owner.effect_id)?;
                let mut effect = durable
                    .filter(|durable| owner.owns(durable) && known.is_none_or(|known| owner.owns(known)))
                    .map(|durable| known.cloned().unwrap_or(durable))
                    .ok_or_else(|| invalid("Pi runtime effect recovery ownership mismatch."))?;
                if effect.recovery_recorded_at.is_none() {
                    if !effect.is_terminal() {
                        return Err(invalid("An active Pi runtime effect cannot be recovery-recorded."));
                    }
                    effect.recovery_recorded_at = Some(effect.updated_at.max(recorded_at));
                    save_outcome(transaction, &effect)?;
                    changed = true;
                }
                recovered.push(effect);
            }
            if changed {
                journal::bump_revision(transaction)?;
            }
            Ok(recovered)
        })?;
        lock(&self.local_unknown).retain(|effect_id, _| !owners.iter().any(|owner| owner.effect_id == *effect_id));
        Ok(recovered)
    }

    /// `acknowledgeChatEffectsDurable(chatId, runId)`: a visible foreground commit proves only
    /// foreground-lane effects have a durable Pi result; child effects stay pending until their
    /// own boundary. `run_id` keeps a late acknowledgement from covering a later turn.
    pub fn acknowledge_chat_effects_durable(&self, chat_id: &str, run_id: Option<&str>) -> Result<(), EffectError> {
        self.require_initialized()?;
        if !is_safe_identity(chat_id) || run_id.is_some_and(|run_id| !is_safe_identity(run_id)) {
            return Err(invalid("Invalid Pi runtime effect chat acknowledgement."));
        }
        let recorded_at = self.current_time()?;
        self.mutate(|transaction| {
            let changed = transaction.execute(
                "UPDATE effects
                 SET recovery_recorded_at = MAX(updated_at, ?1)
                 WHERE chat_id = ?2
                   AND (?3 IS NULL OR run_id = ?3)
                   AND lane = 'foreground'
                   AND recovery_recorded_at IS NULL
                   AND state IN ('completed', 'remote_error', 'unknown', 'interrupted')",
                params![recorded_at, chat_id, run_id],
            )?;
            if changed > 0 {
                journal::bump_revision(transaction)?;
            }
            Ok(())
        })
    }

    /// `deleteChat`: refuses live work (same-process unknown evidence counts as terminal), then
    /// removes every operation and effect record of the chat, from the write-ahead log too.
    pub fn delete_chat(&self, chat_id: &str) -> Result<(), EffectError> {
        self.require_initialized()?;
        if !is_safe_identity(chat_id) {
            return Ok(());
        }
        let local = self.local_effects(|_| true);
        self.mutate(|transaction| {
            let running = journal::rows(
                transaction,
                "SELECT operation_id FROM operations WHERE chat_id = ? AND state = 'running'",
                [chat_id],
                journal::text_row,
            )?;
            let live = journal::rows(
                transaction,
                "SELECT effect_id FROM effects WHERE state IN ('prepared', 'dispatch_started')
                   AND (chat_id = ?1 OR operation_id IN (SELECT operation_id FROM operations WHERE chat_id = ?1))",
                [chat_id],
                journal::text_row,
            )?;
            if running.iter().any(|operation| !local.iter().any(|effect| effect.operation_id == *operation))
                || live.iter().any(|effect_id| !local.iter().any(|effect| effect.effect_id == *effect_id))
            {
                return Err(invalid("Pi runtime chat has active durable effects and cannot be deleted."));
            }
            let deleted = transaction.execute("DELETE FROM operations WHERE chat_id = ?", [chat_id])?
                + transaction.execute("DELETE FROM effects WHERE chat_id = ?", [chat_id])?;
            if deleted > 0 {
                journal::bump_revision(transaction)?;
            }
            Ok(())
        })?;
        self.scrub_deleted_rows();
        lock(&self.local_unknown).retain(|_, effect| effect.chat_id != chat_id);
        // Both stores fence the chat before loading, so an unreadable evidence file stays
        // preserved without blocking deletion or allowing new writes.
        self.each_evidence(|verification, workflow_evidence| {
            drop(workflow_evidence.delete_by_chat(chat_id));
            drop(verification.delete_by_chat(chat_id));
        });
        Ok(())
    }

    /// `reconcileChats`: remove private effect evidence whose visible chat no longer exists.
    pub fn reconcile_chats(&self, valid: &BTreeSet<String>) -> Result<(), EffectError> {
        self.require_initialized()?;
        let valid: HashSet<String> = valid.iter().filter(|chat_id| is_safe_identity(chat_id)).cloned().collect();
        let orphans = self.mutate(|transaction| {
            let mut orphans =
                journal::rows(transaction, "SELECT DISTINCT chat_id FROM operations", [], journal::text_row)?;
            orphans.retain(|chat_id| !valid.contains(chat_id));
            for chat_id in &orphans {
                transaction.execute("DELETE FROM operations WHERE chat_id = ?", [chat_id])?;
            }
            if !orphans.is_empty() {
                journal::bump_revision(transaction)?;
            }
            Ok(orphans)
        })?;
        self.scrub_deleted_rows();
        lock(&self.local_unknown).retain(|_, effect| valid.contains(&effect.chat_id));
        // Fence orphans first: startup receipt catch-up may still hold their operations.
        self.each_evidence(|verification, workflow_evidence| {
            verification.revoke_chats(&orphans);
            workflow_evidence.revoke_chats(&orphans);
            drop(workflow_evidence.reconcile_chats(&valid));
            drop(verification.reconcile_chats(&valid));
        });
        Ok(())
    }

    fn scrub_deleted_rows(&self) {
        if let Some(journal) = lock(&self.journal).as_ref() {
            journal.checkpoint_and_reclaim();
        }
    }

    fn each_evidence(&self, visit: impl Fn(&PiVerificationStore, &WorkflowEvidenceStore)) {
        visit(&self.verification, &self.workflow_evidence);
        if let Some((verification, workflow_evidence)) = lock(&self.interim_evidence).as_ref() {
            visit(verification, workflow_evidence);
        }
    }
}
