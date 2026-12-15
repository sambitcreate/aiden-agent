//! Ported from main/services/gemini-live-transcription-core.test.ts (implementation: `main/services/gemini-live-transcription-core.ts`)

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::Value;

/// A transcript snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GeminiLiveTranscriptSnapshot {
    /// Finalized text.
    pub committed: String,
    /// Replaceable interim hypothesis.
    pub tentative: String,
}

/// The server-message fields the accumulator reads.
#[derive(Clone, Debug, Default)]
pub struct GeminiLiveServerMessageLike {
    /// `serverContent.interimInputTranscription.text`.
    pub interim_input_transcription: Option<String>,
    /// `serverContent.inputTranscription.text`.
    pub input_transcription: Option<String>,
    /// `serverContent.turnComplete`.
    pub turn_complete: bool,
    /// `usageMetadata`.
    pub usage_metadata: Option<Value>,
}

/// An observation of a transcript update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FinalizationObservation {
    /// Text changed.
    pub changed: bool,
    /// A final segment arrived.
    pub finalized: bool,
    /// Gemini signalled turn complete.
    pub turn_complete: bool,
}

/// Finalization gate: starts after a final segment or turn-complete and postpones updates.
#[derive(Default)]
pub struct GeminiLiveFinalizationGate {
    completion_observed: bool,
}

impl GeminiLiveFinalizationGate {
    /// Observes an update; returns whether finalization should start/restart.
    pub fn observe(&mut self, update: FinalizationObservation) -> bool {
        if update.finalized || update.turn_complete {
            self.completion_observed = true;
        }
        self.completion_observed && (update.changed || update.finalized || update.turn_complete)
    }
}

/// A closable Live session.
pub trait ClosableLiveSession: Send + 'static {
    /// Closes the session.
    fn close(&mut self);
}

/// Bound the SDK's open/setup waits and close a session that resolves after abandonment.
pub async fn wait_for_live_startup<T: ClosableLiveSession>(
    connection: impl Future<Output = T> + Send + 'static,
    startup_failure: impl Future<Output = Result<T, String>> + Send + 'static,
    timeout_ms: u64,
) -> Result<T, String> {
    let mut connection = Box::pin(connection);
    let mut startup_failure = Box::pin(startup_failure);
    let result = tokio::select! {
        session = &mut connection => Ok(session),
        failure = &mut startup_failure => match failure {
            Ok(_) => Err("Gemini Live transcription failed to start.".to_owned()),
            Err(error) => Err(error),
        },
        _ = tokio::time::sleep(Duration::from_millis(timeout_ms)) => {
            Err("Gemini Live transcription timed out while connecting.".to_owned())
        }
    };
    if result.is_err() {
        tokio::spawn(async move {
            let mut late = connection.await;
            late.close();
        });
    }
    result
}

/// Owner-invalidation record.
#[derive(Default)]
pub struct OwnerBindingRecord {
    /// Whether the record already settled.
    pub settled: bool,
    remove_owner_invalidation: Option<Box<dyn FnOnce() + Send>>,
}

impl OwnerBindingRecord {
    /// Stores the owner's removal callback.
    pub fn set_remove(&mut self, remove: impl FnOnce() + Send + 'static) {
        self.remove_owner_invalidation = Some(Box::new(remove));
    }

    /// Unsubscribes from the owner (`record.removeOwnerInvalidation()` in the manager's cleanup).
    /// Safe to call more than once.
    pub fn release(&mut self) {
        if let Some(remove) = self.remove_owner_invalidation.take() {
            remove();
        }
    }
}

/// An owner that can be invalidated.
pub trait InvalidatableOwner {
    /// Whether the owner is destroyed.
    fn is_destroyed(&self) -> bool;
    /// Subscribes to invalidation; returns a remover.
    fn on_invalidated(&self, listener: Box<dyn FnOnce() + Send>) -> Box<dyn FnOnce() + Send>;
}

/// Publish before subscribing because `on_invalidated` may revoke synchronously.
///
/// `record` is shared with the session manager: a synchronous or later invalidation runs `cancel`,
/// which settles the record and releases it. `cancel` runs at most once and never while the record
/// is locked, so it may lock it.
pub fn bind_owner_invalidation(
    record: &SharedBindingRecord,
    owner: &dyn InvalidatableOwner,
    publish: impl FnOnce(),
    cancel: impl FnOnce() + Send + 'static,
) -> bool {
    publish();
    let cancel = Arc::new(Mutex::new(Some(cancel)));
    let run_cancel = {
        let cancel = Arc::clone(&cancel);
        move || {
            let cancel = cancel.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(cancel) = cancel {
                cancel();
            }
        }
    };
    let remove = owner.on_invalidated(Box::new(run_cancel.clone()));
    {
        let mut record = record.lock().unwrap_or_else(|e| e.into_inner());
        if !record.settled && !owner.is_destroyed() {
            record.set_remove(remove);
            return true;
        }
    }
    remove();
    run_cancel();
    false
}

fn append_transcript(left: &str, right: &str) -> String {
    let next = right.trim();
    if next.is_empty() {
        return left.to_owned();
    }
    if left.is_empty() {
        return next.to_owned();
    }
    format!("{} {next}", left.trim_end())
}

/// Accumulates append-only final segments plus the replaceable interim hypothesis.
#[derive(Default)]
pub struct GeminiLiveTranscriptAccumulator {
    committed: String,
    tentative: String,
    /// Latest usage metadata.
    pub usage: Option<Value>,
}

/// One consumed server message.
pub struct ConsumeResult {
    /// Text changed.
    pub changed: bool,
    /// A final segment arrived.
    pub finalized: bool,
    /// Turn complete flag.
    pub turn_complete: bool,
    /// Snapshot after consuming.
    pub snapshot: GeminiLiveTranscriptSnapshot,
}

impl GeminiLiveTranscriptAccumulator {
    /// Creates an empty accumulator.
    pub fn new() -> Self {
        Self::default()
    }

    /// Consumes one server message.
    pub fn consume(&mut self, message: GeminiLiveServerMessageLike) -> ConsumeResult {
        let mut changed = false;
        let mut finalized = false;
        if let Some(interim) = &message.interim_input_transcription {
            // An empty interim withdraws the hypothesis, so it counts as a change.
            let trimmed = interim.trim();
            if trimmed != self.tentative {
                self.tentative = trimmed.to_owned();
                changed = true;
            }
        }
        if let Some(final_text) = &message.input_transcription {
            let trimmed = final_text.trim();
            if !trimmed.is_empty() {
                self.committed = append_transcript(&self.committed, final_text);
                self.tentative.clear();
                changed = true;
                finalized = true;
            }
        }
        if let Some(usage) = message.usage_metadata {
            self.usage = Some(usage);
        }
        ConsumeResult { changed, finalized, turn_complete: message.turn_complete, snapshot: self.snapshot() }
    }

    /// Current snapshot.
    pub fn snapshot(&self) -> GeminiLiveTranscriptSnapshot {
        GeminiLiveTranscriptSnapshot { committed: self.committed.clone(), tentative: self.tentative.clone() }
    }

    /// Committed plus tentative, trimmed.
    pub fn full_text(&self) -> String {
        append_transcript(&self.committed, &self.tentative).trim().to_owned()
    }
}

/// Decodes a bounded base64 PCM16 chunk; whole 16-bit samples only.
pub fn decode_pcm16_chunk(value: Option<&str>, max_bytes: usize) -> Result<Vec<u8>, String> {
    let Some(value) = value else {
        return Err("PCM audio chunk must be a non-empty base64 string.".to_owned());
    };
    if value.is_empty() {
        return Err("PCM audio chunk must be a non-empty base64 string.".to_owned());
    }
    if value.len() > (max_bytes * 4).div_ceil(3) + 4 {
        return Err("PCM audio chunk is too large.".to_owned());
    }
    let normalized = value.trim_end_matches('=');
    if normalized.is_empty() || !normalized.chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/') {
        return Err("PCM audio chunk is not valid base64.".to_owned());
    }
    let bytes = crate::b64::decode(value).ok_or_else(|| "PCM audio chunk is not valid base64.".to_owned())?;
    if bytes.is_empty() || bytes.len() > max_bytes || bytes.len() % 2 != 0 {
        return Err("PCM audio chunk must contain 16-bit samples within the size limit.".to_owned());
    }
    Ok(bytes)
}

/// An owner binding shared between the session manager and the owner's invalidation listener.
pub type SharedBindingRecord = Arc<Mutex<OwnerBindingRecord>>;

/// Default maximum base64-decoded PCM16 chunk size (64 KiB).
pub const GEMINI_LIVE_TRANSCRIPTION_MAX_CHUNK_BYTES: usize = 64 * 1024;
/// Longest recording a Live transcription session accepts (10 minutes of 16 kHz mono PCM16).
pub const GEMINI_LIVE_TRANSCRIPTION_MAX_SESSION_BYTES: usize = 16_000 * 2 * 60 * 10;
/// Connect/setup timeout.
pub const GEMINI_LIVE_TRANSCRIPTION_STARTUP_TIMEOUT_MS: u64 = 10_000;
/// Finalize timeout after `audioStreamEnd`.
pub const GEMINI_LIVE_TRANSCRIPTION_FINALIZE_TIMEOUT_MS: u64 = 20_000;
/// Quiet period after the finalization gate starts before settling.
pub const GEMINI_LIVE_TRANSCRIPTION_FINAL_SETTLE_MS: u64 = 1_000;

/// Decodes one 16 kHz PCM16 chunk with the default 64 KiB limit.
pub fn decode_pcm16_chunk_default(value: Option<&str>) -> Result<Vec<u8>, String> {
    decode_pcm16_chunk(value, GEMINI_LIVE_TRANSCRIPTION_MAX_CHUNK_BYTES)
}

/// What the transport wrapper does after one provider message.
pub struct GeminiLiveTranscriptionUpdate {
    /// Transcript changes, to show in the composer when `changed`.
    pub transcript: ConsumeResult,
    /// Start, or restart, the [`GEMINI_LIVE_TRANSCRIPTION_FINAL_SETTLE_MS`] quiet period.
    pub schedule_settle: bool,
}

/// What a closed socket means for the session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GeminiLiveTranscriptionClose {
    /// The session already settled.
    Ignored,
    /// Finalizing with text already heard: settle with this text.
    Settled(String),
    /// The session failed with this message.
    Failed(String),
}

/// Transport-agnostic state of one Gemini Live transcription session: transcript accumulator,
/// finalization gate, 10-minute byte budget and finish/cancel guards. Wave H2B's desktop
/// dictation wrapper owns the connection, timers and usage accounting around it.
#[derive(Default)]
pub struct GeminiLiveTranscriptionSession {
    transcript: GeminiLiveTranscriptAccumulator,
    finalization: GeminiLiveFinalizationGate,
    total_bytes: usize,
    finishing: bool,
    settled: bool,
    failure: Option<String>,
    max_session_bytes: usize,
}

impl GeminiLiveTranscriptionSession {
    /// Creates a session with the 10-minute limit.
    pub fn new() -> Self {
        Self::with_max_bytes(GEMINI_LIVE_TRANSCRIPTION_MAX_SESSION_BYTES)
    }

    /// Creates a session with an explicit byte limit.
    pub fn with_max_bytes(max_session_bytes: usize) -> Self {
        Self { max_session_bytes, ..Self::default() }
    }

    /// PCM bytes accepted so far.
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    /// `audioStreamEnd` was sent; the session is finalizing.
    pub fn finishing(&self) -> bool {
        self.finishing
    }

    /// The session ended: it settled, was cancelled, or failed while finalizing.
    pub fn settled(&self) -> bool {
        self.settled
    }

    /// The failure that ended the session, if any.
    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    /// Consumes one provider message; `None` once the session settled.
    ///
    /// The finalization gate only watches while finishing: a segment finalized mid-dictation must
    /// not let an interim that arrives right after `audioStreamEnd` end the session early.
    pub fn consume(&mut self, message: GeminiLiveServerMessageLike) -> Option<GeminiLiveTranscriptionUpdate> {
        if self.settled {
            return None;
        }
        let transcript = self.transcript.consume(message);
        let schedule_settle = self.finishing
            && self.finalization.observe(FinalizationObservation {
                changed: transcript.changed,
                finalized: transcript.finalized,
                turn_complete: transcript.turn_complete,
            });
        Some(GeminiLiveTranscriptionUpdate { transcript, schedule_settle })
    }

    /// Validates and records one base64 PCM16 chunk to send; errors once finishing, failed, ended
    /// or over the 10-minute limit (setting the failure on the limit).
    pub fn accept_audio_chunk(&mut self, value: Option<&str>) -> Result<Vec<u8>, String> {
        if self.finishing {
            return Err("Gemini Live transcription is already finalizing.".to_owned());
        }
        self.check_open()?;
        let bytes = decode_pcm16_chunk_default(value)?;
        self.total_bytes += bytes.len();
        if self.total_bytes > self.max_session_bytes {
            return Err(self.fail("Gemini Live transcription reached the 10-minute limit."));
        }
        Ok(bytes)
    }

    /// Marks the session as finalizing (`sendRealtimeInput({ audioStreamEnd: true })` follows).
    pub fn begin_finishing(&mut self) -> Result<(), String> {
        self.check_open()?;
        if self.finishing {
            return Err("Gemini Live transcription is already finalizing.".to_owned());
        }
        self.finishing = true;
        Ok(())
    }

    fn check_open(&self) -> Result<(), String> {
        match &self.failure {
            Some(failure) => Err(failure.clone()),
            // The manager drops a settled record, so its id no longer resolves.
            None if self.settled => {
                Err("Gemini Live transcription session is unavailable for this document.".to_owned())
            }
            None => Ok(()),
        }
    }

    /// Marks a failure and returns the one to report: the first failure wins. A session that is
    /// finalizing ends here; before that the failure waits for the next push or finish. Ignored
    /// once settled.
    pub fn fail(&mut self, message: impl Into<String>) -> String {
        let message = message.into();
        if self.settled {
            return self.failure.clone().unwrap_or(message);
        }
        let failure = self.failure.get_or_insert(message).clone();
        self.settled = self.finishing;
        failure
    }

    /// Applies a closed socket (`onclose`): while finalizing, text already heard completes the
    /// dictation; otherwise the close is a failure.
    pub fn transport_closed(&mut self, message: impl Into<String>) -> GeminiLiveTranscriptionClose {
        if self.settled {
            return GeminiLiveTranscriptionClose::Ignored;
        }
        if self.finishing && !self.transcript.full_text().is_empty() {
            return match self.settle() {
                Some(text) => GeminiLiveTranscriptionClose::Settled(text),
                None => GeminiLiveTranscriptionClose::Ignored,
            };
        }
        GeminiLiveTranscriptionClose::Failed(self.fail(message))
    }

    /// Settles the session and returns its final text; `None` when it already ended, so a late
    /// settle timer cannot complete a cancelled or failed dictation.
    pub fn settle(&mut self) -> Option<String> {
        if self.settled {
            return None;
        }
        self.settled = true;
        Some(self.transcript.full_text())
    }

    /// Cancels the session; does nothing once it ended.
    pub fn cancel(&mut self) {
        if self.settled {
            return;
        }
        self.settled = true;
        self.failure.get_or_insert_with(|| "Gemini Live transcription was cancelled.".to_owned());
    }

    /// Current snapshot.
    pub fn snapshot(&self) -> GeminiLiveTranscriptSnapshot {
        self.transcript.snapshot()
    }

    /// Committed plus tentative text.
    pub fn full_text(&self) -> String {
        self.transcript.full_text()
    }

    /// Latest usage metadata.
    pub fn usage(&self) -> Option<&Value> {
        self.transcript.usage.as_ref()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn chunk() -> String {
        crate::b64::encode(&[1_u8, 0, 2, 0])
    }

    fn interim(text: &str) -> GeminiLiveServerMessageLike {
        GeminiLiveServerMessageLike { interim_input_transcription: Some(text.to_owned()), ..Default::default() }
    }

    fn segment(text: &str) -> GeminiLiveServerMessageLike {
        GeminiLiveServerMessageLike { input_transcription: Some(text.to_owned()), ..Default::default() }
    }

    #[test]
    fn an_empty_interim_withdraws_the_hypothesis() {
        let mut transcript = GeminiLiveTranscriptAccumulator::new();
        assert!(transcript.consume(interim("um")).changed);
        let withdrawn = transcript.consume(interim(" "));
        assert!(withdrawn.changed);
        assert_eq!(withdrawn.snapshot.tentative, "");
        assert!(!transcript.consume(interim("")).changed);
    }

    #[test]
    fn a_segment_finalized_mid_dictation_does_not_start_the_settle_timer() {
        let mut session = GeminiLiveTranscriptionSession::new();
        assert!(!session.consume(segment("First sentence.")).unwrap().schedule_settle);
        session.begin_finishing().unwrap();
        // Still a hypothesis: ending here would cut off the sentence being finalized.
        assert!(!session.consume(interim("second sen")).unwrap().schedule_settle);
        assert!(session.consume(segment("Second sentence.")).unwrap().schedule_settle);
        assert!(session.consume(interim("and more")).unwrap().schedule_settle);
        assert_eq!(session.settle().as_deref(), Some("First sentence. Second sentence. and more"));
        assert!(session.consume(segment("late")).is_none());
        assert_eq!(session.settle(), None);
    }

    #[test]
    fn audio_is_refused_past_the_limit_while_finalizing_and_after_the_end() {
        let mut full = GeminiLiveTranscriptionSession::with_max_bytes(6);
        assert_eq!(full.accept_audio_chunk(Some(&chunk())).unwrap().len(), 4);
        let limit = "Gemini Live transcription reached the 10-minute limit.";
        assert_eq!(full.accept_audio_chunk(Some(&chunk())).unwrap_err(), limit);
        assert!(!full.settled(), "the failure waits for finish to report it");
        // The socket the wrapper closes on the limit must not replace the reason.
        assert_eq!(
            full.transport_closed("closed unexpectedly"),
            GeminiLiveTranscriptionClose::Failed(limit.to_owned())
        );
        assert_eq!(full.begin_finishing().unwrap_err(), limit);

        let mut finishing = GeminiLiveTranscriptionSession::new();
        finishing.begin_finishing().unwrap();
        assert!(finishing.accept_audio_chunk(Some(&chunk())).unwrap_err().contains("already finalizing"));
        assert!(finishing.begin_finishing().unwrap_err().contains("already finalizing"));

        let mut cancelled = GeminiLiveTranscriptionSession::new();
        cancelled.cancel();
        assert_eq!(cancelled.failure(), Some("Gemini Live transcription was cancelled."));
        assert!(cancelled.accept_audio_chunk(Some(&chunk())).is_err());
        assert_eq!(cancelled.settle(), None);
    }

    #[test]
    fn a_close_while_finalizing_keeps_the_text_already_heard() {
        let mut heard = GeminiLiveTranscriptionSession::new();
        heard.consume(interim("hello")).unwrap();
        heard.begin_finishing().unwrap();
        assert_eq!(heard.transport_closed("closed"), GeminiLiveTranscriptionClose::Settled("hello".to_owned()));
        assert_eq!(heard.transport_closed("closed"), GeminiLiveTranscriptionClose::Ignored);
        assert_eq!(heard.failure(), None);

        let mut silent = GeminiLiveTranscriptionSession::new();
        silent.begin_finishing().unwrap();
        assert_eq!(silent.transport_closed("closed"), GeminiLiveTranscriptionClose::Failed("closed".to_owned()));
        assert!(silent.settled());

        let mut recording = GeminiLiveTranscriptionSession::new();
        recording.consume(interim("hello")).unwrap();
        assert_eq!(recording.transport_closed("closed"), GeminiLiveTranscriptionClose::Failed("closed".to_owned()));
        assert!(!recording.settled(), "finish reports the failure");
    }

    type Listener = Box<dyn FnOnce() + Send>;

    /// An owner that keeps its listener, like a renderer document that outlives the connect.
    #[derive(Default)]
    struct Owner {
        listener: Arc<Mutex<Option<Listener>>>,
    }

    impl InvalidatableOwner for Owner {
        fn is_destroyed(&self) -> bool {
            false
        }
        fn on_invalidated(&self, listener: Box<dyn FnOnce() + Send>) -> Box<dyn FnOnce() + Send> {
            *self.listener.lock().unwrap() = Some(listener);
            let listener = Arc::clone(&self.listener);
            Box::new(move || *listener.lock().unwrap() = None)
        }
    }

    #[test]
    fn a_later_invalidation_cancels_the_session_once_and_release_unsubscribes() {
        let cancels = Arc::new(AtomicUsize::new(0));
        let bind = |owner: &Owner, record: &SharedBindingRecord| {
            let cancels = Arc::clone(&cancels);
            bind_owner_invalidation(
                record,
                owner,
                || {},
                move || {
                    cancels.fetch_add(1, Ordering::SeqCst);
                },
            )
        };
        let (owner, record) = (Owner::default(), SharedBindingRecord::default());
        assert!(bind(&owner, &record));
        assert_eq!(cancels.load(Ordering::SeqCst), 0);
        let invalidate = owner.listener.lock().unwrap().take().expect("subscribed");
        invalidate();
        assert_eq!(cancels.load(Ordering::SeqCst), 1);

        let (owner, record) = (Owner::default(), SharedBindingRecord::default());
        assert!(bind(&owner, &record));
        record.lock().unwrap().release();
        assert!(owner.listener.lock().unwrap().is_none(), "a finished session must stop listening");
        assert_eq!(cancels.load(Ordering::SeqCst), 1);
    }
}
