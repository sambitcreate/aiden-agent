//! Gemini TTS HTTP provider adapter (`main/services/tts/gemini-provider.ts`).

use crate::gemini_wire::{
    TtsInteractionBody, TtsUnarySynthesisResult, TtsWireError, classify_tts_provider_error,
    parse_unary_synthesis_response,
};
use crate::service::TtsProviderPort;
use crate::settings::TTS_LIMITS;
use serde_json::Value;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// The largest response read. Above the segment audio limit in base64 (twice: a response may
/// repeat its audio in `output_audio`), so `parse_unary_synthesis_response` applies that limit.
const MAX_RESPONSE_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct GeminiTtsHttpOptions {
    pub base_url: String,
    pub api_version: String,
    pub timeout_ms: u64,
}

impl Default for GeminiTtsHttpOptions {
    fn default() -> Self {
        Self {
            base_url: "https://generativelanguage.googleapis.com".to_owned(),
            api_version: "v1beta".to_owned(),
            timeout_ms: TTS_LIMITS.request_timeout_ms,
        }
    }
}

#[derive(Debug, Clone)]
pub struct GeminiTtsProvider {
    options: GeminiTtsHttpOptions,
}

impl GeminiTtsProvider {
    pub fn new(options: GeminiTtsHttpOptions) -> Self {
        Self { options }
    }

    pub fn with_base_url(base_url: impl Into<String>) -> Self {
        Self::new(GeminiTtsHttpOptions { base_url: base_url.into(), ..GeminiTtsHttpOptions::default() })
    }

    fn endpoint(&self) -> String {
        let base = self.options.base_url.trim_end_matches('/');
        let version = self.options.api_version.trim_matches('/');
        format!("{base}/{version}/interactions")
    }
}

impl TtsProviderPort for GeminiTtsProvider {
    fn synthesize(
        &self,
        api_key: &str,
        body: &TtsInteractionBody,
        abort: &Arc<AtomicBool>,
    ) -> Result<TtsUnarySynthesisResult, TtsWireError> {
        let url = self.endpoint();
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_millis(self.options.timeout_ms)))
            .http_status_as_error(false)
            .build();
        let agent = ureq::Agent::new_with_config(config);
        let payload =
            serde_json::to_string(body).map_err(|e| classify_tts_provider_error(&format!("serialize error: {e}")))?;

        // Stopped before anything was sent: never bill it.
        if abort.load(Ordering::SeqCst) {
            return Err(classify_tts_provider_error("AbortError"));
        }
        let response = agent
            .post(&url)
            .header("content-type", "application/json")
            .header("x-goog-api-key", api_key)
            .send(payload.as_bytes())
            .map_err(|e| classify_tts_provider_error(&format!("fetch failed: {e}")))?;

        let status = response.status().as_u16();
        let text = response
            .into_body()
            .into_with_config()
            .limit(MAX_RESPONSE_BYTES)
            .read_to_string()
            .map_err(|e| classify_tts_provider_error(&format!("fetch failed: {e}")))?;

        if !(200..300).contains(&status) {
            return Err(classify_tts_provider_error(&format!("Request failed with status {status}: {text}")));
        }

        let json: Value = serde_json::from_str(&text).map_err(|_| classify_tts_provider_error("invalid json"))?;
        parse_unary_synthesis_response(&json)
    }
}
