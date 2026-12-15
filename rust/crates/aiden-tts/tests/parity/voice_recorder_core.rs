//! port-of: renderer/lib/voice-recorder-core.test.ts

use aiden_tts::{
    BlobConverter, MICROPHONE_PERMISSION_OFF_MESSAGE, MonotonicClock, TranscribeError, TranscribeOptions,
    VoiceProviderChoice, VoiceTranscriptionApi, microphone_capture_error_message, transcribe_blob, transcribe_pcm16,
    transcription_budget_ms,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use pretty_assertions::assert_eq;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

struct FakeClock {
    now: Mutex<f64>,
}

impl FakeClock {
    fn new(start: f64) -> Arc<Self> {
        Arc::new(Self { now: Mutex::new(start) })
    }
    fn set(&self, ms: f64) {
        *self.now.lock().unwrap() = ms;
    }
}

impl MonotonicClock for FakeClock {
    fn now_ms(&self) -> f64 {
        *self.now.lock().unwrap()
    }
}

struct FakeConverter {
    samples: Vec<f32>,
    on_convert: Option<Box<dyn Fn() + Send + Sync>>,
}

impl FakeConverter {
    fn new(samples: Vec<f32>) -> Self {
        Self { samples, on_convert: None }
    }
}

impl BlobConverter for FakeConverter {
    fn blob_to_base64(&self, _blob: &[u8]) -> Result<String, String> {
        if let Some(cb) = &self.on_convert {
            cb();
        }
        Ok("YXVkaW8=".into())
    }
    fn blob_to_mono_16k(&self, _blob: &[u8]) -> Result<Vec<f32>, String> {
        if let Some(cb) = &self.on_convert {
            cb();
        }
        Ok(self.samples.clone())
    }
}

#[derive(Default)]
struct FakeApi {
    cloud_calls: Mutex<Vec<(String, String, String, Option<String>, String)>>,
    local_calls: Mutex<Vec<(Vec<i16>, String, String)>>,
    cancelled_cloud: Mutex<Vec<String>>,
    cancelled_local: Mutex<Vec<String>>,
    cloud_reply: Mutex<Option<Box<dyn Fn(&str) -> String + Send + Sync>>>,
    local_reply: Mutex<Option<Box<dyn Fn(&str) -> String + Send + Sync>>>,
}

/// Waits for a detached cancellation call (TS cancellation IPC is fired without awaiting it).
fn pause_ms(ms: u64) {
    let pair = (Mutex::new(()), Condvar::new());
    let guard = pair.0.lock().unwrap();
    drop(pair.1.wait_timeout(guard, Duration::from_millis(ms)));
}

fn wait_for_cancel(list: &Mutex<Vec<String>>, expected: &str) {
    for _ in 0..500 {
        if list.lock().unwrap().iter().any(|id| id == expected) {
            return;
        }
        pause_ms(1);
    }
    panic!("expected cancellation {expected:?}, got {:?}", list.lock().unwrap());
}

/// A provider call that never returns, and a cancellation call that does not return either
/// (`new Promise<string>(() => {})` / `new Promise<void>(() => {})` in the TS test).
struct HangingApi {
    started: Mutex<bool>,
    started_cv: Condvar,
    released: Mutex<bool>,
    released_cv: Condvar,
    cancelled_cloud: Mutex<Vec<String>>,
    cancelled_local: Mutex<Vec<String>>,
}

impl HangingApi {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            started: Mutex::new(false),
            started_cv: Condvar::new(),
            released: Mutex::new(false),
            released_cv: Condvar::new(),
            cancelled_cloud: Mutex::new(Vec::new()),
            cancelled_local: Mutex::new(Vec::new()),
        })
    }
    fn wait_started(&self) {
        let mut started = self.started.lock().unwrap();
        while !*started {
            started = self.started_cv.wait(started).unwrap();
        }
    }
    fn begin_call(&self) {
        *self.started.lock().unwrap() = true;
        self.started_cv.notify_all();
        let mut released = self.released.lock().unwrap();
        while !*released {
            released = self.released_cv.wait(released).unwrap();
        }
    }
    fn block_cancel(&self) {
        let mut released = self.released.lock().unwrap();
        while !*released {
            released = self.released_cv.wait(released).unwrap();
        }
    }
    fn release(&self) {
        *self.released.lock().unwrap() = true;
        self.released_cv.notify_all();
    }
}

impl VoiceTranscriptionApi for HangingApi {
    fn transcribe_cloud(
        &self,
        _base64_audio: &str,
        _mime_type: &str,
        _provider: &str,
        _model: Option<&str>,
        _operation_id: &str,
    ) -> Result<String, String> {
        self.begin_call();
        Ok("late".into())
    }
    fn transcribe_local(&self, _pcm16: &[i16], _model_id: &str, _operation_id: &str) -> Result<String, String> {
        self.begin_call();
        Ok("late".into())
    }
    fn cancel_cloud(&self, operation_id: &str) {
        self.cancelled_cloud.lock().unwrap().push(operation_id.to_owned());
        self.block_cancel();
    }
    fn cancel_local(&self, operation_id: &str) {
        self.cancelled_local.lock().unwrap().push(operation_id.to_owned());
        self.block_cancel();
    }
}

impl VoiceTranscriptionApi for FakeApi {
    fn transcribe_cloud(
        &self,
        base64_audio: &str,
        mime_type: &str,
        provider: &str,
        model: Option<&str>,
        operation_id: &str,
    ) -> Result<String, String> {
        self.cloud_calls.lock().unwrap().push((
            base64_audio.to_owned(),
            mime_type.to_owned(),
            provider.to_owned(),
            model.map(str::to_owned),
            operation_id.to_owned(),
        ));
        if let Some(f) = self.cloud_reply.lock().unwrap().as_ref() {
            Ok(f(operation_id))
        } else {
            Ok("  spoken text  ".into())
        }
    }
    fn transcribe_local(&self, pcm16: &[i16], model_id: &str, operation_id: &str) -> Result<String, String> {
        self.local_calls.lock().unwrap().push((pcm16.to_vec(), model_id.to_owned(), operation_id.to_owned()));
        if let Some(f) = self.local_reply.lock().unwrap().as_ref() {
            Ok(f(operation_id))
        } else {
            Ok("  spoken text  ".into())
        }
    }
    fn cancel_cloud(&self, operation_id: &str) {
        self.cancelled_cloud.lock().unwrap().push(operation_id.to_owned());
    }
    fn cancel_local(&self, operation_id: &str) {
        self.cancelled_local.lock().unwrap().push(operation_id.to_owned());
    }
}

/// ts: microphone capture errors preserve actionable device and permission causes
#[test]
fn microphone_capture_errors_preserve_actionable_device_and_permission_causes() {
    assert_eq!(microphone_capture_error_message(Some("NotAllowedError")), MICROPHONE_PERMISSION_OFF_MESSAGE);
    assert_eq!(microphone_capture_error_message(Some("SecurityError")), MICROPHONE_PERMISSION_OFF_MESSAGE);
    assert!(microphone_capture_error_message(Some("NotFoundError")).contains("No microphone was found"));
    assert!(microphone_capture_error_message(Some("NotReadableError")).contains("other apps using it"));
    assert!(microphone_capture_error_message(Some("AbortError")).contains("interrupted"));
    assert!(microphone_capture_error_message(Some("Other")).contains("could not start"));
    assert!(microphone_capture_error_message(None).contains("could not start"));
}

/// ts: permission recovery tells users that macOS requires an app restart
#[test]
fn permission_recovery_tells_users_that_macos_requires_an_app_restart() {
    assert!(MICROPHONE_PERMISSION_OFF_MESSAGE.contains("restart Aiden"));
}

fn test_late_conversion(provider: VoiceProviderChoice, name: &str) {
    let clock = FakeClock::new(0.0);
    let clock_cb = Arc::clone(&clock);
    let budget = transcription_budget_ms(provider, None) as f64;
    let conv = FakeConverter { samples: vec![0.25], on_convert: Some(Box::new(move || clock_cb.set(budget))) };
    let api = Arc::new(FakeApi::default());
    let err = transcribe_blob(
        b"audio",
        "audio/webm",
        &TranscribeOptions {
            provider,
            local_model: Some("parakeet".into()),
            model: None,
            operation_id: format!("late-{name}"),
            audio_seconds: None,
            aborted: None,
        },
        &conv,
        &api,
        clock.as_ref(),
    )
    .unwrap_err();
    assert_eq!(err, TranscribeError::Timeout);
    assert_eq!(api.cloud_calls.lock().unwrap().len(), 0);
    assert_eq!(api.local_calls.lock().unwrap().len(), 0);
    let (list, expected) = if provider == VoiceProviderChoice::Local {
        (&api.cancelled_local, format!("late-{name}"))
    } else {
        (&api.cancelled_cloud, format!("late-{name}"))
    };
    wait_for_cancel(list, &expected);
    assert_eq!(*list.lock().unwrap(), vec![expected]);
}

/// ts: ${provider} conversion completing after the deadline cannot dispatch transcription
#[test]
fn provider_conversion_completing_after_the_deadline_cannot_dispatch_transcription() {
    for (provider, name) in [
        (VoiceProviderChoice::OpenAi, "openai"),
        (VoiceProviderChoice::Gemini, "gemini"),
        (VoiceProviderChoice::Local, "local"),
    ] {
        test_late_conversion(provider, name);
    }
}

fn test_successful_conversion(provider: VoiceProviderChoice, expected_provider: &str) {
    let clock = FakeClock::new(0.0);
    let conv = FakeConverter::new(vec![0.25]);
    let api = Arc::new(FakeApi::default());
    let text = transcribe_blob(
        b"audio",
        "audio/webm",
        &TranscribeOptions {
            provider,
            local_model: Some("parakeet".into()),
            model: Some("selected-model".into()),
            operation_id: "successful".into(),
            audio_seconds: None,
            aborted: None,
        },
        &conv,
        &api,
        clock.as_ref(),
    )
    .unwrap();
    assert_eq!(text, "spoken text");
    if provider == VoiceProviderChoice::Local {
        let calls = api.local_calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].2, "successful");
    } else {
        let calls = api.cloud_calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].2, expected_provider);
        assert_eq!(calls[0].4, "successful");
    }
    assert!(api.cancelled_cloud.lock().unwrap().is_empty());
    assert!(api.cancelled_local.lock().unwrap().is_empty());
}

/// ts: ${provider} successful conversion preserves dispatch and clears its deadline
#[test]
fn provider_successful_conversion_preserves_dispatch_and_clears_its_deadline() {
    for (provider, name) in [
        (VoiceProviderChoice::OpenAi, "openai"),
        (VoiceProviderChoice::Gemini, "gemini"),
        (VoiceProviderChoice::Local, "local"),
    ] {
        test_successful_conversion(provider, name);
    }
}

/// ts: local transcription sends clamped, rounded PCM16 samples as binary
#[test]
fn local_transcription_sends_clamped_rounded_pcm16_samples_as_binary() {
    let clock = FakeClock::new(0.0);
    let conv = FakeConverter::new(vec![0.0, 0.25, -0.25, 1.5, -1.5, 1.0, -1.0]);
    let api = Arc::new(FakeApi::default());
    let text = transcribe_blob(
        b"audio",
        "audio/webm",
        &TranscribeOptions {
            provider: VoiceProviderChoice::Local,
            local_model: Some("parakeet-v3".into()),
            model: None,
            operation_id: "pcm16".into(),
            audio_seconds: None,
            aborted: None,
        },
        &conv,
        &api,
        clock.as_ref(),
    )
    .unwrap();
    assert_eq!(text, "spoken text");
    let calls = api.local_calls.lock().unwrap();
    assert_eq!(calls[0].0, vec![0, 8192, -8192, 32767, -32767, 32767, -32767]);
    assert_eq!(calls[0].1, "parakeet-v3");
    assert_eq!(calls[0].2, "pcm16");
}

/// ts: caller abort still invalidates conversion before dispatch
#[test]
fn caller_abort_still_invalidates_conversion_before_dispatch() {
    let clock = FakeClock::new(0.0);
    let aborted = Arc::new(AtomicBool::new(false));
    let aborted_cb = Arc::clone(&aborted);
    let conv = FakeConverter {
        samples: vec![0.25],
        on_convert: Some(Box::new(move || aborted_cb.store(true, Ordering::SeqCst))),
    };
    let api = Arc::new(FakeApi::default());
    let err = transcribe_blob(
        b"audio",
        "audio/webm",
        &TranscribeOptions {
            provider: VoiceProviderChoice::OpenAi,
            local_model: None,
            model: None,
            operation_id: "aborted".into(),
            audio_seconds: None,
            aborted: Some(aborted),
        },
        &conv,
        &api,
        clock.as_ref(),
    )
    .unwrap_err();
    assert_eq!(err, TranscribeError::Aborted);
    assert_eq!(api.cloud_calls.lock().unwrap().len(), 0);
}

/// ts: an active request times out without awaiting cancellation IPC
#[test]
fn an_active_request_times_out_without_awaiting_cancellation_ipc() {
    let clock = FakeClock::new(0.0);
    let budget = transcription_budget_ms(VoiceProviderChoice::OpenAi, None) as f64;
    let api = HangingApi::new();
    let (tx, rx) = std::sync::mpsc::channel();
    {
        let clock = Arc::clone(&clock);
        let api = Arc::clone(&api);
        std::thread::spawn(move || {
            let conv = FakeConverter::new(vec![0.25]);
            let outcome = transcribe_blob(
                b"audio",
                "audio/webm",
                &TranscribeOptions {
                    provider: VoiceProviderChoice::OpenAi,
                    local_model: None,
                    model: None,
                    operation_id: "active-timeout".into(),
                    audio_seconds: None,
                    aborted: None,
                },
                &conv,
                &api,
                clock.as_ref(),
            );
            tx.send(outcome).ok();
        });
    }
    api.wait_started();
    clock.set(budget);
    let outcome = rx.recv_timeout(Duration::from_secs(2)).expect("the budget cuts off a request that never returns");
    assert_eq!(outcome.unwrap_err(), TranscribeError::Timeout);
    wait_for_cancel(&api.cancelled_cloud, "active-timeout");
    assert_eq!(*api.cancelled_cloud.lock().unwrap(), vec!["active-timeout"]);
    assert!(api.cancelled_local.lock().unwrap().is_empty());
    api.release();
}

fn test_budget_boundary(provider: VoiceProviderChoice, name: &str, offset: i64) {
    let clock = FakeClock::new(0.0);
    let clock_cb = Arc::clone(&clock);
    let budget = transcription_budget_ms(provider, None) as i64;
    let conv = FakeConverter {
        samples: vec![0.25],
        on_convert: Some(Box::new(move || clock_cb.set((budget + offset) as f64))),
    };
    let api = Arc::new(FakeApi::default());
    let res = transcribe_blob(
        b"audio",
        "audio/webm",
        &TranscribeOptions {
            provider,
            local_model: Some("parakeet".into()),
            model: None,
            operation_id: format!("sync-{name}"),
            audio_seconds: None,
            aborted: None,
        },
        &conv,
        &api,
        clock.as_ref(),
    );
    if offset < 0 {
        assert_eq!(res.unwrap(), "spoken text");
        assert_eq!(api.cloud_calls.lock().unwrap().len() + api.local_calls.lock().unwrap().len(), 1);
        assert!(api.cancelled_cloud.lock().unwrap().is_empty());
        assert!(api.cancelled_local.lock().unwrap().is_empty());
    } else {
        assert_eq!(res.unwrap_err(), TranscribeError::Timeout);
        assert_eq!(api.cloud_calls.lock().unwrap().len(), 0);
        assert_eq!(api.local_calls.lock().unwrap().len(), 0);
        let (list, expected) = if provider == VoiceProviderChoice::Local {
            (&api.cancelled_local, format!("sync-{name}"))
        } else {
            (&api.cancelled_cloud, format!("sync-{name}"))
        };
        wait_for_cancel(list, &expected);
        assert_eq!(*list.lock().unwrap(), vec![expected]);
    }
}

/// ts: ${provider} checks elapsed time after synchronous encoding at budget ${offset}
#[test]
fn provider_checks_elapsed_time_after_synchronous_encoding_at_budget_offset() {
    for (provider, name) in [
        (VoiceProviderChoice::OpenAi, "openai"),
        (VoiceProviderChoice::Gemini, "gemini"),
        (VoiceProviderChoice::Local, "local"),
    ] {
        for offset in [-1, 0, 1] {
            test_budget_boundary(provider, name, offset);
        }
    }
}

/// ts: captured on-device PCM reaches the model as is, with no decode step
#[test]
fn captured_on_device_pcm_reaches_the_model_as_is_with_no_decode_step() {
    let clock = FakeClock::new(0.0);
    let api = Arc::new(FakeApi::default());
    *api.local_reply.lock().unwrap() = Some(Box::new(|_| "  hello there  ".into()));
    let pcm = [0i16, 8192, -8192, 32767];
    let text = transcribe_pcm16(
        &pcm,
        &TranscribeOptions {
            provider: VoiceProviderChoice::Local,
            local_model: Some("parakeet-v3".into()),
            model: None,
            operation_id: "captured".into(),
            audio_seconds: None,
            aborted: None,
        },
        &api,
        clock.as_ref(),
    )
    .unwrap();
    assert_eq!(text, "hello there");
    let calls = api.local_calls.lock().unwrap();
    assert_eq!(calls[0].0, vec![0, 8192, -8192, 32767]);
    assert_eq!(calls[0].1, "parakeet-v3");
    assert_eq!(calls[0].2, "captured");
}

/// ts: captured on-device PCM that outlasts its budget is cancelled in main
#[test]
fn captured_on_device_pcm_that_outlasts_its_budget_is_cancelled_in_main() {
    let clock = FakeClock::new(0.0);
    let budget = transcription_budget_ms(VoiceProviderChoice::Local, Some(1.0)) as f64;
    let api = HangingApi::new();
    let (tx, rx) = std::sync::mpsc::channel();
    {
        let clock = Arc::clone(&clock);
        let api = Arc::clone(&api);
        std::thread::spawn(move || {
            let pcm = vec![0i16; 16_000];
            let outcome = transcribe_pcm16(
                &pcm,
                &TranscribeOptions {
                    provider: VoiceProviderChoice::Local,
                    local_model: Some("parakeet-v3".into()),
                    model: None,
                    operation_id: "slow-local".into(),
                    audio_seconds: Some(1.0),
                    aborted: None,
                },
                &api,
                clock.as_ref(),
            );
            tx.send(outcome).ok();
        });
    }
    api.wait_started();
    clock.set(budget);
    let outcome =
        rx.recv_timeout(Duration::from_secs(2)).expect("the budget cuts off an on-device request that never returns");
    assert_eq!(outcome.unwrap_err(), TranscribeError::Timeout);
    wait_for_cancel(&api.cancelled_local, "slow-local");
    assert_eq!(*api.cancelled_local.lock().unwrap(), vec!["slow-local"]);
    api.release();
}

fn test_long_cloud_recording(provider: VoiceProviderChoice, name: &str) {
    let mut samples = vec![0.0f32; 150 * 16_000];
    for (idx, s) in samples.iter_mut().enumerate() {
        *s = if idx % 2 == 0 { 0.4 } else { -0.4 };
    }
    for s in &mut samples[70 * 16_000..71 * 16_000] {
        *s = 0.0;
    }
    let clock = FakeClock::new(0.0);
    let conv = FakeConverter::new(samples);
    let api = Arc::new(FakeApi::default());
    *api.cloud_reply.lock().unwrap() =
        Some(Box::new(|id| if id.contains("-c0-") { "first half".into() } else { "second half".into() }));

    let text = transcribe_blob(
        b"audio",
        "audio/webm",
        &TranscribeOptions {
            provider,
            local_model: None,
            model: Some("whisper-1".into()),
            operation_id: "long".into(),
            audio_seconds: Some(150.0),
            aborted: None,
        },
        &conv,
        &api,
        clock.as_ref(),
    )
    .unwrap();
    assert_eq!(text, "first half second half");
    // The chunks are sent together: their order on the wire is not fixed, their identities are.
    let mut calls = api.cloud_calls.lock().unwrap();
    calls.sort_by(|a, b| a.4.cmp(&b.4));
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].1, "audio/wav");
    assert_eq!(calls[0].2, name);
    assert_eq!(calls[0].4, "long-c0-0");
    assert_eq!(calls[1].1, "audio/wav");
    assert_eq!(calls[1].2, name);
    assert_eq!(calls[1].4, "long-c1-0");

    let first_bytes = BASE64.decode(&calls[0].0).unwrap().len() - 44;
    assert!(first_bytes > 70 * 32_000 && first_bytes < 71 * 32_000);
}

/// ts: a long ${provider} recording is sent as WAV chunks cut at a pause, and the texts join in order
#[test]
fn a_long_provider_recording_is_sent_as_wav_chunks_cut_at_a_pause_and_the_texts_join_in_order() {
    for (provider, name) in [(VoiceProviderChoice::OpenAi, "openai"), (VoiceProviderChoice::Gemini, "gemini")] {
        test_long_cloud_recording(provider, name);
    }
}

/// Five minutes of speech: several chunks.
fn chunked_options(id: &str) -> TranscribeOptions {
    TranscribeOptions {
        provider: VoiceProviderChoice::OpenAi,
        local_model: None,
        model: None,
        operation_id: id.into(),
        audio_seconds: Some(300.0),
        aborted: None,
    }
}

/// A provider that counts the requests in flight and fails chosen chunk attempts.
#[derive(Default)]
struct ChunkApi {
    in_flight: Mutex<(usize, usize)>,
    ids: Mutex<Vec<String>>,
    failures: Vec<(&'static str, &'static str)>,
}

impl VoiceTranscriptionApi for ChunkApi {
    fn transcribe_cloud(&self, _: &str, _: &str, _: &str, _: Option<&str>, id: &str) -> Result<String, String> {
        {
            let mut flight = self.in_flight.lock().unwrap();
            flight.0 += 1;
            flight.1 = flight.1.max(flight.0);
        }
        self.ids.lock().unwrap().push(id.to_owned());
        pause_ms(30);
        self.in_flight.lock().unwrap().0 -= 1;
        match self.failures.iter().find(|(suffix, _)| id.ends_with(suffix)) {
            Some((_, message)) => Err((*message).to_owned()),
            None => Ok(id.split("-c").nth(1).unwrap_or_default().split('-').next().unwrap_or_default().to_owned()),
        }
    }
    fn transcribe_local(&self, _: &[i16], _: &str, _: &str) -> Result<String, String> {
        Err("not local".into())
    }
    fn cancel_cloud(&self, _: &str) {}
    fn cancel_local(&self, _: &str) {}
}

fn transcribe_five_minutes(api: &Arc<ChunkApi>) -> Result<String, TranscribeError> {
    let samples = (0..300 * 16_000).map(|i| if i % 2 == 0 { 0.4 } else { -0.4 }).collect();
    let clock = FakeClock::new(0.0);
    transcribe_blob(b"audio", "audio/wav", &chunked_options("five"), &FakeConverter::new(samples), api, clock.as_ref())
}

/// rust-only: chunk requests overlap, at most three at once, and one rate-limited chunk is retried in place
#[test]
fn chunk_requests_overlap_at_most_three_at_once_and_a_rate_limited_chunk_is_retried() {
    let api = Arc::new(ChunkApi {
        failures: vec![("-c1-0", "Transcription failed: 429 Too Many Requests")],
        ..ChunkApi::default()
    });
    assert_eq!(transcribe_five_minutes(&api).unwrap(), "0 1 2 3 4 5");
    let most = api.in_flight.lock().unwrap().1;
    assert!(most > 1 && most <= 3, "{most} requests at once");
    assert!(api.ids.lock().unwrap().contains(&"five-c1-1".to_owned()));
    assert_eq!(api.ids.lock().unwrap().len(), 7);
}

/// rust-only: a final chunk failure is reported as it is and no later chunk is sent
#[test]
fn a_final_chunk_failure_is_reported_and_stops_the_rest() {
    let refused = "Transcription failed: 401 Unauthorized";
    let api = Arc::new(ChunkApi { failures: vec![("-c0-0", refused)], ..ChunkApi::default() });
    assert_eq!(transcribe_five_minutes(&api).unwrap_err(), TranscribeError::Other(refused.into()));
    assert!(!api.ids.lock().unwrap().contains(&"five-c0-1".to_owned()), "a client error is final");

    let limited = "Transcription failed: 503 Unavailable";
    let api = Arc::new(ChunkApi { failures: vec![("-c0-0", limited), ("-c0-1", limited)], ..ChunkApi::default() });
    assert_eq!(transcribe_five_minutes(&api).unwrap_err(), TranscribeError::Other(limited.into()));
    assert_eq!(api.ids.lock().unwrap().iter().filter(|id| id.starts_with("five-c0-")).count(), 2);
}
