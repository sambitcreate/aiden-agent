//! port-of: packages/cli/tests/parity.test.mjs
//! `aiden speech` (packages/cli/src/speech.ts).

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex};

use aiden_server::speech::{CliSpeech, SpeechParts, speech_command};
use aiden_voice::local_speech::catalog::SPEECH_MODELS;
use aiden_voice_native::SpeechWorkerCommand;
use serde_json::{Value, json};

use super::support::{ANALYTICS_REPORTER, real_aiden_command, run_real_aiden_binary, temp_dir};

/// ts: CLI speech uses an isolated worker and rejects uninstalled models without downloading
#[tokio::test]
async fn cli_speech_uses_isolated_worker_and_rejects_uninstalled_models() {
    let dir = temp_dir();
    // The real worker: this package's own binary, as `aiden speech` starts it.
    let worker = SpeechWorkerCommand {
        program: env!("CARGO_BIN_EXE_aiden-server").into(),
        args: vec![aiden_voice_native::WORKER_FLAG.into()],
    };
    let parts = SpeechParts { worker, ..SpeechParts::of_this_build() };
    let speech = CliSpeech::new(dir.path(), parts, Arc::new(|_: &str| {}));
    let service = speech.service();
    let status = service.status().await.unwrap();
    assert_eq!(status.input.maximum_seconds, 60);
    assert!(status.models.iter().all(|m| !m.installed && m.download.is_none()));
    let refused = service.select(&json!({ "modelId": "parakeet-v3" })).await.unwrap_err();
    assert!(refused.to_string().contains("Download"), "{refused}");
    let recording = json!({
        "encoding": "pcm_s16le", "sampleRate": 16_000, "channels": 1, "pcmBase64": "AAA=", "modelId": "parakeet-v3",
    });
    let refused = service.transcribe(&recording).await.unwrap_err();
    assert!(refused.to_string().contains("not installed"), "{refused}");
    assert!(service.status().await.unwrap().models.iter().all(|m| m.download.is_none()), "nothing was downloaded");
    speech.stop().await;
}

/// `aiden speech` through the real binary and its real worker: main's catalog, and nothing but an
/// installed model can be selected, used or deleted.
#[test]
fn aiden_speech_lists_mains_models_and_refuses_what_is_not_installed() {
    let dir = temp_dir();
    let agent_dir = dir.path().join("agent");
    fs::create_dir_all(&agent_dir).unwrap();
    fs::set_permissions(&agent_dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(dir.path().join("note.pcm"), vec![0_u8; 32_000]).unwrap();
    let run = |args: &[&str]| run_real_aiden_binary(&agent_dir, dir.path(), &[&["speech"], args].concat());

    let out = run(&["status"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let status: Value = serde_json::from_slice(&out.stdout).unwrap();
    let ids: Vec<&str> = status["models"].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap()).collect();
    let catalog: Vec<&str> =
        aiden_voice::local_speech::catalog::SPEECH_MODELS.iter().filter(|m| m.hosts.is_none()).map(|m| m.id).collect();
    assert_eq!(ids, catalog);
    assert!(status["engine"]["ready"].is_boolean() && status["selectedModelId"].is_null(), "{status}");

    for (args, reason) in [
        (&["select", "parakeet-v3"][..], "Download the speech model before selecting it."),
        (&["transcribe", "note.pcm", "parakeet-v3"], "The selected speech model is not installed on your computer."),
        (&["transcribe", "gone.pcm", "parakeet-v3"], "gone.pcm"),
        (&["download", "whisper-large-v3-turbo"], "Unknown model \"whisper-large-v3-turbo\"."),
        (&["download", ".."], "Unknown model \"..\"."),
        (&["delete", ".."], "That speech model is unavailable."),
        (&["listen"], "Usage: speech status|download <id>"),
    ] {
        let out = run(args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{args:?}: {stderr}");
        assert!(out.stdout.is_empty() && stderr.contains(reason), "{args:?}: {stderr}");
    }
    assert!(!agent_dir.join("voice-models/.partial").exists(), "nothing was downloaded");
}

/// rust-only: a model that is there without an engine to run it is a failure, not a transcript
/// with no words.
#[test]
fn a_recording_the_engine_could_not_hear_is_an_error_and_never_empty_text() {
    let dir = temp_dir();
    let agent_dir = dir.path().join("agent");
    let spec = SPEECH_MODELS.iter().find(|m| m.id == "parakeet-v3").unwrap();
    let installed = agent_dir.join("voice-models").join(spec.id);
    fs::create_dir_all(&installed).unwrap();
    fs::set_permissions(&agent_dir, fs::Permissions::from_mode(0o700)).unwrap();
    for (_, file) in spec.files {
        fs::write(installed.join(file), "").unwrap();
    }
    fs::write(dir.path().join("note.pcm"), vec![0_u8; 32_000]).unwrap();
    let run = |args: &[&str]| {
        let mut aiden = real_aiden_command(&agent_dir, dir.path(), &[&["speech"], args].concat());
        aiden.env("SHERPA_ONNX_LIBRARY", dir.path().join("gone.dylib")).output().unwrap()
    };
    let out = run(&["transcribe", "note.pcm", spec.id]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(out.stdout.is_empty(), "{stderr}");
    // main's local-speech-process-core.ts:44-51: advice for the person, the loader's words for the log.
    let advice = "On-device voice couldn't start. Restart Aiden, or choose a cloud provider in Settings → Voice & Speech → Voice.";
    let reason = "[local-speech] engine unavailable: On-device engine failed to load";
    assert!(stderr.contains(advice) && stderr.contains(reason), "{stderr}");

    let out = run(&["status"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let status: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(status["engine"]["ready"], false, "{status}");
    assert!(stderr.contains(reason), "{stderr}");
}

/// aiden-remote-speech-core.ts:233-234: a decode that heard something counts as voice used, by fixed
/// words only, and a silent one does not.
#[tokio::test(flavor = "multi_thread")]
async fn a_transcript_with_words_reports_voice_used_without_them() {
    const WORKER: &str = r#"import json, sys
for raw in iter(sys.stdin.readline, ""):
    envelope = json.loads(raw)
    frame = envelope.get("frame", envelope)
    print(json.dumps({"version": frame.get("version", 2), "kind": "result", "requestId": frame["requestId"],
                      "text": open(sys.argv[1]).read(), "language": None, "decodeMs": 1}), flush=True)
"#;
    let _listening = ANALYTICS_REPORTER.lock().await;
    let dir = temp_dir();
    let agent_dir = dir.path().join("agent");
    let spec = SPEECH_MODELS.iter().find(|m| m.id == "parakeet-v3").unwrap();
    let installed = agent_dir.join("voice-models").join(spec.id);
    fs::create_dir_all(&installed).unwrap();
    fs::set_permissions(&agent_dir, fs::Permissions::from_mode(0o700)).unwrap();
    for (_, file) in spec.files {
        fs::write(installed.join(file), "").unwrap();
    }
    fs::write(dir.path().join("note.pcm"), vec![0_u8; 32_000]).unwrap();
    let (worker, heard) = (dir.path().join("worker.py"), dir.path().join("heard.txt"));
    fs::write(&worker, WORKER).unwrap();
    let command =
        SpeechWorkerCommand { program: "python3".into(), args: vec![worker.into(), heard.clone().into_os_string()] };

    let reported = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&reported);
    let reporter: aiden_analytics::report::Reporter = Arc::new(move |event, props| {
        let props = props.map(|props| aiden_json::to_string(&aiden_json::Value::Object(props.clone())));
        sink.lock().unwrap().push((event.to_owned(), props.unwrap_or_default()));
    });
    aiden_analytics::report::set_analytics_reporter(Some(reporter), None);
    for text in [" ", "my secret note"] {
        fs::write(&heard, text).unwrap();
        let args = ["transcribe", "note.pcm", spec.id].map(str::to_owned);
        let parts = SpeechParts { worker: command.clone(), ..SpeechParts::of_this_build() };
        let transcript = speech_command(&agent_dir, dir.path(), &args, parts, Arc::new(|_: &str| {})).await.unwrap();
        assert_eq!(transcript["text"].as_str().unwrap().trim(), text.trim());
    }
    aiden_analytics::report::set_analytics_reporter(None, None);
    let voice: Vec<_> = reported.lock().unwrap().iter().filter(|(event, _)| event == "voice_used").cloned().collect();
    assert_eq!(voice, [("voice_used".to_owned(), r#"{"mode":"dictation","engine":"local"}"#.to_owned())]);
}
