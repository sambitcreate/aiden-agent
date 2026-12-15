//! Desktop E2E: voice and dictation through the app path (no TS e2e spec covers it).
//!
//! Settings → Voice & Speech persistence; the global `dictation.toggle` handler driving the
//! coordinator, Rune's recorder (its headless fake microphone writes a real WAV), the cloud
//! transcription request to a loopback OpenAI stand-in, the dictionary, paste delivery and
//! History on disk; and the composer mic inserting at the caret. Only the OS boundary
//! (`osascript` paste) is stood in for.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use aiden_desktop::providers::services::install_memory_keyring_for_test;
use aiden_e2e::{AppHarness, Options, read_json};
use aiden_feature_settings::shell::CONTENT_KEY;
use aiden_feature_voice::pill::DictationPillStage;
use aiden_json::{Value, json};
use aiden_voice::paste::{PasteDeliveryResult, PasteDeps, PasteTransactionError, paste_transcript};

fn reveal(app: &mut AppHarness, key: &str) {
    let Some(node) = app.h.by_key(key) else { return };
    let (_, y) = node.center();
    let (_, height) = app.options().viewport;
    if y > height - 160.0 || y < 60.0 {
        app.h.wheel(CONTENT_KEY, -(y - height / 2.0));
        app.pump();
    }
}

/// The Settings sidebar lists the Voice section by name.
fn open_voice_section(app: &mut AppHarness) {
    app.click_button("Voice & Speech");
}

fn open_voice_settings(app: &mut AppHarness) {
    app.finish_lm_studio_onboarding();
    app.click_button("Settings");
    open_voice_section(app);
    app.wait_until("Voice & Speech page", |a| a.h.by_key("voice-speech-page").is_some());
}

/// Offscreen screenshot for review when `AIDEN_SNAP_DIR` is set; a no-op otherwise.
fn snap(app: &mut AppHarness, name: &str) {
    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        // Let entrances (the page fade-in, toasts) finish before the capture.
        for _ in 0..40 {
            app.pump();
        }
        app.h.settle();
        drop(app.h.snap_to(std::path::Path::new(&dir).join(format!("{name}.png"))));
    }
}

/// One request the loopback transcription endpoint answered.
#[derive(Clone, Debug)]
struct Seen {
    path: String,
    authorization: String,
    body: Vec<u8>,
}

/// A loopback stand-in for OpenAI `/audio/transcriptions`: answers every request with `text`.
fn transcription_server(text: &'static str) -> (String, Arc<Mutex<Vec<Seen>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let origin = format!("http://{}", listener.local_addr().expect("addr"));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut request_line = String::new();
            if reader.read_line(&mut request_line).is_err() {
                continue;
            }
            let path = request_line.split_whitespace().nth(1).unwrap_or_default().to_owned();
            let (mut length, mut authorization) = (0usize, String::new());
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() || line == "\r\n" || line.is_empty() {
                    break;
                }
                let lower = line.to_ascii_lowercase();
                if let Some(v) = lower.strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap_or(0);
                }
                if lower.starts_with("authorization:") {
                    authorization = line["authorization:".len()..].trim().to_owned();
                }
            }
            let mut body = vec![0; length];
            // The fake provider answers whatever arrived; a short body is the client's problem.
            drop(reader.read_exact(&mut body));
            log.lock().unwrap().push(Seen { path, authorization, body });
            let reply = aiden_json::to_string(&json!({ "text": text }));
            // The client may already have gone (a cancelled transcription); nothing to report.
            drop(write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            ));
        }
    });
    (format!("{origin}/v1"), seen)
}

/// The OS boundary of macOS paste: Accessibility granted, no Secure Input, ⌘V lands. The
/// real `paste_transcript` decides the outcome.
#[derive(Clone, Default)]
struct FocusedField(Arc<Mutex<Vec<String>>>);

impl PasteDeps for FocusedField {
    fn write_clipboard(&mut self, _text: &str) {}
    fn is_accessibility_trusted(&self) -> bool {
        true
    }
    fn is_secure_input_active(&mut self) -> Result<bool, String> {
        Ok(false)
    }
    fn paste_with_preserved_clipboard(&mut self, text: &str) -> Result<bool, PasteTransactionError> {
        self.0.lock().unwrap().push(text.to_owned());
        Ok(true)
    }
}

impl aiden_desktop::dictation::DictationPaster for FocusedField {
    fn deliver(&mut self, text: &str, _clipboard: &mut Vec<String>) -> PasteDeliveryResult {
        paste_transcript(text, self)
    }
    fn spawn_key_watch(
        &mut self,
        _program: &str,
        _args: &[String],
        _sink: aiden_voice::key_state::KeyWatchSink,
    ) -> Result<Box<dyn aiden_voice::key_state::KeyWatchChild>, String> {
        Err("no key watcher in tests".to_owned())
    }
}

/// Points the OpenAI connection at the loopback endpoint (its `baseUrl`).
fn route_openai_to(app: &mut AppHarness, base_url: &str) {
    let base_url = base_url.to_owned();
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
    });
}

fn patch_settings(app: &mut AppHarness, patch: Value) {
    app.h.update(move |s, _| {
        s.services.settings.set(&patch).expect("settings saved");
    });
}

#[test]
fn voice_and_speech_settings_persist_preferences_dictionary_and_vocabulary() {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default());
    open_voice_settings(&mut app);
    snap(&mut app, "voice-page-top");
    for (key, name) in [
        ("dictation-shortcut-settings", "voice-page-shortcut"),
        ("dictation-vocabulary-group", "voice-page-vocabulary"),
        ("dictation-history-controls", "voice-page-history"),
    ] {
        reveal(&mut app, key);
        snap(&mut app, name);
    }
    reveal(&mut app, "voice-speech-page");

    // On-device voice section renders curated catalog on Manage Models (no network).
    reveal(&mut app, "local-manage-models");
    assert!(app.h.click("local-manage-models"));
    app.pump();
    assert!(app.h.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains("Parakeet TDT 0.6B v3"))));
    assert!(app.h.click("local-models-back"));
    app.pump();

    // Toggle Trim silence off and Play sounds on -> persists to settings.json.
    reveal(&mut app, "switch-trim-silence");
    assert!(app.h.click("switch-trim-silence"));
    app.pump();

    reveal(&mut app, "switch-sounds");
    assert!(app.h.click("switch-sounds"));
    app.pump();

    // Add custom dictionary rule "aiden" -> "Aiden".
    app.h.update(|s, _| {
        s.voice_ui.dictionary.heard = rune::TextEdit::new("aiden");
        s.voice_ui.dictionary.replacement = rune::TextEdit::new("Aiden");
    });
    app.pump();
    reveal(&mut app, "dict-add");
    assert!(app.h.click("dict-add"));
    app.pump();

    // Add custom vocabulary term "Kubernetes".
    app.h.update(|s, _| {
        s.voice_ui.vocabulary.draft = rune::TextEdit::new("Kubernetes");
    });
    app.pump();
    reveal(&mut app, "vocab-add");
    assert!(app.h.click("vocab-add"));
    app.pump();

    // Verify persistence on disk in settings.json.
    let settings_path = app.paths().user_data.join("settings.json");
    let saved = read_json(&settings_path);
    let saved = saved.get("settings").unwrap_or(&saved);
    assert_eq!(saved.get("voiceTrimSilence").and_then(|v| v.as_bool()), Some(false));
    assert_eq!(saved.get("dictationSounds").and_then(|v| v.as_bool()), Some(true));
    assert_eq!(
        saved
            .get("dictationDictionary")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|o| o.get("to"))
            .and_then(|v| v.as_str()),
        Some("Aiden")
    );
    assert_eq!(
        saved.get("dictationVocabulary").and_then(|v| v.as_array()).and_then(|a| a.first()).and_then(|v| v.as_str()),
        Some("Kubernetes")
    );
}

#[test]
fn global_dictation_records_transcribes_pastes_and_saves_history() {
    install_memory_keyring_for_test();
    let (base_url, seen) = transcription_server("hello aiden, ship it");
    let mut app = AppHarness::launch(Options::default().with_env("OPENAI_API_KEY", "sk-test-voice"));
    app.finish_lm_studio_onboarding();
    route_openai_to(&mut app, &base_url);
    patch_settings(
        &mut app,
        json!({
            "voiceProvider": "openai",
            "voiceModel": "gpt-4o-mini-transcribe",
            "voiceLanguage": "en-GB",
            "dictationDictionary": [{ "from": "aiden", "to": "Aiden" }],
            "dictationVocabulary": ["Kubernetes"],
        }),
    );
    let field = FocusedField::default();
    let pasted = Arc::clone(&field.0);
    app.h.update(move |s, _| s.dictation.set_paster(Box::new(field.clone())));

    // First press: the pill shows and the recorder listens.
    app.h.update(|s, _| aiden_desktop::dictation::toggle(s));
    app.pump();
    assert!(app.state().dictation.pill_visible(), "the pill shows on the first press");
    assert!(matches!(app.state().dictation_pill.stage, DictationPillStage::Listening { .. }));
    for _ in 0..40 {
        app.pump();
    }

    // Second press stops; the WAV goes to the provider and the transcript is pasted.
    app.h.update(|s, _| aiden_desktop::dictation::toggle(s));
    app.wait_until("the transcript pasted", |_| !pasted.lock().unwrap().is_empty());
    assert_eq!(pasted.lock().unwrap().as_slice(), ["hello Aiden, ship it"], "the dictionary applied before paste");
    app.wait_until(
        "the pill reports the paste",
        |a| matches!(&a.state().dictation_pill.stage, DictationPillStage::Done { label } if label == "Pasted"),
    );

    let requests = seen.lock().unwrap().clone();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.path, "/v1/audio/transcriptions");
    assert_eq!(request.authorization, "Bearer sk-test-voice");
    let body = String::from_utf8_lossy(&request.body);
    assert!(body.contains("filename=\"audio.wav\""), "the recorder's WAV is uploaded");
    assert!(request.body.windows(4).any(|w| w == b"RIFF"), "the upload is a real WAV");
    assert!(body.contains("name=\"model\"\r\n\r\ngpt-4o-mini-transcribe\r\n"));
    assert!(body.contains("name=\"language\"\r\n\r\nen\r\n"), "the language hint is the base code");
    assert!(body.contains("name=\"prompt\"\r\n\r\nVocabulary: Kubernetes."), "the vocabulary biases recognition");

    // History keeps the delivered text and the recognizer's words.
    let index = read_json(&app.paths().user_data.join("dictation-history").join("index.json"));
    let entries = index.get("entries").and_then(Value::as_array).cloned().unwrap_or_default();
    assert_eq!(entries.len(), 1, "one History entry: {index:?}");
    assert_eq!(entries[0].get("text").and_then(Value::as_str), Some("hello Aiden, ship it"));
    assert_eq!(entries[0].get("rawText").and_then(Value::as_str), Some("hello aiden, ship it"));
    assert_eq!(entries[0].get("status").and_then(Value::as_str), Some("completed"));

    // The pill hides after the result delay.
    app.wait_until("the pill hides", |a| !a.state().dictation.pill_visible());
}

#[test]
fn global_dictation_without_a_voice_provider_explains_the_setup() {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| aiden_desktop::dictation::toggle(s));
    app.pump();
    assert!(app.state().dictation.pill_visible());
    assert_eq!(
        app.state().dictation_pill.stage,
        DictationPillStage::Error {
            message: "Set up a voice provider in Settings → Voice & Speech.".to_owned(),
            retryable: false,
        }
    );
}

#[test]
fn global_dictation_shortcut_registers_when_bound() {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default().with_env("AIDEN_DEV_GLOBAL_SHORTCUTS", "1"));
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| {
        let mut patch = aiden_json::Object::new();
        patch.insert(
            "keybindings",
            json!({ "version": 1, "commands": { "dictation.toggle": { "binding": "Command+Shift+D" } } }),
        );
        s.services.stores.patch_settings(patch).expect("bound");
        aiden_desktop::menu::apply_shortcuts(s);
    });
    app.pump();
    let registered =
        app.state().menu.shortcut_status().get(&aiden_keymap::commands::CommandId::DictationToggle).copied();
    assert_eq!(
        registered,
        Some(true),
        "dictation.toggle is a live global shortcut once bound (binding {:?}, env {:?})",
        app.state().bindings().get(aiden_keymap::commands::CommandId::DictationToggle),
        app.state().env.env_snapshot.get("AIDEN_DEV_GLOBAL_SHORTCUTS"),
    );

    // Settings → Voice & Speech states the live shortcut and links to Keyboard shortcuts.
    app.click_button("Settings");
    open_voice_section(&mut app);
    app.wait_until("Voice & Speech page", |a| a.h.by_key("voice-speech-page").is_some());
    let hotkey = app.h.by_key("dictation-hotkey-field").expect("Dictation hotkey row");
    let texts: Vec<String> = app
        .h
        .elements()
        .into_iter()
        .filter(|e| e.path.starts_with(&hotkey.info.path))
        .filter_map(|e| e.text.or(e.label))
        .collect();
    assert!(texts.iter().any(|t| t == "Active"), "the bound shortcut reads Active: {texts:?}");
    assert!(texts.iter().any(|t| t.contains('⌘') || t.contains("Ctrl")), "the binding is shown: {texts:?}");
    reveal(&mut app, "dictation-manage-shortcuts");
    assert!(app.h.click("dictation-manage-shortcuts"));
    app.pump();
    assert!(
        matches!(app.state().route(), aiden_shell_core::route::Route::Settings { section: Some(s) } if s == "shortcut"),
        "Manage shortcuts opens Settings → Keyboard shortcuts: {:?}",
        app.state().route()
    );
}

#[test]
fn composer_mic_records_and_inserts_the_transcript_at_the_caret() {
    install_memory_keyring_for_test();
    let (base_url, seen) = transcription_server("aiden today");
    let mut app = AppHarness::launch(Options::default().with_env("OPENAI_API_KEY", "sk-test-voice"));
    app.finish_lm_studio_onboarding();
    route_openai_to(&mut app, &base_url);
    patch_settings(
        &mut app,
        json!({ "voiceProvider": "openai", "dictationDictionary": [{ "from": "aiden", "to": "Aiden" }] }),
    );
    app.h.update(|s, _| {
        s.composer.edit = rune::TextEdit::new("Please ship ");
        let end = s.composer.edit.text.len();
        s.composer.edit.set_caret(end);
    });
    app.pump();

    app.click_button("Start voice input");
    app.wait_until("the mic records", |a| a.button("Stop recording").is_some());
    snap(&mut app, "composer-mic-recording");
    for _ in 0..30 {
        app.pump();
    }
    app.click_button("Stop recording");
    app.wait_until("the transcript lands in the draft", |a| a.state().composer.edit.text != "Please ship ");
    assert_eq!(app.state().composer.edit.text, "Please ship Aiden today");
    snap(&mut app, "composer-mic-inserted");
    assert!(app.button("Start voice input").is_some(), "the mic is idle again");
    assert_eq!(seen.lock().unwrap().len(), 1);
}

// NOTE R-voice2: History's Retry and Clear all through the app path.

/// A failed History entry with its kept recording (`dictationHistoryAudio: failed`).
fn seed_failed_dictation(app: &AppHarness, id: &str) {
    use aiden_voice::history::{DictationHistoryProvider, DictationHistoryStatus, resolve_dictation_history_policy};
    use aiden_voice::history_store::{DictationAudio, DictationAudioMime, DictationHistoryRecord};
    let settings = app.state().services.settings.get_raw().unwrap_or_default();
    let store = aiden_desktop::dictation::history_store(
        &app.paths().user_data,
        app.state().env.clock.clone(),
        resolve_dictation_history_policy(&settings),
    );
    // One second of a quiet tone: real 16 kHz PCM16, like the recorder's WAV.
    let samples: Vec<i16> = (0..16_000).map(|i| ((f64::from(i) * 0.05).sin() * 3_000.0) as i16).collect();
    let wav = aiden_voice::wav_audio::encode_mono_int16_wav(&samples, 16_000);
    store
        .record(DictationHistoryRecord {
            id: id.to_owned(),
            status: DictationHistoryStatus::Failed,
            text: String::new(),
            raw_text: None,
            error: Some("Transcription took too long.".to_owned()),
            provider: DictationHistoryProvider::Openai,
            model_id: Some("gpt-4o-mini-transcribe".to_owned()),
            duration_seconds: 1.0,
            outcome: None,
            audio: Some(DictationAudio { bytes: wav, mime_type: DictationAudioMime::Wav }),
        })
        .expect("History entry saved");
}

/// Opens Settings > Voice > History on an app whose onboarding the test already finished.
fn open_history_sheet(app: &mut AppHarness) {
    app.click_button("Settings");
    open_voice_section(app);
    app.wait_until("Voice & Speech page", |a| a.h.by_key("voice-speech-page").is_some());
    reveal(app, "history-open");
    app.click_key("history-open");
    app.wait_until("the History sheet", |a| a.h.by_key("dictation-history-sheet").is_some());
}

/// Retry transcribes the saved recording again with the current provider, applies the
/// dictionary, copies the text, toasts, and the entry becomes a completed dictation.
#[test]
fn history_retry_transcribes_the_saved_recording_again_and_copies_it() {
    install_memory_keyring_for_test();
    let (base_url, seen) = transcription_server("hello aiden");
    let mut app = AppHarness::launch(Options::default().with_env("OPENAI_API_KEY", "sk-test-voice"));
    let clipboard = rune::clipboard::memory();
    app.h.rt.use_clipboard(&clipboard);
    app.finish_lm_studio_onboarding();
    route_openai_to(&mut app, &base_url);
    patch_settings(
        &mut app,
        json!({
            "voiceProvider": "openai",
            "voiceModel": "gpt-4o-mini-transcribe",
            "dictationDictionary": [{ "from": "aiden", "to": "Aiden" }],
        }),
    );
    seed_failed_dictation(&app, "retry-1");
    open_history_sheet(&mut app);
    reveal(&mut app, "hist-retry-retry-1");
    app.click_key("hist-retry-retry-1");
    app.wait_until("the retry toast", |a| {
        a.state().live_toasts().iter().any(|t| t == "Transcribed and copied to the clipboard.")
    });
    app.pump();
    assert_eq!(clipboard.text().as_deref().map(String::as_str), Some("hello Aiden"));
    assert_eq!(seen.lock().unwrap().len(), 1, "the saved recording went to the provider once");
    assert!(seen.lock().unwrap()[0].body.windows(4).any(|w| w == b"RIFF"), "the saved WAV is uploaded");
    let index = read_json(&app.paths().user_data.join("dictation-history").join("index.json"));
    let entry = index.get("entries").and_then(Value::as_array).and_then(|e| e.first().cloned()).expect("entry");
    assert_eq!(entry.get("status").and_then(Value::as_str), Some("completed"));
    assert_eq!(entry.get("text").and_then(Value::as_str), Some("hello Aiden"));
    assert!(!app.state().voice_ui.history.busy_ids.contains("retry-1"), "the row is no longer busy");
    snap(&mut app, "voice-history-after-retry");
}

/// Retry with no usable provider says why, and the entry keeps its recording.
#[test]
fn history_retry_without_a_voice_provider_explains_the_setup() {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    seed_failed_dictation(&app, "retry-2");
    open_history_sheet(&mut app);
    reveal(&mut app, "hist-retry-retry-2");
    app.click_key("hist-retry-retry-2");
    app.wait_until("the setup toast", |a| {
        a.state().live_toasts().iter().any(|t| t.contains("Settings → Voice & Speech"))
    });
    assert!(app.h.by_key("hist-retry-retry-2").is_some(), "the recording is still there to retry");
}

/// "Clear all…" asks first, then deletes every saved dictation, starred ones included.
#[test]
fn history_clear_all_asks_then_deletes_everything() {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    seed_failed_dictation(&app, "clear-1");
    seed_failed_dictation(&app, "clear-2");
    open_history_sheet(&mut app);
    assert!(app.has_text("2 dictations"));
    reveal(&mut app, "history-clear-all");
    app.click_key("history-clear-all");
    app.wait_until("the confirmation", |a| a.h.by_key("history-clear-dialog").is_some());
    snap(&mut app, "voice-history-clear-confirm");
    reveal(&mut app, "history-clear-confirm");
    app.click_key("history-clear-confirm");
    app.wait_until("History is empty", |a| a.has_text("No dictations yet"));
    assert!(app.h.by_key("history-clear-dialog").is_none(), "the confirmation closes after clearing");
    let index = read_json(&app.paths().user_data.join("dictation-history").join("index.json"));
    assert_eq!(index.get("entries").and_then(Value::as_array).map(Vec::len), Some(0));
}

/// With Dictation sounds on, a dictation plays the pill's cues in order: Start once the
/// microphone opens, Stop, then Success when the text is delivered. Off, it plays none.
#[test]
fn dictation_sounds_play_the_pill_cues_only_when_turned_on() {
    use aiden_voice::sounds::DictationCue;
    install_memory_keyring_for_test();
    let (base_url, _seen) = transcription_server("hello");
    let mut app = AppHarness::launch(Options::default().with_env("OPENAI_API_KEY", "sk-test-voice"));
    app.finish_lm_studio_onboarding();
    route_openai_to(&mut app, &base_url);
    let cues: Arc<Mutex<Vec<DictationCue>>> = Arc::default();
    let field = FocusedField::default();
    let pasted = Arc::clone(&field.0);
    {
        let cues = Arc::clone(&cues);
        app.h.update(move |s, _| {
            s.dictation.set_paster(Box::new(field.clone()));
            s.dictation.cue_player = Box::new(move |cue| cues.lock().unwrap().push(cue));
        });
    }
    for (sounds, expected) in
        [(false, vec![]), (true, vec![DictationCue::Start, DictationCue::Stop, DictationCue::Success])]
    {
        patch_settings(&mut app, json!({ "voiceProvider": "openai", "dictationSounds": sounds }));
        cues.lock().unwrap().clear();
        pasted.lock().unwrap().clear();
        app.wait_until("the pill is idle", |a| !a.state().dictation.pill_visible());
        app.h.update(|s, _| aiden_desktop::dictation::toggle(s));
        for _ in 0..20 {
            app.pump();
        }
        app.h.update(|s, _| aiden_desktop::dictation::toggle(s));
        app.wait_until("the transcript pasted", |_| !pasted.lock().unwrap().is_empty());
        app.pump();
        assert_eq!(*cues.lock().unwrap(), expected, "dictationSounds: {sounds}");
    }
}
