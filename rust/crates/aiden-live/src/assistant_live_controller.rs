//! Production port of `renderer/components/assistant/use-assistant-live.ts`: the Aiden Live
//! session controller, its injectable device/provider seams, and the 24 kHz playback queue.
//!
//! The TypeScript hook is a React controller; this is the same state machine without React:
//! state lives behind a mutex, effects are started explicitly, and every asynchronous continuation
//! rechecks its operation generation before touching state, exactly as the hook's refs do.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use aiden_computer_use::platform::ComputerUseStatus;
use aiden_json::{Object, Value};

use crate::gemini_live::display_source_picker::LiveDisplaySourceSummary;
pub use crate::gemini_live::service::AssistantLiveSnapshot;
use crate::live_session_bus::{
    BoxFuture, LiveNoteOptions, LiveRendererToolResult, LiveSessionBus, LiveSessionTransport,
};
use crate::live_speech_onsets::LiveSpeechOnsets;
use crate::live_time_stretch::{LiveTimeStretchOptions, LiveTimeStretcher};
use crate::media_core::{
    DisplayCaptureStopReason, DisplayMediaStream, GEMINI_LIVE_FRAME_INTERVAL_MS, GEMINI_LIVE_MAX_PLAYBACK_BYTES,
    GEMINI_LIVE_WORKLET_SAMPLE_RATE, GeminiLivePcmPlaybackQueue, bind_display_capture_lifecycle,
    measure_gemini_live_pcm_level,
};
use crate::signal::{AbortController, AbortSignal};

/// How long an empty draft waits before Send turns into Live is handled elsewhere; this is the
/// quiet time after a caption fragment that ends a user utterance Live has not answered.
pub const ASSISTANT_LIVE_UTTERANCE_QUIET_MS: u64 = 2_000;
/// How long arriving audio may pause before the stretcher's held tail plays.
pub const PCM_STARVATION_MS: u64 = 250;
const MAX_ASSISTANT_LIVE_TRANSCRIPT_TURNS: usize = 40;
const MAX_ASSISTANT_LIVE_TRANSCRIPT_CHARACTERS: usize = 64 * 1024;
const MAX_ASSISTANT_LIVE_TURN_CHARACTERS: usize = 32 * 1024;
const LIVE_DISCONNECTED_ERROR: &str = "Live disconnected. Nothing restarted automatically.";

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---------------------------------------------------------------------------------------------
// Errors and small value types.

/// An error from a Live dependency. `Device` messages are shown as-is (audio device errors);
/// `Cancelled` is a dismissed picker; `Message` is collapsed to a fixed safe message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssistantLiveError {
    /// A user-facing audio device error (`LiveAudioDeviceError`).
    Device(String),
    /// A cancelled system picker (`AbortError` / `NotAllowedError`).
    Cancelled,
    /// Any other error, whose raw text is never shown.
    Message(String),
}

impl From<String> for AssistantLiveError {
    fn from(value: String) -> Self {
        Self::Message(value)
    }
}

impl From<&str> for AssistantLiveError {
    fn from(value: &str) -> Self {
        Self::Message(value.to_owned())
    }
}

/// The weather a completed status check is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssistantLiveAvailabilityReason {
    /// Ready.
    Available,
    /// Missing Google credential.
    MissingGoogleCredential,
    /// OAuth unsupported.
    GoogleOauthUnsupported,
    /// API key invalid.
    GoogleApiKeyInvalid,
    /// No approved model.
    LiveModelUnverified,
}

impl AssistantLiveAvailabilityReason {
    /// Parses a reason code.
    pub fn parse(value: &str) -> Self {
        match value {
            "available" => Self::Available,
            "missing_google_credential" => Self::MissingGoogleCredential,
            "google_oauth_unsupported" => Self::GoogleOauthUnsupported,
            "google_api_key_invalid" => Self::GoogleApiKeyInvalid,
            _ => Self::LiveModelUnverified,
        }
    }
}

/// `assistantLiveAvailabilityDetail`.
pub fn assistant_live_availability_detail(snapshot: &AssistantLiveSnapshot) -> String {
    match AssistantLiveAvailabilityReason::parse(&snapshot.reason) {
        AssistantLiveAvailabilityReason::Available => match &snapshot.model {
            Some(model) => format!("Approved model: {model}"),
            None => "Aiden approved this Live session.".to_owned(),
        },
        AssistantLiveAvailabilityReason::MissingGoogleCredential => {
            "Connect Google with an API key in Settings before starting Live.".to_owned()
        }
        AssistantLiveAvailabilityReason::GoogleOauthUnsupported => {
            "The connected Google account uses OAuth. Live currently requires a Google API key.".to_owned()
        }
        AssistantLiveAvailabilityReason::GoogleApiKeyInvalid => {
            "The saved Google API key is not valid for Live. Update it in Settings.".to_owned()
        }
        AssistantLiveAvailabilityReason::LiveModelUnverified => {
            "No Google Live model has passed Aiden’s production contract probe yet.".to_owned()
        }
    }
}

/// Microphone permission state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssistantLiveMicrophonePermission {
    /// Checking.
    Checking,
    /// Granted.
    Granted,
    /// Not asked yet.
    NotDetermined,
    /// Denied.
    Denied,
    /// Restricted.
    Restricted,
    /// Unknown/unavailable.
    Unavailable,
}

impl AssistantLiveMicrophonePermission {
    /// Wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Checking => "checking",
            Self::Granted => "granted",
            Self::NotDetermined => "not-determined",
            Self::Denied => "denied",
            Self::Restricted => "restricted",
            Self::Unavailable => "unavailable",
        }
    }
}

/// `normalizeMicrophonePermission`.
pub fn normalize_microphone_permission(status: &str, platform: Option<&str>) -> AssistantLiveMicrophonePermission {
    if platform == Some("linux") && status == "unknown" {
        return AssistantLiveMicrophonePermission::Granted;
    }
    match status {
        "granted" => AssistantLiveMicrophonePermission::Granted,
        "not-determined" => AssistantLiveMicrophonePermission::NotDetermined,
        "denied" => AssistantLiveMicrophonePermission::Denied,
        "restricted" => AssistantLiveMicrophonePermission::Restricted,
        _ => AssistantLiveMicrophonePermission::Unavailable,
    }
}

/// `assistantLiveMicrophonePermissionDetail`.
pub fn assistant_live_microphone_permission_detail(
    permission: AssistantLiveMicrophonePermission,
    platform: Option<&str>,
) -> String {
    if platform != Some("darwin") {
        return match permission {
            AssistantLiveMicrophonePermission::Checking => "Checking microphone permission…".to_owned(),
            AssistantLiveMicrophonePermission::Granted => {
                if platform == Some("linux") {
                    "Linux doesn’t ask apps for microphone permission. Aiden listens only while Live runs.".to_owned()
                } else {
                    "Microphone permission is allowed.".to_owned()
                }
            }
            AssistantLiveMicrophonePermission::NotDetermined => {
                "Microphone permission has not been requested. You may be asked after you choose Start.".to_owned()
            }
            AssistantLiveMicrophonePermission::Denied => {
                "Microphone permission is denied. Allow Aiden to use the microphone in your system settings.".to_owned()
            }
            AssistantLiveMicrophonePermission::Restricted => {
                "Microphone access is restricted by system or device policy.".to_owned()
            }
            AssistantLiveMicrophonePermission::Unavailable => {
                "Aiden could not verify microphone permission. Start stays unavailable.".to_owned()
            }
        };
    }
    match permission {
        AssistantLiveMicrophonePermission::Checking => "Checking macOS microphone permission…".to_owned(),
        AssistantLiveMicrophonePermission::Granted => {
            "Microphone permission is allowed in macOS System Settings.".to_owned()
        }
        AssistantLiveMicrophonePermission::NotDetermined => {
            "Microphone permission has not been requested. macOS will ask after you choose Start.".to_owned()
        }
        AssistantLiveMicrophonePermission::Denied => {
            "Microphone permission is denied. Allow Aiden in System Settings → Privacy & Security → Microphone."
                .to_owned()
        }
        AssistantLiveMicrophonePermission::Restricted => {
            "Microphone access is restricted by macOS or device policy.".to_owned()
        }
        AssistantLiveMicrophonePermission::Unavailable => {
            "Aiden could not verify macOS microphone permission. Start stays unavailable.".to_owned()
        }
    }
}

/// `assistantLiveStartErrorDetail`.
pub fn assistant_live_start_error_detail(error: &AssistantLiveError) -> String {
    if let AssistantLiveError::Device(message) = error {
        return message.clone();
    }
    let message = match error {
        AssistantLiveError::Message(message) => message.as_str(),
        _ => "Live could not start.",
    };
    let fixed = [
        "Google rejected this API key for Live",
        "Google Live quota is unavailable",
        "approved Google Live model is unavailable",
        "Google Live is temporarily unavailable",
        "Google Live rejected Aiden's session configuration",
        "could not establish a connection to Google Live",
    ];
    if fixed.iter().any(|phrase| message.contains(phrase)) {
        return message.to_owned();
    }
    let lower = message.to_lowercase();
    if lower.contains("permission") || lower.contains("denied") || lower.contains("notallowed") {
        return "Microphone access was not granted. You can try again after allowing it in System Settings.".to_owned();
    }
    "Live could not start. Nothing is capturing; try again when you’re ready.".to_owned()
}

/// `assistantLiveRuntimeErrorDetail`.
pub fn assistant_live_runtime_error_detail(code: &str) -> String {
    match code {
        "idle_timeout" => "The Live connection stopped responding. Nothing restarted automatically.".to_owned(),
        "malformed_server_event" => {
            "Google Live sent an unsupported event. Nothing restarted automatically.".to_owned()
        }
        "provider_rate_limit" => {
            "The Live session exceeded its safety limits. Nothing restarted automatically.".to_owned()
        }
        "resumption_unavailable" => {
            "The Live connection could not resume safely. Reconnect when you’re ready.".to_owned()
        }
        "connect_timeout" | "transport_error" | "unexpected_disconnect" => {
            "The Live connection closed unexpectedly. Nothing restarted automatically.".to_owned()
        }
        "cancelled" => "The Live session was stopped.".to_owned(),
        _ => "The Live session encountered a provider error.".to_owned(),
    }
}

// ---------------------------------------------------------------------------------------------
// Renderer events (the typed port of `AssistantLiveRendererEvent`).

/// Caption direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveCaptionDirection {
    /// The user's speech.
    Input,
    /// Live's speech.
    Output,
}

/// Turn boundary state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveTurnState {
    /// Generation finished.
    GenerationComplete,
    /// Turn finished.
    TurnComplete,
    /// Waiting.
    Waiting,
}

/// One event from the Live service to this window.
#[derive(Clone, Debug, PartialEq)]
pub enum AssistantLiveEvent {
    /// Snapshot update.
    Snapshot(AssistantLiveSnapshot),
    /// Ready.
    Ready { session_id: String },
    /// Playback flush.
    PlaybackFlush { session_id: String },
    /// Model audio.
    Audio { session_id: String, pcm: Vec<u8>, sample_rate: u32 },
    /// Caption.
    Caption { session_id: String, direction: LiveCaptionDirection, text: String, final_: bool, finished: bool },
    /// Model text.
    ModelText { session_id: String, text: String },
    /// Computer Use active state.
    ComputerUseState { session_id: String, active: bool },
    /// Renderer tool request.
    ToolRequest { session_id: String, request_id: String, name: String, args: Object },
    /// Renderer tool cancellation.
    ToolCancel { session_id: String, request_id: String },
    /// Turn boundary.
    Turn { session_id: String, state: LiveTurnState },
    /// Error.
    Error { session_id: String, code: String, message: String },
    /// Reconnect required.
    ReconnectRequired { session_id: String, reason: String },
}

impl AssistantLiveEvent {
    /// The event's session id, when it has one (snapshots carry it inside).
    pub fn session_id(&self) -> Option<&str> {
        match self {
            Self::Snapshot(snapshot) => snapshot.session_id.as_deref(),
            Self::Ready { session_id }
            | Self::PlaybackFlush { session_id }
            | Self::Audio { session_id, .. }
            | Self::Caption { session_id, .. }
            | Self::ModelText { session_id, .. }
            | Self::ComputerUseState { session_id, .. }
            | Self::ToolRequest { session_id, .. }
            | Self::ToolCancel { session_id, .. }
            | Self::Turn { session_id, .. }
            | Self::Error { session_id, .. }
            | Self::ReconnectRequired { session_id, .. } => Some(session_id),
        }
    }

    /// Parses the JSON event the main service sends on `assistant-live:event`.
    pub fn from_value(value: &Value) -> Option<Self> {
        let kind = value.get("type").and_then(Value::as_str)?;
        let session_id = value.get("sessionId").and_then(Value::as_str).unwrap_or_default().to_owned();
        let text = || value.get("text").and_then(Value::as_str).unwrap_or_default().to_owned();
        let boolean = |key: &str| value.get(key).and_then(Value::as_bool).unwrap_or(false);
        Some(match kind {
            "snapshot" => {
                let snapshot = value.get("snapshot")?;
                let available = snapshot.get("available").and_then(Value::as_bool).unwrap_or(false);
                let reason =
                    snapshot.get("reason").and_then(Value::as_str).unwrap_or("live_model_unverified").to_owned();
                let model = snapshot.get("model").and_then(Value::as_str).map(str::to_owned);
                let screen_share_allowed = snapshot.get("screenShareAllowed").and_then(Value::as_bool);
                let session_id = snapshot.get("sessionId").and_then(Value::as_str).map(str::to_owned);
                let state = snapshot.get("state").and_then(Value::as_str).unwrap_or("idle").to_owned();
                Self::Snapshot(AssistantLiveSnapshot {
                    available,
                    reason,
                    model,
                    screen_share_allowed,
                    session_id,
                    state,
                })
            }
            "ready" => Self::Ready { session_id },
            "playback_flush" => Self::PlaybackFlush { session_id },
            "audio" => {
                let pcm = match value.get("pcm") {
                    Some(Value::String(encoded)) => crate::b64::decode(encoded).unwrap_or_default(),
                    Some(Value::Array(items)) => items.iter().filter_map(|v| v.as_f64().map(|n| n as u8)).collect(),
                    _ => Vec::new(),
                };
                let sample_rate = value.get("sampleRate").and_then(Value::as_f64).unwrap_or(24_000.0) as u32;
                Self::Audio { session_id, pcm, sample_rate }
            }
            "caption" => Self::Caption {
                session_id,
                direction: if value.get("direction").and_then(Value::as_str) == Some("input") {
                    LiveCaptionDirection::Input
                } else {
                    LiveCaptionDirection::Output
                },
                text: text(),
                final_: boolean("final"),
                finished: boolean("finished"),
            },
            "model_text" => Self::ModelText { session_id, text: text() },
            "computer_use_state" => Self::ComputerUseState { session_id, active: boolean("active") },
            "tool_request" => Self::ToolRequest {
                session_id,
                request_id: value.get("requestId").and_then(Value::as_str).unwrap_or_default().to_owned(),
                name: value.get("name").and_then(Value::as_str).unwrap_or_default().to_owned(),
                args: value.get("args").and_then(Value::as_object).cloned().unwrap_or_default(),
            },
            "tool_cancel" => Self::ToolCancel {
                session_id,
                request_id: value.get("requestId").and_then(Value::as_str).unwrap_or_default().to_owned(),
            },
            "turn" => Self::Turn {
                session_id,
                state: match value.get("state").and_then(Value::as_str) {
                    Some("generation_complete") => LiveTurnState::GenerationComplete,
                    Some("waiting") => LiveTurnState::Waiting,
                    _ => LiveTurnState::TurnComplete,
                },
            },
            "error" => Self::Error {
                session_id,
                code: value.get("code").and_then(Value::as_str).unwrap_or_default().to_owned(),
                message: value.get("message").and_then(Value::as_str).unwrap_or_default().to_owned(),
            },
            "reconnect_required" => Self::ReconnectRequired {
                session_id,
                reason: value.get("reason").and_then(Value::as_str).unwrap_or_default().to_owned(),
            },
            _ => return None,
        })
    }
}

// ---------------------------------------------------------------------------------------------
// Captions.

/// One caption turn in the ribbon/hud.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssistantLiveCaption {
    /// Stable id.
    pub id: u64,
    /// Direction.
    pub direction: LiveCaptionDirection,
    /// Final.
    pub final_: bool,
    /// Sealed by a turn boundary or barge-in.
    pub sealed: bool,
    /// Text.
    pub text: String,
}

fn js_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn truncate_js(text: &str, max_units: usize) -> String {
    if js_len(text) <= max_units {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let len = ch.len_utf16();
        if used + len > max_units {
            break;
        }
        out.push(ch);
        used += len;
    }
    out
}

fn join_assistant_live_caption_fragments(current: &str, next: &str) -> String {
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
    let first = right.chars().next();
    let separator = if first.is_some_and(|c| matches!(c, ',' | '.' | ';' | ':' | '!' | '?' | ')'))
        || left.ends_with('(')
        || left.ends_with('[')
    {
        ""
    } else {
        " "
    };
    format!("{left}{separator}{right}")
}

fn bound_assistant_live_transcript(captions: Vec<AssistantLiveCaption>) -> Vec<AssistantLiveCaption> {
    let skip = captions.len().saturating_sub(MAX_ASSISTANT_LIVE_TRANSCRIPT_TURNS);
    let mut bounded: Vec<AssistantLiveCaption> = captions
        .into_iter()
        .skip(skip)
        .map(|mut caption| {
            if js_len(&caption.text) > MAX_ASSISTANT_LIVE_TURN_CHARACTERS {
                caption.text = format!("{}…", truncate_js(&caption.text, MAX_ASSISTANT_LIVE_TURN_CHARACTERS - 1));
            }
            caption
        })
        .collect();
    let mut characters: usize = bounded.iter().map(|caption| js_len(&caption.text)).sum();
    while bounded.len() > 1 && characters > MAX_ASSISTANT_LIVE_TRANSCRIPT_CHARACTERS {
        if let Some(first) = bounded.first() {
            characters = characters.saturating_sub(js_len(&first.text));
        }
        bounded.remove(0);
    }
    bounded
}

/// `sealAssistantLiveCaption`.
pub fn seal_assistant_live_caption(current: &[AssistantLiveCaption]) -> Vec<AssistantLiveCaption> {
    let Some(last) = current.last() else { return current.to_vec() };
    if last.sealed {
        return current.to_vec();
    }
    let mut next = current.to_vec();
    if let Some(last) = next.last_mut() {
        last.final_ = true;
        last.sealed = true;
    }
    next
}

/// `reconcileAssistantLiveCaption`.
pub fn reconcile_assistant_live_caption(
    current: &[AssistantLiveCaption],
    direction: LiveCaptionDirection,
    text: &str,
    final_: bool,
    next_id: &mut dyn FnMut() -> u64,
) -> Vec<AssistantLiveCaption> {
    if let Some(last) = current.last()
        && !last.sealed
        && last.direction == direction
    {
        let mut updated = current.to_vec();
        if let Some(entry) = updated.last_mut() {
            entry.final_ = final_;
            entry.text =
                if last.final_ { join_assistant_live_caption_fragments(&last.text, text) } else { text.to_owned() };
        }
        return bound_assistant_live_transcript(updated);
    }
    let mut sealed_current = if current.last().is_some_and(|last| !last.sealed) {
        seal_assistant_live_caption(current)
    } else {
        current.to_vec()
    };
    sealed_current.push(AssistantLiveCaption {
        id: next_id(),
        direction,
        final_,
        sealed: false,
        text: text.to_owned(),
    });
    bound_assistant_live_transcript(sealed_current)
}

// ---------------------------------------------------------------------------------------------
// Injectable seams.

/// Spawns a detached task on the host's async runtime.
pub type SpawnFn = Arc<dyn Fn(BoxFuture<()>) + Send + Sync>;

/// A microphone stream returned by `getUserMedia`.
pub trait MicrophoneStreamPort: Send + Sync {
    /// Its tracks.
    fn tracks(&self) -> Vec<Arc<dyn MicrophoneTrackPort>>;
}

/// One microphone track.
pub trait MicrophoneTrackPort: Send + Sync {
    /// Stops the track.
    fn stop(&self);
    /// The latency the browser reports, in seconds.
    fn latency(&self) -> Option<f64>;
}

/// A connected audio node (`AudioNode`).
pub trait AudioNodePort: Send + Sync {
    /// Connects to another node.
    fn connect(&self, to: &Arc<dyn AudioNodePort>);
    /// Disconnects.
    fn disconnect(&self);
}

/// One PCM message from the audio worklet.
#[derive(Clone, Debug, PartialEq)]
pub enum WorkletMessage {
    /// Captured 16 kHz mono PCM16.
    Pcm {
        /// Bytes.
        data: Vec<u8>,
        /// Capture clock seconds none of this audio was captured after.
        captured_until: Option<f64>,
    },
    /// Any other message (ignored).
    Other,
}

/// A worklet node the controller attaches its PCM handler to.
pub trait WorkletPort: Send + Sync {
    /// Connects to another node.
    fn connect(&self, to: &Arc<dyn AudioNodePort>);
    /// Disconnects.
    fn disconnect(&self);
    /// Installs or clears the PCM message handler.
    fn set_on_message(&self, handler: Option<Arc<dyn Fn(WorkletMessage) + Send + Sync>>);
}

/// A capture audio context (`AudioContext`).
pub trait CaptureContextPort: Send + Sync {
    /// The capture clock in seconds.
    fn current_time(&self) -> f64;
    /// Creates a media-stream source node.
    fn create_media_stream_source(&self) -> Arc<dyn AudioNodePort>;
    /// Creates a gain node.
    fn create_gain(&self) -> Arc<dyn AudioNodePort>;
    /// The destination node.
    fn destination(&self) -> Arc<dyn AudioNodePort>;
    /// Resumes the context.
    fn resume(&self) -> BoxFuture<Result<(), String>>;
    /// Closes the context.
    fn close(&self) -> BoxFuture<Result<(), String>>;
}

/// A playback buffer (`AudioBuffer`).
pub trait PlaybackBufferPort: Send + Sync {
    /// Copies mono samples in.
    fn copy_from(&self, samples: &[f32]);
    /// The copied samples, for a backend that plays them directly (default `None`).
    fn samples(&self) -> Option<Vec<f32>> {
        None
    }
}

/// A playback source node (`AudioBufferSourceNode`).
pub trait PlaybackSourcePort: Send + Sync {
    /// Sets the buffer.
    fn set_buffer(&self, buffer: Arc<dyn PlaybackBufferPort>);
    /// Registers `onended`.
    fn set_on_ended(&self, on_ended: Option<Box<dyn FnOnce() + Send>>);
    /// Starts playback.
    fn start(&self);
    /// Stops playback.
    fn stop(&self);
    /// Disconnects.
    fn disconnect(&self);
}

/// A playback audio context (`AudioContext` at 24 kHz).
pub trait PlaybackContextPort: Send + Sync {
    /// `state` (`running` or `suspended`).
    fn state(&self) -> String;
    /// Routes output to a device (`setSinkId`).
    fn set_sink_id(&self, device_id: String) -> BoxFuture<Result<(), String>>;
    /// Resumes the context.
    fn resume(&self) -> BoxFuture<Result<(), String>>;
    /// Closes the context.
    fn close(&self) -> BoxFuture<Result<(), String>>;
    /// Creates a buffer.
    fn create_buffer(&self, channels: usize, length: usize, sample_rate: u32) -> Arc<dyn PlaybackBufferPort>;
    /// Creates a source.
    fn create_source(&self) -> Arc<dyn PlaybackSourcePort>;
    /// Current output level, 0 to 1.
    fn output_level(&self) -> f64 {
        0.0
    }
}

/// A screen frame source (`GeminiLiveDisplayFrameSource`).
pub trait DisplayFrameSourcePort: Send + Sync {
    /// Captures one JPEG frame, or None when skipped.
    fn capture(&self) -> BoxFuture<Result<Option<Vec<u8>>, String>>;
    /// Stops capture.
    fn stop(&self);
}

/// Computer Use readiness seam.
pub trait ComputerUsePort: Send + Sync {
    /// Current status.
    fn status(&self) -> BoxFuture<Result<ComputerUseStatus, String>>;
    /// Enable the beta (`setEnabled`); None when unsupported.
    fn set_enabled(&self) -> Option<BoxFuture<Result<ComputerUseStatus, String>>> {
        None
    }
    /// Request macOS permissions; None when unsupported.
    fn request_permissions(&self) -> Option<BoxFuture<Result<ComputerUseStatus, String>>> {
        None
    }
}

/// Where Live picks a screen on Linux.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiveDisplaySources {
    /// Nothing to list (macOS system picker or screen share off).
    Unavailable,
    /// Desktop portal picker.
    Portal,
    /// Aiden's own list.
    List(Vec<LiveDisplaySourceSummary>),
}

/// `assistantLiveApi`: the service as the window may use it.
pub trait AssistantLiveApi: Send + Sync {
    /// Current availability/session snapshot.
    fn status(&self) -> BoxFuture<Result<AssistantLiveSnapshot, String>>;
    /// One-use Computer Use authorization; None when not supported.
    fn authorize_computer_use(&self) -> Option<BoxFuture<Result<Option<String>, String>>> {
        None
    }
    /// Starts a session.
    fn start(
        &self,
        intent: crate::assistant_live_parse::AssistantLiveStartIntent,
    ) -> BoxFuture<Result<AssistantLiveSnapshot, String>>;
    /// Stops the session.
    fn stop(&self) -> BoxFuture<Result<AssistantLiveSnapshot, String>>;
    /// Sends microphone PCM.
    fn send_audio(&self, session_id: String, pcm: Vec<u8>) -> BoxFuture<Result<bool, String>>;
    /// Linux screen sources.
    fn display_sources(&self) -> BoxFuture<Result<LiveDisplaySources, String>> {
        Box::pin(async { Ok(LiveDisplaySources::Unavailable) })
    }
    /// Whether `bind_display` exists.
    fn supports_bind_display(&self) -> bool {
        false
    }
    /// Binds display-capture authority for this document.
    fn bind_display(&self, _source_id: Option<String>) -> BoxFuture<Result<Option<String>, String>> {
        Box::pin(async { Ok(None) })
    }
    /// Releases display-capture authority.
    fn release_display(&self, _binding_id: String) -> BoxFuture<Result<bool, String>> {
        Box::pin(async { Ok(false) })
    }
    /// Whether `send_frame` exists.
    fn supports_send_frame(&self) -> bool {
        false
    }
    /// Sends one JPEG frame.
    fn send_frame(&self, _session_id: String, _frame: Vec<u8>) -> BoxFuture<Result<bool, String>> {
        Box::pin(async { Ok(false) })
    }
    /// Sends a renderer tool result.
    fn tool_result(
        &self,
        _session_id: String,
        _request_id: String,
        _response: LiveRendererToolResult,
    ) -> BoxFuture<bool> {
        Box::pin(async { false })
    }
    /// Sends a spoken-update note.
    fn note(&self, _session_id: String, _text: String, _options: LiveNoteOptions) -> BoxFuture<bool> {
        Box::pin(async { false })
    }
    /// Subscribes to renderer events.
    fn subscribe(&self, handler: Arc<dyn Fn(AssistantLiveEvent) + Send + Sync>) -> Box<dyn FnOnce() + Send>;
}

/// Why a connection cue plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveConnectionCue {
    /// Connected.
    Connected,
    /// Disconnected.
    Disconnected,
}

/// Injectable Live dependency closure types.
type AskMicrophoneFn = Arc<dyn Fn() -> BoxFuture<Result<bool, String>> + Send + Sync>;
/// Reads microphone permission status.
type MicrophoneStatusFn = Arc<dyn Fn() -> BoxFuture<Result<String, String>> + Send + Sync>;
/// Opens the microphone.
type UserMediaFn = Arc<dyn Fn() -> BoxFuture<Result<Arc<dyn MicrophoneStreamPort>, String>> + Send + Sync>;
/// Creates the capture context.
type CaptureContextFactory = Arc<dyn Fn() -> Arc<dyn CaptureContextPort> + Send + Sync>;
/// Creates the worklet.
type WorkletFactory = Arc<dyn Fn(&Arc<dyn CaptureContextPort>) -> Arc<dyn WorkletPort> + Send + Sync>;
/// Loads the worklet module.
type LoadWorkletFn = Arc<dyn Fn(&Arc<dyn CaptureContextPort>) -> BoxFuture<Result<(), String>> + Send + Sync>;
/// Creates the playback player.
type CreatePlayerFn = Arc<dyn Fn() -> Arc<dyn PcmPlayerPort> + Send + Sync>;
/// Prepares the audio output.
type PrepareAudioSessionFn = Arc<dyn Fn(AbortSignal) -> BoxFuture<Result<(), AssistantLiveError>> + Send + Sync>;
/// Plays a connection cue.
type PlayCueFn = Arc<dyn Fn(LiveConnectionCue) -> BoxFuture<Result<(), String>> + Send + Sync>;
/// Obtains a display stream.
type GetDisplayMediaFn =
    Arc<dyn Fn() -> BoxFuture<Result<Arc<dyn DisplayMediaStream>, AssistantLiveError>> + Send + Sync>;
/// Opens Settings from a deferred launch.
type OpenSettingsFn = Arc<dyn Fn(&str) + Send + Sync>;
/// Builds a frame source over a display stream.
type CreateFrameSourceFn = Arc<
    dyn Fn(Arc<dyn DisplayMediaStream>) -> BoxFuture<Result<Arc<dyn DisplayFrameSourcePort>, String>> + Send + Sync,
>;

/// `AssistantLiveDependencies` with real Rust seam types.
pub struct AssistantLiveDependencies {
    /// The `geminiLive` capability.
    pub gemini_live: bool,
    /// The computer's platform (`darwin`, `linux`, other).
    pub platform: Option<String>,
    /// Whether settled provider state may be checked.
    pub availability_refresh_ready: bool,
    /// Availability refresh token.
    pub availability_refresh_token: u64,
    /// The provider/status API.
    pub api: Arc<dyn AssistantLiveApi>,
    /// Asks for microphone permission.
    pub ask_for_microphone: AskMicrophoneFn,
    /// Reads microphone permission status.
    pub get_microphone_status: MicrophoneStatusFn,
    /// Opens the microphone.
    pub get_user_media: UserMediaFn,
    /// Creates the capture context.
    pub create_capture_context: CaptureContextFactory,
    /// Creates the worklet.
    pub create_worklet: WorkletFactory,
    /// Loads the worklet module.
    pub load_worklet: LoadWorkletFn,
    /// The shared 24 kHz player.
    pub create_player: CreatePlayerFn,
    /// Prepares the audio session/output.
    pub prepare_audio_session: Option<PrepareAudioSessionFn>,
    /// Plays a connection cue.
    pub play_connection_cue: Option<PlayCueFn>,
    /// Obtains a display stream.
    pub get_display_media: Option<GetDisplayMediaFn>,
    /// Builds a frame source over the display stream.
    pub create_display_frame_source: Option<CreateFrameSourceFn>,
    /// Computer Use seam.
    pub computer_use: Arc<dyn ComputerUsePort>,
    /// Why an ordinary run blocks Live.
    pub ordinary_busy_reason: Option<String>,
    /// Quiet ms after the last input caption.
    pub utterance_quiet_ms: Option<u64>,
    /// Shared session bus.
    pub session_bus: LiveSessionBus,
    /// Task spawner.
    pub spawn: Option<SpawnFn>,
    /// The setup dialog was completed at least once before.
    pub setup_completed: bool,
    /// Opens Settings (from a deferred launch when Live can't start).
    pub open_settings: Option<OpenSettingsFn>,
}

/// The permissions [`AssistantLiveView::computer_use_permissions`] carries.
pub use aiden_computer_use::platform::ComputerUsePermissions;

/// The window's view of the controller (`AssistantLiveController`).
#[derive(Clone, Debug, PartialEq)]
pub struct AssistantLiveView {
    /// Visible (`geminiLive`).
    pub visible: bool,
    /// Availability.
    pub available: bool,
    /// Availability checked.
    pub availability_checked: bool,
    /// Availability detail.
    pub availability_detail: String,
    /// Active session.
    pub active: bool,
    /// Setup dialog open.
    pub setup_open: bool,
    /// Busy.
    pub busy: bool,
    /// Microphone wanted.
    pub microphone: bool,
    /// Microphone capturing.
    pub microphone_active: bool,
    /// Microphone level 0..1.
    pub microphone_level: f64,
    /// Microphone muted.
    pub microphone_muted: bool,
    /// Permission.
    pub microphone_permission: AssistantLiveMicrophonePermission,
    /// Permission ready to start.
    pub microphone_permission_ready: bool,
    /// Permission detail.
    pub microphone_permission_detail: String,
    /// Approved model.
    pub model: Option<String>,
    /// Session state.
    pub state: String,
    /// Captions.
    pub captions: Vec<AssistantLiveCaption>,
    /// Error.
    pub error: Option<String>,
    /// Reconnect required.
    pub reconnect_required: bool,
    /// Why Start is blocked.
    pub start_blocked_reason: Option<String>,
    /// Computer Use enabled.
    pub computer_use_enabled: bool,
    /// Computer Use acting.
    pub computer_use_acting: bool,
    /// Computer Use offered.
    pub computer_use_offered: bool,
    /// Computer Use ready.
    pub computer_use_ready: bool,
    /// Computer Use busy.
    pub computer_use_busy: bool,
    /// Computer Use detail.
    pub computer_use_detail: String,
    /// Computer Use permissions.
    pub computer_use_permissions: Option<aiden_computer_use::platform::ComputerUsePermissions>,
    /// Computer Use error.
    pub computer_use_error: Option<String>,
    /// Screen share available.
    pub screen_share_available: bool,
    /// Shared source label.
    pub screen_source_label: Option<String>,
    /// Screen active.
    pub screen_active: bool,
    /// Screen busy.
    pub screen_busy: bool,
    /// Screen error.
    pub screen_error: Option<String>,
    /// Picker choices.
    pub screen_source_choices: Option<Vec<LiveDisplaySourceSummary>>,
    /// Setup complete.
    pub setup_complete: bool,
}

// ---------------------------------------------------------------------------------------------
// PcmPlayer (port of the exported `PcmPlayer` class).

struct PlayerState {
    context: Option<Arc<dyn PlaybackContextPort>>,
    source: Option<Arc<SourceBox>>,
    starting: bool,
    paused: bool,
    epoch: u64,
    flushes: usize,
    barge_ins: usize,
    release_held: bool,
    starvation_timer: u64,
    queue: GeminiLivePcmPlaybackQueue,
    stretcher: LiveTimeStretcher,
}

struct SourceBox(Arc<dyn PlaybackSourcePort>);

/// Generation-fenced 24 kHz player (`PcmPlayer`).
pub struct PcmPlayer {
    create_context: Arc<dyn Fn() -> Arc<dyn PlaybackContextPort> + Send + Sync>,
    state: Arc<Mutex<PlayerState>>,
}

impl PcmPlayer {
    /// Creates a player over a context factory.
    pub fn new(create_context: Arc<dyn Fn() -> Arc<dyn PlaybackContextPort> + Send + Sync>) -> Arc<Self> {
        let queue = GeminiLivePcmPlaybackQueue::new(GEMINI_LIVE_MAX_PLAYBACK_BYTES)
            .unwrap_or_else(|_| unreachable!("the playback queue limit is valid"));
        Arc::new(Self {
            create_context,
            state: Arc::new(Mutex::new(PlayerState {
                context: None,
                source: None,
                starting: false,
                paused: false,
                epoch: 0,
                flushes: 0,
                barge_ins: 0,
                release_held: false,
                starvation_timer: 0,
                queue,
                stretcher: LiveTimeStretcher::new(LiveTimeStretchOptions::default()),
            })),
        })
    }

    /// Prepares the output device, closing it if cancelled during sink selection.
    pub async fn prepare_output(self: &Arc<Self>, device_id: &str, signal: &AbortSignal) -> Result<(), String> {
        self.close().await;
        if signal.is_aborted() {
            return Ok(());
        }
        let context = (self.create_context)();
        match context.set_sink_id(device_id.to_owned()).await {
            Ok(()) => {}
            Err(error) => {
                drop(context.close().await);
                return Err(error);
            }
        }
        if signal.is_aborted() {
            drop(context.close().await);
            return Ok(());
        }
        locked(&self.state).context = Some(context);
        Ok(())
    }

    /// Speaking speed for replies; applies from the next audio played.
    pub fn set_speed(&self, speed: f64) {
        drop(locked(&self.state).stretcher.set_speed(speed));
    }

    /// True when nothing is queued, held back or playing.
    pub fn idle(&self) -> bool {
        let state = locked(&self.state);
        state.source.is_none() && !state.starting && state.queue.queued_chunks() == 0 && !state.stretcher.pending()
    }

    /// Counts every flush, including a resumption's.
    pub fn flush_count(&self) -> usize {
        locked(&self.state).flushes
    }

    /// Counts only flushes because the user talked over a reply.
    pub fn barge_in_count(&self) -> usize {
        locked(&self.state).barge_ins
    }

    /// Live finished generating this reply: play what the stretcher still holds.
    fn play_next(self: &Arc<Self>) -> BoxFuture<()> {
        let player = Arc::clone(self);
        Box::pin(async move {
            Self::play_next_inner(player).await;
        })
    }

    pub fn end_of_reply(self: &Arc<Self>) {
        {
            let mut state = locked(&self.state);
            if !state.stretcher.pending() {
                return;
            }
            state.release_held = true;
        }
        tokio_spawn(self.play_next());
    }

    /// Loudness of what is playing now, 0 to 1.
    pub fn level(&self) -> f64 {
        let state = locked(&self.state);
        if state.source.is_none() {
            return 0.0;
        }
        state.context.as_ref().map_or(0.0, |context| context.output_level())
    }

    /// Enqueues one PCM chunk.
    pub fn enqueue(self: &Arc<Self>, pcm: Vec<u8>) {
        {
            let mut state = locked(&self.state);
            if state.paused {
                return;
            }
            self.clear_starvation(&mut state);
            if state.queue.enqueue(&pcm).is_err() {
                return;
            }
        }
        tokio_spawn(self.play_next());
    }

    /// Controlled resumption and interruption drop pending/active output, never microphone input.
    pub fn pause_and_flush(&self) {
        {
            let mut state = locked(&self.state);
            state.paused = true;
            Self::flush_internal(&self.state, &mut state);
        }
    }

    /// Resumes after a controlled flush.
    pub fn resume(self: &Arc<Self>) {
        {
            let mut state = locked(&self.state);
            if !state.paused {
                return;
            }
            state.paused = false;
            state.epoch += 1;
        }
        tokio_spawn(self.play_next());
    }

    /// The user talked over the reply.
    pub fn flush(&self) {
        let mut state = locked(&self.state);
        state.barge_ins += 1;
        Self::flush_internal(&self.state, &mut state);
    }

    /// Closes the context.
    pub async fn close(self: &Arc<Self>) {
        let context = {
            let mut state = locked(&self.state);
            state.paused = true;
            Self::flush_internal(&self.state, &mut state);
            state.context.take()
        };
        if let Some(context) = context {
            drop(context.close().await);
        }
    }

    fn clear_starvation(&self, state: &mut PlayerState) {
        state.starvation_timer += 1;
    }

    fn flush_internal(_shared: &Mutex<PlayerState>, state: &mut PlayerState) {
        state.epoch += 1;
        state.flushes += 1;
        state.starvation_timer += 1;
        state.release_held = false;
        state.queue.flush();
        state.stretcher.reset();
        let source = state.source.take();
        state.starting = false;
        if let Some(source) = source {
            source.0.stop();
        }
    }

    fn next_samples(state: &mut PlayerState) -> Option<Vec<f32>> {
        loop {
            let Some(pcm) = state.queue.dequeue() else {
                if !state.release_held || !state.stretcher.pending() {
                    return None;
                }
                state.release_held = false;
                return Some(state.stretcher.drain());
            };
            let decoded: Vec<f32> =
                pcm.as_chunks::<2>().0.iter().map(|chunk| f32::from(i16::from_le_bytes(*chunk)) / 32_768.0).collect();
            let samples = state.stretcher.process(&decoded);
            if !samples.is_empty() {
                return Some(samples);
            }
        }
    }

    fn arm_starvation(self: &Arc<Self>) {
        let generation = {
            let mut state = locked(&self.state);
            state.starvation_timer += 1;
            state.starvation_timer
        };
        let weak = Arc::downgrade(self);
        tokio_spawn(Box::pin(async move {
            tokio::time::sleep(std::time::Duration::from_millis(PCM_STARVATION_MS)).await;
            let Some(player) = weak.upgrade() else { return };
            let armed = {
                let state = locked(&player.state);
                state.starvation_timer == generation
            };
            if armed {
                player.end_of_reply();
            }
        }));
    }

    async fn play_next_inner(self: Arc<Self>) {
        let (context, epoch) = {
            let mut state = locked(&self.state);
            if state.paused || state.source.is_some() || state.starting {
                return;
            }
            if state.queue.queued_chunks() == 0 && !state.stretcher.pending() {
                return;
            }
            let epoch = state.epoch;
            state.starting = true;
            let context = match state.context.clone() {
                Some(context) => context,
                None => {
                    let context = (self.create_context)();
                    state.context = Some(Arc::clone(&context));
                    context
                }
            };
            (context, epoch)
        };
        if context.state() == "suspended" {
            drop(context.resume().await);
            let mut state = locked(&self.state);
            let same_context = state.context.as_ref().is_some_and(|held| Arc::ptr_eq(held, &context));
            if state.epoch != epoch || state.paused || !same_context {
                state.starting = false;
                return;
            }
        }
        let samples = {
            let mut state = locked(&self.state);
            if state.epoch != epoch || state.paused {
                state.starting = false;
                return;
            }
            let same_context = state.context.as_ref().is_some_and(|held| Arc::ptr_eq(held, &context));
            if !same_context {
                state.starting = false;
                return;
            }
            Self::next_samples(&mut state)
        };
        let Some(samples) = samples else {
            let arm = {
                let mut state = locked(&self.state);
                state.starting = false;
                state.epoch == epoch && state.stretcher.pending()
            };
            if arm {
                self.arm_starvation();
            }
            return;
        };
        if samples.is_empty() {
            let arm = {
                let mut state = locked(&self.state);
                state.starting = false;
                state.epoch == epoch && state.stretcher.pending()
            };
            if arm {
                self.arm_starvation();
            }
            return;
        }
        let buffer = context.create_buffer(1, samples.len(), 24_000);
        buffer.copy_from(&samples);
        let source = context.create_source();
        source.set_buffer(buffer);
        let slot = Arc::new(SourceBox(Arc::clone(&source)));
        let weak_player: Weak<PcmPlayer> = Arc::downgrade(&self);
        let weak_slot = Arc::downgrade(&slot);
        source.set_on_ended(Some(Box::new(move || {
            let Some(player) = weak_player.upgrade() else { return };
            let Some(slot) = weak_slot.upgrade() else { return };
            {
                let mut state = locked(&player.state);
                if state.epoch != epoch {
                    return;
                }
                if state.source.as_ref().is_some_and(|current| Arc::ptr_eq(current, &slot)) {
                    state.source = None;
                }
            }
            tokio_spawn(player.play_next());
        })));
        {
            let mut state = locked(&self.state);
            let same_context = state.context.as_ref().is_some_and(|held| Arc::ptr_eq(held, &context));
            if state.epoch != epoch || state.paused || !same_context {
                state.starting = false;
                source.disconnect();
                return;
            }
            state.source = Some(slot);
            state.starting = false;
        }
        source.start();
    }
}

// Trait view the controller depends on, so tests can wrap the real player and count calls.
/// The player seam used by [`AssistantLiveController`].
pub trait PcmPlayerPort: Send + Sync {
    /// See [`PcmPlayer::set_speed`].
    fn set_speed(&self, speed: f64);
    /// See [`PcmPlayer::idle`].
    fn idle(&self) -> bool;
    /// See [`PcmPlayer::barge_in_count`].
    fn barge_in_count(&self) -> usize;
    /// See [`PcmPlayer::end_of_reply`].
    fn end_of_reply(&self);
    /// See [`PcmPlayer::level`].
    fn level(&self) -> f64;
    /// See [`PcmPlayer::enqueue`].
    fn enqueue(&self, pcm: Vec<u8>);
    /// See [`PcmPlayer::pause_and_flush`].
    fn pause_and_flush(&self);
    /// See [`PcmPlayer::resume`].
    fn resume(&self);
    /// See [`PcmPlayer::flush`].
    fn flush(&self);
    /// See [`PcmPlayer::close`].
    fn close(&self) -> BoxFuture<()>;
    /// See [`PcmPlayer::prepare_output`].
    fn prepare_output(&self, device_id: String, signal: AbortSignal) -> BoxFuture<Result<(), String>>;
}

/// An owned handle to a [`PcmPlayer`] implementing the controller's player seam.
#[derive(Clone)]
pub struct PcmPlayerHandle(Arc<PcmPlayer>);

impl PcmPlayerHandle {
    /// Creates a handle over a context factory.
    pub fn new(create_context: Arc<dyn Fn() -> Arc<dyn PlaybackContextPort> + Send + Sync>) -> Self {
        Self(PcmPlayer::new(create_context))
    }

    /// The underlying player.
    pub fn player(&self) -> &Arc<PcmPlayer> {
        &self.0
    }
}

impl PcmPlayerPort for PcmPlayerHandle {
    fn set_speed(&self, speed: f64) {
        self.0.set_speed(speed);
    }
    fn idle(&self) -> bool {
        self.0.idle()
    }
    fn barge_in_count(&self) -> usize {
        self.0.barge_in_count()
    }
    fn end_of_reply(&self) {
        self.0.end_of_reply();
    }
    fn level(&self) -> f64 {
        self.0.level()
    }
    fn enqueue(&self, pcm: Vec<u8>) {
        self.0.enqueue(pcm);
    }
    fn pause_and_flush(&self) {
        self.0.pause_and_flush();
    }
    fn resume(&self) {
        self.0.resume();
    }
    fn flush(&self) {
        self.0.flush();
    }
    fn close(&self) -> BoxFuture<()> {
        let player = Arc::clone(&self.0);
        Box::pin(async move {
            player.close().await;
        })
    }
    fn prepare_output(&self, device_id: String, signal: AbortSignal) -> BoxFuture<Result<(), String>> {
        let player = Arc::clone(&self.0);
        Box::pin(async move { player.prepare_output(&device_id, &signal).await })
    }
}

pub(crate) fn tokio_spawn(future: BoxFuture<()>) {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(future);
    } else {
        std::thread::spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
            runtime.block_on(future);
        });
    }
}

// ---------------------------------------------------------------------------------------------
// The controller.

/// `AssistantLiveApi`-backed transport for the session bus.
struct ApiTransport {
    api: Arc<dyn AssistantLiveApi>,
}

impl LiveSessionTransport for ApiTransport {
    fn tool_result(&self, session_id: String, request_id: String, response: LiveRendererToolResult) -> BoxFuture<bool> {
        self.api.tool_result(session_id, request_id, response)
    }
    fn note(&self, session_id: String, text: String, options: LiveNoteOptions) -> BoxFuture<bool> {
        self.api.note(session_id, text, options)
    }
}

#[derive(Clone)]
struct PendingUtterance {
    started_at: u64,
    text: String,
    over_reply: bool,
}

struct CaptureClock {
    context: Arc<dyn CaptureContextPort>,
    latency: f64,
}

struct MediaCleanupRecord {
    generation: u64,
    session_id: String,
    cleanup: Arc<dyn Fn() -> BoxFuture<()> + Send + Sync>,
}

struct ScreenPump {
    session_id: String,
    source: Arc<dyn DisplayFrameSourcePort>,
}

struct ControllerState {
    mounted: bool,
    session_id: Option<String>,
    operation_generation: u64,
    operation_in_flight: bool,
    availability_generation: u64,
    media_generation: u64,
    microphone_level: f64,
    microphone_level_frame: u64,
    setup_abort: Option<AbortController>,
    media_cleanup: Option<MediaCleanupRecord>,
    screen_stream: Option<Arc<dyn DisplayMediaStream>>,
    screen_binding: Option<String>,
    screen_picker_generation: u64,
    screen_finish: Option<Arc<dyn Fn(Option<DisplayCaptureStopReason>) + Send + Sync>>,
    screen_pump: Option<ScreenPump>,
    player: Arc<dyn PcmPlayerPort>,
    caption_id: u64,
    pending_utterance: Option<PendingUtterance>,
    utterance_started_at: Option<u64>,
    speech_onsets: LiveSpeechOnsets,
    capture_clock: Option<CaptureClock>,
    live_reply_open: bool,
    utterance_quiet_timer: u64,
    computer_use_generation: u64,
    snapshot: AssistantLiveSnapshot,
    availability_checked_for: Option<u64>,
    setup_open: bool,
    microphone: bool,
    microphone_active: bool,
    microphone_muted: bool,
    microphone_permission: AssistantLiveMicrophonePermission,
    busy: bool,
    captions: Vec<AssistantLiveCaption>,
    error: Option<String>,
    reconnect_required: bool,
    computer_use_status: Option<ComputerUseStatus>,
    computer_use_enabled: bool,
    computer_use_acting: bool,
    computer_use_busy: bool,
    computer_use_error: Option<String>,
    audible_session: Option<String>,
    received_audio_session: Option<String>,
    screen_source_label: Option<String>,
    screen_active: bool,
    screen_busy: bool,
    screen_error: Option<String>,
    screen_source_choices: Option<Vec<LiveDisplaySourceSummary>>,
    screen_pick_resolver: Option<tokio::sync::oneshot::Sender<Option<String>>>,
    setup_completed: bool,
    deferred_open: bool,
    audio_send_in_flight: Option<Arc<AtomicUsize>>,
    availability_refresh_ready: bool,
    availability_refresh_token: u64,
    setup_abort_seq: u64,
}

struct Inner {
    deps: AssistantLiveDependencies,
    state: Mutex<ControllerState>,
    unsubscribe: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

/// The production Aiden Live controller (port of `useAssistantLiveWithDependencies`).
#[derive(Clone)]
pub struct AssistantLiveController {
    inner: Arc<Inner>,
}

fn initial_snapshot() -> AssistantLiveSnapshot {
    AssistantLiveSnapshot {
        available: false,
        reason: "live_model_unverified".to_owned(),
        model: None,
        screen_share_allowed: None,
        session_id: None,
        state: "idle".to_owned(),
    }
}

fn active_snapshot(snapshot: &AssistantLiveSnapshot) -> bool {
    snapshot.session_id.is_some() && !matches!(snapshot.state.as_str(), "idle" | "closed" | "failed" | "disconnected")
}

impl AssistantLiveController {
    /// Creates the controller and starts its mount effects.
    pub fn new(deps: AssistantLiveDependencies) -> Self {
        let bus = deps.session_bus.clone();
        let deps_ready = deps.availability_refresh_ready;
        let deps_token = deps.availability_refresh_token;
        let onsets = LiveSpeechOnsets::new({
            let bus = bus.clone();
            move || bus.begin_voice_input()
        });
        // The fence listener is installed after construction so it can read the capture clock.
        let player = (deps.create_player)();
        let setup_completed = deps.setup_completed;
        let state = ControllerState {
            mounted: true,
            session_id: None,
            operation_generation: 0,
            operation_in_flight: false,
            availability_generation: 0,
            media_generation: 0,
            microphone_level: 0.0,
            microphone_level_frame: 0,
            setup_abort: None,
            media_cleanup: None,
            screen_stream: None,
            screen_binding: None,
            screen_picker_generation: 0,
            screen_finish: None,
            screen_pump: None,
            player,
            caption_id: 0,
            pending_utterance: None,
            utterance_started_at: None,
            speech_onsets: onsets,
            capture_clock: None,
            live_reply_open: false,
            utterance_quiet_timer: 0,
            computer_use_generation: 0,
            snapshot: initial_snapshot(),
            availability_checked_for: None,
            setup_open: false,
            microphone: true,
            microphone_active: false,
            microphone_muted: false,
            microphone_permission: AssistantLiveMicrophonePermission::Checking,
            busy: false,
            captions: Vec::new(),
            error: None,
            reconnect_required: false,
            computer_use_status: None,
            computer_use_enabled: false,
            computer_use_acting: false,
            computer_use_busy: false,
            computer_use_error: None,
            audible_session: None,
            received_audio_session: None,
            screen_source_label: None,
            screen_active: false,
            screen_busy: false,
            screen_error: None,
            screen_source_choices: None,
            screen_pick_resolver: None,
            setup_completed,
            deferred_open: false,
            audio_send_in_flight: None,
            availability_refresh_ready: deps_ready,
            availability_refresh_token: deps_token,
            setup_abort_seq: 0,
        };
        let inner = Arc::new(Inner { deps, state: Mutex::new(state), unsubscribe: Mutex::new(None) });
        let controller = Self { inner };
        controller.mount_effects();
        controller
    }

    fn spawn(&self, future: BoxFuture<()>) {
        if let Some(spawn) = &self.inner.deps.spawn {
            spawn(future);
        } else {
            tokio_spawn(future);
        }
    }

    fn lock_state(&self) -> MutexGuard<'_, ControllerState> {
        locked(&self.inner.state)
    }

    fn read<R>(&self, f: impl FnOnce(&ControllerState) -> R) -> R {
        f(&self.lock_state())
    }

    fn update<R>(&self, f: impl FnOnce(&mut ControllerState) -> R) -> R {
        f(&mut self.lock_state())
    }

    fn platform(&self) -> Option<&str> {
        self.inner.deps.platform.as_deref()
    }

    fn availability_checked_value(&self, state: &ControllerState) -> bool {
        let deps = &self.inner.deps;
        !deps.gemini_live
            || (state.availability_refresh_ready
                && state.availability_checked_for == Some(state.availability_refresh_token))
    }

    fn mount_effects(&self) {
        // Fence listener: read the capture clock when a fence is taken.
        let weak = Arc::downgrade(&self.inner);
        self.inner.deps.session_bus.on_voice_input_fence(move |fence| {
            let Some(inner) = weak.upgrade() else { return };
            let controller = AssistantLiveController { inner };
            // One lock for the whole fence: a microphone packet that lands in between must reach this
            // tracker, not a stand-in, or speech from before the fence could answer an approval.
            let mut state = controller.lock_state();
            let clock = state.capture_clock.as_ref().map(|clock| clock.context.current_time() + clock.latency);
            state.speech_onsets.fenced(fence, clock);
        });

        if !self.inner.deps.gemini_live {
            self.update(|state| {
                state.availability_checked_for = None;
                state.microphone_permission = AssistantLiveMicrophonePermission::Checking;
                state.computer_use_status = None;
            });
            return;
        }
        // Event subscription.
        let weak = Arc::downgrade(&self.inner);
        let unsubscribe = self.inner.deps.api.subscribe(Arc::new(move |event| {
            let Some(inner) = weak.upgrade() else { return };
            AssistantLiveController { inner }.accept_event(event);
        }));
        *locked(&self.inner.unsubscribe) = Some(unsubscribe);

        // Availability check.
        self.check_availability();
        // Microphone permission check.
        self.check_microphone_permission();
        // Computer Use readiness.
        self.check_computer_use();
        // Screen picker re-arms on mount.
        self.update(|state| state.screen_busy = false);
    }

    fn check_availability(&self) {
        let generation = self.update(|state| {
            state.availability_generation += 1;
            state.availability_checked_for = None;
            state.availability_generation
        });
        let (ready, settled_for) =
            self.read(|state| (state.availability_refresh_ready, state.availability_refresh_token));
        if !ready {
            return;
        }
        let api = Arc::clone(&self.inner.deps.api);
        let weak = Arc::downgrade(&self.inner);
        self.spawn(Box::pin(async move {
            let result = api.status().await;
            let Some(inner) = weak.upgrade() else { return };
            let controller = AssistantLiveController { inner };
            // One lock for the check and the write: a session that starts in between keeps its snapshot.
            let mut state = controller.lock_state();
            if !state.mounted || state.availability_generation != generation {
                return;
            }
            if let Ok(next) = result
                && !state.operation_in_flight
            {
                state.snapshot = next;
            }
            state.availability_checked_for = Some(settled_for);
            drop(state);
            controller.try_deferred_open();
        }));
    }

    fn check_microphone_permission(&self) {
        self.update(|state| state.microphone_permission = AssistantLiveMicrophonePermission::Checking);
        let status = Arc::clone(&self.inner.deps.get_microphone_status);
        let platform = self.inner.deps.platform.clone();
        let weak = Arc::downgrade(&self.inner);
        self.spawn(Box::pin(async move {
            let result = status().await;
            let Some(inner) = weak.upgrade() else { return };
            let controller = AssistantLiveController { inner };
            let permission = match result {
                Ok(status) => normalize_microphone_permission(&status, platform.as_deref()),
                Err(_) => AssistantLiveMicrophonePermission::Unavailable,
            };
            {
                let mut state = controller.lock_state();
                if !state.mounted {
                    return;
                }
                state.microphone_permission = permission;
            }
            controller.try_deferred_open();
        }));
    }

    fn check_computer_use(&self) {
        let generation = self.update(|state| {
            state.computer_use_generation += 1;
            state.computer_use_enabled = false;
            state.computer_use_error = None;
            state.computer_use_generation
        });
        if !self.inner.deps.gemini_live {
            self.update(|state| state.computer_use_status = None);
            return;
        }
        let cu = Arc::clone(&self.inner.deps.computer_use);
        let weak = Arc::downgrade(&self.inner);
        self.spawn(Box::pin(async move {
            let result = cu.status().await;
            let Some(inner) = weak.upgrade() else { return };
            let controller = AssistantLiveController { inner };
            let mut state = controller.lock_state();
            if !state.mounted || state.computer_use_generation != generation {
                return;
            }
            match result {
                Ok(status) => {
                    state.computer_use_enabled = status.ready;
                    state.computer_use_status = Some(status);
                }
                Err(_) => {
                    state.computer_use_status = None;
                    state.computer_use_enabled = false;
                    state.computer_use_error =
                        Some("Aiden could not check Computer Use readiness. Try again.".to_owned());
                }
            }
        }));
    }

    /// `refreshAvailability`: starts a fresh status check when the provider state settled.
    /// The returned future is not awaited by the caller; the status result lands asynchronously.
    pub fn refresh_availability(&self) {
        if !self.inner.deps.gemini_live {
            self.update(|state| state.availability_checked_for = None);
            return;
        }
        self.update(|state| {
            state.availability_generation += 1;
            state.availability_checked_for = None;
            state.availability_refresh_token = state.availability_refresh_token.saturating_add(1);
        });
        self.check_availability();
    }

    /// The provider query is fetching or settled; mirrors the React dependency change.
    pub fn set_availability_refresh_ready(&self, ready: bool, token: u64) {
        if !self.inner.deps.gemini_live {
            return;
        }
        self.update(|state| {
            state.availability_refresh_ready = ready;
            state.availability_refresh_token = token;
            state.availability_generation += 1;
            state.availability_checked_for = None;
        });
        if ready {
            self.check_availability();
        }
    }

    /// `requestOpen`: the composer/dock press. Queues a deferred launch until readiness settles.
    pub fn request_open(&self) {
        self.update(|state| state.deferred_open = true);
        self.try_deferred_open();
    }

    fn try_deferred_open(&self) {
        let action = {
            let mut state = self.lock_state();
            if !state.deferred_open || !state.mounted {
                return;
            }
            let availability_checked = self.availability_checked_value(&state);
            let readiness_settled = !state.setup_completed
                || (availability_checked && state.microphone_permission != AssistantLiveMicrophonePermission::Checking);
            if !readiness_settled {
                return;
            }
            state.deferred_open = false;
            if !state.setup_completed {
                state.setup_open = true;
                return;
            }
            let setup_complete =
                state.snapshot.available && state.microphone_permission == AssistantLiveMicrophonePermission::Granted;
            if setup_complete {
                None
            } else if state.snapshot.available {
                Some("geminiLive")
            } else {
                Some("providers")
            }
        };
        if let Some(section) = action {
            if let Some(open) = &self.inner.deps.open_settings {
                open(section);
            }
        } else {
            let controller = self.clone();
            self.spawn(Box::pin(async move {
                controller.start().await;
            }));
        }
    }

    // -----------------------------------------------------------------------------------------
    // Read accessors.

    /// The full view for the window.
    pub fn view(&self) -> AssistantLiveView {
        let state = self.lock_state();
        let deps = &self.inner.deps;
        let snapshot = &state.snapshot;
        let availability_detail = assistant_live_availability_detail(snapshot);
        let microphone_permission_ready = matches!(
            state.microphone_permission,
            AssistantLiveMicrophonePermission::Granted | AssistantLiveMicrophonePermission::NotDetermined
        );
        let microphone_permission_detail =
            assistant_live_microphone_permission_detail(state.microphone_permission, deps.platform.as_deref());
        let active = state.session_id.is_some() && active_snapshot(snapshot);
        let computer_use_status = state.computer_use_status.as_ref();
        AssistantLiveView {
            visible: deps.gemini_live,
            available: snapshot.available,
            availability_checked: self.availability_checked_value(&state),
            availability_detail: availability_detail.clone(),
            active,
            setup_open: state.setup_open,
            busy: state.busy,
            microphone: state.microphone,
            microphone_active: state.microphone_active,
            microphone_level: state.microphone_level,
            microphone_muted: state.microphone_muted,
            microphone_permission: state.microphone_permission,
            microphone_permission_ready,
            microphone_permission_detail: microphone_permission_detail.clone(),
            model: snapshot.model.clone(),
            state: snapshot.state.clone(),
            captions: state.captions.clone(),
            error: state.error.clone(),
            reconnect_required: state.reconnect_required,
            start_blocked_reason: deps.ordinary_busy_reason.clone().or_else(|| {
                if !snapshot.available {
                    Some(availability_detail.clone())
                } else if !microphone_permission_ready {
                    Some(microphone_permission_detail.clone())
                } else {
                    None
                }
            }),
            computer_use_enabled: state.computer_use_enabled,
            computer_use_acting: state.computer_use_acting,
            computer_use_offered: computer_use_status
                .map(|s| !matches!(s.state, aiden_computer_use::platform::ComputerUseState::Unsupported))
                .unwrap_or(true),
            computer_use_ready: computer_use_status.is_some_and(|status| status.ready),
            computer_use_busy: state.computer_use_busy,
            computer_use_detail: computer_use_status
                .map(|status| status.detail.clone())
                .unwrap_or_else(|| "Checking global Computer Use readiness…".to_owned()),
            computer_use_permissions: computer_use_status.map(|status| status.permissions.clone()),
            computer_use_error: state.computer_use_error.clone(),
            screen_share_available: snapshot.screen_share_allowed == Some(true),
            screen_source_label: state.screen_source_label.clone(),
            screen_active: state.screen_active,
            screen_busy: state.screen_busy,
            screen_error: state.screen_error.clone(),
            screen_source_choices: state.screen_source_choices.clone(),
            setup_complete: snapshot.available
                && state.microphone_permission == AssistantLiveMicrophonePermission::Granted,
        }
    }

    /// Visible (`geminiLive`).
    pub fn visible(&self) -> bool {
        self.inner.deps.gemini_live
    }
    /// Availability.
    pub fn available(&self) -> bool {
        self.read(|s| s.snapshot.available)
    }
    /// Availability checked.
    pub fn availability_checked(&self) -> bool {
        self.read(|state| self.availability_checked_value(state))
    }
    /// Availability detail.
    pub fn availability_detail(&self) -> String {
        self.read(|s| assistant_live_availability_detail(&s.snapshot))
    }
    /// Active.
    pub fn active(&self) -> bool {
        self.read(|s| s.session_id.is_some() && active_snapshot(&s.snapshot))
    }
    /// Setup dialog open.
    pub fn setup_open(&self) -> bool {
        self.read(|s| s.setup_open)
    }
    /// Busy.
    pub fn busy(&self) -> bool {
        self.read(|s| s.busy)
    }
    /// Microphone wanted.
    pub fn microphone(&self) -> bool {
        self.read(|s| s.microphone)
    }
    /// Microphone capturing.
    pub fn microphone_active(&self) -> bool {
        self.read(|s| s.microphone_active)
    }
    /// Microphone level.
    pub fn microphone_level(&self) -> f64 {
        self.read(|s| s.microphone_level)
    }
    /// Microphone muted.
    pub fn microphone_muted(&self) -> bool {
        self.read(|s| s.microphone_muted)
    }
    /// Permission.
    pub fn microphone_permission(&self) -> AssistantLiveMicrophonePermission {
        self.read(|s| s.microphone_permission)
    }
    /// Permission ready.
    pub fn microphone_permission_ready(&self) -> bool {
        matches!(
            self.microphone_permission(),
            AssistantLiveMicrophonePermission::Granted | AssistantLiveMicrophonePermission::NotDetermined
        )
    }
    /// Permission detail.
    pub fn microphone_permission_detail(&self) -> String {
        assistant_live_microphone_permission_detail(self.microphone_permission(), self.platform())
    }
    /// Approved model.
    pub fn model(&self) -> Option<String> {
        self.read(|s| s.snapshot.model.clone())
    }
    /// State.
    pub fn state(&self) -> String {
        self.read(|s| s.snapshot.state.clone())
    }
    /// Captions.
    pub fn captions(&self) -> Vec<AssistantLiveCaption> {
        self.read(|s| s.captions.clone())
    }
    /// Error.
    pub fn error(&self) -> Option<String> {
        self.read(|s| s.error.clone())
    }
    /// Reconnect required.
    pub fn reconnect_required(&self) -> bool {
        self.read(|s| s.reconnect_required)
    }
    /// Why Start is blocked.
    pub fn start_blocked_reason(&self) -> Option<String> {
        self.view().start_blocked_reason
    }
    /// Computer Use enabled.
    pub fn computer_use_enabled(&self) -> bool {
        self.read(|s| s.computer_use_enabled)
    }
    /// Computer Use acting.
    pub fn computer_use_acting(&self) -> bool {
        self.read(|s| s.computer_use_acting)
    }
    /// Computer Use offered.
    pub fn computer_use_offered(&self) -> bool {
        self.read(|s| {
            !s.computer_use_status.as_ref().is_some_and(|status| {
                matches!(status.state, aiden_computer_use::platform::ComputerUseState::Unsupported)
            })
        })
    }
    /// Computer Use ready.
    pub fn computer_use_ready(&self) -> bool {
        self.read(|s| s.computer_use_status.as_ref().is_some_and(|status| status.ready))
    }
    /// Computer Use busy.
    pub fn computer_use_busy(&self) -> bool {
        self.read(|s| s.computer_use_busy)
    }
    /// Computer Use detail.
    pub fn computer_use_detail(&self) -> String {
        self.read(|s| {
            s.computer_use_status
                .as_ref()
                .map(|status| status.detail.clone())
                .unwrap_or_else(|| "Checking global Computer Use readiness…".to_owned())
        })
    }
    /// Computer Use error.
    pub fn computer_use_error(&self) -> Option<String> {
        self.read(|s| s.computer_use_error.clone())
    }
    /// Screen share available.
    pub fn screen_share_available(&self) -> bool {
        self.read(|s| s.snapshot.screen_share_allowed == Some(true))
    }
    /// Screen source label.
    pub fn screen_source_label(&self) -> Option<String> {
        self.read(|s| s.screen_source_label.clone())
    }
    /// Screen active.
    pub fn screen_active(&self) -> bool {
        self.read(|s| s.screen_active)
    }
    /// Screen busy.
    pub fn screen_busy(&self) -> bool {
        self.read(|s| s.screen_busy)
    }
    /// Screen error.
    pub fn screen_error(&self) -> Option<String> {
        self.read(|s| s.screen_error.clone())
    }
    /// Picker choices.
    pub fn screen_source_choices(&self) -> Option<Vec<LiveDisplaySourceSummary>> {
        self.read(|s| s.screen_source_choices.clone())
    }
    /// Setup complete.
    pub fn setup_complete(&self) -> bool {
        self.view().setup_complete
    }
    /// Loudness of Live's voice now.
    pub fn output_level(&self) -> f64 {
        self.read(|s| s.player.level())
    }
    /// Playback idle and barge-in count.
    pub fn playback_state(&self) -> (bool, usize) {
        self.read(|s| (s.player.idle(), s.player.barge_in_count()))
    }
    /// Pitch-preserving speaking speed for replies.
    pub fn set_playback_speed(&self, speed: f64) {
        self.read(|s| s.player.set_speed(speed));
    }

    // -----------------------------------------------------------------------------------------
    // User actions.

    /// Marks the one-time setup complete so later presses start directly.
    pub fn mark_setup_completed(&self) {
        let mut state = self.lock_state();
        state.setup_completed = true;
        drop(state);
        self.try_deferred_open();
    }

    /// `setMicrophone`.
    pub fn set_microphone(&self, enabled: bool) {
        self.update(|state| state.microphone = enabled);
        self.try_deferred_open();
    }

    /// `setMicrophoneMuted`.
    pub fn set_microphone_muted(&self, muted: bool) {
        self.update(|state| state.microphone_muted = muted);
    }

    /// `setComputerUse`.
    pub async fn set_computer_use(&self, enabled: bool) {
        let (busy, ready) =
            self.read(|s| (s.computer_use_busy, s.computer_use_status.as_ref().is_some_and(|status| status.ready)));
        if busy || (enabled && !ready) {
            return;
        }
        self.update(|state| {
            state.computer_use_error = None;
            state.computer_use_enabled = enabled;
        });
    }

    /// `requestMicrophonePermission`.
    pub async fn request_microphone_permission(&self) -> bool {
        self.update(|state| state.error = None);
        let result = (self.inner.deps.ask_for_microphone)().await;
        match result {
            Ok(granted) => {
                let mut state = self.lock_state();
                if state.mounted {
                    state.microphone_permission = if granted {
                        AssistantLiveMicrophonePermission::Granted
                    } else {
                        AssistantLiveMicrophonePermission::Denied
                    };
                }
                drop(state);
                self.try_deferred_open();
                granted
            }
            Err(_) => {
                let mut state = self.lock_state();
                if state.mounted {
                    state.microphone_permission = AssistantLiveMicrophonePermission::Unavailable;
                }
                false
            }
        }
    }

    /// `prepareComputerUse`.
    pub async fn prepare_computer_use(&self) {
        let busy = self.read(|s| s.computer_use_busy);
        if busy {
            return;
        }
        self.update(|state| {
            state.computer_use_busy = true;
            state.computer_use_error = None;
        });
        let result: Result<ComputerUseStatus, String> = async {
            let cu = Arc::clone(&self.inner.deps.computer_use);
            let mut status = self.read(|s| s.computer_use_status.clone());
            if !status.as_ref().is_some_and(|status| status.enabled) {
                let Some(set) = cu.set_enabled() else {
                    return Err("Computer Use setup is unavailable.".to_owned());
                };
                status = Some(set.await?);
            }
            let Some(mut current) = status else {
                return Err("Computer Use setup is unavailable.".to_owned());
            };
            if !current.ready && current.can_request_permissions {
                let Some(request) = cu.request_permissions() else {
                    return Err("macOS permission setup is unavailable.".to_owned());
                };
                current = request.await?;
            }
            Ok(current)
        }
        .await;
        match result {
            Ok(status) => {
                let mut state = self.lock_state();
                if !state.mounted {
                    state.computer_use_busy = false;
                    return;
                }
                if !status.ready {
                    let detail = status.detail.clone();
                    state.computer_use_status = Some(status);
                    state.computer_use_error = Some(detail);
                } else {
                    state.computer_use_status = Some(status);
                    state.computer_use_enabled = true;
                }
            }
            Err(message) => {
                let mut state = self.lock_state();
                if state.mounted {
                    state.computer_use_error = Some(message);
                }
            }
        }
        let mut state = self.lock_state();
        if state.mounted {
            state.computer_use_busy = false;
        }
    }

    /// `setSetupOpen`.
    pub async fn set_setup_open(&self, open: bool) {
        let busy = self.read(|s| s.busy);
        if !open && busy {
            self.cancel_setup().await;
            return;
        }
        self.update(|state| state.setup_open = open);
        if !open && self.read(|state| state.session_id.is_none()) {
            self.release_screen();
        }
    }

    /// `pickScreenSource`.
    pub fn pick_screen_source(&self, source_id: Option<String>) {
        let sender = self.update(|state| {
            state.screen_source_choices = None;
            state.screen_pick_resolver.take()
        });
        if let Some(sender) = sender {
            drop(sender.send(source_id));
        }
    }

    /// `releaseScreen`.
    pub fn release_screen(&self) {
        self.stop_screen_capture();
        self.release_display_authority();
    }

    // -----------------------------------------------------------------------------------------
    // Screen.

    fn stop_screen_capture(&self) {
        let (pump, finish) = {
            let mut state = self.lock_state();
            let pump = state.screen_pump.take();
            let finish = state.screen_finish.take();
            state.screen_stream = None;
            if state.mounted {
                state.screen_active = false;
                state.screen_source_label = None;
            }
            (pump, finish)
        };
        if let Some(pump) = pump {
            pump.source.stop();
        }
        if let Some(finish) = finish {
            finish(Some(DisplayCaptureStopReason::Stopped));
        }
    }

    fn release_display_authority(&self) {
        let (sender, binding) = {
            let mut state = self.lock_state();
            state.screen_picker_generation += 1;
            let sender = state.screen_pick_resolver.take();
            if state.mounted {
                state.screen_source_choices = None;
            }
            let binding = state.screen_binding.take();
            if state.mounted {
                state.screen_busy = false;
            }
            (sender, binding)
        };
        if let Some(sender) = sender {
            drop(sender.send(None));
        }
        if let Some(binding_id) = binding {
            let api = Arc::clone(&self.inner.deps.api);
            self.spawn(Box::pin(async move {
                drop(api.release_display(binding_id).await);
            }));
        }
    }

    /// `chooseScreenSource`.
    pub async fn choose_screen_source(&self) {
        let (screen_busy, busy, active, allowed) = self.read(|s| {
            (
                s.screen_busy,
                s.busy,
                s.session_id.is_some() && active_snapshot(&s.snapshot),
                s.snapshot.screen_share_allowed == Some(true),
            )
        });
        if screen_busy
            || busy
            || active
            || !allowed
            || self.inner.deps.get_display_media.is_none()
            || !self.inner.deps.api.supports_bind_display()
        {
            return;
        }
        let generation = self.update(|state| {
            state.screen_picker_generation += 1;
            state.screen_busy = true;
            state.screen_error = None;
            state.screen_picker_generation
        });
        let binding = self.choose_screen_source_inner(generation).await;
        if let Err(error) = binding {
            // A cancelled picker keeps any previously chosen source; only a failed first pick
            // releases this document's binding authority.
            let binding_id = self.update(|state| {
                let release = if state.screen_picker_generation == generation && state.screen_stream.is_none() {
                    match (&state.screen_binding, &error.binding) {
                        (Some(current), Some(binding)) if current == binding => state.screen_binding.take(),
                        _ => None,
                    }
                } else {
                    None
                };
                if state.mounted {
                    let message = assistant_live_screen_error(&error.error);
                    state.screen_error = if message.is_empty() { None } else { Some(message) };
                }
                release
            });
            if let Some(binding_id) = binding_id {
                let api = Arc::clone(&self.inner.deps.api);
                self.spawn(Box::pin(async move {
                    drop(api.release_display(binding_id).await);
                }));
            }
        }
        let mut state = self.lock_state();
        if state.mounted && state.screen_picker_generation == generation {
            state.screen_busy = false;
        }
    }

    async fn choose_screen_source_inner(&self, generation: u64) -> Result<(), ChooseScreenError> {
        let api = Arc::clone(&self.inner.deps.api);
        let listing = api.display_sources().await.unwrap_or(LiveDisplaySources::Unavailable);
        if !self.read(|state| state.mounted && state.screen_picker_generation == generation) {
            return Ok(());
        }
        let mut source_id: Option<String> = None;
        if let LiveDisplaySources::List(sources) = listing {
            if sources.is_empty() {
                return Err(ChooseScreenError {
                    error: AssistantLiveError::Message("Aiden couldn’t find a screen or window to share.".to_owned()),
                    binding: None,
                });
            }
            if let Some(previous) = self.update(|state| state.screen_pick_resolver.take()) {
                drop(previous.send(None));
            }
            let (sender, receiver) = tokio::sync::oneshot::channel();
            self.update(|state| {
                state.screen_pick_resolver = Some(sender);
                state.screen_source_choices = Some(sources.clone());
            });
            let picked = receiver.await.unwrap_or(None);
            if !self.read(|state| state.mounted && state.screen_picker_generation == generation) {
                return Ok(());
            }
            let Some(picked) = picked else { return Ok(()) };
            if !sources.iter().any(|source| source.id == picked) {
                return Ok(());
            }
            source_id = Some(picked);
        }
        let binding_id = api
            .bind_display(source_id)
            .await
            .map_err(|error| ChooseScreenError { error: AssistantLiveError::Message(error), binding: None })?;
        let Some(binding_id) = binding_id else {
            return Err(ChooseScreenError {
                error: AssistantLiveError::Message("Screen sharing is unavailable for this window.".to_owned()),
                binding: None,
            });
        };
        if !self.read(|state| state.mounted && state.screen_picker_generation == generation) {
            let api = Arc::clone(&self.inner.deps.api);
            self.spawn(Box::pin(async move {
                drop(api.release_display(binding_id).await);
            }));
            return Ok(());
        }
        self.update(|state| state.screen_binding = Some(binding_id.clone()));
        let Some(get_display) = self.inner.deps.get_display_media.clone() else {
            return Ok(());
        };
        let stream = match get_display().await {
            Ok(stream) => stream,
            Err(error) => {
                return Err(ChooseScreenError { error, binding: Some(binding_id) });
            }
        };
        let keep = self
            .read(|state| state.mounted && state.screen_picker_generation == generation && state.session_id.is_none());
        if !keep {
            for track in stream.get_tracks() {
                track.stop();
            }
            let release = self.update(|state| {
                if state.screen_binding.as_deref() == Some(binding_id.as_str()) {
                    state.screen_binding.take()
                } else {
                    None
                }
            });
            if let Some(binding_id) = release {
                let api = Arc::clone(&self.inner.deps.api);
                self.spawn(Box::pin(async move {
                    drop(api.release_display(binding_id).await);
                }));
            }
            return Ok(());
        }
        self.stop_screen_capture();
        self.update(|state| state.screen_stream = Some(Arc::clone(&stream)));
        let weak = Arc::downgrade(&self.inner);
        let finish = {
            let weak = weak.clone();
            bind_display_capture_lifecycle(
                stream.as_ref(),
                None,
                Arc::new(move |reason| {
                    let Some(inner) = weak.upgrade() else { return };
                    let controller = AssistantLiveController { inner };
                    controller.stop_screen_capture();
                    if reason == DisplayCaptureStopReason::Ended {
                        let stopper = controller.clone();
                        controller.spawn(Box::pin(async move {
                            stopper.stop().await;
                        }));
                    }
                }),
            )
        };
        let survived =
            self.read(|state| state.screen_stream.as_ref().is_some_and(|current| Arc::ptr_eq(current, &stream)));
        if !survived {
            return Ok(());
        }
        let label = stream
            .get_tracks()
            .first()
            .and_then(|track| track.label())
            .map(|label| label.trim().to_owned())
            .filter(|label| !label.is_empty())
            .unwrap_or_else(|| "screen".to_owned());
        self.update(|state| {
            state.screen_finish = Some(finish);
            if state.mounted {
                state.screen_source_label = Some(label);
            }
        });
        Ok(())
    }

    async fn start_screen_share(&self, session_id: &str, signal: AbortSignal) {
        let stream = self.read(|state| state.screen_stream.clone());
        let Some(stream) = stream else { return };
        let is_current = || {
            let state = self.lock_state();
            state.mounted && !signal.is_aborted() && state.session_id.as_deref() == Some(session_id)
        };
        if !is_current() {
            return;
        }
        let (Some(factory), true) =
            (self.inner.deps.create_display_frame_source.clone(), self.inner.deps.api.supports_send_frame())
        else {
            self.release_screen();
            return;
        };
        let source = match factory(stream).await {
            Ok(source) => source,
            Err(_) => {
                self.release_screen();
                return;
            }
        };
        if !is_current() {
            source.stop();
            return;
        }
        let in_flight = Arc::new(AtomicBool::new(false));
        let send_once = {
            let controller = self.clone();
            let source = Arc::clone(&source);
            let session_id = session_id.to_owned();
            let in_flight = Arc::clone(&in_flight);
            Arc::new(move || {
                let controller = controller.clone();
                let source = Arc::clone(&source);
                let session_id = session_id.clone();
                let in_flight = Arc::clone(&in_flight);
                async move {
                    if in_flight.swap(true, Ordering::SeqCst) {
                        return;
                    }
                    let current = {
                        let state = controller.lock_state();
                        state.mounted && state.session_id.as_deref() == Some(session_id.as_str())
                    };
                    if current && let Ok(Some(frame)) = source.capture().await {
                        let still_current = {
                            let state = controller.lock_state();
                            state.mounted && state.session_id.as_deref() == Some(session_id.as_str())
                        };
                        if still_current {
                            let admitted =
                                controller.inner.deps.api.send_frame(session_id.clone(), frame).await.unwrap_or(false);
                            let still_current = {
                                let state = controller.lock_state();
                                state.mounted && state.session_id.as_deref() == Some(session_id.as_str())
                            };
                            if !admitted && still_current {
                                controller.release_screen();
                            }
                        }
                    }
                    in_flight.store(false, Ordering::SeqCst);
                }
            })
        };
        // Mirror the hook: install the pump and mark the screen active before the first frame
        // goes, so a rejected first frame's releaseScreen() stops this exact source.
        self.update(|state| {
            state.screen_pump = Some(ScreenPump { session_id: session_id.to_owned(), source: Arc::clone(&source) });
            state.screen_active = true;
        });
        let send_once_loop = Arc::clone(&send_once);
        let source_stop = Arc::clone(&source);
        let weak = Arc::downgrade(&self.inner);
        let session_loop = session_id.to_owned();
        self.spawn(Box::pin(async move {
            send_once_loop().await;
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(u64::from(GEMINI_LIVE_FRAME_INTERVAL_MS))).await;
                let Some(inner) = weak.upgrade() else { return };
                let controller = AssistantLiveController { inner };
                let alive = {
                    let state = controller.lock_state();
                    state.mounted
                        && state.session_id.as_deref() == Some(session_loop.as_str())
                        && state.screen_pump.as_ref().is_some_and(|pump| {
                            Arc::ptr_eq(&pump.source, &source_stop) && pump.session_id == session_loop
                        })
                };
                if !alive {
                    break;
                }
                send_once_loop().await;
            }
        }));
    }

    // -----------------------------------------------------------------------------------------
    // Start / stop.

    /// `start`.
    pub async fn start(&self) {
        let view = self.view();
        if view.busy
            || view.screen_busy
            || self.inner.deps.ordinary_busy_reason.is_some()
            || !view.available
            || !matches!(
                view.microphone_permission,
                AssistantLiveMicrophonePermission::Granted | AssistantLiveMicrophonePermission::NotDetermined
            )
            || !view.microphone
        {
            return;
        }
        let generation = {
            // The view above is a snapshot; a second press on another worker may have started since.
            let mut state = self.lock_state();
            if state.busy || state.screen_busy || !state.mounted {
                return;
            }
            // That other press may even have finished. Starting over it would cut off the session.
            if state.microphone_active && active_snapshot(&state.snapshot) {
                return;
            }
            state.busy = true;
            state.availability_generation += 1;
            state.operation_in_flight = true;
            state.operation_generation += 1;
            state.operation_generation
        };
        let (setup_abort, abort_seq) = {
            let mut state = self.lock_state();
            if let Some(previous) = state.setup_abort.take() {
                previous.abort();
            }
            let abort = AbortController::new();
            state.setup_abort = Some(abort.clone());
            state.setup_abort_seq += 1;
            let seq = state.setup_abort_seq;
            (abort, seq)
        };
        {
            let mut state = self.lock_state();
            state.error = None;
            state.reconnect_required = false;
            state.captions.clear();
            state.pending_utterance = None;
            state.utterance_started_at = None;
            state.live_reply_open = false;
            state.computer_use_acting = false;
            state.microphone_muted = false;
        }
        let result: Result<(), AssistantLiveError> = async {
            if let Some(prepare) = self.inner.deps.prepare_audio_session.clone() {
                prepare(setup_abort.signal()).await?;
                if setup_abort.signal().is_aborted() || !self.read(|state| state.mounted) {
                    return Ok(());
                }
                if self.read(|state| state.operation_generation != generation) {
                    return Ok(());
                }
            }
            let computer_use_enabled = self.read(|state| state.computer_use_enabled);
            let computer_use_authorization = if computer_use_enabled {
                match self.inner.deps.api.authorize_computer_use() {
                    Some(authorize) => {
                        let authorization = authorize.await.map_err(AssistantLiveError::Message)?;
                        if authorization.is_none() {
                            return Err(AssistantLiveError::Message(
                                "Computer Use readiness changed. Open setup and check permissions again.".to_owned(),
                            ));
                        }
                        authorization
                    }
                    None => None,
                }
            } else {
                None
            };
            if !self.read(|state| state.mounted)
                || setup_abort.signal().is_aborted()
                || self.read(|state| state.operation_generation != generation)
            {
                return Ok(());
            }
            let screen = self.read(|state| state.screen_stream.is_some());
            let next = self
                .inner
                .deps
                .api
                .start(crate::assistant_live_parse::AssistantLiveStartIntent {
                    microphone: true,
                    screen: Some(screen),
                    computer_use_authorization,
                })
                .await
                .map_err(AssistantLiveError::Message)?;
            let Some(next_session_id) = next.session_id.clone() else {
                return Ok(());
            };
            if !self.read(|state| state.mounted)
                || setup_abort.signal().is_aborted()
                || self.read(|state| state.operation_generation != generation)
            {
                return Ok(());
            }
            self.update(|state| {
                state.session_id = Some(next_session_id.clone());
                state.snapshot = next.clone();
            });
            if next.state == "resuming" {
                self.read(|state| state.player.pause_and_flush());
            } else if next.state == "open" {
                self.read(|state| state.player.resume());
            }
            self.update(|state| state.operation_in_flight = true);
            self.sync_bus_session();
            self.start_microphone(&next_session_id, &setup_abort.signal()).await?;
            self.start_screen_share(&next_session_id, setup_abort.signal()).await;
            let finish = self.read(|state| {
                state.mounted && !setup_abort.signal().is_aborted() && state.operation_generation == generation
            });
            if finish {
                self.update(|state| state.setup_open = false);
            }
            Ok(())
        }
        .await;
        if let Err(error) = result {
            let current = self.read(|state| state.operation_generation == generation);
            if current {
                drop(self.inner.deps.api.stop().await);
                self.update(|state| state.session_id = None);
                self.sync_bus_session();
                self.teardown_media(None).await;
                self.release_display_authority();
                let report = self.read(|state| state.mounted && !setup_abort.signal().is_aborted());
                if report {
                    self.update(|state| state.error = Some(assistant_live_start_error_detail(&error)));
                }
            }
        }
        {
            let mut state = self.lock_state();
            if state.setup_abort_seq == abort_seq {
                state.setup_abort = None;
            }
            if state.mounted && state.operation_generation == generation {
                state.availability_generation += 1;
                state.operation_in_flight = false;
                state.busy = false;
            }
        }
        self.try_deferred_open();
    }

    fn sync_bus_session(&self) {
        let bus_session =
            self.read(|state| if active_snapshot(&state.snapshot) { state.snapshot.session_id.clone() } else { None });
        let api = Arc::clone(&self.inner.deps.api);
        let transport = bus_session.as_ref().map(|_| Arc::new(ApiTransport { api }) as Arc<dyn LiveSessionTransport>);
        self.inner.deps.session_bus.set_session(bus_session, transport);
    }

    /// `stop`.
    pub async fn stop(&self) {
        self.update(|state| state.availability_generation += 1);
        let (generation, previous_session_id) = {
            let mut state = self.lock_state();
            state.operation_in_flight = true;
            state.operation_generation += 1;
            let previous = state.session_id.clone();
            if let Some(abort) = state.setup_abort.take() {
                abort.abort();
            }
            state.busy = true;
            state.session_id = None;
            (state.operation_generation, previous)
        };
        self.teardown_media(None).await;
        // A stop main accepted but whose status can not be read is unconfirmed too: it reconciles below.
        let stopped = match self.inner.deps.api.stop().await {
            Ok(_) => {
                self.release_display_authority();
                self.inner.deps.api.status().await
            }
            Err(error) => Err(error),
        };
        match stopped {
            Ok(next) => {
                let mut state = self.lock_state();
                if state.mounted && state.operation_generation == generation {
                    state.session_id = if active_snapshot(&next) { next.session_id.clone() } else { None };
                    state.snapshot = next.clone();
                    if !active_snapshot(&next) {
                        state.captions.clear();
                        state.pending_utterance = None;
                        state.utterance_started_at = None;
                    }
                    state.error = None;
                }
            }
            Err(_) => match self.inner.deps.api.status().await {
                Ok(reconciled) => {
                    let mut state = self.lock_state();
                    if state.mounted && state.operation_generation == generation {
                        state.session_id =
                            if active_snapshot(&reconciled) { reconciled.session_id.clone() } else { None };
                        state.snapshot = reconciled.clone();
                        if !active_snapshot(&reconciled) {
                            state.captions.clear();
                            state.pending_utterance = None;
                            state.utterance_started_at = None;
                        }
                        state.error = if active_snapshot(&reconciled) {
                            Some(
                                "Aiden stopped this microphone, but the provider session may still be open. Choose Stop again."
                                    .to_owned(),
                            )
                        } else {
                            None
                        };
                    }
                }
                Err(_) => {
                    let mut state = self.lock_state();
                    if state.mounted && state.operation_generation == generation {
                        state.session_id = previous_session_id.clone();
                        if previous_session_id.is_some() {
                            state.snapshot.session_id = previous_session_id.clone();
                        }
                        state.snapshot.state = "closing".to_owned();
                        state.error = Some(
                            "Aiden stopped this microphone but could not confirm the provider session closed. Choose Stop again or quit Aiden."
                                .to_owned(),
                        );
                    }
                }
            },
        }
        self.sync_bus_session();
        self.emit_connection_cue();
        {
            let mut state = self.lock_state();
            if state.mounted && state.operation_generation == generation {
                state.availability_generation += 1;
                state.operation_in_flight = false;
                state.busy = false;
            }
        }
    }

    /// `cancelSetup`.
    pub async fn cancel_setup(&self) {
        self.update(|state| state.setup_open = false);
        self.stop().await;
    }

    // -----------------------------------------------------------------------------------------
    // Media.

    async fn teardown_media(&self, expected: Option<(String, u64)>) {
        if let Some((session_id, generation)) = expected {
            let matches = self.read(|state| {
                state
                    .media_cleanup
                    .as_ref()
                    .is_some_and(|record| record.session_id == session_id && record.generation == generation)
            });
            if !matches {
                return;
            }
        }
        self.stop_screen_capture();
        let (teardown_generation, cleanup) = {
            let mut state = self.lock_state();
            state.media_generation += 1;
            let cleanup = state.media_cleanup.take().map(|record| record.cleanup);
            state.microphone_level = 0.0;
            state.microphone_level_frame = 0;
            let mut onsets = std::mem::replace(&mut state.speech_onsets, LiveSpeechOnsets::new(|| 0));
            onsets.reset();
            state.speech_onsets = onsets;
            state.capture_clock = None;
            if state.mounted {
                state.microphone_active = false;
                state.microphone_level = 0.0;
            }
            (state.media_generation, cleanup)
        };
        if let Some(cleanup) = cleanup {
            cleanup().await;
        }
        let close_player =
            self.read(|state| state.media_generation == teardown_generation && state.media_cleanup.is_none());
        if close_player {
            let close = self.read(|state| state.player.close());
            close.await;
        }
    }

    async fn start_microphone(&self, session_id: &str, signal: &AbortSignal) -> Result<(), AssistantLiveError> {
        let generation = self.update(|state| {
            state.media_generation += 1;
            state.media_generation
        });
        let session_id_owned = session_id.to_owned();
        let is_current = || {
            let state = self.lock_state();
            state.mounted
                && !signal.is_aborted()
                && state.session_id.as_deref() == Some(session_id_owned.as_str())
                && state.media_generation == generation
        };
        let assert_current = || -> Result<(), AssistantLiveError> {
            if is_current() {
                Ok(())
            } else {
                Err(AssistantLiveError::Message("Live microphone setup was cancelled.".to_owned()))
            }
        };
        let granted = (self.inner.deps.ask_for_microphone)().await.map_err(AssistantLiveError::Message)?;
        assert_current()?;
        if !granted {
            self.update(|state| state.microphone_permission = AssistantLiveMicrophonePermission::Denied);
            return Err(AssistantLiveError::Message("Microphone permission denied".to_owned()));
        }
        self.update(|state| state.microphone_permission = AssistantLiveMicrophonePermission::Granted);
        let stream = (self.inner.deps.get_user_media)().await.map_err(AssistantLiveError::Message)?;
        if !is_current() {
            for track in stream.tracks() {
                track.stop();
            }
            assert_current()?;
        }
        let context = (self.inner.deps.create_capture_context)();
        let setup: Result<(), AssistantLiveError> = async {
            (self.inner.deps.load_worklet)(&context).await.map_err(AssistantLiveError::Message)?;
            assert_current()?;
            let source_node = context.create_media_stream_source();
            let worklet = (self.inner.deps.create_worklet)(&context);
            let silent = context.create_gain();
            let destination = context.destination();
            source_node.connect(&worklet_as_node(&worklet));
            worklet.connect(&silent);
            silent.connect(&destination);
            let input_latency = reported_input_latency_seconds(&stream);
            self.update(|state| {
                state.capture_clock = Some(CaptureClock { context: Arc::clone(&context), latency: input_latency });
            });
            let stopped = Arc::new(AtomicBool::new(false));
            let send_failure = Arc::new(AtomicBool::new(false));
            let in_flight = Arc::new(AtomicUsize::new(0));
            self.update(|state| state.audio_send_in_flight = Some(Arc::clone(&in_flight)));
            let weak = Arc::downgrade(&self.inner);
            let stopped_handler = Arc::clone(&stopped);
            let failure_handler = Arc::clone(&send_failure);
            let in_flight_handler = Arc::clone(&in_flight);
            let session_for_handler = session_id_owned.clone();
            worklet.set_on_message(Some(Arc::new(move |message| {
                let WorkletMessage::Pcm { mut data, captured_until } = message else { return };
                if stopped_handler.load(Ordering::SeqCst) {
                    return;
                }
                let Some(inner) = weak.upgrade() else { return };
                let controller = AssistantLiveController { inner };
                let current = {
                    let state = controller.lock_state();
                    state.mounted
                        && state.session_id.as_deref() == Some(session_for_handler.as_str())
                        && state.media_generation == generation
                };
                if !current {
                    return;
                }
                let muted = controller.read(|state| state.microphone_muted);
                if muted {
                    data.fill(0);
                }
                let measured = measure_gemini_live_pcm_level(&data);
                let duration_ms = (data.len() as f64 / 2.0 / f64::from(GEMINI_LIVE_WORKLET_SAMPLE_RATE)) * 1_000.0;
                {
                    let mut state = controller.lock_state();
                    let previous = state.microphone_level;
                    let smoothed = if measured >= previous {
                        previous * 0.25 + measured * 0.75
                    } else {
                        previous * 0.72 + measured * 0.28
                    };
                    let mut onsets = std::mem::replace(&mut state.speech_onsets, LiveSpeechOnsets::new(|| 0));
                    onsets.packet(measured, duration_ms, captured_until);
                    state.speech_onsets = onsets;
                    state.microphone_level = smoothed;
                    state.microphone_level_frame += 1;
                }
                if in_flight_handler.load(Ordering::SeqCst) >= 4 {
                    return;
                }
                in_flight_handler.fetch_add(1, Ordering::SeqCst);
                let api = Arc::clone(&controller.inner.deps.api);
                let weak = Arc::downgrade(&controller.inner);
                let session_id = session_for_handler.clone();
                let failure = Arc::clone(&failure_handler);
                let in_flight = Arc::clone(&in_flight_handler);
                controller.spawn(Box::pin(async move {
                    let accepted = api.send_audio(session_id.clone(), data).await;
                    in_flight.fetch_sub(1, Ordering::SeqCst);
                    let failed = !matches!(accepted, Ok(true));
                    if failed {
                        let Some(inner) = weak.upgrade() else { return };
                        let controller = AssistantLiveController { inner };
                        if failure.swap(true, Ordering::SeqCst) {
                            return;
                        }
                        let current = {
                            let state = controller.lock_state();
                            state.mounted
                                && state.session_id.as_deref() == Some(session_id.as_str())
                                && state.media_generation == generation
                        };
                        if !current {
                            return;
                        }
                        controller.stop_after_audio_failure(&session_id, generation).await;
                    }
                }));
            })));
            let tracks: Vec<Arc<dyn MicrophoneTrackPort>> = stream.tracks();
            let cleanup_stopped = Arc::clone(&stopped);
            let cleanup_worklet = Arc::clone(&worklet);
            let cleanup_source = Arc::clone(&source_node);
            let cleanup_silent = Arc::clone(&silent);
            let cleanup_context = Arc::clone(&context);
            let cleanup: Arc<dyn Fn() -> BoxFuture<()> + Send + Sync> = Arc::new(move || {
                cleanup_stopped.store(true, Ordering::SeqCst);
                cleanup_worklet.set_on_message(None);
                cleanup_source.disconnect();
                cleanup_worklet.disconnect();
                cleanup_silent.disconnect();
                for track in &tracks {
                    track.stop();
                }
                let context = Arc::clone(&cleanup_context);
                Box::pin(async move {
                    drop(context.close().await);
                })
            });
            self.update(|state| {
                state.media_cleanup =
                    Some(MediaCleanupRecord { generation, session_id: session_id_owned.clone(), cleanup });
            });
            context.resume().await.map_err(AssistantLiveError::Message)?;
            assert_current()?;
            self.update(|state| state.microphone_active = true);
            self.emit_connection_cue();
            Ok(())
        }
        .await;
        if let Err(error) = setup {
            for track in stream.tracks() {
                track.stop();
            }
            drop(context.close().await);
            return Err(error);
        }
        Ok(())
    }

    async fn stop_after_audio_failure(&self, session_id: &str, media_generation: u64) {
        let operation = self.update(|state| {
            state.availability_generation += 1;
            state.operation_in_flight = true;
            state.operation_generation
        });
        self.teardown_media(Some((session_id.to_owned(), media_generation))).await;
        let still_current = self.read(|state| {
            state.mounted && state.operation_generation == operation && state.session_id.as_deref() == Some(session_id)
        });
        if !still_current {
            self.update(|state| {
                if state.operation_generation == operation {
                    state.availability_generation += 1;
                    state.operation_in_flight = false;
                }
            });
            return;
        }
        let stopped = match self.inner.deps.api.stop().await {
            Ok(_) => self.inner.deps.api.status().await,
            Err(error) => Err(error),
        };
        match stopped {
            Ok(next) => {
                let mut state = self.lock_state();
                if state.mounted
                    && state.operation_generation == operation
                    && state.session_id.as_deref() == Some(session_id)
                {
                    state.session_id = if active_snapshot(&next) { next.session_id.clone() } else { None };
                    state.snapshot = next.clone();
                    if !active_snapshot(&next) {
                        state.captions.clear();
                        state.pending_utterance = None;
                        state.utterance_started_at = None;
                    }
                    state.error = Some(
                        "Microphone capture stopped because audio could not be sent. Start Live again.".to_owned(),
                    );
                }
            }
            Err(_) => {
                let mut state = self.lock_state();
                if state.mounted
                    && state.operation_generation == operation
                    && state.session_id.as_deref() == Some(session_id)
                {
                    state.snapshot.state = "closing".to_owned();
                    state.error = Some(
                        "Microphone capture stopped, but the provider session may still be open. Stop Live, then try again."
                            .to_owned(),
                    );
                }
            }
        }
        if self.read(|state| state.operation_generation == operation) {
            self.update(|state| {
                state.availability_generation += 1;
                state.operation_in_flight = false;
            });
        }
        self.sync_bus_session();
        self.emit_connection_cue();
    }
}

struct ChooseScreenError {
    error: AssistantLiveError,
    binding: Option<String>,
}

fn assistant_live_screen_error(error: &AssistantLiveError) -> String {
    match error {
        AssistantLiveError::Cancelled => String::new(),
        AssistantLiveError::Message(message) if message == "Aiden couldn’t find a screen or window to share." => {
            message.clone()
        }
        _ => "Aiden could not open the screen picker. Try again.".to_owned(),
    }
}

fn reported_input_latency_seconds(stream: &Arc<dyn MicrophoneStreamPort>) -> f64 {
    stream
        .tracks()
        .first()
        .and_then(|track| track.latency())
        .filter(|latency| latency.is_finite() && *latency > 0.0)
        .unwrap_or(0.0)
}

/// A worklet used as an audio node for graph connection; worklets implement both.
fn worklet_as_node(worklet: &Arc<dyn WorkletPort>) -> Arc<dyn AudioNodePort> {
    // `connect` on the worklet itself is the graph edge; the node face is never retained.
    struct WorkletNode(Arc<dyn WorkletPort>);
    impl AudioNodePort for WorkletNode {
        fn connect(&self, to: &Arc<dyn AudioNodePort>) {
            self.0.connect(to);
        }
        fn disconnect(&self) {
            self.0.disconnect();
        }
    }
    Arc::new(WorkletNode(Arc::clone(worklet)))
}

impl AssistantLiveController {
    /// `setMicrophoneMuted` with the ref used by the worklet handler.
    // The handler reads the same state field; this is kept for clear call sites.
    pub fn set_microphone_muted_ref(&self, muted: bool) {
        self.update(|state| state.microphone_muted = muted);
    }

    // -----------------------------------------------------------------------------------------
    // Event acceptance.

    fn accept_event(&self, event: AssistantLiveEvent) {
        if !self.read(|state| state.mounted) {
            return;
        }
        match event {
            AssistantLiveEvent::Snapshot(snapshot) => {
                {
                    let state = self.lock_state();
                    if snapshot.session_id.is_some() && snapshot.session_id != state.session_id {
                        return;
                    }
                }
                self.update(|state| {
                    if state.snapshot.state == snapshot.state && state.snapshot.session_id == snapshot.session_id {
                        // Keep the snapshot equal, still apply the state transition effects below.
                    }
                    state.snapshot = snapshot.clone();
                    if snapshot.state == "resuming" {
                        state.player.pause_and_flush();
                    } else if snapshot.state == "open" {
                        state.player.resume();
                    }
                });
                if matches!(snapshot.state.as_str(), "closed" | "failed" | "disconnected") {
                    let spawn_teardown = {
                        let mut state = self.lock_state();
                        state.session_id = None;
                        state.pending_utterance = None;
                        state.utterance_started_at = None;
                        state.utterance_quiet_timer += 1;
                        state.live_reply_open = false;
                        state.captions.clear();
                        state.computer_use_acting = false;
                        if snapshot.state != "closed" {
                            state.reconnect_required = true;
                            if state.error.is_none() {
                                state.error = Some(LIVE_DISCONNECTED_ERROR.to_owned());
                            }
                        }
                        true
                    };
                    if spawn_teardown {
                        let controller = self.clone();
                        self.spawn(Box::pin(async move {
                            controller.teardown_media(None).await;
                        }));
                    }
                    self.sync_bus_session();
                    self.emit_connection_cue();
                } else {
                    self.sync_bus_session();
                    self.emit_connection_cue();
                }
            }
            other => {
                let session_match = match &other {
                    AssistantLiveEvent::Snapshot(_) => unreachable!("handled above"),
                    _ => {
                        let state = self.lock_state();
                        other.session_id() == state.session_id.as_deref()
                    }
                };
                if !session_match {
                    return;
                }
                let live_output = matches!(
                    other,
                    AssistantLiveEvent::Audio { .. }
                        | AssistantLiveEvent::ModelText { .. }
                        | AssistantLiveEvent::ToolRequest { .. }
                        | AssistantLiveEvent::Caption { direction: LiveCaptionDirection::Output, .. }
                );
                let is_turn = matches!(other, AssistantLiveEvent::Turn { .. });
                if (live_output || is_turn)
                    && self
                        .read(|state| state.pending_utterance.as_ref().map(|pending| !pending.over_reply) == Some(true))
                {
                    self.end_utterance();
                }
                if live_output {
                    self.update(|state| state.live_reply_open = true);
                } else if matches!(other, AssistantLiveEvent::Turn { state: LiveTurnState::TurnComplete, .. }) {
                    self.update(|state| state.live_reply_open = false);
                } else if matches!(other, AssistantLiveEvent::PlaybackFlush { .. }) {
                    self.update(|state| {
                        if let Some(pending) = state.pending_utterance.as_mut() {
                            pending.over_reply = true;
                        }
                    });
                }
                match other {
                    AssistantLiveEvent::ToolRequest { session_id, request_id, name, args } => {
                        // Registered before it is spawned, so a cancel right behind it finds it.
                        let run =
                            self.inner.deps.session_bus.start_tool_request(crate::live_session_bus::LiveToolRequest {
                                session_id,
                                request_id,
                                name,
                                args,
                            });
                        self.spawn(run);
                    }
                    AssistantLiveEvent::ToolCancel { session_id, request_id } => {
                        self.inner.deps.session_bus.cancel_tool_request(&session_id, &request_id);
                    }
                    AssistantLiveEvent::Audio { session_id, pcm, .. } => {
                        self.update(|state| {
                            if state.received_audio_session.as_deref() != Some(session_id.as_str()) {
                                state.received_audio_session = Some(session_id.clone());
                            }
                        });
                        self.read(|state| state.player.enqueue(pcm));
                    }
                    AssistantLiveEvent::PlaybackFlush { .. } => {
                        self.read(|state| state.player.flush());
                        let captions = seal_assistant_live_caption(&self.captions());
                        self.update(|state| state.captions = captions);
                    }
                    AssistantLiveEvent::Caption { direction, text, final_, finished, .. } => {
                        if direction == LiveCaptionDirection::Input {
                            let mut state = self.lock_state();
                            let mut onsets = std::mem::replace(&mut state.speech_onsets, LiveSpeechOnsets::new(|| 0));
                            if state.utterance_started_at.is_none() {
                                state.utterance_started_at = Some(
                                    onsets.claim().unwrap_or(crate::live_speech_onsets::LIVE_UNTRUSTED_VOICE_START),
                                );
                            } else {
                                onsets.heard();
                            }
                            state.speech_onsets = onsets;
                        }
                        if direction == LiveCaptionDirection::Input && final_ {
                            self.continue_utterance(&text);
                            if finished {
                                self.end_utterance();
                            }
                        }
                        let mut id = self.read(|state| state.caption_id);
                        let captions =
                            reconcile_assistant_live_caption(&self.captions(), direction, &text, final_, &mut || {
                                id += 1;
                                id
                            });
                        self.update(|state| {
                            state.caption_id = id;
                            state.captions = captions;
                        });
                    }
                    AssistantLiveEvent::Turn { state: turn_state, .. } => {
                        if turn_state != LiveTurnState::Waiting {
                            self.read(|state| state.player.end_of_reply());
                        }
                        let captions = seal_assistant_live_caption(&self.captions());
                        self.update(|state| state.captions = captions);
                    }
                    AssistantLiveEvent::ComputerUseState { active, .. } => {
                        self.update(|state| state.computer_use_acting = active);
                    }
                    AssistantLiveEvent::Error { code, .. } => {
                        let detail = assistant_live_runtime_error_detail(&code);
                        self.update(|state| state.error = Some(detail));
                    }
                    AssistantLiveEvent::ReconnectRequired { .. } => {
                        self.update(|state| {
                            state.session_id = None;
                            state.pending_utterance = None;
                            state.utterance_started_at = None;
                            state.utterance_quiet_timer += 1;
                            state.captions.clear();
                            state.reconnect_required = true;
                            if state.error.is_none() {
                                state.error = Some(LIVE_DISCONNECTED_ERROR.to_owned());
                            }
                            state.snapshot.session_id = None;
                            state.snapshot.state = "disconnected".to_owned();
                        });
                        let controller = self.clone();
                        self.spawn(Box::pin(async move {
                            controller.teardown_media(None).await;
                        }));
                        self.sync_bus_session();
                        self.emit_connection_cue();
                    }
                    AssistantLiveEvent::Snapshot(_)
                    | AssistantLiveEvent::Ready { .. }
                    | AssistantLiveEvent::ModelText { .. } => {
                        self.emit_connection_cue();
                    }
                }
            }
        }
    }

    fn emit_connection_cue(&self) {
        let cue = {
            let mut state = self.lock_state();
            let snapshot = &state.snapshot;
            let mut cue = None;
            if snapshot.state == "open"
                && state.microphone_active
                && let Some(session_id) = snapshot.session_id.clone()
            {
                if state.audible_session.as_deref() != Some(session_id.as_str()) {
                    state.audible_session = Some(session_id);
                    cue = Some(LiveConnectionCue::Connected);
                }
            } else if state.audible_session.is_some()
                && matches!(snapshot.state.as_str(), "idle" | "closed" | "failed" | "disconnected")
            {
                state.audible_session = None;
                cue = Some(LiveConnectionCue::Disconnected);
            }
            cue
        };
        if let (Some(cue), Some(play)) = (cue, self.inner.deps.play_connection_cue.clone()) {
            self.spawn(Box::pin(async move {
                drop(play(cue).await);
            }));
        }
    }

    fn discard_utterance(&self) {
        self.update(|state| {
            state.pending_utterance = None;
            state.utterance_started_at = None;
            state.utterance_quiet_timer += 1;
        });
    }

    fn end_utterance(&self) {
        self.end_utterance_final();
    }

    fn continue_utterance(&self, fragment: &str) {
        let live_reply_open = self.read(|state| state.live_reply_open);
        let quiet_ms = self.inner.deps.utterance_quiet_ms.unwrap_or(ASSISTANT_LIVE_UTTERANCE_QUIET_MS);
        let timer = {
            let mut state = self.lock_state();
            let text = join_assistant_live_caption_fragments(
                state.pending_utterance.as_ref().map(|pending| pending.text.as_str()).unwrap_or(""),
                fragment,
            );
            if text.is_empty() {
                return;
            }
            let started_at = state
                .pending_utterance
                .as_ref()
                .map(|pending| pending.started_at)
                .or(state.utterance_started_at)
                .unwrap_or(crate::live_speech_onsets::LIVE_UNTRUSTED_VOICE_START);
            let over_reply =
                state.pending_utterance.as_ref().map(|pending| pending.over_reply).unwrap_or(live_reply_open);
            state.pending_utterance = Some(PendingUtterance { started_at, text, over_reply });
            state.utterance_quiet_timer += 1;
            state.utterance_quiet_timer
        };
        let weak = Arc::downgrade(&self.inner);
        self.spawn(Box::pin(async move {
            tokio::time::sleep(std::time::Duration::from_millis(quiet_ms)).await;
            let Some(inner) = weak.upgrade() else { return };
            let controller = AssistantLiveController { inner };
            let armed = controller.read(|state| state.utterance_quiet_timer == timer && state.mounted);
            if armed {
                controller.end_utterance_final();
            }
        }));
    }
}

impl AssistantLiveController {
    fn end_utterance_final(&self) {
        let pending = {
            let mut state = self.lock_state();
            let pending = state.pending_utterance.take();
            state.utterance_started_at = None;
            state.utterance_quiet_timer += 1;
            pending
        };
        let Some(pending) = pending else { return };
        if !self.read(|state| state.mounted) {
            return;
        }
        {
            let mut state = self.lock_state();
            let mut onsets = std::mem::replace(&mut state.speech_onsets, LiveSpeechOnsets::new(|| 0));
            onsets.retire_finished();
            state.speech_onsets = onsets;
        }
        self.inner.deps.session_bus.publish_voice_input(&pending.text, Some(pending.started_at));
    }

    /// `unmount`: stops capture, closes the provider session and fences stale continuations.
    pub async fn unmount(&self) {
        self.update(|state| {
            state.mounted = false;
            state.operation_generation += 1;
            if let Some(abort) = state.setup_abort.take() {
                abort.abort();
            }
            state.session_id = None;
        });
        if let Some(unsubscribe) = locked(&self.inner.unsubscribe).take() {
            unsubscribe();
        }
        self.discard_utterance();
        self.teardown_media(None).await;
        drop(self.inner.deps.api.stop().await);
        self.release_display_authority();
        self.sync_bus_session();
    }

    /// `refreshApi`: the API dependency changed; cleanup runs and the picker re-arms.
    pub async fn refresh_api(&self) {
        self.update(|state| {
            state.operation_generation += 1;
            if let Some(abort) = state.setup_abort.take() {
                abort.abort();
            }
            state.session_id = None;
        });
        self.discard_utterance();
        self.teardown_media(None).await;
        let api = Arc::clone(&self.inner.deps.api);
        self.spawn(Box::pin(async move {
            drop(api.stop().await);
        }));
        self.release_display_authority();
        self.update(|state| state.screen_busy = false);
        self.sync_bus_session();
    }
}

// The event acceptance above must route tool events to the bus; keep the public event processing
// consistent by overriding the generated paths in a single test-visible entry point.
#[allow(dead_code)]
fn _assert_traits() {
    fn send_sync<T: Send + Sync>() {}
    send_sync::<AssistantLiveController>();
    send_sync::<PcmPlayerHandle>();
}
