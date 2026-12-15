//! Ported from main/services/aiden-remote-live-voice.test.ts (implementation:
//! `main/services/aiden-remote-live-voice.ts` and `aiden-remote-live-voice-protocol.ts`)

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, Weak};

use aiden_json::{Object, Value};

use crate::b64;
use crate::gemini_live::protocol::GeminiLiveProtocolEvent;
use crate::live_session_bus::BoxFuture;
use crate::signal::AbortController;

/// Wire constants.
pub const AIDEN_REMOTE_LIVE_VOICE_INPUT_SAMPLE_RATE: u32 = 16_000;
/// Output sample rate.
pub const AIDEN_REMOTE_LIVE_VOICE_OUTPUT_SAMPLE_RATE: u32 = 24_000;
/// 40 ms chunk in ms.
pub const AIDEN_REMOTE_LIVE_VOICE_CHUNK_MS: u32 = 40;
/// 40 ms chunk bytes.
pub const AIDEN_REMOTE_LIVE_VOICE_CHUNK_BYTES: usize = 1_280;
/// Max audio post bytes.
pub const AIDEN_REMOTE_LIVE_VOICE_MAX_AUDIO_POST_BYTES: usize = 12_800;
/// Max frame bytes.
pub const AIDEN_REMOTE_LIVE_VOICE_MAX_FRAME_BYTES: usize = 1_000_000;
/// Max call duration seconds.
pub const AIDEN_REMOTE_LIVE_VOICE_MAX_DURATION_SECONDS: i64 = 900;
/// Max caption characters.
pub const AIDEN_REMOTE_LIVE_VOICE_MAX_CAPTION_CHARACTERS: usize = 2_000;
/// Max relayed audio event bytes.
pub const AIDEN_REMOTE_LIVE_VOICE_MAX_AUDIO_EVENT_BYTES: usize = 96_000;
/// Pace tick interval.
pub const AIDEN_REMOTE_LIVE_VOICE_PACE_MS: u64 = 36;
const MAX_CHUNKS_PER_SECOND: usize = 29;
const MAX_BACKLOG_CHUNKS: usize = 6;
const CATCH_UP_BACKLOG_CHUNKS: usize = 2;
const MAX_QUEUED_EVENTS: usize = 512;
const ENDED_RETENTION_MS: i64 = 30_000;
const DEFAULT_MAX_SESSIONS: usize = 4;
const DEFAULT_IDLE_MS: i64 = 60_000;
const AVAILABILITY_RECHECK_MS: i64 = 5_000;
const MAX_MESSAGE: usize = 240;

/// Why Live is unavailable on a computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AidenRemoteLiveVoiceUnavailableReason {
    /// Turned off.
    Disabled,
    /// Missing credential.
    MissingGoogleCredential,
    /// OAuth unsupported.
    GoogleOauthUnsupported,
    /// API key invalid.
    GoogleApiKeyInvalid,
    /// Unavailable.
    Unavailable,
}

impl AidenRemoteLiveVoiceUnavailableReason {
    /// Wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::MissingGoogleCredential => "missing_google_credential",
            Self::GoogleOauthUnsupported => "google_oauth_unsupported",
            Self::GoogleApiKeyInvalid => "google_api_key_invalid",
            Self::Unavailable => "unavailable",
        }
    }

    /// Fixed message.
    pub fn message(self) -> &'static str {
        match self {
            Self::Disabled => "Aiden Live is turned off on your computer.",
            Self::MissingGoogleCredential => "Connect Google with an API key in Aiden Agent on your computer first.",
            Self::GoogleOauthUnsupported => {
                "Live needs a Google API key on your computer; a Google sign-in cannot start Live."
            }
            Self::GoogleApiKeyInvalid => "The Google API key on your computer is not valid for Live.",
            Self::Unavailable => "Live is unavailable on your computer right now.",
        }
    }
}

/// Why a call ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AidenRemoteLiveVoiceEndReason {
    /// User ended it.
    User,
    /// Replaced by another call.
    Replaced,
    /// Time limit.
    TimeLimit,
    /// Idle.
    Idle,
    /// Pairing revoked.
    Revoked,
    /// Host stopped.
    HostStopped,
    /// Failed.
    Failed,
}

impl AidenRemoteLiveVoiceEndReason {
    /// Wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Replaced => "replaced",
            Self::TimeLimit => "time_limit",
            Self::Idle => "idle",
            Self::Revoked => "revoked",
            Self::HostStopped => "host_stopped",
            Self::Failed => "failed",
        }
    }
}

/// One relayed event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AidenRemoteLiveVoiceEvent {
    /// Ready.
    Ready,
    /// Reply audio (base64).
    Audio {
        /// Base64 audio.
        data: String,
    },
    /// Caption line.
    Caption {
        /// Line number from 1.
        line: u64,
        /// `user` or `model`.
        role: &'static str,
        /// Text.
        text: String,
        /// Final.
        r#final: bool,
    },
    /// Interrupted.
    Interrupted,
    /// Turn complete.
    TurnComplete,
    /// Ended.
    Ended {
        /// Reason.
        reason: AidenRemoteLiveVoiceEndReason,
        /// Fixed message.
        message: Option<String>,
    },
}

impl AidenRemoteLiveVoiceEvent {
    /// Wire serialization.
    pub fn to_value(&self) -> Value {
        match self {
            Self::Ready => Value::from(serde_json::json!({ "type": "ready" })),
            Self::Audio { data } => Value::from(serde_json::json!({ "type": "audio", "data": data })),
            Self::Caption { line, role, text, r#final } => Value::from(serde_json::json!({
                "type": "caption", "line": line, "role": role, "text": text, "final": r#final
            })),
            Self::Interrupted => Value::from(serde_json::json!({ "type": "interrupted" })),
            Self::TurnComplete => Value::from(serde_json::json!({ "type": "turn_complete" })),
            Self::Ended { reason, message } => {
                let mut object = Object::new();
                object.insert("type", Value::from("ended"));
                object.insert("reason", Value::from(reason.as_str()));
                if let Some(message) = message {
                    object.insert("message", Value::from(message.as_str()));
                }
                Value::Object(object)
            }
        }
    }

    /// The event type.
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Audio { .. } => "audio",
            Self::Caption { .. } => "caption",
            Self::Interrupted => "interrupted",
            Self::TurnComplete => "turn_complete",
            Self::Ended { .. } => "ended",
        }
    }
}

/// Whether a value is a well-formed Live voice session id.
pub fn is_aiden_remote_live_voice_session_id(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("live_") else {
        return false;
    };
    (16..=64).contains(&rest.len()) && rest.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn record<'a>(value: &'a Value, label: &str) -> Result<&'a Object, String> {
    value.as_object().ok_or_else(|| format!("{label} must be an object."))
}

fn only_keys(body: &Object, keys: &[&str], label: &str) -> Result<(), String> {
    for key in body.keys() {
        if !keys.contains(&key.as_str()) {
            return Err(format!("{label} has an unknown field \"{key}\"."));
        }
    }
    Ok(())
}

fn bounded_text(value: Option<&Value>, max: usize, label: &str, allow_empty: bool) -> Result<String, String> {
    match value.and_then(Value::as_str) {
        Some(text) if (allow_empty || !text.is_empty()) && text.encode_utf16().count() <= max => Ok(text.to_owned()),
        _ => Err(format!("{label} must be text of at most {max} characters.")),
    }
}

fn positive_integer(value: Option<&Value>, label: &str) -> Result<u64, String> {
    match value.and_then(Value::as_f64) {
        Some(number) if number.is_finite() && number.fract() == 0.0 && number > 0.0 => Ok(number as u64),
        _ => Err(format!("{label} must be a positive integer.")),
    }
}

fn member(value: Option<&Value>, values: &[&str], label: &str) -> Result<String, String> {
    match value.and_then(Value::as_str) {
        Some(text) if values.contains(&text) => Ok(text.to_owned()),
        _ => Err(format!("{label} is not recognised.")),
    }
}

/// Parses a start request (must be an empty object).
pub fn parse_aiden_remote_live_voice_start_request(value: &Value) -> Result<(), String> {
    let body = record(value, "Live voice start")?;
    only_keys(body, &[], "Live voice start")
}

/// Parses a wire event exactly like the phone.
pub fn parse_aiden_remote_live_voice_event(value: &Value) -> Result<AidenRemoteLiveVoiceEvent, String> {
    let body = record(value, "Live voice event")?;
    match body.get("type").and_then(Value::as_str) {
        Some("ready") => {
            only_keys(body, &["type"], "Live voice event")?;
            Ok(AidenRemoteLiveVoiceEvent::Ready)
        }
        Some("interrupted") => {
            only_keys(body, &["type"], "Live voice event")?;
            Ok(AidenRemoteLiveVoiceEvent::Interrupted)
        }
        Some("turn_complete") => {
            only_keys(body, &["type"], "Live voice event")?;
            Ok(AidenRemoteLiveVoiceEvent::TurnComplete)
        }
        Some("audio") => {
            only_keys(body, &["type", "data"], "Live voice audio")?;
            let data = bounded_text(
                body.get("data"),
                AIDEN_REMOTE_LIVE_VOICE_MAX_AUDIO_EVENT_BYTES.div_ceil(3) * 4,
                "Live voice audio data",
                false,
            )?;
            let padding = data.bytes().rev().take_while(|&b| b == b'=').count();
            let valid_b64 = !data.is_empty()
                && data.len().is_multiple_of(4)
                && padding <= 2
                && data.as_bytes()[..data.len() - padding]
                    .iter()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'));
            if !valid_b64 {
                return Err("Live voice audio data must be base64.".to_owned());
            }
            Ok(AidenRemoteLiveVoiceEvent::Audio { data })
        }
        Some("caption") => {
            only_keys(body, &["type", "line", "role", "text", "final"], "Live voice caption")?;
            if !matches!(body.get("final"), Some(Value::Bool(_))) {
                return Err("Live voice caption final must be a boolean.".to_owned());
            }
            let line = positive_integer(body.get("line"), "Live voice caption line")?;
            let role = member(body.get("role"), &["user", "model"], "Live voice caption role")?;
            let role = if role == "user" { "user" } else { "model" };
            let text = bounded_text(
                body.get("text"),
                AIDEN_REMOTE_LIVE_VOICE_MAX_CAPTION_CHARACTERS,
                "Live voice caption text",
                false,
            )?;
            Ok(AidenRemoteLiveVoiceEvent::Caption {
                line,
                role,
                text,
                r#final: body.get("final").and_then(Value::as_bool).unwrap_or(false),
            })
        }
        Some("ended") => {
            only_keys(body, &["type", "reason", "message"], "Live voice ended")?;
            let reason = member(
                body.get("reason"),
                &["user", "replaced", "time_limit", "idle", "revoked", "host_stopped", "failed"],
                "Live voice ended reason",
            )?;
            let reason = match reason.as_str() {
                "user" => AidenRemoteLiveVoiceEndReason::User,
                "replaced" => AidenRemoteLiveVoiceEndReason::Replaced,
                "time_limit" => AidenRemoteLiveVoiceEndReason::TimeLimit,
                "idle" => AidenRemoteLiveVoiceEndReason::Idle,
                "revoked" => AidenRemoteLiveVoiceEndReason::Revoked,
                "host_stopped" => AidenRemoteLiveVoiceEndReason::HostStopped,
                _ => AidenRemoteLiveVoiceEndReason::Failed,
            };
            let message = match body.get("message") {
                None => None,
                Some(_) => Some(bounded_text(body.get("message"), MAX_MESSAGE, "Live voice ended message", false)?),
            };
            Ok(AidenRemoteLiveVoiceEvent::Ended { reason, message })
        }
        _ => Err("Live voice event type is not recognised.".to_owned()),
    }
}

/// A remote live voice service error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AidenRemoteLiveVoiceError {
    /// Error code.
    pub code: &'static str,
    /// Message.
    pub message: String,
    /// HTTP status.
    pub status: u16,
    /// Retry-After seconds.
    pub retry_after_seconds: Option<u64>,
}

impl std::fmt::Display for AidenRemoteLiveVoiceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for AidenRemoteLiveVoiceError {}

fn error(
    code: &'static str,
    message: &str,
    status: u16,
    retry_after_seconds: Option<u64>,
) -> AidenRemoteLiveVoiceError {
    AidenRemoteLiveVoiceError { code, message: message.to_owned(), status, retry_after_seconds }
}

fn session_gone() -> AidenRemoteLiveVoiceError {
    error("stream_gone", "This Live call has ended.", 410, None)
}

/// Who asked.
pub trait AidenRemoteLiveVoiceAuthority: Send + Sync {
    /// Device id.
    fn device_id(&self) -> String;
    /// Whether the pairing is still current.
    fn current(&self) -> bool;
}

/// The host protocol port.
pub trait AidenRemoteLiveVoiceProtocolPort: Send + Sync {
    /// Starts the provider session.
    fn start(&self) -> BoxFuture<Result<(), String>>;
    /// Sends microphone audio.
    fn send_audio(&self, pcm: &[u8]) -> Result<(), String>;
    /// Sends a camera still.
    fn send_jpeg(&self, jpeg: &[u8]);
    /// Stops the session.
    fn stop(&self, reason: &str);
}

/// The computer's credential read.
#[derive(Clone, PartialEq, Eq)]
pub enum AidenRemoteLiveVoiceCredential {
    /// API key.
    ApiKey(String),
    /// Unavailable reason.
    Reason(AidenRemoteLiveVoiceUnavailableReason),
}

impl std::fmt::Debug for AidenRemoteLiveVoiceCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ApiKey(_) => f.write_str("ApiKey([redacted])"),
            Self::Reason(reason) => f.debug_tuple("Reason").field(reason).finish(),
        }
    }
}

/// Scheduler seam.
pub trait AidenRemoteLiveVoiceScheduler: Send + Sync {
    /// Schedules a repeating callback; returns a cancel function.
    fn every(&self, interval_ms: u64, callback: Arc<dyn Fn() + Send + Sync>) -> Arc<dyn Fn() + Send + Sync>;
}

struct DefaultScheduler;

impl AidenRemoteLiveVoiceScheduler for DefaultScheduler {
    fn every(&self, interval_ms: u64, callback: Arc<dyn Fn() + Send + Sync>) -> Arc<dyn Fn() + Send + Sync> {
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        tokio::spawn(async move {
            let period = std::time::Duration::from_millis(interval_ms);
            let mut interval = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
            // A stalled computer must not answer with a burst of late ticks.
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                interval.tick().await;
                if flag.load(std::sync::atomic::Ordering::SeqCst) {
                    break;
                }
                callback();
            }
        });
        Arc::new(move || stop.store(true, std::sync::atomic::Ordering::SeqCst))
    }
}

/// Input to create the host protocol.
pub struct AidenRemoteLiveVoiceProtocolInput {
    /// API key.
    pub api_key: String,
    /// Session signal.
    pub signal: crate::signal::AbortSignal,
    /// Event sink.
    pub on_event: Arc<dyn Fn(GeminiLiveProtocolEvent) + Send + Sync>,
}

/// Protocol factory callback for remote Live voice.
pub type CreateRemoteLiveVoiceProtocolFn = Arc<
    dyn Fn(AidenRemoteLiveVoiceProtocolInput) -> BoxFuture<Result<Arc<dyn AidenRemoteLiveVoiceProtocolPort>, String>>
        + Send
        + Sync,
>;

/// Service options.
pub struct AidenRemoteLiveVoiceOptions {
    /// Whether Live is enabled.
    pub enabled: Arc<dyn Fn() -> BoxFuture<bool> + Send + Sync>,
    /// Credential read.
    pub credential: Arc<dyn Fn() -> BoxFuture<AidenRemoteLiveVoiceCredential> + Send + Sync>,
    /// Camera allowed.
    pub camera: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    /// Opens the protocol.
    pub create_protocol: CreateRemoteLiveVoiceProtocolFn,
    /// Fixed start error sentence.
    pub describe_start_error: Option<Arc<dyn Fn(String) -> String + Send + Sync>>,
    /// Clock.
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    /// Scheduler.
    pub scheduler: Option<Arc<dyn AidenRemoteLiveVoiceScheduler>>,
    /// Session id generator.
    pub create_session_id: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    /// Max sessions.
    pub max_sessions: Option<usize>,
    /// Idle limit.
    pub idle_ms: Option<i64>,
    /// Max call duration.
    pub max_duration_ms: Option<i64>,
}

impl AidenRemoteLiveVoiceOptions {
    /// Builds default options with the required closures.
    pub fn new(
        enabled: impl Fn() -> BoxFuture<bool> + Send + Sync + 'static,
        credential: impl Fn() -> BoxFuture<AidenRemoteLiveVoiceCredential> + Send + Sync + 'static,
        create_protocol: impl Fn(
            AidenRemoteLiveVoiceProtocolInput,
        ) -> BoxFuture<Result<Arc<dyn AidenRemoteLiveVoiceProtocolPort>, String>>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            enabled: Arc::new(enabled),
            credential: Arc::new(credential),
            camera: None,
            create_protocol: Arc::new(create_protocol),
            describe_start_error: None,
            now: None,
            scheduler: None,
            create_session_id: None,
            max_sessions: None,
            idle_ms: None,
            max_duration_ms: None,
        }
    }
}

/// Status response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AidenRemoteLiveVoiceStatus {
    /// Available.
    Available {
        /// Camera allowed.
        camera: bool,
        /// Max call duration seconds.
        max_duration_seconds: i64,
    },
    /// Unavailable.
    Unavailable {
        /// Reason.
        reason: AidenRemoteLiveVoiceUnavailableReason,
        /// Fixed message.
        message: String,
    },
}

/// Start response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AidenRemoteLiveVoiceStartResponse {
    /// Session id.
    pub session_id: String,
    /// Input format.
    pub input_sample_rate: u32,
    /// Input chunk ms.
    pub input_chunk_ms: u32,
    /// Input max bytes per post.
    pub input_max_bytes_per_post: usize,
    /// Output sample rate.
    pub output_sample_rate: u32,
    /// Camera.
    pub camera: bool,
    /// Max duration seconds.
    pub max_duration_seconds: i64,
}

impl AidenRemoteLiveVoiceStartResponse {
    /// Serializes to the wire JSON.
    pub fn to_value(&self) -> Value {
        Value::from(serde_json::json!({
            "sessionId": self.session_id,
            "input": { "encoding": "pcm_s16le", "sampleRate": self.input_sample_rate, "channels": 1, "chunkMs": self.input_chunk_ms, "maxBytesPerPost": self.input_max_bytes_per_post },
            "output": { "encoding": "pcm_s16le", "sampleRate": self.output_sample_rate, "channels": 1 },
            "camera": self.camera,
            "maxDurationSeconds": self.max_duration_seconds
        }))
    }
}

/// Event pull result.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AidenRemoteLiveVoicePull {
    /// Events since last pull.
    pub events: Vec<AidenRemoteLiveVoiceEvent>,
    /// End of stream.
    pub end: bool,
}

/// A subscription to one call's events.
pub struct AidenRemoteLiveVoiceSubscription {
    session: Arc<Mutex<Session>>,
    service: Weak<ServiceInner>,
    session_id: String,
    wake: Arc<dyn Fn() + Send + Sync>,
    closed: bool,
}

impl Drop for AidenRemoteLiveVoiceSubscription {
    /// A phone that disconnects drops its reader without closing it.
    fn drop(&mut self) {
        self.close();
    }
}

impl AidenRemoteLiveVoiceSubscription {
    /// Pulls queued events.
    pub fn pull(&mut self) -> AidenRemoteLiveVoicePull {
        if self.closed {
            return AidenRemoteLiveVoicePull { events: Vec::new(), end: true };
        }
        let mut session = self.session.lock().unwrap_or_else(|e| e.into_inner());
        let still_reader = session.wake.as_ref().is_some_and(|wake| Arc::ptr_eq(wake, &self.wake));
        if !still_reader {
            return AidenRemoteLiveVoicePull { events: Vec::new(), end: true };
        }
        let take = session.events.len().min(64);
        let events: Vec<AidenRemoteLiveVoiceEvent> = session.events.drain(..take).collect();
        let end = session.ended && session.events.is_empty();
        if end {
            session.delivered = true;
            let session_id = self.session_id.clone();
            drop(session);
            if let Some(service) = self.service.upgrade() {
                service.shared.lock().unwrap_or_else(|e| e.into_inner()).sessions.remove(&session_id);
            }
        }
        AidenRemoteLiveVoicePull { events, end }
    }

    /// Stops reading; the session may get a new reader.
    pub fn close(&mut self) {
        self.closed = true;
        let mut session = self.session.lock().unwrap_or_else(|e| e.into_inner());
        if session.wake.as_ref().is_some_and(|wake| Arc::ptr_eq(wake, &self.wake)) {
            session.wake = None;
        }
    }
}

struct CaptionLine {
    line: u64,
    role: &'static str,
    text: String,
    settled: bool,
}

struct Session {
    id: String,
    authority: Arc<dyn AidenRemoteLiveVoiceAuthority>,
    abort: AbortController,
    started_at: i64,
    protocol: Option<Arc<dyn AidenRemoteLiveVoiceProtocolPort>>,
    open: bool,
    ended: bool,
    ended_at: i64,
    last_audio_at: i64,
    backlog: VecDeque<Vec<u8>>,
    sent_at: Vec<i64>,
    events: VecDeque<AidenRemoteLiveVoiceEvent>,
    delivered: bool,
    caption: Option<CaptionLine>,
    lines: u64,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

#[derive(Default)]
struct SharedState {
    sessions: HashMap<String, Arc<Mutex<Session>>>,
    by_device: HashMap<String, String>,
    cancel_timer: Option<Arc<dyn Fn() + Send + Sync>>,
}

struct ServiceInner {
    options: AidenRemoteLiveVoiceOptions,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    max_sessions: usize,
    idle_ms: i64,
    max_duration_ms: i64,
    shared: Mutex<SharedState>,
    closed: Mutex<bool>,
    rechecked_at: Mutex<i64>,
    recheck_lock: tokio::sync::Mutex<()>,
    /// Held while a call is admitted or the service closes, so the one-call-per-phone and
    /// per-computer limits hold for starts that arrive together.
    admission: Mutex<()>,
}

/// Relays a Live voice call between a paired phone and the computer's Live session.
#[derive(Clone)]
pub struct AidenRemoteLiveVoiceService {
    inner: Arc<ServiceInner>,
}

impl AidenRemoteLiveVoiceService {
    /// Creates the service.
    pub fn new(options: AidenRemoteLiveVoiceOptions) -> Self {
        let now: Arc<dyn Fn() -> i64 + Send + Sync> = match &options.now {
            Some(now) => Arc::clone(now),
            None => {
                use aiden_core::Clock as _;
                let clock = aiden_core::SystemClock::new();
                Arc::new(move || clock.now_ms())
            }
        };
        let max_sessions = options.max_sessions.unwrap_or(DEFAULT_MAX_SESSIONS);
        let idle_ms = options.idle_ms.unwrap_or(DEFAULT_IDLE_MS);
        let max_duration_ms = options.max_duration_ms.unwrap_or(AIDEN_REMOTE_LIVE_VOICE_MAX_DURATION_SECONDS * 1_000);
        Self {
            inner: Arc::new(ServiceInner {
                options,
                now,
                max_sessions,
                idle_ms,
                max_duration_ms,
                shared: Mutex::new(SharedState::default()),
                closed: Mutex::new(false),
                rechecked_at: Mutex::new(0),
                recheck_lock: tokio::sync::Mutex::new(()),
                admission: Mutex::new(()),
            }),
        }
    }

    fn now_ms(&self) -> i64 {
        (self.inner.now)()
    }

    fn camera_allowed(&self) -> bool {
        self.inner.options.camera.as_ref().is_some_and(|camera| camera())
    }

    async fn availability(&self) -> Result<String, AidenRemoteLiveVoiceUnavailableReason> {
        if !(self.inner.options.enabled)().await {
            return Err(AidenRemoteLiveVoiceUnavailableReason::Disabled);
        }
        match (self.inner.options.credential)().await {
            AidenRemoteLiveVoiceCredential::ApiKey(key) => Ok(key),
            AidenRemoteLiveVoiceCredential::Reason(reason) => Err(reason),
        }
    }

    /// Current availability.
    pub async fn status(&self) -> AidenRemoteLiveVoiceStatus {
        match self.availability().await {
            Ok(_) => AidenRemoteLiveVoiceStatus::Available {
                camera: self.camera_allowed(),
                max_duration_seconds: self.inner.max_duration_ms / 1_000,
            },
            Err(reason) => AidenRemoteLiveVoiceStatus::Unavailable { reason, message: reason.message().to_owned() },
        }
    }

    /// Admits a call and connects in the background.
    pub async fn start(
        &self,
        authority: Arc<dyn AidenRemoteLiveVoiceAuthority>,
        body: &Value,
    ) -> Result<AidenRemoteLiveVoiceStartResponse, AidenRemoteLiveVoiceError> {
        if parse_aiden_remote_live_voice_start_request(body).is_err() {
            return Err(error("invalid_request", "A Live call starts with an empty request.", 400, None));
        }
        if *self.inner.closed.lock().unwrap_or_else(|e| e.into_inner()) {
            return Err(error("server_interrupted", "Aiden is stopping on your computer.", 503, None));
        }
        if !authority.current() {
            return Err(error("credential_revoked", "This device is no longer paired.", 403, None));
        }
        let api_key = match self.availability().await {
            Ok(key) => key,
            Err(reason) => return Err(error("capability_denied", reason.message(), 403, None)),
        };
        let admission = self.inner.admission.lock().unwrap_or_else(|e| e.into_inner());
        if *self.inner.closed.lock().unwrap_or_else(|e| e.into_inner()) || !authority.current() {
            return Err(error("credential_revoked", "This device is no longer paired.", 403, None));
        }
        let previous = {
            let shared = self.inner.shared.lock().unwrap_or_else(|e| e.into_inner());
            shared.by_device.get(&authority.device_id()).and_then(|id| shared.sessions.get(id).cloned())
        };
        if let Some(previous) = previous {
            self.end_session(&previous, AidenRemoteLiveVoiceEndReason::Replaced, None);
        }
        let device_count = self.inner.shared.lock().unwrap_or_else(|e| e.into_inner()).by_device.len();
        if device_count >= self.inner.max_sessions {
            return Err(error(
                "rate_limited",
                "Your computer is already holding as many Live calls as it can.",
                429,
                Some(30),
            ));
        }
        let now = self.now_ms();
        let session_id = match &self.inner.options.create_session_id {
            Some(create) => create(),
            None => random_session_id(),
        };
        let session = Arc::new(Mutex::new(Session {
            id: session_id.clone(),
            authority: Arc::clone(&authority),
            abort: AbortController::new(),
            started_at: now,
            protocol: None,
            open: false,
            ended: false,
            ended_at: 0,
            last_audio_at: now,
            backlog: VecDeque::new(),
            sent_at: Vec::new(),
            events: VecDeque::new(),
            delivered: false,
            caption: None,
            lines: 0,
            wake: None,
        }));
        {
            let mut shared = self.inner.shared.lock().unwrap_or_else(|e| e.into_inner());
            shared.sessions.insert(session_id.clone(), Arc::clone(&session));
            shared.by_device.insert(authority.device_id(), session_id.clone());
        }
        *self.inner.rechecked_at.lock().unwrap_or_else(|e| e.into_inner()) = now;
        self.ensure_timer();
        drop(admission);
        let this = self.clone();
        let session_connect = Arc::clone(&session);
        tokio::spawn(async move {
            this.connect(session_connect, api_key).await;
        });
        let camera = self.camera_allowed();
        Ok(AidenRemoteLiveVoiceStartResponse {
            session_id,
            input_sample_rate: AIDEN_REMOTE_LIVE_VOICE_INPUT_SAMPLE_RATE,
            input_chunk_ms: AIDEN_REMOTE_LIVE_VOICE_CHUNK_MS,
            input_max_bytes_per_post: AIDEN_REMOTE_LIVE_VOICE_MAX_AUDIO_POST_BYTES,
            output_sample_rate: AIDEN_REMOTE_LIVE_VOICE_OUTPUT_SAMPLE_RATE,
            camera,
            max_duration_seconds: self.inner.max_duration_ms / 1_000,
        })
    }

    fn active_session(
        &self,
        authority: &Arc<dyn AidenRemoteLiveVoiceAuthority>,
        session_id: &str,
    ) -> Result<Arc<Mutex<Session>>, AidenRemoteLiveVoiceError> {
        if !authority.current() {
            return Err(error("credential_revoked", "This device is no longer paired.", 403, None));
        }
        let shared = self.inner.shared.lock().unwrap_or_else(|e| e.into_inner());
        let Some(session) = shared.sessions.get(session_id).cloned() else {
            return Err(session_gone());
        };
        let state = session.lock().unwrap_or_else(|e| e.into_inner());
        if state.authority.device_id() != authority.device_id() || state.ended {
            return Err(session_gone());
        }
        Ok(Arc::clone(&session))
    }

    /// Queues one post of microphone audio.
    pub fn send_audio(
        &self,
        authority: &Arc<dyn AidenRemoteLiveVoiceAuthority>,
        session_id: &str,
        pcm: &[u8],
    ) -> Result<(), AidenRemoteLiveVoiceError> {
        let session = self.active_session(authority, session_id)?;
        if pcm.is_empty()
            || pcm.len() > AIDEN_REMOTE_LIVE_VOICE_MAX_AUDIO_POST_BYTES
            || !pcm.len().is_multiple_of(AIDEN_REMOTE_LIVE_VOICE_CHUNK_BYTES)
        {
            return Err(error(
                "invalid_request",
                "Live audio is posted in whole 40 ms chunks of 16 kHz mono PCM.",
                400,
                None,
            ));
        }
        let now = self.now_ms();
        let mut state = session.lock().unwrap_or_else(|e| e.into_inner());
        state.last_audio_at = now;
        for chunk in pcm.chunks(AIDEN_REMOTE_LIVE_VOICE_CHUNK_BYTES) {
            state.backlog.push_back(chunk.to_vec());
        }
        while state.backlog.len() > MAX_BACKLOG_CHUNKS {
            state.backlog.pop_front();
        }
        Ok(())
    }

    /// Hands one camera still to the session.
    pub fn send_frame(
        &self,
        authority: &Arc<dyn AidenRemoteLiveVoiceAuthority>,
        session_id: &str,
        jpeg: &[u8],
    ) -> Result<(), AidenRemoteLiveVoiceError> {
        let session = self.active_session(authority, session_id)?;
        if !self.camera_allowed() {
            return Err(error(
                "capability_denied",
                "The camera is not available for Live on your computer.",
                403,
                None,
            ));
        }
        let valid = jpeg.len() >= 4
            && jpeg.len() <= AIDEN_REMOTE_LIVE_VOICE_MAX_FRAME_BYTES
            && jpeg[0] == 0xff
            && jpeg[1] == 0xd8
            && jpeg[jpeg.len() - 2] == 0xff
            && jpeg[jpeg.len() - 1] == 0xd9;
        if !valid {
            return Err(error("invalid_request", "A Live camera still is one JPEG image.", 400, None));
        }
        // Sent without the lock: a transport that fails at once ends this session from inside.
        let protocol = {
            let state = session.lock().unwrap_or_else(|e| e.into_inner());
            state.protocol.clone().filter(|_| state.open)
        };
        if let Some(protocol) = protocol {
            protocol.send_jpeg(jpeg);
        }
        Ok(())
    }

    /// Ends the call.
    pub fn stop(
        &self,
        authority: &Arc<dyn AidenRemoteLiveVoiceAuthority>,
        session_id: &str,
    ) -> Result<(), AidenRemoteLiveVoiceError> {
        if !authority.current() {
            return Err(error("credential_revoked", "This device is no longer paired.", 403, None));
        }
        let session = {
            let shared = self.inner.shared.lock().unwrap_or_else(|e| e.into_inner());
            shared.sessions.get(session_id).cloned().filter(|session| {
                session.lock().unwrap_or_else(|e| e.into_inner()).authority.device_id() == authority.device_id()
            })
        };
        if let Some(session) = session {
            self.end_session(&session, AidenRemoteLiveVoiceEndReason::User, None);
        }
        Ok(())
    }

    /// The single reader of a call's events. A new reader takes over from the last one.
    pub fn subscribe(
        &self,
        authority: &Arc<dyn AidenRemoteLiveVoiceAuthority>,
        session_id: &str,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<AidenRemoteLiveVoiceSubscription, AidenRemoteLiveVoiceError> {
        if !authority.current() {
            return Err(error("credential_revoked", "This device is no longer paired.", 403, None));
        }
        let session = if is_aiden_remote_live_voice_session_id(session_id) {
            self.inner.shared.lock().unwrap_or_else(|e| e.into_inner()).sessions.get(session_id).cloned()
        } else {
            None
        };
        let Some(session) = session else { return Err(session_gone()) };
        {
            let mut state = session.lock().unwrap_or_else(|e| e.into_inner());
            if state.authority.device_id() != authority.device_id() || state.delivered {
                return Err(session_gone());
            }
            let previous = state.wake.replace(Arc::clone(&wake));
            if let Some(previous) = previous {
                drop(state);
                previous();
            }
        }
        Ok(AidenRemoteLiveVoiceSubscription {
            session,
            service: Arc::downgrade(&self.inner),
            session_id: session_id.to_owned(),
            wake,
            closed: false,
        })
    }

    /// Ends a device's call.
    pub fn revoke_device(&self, device_id: &str) {
        let session = {
            let shared = self.inner.shared.lock().unwrap_or_else(|e| e.into_inner());
            shared.by_device.get(device_id).and_then(|id| shared.sessions.get(id).cloned())
        };
        if let Some(session) = session {
            self.end_session(&session, AidenRemoteLiveVoiceEndReason::Revoked, None);
        }
    }

    /// Ends every call because the Remote server is stopping.
    pub fn end_all(&self) {
        let sessions: Vec<Arc<Mutex<Session>>> =
            self.inner.shared.lock().unwrap_or_else(|e| e.into_inner()).sessions.values().cloned().collect();
        for session in sessions {
            self.end_session(&session, AidenRemoteLiveVoiceEndReason::HostStopped, None);
        }
    }

    /// Re-reads the Live switch and credential, ending calls when unavailable.
    pub async fn recheck_availability(&self) {
        let _guard = self.inner.recheck_lock.lock().await;
        let running: Vec<Arc<Mutex<Session>>> = {
            let shared = self.inner.shared.lock().unwrap_or_else(|e| e.into_inner());
            shared
                .sessions
                .values()
                .filter(|session| !session.lock().unwrap_or_else(|e| e.into_inner()).ended)
                .cloned()
                .collect()
        };
        if running.is_empty() {
            return;
        }
        *self.inner.rechecked_at.lock().unwrap_or_else(|e| e.into_inner()) = self.now_ms();
        if let Err(reason) = self.availability().await {
            for session in running {
                self.end_session(
                    &session,
                    AidenRemoteLiveVoiceEndReason::HostStopped,
                    Some(reason.message().to_owned()),
                );
            }
        }
    }

    /// Closes the service.
    pub fn close(&self) {
        {
            let _admission = self.inner.admission.lock().unwrap_or_else(|e| e.into_inner());
            let mut closed = self.inner.closed.lock().unwrap_or_else(|e| e.into_inner());
            if *closed {
                return;
            }
            *closed = true;
        }
        let sessions: Vec<Arc<Mutex<Session>>> =
            self.inner.shared.lock().unwrap_or_else(|e| e.into_inner()).sessions.values().cloned().collect();
        for session in sessions {
            self.end_session(&session, AidenRemoteLiveVoiceEndReason::HostStopped, None);
        }
        let timer = self.inner.shared.lock().unwrap_or_else(|e| e.into_inner()).cancel_timer.take();
        if let Some(cancel) = timer {
            cancel();
        }
    }

    /// Calls currently held.
    pub fn active_count(&self) -> usize {
        self.inner.shared.lock().unwrap_or_else(|e| e.into_inner()).by_device.len()
    }

    async fn connect(&self, session: Arc<Mutex<Session>>, api_key: String) {
        let signal = session.lock().unwrap_or_else(|e| e.into_inner()).abort.signal();
        let weak_inner = Arc::downgrade(&self.inner);
        let session_for_events = Arc::downgrade(&session);
        let on_event: Arc<dyn Fn(GeminiLiveProtocolEvent) + Send + Sync> = Arc::new(move |event| {
            let (Some(inner), Some(session)) = (weak_inner.upgrade(), session_for_events.upgrade()) else { return };
            let service = AidenRemoteLiveVoiceService { inner };
            service.on_protocol_event(&session, event);
        });
        let result =
            (self.inner.options.create_protocol)(AidenRemoteLiveVoiceProtocolInput { api_key, signal, on_event }).await;
        let protocol = match result {
            Ok(protocol) => protocol,
            Err(error) => {
                if session.lock().unwrap_or_else(|e| e.into_inner()).ended {
                    return;
                }
                let message = self
                    .inner
                    .options
                    .describe_start_error
                    .as_ref()
                    .map(|describe| describe(error))
                    .unwrap_or_else(|| "The Live call could not start.".to_owned());
                self.end_session(&session, AidenRemoteLiveVoiceEndReason::Failed, Some(message));
                return;
            }
        };
        // One step: an end that arrives between the two would never stop this protocol.
        let ended = {
            let mut state = session.lock().unwrap_or_else(|e| e.into_inner());
            if !state.ended {
                state.protocol = Some(Arc::clone(&protocol));
            }
            state.ended
        };
        if ended {
            protocol.stop("cancelled");
            return;
        }
        if let Err(error) = protocol.start().await {
            if session.lock().unwrap_or_else(|e| e.into_inner()).ended {
                return;
            }
            let message = self
                .inner
                .options
                .describe_start_error
                .as_ref()
                .map(|describe| describe(error))
                .unwrap_or_else(|| "The Live call could not start.".to_owned());
            self.end_session(&session, AidenRemoteLiveVoiceEndReason::Failed, Some(message));
            return;
        }
        let ended = {
            let mut state = session.lock().unwrap_or_else(|e| e.into_inner());
            state.open = !state.ended;
            state.ended
        };
        if ended {
            protocol.stop("cancelled");
        }
    }

    fn on_protocol_event(&self, session: &Arc<Mutex<Session>>, event: GeminiLiveProtocolEvent) {
        if session.lock().unwrap_or_else(|e| e.into_inner()).ended {
            return;
        }
        match event {
            GeminiLiveProtocolEvent::Ready => self.push(session, AidenRemoteLiveVoiceEvent::Ready),
            GeminiLiveProtocolEvent::Audio { pcm, .. } => {
                for chunk in pcm.chunks(AIDEN_REMOTE_LIVE_VOICE_MAX_AUDIO_EVENT_BYTES) {
                    self.push(session, AidenRemoteLiveVoiceEvent::Audio { data: b64::encode(chunk) });
                }
            }
            GeminiLiveProtocolEvent::PlaybackFlush => {
                self.seal_caption(session, Some("model"));
                {
                    let mut state = session.lock().unwrap_or_else(|e| e.into_inner());
                    state.events.retain(|event| !matches!(event, AidenRemoteLiveVoiceEvent::Audio { .. }));
                }
                self.push(session, AidenRemoteLiveVoiceEvent::Interrupted);
            }
            GeminiLiveProtocolEvent::Caption { direction, r#final, text, .. } => {
                self.caption(session, if direction == "input" { "user" } else { "model" }, &text, r#final);
            }
            GeminiLiveProtocolEvent::Turn("turn_complete") => {
                self.seal_caption(session, None);
                self.push(session, AidenRemoteLiveVoiceEvent::TurnComplete);
            }
            GeminiLiveProtocolEvent::Error { .. } => {
                self.end_session(
                    session,
                    AidenRemoteLiveVoiceEndReason::Failed,
                    Some("The Live call stopped on your computer.".to_owned()),
                );
            }
            GeminiLiveProtocolEvent::ReconnectRequired { .. } => {
                self.end_session(
                    session,
                    AidenRemoteLiveVoiceEndReason::Failed,
                    Some("The Live connection closed.".to_owned()),
                );
            }
            GeminiLiveProtocolEvent::State(crate::gemini_live::protocol::GeminiLiveProtocolState::Failed)
            | GeminiLiveProtocolEvent::State(crate::gemini_live::protocol::GeminiLiveProtocolState::Disconnected)
            | GeminiLiveProtocolEvent::State(crate::gemini_live::protocol::GeminiLiveProtocolState::Closed) => {
                self.end_session(
                    session,
                    AidenRemoteLiveVoiceEndReason::Failed,
                    Some("The Live connection closed.".to_owned()),
                );
            }
            _ => {}
        }
    }

    fn caption(&self, session: &Arc<Mutex<Session>>, role: &'static str, text: &str, r#final: bool) {
        let line = {
            let mut state = session.lock().unwrap_or_else(|e| e.into_inner());
            let same_role = state.caption.as_ref().is_some_and(|caption| caption.role == role);
            if same_role {
                let current = state.caption.as_mut().unwrap_or_else(|| unreachable!());
                let combined =
                    if current.settled { join_fragments(&current.text, text) } else { text.trim().to_owned() };
                current.text = bound_caption(&combined);
                current.settled = r#final;
                Some((current.line, current.role, current.text.clone()))
            } else {
                drop(state);
                self.seal_caption(session, None);
                let mut state = session.lock().unwrap_or_else(|e| e.into_inner());
                state.lines += 1;
                let line = state.lines;
                let caption = CaptionLine { line, role, text: bound_caption(text.trim()), settled: r#final };
                let out = (caption.line, caption.role, caption.text.clone());
                state.caption = Some(caption);
                Some(out)
            }
        };
        if let Some((line, role, text)) = line
            && !text.is_empty()
        {
            self.push(session, AidenRemoteLiveVoiceEvent::Caption { line, role, text, r#final: false });
        }
    }

    fn seal_caption(&self, session: &Arc<Mutex<Session>>, role: Option<&str>) {
        let sealed = {
            let mut state = session.lock().unwrap_or_else(|e| e.into_inner());
            let matches = state.caption.as_ref().is_some_and(|caption| role.is_none_or(|role| caption.role == role));
            if !matches {
                None
            } else {
                state.caption.take().map(|caption| (caption.line, caption.role, caption.text, caption.settled))
            }
        };
        let _ = sealed;
        if let Some((line, role, text, _)) = sealed
            && !text.is_empty()
        {
            self.push(session, AidenRemoteLiveVoiceEvent::Caption { line, role, text, r#final: true });
        }
    }

    fn push(&self, session: &Arc<Mutex<Session>>, event: AidenRemoteLiveVoiceEvent) {
        let wake = {
            let mut state = session.lock().unwrap_or_else(|e| e.into_inner());
            state.events.push_back(event);
            if state.events.len() > MAX_QUEUED_EVENTS {
                let index =
                    state.events.iter().position(|queued| matches!(queued, AidenRemoteLiveVoiceEvent::Audio { .. }));
                let remove_index = index.unwrap_or(0);
                state.events.remove(remove_index);
            }
            state.wake.clone()
        };
        if let Some(wake) = wake {
            wake();
        }
    }

    fn end_session(
        &self,
        session: &Arc<Mutex<Session>>,
        reason: AidenRemoteLiveVoiceEndReason,
        message: Option<String>,
    ) {
        let (abort, protocol, device_id, session_id) = {
            let mut state = session.lock().unwrap_or_else(|e| e.into_inner());
            if state.ended {
                return;
            }
            state.ended = true;
            state.open = false;
            state.ended_at = self.now_ms();
            state.backlog.clear();
            (state.abort.clone(), state.protocol.take(), state.authority.device_id(), state.id.clone())
        };
        // Outside the lock: aborting and stopping both report state changes back to this session.
        abort.abort();
        if let Some(protocol) = protocol {
            protocol.stop(if reason == AidenRemoteLiveVoiceEndReason::User { "user" } else { "cancelled" });
        }
        {
            let mut shared = self.inner.shared.lock().unwrap_or_else(|e| e.into_inner());
            if shared.by_device.get(&device_id) == Some(&session_id) {
                shared.by_device.remove(&device_id);
            }
        }
        self.seal_caption(session, None);
        if reason == AidenRemoteLiveVoiceEndReason::Revoked {
            session.lock().unwrap_or_else(|e| e.into_inner()).events.clear();
        }
        self.push(session, AidenRemoteLiveVoiceEvent::Ended { reason, message });
    }

    fn ensure_timer(&self) {
        let mut shared = self.inner.shared.lock().unwrap_or_else(|e| e.into_inner());
        if shared.cancel_timer.is_some() || *self.inner.closed.lock().unwrap_or_else(|e| e.into_inner()) {
            return;
        }
        let scheduler: Arc<dyn AidenRemoteLiveVoiceScheduler> =
            self.inner.options.scheduler.clone().unwrap_or_else(|| Arc::new(DefaultScheduler));
        let weak = Arc::downgrade(&self.inner);
        let callback: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if let Some(inner) = weak.upgrade() {
                AidenRemoteLiveVoiceService { inner }.tick();
            }
        });
        let cancel = scheduler.every(AIDEN_REMOTE_LIVE_VOICE_PACE_MS, callback);
        shared.cancel_timer = Some(cancel);
    }

    fn tick(&self) {
        let now = self.now_ms();
        if now - *self.inner.rechecked_at.lock().unwrap_or_else(|e| e.into_inner()) >= AVAILABILITY_RECHECK_MS {
            let service = self.clone();
            tokio::spawn(async move {
                service.recheck_availability().await;
            });
        }
        let sessions: Vec<Arc<Mutex<Session>>> =
            self.inner.shared.lock().unwrap_or_else(|e| e.into_inner()).sessions.values().cloned().collect();
        for session in sessions {
            let (ended, ended_at, delivered) = {
                let state = session.lock().unwrap_or_else(|e| e.into_inner());
                (state.ended, state.ended_at, state.delivered)
            };
            if ended {
                if now - ended_at > ENDED_RETENTION_MS || delivered {
                    let id = session.lock().unwrap_or_else(|e| e.into_inner()).id.clone();
                    self.inner.shared.lock().unwrap_or_else(|e| e.into_inner()).sessions.remove(&id);
                }
                continue;
            }
            let (current, started_at, last_audio_at, open, has_backlog) = {
                let state = session.lock().unwrap_or_else(|e| e.into_inner());
                (
                    state.authority.current(),
                    state.started_at,
                    state.last_audio_at,
                    state.open && state.protocol.is_some(),
                    !state.backlog.is_empty(),
                )
            };
            if !current {
                self.end_session(&session, AidenRemoteLiveVoiceEndReason::Revoked, None);
                continue;
            }
            if now - started_at >= self.inner.max_duration_ms {
                self.end_session(&session, AidenRemoteLiveVoiceEndReason::TimeLimit, None);
                continue;
            }
            if now - last_audio_at >= self.inner.idle_ms {
                self.end_session(&session, AidenRemoteLiveVoiceEndReason::Idle, None);
                continue;
            }
            if !open || !has_backlog {
                continue;
            }
            let (protocol, quota) = {
                let mut state = session.lock().unwrap_or_else(|e| e.into_inner());
                state.sent_at.retain(|time| *time > now - 1_000);
                let quota = if state.backlog.len() > CATCH_UP_BACKLOG_CHUNKS { 2 } else { 1 };
                (state.protocol.clone(), quota)
            };
            let Some(protocol) = protocol else { continue };
            for _ in 0..quota {
                let chunk = {
                    let mut state = session.lock().unwrap_or_else(|e| e.into_inner());
                    if state.sent_at.len() >= MAX_CHUNKS_PER_SECOND { None } else { state.backlog.pop_front() }
                };
                let Some(chunk) = chunk else { break };
                // Sent without the lock, like the stills above.
                if protocol.send_audio(&chunk).is_ok() {
                    session.lock().unwrap_or_else(|e| e.into_inner()).sent_at.push(now);
                }
            }
        }
        let should_cancel_timer = {
            let mut shared = self.inner.shared.lock().unwrap_or_else(|e| e.into_inner());
            if shared.sessions.is_empty() { shared.cancel_timer.take() } else { None }
        };
        if let Some(cancel) = should_cancel_timer {
            cancel();
        }
    }
}

/// An unguessable call id: the phone's calls are addressed by it.
fn random_session_id() -> String {
    let id = b64::encode(&crate::random_id_bytes::<18>()).replace('+', "-").replace('/', "_");
    format!("live_{id}")
}

fn join_fragments(current: &str, next: &str) -> String {
    let left = current.trim();
    let right = next.trim();
    if left.is_empty() {
        return right.to_owned();
    }
    if right.is_empty() || left == right {
        return left.to_owned();
    }
    if right.starts_with(left) {
        return right.to_owned();
    }
    if left.ends_with(right) {
        return left.to_owned();
    }
    let first = right.chars().next().unwrap_or(' ');
    let last = left.chars().last().unwrap_or(' ');
    let separator = if ",.;:!?)]".contains(first) || "[(".contains(last) { "" } else { " " };
    format!("{left}{separator}{right}")
}

fn bound_caption(text: &str) -> String {
    if text.encode_utf16().count() <= AIDEN_REMOTE_LIVE_VOICE_MAX_CAPTION_CHARACTERS {
        return text.to_owned();
    }
    let max = AIDEN_REMOTE_LIVE_VOICE_MAX_CAPTION_CHARACTERS - 1;
    let units: Vec<u16> = text.encode_utf16().collect();
    String::from_utf16_lossy(&units[units.len() - max..]).to_owned().pipe_ellipsis()
}

trait PipeEllipsis {
    fn pipe_ellipsis(self) -> String;
}

impl PipeEllipsis for String {
    fn pipe_ellipsis(self) -> String {
        format!("…{self}")
    }
}
