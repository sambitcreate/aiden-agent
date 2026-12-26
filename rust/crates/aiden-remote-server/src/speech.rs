//! Remote `/speech*` routes and core service (`main/services/aiden-remote-speech-{codec,lane,transcription,core}.ts`).

use aiden_limits::usage_store::{UsageCostStatus, UsageRequestRecord, UsageRequestStatus};
use aiden_remote_host::error::{HostError, HostResult, ServiceError};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::ErrorCode;
use aiden_tts::effective_local_model_id;
use aiden_voice::local_speech::catalog::{languages_label, speech_model};
use aiden_voice::local_speech::downloads::{DownloadModelSpec, ListedSpeechModel};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::Poll;
use tokio::sync::Mutex;

pub const AIDEN_REMOTE_MAX_SPEECH_SECONDS: usize = 60;
pub const AIDEN_REMOTE_SPEECH_SAMPLE_RATE: u32 = 16_000;
pub const AIDEN_REMOTE_MAX_PCM16_BYTES: usize =
    AIDEN_REMOTE_MAX_SPEECH_SECONDS * AIDEN_REMOTE_SPEECH_SAMPLE_RATE as usize * 2;
pub const AIDEN_REMOTE_MAX_PCM16_BASE64_LENGTH: usize = AIDEN_REMOTE_MAX_PCM16_BYTES.div_ceil(3) * 4;
const AIDEN_REMOTE_SPEECH_JSON_ENVELOPE_ALLOWANCE: usize = 1_024;
pub const AIDEN_REMOTE_MAX_SPEECH_REQUEST_BYTES: usize =
    AIDEN_REMOTE_MAX_PCM16_BASE64_LENGTH + AIDEN_REMOTE_SPEECH_JSON_ENVELOPE_ALLOWANCE;

/// `PATCH /speech` body bound (`readJsonBody(request, 1_024)`).
pub const AIDEN_REMOTE_SPEECH_SELECT_MAX_BYTES: usize = 1_024;

fn service_err(code: ErrorCode, message: impl Into<String>, status: u16, retryable: bool) -> HostError {
    let mut err = ServiceError::new(code, message.into(), status);
    err.retryable = retryable;
    HostError::Service(err)
}

/// `speechRequestEncoding(request)`: `true` for `gzip`, `false` for absent or `identity`.
pub fn speech_request_gzip(content_encoding: Option<&str>) -> HostResult<bool> {
    match content_encoding {
        None | Some("identity") => Ok(false),
        Some("gzip") => Ok(true),
        Some(_) => Err(service_err(
            ErrorCode::InvalidRequest,
            "Speech transcription supports only identity or gzip Content-Encoding.",
            415,
            false,
        )),
    }
}

/// `decodeAidenRemoteSpeechGzip`: exactly one gzip member, no extra bytes, no second member,
/// header and trailer CRCs checked, decoded size bounded by the speech request limit.
pub fn decode_aiden_remote_speech_gzip(input: &[u8]) -> HostResult<Vec<u8>> {
    let invalid = || {
        service_err(
            ErrorCode::InvalidRequest,
            "The speech request body must be a valid single-member gzip stream.",
            400,
            false,
        )
    };
    let crc32 = |bytes: &[u8]| {
        let mut crc = flate2::Crc::new();
        crc.update(bytes);
        crc.sum()
    };
    let len = input.len();
    if len < 18 || input[0] != 0x1f || input[1] != 0x8b || input[2] != 8 {
        return Err(invalid());
    }
    let trailer_start = len - 8;
    let flags = input[3];
    if flags & 0xe0 != 0 {
        return Err(invalid());
    }
    let mut offset = 10usize;
    if flags & 0x04 != 0 {
        if offset + 2 > trailer_start {
            return Err(invalid());
        }
        let extra = usize::from(u16::from_le_bytes([input[offset], input[offset + 1]]));
        offset += 2 + extra;
        if offset > trailer_start {
            return Err(invalid());
        }
    }
    for flag in [0x08u8, 0x10] {
        if flags & flag == 0 {
            continue;
        }
        let terminator = input[offset..].iter().position(|&b| b == 0).map(|at| offset + at);
        match terminator {
            Some(at) if at < trailer_start => offset = at + 1,
            _ => return Err(invalid()),
        }
    }
    if flags & 0x02 != 0 {
        if offset + 2 > trailer_start
            || u32::from(u16::from_le_bytes([input[offset], input[offset + 1]])) != crc32(&input[..offset]) & 0xffff
        {
            return Err(invalid());
        }
        offset += 2;
    }
    if offset >= trailer_start {
        return Err(invalid());
    }

    let deflated = &input[offset..];
    let mut inflater = flate2::Decompress::new(false);
    let mut decoded: Vec<u8> = Vec::with_capacity(deflated.len().saturating_mul(4).min(64 * 1024));
    loop {
        if decoded.len() == decoded.capacity() {
            if decoded.len() > AIDEN_REMOTE_MAX_SPEECH_REQUEST_BYTES {
                return Err(service_err(
                    ErrorCode::PayloadTooLarge,
                    "The speech request body is too large.",
                    413,
                    false,
                ));
            }
            let room = (AIDEN_REMOTE_MAX_SPEECH_REQUEST_BYTES + 1 - decoded.len()).min(decoded.capacity().max(1024));
            decoded.reserve_exact(room);
        }
        let consumed = usize::try_from(inflater.total_in()).map_err(|_| invalid())?;
        let before = (inflater.total_in(), inflater.total_out());
        let status = inflater
            .decompress_vec(&deflated[consumed..], &mut decoded, flate2::FlushDecompress::None)
            .map_err(|_| invalid())?;
        if decoded.len() > AIDEN_REMOTE_MAX_SPEECH_REQUEST_BYTES {
            return Err(service_err(ErrorCode::PayloadTooLarge, "The speech request body is too large.", 413, false));
        }
        if status == flate2::Status::StreamEnd {
            break;
        }
        if (inflater.total_in(), inflater.total_out()) == before && decoded.len() < decoded.capacity() {
            // Truncated deflate data: no progress with output room left.
            return Err(invalid());
        }
    }
    let trailer = offset + usize::try_from(inflater.total_in()).map_err(|_| invalid())?;
    if trailer + 8 != len {
        return Err(invalid());
    }
    let stored_crc = u32::from_le_bytes([input[trailer], input[trailer + 1], input[trailer + 2], input[trailer + 3]]);
    let stored_len =
        u32::from_le_bytes([input[trailer + 4], input[trailer + 5], input[trailer + 6], input[trailer + 7]]);
    if stored_crc != crc32(&decoded) || usize::try_from(stored_len).ok() != Some(decoded.len()) {
        return Err(invalid());
    }
    Ok(decoded)
}

pub fn validate_aiden_remote_pcm16_base64(value: &str) -> HostResult<&str> {
    if value.is_empty() || value.len() > AIDEN_REMOTE_MAX_PCM16_BASE64_LENGTH {
        return Err(service_err(ErrorCode::PayloadTooLarge, "The speech recording is empty or too large.", 413, false));
    }
    if !value.len().is_multiple_of(4) || !is_canonical_base64(value) {
        return Err(service_err(
            ErrorCode::InvalidRequest,
            "The speech recording must be valid base64 PCM.",
            400,
            false,
        ));
    }
    let decoded = BASE64.decode(value).map_err(|_| {
        service_err(ErrorCode::InvalidRequest, "The speech recording must be valid base64 PCM.", 400, false)
    })?;
    if decoded.is_empty() || decoded.len() > AIDEN_REMOTE_MAX_PCM16_BYTES || !decoded.len().is_multiple_of(2) {
        return Err(service_err(
            ErrorCode::InvalidRequest,
            "The speech recording must be 16-bit mono PCM no longer than 60 seconds.",
            400,
            false,
        ));
    }
    Ok(value)
}

fn is_canonical_base64(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return false;
    }
    let pad = if bytes.ends_with(b"==") {
        2
    } else if bytes.ends_with(b"=") {
        1
    } else {
        0
    };
    let data = &bytes[..bytes.len() - pad];
    data.iter().all(|&b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
}

pub fn decode_aiden_remote_pcm16_to_int16(value: &str) -> HostResult<Vec<i16>> {
    let encoded = validate_aiden_remote_pcm16_base64(value)?;
    let bytes = BASE64.decode(encoded).map_err(|_| {
        service_err(ErrorCode::InvalidRequest, "The speech recording must be valid base64 PCM.", 400, false)
    })?;
    let mut samples = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.as_chunks::<2>().0 {
        samples.push(i16::from_le_bytes(*chunk));
    }
    Ok(samples)
}

/// Small FIFO admission lane for memory-heavy local speech work.
pub struct AidenRemoteSpeechLane {
    max_admitted: usize,
    admitted: Arc<AtomicUsize>,
    serial: Arc<Mutex<()>>,
}

impl AidenRemoteSpeechLane {
    pub fn new(max_admitted: usize) -> Self {
        assert!(max_admitted >= 1, "The speech admission limit must be a positive safe integer.");
        Self { max_admitted, admitted: Arc::new(AtomicUsize::new(0)), serial: Arc::new(Mutex::new(())) }
    }

    pub async fn run<T, F, Fut>(&self, operation: F) -> HostResult<T>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = HostResult<T>>,
    {
        let prev = self.admitted.fetch_add(1, Ordering::SeqCst);
        if prev >= self.max_admitted {
            self.admitted.fetch_sub(1, Ordering::SeqCst);
            return Err(HostError::Service(
                ServiceError::new(
                    ErrorCode::RateLimited,
                    "Your computer's speech engine is busy. Try again in a moment.",
                    429,
                )
                .retryable()
                .detail("retryAfterSeconds", 2),
            ));
        }

        struct AdmittedGuard(Arc<AtomicUsize>);
        impl Drop for AdmittedGuard {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::SeqCst);
            }
        }
        let _admitted_guard = AdmittedGuard(Arc::clone(&self.admitted));
        let _serial_guard = self.serial.lock().await;
        operation().await
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteSpeechUsageRecord {
    pub source: String,
    pub provider_id: String,
    pub provider_label: String,
    pub model_id: String,
    pub local: bool,
    pub status: String,
}

impl RemoteSpeechUsageRecord {
    /// The usage ledger's request: a decode on this computer has no tokens and no price.
    pub fn into_usage_request(self) -> UsageRequestRecord {
        let status =
            if self.status == "completed" { UsageRequestStatus::Completed } else { UsageRequestStatus::Failed };
        UsageRequestRecord {
            timestamp: None,
            source: self.source,
            provider_id: self.provider_id,
            provider_label: self.provider_label,
            model_label: self.model_id.clone(),
            model_id: self.model_id,
            local: self.local,
            status,
            tokens: None,
            cost_status: UsageCostStatus::NotApplicable,
            cost_usd: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteSpeechTranscript {
    pub text: String,
    pub model_id: String,
}

pub async fn complete_aiden_remote_speech_transcription<TInput, FT, FutT, FU, FutU>(
    input: TInput,
    model_id: &str,
    transcribe: FT,
    record_usage: FU,
) -> HostResult<RemoteSpeechTranscript>
where
    FT: FnOnce(TInput, String) -> FutT,
    FutT: Future<Output = HostResult<String>>,
    FU: FnOnce(RemoteSpeechUsageRecord) -> FutU,
    FutU: Future<Output = HostResult<()>>,
{
    let make_usage = |status: &str| RemoteSpeechUsageRecord {
        source: "voice-transcription".to_owned(),
        provider_id: "local-voice".to_owned(),
        provider_label: "Paired computer voice".to_owned(),
        model_id: model_id.to_owned(),
        local: true,
        status: status.to_owned(),
    };

    match transcribe(input, model_id.to_owned()).await {
        Ok(text) => {
            if text.chars().count() > 200_000 {
                drop(record_usage(make_usage("failed")).await);
                return Err(service_err(
                    ErrorCode::InternalError,
                    "The speech transcript exceeded the supported limit.",
                    500,
                    false,
                ));
            }
            drop(record_usage(make_usage("completed")).await);
            Ok(RemoteSpeechTranscript { text, model_id: model_id.to_owned() })
        }
        Err(err) => {
            drop(record_usage(make_usage("failed")).await);
            Err(err)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteSpeechCapabilities {
    pub auto_detect: bool,
    pub language_hint: bool,
    pub translate_to_english: bool,
    pub max_window_seconds: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteSpeechLicense {
    pub name: String,
    pub url: String,
    /// Credit the license asks for (SenseVoice).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribution: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteSpeechDownloadState {
    pub id: String,
    pub percentage: u32,
    pub phase: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteSpeechModel {
    pub id: String,
    pub name: String,
    pub description: String,
    pub size_label: String,
    pub quant: String,
    pub languages_label: String,
    pub accuracy: f64,
    pub speed: f64,
    pub recommended: bool,
    pub installed: bool,
    pub languages: Vec<String>,
    pub capabilities: RemoteSpeechCapabilities,
    pub license: RemoteSpeechLicense,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download: Option<RemoteSpeechDownloadState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteSpeechEngineStatus {
    pub ready: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteSpeechInputSpec {
    pub encoding: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub maximum_seconds: usize,
    pub partial_results: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AidenRemoteSpeechStatus {
    pub engine: RemoteSpeechEngineStatus,
    pub selected_model_id: Option<String>,
    pub models: Vec<RemoteSpeechModel>,
    pub input: RemoteSpeechInputSpec,
}

pub trait AidenRemoteSpeechDependencies: Send + Sync {
    fn get_local_voice_model(&self) -> BoxFut<'_, HostResult<String>>;
    fn set_local_voice_model(&self, model_id: String) -> BoxFut<'_, HostResult<()>>;
    fn list_models(&self) -> Vec<RemoteSpeechModel>;
    fn local_model_download_states(&self) -> BoxFut<'_, Vec<RemoteSpeechDownloadState>>;
    /// Settles when the download does; its failure shows in [`Self::local_model_download_states`].
    fn download_model(&self, id: String) -> BoxFut<'_, HostResult<()>>;
    fn cancel_download(&self, id: &str) -> bool;
    fn delete_model(&self, id: String) -> BoxFut<'_, HostResult<()>>;
    fn engine_status(&self) -> BoxFut<'_, HostResult<RemoteSpeechEngineStatus>>;
    fn release_recognizer(&self, id: String) -> BoxFut<'_, HostResult<()>>;
    fn transcribe_pcm16_base64(&self, pcm_base64: String, id: String) -> BoxFut<'_, HostResult<String>>;
    fn record_usage(&self, record: RemoteSpeechUsageRecord) -> BoxFut<'_, HostResult<()>>;
    /// `reportAnalyticsEvent("voice_used", …)`.
    fn record_voice_used(&self, mode: &str, engine: &str) {
        aiden_analytics::feature_reports::report_voice_used(mode, engine);
    }
}

/// `LocalModel` as `listModels()` projects it for a phone (local-speech-downloads.ts).
pub fn remote_speech_model(model: ListedSpeechModel, catalog: &[DownloadModelSpec]) -> RemoteSpeechModel {
    let spec = speech_model(&model.id);
    let (accuracy, speed) =
        catalog.iter().find(|entry| entry.id == model.id).map_or((0.0, 0.0), |entry| (entry.accuracy, entry.speed));
    let languages: Vec<&str> = model.languages.iter().map(String::as_str).collect();
    RemoteSpeechModel {
        languages_label: languages_label(&languages),
        accuracy,
        speed,
        capabilities: RemoteSpeechCapabilities {
            auto_detect: model.capabilities.auto_detect,
            language_hint: model.capabilities.language_hint,
            translate_to_english: model.capabilities.translate_to_english,
            max_window_seconds: model.capabilities.max_window_seconds,
        },
        license: RemoteSpeechLicense {
            name: spec.map(|s| s.license.name).unwrap_or_default().to_owned(),
            url: spec.map(|s| s.license.url).unwrap_or_default().to_owned(),
            attribution: spec.and_then(|s| s.license.attribution).map(str::to_owned),
        },
        id: model.id,
        name: model.name,
        description: model.description,
        size_label: model.size_label,
        quant: model.quant,
        recommended: model.recommended,
        installed: model.installed,
        languages: model.languages,
        download: None,
    }
}

fn validate_model_id(value: Option<&Value>) -> HostResult<String> {
    let Some(s) = value.and_then(Value::as_str) else {
        return Err(service_err(ErrorCode::InvalidRequest, "The speech model identifier is invalid.", 400, false));
    };
    if s.is_empty() || s.len() > 64 || !s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(service_err(ErrorCode::InvalidRequest, "The speech model identifier is invalid.", 400, false));
    }
    Ok(s.to_owned())
}

fn assert_exact_keys(obj: &serde_json::Map<String, Value>, expected: &[&str], message: &str) -> HostResult<()> {
    if obj.len() != expected.len() || !expected.iter().all(|k| obj.contains_key(*k)) {
        return Err(service_err(ErrorCode::InvalidRequest, message, 400, false));
    }
    Ok(())
}

pub struct AidenRemoteSpeechServiceCore {
    deps: Arc<dyn AidenRemoteSpeechDependencies>,
    lane: AidenRemoteSpeechLane,
}

impl AidenRemoteSpeechServiceCore {
    pub fn new(deps: Arc<dyn AidenRemoteSpeechDependencies>) -> Self {
        Self { deps, lane: AidenRemoteSpeechLane::new(2) }
    }

    pub async fn status(&self) -> HostResult<AidenRemoteSpeechStatus> {
        let local_voice_model = self.deps.get_local_voice_model().await?;
        let downloads: HashMap<String, RemoteSpeechDownloadState> =
            self.deps.local_model_download_states().await.into_iter().map(|d| (d.id.clone(), d)).collect();
        let engine = self.deps.engine_status().await?;
        let mut models = self.deps.list_models();
        let installed: Vec<String> = models.iter().filter(|m| m.installed).map(|m| m.id.clone()).collect();
        let chosen = (!local_voice_model.is_empty()).then_some(local_voice_model.as_str());
        let selected_model_id = effective_local_model_id(chosen, &installed).map(str::to_owned);

        for model in &mut models {
            if let Some(dl) = downloads.get(&model.id) {
                let mut dl = dl.clone();
                if dl.error.is_some() {
                    dl.error = Some("The model download failed. Try again.".to_owned());
                }
                model.download = Some(dl);
            }
        }

        Ok(AidenRemoteSpeechStatus {
            engine: RemoteSpeechEngineStatus {
                ready: engine.ready,
                error: if engine.ready {
                    None
                } else {
                    Some("Your computer's speech engine is unavailable. Restart Aiden Agent and try again.".to_owned())
                },
            },
            selected_model_id,
            models,
            input: RemoteSpeechInputSpec {
                encoding: "pcm_s16le".to_owned(),
                sample_rate: AIDEN_REMOTE_SPEECH_SAMPLE_RATE,
                channels: 1,
                maximum_seconds: AIDEN_REMOTE_MAX_SPEECH_SECONDS,
                partial_results: false,
            },
        })
    }

    pub async fn select(&self, input: &Value) -> HostResult<AidenRemoteSpeechStatus> {
        let Some(obj) = input.as_object() else {
            return Err(service_err(ErrorCode::InvalidRequest, "A speech model selection is required.", 400, false));
        };
        assert_exact_keys(obj, &["modelId"], "A speech model selection must contain only modelId.")?;
        let id = validate_model_id(obj.get("modelId"))?;
        let models = self.deps.list_models();
        let Some(model) = models.iter().find(|m| m.id == id) else {
            return Err(service_err(ErrorCode::NotFound, "That speech model is unavailable.", 404, false));
        };
        if !model.installed {
            return Err(service_err(
                ErrorCode::OperationStale,
                "Download the speech model before selecting it.",
                409,
                true,
            ));
        }
        self.deps.set_local_voice_model(id).await?;
        self.status().await
    }

    pub async fn start_download(&self, id_str: &str) -> HostResult<AidenRemoteSpeechStatus> {
        let id = validate_model_id(Some(&Value::String(id_str.to_owned())))?;
        let models = self.deps.list_models();
        let Some(model) = models.iter().find(|m| m.id == id) else {
            return Err(service_err(ErrorCode::NotFound, "That speech model is unavailable.", 404, false));
        };
        let already_downloading =
            self.deps.local_model_download_states().await.iter().any(|s| s.id == id && s.status == "downloading");
        if !model.installed && !already_downloading {
            // `void downloadModel(id)`: it starts before the reply's status is read, and the
            // reply never waits for the hundreds of megabytes that follow.
            let deps = Arc::clone(&self.deps);
            let mut download = Box::pin(async move { drop(deps.download_model(id).await) });
            let pending = std::future::poll_fn(|cx| Poll::Ready(download.as_mut().poll(cx).is_pending())).await;
            if pending {
                tokio::spawn(download);
            }
        }
        self.status().await
    }

    pub async fn cancel_download(&self, id_str: &str) -> HostResult<AidenRemoteSpeechStatus> {
        let id = validate_model_id(Some(&Value::String(id_str.to_owned())))?;
        let _ = self.deps.cancel_download(&id);
        self.status().await
    }

    pub async fn delete_model(&self, id_str: &str) -> HostResult<AidenRemoteSpeechStatus> {
        let id = validate_model_id(Some(&Value::String(id_str.to_owned())))?;
        if !self.deps.list_models().iter().any(|m| m.id == id) {
            return Err(service_err(ErrorCode::NotFound, "That speech model is unavailable.", 404, false));
        }
        if self.deps.local_model_download_states().await.iter().any(|s| s.id == id && s.status == "downloading") {
            return Err(service_err(
                ErrorCode::OperationStale,
                "Cancel the model download before deleting it.",
                409,
                true,
            ));
        }
        self.lane
            .run(|| async {
                self.deps.release_recognizer(id.clone()).await?;
                self.deps.delete_model(id.clone()).await?;
                let current = self.deps.get_local_voice_model().await?;
                if current == id {
                    self.deps.set_local_voice_model(String::new()).await?;
                }
                self.status().await
            })
            .await
    }

    pub async fn transcribe(&self, input: &Value) -> HostResult<RemoteSpeechTranscript> {
        let Some(obj) = input.as_object() else {
            return Err(service_err(ErrorCode::InvalidRequest, "A speech recording is required.", 400, false));
        };
        assert_exact_keys(
            obj,
            &["encoding", "sampleRate", "channels", "pcmBase64", "modelId"],
            "The speech recording contract is invalid.",
        )?;
        let encoding = obj.get("encoding").and_then(Value::as_str);
        let sample_rate = obj.get("sampleRate").and_then(Value::as_u64);
        let channels = obj.get("channels").and_then(Value::as_u64);
        if encoding != Some("pcm_s16le")
            || sample_rate != Some(AIDEN_REMOTE_SPEECH_SAMPLE_RATE as u64)
            || channels != Some(1)
        {
            return Err(service_err(
                ErrorCode::InvalidRequest,
                "Speech audio must be 16 kHz mono signed 16-bit little-endian PCM.",
                400,
                false,
            ));
        }
        let id = validate_model_id(obj.get("modelId"))?;
        let installed = self.deps.list_models().iter().any(|m| m.id == id && m.installed);
        if !installed {
            return Err(service_err(
                ErrorCode::OperationStale,
                "The selected speech model is not installed on your computer.",
                409,
                true,
            ));
        }
        let pcm_raw = obj.get("pcmBase64").and_then(Value::as_str).unwrap_or_default().to_owned();

        self.lane
            .run(|| async {
                let still_installed = self.deps.list_models().iter().any(|m| m.id == id && m.installed);
                if !still_installed {
                    return Err(service_err(
                        ErrorCode::OperationStale,
                        "The selected speech model is no longer installed on your computer.",
                        409,
                        true,
                    ));
                }
                let pcm_b64 = validate_aiden_remote_pcm16_base64(&pcm_raw)?.to_owned();
                let deps_ref = &self.deps;
                let transcript = complete_aiden_remote_speech_transcription(
                    pcm_b64,
                    &id,
                    |pcm, mid| async move { deps_ref.transcribe_pcm16_base64(pcm, mid).await },
                    |usage| async move { deps_ref.record_usage(usage).await },
                )
                .await?;
                if !transcript.text.trim().is_empty() {
                    self.deps.record_voice_used("dictation", "local");
                }
                Ok(transcript)
            })
            .await
    }
}

#[cfg(test)]
mod gzip_tests {
    use super::*;
    use std::io::Write as _;

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    fn status(result: HostResult<Vec<u8>>) -> u16 {
        match result {
            Err(HostError::Service(err)) => err.status,
            other => panic!("expected a service error, got {other:?}"),
        }
    }

    // Mirrors `speech request gzip is advertised and accepts only one bounded member`
    // (`main/services/aiden-remote-router.test.ts`) at the codec boundary.
    #[test]
    fn speech_gzip_accepts_exactly_one_bounded_member() {
        let body =
            br#"{"encoding":"pcm_s16le","sampleRate":16000,"channels":1,"pcmBase64":"AAA=","modelId":"parakeet-v3"}"#;
        let member = gzip(body);
        assert_eq!(decode_aiden_remote_speech_gzip(&member).unwrap(), body.to_vec());

        assert_eq!(status(decode_aiden_remote_speech_gzip(b"not gzip")), 400);
        assert_eq!(status(decode_aiden_remote_speech_gzip(&[member.as_slice(), b"trailing"].concat())), 400);
        assert_eq!(status(decode_aiden_remote_speech_gzip(&[member.clone(), gzip(b"{}")].concat())), 400);
        let mut bad_trailer = member[..member.len() - 8].to_vec();
        bad_trailer.extend_from_slice(&[0; 8]);
        assert_eq!(status(decode_aiden_remote_speech_gzip(&bad_trailer)), 400);
        assert_eq!(status(decode_aiden_remote_speech_gzip(&member[..member.len() - 12])), 400);

        let oversized = gzip(&vec![0x20; AIDEN_REMOTE_MAX_SPEECH_REQUEST_BYTES + 1]);
        assert!(oversized.len() < AIDEN_REMOTE_MAX_SPEECH_REQUEST_BYTES);
        assert_eq!(status(decode_aiden_remote_speech_gzip(&oversized)), 413);
        let at_limit = vec![0x20; AIDEN_REMOTE_MAX_SPEECH_REQUEST_BYTES];
        assert_eq!(decode_aiden_remote_speech_gzip(&gzip(&at_limit)).unwrap().len(), at_limit.len());
    }

    #[test]
    fn speech_request_encoding_allows_only_identity_or_gzip() {
        assert!(!speech_request_gzip(None).unwrap());
        assert!(!speech_request_gzip(Some("identity")).unwrap());
        assert!(speech_request_gzip(Some("gzip")).unwrap());
        for refused in ["br", "gzip, identity"] {
            match speech_request_gzip(Some(refused)) {
                Err(HostError::Service(err)) => assert_eq!(err.status, 415),
                other => panic!("expected 415 for {refused}, got {other:?}"),
            }
        }
    }
}
