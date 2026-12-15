//! Ported from renderer/lib/gemini-live-media-core.test.ts (implementation: `renderer/lib/gemini-live-media-core.ts`)

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_json::js_round;

use crate::signal::AbortSignal;

/// Packaged AudioWorklet processor name.
pub const GEMINI_LIVE_PCM_WORKLET_NAME: &str = "aiden-gemini-live-pcm";
/// Worklet script path relative to the renderer document.
pub const GEMINI_LIVE_PCM_WORKLET_PATH: &str = "./gemini-live-pcm-worklet.js";
/// Worklet samples per second.
pub const GEMINI_LIVE_WORKLET_SAMPLE_RATE: u32 = 16_000;
/// Worklet chunk duration.
pub const GEMINI_LIVE_WORKLET_CHUNK_MS: u32 = 20;
/// Playback sample rate.
pub const GEMINI_LIVE_PLAYBACK_SAMPLE_RATE: u32 = 24_000;
/// Max queued playback bytes (2 seconds).
pub const GEMINI_LIVE_MAX_PLAYBACK_BYTES: usize = 24_000 * 2 * 2;
/// Minimum interval between JPEG frames.
pub const GEMINI_LIVE_FRAME_INTERVAL_MS: u32 = 1_000;
/// Largest JPEG frame dimension.
pub const GEMINI_LIVE_FRAME_MAX_DIMENSION: f64 = 1_280.0;
/// JPEG encoder quality.
pub const GEMINI_LIVE_FRAME_JPEG_QUALITY: f64 = 0.75;
/// Bounded frame byte ceiling mirroring main.
pub const GEMINI_LIVE_MAX_FRAME_BYTES: usize = 1_500_000;
/// Largest renderer audio chunk main accepts (mirror of protocol).
pub const GEMINI_LIVE_MAX_RENDERER_AUDIO_CHUNK_BYTES: usize = 96_000;

const TARGET_SAMPLES_PER_CHUNK: usize =
    (GEMINI_LIVE_WORKLET_SAMPLE_RATE as usize * GEMINI_LIVE_WORKLET_CHUNK_MS as usize) / 1_000;

/// Local-only normalized RMS of signed 16-bit PCM.
pub fn measure_gemini_live_pcm_level(pcm: &[u8]) -> f64 {
    if pcm.is_empty() || !pcm.len().is_multiple_of(2) {
        return 0.0;
    }
    let mut square_sum = 0.0f64;
    for sample in pcm.as_chunks::<2>().0 {
        let value = f64::from(i16::from_le_bytes(*sample)) / 32_768.0;
        square_sum += value * value;
    }
    let rms = (square_sum / (pcm.len() / 2) as f64).sqrt();
    (rms * 4.0).min(1.0)
}

/// Why display capture stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayCaptureStopReason {
    /// The setup was aborted.
    Aborted,
    /// A track ended externally.
    Ended,
    /// Stopped explicitly.
    Stopped,
}

/// One display media track.
pub trait DisplayMediaTrack: Send + Sync {
    /// `live` or `ended`.
    fn ready_state(&self) -> String;
    /// Registers the ended listener.
    fn add_ended_listener(&self, listener: Arc<dyn Fn() + Send + Sync>);
    /// Removes the ended listener.
    fn remove_ended_listener(&self, listener: &Arc<dyn Fn() + Send + Sync>);
    /// Stops the track.
    fn stop(&self);
    /// The track's label, when the browser reports one.
    fn label(&self) -> Option<String> {
        None
    }
}

/// The tracks of a display stream.
pub trait DisplayMediaStream: Send + Sync {
    /// Captured tracks.
    fn get_tracks(&self) -> Vec<Arc<dyn DisplayMediaTrack>>;
}

/// Stops every display track exactly once on stop, abort, or track end.
pub fn bind_display_capture_lifecycle(
    stream: &dyn DisplayMediaStream,
    signal: Option<AbortSignal>,
    on_stopped: Arc<dyn Fn(DisplayCaptureStopReason) + Send + Sync>,
) -> Arc<dyn Fn(Option<DisplayCaptureStopReason>) + Send + Sync> {
    let tracks = stream.get_tracks();
    let active = Arc::new(AtomicBool::new(true));
    type EndedSlot = Arc<std::sync::Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>;
    let ended_slot: EndedSlot = Arc::new(std::sync::Mutex::new(None));
    let finish_with_removal: Arc<dyn Fn(DisplayCaptureStopReason) + Send + Sync> = {
        let active = Arc::clone(&active);
        let tracks = tracks.clone();
        let on_stopped = Arc::clone(&on_stopped);
        let ended_slot = Arc::clone(&ended_slot);
        Arc::new(move |reason| {
            if !active.swap(false, Ordering::SeqCst) {
                return;
            }
            if let Some(ended) = ended_slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
                for track in &tracks {
                    track.remove_ended_listener(&ended);
                }
            }
            for track in &tracks {
                track.stop();
            }
            on_stopped(reason);
        })
    };
    let ended: Arc<dyn Fn() + Send + Sync> = {
        let finish = Arc::clone(&finish_with_removal);
        Arc::new(move || finish(DisplayCaptureStopReason::Ended))
    };
    *ended_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&ended));
    for track in &tracks {
        track.add_ended_listener(Arc::clone(&ended));
    }
    if let Some(signal) = &signal {
        if signal.is_aborted() {
            finish_with_removal(DisplayCaptureStopReason::Aborted);
        } else {
            let finish = Arc::clone(&finish_with_removal);
            signal.on_abort(move || finish(DisplayCaptureStopReason::Aborted));
        }
    }
    if tracks.iter().any(|track| track.ready_state() == "ended") {
        finish_with_removal(DisplayCaptureStopReason::Ended);
    }
    let finish = finish_with_removal;
    Arc::new(move |reason| finish(reason.unwrap_or(DisplayCaptureStopReason::Stopped)))
}

/// Downscale to the bounded JPEG budget; never upscale.
pub fn gemini_live_scaled_frame_size(width: f64, height: f64) -> Result<(u32, u32), String> {
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return Err("Live screen frame dimensions are invalid.".to_owned());
    }
    let scale = (1.0f64).min(GEMINI_LIVE_FRAME_MAX_DIMENSION / width.max(height));
    let scaled_width = (width * scale).round().max(1.0) as u32;
    let scaled_height = (height * scale).round().max(1.0) as u32;
    Ok((scaled_width, scaled_height))
}

/// Resolve the worklet URL against a renderer document URL.
pub fn resolve_gemini_live_pcm_worklet_url(base_url: &str) -> String {
    let file = GEMINI_LIVE_PCM_WORKLET_PATH.trim_start_matches("./");
    if let Some(index) = base_url.rfind('/') { format!("{}{file}", &base_url[..=index]) } else { file.to_owned() }
}

fn pcm16le(samples: &[f64]) -> Vec<u8> {
    let mut output = Vec::with_capacity(samples.len() * 2);
    for sample in samples {
        let sample = sample.clamp(-1.0, 1.0);
        let integer =
            if sample < 0.0 { js_round(sample * 32_768.0) as i16 } else { js_round(sample * 32_767.0) as i16 };
        output.extend_from_slice(&integer.to_le_bytes());
    }
    output
}

fn resample_chunk(samples: &[f64], target_length: usize) -> Vec<f64> {
    if samples.len() == target_length {
        return samples.to_vec();
    }
    let mut result = vec![0.0; target_length];
    let ratio = samples.len() as f64 / target_length as f64;
    for (target, slot) in result.iter_mut().enumerate() {
        let start = target as f64 * ratio;
        let end = (target + 1) as f64 * ratio;
        let first = start.floor() as usize;
        let last = (end.ceil() as usize).saturating_sub(1).min(samples.len() - 1);
        let mut sum = 0.0;
        let mut weight = 0.0;
        for source in first..=last {
            let overlap = (end.min((source + 1) as f64) - start.max(source as f64)).max(0.0);
            sum += samples.get(source).copied().unwrap_or(0.0) * overlap;
            weight += overlap;
        }
        *slot = if weight > 0.0 { sum / weight } else { 0.0 };
    }
    result
}

/// Pure counterpart of the packaged AudioWorklet's bounded 20 ms chunker.
pub struct GeminiLivePcmChunker {
    source_rate: f64,
    source_samples_per_chunk: usize,
    pending: Vec<f64>,
}

impl GeminiLivePcmChunker {
    /// Creates a chunker for a source rate (>= 16 kHz).
    pub fn new(source_sample_rate: f64) -> Result<Self, String> {
        if !source_sample_rate.is_finite() || source_sample_rate < f64::from(GEMINI_LIVE_WORKLET_SAMPLE_RATE) {
            return Err("Live microphone sample rate is unsupported.".to_owned());
        }
        let source_samples_per_chunk =
            ((source_sample_rate * f64::from(GEMINI_LIVE_WORKLET_CHUNK_MS)) / 1_000.0).round() as usize;
        Ok(Self { source_rate: source_sample_rate, source_samples_per_chunk, pending: Vec::new() })
    }

    /// Source sample rate.
    pub fn source_sample_rate(&self) -> f64 {
        self.source_rate
    }

    /// Feeds samples and returns complete 20 ms PCM16 chunks.
    pub fn push(&mut self, samples: &[f32]) -> Vec<Vec<u8>> {
        for sample in samples {
            self.pending.push(if sample.is_finite() { f64::from(*sample) } else { 0.0 });
        }
        let mut chunks = Vec::new();
        while self.pending.len() >= self.source_samples_per_chunk {
            let source: Vec<f64> = self.pending.drain(..self.source_samples_per_chunk).collect();
            let resampled = resample_chunk(&source, TARGET_SAMPLES_PER_CHUNK);
            chunks.push(pcm16le(&resampled));
        }
        chunks
    }

    /// Drops pending samples.
    pub fn reset(&mut self) {
        self.pending.clear();
    }
}

/// Bounded raw 24 kHz PCM playback queue; interruption discards every buffered byte.
pub struct GeminiLivePcmPlaybackQueue {
    chunks: std::collections::VecDeque<Vec<u8>>,
    bytes: usize,
    max_bytes: usize,
}

impl GeminiLivePcmPlaybackQueue {
    /// Creates a queue with a byte limit.
    pub fn new(max_bytes: usize) -> Result<Self, String> {
        if max_bytes == 0 || !max_bytes.is_multiple_of(2) {
            return Err("Live playback queue limit is invalid.".to_owned());
        }
        Ok(Self { chunks: std::collections::VecDeque::new(), bytes: 0, max_bytes })
    }

    /// Queued bytes.
    pub fn queued_bytes(&self) -> usize {
        self.bytes
    }

    /// Queued chunks.
    pub fn queued_chunks(&self) -> usize {
        self.chunks.len()
    }

    /// Enqueues one PCM chunk, dropping oldest chunks to fit; returns dropped count.
    pub fn enqueue(&mut self, pcm: &[u8]) -> Result<usize, String> {
        if pcm.is_empty() || !pcm.len().is_multiple_of(2) {
            return Err("Live playback requires signed 16-bit PCM.".to_owned());
        }
        if pcm.len() > self.max_bytes {
            return Err("Live playback chunk exceeds its limit.".to_owned());
        }
        let mut dropped = 0;
        while self.bytes + pcm.len() > self.max_bytes {
            let Some(oldest) = self.chunks.pop_front() else { break };
            self.bytes -= oldest.len();
            dropped += 1;
        }
        let copy = pcm.to_vec();
        self.bytes += copy.len();
        self.chunks.push_back(copy);
        Ok(dropped)
    }

    /// Takes the oldest chunk.
    pub fn dequeue(&mut self) -> Option<Vec<u8>> {
        let chunk = self.chunks.pop_front();
        if let Some(chunk) = &chunk {
            self.bytes -= chunk.len();
        }
        chunk
    }

    /// Discards every buffered chunk; returns how many were dropped.
    pub fn flush(&mut self) -> usize {
        let discarded = self.chunks.len();
        self.chunks.clear();
        self.bytes = 0;
        discarded
    }
}
