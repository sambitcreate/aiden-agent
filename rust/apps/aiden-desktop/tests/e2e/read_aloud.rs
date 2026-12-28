//! Desktop E2E: Text-to-Speech / Read Aloud through Settings → Voice & Speech
//! and the chat message bubble footer, backed by a loopback Gemini TTS server.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::{Arc, Mutex};

use aiden_desktop::app::App;
use aiden_desktop::providers::services::install_memory_keyring_for_test;

use aiden_e2e::{AppHarness, Options};
use aiden_feature_settings::remote_access::{RemoteBeginPairingResult, RemotePairingTransport};
use aiden_feature_settings::shell::CONTENT_KEY;
use aiden_feature_transcript::host::ReadAloudPhase;
use aiden_json::{Object, Value, json};
use aiden_tts::{AudioContextPort, AudioContextState, AudioSourcePort, DecodedAudioBuffer};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;

use crate::analytics_save_events::{reported, reporting};

fn reveal(app: &mut AppHarness, key: &str) {
    let Some(node) = app.h.by_key(key) else { return };
    let (_, y) = node.center();
    let (_, height) = app.options().viewport;
    if y > height - 160.0 || y < 60.0 {
        app.h.wheel(CONTENT_KEY, -(y - height / 2.0));
        app.pump();
    }
}

fn wav_base64() -> String {
    let samples = vec![0u8; 32];
    let mut bytes = vec![0u8; 44 + samples.len()];
    bytes[0..4].copy_from_slice(b"RIFF");
    bytes[4..8].copy_from_slice(&((36 + samples.len()) as u32).to_le_bytes());
    bytes[8..12].copy_from_slice(b"WAVE");
    bytes[12..16].copy_from_slice(b"fmt ");
    bytes[16..20].copy_from_slice(&16u32.to_le_bytes());
    bytes[20..22].copy_from_slice(&1u16.to_le_bytes());
    bytes[22..24].copy_from_slice(&1u16.to_le_bytes());
    bytes[24..28].copy_from_slice(&24000u32.to_le_bytes());
    bytes[28..32].copy_from_slice(&48000u32.to_le_bytes());
    bytes[32..34].copy_from_slice(&2u16.to_le_bytes());
    bytes[34..36].copy_from_slice(&16u16.to_le_bytes());
    bytes[36..40].copy_from_slice(b"data");
    bytes[40..44].copy_from_slice(&(samples.len() as u32).to_le_bytes());
    bytes[44..].copy_from_slice(&samples);
    BASE64.encode(bytes)
}

#[derive(Clone, Debug)]
struct CapturedTtsRequest {
    path: String,
    api_key: String,
    body: serde_json::Value,
}

fn start_loopback_tts_server() -> (String, Arc<Mutex<Vec<CapturedTtsRequest>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let origin = format!("http://{}", listener.local_addr().expect("addr"));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    let response_json = serde_json::json!({
        "id": "interaction-e2e-1",
        "status": "completed",
        "steps": [
            {
                "type": "model_output",
                "content": [
                    {
                        "type": "audio",
                        "mime_type": "audio/wav",
                        "data": wav_base64(),
                        "sample_rate": 24000,
                        "channels": 1,
                    }
                ]
            }
        ],
        "usage": { "total_input_tokens": 6, "total_output_tokens": 320 }
    })
    .to_string();

    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut request_line = String::new();
            if reader.read_line(&mut request_line).is_err() {
                continue;
            }
            let path = request_line.split_whitespace().nth(1).unwrap_or_default().to_owned();
            let (mut length, mut api_key) = (0usize, String::new());
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() || line == "\r\n" || line.is_empty() {
                    break;
                }
                if let Some((k, v)) = line.split_once(':') {
                    let lower = k.trim().to_ascii_lowercase();
                    if lower == "content-length" {
                        length = v.trim().parse().unwrap_or(0);
                    } else if lower == "x-goog-api-key" {
                        api_key = v.trim().to_owned();
                    }
                }
            }
            let mut body_buf = vec![0u8; length];
            drop(reader.read_exact(&mut body_buf));
            let body: serde_json::Value = serde_json::from_slice(&body_buf).unwrap_or(serde_json::Value::Null);
            log.lock().unwrap().push(CapturedTtsRequest { path, api_key, body });
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_json}",
                response_json.len()
            );
            drop(stream.write_all(reply.as_bytes()));
            drop(stream.flush());
        }
    });

    (origin, seen)
}

/// A silent output: it records what would be heard, and a segment lasts until the test ends it.
struct SilentContext {
    state: Mutex<AudioContextState>,
    sources: Arc<Mutex<Vec<Arc<SilentSource>>>>,
}

type Ended = Box<dyn FnOnce() + Send + 'static>;

#[derive(Default)]
struct SilentSource {
    started: std::sync::atomic::AtomicBool,
    stopped: std::sync::atomic::AtomicBool,
    ended: Mutex<Option<Ended>>,
}

impl AudioSourcePort for SilentSource {
    fn connect(&self) {}
    fn disconnect(&self) {}
    fn start(&self, _at_seconds: f64) {
        self.started.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    fn stop(&self) {
        self.stopped.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    fn set_on_ended(&self, cb: Option<Ended>) {
        *self.ended.lock().unwrap() = cb;
    }
}

impl AudioContextPort for SilentContext {
    fn state(&self) -> AudioContextState {
        *self.state.lock().unwrap()
    }
    fn current_time(&self) -> f64 {
        0.0
    }
    fn resume(&self) -> Result<(), String> {
        *self.state.lock().unwrap() = AudioContextState::Running;
        Ok(())
    }
    fn suspend(&self) -> Result<(), String> {
        *self.state.lock().unwrap() = AudioContextState::Suspended;
        Ok(())
    }
    fn close(&self) -> Result<(), String> {
        *self.state.lock().unwrap() = AudioContextState::Closed;
        Ok(())
    }
    fn decode_audio_data(&self, wav: &[u8]) -> Result<DecodedAudioBuffer, String> {
        aiden_tts::validate_wav_container(wav).map_err(|e| e.message)?;
        Ok(DecodedAudioBuffer { duration: 1.0 })
    }
    fn create_buffer_source(&self) -> Arc<dyn AudioSourcePort> {
        let source = Arc::new(SilentSource::default());
        self.sources.lock().unwrap().push(Arc::clone(&source));
        source
    }
}

fn phase(app: &AppHarness) -> Option<ReadAloudPhase> {
    app.state().transcript.read_aloud.as_ref().map(|ra| ra.phase)
}

fn press(app: &mut AppHarness, label: &str) {
    let key = app
        .h
        .elements()
        .iter()
        .find(|e| e.role == "button" && e.label.as_deref() == Some(label))
        .and_then(|e| e.key.clone())
        .unwrap_or_else(|| panic!("no {label} button"));
    assert!(app.h.click(&key), "press {label}");
    app.pump();
}

/// A silent output in place of the system player, and synthesis on loopback.
fn install(state: &mut App, origin: &str, sources: &Arc<Mutex<Vec<Arc<SilentSource>>>>) {
    state.tts.set_base_url(origin);
    let sources = Arc::clone(sources);
    state.tts.set_audio(Arc::new(move || {
        Ok(Arc::new(SilentContext { state: Mutex::new(AudioContextState::Running), sources: Arc::clone(&sources) })
            as Arc<dyn AudioContextPort>)
    }));
}

/// Turns Read Aloud on with a key of its own, through the real controls, from a chat with a reply.
fn set_up(app: &mut AppHarness) {
    // The speaker opens the Text to Speech tab, whose settings load by themselves.
    press(app, "Set up read aloud");
    app.wait_until("Text to Speech settings", |a| a.h.by_key("tts-settings-root").is_some());
    assert!(!app.state().voice_ui.tts.snapshot.as_ref().unwrap().credential_ready);

    // Turn it on with a dedicated key through the real controls.
    assert!(app.h.click("tts-enabled-switch"));
    app.pump();
    app.h.update(|s, _| {
        aiden_desktop::tts::handle_settings_action(
            s,
            aiden_feature_voice::tts_settings::TtsSettingsAction::Patch(aiden_tts::TtsSettingsPatch {
                credential_source: Some(aiden_tts::TtsCredentialSource::Dedicated),
                ..aiden_tts::TtsSettingsPatch::default()
            }),
        );
    });
    app.pump();
    reveal(app, "tts-dedicated-key-input");
    assert!(app.h.click("tts-dedicated-key-input"), "focus the key field");
    app.h.type_text("loopback-tts-key");
    app.pump();
    press(app, "Save key");
    let tts = &app.state().voice_ui.tts;
    assert!(tts.dedicated_key.text.is_empty(), "a saved key leaves the field");
    assert!(tts.snapshot.as_ref().unwrap().credential_ready);
}

#[test]
fn read_aloud_is_set_up_in_settings_and_plays_the_latest_reply() {
    let (tts_origin, captured) = start_loopback_tts_server();
    let sources: Arc<Mutex<Vec<Arc<SilentSource>>>> = Arc::default();
    let _seams = aiden_e2e::hold_process_seams();
    let mut app = AppHarness::launch(reporting(Options::default()));
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| install(s, &tts_origin, &sources));

    // A chat whose reply is ready, before Read Aloud is set up.
    let chat_id = "chat-read-aloud-e2e";
    let ws_id = app.state().workspaces[0].id.clone();
    let chat_doc = json!({
        "id": chat_id,
        "title": "Read Aloud Test",
        "workspaceId": ws_id,
        "createdAt": 1000,
        "updatedAt": 2000,
        "messages": [
            { "id": "u1", "role": "user", "content": "Say hello", "createdAt": 1000 },
            { "id": "a1", "role": "assistant", "content": "Hello from Aiden Read Aloud.", "createdAt": 2000 }
        ]
    });
    let chats_dir = app.paths().user_data.join("chats");
    std::fs::create_dir_all(&chats_dir).unwrap();
    std::fs::write(chats_dir.join(format!("{chat_id}.json")), aiden_json::to_string_pretty(&chat_doc)).unwrap();
    app.h.update(|s, _| {
        s.reload_chats();
        s.navigate(aiden_shell_core::route::Route::Chat { chat_id: chat_id.to_owned() });
        s.sync();
    });
    app.wait_until("the reply offers setup", |a| phase(a) == Some(ReadAloudPhase::NotConfigured));

    set_up(&mut app);

    // Saved for the next launch, without the key.
    let settings = std::fs::read_to_string(app.paths().user_data.join("settings.json")).unwrap();
    let saved: serde_json::Value = serde_json::from_str(&settings).unwrap();
    assert_eq!(saved["settings"]["tts"]["enabled"], true);
    assert_eq!(saved["settings"]["tts"]["credentialSource"], "dedicated");
    assert!(!settings.contains("loopback-tts-key"), "the key never reaches settings.json");

    // Preview speaks the sample; Stop preview silences it.
    reveal(&mut app, "tts-preview-button");
    assert!(app.h.click("tts-preview-button"), "Preview sample");
    app.wait_until("the sample plays", |_| {
        sources.lock().unwrap().first().is_some_and(|s| s.started.load(std::sync::atomic::Ordering::SeqCst))
    });
    assert!(app.state().voice_ui.tts.preview_active);
    {
        let requests = captured.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].path, "/v1beta/interactions");
        assert_eq!(requests[0].api_key, "loopback-tts-key");
    }
    assert!(app.h.click("tts-preview-button"), "Stop preview");
    app.pump();
    assert!(!app.state().voice_ui.tts.preview_active);
    assert!(sources.lock().unwrap()[0].stopped.load(std::sync::atomic::Ordering::SeqCst));

    // Back in the chat, the reply reads aloud, pauses, resumes, and settles when it has been heard.
    app.click_button("Back to app");
    app.wait_until("the reply can be read aloud", |a| phase(a) == Some(ReadAloudPhase::Idle));
    press(&mut app, "Read response aloud");
    app.wait_until("the reply plays", |a| phase(a) == Some(ReadAloudPhase::Playing));
    {
        let requests = captured.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests[1].body.to_string().contains("Hello from Aiden Read Aloud."), "{}", requests[1].body);
    }
    press(&mut app, "Pause reading aloud");
    assert_eq!(phase(&app), Some(ReadAloudPhase::Paused));
    press(&mut app, "Resume reading aloud");
    assert_eq!(phase(&app), Some(ReadAloudPhase::Playing));
    let ended = sources.lock().unwrap().last().unwrap().ended.lock().unwrap().take().expect("playing");
    ended();
    app.wait_until("the speaker returns once the reply was heard", |a| phase(a) == Some(ReadAloudPhase::Idle));

    // Reading it again replays the retained audio without another request; leaving stops it.
    press(&mut app, "Read response aloud");
    app.wait_until("the reply plays again", |a| phase(a) == Some(ReadAloudPhase::Playing));
    assert_eq!(captured.lock().unwrap().len(), 2, "replays are not billed again");
    app.h.update(|s, _| s.navigate(aiden_shell_core::route::Route::Home));
    app.pump();
    assert!(sources.lock().unwrap().last().unwrap().stopped.load(std::sync::atomic::Ordering::SeqCst));

    // Both syntheses are accounted to Google, never to the chat model.
    let usage = std::fs::read_to_string(app.paths().user_data.join("usage.json")).unwrap();
    assert!(usage.contains("text-to-speech"), "{usage}");
    assert!(!usage.contains("loopback-tts-key"));
    // Reading the reply is counted once, without what was read; the sample and the replay are not
    // (`tts/service.ts:675`).
    app.wait_until("the reading is counted", |a| !reported(a, "voice_used").is_empty());
    assert_eq!(reported(&app, "voice_used").len(), 1);
    for counted in reported(&app, "voice_used") {
        assert!(counted.contains("read_aloud") && counted.contains("cloud") && !counted.contains("Hello"), "{counted}");
    }
}

/// rust-only: a chat asks for its reply to be read, and it is read once it is done; a stopped or
/// silenced one is not. Voice settings change from the chat too, but never on.
#[test]
fn a_chat_has_its_own_reply_read_aloud_when_it_ends() {
    // Its report would land in the log that the test above counts.
    let _seams = aiden_e2e::hold_process_seams();
    use crate::self_tools::{ask, call};
    let (tts_origin, captured) = start_loopback_tts_server();
    let sources: Arc<Mutex<Vec<Arc<SilentSource>>>> = Arc::default();
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| install(s, &tts_origin, &sources));
    let voice = |arguments: Value| call("aiden_voice", arguments);
    let speak = || voice(json!({ "action": "speak_latest" }));

    let (answers, _) = ask(&mut app, "Voice: read this before setup.", vec![speak()]);
    assert!(answers[0].contains("turned off in Settings"), "{answers:?}");
    app.wait_until("the reply offers setup", |a| phase(a) == Some(ReadAloudPhase::NotConfigured));
    set_up(&mut app);
    app.click_button("Back to app");

    let quiet = vec![speak(), voice(json!({ "action": "stop_speaking" }))];
    let (answers, _) = ask(&mut app, "Voice: never mind.", quiet);
    assert!(answers[1].contains("stopped"), "{answers:?}");
    app.try_wait_until(300, &|_| false);
    assert_eq!(captured.lock().unwrap().len(), 0, "nothing is read after a stop");

    let (answers, _) = ask(&mut app, "Voice: read this reply.", vec![speak()]);
    assert!(answers[0].contains("queued"), "{answers:?}");
    app.wait_until("the reply plays", |a| phase(a) == Some(ReadAloudPhase::Playing));
    {
        let requests = captured.lock().unwrap();
        assert_eq!(requests.len(), 1);
        let body = requests[0].body.to_string();
        assert!(body.contains("Done with: Voice: read this reply."), "{body}");
    }

    let changes = vec![
        voice(json!({ "action": "stop_speaking" })),
        voice(json!({ "action": "set_tts_prefs", "voiceId": "puck", "deliveryNote": "Softly." })),
        voice(json!({ "action": "set_tts_prefs", "voiceId": "nobody" })),
        voice(json!({ "action": "set_tts_prefs", "enabled": true })),
        voice(json!({ "action": "set_dictation_prefs", "dictationSounds": false })),
        voice(json!({ "action": "status" })),
        voice(json!({ "action": "search_dictation_history" })),
    ];
    let (answers, _) = ask(&mut app, "Voice: change the voice.", changes);
    assert!(sources.lock().unwrap()[0].stopped.load(std::sync::atomic::Ordering::SeqCst), "stop is silence");
    assert!(answers[1].contains("Puck"), "{answers:?}");
    assert!(answers[2].contains("Unknown TTS voice"), "{answers:?}");
    assert!(answers[3].contains("explicit user confirmation"), "{answers:?}");
    assert!(answers[5].contains("starterVoices") && answers[5].contains("Puck"), "{answers:?}");
    assert!(answers[6].contains("\"count\""), "{answers:?}");
    let saved = std::fs::read_to_string(app.paths().user_data.join("settings.json")).unwrap();
    let saved: serde_json::Value = serde_json::from_str(&saved).unwrap();
    assert_eq!(saved["settings"]["tts"]["delivery"]["note"], "Softly.");
    assert_eq!(saved["settings"]["dictationSounds"], false);
}

// --- Paired-phone Read Aloud through the real Remote Access host (`/read-aloud*`). ----------------

const API: &str = "/api/aiden/v1";

/// One HTTP request to the loopback Remote Access host; returns `(status, body)`.
fn remote_request(url: &str, method: &str, headers: &[(String, String)], body: Option<&str>) -> (u16, String) {
    let mut command = Command::new("curl");
    command.args(["-s", "-k", "--max-time", "30", "-X", method, "-w", "\n%{http_code}"]);
    for (name, value) in headers {
        command.arg("-H").arg(format!("{name}: {value}"));
    }
    if let Some(body) = body {
        command.args(["--data-binary", body]);
    }
    command.arg(url);
    let output = command.output().expect("curl runs");
    assert!(output.status.success(), "curl {method} {url} failed: {}", String::from_utf8_lossy(&output.stderr));
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let (body, status) = text.rsplit_once('\n').expect("curl writes the status last");
    (status.trim().parse().expect("numeric status"), body.to_owned())
}

fn remote_get(port: u32, path: &str, credential: &str) -> (u16, Value) {
    let (status, body) = remote_request(
        &format!("https://127.0.0.1:{port}{API}{path}"),
        "GET",
        &[
            ("authorization".to_owned(), format!("Bearer {credential}")),
            ("aiden-protocol-version".to_owned(), "1".to_owned()),
        ],
        None,
    );
    (status, aiden_json::parse(body.trim()).unwrap_or(Value::Null))
}

fn remote_post(port: u32, path: &str, credential: &str, body: &Value) -> (u16, Value) {
    let (status, text) = remote_request(
        &format!("https://127.0.0.1:{port}{API}{path}"),
        "POST",
        &[
            ("authorization".to_owned(), format!("Bearer {credential}")),
            ("aiden-protocol-version".to_owned(), "1".to_owned()),
            ("content-type".to_owned(), "application/json".to_owned()),
        ],
        Some(&aiden_json::to_string(body)),
    );
    (status, aiden_json::parse(text.trim()).unwrap_or(Value::Null))
}

/// rust-only: a paired phone reads the latest reply aloud through `/read-aloud*` on the desktop host
#[test]
fn a_paired_phone_reads_the_latest_reply_aloud_through_the_desktop_remote_host() {
    // The ports first: a test that holds them launches, and a launch waits for the seams.
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    // Its report would land in the log that the test above counts.
    let _seams = aiden_e2e::hold_process_seams();
    install_memory_keyring_for_test();
    let (tts_origin, captured) = start_loopback_tts_server();
    let mut app = AppHarness::launch(
        Options::default().with_env("AIDEN_ANALYTICS", "0").with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"),
    );
    app.finish_lm_studio_onboarding();

    // A chat whose reply is ready on the desktop, created through the real chat store.
    let chat_id = "chat-remote-read-aloud";
    let reply_text = "Hello from Aiden Read Aloud.";
    let ws_id = app.state().workspaces[0].id.clone();
    app.h.update(|state, _| {
        state
            .services
            .chats
            .create(aiden_chats::NewChat {
                id: Some(chat_id.to_owned()),
                title: Some("Remote Read Aloud Test".to_owned()),
                workspace_id: Some(ws_id),
                ..aiden_chats::NewChat::default()
            })
            .expect("create chat");
        for message in [
            json!({ "id": "u1", "role": "user", "content": "Say hello", "createdAt": 1000 }),
            json!({ "id": "a1", "role": "assistant", "content": reply_text, "createdAt": 2000 }),
        ] {
            state
                .services
                .chats
                .append_message(chat_id, &message, aiden_chats::AppendMeta::default())
                .expect("append message");
        }
        state.reload_chats();
        state.navigate(aiden_shell_core::route::Route::Chat { chat_id: chat_id.to_owned() });
        state.sync();
    });
    app.pump();
    app.wait_until("the reply is followed for Read Aloud", |a| {
        a.state().transcript.read_aloud.as_ref().is_some_and(|ra| ra.message_id == "a1")
    });

    // Text to Speech is set up on the desktop with a dedicated key and loopback synthesis.
    let mut port = 0u32;
    let mut secret = String::new();
    app.h.update(|state, _| {
        state.tts.set_base_url(&tts_origin);
        state
            .services
            .provider_services
            .key_store
            .set_internal_key(aiden_tts::TTS_DEDICATED_SECRET_ID, "loopback-tts-key", aiden_tts::MAX_TTS_KEY_LENGTH)
            .expect("the dedicated key is saved");
        let mut tts = aiden_tts::default_tts_settings();
        tts.enabled = true;
        tts.credential_source = aiden_tts::TtsCredentialSource::Dedicated;
        let value = aiden_json::parse(&serde_json::to_string(&tts).expect("tts settings json")).expect("aiden json");
        state
            .services
            .stores
            .settings
            .mutate(|document| {
                let invalid = || aiden_fs::StoreError::other("Invalid settings document.");
                let root = document.as_object_mut().ok_or_else(invalid)?;
                if !root.get("settings").is_some_and(Value::is_object) {
                    root.insert("settings", Value::Object(Object::new()));
                }
                let settings = root.get_mut("settings").and_then(Value::as_object_mut).ok_or_else(invalid)?;
                settings.insert("tts", value);
                Ok(())
            })
            .expect("tts settings saved");

        let runtime = &state.services.background.as_ref().expect("the app started").runtime;
        let enabled = state.services.remote.set_enabled(runtime, true).expect("Remote Access enables");
        port = enabled.status.lan_port;
        let pairing =
            state.services.remote.begin_pairing(runtime, RemotePairingTransport::Lan).expect("a pairing window opens");
        let RemoteBeginPairingResult::Bootstrap(bootstrap) = pairing else {
            panic!("a loopback host always builds a bootstrap");
        };
        let payload = aiden_json::parse(&bootstrap.qr_payload).expect("the QR payload is JSON");
        secret = payload
            .get("bootstrap")
            .and_then(|bootstrap| bootstrap.get("secret"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
    });

    let mut exchange = Object::new();
    exchange.insert("secret", secret.as_str().into());
    exchange.insert("deviceName", "Test phone".into());
    exchange.insert("deviceType", "iphone".into());
    exchange.insert("clientVersion", "1.0".into());
    let (status, paired) = remote_request(
        &format!("https://127.0.0.1:{port}{API}/pairing/exchange"),
        "POST",
        &[("content-type".to_owned(), "application/json".to_owned())],
        Some(&aiden_json::to_string(&Value::Object(exchange))),
    );
    let paired: Value = aiden_json::parse(paired.trim()).expect("pairing exchange JSON");
    assert_eq!(status, 200, "pairing exchange: {paired:?}");
    let credential = paired.get("credential").and_then(Value::as_str).unwrap_or_default().to_owned();
    let device_id = paired.get("deviceId").and_then(Value::as_str).unwrap_or_default().to_owned();
    assert!(!credential.is_empty() && !device_id.is_empty(), "pairing issues a device and credential");

    // The host advertises `tts-v1` and serves the global Read Aloud status.
    let (status, server) = remote_get(port, "/server", &credential);
    assert_eq!(status, 200, "server: {server:?}");
    let features = server.get("features").and_then(Value::as_array).cloned().unwrap_or_default();
    assert!(
        features.iter().any(|feature| feature.as_str() == Some(aiden_tts::REMOTE_TTS_FEATURE)),
        "the host advertises Read Aloud: {features:?}"
    );
    let (status, global) = remote_get(port, "/read-aloud", &credential);
    assert_eq!(status, 200, "global status: {global:?}");
    assert_eq!(global.get("enabled").and_then(Value::as_bool), Some(true));
    assert_eq!(global.get("ready").and_then(Value::as_bool), Some(true));
    let settings_revision =
        global.get("settingsRevision").and_then(Value::as_str).expect("a settings revision").to_owned();

    // Starting Read Aloud for this chat synthesizes the desktop's reply over the loopback provider.
    let source_revision =
        aiden_tts::compute_tts_source_revision(chat_id, "a1", reply_text, false, aiden_tts::SOURCE_POLICY_VERSION);
    let start = json!({
        "requestId": "remote-read-1",
        "source": { "chatId": chat_id, "messageId": "a1", "sourceRevision": source_revision },
        "settingsRevision": settings_revision,
    });
    let (status, job) = remote_post(port, &format!("/chats/{chat_id}/read-aloud"), &credential, &start);
    assert_eq!(status, 200, "start: {job:?}");
    let job_id = job.get("jobId").and_then(Value::as_str).expect("a job id").to_owned();

    let mut phase = String::new();
    for _ in 0..300 {
        app.pump();
        let (status, status_body) = remote_get(port, &format!("/chats/{chat_id}/read-aloud"), &credential);
        assert_eq!(status, 200, "chat status: {status_body:?}");
        phase = status_body
            .get("job")
            .and_then(|job| job.get("phase"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if phase == "completed" {
            break;
        }
        aiden_e2e::pause(std::time::Duration::from_millis(10));
    }
    assert_eq!(phase, "completed", "the remote job downloads its synthesized segment");
    assert_eq!(captured.lock().unwrap().len(), 1);
    assert_eq!(captured.lock().unwrap()[0].api_key, "loopback-tts-key");

    // The phone reads the retained audio, then stops by request id.
    let (status, chunk) = remote_get(port, &format!("/chats/{chat_id}/read-aloud/audio/{job_id}/0/0"), &credential);
    assert_eq!(status, 200, "audio: {chunk:?}");
    let audio = BASE64.decode(chunk.get("bytesBase64").and_then(Value::as_str).expect("audio bytes")).expect("base64");
    assert!(audio.starts_with(b"RIFF"), "the phone receives the synthesized WAV");
    assert_eq!(chunk.get("mimeType").and_then(Value::as_str), Some("audio/wav"));
    let (status, stopped) = remote_post(
        port,
        &format!("/chats/{chat_id}/read-aloud/stop"),
        &credential,
        &json!({ "requestId": "remote-read-1" }),
    );
    assert_eq!(status, 200, "stop: {stopped:?}");
    assert_eq!(stopped.get("ok").and_then(Value::as_bool), Some(true));

    // Another chat is not this device's to read, and its audio is never synthesized again.
    let (status, _) = remote_get(port, "/chats/another-chat/read-aloud", &credential);
    assert_eq!(status, 404);
    let (status, denied) =
        remote_get(port, &format!("/chats/{chat_id}/read-aloud/audio/{job_id}/0/0"), "not-a-credential");
    assert!(matches!(status, 401 | 403), "unauthenticated audio read: {status} {denied:?}");
    assert_eq!(captured.lock().unwrap().len(), 1, "refused reads synthesize nothing");

    // Turning Remote Access off and on again leaves Read Aloud working for the paired phone.
    app.h.update(|state, _| {
        let runtime = &state.services.background.as_ref().expect("the app started").runtime;
        state.services.remote.set_enabled(runtime, false).expect("Remote Access turns off");
        port = state.services.remote.set_enabled(runtime, true).expect("and on again").status.lan_port;
    });
    let (status, again) = remote_get(port, &format!("/chats/{chat_id}/read-aloud"), &credential);
    assert_eq!(status, 200, "status after a restart: {again:?}");

    // Unpairing the phone ends its access to the retained audio.
    app.h.update(|state, _| {
        let runtime = &state.services.background.as_ref().expect("the app started").runtime;
        state.services.remote.revoke_device(runtime, &device_id).expect("the phone is unpaired");
    });
    let (status, revoked) = remote_get(port, &format!("/chats/{chat_id}/read-aloud/audio/{job_id}/0/0"), &credential);
    assert!(matches!(status, 401 | 403), "revoked audio read: {status} {revoked:?}");
}
