//! port-of: renderer/lib/pcm-recorder.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_live::live_pcm_capture::{
    MAX_PCM_SAMPLES, PCM_MAX_RECORDING_SAMPLES, PcmRecorder, PcmRecorderState, pcm16_from_chunks, pcm16_from_ipc,
};

/// ts: a stopped recording hands over every sample, including the worklet's tail
#[test]
fn a_stopped_recording_hands_over_every_sample_including_the_worklets_tail() {
    let stops = Arc::new(AtomicUsize::new(0));
    let stops_clone = Arc::clone(&stops);
    let mut recorder = PcmRecorder::new(16_000.0, PCM_MAX_RECORDING_SAMPLES);
    recorder.set_onstop(Arc::new(move || {
        stops_clone.fetch_add(1, Ordering::SeqCst);
    }));
    recorder.start();
    recorder.push_samples(&vec![0.5f32; 1_600]);
    recorder.stop();
    assert_eq!(recorder.state(), PcmRecorderState::Inactive);
    assert!(recorder.flush_requested);
    recorder.push_samples(&vec![-0.25f32; 400]);
    recorder.on_flushed();

    let pcm = recorder.take_pcm();
    assert_eq!(pcm.len(), 2_000);
    assert_eq!(pcm[0], 16_384);
    assert_eq!(pcm[1_999], -8_192);
    assert_eq!(stops.load(Ordering::SeqCst), 1);
    assert_eq!(recorder.close_count(), 1);
}

/// ts: an audio thread that never drains still delivers what arrived
#[test]
fn an_audio_thread_that_never_drains_still_delivers_what_arrived() {
    let stops = Arc::new(AtomicUsize::new(0));
    let stops_clone = Arc::clone(&stops);
    let mut recorder = PcmRecorder::new(16_000.0, PCM_MAX_RECORDING_SAMPLES);
    recorder.set_onstop(Arc::new(move || {
        stops_clone.fetch_add(1, Ordering::SeqCst);
    }));
    recorder.start();
    recorder.push_samples(&vec![0.5f32; 1_600]);
    recorder.stop();
    assert_eq!(stops.load(Ordering::SeqCst), 0);
    let generation = recorder.flush_generation();
    recorder.flush_timeout(generation);
    assert_eq!(stops.load(Ordering::SeqCst), 1);
    assert_eq!(recorder.take_pcm().len(), 1_600);
}

/// ts: a discarded recording never reports a stop, even if the drain lands late
#[test]
fn a_discarded_recording_never_reports_a_stop_even_if_the_drain_lands_late() {
    let stops = Arc::new(AtomicUsize::new(0));
    let stops_clone = Arc::clone(&stops);
    let mut recorder = PcmRecorder::new(16_000.0, PCM_MAX_RECORDING_SAMPLES);
    recorder.set_onstop(Arc::new(move || {
        stops_clone.fetch_add(1, Ordering::SeqCst);
    }));
    recorder.start();
    recorder.push_samples(&vec![0.5f32; 1_600]);
    recorder.stop();
    recorder.dispose();
    recorder.on_flushed();
    assert_eq!(stops.load(Ordering::SeqCst), 0);
    assert_eq!(recorder.close_count(), 1);
    recorder.dispose();
    assert_eq!(recorder.close_count(), 1);
}

/// ts: a recording that reaches the on-device limit keeps exactly the limit and asks to stop once
#[test]
fn a_recording_that_reaches_the_on_device_limit_keeps_exactly_the_limit_and_asks_to_stop_once() {
    let limits = Arc::new(AtomicUsize::new(0));
    let stops = Arc::new(AtomicUsize::new(0));
    let live = Arc::new(Mutex::new(Vec::<usize>::new()));
    let mut recorder = PcmRecorder::new(16_000.0, 4_000);
    let l = Arc::clone(&limits);
    recorder.set_onlimit(Arc::new(move || {
        l.fetch_add(1, Ordering::SeqCst);
    }));
    let s = Arc::clone(&stops);
    recorder.set_onstop(Arc::new(move || {
        s.fetch_add(1, Ordering::SeqCst);
    }));
    let live_clone = Arc::clone(&live);
    recorder.set_onchunk(Arc::new(move |chunk| {
        live_clone.lock().unwrap().push(chunk.len() / 2);
    }));
    recorder.start();

    recorder.push_samples(&vec![0.5f32; 3_200]);
    assert_eq!(limits.load(Ordering::SeqCst), 0);
    recorder.push_samples(&vec![0.5f32; 3_200]);
    recorder.push_samples(&vec![0.5f32; 3_200]);
    assert_eq!(limits.load(Ordering::SeqCst), 1);
    assert_eq!(live.lock().unwrap().iter().sum::<usize>(), 4_000);

    recorder.stop();
    recorder.push_samples(&vec![0.25f32; 800]);
    recorder.on_flushed();
    let pcm = recorder.take_pcm();
    assert_eq!(pcm.len(), 4_000);
    assert_eq!(pcm[3_999], 16_384);
    assert_eq!(limits.load(Ordering::SeqCst), 1);
    assert_eq!(stops.load(Ordering::SeqCst), 1);
}

/// ts: audio captured before start reaches the live listener first, so it sees the recording from its start
#[test]
fn audio_captured_before_start_reaches_the_live_listener_first_so_it_sees_the_recording_from_its_start() {
    let mut recorder = PcmRecorder::new(16_000.0, PCM_MAX_RECORDING_SAMPLES);
    let live = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
    let live_clone = Arc::clone(&live);
    recorder.set_onchunk(Arc::new(move |chunk| {
        live_clone.lock().unwrap().push(chunk.to_vec());
    }));
    recorder.push_samples(&vec![0.25f32; 1_600]);
    recorder.push_samples(&vec![0.25f32; 1_600]);
    assert_eq!(live.lock().unwrap().len(), 0, "nothing is live before the recording starts");
    recorder.start();
    recorder.push_samples(&vec![0.5f32; 1_600]);
    let heard = pcm16_from_chunks(&live.lock().unwrap());
    let kept = recorder.take_pcm();
    assert_eq!(heard.len(), 3_200);
    assert_eq!(heard, kept);
    assert_eq!(heard[0], 8_192);
    recorder.start();
    assert_eq!(live.lock().unwrap().len(), 2, "starting again replays nothing");
    recorder.dispose();
}

/// ts: the renderer's recording limit never exceeds what main accepts for on-device transcription
#[test]
fn the_renderers_recording_limit_never_exceeds_what_main_accepts_for_on_device_transcription() {
    const { assert!(PCM_MAX_RECORDING_SAMPLES > 0) };
    const { assert!(PCM_MAX_RECORDING_SAMPLES <= MAX_PCM_SAMPLES) };
    let bytes = vec![0u8; PCM_MAX_RECORDING_SAMPLES * 2];
    assert!(pcm16_from_ipc(&bytes, MAX_PCM_SAMPLES).is_ok());
}
