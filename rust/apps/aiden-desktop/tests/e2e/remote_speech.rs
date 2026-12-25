//! Desktop E2E: the paired phone's `/speech*` service over this app's real model manager, speech
//! worker host, settings and usage stores. The catalog entry is served from loopback and the
//! worker is a stand-in speaking the real worker protocol; no model is downloaded or run.
#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

use std::ffi::OsString;
use std::future::Future;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use aiden_desktop::dictation::LocalVoice;
use aiden_desktop::providers::services::install_memory_keyring_for_test;
use aiden_desktop::tts::remote_speech;
use aiden_e2e::{AppHarness, Options};
use aiden_remote_server::speech::AidenRemoteSpeechStatus;
use aiden_voice::local_speech::catalog::ArchiveFormat;
use aiden_voice_native::SpeechWorkerCommand;
use serde_json::json;

const MODEL: &[u8] = b"fixture speech model";
const MODEL_SHA256: &str = "04183b2c4dfca04e6fd92a5c81dc79f4c9adcd59b06d75f3c8434553eb8b9444";

/// Its first argument names a file that says how the next transcription fails, if it is there.
const WORKER: &str = r#"import json, os, sys
for raw in iter(sys.stdin.readline, ""):
    envelope = json.loads(raw)
    frame = envelope.get("frame", envelope)
    reply = {"version": frame.get("version", 2), "kind": "result", "requestId": frame.get("requestId", "")}
    kind = frame.get("kind")
    if kind == "status":
        reply.update(ready=True, error=None)
    elif kind == "load":
        reply.update(loadMs=1)
    elif kind == "transcribe" and os.path.exists(sys.argv[1]):
        if open(sys.argv[1]).read() == "crash":
            sys.stderr.write("the engine fell over\n")
            sys.stderr.flush()
            os._exit(3)
        reply.update(kind="failure", code="engine-unavailable", message="libsherpa image not found")
    elif kind == "transcribe":
        reply.update(text="Hello from the phone", language=None, decodeMs=1)
    sys.stdout.write(json.dumps(reply) + "\n")
    sys.stdout.flush()
"#;

/// Answers each request with the next reply sent: `None` is a server error.
fn model_server() -> (String, Sender<Option<&'static [u8]>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/model.gguf", listener.local_addr().unwrap());
    let (tx, rx): (_, Receiver<Option<&'static [u8]>>) = channel();
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            while lines.next().is_some_and(|line| line.is_ok_and(|line| !line.is_empty())) {}
            let Ok(reply) = rx.recv() else { return };
            let (status, body) = reply.map_or(("500 Error", &b""[..]), |body| ("200 OK", body));
            let head = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            drop(stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(body)));
        }
    });
    (url, tx)
}

/// Runs a Remote request on the server's runtime while the window keeps painting.
fn request<T: Send + 'static>(
    app: &mut AppHarness,
    runtime: &tokio::runtime::Runtime,
    what: &str,
    work: impl Future<Output = T> + Send + 'static,
) -> T {
    let slot: Arc<Mutex<Option<T>>> = Arc::default();
    let reply = Arc::clone(&slot);
    runtime.spawn(async move {
        let value = work.await;
        *reply.lock().unwrap() = Some(value);
    });
    app.wait_until(what, |_| slot.lock().unwrap().is_some());
    let value = slot.lock().unwrap().take();
    value.unwrap()
}

fn model<'a>(status: &'a AidenRemoteSpeechStatus, id: &str) -> &'a aiden_remote_server::speech::RemoteSpeechModel {
    status.models.iter().find(|model| model.id == id).expect("the model is listed")
}

#[test]
fn a_paired_phone_downloads_selects_uses_and_deletes_this_computers_speech_model() {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();

    let (url, replies) = model_server();
    let user_data = app.paths().user_data.clone();
    let (worker, fails) = (user_data.join("phone-worker.py"), user_data.join("phone-worker.fails"));
    std::fs::write(&worker, WORKER).unwrap();
    let command = SpeechWorkerCommand {
        program: PathBuf::from("python3"),
        args: vec![OsString::from("-u"), worker.into_os_string(), fails.clone().into_os_string()],
    };
    let mut local = LocalVoice::with_command(&user_data, command, PathBuf::new());
    let entry = local.catalog.iter_mut().find(|entry| entry.format == ArchiveFormat::File).expect("a one-file model");
    entry.url = url;
    entry.bytes = MODEL.len() as u64;
    entry.sha256 = MODEL_SHA256.to_owned();
    let id = entry.id.clone();
    app.h.update(move |s, _| s.dictation.set_local_voice(local));

    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let speech = remote_speech::create(app.state());

    let (s, i) = (Arc::clone(&speech), id.clone());
    let status = request(&mut app, &runtime, "the download starts", async move { s.start_download(&i).await }).unwrap();
    assert!(status.engine.ready, "{:?}", status.engine);
    assert_eq!(status.selected_model_id, None);
    let download = model(&status, &id).download.clone().expect("the reply does not wait for the bytes");
    assert_eq!((download.status.as_str(), download.phase.as_str()), ("downloading", "download"));
    assert!(app.state().voice_ui.local_voice.downloading.contains(&id), "Manage Models shows the phone's download");

    // A failure stays listed for the phone until it tries again.
    replies.send(None).unwrap();
    app.wait_until("Manage Models drops the failed download", |a| {
        a.state().voice_ui.local_voice.downloading.is_empty()
    });
    let s = Arc::clone(&speech);
    let status = request(&mut app, &runtime, "the failed status", async move { s.status().await }).unwrap();
    let download = model(&status, &id).download.clone().expect("the failure is listed");
    assert_eq!(download.status, "failed");
    assert_eq!(download.error.as_deref(), Some("The model download failed. Try again."), "never the raw error");

    replies.send(Some(MODEL)).unwrap();
    let (s, i) = (Arc::clone(&speech), id.clone());
    request(&mut app, &runtime, "the retry starts", async move { s.start_download(&i).await }).unwrap();
    app.wait_until("Manage Models lists the model as installed", |a| {
        a.state().voice_ui.local_voice.models.iter().any(|m| m.id == id && m.installed)
    });

    let s = Arc::clone(&speech);
    let selection = json!({ "modelId": id });
    let status =
        request(&mut app, &runtime, "the model is selected", async move { s.select(&selection).await }).unwrap();
    assert_eq!(status.selected_model_id.as_deref(), Some(id.as_str()));
    assert!(model(&status, &id).download.is_none());
    // The id comes from the phone's request, and a folder outside the models is not one.
    let s = Arc::clone(&speech);
    let refused = request(&mut app, &runtime, "the refusal", async move { s.delete_model("..").await }).unwrap_err();
    assert_eq!(refused.to_string(), "That speech model is unavailable.");
    assert!(user_data.join("settings.json").exists() && user_data.join("voice-models").join(&id).is_dir());
    app.wait_until("the window follows the phone's choice", |a| {
        a.state().services.settings.get_raw().unwrap().get("localVoiceModel").and_then(|v| v.as_str()) == Some(&id)
            && a.state().voice_ui.local_voice.in_use().is_some_and(|m| m.id == id)
    });

    let s = Arc::clone(&speech);
    let recording = json!({
        "encoding": "pcm_s16le", "sampleRate": 16_000, "channels": 1, "modelId": id,
        "pcmBase64": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, vec![0u8; 32_000]),
    });
    let spoken = recording.clone();
    let transcript =
        request(&mut app, &runtime, "the recording is transcribed", async move { s.transcribe(&spoken).await })
            .unwrap();
    assert_eq!(transcript.text, "Hello from the phone");
    let usage = std::fs::read_to_string(user_data.join("usage.json")).unwrap();
    assert!(usage.contains("voice-transcription") && usage.contains("local-voice"), "{usage}");
    assert!(!usage.contains("Hello from the phone"));

    // What went wrong in the worker is in the app's log (`warn("worker crashed", …)`), and the
    // recording is not.
    let log = user_data.join("logs/aiden-dev.log");
    for (failure, logged) in [
        ("crash", ["worker crashed", "the engine fell over"]),
        ("engine", ["engine unavailable", "libsherpa image not found"]),
    ] {
        std::fs::write(&fails, failure).unwrap();
        let (s, spoken) = (Arc::clone(&speech), recording.clone());
        request(&mut app, &runtime, failure, async move { s.transcribe(&spoken).await }).unwrap_err();
        app.wait_until("the log says why", |_| {
            let log = std::fs::read_to_string(&log).unwrap_or_default();
            log.contains("local-speech") && logged.iter().all(|line| log.contains(line))
        });
    }

    let (s, i) = (Arc::clone(&speech), id.clone());
    let status = request(&mut app, &runtime, "the model is deleted", async move { s.delete_model(&i).await }).unwrap();
    assert!(!model(&status, &id).installed);
    assert_eq!(status.selected_model_id, None);
    assert!(!user_data.join("voice-models").join(&id).exists());
    app.wait_until("Manage Models drops it", |a| {
        a.state().voice_ui.local_voice.models.iter().all(|m| m.id != id || !m.installed)
    });
}
