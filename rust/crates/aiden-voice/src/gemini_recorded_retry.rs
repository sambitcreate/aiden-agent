//! `renderer/lib/gemini-recorded-retry.ts`: a recording Gemini Live could not transcribe is a
//! second paid request, so it is only sent once the user approves.

/// `GEMINI_RECORDED_RETRY_TITLE`.
pub const GEMINI_RECORDED_RETRY_TITLE: &str = "Retry Gemini transcription?";
/// `GEMINI_RECORDED_RETRY_DESCRIPTION`.
pub const GEMINI_RECORDED_RETRY_DESCRIPTION: &str = "Live transcription couldn’t finish. Retry with the saved recording? This makes another Gemini API request and may incur cost.";

/// `GeminiRecordedRetryConsent`: holds what waits for the answer. A denied, abandoned or
/// superseded prompt always hands its work back, so nothing waits forever.
#[derive(Debug)]
pub struct GeminiRecordedRetryConsent<T> {
    pending: Option<T>,
}

impl<T> Default for GeminiRecordedRetryConsent<T> {
    fn default() -> Self {
        Self { pending: None }
    }
}

impl<T> GeminiRecordedRetryConsent<T> {
    /// `request`: asks for `work`, and returns the work of an earlier prompt this one denies.
    #[must_use]
    pub fn request(&mut self, work: T) -> Option<T> {
        self.pending.replace(work)
    }

    /// `resolve`: the answer, with the work it is about. `None` when nothing was asked.
    pub fn resolve(&mut self, approved: bool) -> Option<(T, bool)> {
        self.pending.take().map(|work| (work, approved))
    }

    /// The work waiting for an answer.
    #[must_use]
    pub fn pending(&self) -> Option<&T> {
        self.pending.as_ref()
    }
}

/// `needsGeminiRecordedRetry`.
#[must_use]
pub fn needs_gemini_recorded_retry(live_attempted: bool, text: &str, has_saved_recording: bool) -> bool {
    live_attempted && has_saved_recording && text.trim().is_empty()
}
