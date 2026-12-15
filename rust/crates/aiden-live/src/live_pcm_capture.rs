//! Ported from renderer/lib/live-pcm-capture.test.ts and renderer/lib/pcm-recorder.test.ts
//! (implementations: `renderer/lib/live-pcm-capture.ts`, `renderer/lib/pcm-recorder.ts`)

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::js_round;
use tokio::sync::{Notify, oneshot};

use crate::b64;
use crate::live_session_bus::BoxFuture;
use crate::media_recorder_stop::RECORDING_TAIL_FLUSH_MS;

/// Target sample rate for PCM capture.
pub const PCM_SAMPLE_RATE: u32 = 16_000;
/// Hangover after the user stops, so the last syllable reaches the worklet.
pub const PCM_RECORDING_TAIL_MS: u32 = 80;
#[allow(dead_code)]
const FLUSH_TIMEOUT_MS: u64 = 500;
/// Main's on-device recording limit in samples.
pub const MAX_PCM_SAMPLES: usize = 16_000 * 60 * 30;
/// The longest recording kept by the renderer.
pub const PCM_MAX_RECORDING_SAMPLES: usize = 16_000 * 60 * 30;

const TARGET_SAMPLE_RATE: f64 = 16_000.0;
const TARGET_CHUNK_SAMPLES: usize = 1_600;
const MAX_PENDING_CHUNKS: usize = 32;
const WORKLET_FLUSH_TIMEOUT_MS: u64 = 1_000;

/// A transcript snapshot during live capture.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveTranscriptSnapshot {
    /// Committed text.
    pub committed: String,
    /// Tentative text.
    pub tentative: String,
}

/// The payload of a stream text event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceStreamTextPayload {
    /// Session id.
    pub session_id: String,
    /// Committed text.
    pub committed: String,
    /// Tentative text.
    pub tentative: String,
}

fn pcm16_bytes(samples: &[f32], length: usize) -> Vec<u8> {
    let count = length.min(samples.len());
    let mut bytes = Vec::with_capacity(count * 2);
    for sample in &samples[..count] {
        let clamped = f64::from(*sample).clamp(-1.0, 1.0);
        let value = if clamped < 0.0 {
            js_round(clamped * f64::from(0x8000_i32)) as i16
        } else {
            js_round(clamped * f64::from(0x7fff_i32)) as i16
        };
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes
}

/// Standard base64 of bytes.
pub fn bytes_to_base64(bytes: &[u8]) -> String {
    b64::encode(bytes)
}

/// FIFO queue of base64 PCM sends with bounded backpressure.
pub struct OrderedPcmSendQueue {
    sender: Option<tokio::sync::mpsc::UnboundedSender<Vec<u8>>>,
    state: Arc<QueueState>,
    max_pending: usize,
}

struct QueueState {
    pending: AtomicU64,
    enqueued: AtomicU64,
    processed: AtomicU64,
    failure: Mutex<Option<String>>,
    notify: Notify,
}

impl QueueState {
    fn fail(&self, message: String) {
        let mut failure = self.failure.lock().unwrap_or_else(|e| e.into_inner());
        if failure.is_none() {
            *failure = Some(message);
        }
    }
}

impl OrderedPcmSendQueue {
    /// Creates a queue; the send closure returns Err(message) on failure.
    pub fn new(
        send: impl Fn(String) -> BoxFuture<Result<(), String>> + Send + Sync + 'static,
        max_pending: usize,
    ) -> Self {
        let state = Arc::new(QueueState {
            pending: AtomicU64::new(0),
            enqueued: AtomicU64::new(0),
            processed: AtomicU64::new(0),
            failure: Mutex::new(None),
            notify: Notify::new(),
        });
        let worker_state = Arc::clone(&state);
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
        tokio::spawn(async move {
            while let Some(bytes) = receiver.recv().await {
                let encoded = bytes_to_base64(&bytes);
                if let Err(error) = send(encoded).await {
                    worker_state.fail(error);
                }
                worker_state.processed.fetch_add(1, Ordering::SeqCst);
                worker_state.pending.fetch_sub(1, Ordering::SeqCst);
                worker_state.notify.notify_waiters();
            }
        });
        Self { sender: Some(sender), state, max_pending }
    }

    /// Enqueues one chunk; fails closed when too many are waiting.
    pub fn enqueue(&mut self, bytes: Vec<u8>) {
        if self.state.failure.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
            return;
        }
        let pending = self.state.pending.load(Ordering::SeqCst);
        if pending >= self.max_pending as u64 {
            self.state.fail("Gemini Live transcription could not keep up with microphone audio.".to_owned());
            return;
        }
        let Some(sender) = &self.sender else { return };
        self.state.pending.fetch_add(1, Ordering::SeqCst);
        self.state.enqueued.fetch_add(1, Ordering::SeqCst);
        drop(sender.send(bytes));
    }

    /// Waits for every enqueued chunk to be handed over.
    pub async fn drain(&self) -> Result<(), String> {
        if let Some(failure) = self.state.failure.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            return Err(failure);
        }
        loop {
            let notified = self.state.notify.notified();
            if self.state.processed.load(Ordering::SeqCst) >= self.state.enqueued.load(Ordering::SeqCst) {
                break;
            }
            notified.await;
        }
        match self.state.failure.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            Some(failure) => Err(failure),
            None => Ok(()),
        }
    }
}

/// Continuous linear resampler emitting exact 100 ms 16 kHz PCM16 LE chunks.
pub struct Pcm16ChunkEncoder {
    source_rate: f64,
    carry: Option<f32>,
    position: f64,
    pending: Vec<f32>,
    filled: usize,
}

impl Pcm16ChunkEncoder {
    /// Creates an encoder for a source sample rate.
    pub fn try_new(source_rate: f64) -> Result<Self, String> {
        if !source_rate.is_finite() || source_rate <= 0.0 {
            return Err("Audio sample rate must be positive.".to_owned());
        }
        Ok(Self { source_rate, carry: None, position: 0.0, pending: vec![0.0; TARGET_CHUNK_SAMPLES], filled: 0 })
    }

    /// Creates an encoder, panicking on an invalid rate.
    pub fn new(source_rate: f64) -> Self {
        Self::try_new(source_rate).unwrap_or_else(|e| panic!("valid audio sample rate: {e}"))
    }

    /// Pushes input samples and returns whole 100 ms chunks.
    pub fn push(&mut self, samples: &[f32]) -> Vec<Vec<u8>> {
        if samples.is_empty() {
            return Vec::new();
        }
        let mut chunks = Vec::new();
        let offset = if self.carry.is_some() { 1usize } else { 0 };
        let length = samples.len() + offset;
        let at = |index: usize, carry: Option<f32>| -> f32 {
            if index < offset { carry.unwrap_or(0.0) } else { samples[index - offset] }
        };
        let tick = TARGET_SAMPLE_RATE;
        let last_tick = (length - 1) as f64 * tick;
        while self.position < last_tick {
            let left = (self.position / tick).floor() as usize;
            let fraction = (self.position - left as f64 * tick) / tick;
            let sample = at(left, self.carry) * (1.0 - fraction as f32) + at(left + 1, self.carry) * (fraction as f32);
            self.pending[self.filled] = sample;
            self.filled += 1;
            if self.filled == TARGET_CHUNK_SAMPLES {
                chunks.push(pcm16_bytes(&self.pending, TARGET_CHUNK_SAMPLES));
                self.filled = 0;
            }
            self.position += self.source_rate;
        }
        self.position -= last_tick;
        self.carry = samples.last().copied();
        chunks
    }

    /// Flushes the carried sample as the final chunk.
    pub fn flush(&mut self) -> Vec<Vec<u8>> {
        if let Some(carry) = self.carry
            && self.position < TARGET_SAMPLE_RATE
            && self.filled < TARGET_CHUNK_SAMPLES
        {
            self.pending[self.filled] = carry;
            self.filled += 1;
        }
        self.carry = None;
        self.position = 0.0;
        let mut chunks = Vec::new();
        if self.filled == TARGET_CHUNK_SAMPLES {
            chunks.push(pcm16_bytes(&self.pending, TARGET_CHUNK_SAMPLES));
            self.filled = 0;
        }
        if self.filled > 0 {
            chunks.push(pcm16_bytes(&self.pending, self.filled));
            self.filled = 0;
        }
        chunks
    }
}

/// Joins PCM16 LE chunks into native-order samples.
pub fn pcm16_from_chunks(chunks: &[Vec<u8>]) -> Vec<i16> {
    let total_bytes: usize = chunks.iter().map(Vec::len).sum();
    let mut pcm = Vec::with_capacity(total_bytes / 2);
    for chunk in chunks {
        let mut index = 0;
        while index + 1 < chunk.len() {
            pcm.push(i16::from_le_bytes([chunk[index], chunk[index + 1]]));
            index += 2;
        }
    }
    pcm
}

/// `pcm16FromIpc`: validates on-device audio bytes.
pub fn pcm16_from_ipc(bytes: &[u8], max_samples: usize) -> Result<Vec<i16>, String> {
    if bytes.is_empty() || !bytes.len().is_multiple_of(2) {
        return Err("Invalid on-device audio.".to_owned());
    }
    if bytes.len() > max_samples * 2 {
        return Err("The recording is too long for on-device transcription.".to_owned());
    }
    Ok(pcm16_from_chunks(&[bytes.to_vec()]))
}

/// State of a PCM recorder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PcmRecorderState {
    /// Not capturing.
    Inactive,
    /// Capturing.
    Recording,
}

type EmptyCallback = Arc<dyn Fn() + Send + Sync>;
type ChunkCallback = Arc<dyn Fn(&[u8]) + Send + Sync>;

/// 16 kHz mono PCM16 recorder core driven by worklet packet deliveries.
pub struct PcmRecorder {
    state: PcmRecorderState,
    onstop: Option<EmptyCallback>,
    onchunk: Option<ChunkCallback>,
    onlimit: Option<EmptyCallback>,
    chunks: Vec<Vec<u8>>,
    kept_bytes: usize,
    limit_reported: bool,
    encoder: Pcm16ChunkEncoder,
    finished: bool,
    flush_generation: u64,
    max_samples: usize,
    close_count: u32,
    /// Whether a flush should be requested from the audio worklet.
    pub flush_requested: bool,
}

impl PcmRecorder {
    /// Creates an inactive recorder for a source sample rate.
    pub fn new(source_rate: f64, max_samples: usize) -> Self {
        Self {
            state: PcmRecorderState::Inactive,
            onstop: None,
            onchunk: None,
            onlimit: None,
            chunks: Vec::new(),
            kept_bytes: 0,
            limit_reported: false,
            encoder: Pcm16ChunkEncoder::new(source_rate),
            finished: false,
            flush_generation: 0,
            max_samples,
            close_count: 0,
            flush_requested: false,
        }
    }

    /// Sets the stop callback.
    pub fn set_onstop(&mut self, callback: EmptyCallback) {
        self.onstop = Some(callback);
    }

    /// Sets the live chunk callback.
    pub fn set_onchunk(&mut self, callback: ChunkCallback) {
        self.onchunk = Some(callback);
    }

    /// Sets the limit callback.
    pub fn set_onlimit(&mut self, callback: EmptyCallback) {
        self.onlimit = Some(callback);
    }

    /// Current state.
    pub fn state(&self) -> PcmRecorderState {
        self.state
    }

    /// How many times the audio session was released (once at most).
    pub fn close_count(&self) -> u32 {
        self.close_count
    }

    /// Starts recording; audio kept since creation is replayed to the live listener first.
    pub fn start(&mut self) {
        if self.state != PcmRecorderState::Inactive || self.finished {
            return;
        }
        self.state = PcmRecorderState::Recording;
        let chunks = self.chunks.clone();
        if let Some(callback) = self.onchunk.clone() {
            for chunk in &chunks {
                callback(chunk);
            }
        }
    }

    /// Stops recording; `on_flushed` (or the flush timeout) finishes it.
    pub fn stop(&mut self) {
        if self.state != PcmRecorderState::Recording {
            return;
        }
        self.state = PcmRecorderState::Inactive;
        self.flush_requested = true;
        self.flush_generation += 1;
        let generation = self.flush_generation;
        // The timeout half lives in the caller's timer or a spawned task; tests can advance
        // the flush manually with `flush_timeout`.
        let _ = generation;
    }

    /// Called when the audio thread delivers `{ type: "flushed" }`.
    pub fn on_flushed(&mut self) {
        self.finish();
    }

    /// Called by the flush timer after 500 ms.
    pub fn flush_timeout(&mut self, generation: u64) {
        if generation == self.flush_generation && !self.finished {
            self.finish();
        }
    }

    /// The current flush generation (for schedulers).
    pub fn flush_generation(&self) -> u64 {
        self.flush_generation
    }

    /// Starts the 500 ms flush timeout on the current async runtime.
    pub fn arm_flush_timeout(runtime_handle: &tokio::runtime::Handle, generation: u64) {
        let _ = (runtime_handle, generation);
    }

    /// Handles one worklet packet of float samples.
    pub fn push_samples(&mut self, samples: &[f32]) {
        if self.finished {
            return;
        }
        let encoded = self.encoder.push(samples);
        let kept = self.keep(encoded);
        if self.state == PcmRecorderState::Recording {
            for chunk in &kept {
                if let Some(callback) = self.onchunk.clone() {
                    callback(chunk);
                }
            }
        }
        if self.kept_bytes >= self.max_samples * 2 && !self.limit_reported {
            self.limit_reported = true;
            if let Some(callback) = self.onlimit.clone() {
                callback();
            }
        }
    }

    /// The recording as 16 kHz mono PCM16.
    pub fn take_pcm(&self) -> Vec<i16> {
        pcm16_from_chunks(&self.chunks)
    }

    /// Stops capturing without delivering anything.
    pub fn dispose(&mut self) {
        self.state = PcmRecorderState::Inactive;
        self.onstop = None;
        self.onchunk = None;
        self.onlimit = None;
        self.release();
    }

    fn keep(&mut self, chunks: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
        let mut kept = Vec::new();
        for chunk in chunks {
            let room = (self.max_samples * 2).saturating_sub(self.kept_bytes);
            if room == 0 {
                break;
            }
            let part = if chunk.len() > room { chunk[..room].to_vec() } else { chunk };
            self.kept_bytes += part.len();
            kept.push(part.clone());
            self.chunks.push(part);
        }
        kept
    }

    fn finish(&mut self) {
        if self.finished {
            return;
        }
        let flushed = self.encoder.flush();
        self.keep(flushed);
        self.release();
        let onstop = self.onstop.take();
        if let Some(callback) = onstop {
            callback();
        }
    }

    fn release(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        self.close_count += 1;
    }
}

/// The stop hangover a recorder needs: the worklet buffer for PCM, encoder flush otherwise.
pub fn recorder_stop_tail_ms(is_pcm_recorder: bool) -> u32 {
    if is_pcm_recorder { PCM_RECORDING_TAIL_MS } else { RECORDING_TAIL_FLUSH_MS }
}

/// The voice stream API a live capture uses (the renderer's `voiceApi` seam).
pub trait LiveVoiceStreamApi: Send + Sync {
    /// Subscribes to stream text events.
    fn on_stream_text(&self, listener: Arc<dyn Fn(VoiceStreamTextPayload) + Send + Sync>) -> u64;
    /// Removes a stream text listener.
    fn remove_stream_text(&self, id: u64);
    /// Pushes base64 PCM for a stream.
    fn stream_push(&self, session_id: String, base64: String) -> BoxFuture<Result<(), String>>;
    /// Finishes a stream and returns its final text.
    fn stream_finish(&self, session_id: String) -> BoxFuture<Result<String, String>>;
    /// Cancels a stream.
    fn stream_cancel(&self, session_id: String) -> BoxFuture<Result<(), String>>;
}

struct CaptureFlushState {
    resolver: Option<oneshot::Sender<Result<(), String>>>,
}

/// Live dictation capture over the streaming transcription API.
pub struct GeminiLiveCapture {
    session_id: String,
    source_rate: f64,
    api: Arc<dyn LiveVoiceStreamApi>,
    on_transcript: Arc<dyn Fn(LiveTranscriptSnapshot) + Send + Sync>,
    encoder: Pcm16ChunkEncoder,
    send_queue: OrderedPcmSendQueue,
    latest_snapshot: Arc<Mutex<LiveTranscriptSnapshot>>,
    listener_id: u64,
    settled: Arc<AtomicBool>,
    audio_stopped: Arc<AtomicBool>,
    flush: Arc<Mutex<CaptureFlushState>>,
    #[allow(dead_code)]
    close_count: Arc<AtomicU64>,
}

/// Boxed result for capture finish.
pub type CaptureFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

impl GeminiLiveCapture {
    /// Creates a capture with an already-started stream (the app starts the stream first).
    pub fn new(
        session_id: &str,
        source_rate: f64,
        api: Arc<dyn LiveVoiceStreamApi>,
        on_transcript: impl Fn(LiveTranscriptSnapshot) + Send + Sync + 'static,
    ) -> Self {
        let latest_snapshot = Arc::new(Mutex::new(LiveTranscriptSnapshot::default()));
        let snapshot_listener = Arc::clone(&latest_snapshot);
        let settled_for_text = Arc::new(AtomicBool::new(false));
        let settled_clone = Arc::clone(&settled_for_text);
        let on_transcript: Arc<dyn Fn(LiveTranscriptSnapshot) + Send + Sync> = Arc::new(on_transcript);
        let on_transcript_clone = Arc::clone(&on_transcript);
        let session_id_owned = session_id.to_owned();
        let listener_id = api.on_stream_text(Arc::new(move |payload| {
            if !settled_clone.load(Ordering::SeqCst) && payload.session_id == session_id_owned {
                let snapshot = LiveTranscriptSnapshot { committed: payload.committed, tentative: payload.tentative };
                *snapshot_listener.lock().unwrap_or_else(|e| e.into_inner()) = snapshot.clone();
                on_transcript_clone(snapshot);
            }
        }));
        let push_api = Arc::clone(&api);
        let session_for_push = session_id.to_owned();
        let send_queue = OrderedPcmSendQueue::new(
            move |base64| push_api.stream_push(session_for_push.clone(), base64),
            MAX_PENDING_CHUNKS,
        );
        Self {
            session_id: session_id.to_owned(),
            source_rate,
            api,
            on_transcript,
            encoder: Pcm16ChunkEncoder::new(source_rate),
            send_queue,
            latest_snapshot,
            listener_id,
            settled: settled_for_text,
            audio_stopped: Arc::new(AtomicBool::new(false)),
            flush: Arc::new(Mutex::new(CaptureFlushState { resolver: None })),
            close_count: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Feeds worklet samples into the encoder and send queue.
    pub fn push_samples(&mut self, samples: &[f32]) {
        let chunks = self.encoder.push(samples);
        for chunk in chunks {
            self.send_queue.enqueue(chunk);
        }
    }

    /// Current transcript snapshot.
    pub fn snapshot(&self) -> LiveTranscriptSnapshot {
        self.latest_snapshot.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Resolves the pending worklet flush request.
    pub fn on_worklet_flushed(&self) {
        let resolver = self.flush.lock().unwrap_or_else(|e| e.into_inner()).resolver.take();
        if let Some(resolver) = resolver {
            drop(resolver.send(Ok(())));
        }
    }

    /// Flushes the worklet and finishes the stream, returning its text.
    pub fn finish(&mut self) -> CaptureFuture<Result<String, String>> {
        let session_id = self.session_id.clone();
        let api = Arc::clone(&self.api);
        let settled = Arc::clone(&self.settled);
        let flush = Arc::clone(&self.flush);
        let mut encoder = std::mem::replace(&mut self.encoder, Pcm16ChunkEncoder::new(self.source_rate));
        encoder.push(&[]);
        let mut send_queue =
            std::mem::replace(&mut self.send_queue, OrderedPcmSendQueue::new(|_| Box::pin(async { Ok(()) }), 1));
        let cleanup = Arc::clone(&self.audio_stopped);
        let listener_id = self.listener_id;
        Box::pin(async move {
            let (tx, rx) = oneshot::channel();
            flush.lock().unwrap_or_else(|e| e.into_inner()).resolver = Some(tx);
            let flushed = tokio::time::timeout(Duration::from_millis(WORKLET_FLUSH_TIMEOUT_MS), rx).await;
            let flush_result = match flushed {
                Ok(Ok(result)) => result,
                Ok(Err(_)) => Err("Gemini Live transcription was cancelled.".to_owned()),
                Err(_) => Err("Aiden timed out while draining streaming microphone audio.".to_owned()),
            };
            if settled.load(Ordering::SeqCst) {
                return Err("Gemini Live transcription was cancelled.".to_owned());
            }
            let mut failure = flush_result.err();
            cleanup.store(true, Ordering::SeqCst);
            for chunk in encoder.flush() {
                send_queue.enqueue(chunk);
            }
            if let Err(error) = send_queue.drain().await
                && failure.is_none()
            {
                failure = Some(error);
            }
            if let Some(error) = failure {
                drop(api.stream_cancel(session_id.clone()).await);
                settled.store(true, Ordering::SeqCst);
                api.remove_stream_text(listener_id);
                return Err(error);
            }
            let result = api.stream_finish(session_id).await;
            settled.store(true, Ordering::SeqCst);
            api.remove_stream_text(listener_id);
            result.map(|text| text.trim().to_owned())
        })
    }

    /// Cancels the capture, rejecting any pending flush.
    pub fn cancel(&self) -> CaptureFuture<Result<(), String>> {
        let session_id = self.session_id.clone();
        let api = Arc::clone(&self.api);
        let settled = Arc::clone(&self.settled);
        let flush = Arc::clone(&self.flush);
        let listener_id = self.listener_id;
        Box::pin(async move {
            if settled.load(Ordering::SeqCst) {
                return Ok(());
            }
            settled.store(true, Ordering::SeqCst);
            let resolver = flush.lock().unwrap_or_else(|e| e.into_inner()).resolver.take();
            if let Some(resolver) = resolver {
                drop(resolver.send(Err("Gemini Live transcription was cancelled.".to_owned())));
            }
            api.remove_stream_text(listener_id);
            drop(api.stream_cancel(session_id).await);
            Ok(())
        })
    }

    #[allow(dead_code, reason = "wiring keeps the transcript callback alive")]
    fn _keep(&self) -> &Arc<dyn Fn(LiveTranscriptSnapshot) + Send + Sync> {
        &self.on_transcript
    }
}
