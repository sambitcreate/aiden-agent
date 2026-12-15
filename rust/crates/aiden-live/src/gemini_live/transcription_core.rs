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
}

/// An owner that can be invalidated.
pub trait InvalidatableOwner {
    /// Whether the owner is destroyed.
    fn is_destroyed(&self) -> bool;
    /// Subscribes to invalidation; returns a remover.
    fn on_invalidated(&self, listener: Box<dyn FnOnce() + Send>) -> Box<dyn FnOnce() + Send>;
}

/// Publish before subscribing because `onInvalidated` may revoke synchronously.
pub fn bind_owner_invalidation(
    mut record: OwnerBindingRecord,
    owner: &dyn InvalidatableOwner,
    publish: impl FnOnce() + Send,
    cancel: impl FnOnce() + Send,
) -> (OwnerBindingRecord, bool) {
    publish();
    let remove = owner.on_invalidated(Box::new(|| {}));
    if record.settled || owner.is_destroyed() {
        remove();
        cancel();
        return (record, false);
    }
    record.set_remove(|| {});
    (record, true)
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
            let trimmed = interim.trim();
            if !trimmed.is_empty() && trimmed != self.tentative {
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

/// Helper closure wrapper alias for tests using shared owner records.
pub type SharedBindingRecord = Arc<Mutex<OwnerBindingRecord>>;
