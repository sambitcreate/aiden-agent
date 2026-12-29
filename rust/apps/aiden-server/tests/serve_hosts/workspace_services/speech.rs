//! A paired phone dictates through `aiden serve` (`speech: speech.service` in
//! packages/cli/src/remote.ts:792): the `/speech*` routes over the server's own model manager,
//! worker, `speech.json` and usage ledger. Models come from loopback and the worker is a stand-in
//! that speaks the real worker protocol; no model is downloaded or run.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use aiden_server::serve_startup::ServeOptions;
use aiden_server::speech::{SpeechParts, speech_command};
use aiden_voice::local_speech::catalog::{ArchiveFormat, speech_model};
use aiden_voice_native::SpeechWorkerCommand;

use super::*;
use crate::support::start_host_with;

const ID: &str = "parakeet-v3";
const MODEL: &[u8] = b"fixture speech model";
const MODEL_SHA256: &str = "04183b2c4dfca04e6fd92a5c81dc79f4c9adcd59b06d75f3c8434553eb8b9444";

/// Answers `transcribe` with what `answer` holds; a request it reads as "crash" ends it.
const WORKER: &str = r#"import json, os, sys
answer = sys.argv[1]
for raw in iter(sys.stdin.readline, ""):
    envelope = json.loads(raw)
    frame = envelope.get("frame", envelope)
    reply = {"version": frame.get("version", 2), "kind": "result", "requestId": frame.get("requestId", "")}
    kind = frame.get("kind")
    if kind == "status":
        reply.update(ready=True, error=None)
    elif kind == "transcribe":
        text = open(answer).read()
        if text == "crash":
            sys.stderr.write("the engine fell over\n")
            sys.stderr.flush()
            os._exit(3)
        if text == "hang":
            with open(answer + ".pid", "w") as pid:
                pid.write(str(os.getpid()))
            open(answer + ".busy", "w").close()
            sys.stdin.read()
            os._exit(0)
        reply.update(text=text, language=None, decodeMs=1)
    sys.stdout.write(json.dumps(reply) + "\n")
    sys.stdout.flush()
"#;

enum Reply {
    Body(&'static [u8]),
    Error,
    /// Some bytes, then silence until the connection is dropped.
    Stall(&'static [u8]),
}

struct ModelServer {
    url: String,
    replies: Sender<Reply>,
    requests: Receiver<()>,
    /// A message for each stalled connection the app closed.
    dropped: Receiver<()>,
}

/// Answers each request with the next reply sent, and counts the requests.
fn model_server() -> ModelServer {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/model.onnx", listener.local_addr().unwrap());
    let (tx, replies) = channel();
    let (asked, requests) = channel();
    let (closed, dropped) = channel();
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            while lines.next().is_some_and(|line| line.is_ok_and(|line| !line.is_empty())) {}
            asked.send(()).ok();
            let (status, body, length) = match replies.recv() {
                Ok(Reply::Body(body)) => ("200 OK", body, body.len()),
                Ok(Reply::Error) => ("500 Error", &b""[..], 0),
                Ok(Reply::Stall(body)) => {
                    let (mut open, closed) = (stream.try_clone().unwrap(), closed.clone());
                    std::thread::spawn(move || {
                        std::io::copy(&mut open, &mut std::io::sink()).ok();
                        closed.send(()).ok();
                    });
                    ("200 OK", body, MODEL.len())
                }
                Err(_) => return,
            };
            let head = format!("HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n");
            stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(body)).ok();
        }
    });
    ModelServer { url, replies: tx, requests, dropped }
}

/// The project, a phone's server, and what stands in for the model host and the engine.
struct Dictation {
    project: Project,
    replies: Sender<Reply>,
    requests: Receiver<()>,
    dropped: Receiver<()>,
    parts: SpeechParts,
    answer: PathBuf,
}

impl Dictation {
    fn new() -> Self {
        let project = Project::new();
        let root = project.serve.root.path();
        let (worker, answer) = (root.join("worker.py"), root.join("answer.txt"));
        std::fs::write(&worker, WORKER).unwrap();
        std::fs::write(&answer, "Hello from the phone").unwrap();
        let ModelServer { url, replies, requests, dropped } = model_server();
        let mut parts = SpeechParts::of_this_build();
        parts.worker = SpeechWorkerCommand {
            program: PathBuf::from("python3"),
            args: vec![OsString::from("-u"), worker.into_os_string(), answer.clone().into_os_string()],
        };
        let entry = parts.catalog.iter_mut().find(|entry| entry.id == ID).unwrap();
        entry.url = url;
        entry.bytes = MODEL.len() as u64;
        MODEL_SHA256.clone_into(&mut entry.sha256);
        entry.format = ArchiveFormat::File;
        entry.files.truncate(1);
        Self { project, replies, requests, dropped, parts, answer }
    }

    async fn serve(&self) -> Serving {
        let options = ServeOptions { speech: Some(self.parts.clone()), ..ServeOptions::default() };
        let (host, client) = start_host_with(&self.project.serve, false, EnvSnapshot::default(), options).await;
        Serving { host, client: client.unwrap() }
    }

    /// `aiden speech …` over the same folder, while no server runs.
    async fn command(&self, args: &[&str]) -> Result<serde_json::Value, String> {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        let logs = std::sync::Arc::clone(&self.project.serve.logs);
        let stderr = std::sync::Arc::new(move |text: &str| logs.lock().unwrap().push(text.to_owned()));
        let agent_dir = &self.project.serve.agent_dir;
        speech_command(agent_dir, self.project.folder(), &args, self.parts.clone(), stderr).await
    }

    fn saved(&self) -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(self.project.serve.agent_dir.join("speech.json")).unwrap()).unwrap()
    }

    fn installed(&self) -> bool {
        self.project.serve.agent_dir.join("voice-models").join(ID).is_dir()
    }
}

fn model(status: &Value) -> &Value {
    let models = status.get("models").and_then(Value::as_array).unwrap();
    models.iter().find(|model| text(model, &["id"]) == ID).unwrap()
}

/// One second of silence as a phone sends it.
fn recording(id: &str) -> Value {
    let pcm = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, vec![0_u8; 32_000]);
    json!({ "encoding": "pcm_s16le", "sampleRate": 16_000, "channels": 1, "pcmBase64": pcm, "modelId": id })
}

impl Serving {
    async fn speech_until(&self, phone: &Phone, what: &str, seen: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..500 {
            let status = self.get(phone, "/speech").await;
            if seen(&status) {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{what}");
    }

    async fn speak(&self, phone: &Phone) -> (u16, Value) {
        self.send(phone, "POST", "/speech/transcriptions", &[], Some(&recording(ID))).await
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paired_phone_downloads_selects_uses_and_deletes_the_servers_speech_model() {
    let dictation = Dictation::new();
    let serving = dictation.serve().await;
    let phone = serving.pair("Phone", None).await;

    let server = serving.get(&phone, "/server").await;
    let features = aiden_json::to_string(&server);
    assert!(features.contains("\"speech"), "the phone is offered dictation: {features}");
    let status = serving.get(&phone, "/speech").await;
    assert_eq!(status.get("engine").and_then(|e| e.get("ready")).and_then(Value::as_bool), Some(true));
    let ids: Vec<&str> =
        status.get("models").and_then(Value::as_array).unwrap().iter().map(|m| text(m, &["id"])).collect();
    let real: Vec<&str> =
        aiden_voice::local_speech::catalog::SPEECH_MODELS.iter().filter(|m| m.hosts.is_none()).map(|m| m.id).collect();
    assert_eq!(ids, real, "main's portable catalog");
    assert!(dictation.requests.try_recv().is_err(), "nothing is fetched before a person asks");
    refused(serving.speak(&phone).await, 409, "operation_stale");
    let selection = json!({ "modelId": ID });
    refused(serving.send(&phone, "PATCH", "/speech", &[], Some(&selection)).await, 409, "operation_stale");

    // The reply shows the download without waiting for its bytes; a failure stays listed.
    let start = format!("/speech/models/{ID}/download");
    let (code, status) = serving.send(&phone, "POST", &start, &[], None).await;
    assert_eq!(code, 202);
    assert_eq!(text(model(&status), &["download", "status"]), "downloading");
    refused(serving.send(&phone, "DELETE", &format!("/speech/models/{ID}"), &[], None).await, 409, "operation_stale");
    dictation.replies.send(Reply::Error).unwrap();
    let status = serving
        .speech_until(&phone, "the failed download is listed", |status| {
            model(status).get("download").is_some_and(|download| text(download, &["status"]) == "failed")
        })
        .await;
    assert_eq!(text(model(&status), &["download", "error"]), "The model download failed. Try again.");

    dictation.replies.send(Reply::Body(MODEL)).unwrap();
    assert_eq!(serving.send(&phone, "POST", &start, &[], None).await.0, 202);
    let installed = |status: &Value| model(status).get("installed").and_then(Value::as_bool) == Some(true);
    serving.speech_until(&phone, "the model is installed", installed).await;

    let (code, status) = serving.send(&phone, "PATCH", "/speech", &[], Some(&selection)).await;
    assert_eq!((code, text(&status, &["selectedModelId"])), (200, ID));
    assert_eq!(dictation.saved()["localVoiceModel"], ID, "main's key, for the next start");

    let (code, transcript) = serving.speak(&phone).await;
    assert_eq!((code, text(&transcript, &["text"])), (200, "Hello from the phone"));
    let usage = std::fs::read_to_string(dictation.project.serve.agent_dir.join("usage.json")).unwrap();
    assert!(usage.contains("voice-transcription") && usage.contains(ID), "{usage}");
    assert!(!usage.contains("Hello from the phone"));

    // A worker that keeps crashing is an error for the phone, never an empty transcript.
    std::fs::write(&dictation.answer, "crash").unwrap();
    refused(serving.speak(&phone).await, 500, "internal_error");
    assert!(
        dictation.project.serve.log_text().contains("[local-speech] worker crashed (attempt 2)\nthe engine fell over")
    );

    // The id is part of the address, and `..` is not a model.
    for id in ["..", "%2E%2E", "gone"] {
        let (code, _) = serving.send(&phone, "DELETE", &format!("/speech/models/{id}"), &[], None).await;
        assert!((400..500).contains(&code), "{id}: {code}");
    }
    assert!(dictation.installed() && dictation.saved()["localVoiceModel"] == ID, "nothing else went");
    let (code, status) = serving.send(&phone, "DELETE", &format!("/speech/models/{ID}"), &[], None).await;
    assert_eq!(code, 200, "{}", aiden_json::to_string(&status));
    assert!(!installed(&status) && status.get("selectedModelId").is_none_or(Value::is_null) && !dictation.installed());

    serving.host.stop().await;
}

/// `await speech.stop()` (packages/cli/src/remote.ts:894).
#[tokio::test(flavor = "multi_thread")]
async fn stopping_the_server_ends_a_download_and_a_dictation() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let dictation = Dictation::new();
    let serving = dictation.serve().await;
    let phone = serving.pair("Phone", None).await;
    dictation.replies.send(Reply::Stall(&MODEL[..8])).unwrap();
    let start = format!("/speech/models/{ID}/download");
    assert_eq!(serving.send(&phone, "POST", &start, &[], None).await.0, 202);
    let partial = dictation.project.serve.agent_dir.join(format!("voice-models/.partial/{ID}.tar.bz2.part"));
    serving
        .speech_until(&phone, "the first bytes arrive", |_| std::fs::metadata(&partial).is_ok_and(|m| m.len() == 8))
        .await;
    tokio::time::timeout(Duration::from_secs(10), serving.host.stop()).await.expect("the server stops");
    assert_eq!(std::fs::metadata(&partial).unwrap().len(), 8, "kept for the next download");
    dictation.dropped.recv_timeout(Duration::from_secs(10)).expect("the model host sees the connection close");
    // The download let go of the model: a new server can delete it.
    let serving = dictation.serve().await;
    let (code, _) = serving.send(&phone, "DELETE", &format!("/speech/models/{ID}"), &[], None).await;
    assert_eq!(code, 200);
    assert!(!partial.exists());

    let (spec, model) = (speech_model(ID).unwrap(), dictation.project.serve.agent_dir.join("voice-models").join(ID));
    std::fs::create_dir_all(&model).unwrap();
    for (_, file) in spec.files {
        std::fs::write(model.join(file), b"").unwrap();
    }
    std::fs::write(&dictation.answer, "hang").unwrap();
    let busy = dictation.answer.with_extension("txt.busy");
    let Serving { host, client } = serving;
    let body = aiden_json::to_string(&recording(ID));
    let request = format!(
        "POST /api/aiden/v1/speech/transcriptions HTTP/1.1\r\nhost: localhost\r\nauthorization: Bearer {}\r\n\
         aiden-protocol-version: 1\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        phone.credential,
        body.len()
    );
    let mut speaking = client.connect().await;
    speaking.write_all(request.as_bytes()).await.unwrap();
    speaking.flush().await.unwrap();
    while !busy.exists() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::timeout(Duration::from_secs(10), host.stop()).await.expect("the server stops during a decode");
    // The listener gives the answer 3.5 s and then cuts it, and only then the decode is stopped
    // (packages/cli/src/remote.ts:893, main/services/http-server-guards.ts `drainAndCloseHttpServer`).
    let mut answer = Vec::new();
    let _cut = speaking.read_to_end(&mut answer).await;
    assert_eq!(String::from_utf8_lossy(&answer), "", "a stopped decode is not a transcript");
    let pid = std::fs::read_to_string(dictation.answer.with_extension("txt.pid")).unwrap();
    let worker = rustix::process::Pid::from_raw(pid.parse().unwrap()).unwrap();
    assert!(rustix::process::test_kill_process(worker).is_err(), "the worker ended with the server");
}

/// `speechCommand`: the same models, choice and worker from a terminal.
#[tokio::test(flavor = "multi_thread")]
async fn aiden_speech_downloads_selects_transcribes_and_deletes_and_yields_to_a_running_server() {
    let dictation = Dictation::new();
    dictation.replies.send(Reply::Error).unwrap();
    assert_eq!(dictation.command(&["download", ID]).await.unwrap_err(), "Download failed: 500", "why it failed");
    dictation.replies.send(Reply::Body(MODEL)).unwrap();
    let status = dictation.command(&["download", ID]).await.unwrap();
    let listed = status["models"].as_array().unwrap().iter().find(|m| m["id"] == ID).unwrap();
    assert_eq!(listed["installed"], true, "it waits for the model");
    assert_eq!(dictation.command(&["select", ID]).await.unwrap()["selectedModelId"], ID);

    std::fs::write(dictation.project.folder().join("note.pcm"), vec![0_u8; 32_000]).unwrap();
    let transcript = dictation.command(&["transcribe", "note.pcm", ID]).await.unwrap();
    assert_eq!(transcript, serde_json::json!({ "text": "Hello from the phone", "modelId": ID }));
    std::fs::write(&dictation.answer, "crash").unwrap();
    let failed = dictation.command(&["transcribe", "note.pcm", ID]).await.unwrap_err();
    assert!(!failed.is_empty() && !failed.contains("engine fell over"), "{failed}");

    let serving = dictation.serve().await;
    let busy = dictation.command(&["delete", ID]).await.unwrap_err();
    assert!(dictation.installed(), "a running server keeps its models: {busy}");
    let phone = serving.pair("Phone", None).await;
    assert_eq!(text(&serving.get(&phone, "/speech").await, &["selectedModelId"]), ID, "the server uses the choice");
    serving.host.stop().await;

    let status = dictation.command(&["delete", ID]).await.unwrap();
    assert!(status["selectedModelId"].is_null() && !dictation.installed());
}
