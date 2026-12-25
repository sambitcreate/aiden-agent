//! The speech worker as a child process behind `NativeSpeechHost`: the real pipes, the real
//! protocol frames, and (where this host ships one) the real transcribe.cpp library. No model is
//! downloaded: a missing model must come back as `model-missing`, as the TS worker reports it.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "a test and a by-hand tool")]

use std::path::{Path, PathBuf};

use aiden_core::Clock as _;
use aiden_voice::local_speech::catalog::{SpeechModelFamily, speech_model};
use aiden_voice::local_speech::process_core::ProcessClientError;
use aiden_voice_native::library::{find_sherpa_library, find_transcribe_library, vad_model_path};
use aiden_voice_native::{LocalTranscribeRequest, NativeSpeechHost, SpeechWorkerCommand};

fn host(library: Option<PathBuf>) -> NativeSpeechHost {
    NativeSpeechHost::new(SpeechWorkerCommand {
        program: PathBuf::from(env!("CARGO_BIN_EXE_aiden-speech-worker")),
        args: library.into_iter().map(PathBuf::into_os_string).collect(),
    })
}

fn request(spec_id: &str, dir: &Path) -> LocalTranscribeRequest {
    LocalTranscribeRequest {
        spec: *speech_model(spec_id).unwrap(),
        model_directory: dir.to_string_lossy().into_owned(),
        language: None,
        translate: false,
        trim_silence: true,
        vad_model_path: vad_model_path(Path::new("/nonexistent/bin/aiden")).to_string_lossy().into_owned(),
        vocabulary: vec!["Aiden".to_owned()],
    }
}

#[test]
fn a_worker_without_the_native_library_reports_the_gguf_engine_unavailable() {
    let host = host(Some(PathBuf::from("/nonexistent/libtranscribe.dylib")));
    let status = host.engine_status(SpeechModelFamily::ParakeetGguf);
    assert!(!status.ready);
    assert!(status.error.unwrap_or_default().contains("transcribe.cpp voice engine failed to load"));
    // The probe's worker held no model, so it was retired again.
    assert_eq!(host.held_model_id(), None);
}

fn host_with(library: PathBuf, sherpa: PathBuf) -> NativeSpeechHost {
    NativeSpeechHost::new(SpeechWorkerCommand {
        program: PathBuf::from(env!("CARGO_BIN_EXE_aiden-speech-worker")),
        args: vec![library.into_os_string(), sherpa.into_os_string()],
    })
}

#[test]
fn the_onnx_families_report_why_sherpa_onnx_cannot_run() {
    let host = host_with(
        PathBuf::from("/nonexistent/libtranscribe.dylib"),
        PathBuf::from("/nonexistent/libsherpa-onnx-c-api.dylib"),
    );
    let status = host.engine_status(SpeechModelFamily::MoonshineV2);
    assert!(!status.ready);
    assert!(status.error.unwrap_or_default().starts_with("On-device engine failed to load:"));
}

#[test]
fn the_shipped_sherpa_library_makes_the_onnx_families_ready_and_a_missing_model_is_model_missing() {
    let exe = Path::new("/nonexistent/bin/aiden");
    let Some(sherpa) = find_sherpa_library(None, exe) else { return };
    let host = host_with(PathBuf::from("/nonexistent/libtranscribe.dylib"), sherpa);
    let status = host.engine_status(SpeechModelFamily::SenseVoice);
    assert_eq!(status.error, None);
    assert!(status.ready);

    let empty = tempfile::tempdir().unwrap();
    let error = host.transcribe(&request("sense-voice", empty.path()), vec![0; 16_000]).unwrap_err();
    match error {
        ProcessClientError::WorkerFailure { code, message } => {
            assert_eq!(code, "model-missing");
            assert_eq!(message, "The selected voice model isn't downloaded. Download it in Settings → Voice & Speech.");
        }
        other => panic!("expected a worker failure, got {other:?}"),
    }
}

#[test]
fn the_shipped_library_makes_the_gguf_engine_ready_and_a_missing_model_is_model_missing() {
    let Some(library) = find_transcribe_library(None, Path::new("/nonexistent/bin/aiden")) else { return };
    let host = host(Some(library));
    let status = host.engine_status(SpeechModelFamily::ParakeetGguf);
    assert_eq!(status.error, None);
    assert!(status.ready);

    let empty = tempfile::tempdir().unwrap();
    let error = host.transcribe(&request("parakeet-v3-metal", empty.path()), vec![0; 16_000]).unwrap_err();
    match error {
        ProcessClientError::WorkerFailure { code, message } => {
            assert_eq!(code, "model-missing");
            assert_eq!(message, "The selected voice model isn't downloaded. Download it in Settings → Voice & Speech.");
        }
        other => panic!("expected a worker failure, got {other:?}"),
    }
    assert_eq!(host.held_model_id(), None);
}

#[test]
fn native_speech_host_publishes_model_state_and_serializes_through_local_speech_lane() {
    use aiden_voice::local_speech::model_state::LocalSpeechModelLifecycle;
    use std::ffi::OsString;
    use std::sync::{Arc, Mutex};

    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("fake_worker.py");
    std::fs::write(
        &script,
        r#"import json, sys
while True:
    raw = sys.stdin.readline()
    if not raw:
        break
    line = raw.strip()
    if not line:
        continue
    envelope = json.loads(line)
    msg = envelope.get("frame", envelope)
    req_id = msg.get("requestId", "")
    ver = msg.get("version", 2)
    kind = msg.get("kind", "")
    if kind == "load":
        reply = {"version": ver, "kind": "result", "requestId": req_id, "loadMs": 1}
    elif kind == "transcribe":
        reply = {"version": ver, "kind": "result", "requestId": req_id, "text": "hello live", "language": None, "decodeMs": 1}
    elif kind == "release":
        reply = {"version": ver, "kind": "result", "requestId": req_id}
    else:
        reply = {"version": ver, "kind": "result", "requestId": req_id, "ready": True, "error": None}
    sys.stdout.write(json.dumps(reply) + "\n")
    sys.stdout.flush()
"#,
    )
    .unwrap();

    let host = NativeSpeechHost::new(SpeechWorkerCommand {
        program: PathBuf::from("python3"),
        args: vec![OsString::from("-u"), script.into_os_string()],
    });
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    host.on_model_state(move |ev| sink.lock().unwrap().push(ev.clone()));

    let spec = *speech_model("parakeet-v3-metal").unwrap();
    host.warm(&spec, dir.path().to_string_lossy().as_ref(), None).unwrap();
    assert_eq!(host.model_state_loaded().as_deref(), Some("parakeet-v3-metal"));
    let transcript = host.transcribe(&request("parakeet-v3-metal", dir.path()), vec![0; 1_600]).unwrap();
    assert_eq!(transcript.text, "hello live");
    host.release();
    assert_eq!(host.model_state_loaded(), None);

    let states: Vec<LocalSpeechModelLifecycle> = seen.lock().unwrap().iter().map(|e| e.state.clone()).collect();
    assert_eq!(
        states,
        vec![LocalSpeechModelLifecycle::Loading, LocalSpeechModelLifecycle::Ready, LocalSpeechModelLifecycle::Unloaded,]
    );
}

/// A stand-in worker: it says it started, then a transcription crashes it or never ends.
fn scripted_host(dir: &Path, on_transcribe: &str) -> NativeSpeechHost {
    let script = dir.join("worker.py");
    let body = format!(
        r#"import json, os, sys
open(sys.argv[1], "a").write("started\n")
for raw in iter(sys.stdin.readline, ""):
    envelope = json.loads(raw)
    frame = envelope.get("frame", envelope)
    if frame["kind"] == "transcribe":
        open(sys.argv[1], "a").write("transcribe\n")
        {on_transcribe}
    print(json.dumps({{"version": frame["version"], "kind": "result", "requestId": frame["requestId"], "loadMs": 1}}), flush=True)
"#
    );
    std::fs::write(&script, body).unwrap();
    NativeSpeechHost::new(SpeechWorkerCommand {
        program: PathBuf::from("python3"),
        args: vec!["-u".into(), script.into_os_string(), dir.join("log").into_os_string()],
    })
}

fn logged(dir: &Path, line: &str) -> usize {
    std::fs::read_to_string(dir.join("log")).unwrap_or_default().lines().filter(|logged| *logged == line).count()
}

#[test]
fn a_worker_that_crashes_twice_is_reported_each_time_with_its_last_words() {
    use std::sync::{Arc, Mutex};
    let dir = tempfile::tempdir().unwrap();
    let host = scripted_host(dir.path(), "sys.stderr.write('bad model\\n'); sys.stderr.flush(); os._exit(3)");
    let crashes = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&crashes);
    host.on_crash(move |attempt, tail| seen.lock().unwrap().push((attempt, tail.to_vec())));
    host.transcribe(&request("parakeet-v3", dir.path()), vec![0; 1_600]).unwrap_err();
    let tail = vec!["bad model".to_owned()];
    assert_eq!(*crashes.lock().unwrap(), [(1, tail.clone()), (2, tail)]);
}

#[test]
fn shutting_down_ends_a_decode_and_nothing_starts_again() {
    let dir = tempfile::tempdir().unwrap();
    let host = scripted_host(dir.path(), "sys.stdin.read()");
    let clock = aiden_core::SystemClock::new();
    let limit = std::time::Duration::from_secs(20);
    std::thread::scope(|scope| {
        let decoding = scope.spawn(|| host.transcribe(&request("parakeet-v3", dir.path()), vec![0; 1_600]));
        while logged(dir.path(), "transcribe") == 0 {
            assert!(clock.monotonic() < limit, "the worker never got the recording");
            std::thread::park_timeout(std::time::Duration::from_millis(5));
        }
        host.shutdown();
        decoding.join().unwrap().unwrap_err();
    });
    assert!(clock.monotonic() < limit, "the decode was not waited for");
    host.transcribe(&request("parakeet-v3", dir.path()), vec![0; 1_600]).unwrap_err();
    assert_eq!(logged(dir.path(), "started"), 1);
}
