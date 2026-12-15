//! Desktop E2E: Text-to-Speech / Read Aloud through Settings → Voice & Speech
//! and the chat message bubble footer, backed by a loopback Gemini TTS server.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use aiden_desktop::app::App;

use aiden_e2e::{AppHarness, Options};
use aiden_feature_settings::shell::CONTENT_KEY;
use aiden_feature_transcript::host::ReadAloudPhase;
use aiden_json::json;
use aiden_tts::{AudioContextPort, AudioContextState, AudioSourcePort, DecodedAudioBuffer};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;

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

#[test]
fn read_aloud_is_set_up_in_settings_and_plays_the_latest_reply() {
    let (tts_origin, captured) = start_loopback_tts_server();
    let sources: Arc<Mutex<Vec<Arc<SilentSource>>>> = Arc::default();
    let mut app = AppHarness::launch(Options::default());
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

    // The speaker opens the Text to Speech tab, whose settings load by themselves.
    press(&mut app, "Set up read aloud");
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
    reveal(&mut app, "tts-dedicated-key-input");
    assert!(app.h.click("tts-dedicated-key-input"), "focus the key field");
    app.h.type_text("loopback-tts-key");
    app.pump();
    press(&mut app, "Save key");
    let tts = &app.state().voice_ui.tts;
    assert!(tts.dedicated_key.text.is_empty(), "a saved key leaves the field");
    assert!(tts.snapshot.as_ref().unwrap().credential_ready);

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
}
