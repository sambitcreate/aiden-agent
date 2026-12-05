//! Tool-effect evidence outside the chat journal (`pi-runtime-effect-core.ts`,
//! `pi-runtime-effect-store.ts`): one record per run operation and per effectful tool call,
//! kept in `pi-runtime-effects.json` so a crash never repeats an effect that may have
//! escaped. Verification receipts and workflow evidence are later milestones.

use std::path::PathBuf;
use std::sync::Arc;

use aiden_core::Clock;
use aiden_fs::{DataStore, DataStoreOptions, StoreError};
use aiden_json::Value;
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
/// `maxBytes` of the store.
pub const MAX_STORE_BYTES: u64 = 8 * 1024 * 1024;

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
    /// [`digest_arguments`].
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

/// An argument snapshot failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ArgumentError(pub &'static str);

fn utf16_sorted_keys(object: &aiden_json::Object) -> Vec<&String> {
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
            let mut out = aiden_json::Object::new();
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

/// `PiRuntimeEffectStore`.
pub struct EffectStore {
    store: DataStore<EffectDatabase>,
    clock: Arc<dyn Clock>,
    initialized: std::sync::atomic::AtomicBool,
}

impl EffectStore {
    /// A store under `root`.
    pub fn new(root: impl Into<PathBuf>, clock: Arc<dyn Clock>) -> Self {
        let options = DataStoreOptions {
            max_bytes: Some(MAX_STORE_BYTES),
            file_mode: Some(0o600),
            reject_corrupt_write: true,
            reject_unsafe_write: true,
            reload_before_write: false,
            clock: clock.clone(),
            ..DataStoreOptions::default()
        };
        Self {
            store: DataStore::at(EFFECTS_FILE, EffectDatabase::default(), root, options),
            clock,
            initialized: std::sync::atomic::AtomicBool::new(false),
        }
    }

    fn now(&self) -> f64 {
        self.clock.now_ms() as f64
    }

    fn require_initialized(&self) -> Result<(), EffectError> {
        if self.initialized.load(std::sync::atomic::Ordering::Acquire) {
            Ok(())
        } else {
            Err(invalid("Pi runtime effect storage is not initialized."))
        }
    }

    fn mutate<R>(&self, f: impl FnOnce(&mut EffectDatabase, f64) -> Result<R, EffectError>) -> Result<R, EffectError> {
        let now = self.now();
        let mut outcome: Option<Result<R, EffectError>> = None;
        self.store.mutate(|db| {
            let mut next = db.clone();
            match f(&mut next, now) {
                Ok(value) => {
                    next.revision += 1;
                    prune(&mut next);
                    *db = next;
                    outcome = Some(Ok(value));
                }
                Err(error) => outcome = Some(Err(error)),
            }
            Ok(())
        })?;
        outcome.unwrap_or_else(|| Err(invalid("The effect store did not run the update.")))
    }

    /// A snapshot of the database.
    pub fn database(&self) -> Result<EffectDatabase, EffectError> {
        Ok(self.store.load()?)
    }

    /// `initialize()`: startup recovery. Live operations become interrupted; prepared effects
    /// were never dispatched; a started dispatch is `unknown` (never) or `interrupted` (safe).
    pub fn initialize(&self) -> Result<(), EffectError> {
        if self.store.loaded_from_corrupt_file()? || self.store.loaded_from_unsafe_file()? {
            return Err(invalid("The Pi runtime effect store is unreadable."));
        }
        let db = self.store.load()?;
        let live = db.operations.iter().any(|o| o.state == OperationState::Running)
            || db.effects.iter().any(|e| !e.state.is_terminal());
        if !live {
            self.initialized.store(true, std::sync::atomic::Ordering::Release);
            return Ok(());
        }
        let recovered = self.mutate(|db, now| {
            for operation in &mut db.operations {
                if operation.state == OperationState::Running {
                    operation.state = OperationState::Interrupted;
                    operation.updated_at = now;
                }
            }
            for effect in &mut db.effects {
                let next = match (effect.state, effect.replay) {
                    (EffectState::Prepared, _) => EffectState::CancelledBeforeDispatch,
                    (EffectState::DispatchStarted, Replay::Never) => EffectState::Unknown,
                    (EffectState::DispatchStarted, Replay::Safe) => EffectState::Interrupted,
                    (state, _) => state,
                };
                if next != effect.state {
                    effect.state = next;
                    effect.updated_at = now;
                    effect.terminal_digest = Some(terminal_digest("startup-recovery"));
                }
            }
            Ok(())
        });
        if recovered.is_ok() {
            self.initialized.store(true, std::sync::atomic::Ordering::Release);
        }
        recovered
    }

    /// `startOperation`.
    pub fn start_operation(&self, input: &StartOperation) -> Result<Operation, EffectError> {
        self.require_initialized()?;
        for id in [&input.operation_id, &input.run_id, &input.session_id, &input.chat_id] {
            if !is_safe_identity(id) {
                return Err(invalid("Invalid Pi runtime operation identity."));
            }
        }
        self.mutate(|db, now| {
            if let Some(existing) = db.operations.iter().find(|o| o.operation_id == input.operation_id) {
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
            let live = db.operations.iter().filter(|o| o.state == OperationState::Running).count();
            if live >= MAX_OPERATIONS {
                return Err(invalid("Too many live Pi runtime operations."));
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
            db.operations.push(operation.clone());
            Ok(operation)
        })
    }

    /// `finishOperation`: every effect of the operation must already be terminal.
    pub fn finish_operation(&self, operation_id: &str, state: OperationState) -> Result<Operation, EffectError> {
        self.require_initialized()?;
        let db = self.store.load()?;
        let unsettled = db.effects.iter().any(|e| e.operation_id == operation_id && !e.state.is_terminal());
        let running =
            db.operations.iter().any(|o| o.operation_id == operation_id && o.state == OperationState::Running);
        if unsettled && running {
            return Err(invalid("Pi runtime operation has an unsettled effect."));
        }
        self.finish_operation_closing(operation_id, state)
    }

    /// The harness's finish: live effects of the operation close with it (prepared ones were
    /// never dispatched; a started `never` effect is `unknown`, a `safe` one `interrupted`).
    pub fn finish_operation_closing(
        &self,
        operation_id: &str,
        state: OperationState,
    ) -> Result<Operation, EffectError> {
        self.require_initialized()?;
        if state == OperationState::Running {
            return Err(invalid("An operation cannot finish as running."));
        }
        self.mutate(|db, now| {
            let Some(operation) = db.operations.iter_mut().find(|o| o.operation_id == operation_id) else {
                return Err(invalid("Pi runtime operation was not found."));
            };
            if operation.state != OperationState::Running {
                return if operation.state == state {
                    Ok(operation.clone())
                } else {
                    Err(invalid("Pi runtime operation is already terminal."))
                };
            }
            operation.state = state;
            operation.updated_at = now;
            let finished = operation.clone();
            for effect in db.effects.iter_mut().filter(|e| e.operation_id == operation_id && !e.state.is_terminal()) {
                effect.state = match effect.state {
                    EffectState::Prepared => EffectState::CancelledBeforeDispatch,
                    _ if effect.replay == Replay::Safe => EffectState::Interrupted,
                    _ => EffectState::Unknown,
                };
                effect.updated_at = now;
                effect.terminal_digest = Some(terminal_digest("operation-finished"));
            }
            Ok(finished)
        })
    }

    /// `prepareEffect`: records the call before it can dispatch.
    pub fn prepare_effect(&self, input: &PrepareEffect) -> Result<Effect, EffectError> {
        self.require_initialized()?;
        for id in [&input.effect_id, &input.turn_id, &input.tool_call_id, &input.tool_name] {
            if !is_safe_identity(id) {
                return Err(invalid("Invalid Pi runtime effect identity."));
            }
        }
        let argument_digest = digest_arguments(&input.arguments)?;
        let arguments = match input.replay {
            Replay::Safe => Some(snapshot_arguments(&input.arguments)?.0),
            Replay::Never => None,
        };
        self.mutate(|db, now| {
            let operation = db
                .operations
                .iter()
                .find(|o| o.operation_id == input.operation.operation_id)
                .ok_or_else(|| invalid("Pi runtime effect does not belong to an active operation."))?;
            if operation.state != OperationState::Running
                || operation.run_id != input.operation.run_id
                || operation.chat_id != input.operation.chat_id
                || operation.session_id != input.operation.session_id
            {
                return Err(invalid("Pi runtime effect does not belong to an active operation."));
            }
            if let Some(existing) = db.effects.iter().find(|e| e.effect_id == input.effect_id) {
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
            if db.effects.iter().any(|e| {
                e.operation_id == input.operation.operation_id
                    && e.turn_id == input.turn_id
                    && e.tool_call_id == input.tool_call_id
            }) {
                return Err(invalid("Pi runtime tool-call identity was reused."));
            }
            if db.effects.len() >= MAX_EFFECTS {
                return Err(invalid("Too many Pi runtime effects."));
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
                argument_digest: argument_digest.clone(),
                arguments: arguments.clone(),
                prepared_at: now,
                updated_at: now,
                terminal_digest: None,
                recovery_recorded_at: None,
            };
            db.effects.push(effect.clone());
            Ok(effect)
        })
    }

    fn transition(
        &self,
        owner: &EffectOwner,
        from: &[EffectState],
        to: EffectState,
        digest: Option<String>,
    ) -> Result<Effect, EffectError> {
        self.require_initialized()?;
        self.mutate(|db, now| {
            let terminal = digest.is_some();
            let owned = db.effects.iter_mut().find(|e| e.effect_id == owner.effect_id).filter(|effect| {
                effect.operation_id == owner.operation_id
                    && effect.run_id == owner.run_id
                    && effect.chat_id == owner.chat_id
            });
            let Some(effect) = owned else {
                return Err(invalid(if terminal {
                    "Pi runtime effect was not found or ownership changed."
                } else {
                    "Pi runtime effect ownership mismatch."
                }));
            };
            if effect.state == to && (digest.is_none() || effect.terminal_digest == digest) {
                return Ok(effect.clone());
            }
            if !from.contains(&effect.state) {
                return Err(if terminal {
                    invalid("Pi runtime effect was not dispatch-started.")
                } else {
                    EffectError::Invalid(format!(
                        "Pi runtime effect cannot move from {} to {}.",
                        effect.state.as_str(),
                        to.as_str()
                    ))
                });
            }
            effect.state = to;
            effect.updated_at = now;
            if digest.is_some() {
                effect.terminal_digest = digest.clone();
            }
            Ok(effect.clone())
        })
    }

    /// `markEffectDispatchStarted`.
    pub fn mark_dispatch_started(&self, owner: &EffectOwner) -> Result<Effect, EffectError> {
        self.transition(owner, &[EffectState::Prepared], EffectState::DispatchStarted, None)
    }

    /// `cancelEffectBeforeDispatch`.
    pub fn cancel_before_dispatch(&self, owner: &EffectOwner) -> Result<Effect, EffectError> {
        self.transition(owner, &[EffectState::Prepared], EffectState::CancelledBeforeDispatch, None)
    }

    /// `finishEffect`.
    pub fn finish_effect(&self, owner: &EffectOwner, state: EffectState, digest: &str) -> Result<Effect, EffectError> {
        if !matches!(
            state,
            EffectState::Completed | EffectState::RemoteError | EffectState::Unknown | EffectState::Interrupted
        ) {
            return Err(invalid("Invalid Pi runtime effect terminal state."));
        }
        self.transition(owner, &[EffectState::DispatchStarted], state, Some(digest.to_owned()))
    }

    /// `getEffect`.
    pub fn effect(&self, effect_id: &str) -> Result<Option<Effect>, EffectError> {
        Ok(self.store.load()?.effects.into_iter().find(|e| e.effect_id == effect_id))
    }

    /// `listOperationsByChat`.
    pub fn operations_by_chat(&self, chat_id: &str) -> Result<Vec<Operation>, EffectError> {
        Ok(self.store.load()?.operations.into_iter().filter(|o| o.chat_id == chat_id).collect())
    }

    /// `listEffectsByChat`.
    pub fn effects_by_chat(&self, chat_id: &str) -> Result<Vec<Effect>, EffectError> {
        Ok(self.store.load()?.effects.into_iter().filter(|e| e.chat_id == chat_id).collect())
    }

    /// `listEffectsNeedingRecoveryByChat`: unknown or interrupted effects without a journaled
    /// recovery boundary.
    pub fn effects_needing_recovery(&self, chat_id: &str) -> Result<Vec<Effect>, EffectError> {
        Ok(self
            .effects_by_chat(chat_id)?
            .into_iter()
            .filter(|e| {
                matches!(e.state, EffectState::Unknown | EffectState::Interrupted) && e.recovery_recorded_at.is_none()
            })
            .collect())
    }

    /// `markRecoveryRecorded`.
    pub fn mark_recovery_recorded(&self, owner: &EffectOwner) -> Result<Effect, EffectError> {
        self.mutate(|db, now| {
            let effect = db
                .effects
                .iter_mut()
                .find(|e| e.effect_id == owner.effect_id && e.chat_id == owner.chat_id)
                .ok_or_else(|| invalid("Unknown Pi runtime effect."))?;
            if effect.recovery_recorded_at.is_none() {
                effect.recovery_recorded_at = Some(now);
            }
            Ok(effect.clone())
        })
    }

    /// `deleteChat`: refuses live work, then removes every record of the chat.
    pub fn delete_chat(&self, chat_id: &str) -> Result<(), EffectError> {
        self.mutate(|db, _| {
            if db.operations.iter().any(|o| o.chat_id == chat_id && o.state == OperationState::Running)
                || db.effects.iter().any(|e| e.chat_id == chat_id && !e.state.is_terminal())
            {
                return Err(invalid("The chat still has live Pi runtime work."));
            }
            db.operations.retain(|o| o.chat_id != chat_id);
            db.effects.retain(|e| e.chat_id != chat_id);
            Ok(())
        })
    }

    /// `reconcileChats`: drop terminal history of chats that no longer exist.
    pub fn reconcile_chats(&self, valid: &std::collections::BTreeSet<String>) -> Result<(), EffectError> {
        self.mutate(|db, _| {
            db.operations.retain(|o| valid.contains(&o.chat_id) || o.state == OperationState::Running);
            db.effects.retain(|e| valid.contains(&e.chat_id) || !e.state.is_terminal());
            Ok(())
        })
    }
}

/// Byte and count pressure: terminal operations go first, oldest first, with their resolved
/// effects; unknown or interrupted effects without a recovery boundary are never evicted.
fn prune(db: &mut EffectDatabase) {
    let retained = |e: &Effect| {
        !e.state.is_terminal()
            || (matches!(e.state, EffectState::Unknown | EffectState::Interrupted) && e.recovery_recorded_at.is_none())
    };
    let budget = (MAX_STORE_BYTES - 256 * 1024) as usize;
    let size = |db: &EffectDatabase| serde_json::to_vec(db).map(|v| v.len()).unwrap_or(0);
    while db.operations.len() > MAX_OPERATIONS || db.effects.len() > MAX_EFFECTS || size(db) > budget {
        let Some(index) = db.operations.iter().position(|o| {
            o.state != OperationState::Running
                && !db.effects.iter().any(|e| e.operation_id == o.operation_id && retained(e))
        }) else {
            break;
        };
        let removed = db.operations.remove(index);
        db.effects.retain(|e| e.operation_id != removed.operation_id);
    }
}
