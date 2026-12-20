//! Cloud transcription of recorded dictation audio (`main/services/transcription-core.ts` and the
//! OpenAI / Gemini request halves of `main/services/transcription.ts`).
//!
//! The request builders and response parsers are pure; [`transcribe_openai`] and
//! [`transcribe_gemini`] run one blocking request on the caller's (worker) thread, bounded by
//! [`transcription_timeout_ms`]. Callers pass the endpoint so tests (and the desktop's
//! provider `baseUrl`) decide where the audio goes; nothing here picks a host on its own.

use aiden_json::{Value, json};
use base64::Engine as _;
use std::time::Duration;

use crate::budget::VoiceProviderResolution;

/// `GEMINI_TRANSCRIPTION_MODEL` (`renderer/shared/voice-models.ts`).
pub const GEMINI_TRANSCRIPTION_MODEL: &str = "gemini-3.5-transcribe";
/// `GEMINI_LIVE_TRANSCRIPTION_MODEL`.
pub const GEMINI_LIVE_TRANSCRIPTION_MODEL: &str = "gemini-3.5-transcribe-live";
/// `GEMINI_INTERACTIONS_ENDPOINT`.
pub const GEMINI_INTERACTIONS_ENDPOINT: &str = "https://generativelanguage.googleapis.com/v1beta/interactions";
/// OpenAI's default API origin when neither the credential nor the provider names one.
pub const OPENAI_DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";
/// `CLOUD_VOICE_MODELS.openai`.
pub const OPENAI_VOICE_MODELS: [&str; 3] = ["whisper-1", "gpt-4o-transcribe", "gpt-4o-mini-transcribe"];
/// `CLOUD_VOICE_MODELS.gemini`.
pub const GEMINI_VOICE_MODELS: [&str; 2] = [GEMINI_LIVE_TRANSCRIPTION_MODEL, GEMINI_TRANSCRIPTION_MODEL];

const TRANSCRIPTION_BASE_TIMEOUT_MS: u64 = 120_000;
const TRANSCRIPTION_MAX_TIMEOUT_MS: u64 = 5 * 60_000;
const TRANSCRIPTION_BYTES_PER_SECOND: f64 = 128.0 * 1024.0;

/// `resolveCloudVoiceModel`: keep a persisted selection inside the provider's catalog.
#[must_use]
pub fn resolve_cloud_voice_model(provider: &str, selected: Option<&str>) -> String {
    let models: &[&str] = if provider == "gemini" { &GEMINI_VOICE_MODELS } else { &OPENAI_VOICE_MODELS };
    match selected {
        Some(model) if models.contains(&model) => model.to_owned(),
        _ => models[0].to_owned(),
    }
}

/// `cloudLanguageHint`: the base language code, or `None` to let the provider detect.
#[must_use]
pub fn cloud_language_hint(intent: Option<&str>) -> Option<String> {
    let lower = intent?.trim().to_lowercase();
    if lower == "auto" {
        return None;
    }
    let (base, region) = match lower.split_once('-') {
        Some((base, region)) => (base, Some(region)),
        None => (lower.as_str(), None),
    };
    let base_ok = (2..=3).contains(&base.len()) && base.bytes().all(|b| b.is_ascii_lowercase());
    let region_ok = region
        .is_none_or(|r| (2..=8).contains(&r.len()) && r.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()));
    (base_ok && region_ok).then(|| base.to_owned())
}

/// `buildGeminiTranscriptionRequest`.
#[must_use]
pub fn build_gemini_transcription_request(
    audio_base64: &str,
    mime_type: &str,
    model: Option<&str>,
    language: Option<&str>,
    vocabulary: &[String],
) -> Value {
    let mut config = json!({ "mode": { "type": "verbatim" } });
    if let (Some(language), Some(obj)) = (language, config.as_object_mut()) {
        obj.insert("language_codes", json!([language]));
    }
    if !vocabulary.is_empty()
        && let Some(obj) = config.as_object_mut()
    {
        obj.insert("custom_vocabulary", Value::Array(vocabulary.iter().map(|v| Value::from(v.as_str())).collect()));
    }
    json!({
        "model": model.unwrap_or(GEMINI_TRANSCRIPTION_MODEL),
        "input": [{
            "type": "audio",
            "data": audio_base64,
            "mime_type": if mime_type.is_empty() { "audio/wav" } else { mime_type },
        }],
        "generation_config": { "transcription_config": config },
        "store": false,
    })
}

/// `openAIAudioExtension`: OpenAI infers the format from the upload's file name.
#[must_use]
pub fn openai_audio_extension(mime_type: &str) -> &'static str {
    let ty = mime_type.to_lowercase();
    let starts = |prefixes: &[&str]| {
        prefixes.iter().any(|p| {
            ty.strip_prefix(p).is_some_and(|rest| rest.is_empty() || !rest.starts_with(|c: char| c.is_alphanumeric()))
        })
    };
    if starts(&["audio/wav", "audio/x-wav", "audio/wave"]) {
        "wav"
    } else if starts(&["audio/ogg", "audio/opus"]) {
        "ogg"
    } else if starts(&["audio/mp4", "audio/m4a", "audio/x-m4a", "audio/aac"]) {
        "m4a"
    } else if starts(&["audio/mpeg", "audio/mp3"]) {
        "mp3"
    } else {
        "webm"
    }
}

/// One multipart body for OpenAI `/audio/transcriptions` (`buildOpenAITranscriptionForm`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultipartBody {
    /// `multipart/form-data; boundary=…`.
    pub content_type: String,
    /// The encoded body.
    pub bytes: Vec<u8>,
}

/// `buildOpenAITranscriptionForm`: `file`, `model`, then `language` and `prompt` when present.
#[must_use]
pub fn build_openai_transcription_form(
    bytes: &[u8],
    mime_type: &str,
    model: &str,
    language: Option<&str>,
    prompt: Option<&str>,
) -> MultipartBody {
    let boundary = format!("----aiden-voice-{}", uuid::Uuid::new_v4().simple());
    let mime = if mime_type.is_empty() { "audio/webm" } else { mime_type };
    let mut out = Vec::with_capacity(bytes.len() + 512);
    let field = |out: &mut Vec<u8>, name: &str, value: &str| {
        out.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes(),
        );
    };
    out.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.{}\"\r\nContent-Type: {mime}\r\n\r\n",
            openai_audio_extension(mime_type)
        )
        .as_bytes(),
    );
    out.extend_from_slice(bytes);
    out.extend_from_slice(b"\r\n");
    field(&mut out, "model", model);
    if let Some(language) = language.filter(|l| !l.is_empty()) {
        field(&mut out, "language", language);
    }
    if let Some(prompt) = prompt.filter(|p| !p.is_empty()) {
        field(&mut out, "prompt", prompt);
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    MultipartBody { content_type: format!("multipart/form-data; boundary={boundary}"), bytes: out }
}

/// What [`parse_gemini_transcription`] reads of a response.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GeminiTranscription {
    /// The transcript.
    pub text: String,
    /// Token counts as the provider reports them.
    pub usage: Option<Value>,
}

/// `parseGeminiTranscriptionResponse`: the `model_output` text steps joined by spaces, and usage.
#[must_use]
pub fn parse_gemini_transcription(value: &Value) -> GeminiTranscription {
    GeminiTranscription { text: parse_gemini_transcription_response(value), usage: value.get("usage").cloned() }
}

/// The text half of [`parse_gemini_transcription`].
#[must_use]
pub fn parse_gemini_transcription_response(value: &Value) -> String {
    let Some(steps) = value.get("steps").and_then(Value::as_array) else { return String::new() };
    steps
        .iter()
        .filter(|step| step.get("type").and_then(Value::as_str) == Some("model_output"))
        .filter_map(|step| step.get("content").and_then(Value::as_array))
        .flatten()
        .filter(|c| c.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|c| c.get("text").and_then(Value::as_str))
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_owned()
}

/// `transcriptionTimeoutMs`: two minutes plus a second per 128 KiB, capped at five minutes.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
pub fn transcription_timeout_ms(audio_bytes: usize) -> u64 {
    let extra = ((audio_bytes as f64 / TRANSCRIPTION_BYTES_PER_SECOND) * 1000.0).ceil() as u64;
    (TRANSCRIPTION_BASE_TIMEOUT_MS + extra).min(TRANSCRIPTION_MAX_TIMEOUT_MS)
}

/// Why a [`TranscriptionDeadline`] ended its request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TranscriptionEnd {
    /// The caller cancelled.
    Cancelled,
    /// The time ran out.
    TimedOut,
}

/// `startTranscriptionDeadline`: bounds one cloud request, upload to body read, even when the
/// caller never cancels. Times are milliseconds since the request started.
#[derive(Clone, Debug)]
pub struct TranscriptionDeadline {
    timeout_ms: u64,
    ended: Option<TranscriptionEnd>,
    disposed: bool,
}

impl TranscriptionDeadline {
    /// A deadline for `audio_bytes` of audio, no longer than the caller's own `budget_ms`.
    #[must_use]
    pub fn start(audio_bytes: usize, budget_ms: Option<u64>) -> Self {
        let own = transcription_timeout_ms(audio_bytes);
        let timeout_ms = budget_ms.map_or(own, |budget| own.min(budget.max(1)));
        Self { timeout_ms, ended: None, disposed: false }
    }

    /// How long the request may take.
    #[must_use]
    pub fn timeout_ms(&self) -> u64 {
        self.timeout_ms
    }

    /// Why the request must stop now, if it must. The first reason stays.
    pub fn check(&mut self, elapsed_ms: u64, caller_cancelled: bool) -> Option<TranscriptionEnd> {
        if self.ended.is_none() && !self.disposed {
            self.ended = if caller_cancelled {
                Some(TranscriptionEnd::Cancelled)
            } else {
                (elapsed_ms >= self.timeout_ms).then_some(TranscriptionEnd::TimedOut)
            };
        }
        self.ended
    }

    /// `failure`: a request the deadline ended reads as a timeout; any other error passes through.
    #[must_use]
    pub fn failure(&self, error: String) -> String {
        match self.ended {
            Some(TranscriptionEnd::TimedOut) => {
                format!("Voice transcription timed out after {} s.", (self.timeout_ms + 500) / 1000)
            }
            _ => error,
        }
    }

    /// `dispose`: the request finished; the deadline no longer fires.
    pub fn dispose(&mut self) {
        self.disposed = true;
    }
}

/// What a recording says when its provider is no longer the one set up for voice.
pub const VOICE_SETTINGS_CHANGED: &str = "Voice settings changed. Try again.";

/// `createCloudTranscriber`: a recording names the cloud provider resolved at mic press. It is
/// resolved again here, and `upload` runs only when that is still the provider, so a stale request
/// never sends audio to one the person has not set up for voice.
///
/// # Errors
/// [`VOICE_SETTINGS_CHANGED`] before any upload, or the upload's own error.
pub fn with_resolved_cloud_provider<T>(
    requested: &str,
    resolve: impl FnOnce() -> VoiceProviderResolution,
    upload: impl FnOnce(&'static str) -> Result<T, String>,
) -> Result<T, String> {
    match resolve() {
        VoiceProviderResolution::ReadyCloud { provider, .. } if provider == requested => upload(provider),
        _ => Err(VOICE_SETTINGS_CHANGED.to_owned()),
    }
}

/// The request the cloud lane sends.
#[derive(Clone, Debug)]
pub struct CloudTranscriptionInput<'a> {
    /// Encoded audio bytes.
    pub bytes: &'a [u8],
    /// Their MIME type (`audio/wav` for the desktop recorder).
    pub mime_type: &'a str,
    /// The saved `voiceModel` (resolved into the provider's catalog).
    pub model: Option<&'a str>,
    /// The saved `voiceLanguage` intent.
    pub language: Option<&'a str>,
    /// The dictation vocabulary.
    pub vocabulary: &'a [String],
    /// The caller's outer budget for this attempt (`transcriptionBudgetMs`); the request
    /// timeout is the smaller of it and [`transcription_timeout_ms`].
    pub budget_ms: Option<u64>,
}

impl CloudTranscriptionInput<'_> {
    fn deadline(&self) -> TranscriptionDeadline {
        TranscriptionDeadline::start(self.bytes.len(), self.budget_ms)
    }
}

fn agent(timeout_ms: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_millis(timeout_ms)))
        .http_status_as_error(false)
        .build()
        .into()
}

fn failure(status: u16, reason: &str, body: &str) -> String {
    let preview: String = body.chars().take(200).collect();
    if preview.is_empty() {
        format!("Transcription failed: {status} {reason}")
    } else {
        format!("Transcription failed: {status} {reason} — {preview}")
    }
}

fn request_failure(err: &ureq::Error, deadline: &mut TranscriptionDeadline) -> String {
    if matches!(err, ureq::Error::Timeout(_)) {
        deadline.check(deadline.timeout_ms(), false);
    }
    // The request never got an answer: `fetch`'s own words, which `is_retryable_cloud_failure` knows.
    deadline.failure(format!("fetch failed: {err}"))
}

/// The answer's status and body, both within the deadline.
fn read_answer(
    response: ureq::http::Response<ureq::Body>,
    deadline: &mut TranscriptionDeadline,
) -> Result<Value, String> {
    let status = response.status();
    let body = response.into_body().read_to_string();
    if !status.is_success() {
        return Err(failure(status.as_u16(), status.canonical_reason().unwrap_or(""), &body.unwrap_or_default()));
    }
    let text = body.map_err(|e| request_failure(&e, deadline))?;
    aiden_json::parse(&text).map_err(|e| e.to_string())
}

/// A finished cloud transcription: the text, and what usage accounting needs to know about it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CloudTranscription {
    /// The trimmed transcript.
    pub text: String,
    /// The model the request was sent to.
    pub model: String,
    /// Token counts as the provider reports them.
    pub usage: Option<Value>,
}

/// `transcribeOpenAI`'s request: `POST {base_url}/audio/transcriptions`. Returns the trimmed text.
///
/// # Errors
/// As [`transcribe_openai_with_usage`].
pub fn transcribe_openai(base_url: &str, api_key: &str, input: &CloudTranscriptionInput<'_>) -> Result<String, String> {
    transcribe_openai_with_usage(base_url, api_key, input).map(|done| done.text)
}

/// [`transcribe_openai`], with the usage the answer reported. The request always goes out, so
/// each result is one provider request, sent with
/// [`resolve_cloud_voice_model`]`("openai", input.model)`.
///
/// # Errors
/// The transport error, the TS `Transcription failed: …` message for a non-2xx answer, or an
/// unreadable body.
pub fn transcribe_openai_with_usage(
    base_url: &str,
    api_key: &str,
    input: &CloudTranscriptionInput<'_>,
) -> Result<CloudTranscription, String> {
    let model = resolve_cloud_voice_model("openai", input.model);
    let language = cloud_language_hint(input.language);
    let prompt = crate::vocabulary::dictation_vocabulary_prompt(input.vocabulary);
    let form =
        build_openai_transcription_form(input.bytes, input.mime_type, &model, language.as_deref(), prompt.as_deref());
    let mut deadline = input.deadline();
    let url = format!("{}/audio/transcriptions", base_url.trim_end_matches('/'));
    let response = agent(deadline.timeout_ms())
        .post(&url)
        .header("Authorization", &format!("Bearer {api_key}"))
        .header("Content-Type", &form.content_type)
        .send(&form.bytes[..])
        .map_err(|e| request_failure(&e, &mut deadline))?;
    let decoded = read_answer(response, &mut deadline)?;
    Ok(CloudTranscription {
        text: decoded.get("text").and_then(Value::as_str).map(str::trim).unwrap_or_default().to_owned(),
        usage: decoded.get("usage").cloned(),
        model,
    })
}

/// `transcribeGemini`'s request: `POST {endpoint}` with `x-goog-api-key`.
///
/// # Errors
/// As [`transcribe_openai_with_usage`].
pub fn transcribe_gemini(endpoint: &str, api_key: &str, input: &CloudTranscriptionInput<'_>) -> Result<String, String> {
    transcribe_gemini_with_usage(endpoint, api_key, input).map(|done| done.text)
}

/// [`transcribe_gemini`], with the usage the answer reported. Each result is one provider request
/// for [`GEMINI_TRANSCRIPTION_MODEL`].
///
/// # Errors
/// As [`transcribe_openai_with_usage`].
pub fn transcribe_gemini_with_usage(
    endpoint: &str,
    api_key: &str,
    input: &CloudTranscriptionInput<'_>,
) -> Result<CloudTranscription, String> {
    let audio = base64::engine::general_purpose::STANDARD.encode(input.bytes);
    let language = cloud_language_hint(input.language);
    let request = build_gemini_transcription_request(
        &audio,
        input.mime_type,
        Some(GEMINI_TRANSCRIPTION_MODEL),
        language.as_deref(),
        input.vocabulary,
    );
    let mut deadline = input.deadline();
    let response = agent(deadline.timeout_ms())
        .post(endpoint)
        .header("content-type", "application/json")
        .header("x-goog-api-key", api_key)
        .send(aiden_json::to_string(&request).as_bytes())
        .map_err(|e| request_failure(&e, &mut deadline))?;
    let decoded = read_answer(response, &mut deadline)?;
    let GeminiTranscription { text, usage } = parse_gemini_transcription(&decoded);
    Ok(CloudTranscription { text, model: GEMINI_TRANSCRIPTION_MODEL.to_owned(), usage })
}
