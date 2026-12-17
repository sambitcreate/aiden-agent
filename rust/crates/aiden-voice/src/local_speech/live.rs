//! Live dictation text for on-device models (`main/services/local-speech-live-core.ts`).
//!
//! - Models fast enough to re-decode while the user speaks get a preview: each session
//!   re-decodes the audio since the last pause, one decode at a time, and publishes the words
//!   so far. The text that is pasted still comes from one full decode after the user stops.
//! - Streaming models get a stream: the worker decodes each chunk as it arrives, and when the
//!   user stops, the stream's final text is the dictation, with no second decode. When the
//!   stream fails, its worker dies, or it ends empty although the user spoke, the whole
//!   recording is decoded in batch instead.
//!
//! The desktop drives the state machines from its UI-thread poll loop and worker channel:
//! preview decodes are requested with [`LivePreviewBuffer::next_decode_window`] and applied
//! with [`LivePreviewBuffer::apply_decode`], while streaming drivers receive callbacks.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::local_speech::protocol::MAX_PCM_SAMPLES;
use crate::voice_codec::{PcmIpcPayload, pcm16_from_ipc};

/// 16 kHz mono sample rate.
pub const LIVE_SAMPLE_RATE: usize = 16_000;
/// 20 ms frame at 16 kHz.
const FRAME_SAMPLES: usize = 320;
/// Ten minutes, matching `MAX_LIVE_PREVIEW_SAMPLES`.
pub const MAX_LIVE_PREVIEW_SAMPLES: usize = LIVE_SAMPLE_RATE * 600;
/// Ten seconds per push, matching `MAX_LIVE_PREVIEW_PUSH_SAMPLES`.
pub const MAX_LIVE_PREVIEW_PUSH_SAMPLES: usize = LIVE_SAMPLE_RATE * 10;
/// A new decode waits for at least 300 ms of new audio.
const MIN_NEW_SAMPLES: usize = LIVE_SAMPLE_RATE * 3 / 10;
/// Minimum interval between decodes in ms.
pub const MIN_DECODE_INTERVAL_MS: u64 = 400;
/// 600 ms of quiet after speech ends a phrase.
const PAUSE_FRAMES: usize = 30;
/// A phrase needs 200 ms of speech before a pause can end it.
const MIN_SPEECH_FRAMES: usize = 10;
/// Past 20 s without a pause, cut at the quietest recent frame.
const MAX_WINDOW_SAMPLES: usize = LIVE_SAMPLE_RATE * 20;
const FORCED_CUT_SEARCH_FRAMES: usize = 75;
/// Below this RMS (about -40 dBFS) a frame is never speech.
const MIN_SPEECH_RMS: f64 = 300.0;
/// The noise floor is the 10th-percentile frame energy of the last 5 s.
const FLOOR_WINDOW_FRAMES: usize = 250;
const FLOOR_PERCENTILE: f64 = 0.1;
/// One feed carries at most this much queued audio (10 s).
const MAX_STREAM_FEED_SAMPLES: usize = LIVE_SAMPLE_RATE * 10;
/// A stream that gets no audio for this long was abandoned.
pub const STREAM_IDLE_MS: u64 = 15_000;

/// Live transcript snapshot (`LiveTranscriptSnapshot`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveTranscriptSnapshot {
    /// Words that held across two decodes, or ended before a pause.
    pub committed: String,
    /// Newest words, which the next decode may still change.
    pub tentative: String,
}

impl LiveTranscriptSnapshot {
    /// Whether both committed and tentative text are empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.committed.trim().is_empty() && self.tentative.trim().is_empty()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_owned).collect()
}

fn normalize_word(word: &str) -> String {
    word.to_lowercase().chars().filter(|c| c.is_alphanumeric() || *c == '\'').collect()
}

fn same_word(left: &str, right: &str) -> bool {
    normalize_word(left) == normalize_word(right)
}

/// The first index whose value is not below `value`.
fn sorted_index(sorted: &[f64], value: f64) -> usize {
    let mut low = 0usize;
    let mut high = sorted.len();
    while low < high {
        let middle = (low + high) / 2;
        if sorted[middle] < value {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    low
}

fn frame_rms(frame: &[i16]) -> f64 {
    let mut sum = 0f64;
    for sample in frame {
        let value = f64::from(*sample);
        sum += value * value;
    }
    (sum / FRAME_SAMPLES as f64).sqrt()
}

/// Speech needs at least 200 ms of frames clearly above the recording's own noise floor.
#[must_use]
pub fn contains_speech(pcm: &[i16]) -> bool {
    let frames = pcm.len() / FRAME_SAMPLES;
    if frames == 0 {
        return false;
    }
    let mut energy = Vec::with_capacity(frames);
    for frame in 0..frames {
        energy.push(frame_rms(&pcm[frame * FRAME_SAMPLES..(frame + 1) * FRAME_SAMPLES]));
    }
    let mut sorted = energy.clone();
    sorted.sort_by(|left, right| left.total_cmp(right));
    let floor =
        sorted.get(((sorted.len() as f64 - 1.0) * FLOOR_PERCENTILE).floor().max(0.0) as usize).copied().unwrap_or(0.0);
    let threshold = MIN_SPEECH_RMS.max(floor * 3.0);
    let speech = energy.iter().filter(|rms| **rms > threshold).count();
    speech >= MIN_SPEECH_FRAMES
}

#[derive(Debug)]
struct DecodeRequest {
    ends_phrase: bool,
}

/// Stateful live-preview accumulator driven by incoming PCM16 audio chunks and periodic
/// decode windows from the on-device speech worker (`LivePreviewSession`).
///
/// The desktop already has a `LivePreviewBuffer` binding; that name stays as an alias.
#[derive(Debug)]
pub struct LivePreviewSession {
    samples: Vec<i16>,
    window_start: usize,
    phrases: Vec<String>,
    hypothesis: Vec<String>,
    stable_count: usize,
    decoded_up_to: usize,
    last_decode_started_at: Option<u64>,
    last_decode_ms: u64,
    decoding: Option<DecodeRequest>,
    stopped: bool,
    published: LiveTranscriptSnapshot,
    frame_cursor: usize,
    recent_energy: VecDeque<f64>,
    sorted_energy: Vec<f64>,
    quiet_run: usize,
    speech_frames: usize,
    frame_energy: Vec<f64>,
    pending_cut: Option<usize>,
}

/// Desktop's name for a [`LivePreviewSession`].
pub type LivePreviewBuffer = LivePreviewSession;

impl Default for LivePreviewSession {
    fn default() -> Self {
        Self::new()
    }
}

impl LivePreviewSession {
    /// Create an empty live preview session.
    #[must_use]
    pub fn new() -> Self {
        Self {
            samples: Vec::new(),
            window_start: 0,
            phrases: Vec::new(),
            hypothesis: Vec::new(),
            stable_count: 0,
            decoded_up_to: 0,
            last_decode_started_at: None,
            last_decode_ms: 0,
            decoding: None,
            stopped: false,
            published: LiveTranscriptSnapshot::default(),
            frame_cursor: 0,
            recent_energy: VecDeque::new(),
            sorted_energy: Vec::new(),
            quiet_run: 0,
            speech_frames: 0,
            frame_energy: Vec::new(),
            pending_cut: None,
        }
    }

    /// Whether the session is still active.
    #[must_use]
    pub const fn active(&self) -> bool {
        !self.stopped
    }

    /// Stop the session; subsequent pushes and decode completions publish nothing.
    pub fn stop(&mut self) {
        self.stopped = true;
    }

    /// Latest published snapshot.
    #[must_use]
    pub fn snapshot(&self) -> LiveTranscriptSnapshot {
        self.published.clone()
    }

    /// Push raw PCM16 bytes validated through `pcm16_from_ipc`.
    ///
    /// # Errors
    /// Returns the codec validation error if `bytes` is invalid.
    pub fn push_pcm_bytes(&mut self, bytes: &[u8]) -> Result<usize, String> {
        let pcm = pcm16_from_ipc(PcmIpcPayload::Bytes(bytes), MAX_LIVE_PREVIEW_PUSH_SAMPLES)?;
        Ok(self.push_pcm(&pcm))
    }

    /// Append 16 kHz mono PCM16 samples; audio past 10 minutes is ignored.
    pub fn push_pcm(&mut self, pcm: &[i16]) -> usize {
        if self.stopped || pcm.is_empty() {
            return 0;
        }
        let room = MAX_LIVE_PREVIEW_SAMPLES.saturating_sub(self.samples.len());
        let accepted = pcm.len().min(room);
        if accepted == 0 {
            return 0;
        }
        self.samples.extend_from_slice(&pcm[..accepted]);
        self.detect_pauses();
        accepted
    }

    /// If enough new audio and time have elapsed, returns `(window_end, pcm_slice)` to decode.
    ///
    /// While a decode is in flight this returns `None`; the caller reports its result through
    /// [`Self::apply_decode`] or [`Self::decode_failed`].
    pub fn next_decode_window(&mut self, now_ms: u64) -> Option<(usize, Vec<i16>)> {
        if self.stopped || self.decoding.is_some() {
            return None;
        }
        let (end, ends_phrase) = if let Some(cut) = self.pending_cut {
            (cut, true)
        } else {
            if self.speech_frames == 0 {
                return None;
            }
            if self.samples.len().saturating_sub(self.decoded_up_to) < MIN_NEW_SAMPLES {
                return None;
            }
            if let Some(last) = self.last_decode_started_at {
                let wait = MIN_DECODE_INTERVAL_MS.max(self.last_decode_ms.saturating_mul(3) / 2);
                if now_ms.saturating_sub(last) < wait {
                    return None;
                }
            }
            (self.samples.len(), false)
        };
        if end <= self.window_start {
            return None;
        }
        let slice_end = end.min(self.samples.len());
        let pcm = self.samples[self.window_start..slice_end].to_vec();
        self.decoding = Some(DecodeRequest { ends_phrase });
        self.last_decode_started_at = Some(now_ms);
        self.decoded_up_to = end;
        Some((end, pcm))
    }

    /// Record a decode result for a window ending at `window_end`, returning `Some(snapshot)`
    /// if the visible transcript changed.
    pub fn apply_decode(
        &mut self,
        window_end: usize,
        text: &str,
        started_at_ms: u64,
        elapsed_ms: u64,
    ) -> Option<LiveTranscriptSnapshot> {
        let request = self.decoding.take();
        if self.stopped {
            return None;
        }
        self.last_decode_started_at = Some(started_at_ms);
        self.last_decode_ms = elapsed_ms;
        let ends_phrase = request.map_or(self.pending_cut == Some(window_end), |request| request.ends_phrase);
        if ends_phrase {
            self.pending_cut = None;
            let phrase = text.trim();
            if !phrase.is_empty() {
                self.phrases.push(phrase.to_owned());
            }
            self.window_start = window_end;
            self.decoded_up_to = self.decoded_up_to.max(window_end);
            self.hypothesis.clear();
            self.stable_count = 0;
            self.speech_frames = self.count_speech_since(window_end);
        } else {
            let next_words = words(text);
            let mut stable = 0usize;
            while stable < next_words.len()
                && stable < self.hypothesis.len()
                && same_word(&next_words[stable], &self.hypothesis[stable])
            {
                stable += 1;
            }
            self.hypothesis = next_words;
            self.stable_count = stable;
        }

        let mut committed_parts = self.phrases.clone();
        if self.stable_count > 0 && self.stable_count <= self.hypothesis.len() {
            committed_parts.push(self.hypothesis[..self.stable_count].join(" "));
        }
        let committed = committed_parts.join(" ");
        let tentative = if self.stable_count < self.hypothesis.len() {
            self.hypothesis[self.stable_count..].join(" ")
        } else {
            String::new()
        };

        let next = LiveTranscriptSnapshot { committed, tentative };
        if next != self.published {
            self.published = next.clone();
            Some(next)
        } else {
            None
        }
    }

    /// End the preview after a failed decode and report the error; `None` when already stopped.
    pub fn decode_failed(&mut self, error: &str) -> Option<String> {
        if self.stopped {
            return None;
        }
        self.stop();
        self.decoding = None;
        Some(error.to_owned())
    }

    fn detect_pauses(&mut self) {
        while self.frame_cursor + FRAME_SAMPLES <= self.samples.len() {
            let start = self.frame_cursor;
            self.frame_cursor += FRAME_SAMPLES;
            let rms = frame_rms(&self.samples[start..self.frame_cursor]);
            self.frame_energy.push(rms);
            self.track_floor(rms);
            let speech = self.is_speech(rms);
            if speech {
                self.speech_frames += 1;
                self.quiet_run = 0;
            } else {
                self.quiet_run += 1;
            }
            if self.pending_cut.is_some() {
                continue;
            }
            if self.quiet_run == PAUSE_FRAMES && self.speech_frames >= MIN_SPEECH_FRAMES {
                // End the phrase in the middle of the pause.
                let cut = self.frame_cursor.saturating_sub((PAUSE_FRAMES / 2) * FRAME_SAMPLES);
                self.cut_at(cut);
            } else if self.frame_cursor.saturating_sub(self.window_start) >= MAX_WINDOW_SAMPLES {
                let cut = self.quietest_recent_frame();
                self.cut_at(cut);
            }
        }
    }

    fn track_floor(&mut self, rms: f64) {
        self.recent_energy.push_back(rms);
        let index = sorted_index(&self.sorted_energy, rms);
        self.sorted_energy.insert(index, rms);
        if self.recent_energy.len() > FLOOR_WINDOW_FRAMES
            && let Some(oldest) = self.recent_energy.pop_front()
        {
            let index = sorted_index(&self.sorted_energy, oldest);
            if index < self.sorted_energy.len() {
                self.sorted_energy.remove(index);
            }
        }
    }

    fn is_speech(&self, rms: f64) -> bool {
        let floor = if self.sorted_energy.is_empty() {
            0.0
        } else {
            let index = ((self.sorted_energy.len() as f64 - 1.0) * FLOOR_PERCENTILE).floor() as usize;
            self.sorted_energy.get(index).copied().unwrap_or(0.0)
        };
        rms > MIN_SPEECH_RMS.max(floor * 3.0)
    }

    fn cut_at(&mut self, sample: usize) {
        self.pending_cut = Some((self.window_start + FRAME_SAMPLES).max(sample));
        self.speech_frames = 0;
    }

    fn quietest_recent_frame(&self) -> usize {
        if self.frame_energy.is_empty() {
            return self.window_start;
        }
        let last = self.frame_energy.len() - 1;
        let first = last.saturating_sub(FORCED_CUT_SEARCH_FRAMES);
        let mut quietest = last;
        for frame in (first..=last).rev() {
            if self.frame_energy[frame] < self.frame_energy[quietest] {
                quietest = frame;
            }
        }
        quietest * FRAME_SAMPLES
    }

    fn count_speech_since(&self, sample: usize) -> usize {
        let mut count = 0usize;
        let start = sample / FRAME_SAMPLES;
        for frame in start..self.frame_energy.len() {
            if self.is_speech(self.frame_energy[frame]) {
                count += 1;
            }
        }
        count
    }
}

// ---------------------------------------------------------------------------
// Streaming sessions

/// Cancel function for a scheduled timer.
pub type ScheduleCancel = Arc<dyn Fn() + Send + Sync>;
/// A scheduled callback.
pub type ScheduledCallback = Box<dyn FnOnce() + Send + 'static>;
/// Timer scheduler seam.
pub type LiveScheduler = Arc<dyn Fn(ScheduledCallback, u64) -> ScheduleCancel + Send + Sync>;

/// Completion callback for one driver operation.
pub type LiveStreamCallback<T> = Box<dyn FnOnce(T) + Send>;

/// One live stream in the speech worker (`LiveStreamDriver`).
///
/// The host performs the operation and calls the completion callback once; `cancel` ends the
/// stream without a result and is safe after finalize.
pub trait LiveStreamDriver: Send + Sync {
    /// Opens the stream (loading the model if needed); fails when it cannot start.
    fn start(&self, done: LiveStreamCallback<Result<(), String>>);
    /// Decodes the next audio and resolves the stream's text so far.
    fn feed(&self, pcm: Vec<i16>, done: LiveStreamCallback<Result<LiveTranscriptSnapshot, String>>);
    /// Flushes the stream and resolves its final text. The stream then ends.
    fn finalize(&self, done: LiveStreamCallback<Result<String, String>>);
    /// Ends the stream without a result.
    fn cancel(&self);
}

/// Options of a streaming session.
pub struct StreamingSessionOptions {
    /// Worker driver.
    pub driver: Arc<dyn LiveStreamDriver>,
    /// Publishes changed snapshots.
    pub publish: Arc<dyn Fn(LiveTranscriptSnapshot) + Send + Sync>,
    /// The stream failed while recording; the final text will come from a batch decode.
    pub on_failure: Option<Arc<dyn Fn(String) + Send + Sync>>,
    /// No audio arrived for [`STREAM_IDLE_MS`] before the stream was finished: its owner is gone.
    pub on_idle: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Timer seam for the idle timeout.
    pub schedule: LiveScheduler,
}

type FinishResult = Arc<Mutex<Option<Result<Option<String>, ()>>>>;

/// Handle to a pending or settled stream finish.
#[derive(Clone)]
pub struct StreamFinishHandle {
    result: FinishResult,
}

impl StreamFinishHandle {
    fn new() -> Self {
        Self { result: Arc::new(Mutex::new(None)) }
    }

    fn ready(result: Result<Option<String>, ()>) -> Self {
        let handle = Self::new();
        handle.complete(result);
        handle
    }

    fn complete(&self, result: Result<Option<String>, ()>) {
        let mut slot = lock(&self.result);
        if slot.is_none() {
            *slot = Some(result);
        }
    }

    /// The finish outcome once the stream resolved, or `None` while still waiting.
    #[must_use]
    pub fn result(&self) -> Option<Result<Option<String>, ()>> {
        lock(&self.result).clone()
    }
}

struct PendingFinish {
    pcm: Vec<i16>,
    handle: StreamFinishHandle,
    finalize_requested: bool,
}

struct StreamInner {
    queue: VecDeque<Vec<i16>>,
    queued: usize,
    received: usize,
    hash: u32,
    feeding: bool,
    failed: bool,
    stopped: bool,
    finishing: bool,
    opened: bool,
    cancel_idle: Option<ScheduleCancel>,
    published: LiveTranscriptSnapshot,
    driver: Arc<dyn LiveStreamDriver>,
    publish: Arc<dyn Fn(LiveTranscriptSnapshot) + Send + Sync>,
    on_failure: Option<Arc<dyn Fn(String) + Send + Sync>>,
    on_idle: Option<Arc<dyn Fn() + Send + Sync>>,
    schedule: LiveScheduler,
    finish: Option<PendingFinish>,
}

fn hash_samples(mut hash: u32, pcm: &[i16]) -> u32 {
    for sample in pcm {
        let value = (*sample as u32) & 0xffff;
        hash = (hash ^ (value & 0xff)).wrapping_mul(0x0100_0193);
        hash = (hash ^ (value >> 8)).wrapping_mul(0x0100_0193);
    }
    hash
}

const HASH_SEED: u32 = 0x811c_9dc5;

/// A recording decoded by a streaming model as it is captured.
pub struct StreamingLiveSession {
    inner: Arc<Mutex<StreamInner>>,
}

impl StreamingLiveSession {
    /// Creates a streaming session and starts the driver.
    #[must_use]
    pub fn new(options: StreamingSessionOptions) -> Self {
        let inner = Arc::new(Mutex::new(StreamInner {
            queue: VecDeque::new(),
            queued: 0,
            received: 0,
            hash: HASH_SEED,
            feeding: false,
            failed: false,
            stopped: false,
            finishing: false,
            opened: false,
            cancel_idle: None,
            published: LiveTranscriptSnapshot::default(),
            driver: options.driver,
            publish: options.publish,
            on_failure: options.on_failure,
            on_idle: options.on_idle,
            schedule: options.schedule,
            finish: None,
        }));
        let session = Self { inner: Arc::clone(&inner) };
        session.arm_idle();
        let driver = Arc::clone(&lock(&inner).driver);
        let weak = Arc::downgrade(&inner);
        driver.start(Box::new(move |result| {
            let Some(inner) = weak.upgrade() else { return };
            match result {
                Ok(()) => {
                    lock(&inner).opened = true;
                    pump_stream(&inner);
                    continue_finish(&inner);
                }
                Err(error) => {
                    fail_stream(&inner, error);
                    continue_finish(&inner);
                }
            }
        }));
        session
    }

    /// Whether the session is active.
    #[must_use]
    pub fn active(&self) -> bool {
        let inner = lock(&self.inner);
        !inner.stopped && !inner.failed
    }

    /// Current snapshot.
    #[must_use]
    pub fn snapshot(&self) -> LiveTranscriptSnapshot {
        lock(&self.inner).published.clone()
    }

    /// Append captured audio; nothing past 30 minutes, or after the session ends or finishes.
    pub fn push(&self, pcm: &[i16]) {
        {
            let inner = lock(&self.inner);
            if inner.stopped || inner.failed || inner.finishing || pcm.is_empty() {
                return;
            }
        }
        self.arm_idle();
        {
            let mut inner = lock(&self.inner);
            enqueue_stream(&mut inner, pcm);
        }
        pump_stream(&self.inner);
    }

    /// Ends the stream without a result.
    pub fn stop(&self) {
        let action = {
            let mut inner = lock(&self.inner);
            if inner.stopped {
                return;
            }
            inner.stopped = true;
            let cancel_idle = inner.cancel_idle.take();
            inner.queue.clear();
            inner.queued = 0;
            let should_cancel = !inner.failed;
            let driver = Arc::clone(&inner.driver);
            let pending = inner.finish.take();
            (cancel_idle, should_cancel, driver, pending)
        };
        if let Some(cancel) = action.0 {
            cancel();
        }
        if action.1 {
            action.2.cancel();
        }
        if let Some(pending) = action.3 {
            pending.handle.complete(Ok(None));
        }
    }

    /// The dictation's text from the stream, given the whole recording.
    ///
    /// The audio the stream has not seen yet is fed first. Resolves to `Ok(None)` when the
    /// caller must decode `pcm` in batch instead: the stream failed or ended, the recording is
    /// not the audio it saw, or it found no words in speech. Resolves to `Err(())` when
    /// `signal` aborts.
    pub fn finish(&self, pcm: Vec<i16>, signal: Option<LiveAbortSignal>) -> StreamFinishHandle {
        let handle = StreamFinishHandle::new();
        let (cancel_idle, cancel_driver, immediate) = {
            let mut inner = lock(&self.inner);
            if inner.finishing || inner.stopped {
                return StreamFinishHandle::ready(Ok(None));
            }
            inner.finishing = true;
            let cancel_idle = inner.cancel_idle.take();
            let mut cancel_driver: Option<Arc<dyn LiveStreamDriver>> = None;
            let immediate = if inner.failed {
                inner.stopped = true;
                inner.queue.clear();
                inner.queued = 0;
                handle.complete(Ok(None));
                true
            } else if inner.received > pcm.len()
                || hash_samples(HASH_SEED, &pcm[..inner.received.min(pcm.len())]) != inner.hash
            {
                inner.stopped = true;
                inner.queue.clear();
                inner.queued = 0;
                if !inner.failed {
                    cancel_driver = Some(Arc::clone(&inner.driver));
                }
                handle.complete(Ok(None));
                true
            } else {
                let received = inner.received;
                if pcm.len() > received {
                    enqueue_stream(&mut inner, &pcm[received..]);
                }
                inner.finish = Some(PendingFinish { pcm, handle: handle.clone(), finalize_requested: false });
                false
            };
            (cancel_idle, cancel_driver, immediate)
        };
        if let Some(cancel) = cancel_idle {
            cancel();
        }
        if let Some(driver) = cancel_driver {
            driver.cancel();
        }
        if immediate {
            return handle;
        }
        if let Some(signal) = signal {
            let weak = Arc::downgrade(&self.inner);
            signal.on_abort(Box::new(move || {
                let Some(inner) = weak.upgrade() else { return };
                abort_finish(&inner);
            }));
        }
        pump_stream(&self.inner);
        continue_finish(&self.inner);
        handle
    }

    fn arm_idle(&self) {
        let old = lock(&self.inner).cancel_idle.take();
        if let Some(cancel) = old {
            cancel();
        }
        let schedule = Arc::clone(&lock(&self.inner).schedule);
        let weak = Arc::downgrade(&self.inner);
        let cancel = schedule(
            Box::new(move || {
                let Some(inner) = weak.upgrade() else { return };
                idle_expired(&inner);
            }),
            STREAM_IDLE_MS,
        );
        lock(&self.inner).cancel_idle = Some(cancel);
    }
}

fn enqueue_stream(inner: &mut StreamInner, pcm: &[i16]) {
    let accepted = pcm.len().min(MAX_PCM_SAMPLES.saturating_sub(inner.received));
    if accepted == 0 {
        return;
    }
    let part = &pcm[..accepted];
    inner.hash = hash_samples(inner.hash, part);
    inner.received += accepted;
    inner.queue.push_back(part.to_vec());
    inner.queued += accepted;
}

fn pump_stream(inner: &Arc<Mutex<StreamInner>>) {
    let job = {
        let mut state = lock(inner);
        if !state.opened || state.feeding || state.failed || state.stopped {
            return;
        }
        if state.queued == 0 {
            drop(state);
            continue_finish(inner);
            return;
        }
        let size = state.queued.min(MAX_STREAM_FEED_SAMPLES);
        let mut chunk = Vec::with_capacity(size);
        while chunk.len() < size {
            let Some(head) = state.queue.front_mut() else { break };
            let take = head.len().min(size - chunk.len());
            chunk.extend_from_slice(&head[..take]);
            if take == head.len() {
                state.queue.pop_front();
            } else {
                *head = head[take..].to_vec();
            }
        }
        state.queued -= chunk.len();
        state.feeding = true;
        let driver = Arc::clone(&state.driver);
        (driver, chunk)
    };
    let (driver, chunk) = job;
    let weak = Arc::downgrade(inner);
    driver.feed(
        chunk,
        Box::new(move |result| {
            let Some(inner) = weak.upgrade() else { return };
            match result {
                Ok(snapshot) => {
                    let publish = {
                        let mut state = lock(&inner);
                        let unchanged = state.stopped
                            || state.failed
                            || (snapshot.committed == state.published.committed
                                && snapshot.tentative == state.published.tentative);
                        if unchanged {
                            None
                        } else {
                            state.published = snapshot.clone();
                            if state.finishing { None } else { Some((Arc::clone(&state.publish), snapshot)) }
                        }
                    };
                    if let Some((publish, snapshot)) = publish {
                        publish(snapshot);
                    }
                    lock(&inner).feeding = false;
                    pump_stream(&inner);
                    continue_finish(&inner);
                }
                Err(error) => {
                    fail_stream(&inner, error);
                    lock(&inner).feeding = false;
                    pump_stream(&inner);
                    continue_finish(&inner);
                }
            }
        }),
    );
}

fn fail_stream(inner: &Arc<Mutex<StreamInner>>, error: String) {
    let action = {
        let mut state = lock(inner);
        if state.failed || state.stopped {
            return;
        }
        state.failed = true;
        state.queue.clear();
        state.queued = 0;
        let on_failure = if state.finishing { None } else { state.on_failure.clone() };
        (Arc::clone(&state.driver), on_failure)
    };
    action.0.cancel();
    if let Some(on_failure) = action.1 {
        on_failure(error);
    }
}

fn idle_expired(inner: &Arc<Mutex<StreamInner>>) {
    let action = {
        let mut state = lock(inner);
        state.cancel_idle = None;
        if state.finishing || state.stopped {
            return;
        }
        state.stopped = true;
        state.queue.clear();
        state.queued = 0;
        let should_cancel = !state.failed;
        let driver = Arc::clone(&state.driver);
        let on_idle = state.on_idle.clone();
        let pending = state.finish.take();
        (should_cancel, driver, on_idle, pending)
    };
    if action.0 {
        action.1.cancel();
    }
    if let Some(pending) = action.3 {
        pending.handle.complete(Ok(None));
    }
    if let Some(on_idle) = action.2 {
        on_idle();
    }
}

fn abort_finish(inner: &Arc<Mutex<StreamInner>>) {
    let action = {
        let mut state = lock(inner);
        let Some(pending) = state.finish.take() else { return };
        let already_stopped = state.stopped;
        state.stopped = true;
        let cancel_idle = state.cancel_idle.take();
        state.queue.clear();
        state.queued = 0;
        let should_cancel = !state.failed && !already_stopped;
        let driver = Arc::clone(&state.driver);
        (pending, cancel_idle, should_cancel, driver)
    };
    if let Some(cancel) = action.1 {
        cancel();
    }
    if action.2 {
        action.3.cancel();
    }
    action.0.handle.complete(Err(()));
}

fn continue_finish(inner: &Arc<Mutex<StreamInner>>) {
    enum Action {
        None,
        Pump,
        Finalize(Arc<dyn LiveStreamDriver>),
        GiveUp {
            pending: PendingFinish,
            cancel_idle: Option<ScheduleCancel>,
            driver: Arc<dyn LiveStreamDriver>,
            should_cancel: bool,
        },
    }
    let action = {
        let mut state = lock(inner);
        if state.finish.is_none() {
            return;
        }
        if state.failed || state.stopped {
            let already_stopped = state.stopped;
            state.stopped = true;
            let cancel_idle = state.cancel_idle.take();
            state.queue.clear();
            state.queued = 0;
            let should_cancel = !state.failed && !already_stopped;
            let driver = Arc::clone(&state.driver);
            let pending = state.finish.take();
            if let Some(pending) = pending {
                Action::GiveUp { pending, cancel_idle, driver, should_cancel }
            } else {
                Action::None
            }
        } else if !state.opened {
            Action::None
        } else if state.feeding || state.queued > 0 {
            Action::Pump
        } else if state.finish.as_ref().is_some_and(|pending| pending.finalize_requested) {
            Action::None
        } else {
            if let Some(pending) = state.finish.as_mut() {
                pending.finalize_requested = true;
            }
            Action::Finalize(Arc::clone(&state.driver))
        }
    };
    match action {
        Action::None => {}
        Action::Pump => pump_stream(inner),
        Action::Finalize(driver) => {
            let weak = Arc::downgrade(inner);
            driver.finalize(Box::new(move |result| {
                let Some(inner) = weak.upgrade() else { return };
                finalize_completed(&inner, result);
            }));
        }
        Action::GiveUp { pending, cancel_idle, driver, should_cancel } => {
            if let Some(cancel) = cancel_idle {
                cancel();
            }
            if should_cancel {
                driver.cancel();
            }
            pending.handle.complete(Ok(None));
        }
    }
}

fn finalize_completed(inner: &Arc<Mutex<StreamInner>>, result: Result<String, String>) {
    let (pending, cancel_idle, driver_to_cancel, outcome) = {
        let mut state = lock(inner);
        let Some(pending) = state.finish.take() else { return };
        state.stopped = true;
        match result {
            Ok(raw) => {
                let text = raw.trim().to_owned();
                let outcome = if text.is_empty() && contains_speech(&pending.pcm) { Ok(None) } else { Ok(Some(text)) };
                (pending, state.cancel_idle.take(), None, outcome)
            }
            Err(_) => {
                state.queue.clear();
                state.queued = 0;
                let cancel_idle = state.cancel_idle.take();
                let driver = if state.failed { None } else { Some(Arc::clone(&state.driver)) };
                (pending, cancel_idle, driver, Ok(None))
            }
        }
    };
    if let Some(cancel) = cancel_idle {
        cancel();
    }
    if let Some(driver) = driver_to_cancel {
        driver.cancel();
    }
    pending.handle.complete(outcome);
}

// ---------------------------------------------------------------------------
// Abort signal

#[derive(Default)]
struct AbortState {
    aborted: bool,
    listeners: Vec<Box<dyn FnOnce() + Send>>,
}

/// Cancellation signal passed to [`StreamingLiveSession::finish`].
#[derive(Clone, Default)]
pub struct LiveAbortSignal {
    inner: Arc<Mutex<AbortState>>,
}

impl LiveAbortSignal {
    /// Create a fresh, not-aborted signal.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the signal has been aborted.
    #[must_use]
    pub fn is_aborted(&self) -> bool {
        lock(&self.inner).aborted
    }

    /// Abort the signal, running every registered listener once.
    pub fn abort(&self) {
        let listeners = {
            let mut state = lock(&self.inner);
            if state.aborted {
                return;
            }
            state.aborted = true;
            std::mem::take(&mut state.listeners)
        };
        for listener in listeners {
            listener();
        }
    }

    /// Register a listener fired once when the signal aborts.
    pub fn on_abort(&self, listener: Box<dyn FnOnce() + Send>) {
        let mut state = lock(&self.inner);
        if state.aborted {
            drop(state);
            listener();
        } else {
            state.listeners.push(listener);
        }
    }
}

/// Controller owning a [`LiveAbortSignal`].
#[derive(Clone, Default)]
pub struct LiveAbortController {
    signal: LiveAbortSignal,
}

impl LiveAbortController {
    /// Create a controller with a fresh signal.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Abort the controller's signal.
    pub fn abort(&self) {
        self.signal.abort();
    }

    /// The controller's signal.
    #[must_use]
    pub fn signal(&self) -> LiveAbortSignal {
        self.signal.clone()
    }
}

// ---------------------------------------------------------------------------
// Preview manager

/// A renderer document a preview belongs to and publishes to (`LivePreviewOwner`).
pub trait LivePreviewOwner: Send + Sync {
    /// Renderer id.
    fn id(&self) -> u64;
    /// Document id.
    fn document_id(&self) -> String;
    /// Sends a text event.
    fn send(&self, session_id: &str, snapshot: LiveTranscriptSnapshot);
    /// Subscribes to invalidation; returns a remover.
    fn on_invalidated(&self, listener: Box<dyn FnOnce() + Send>) -> Box<dyn FnOnce() + Send>;
}

/// Batch decode callback for a preview session.
pub type LivePreviewDecodeFn = Arc<dyn Fn(Vec<i16>, &str) -> Result<String, String> + Send + Sync>;
/// Streaming capability predicate for a model id.
pub type LiveSupportsStreamingFn = Arc<dyn Fn(&str) -> bool + Send + Sync>;
/// Stream driver opener callback for a streaming model.
pub type LiveOpenStreamFn = Arc<dyn Fn(&str) -> Arc<dyn LiveStreamDriver> + Send + Sync>;

/// Dependencies of the preview manager (`LivePreviewManagerDeps`).
pub struct LivePreviewManagerDeps {
    /// Whether a model supports re-decode previews.
    pub supports_live_preview: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    /// Batch preview decode.
    pub decode: LivePreviewDecodeFn,
    /// Whether a model supports streaming.
    pub supports_streaming: Option<LiveSupportsStreamingFn>,
    /// Opens a stream driver for a streaming model.
    pub open_stream: Option<LiveOpenStreamFn>,
    /// New session id.
    pub new_id: Arc<dyn Fn() -> String + Send + Sync>,
    /// Warning sink.
    pub warn: Option<Arc<dyn Fn(String) + Send + Sync>>,
    /// Scheduler.
    pub schedule: LiveScheduler,
    /// Clock.
    pub now: Arc<dyn Fn() -> u64 + Send + Sync>,
}

enum ManagedSession {
    Preview(Arc<Mutex<LivePreviewSession>>),
    Stream(Arc<StreamingLiveSession>),
}

struct ManagedRecord {
    owner_key: String,
    model_id: String,
    owner: Arc<dyn LivePreviewOwner>,
    session: ManagedSession,
    remove_invalidation: Box<dyn FnOnce() + Send>,
}

struct ManagerState {
    sessions: std::collections::HashMap<String, ManagedRecord>,
    by_owner: std::collections::HashMap<String, String>,
}

/// Result of starting a preview (`LivePreviewStart`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LivePreviewStart {
    /// Session id.
    pub session_id: String,
    /// Whether streaming.
    pub streaming: bool,
}

/// One live preview per renderer document (`LivePreviewManager`).
pub struct LivePreviewManager {
    deps: LivePreviewManagerDeps,
    inner: Arc<Mutex<ManagerState>>,
}

impl LivePreviewManager {
    /// Create a manager.
    #[must_use]
    pub fn new(deps: LivePreviewManagerDeps) -> Self {
        Self {
            deps,
            inner: Arc::new(Mutex::new(ManagerState {
                sessions: std::collections::HashMap::new(),
                by_owner: std::collections::HashMap::new(),
            })),
        }
    }

    /// Starts live text for `model_id`.
    pub fn start(&self, owner: &Arc<dyn LivePreviewOwner>, model_id: &str) -> Option<LivePreviewStart> {
        self.stop_owner(owner);
        let streaming = self.deps.open_stream.is_some()
            && self.deps.supports_streaming.as_ref().is_some_and(|supports| supports(model_id));
        if !streaming && !(self.deps.supports_live_preview)(model_id) {
            return None;
        }
        let id = (self.deps.new_id)();
        let owner_key = format!("{}:{}", owner.id(), owner.document_id());
        let warn = self.deps.warn.clone();
        let weak = Arc::downgrade(&self.inner);
        let end_id = id.clone();
        let streaming_flag = streaming;
        let on_failure: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |error| {
            if let Some(warn) = &warn {
                warn(if streaming_flag {
                    format!("Live transcription stopped; the dictation will be decoded when it ends: {error}")
                } else {
                    format!("Live dictation text stopped: {error}")
                });
            }
            if let Some(inner) = weak.upgrade() {
                end_session(&inner, &end_id);
            }
        });
        let session = if streaming {
            let open_stream = self.deps.open_stream.as_ref()?;
            let driver = open_stream(model_id);
            let publish_owner = Arc::clone(owner);
            let publish_id = id.clone();
            let publish = Arc::new(move |snapshot: LiveTranscriptSnapshot| {
                publish_owner.send(&publish_id, snapshot);
            });
            let weak_idle = Arc::downgrade(&self.inner);
            let idle_id = id.clone();
            let on_idle: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                if let Some(inner) = weak_idle.upgrade() {
                    end_session(&inner, &idle_id);
                }
            });
            ManagedSession::Stream(Arc::new(StreamingLiveSession::new(StreamingSessionOptions {
                driver,
                publish,
                on_failure: Some(on_failure),
                on_idle: Some(on_idle),
                schedule: Arc::clone(&self.deps.schedule),
            })))
        } else {
            ManagedSession::Preview(Arc::new(Mutex::new(LivePreviewSession::new())))
        };
        let weak_invalidate = Arc::downgrade(&self.inner);
        let invalidate_id = id.clone();
        let remove_invalidation = owner.on_invalidated(Box::new(move || {
            if let Some(inner) = weak_invalidate.upgrade() {
                end_session(&inner, &invalidate_id);
            }
        }));
        let mut state = lock(&self.inner);
        state.sessions.insert(
            id.clone(),
            ManagedRecord {
                owner_key: owner_key.clone(),
                model_id: model_id.to_owned(),
                owner: Arc::clone(owner),
                session,
                remove_invalidation,
            },
        );
        state.by_owner.insert(owner_key, id.clone());
        Some(LivePreviewStart { session_id: id, streaming })
    }

    /// Transfers the owner's live stream on `model_id` to a final transcription.
    #[must_use]
    pub fn take_stream(&self, owner: &Arc<dyn LivePreviewOwner>, model_id: &str) -> Option<Arc<StreamingLiveSession>> {
        let owner_key = format!("{}:{}", owner.id(), owner.document_id());
        let record = {
            let mut state = lock(&self.inner);
            let id = state.by_owner.get(&owner_key).cloned()?;
            let eligible = state.sessions.get(&id).is_some_and(|record| {
                matches!(record.session, ManagedSession::Stream(_))
                    && record.model_id == model_id
                    && matches!(&record.session, ManagedSession::Stream(stream) if stream.active())
            });
            if !eligible {
                None
            } else {
                let record = state.sessions.remove(&id);
                state.by_owner.remove(&owner_key);
                record
            }
        };
        let record = if let Some(record) = record {
            record
        } else {
            self.stop_owner(owner);
            return None;
        };
        (record.remove_invalidation)();
        match record.session {
            ManagedSession::Stream(stream) => Some(stream),
            ManagedSession::Preview(_) => None,
        }
    }

    /// Audio for a session this owner started; anything else is ignored.
    pub fn push(&self, owner: &Arc<dyn LivePreviewOwner>, session_id: &str, pcm: &[i16]) {
        let owner_key = format!("{}:{}", owner.id(), owner.document_id());
        enum Target {
            Preview { session: Arc<Mutex<LivePreviewSession>>, owner: Arc<dyn LivePreviewOwner>, model_id: String },
            Stream(Arc<StreamingLiveSession>),
        }
        let target = {
            let state = lock(&self.inner);
            match state.sessions.get(session_id) {
                Some(record) if record.owner_key == owner_key => match &record.session {
                    ManagedSession::Preview(session) => Some(Target::Preview {
                        session: Arc::clone(session),
                        owner: Arc::clone(&record.owner),
                        model_id: record.model_id.clone(),
                    }),
                    ManagedSession::Stream(stream) => Some(Target::Stream(Arc::clone(stream))),
                },
                _ => None,
            }
        };
        match target {
            Some(Target::Preview { session, owner: record_owner, model_id }) => {
                {
                    let mut buffer = lock(&session);
                    buffer.push_pcm(pcm);
                }
                self.drive_preview(session_id, &model_id, &session, &record_owner);
            }
            Some(Target::Stream(stream)) => stream.push(pcm),
            None => {}
        }
    }

    fn drive_preview(
        &self,
        session_id: &str,
        model_id: &str,
        session: &Arc<Mutex<LivePreviewSession>>,
        owner: &Arc<dyn LivePreviewOwner>,
    ) {
        loop {
            let now = (self.deps.now)();
            let job = {
                let mut buffer = lock(session);
                buffer.next_decode_window(now)
            };
            let Some((window_end, pcm)) = job else { break };
            match (self.deps.decode)(pcm, model_id) {
                Ok(text) => {
                    let elapsed = (self.deps.now)().saturating_sub(now);
                    let snapshot = {
                        let mut buffer = lock(session);
                        buffer.apply_decode(window_end, &text, now, elapsed)
                    };
                    if let Some(snapshot) = snapshot {
                        owner.send(session_id, snapshot);
                    }
                }
                Err(error) => {
                    {
                        let mut buffer = lock(session);
                        drop(buffer.decode_failed(&error));
                    }
                    if let Some(warn) = &self.deps.warn {
                        warn(format!("Live dictation text stopped: {error}"));
                    }
                    end_session(&self.inner, session_id);
                    break;
                }
            }
        }
    }

    /// Stops one session owned by this owner.
    pub fn stop(&self, owner: &Arc<dyn LivePreviewOwner>, session_id: &str) {
        let owner_key = format!("{}:{}", owner.id(), owner.document_id());
        let should_end = {
            let state = lock(&self.inner);
            state.sessions.get(session_id).is_some_and(|record| record.owner_key == owner_key)
        };
        if should_end {
            end_session(&self.inner, session_id);
        }
    }

    /// Stops the owner's preview or stream.
    pub fn stop_owner(&self, owner: &Arc<dyn LivePreviewOwner>) {
        let owner_key = format!("{}:{}", owner.id(), owner.document_id());
        let id = lock(&self.inner).by_owner.get(&owner_key).cloned();
        if let Some(id) = id {
            end_session(&self.inner, &id);
        }
    }

    /// Number of live sessions.
    #[must_use]
    pub fn size(&self) -> usize {
        lock(&self.inner).sessions.len()
    }
}

fn end_session(inner: &Arc<Mutex<ManagerState>>, session_id: &str) {
    let record = {
        let mut state = lock(inner);
        let record = state.sessions.remove(session_id);
        if let Some(record) = &record
            && state.by_owner.get(&record.owner_key).is_some_and(|id| id == session_id)
        {
            state.by_owner.remove(&record.owner_key);
        }
        record
    };
    let Some(record) = record else { return };
    match &record.session {
        ManagedSession::Preview(session) => lock(session).stop(),
        ManagedSession::Stream(stream) => stream.stop(),
    }
    (record.remove_invalidation)();
}

// ---------------------------------------------------------------------------
// Finish stream or batch

/// Batch decode callback used when no stream result exists.
pub type LiveBatchDecodeFn = Arc<dyn Fn() -> Result<String, ()> + Send + Sync>;

/// The dictation's final text: the stream's when it has one, else one batch decode.
pub fn finish_stream_or_batch(
    stream: Option<Arc<StreamingLiveSession>>,
    pcm: Vec<i16>,
    batch: LiveBatchDecodeFn,
    signal: Option<LiveAbortSignal>,
    on_fallback: Option<Arc<dyn Fn() + Send + Sync>>,
) -> FinishOrBatchHandle {
    let handle = FinishOrBatchHandle::new();
    let finish = stream.as_ref().map(|stream| stream.finish(pcm, signal.clone()));
    lock(&handle.inner).state = FinishOrBatchState::Pending { _stream: stream, finish, batch, signal, on_fallback };
    handle
}

struct FinishOrBatchInner {
    state: FinishOrBatchState,
    outcome: Option<Result<String, ()>>,
}

enum FinishOrBatchState {
    Pending {
        /// Keeps the session and its finish callbacks alive while the final text is pending.
        _stream: Option<Arc<StreamingLiveSession>>,
        finish: Option<StreamFinishHandle>,
        batch: LiveBatchDecodeFn,
        signal: Option<LiveAbortSignal>,
        on_fallback: Option<Arc<dyn Fn() + Send + Sync>>,
    },
}

/// Handle to the final text of a dictation (`finishStreamOrBatch`).
pub struct FinishOrBatchHandle {
    inner: Arc<Mutex<FinishOrBatchInner>>,
}

impl FinishOrBatchHandle {
    fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(FinishOrBatchInner {
                state: FinishOrBatchState::Pending {
                    _stream: None,
                    finish: None,
                    batch: Arc::new(|| Ok(String::new())),
                    signal: None,
                    on_fallback: None,
                },
                outcome: None,
            })),
        }
    }

    /// The final text once resolved, or `None` while the stream is still finishing.
    #[must_use]
    pub fn result(&self) -> Option<Result<String, ()>> {
        let mut inner = lock(&self.inner);
        if let Some(outcome) = &inner.outcome {
            return Some(outcome.clone());
        }
        let FinishOrBatchState::Pending { finish, batch, signal, on_fallback, .. } = &inner.state;
        let outcome = if let Some(finish) = finish {
            match finish.result() {
                None => return None,
                Some(Ok(Some(text))) => Ok(text),
                Some(Ok(None)) => {
                    if let Some(on_fallback) = on_fallback {
                        on_fallback();
                    }
                    if signal.as_ref().is_some_and(LiveAbortSignal::is_aborted) { Err(()) } else { batch() }
                }
                Some(Err(())) => Err(()),
            }
        } else if signal.as_ref().is_some_and(LiveAbortSignal::is_aborted) {
            Err(())
        } else {
            batch()
        };
        inner.outcome = Some(outcome.clone());
        Some(outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone_bytes(samples: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(samples * 2);
        for i in 0..samples {
            let sample = if i % 3_200 < 2_560 { ((i as f32 * 0.1).sin() * 8_000.0) as i16 } else { 0 };
            out.extend_from_slice(&sample.to_ne_bytes());
        }
        out
    }

    #[test]
    fn live_preview_validates_pcm_and_stabilizes_repeated_prefix_words() {
        let mut buf = LivePreviewBuffer::new();
        assert!(buf.push_pcm_bytes(&[1, 2, 3]).is_err());
        assert_eq!(buf.push_pcm_bytes(&tone_bytes(6_400)).unwrap(), 6_400);

        let (end1, pcm1) = buf.next_decode_window(1_000).expect("window ready");
        assert_eq!(pcm1.len(), 6_400);
        let snap1 = buf.apply_decode(end1, "on safari", 1_000, 50).expect("first snapshot");
        assert_eq!(snap1, LiveTranscriptSnapshot { committed: String::new(), tentative: "on safari".into() });

        buf.push_pcm_bytes(&tone_bytes(6_400)).unwrap();
        let (end2, _) = buf.next_decode_window(1_500).expect("second window");
        let snap2 = buf.apply_decode(end2, "on Safari now", 1_500, 50).expect("second snapshot");
        assert_eq!(snap2, LiveTranscriptSnapshot { committed: "on Safari".into(), tentative: "now".into() });

        buf.stop();
        assert!(!buf.active());
        assert!(buf.next_decode_window(3_000).is_none());
    }
}
