//! Dictation operation gating, shared transcription deadlines, and user-facing
//! voice error copy (`renderer/lib/dictation-operation-gate.ts`).

use crate::budget::{
    MAX_TIMER_DELAY_MS, VoiceSetupReason, cloud_transcription_budget_ms, local_supervised_budget_ms,
    voice_setup_message,
};

/// Invalidates async capture/transcription work when dictation is cancelled.
#[derive(Clone, Debug, Default)]
pub struct DictationOperationGate {
    generation: u64,
    starting: bool,
}

impl DictationOperationGate {
    /// Create a fresh operation gate.
    #[must_use]
    pub const fn new() -> Self {
        Self { generation: 0, starting: false }
    }

    /// Begin a start operation; returns `None` if a start is already pending.
    pub fn begin_start(&mut self) -> Option<u64> {
        if self.starting {
            return None;
        }
        self.starting = true;
        self.generation += 1;
        Some(self.generation)
    }

    /// Whether `token` still matches the active generation.
    #[must_use]
    pub const fn is_current(&self, token: u64) -> bool {
        token == self.generation
    }

    /// A start is opening the microphone and has not finished yet.
    #[must_use]
    pub const fn is_starting(&self) -> bool {
        self.starting
    }

    /// Mark a start as finished if its token is still current.
    pub fn finish_start(&mut self, token: u64) {
        if self.is_current(token) {
            self.starting = false;
        }
    }

    /// Invalidate any pending start or late completion.
    pub fn cancel(&mut self) {
        self.generation += 1;
        self.starting = false;
    }
}

/// Outer budget in milliseconds for one transcription attempt.
#[must_use]
pub fn transcription_budget_ms(provider: &str, audio_seconds: Option<f64>) -> u64 {
    if provider != "local" {
        return cloud_transcription_budget_ms(audio_seconds);
    }
    local_supervised_budget_ms(audio_seconds.unwrap_or(0.0))
}

/// Standard timeout error message for `with_dictation_timeout`.
pub const DICTATION_TIMEOUT_MESSAGE: &str = "Transcription timed out. Press the dictation shortcut to retry.";

/// Standard deadline error message for `DictationDeadline`.
pub const TRANSCRIPTION_TIMEOUT_MESSAGE: &str = "Transcription took too long. Try again with a shorter recording.";

/// One wall-clock budget for a single transcription attempt.
#[derive(Clone, Copy, Debug)]
pub struct DictationDeadline {
    expires_at: u64,
}

impl DictationDeadline {
    /// Construct a deadline from `timeout_ms` starting at `now_ms`.
    #[must_use]
    pub fn new(timeout_ms: u64, now_ms: u64) -> Self {
        let clamped = timeout_ms.clamp(1, MAX_TIMER_DELAY_MS);
        Self { expires_at: now_ms.saturating_add(clamped) }
    }

    /// Milliseconds remaining at `now_ms`.
    #[must_use]
    pub const fn remaining(&self, now_ms: u64) -> u64 {
        self.expires_at.saturating_sub(now_ms)
    }

    /// Check whether the deadline has expired at `now_ms`.
    #[must_use]
    pub const fn is_expired(&self, now_ms: u64) -> bool {
        self.remaining(now_ms) == 0
    }

    /// Run a synchronous/clocked check: if expired at `now_ms`, fires `on_timeout` without
    /// waiting for it to settle and returns `Err(TRANSCRIPTION_TIMEOUT_MESSAGE)`.
    ///
    /// # Errors
    /// Returns `TRANSCRIPTION_TIMEOUT_MESSAGE` when expired.
    pub fn check_or_timeout<F>(&self, now_ms: u64, on_timeout: Option<F>) -> Result<u64, String>
    where
        F: FnOnce(),
    {
        let rem = self.remaining(now_ms);
        if rem == 0 {
            if let Some(cb) = on_timeout {
                cb();
            }
            return Err(TRANSCRIPTION_TIMEOUT_MESSAGE.to_owned());
        }
        Ok(rem)
    }
}

/// Strip Electron's `Error invoking remote method '...': ` prefix if present.
fn strip_ipc_error_prefix(message: &str) -> &str {
    let trimmed = message.trim();
    if let Some(rest) = trimmed.strip_prefix("Error invoking remote method '")
        && let Some(idx) = rest.find("': ")
    {
        return &rest[idx + 3..];
    }
    trimmed
}

/// Strip leading `Error: ` (case-insensitive).
fn strip_error_prefix(message: &str) -> &str {
    let bytes = message.as_bytes();
    if bytes.len() >= 6 && bytes[..6].eq_ignore_ascii_case(b"error:") { message[6..].trim_start() } else { message }
}

/// Map a raw error string to actionable, safe user-facing voice copy.
#[must_use]
pub fn voice_error_message(raw_error: &str) -> String {
    let message = strip_error_prefix(strip_ipc_error_prefix(raw_error));
    let lower = message.to_lowercase();
    if lower.contains("set up openai") {
        return "OpenAI needs an API key for voice input. Add it in Settings → Models & Providers → Providers, then try again.".into();
    }
    if lower.contains("providers") || lower.contains("api key") || lower.contains("set up google gemini") {
        return "Gemini needs an API key. Add it in Settings → Models & Providers → Providers, then try again.".into();
    }
    if lower.contains("timed out") || lower.contains("timeout") {
        return TRANSCRIPTION_TIMEOUT_MESSAGE.into();
    }
    if lower.contains("cancel") {
        return "Transcription was cancelled.".into();
    }
    if lower.contains("no speech") {
        return "No speech detected.".into();
    }
    let engine_unavailable = voice_setup_message(VoiceSetupReason::LocalEngineUnavailable);
    if message == engine_unavailable {
        return engine_unavailable.into();
    }
    if lower.contains("couldn't finish (decode-failed)") || lower.contains("couldn’t finish (decode-failed)") {
        return "On-device transcription couldn’t finish. Try again.".into();
    }
    if lower.contains("on-device")
        || lower.contains("isn't downloaded")
        || lower.contains("isn’t downloaded")
        || lower.contains("download and select")
    {
        return "On-device transcription isn’t ready. Download and select a model in Settings → Voice & Speech → Voice.".into();
    }
    if lower.contains("429") || lower.contains("rate limit") || lower.contains("quota") {
        return "The transcription service is busy or rate-limited. Try again shortly.".into();
    }
    if lower.contains("network") || lower.contains("fetch") || lower.contains("offline") || lower.contains("connection")
    {
        return "Aiden couldn’t reach the transcription service. Check your connection and try again.".into();
    }
    "Transcription failed. Try again.".into()
}

/// Prefer the final response, but never discard committed text already shown.
#[must_use]
pub fn recover_committed_live_transcript(result: Option<&str>, committed: Option<&str>) -> String {
    if let Some(final_text) = result.map(str::trim).filter(|s| !s.is_empty()) {
        return final_text.to_owned();
    }
    committed.map(str::trim).unwrap_or_default().to_owned()
}
