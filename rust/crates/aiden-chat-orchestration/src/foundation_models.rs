//! `main/services/foundation-models-connection-core.ts`: the Apple Foundation Models connection
//! over its native helper. It checks the Mac, validates what the helper answers, remembers its
//! availability for a while, and stops a helper without ever signalling another process.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_json::{Object, Value};
use aiden_pi_ai::AbortHandle;

use crate::title::FoundationModelsConnection;

/// `FOUNDATION_MODELS_PROTOCOL_VERSION`.
pub const FOUNDATION_MODELS_PROTOCOL_VERSION: u32 = 1;
const STATUS_TIMEOUT: Duration = Duration::from_secs(5);
const GENERATION_TIMEOUT: Duration = Duration::from_secs(15);
const STABLE_STATUS_TTL_MS: f64 = 30_000.0;
const PREPARING_STATUS_TTL_MS: f64 = 5_000.0;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What stopping a helper needs from the system.
pub trait HelperProcesses {
    /// The running executable of `pid`; `None` when it has exited or cannot be read.
    fn executable(&self, pid: u32) -> Option<String>;
    /// Sends SIGTERM to `pid`; `false` when it could not be sent.
    fn terminate(&self, pid: u32) -> bool;
}

/// `stopRecordedHelperProcess`: ends the helper whose PID it wrote to its process file, but only
/// while that PID still runs an executable inside the helper's bundle. The helper is launched
/// through `open`, so it is not our child and its PID can be reused once it exits.
pub fn stop_recorded_helper_process(recorded_pid: &str, helper_app: &str, processes: &impl HelperProcesses) -> bool {
    let text = recorded_pid.trim();
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    let Some(pid) = text.parse::<u32>().ok().filter(|pid| *pid > 1) else { return false };
    let bundle = format!("{}/", helper_app.trim_end_matches('/'));
    processes.executable(pid).is_some_and(|executable| executable.starts_with(&bundle)) && processes.terminate(pid)
}

/// `createPendingHelperStops`: holds helper stops that run on their own thread (looking up who
/// owns the PID comes first), so quitting can wait for them, up to a budget.
#[derive(Debug, Clone, Default)]
pub struct PendingHelperStops(Arc<(Mutex<usize>, Condvar)>);

/// Counts one stop as settled when dropped, also when its work panics.
struct Settled(PendingHelperStops);

impl Drop for Settled {
    fn drop(&mut self) {
        let (pending, changed) = &*self.0.0;
        *lock(pending) -= 1;
        changed.notify_all();
    }
}

impl PendingHelperStops {
    /// Runs `work` on its own thread.
    pub fn track(&self, work: impl FnOnce() + Send + 'static) {
        *lock(&self.0.0) += 1;
        let settled = Settled(self.clone());
        std::thread::spawn(move || {
            let _settled = settled;
            work();
        });
    }

    /// `true` once every tracked stop has settled, `false` when the budget runs out first.
    pub fn settle_within(&self, budget: Duration) -> bool {
        let (pending, changed) = &*self.0;
        let waited = changed.wait_timeout_while(lock(pending), budget, |count| *count > 0);
        *waited.unwrap_or_else(PoisonError::into_inner).0 == 0
    }
}

/// `FoundationModelsConnectionError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundationModelsError {
    /// A stable code (`cancelled`, `helper_missing`, `invalid_response`, …).
    pub code: String,
    /// The sentence for it.
    pub message: String,
    /// Trying again may work.
    pub retryable: bool,
}

impl FoundationModelsError {
    /// An error that trying again does not fix.
    pub fn new(code: &str, message: &str) -> Self {
        Self { code: code.to_owned(), message: message.to_owned(), retryable: false }
    }
}

/// What the helper is asked (`NativeFoundationModelsRequest`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelperRequest<'a> {
    /// Whether the model can be used.
    Availability,
    /// A title for this prompt.
    GenerateTitle(&'a str),
}

impl HelperRequest<'_> {
    /// The request as the helper reads it.
    pub fn to_value(self) -> Value {
        let mut request = Object::new();
        request.insert("version", Value::from(f64::from(FOUNDATION_MODELS_PROTOCOL_VERSION)));
        match self {
            Self::Availability => {
                request.insert("method", Value::from("availability"));
            }
            Self::GenerateTitle(prompt) => {
                request.insert("method", Value::from("generateTitle"));
                request.insert("prompt", Value::from(prompt));
            }
        }
        Value::Object(request)
    }
}

/// Whether the model can be used, as the helper says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    /// Ready.
    Ready,
    /// This Mac can't run Apple Intelligence.
    DeviceNotEligible,
    /// Apple Intelligence is turned off.
    AppleIntelligenceDisabled,
    /// The model is still downloading or preparing.
    ModelPreparing,
    /// Unavailable for another reason.
    Unavailable,
}

/// A validated answer. `Err` is the helper's own error.
pub type HelperResponse = Result<HelperResult, FoundationModelsError>;

/// What a successful answer carries: at least one of the two.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HelperResult {
    /// Whether the model can be used.
    pub state: Option<Availability>,
    /// The generated title.
    pub title: Option<String>,
}

/// `parseFoundationModelsResponse`.
///
/// # Errors
/// `invalid_response` when the answer is not one this version of Aiden understands.
pub fn parse_foundation_models_response(value: &str) -> Result<HelperResponse, FoundationModelsError> {
    let invalid = |message: &str| FoundationModelsError::new("invalid_response", message);
    let parsed = aiden_json::parse(value).map_err(|_| invalid("The native helper returned invalid JSON."))?;
    let response = match &parsed {
        Value::Object(response) => response,
        // An array is an object without a protocol version.
        Value::Array(_) => {
            return Err(invalid("The native helper protocol did not match this version of Aiden."));
        }
        _ => return Err(invalid("The native helper returned an invalid response.")),
    };
    let version = response.get("version").and_then(Value::as_f64);
    let ok = response.get("ok").and_then(Value::as_bool);
    let Some(ok) = ok.filter(|_| version == Some(f64::from(FOUNDATION_MODELS_PROTOCOL_VERSION))) else {
        return Err(invalid("The native helper protocol did not match this version of Aiden."));
    };
    if !ok {
        let error = response
            .get("error")
            .filter(|error| matches!(error, Value::Object(_) | Value::Array(_)))
            .ok_or_else(|| invalid("The native helper returned no error details."))?;
        let text = |name: &str| error.get(name).and_then(Value::as_str).map(str::to_owned);
        let (Some(code), Some(message), Some(retryable)) =
            (text("code"), text("message"), error.get("retryable").and_then(Value::as_bool))
        else {
            return Err(invalid("The native helper returned invalid error details."));
        };
        return Ok(Err(FoundationModelsError { code, message, retryable }));
    }
    let result = response
        .get("result")
        .filter(|result| matches!(result, Value::Object(_) | Value::Array(_)))
        .ok_or_else(|| invalid("The native helper returned no result."))?;
    let state = match result.get("state") {
        None => None,
        Some(state) => Some(match state.as_str() {
            Some("ready") => Availability::Ready,
            Some("device_not_eligible") => Availability::DeviceNotEligible,
            Some("apple_intelligence_disabled") => Availability::AppleIntelligenceDisabled,
            Some("model_preparing") => Availability::ModelPreparing,
            Some("unavailable") => Availability::Unavailable,
            _ => return Err(invalid("The native helper returned an invalid availability state.")),
        }),
    };
    let title = match result.get("title") {
        None => None,
        Some(Value::String(title)) => Some(title.to_string()),
        Some(_) => return Err(invalid("The native helper returned an invalid title.")),
    };
    if state.is_none() && title.is_none() {
        return Err(invalid("The native helper returned an empty result."));
    }
    Ok(Ok(HelperResult { state, title }))
}

/// `FoundationModelsConnectionStatus` without its constant fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundationModelsStatus {
    /// `ready`, `unsupported_os`, `model_preparing`, … (`FoundationModelsConnectionState`).
    pub state: String,
    /// The sentence shown for it.
    pub detail: String,
    /// Trying again may work.
    pub retryable: bool,
}

impl FoundationModelsStatus {
    fn new(state: &str, detail: &str) -> Self {
        Self { state: state.to_owned(), detail: detail.to_owned(), retryable: false }
    }

    /// The status as settings read it.
    pub fn to_value(&self) -> Value {
        let mut status = Object::new();
        status.insert("id", Value::from("apple-foundation-models"));
        status.insert("label", Value::from("Apple Foundation Models"));
        status.insert("state", Value::from(self.state.as_str()));
        status.insert("detail", Value::from(self.detail.as_str()));
        status.insert("local", Value::Bool(true));
        status.insert("titleOnly", Value::Bool(true));
        status.insert("retryable", Value::Bool(self.retryable));
        Value::Object(status)
    }
}

/// The computer the app runs on, in Node's names (`darwin`, `arm64`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostSystem {
    /// `process.platform`.
    pub platform: String,
    /// `process.arch`.
    pub arch: String,
    /// The operating system's version.
    pub system_version: String,
}

/// What the computer alone says about the connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformGate {
    /// Not a Mac: there is no such connection.
    Absent,
    /// This Mac can't use it.
    Blocked(FoundationModelsStatus),
    /// The helper has to be asked.
    Open,
}

/// `platformFoundationModelsStatus`.
pub fn platform_foundation_models_status(host: &HostSystem) -> PlatformGate {
    if host.platform != "darwin" {
        return PlatformGate::Absent;
    }
    let version = host.system_version.trim();
    let digits = version.len() - version.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if version[..digits].parse::<u32>().ok().is_none_or(|major| major < 26) {
        return PlatformGate::Blocked(FoundationModelsStatus::new(
            "unsupported_os",
            "Apple Foundation Models require macOS 26 or later.",
        ));
    }
    if host.arch != "arm64" {
        return PlatformGate::Blocked(FoundationModelsStatus::new(
            "device_not_eligible",
            "Apple Foundation Models require an Apple Intelligence-capable Mac.",
        ));
    }
    PlatformGate::Open
}

fn native_status(state: Option<Availability>) -> FoundationModelsStatus {
    match state {
        Some(Availability::Ready) => FoundationModelsStatus::new("ready", "Ready to create chat titles on this Mac."),
        Some(Availability::DeviceNotEligible) => {
            FoundationModelsStatus::new("device_not_eligible", "This Mac does not support Apple Intelligence.")
        }
        Some(Availability::AppleIntelligenceDisabled) => FoundationModelsStatus::new(
            "apple_intelligence_disabled",
            "Turn on Apple Intelligence in System Settings to use on-device titles.",
        ),
        Some(Availability::ModelPreparing) => FoundationModelsStatus {
            retryable: true,
            ..FoundationModelsStatus::new("model_preparing", "The on-device model is still downloading or preparing.")
        },
        Some(Availability::Unavailable) | None => {
            FoundationModelsStatus::new("unavailable", "Apple Foundation Models are unavailable.")
        }
    }
}

/// Asks the helper once; the handle is the caller's, when it can cancel.
pub type RunHelperRequest = dyn Fn(HelperRequest<'_>, Duration, Option<&AbortHandle>) -> Result<HelperResponse, FoundationModelsError>
    + Send
    + Sync;

#[derive(Default)]
struct StatusCache {
    cached: Option<(FoundationModelsStatus, f64)>,
    asking: bool,
    /// Counts finished checks, so a waiter takes the answer of the one it waited for.
    answered: u64,
    latest: Option<FoundationModelsStatus>,
}

/// `createFoundationModelsConnection`.
pub struct FoundationModels {
    host: HostSystem,
    now_ms: Arc<dyn Fn() -> f64 + Send + Sync>,
    run_request: Arc<RunHelperRequest>,
    cache: Mutex<StatusCache>,
    answered: Condvar,
}

impl std::fmt::Debug for FoundationModels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FoundationModels").field("host", &self.host).finish_non_exhaustive()
    }
}

impl FoundationModels {
    /// A connection on `host` over `run_request`.
    pub fn new(
        host: HostSystem,
        now_ms: Arc<dyn Fn() -> f64 + Send + Sync>,
        run_request: Arc<RunHelperRequest>,
    ) -> Self {
        Self { host, now_ms, run_request, cache: Mutex::default(), answered: Condvar::new() }
    }

    fn load_status(&self) -> FoundationModelsStatus {
        match (self.run_request)(HelperRequest::Availability, STATUS_TIMEOUT, None) {
            Ok(Ok(result)) => native_status(result.state),
            Ok(Err(error)) => {
                let message = Some(error.message.as_str()).filter(|message| !message.is_empty());
                FoundationModelsStatus {
                    retryable: error.retryable,
                    ..FoundationModelsStatus::new(
                        "error",
                        message.unwrap_or("Apple Foundation Models could not be checked."),
                    )
                }
            }
            Err(error) if error.code == "helper_missing" => FoundationModelsStatus {
                retryable: error.retryable,
                ..FoundationModelsStatus::new("helper_unavailable", "The native helper is not included in this build.")
            },
            Err(error) => FoundationModelsStatus {
                retryable: error.retryable,
                ..FoundationModelsStatus::new("error", "Apple Foundation Models could not be checked.")
            },
        }
    }

    /// `status({ force })`: `None` away from macOS. Callers at the same time share one check, and
    /// an answer is kept for 30 seconds (5 while it may soon change).
    pub fn status(&self, force: bool) -> Option<FoundationModelsStatus> {
        match platform_foundation_models_status(&self.host) {
            PlatformGate::Absent => return None,
            PlatformGate::Blocked(status) => return Some(status),
            PlatformGate::Open => {}
        }
        let mut cache = lock(&self.cache);
        if !force
            && let Some((status, expires_at)) = &cache.cached
            && (self.now_ms)() < *expires_at
        {
            return Some(status.clone());
        }
        if cache.asking {
            let seen = cache.answered;
            while cache.answered == seen {
                cache = self.answered.wait(cache).unwrap_or_else(PoisonError::into_inner);
            }
            return cache.latest.clone();
        }
        cache.asking = true;
        drop(cache);
        let status = self.load_status();
        let ttl = if status.retryable { PREPARING_STATUS_TTL_MS } else { STABLE_STATUS_TTL_MS };
        let mut cache = lock(&self.cache);
        cache.cached = Some((status.clone(), (self.now_ms)() + ttl));
        cache.latest = Some(status.clone());
        cache.asking = false;
        cache.answered += 1;
        self.answered.notify_all();
        Some(status)
    }

    fn remember(&self, status: FoundationModelsStatus) {
        lock(&self.cache).cached = Some((status, (self.now_ms)() + PREPARING_STATUS_TTL_MS));
    }

    /// `generateTitle(prompt, signal)`.
    ///
    /// # Errors
    /// Why this Mac, the helper or the model could not write one.
    pub fn title(&self, prompt: &str, abort: Option<&AbortHandle>) -> Result<String, FoundationModelsError> {
        match platform_foundation_models_status(&self.host) {
            PlatformGate::Absent => {
                return Err(FoundationModelsError::new(
                    "unsupported_platform",
                    "Apple Foundation Models are available only on macOS.",
                ));
            }
            PlatformGate::Blocked(status) => {
                let FoundationModelsStatus { state: code, detail: message, retryable } = status;
                return Err(FoundationModelsError { code, message, retryable });
            }
            PlatformGate::Open => {}
        }
        let answer = (self.run_request)(HelperRequest::GenerateTitle(prompt), GENERATION_TIMEOUT, abort);
        let result = match answer {
            Ok(Ok(result)) => result,
            Ok(Err(error)) => {
                if error.code == "model_unavailable" || error.code == "assets_unavailable" {
                    self.remember(FoundationModelsStatus {
                        retryable: error.retryable,
                        ..FoundationModelsStatus::new("unavailable", &error.message)
                    });
                }
                return Err(error);
            }
            Err(error) => {
                if error.code != "cancelled" {
                    self.remember(FoundationModelsStatus {
                        retryable: error.retryable,
                        ..FoundationModelsStatus::new("error", "Apple Foundation Models could not generate a title.")
                    });
                }
                return Err(error);
            }
        };
        let title = result.title.as_deref().map(str::trim).filter(|title| !title.is_empty());
        title.map(str::to_owned).ok_or_else(|| {
            FoundationModelsError::new("invalid_response", "Apple Foundation Models returned an empty title.")
        })
    }

    /// `clearStatus()`: the next status asks the helper again.
    pub fn clear_status(&self) {
        lock(&self.cache).cached = None;
    }
}

impl FoundationModelsConnection for FoundationModels {
    fn status(&self) -> Option<Value> {
        Self::status(self, false).map(|status| status.to_value())
    }
    fn generate_title(&self, prompt: &str, abort: &AbortHandle) -> Result<String, String> {
        self.title(prompt, Some(abort)).map_err(|error| error.message)
    }
}
