//! port-of: renderer/components/composer-dictation.test.tsx
//!
//! Composer dictation through the app path: the composer mic records with Rune's headless fake
//! microphone. For live words the test does what the OS recorder does while it records (appends
//! PCM16 to the recording file); the app follows that file (`WavStreamTail`) into
//! `LivePreviewBuffer` -> `NativeSpeechHost` (`LocalSpeechLane` + `LocalSpeechModelState`) -> a
//! fake stdio worker speaking the real JSON-lines protocol. Live words appear in the draft at the
//! caret (read-only, Send / Enter / ↑ blocked) and the final decode replaces them once.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};

use aiden_chats::{AppendMeta, NewChat};
use aiden_desktop::providers::services::install_memory_keyring_for_test;
use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, Options};
use aiden_json::{Value, json};

/// A loopback `/audio/transcriptions` that holds each answer until the test sends its text.
fn gated_transcription_server() -> (String, Sender<String>, Arc<Mutex<usize>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let origin = format!("http://{}", listener.local_addr().expect("addr"));
    let (answer_tx, answer_rx) = channel::<String>();
    let requests = Arc::new(Mutex::new(0usize));
    let seen = Arc::clone(&requests);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() || line == "\r\n" || line.is_empty() {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0; length];
            // The fake provider answers whatever arrived; a short body is the client's problem.
            drop(reader.read_exact(&mut body));
            *seen.lock().unwrap() += 1;
            let Ok(text) = answer_rx.recv() else { return };
            let reply = aiden_json::to_string(&json!({ "text": text }));
            // The client may already have gone (a cancelled transcription); nothing to report.
            drop(write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            ));
        }
    });
    (format!("{origin}/v1"), answer_tx, requests)
}

/// `<Harness sessionChat={ANSWERED} />`: a chat whose prompt history holds "Plan the release".
fn answered_chat(app: &mut AppHarness) {
    let ws = app.state().composer_snap.active_workspace_id.clone().expect("active workspace id");
    std::fs::create_dir_all(app.paths().user_data.join("chats")).expect("create chats dir");
    let id = app
        .state()
        .services
        .chats
        .create(NewChat {
            id: Some("answered-dictation".into()),
            title: Some("Release".into()),
            workspace_id: Some(ws),
            ..Default::default()
        })
        .unwrap()
        .get("id")
        .and_then(Value::as_str)
        .unwrap()
        .to_owned();
    for msg in [
        json!({ "role": "user", "content": "Plan the release" }),
        json!({ "role": "assistant", "content": "Here is a plan." }),
    ] {
        app.state().services.chats.append_message(&id, &msg, AppendMeta::default()).unwrap();
    }
    app.h.update(|s, _| {
        s.reload_chats();
        s.sync();
    });
    app.press("mod+1");
    app.wait_until("the answered chat opened", |a| a.has_text("Here is a plan."));
}

/// ts: ↑ cannot abandon capture before any live words arrive, and works again after an empty decode
#[test]
fn up_cannot_abandon_capture_before_any_live_words_arrive_and_works_again_after_an_empty_decode() {
    install_memory_keyring_for_test();
    let (base_url, answer, requests) = gated_transcription_server();
    let mut app = AppHarness::launch(
        Options::default().with_workspace("Aiden E2E workspace").with_env("OPENAI_API_KEY", "sk-test-voice"),
    );
    app.finish_lm_studio_onboarding();
    app.h.update(move |s, _| {
        let book = &s.services.provider_services.providers;
        let mut all = book.all();
        match all.iter_mut().find(|p| p.id == "openai") {
            Some(openai) => openai.base_url = base_url.clone(),
            None => all.push(aiden_provider_prefs::types::Provider {
                id: "openai".to_owned(),
                label: "OpenAI".to_owned(),
                base_url: base_url.clone(),
                ..Default::default()
            }),
        }
        book.set(all);
        s.services.settings.set(&json!({ "voiceProvider": "openai" })).expect("settings saved");
    });
    answered_chat(&mut app);
    let history_open = |a: &AppHarness| a.role("listbox", "Message history").is_some();

    app.click_button("Start voice input");
    app.wait_until("the mic records", |a| a.button("Stop recording").is_some());
    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("ArrowUp");
    assert!(!history_open(&app), "an empty preview does not mean there is no recording to lose");
    assert_eq!(app.state().composer.edit.text, "");
    assert!(app.button("Stop recording").is_some(), "capture stays active");

    for _ in 0..20 {
        app.pump();
    }
    app.click_button("Stop recording");
    app.wait_until("the final decode is requested", |_| *requests.lock().unwrap() == 1);
    let mic = app.button("Start voice input").expect("the transcribing mic");
    assert!(!mic.info.focusable, "the mic is disabled until its decode settles");
    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("ArrowUp");
    assert!(!history_open(&app), "an empty box still waits for its final decode");
    assert_eq!(app.state().composer.edit.text, "");

    answer.send(String::new()).expect("answer the decode");
    app.wait_until("the mic is idle again", |a| a.button("Start voice input").is_some_and(|b| b.info.focusable));
    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("ArrowUp");
    app.wait_until("history popover opens after decode settles", history_open);
    assert_eq!(
        app.state().composer.edit.text,
        "Plan the release",
        "a settled empty box can open message history again"
    );
}

/// React's live words exist only for models with `livePreview` (Parakeet on Metal), which the
/// catalog offers on Apple Silicon only (`hosts: APPLE_SILICON_HOSTS`); elsewhere the composer has
/// no live preview to test.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod live {
    use std::ffi::OsString;
    use std::io::Write;
    use std::path::PathBuf;

    use aiden_desktop::dictation::LocalVoice;
    use aiden_desktop::providers::services::install_memory_keyring_for_test;
    use aiden_desktop::view::COMPOSER_INPUT_KEY;
    use aiden_e2e::{AppHarness, Options};
    use aiden_json::json;
    use aiden_voice_native::SpeechWorkerCommand;

    use super::answered_chat;

    /// `textbox.readOnly`: typing into the focused composer leaves `shown` as it is.
    fn assert_read_only(app: &mut AppHarness, shown: &str, why: &str) {
        app.h.focus(COMPOSER_INPUT_KEY);
        app.type_text("x");
        app.pump();
        assert_eq!(app.state().composer.edit.text, shown, "{why}");
    }

    /// Offscreen screenshot for review when `AIDEN_SNAP_DIR` is set; a no-op otherwise.
    fn snap(app: &mut AppHarness, name: &str) {
        if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
            app.h.settle();
            drop(app.h.snap_to(std::path::Path::new(&dir).join(format!("{name}.png"))));
        }
    }

    /// Installs a fake installed local speech model and a fake stdio worker speaking the real
    /// JSON-lines protocol: the first `transcribe` (live preview) answers `live_text` at once;
    /// the second `transcribe` (final decode) touches `final_started` and waits for `final_answer`.
    fn install_live_local_worker(app: &mut AppHarness, live_text: &str) -> (PathBuf, PathBuf) {
        let dir = app.paths().user_data.join("fake-live-worker");
        std::fs::create_dir_all(&dir).expect("create fake worker dir");
        let final_started = dir.join("final-started");
        let final_answer = dir.join("final-answer.txt");
        let script = dir.join("worker.py");
        let py = format!(
            r#"import json, os, sys, time
live_text = {live_text:?}
started_path = {started:?}
answer_path = {answer:?}
count = 0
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
    if kind == "status":
        reply = {{"version": ver, "kind": "result", "requestId": req_id, "ready": True, "error": None}}
    elif kind == "load":
        reply = {{"version": ver, "kind": "result", "requestId": req_id, "loadMs": 1}}
    elif kind == "release":
        reply = {{"version": ver, "kind": "result", "requestId": req_id}}
    elif kind == "transcribe":
        count += 1
        if count == 1:
            reply = {{"version": ver, "kind": "result", "requestId": req_id, "text": live_text, "language": None, "decodeMs": 1}}
        else:
            with open(started_path, "w") as f:
                f.write("1")
            while not os.path.exists(answer_path):
                time.sleep(0.01)
            with open(answer_path, "r") as f:
                final_text = f.read()
            reply = {{"version": ver, "kind": "result", "requestId": req_id, "text": final_text, "language": None, "decodeMs": 1}}
    else:
        reply = {{"version": ver, "kind": "failure", "requestId": req_id, "message": "unknown"}}
    sys.stdout.write(json.dumps(reply) + "\n")
    sys.stdout.flush()
"#,
            live_text = live_text,
            started = final_started.to_string_lossy(),
            answer = final_answer.to_string_lossy(),
        );
        std::fs::write(&script, py).expect("write fake worker script");

        let (platform, arch) = aiden_voice_native::library::host_platform();
        let host = aiden_voice::local_speech::catalog::SpeechModelHost { platform, arch };
        let spec = aiden_voice::local_speech::catalog::speech_models_for_host(host)
            .into_iter()
            .find(|spec| spec.live_preview)
            .expect("a live-preview speech model for this host");
        let model_dir = app.paths().user_data.join("voice-models").join(spec.id);
        std::fs::create_dir_all(&model_dir).expect("create fake model dir");
        for (_, rel) in spec.files {
            let file_path = model_dir.join(rel);
            if let Some(parent) = file_path.parent() {
                std::fs::create_dir_all(parent).expect("create model file parent");
            }
            std::fs::write(&file_path, b"fixture").expect("write dummy model file");
        }

        let command = SpeechWorkerCommand {
            program: PathBuf::from("python3"),
            args: vec![OsString::from("-u"), script.into_os_string()],
        };
        let user_data = app.paths().user_data.clone();
        let model_id = spec.id.to_owned();
        app.h.update(move |s, _| {
            s.dictation.set_local_voice(LocalVoice::with_command(&user_data, command, PathBuf::new()));
            s.services
                .settings
                .set(&json!({ "voiceProvider": "local", "localVoiceModel": model_id }))
                .expect("settings saved");
            s.reload_settings();
        });
        (final_started, final_answer)
    }

    /// Lets the fake worker's held final decode answer `text`. The worker polls for the file to
    /// exist, so it is written beside it and renamed into place: a plain write could be seen
    /// created but still empty, and the worker would answer "" (no speech).
    fn release_final_answer(final_answer: &std::path::Path, text: &str) {
        let staged = final_answer.with_extension("partial");
        std::fs::write(&staged, text).expect("write final answer");
        std::fs::rename(&staged, final_answer).expect("publish final answer");
    }

    /// What the OS recorder does while it records: append a quiet moment and one second of
    /// speech-level PCM16 to the recording file it created, at the rate and channel count its
    /// header declares. Speech is whatever stands out from the quiet (the noise floor).
    fn speak_into_the_recording(app: &mut AppHarness) {
        let dir = app.paths().user_data.join("dictation-captures");
        let recording = move || {
            std::fs::read_dir(&dir).ok()?.flatten().map(|entry| entry.path()).find(|path| {
                path.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("composer-") && n.ends_with(".wav"))
            })
        };
        app.wait_until("the recorder created its file", |_| {
            recording().is_some_and(|p| p.metadata().is_ok_and(|m| m.len() >= 44))
        });
        let path = recording().expect("the recording file");
        let header = std::fs::read(&path).expect("read the recording header");
        let channels = usize::from(u16::from_le_bytes([header[22], header[23]]));
        let rate = u32::from_le_bytes([header[24], header[25], header[26], header[27]]);
        let mut bytes = vec![0_u8; rate as usize / 2 * channels * 2];
        for i in 0..rate {
            let sample = ((f64::from(i) * 220.0 * std::f64::consts::TAU / f64::from(rate)).sin() * 8_000.0) as i16;
            for _ in 0..channels {
                bytes.extend_from_slice(&sample.to_le_bytes());
            }
        }
        let mut file = std::fs::OpenOptions::new().append(true).open(&path).expect("open the recording");
        file.write_all(&bytes).expect("append audio");
    }

    /// ts: live dictation words appear in the draft at the caret and the final text replaces them
    #[test]
    fn live_dictation_words_appear_in_the_draft_at_the_caret_and_the_final_text_replaces_them() {
        install_memory_keyring_for_test();
        let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
        app.finish_lm_studio_onboarding();
        let (final_started, final_answer) = install_live_local_worker(&mut app, "on safari");

        // Put "Fix the bug in login" in the composer with caret at byte 11 ("Fix the bug| in login").
        app.h.update(|s, _| {
            s.composer.edit = rune::TextEdit::new("Fix the bug in login");
            s.composer.edit.set_caret(11);
        });
        app.pump();

        app.click_button("Start voice input");
        app.wait_until("the mic records", |a| a.button("Stop recording").is_some());

        speak_into_the_recording(&mut app);
        app.wait_until("live words appear at the caret", |a| {
            a.state().composer.edit.text == "Fix the bug on safari in login"
        });
        assert_read_only(
            &mut app,
            "Fix the bug on safari in login",
            "the live words are not editable while they may still change",
        );
        snap(&mut app, "composer-live-words");

        // Stopping keeps the last live words until the final decode returns.
        for _ in 0..10 {
            app.pump();
        }
        app.click_button("Stop recording");
        app.wait_until("final decode requested", |_| final_started.exists());
        assert_read_only(&mut app, "Fix the bug on safari in login", "stopping keeps the live words read-only");
        snap(&mut app, "composer-live-transcribing");

        // What shows is not yet the draft, so neither Enter nor Send sends it.
        assert!(
            app.button("Send message").is_some_and(|b| !b.info.focusable),
            "Send message is disabled while transcribing"
        );
        app.h.focus(COMPOSER_INPUT_KEY);
        app.press("Enter");
        app.pump();
        assert_eq!(app.state().composer.edit.text, "Fix the bug on safari in login");

        // Release final decode: final text replaces live words once and unlocks the draft.
        release_final_answer(&final_answer, "on Safari");
        app.wait_until("final text replaces live words", |a| {
            a.state().composer.edit.text == "Fix the bug on Safari in login"
        });
        // The textbox is editable again: a typed character lands, and Backspace takes it back.
        app.h.focus(COMPOSER_INPUT_KEY);
        app.type_text("x");
        app.pump();
        assert_eq!(
            app.state().composer.edit.text.len(),
            "Fix the bug on Safari in login".len() + 1,
            "textbox is editable again after final decode"
        );
        app.press("Backspace");
        app.pump();
        assert_eq!(app.state().composer.edit.text, "Fix the bug on Safari in login");
        snap(&mut app, "composer-live-final");

        // Enter now sends the finalized draft.
        app.h.focus(COMPOSER_INPUT_KEY);
        app.press("Enter");
        app.wait_until("finalized draft is sent", |a| {
            a.state().composer.edit.text.is_empty() && a.has_text("Fix the bug on Safari in login")
        });
    }

    /// ts: ↑ keeps live dictation in the current chat until its final transcript can be sent
    #[test]
    fn up_keeps_live_dictation_in_the_current_chat_until_its_final_transcript_can_be_sent() {
        install_memory_keyring_for_test();
        let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
        app.finish_lm_studio_onboarding();
        let (final_started, final_answer) = install_live_local_worker(&mut app, "Keep these words");
        answered_chat(&mut app);
        let history_open = |a: &AppHarness| a.role("listbox", "Message history").is_some();

        app.click_button("Start voice input");
        app.wait_until("the mic records", |a| a.button("Stop recording").is_some());

        speak_into_the_recording(&mut app);
        app.wait_until("live words appear in draft", |a| a.state().composer.edit.text == "Keep these words");

        app.h.focus(COMPOSER_INPUT_KEY);
        app.press("ArrowUp");
        app.pump();
        assert!(!history_open(&app), "a visible dictated draft must not navigate to history/fork");
        assert_eq!(app.state().composer.edit.text, "Keep these words");
        assert!(app.button("Stop recording").is_some(), "capture stays active");

        for _ in 0..10 {
            app.pump();
        }
        app.click_button("Stop recording");
        app.wait_until("final decode requested", |_| final_started.exists());
        app.h.focus(COMPOSER_INPUT_KEY);
        app.press("ArrowUp");
        app.pump();
        assert!(!history_open(&app), "the pending final decode still belongs to this chat");

        release_final_answer(&final_answer, "Keep these words.");
        app.wait_until("final text replaces live words", |a| a.state().composer.edit.text == "Keep these words.");
        app.h.focus(COMPOSER_INPUT_KEY);
        app.press("ArrowUp");
        app.pump();
        assert!(!history_open(&app), "finalized text is still a draft");

        app.press("Enter");
        app.wait_until("finalized draft is sent", |a| {
            a.state().composer.edit.text.is_empty() && a.has_text("Keep these words.")
        });
    }
}
