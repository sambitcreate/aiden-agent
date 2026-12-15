//! Ported from main/services/local-speech-live-core.test.ts (implementation: `main/services/local-speech-live-core.ts`)

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::live_session_bus::BoxFuture;
use crate::signal::AbortSignal;

const SAMPLE_RATE: usize = 16_000;
const FRAME_SAMPLES: usize = 320;
/// Ten minutes, the same cap as a Gemini Live session.
pub const MAX_LIVE_PREVIEW_SAMPLES: usize = SAMPLE_RATE * 600;
/// One push carries at most ten seconds.
pub const MAX_LIVE_PREVIEW_PUSH_SAMPLES: usize = SAMPLE_RATE * 10;
const MIN_NEW_SAMPLES: usize = (SAMPLE_RATE as f64 * 0.3) as usize;
const MIN_DECODE_INTERVAL_MS: f64 = 400.0;
const PAUSE_FRAMES: usize = 30;
const MIN_SPEECH_FRAMES: usize = 10;
const MAX_WINDOW_SAMPLES: usize = SAMPLE_RATE * 20;
const FORCED_CUT_SEARCH_FRAMES: usize = 75;
const MIN_SPEECH_RMS: f64 = 300.0;
const FLOOR_WINDOW_FRAMES: usize = 250;
const FLOOR_PERCENTILE: f64 = 0.1;
/// A stream that gets no audio for this long was abandoned.
pub const STREAM_IDLE_MS: u64 = 15_000;
const MAX_PCM_SAMPLES: usize = 16_000 * 60 * 30;
const MAX_STREAM_FEED_SAMPLES: usize = SAMPLE_RATE * 10;

/// A live transcript snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveTranscriptSnapshot {
    /// Committed words.
    pub committed: String,
    /// Newest words.
    pub tentative: String,
}

/// Cancel function for a scheduled timer.
pub type ScheduleCancel = Arc<dyn Fn() + Send + Sync>;
/// A scheduled callback.
pub type ScheduledCallback = Box<dyn FnOnce() + Send + 'static>;
/// Timer scheduler seam.
pub type LiveScheduler = Arc<dyn Fn(ScheduledCallback, u64) -> ScheduleCancel + Send + Sync>;

#[allow(dead_code)]
fn default_schedule(run: ScheduledCallback, ms: u64) -> ScheduleCancel {
    let cancelled = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancelled);
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
        if !flag.load(Ordering::SeqCst) {
            run();
        }
    });
    Arc::new(move || cancelled.store(true, Ordering::SeqCst))
}

fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_owned).collect()
}

static NON_WORD: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"[^\p{L}\p{N}']").unwrap_or_else(|e| panic!("invalid non word pattern: {e}"))
});

fn same_word(left: &str, right: &str) -> bool {
    let normalize = |word: &str| NON_WORD.replace_all(&word.to_lowercase(), "").into_owned();
    normalize(left) == normalize(right)
}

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

fn frame_rms(samples: &[i16], start: usize) -> f64 {
    let mut sum = 0f64;
    for sample in &samples[start..(start + FRAME_SAMPLES).min(samples.len())] {
        let value = f64::from(*sample);
        sum += value * value;
    }
    (sum / FRAME_SAMPLES as f64).sqrt()
}

/// Speech detection over 20 ms frames; steady noise is the floor.
pub fn contains_speech(pcm: &[i16]) -> bool {
    let frames = pcm.len() / FRAME_SAMPLES;
    if frames == 0 {
        return false;
    }
    let mut energy = Vec::with_capacity(frames);
    for frame in 0..frames {
        energy.push(frame_rms(pcm, frame * FRAME_SAMPLES));
    }
    let mut sorted = energy.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let floor = sorted.get(((sorted.len() as f64 - 1.0) * FLOOR_PERCENTILE).floor() as usize).copied().unwrap_or(0.0);
    let threshold = MIN_SPEECH_RMS.max(floor * 3.0);
    let speech = energy.iter().filter(|rms| **rms > threshold).count();
    speech >= MIN_SPEECH_FRAMES
}

/// Async decode callback for re-decode previews.
pub type LivePreviewDecodeFn = Arc<dyn Fn(Vec<i16>) -> BoxFuture<Result<String, String>> + Send + Sync>;

/// Options of a re-decode preview session.
pub struct LivePreviewSessionOptions {
    /// One decode of 16 kHz mono PCM16.
    pub decode: LivePreviewDecodeFn,
    /// Publishes a changed snapshot.
    pub publish: Arc<dyn Fn(LiveTranscriptSnapshot) + Send + Sync>,
    /// Called when a decode fails.
    pub on_failure: Option<Arc<dyn Fn(String) + Send + Sync>>,
    /// Clock.
    pub now: Arc<dyn Fn() -> f64 + Send + Sync>,
    /// Scheduler.
    pub schedule: LiveScheduler,
}

struct PreviewInner {
    samples: Vec<i16>,
    length: usize,
    window_start: usize,
    phrases: Vec<String>,
    hypothesis: Vec<String>,
    stable_count: usize,
    decoding: bool,
    last_decode_started_at: f64,
    last_decode_ms: f64,
    decoded_up_to: usize,
    cancel_timer: Option<ScheduleCancel>,
    stopped: bool,
    published: LiveTranscriptSnapshot,
    frame_cursor: usize,
    recent_energy: VecDeque<f64>,
    sorted_energy: Vec<f64>,
    quiet_run: usize,
    speech_frames: usize,
    frame_energy: Vec<f64>,
    pending_cut: Option<usize>,
    options: LivePreviewSessionOptions,
}

/// Re-decode preview session for fast on-device models.
pub struct LivePreviewSession {
    inner: Arc<Mutex<PreviewInner>>,
}

impl LivePreviewSession {
    /// Creates a preview session.
    pub fn new(options: LivePreviewSessionOptions) -> Self {
        let inner = PreviewInner {
            samples: vec![0; SAMPLE_RATE * 10],
            length: 0,
            window_start: 0,
            phrases: Vec::new(),
            hypothesis: Vec::new(),
            stable_count: 0,
            decoding: false,
            last_decode_started_at: f64::NEG_INFINITY,
            last_decode_ms: 0.0,
            decoded_up_to: 0,
            cancel_timer: None,
            stopped: false,
            published: LiveTranscriptSnapshot::default(),
            frame_cursor: 0,
            recent_energy: VecDeque::new(),
            sorted_energy: Vec::new(),
            quiet_run: 0,
            speech_frames: 0,
            frame_energy: Vec::new(),
            pending_cut: None,
            options,
        };
        Self { inner: Arc::new(Mutex::new(inner)) }
    }

    /// Appends captured audio; audio past ten minutes is not previewed.
    pub fn push(&self, pcm: &[i16]) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.stopped || pcm.is_empty() {
            return;
        }
        let accepted = pcm.len().min(MAX_LIVE_PREVIEW_SAMPLES - inner.length);
        if accepted == 0 {
            return;
        }
        if inner.length + accepted > inner.samples.len() {
            let grown_len = MAX_LIVE_PREVIEW_SAMPLES.min((inner.samples.len() * 2).max(inner.length + accepted));
            let mut grown = vec![0i16; grown_len];
            grown[..inner.length].copy_from_slice(&inner.samples[..inner.length]);
            inner.samples = grown;
        }
        let start_len = inner.length;
        for (offset, sample) in pcm[..accepted].iter().enumerate() {
            inner.samples[start_len + offset] = *sample;
        }
        inner.length += accepted;
        detect_pauses(&mut inner);
        drop(inner);
        pump_preview(&self.inner);
    }

    /// Ends the preview; a decode already running finishes but publishes nothing.
    pub fn stop(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.stopped = true;
        if let Some(cancel) = inner.cancel_timer.take() {
            cancel();
        }
    }

    /// Whether the preview is still active.
    pub fn active(&self) -> bool {
        !self.inner.lock().unwrap_or_else(|e| e.into_inner()).stopped
    }

    /// Current snapshot.
    pub fn snapshot(&self) -> LiveTranscriptSnapshot {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).published.clone()
    }
}

fn detect_pauses(inner: &mut PreviewInner) {
    while inner.frame_cursor + FRAME_SAMPLES <= inner.length {
        let start = inner.frame_cursor;
        inner.frame_cursor += FRAME_SAMPLES;
        let rms = frame_rms(&inner.samples, start);
        inner.frame_energy.push(rms);
        inner.recent_energy.push_back(rms);
        let index = sorted_index(&inner.sorted_energy, rms);
        inner.sorted_energy.insert(index, rms);
        if inner.recent_energy.len() > FLOOR_WINDOW_FRAMES
            && let Some(oldest) = inner.recent_energy.pop_front()
        {
            let index = sorted_index(&inner.sorted_energy, oldest);
            if index < inner.sorted_energy.len() {
                inner.sorted_energy.remove(index);
            }
        }
        let floor = if inner.sorted_energy.is_empty() {
            0.0
        } else {
            let idx = (((inner.sorted_energy.len() as f64 - 1.0) * FLOOR_PERCENTILE).floor()) as usize;
            inner.sorted_energy.get(idx).copied().unwrap_or(0.0)
        };
        let speech = rms > MIN_SPEECH_RMS.max(floor * 3.0);
        if speech {
            inner.speech_frames += 1;
            inner.quiet_run = 0;
        } else {
            inner.quiet_run += 1;
        }
        if inner.pending_cut.is_some() {
            continue;
        }
        if inner.quiet_run == PAUSE_FRAMES && inner.speech_frames >= MIN_SPEECH_FRAMES {
            let cut = inner.frame_cursor - (PAUSE_FRAMES / 2) * FRAME_SAMPLES;
            inner.pending_cut = Some((inner.window_start + FRAME_SAMPLES).max(cut));
            inner.speech_frames = 0;
        } else if inner.frame_cursor - inner.window_start >= MAX_WINDOW_SAMPLES {
            let cut = quietest_recent_frame(inner);
            inner.pending_cut = Some((inner.window_start + FRAME_SAMPLES).max(cut));
            inner.speech_frames = 0;
        }
    }
}

fn quietest_recent_frame(inner: &PreviewInner) -> usize {
    if inner.frame_energy.is_empty() {
        return inner.window_start;
    }
    let last = inner.frame_energy.len() - 1;
    let first = last.saturating_sub(FORCED_CUT_SEARCH_FRAMES);
    let mut quietest = last;
    for frame in (first..=last).rev() {
        if inner.frame_energy[frame] < inner.frame_energy[quietest] {
            quietest = frame;
        }
    }
    quietest * FRAME_SAMPLES
}

fn pump_preview(inner_arc: &Arc<Mutex<PreviewInner>>) {
    let decode_job = {
        let mut inner = inner_arc.lock().unwrap_or_else(|e| e.into_inner());
        if inner.stopped || inner.decoding {
            return;
        }
        if let Some(cut) = inner.pending_cut {
            Some((inner.window_start, cut, true))
        } else if inner.speech_frames == 0 || inner.length - inner.decoded_up_to < MIN_NEW_SAMPLES {
            None
        } else {
            let now = (inner.options.now)();
            let wait = inner.last_decode_started_at + MIN_DECODE_INTERVAL_MS.max(1.5 * inner.last_decode_ms) - now;
            if wait > 0.0 {
                if inner.cancel_timer.is_none() {
                    let weak = Arc::downgrade(inner_arc);
                    let schedule = Arc::clone(&inner.options.schedule);
                    let cancel = schedule(
                        Box::new(move || {
                            if let Some(inner) = weak.upgrade() {
                                inner.lock().unwrap_or_else(|e| e.into_inner()).cancel_timer = None;
                                pump_preview(&inner);
                            }
                        }),
                        wait.ceil() as u64,
                    );
                    inner.cancel_timer = Some(cancel);
                }
                None
            } else {
                Some((inner.window_start, inner.length, false))
            }
        }
    };
    let Some((start, end, ends_phrase)) = decode_job else { return };
    let (future, samples_clone) = {
        let mut inner = inner_arc.lock().unwrap_or_else(|e| e.into_inner());
        if inner.stopped || inner.decoding {
            return;
        }
        inner.decoding = true;
        let started_at = (inner.options.now)();
        inner.last_decode_started_at = started_at;
        inner.decoded_up_to = end;
        let slice = inner.samples[start..end.min(inner.samples.len())].to_vec();
        let future = (inner.options.decode)(slice);
        (future, started_at)
    };
    let _ = samples_clone;
    let inner = Arc::clone(inner_arc);
    tokio::spawn(async move {
        let result = future.await;
        {
            let mut state = inner.lock().unwrap_or_else(|e| e.into_inner());
            if state.stopped {
                state.decoding = false;
                return;
            }
            match result {
                Ok(text) => {
                    let started_at = state.last_decode_started_at;
                    state.last_decode_ms = (state.options.now)() - started_at;
                    if ends_phrase {
                        let phrase = text.trim().to_owned();
                        if !phrase.is_empty() {
                            state.phrases.push(phrase);
                        }
                        state.window_start = end;
                        state.decoded_up_to = state.decoded_up_to.max(end);
                        state.pending_cut = None;
                        state.hypothesis.clear();
                        state.stable_count = 0;
                        state.speech_frames = count_speech_since(&state, end);
                    } else {
                        let next = words(&text);
                        let mut stable = 0usize;
                        while stable < next.len()
                            && stable < state.hypothesis.len()
                            && same_word(&next[stable], &state.hypothesis[stable])
                        {
                            stable += 1;
                        }
                        state.hypothesis = next;
                        state.stable_count = stable;
                    }
                    let mut committed_parts = state.phrases.clone();
                    committed_parts.extend(state.hypothesis[..state.stable_count].iter().cloned());
                    let committed = committed_parts.join(" ");
                    let tentative = state.hypothesis[state.stable_count..].join(" ");
                    if committed != state.published.committed || tentative != state.published.tentative {
                        state.published = LiveTranscriptSnapshot { committed, tentative };
                        let snapshot = state.published.clone();
                        let publish = Arc::clone(&state.options.publish);
                        drop(state);
                        publish(snapshot);
                        let mut state = inner.lock().unwrap_or_else(|e| e.into_inner());
                        state.decoding = false;
                    }
                }
                Err(error) => {
                    state.stopped = true;
                    if let Some(cancel) = state.cancel_timer.take() {
                        cancel();
                    }
                    if let Some(on_failure) = &state.options.on_failure {
                        on_failure(error);
                    }
                }
            }
        }
        inner.lock().unwrap_or_else(|e| e.into_inner()).decoding = false;
        pump_preview(&inner);
    });
}

fn count_speech_since(inner: &PreviewInner, sample: usize) -> usize {
    let mut count = 0;
    let start = sample / FRAME_SAMPLES;
    for frame in start..inner.frame_energy.len() {
        let rms = inner.frame_energy[frame];
        let floor = if inner.sorted_energy.is_empty() {
            0.0
        } else {
            let idx = (((inner.sorted_energy.len() as f64 - 1.0) * FLOOR_PERCENTILE).floor()) as usize;
            inner.sorted_energy.get(idx).copied().unwrap_or(0.0)
        };
        if rms > MIN_SPEECH_RMS.max(floor * 3.0) {
            count += 1;
        }
    }
    count
}

/// One live stream in the speech worker.
pub trait LiveStreamDriver: Send + Sync {
    /// Opens the stream.
    fn start(&self) -> BoxFuture<Result<(), String>>;
    /// Decodes the next audio.
    fn feed(&self, pcm: Vec<i16>) -> BoxFuture<Result<LiveTranscriptSnapshot, String>>;
    /// Flushes and resolves final text.
    fn finalize(&self) -> BoxFuture<Result<String, String>>;
    /// Ends the stream without a result.
    fn cancel(&self);
}

/// Options of a streaming session.
pub struct StreamingSessionOptions {
    /// Driver.
    pub driver: Arc<dyn LiveStreamDriver>,
    /// Publishes changed snapshots.
    pub publish: Arc<dyn Fn(LiveTranscriptSnapshot) + Send + Sync>,
    /// Stream failure while recording.
    pub on_failure: Option<Arc<dyn Fn(String) + Send + Sync>>,
    /// Idle timeout callback.
    pub on_idle: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Scheduler.
    pub schedule: LiveScheduler,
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
    options: StreamingSessionOptions,
}

fn hash_samples(mut hash: u32, pcm: &[i16]) -> u32 {
    for sample in pcm {
        let value = (*sample as u32) & 0xffff;
        hash = (hash ^ (value & 0xff)).wrapping_mul(0x01000193);
        hash = (hash ^ (value >> 8)).wrapping_mul(0x01000193);
    }
    hash
}

const HASH_SEED: u32 = 0x811c9dc5;

type StartedFutureSlot = Arc<Mutex<Option<BoxFuture<Result<(), String>>>>>;

/// A recording decoded by a streaming model as it is captured.
pub struct StreamingLiveSession {
    inner: Arc<Mutex<StreamInner>>,
    started: StartedFutureSlot,
}

impl StreamingLiveSession {
    /// Creates a streaming session and starts the driver.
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
            options,
        }));
        let start_future = inner.lock().unwrap_or_else(|e| e.into_inner()).options.driver.start();
        let started = Arc::new(Mutex::new(Some(start_future)));
        let this = Self { inner, started };
        this.arm_idle();
        let weak = Arc::downgrade(&this.inner);
        let start_future =
            this.started.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_else(|| Box::pin(async { Ok(()) }));
        tokio::spawn(async move {
            let result = start_future.await;
            let Some(inner) = weak.upgrade() else { return };
            match result {
                Ok(()) => {
                    inner.lock().unwrap_or_else(|e| e.into_inner()).opened = true;
                }
                Err(error) => {
                    fail_stream(&inner, error);
                    return;
                }
            }
            pump_stream(&inner);
        });
        this
    }

    /// Whether the session is active.
    pub fn active(&self) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        !inner.stopped && !inner.failed
    }

    /// Current snapshot.
    pub fn snapshot(&self) -> LiveTranscriptSnapshot {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).published.clone()
    }

    /// Appends captured audio.
    pub fn push(&self, pcm: &[i16]) {
        {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.stopped || inner.failed || inner.finishing || pcm.is_empty() {
                return;
            }
        }
        self.arm_idle();
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            enqueue_stream(&mut inner, pcm);
        }
        pump_stream(&self.inner);
    }

    /// Ends the stream without a result.
    pub fn stop(&self) {
        let (should_cancel, driver) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.stopped {
                return;
            }
            inner.stopped = true;
            if let Some(cancel) = inner.cancel_idle.take() {
                cancel();
            }
            inner.queue.clear();
            inner.queued = 0;
            let should_cancel = !inner.failed;
            let driver = Arc::clone(&inner.options.driver);
            (should_cancel, driver)
        };
        if should_cancel {
            driver.cancel();
        }
    }

    /// The dictation's text from the stream, or None when batch decode is needed.
    pub fn finish(&self, pcm: Vec<i16>, signal: Option<AbortSignal>) -> BoxFuture<Result<Option<String>, ()>> {
        let session =
            Arc::new(StreamFinishHandle { inner: Arc::clone(&self.inner), started: Arc::clone(&self.started) });
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            {
                let mut state = inner.lock().unwrap_or_else(|e| e.into_inner());
                if state.finishing || state.stopped {
                    return Ok(None);
                }
                state.finishing = true;
                if let Some(cancel) = state.cancel_idle.take() {
                    cancel();
                }
            }
            let cancel = |inner: &Arc<Mutex<StreamInner>>| {
                let (driver, should) = {
                    let mut state = inner.lock().unwrap_or_else(|e| e.into_inner());
                    if state.stopped {
                        (None, false)
                    } else {
                        state.stopped = true;
                        if let Some(cancel) = state.cancel_idle.take() {
                            cancel();
                        }
                        state.queue.clear();
                        state.queued = 0;
                        let should = !state.failed;
                        (Some(Arc::clone(&state.options.driver)), should)
                    }
                };
                if should && let Some(driver) = driver {
                    driver.cancel();
                }
            };
            let failed = inner.lock().unwrap_or_else(|e| e.into_inner()).failed;
            if failed {
                cancel(&inner);
                return Ok(None);
            }
            let (received, hash) = {
                let state = inner.lock().unwrap_or_else(|e| e.into_inner());
                (state.received, state.hash)
            };
            if received > pcm.len() || hash_samples(HASH_SEED, &pcm[..received]) != hash {
                cancel(&inner);
                return Ok(None);
            }
            if pcm.len() > received {
                let mut state = inner.lock().unwrap_or_else(|e| e.into_inner());
                enqueue_stream(&mut state, &pcm[received..]);
            }
            // Wait for the stream to open.
            let start_result = {
                let started_future = session.started.lock().unwrap_or_else(|e| e.into_inner()).take();
                if let Some(future) = started_future {
                    match abortable(future, &signal, || {}).await {
                        Ok(result) => result,
                        Err(()) => {
                            cancel(&inner);
                            return Err(());
                        }
                    }
                } else {
                    Ok(())
                }
            };
            if start_result.is_err() {
                cancel(&inner);
                return Ok(None);
            }
            pump_stream(&inner);
            let drain_future = session.drain();
            if abortable(drain_future, &signal, || {}).await.is_err() {
                cancel(&inner);
                return Err(());
            }
            {
                let state = inner.lock().unwrap_or_else(|e| e.into_inner());
                if state.failed || state.stopped {
                    drop(state);
                    cancel(&inner);
                    return Ok(None);
                }
            }
            let driver = Arc::clone(&inner.lock().unwrap_or_else(|e| e.into_inner()).options.driver);
            let finalize_result = abortable(driver.finalize(), &signal, || {}).await;
            let text = match finalize_result {
                Ok(Ok(text)) => text.trim().to_owned(),
                Ok(Err(_)) => {
                    cancel(&inner);
                    return Ok(None);
                }
                Err(()) => {
                    cancel(&inner);
                    return Err(());
                }
            };
            {
                let mut state = inner.lock().unwrap_or_else(|e| e.into_inner());
                state.stopped = true;
            }
            if text.is_empty() && contains_speech(&pcm) {
                return Ok(None);
            }
            Ok(Some(text))
        })
    }

    fn arm_idle(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cancel) = inner.cancel_idle.take() {
            cancel();
        }
        let weak = Arc::downgrade(&self.inner);
        let schedule = Arc::clone(&inner.options.schedule);
        let cancel = schedule(
            Box::new(move || {
                let Some(inner) = weak.upgrade() else { return };
                let (should, driver, on_idle) = {
                    let mut state = inner.lock().unwrap_or_else(|e| e.into_inner());
                    state.cancel_idle = None;
                    if state.finishing || state.stopped {
                        return;
                    }
                    state.stopped = true;
                    state.queue.clear();
                    state.queued = 0;
                    let should = !state.failed;
                    (should, Arc::clone(&state.options.driver), state.options.on_idle.clone())
                };
                if should {
                    driver.cancel();
                }
                if let Some(on_idle) = on_idle {
                    on_idle();
                }
            }),
            STREAM_IDLE_MS,
        );
        inner.cancel_idle = Some(cancel);
    }
}

struct StreamFinishHandle {
    inner: Arc<Mutex<StreamInner>>,
    started: StartedFutureSlot,
}

impl StreamFinishHandle {
    fn drain(&self) -> BoxFuture<()> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            loop {
                let ready = {
                    let state = inner.lock().unwrap_or_else(|e| e.into_inner());
                    state.failed || state.stopped || (!state.feeding && state.queued == 0)
                };
                if ready {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
        })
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

fn pump_stream(inner_arc: &Arc<Mutex<StreamInner>>) {
    let job = {
        let mut inner = inner_arc.lock().unwrap_or_else(|e| e.into_inner());
        if !inner.opened || inner.feeding || inner.failed || inner.stopped {
            return;
        }
        if inner.queued == 0 {
            return;
        }
        let size = inner.queued.min(MAX_STREAM_FEED_SAMPLES);
        let mut chunk = Vec::with_capacity(size);
        while chunk.len() < size {
            let Some(head) = inner.queue.front_mut() else { break };
            let take = head.len().min(size - chunk.len());
            chunk.extend_from_slice(&head[..take]);
            if take == head.len() {
                inner.queue.pop_front();
            } else {
                *head = head[take..].to_vec();
            }
        }
        inner.queued -= chunk.len();
        inner.feeding = true;
        let _driver = Arc::clone(&inner.options.driver);
        chunk
    };
    let driver = Arc::clone(&inner_arc.lock().unwrap_or_else(|e| e.into_inner()).options.driver);
    let future = driver.feed(job);
    let inner = Arc::clone(inner_arc);
    tokio::spawn(async move {
        let result = future.await;
        match result {
            Ok(snapshot) => {
                let publish = {
                    let mut state = inner.lock().unwrap_or_else(|e| e.into_inner());
                    if state.stopped
                        || state.failed
                        || (snapshot.committed == state.published.committed
                            && snapshot.tentative == state.published.tentative)
                    {
                        None
                    } else {
                        state.published = snapshot;
                        if state.finishing {
                            None
                        } else {
                            Some((Arc::clone(&state.options.publish), state.published.clone()))
                        }
                    }
                };
                if let Some((publish, snapshot)) = publish {
                    publish(snapshot);
                }
            }
            Err(error) => fail_stream(&inner, error),
        }
        {
            let mut state = inner.lock().unwrap_or_else(|e| e.into_inner());
            state.feeding = false;
        }
        pump_stream(&inner);
    });
}

fn fail_stream(inner_arc: &Arc<Mutex<StreamInner>>, error: String) {
    let (should_cancel, driver, on_failure) = {
        let mut state = inner_arc.lock().unwrap_or_else(|e| e.into_inner());
        if state.failed || state.stopped {
            return;
        }
        state.failed = true;
        state.queue.clear();
        state.queued = 0;
        let on_failure = if state.finishing { None } else { state.options.on_failure.clone() };
        (true, Arc::clone(&state.options.driver), on_failure)
    };
    if should_cancel {
        driver.cancel();
    }
    if let Some(on_failure) = on_failure {
        on_failure(error);
    }
}

async fn abortable<T>(
    future: impl std::future::Future<Output = T>,
    signal: &Option<AbortSignal>,
    on_abort: impl FnOnce(),
) -> Result<T, ()> {
    match signal {
        None => Ok(future.await),
        Some(signal) => {
            if signal.is_aborted() {
                on_abort();
                return Err(());
            }
            tokio::select! {
                value = future => Ok(value),
                _ = signal.cancelled() => {
                    on_abort();
                    Err(())
                }
            }
        }
    }
}

/// Boxed finish-stream-or-batch future.
pub type FinishStringFuture = BoxFuture<Result<String, ()>>;

/// The dictation's final text: the stream's when it has one, else one batch decode.
#[allow(clippy::result_unit_err)]
pub async fn finish_stream_or_batch(
    stream: Option<Arc<StreamingLiveSession>>,
    pcm: Vec<i16>,
    batch: Arc<dyn Fn() -> FinishStringFuture + Send + Sync>,
    signal: Option<AbortSignal>,
    on_fallback: Option<Arc<dyn Fn() + Send + Sync>>,
) -> Result<String, ()> {
    if let Some(stream) = stream {
        let text = stream.finish(pcm.clone(), signal.clone()).await?;
        if let Some(text) = text {
            return Ok(text);
        }
        if let Some(on_fallback) = on_fallback {
            on_fallback();
        }
    }
    if let Some(signal) = &signal
        && signal.is_aborted()
    {
        return Err(());
    }
    batch().await
}

// ---------------------------------------------------------------------------
// preview manager

/// A renderer document a preview belongs to and publishes to.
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

/// Batch preview decode callback for the manager.
pub type LivePreviewManagerDecodeFn = Arc<dyn Fn(Vec<i16>, String) -> BoxFuture<Result<String, String>> + Send + Sync>;
/// Streaming capability predicate for a model id.
pub type LiveSupportsStreamingFn = Arc<dyn Fn(&str) -> bool + Send + Sync>;
/// Stream driver opener callback for a streaming model.
pub type LiveOpenStreamFn = Arc<dyn Fn(&str) -> Arc<dyn LiveStreamDriver> + Send + Sync>;

/// Dependencies of the preview manager.
pub struct LivePreviewManagerDeps {
    /// Whether a model supports re-decode previews.
    pub supports_live_preview: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    /// Batch preview decode.
    pub decode: LivePreviewManagerDecodeFn,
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
    pub now: Arc<dyn Fn() -> f64 + Send + Sync>,
}

enum SessionKind {
    Preview(Arc<LivePreviewSession>),
    Stream(Arc<StreamingLiveSession>),
}

struct ManagedSession {
    owner_key: String,
    model_id: String,
    session: SessionKind,
    remove_invalidation: Box<dyn FnOnce() + Send>,
}

struct ManagerState {
    sessions: HashMap<String, ManagedSession>,
    by_owner: HashMap<String, String>,
}

/// Result of starting a preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LivePreviewStart {
    /// Session id.
    pub session_id: String,
    /// Whether streaming.
    pub streaming: bool,
}

/// One live preview per renderer document.
pub struct LivePreviewManager {
    deps: LivePreviewManagerDeps,
    inner: Arc<Mutex<ManagerState>>,
}

impl LivePreviewManager {
    /// Creates a manager.
    pub fn new(deps: LivePreviewManagerDeps) -> Self {
        Self { deps, inner: Arc::new(Mutex::new(ManagerState { sessions: HashMap::new(), by_owner: HashMap::new() })) }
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
        let publish_owner = Arc::clone(owner);
        let publish_id = id.clone();
        let publish = Arc::new(move |snapshot: LiveTranscriptSnapshot| {
            publish_owner.send(&publish_id, snapshot);
        });
        let weak = Arc::downgrade(&self.inner);
        let end_id = id.clone();
        let warn = self.deps.warn.clone();
        let streaming_flag = streaming;
        let on_failure: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |error: String| {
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
        let weak_idle = Arc::downgrade(&self.inner);
        let idle_id = id.clone();
        let on_idle: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if let Some(inner) = weak_idle.upgrade() {
                end_session(&inner, &idle_id);
            }
        });
        let session = if streaming && let Some(open_stream) = self.deps.open_stream.as_ref() {
            let driver = open_stream(model_id);
            SessionKind::Stream(Arc::new(StreamingLiveSession::new(StreamingSessionOptions {
                driver,
                publish,
                on_failure: Some(on_failure.clone()),
                on_idle: Some(on_idle),
                schedule: Arc::clone(&self.deps.schedule),
            })))
        } else {
            let decode = Arc::clone(&self.deps.decode);
            let model = model_id.to_owned();
            SessionKind::Preview(Arc::new(LivePreviewSession::new(LivePreviewSessionOptions {
                decode: Arc::new(move |pcm| decode(pcm, model.clone())),
                publish,
                on_failure: Some(on_failure.clone()),
                now: Arc::clone(&self.deps.now),
                schedule: Arc::clone(&self.deps.schedule),
            })))
        };
        let weak_invalidate = Arc::downgrade(&self.inner);
        let invalidate_id = id.clone();
        let remove_invalidation = owner.on_invalidated(Box::new(move || {
            if let Some(inner) = weak_invalidate.upgrade() {
                end_session(&inner, &invalidate_id);
            }
        }));
        let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        state.sessions.insert(
            id.clone(),
            ManagedSession {
                owner_key: owner_key.clone(),
                model_id: model_id.to_owned(),
                session,
                remove_invalidation,
            },
        );
        state.by_owner.insert(owner_key, id.clone());
        Some(LivePreviewStart { session_id: id, streaming })
    }

    /// Transfers the owner's live stream on `model_id` to a final transcription.
    pub fn take_stream(&self, owner: &Arc<dyn LivePreviewOwner>, model_id: &str) -> Option<Arc<StreamingLiveSession>> {
        let owner_key = format!("{}:{}", owner.id(), owner.document_id());
        let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(id) = state.by_owner.get(&owner_key).cloned() else {
            drop(state);
            self.stop_owner(owner);
            return None;
        };
        let eligible = state.sessions.get(&id).is_some_and(|record| {
            matches!(record.session, SessionKind::Stream(_))
                && record.model_id == model_id
                && matches!(&record.session, SessionKind::Stream(stream) if stream.active())
        });
        if !eligible {
            drop(state);
            self.stop_owner(owner);
            return None;
        }
        let record = state.sessions.remove(&id).unwrap_or_else(|| unreachable!());
        state.by_owner.remove(&owner_key);
        drop(state);
        (record.remove_invalidation)();
        match record.session {
            SessionKind::Stream(stream) => Some(stream),
            SessionKind::Preview(_) => None,
        }
    }

    /// Audio for a session this owner started.
    pub fn push(&self, owner: &Arc<dyn LivePreviewOwner>, session_id: &str, pcm: &[i16]) {
        let owner_key = format!("{}:{}", owner.id(), owner.document_id());
        let session = {
            let state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            match state.sessions.get(session_id) {
                Some(record) if record.owner_key == owner_key => match &record.session {
                    SessionKind::Preview(session) => Some(SessionKind::Preview(Arc::clone(session))),
                    SessionKind::Stream(stream) => Some(SessionKind::Stream(Arc::clone(stream))),
                },
                _ => None,
            }
        };
        match session {
            Some(SessionKind::Preview(session)) => session.push(pcm),
            Some(SessionKind::Stream(stream)) => stream.push(pcm),
            None => {}
        }
    }

    /// Stops one session owned by this owner.
    pub fn stop(&self, owner: &Arc<dyn LivePreviewOwner>, session_id: &str) {
        let owner_key = format!("{}:{}", owner.id(), owner.document_id());
        let state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if state.sessions.get(session_id).is_some_and(|record| record.owner_key == owner_key) {
            drop(state);
            end_session(&self.inner, session_id);
        }
    }

    /// Stops the owner's preview or stream.
    pub fn stop_owner(&self, owner: &Arc<dyn LivePreviewOwner>) {
        let owner_key = format!("{}:{}", owner.id(), owner.document_id());
        let id = self.inner.lock().unwrap_or_else(|e| e.into_inner()).by_owner.get(&owner_key).cloned();
        if let Some(id) = id {
            end_session(&self.inner, &id);
        }
    }

    /// Number of live sessions.
    pub fn size(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).sessions.len()
    }
}

fn end_session(inner: &Arc<Mutex<ManagerState>>, session_id: &str) {
    let record = {
        let mut state = inner.lock().unwrap_or_else(|e| e.into_inner());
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
        SessionKind::Preview(session) => session.stop(),
        SessionKind::Stream(stream) => stream.stop(),
    }
    (record.remove_invalidation)();
}
