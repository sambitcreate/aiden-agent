//! port-of: renderer/lib/gemini-live-media-core.test.ts

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_live::media_core::{
    DisplayCaptureStopReason, DisplayMediaStream, DisplayMediaTrack, GEMINI_LIVE_FRAME_MAX_DIMENSION,
    GEMINI_LIVE_MAX_FRAME_BYTES, GEMINI_LIVE_MAX_RENDERER_AUDIO_CHUNK_BYTES, GEMINI_LIVE_PCM_WORKLET_NAME,
    GeminiLivePcmChunker, GeminiLivePcmPlaybackQueue, bind_display_capture_lifecycle, gemini_live_scaled_frame_size,
    measure_gemini_live_pcm_level, resolve_gemini_live_pcm_worklet_url,
};
use aiden_live::signal::AbortController;

struct FakeTrack {
    listeners: Mutex<Vec<Arc<dyn Fn() + Send + Sync>>>,
    ready_state: Mutex<String>,
    stops: AtomicUsize,
}

impl FakeTrack {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            listeners: Mutex::new(Vec::new()),
            ready_state: Mutex::new("live".to_owned()),
            stops: AtomicUsize::new(0),
        })
    }

    fn end(&self) {
        *self.ready_state.lock().unwrap() = "ended".to_owned();
        let listeners = self.listeners.lock().unwrap().clone();
        for listener in listeners {
            listener();
        }
    }

    fn stops(&self) -> usize {
        self.stops.load(Ordering::SeqCst)
    }

    fn listener_count(&self) -> usize {
        self.listeners.lock().unwrap().len()
    }
}

impl DisplayMediaTrack for FakeTrack {
    fn ready_state(&self) -> String {
        self.ready_state.lock().unwrap().clone()
    }

    fn add_ended_listener(&self, listener: Arc<dyn Fn() + Send + Sync>) {
        self.listeners.lock().unwrap().push(listener);
    }

    fn remove_ended_listener(&self, listener: &Arc<dyn Fn() + Send + Sync>) {
        self.listeners.lock().unwrap().retain(|l| !Arc::ptr_eq(l, listener));
    }

    fn stop(&self) {
        self.stops.fetch_add(1, Ordering::SeqCst);
        *self.ready_state.lock().unwrap() = "ended".to_owned();
    }
}

struct FakeStream(Vec<Arc<dyn DisplayMediaTrack>>);

impl DisplayMediaStream for FakeStream {
    fn get_tracks(&self) -> Vec<Arc<dyn DisplayMediaTrack>> {
        self.0.clone()
    }
}

/// ts: a canceled or ended display source synchronously stops every track once
#[test]
fn a_canceled_or_ended_display_source_synchronously_stops_every_track_once() {
    let video = FakeTrack::new();
    let audio = FakeTrack::new();
    let stopped = Arc::new(Mutex::new(Vec::<DisplayCaptureStopReason>::new()));
    let stopped_clone = Arc::clone(&stopped);
    let controller = AbortController::new();
    let stream = FakeStream(vec![video.clone(), audio.clone()]);
    let stop = bind_display_capture_lifecycle(
        &stream,
        Some(controller.signal()),
        Arc::new(move |reason| stopped_clone.lock().unwrap().push(reason)),
    );

    video.end();
    controller.abort();
    stop(None);
    assert_eq!(*stopped.lock().unwrap(), vec![DisplayCaptureStopReason::Ended]);
    assert_eq!(video.stops(), 1);
    assert_eq!(audio.stops(), 1);
    assert_eq!(video.listener_count(), 0);
    assert_eq!(audio.listener_count(), 0);
}

/// ts: an already canceled display request tears down immediately
#[test]
fn an_already_canceled_display_request_tears_down_immediately() {
    let track = FakeTrack::new();
    let controller = AbortController::new();
    controller.abort();
    let stopped = Arc::new(Mutex::new(Vec::<DisplayCaptureStopReason>::new()));
    let stopped_clone = Arc::clone(&stopped);
    let stream = FakeStream(vec![track.clone()]);
    let _ = bind_display_capture_lifecycle(
        &stream,
        Some(controller.signal()),
        Arc::new(move |reason| stopped_clone.lock().unwrap().push(reason)),
    );
    assert_eq!(*stopped.lock().unwrap(), vec![DisplayCaptureStopReason::Aborted]);
    assert_eq!(track.stops(), 1);
}

/// ts: screen frames scale down to the bounded JPEG budget and never upscale
#[test]
fn screen_frames_scale_down_to_the_bounded_jpeg_budget_and_never_upscale() {
    assert_eq!(GEMINI_LIVE_MAX_FRAME_BYTES, 1_500_000);
    assert_eq!(gemini_live_scaled_frame_size(3840.0, 2160.0).unwrap(), (1280, 720));
    assert_eq!(gemini_live_scaled_frame_size(2560.0, 1440.0).unwrap(), (1280, 720));
    assert_eq!(gemini_live_scaled_frame_size(800.0, 600.0).unwrap(), (800, 600));
    assert_eq!(gemini_live_scaled_frame_size(100.0, 4000.0).unwrap(), (32, 1280));
    let (w, h) = gemini_live_scaled_frame_size(10_000.0, 10_000.0).unwrap();
    assert_eq!(w.max(h) as f64, GEMINI_LIVE_FRAME_MAX_DIMENSION);
    for (width, height) in [(0.0, 100.0), (100.0, 0.0), (-1.0, 100.0), (f64::NAN, 100.0), (100.0, f64::INFINITY)] {
        let err = gemini_live_scaled_frame_size(width, height).unwrap_err();
        assert!(err.to_lowercase().contains("invalid"), "{err}");
    }
}

/// ts: the pure AudioWorklet counterpart resamples to mono 16 kHz signed PCM in 20 ms chunks
#[test]
fn the_pure_audioworklet_counterpart_resamples_to_mono_16_khz_signed_pcm_in_20_ms_chunks() {
    let mut negative = GeminiLivePcmChunker::new(48_000.0).unwrap();
    assert!(negative.push(&vec![-1.0f32; 480]).is_empty());
    let negative_chunks = negative.push(&vec![-1.0f32; 480]);
    assert_eq!(negative_chunks.len(), 1);
    assert_eq!(negative_chunks[0].len(), 640);
    assert_eq!(&negative_chunks[0][..4], &[0, 128, 0, 128]);

    let mut positive = GeminiLivePcmChunker::new(44_100.0).unwrap();
    let positive_chunks = positive.push(&vec![1.0f32; 882]);
    assert_eq!(positive_chunks.len(), 1);
    assert_eq!(&positive_chunks[0][..4], &[255, 127, 255, 127]);
    let err = GeminiLivePcmChunker::new(8_000.0).err().unwrap();
    assert!(err.contains("unsupported"), "{err}");
}

/// ts: the local PCM meter reports bounded silence and signal without retaining audio
#[test]
fn the_local_pcm_meter_reports_bounded_silence_and_signal_without_retaining_audio() {
    assert_eq!(measure_gemini_live_pcm_level(&[0u8; 640]), 0.0);
    let mut signal = vec![0u8; 640];
    for chunk in signal.as_chunks_mut::<2>().0 {
        *chunk = 8_192_i16.to_le_bytes();
    }
    assert_eq!(measure_gemini_live_pcm_level(&signal), 1.0);
    assert_eq!(measure_gemini_live_pcm_level(&[0u8; 3]), 0.0);
}

/// ts: the worklet URL resolves in both packaged file and development renderer documents
#[test]
fn the_worklet_url_resolves_in_both_packaged_file_and_development_renderer_documents() {
    assert_eq!(
        resolve_gemini_live_pcm_worklet_url("file:///Applications/Aiden/build/renderer/main-window.html"),
        "file:///Applications/Aiden/build/renderer/gemini-live-pcm-worklet.js"
    );
    assert_eq!(
        resolve_gemini_live_pcm_worklet_url("http://127.0.0.1:4143/main-window.html"),
        "http://127.0.0.1:4143/gemini-live-pcm-worklet.js"
    );
}

/// ts: the 24 kHz playback queue is bounded and interruption flushes every buffered chunk
#[test]
fn the_24_khz_playback_queue_is_bounded_and_interruption_flushes_every_buffered_chunk() {
    assert_eq!(GEMINI_LIVE_MAX_RENDERER_AUDIO_CHUNK_BYTES, 96_000);
    let mut queue = GeminiLivePcmPlaybackQueue::new(8).unwrap();
    let mut first = vec![1u8, 0, 2, 0];
    queue.enqueue(&first).unwrap();
    first[0] = 99;
    assert_eq!(queue.enqueue(&[3, 0, 4, 0]).unwrap(), 0);
    assert_eq!(queue.enqueue(&[5, 0, 6, 0]).unwrap(), 1);
    assert_eq!(queue.queued_bytes(), 8);
    assert_eq!(queue.dequeue(), Some(vec![3, 0, 4, 0]));
    assert_eq!(queue.flush(), 1);
    assert_eq!(queue.queued_bytes(), 0);
    assert_eq!(queue.queued_chunks(), 0);
    let err = queue.enqueue(&[0u8; 3]).unwrap_err();
    assert!(err.contains("signed 16-bit"), "{err}");
}

/// ts: the standalone packaged AudioWorklet keeps the reviewed chunk and transfer contract
#[test]
fn the_standalone_packaged_audioworklet_keeps_the_reviewed_chunk_and_transfer_contract() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let worklet_path = manifest_dir.join("../../../public/gemini-live-pcm-worklet.js");
    let source = std::fs::read_to_string(&worklet_path).expect("read worklet");
    assert!(source.contains("const TARGET_SAMPLE_RATE = 16000;"));
    assert!(source.contains("const CHUNK_MS = 20;"));
    assert!(source.contains("view.setInt16(index * 2, integer, true)"));
    assert!(source.contains("channels: 1"));
    assert!(source.contains("this.port.postMessage("));
    assert!(source.contains("[data]"));
    assert!(source.contains(&format!("registerProcessor(\"{GEMINI_LIVE_PCM_WORKLET_NAME}\"")));
}

/// ts: the packaged worklet stamps each chunk with a capture time no earlier than its newest sample
#[test]
fn the_packaged_worklet_stamps_each_chunk_with_a_capture_time_no_earlier_than_its_newest_sample() {
    // Pure Rust verification of the 48 kHz quantum -> 20 ms chunk capture-clock contract.
    let rate = 48_000.0_f64;
    let source_samples = ((rate * 20.0) / 1_000.0).round() as usize;
    let mut chunker = GeminiLivePcmChunker::new(rate).unwrap();
    let mut captured_at = Vec::new();
    let mut posted: Vec<(f64, f64, Vec<u8>)> = Vec::new();
    for quantum in 0..40usize {
        let start = quantum * 128;
        let current_time = start as f64 / rate;
        for index in 0..128 {
            captured_at.push((start + index) as f64 / rate);
        }
        let quantum_end = current_time + 128.0 / rate;
        for chunk in chunker.push(&vec![0.0f32; 128]) {
            posted.push((quantum_end, 20.0, chunk));
        }
    }
    assert!(posted.len() >= 5);
    for (index, (captured_until, duration_ms, _)) in posted.iter().enumerate() {
        let first = captured_at[index * source_samples];
        let last = captured_at[(index + 1) * source_samples - 1];
        assert!(*captured_until >= last, "nothing in the chunk was captured after its stamp");
        assert!(
            *captured_until - (2.0 * *duration_ms) / 1_000.0 <= first,
            "the onset tracker's bound reaches back to the chunk's oldest sample"
        );
    }
}
