//! Gemini Live transcription for the composer and the dictation pill
//! (`main/services/gemini-live-transcription.ts` and the sending half of
//! `renderer/lib/live-pcm-capture.ts`).
//!
//! The state of one session (transcript, finalization gate, limits) is
//! [`GeminiLiveTranscriptionSession`]. This module owns what surrounds it: the socket, the
//! connect, finalize and settle timers, and the binding that ends a session with its window.
//! The socket reports over a channel; [`GeminiLiveTranscriptionManager::poll`] applies what it
//! said on the UI thread, so a session changes in one place only.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_json::{Value, json};
use aiden_limits::usage_store::UsageRequestStatus;
use aiden_live::gemini_live::owned_sdk_connector::{
    OwnedGoogleGenAiConnectorOptions, create_owned_google_genai_connector,
};
use aiden_live::gemini_live::protocol::{
    GeminiLiveConnector, GeminiLiveWireSession, LiveConnectConfig, LiveConnectParams, LiveWireCallbacks,
};
use aiden_live::gemini_live::transcription_core::{
    GEMINI_LIVE_TRANSCRIPTION_FINAL_SETTLE_MS, GEMINI_LIVE_TRANSCRIPTION_FINALIZE_TIMEOUT_MS,
    GEMINI_LIVE_TRANSCRIPTION_STARTUP_TIMEOUT_MS, GeminiLiveServerMessageLike, GeminiLiveTranscriptSnapshot,
    GeminiLiveTranscriptionClose, GeminiLiveTranscriptionSession, InvalidatableOwner, OwnerBindingRecord,
    SharedBindingRecord, bind_owner_invalidation,
};
use aiden_live::signal::AbortController;
use aiden_voice::transcription::GEMINI_LIVE_TRANSCRIPTION_MODEL;

use crate::voice_usage::VoiceUsage;

/// 100 ms of 16 kHz PCM16 (`TARGET_CHUNK_SAMPLES`).
const CHUNK_BYTES: usize = 1_600 * 2;

/// Makes the connector for one API key. Tests point it at a loopback server.
pub type LiveTranscriptionConnector = Arc<dyn Fn(String) -> GeminiLiveConnector + Send + Sync>;

/// Which surface dictates. Each is its own document in React, and starting again in one replaces
/// that one's session (`activeByOwner`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveTranscriptionSurface {
    /// The composer's microphone.
    Composer,
    /// The global dictation pill.
    Pill,
}

/// What a new session needs.
pub struct LiveTranscriptionStart {
    /// The dictation's id.
    pub id: String,
    /// Where it was started.
    pub surface: LiveTranscriptionSurface,
    /// The Google API key.
    pub api_key: String,
    /// `cloudLanguageHint` of the saved voice language.
    pub language: Option<String>,
    /// Counts the session once it ends.
    pub usage: VoiceUsage,
}

/// A session that ended after it was asked to finish.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveTranscriptionFinished {
    /// The dictation's id.
    pub id: String,
    /// The transcript, or why there is none.
    pub result: Result<String, String>,
    /// Words Gemini had already finalized; they outlive a failed ending.
    pub committed: String,
}

/// What changed since the last poll.
#[derive(Default)]
pub struct LiveTranscriptionPoll {
    /// Words heard so far, per dictation.
    pub snapshots: Vec<(String, GeminiLiveTranscriptSnapshot)>,
    /// Dictations that ended.
    pub finished: Vec<LiveTranscriptionFinished>,
}

enum WireEvent {
    Opened(Arc<dyn GeminiLiveWireSession>),
    Message(Value),
    Failed(&'static str),
    Closed,
}

struct Record {
    surface: LiveTranscriptionSurface,
    session: GeminiLiveTranscriptionSession,
    binding: SharedBindingRecord,
    connecting: AbortController,
    events: Receiver<WireEvent>,
    wire: Option<Arc<dyn GeminiLiveWireSession>>,
    /// PCM16 not sent yet: the rest of a chunk, and everything said before the socket opened.
    pending: Vec<u8>,
    /// The recording ended; `audioStreamEnd` follows the last chunk.
    finish_requested: bool,
    startup_deadline: Option<u64>,
    finalize_deadline: Option<u64>,
    settle_deadline: Option<u64>,
    /// Taken by the one outcome that is counted: a session is one request.
    usage: Option<VoiceUsage>,
}

impl Record {
    /// `recordTranscription`, at most once per session. A cancelled session is not counted.
    fn count(&mut self, status: UsageRequestStatus) {
        if let Some(usage) = self.usage.take() {
            let reported = (status == UsageRequestStatus::Completed).then(|| self.session.usage().cloned()).flatten();
            usage.live_ended(status, reported);
        }
    }

    /// `cleanup`: leaves the owner and closes the socket.
    fn release(&mut self) {
        self.connecting.abort();
        if let Some(wire) = self.wire.take() {
            wire.close();
        }
        let mut binding = lock(&self.binding);
        binding.settled = true;
        binding.release();
    }

    /// `onFailure`: ends a finishing session; a recording keeps going without its socket.
    fn fail(&mut self, message: &str) {
        self.session.fail(message);
        // A session that never opened has failed for good; one that did is counted when the
        // dictation finishes.
        if self.startup_deadline.take().is_some() {
            self.count(UsageRequestStatus::Failed);
        }
        self.connecting.abort();
        if let Some(wire) = self.wire.take() {
            wire.close();
        }
    }

    fn send_pending(&mut self) {
        let Some(wire) = self.wire.clone() else { return };
        if self.session.failure().is_some() || self.session.finishing() {
            return;
        }
        while self.pending.len() >= CHUNK_BYTES || (self.finish_requested && !self.pending.is_empty()) {
            let chunk: Vec<u8> = self.pending.drain(..self.pending.len().min(CHUNK_BYTES)).collect();
            let encoded = aiden_live::live_pcm_capture::bytes_to_base64(&chunk);
            let sent = self.session.accept_audio_chunk(Some(&encoded)).and_then(|_| {
                wire.send_realtime_input(&json!({ "audio": { "data": encoded, "mimeType": "audio/pcm;rate=16000" } }))
            });
            if let Err(message) = sent {
                self.fail(&message);
                return;
            }
        }
    }

    /// `finish`: tells Gemini the audio is over and starts the finalize timer.
    fn begin_finishing(&mut self, now_ms: u64) {
        if !self.finish_requested || self.session.finishing() || self.session.failure().is_some() {
            return;
        }
        let Some(wire) = self.wire.clone() else { return };
        if self.session.begin_finishing().is_err() {
            return;
        }
        self.finalize_deadline = Some(now_ms.saturating_add(GEMINI_LIVE_TRANSCRIPTION_FINALIZE_TIMEOUT_MS));
        if let Err(message) = wire.send_realtime_input(&json!({ "audioStreamEnd": true })) {
            self.fail(&message);
        }
    }

    /// Applies what the socket reported and the timers that are due; the result once it ended.
    fn step(&mut self, now_ms: u64) -> (bool, Option<Result<String, String>>) {
        let due = |deadline: Option<u64>| deadline.is_some_and(|at| now_ms >= at);
        let mut changed = false;
        while let Ok(event) = self.events.try_recv() {
            match event {
                WireEvent::Opened(wire) => {
                    self.startup_deadline = None;
                    if self.session.failure().is_some() {
                        wire.close();
                    } else {
                        self.wire = Some(wire);
                    }
                }
                WireEvent::Message(message) => {
                    let Some(update) = self.session.consume(server_message(&message)) else { continue };
                    changed |= update.transcript.changed;
                    if update.schedule_settle {
                        self.settle_deadline = Some(now_ms.saturating_add(GEMINI_LIVE_TRANSCRIPTION_FINAL_SETTLE_MS));
                    }
                }
                // The owned socket reports an error and then the close it caused. While
                // finishing, words already heard are the result either way.
                WireEvent::Closed | WireEvent::Failed(_) => {
                    let message = match event {
                        WireEvent::Failed(message) => message,
                        _ => "Gemini Live transcription closed unexpectedly.",
                    };
                    if let GeminiLiveTranscriptionClose::Settled(text) = self.session.transport_closed(message) {
                        return (changed, Some(Ok(text)));
                    }
                    self.fail(message);
                }
            }
        }
        if due(self.startup_deadline) {
            self.fail("Gemini Live transcription timed out while connecting.");
        }
        self.send_pending();
        self.begin_finishing(now_ms);
        if due(self.settle_deadline)
            && let Some(text) = self.session.settle()
        {
            return (changed, Some(Ok(text)));
        }
        if due(self.finalize_deadline) {
            self.fail("Gemini Live transcription timed out while finalizing.");
        }
        let ended = self.session.failure().filter(|_| self.finish_requested).map(|failure| Err(failure.to_owned()));
        (changed, ended)
    }
}

type Records = Arc<Mutex<HashMap<String, Record>>>;

/// Runs the Live transcription sessions of this app (`GeminiLiveTranscriptionManager`).
pub struct GeminiLiveTranscriptionManager {
    records: Records,
    connector: LiveTranscriptionConnector,
}

impl Default for GeminiLiveTranscriptionManager {
    fn default() -> Self {
        Self { records: Records::default(), connector: google_connector() }
    }
}

/// Connects to Google itself.
pub(super) fn google_connector() -> LiveTranscriptionConnector {
    Arc::new(|api_key| {
        create_owned_google_genai_connector(OwnedGoogleGenAiConnectorOptions {
            api_key,
            api_version: String::new(),
            base_url: String::new(),
        })
    })
}

impl GeminiLiveTranscriptionManager {
    /// Replaces how sessions connect.
    pub fn set_connector(&mut self, connector: LiveTranscriptionConnector) {
        self.connector = connector;
    }

    /// Opens a session bound to `owner`, replacing the surface's previous one. Audio pushed
    /// before the socket opens waits for it. `false` when `owner` is already gone.
    pub fn start(&self, start: LiveTranscriptionStart, owner: &dyn InvalidatableOwner, now_ms: u64) -> bool {
        let LiveTranscriptionStart { id, surface, api_key, language, usage } = start;
        let replaced: Vec<String> =
            lock(&self.records).iter().filter(|(_, r)| r.surface == surface).map(|(id, _)| id.clone()).collect();
        for previous in replaced {
            self.cancel(&previous);
        }
        let (tx, events) = channel();
        let connecting = AbortController::new();
        let params = connect_params(language, &connecting, &tx);
        let binding: SharedBindingRecord = Arc::new(Mutex::new(OwnerBindingRecord::default()));
        let record = Record {
            surface,
            session: GeminiLiveTranscriptionSession::new(),
            binding: Arc::clone(&binding),
            connecting,
            events,
            wire: None,
            pending: Vec::new(),
            finish_requested: false,
            startup_deadline: Some(now_ms.saturating_add(GEMINI_LIVE_TRANSCRIPTION_STARTUP_TIMEOUT_MS)),
            finalize_deadline: None,
            settle_deadline: None,
            usage: Some(usage),
        };
        let records = Arc::clone(&self.records);
        let cancelled = Arc::clone(&self.records);
        let cancelled_id = id.clone();
        let bound = bind_owner_invalidation(
            &binding,
            owner,
            move || {
                lock(&records).insert(id, record);
            },
            move || cancel_record(&cancelled, &cancelled_id),
        );
        if bound {
            let connect = (self.connector)(api_key);
            super::spawn_detached(async move {
                let event = match connect(params).await {
                    Ok(wire) => WireEvent::Opened(wire),
                    Err(_) => WireEvent::Failed("Gemini Live transcription failed."),
                };
                // A dictation cancelled meanwhile has no receiver: close the late socket.
                if let Err(unheard) = tx.send(event)
                    && let WireEvent::Opened(wire) = unheard.0
                {
                    wire.close();
                }
            });
        }
        bound
    }

    /// Adds microphone audio; it goes out on the next [`Self::poll`].
    pub fn push(&self, id: &str, samples: &[i16]) {
        if let Some(record) = lock(&self.records).get_mut(id)
            && record.session.failure().is_none()
            && !record.finish_requested
        {
            record.pending.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
        }
    }

    /// The recording ended: send what is left and wait for the last words.
    pub fn finish(&self, id: &str) {
        if let Some(record) = lock(&self.records).get_mut(id) {
            record.finish_requested = true;
        }
    }

    /// Ends a session without a result.
    pub fn cancel(&self, id: &str) {
        cancel_record(&self.records, id);
    }

    /// Applies socket events and timers.
    pub fn poll(&self, now_ms: u64) -> LiveTranscriptionPoll {
        let mut out = LiveTranscriptionPoll::default();
        let mut ended = Vec::new();
        {
            let mut records = lock(&self.records);
            for (id, record) in records.iter_mut() {
                let (changed, result) = record.step(now_ms);
                if changed {
                    out.snapshots.push((id.clone(), record.session.snapshot()));
                }
                if let Some(result) = result {
                    record.count(if result.is_ok() {
                        UsageRequestStatus::Completed
                    } else {
                        UsageRequestStatus::Failed
                    });
                    let committed = record.session.snapshot().committed;
                    out.finished.push(LiveTranscriptionFinished { id: id.clone(), result, committed });
                }
            }
            for finished in &out.finished {
                ended.extend(records.remove(&finished.id));
            }
        }
        // Outside the lock: leaving the owner may run its listeners.
        for mut record in ended {
            record.release();
        }
        out
    }

    /// Whether this dictation's session is still running.
    #[must_use]
    pub fn is_open(&self, id: &str) -> bool {
        lock(&self.records).contains_key(id)
    }

    /// Open sessions.
    #[must_use]
    pub fn active_count(&self) -> usize {
        lock(&self.records).len()
    }
}

impl Drop for GeminiLiveTranscriptionManager {
    /// `dispose`.
    fn drop(&mut self) {
        let records: Vec<Record> = lock(&self.records).drain().map(|(_, record)| record).collect();
        for mut record in records {
            record.release();
        }
    }
}

fn cancel_record(records: &Records, id: &str) {
    // Taken out first: releasing the owner must not run while the map is locked.
    let record = lock(records).remove(id);
    if let Some(mut record) = record {
        record.session.cancel();
        record.release();
    }
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `ai.live.connect({ model, config, callbacks })`.
fn connect_params(
    language: Option<String>,
    connecting: &AbortController,
    events: &Sender<WireEvent>,
) -> LiveConnectParams {
    // Every send is best effort: a cancelled dictation no longer listens.
    let (on_message, on_error, on_close) = (events.clone(), events.clone(), events.clone());
    LiveConnectParams {
        model: GEMINI_LIVE_TRANSCRIPTION_MODEL.to_owned(),
        callbacks: LiveWireCallbacks {
            on_open: Arc::new(|| {}),
            on_message: Arc::new(move |message| drop(on_message.send(WireEvent::Message(message)))),
            on_error: Arc::new(move |_| drop(on_error.send(WireEvent::Failed("Gemini Live transcription failed.")))),
            on_close: Arc::new(move |_, _, _| drop(on_close.send(WireEvent::Closed))),
        },
        config: LiveConnectConfig {
            abort_signal: connecting.signal(),
            response_modalities: vec!["TEXT".to_owned()],
            input_audio_transcription: json!({
                "languageCodes": language.into_iter().collect::<Vec<String>>(),
                "mode": "VERBATIM",
            }),
            // `null` is an unset message in proto3 JSON: a dictation wants none of these.
            output_audio_transcription: Value::Null,
            context_window_compression: Value::Null,
            session_resumption: Value::Null,
            speech_config: None,
            thinking_config: None,
            system_instruction: None,
            history_config: None,
            tools: None,
        },
    }
}

fn server_message(message: &Value) -> GeminiLiveServerMessageLike {
    let content = message.get("serverContent");
    let text = |field: &str| {
        content.and_then(|c| c.get(field)).and_then(|t| t.get("text")).and_then(Value::as_str).map(str::to_owned)
    };
    GeminiLiveServerMessageLike {
        interim_input_transcription: text("interimInputTranscription"),
        input_transcription: text("inputTranscription"),
        turn_complete: content.and_then(|c| c.get("turnComplete")).and_then(Value::as_bool) == Some(true),
        usage_metadata: message.get("usageMetadata").cloned(),
    }
}
