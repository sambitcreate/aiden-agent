//! port-of: renderer/pill/pill-app.test.tsx
//!
//! React's pill records in its own renderer and talks to main over IPC. Here the recorder, the
//! transcription and the coordinator share the app, so each case drives the real global dictation:
//! Rune's headless microphone, the on-device worker protocol (a scripted stdio worker) or a
//! loopback OpenAI, the coordinator, History on disk, and the pill drawn from its state.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_desktop::dictation::{self, LocalVoice};
use aiden_desktop::providers::services::install_memory_keyring_for_test;
use aiden_e2e::{AppHarness, Options, read_json};
use aiden_feature_voice::pill::{DictationPillStage, DictationPillState, PILL_HEIGHT, PILL_WIDTH, dictation_pill_view};
use aiden_json::{Value, json};
use aiden_rune_test::Harness;
use aiden_voice::wav_audio::decode_wav_to_pcm16_16k;
use aiden_voice_native::SpeechWorkerCommand;
use base64::Engine as _;

use crate::analytics_save_events::{reported, reporting};
use crate::voice_dictation::{
    FocusedField, patch_settings, route_openai_to, seed_failed_dictation, transcription_server, voice_usage,
};

/// The pill as drawn from the app's dictation state, and the button pressed in it.
struct Pill {
    state: DictationPillState,
    pressed: Option<&'static str>,
}

fn pill(app: &AppHarness) -> Harness<Pill> {
    let state = Pill { state: app.state().dictation_pill.clone(), pressed: None };
    let view = |s: &Pill, _: &mut rune::Cx<Pill>| {
        dictation_pill_view(
            &s.state,
            |p: &mut Pill| p.pressed = Some("stop"),
            |p: &mut Pill| p.pressed = Some("retry"),
            |p: &mut Pill| p.pressed = Some("dismiss"),
            &aiden_ui::Pal::fallback(aiden_theme::Scheme::Dark),
            &aiden_ui::Type::at(14.0, 13.0),
        )
    };
    let mut h = Harness::mount(state, view, (PILL_WIDTH, PILL_HEIGHT), false);
    h.settle();
    h
}

fn shows(h: &Harness<Pill>, text: &str) -> bool {
    h.elements().iter().any(|e| e.text.as_deref() == Some(text))
}

fn stage(app: &AppHarness) -> &DictationPillStage {
    &app.state().dictation_pill.stage
}

/// The global shortcut, pressed.
fn press(app: &mut AppHarness) {
    app.h.update(|s, _| dictation::toggle(s));
}

/// The shortcut starts the recording, some speech is recorded, and the shortcut stops it.
fn start_recording(app: &mut AppHarness) {
    press(app);
    app.pump();
    assert!(matches!(stage(app), DictationPillStage::Listening { .. }), "{:?}", stage(app));
    assert!(pill(app).by_role("button", "Cancel dictation").is_some());
    for _ in 0..20 {
        app.pump();
    }
}

fn record_and_stop(app: &mut AppHarness) {
    start_recording(app);
    press(app);
}

/// An app whose paste lands in the returned list.
fn launch(options: Options) -> (AppHarness, Arc<Mutex<Vec<String>>>) {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    let field = FocusedField::default();
    let pasted = Arc::clone(&field.0);
    app.h.update(move |s, _| s.dictation.set_paster(Box::new(field.clone())));
    (app, pasted)
}

fn history_entries(app: &AppHarness) -> Vec<Value> {
    let index = app.paths().user_data.join("dictation-history").join("index.json");
    if !index.exists() {
        return Vec::new();
    }
    read_json(&index).get("entries").and_then(Value::as_array).cloned().unwrap_or_default()
}

// --- The scripted on-device worker. --------------------------------------------------------------

/// What the worker says to one `transcribe` frame.
enum Answer {
    Text(&'static str),
    Failure(&'static str),
}

/// A stdio worker speaking the real JSON-lines protocol. It answers `transcribe` frames from a
/// list (the last answer repeats), can hold its model load, and logs every frame it gets.
struct Worker {
    log: PathBuf,
    load_gate: PathBuf,
}

impl Worker {
    /// Installs the on-device model `model_id` and this worker, and selects both.
    fn install(app: &mut AppHarness, model_id: &str, answers: &[Answer], hold_load: bool) -> Self {
        let dir = app.paths().user_data.join("fake-pill-worker");
        std::fs::create_dir_all(&dir).expect("create worker dir");
        let worker = Self { log: dir.join("frames.jsonl"), load_gate: dir.join("load-gate") };
        if !hold_load {
            worker.finish_load();
        }
        let answers: Vec<Value> = answers
            .iter()
            .map(|answer| match answer {
                Answer::Text(text) => json!({ "text": *text }),
                Answer::Failure(message) => json!({ "failure": *message }),
            })
            .collect();
        let answers_file = dir.join("answers.json");
        std::fs::write(&answers_file, aiden_json::to_string(&Value::Array(answers))).expect("write answers");
        let script = dir.join("worker.py");
        std::fs::write(&script, WORKER).expect("write worker");

        let spec = aiden_voice::local_speech::catalog::speech_model(model_id).expect("a catalog model");
        let model_dir = app.paths().user_data.join("voice-models").join(spec.id);
        for (_, file) in spec.files {
            let file = model_dir.join(file);
            std::fs::create_dir_all(file.parent().expect("model dir")).expect("create model dir");
            std::fs::write(&file, b"fixture").expect("write model file");
        }
        let args = vec![
            OsString::from("-u"),
            script.into_os_string(),
            answers_file.into_os_string(),
            worker.log.clone().into_os_string(),
            worker.load_gate.clone().into_os_string(),
        ];
        let command = SpeechWorkerCommand { program: PathBuf::from("python3"), args };
        let user_data = app.paths().user_data.clone();
        let model_id = model_id.to_owned();
        app.h.update(move |s, _| {
            s.dictation.set_local_voice(LocalVoice::with_command(&user_data, command, PathBuf::new()));
            s.services
                .settings
                .set(&json!({ "voiceProvider": "local", "localVoiceModel": model_id }))
                .expect("settings saved");
            s.reload_settings();
        });
        worker
    }

    fn finish_load(&self) {
        std::fs::write(&self.load_gate, b"1").expect("open the load gate");
    }

    /// The frames of `kind` the worker got so far.
    fn frames(&self, kind: &str) -> Vec<Value> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| aiden_json::parse(line).ok())
            .filter(|frame| frame.get("kind").and_then(Value::as_str) == Some(kind))
            .collect()
    }

    /// The PCM16 samples of each `transcribe` frame.
    fn heard(&self) -> Vec<Vec<i16>> {
        self.frames("transcribe")
            .iter()
            .map(|frame| {
                assert_eq!(frame.get("audioKind").and_then(Value::as_str), Some("pcm16"), "raw samples, not a file");
                let audio = frame.get("audio").and_then(Value::as_str).expect("audio");
                let bytes = base64::engine::general_purpose::STANDARD.decode(audio).expect("base64");
                bytes.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b)).collect()
            })
            .collect()
    }
}

const WORKER: &str = r#"import json, os, sys, time
answers = json.load(open(sys.argv[1]))
log_path, gate = sys.argv[2], sys.argv[3]
for raw in iter(sys.stdin.readline, ""):
    if not raw.strip():
        continue
    envelope = json.loads(raw)
    frame = envelope["frame"]
    kind = frame["kind"]
    with open(log_path, "a") as log:
        log.write(json.dumps({"kind": kind, "modelId": frame.get("modelId"), "audioKind": envelope.get("audioKind"), "audio": envelope.get("audio")}) + "\n")
    reply = {"version": frame["version"], "kind": "result", "requestId": frame["requestId"]}
    if kind == "status":
        reply.update(ready=True, error=None)
    elif kind == "load":
        while not os.path.exists(gate):
            time.sleep(0.01)
        reply.update(loadMs=1)
    elif kind == "transcribe":
        answer = answers.pop(0) if len(answers) > 1 else answers[0]
        if "failure" in answer:
            reply.update(kind="failure", message=answer["failure"])
        else:
            reply.update(text=answer["text"], language=None, decodeMs=1)
    sys.stdout.write(json.dumps(reply) + "\n")
    sys.stdout.flush()
"#;

/// The batch model every host has.
const BATCH_MODEL: &str = "parakeet-v3";

/// A loopback OpenAI that takes the request and keeps it open until `release`.
#[allow(clippy::disallowed_methods, reason = "a real socket thread waits for the test, off the app's clock")]
fn held_transcription_server(text: &'static str) -> (String, Arc<AtomicBool>, Arc<AtomicBool>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let base_url = format!("http://{}/v1", listener.local_addr().expect("addr"));
    let (asked, release) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let (asked_by, released) = (Arc::clone(&asked), Arc::clone(&release));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut length = 0_usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() || line == "\r\n" || line.is_empty() {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap_or(0);
                }
            }
            // A client that gave up leaves a short body; there is nobody to answer then.
            drop(reader.read_exact(&mut vec![0; length]));
            asked_by.store(true, Ordering::SeqCst);
            while !released.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let reply = aiden_json::to_string(&json!({ "text": text }));
            drop(write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            ));
        }
    });
    (base_url, asked, release)
}

// --- The cases. ----------------------------------------------------------------------------------

/// ts: needs-setup never opens the microphone
#[test]
fn needs_setup_never_opens_the_microphone() {
    let (mut app, _) = launch(Options::default());
    patch_settings(&mut app, json!({ "voiceProvider": "local" }));
    press(&mut app);
    app.pump();
    let DictationPillStage::Error { message, retryable } = stage(&app) else { panic!("{:?}", stage(&app)) };
    assert!(message.contains("Download a voice model"), "{message}");
    assert!(!retryable);
    // Opening the microphone creates the recording's file; there is none.
    let captures = std::fs::read_dir(app.paths().user_data.join("dictation-captures"));
    assert_eq!(captures.map_or(0, Iterator::count), 0, "the microphone stayed closed");
}

/// ts: a slow on-device model load shows Loading model… while transcription waits
#[test]
fn a_slow_on_device_model_load_shows_loading_model_while_transcription_waits() {
    let (mut app, pasted) = launch(Options::default());
    let worker = Worker::install(&mut app, BATCH_MODEL, &[Answer::Text("hello")], true);
    start_recording(&mut app);
    // The press warms the model, so its load is already running when the recording stops.
    app.wait_until("the model loads", |_| !worker.frames("load").is_empty());
    press(&mut app);
    app.pump();
    assert_eq!(stage(&app), &DictationPillStage::Transcribing);
    assert!(!shows(&pill(&app), "Loading model…"));

    app.advance_clock(1_800);
    assert!(!shows(&pill(&app), "Loading model…"), "a short wait says nothing");
    app.advance_clock(300);
    assert!(shows(&pill(&app), "Loading model…"));

    // The hand-off reported the recording's length, so the coordinator waits for the on-device
    // budget (over ten minutes) and not the 135 s it allows a recording of unknown length.
    app.advance_clock(140_000);
    assert_eq!(stage(&app), &DictationPillStage::Transcribing);

    // The result clears the notice.
    worker.finish_load();
    app.wait_until("the transcript pasted", |a| matches!(stage(a), DictationPillStage::Done { .. }));
    assert_eq!(pasted.lock().unwrap().as_slice(), ["hello"]);
    assert!(!shows(&pill(&app), "Loading model…"));
}

/// ts: a cloud transcription reports its recording length, so main can size its watchdog
#[test]
fn a_cloud_transcription_reports_its_recording_length_so_main_can_size_its_watchdog() {
    let _seams = aiden_e2e::hold_process_seams();
    let (mut app, pasted) = launch(reporting(Options::default().with_env("OPENAI_API_KEY", "sk-test-voice")));
    let (base_url, _) = transcription_server("hello");
    route_openai_to(&mut app, &base_url);
    patch_settings(&mut app, json!({ "voiceProvider": "openai" }));
    record_and_stop(&mut app);
    app.wait_until("the transcript pasted", |a| matches!(stage(a), DictationPillStage::Done { .. }));
    assert_eq!(pasted.lock().unwrap().as_slice(), ["hello"]);
    app.wait_until("the dictation is counted", |a| reported(a, "voice_used").len() == 1);
    let counted = reported(&app, "voice_used").remove(0);
    assert!(counted.contains("dictation") && counted.contains("cloud") && !counted.contains("hello"), "{counted}");

    // Five minutes of speech get 165 s in the cloud. With that length known, a request still open
    // after the 135 s allowed for a recording of unknown length is not given up.
    let (base_url, asked, release) = held_transcription_server("late");
    route_openai_to(&mut app, &base_url);
    app.wait_until("the pill hides", |a| !a.state().dictation.pill_visible());
    start_recording(&mut app);
    app.advance_clock(300_000);
    press(&mut app);
    app.wait_until("the request is open", |_| asked.load(Ordering::SeqCst));
    app.advance_clock(140_000);
    assert_eq!(stage(&app), &DictationPillStage::Transcribing);
    app.h.update(|s, _| dictation::cancel(s));
    release.store(true, Ordering::SeqCst);
}

/// ts: when main gives up on an operation, the pill cancels the transcription still running for it
#[test]
fn when_main_gives_up_on_an_operation_the_pill_cancels_the_transcription_still_running_for_it() {
    let (mut app, pasted) = launch(Options::default().with_env("OPENAI_API_KEY", "sk-test-voice"));
    let (base_url, asked, release) = held_transcription_server("too late");
    route_openai_to(&mut app, &base_url);
    patch_settings(&mut app, json!({ "voiceProvider": "openai" }));
    record_and_stop(&mut app);
    app.wait_until("the request is open", |_| asked.load(Ordering::SeqCst));

    // The coordinator's watchdog for a recording this short: the on-device budget and 10 s.
    app.advance_clock(626_000);
    let given_up = "Transcription took too long. Your recording was stopped safely; try again.";
    assert!(
        matches!(stage(&app), DictationPillStage::Error { message, .. } if message == given_up),
        "{:?}",
        stage(&app)
    );

    // The request ends although the server never answered it.
    app.wait_until("the transcription is cancelled", |a| !a.state().dictation.composer_transcribing());
    release.store(true, Ordering::SeqCst);
    for _ in 0..20 {
        app.pump();
    }
    assert!(pasted.lock().unwrap().is_empty(), "nothing is delivered for the abandoned operation");
}

/// ts: on-device dictation records with the press's provider and sends raw samples, with no decode
#[test]
fn on_device_dictation_records_with_the_presss_provider_and_sends_raw_samples_with_no_decode() {
    let (mut app, pasted) = launch(Options::default());
    let worker = Worker::install(&mut app, BATCH_MODEL, &[Answer::Text("hello")], false);
    patch_settings(&mut app, json!({ "dictationHistoryAudio": "all" }));
    start_recording(&mut app);
    // The answer for this press is used as is; asking again would now refuse.
    patch_settings(&mut app, json!({ "voiceProvider": "openai" }));
    press(&mut app);
    app.wait_until("the transcript pasted", |a| matches!(stage(a), DictationPillStage::Done { .. }));
    assert_eq!(pasted.lock().unwrap().as_slice(), ["hello"]);

    let frames = worker.frames("transcribe");
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].get("modelId").and_then(Value::as_str), Some(BATCH_MODEL));
    // Exactly the recording's samples (History kept the recording itself).
    let recording = kept_recording(&app).expect("the recording");
    let heard = worker.heard();
    assert!(!heard[0].is_empty());
    assert_eq!(heard[0], decode_wav_to_pcm16_16k(&recording).expect("a WAV"));
}

/// The one recording kept in History.
fn kept_recording(app: &AppHarness) -> Option<Vec<u8>> {
    let file = |entry: &Value| entry.get("audio")?.get("file")?.as_str().map(str::to_owned);
    let name = history_entries(app).first().and_then(file)?;
    std::fs::read(app.paths().user_data.join("dictation-history").join("audio").join(Path::new(&name))).ok()
}

/// ts: a recording that captured nothing reports an empty result instead of waiting out the watchdog
#[test]
fn a_recording_that_captured_nothing_reports_an_empty_result_instead_of_waiting_out_the_watchdog() {
    let (mut app, pasted) = launch(Options::default());
    let worker = Worker::install(&mut app, BATCH_MODEL, &[Answer::Text("never")], false);
    app.pump();
    press(&mut app);
    assert!(matches!(stage(&app), DictationPillStage::Listening { .. }), "{:?}", stage(&app));
    // The second press is past the debounce, but the microphone heard nothing in between.
    app.clock.advance(60);
    press(&mut app);
    app.wait_until("the empty result", |a| matches!(stage(a), DictationPillStage::Error { .. }));
    assert!(
        matches!(stage(&app), DictationPillStage::Error { message, retryable: false } if message == "No speech detected.")
    );
    assert!(worker.frames("transcribe").is_empty(), "nothing was sent");
    assert!(pasted.lock().unwrap().is_empty());
}

/// ts: a failed dictation hands its recording to History, and Retry re-transcribes the held audio as a new operation
#[test]
fn a_failed_dictation_hands_its_recording_to_history_and_retry_re_transcribes_the_held_audio_as_a_new_operation() {
    let (mut app, pasted) = launch(Options::default());
    let answers = [Answer::Failure("The decoder stopped."), Answer::Text("second time lucky")];
    let worker = Worker::install(&mut app, BATCH_MODEL, &answers, false);
    record_and_stop(&mut app);
    app.wait_until("the failure", |a| matches!(stage(a), DictationPillStage::Error { .. }));
    assert!(matches!(stage(&app), DictationPillStage::Error { retryable: true, .. }), "{:?}", stage(&app));

    // The failure carries the recording as a WAV of exactly the captured samples.
    let failed = history_entries(&app);
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0].get("status").and_then(Value::as_str), Some("failed"));
    assert!(failed[0].get("durationSeconds").and_then(Value::as_f64).is_some_and(|seconds| seconds > 0.0));
    let audio = failed[0].get("audio").expect("the recording is kept");
    assert_eq!(audio.get("mimeType").and_then(Value::as_str), Some("audio/wav"));
    let kept = kept_recording(&app).expect("the recording");
    assert_eq!(worker.heard()[0], decode_wav_to_pcm16_16k(&kept).expect("a WAV"));

    let mut view = pill(&app);
    assert!(shows(&view, "Saved to History"));
    let retry = view.by_role("button", "Retry").expect("Retry");
    view.click_node(&retry);
    assert_eq!(view.state().pressed, Some("retry"));
    let given_up = app.state().dictation.coordinator.current_operation_id().map(str::to_owned);
    app.h.update(|s, _| dictation::retry(s));
    let retried = app.state().dictation.coordinator.current_operation_id().map(str::to_owned);
    assert!(retried.is_some() && retried != given_up, "Retry is a new operation");

    app.wait_until("the transcript pasted", |a| matches!(stage(a), DictationPillStage::Done { .. }));
    assert_eq!(pasted.lock().unwrap().as_slice(), ["second time lucky"]);
    let heard = worker.heard();
    assert_eq!(heard.len(), 2);
    assert_eq!(heard[0], heard[1], "the held audio is sent again");
    let counted = format!("local-voice / On-device voice / {BATCH_MODEL} / true: 1, 1, 2, 0");
    assert_eq!(voice_usage(&app), [counted], "the failed decode and the retry");
    // History keeps no audio for successes by default.
    let done = history_entries(&app);
    assert_eq!(done.len(), 1, "the retry settles the failed entry: {done:?}");
    assert_eq!(done[0].get("status").and_then(Value::as_str), Some("completed"));
    assert_eq!(done[0].get("text").and_then(Value::as_str), Some("second time lucky"));
    assert!(done[0].get("audio").is_none_or(Value::is_null), "{:?}", done[0]);
}

/// ts: a failure the coordinator says is not retryable offers no Retry
#[test]
fn a_failure_the_coordinator_says_is_not_retryable_offers_no_retry() {
    let (mut app, _) = launch(Options::default());
    Worker::install(&mut app, BATCH_MODEL, &[Answer::Text("")], false);
    record_and_stop(&mut app);
    app.wait_until("the failure", |a| matches!(stage(a), DictationPillStage::Error { .. }));
    let view = pill(&app);
    assert!(shows(&view, "No speech detected."));
    assert!(view.by_role("button", "Retry").is_none());
    assert!(!shows(&view, "Saved to History"));
}

#[test]
fn history_retry_transcribes_on_device_and_counts_local_voice_usage() {
    let (mut app, _) = launch(Options::default());
    let clipboard = rune::clipboard::memory();
    app.h.rt.use_clipboard(&clipboard);
    let answers = [Answer::Failure("The decoder stopped."), Answer::Text("retried locally")];
    let worker = Worker::install(&mut app, BATCH_MODEL, &answers, false);
    seed_failed_dictation(&app, "local-retry-1");

    app.h.update(|s, _| dictation::retry_history_entry(s, "local-retry-1".to_owned()));
    app.wait_until("the failed local retry finishes", |a| {
        !a.state().voice_ui.history.busy_ids.contains("local-retry-1")
    });
    let after_fail = format!("local-voice / On-device voice / {BATCH_MODEL} / true: 0, 1, 1, 0");
    assert_eq!(voice_usage(&app), [after_fail]);

    app.h.update(|s, _| dictation::retry_history_entry(s, "local-retry-1".to_owned()));
    app.wait_until("the succeeded local retry finishes", |a| {
        !a.state().voice_ui.history.busy_ids.contains("local-retry-1")
    });
    assert_eq!(clipboard.text().as_deref().map(String::as_str), Some("retried locally"));
    assert_eq!(worker.heard().len(), 2);
    let after_ok = format!("local-voice / On-device voice / {BATCH_MODEL} / true: 1, 1, 2, 0");
    assert_eq!(voice_usage(&app), [after_ok]);
}

/// Live words need a model that runs on Metal (`livePreview`) and streams need transcribe.cpp; the
/// catalog offers both on Apple Silicon.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod live {
    use super::*;

    /// What the OS recorder does while it records: a second of speech-level PCM16 lands in the
    /// recording's file. Rune's headless microphone writes its file again when it stops, so these
    /// are its own samples (`FakeMicrophone::default`, a tone that swells every 1.6 s), and the
    /// clock moves with them: the finished recording goes on from what was heard.
    fn speak(app: &mut AppHarness) {
        let dir = app.paths().user_data.join("dictation-captures");
        let recording = move || {
            let files = std::fs::read_dir(&dir).ok()?.flatten().map(|entry| entry.path());
            files.into_iter().find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("dictation-")))
        };
        app.wait_until("the recorder created its file", |_| {
            recording().is_some_and(|p| p.metadata().is_ok_and(|m| m.len() >= 44))
        });
        let path = recording().expect("the recording");
        let header = std::fs::read(&path).expect("the header");
        let rate = u32::from_le_bytes([header[24], header[25], header[26], header[27]]);
        let mut bytes = Vec::new();
        for i in 0..rate {
            let (t, tau) = (f64::from(i) / f64::from(rate), std::f64::consts::TAU);
            let sample = (0.3 * (0.5 - 0.5 * (tau * t / 1.6).cos()) * (tau * 220.0 * t).sin()) as f32;
            bytes.extend_from_slice(&((sample * 32_767.0).round() as i16).to_le_bytes());
        }
        let mut file = std::fs::OpenOptions::new().append(true).open(&path).expect("open the recording");
        file.write_all(&bytes).expect("append speech");
        app.advance_clock(1_000);
    }

    fn live_words(app: &AppHarness) -> Option<String> {
        let h = pill(app);
        h.by_role("group", "Live transcription")?;
        let DictationPillStage::Listening { preview } = stage(app) else { return None };
        shows(&h, preview).then(|| preview.clone())
    }

    /// ts: a model that can keep up shows live words in the pill, and only the final text is reported
    #[test]
    fn a_model_that_can_keep_up_shows_live_words_in_the_pill_and_only_the_final_text_is_reported() {
        let (mut app, pasted) = launch(Options::default());
        let answers = [Answer::Text("hello there"), Answer::Text("Hello there, friend.")];
        let worker = Worker::install(&mut app, "parakeet-v3-metal", &answers, false);
        start_recording(&mut app);
        assert_eq!(live_words(&app), None, "nothing is heard yet");
        speak(&mut app);
        app.wait_until("the live words", |a| live_words(a).is_some());
        assert_eq!(live_words(&app).as_deref(), Some("hello there"));
        assert!(pasted.lock().unwrap().is_empty(), "live words are only shown");

        press(&mut app);
        app.wait_until("the transcript pasted", |a| matches!(stage(a), DictationPillStage::Done { .. }));
        app.wait_until("the pill hides", |a| !a.state().dictation.pill_visible());
        // One paste at the end, with the final decode's text rather than the preview's.
        assert_eq!(pasted.lock().unwrap().as_slice(), ["Hello there, friend."]);
        assert_eq!(worker.heard().len(), 2, "the preview stopped before the final decode");
    }

    /// ts: a streaming model's stream is handed to the final transcription, and its text is pasted
    #[test]
    fn a_streaming_models_stream_is_handed_to_the_final_transcription_and_its_text_is_pasted() {
        let (mut app, pasted) = launch(Options::default());
        let answers = [Answer::Text("streamed to"), Answer::Text("Streamed to the end.")];
        let worker = Worker::install(&mut app, "parakeet-unified-en-0.6b", &answers, false);
        patch_settings(&mut app, json!({ "dictationHistoryAudio": "all" }));
        start_recording(&mut app);
        speak(&mut app);
        app.wait_until("the live words", |a| live_words(a).is_some());
        press(&mut app);
        app.wait_until("the transcript pasted", |a| matches!(stage(a), DictationPillStage::Done { .. }));
        assert_eq!(pasted.lock().unwrap().as_slice(), ["Streamed to the end."]);

        // The stream went on to the end: its last pass holds the whole recording and begins with
        // what the stream had already heard.
        let heard = worker.heard();
        let (first, last) = (heard.first().expect("a feed"), heard.last().expect("the final"));
        assert!(heard.len() >= 2 && last.len() > first.len());
        assert!(last.starts_with(first), "the stream went on to the end");
        let recording = kept_recording(&app).expect("the recording");
        assert_eq!(last, &decode_wav_to_pcm16_16k(&recording).expect("a WAV"), "none of the recording is missing");
    }
}
