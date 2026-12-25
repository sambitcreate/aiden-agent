//! Persistent JSON-lines helper client for the CUA-S1 Core ML forms helper
//! (`main/services/form-fill/helper-client.ts`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Object, Value, json};
use thiserror::Error;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

/// Helper wire protocol version.
pub const FORM_FILL_HELPER_PROTOCOL_VERSION: u64 = 1;
/// Helper `.app` bundle name.
pub const FORM_FILL_HELPER_APP_NAME: &str = "Aiden CUA-S1 Forms Helper.app";
/// Helper executable name.
pub const FORM_FILL_HELPER_EXECUTABLE: &str = "aiden-cua-s1-forms-helper";
/// Maximum request line bytes (256 KiB).
pub const FORM_FILL_MAX_REQUEST_BYTES: usize = 262_144;
/// Maximum response line bytes (256 KiB).
pub const FORM_FILL_MAX_RESPONSE_BYTES: usize = 262_144;
/// Maximum option count.
pub const FORM_FILL_MAX_OPTIONS: usize = 32;
/// Minimum option count.
pub const FORM_FILL_MIN_OPTIONS: usize = 2;

/// Default load timeout (120s).
pub const FORM_FILL_LOAD_TIMEOUT_MS: u64 = 120_000;
/// Default compile timeout (180s).
pub const FORM_FILL_COMPILE_TIMEOUT_MS: u64 = 180_000;
/// Default score timeout (30s).
pub const FORM_FILL_SCORE_TIMEOUT_MS: u64 = 30_000;

const KNOWN_ERROR_CODES: [&str; 8] = [
    "invalid_request",
    "unsupported_protocol",
    "model_not_loaded",
    "invalid_model",
    "invalid_output",
    "artifact_unavailable",
    "cancelled",
    "internal_failure",
];

/// Error codes (`FormFillHelperErrorCode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormFillHelperErrorCode {
    /// Invalid request.
    InvalidRequest,
    /// Protocol mismatch.
    UnsupportedProtocol,
    /// Model not loaded.
    ModelNotLoaded,
    /// Invalid model package.
    InvalidModel,
    /// Invalid helper output.
    InvalidOutput,
    /// Artifact unavailable.
    ArtifactUnavailable,
    /// Request cancelled.
    Cancelled,
    /// Internal helper failure.
    InternalFailure,
    /// Helper binary missing/unconfigured.
    Unavailable,
    /// Request timed out.
    Timeout,
    /// Transport/process failure.
    Transport,
}

impl FormFillHelperErrorCode {
    /// Wire string representation.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidRequest => "invalid_request",
            Self::UnsupportedProtocol => "unsupported_protocol",
            Self::ModelNotLoaded => "model_not_loaded",
            Self::InvalidModel => "invalid_model",
            Self::InvalidOutput => "invalid_output",
            Self::ArtifactUnavailable => "artifact_unavailable",
            Self::Cancelled => "cancelled",
            Self::InternalFailure => "internal_failure",
            Self::Unavailable => "unavailable",
            Self::Timeout => "timeout",
            Self::Transport => "transport",
        }
    }

    fn from_wire(code: &str) -> Self {
        match code {
            "invalid_request" => Self::InvalidRequest,
            "unsupported_protocol" => Self::UnsupportedProtocol,
            "model_not_loaded" => Self::ModelNotLoaded,
            "invalid_model" => Self::InvalidModel,
            "invalid_output" => Self::InvalidOutput,
            "artifact_unavailable" => Self::ArtifactUnavailable,
            "cancelled" => Self::Cancelled,
            _ => Self::InternalFailure,
        }
    }
}

/// Error returned by [`FormFillHelperClient`].
#[derive(Debug, Clone, Error, PartialEq, Eq)]
#[error("{message}")]
pub struct FormFillHelperError {
    /// Machine-readable error code.
    pub code: FormFillHelperErrorCode,
    /// Human-readable message.
    pub message: String,
}

impl FormFillHelperError {
    /// Constructs a helper error.
    #[must_use]
    pub fn new(code: FormFillHelperErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

/// Validated score output (`FormFillScoreResult`).
#[derive(Debug, Clone, PartialEq)]
pub struct FormFillScoreResult {
    /// Argmax option index.
    pub selected_index: usize,
    /// Normalized probabilities summing to 1.
    pub probabilities: Vec<f64>,
    /// Raw probabilities.
    pub raw_probabilities: Vec<f64>,
    /// Raw logits.
    pub logits: Vec<f64>,
    /// Whether context was truncated.
    pub context_was_truncated: bool,
    /// Indices of truncated options.
    pub truncated_option_indices: Vec<usize>,
}

/// Helper bundle paths (`FormFillHelperPaths`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFillHelperPaths {
    /// `.app` bundle directory.
    pub app_bundle: PathBuf,
    /// Executable inside the bundle.
    pub executable: PathBuf,
}

/// Resolves bundle and executable paths inside `helpers_dir` (`formFillHelperPaths`).
#[must_use]
pub fn form_fill_helper_paths(helpers_dir: &Path) -> FormFillHelperPaths {
    let app_bundle = helpers_dir.join(FORM_FILL_HELPER_APP_NAME);
    let executable = app_bundle.join("Contents").join("MacOS").join(FORM_FILL_HELPER_EXECUTABLE);
    FormFillHelperPaths { app_bundle, executable }
}

/// Callback sink from a spawned helper process back into [`FormFillHelperClient`].
pub trait HelperProcessEvents: Send + Sync {
    /// Delivers a raw stdout chunk.
    fn on_stdout(&self, chunk: &str);
    /// Signals stdin write/pipe error.
    fn on_stdin_error(&self);
    /// Signals spawn/process error.
    fn on_error(&self);
    /// Signals unexpected process exit.
    fn on_exit(&self);
}

/// Abstract spawned helper process handle (real child or in-memory fake in tests).
pub trait HelperProcess: Send + Sync {
    /// Writes a JSON line to the helper's stdin.
    fn write_line(&self, line: &str) -> Result<(), String>;
    /// Kills and tears down the helper process.
    fn kill(&self);
}

/// Spawner trait injected into [`FormFillHelperClient`].
pub trait HelperSpawner: Send + Sync {
    /// Spawns the helper process at `executable`, passing a sink for stdout/exit events.
    fn spawn(&self, executable: &Path, events: Arc<dyn HelperProcessEvents>) -> Result<Arc<dyn HelperProcess>, String>;
}

struct ClientState {
    process: Option<Arc<dyn HelperProcess>>,
    stdout: String,
    pending: BTreeMap<String, oneshot::Sender<Result<Object, FormFillHelperError>>>,
    poisoned: bool,
    loaded_model: Option<String>,
    generation: u64,
}

struct EventBridge {
    client_state: Arc<Mutex<ClientState>>,
    generation: u64,
}

impl HelperProcessEvents for EventBridge {
    fn on_stdout(&self, chunk: &str) {
        let mut s = self.client_state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        // A torn-down child's listeners are gone (`removeAllListeners`).
        if s.generation != self.generation {
            return;
        }
        s.stdout.push_str(chunk);
        // `this.stdout.length` counts UTF-16 code units.
        if s.stdout.encode_utf16().count() > FORM_FILL_MAX_RESPONSE_BYTES {
            fail_transport_locked(&mut s, "The form-fill helper produced an oversized response.");
            return;
        }
        while let Some(idx) = s.stdout.find('\n') {
            let line = s.stdout[..idx].to_owned();
            s.stdout.drain(..=idx);
            if line.is_empty() {
                continue;
            }
            let Ok(parsed) = aiden_json::parse(&line) else {
                fail_transport_locked(&mut s, "The form-fill helper produced malformed output.");
                return;
            };
            deliver_locked(&mut s, &parsed);
            if s.generation != self.generation {
                return;
            }
        }
    }

    fn on_stdin_error(&self) {
        let mut s = self.client_state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if s.generation == self.generation {
            fail_transport_locked(&mut s, "The form-fill helper closed its input.");
        }
    }

    fn on_error(&self) {
        let mut s = self.client_state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if s.generation == self.generation {
            fail_transport_locked(&mut s, "The form-fill helper could not start.");
        }
    }

    fn on_exit(&self) {
        let mut s = self.client_state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if s.generation == self.generation {
            fail_transport_locked(&mut s, "The form-fill helper exited unexpectedly.");
        }
    }
}

fn deliver_locked(s: &mut ClientState, message: &Value) {
    let Some(obj) = message.as_object() else {
        fail_transport_locked(s, "The form-fill helper produced an invalid response.");
        return;
    };
    let valid_ver = obj.get("version").and_then(Value::as_f64) == Some(FORM_FILL_HELPER_PROTOCOL_VERSION as f64);
    let Some(id) = obj.get("id").and_then(Value::as_str) else {
        fail_transport_locked(s, "The form-fill helper produced an invalid response.");
        return;
    };
    if !valid_ver {
        fail_transport_locked(s, "The form-fill helper produced an invalid response.");
        return;
    }
    if id.is_empty() {
        fail_transport_locked(s, "The form-fill helper rejected a request it could not read.");
        return;
    }
    let Some(tx) = s.pending.remove(id) else {
        // Stale/unknown id: ignore without poisoning.
        return;
    };
    if obj.get("ok") == Some(&Value::Bool(true))
        && let Some(result) = obj.get("result").and_then(Value::as_object)
    {
        drop(tx.send(Ok(result.clone())));
        return;
    }
    let err_obj = obj.get("error").and_then(Value::as_object);
    let raw_code = err_obj.and_then(|e| e.get("code")).and_then(Value::as_str).unwrap_or("");
    let safe_code = if KNOWN_ERROR_CODES.contains(&raw_code) {
        FormFillHelperErrorCode::from_wire(raw_code)
    } else {
        FormFillHelperErrorCode::InternalFailure
    };
    let msg: String = err_obj
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .map_or_else(|| "The form-fill helper failed.".to_owned(), |m| m.chars().take(500).collect());
    drop(tx.send(Err(FormFillHelperError::new(safe_code, msg))));
}

fn fail_transport_locked(s: &mut ClientState, message: &str) {
    if s.poisoned {
        return;
    }
    s.poisoned = true;
    let err = FormFillHelperError::new(FormFillHelperErrorCode::Transport, message);
    for (_, tx) in std::mem::take(&mut s.pending) {
        drop(tx.send(Err(err.clone())));
    }
    teardown_locked(s);
}

fn teardown_locked(s: &mut ClientState) {
    let proc = s.process.take();
    s.loaded_model = None;
    s.stdout.clear();
    // Late events from the torn-down child are ignored (TS removes its listeners).
    s.generation += 1;
    if let Some(p) = proc {
        p.kill();
    }
}

/// Persistent client for the CUA-S1 Core ML forms helper (`FormFillHelperClient`).
pub struct FormFillHelperClient {
    paths: Option<FormFillHelperPaths>,
    spawner: Arc<dyn HelperSpawner>,
    score_timeout_ms: u64,
    next_id: AtomicU64,
    state: Arc<Mutex<ClientState>>,
}

impl FormFillHelperClient {
    /// Creates a client with explicit paths and spawner (`deps.paths`, `deps.spawnImpl`). The
    /// executable must exist on disk before anything is spawned.
    #[must_use]
    pub fn new(paths: Option<FormFillHelperPaths>, spawner: Arc<dyn HelperSpawner>) -> Self {
        Self {
            paths,
            spawner,
            score_timeout_ms: FORM_FILL_SCORE_TIMEOUT_MS,
            next_id: AtomicU64::new(0),
            state: Arc::new(Mutex::new(ClientState {
                process: None,
                stdout: String::new(),
                pending: BTreeMap::new(),
                poisoned: false,
                loaded_model: None,
                generation: 0,
            })),
        }
    }

    /// Overrides the score timeout (useful for timeout tests).
    #[must_use]
    pub fn with_score_timeout_ms(mut self, timeout_ms: u64) -> Self {
        self.score_timeout_ms = timeout_ms;
        self
    }

    /// Currently loaded model path, if any.
    #[must_use]
    pub fn loaded_path(&self) -> Option<String> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).loaded_model.clone()
    }

    /// True after a transport failure.
    #[must_use]
    pub fn is_poisoned(&self) -> bool {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).poisoned
    }

    fn ensure_process(&self) -> Result<Arc<dyn HelperProcess>, FormFillHelperError> {
        let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(p) = &s.process
            && !s.poisoned
        {
            return Ok(Arc::clone(p));
        }
        // `poisoned` stays set until `shutdown`/`dispose`: callers recreate a poisoned client.
        teardown_locked(&mut s);
        let Some(paths) = &self.paths else {
            return Err(FormFillHelperError::new(
                FormFillHelperErrorCode::Unavailable,
                "The on-device form-fill helper path is not configured.",
            ));
        };
        if !paths.executable.exists() {
            return Err(FormFillHelperError::new(
                FormFillHelperErrorCode::Unavailable,
                "The on-device form-fill helper is not installed.",
            ));
        }
        let generation = s.generation;
        let bridge: Arc<dyn HelperProcessEvents> =
            Arc::new(EventBridge { client_state: Arc::clone(&self.state), generation });
        let proc = self.spawner.spawn(&paths.executable, bridge).map_err(|_| {
            FormFillHelperError::new(FormFillHelperErrorCode::Transport, "The form-fill helper could not start.")
        })?;
        s.process = Some(Arc::clone(&proc));
        Ok(proc)
    }

    async fn request(
        &self,
        method: &str,
        params: Object,
        timeout_ms: u64,
        cancel: Option<CancellationToken>,
    ) -> Result<Object, FormFillHelperError> {
        if cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
            return Err(FormFillHelperError::new(FormFillHelperErrorCode::Cancelled, "Request cancelled."));
        }
        let proc = self.ensure_process()?;
        if !matches!(method, "load" | "score" | "compile" | "shutdown") {
            return Err(FormFillHelperError::new(FormFillHelperErrorCode::InvalidRequest, "Unknown method."));
        }
        let id = format!("ff-{}", self.next_id.fetch_add(1, Ordering::SeqCst) + 1);
        let mut payload = Object::new();
        payload.insert("version", Value::from(FORM_FILL_HELPER_PROTOCOL_VERSION as f64));
        payload.insert("id", Value::from(id.as_str()));
        payload.insert("method", Value::from(method));
        for (k, v) in params.iter() {
            payload.insert(k.as_str(), v.clone());
        }
        let body = aiden_json::to_string(&Value::Object(payload));
        if body.len() > FORM_FILL_MAX_REQUEST_BYTES {
            return Err(FormFillHelperError::new(
                FormFillHelperErrorCode::InvalidRequest,
                "The form-fill request is too large.",
            ));
        }

        let (tx, rx) = oneshot::channel();
        {
            let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.pending.insert(id.clone(), tx);
        }
        if proc.write_line(&format!("{body}\n")).is_err() {
            let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.pending.remove(&id);
            fail_transport_locked(&mut s, "The form-fill helper could not receive the request.");
            return Err(FormFillHelperError::new(
                FormFillHelperErrorCode::Transport,
                "The form-fill helper closed its input.",
            ));
        }

        let timeout = Duration::from_millis(timeout_ms);
        if let Some(c) = cancel {
            tokio::select! {
                _ = c.cancelled() => {
                    self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).pending.remove(&id);
                    Err(FormFillHelperError::new(FormFillHelperErrorCode::Cancelled, "Request cancelled."))
                }
                res = tokio::time::timeout(timeout, rx) => match res {
                    Ok(Ok(inner)) => inner,
                    Ok(Err(_)) => Err(FormFillHelperError::new(FormFillHelperErrorCode::Transport, "The form-fill helper exited unexpectedly.")),
                    Err(_) => {
                        let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        s.pending.remove(&id);
                        fail_transport_locked(&mut s, "The form-fill helper timed out.");
                        Err(FormFillHelperError::new(FormFillHelperErrorCode::Timeout, "The form-fill helper timed out."))
                    }
                }
            }
        } else {
            match tokio::time::timeout(timeout, rx).await {
                Ok(Ok(inner)) => inner,
                Ok(Err(_)) => Err(FormFillHelperError::new(
                    FormFillHelperErrorCode::Transport,
                    "The form-fill helper exited unexpectedly.",
                )),
                Err(_) => {
                    let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    s.pending.remove(&id);
                    fail_transport_locked(&mut s, "The form-fill helper timed out.");
                    Err(FormFillHelperError::new(FormFillHelperErrorCode::Timeout, "The form-fill helper timed out."))
                }
            }
        }
    }

    /// Loads a `.mlpackage` or compiled `.mlmodelc` in the helper.
    pub async fn load_model(
        &self,
        model_path: &str,
        cancel: Option<CancellationToken>,
    ) -> Result<String, FormFillHelperError> {
        let mut params = Object::new();
        params.insert("modelPath", Value::from(model_path));
        let res = self.request("load", params, FORM_FILL_LOAD_TIMEOUT_MS, cancel).await?;
        let Some(loaded) =
            res.get("load").and_then(Value::as_object).and_then(|l| l.get("loadedPath")).and_then(Value::as_str)
        else {
            return Err(FormFillHelperError::new(
                FormFillHelperErrorCode::InvalidOutput,
                "The helper returned an invalid load result.",
            ));
        };
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).loaded_model = Some(loaded.to_owned());
        Ok(loaded.to_owned())
    }

    /// Compiles a `.mlpackage` to `destination_directory`.
    pub async fn compile_model(
        &self,
        model_path: &str,
        destination_directory: &str,
        cancel: Option<CancellationToken>,
    ) -> Result<String, FormFillHelperError> {
        let mut params = Object::new();
        params.insert("modelPath", Value::from(model_path));
        params.insert("destinationDirectory", Value::from(destination_directory));
        let res = self.request("compile", params, FORM_FILL_COMPILE_TIMEOUT_MS, cancel).await?;
        let Some(compiled) =
            res.get("compile").and_then(Value::as_object).and_then(|c| c.get("compiledPath")).and_then(Value::as_str)
        else {
            return Err(FormFillHelperError::new(
                FormFillHelperErrorCode::InvalidOutput,
                "The helper returned an invalid compile result.",
            ));
        };
        Ok(compiled.to_owned())
    }

    /// Scores one element context against 2..=32 rendered options.
    pub async fn score(
        &self,
        context: &str,
        options: &[String],
        cancel: Option<CancellationToken>,
    ) -> Result<FormFillScoreResult, FormFillHelperError> {
        if options.len() < FORM_FILL_MIN_OPTIONS || options.len() > FORM_FILL_MAX_OPTIONS {
            return Err(FormFillHelperError::new(
                FormFillHelperErrorCode::InvalidRequest,
                "The form-fill request must contain between 2 and 32 options.",
            ));
        }
        let mut params = Object::new();
        params.insert("context", Value::from(context));
        params.insert("options", Value::Array(options.iter().map(|o| Value::from(o.as_str())).collect()));
        let res = self.request("score", params, self.score_timeout_ms, cancel).await?;
        validate_score_result(res.get("score"), options.len())
    }

    /// Gracefully shuts down the helper process.
    pub async fn shutdown(&self) {
        let has_proc = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).process.is_some();
        if !has_proc {
            return;
        }
        drop(self.request("shutdown", Object::new(), 5_000, None).await);
        let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        teardown_locked(&mut s);
        s.poisoned = false;
    }

    /// Immediately fails pending requests and kills the helper.
    pub fn dispose(&self) {
        let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        fail_transport_locked(&mut s, "The form-fill helper was closed.");
        s.poisoned = false;
    }
}

/// Validates a raw `score` response object (`validateScoreResult`).
pub fn validate_score_result(
    value: Option<&Value>,
    option_count: usize,
) -> Result<FormFillScoreResult, FormFillHelperError> {
    let malformed = || {
        FormFillHelperError::new(
            FormFillHelperErrorCode::InvalidOutput,
            "The helper returned a malformed score result.",
        )
    };
    let obj = value.and_then(Value::as_object).ok_or_else(malformed)?;
    let selected_f = obj.get("selectedIndex").and_then(Value::as_f64).ok_or_else(malformed)?;
    if !selected_f.is_finite() || selected_f.fract() != 0.0 || selected_f < 0.0 {
        return Err(malformed());
    }
    let selected_index = selected_f as usize;

    let parse_nums = |key: &str| -> Result<Vec<f64>, FormFillHelperError> {
        let arr = obj.get(key).and_then(Value::as_array).ok_or_else(malformed)?;
        if arr.len() > FORM_FILL_MAX_OPTIONS {
            return Err(malformed());
        }
        let mut out = Vec::with_capacity(arr.len());
        for v in arr {
            let n = v.as_f64().ok_or_else(malformed)?;
            if !n.is_finite() {
                return Err(malformed());
            }
            out.push(n);
        }
        Ok(out)
    };
    let probabilities = parse_nums("probabilities")?;
    let raw_probabilities = parse_nums("rawProbabilities")?;
    let logits = parse_nums("logits")?;
    if probabilities.len() != option_count
        || probabilities.len() != logits.len()
        || raw_probabilities.len() != logits.len()
    {
        return Err(malformed());
    }
    let context_was_truncated = obj.get("contextWasTruncated").and_then(Value::as_bool).ok_or_else(malformed)?;
    let trunc_raw = obj.get("truncatedOptionIndices").and_then(Value::as_array).ok_or_else(malformed)?;
    let mut truncated_option_indices = Vec::with_capacity(trunc_raw.len());
    for v in trunc_raw {
        let n = v.as_f64().ok_or_else(malformed)?;
        if !n.is_finite() || n.fract() != 0.0 || n < 0.0 || (n as usize) >= option_count {
            return Err(malformed());
        }
        truncated_option_indices.push(n as usize);
    }
    if selected_index >= probabilities.len() {
        return Err(FormFillHelperError::new(
            FormFillHelperErrorCode::InvalidOutput,
            "The helper selected an out-of-range option.",
        ));
    }
    let sum: f64 = probabilities.iter().sum();
    let max_p = probabilities.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if probabilities.iter().any(|p| *p < 0.0 || *p > 1.0)
        || (sum - 1.0).abs() > 0.0001
        || probabilities[selected_index] != max_p
    {
        return Err(FormFillHelperError::new(
            FormFillHelperErrorCode::InvalidOutput,
            "The helper returned invalid probabilities.",
        ));
    }
    Ok(FormFillScoreResult {
        selected_index,
        probabilities,
        raw_probabilities,
        logits,
        context_was_truncated,
        truncated_option_indices,
    })
}

/// Convenience helper for building a valid JSON-line helper response in tests.
#[must_use]
pub fn helper_ok_line(id: &str, result: Value) -> String {
    format!(
        "{}\n",
        aiden_json::to_string(&json!({
            "version": FORM_FILL_HELPER_PROTOCOL_VERSION,
            "id": id,
            "ok": true,
            "result": result,
        }))
    )
}

/// Production [`HelperSpawner`]: runs the helper executable with a minimal environment and
/// JSON-lines stdin/stdout pipes (`spawn(executable, [], { env, stdio: ["pipe", "pipe", "ignore"] })`).
/// Needs a running tokio runtime, which watches the child.
pub struct ProcessHelperSpawner {
    env: aiden_core::EnvSnapshot,
}

impl ProcessHelperSpawner {
    /// A spawner passing `HOME`, `LANG`, `TMPDIR` and `__CF_USER_TEXT_ENCODING` from `env`.
    #[must_use]
    pub fn new(env: aiden_core::EnvSnapshot) -> Self {
        Self { env }
    }
}

struct SpawnedHelper {
    kill: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    stdin: Mutex<Option<std::process::ChildStdin>>,
}

impl HelperProcess for SpawnedHelper {
    fn write_line(&self, line: &str) -> Result<(), String> {
        use std::io::Write;
        let mut stdin = self.stdin.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(pipe) = stdin.as_mut() else {
            return Err("The form-fill helper closed its input.".to_owned());
        };
        pipe.write_all(line.as_bytes()).and_then(|()| pipe.flush()).map_err(|e| e.to_string())
    }

    fn kill(&self) {
        drop(self.stdin.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take());
        if let Some(kill) = self.kill.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
            kill.send(()).ok();
        }
    }
}

impl HelperSpawner for ProcessHelperSpawner {
    fn spawn(&self, executable: &Path, events: Arc<dyn HelperProcessEvents>) -> Result<Arc<dyn HelperProcess>, String> {
        use std::io::Read;
        let runtime = tokio::runtime::Handle::try_current().map_err(|e| e.to_string())?;
        let env = |key: &str, fallback: &str| self.env.get(key).unwrap_or(fallback).to_owned();
        let mut command = std::process::Command::new(executable);
        command
            .env_clear()
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("HOME", env("HOME", ""))
            .env("LANG", env("LANG", "en_US.UTF-8"))
            .env("TMPDIR", env("TMPDIR", ""))
            .env("__CF_USER_TEXT_ENCODING", env("__CF_USER_TEXT_ENCODING", ""))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        let mut child = {
            let _guard = runtime.enter();
            let mut command = tokio::process::Command::from(command);
            aiden_core::spawn_lock::with_spawn_lock(|| command.spawn()).map_err(|e| e.to_string())?
        };
        let stdin = child.stdin.take().map(|pipe| pipe.into_owned_fd()).transpose().map_err(|e| e.to_string())?;
        let stdin = stdin.map(std::process::ChildStdin::from);
        let stdout = child.stdout.take().map(|pipe| pipe.into_owned_fd()).transpose().map_err(|e| e.to_string())?;
        let (kill_tx, kill_rx) = tokio::sync::oneshot::channel::<()>();
        let reader_events = Arc::clone(&events);
        let reader = std::thread::spawn(move || {
            // `setEncoding("utf8")`: never split a multi-byte character across chunks.
            let Some(fd) = stdout else { return };
            let mut out = std::fs::File::from(fd);
            let mut buf = [0u8; 8192];
            let mut pending: Vec<u8> = Vec::new();
            while let Ok(n) = out.read(&mut buf) {
                if n == 0 {
                    break;
                }
                pending.extend_from_slice(&buf[..n]);
                let valid = match std::str::from_utf8(&pending) {
                    Ok(_) => pending.len(),
                    Err(e) if e.error_len().is_none() => e.valid_up_to(),
                    Err(_) => pending.len(),
                };
                let text = String::from_utf8_lossy(&pending[..valid]).into_owned();
                pending.drain(..valid);
                if !text.is_empty() {
                    reader_events.on_stdout(&text);
                }
            }
        });
        runtime.spawn(async move {
            tokio::select! {
                _ = child.wait() => {}
                _ = kill_rx => {
                    drop(child.start_kill());
                    drop(child.wait().await);
                }
            }
            drop(tokio::task::spawn_blocking(move || drop(reader.join())).await);
            events.on_exit();
        });
        Ok(Arc::new(SpawnedHelper { kill: Mutex::new(Some(kill_tx)), stdin: Mutex::new(stdin) }))
    }
}
