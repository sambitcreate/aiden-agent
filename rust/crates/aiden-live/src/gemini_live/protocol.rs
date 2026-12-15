//! Ported from main/services/gemini-live/protocol.test.ts (implementation: `main/services/gemini-live/protocol.ts`)

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Object, Value};

use aiden_core::Clock as _;

use crate::b64;
use crate::signal::{AbortController, AbortSignal};

/// Input audio sample rate.
pub const GEMINI_LIVE_INPUT_SAMPLE_RATE: u32 = 16_000;
/// Output audio sample rate.
pub const GEMINI_LIVE_OUTPUT_SAMPLE_RATE: u32 = 24_000;
/// PCM bytes per sample.
pub const GEMINI_LIVE_PCM_BYTES_PER_SAMPLE: usize = 2;
/// Minimum audio chunk duration.
pub const GEMINI_LIVE_MIN_AUDIO_CHUNK_MS: f64 = 20.0;
/// Maximum audio chunk duration.
pub const GEMINI_LIVE_MAX_AUDIO_CHUNK_MS: f64 = 40.0;
/// Video interval.
pub const GEMINI_LIVE_VIDEO_INTERVAL_MS: i64 = 1_000;
const MAX_AUDIO_PACKETS_PER_SECOND: usize = 60;
const MAX_INPUT_AUDIO_BYTES_PER_SECOND: usize = 38_400;
const MAX_SERVER_EVENTS_PER_SECOND: usize = 100;
const MAX_OUTPUT_AUDIO_BYTES_PER_PART: usize = 384_000;
const MAX_OUTPUT_AUDIO_BYTES_PER_EVENT: usize = 512_000;
const MAX_OUTPUT_AUDIO_BYTES_PER_SECOND: usize = 768_000;
const MAX_DECODED_SERVER_EVENT_BYTES: usize = 640_000;
/// Max renderer audio chunk main emits.
pub const GEMINI_LIVE_MAX_RENDERER_AUDIO_CHUNK_BYTES: usize = 96_000;
/// Max JPEG frame bytes.
pub const GEMINI_LIVE_MAX_JPEG_BYTES: usize = 1_500_000;
/// Max session tool call ids.
pub const GEMINI_LIVE_MAX_SESSION_TOOL_CALL_IDS: usize = 256;
const MAX_TEXT_BYTES: usize = 16_384;
const MAX_HISTORY_TURNS: usize = 16;
const MAX_HISTORY_BYTES: usize = 65_536;
const MAX_IGNORED_METADATA_BYTES: usize = 32_768;
const MAX_PROVIDER_IDENTIFIER_BYTES: usize = 4_096;
const MAX_TURN_COMPLETE_REASON_BYTES: usize = 256;
const MAX_SERVER_PARTS: usize = 32;
const MAX_TRANSCRIPTION_WORDS: usize = 256;
const MAX_TOOL_CALLS_PER_EVENT: usize = 8;
const MAX_TOOL_ARGUMENT_BYTES: usize = 32_768;
const MAX_TOOL_RESULT_BYTES: usize = 32_768;
const MAX_RESUMPTION_HANDLE_BYTES: usize = 4_096;

/// Protocol state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeminiLiveProtocolState {
    /// Not started.
    Idle,
    /// Connecting.
    Connecting,
    /// Open.
    Open,
    /// Resuming.
    Resuming,
    /// Closing.
    Closing,
    /// Closed.
    Closed,
    /// Failed.
    Failed,
    /// Disconnected.
    Disconnected,
}

impl GeminiLiveProtocolState {
    /// Wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Connecting => "connecting",
            Self::Open => "open",
            Self::Resuming => "resuming",
            Self::Closing => "closing",
            Self::Closed => "closed",
            Self::Failed => "failed",
            Self::Disconnected => "disconnected",
        }
    }
}

/// Protocol error code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeminiLiveProtocolErrorCode {
    /// Cancelled.
    Cancelled,
    /// Connect timeout.
    ConnectTimeout,
    /// Idle timeout.
    IdleTimeout,
    /// Malformed server event.
    MalformedServerEvent,
    /// Provider rate limit.
    ProviderRateLimit,
    /// Resumption unavailable.
    ResumptionUnavailable,
    /// Transport error.
    TransportError,
    /// Unexpected disconnect.
    UnexpectedDisconnect,
}

impl GeminiLiveProtocolErrorCode {
    /// Wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cancelled => "cancelled",
            Self::ConnectTimeout => "connect_timeout",
            Self::IdleTimeout => "idle_timeout",
            Self::MalformedServerEvent => "malformed_server_event",
            Self::ProviderRateLimit => "provider_rate_limit",
            Self::ResumptionUnavailable => "resumption_unavailable",
            Self::TransportError => "transport_error",
            Self::UnexpectedDisconnect => "unexpected_disconnect",
        }
    }

    /// Fixed safe message.
    pub fn message(self) -> &'static str {
        match self {
            Self::Cancelled => "The Live session was cancelled.",
            Self::ConnectTimeout => "The Live connection timed out.",
            Self::IdleTimeout => "The Live connection stopped responding.",
            Self::MalformedServerEvent => "The Live provider sent an invalid event.",
            Self::ProviderRateLimit => "The Live provider exceeded the session safety budget.",
            Self::ResumptionUnavailable => "The Live session cannot be resumed safely.",
            Self::TransportError => "The Live connection failed.",
            Self::UnexpectedDisconnect => "The Live connection closed unexpectedly.",
        }
    }
}

/// Malformed schema stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeminiLiveMalformedStage {
    /// Message.
    Message,
    /// setup_complete.
    SetupComplete,
    /// server_content_shape.
    ServerContentShape,
    /// server_content_metadata.
    ServerContentMetadata,
    /// server_content_reason.
    ServerContentReason,
    /// server_content_interrupted.
    ServerContentInterrupted,
    /// server_content_model_turn.
    ServerContentModelTurn,
    /// server_content_completion_flags.
    ServerContentCompletionFlags,
    /// server_content_interaction_status.
    ServerContentInteractionStatus,
    /// message_no_meaningful_members.
    MessageNoMeaningfulMembers,
    /// server_part.
    ServerPart,
    /// transcription.
    Transcription,
    /// tool_call.
    ToolCall,
    /// tool_cancellation.
    ToolCancellation,
    /// usage.
    Usage,
    /// resumption.
    Resumption,
    /// go_away.
    GoAway,
    /// voice_activity.
    VoiceActivity,
}

impl GeminiLiveMalformedStage {
    /// Wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Message => "message",
            Self::SetupComplete => "setup_complete",
            Self::ServerContentShape => "server_content_shape",
            Self::ServerContentMetadata => "server_content_metadata",
            Self::ServerContentReason => "server_content_reason",
            Self::ServerContentInterrupted => "server_content_interrupted",
            Self::ServerContentModelTurn => "server_content_model_turn",
            Self::ServerContentCompletionFlags => "server_content_completion_flags",
            Self::ServerContentInteractionStatus => "server_content_interaction_status",
            Self::MessageNoMeaningfulMembers => "message_no_meaningful_members",
            Self::ServerPart => "server_part",
            Self::Transcription => "transcription",
            Self::ToolCall => "tool_call",
            Self::ToolCancellation => "tool_cancellation",
            Self::Usage => "usage",
            Self::Resumption => "resumption",
            Self::GoAway => "go_away",
            Self::VoiceActivity => "voice_activity",
        }
    }
}

/// Interaction-status diagnostic detail.
pub type GeminiLiveProtocolDiagnosticDetail = &'static str;

/// A protocol event.
#[derive(Clone, Debug, PartialEq)]
pub enum GeminiLiveProtocolEvent {
    /// State change.
    State(GeminiLiveProtocolState),
    /// Setup complete.
    Ready,
    /// Provider audio.
    Audio {
        /// PCM bytes (24 kHz mono s16le).
        pcm: Vec<u8>,
        /// Sample rate.
        sample_rate: u32,
    },
    /// Barge-in playback flush.
    PlaybackFlush,
    /// Transcription caption.
    Caption {
        /// `input` or `output`.
        direction: &'static str,
        /// Whether final.
        r#final: bool,
        /// Text.
        text: String,
        /// Google marked finished.
        finished: Option<bool>,
    },
    /// Model text.
    ModelText(String),
    /// Turn state (`generation_complete`, `turn_complete`, `waiting`).
    Turn(&'static str),
    /// Function call.
    FunctionCall {
        /// Id.
        id: String,
        /// Name.
        name: String,
        /// Args object.
        args: Value,
    },
    /// Function cancel.
    FunctionCancel {
        /// Id.
        id: String,
    },
    /// Resumption update.
    Resumption {
        /// Resumable.
        resumable: bool,
    },
    /// Go away.
    GoAway {
        /// Time left duration.
        time_left: Option<String>,
    },
    /// Usage metadata.
    Usage {
        /// Prompt tokens.
        prompt_tokens: u64,
        /// Response tokens.
        response_tokens: u64,
        /// Total tokens.
        total_tokens: u64,
    },
    /// Error.
    Error {
        /// Code.
        code: GeminiLiveProtocolErrorCode,
        /// Message.
        message: &'static str,
        /// Diagnostic stage.
        diagnostic: Option<GeminiLiveMalformedStage>,
        /// Diagnostic detail.
        diagnostic_detail: Option<GeminiLiveProtocolDiagnosticDetail>,
    },
    /// Reconnect required.
    ReconnectRequired {
        /// Reason.
        reason: &'static str,
    },
}

impl GeminiLiveProtocolEvent {
    /// The event type name as tests expect.
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::State(_) => "state",
            Self::Ready => "ready",
            Self::Audio { .. } => "audio",
            Self::PlaybackFlush => "playback_flush",
            Self::Caption { .. } => "caption",
            Self::ModelText(_) => "model_text",
            Self::Turn(_) => "turn",
            Self::FunctionCall { .. } => "function_call",
            Self::FunctionCancel { .. } => "function_cancel",
            Self::Resumption { .. } => "resumption",
            Self::GoAway { .. } => "go_away",
            Self::Usage { .. } => "usage",
            Self::Error { .. } => "error",
            Self::ReconnectRequired { .. } => "reconnect_required",
        }
    }
}

/// A history turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeminiLiveHistoryTurn {
    /// `user` or `model`.
    pub role: String,
    /// Text.
    pub text: String,
}

/// A tool result to send.
#[derive(Clone, Debug)]
pub struct GeminiLiveToolResult {
    /// Call id.
    pub id: String,
    /// Tool name.
    pub name: String,
    /// Response object.
    pub response: Value,
}

/// A protocol failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeminiLiveProtocolFailure {
    /// Code.
    pub code: GeminiLiveProtocolErrorCode,
    /// Diagnostic.
    pub diagnostic: Option<GeminiLiveMalformedStage>,
    /// Diagnostic detail.
    pub diagnostic_detail: Option<GeminiLiveProtocolDiagnosticDetail>,
}

impl GeminiLiveProtocolFailure {
    /// Creates a failure.
    pub fn new(code: GeminiLiveProtocolErrorCode) -> Self {
        Self { code, diagnostic: None, diagnostic_detail: None }
    }

    /// Fixed safe message.
    pub fn message(&self) -> &'static str {
        self.code.message()
    }
}

impl std::fmt::Display for GeminiLiveProtocolFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for GeminiLiveProtocolFailure {}

/// Connection failure categories collapsed from provider diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeminiLiveConnectionErrorCode {
    /// Authentication.
    Authentication,
    /// Quota.
    Quota,
    /// Model unavailable.
    ModelUnavailable,
    /// Service unavailable.
    ServiceUnavailable,
    /// Unsupported configuration.
    UnsupportedConfiguration,
    /// Network.
    Network,
}

/// A Gemini Live connection error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeminiLiveConnectionError {
    /// Code.
    pub code: GeminiLiveConnectionErrorCode,
}

impl std::fmt::Display for GeminiLiveConnectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Gemini Live connection failed: {:?}", self.code)
    }
}

impl std::error::Error for GeminiLiveConnectionError {}

/// Connector failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiveConnectError {
    /// Protocol failure.
    Protocol(GeminiLiveProtocolFailure),
    /// Connection classification failure.
    Connection(GeminiLiveConnectionError),
    /// Other transport detail (never exposed).
    Other(String),
}

impl LiveConnectError {
    fn code(&self) -> GeminiLiveProtocolErrorCode {
        match self {
            Self::Protocol(failure) => failure.code,
            Self::Connection(_) | Self::Other(_) => GeminiLiveProtocolErrorCode::TransportError,
        }
    }
}

impl std::fmt::Display for LiveConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Protocol(failure) => write!(f, "{failure}"),
            Self::Connection(error) => write!(f, "{error}"),
            Self::Other(_) => f.write_str("The Live connection failed."),
        }
    }
}

impl std::error::Error for LiveConnectError {}

/// A wire session.
pub trait GeminiLiveWireSession: Send + Sync {
    /// Sends client content.
    fn send_client_content(&self, value: &Value) -> Result<(), String>;
    /// Sends realtime input.
    fn send_realtime_input(&self, value: &Value) -> Result<(), String>;
    /// Sends a tool response.
    fn send_tool_response(&self, value: &Value) -> Result<(), String>;
    /// Closes the wire.
    fn close(&self);
}

/// Wire callbacks passed to the connector.
#[derive(Clone)]
pub struct LiveWireCallbacks {
    /// Called when the socket opens.
    pub on_open: Arc<dyn Fn() + Send + Sync>,
    /// Called for each server message.
    pub on_message: Arc<dyn Fn(Value) + Send + Sync>,
    /// Called on provider error.
    pub on_error: Arc<dyn Fn(Option<GeminiLiveConnectionError>) + Send + Sync>,
    /// Called on close (code, reason, clean).
    pub on_close: Arc<dyn Fn(i32, String, bool) + Send + Sync>,
}

/// The connect configuration.
#[derive(Clone)]
pub struct LiveConnectConfig {
    /// Abort signal for connection setup.
    pub abort_signal: AbortSignal,
    /// Response modalities.
    pub response_modalities: Vec<String>,
    /// Input audio transcription config.
    pub input_audio_transcription: Value,
    /// Output audio transcription config.
    pub output_audio_transcription: Value,
    /// Speech config when a voice is chosen.
    pub speech_config: Option<Value>,
    /// Thinking config for background-thinking models.
    pub thinking_config: Option<Value>,
    /// System instruction.
    pub system_instruction: Option<String>,
    /// Initial-history gate.
    pub history_config: Option<Value>,
    /// Context window compression.
    pub context_window_compression: Value,
    /// Session resumption.
    pub session_resumption: Value,
    /// Function declarations.
    pub tools: Option<Value>,
}

/// Connector parameters.
#[derive(Clone)]
pub struct LiveConnectParams {
    /// Model id.
    pub model: String,
    /// Callbacks.
    pub callbacks: LiveWireCallbacks,
    /// Config.
    pub config: LiveConnectConfig,
}

impl LiveConnectParams {
    /// Serializes the setup message the wire sends (Google JSON shape).
    pub fn setup_json(&self) -> Value {
        let mut generation = Object::new();
        generation.insert(
            "responseModalities",
            Value::Array(self.config.response_modalities.iter().map(|m| Value::from(m.as_str())).collect()),
        );
        if let Some(speech) = &self.config.speech_config {
            generation.insert("speechConfig", speech.clone());
        }
        if let Some(thinking) = &self.config.thinking_config {
            generation.insert("thinkingConfig", thinking.clone());
        }
        let mut setup = Object::new();
        setup.insert("model", Value::from(format!("models/{}", self.model)));
        setup.insert("generationConfig", Value::Object(generation));
        if let Some(instruction) = &self.config.system_instruction {
            setup.insert(
                "systemInstruction",
                Value::from(serde_json::json!({ "role": "user", "parts": [{ "text": instruction }] })),
            );
        }
        if let Some(history) = &self.config.history_config {
            setup.insert("historyConfig", history.clone());
        }
        // An empty object still matters: it is what makes Google issue resumption handles.
        setup.insert("sessionResumption", self.config.session_resumption.clone());
        setup.insert("inputAudioTranscription", self.config.input_audio_transcription.clone());
        setup.insert("outputAudioTranscription", self.config.output_audio_transcription.clone());
        setup.insert("contextWindowCompression", self.config.context_window_compression.clone());
        if let Some(tools) = &self.config.tools {
            setup.insert("tools", tools.clone());
        }
        Value::Object(setup)
    }
}

/// Boxed connector future.
pub type LiveConnectorFuture = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<Arc<dyn GeminiLiveWireSession>, LiveConnectError>> + Send>,
>;

/// Connector signature.
pub type GeminiLiveConnector = Arc<dyn Fn(LiveConnectParams) -> LiveConnectorFuture + Send + Sync>;

/// A protocol clock seam.
pub trait GeminiLiveClock: Send + Sync {
    /// Current time in ms.
    fn now(&self) -> i64;
    /// Schedules a callback; returns a timer id.
    fn set_timeout(&self, callback: Box<dyn FnOnce() + Send>, delay_ms: i64) -> u64;
    /// Clears a timer.
    fn clear_timeout(&self, timer: u64);
}

/// Protocol options.
pub struct GeminiLiveProtocolOptions {
    /// Clock.
    pub clock: Option<Arc<dyn GeminiLiveClock>>,
    /// Connect timeout.
    pub connect_timeout_ms: Option<i64>,
    /// Connector.
    pub connector: GeminiLiveConnector,
    /// Idle timeout.
    pub idle_timeout_ms: Option<i64>,
    /// Model.
    pub model: String,
    /// Event sink.
    pub on_event: Arc<dyn Fn(GeminiLiveProtocolEvent) + Send + Sync>,
    /// Parent signal.
    pub signal: Option<AbortSignal>,
    /// Function declarations tool groups.
    pub tools: Option<Value>,
    /// Extra instructions.
    pub instructions: Vec<String>,
    /// Chosen voice.
    pub voice: Option<String>,
}

// ---------------------------------------------------------------------------
// validation helpers

fn utf8_bytes(text: &str) -> usize {
    text.len()
}

fn is_object(value: &Value) -> bool {
    value.as_object().is_some()
}

fn has_exact_keys(value: &Value, required: &[&str], allowed: &[&str]) -> bool {
    let Some(object) = value.as_object() else { return false };
    object.keys().all(|key| required.contains(&key.as_str()) || allowed.contains(&key.as_str()))
        && required.iter().all(|key| object.contains_key(key))
}

#[allow(dead_code)]
fn exact_keys(value: &Value, keys: &[&str]) -> bool {
    has_exact_keys(value, keys, &[])
}

fn bounded_optional_string(value: Option<&Value>, max: usize) -> bool {
    match value {
        None => true,
        Some(Value::String(text)) => utf8_bytes(text.as_str()) <= max,
        _ => false,
    }
}

fn valid_duration(value: Option<&Value>) -> bool {
    match value {
        None => true,
        Some(Value::String(text)) => {
            let Some(body) = text.strip_suffix('s') else { return false };
            let (whole, frac) = match body.split_once('.') {
                Some((w, f)) => (w, Some(f)),
                None => (body, None),
            };
            let whole_ok = whole == "0"
                || (!whole.is_empty()
                    && whole.len() <= 9
                    && whole.as_bytes()[0].is_ascii_digit()
                    && whole.as_bytes()[0] != b'0'
                    && whole.bytes().all(|b| b.is_ascii_digit()));
            let frac_ok = frac.is_none_or(|f| (1..=9).contains(&f.len()) && f.bytes().all(|b| b.is_ascii_digit()));
            whole_ok && frac_ok
        }
        _ => false,
    }
}

#[allow(dead_code)]
fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn bounded_json_bytes(value: &Value, max: usize) -> Option<usize> {
    let serialized = aiden_json::to_string(value);
    let bytes = utf8_bytes(&serialized);
    if bytes <= max { Some(bytes) } else { None }
}

fn clone_json_record(value: &Value, max: usize) -> Option<Value> {
    let serialized = aiden_json::to_string(value);
    if utf8_bytes(&serialized) > max {
        return None;
    }
    let parsed = aiden_json::parse(&serialized).ok()?;
    if is_object(&parsed) { Some(parsed) } else { None }
}

fn finite_count(value: Option<&Value>) -> Option<u64> {
    match value {
        None => Some(0),
        Some(Value::Number(number)) => {
            let n = *number;
            if n.is_finite() && n.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(&n) {
                Some(n as u64)
            } else {
                None
            }
        }
        Some(_) => None,
    }
}

fn valid_base64(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return false;
    }
    let mut padding = 0;
    if value.ends_with("==") {
        padding = 2;
    } else if value.ends_with('=') {
        padding = 1;
    }
    for byte in &bytes[..bytes.len() - padding] {
        let code = *byte;
        let allowed = code.is_ascii_uppercase()
            || code.is_ascii_lowercase()
            || code.is_ascii_digit()
            || code == b'+'
            || code == b'/';
        if !allowed {
            return false;
        }
    }
    for byte in &bytes[bytes.len() - padding..] {
        if *byte != b'=' {
            return false;
        }
    }
    true
}

fn decode_base64(value: Option<&Value>, max_bytes: usize) -> Option<Vec<u8>> {
    let Some(Value::String(text)) = value else { return None };
    if text.as_str().len() > max_bytes.div_ceil(3) * 4 + 4 {
        return None;
    }
    if !valid_base64(text.as_str()) {
        return None;
    }
    let decoded = b64::decode(text.as_str())?;
    if decoded.is_empty() || decoded.len() > max_bytes {
        return None;
    }
    if b64::encode(&decoded) != text.as_str() {
        return None;
    }
    Some(decoded)
}

fn audio_chunk_duration_ms(bytes: usize) -> f64 {
    (bytes * 1_000) as f64 / (GEMINI_LIVE_INPUT_SAMPLE_RATE as f64 * GEMINI_LIVE_PCM_BYTES_PER_SAMPLE as f64)
}

fn valid_jpeg(bytes: &[u8]) -> bool {
    bytes.len() >= 4
        && bytes.len() <= GEMINI_LIVE_MAX_JPEG_BYTES
        && bytes[0] == 0xff
        && bytes[1] == 0xd8
        && bytes[bytes.len() - 2] == 0xff
        && bytes[bytes.len() - 1] == 0xd9
}

fn valid_function_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 128
        && (bytes[0].is_ascii_alphabetic() || bytes[0] == b'_')
        && bytes[1..].iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
}

fn valid_tool_call_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 256
        && bytes.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
}

fn valid_tool_identity(id: Option<&Value>, name: Option<&Value>) -> bool {
    let (Some(id), Some(name)) = (id.and_then(Value::as_str), name.and_then(Value::as_str)) else {
        return false;
    };
    valid_tool_call_id(id) && valid_function_name(name)
}

fn supports_background_thinking(model: &str) -> bool {
    model == "gemini-4-live" || model.ends_with("-extended-thinking")
}

fn safe_history(turns: &[GeminiLiveHistoryTurn]) -> Result<Value, String> {
    if turns.len() > MAX_HISTORY_TURNS {
        return Err("Live history exceeds its turn limit.".to_owned());
    }
    let mut total_bytes = 0usize;
    let mut content = Vec::new();
    for turn in turns {
        if turn.role != "user" && turn.role != "model" {
            return Err("Live history contains an invalid role.".to_owned());
        }
        if turn.text.is_empty() {
            return Err("Live history contains empty text.".to_owned());
        }
        total_bytes += utf8_bytes(&turn.text);
        if total_bytes > MAX_HISTORY_BYTES {
            return Err("Live history exceeds its size limit.".to_owned());
        }
        content.push(Value::from(serde_json::json!({
            "role": turn.role,
            "parts": [{ "text": turn.text }]
        })));
    }
    Ok(Value::Array(content))
}

fn live_connect_config(
    signal: AbortSignal,
    model: &str,
    handle: Option<&str>,
    tools: Option<&Value>,
    instructions: &[String],
    voice: Option<&str>,
) -> LiveConnectConfig {
    let extra = instructions.iter().filter(|line| !line.trim().is_empty()).cloned().collect::<Vec<_>>().join(" ");
    let with_extra = |base: &str| if extra.is_empty() { base.to_owned() } else { format!("{base} {extra}") };
    let mut has_computer_use = false;
    let mut has_aiden_app_control = false;
    if let Some(tools) = tools.and_then(Value::as_array) {
        for tool in tools {
            if let Some(declarations) = tool.get("functionDeclarations").and_then(Value::as_array) {
                for declaration in declarations {
                    match declaration.get("name").and_then(Value::as_str) {
                        Some("computer_use") => has_computer_use = true,
                        Some("use_aiden") => has_aiden_app_control = true,
                        _ => {}
                    }
                }
            }
        }
    }
    let mut config = LiveConnectConfig {
        abort_signal: signal,
        response_modalities: vec!["AUDIO".to_owned()],
        input_audio_transcription: Value::from(serde_json::json!({})),
        output_audio_transcription: Value::from(serde_json::json!({})),
        speech_config: None,
        thinking_config: None,
        system_instruction: None,
        history_config: None,
        context_window_compression: Value::from(serde_json::json!({ "slidingWindow": {} })),
        session_resumption: if let Some(handle) = handle {
            Value::from(serde_json::json!({ "handle": handle }))
        } else {
            Value::from(serde_json::json!({}))
        },
        tools: tools.cloned(),
    };
    if let Some(voice) = voice {
        config.speech_config =
            Some(Value::from(serde_json::json!({ "voiceConfig": { "prebuiltVoiceConfig": { "voiceName": voice } } })));
    }
    if supports_background_thinking(model) {
        config.thinking_config = Some(Value::from(serde_json::json!({ "thinkingLevel": "LOW" })));
        let base = if has_computer_use {
            "Keep the conversation fully voice-first. Briefly tell the user what you are doing while background reasoning or tools are still running. Execute the user's requested screen actions directly during this Live session without per-action approval prompts. Stop when the user cancels. Never claim that an action completed until its tool result confirms it."
        } else if has_aiden_app_control {
            "Keep the conversation fully voice-first. Briefly tell the user what you are doing while background reasoning or tools are still running. You can act inside Aiden's own window only through your Aiden tools. You cannot act on other apps or the user's screen outside Aiden in this session; if asked, say so plainly."
        } else {
            "Keep the conversation fully voice-first. Briefly tell the user what you are doing while background reasoning is still running. You cannot click, type or act on the user's screen in this session; if asked, say so plainly."
        };
        config.system_instruction = Some(with_extra(base));
    } else if !extra.is_empty() {
        config.system_instruction = Some(extra);
    }
    if handle.is_none() {
        config.history_config = Some(Value::from(serde_json::json!({ "initialHistoryInClientContent": true })));
    }
    config
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ToolCallStatus {
    Issued,
    Completed,
    Cancelled,
}

impl ToolCallStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Issued => "issued",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
        }
    }
}

struct ToolCallEntry {
    name: String,
    status: ToolCallStatus,
}

#[allow(dead_code)]
#[derive(Default)]
struct Transaction {
    events: Vec<GeminiLiveProtocolEvent>,
    effects: Vec<Box<dyn FnOnce() + Send>>,
    meaningful_members: usize,
    decoded_bytes: usize,
}

struct Inner {
    clock: Arc<dyn GeminiLiveClock>,
    connect_timeout_ms: i64,
    idle_timeout_ms: i64,
    connector: GeminiLiveConnector,
    model: String,
    on_event: Arc<dyn Fn(GeminiLiveProtocolEvent) + Send + Sync>,
    parent_signal: Option<AbortSignal>,
    tools: Option<Value>,
    instructions: Vec<String>,
    voice: Option<String>,
    state: Mutex<ProtocolState>,
}

struct ProtocolState {
    phase: GeminiLiveProtocolState,
    generation: u64,
    wire: Option<Arc<dyn GeminiLiveWireSession>>,
    attempt_controller: Option<Arc<AbortController>>,
    idle_timer: Option<u64>,
    frame_timer: Option<u64>,
    pending_frame: Option<Vec<u8>>,
    last_frame_at: Option<i64>,
    last_provider_activity_at: i64,
    audio_packets: Vec<(usize, i64)>,
    server_event_times: Vec<i64>,
    output_audio_times: Vec<(i64, usize)>,
    decoded_audio_bytes_this_event: usize,
    tool_calls: HashMap<String, ToolCallEntry>,
    seeded: bool,
    resumption_handle: Option<String>,
    resumption_in_flight: bool,
    transaction: Option<Transaction>,
    transaction_events: Option<Vec<GeminiLiveProtocolEvent>>,
    transaction_effects: Option<Vec<Box<dyn FnOnce() + Send>>>,
    transaction_meaningful_members: usize,
    transaction_decoded_bytes: usize,
    malformed_stage: GeminiLiveMalformedStage,
}

/// Production-inert Phase-0 Live protocol core.
#[derive(Clone)]
pub struct GeminiLiveProtocol {
    inner: Arc<Inner>,
}

fn malformed_at(
    stage: GeminiLiveMalformedStage,
    detail: Option<GeminiLiveProtocolDiagnosticDetail>,
) -> GeminiLiveProtocolFailure {
    GeminiLiveProtocolFailure {
        code: GeminiLiveProtocolErrorCode::MalformedServerEvent,
        diagnostic: Some(stage),
        diagnostic_detail: detail,
    }
}

fn keys(values: &[&'static str]) -> Vec<&'static str> {
    values.to_vec()
}

fn interaction_status_diagnostic(
    turn_complete: Option<&Value>,
    interaction_status: Option<&Value>,
) -> GeminiLiveProtocolDiagnosticDetail {
    let status = match interaction_status.and_then(Value::as_str) {
        Some(status) if INTERACTION_STATUSES.contains(&status) => "official",
        _ => "invalid",
    };
    match turn_complete {
        Some(Value::Bool(true)) => "interaction_turn_true_status_invalid",
        Some(Value::Bool(false)) => {
            if status == "official" {
                "interaction_turn_false_status_official"
            } else {
                "interaction_turn_false_status_invalid"
            }
        }
        None => {
            if status == "official" {
                "interaction_turn_absent_status_official"
            } else {
                "interaction_turn_absent_status_invalid"
            }
        }
        Some(_) => {
            if status == "official" {
                "interaction_turn_invalid_status_official"
            } else {
                "interaction_turn_invalid_status_invalid"
            }
        }
    }
}

const INTERACTION_STATUSES: [&str; 4] = ["INTERACTION_STATUS_UNSPECIFIED", "IN_PROGRESS", "REQUIRES_ACTION", "IDLE"];
const VOICE_ACTIVITY_TYPES: [&str; 3] = ["TYPE_UNSPECIFIED", "ACTIVITY_START", "ACTIVITY_END"];
const VAD_SIGNAL_TYPES: [&str; 3] = ["VAD_SIGNAL_TYPE_UNSPECIFIED", "VAD_SIGNAL_TYPE_SOS", "VAD_SIGNAL_TYPE_EOS"];
const SUPPORTED_SERVER_MESSAGE_KEYS: [&str; 9] = [
    "setupComplete",
    "serverContent",
    "toolCall",
    "toolCallCancellation",
    "usageMetadata",
    "sessionResumptionUpdate",
    "goAway",
    "voiceActivity",
    "voiceActivityDetectionSignal",
];

impl GeminiLiveProtocol {
    /// Creates the protocol core.
    pub fn new(options: GeminiLiveProtocolOptions) -> Result<Self, String> {
        let model_for_check = options.model.replace('/', ".");
        if !valid_function_name(&model_for_check) {
            return Err("Live model identifier is invalid.".to_owned());
        }
        let connect_timeout_ms = options.connect_timeout_ms.unwrap_or(10_000);
        let idle_timeout_ms = options.idle_timeout_ms.unwrap_or(11 * 60_000);
        if connect_timeout_ms <= 0 || idle_timeout_ms <= 0 {
            return Err("Live deadlines must be positive.".to_owned());
        }
        let clock: Arc<dyn GeminiLiveClock> = options.clock.unwrap_or_else(|| Arc::new(RealClock::new()));
        let inner = Inner {
            clock,
            connect_timeout_ms,
            idle_timeout_ms,
            connector: options.connector,
            model: options.model,
            on_event: options.on_event,
            parent_signal: options.signal,
            tools: options.tools,
            instructions: options.instructions,
            voice: options.voice,
            state: Mutex::new(ProtocolState {
                phase: GeminiLiveProtocolState::Idle,
                generation: 0,
                wire: None,
                attempt_controller: None,
                idle_timer: None,
                frame_timer: None,
                pending_frame: None,
                last_frame_at: None,
                last_provider_activity_at: 0,
                audio_packets: Vec::new(),
                server_event_times: Vec::new(),
                output_audio_times: Vec::new(),
                decoded_audio_bytes_this_event: 0,
                tool_calls: HashMap::new(),
                seeded: false,
                resumption_handle: None,
                resumption_in_flight: false,
                transaction: None,
                transaction_events: None,
                transaction_effects: None,
                transaction_meaningful_members: 0,
                transaction_decoded_bytes: 0,
                malformed_stage: GeminiLiveMalformedStage::Message,
            }),
        };
        Ok(Self { inner: Arc::new(inner) })
    }

    /// Current phase.
    pub fn state(&self) -> GeminiLiveProtocolState {
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner()).phase
    }

    /// Starts the protocol and seeds history.
    pub async fn start(&self, history: &[GeminiLiveHistoryTurn]) -> Result<(), LiveConnectError> {
        if self.state() != GeminiLiveProtocolState::Idle {
            return Err(LiveConnectError::Other("Live protocol has already started.".to_owned()));
        }
        if let Err(error) = safe_history(history) {
            return Err(LiveConnectError::Other(error));
        }
        if let Some(signal) = &self.inner.parent_signal {
            if signal.is_aborted() {
                self.stop(Some("cancelled"));
                return Err(LiveConnectError::Protocol(GeminiLiveProtocolFailure::new(
                    GeminiLiveProtocolErrorCode::Cancelled,
                )));
            }
            let inner = Arc::clone(&self.inner);
            signal.on_abort(move || {
                GeminiLiveProtocol { inner: Arc::clone(&inner) }.stop(Some("cancelled"));
            });
        }
        self.open_connection(None, "connecting").await?;
        self.seed_history(history).map_err(LiveConnectError::Other)?;
        Ok(())
    }

    /// Seeds history once.
    pub fn seed_history(&self, turns: &[GeminiLiveHistoryTurn]) -> Result<(), String> {
        self.require_open()?;
        {
            let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.seeded {
                return Err("Live history may only be seeded once.".to_owned());
            }
        }
        let content = safe_history(turns)?;
        let params = if turns.is_empty() {
            Value::from(serde_json::json!({ "turnComplete": true }))
        } else {
            Value::from(serde_json::json!({ "turns": content, "turnComplete": true }))
        };
        self.dispatch(|wire| wire.send_client_content(&params))?;
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner()).seeded = true;
        Ok(())
    }

    /// Sends conversational text.
    pub fn send_text(&self, text: &str) -> Result<(), String> {
        self.require_open_and_seeded()?;
        if text.is_empty() || utf8_bytes(text) > MAX_TEXT_BYTES {
            return Err("Live text is empty or exceeds its size limit.".to_owned());
        }
        let params = Value::from(serde_json::json!({ "text": text }));
        self.dispatch(|wire| wire.send_realtime_input(&params))
    }

    /// Sends one bounded 20-40 ms PCM chunk.
    pub fn send_audio(&self, pcm: &[u8]) -> Result<(), String> {
        self.require_open_and_seeded()?;
        if !pcm.len().is_multiple_of(GEMINI_LIVE_PCM_BYTES_PER_SAMPLE) {
            return Err("Live audio must be signed 16-bit PCM.".to_owned());
        }
        let duration = audio_chunk_duration_ms(pcm.len());
        if !(GEMINI_LIVE_MIN_AUDIO_CHUNK_MS..=GEMINI_LIVE_MAX_AUDIO_CHUNK_MS).contains(&duration) {
            return Err("Live audio chunks must be between 20 and 40 milliseconds.".to_owned());
        }
        let now = self.inner.clock.now();
        {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.audio_packets.retain(|(_, time)| *time > now - 1_000);
            let total: usize = state.audio_packets.iter().map(|(bytes, _)| *bytes).sum();
            if state.audio_packets.len() >= MAX_AUDIO_PACKETS_PER_SECOND
                || total + pcm.len() > MAX_INPUT_AUDIO_BYTES_PER_SECOND
            {
                return Err("Live audio exceeded its packet-rate limit.".to_owned());
            }
            state.audio_packets.push((pcm.len(), now));
        }
        let params = Value::from(serde_json::json!({
            "audio": { "data": b64::encode(pcm), "mimeType": format!("audio/pcm;rate={GEMINI_LIVE_INPUT_SAMPLE_RATE}") }
        }));
        self.dispatch(|wire| wire.send_realtime_input(&params))
    }

    /// Ends the audio stream.
    pub fn end_audio(&self) -> Result<(), String> {
        self.require_open_and_seeded()?;
        let params = Value::from(serde_json::json!({ "audioStreamEnd": true }));
        self.dispatch(|wire| wire.send_realtime_input(&params))
    }

    /// Sends or queues one JPEG frame (at most one per second).
    pub fn send_jpeg(&self, frame: &[u8]) -> Result<&'static str, String> {
        self.require_open_and_seeded()?;
        if !valid_jpeg(frame) {
            return Err("Live screen frames must be bounded JPEG images.".to_owned());
        }
        let now = self.inner.clock.now();
        let last = self.inner.state.lock().unwrap_or_else(|e| e.into_inner()).last_frame_at;
        if last.is_none_or(|last| now - last >= GEMINI_LIVE_VIDEO_INTERVAL_MS) {
            self.send_frame_now(frame)?;
            return Ok("sent");
        }
        let replaced = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let replaced = state.pending_frame.is_some();
            state.pending_frame = Some(frame.to_vec());
            if state.frame_timer.is_none() {
                let delay = GEMINI_LIVE_VIDEO_INTERVAL_MS - (now - last.unwrap_or(now));
                let weak = Arc::downgrade(&self.inner);
                let timer = self.inner.clock.set_timeout(
                    Box::new(move || {
                        let Some(inner) = weak.upgrade() else { return };
                        let protocol = GeminiLiveProtocol { inner };
                        let pending = {
                            let mut state = protocol.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                            state.frame_timer = None;
                            state.pending_frame.take()
                        };
                        if let Some(pending) = pending
                            && protocol.state() == GeminiLiveProtocolState::Open
                        {
                            drop(protocol.send_frame_now(&pending));
                        }
                    }),
                    delay,
                );
                state.frame_timer = Some(timer);
            }
            replaced
        };
        Ok(if replaced { "replaced" } else { "queued" })
    }

    /// Sends a tool response for an issued call.
    pub fn send_tool_result(&self, result: GeminiLiveToolResult) -> Result<(), String> {
        self.require_open_and_seeded()?;
        if !valid_tool_identity(Some(&Value::from(result.id.as_str())), Some(&Value::from(result.name.as_str())))
            || !is_object(&result.response)
        {
            return Err("Live tool result has an invalid identity or response.".to_owned());
        }
        let safe_response = clone_json_record(&result.response, MAX_TOOL_RESULT_BYTES)
            .ok_or_else(|| "Live tool result exceeds its size limit.".to_owned())?;
        {
            let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(issued) = state.tool_calls.get(&result.id) else {
                return Err("Live tool result does not match an issued call.".to_owned());
            };
            if issued.name != result.name {
                return Err("Live tool result does not match an issued call.".to_owned());
            }
            if issued.status != ToolCallStatus::Issued {
                return Err(format!("Live tool call is already {}.", issued.status.as_str()));
            }
        }
        let params = Value::from(serde_json::json!({
            "functionResponses": { "id": result.id, "name": result.name, "response": safe_response }
        }));
        self.dispatch(|wire| wire.send_tool_response(&params))?;
        if let Some(call) = self.inner.state.lock().unwrap_or_else(|e| e.into_inner()).tool_calls.get_mut(&result.id) {
            call.status = ToolCallStatus::Completed;
        }
        Ok(())
    }

    /// Stops the session.
    pub fn stop(&self, reason: Option<&str>) {
        let reason = reason.unwrap_or("user");
        let (wire, old_timer, frame_timer, closing_ev) = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(
                state.phase,
                GeminiLiveProtocolState::Closed
                    | GeminiLiveProtocolState::Failed
                    | GeminiLiveProtocolState::Disconnected
            ) {
                return;
            }
            let closing_ev = self.set_state(&mut state, GeminiLiveProtocolState::Closing);
            state.generation += 1;
            if let Some(controller) = state.attempt_controller.take() {
                controller.abort();
            }
            let idle_timer = state.idle_timer.take();
            let frame_timer = state.frame_timer.take();
            state.pending_frame = None;
            state.audio_packets.clear();
            state.server_event_times.clear();
            state.output_audio_times.clear();
            state.decoded_audio_bytes_this_event = 0;
            state.transaction_decoded_bytes = 0;
            let wire = state.wire.take();
            (wire, idle_timer, frame_timer, closing_ev)
        };
        if let Some(ev) = closing_ev {
            (self.inner.on_event)(ev);
        }
        if let Some(timer) = old_timer {
            self.inner.clock.clear_timeout(timer);
        }
        if let Some(timer) = frame_timer {
            self.inner.clock.clear_timeout(timer);
        }
        if let Some(wire) = wire {
            wire.close();
        }
        let closed_ev = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            self.set_state(&mut state, GeminiLiveProtocolState::Closed)
        };
        if let Some(ev) = closed_ev {
            (self.inner.on_event)(ev);
        }
        if reason == "cancelled" {
            self.emit_error(GeminiLiveProtocolErrorCode::Cancelled, None, None);
        }
    }

    async fn open_connection(&self, handle: Option<String>, next_state: &'static str) -> Result<(), LiveConnectError> {
        let next = if next_state == "resuming" {
            GeminiLiveProtocolState::Resuming
        } else {
            GeminiLiveProtocolState::Connecting
        };
        let (generation, state_ev) = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let state_ev = self.set_state(&mut state, next);
            state.generation += 1;
            let generation = state.generation;
            let controller = Arc::new(AbortController::new());
            state.attempt_controller = Some(Arc::clone(&controller));
            (generation, state_ev)
        };
        if let Some(ev) = state_ev {
            (self.inner.on_event)(ev);
        }
        let controller = self
            .inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .attempt_controller
            .clone()
            .unwrap_or_else(|| Arc::new(AbortController::new()));
        let connected = Arc::new(AtomicBool::new(false));
        let (failure_tx, failure_rx) = tokio::sync::oneshot::channel::<LiveConnectError>();
        let failure_tx = Arc::new(Mutex::new(Some(failure_tx)));
        let callbacks = LiveWireCallbacks {
            on_open: Arc::new(|| {}),
            on_message: {
                let weak = Arc::downgrade(&self.inner);
                Arc::new(move |message| {
                    let Some(inner) = weak.upgrade() else { return };
                    let current_generation = inner.state.lock().unwrap_or_else(|e| e.into_inner()).generation;
                    if generation != current_generation {
                        return;
                    }
                    let protocol = GeminiLiveProtocol { inner: Arc::clone(&inner) };
                    match protocol.handle_server_message(&message) {
                        Ok(()) => {}
                        Err(failure) => {
                            protocol.fail_transport(failure.code, failure.diagnostic, failure.diagnostic_detail);
                        }
                    }
                })
            },
            on_error: {
                let weak = Arc::downgrade(&self.inner);
                let connected = Arc::clone(&connected);
                let failure_tx = Arc::clone(&failure_tx);
                Arc::new(move |connection_error| {
                    let Some(inner) = weak.upgrade() else { return };
                    let current_generation = inner.state.lock().unwrap_or_else(|e| e.into_inner()).generation;
                    if generation != current_generation {
                        return;
                    }
                    let protocol = GeminiLiveProtocol { inner };
                    if !connected.load(Ordering::SeqCst) {
                        let error = match connection_error {
                            Some(error) => LiveConnectError::Connection(error),
                            None => LiveConnectError::Protocol(GeminiLiveProtocolFailure::new(
                                GeminiLiveProtocolErrorCode::TransportError,
                            )),
                        };
                        if let Some(tx) = failure_tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                            drop(tx.send(error));
                        }
                    } else {
                        protocol.fail_transport(GeminiLiveProtocolErrorCode::TransportError, None, None);
                    }
                })
            },
            on_close: {
                let weak = Arc::downgrade(&self.inner);
                let connected = Arc::clone(&connected);
                let failure_tx = Arc::clone(&failure_tx);
                Arc::new(move |_code, _reason, _clean| {
                    let Some(inner) = weak.upgrade() else { return };
                    let current_generation = inner.state.lock().unwrap_or_else(|e| e.into_inner()).generation;
                    if generation != current_generation {
                        return;
                    }
                    let protocol = GeminiLiveProtocol { inner };
                    if !connected.load(Ordering::SeqCst) {
                        if let Some(tx) = failure_tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                            drop(tx.send(LiveConnectError::Protocol(GeminiLiveProtocolFailure::new(
                                GeminiLiveProtocolErrorCode::UnexpectedDisconnect,
                            ))));
                        }
                    } else {
                        protocol.unexpected_disconnect();
                    }
                })
            },
        };
        let config = live_connect_config(
            controller.signal(),
            &self.inner.model,
            handle.as_deref(),
            self.inner.tools.as_ref(),
            &self.inner.instructions,
            self.inner.voice.as_deref(),
        );
        let params = LiveConnectParams { model: self.inner.model.clone(), callbacks, config };
        // Connect timeout through the injected clock.
        let (timeout_tx, timeout_rx) = tokio::sync::oneshot::channel::<LiveConnectError>();
        let timeout_tx = Arc::new(Mutex::new(Some(timeout_tx)));
        let timer = self.inner.clock.set_timeout(
            Box::new(move || {
                if let Some(tx) = timeout_tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    drop(tx.send(LiveConnectError::Protocol(GeminiLiveProtocolFailure::new(
                        GeminiLiveProtocolErrorCode::ConnectTimeout,
                    ))));
                }
            }),
            self.inner.connect_timeout_ms,
        );
        let next_signal = controller.signal();
        let connecting = (self.inner.connector)(params);
        let result: Result<Arc<dyn GeminiLiveWireSession>, LiveConnectError> = {
            let mut connecting = connecting;
            let mut failure_rx = failure_rx;
            let mut timeout_rx = timeout_rx;
            let abort_signal = next_signal.clone();
            tokio::select! {
                result = &mut connecting => {
                    match result {
                        Ok(wire) => Ok(wire),
                        Err(error) => Err(error),
                    }
                }
                failure = &mut failure_rx => match failure {
                    Ok(error) => Err(error),
                    Err(_) => Err(LiveConnectError::Protocol(GeminiLiveProtocolFailure::new(GeminiLiveProtocolErrorCode::TransportError))),
                },
                timeout = &mut timeout_rx => match timeout {
                    Ok(error) => Err(error),
                    Err(_) => Err(LiveConnectError::Protocol(GeminiLiveProtocolFailure::new(GeminiLiveProtocolErrorCode::ConnectTimeout))),
                },
                _ = abort_signal.cancelled() => Err(LiveConnectError::Protocol(GeminiLiveProtocolFailure::new(GeminiLiveProtocolErrorCode::Cancelled))),
            }
        };
        let _ = timer;
        self.inner.clock.clear_timeout(timer);
        match result {
            Ok(wire) => {
                let current = self.inner.state.lock().unwrap_or_else(|e| e.into_inner()).generation;
                if generation != current || controller.signal().is_aborted() {
                    wire.close();
                    return Err(LiveConnectError::Protocol(GeminiLiveProtocolFailure::new(
                        GeminiLiveProtocolErrorCode::Cancelled,
                    )));
                }
                connected.store(true, Ordering::SeqCst);
                let open_ev = {
                    let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    state.wire = Some(wire);
                    let now = self.inner.clock.now();
                    state.last_provider_activity_at = now;
                    let open_ev = self.set_state(&mut state, GeminiLiveProtocolState::Open);
                    self.arm_idle_deadline_locked(&mut state);
                    open_ev
                };
                if let Some(ev) = open_ev {
                    (self.inner.on_event)(ev);
                }
                Ok(())
            }
            Err(error) => {
                controller.abort();
                let should_fail = {
                    let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    state.generation == generation && state.phase != GeminiLiveProtocolState::Closed
                };
                if should_fail {
                    self.fail_transport(error.code(), None, None);
                }
                Err(error)
            }
        }
    }

    fn set_state(&self, state: &mut ProtocolState, next: GeminiLiveProtocolState) -> Option<GeminiLiveProtocolEvent> {
        if state.phase == next {
            return None;
        }
        state.phase = next;
        let event = GeminiLiveProtocolEvent::State(next);
        if let Some(events) = state.transaction_events.as_mut() {
            events.push(event);
            None
        } else {
            Some(event)
        }
    }

    fn emit(&self, event: GeminiLiveProtocolEvent) {
        let buffered = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(events) = state.transaction_events.as_mut() {
                events.push(event);
                return;
            }
            false
        };
        let _ = buffered;
        (self.inner.on_event)(event);
    }

    fn touch_provider_activity(&self) {
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.phase != GeminiLiveProtocolState::Open {
            return;
        }
        let now = self.inner.clock.now();
        state.last_provider_activity_at = now;
        self.arm_idle_deadline_locked(&mut state);
    }

    fn arm_idle_deadline_locked(&self, state: &mut ProtocolState) {
        if let Some(timer) = state.idle_timer.take() {
            let _ = state.idle_timer.take();
            self.inner.clock.clear_timeout(timer);
        }
        if state.phase != GeminiLiveProtocolState::Open {
            return;
        }
        let now = self.inner.clock.now();
        let elapsed = (now - state.last_provider_activity_at).max(0);
        let delay = (self.inner.idle_timeout_ms - elapsed).max(1);
        let weak = Arc::downgrade(&self.inner);
        let timer = self.inner.clock.set_timeout(
            Box::new(move || {
                let Some(inner) = weak.upgrade() else { return };
                let protocol = GeminiLiveProtocol { inner };
                let mut state = protocol.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                state.idle_timer = None;
                if state.phase != GeminiLiveProtocolState::Open {
                    return;
                }
                let now = protocol.inner.clock.now();
                if now - state.last_provider_activity_at < protocol.inner.idle_timeout_ms {
                    protocol.arm_idle_deadline_locked(&mut state);
                    return;
                }
                drop(state);
                protocol.emit_error(GeminiLiveProtocolErrorCode::IdleTimeout, None, None);
                protocol.stop_for_disconnect("failed");
            }),
            delay,
        );
        state.idle_timer = Some(timer);
    }

    fn clear_timers_and_queues_locked(&self, state: &mut ProtocolState) {
        if let Some(timer) = state.idle_timer.take() {
            self.inner.clock.clear_timeout(timer);
        }
        if let Some(timer) = state.frame_timer.take() {
            self.inner.clock.clear_timeout(timer);
        }
        state.pending_frame = None;
        state.audio_packets.clear();
        state.server_event_times.clear();
        state.output_audio_times.clear();
        state.decoded_audio_bytes_this_event = 0;
        state.transaction_decoded_bytes = 0;
    }

    fn unexpected_disconnect(&self) {
        self.emit_error(GeminiLiveProtocolErrorCode::UnexpectedDisconnect, None, None);
        self.emit(GeminiLiveProtocolEvent::ReconnectRequired { reason: "unexpected_disconnect" });
        self.stop_for_disconnect("disconnected");
    }

    fn fail_transport(
        &self,
        code: GeminiLiveProtocolErrorCode,
        diagnostic: Option<GeminiLiveMalformedStage>,
        diagnostic_detail: Option<GeminiLiveProtocolDiagnosticDetail>,
    ) {
        {
            let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(
                state.phase,
                GeminiLiveProtocolState::Closed
                    | GeminiLiveProtocolState::Failed
                    | GeminiLiveProtocolState::Disconnected
            ) {
                return;
            }
        }
        self.emit_error(code, diagnostic, diagnostic_detail);
        self.stop_for_disconnect("failed");
    }

    fn stop_for_disconnect(&self, target: &'static str) {
        let (wire, state_ev) = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.generation += 1;
            if let Some(controller) = state.attempt_controller.take() {
                controller.abort();
            }
            self.clear_timers_and_queues_locked(&mut state);
            let wire = state.wire.take();
            let next = if target == "disconnected" {
                GeminiLiveProtocolState::Disconnected
            } else {
                GeminiLiveProtocolState::Failed
            };
            let state_ev = self.set_state(&mut state, next);
            (wire, state_ev)
        };
        if let Some(ev) = state_ev {
            (self.inner.on_event)(ev);
        }
        if let Some(wire) = wire {
            wire.close();
        }
    }

    fn emit_error(
        &self,
        code: GeminiLiveProtocolErrorCode,
        diagnostic: Option<GeminiLiveMalformedStage>,
        diagnostic_detail: Option<GeminiLiveProtocolDiagnosticDetail>,
    ) {
        self.emit(GeminiLiveProtocolEvent::Error { code, message: code.message(), diagnostic, diagnostic_detail });
    }

    fn require_open(&self) -> Result<(), String> {
        let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.phase != GeminiLiveProtocolState::Open || state.wire.is_none() {
            return Err("Live connection is not open.".to_owned());
        }
        Ok(())
    }

    fn require_open_and_seeded(&self) -> Result<(), String> {
        self.require_open()?;
        if !self.inner.state.lock().unwrap_or_else(|e| e.into_inner()).seeded {
            return Err("Live history must be seeded before realtime input.".to_owned());
        }
        Ok(())
    }

    fn dispatch(
        &self,
        operation: impl FnOnce(&Arc<dyn GeminiLiveWireSession>) -> Result<(), String>,
    ) -> Result<(), String> {
        let wire = self.inner.state.lock().unwrap_or_else(|e| e.into_inner()).wire.clone();
        let Some(wire) = wire else { return Err("Live connection is not open.".to_owned()) };
        match operation(&wire) {
            Ok(()) => Ok(()),
            Err(_) => {
                self.fail_transport(GeminiLiveProtocolErrorCode::TransportError, None, None);
                Err(GeminiLiveProtocolFailure::new(GeminiLiveProtocolErrorCode::TransportError).to_string())
            }
        }
    }

    fn send_frame_now(&self, frame: &[u8]) -> Result<(), String> {
        self.require_open_and_seeded()?;
        let params = Value::from(serde_json::json!({
            "video": { "data": b64::encode(frame), "mimeType": "image/jpeg" }
        }));
        self.dispatch(|wire| wire.send_realtime_input(&params))?;
        let now = self.inner.clock.now();
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner()).last_frame_at = Some(now);
        Ok(())
    }

    async fn resume_after_go_away(&self, handle: String) {
        let should = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.phase != GeminiLiveProtocolState::Open {
                state.resumption_in_flight = false;
                return;
            }
            let old_wire = state.wire.take();
            state.generation += 1;
            if let Some(controller) = state.attempt_controller.take() {
                controller.abort();
            }
            if let Some(timer) = state.idle_timer.take() {
                self.inner.clock.clear_timeout(timer);
            }
            Some(old_wire)
        };
        if let Some(old_wire) = should.flatten() {
            old_wire.close();
        }
        let result = self.open_connection(Some(handle), "resuming").await;
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let closed = state.phase == GeminiLiveProtocolState::Closed;
        state.resumption_in_flight = false;
        drop(state);
        if result.is_err() && !closed {
            self.emit(GeminiLiveProtocolEvent::ReconnectRequired { reason: "resume_failed" });
        }
    }

    // -----------------------------------------------------------------------
    // inbound validation

    fn malformed(&self, detail: Option<GeminiLiveProtocolDiagnosticDetail>) -> GeminiLiveProtocolFailure {
        let stage = self.inner.state.lock().unwrap_or_else(|e| e.into_inner()).malformed_stage;
        malformed_at(stage, detail)
    }

    #[allow(dead_code)]
    fn malformed_with_stage(
        &self,
        stage: GeminiLiveMalformedStage,
        detail: Option<GeminiLiveProtocolDiagnosticDetail>,
    ) -> GeminiLiveProtocolFailure {
        malformed_at(stage, detail)
    }

    fn set_malformed_stage(&self, stage: GeminiLiveMalformedStage) {
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner()).malformed_stage = stage;
    }

    fn emit_buffered_or_direct(&self, events: Vec<GeminiLiveProtocolEvent>) {
        for event in events {
            (self.inner.on_event)(event);
        }
    }

    fn handle_server_message(&self, message: &Value) -> Result<(), GeminiLiveProtocolFailure> {
        self.set_malformed_stage(GeminiLiveMalformedStage::Message);
        if !is_object(message) {
            return Err(self.malformed(None));
        }
        let Some(object) = message.as_object() else { return Err(self.malformed(None)) };
        if object.is_empty() {
            self.admit_server_event()?;
            return Ok(());
        }
        if object.keys().any(|key| !SUPPORTED_SERVER_MESSAGE_KEYS.contains(&key.as_str())) {
            return Err(self.malformed(None));
        }
        let snapshot = {
            let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                state
                    .tool_calls
                    .iter()
                    .map(|(id, call)| (id.clone(), call.name.clone(), call.status))
                    .collect::<Vec<_>>(),
                state.resumption_handle.clone(),
                state.server_event_times.clone(),
                state.output_audio_times.clone(),
            )
        };
        {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.transaction = Some(Transaction::default());
            state.transaction_events = Some(Vec::new());
            state.transaction_effects = Some(Vec::new());
            state.transaction_meaningful_members = 0;
            state.transaction_decoded_bytes = 0;
            state.decoded_audio_bytes_this_event = 0;
        }
        let result = self.handle_server_message_inner(object);
        match result {
            Ok(()) => {
                let (events, effects) = {
                    let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    let events = state.transaction_events.take().unwrap_or_default();
                    let effects = state.transaction_effects.take().unwrap_or_default();
                    state.transaction = None;
                    (events, effects)
                };
                self.emit_buffered_or_direct(events);
                self.touch_provider_activity();
                for effect in effects {
                    effect();
                }
                Ok(())
            }
            Err(error) => {
                {
                    let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    state.tool_calls.clear();
                    for (id, name, status) in snapshot.0 {
                        state.tool_calls.insert(id, ToolCallEntry { name, status });
                    }
                    state.resumption_handle = snapshot.1;
                    state.server_event_times = snapshot.2;
                    state.output_audio_times = snapshot.3;
                    state.transaction = None;
                    state.transaction_events = None;
                    state.transaction_effects = None;
                    state.transaction_meaningful_members = 0;
                    state.transaction_decoded_bytes = 0;
                    state.decoded_audio_bytes_this_event = 0;
                }
                Err(error)
            }
        }
    }

    fn handle_server_message_inner(&self, object: &Object) -> Result<(), GeminiLiveProtocolFailure> {
        self.admit_server_event()?;
        if let Some(setup) = object.get("setupComplete") {
            self.set_malformed_stage(GeminiLiveMalformedStage::SetupComplete);
            if !is_object(setup) || !has_exact_keys(setup, &[], &["sessionId", "voiceConsentSignature"]) {
                return Err(self.malformed(None));
            }
            if !bounded_optional_string(setup.get("sessionId"), MAX_PROVIDER_IDENTIFIER_BYTES) {
                return Err(self.malformed(None));
            }
            if let Some(consent) = setup.get("voiceConsentSignature")
                && (!is_object(consent)
                    || !has_exact_keys(consent, &[], &["signature"])
                    || !bounded_optional_string(consent.get("signature"), MAX_IGNORED_METADATA_BYTES))
            {
                return Err(self.malformed(None));
            }
            let Some(bytes) = bounded_json_bytes(setup, MAX_IGNORED_METADATA_BYTES) else {
                return Err(self.malformed(None));
            };
            self.charge_decoded_bytes(bytes)?;
            self.mark_meaningful();
            self.emit(GeminiLiveProtocolEvent::Ready);
        }
        if let Some(content) = object.get("serverContent") {
            self.set_malformed_stage(GeminiLiveMalformedStage::ServerContentShape);
            self.handle_server_content(content)?;
        }
        if let Some(tool_call) = object.get("toolCall") {
            self.set_malformed_stage(GeminiLiveMalformedStage::ToolCall);
            self.handle_tool_calls(tool_call)?;
        }
        if let Some(cancellation) = object.get("toolCallCancellation") {
            self.set_malformed_stage(GeminiLiveMalformedStage::ToolCancellation);
            self.handle_tool_call_cancellation(cancellation)?;
        }
        if let Some(usage) = object.get("usageMetadata") {
            self.set_malformed_stage(GeminiLiveMalformedStage::Usage);
            self.handle_usage(usage)?;
        }
        if let Some(resumption) = object.get("sessionResumptionUpdate") {
            self.set_malformed_stage(GeminiLiveMalformedStage::Resumption);
            self.handle_resumption_update(resumption)?;
        }
        if let Some(go_away) = object.get("goAway") {
            self.set_malformed_stage(GeminiLiveMalformedStage::GoAway);
            self.handle_go_away(go_away)?;
        }
        for field in ["voiceActivity", "voiceActivityDetectionSignal"] {
            let Some(metadata) = object.get(field) else { continue };
            self.set_malformed_stage(GeminiLiveMalformedStage::VoiceActivity);
            if !is_object(metadata) {
                return Err(self.malformed(None));
            }
            if field == "voiceActivity" {
                if !has_exact_keys(metadata, &[], &["type", "voiceActivityType", "audioOffset"]) {
                    return Err(self.malformed(None));
                }
                for key in ["type", "voiceActivityType"] {
                    if let Some(value) = metadata.get(key)
                        && !(value.as_str().is_some_and(|text| VOICE_ACTIVITY_TYPES.contains(&text)))
                    {
                        return Err(self.malformed(None));
                    }
                }
                if !valid_duration(metadata.get("audioOffset")) {
                    return Err(self.malformed(None));
                }
            } else {
                if !has_exact_keys(metadata, &[], &["vadSignalType"]) {
                    return Err(self.malformed(None));
                }
                if let Some(value) = metadata.get("vadSignalType")
                    && !(value.as_str().is_some_and(|text| VAD_SIGNAL_TYPES.contains(&text)))
                {
                    return Err(self.malformed(None));
                }
            }
            let Some(bytes) = bounded_json_bytes(metadata, MAX_IGNORED_METADATA_BYTES) else {
                return Err(self.malformed(None));
            };
            self.charge_decoded_bytes(bytes)?;
            self.mark_meaningful();
        }
        let meaningful = self.inner.state.lock().unwrap_or_else(|e| e.into_inner()).transaction_meaningful_members;
        if meaningful == 0 {
            self.set_malformed_stage(GeminiLiveMalformedStage::MessageNoMeaningfulMembers);
            return Err(self.malformed(None));
        }
        Ok(())
    }

    fn admit_server_event(&self) -> Result<(), GeminiLiveProtocolFailure> {
        let now = self.inner.clock.now();
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.server_event_times.retain(|time| *time > now - 1_000);
        if state.server_event_times.len() >= MAX_SERVER_EVENTS_PER_SECOND {
            return Err(GeminiLiveProtocolFailure::new(GeminiLiveProtocolErrorCode::ProviderRateLimit));
        }
        state.server_event_times.push(now);
        Ok(())
    }

    fn charge_output_audio(&self, bytes: usize) -> Result<(), GeminiLiveProtocolFailure> {
        let now = self.inner.clock.now();
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.decoded_audio_bytes_this_event += bytes;
        if state.decoded_audio_bytes_this_event > MAX_OUTPUT_AUDIO_BYTES_PER_EVENT {
            return Err(GeminiLiveProtocolFailure::new(GeminiLiveProtocolErrorCode::ProviderRateLimit));
        }
        state.output_audio_times.retain(|(at, _)| *at > now - 1_000);
        let recent: usize = state.output_audio_times.iter().map(|(_, b)| *b).sum();
        if recent + bytes > MAX_OUTPUT_AUDIO_BYTES_PER_SECOND {
            return Err(GeminiLiveProtocolFailure::new(GeminiLiveProtocolErrorCode::ProviderRateLimit));
        }
        state.output_audio_times.push((now, bytes));
        Ok(())
    }

    fn charge_decoded_bytes(&self, bytes: usize) -> Result<(), GeminiLiveProtocolFailure> {
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.transaction_decoded_bytes += bytes;
        if state.transaction_decoded_bytes > MAX_DECODED_SERVER_EVENT_BYTES {
            return Err(GeminiLiveProtocolFailure::new(GeminiLiveProtocolErrorCode::ProviderRateLimit));
        }
        Ok(())
    }

    fn mark_meaningful(&self) {
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner()).transaction_meaningful_members += 1;
    }

    fn defer_effect(&self, effect: Box<dyn FnOnce() + Send>) {
        if let Some(effects) = self.inner.state.lock().unwrap_or_else(|e| e.into_inner()).transaction_effects.as_mut() {
            effects.push(effect);
        }
    }

    fn handle_server_content(&self, content: &Value) -> Result<(), GeminiLiveProtocolFailure> {
        if !is_object(content)
            || !has_exact_keys(
                content,
                &[],
                &keys(&[
                    "interrupted",
                    "modelTurn",
                    "interimInputTranscription",
                    "inputTranscription",
                    "outputTranscription",
                    "generationComplete",
                    "turnComplete",
                    "turnCompleteReason",
                    "waitingForInput",
                    "interactionStatus",
                    "groundingMetadata",
                    "urlContextMetadata",
                ]),
            )
        {
            return Err(self.malformed(None));
        }
        let Some(object) = content.as_object() else { return Err(self.malformed(None)) };
        if object.is_empty() {
            self.mark_meaningful();
            return Ok(());
        }
        self.set_malformed_stage(GeminiLiveMalformedStage::ServerContentMetadata);
        for field in ["groundingMetadata", "urlContextMetadata"] {
            if let Some(value) = object.get(field) {
                let Some(bytes) = bounded_json_bytes(value, MAX_IGNORED_METADATA_BYTES) else {
                    return Err(self.malformed(None));
                };
                self.charge_decoded_bytes(bytes)?;
                self.mark_meaningful();
            }
        }
        self.set_malformed_stage(GeminiLiveMalformedStage::ServerContentReason);
        if let Some(reason) = object.get("turnCompleteReason") {
            let valid = reason.as_str().is_some_and(|text| utf8_bytes(text) <= MAX_TURN_COMPLETE_REASON_BYTES);
            if !valid {
                return Err(self.malformed(None));
            }
            let bytes = reason.as_str().map(utf8_bytes).unwrap_or(0);
            self.charge_decoded_bytes(bytes)?;
            self.mark_meaningful();
        }
        self.set_malformed_stage(GeminiLiveMalformedStage::ServerContentInterrupted);
        if let Some(interrupted) = object.get("interrupted") {
            if !matches!(interrupted, Value::Bool(_)) {
                return Err(self.malformed(None));
            }
            self.mark_meaningful();
            if matches!(interrupted, Value::Bool(true)) {
                self.emit(GeminiLiveProtocolEvent::PlaybackFlush);
            }
        }
        if let Some(model_turn) = object.get("modelTurn") {
            self.set_malformed_stage(GeminiLiveMalformedStage::ServerContentModelTurn);
            if !is_object(model_turn) || !has_exact_keys(model_turn, &[], &keys(&["parts", "role"])) {
                return Err(self.malformed(None));
            }
            if let Some(role) = model_turn.get("role")
                && role.as_str() != Some("model")
            {
                return Err(self.malformed(None));
            }
            let Some(parts) = model_turn.get("parts").and_then(Value::as_array) else {
                return Err(self.malformed(None));
            };
            if parts.is_empty() || parts.len() > MAX_SERVER_PARTS {
                return Err(self.malformed(None));
            }
            self.mark_meaningful();
            for part in parts {
                self.handle_server_part(part)?;
            }
        }
        self.handle_caption("input", object.get("interimInputTranscription"), false)?;
        self.handle_caption("input", object.get("inputTranscription"), true)?;
        self.handle_caption("output", object.get("outputTranscription"), true)?;
        self.set_malformed_stage(GeminiLiveMalformedStage::ServerContentCompletionFlags);
        for field in ["generationComplete", "turnComplete", "waitingForInput"] {
            if let Some(flag) = object.get(field) {
                if !matches!(flag, Value::Bool(_)) {
                    return Err(self.malformed(None));
                }
                self.mark_meaningful();
            }
        }
        self.set_malformed_stage(GeminiLiveMalformedStage::ServerContentInteractionStatus);
        if let Some(status) = object.get("interactionStatus") {
            let turn_complete = object.get("turnComplete");
            let valid = matches!(turn_complete, Some(Value::Bool(true)))
                && status.as_str().is_some_and(|text| INTERACTION_STATUSES.contains(&text));
            if !valid {
                let detail = interaction_status_diagnostic(turn_complete, Some(status));
                return Err(self.malformed(Some(detail)));
            }
        }
        if matches!(object.get("generationComplete"), Some(Value::Bool(true))) {
            self.emit(GeminiLiveProtocolEvent::Turn("generation_complete"));
        }
        if matches!(object.get("turnComplete"), Some(Value::Bool(true))) {
            self.emit(GeminiLiveProtocolEvent::Turn("turn_complete"));
        }
        if matches!(object.get("waitingForInput"), Some(Value::Bool(true))) {
            self.emit(GeminiLiveProtocolEvent::Turn("waiting"));
        }
        Ok(())
    }

    fn handle_server_part(&self, part: &Value) -> Result<(), GeminiLiveProtocolFailure> {
        self.set_malformed_stage(GeminiLiveMalformedStage::ServerPart);
        if !is_object(part)
            || !has_exact_keys(
                part,
                &[],
                &keys(&[
                    "audioTranscription",
                    "inlineData",
                    "mediaResolution",
                    "partMetadata",
                    "text",
                    "thought",
                    "thoughtSignature",
                ]),
            )
        {
            return Err(self.malformed(None));
        }
        let has_text = part.get("text").is_some();
        let has_inline = part.get("inlineData").is_some();
        if has_text == has_inline {
            return Err(self.malformed(None));
        }
        if let Some(thought) = part.get("thought")
            && !matches!(thought, Value::Bool(_))
        {
            return Err(self.malformed(None));
        }
        if let Some(signature) = part.get("thoughtSignature") {
            let valid = signature
                .as_str()
                .is_some_and(|text| !text.is_empty() && utf8_bytes(text) <= MAX_IGNORED_METADATA_BYTES);
            if !valid {
                return Err(self.malformed(None));
            }
            let bytes = signature.as_str().map(utf8_bytes).unwrap_or(0);
            self.charge_decoded_bytes(bytes)?;
        }
        for field in ["audioTranscription", "mediaResolution", "partMetadata"] {
            if let Some(value) = part.get(field) {
                let Some(bytes) = bounded_json_bytes(value, MAX_IGNORED_METADATA_BYTES) else {
                    return Err(self.malformed(None));
                };
                self.charge_decoded_bytes(bytes)?;
            }
        }
        if has_text {
            let Some(Value::String(text)) = part.get("text") else {
                return Err(self.malformed(None));
            };
            let signature_non_empty =
                part.get("thoughtSignature").and_then(Value::as_str).is_some_and(|s| !s.is_empty());
            if (text.as_str().is_empty() && !signature_non_empty) || utf8_bytes(text.as_str()) > MAX_TEXT_BYTES {
                return Err(self.malformed(None));
            }
            self.charge_decoded_bytes(utf8_bytes(text.as_str()))?;
            if matches!(part.get("thought"), Some(Value::Bool(true))) || text.as_str().is_empty() {
                return Ok(());
            }
            self.emit(GeminiLiveProtocolEvent::ModelText(text.as_str().to_owned()));
            return Ok(());
        }
        let Some(inline) = part.get("inlineData") else { return Err(self.malformed(None)) };
        if !is_object(inline) || !has_exact_keys(inline, &[], &keys(&["data", "displayName", "mimeType"])) {
            return Err(self.malformed(None));
        }
        if !bounded_optional_string(inline.get("displayName"), MAX_PROVIDER_IDENTIFIER_BYTES) {
            return Err(self.malformed(None));
        }
        if let Some(display_name) = inline.get("displayName").and_then(Value::as_str) {
            self.charge_decoded_bytes(utf8_bytes(display_name))?;
        }
        if inline.get("mimeType").and_then(Value::as_str) != Some("audio/pcm;rate=24000") {
            return Err(self.malformed(None));
        }
        let Some(pcm) = decode_base64(inline.get("data"), MAX_OUTPUT_AUDIO_BYTES_PER_PART) else {
            return Err(self.malformed(None));
        };
        if !pcm.len().is_multiple_of(GEMINI_LIVE_PCM_BYTES_PER_SAMPLE) {
            return Err(self.malformed(None));
        }
        self.charge_decoded_bytes(pcm.len())?;
        if matches!(part.get("thought"), Some(Value::Bool(true))) {
            return Ok(());
        }
        self.charge_output_audio(pcm.len())?;
        for chunk in pcm.chunks(GEMINI_LIVE_MAX_RENDERER_AUDIO_CHUNK_BYTES) {
            self.emit(GeminiLiveProtocolEvent::Audio {
                pcm: chunk.to_vec(),
                sample_rate: GEMINI_LIVE_OUTPUT_SAMPLE_RATE,
            });
        }
        Ok(())
    }

    fn handle_caption(
        &self,
        direction: &'static str,
        value: Option<&Value>,
        default_final: bool,
    ) -> Result<(), GeminiLiveProtocolFailure> {
        let Some(value) = value else { return Ok(()) };
        self.set_malformed_stage(GeminiLiveMalformedStage::Transcription);
        if !is_object(value)
            || !has_exact_keys(
                value,
                &[],
                &keys(&["text", "finished", "languageCode", "speakerLabel", "startOffset", "endOffset", "words"]),
            )
        {
            return Err(self.malformed(None));
        }
        if let Some(text) = value.get("text")
            && !text.as_str().is_some_and(|text| utf8_bytes(text) <= MAX_TEXT_BYTES)
        {
            return Err(self.malformed(None));
        }
        if let Some(finished) = value.get("finished")
            && !matches!(finished, Value::Bool(_))
        {
            return Err(self.malformed(None));
        }
        for field in ["languageCode", "speakerLabel"] {
            if let Some(entry) = value.get(field) {
                let valid = entry.as_str().is_some_and(|text| utf8_bytes(text) <= MAX_PROVIDER_IDENTIFIER_BYTES);
                if !valid {
                    return Err(self.malformed(None));
                }
                self.charge_decoded_bytes(utf8_bytes(entry.as_str().unwrap_or("")))?;
            }
        }
        for field in ["startOffset", "endOffset"] {
            if !valid_duration(value.get(field)) {
                return Err(self.malformed(None));
            }
            if let Some(text) = value.get(field).and_then(Value::as_str) {
                self.charge_decoded_bytes(utf8_bytes(text))?;
            }
        }
        if let Some(words) = value.get("words") {
            let Some(words_array) = words.as_array() else {
                return Err(self.malformed(None));
            };
            if words_array.len() > MAX_TRANSCRIPTION_WORDS {
                return Err(self.malformed(None));
            }
            for word in words_array {
                if !is_object(word)
                    || !has_exact_keys(word, &[], &keys(&["word", "startOffset", "endOffset"]))
                    || !bounded_optional_string(word.get("word"), MAX_PROVIDER_IDENTIFIER_BYTES)
                    || !valid_duration(word.get("startOffset"))
                    || !valid_duration(word.get("endOffset"))
                {
                    return Err(self.malformed(None));
                }
            }
            let Some(bytes) = bounded_json_bytes(words, MAX_IGNORED_METADATA_BYTES) else {
                return Err(self.malformed(None));
            };
            self.charge_decoded_bytes(bytes)?;
        }
        let text = value.get("text").and_then(Value::as_str).unwrap_or("");
        self.mark_meaningful();
        self.charge_decoded_bytes(utf8_bytes(text))?;
        if !text.is_empty() {
            let finished = matches!(value.get("finished"), Some(Value::Bool(true)));
            let r#final = match value.get("finished") {
                Some(Value::Bool(flag)) => *flag,
                _ => default_final,
            };
            self.emit(GeminiLiveProtocolEvent::Caption {
                direction,
                r#final,
                text: text.to_owned(),
                finished: finished.then_some(true),
            });
        }
        Ok(())
    }

    fn handle_tool_calls(&self, value: &Value) -> Result<(), GeminiLiveProtocolFailure> {
        if !is_object(value) || !has_exact_keys(value, &[], &keys(&["functionCalls"])) {
            return Err(self.malformed(None));
        }
        let Some(calls) = value.get("functionCalls").and_then(Value::as_array) else {
            return Err(self.malformed(None));
        };
        if calls.is_empty() || calls.len() > MAX_TOOL_CALLS_PER_EVENT {
            return Err(self.malformed(None));
        }
        self.mark_meaningful();
        for call in calls {
            if !is_object(call)
                || !has_exact_keys(call, &["id", "name", "args"], &[])
                || !valid_tool_identity(call.get("id"), call.get("name"))
                || !call.get("args").is_some_and(is_object)
            {
                return Err(self.malformed(None));
            }
            let Some(safe_args) = clone_json_record(call.get("args").unwrap_or(&Value::Null), MAX_TOOL_ARGUMENT_BYTES)
            else {
                return Err(self.malformed(None));
            };
            let id = call.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
            let name = call.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
            let args_string = aiden_json::to_string(&safe_args);
            self.charge_decoded_bytes(utf8_bytes(&id) + utf8_bytes(&name) + utf8_bytes(&args_string))?;
            // `malformed` takes the state lock, so the ledger check ends before it is called.
            let same_name = {
                let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                let known = state.tool_calls.get(&id).map(|existing| existing.name == name);
                if known.is_none() {
                    if state.tool_calls.len() >= GEMINI_LIVE_MAX_SESSION_TOOL_CALL_IDS {
                        return Err(GeminiLiveProtocolFailure::new(GeminiLiveProtocolErrorCode::ProviderRateLimit));
                    }
                    state
                        .tool_calls
                        .insert(id.clone(), ToolCallEntry { name: name.clone(), status: ToolCallStatus::Issued });
                }
                known
            };
            match same_name {
                Some(true) => continue,
                Some(false) => return Err(self.malformed(None)),
                None => {}
            }
            self.emit(GeminiLiveProtocolEvent::FunctionCall { id, name, args: safe_args });
        }
        Ok(())
    }

    fn handle_tool_call_cancellation(&self, value: &Value) -> Result<(), GeminiLiveProtocolFailure> {
        if !is_object(value) || !has_exact_keys(value, &[], &keys(&["ids"])) {
            return Err(self.malformed(None));
        }
        let Some(ids) = value.get("ids").and_then(Value::as_array) else {
            return Err(self.malformed(None));
        };
        if ids.is_empty() || ids.len() > MAX_TOOL_CALLS_PER_EVENT {
            return Err(self.malformed(None));
        }
        self.mark_meaningful();
        for id in ids {
            let Some(id) = id.as_str() else { return Err(self.malformed(None)) };
            if !valid_tool_call_id(id) {
                return Err(self.malformed(None));
            }
            self.charge_decoded_bytes(utf8_bytes(id))?;
            let previous = {
                let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                state.tool_calls.get_mut(id).map(|call| {
                    let previous = call.status;
                    if previous == ToolCallStatus::Issued {
                        call.status = ToolCallStatus::Cancelled;
                    }
                    previous
                })
            };
            match previous {
                None => return Err(self.malformed(None)),
                Some(ToolCallStatus::Issued) => {}
                Some(_) => continue,
            }
            self.emit(GeminiLiveProtocolEvent::FunctionCancel { id: id.to_owned() });
        }
        Ok(())
    }

    fn handle_usage(&self, value: &Value) -> Result<(), GeminiLiveProtocolFailure> {
        if !is_object(value)
            || !has_exact_keys(
                value,
                &[],
                &keys(&[
                    "promptTokenCount",
                    "responseTokenCount",
                    "totalTokenCount",
                    "responseTokensDetails",
                    "cacheTokensDetails",
                    "cachedContentTokenCount",
                    "promptTokensDetails",
                    "thoughtsTokenCount",
                    "toolUsePromptTokenCount",
                    "toolUsePromptTokensDetails",
                    "trafficType",
                    "serviceTier",
                ]),
            )
            || value.as_object().is_none_or(|object| object.is_empty())
        {
            return Err(self.malformed(None));
        }
        let Some(metadata_bytes) = bounded_json_bytes(value, MAX_IGNORED_METADATA_BYTES) else {
            return Err(self.malformed(None));
        };
        self.mark_meaningful();
        self.charge_decoded_bytes(metadata_bytes)?;
        let (Some(prompt), Some(response), Some(total)) = (
            finite_count(value.get("promptTokenCount")),
            finite_count(value.get("responseTokenCount")),
            finite_count(value.get("totalTokenCount")),
        ) else {
            return Err(self.malformed(None));
        };
        self.emit(GeminiLiveProtocolEvent::Usage {
            prompt_tokens: prompt,
            response_tokens: response,
            total_tokens: total,
        });
        Ok(())
    }

    fn handle_resumption_update(&self, value: &Value) -> Result<(), GeminiLiveProtocolFailure> {
        if !is_object(value)
            || !has_exact_keys(value, &[], &keys(&["resumable", "newHandle", "lastConsumedClientMessageIndex"]))
        {
            return Err(self.malformed(None));
        }
        let Some(resumable) = value.get("resumable").and_then(Value::as_bool) else {
            return Err(self.malformed(None));
        };
        if !resumable && value.get("newHandle").is_some_and(|handle| handle.as_str() != Some("")) {
            return Err(self.malformed(None));
        }
        if let Some(index) = value.get("lastConsumedClientMessageIndex") {
            let valid = index.as_str().is_some_and(|text| utf8_bytes(text) <= MAX_PROVIDER_IDENTIFIER_BYTES);
            if !valid {
                return Err(self.malformed(None));
            }
            self.charge_decoded_bytes(utf8_bytes(index.as_str().unwrap_or("")))?;
        }
        if resumable {
            let valid = value
                .get("newHandle")
                .and_then(Value::as_str)
                .is_some_and(|handle| !handle.is_empty() && utf8_bytes(handle) <= MAX_RESUMPTION_HANDLE_BYTES);
            if !valid {
                return Err(self.malformed(None));
            }
            let handle = value.get("newHandle").and_then(Value::as_str).unwrap_or("").to_owned();
            self.charge_decoded_bytes(utf8_bytes(&handle))?;
            self.inner.state.lock().unwrap_or_else(|e| e.into_inner()).resumption_handle = Some(handle);
        } else {
            self.inner.state.lock().unwrap_or_else(|e| e.into_inner()).resumption_handle = None;
        }
        self.mark_meaningful();
        self.emit(GeminiLiveProtocolEvent::Resumption { resumable });
        Ok(())
    }

    fn handle_go_away(&self, value: &Value) -> Result<(), GeminiLiveProtocolFailure> {
        if !is_object(value) || !has_exact_keys(value, &[], &keys(&["timeLeft"])) {
            return Err(self.malformed(None));
        }
        let time_left = value.get("timeLeft");
        if let Some(time_left) = time_left {
            if !time_left.as_str().is_some_and(|_| valid_duration(Some(time_left))) {
                return Err(self.malformed(None));
            }
            self.charge_decoded_bytes(utf8_bytes(time_left.as_str().unwrap_or("")))?;
        }
        self.mark_meaningful();
        self.emit(GeminiLiveProtocolEvent::GoAway { time_left: time_left.and_then(Value::as_str).map(str::to_owned) });
        let handle = self.inner.state.lock().unwrap_or_else(|e| e.into_inner()).resumption_handle.clone();
        let inner = Arc::clone(&self.inner);
        self.defer_effect(Box::new(move || {
            let protocol = GeminiLiveProtocol { inner };
            {
                let mut state = protocol.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                if state.resumption_in_flight {
                    return;
                }
                let Some(handle) = handle else {
                    drop(state);
                    protocol.emit_error(GeminiLiveProtocolErrorCode::ResumptionUnavailable, None, None);
                    protocol.emit(GeminiLiveProtocolEvent::ReconnectRequired { reason: "resumption_unavailable" });
                    protocol.stop_for_disconnect("failed");
                    return;
                };
                state.resumption_in_flight = true;
                drop(state);
                let protocol = protocol.clone();
                tokio::spawn(async move {
                    protocol.resume_after_go_away(handle).await;
                });
            }
        }));
        Ok(())
    }
}

/// Real monotonic clock using aiden-core's clock.
pub struct RealClock {
    clock: aiden_core::SystemClock,
    origin_ms: i64,
    next: AtomicU64,
    timers: Mutex<HashMap<u64, tokio::task::AbortHandle>>,
}

impl Default for RealClock {
    fn default() -> Self {
        Self::new()
    }
}

impl RealClock {
    /// Creates a clock.
    pub fn new() -> Self {
        let clock = aiden_core::SystemClock::new();
        let origin_ms = clock.now_ms();
        Self { clock, origin_ms, next: AtomicU64::new(0), timers: Mutex::new(HashMap::new()) }
    }
}

impl GeminiLiveClock for RealClock {
    fn now(&self) -> i64 {
        self.clock.now_ms() - self.origin_ms
    }

    fn set_timeout(&self, callback: Box<dyn FnOnce() + Send>, delay_ms: i64) -> u64 {
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        let handle = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(delay_ms.max(0) as u64)).await;
            callback();
        });
        self.timers.lock().unwrap_or_else(|e| e.into_inner()).insert(id, handle.abort_handle());
        id
    }

    fn clear_timeout(&self, timer: u64) {
        if let Some(handle) = self.timers.lock().unwrap_or_else(|e| e.into_inner()).remove(&timer) {
            handle.abort();
        }
    }
}
