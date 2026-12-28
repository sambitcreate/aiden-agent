//! Parity tests for `main/services/local-speech-process-core.test.ts`.
//! port-of: main/services/local-speech-process-core.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_voice::local_speech::catalog::speech_model;
use aiden_voice::local_speech::lane::LocalSpeechLane;
use aiden_voice::local_speech::process_core::{
    LocalSpeechProcessClient, LocalSpeechProcessPort, ProcessClientError, ProcessDeadlines, ProcessParentMessage,
    ProcessTranscribeInput, ProcessWorkerMessage, WorkerAudioInput, run_with_crash_retry, transcribe_deadline_ms,
};
use aiden_voice::operation_gate::transcription_budget_ms;

struct FakePort {
    sent: Mutex<Vec<ProcessParentMessage>>,
    kills: AtomicUsize,
}

impl FakePort {
    fn new() -> Arc<Self> {
        Arc::new(Self { sent: Mutex::new(Vec::new()), kills: AtomicUsize::new(0) })
    }

    fn sent_count(&self) -> usize {
        self.sent.lock().unwrap().len()
    }

    fn kills(&self) -> usize {
        self.kills.load(Ordering::SeqCst)
    }
}

impl LocalSpeechProcessPort for FakePort {
    fn post_message(&self, message: ProcessParentMessage) {
        self.sent.lock().unwrap().push(message);
    }
    fn kill(&self) {
        self.kills.fetch_add(1, Ordering::SeqCst);
    }
}

fn transcribe_input(pcm: Vec<i16>) -> ProcessTranscribeInput {
    let spec = *speech_model("parakeet-v3").unwrap();
    ProcessTranscribeInput {
        model_id: spec.id.to_string(),
        model_directory: "/tmp/model".to_string(),
        spec,
        audio: WorkerAudioInput::Pcm16(pcm),
        language: None,
        translate: false,
        trim_silence: true,
        vad_model_path: "/tmp/silero_vad.onnx".to_string(),
    }
}

/// ts: process client resolves a transcribe result and fails in-flight work on exit
#[test]
fn process_client_resolves_transcribe_and_fails_in_flight_work_on_exit() {
    let port = FakePort::new();
    let client = LocalSpeechProcessClient::new(port.clone(), ProcessDeadlines::default(), None);

    let req1 = client.start_transcribe(transcribe_input(vec![0; 16_000])).unwrap();
    assert_eq!(port.sent_count(), 1);
    client.handle_message(ProcessWorkerMessage::TranscribeResult {
        request_id: req1.clone(),
        text: "hello".to_string(),
        language: Some("en".to_string()),
        decode_ms: 5,
    });
    let res = client.take_transcribe_result(&req1).unwrap().unwrap();
    assert_eq!(res.text, "hello");
    assert_eq!(res.language.as_deref(), Some("en"));
    assert_eq!(res.decode_ms, 5);

    let req2 = client.start_transcribe(transcribe_input(vec![0; 16_000])).unwrap();
    client.handle_exit(1);
    let err = client.take_transcribe_result(&req2).unwrap().unwrap_err();
    assert!(err.is_crash());
    assert!(err.to_string().contains("exit 1"));
    client.dispose();
}

/// ts: worker failures surface their message and code
#[test]
fn worker_failures_surface_their_message_and_code() {
    let port = FakePort::new();
    let client = LocalSpeechProcessClient::new(port, ProcessDeadlines::default(), None);
    let req = client.start_transcribe(transcribe_input(vec![0; 16_000])).unwrap();
    client.handle_message(ProcessWorkerMessage::Failure {
        request_id: req.clone(),
        message: "The selected voice model isn't downloaded.".to_string(),
        code: "model-missing".to_string(),
    });
    let err = client.take_transcribe_result(&req).unwrap().unwrap_err();
    assert!(!err.is_crash());
    assert_eq!(err.code(), Some("model-missing"));
    assert!(err.to_string().contains("isn't downloaded"));
    client.dispose();
}

/// ts: an engine that cannot start fails with restart advice, not the loader's wording
#[test]
fn engine_unavailable_fails_with_restart_advice_not_loader_wording() {
    let port = FakePort::new();
    let client = LocalSpeechProcessClient::new(port, ProcessDeadlines::default(), None);
    let req = client.start_transcribe(transcribe_input(vec![0; 16_000])).unwrap();
    client.handle_message(ProcessWorkerMessage::Failure {
        request_id: req.clone(),
        message: "On-device engine failed to load: dlopen(sherpa-onnx.node) image not found".to_string(),
        code: "engine-unavailable".to_string(),
    });
    let err = client.take_transcribe_result(&req).unwrap().unwrap_err();
    assert_eq!(err.code(), Some("engine-unavailable"));
    let msg = err.to_string();
    assert!(msg.contains("couldn't start"), "{msg}");
    assert!(msg.contains("Restart Aiden"), "{msg}");
    assert!(!msg.contains("dlopen") && !msg.contains("Download"), "{msg}");
    client.dispose();
}

/// ts: an invalid-request failure is a plain error and is not retried
#[test]
fn invalid_request_failure_is_not_retried() {
    let mut attempts = 0u32;
    let err = run_with_crash_retry::<String>(
        |_| {
            attempts += 1;
            Err(ProcessClientError::WorkerFailure {
                code: "invalid-request".to_string(),
                message: "Invalid on-device transcription request.".to_string(),
            })
        },
        || false,
        |_, _| panic!("not a crash"),
    )
    .unwrap_err();
    assert_eq!(err.code(), Some("invalid-request"));
    assert_eq!(attempts, 1);
}

/// ts: deadlines scale with audio length
#[test]
fn deadlines_scale_with_audio_length() {
    assert_eq!(transcribe_deadline_ms(3.0), 120_000);
    assert_eq!(transcribe_deadline_ms(600.0), 12_000_000);
}

/// renderer/shared/local-speech-budget.ts:5-6: the first start of a native engine can take far
/// longer than 15 s.
#[test]
fn an_engine_has_thirty_seconds_to_answer_and_three_minutes_to_load() {
    let client = LocalSpeechProcessClient::new(FakePort::new(), ProcessDeadlines::default(), None);
    let status = client.start_status(None).unwrap();
    client.advance_ms(29_999);
    assert!(client.take_status_result(&status).is_none());
    client.advance_ms(1);
    assert!(client.take_status_result(&status).unwrap().unwrap_err().is_crash());

    let client = LocalSpeechProcessClient::new(FakePort::new(), ProcessDeadlines::default(), None);
    let model = *speech_model("parakeet-v3").unwrap();
    let load = client.start_load(model.id.to_owned(), "/models/parakeet-v3".to_owned(), model, None).unwrap();
    client.advance_ms(179_999);
    assert!(client.take_result(&load).is_none());
    client.advance_ms(1);
    assert!(client.take_result(&load).unwrap().unwrap_err().is_crash());
}

/// ts: a hung request kills the worker and rejects as a crash
#[test]
fn a_hung_request_kills_the_worker_and_rejects_as_a_crash() {
    let port = FakePort::new();
    let hangs = Arc::new(AtomicUsize::new(0));
    let hangs_cb = Arc::clone(&hangs);
    let client = LocalSpeechProcessClient::new(
        port.clone(),
        ProcessDeadlines { status_ms: 5, load_ms: 5, transcribe_override_ms: Some(5) },
        Some(Arc::new(move || {
            hangs_cb.fetch_add(1, Ordering::SeqCst);
        })),
    );
    let req = client.start_status(None).unwrap();
    client.advance_ms(5);
    let err = client.take_status_result(&req).unwrap().unwrap_err();
    assert!(err.is_crash());
    assert!(err.to_string().contains("hang"));
    assert_eq!(hangs.load(Ordering::SeqCst), 1);
    assert_eq!(port.kills(), 1);
    client.dispose();
}

/// ts: crash retries once in a fresh worker, then fails clearly; the lane survives
#[test]
fn crash_retries_once_in_fresh_worker_then_fails_clearly() {
    let mut attempts = Vec::new();
    let err = run_with_crash_retry::<&str>(
        |n| {
            attempts.push(n);
            Err(ProcessClientError::Crash("exit 9".to_string()))
        },
        || false,
        |_, _| {},
    )
    .unwrap_err();
    assert_eq!(attempts, vec![1, 2]);
    assert!(err.to_string().contains("decode-failed"));

    let ok = run_with_crash_retry(|_| Ok("ok"), || false, |_, _| {}).unwrap();
    assert_eq!(ok, "ok");
}

/// ts: a crash followed by success returns the second attempt and reports the first crash
#[test]
fn crash_followed_by_success_returns_second_attempt_and_reports_first_crash() {
    let mut crashes = Vec::new();
    let result = run_with_crash_retry(
        |n| {
            if n == 1 { Err(ProcessClientError::Crash("exit 134".to_string())) } else { Ok("recovered") }
        },
        || false,
        |_, n| crashes.push(n),
    )
    .unwrap();
    assert_eq!(result, "recovered");
    assert_eq!(crashes, vec![1]);
}

/// ts: a cancelled request is never retried
#[test]
fn a_cancelled_request_is_never_retried() {
    let mut calls = 0;
    let result = run_with_crash_retry::<()>(
        |_| {
            calls += 1;
            Err(ProcessClientError::Crash("killed".to_string()))
        },
        || true,
        |_, _| {},
    );
    assert!(result.is_err());
    assert_eq!(calls, 1);
}

/// ts: non-crash errors are not retried
#[test]
fn non_crash_errors_are_not_retried() {
    let mut calls = 0;
    let err = run_with_crash_retry::<()>(
        |_| {
            calls += 1;
            Err(ProcessClientError::WorkerFailure {
                code: "model-missing".to_string(),
                message: "model missing".to_string(),
            })
        },
        || false,
        |_, _| {},
    )
    .unwrap_err();
    assert_eq!(calls, 1);
    assert!(err.to_string().contains("model missing"));
}

/// ts: stderr tail keeps the last 64 lines and an exit reports a WorkerCrashError
#[test]
fn stderr_tail_keeps_the_last_64_lines_and_an_exit_reports_a_worker_crash_error() {
    let port = FakePort::new();
    let client = LocalSpeechProcessClient::new(port, ProcessDeadlines::default(), None);
    for line in 0..70 {
        client.push_stderr(format!("line {line}"));
    }
    let req = client.start_transcribe(transcribe_input(vec![0; 16_000])).unwrap();
    client.handle_exit(134);
    let err = client.take_transcribe_result(&req).unwrap().unwrap_err();
    assert!(err.is_crash() && err.to_string().contains("exit 134"));
    let tail = client.stderr_tail();
    assert_eq!(tail.len(), 64);
    assert_eq!(tail[0], "line 6");
    assert_eq!(tail[63], "line 69");
    client.dispose();
}

/// ts: a closed client rejects new requests without posting
#[test]
fn closed_client_rejects_new_requests_without_posting() {
    let port = FakePort::new();
    let client = LocalSpeechProcessClient::new(port.clone(), ProcessDeadlines::default(), None);
    client.dispose();
    let err = client.start_status(None).unwrap_err();
    assert!(err.to_string().contains("closed"));
    assert_eq!(port.sent_count(), 0);
    assert_eq!(port.kills(), 1);
}

/// ts: two crashes fail one request clearly; the next request on the lane gets a fresh worker
#[test]
fn two_crashes_fail_one_request_and_next_request_on_lane_gets_fresh_worker() {
    let mut lane = LocalSpeechLane::new();
    let mut fork_count = 0usize;
    let mut crashes = Vec::new();

    let mut run_once = || -> Result<String, ProcessClientError> {
        let (task_id, _started) = lane.enqueue();
        let res = run_with_crash_retry(
            |_| {
                let idx = fork_count;
                fork_count += 1;
                if idx < 2 {
                    Err(ProcessClientError::Crash("exit 139".to_string()))
                } else {
                    Ok(format!("worker {idx}"))
                }
            },
            || false,
            |_, attempt| crashes.push(attempt),
        );
        let _ = lane.complete_active(task_id);
        res
    };

    let err = run_once().unwrap_err();
    assert!(err.to_string().contains("couldn't finish (decode-failed)"));
    assert_eq!(run_once().unwrap(), "worker 2");
    drop(run_once);
    assert_eq!(crashes, vec![1, 2]);
    assert_eq!(fork_count, 3);
}

/// ts: a hung first worker that retries in a fresh worker still finishes inside the renderer's budget
#[test]
fn hung_first_worker_that_retries_still_finishes_inside_renderer_budget() {
    let seconds = 3.0;
    let hung_port = FakePort::new();
    let fresh_port = FakePort::new();
    let res = run_with_crash_retry(
        |attempt| {
            let port = if attempt == 1 { hung_port.clone() } else { fresh_port.clone() };
            let client = LocalSpeechProcessClient::new(port, ProcessDeadlines::default(), None);
            let req = client.start_transcribe(transcribe_input(vec![0; (seconds as usize) * 16_000])).unwrap();
            if attempt == 1 {
                client.advance_ms(120_000);
            } else {
                client.advance_ms(10_000);
                client.handle_message(ProcessWorkerMessage::TranscribeResult {
                    request_id: req.clone(),
                    text: "hallo welt".to_string(),
                    language: Some("de".to_string()),
                    decode_ms: 5,
                });
            }
            client.take_transcribe_result(&req).unwrap()
        },
        || false,
        |_, _| {},
    )
    .unwrap();
    assert_eq!(res.text, "hallo welt");
    assert_eq!(fresh_port.sent_count(), 1);
    assert!(130_000 < transcription_budget_ms("local", Some(seconds)));
}
