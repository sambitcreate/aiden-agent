//! Desktop E2E: voice and dictation through the app path (no TS e2e spec covers it).
//!
//! Settings → Voice & Speech persistence; the global `dictation.toggle` handler driving the
//! coordinator, Rune's recorder (its headless fake microphone writes a real WAV), the cloud
//! transcription request to a loopback OpenAI stand-in, the dictionary, paste delivery and
//! History on disk; and the composer mic inserting at the caret. Only the OS boundary
//! (`osascript` paste) is stood in for.

#[cfg(unix)]
mod hold_portal;

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use aiden_desktop::providers::services::install_memory_keyring_for_test;
use aiden_e2e::{AppHarness, Options, read_json};
use aiden_feature_voice::pill::DictationPillStage;
use aiden_json::{Value, json};
use aiden_voice::paste::{PasteDeliveryResult, PasteDeps, PasteTransactionError, paste_transcript};

fn reveal(app: &mut AppHarness, key: &str) {
    let target = key.to_owned();
    app.h.update(move |_, tx| tx.scroll_into_view(target));
    app.pump();
    app.h.settle();
}

/// Clicks a control by key once it is in view and takes clicks.
fn click_revealed(app: &mut AppHarness, key: &str) {
    reveal(app, key);
    app.click_key(key);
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
pub(crate) struct Seen {
    path: String,
    authorization: String,
    body: Vec<u8>,
}

/// A loopback stand-in for OpenAI `/audio/transcriptions`: answers every request with `text`.
pub(crate) fn transcription_server(text: &'static str) -> (String, Arc<Mutex<Vec<Seen>>>) {
    scripted_transcription_server(vec![(200, json!({ "text": text }))])
}

/// Reads an HTTP/1.1 request's body (handling both `Content-Length` and `Transfer-Encoding:
/// chunked`) so the server never drops a socket with unread bytes and triggers a TCP RST.
fn read_http_body<R: std::io::BufRead>(reader: &mut R, content_length: usize, chunked: bool) -> Vec<u8> {
    if chunked {
        let mut body = Vec::new();
        loop {
            let mut size_line = String::new();
            if reader.read_line(&mut size_line).is_err() || size_line.is_empty() {
                break;
            }
            let hex = size_line.split(';').next().unwrap_or("").trim();
            let Ok(size) = usize::from_str_radix(hex, 16) else { break };
            if size == 0 {
                let mut tail = String::new();
                drop(reader.read_line(&mut tail));
                break;
            }
            let mut chunk = vec![0; size];
            if reader.read_exact(&mut chunk).is_err() {
                break;
            }
            body.extend_from_slice(&chunk);
            let mut crlf = [0u8; 2];
            if reader.read_exact(&mut crlf).is_err() {
                break;
            }
        }
        return body;
    }
    let mut body = vec![0; content_length];
    if content_length > 0 {
        drop(reader.read_exact(&mut body));
    }
    body
}

/// [`transcription_server`] with one status and body per request; the last one repeats.
fn scripted_transcription_server(replies: Vec<(u16, Value)>) -> (String, Arc<Mutex<Vec<Seen>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let origin = format!("http://{}", listener.local_addr().expect("addr"));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    let replies = Arc::new(replies);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let log = Arc::clone(&log);
            let replies = Arc::clone(&replies);
            std::thread::spawn(move || {
                let timeout = Some(std::time::Duration::from_secs(5));
                drop(stream.set_read_timeout(timeout));
                drop(stream.set_write_timeout(timeout));
                let Ok(cloned) = stream.try_clone() else { return };
                let mut reader = BufReader::new(cloned);
                let mut request_line = String::new();
                if reader.read_line(&mut request_line).is_err() || request_line.is_empty() {
                    return;
                }
                let path = request_line.split_whitespace().nth(1).unwrap_or_default().to_owned();
                let (mut length, mut chunked, mut authorization) = (0usize, false, String::new());
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).is_err() || line == "\r\n" || line.is_empty() {
                        break;
                    }
                    let lower = line.to_ascii_lowercase();
                    if let Some(v) = lower.strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap_or(0);
                    }
                    if lower.starts_with("transfer-encoding:") && lower.contains("chunked") {
                        chunked = true;
                    }
                    if lower.starts_with("authorization:") {
                        authorization = line["authorization:".len()..].trim().to_owned();
                    }
                }
                let body = read_http_body(&mut reader, length, chunked);
                let mut log = log.lock().unwrap();
                let (status, reply) = &replies[log.len().min(replies.len() - 1)];
                log.push(Seen { path, authorization, body });
                drop(log);
                let reply = aiden_json::to_string(reply);
                // Flush + half-close write end before dropping so the client sees a clean EOF
                // instead of a TCP RST under load.
                if write!(
                    stream,
                    "HTTP/1.1 {status} Answer\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                )
                .is_ok()
                {
                    drop(stream.flush());
                    drop(stream.shutdown(std::net::Shutdown::Write));
                }
            });
        }
    });
    (format!("{origin}/v1"), seen)
}

/// What `usage.json` counted for voice, as
/// `provider id / label / model / local: completed, failed, unmetered, total tokens`.
pub(crate) fn voice_usage(app: &AppHarness) -> Vec<String> {
    let path = app.paths().user_data.join("usage.json");
    if !path.exists() {
        return Vec::new();
    }
    let usage = read_json(&path);
    let mut counted: Vec<String> = usage
        .get("buckets")
        .and_then(Value::as_array)
        .expect("buckets")
        .iter()
        .filter(|b| b.get("source").and_then(Value::as_str) == Some("voice-transcription"))
        .map(|b| {
            let text = |key: &str| b.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
            let count = |key: &str| b.get(key).and_then(Value::as_f64).unwrap_or_default();
            let total = b.get("tokens").and_then(|t| t.get("total")).and_then(Value::as_f64).unwrap_or_default();
            let local = b.get("local").and_then(Value::as_bool).expect("local");
            format!(
                "{} / {} / {} / {local}: {}, {}, {}, {total}",
                text("providerId"),
                text("providerLabel"),
                text("modelId"),
                count("completedRequests"),
                count("failedRequests"),
                count("unmeteredRequests"),
            )
        })
        .collect();
    counted.sort();
    counted
}

/// The OS boundary of macOS paste: Accessibility granted, no Secure Input, ⌘V lands. The
/// real `paste_transcript` decides the outcome.
#[derive(Clone, Default)]
pub(crate) struct FocusedField(pub(crate) Arc<Mutex<Vec<String>>>);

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
    fn deliver(&self, text: &str, _clipboard: &mut Vec<String>) -> PasteDeliveryResult {
        paste_transcript(text, &mut self.clone())
    }
    fn spawn_key_watch(
        &self,
        _program: &str,
        _args: &[String],
        _sink: aiden_voice::key_state::KeyWatchSink,
    ) -> Result<Box<dyn aiden_voice::key_state::KeyWatchChild>, String> {
        Err("no key watcher in tests".to_owned())
    }
}

/// Points the OpenAI connection at the loopback endpoint (its `baseUrl`).
pub(crate) fn route_openai_to(app: &mut AppHarness, base_url: &str) {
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

pub(crate) fn patch_settings(app: &mut AppHarness, patch: Value) {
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
    click_revealed(&mut app, "local-manage-models");
    app.pump();
    assert!(app.h.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains("Parakeet TDT 0.6B v3"))));
    click_revealed(&mut app, "local-models-back");
    app.pump();

    // Toggle Trim silence off (under Engine performance disclosure, `#1136`) and Play sounds on -> persists to settings.json.
    click_revealed(&mut app, "local-voice-performance-fold");
    app.h.settle();
    click_revealed(&mut app, "switch-trim-silence");
    app.pump();

    // Play sounds is under the capture fold (main's dictation-shortcut-settings.tsx).
    click_revealed(&mut app, "dictation-capture-options-fold");
    app.h.settle();
    click_revealed(&mut app, "switch-sounds");
    app.pump();

    // Expand Vocabulary & replacements disclosure (`#1136`), then add custom dictionary rule and vocabulary term.
    click_revealed(&mut app, "dictation-vocabulary-group");
    app.h.settle();
    app.h.update(|s, _| {
        s.voice_ui.dictionary.heard = rune::TextEdit::new("aiden");
        s.voice_ui.dictionary.replacement = rune::TextEdit::new("Aiden");
    });
    app.pump();
    click_revealed(&mut app, "dict-add");
    app.pump();

    // Add custom vocabulary term "Kubernetes".
    app.h.update(|s, _| {
        s.voice_ui.vocabulary.draft = rune::TextEdit::new("Kubernetes");
    });
    app.pump();
    click_revealed(&mut app, "vocab-add");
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
            message: "Set up a voice provider in Settings → Voice & Speech → Voice.".to_owned(),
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
        "Manage shortcuts opens Settings → Preferences → Keyboard shortcuts: {:?}",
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
    // The answer reported no tokens: counted, and unmetered instead of zero.
    assert_eq!(voice_usage(&app), ["openai / OpenAI / whisper-1 / false: 1, 0, 1, 0"]);
}

/// Every cloud request a dictation takes is counted under the provider as it is saved.
#[test]
fn cloud_dictation_counts_its_failed_and_completed_requests() {
    install_memory_keyring_for_test();
    let (base_url, seen) = scripted_transcription_server(vec![
        (400, json!({ "error": { "message": "bad audio" } })),
        (
            200,
            json!({
                "text": "private words",
                "usage": { "type": "tokens", "input_tokens": 14, "output_tokens": 31, "total_tokens": 45 },
            }),
        ),
    ]);
    let mut app = AppHarness::launch(Options::default().with_env("OPENAI_API_KEY", "sk-test-voice"));
    app.finish_lm_studio_onboarding();
    route_openai_to(&mut app, &base_url);
    app.h.update(|s, _| {
        let book = &s.services.provider_services.providers;
        let mut all = book.all();
        let openai = all.iter_mut().find(|p| p.id == "openai").expect("OpenAI");
        openai.label = "Team OpenAI".to_owned();
        openai.deployment = Some("hosted".to_owned());
        book.set(all);
    });
    patch_settings(&mut app, json!({ "voiceProvider": "openai", "voiceModel": "gpt-4o-transcribe" }));
    let field = FocusedField::default();
    let pasted = Arc::clone(&field.0);
    app.h.update(move |s, _| s.dictation.set_paster(Box::new(field.clone())));

    app.h.update(|s, _| aiden_desktop::dictation::toggle(s));
    for _ in 0..20 {
        app.pump();
    }
    app.h.update(|s, _| aiden_desktop::dictation::toggle(s));
    app.wait_until("the failure", |a| {
        matches!(a.state().dictation_pill.stage, DictationPillStage::Error { retryable: true, .. })
    });
    assert_eq!(voice_usage(&app), ["openai / Team OpenAI / gpt-4o-transcribe / false: 0, 1, 1, 0"]);

    app.h.update(|s, _| aiden_desktop::dictation::retry(s));
    app.wait_until("the transcript pasted", |_| !pasted.lock().unwrap().is_empty());
    assert_eq!(seen.lock().unwrap().len(), 2);
    assert_eq!(voice_usage(&app), ["openai / Team OpenAI / gpt-4o-transcribe / false: 1, 1, 1, 45"]);
    let saved = std::fs::read_to_string(app.paths().user_data.join("usage.json")).expect("usage.json");
    assert!(!saved.contains("private words"), "usage never keeps what was said");
}

/// The model that cleans up a transcript is counted with the dictation it served.
#[test]
fn dictation_cleanup_counts_the_model_it_asked() {
    install_memory_keyring_for_test();
    let (base_url, _seen) = transcription_server("um hello there");
    let mut app = AppHarness::launch(Options::default().with_env("OPENAI_API_KEY", "sk-test-voice"));
    app.finish_lm_studio_onboarding();
    route_openai_to(&mut app, &base_url);
    let chat = app.state().providers.selection.clone();
    patch_settings(
        &mut app,
        json!({
            "voiceProvider": "openai",
            "dictationCleanup": true,
            "lastProviderId": chat.provider_id.as_str(),
            "lastModel": chat.model.as_str(),
        }),
    );
    let field = FocusedField::default();
    let pasted = Arc::clone(&field.0);
    app.h.update(move |s, _| s.dictation.set_paster(Box::new(field.clone())));
    let dictate = |app: &mut AppHarness, count: usize| {
        app.wait_until("the pill is idle", |a| !a.state().dictation.pill_visible());
        app.advance_clock(1_000);
        app.h.update(|s, _| aiden_desktop::dictation::toggle(s));
        for _ in 0..20 {
            app.pump();
        }
        app.advance_clock(1_000);
        app.h.update(|s, _| aiden_desktop::dictation::toggle(s));
        app.wait_until("the transcript pasted", |a| {
            pasted.lock().unwrap().len() == count
                && matches!(a.state().dictation_pill.stage, DictationPillStage::Done { .. })
        });
    };
    let cleanup = |app: &AppHarness| -> Vec<String> {
        voice_usage(app).into_iter().filter(|line| !line.starts_with("openai /")).collect()
    };

    dictate(&mut app, 1);
    let counted = cleanup(&app);
    assert_eq!(counted.len(), 1, "{counted:?}");
    let prefix = format!("{} / LM Studio (local) / {} / true: 1, 0, ", chat.provider_id, chat.model);
    assert!(counted[0].starts_with(&prefix), "{counted:?}");

    // A model that is gone still answers for its request, and the dictation keeps its own words.
    patch_settings(&mut app, json!({ "lastProviderId": "removed-provider" }));
    dictate(&mut app, 2);
    assert_eq!(pasted.lock().unwrap()[1], "um hello there");
    let expected = format!("removed-provider / removed-provider / {} / false: 0, 1, 1, 0", chat.model);
    assert!(cleanup(&app).contains(&expected), "{:?}", cleanup(&app));
}

// NOTE R-voice2: History's Retry and Clear all through the app path.

/// A failed History entry with its kept recording (`dictationHistoryAudio: failed`).
pub(crate) fn seed_failed_dictation(app: &AppHarness, id: &str) {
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
    assert_eq!(voice_usage(&app), ["openai / OpenAI / gpt-4o-mini-transcribe / false: 1, 0, 1, 0"]);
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
        a.state().live_toasts().iter().any(|t| t.contains("Settings → Voice & Speech → Voice"))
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

/// rust-only: opening Dictation history that can't be read says so, and Close closes the sheet
#[test]
fn opening_dictation_history_that_cant_be_read_says_so() {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let folder = app.paths().user_data.join("dictation-history");
    std::fs::remove_dir_all(&folder).ok();
    std::fs::write(&folder, b"not a folder").unwrap();
    open_history_sheet(&mut app);
    app.wait_until("the failure", |a| {
        a.state().live_toasts().iter().any(|t| t == "Aiden couldn’t read dictation history.")
    });
    assert!(app.has_text("No dictations yet"));
    app.click_key("history-cancel");
    app.wait_until("the sheet closes", |a| a.h.by_key("dictation-history-sheet").is_none());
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
        app.wait_until("the transcript pasted", |a| {
            matches!(a.state().dictation_pill.stage, DictationPillStage::Done { .. })
        });
        app.pump();
        assert_eq!(*cues.lock().unwrap(), expected, "dictationSounds: {sounds}");
    }
}

// NOTE Review-H2B: Gemini voice input uses the Live model unless another is chosen. The socket is
// stood in for at the connector; everything around it is the app's own path.

/// A Gemini Live endpoint: keeps the setup and what the app sent, and lets the test answer.
#[derive(Clone, Default)]
pub(crate) struct FakeGeminiLive(Arc<Mutex<GeminiLiveCalls>>);

#[derive(Default)]
struct GeminiLiveCalls {
    refuse: bool,
    /// Aiden Live, which talks as well; dictation only sends audio.
    conversation: bool,
    keys: Vec<String>,
    setups: Vec<Value>,
    audio_bytes: usize,
    ended: usize,
    closed: usize,
    callbacks: Option<aiden_live::gemini_live::protocol::LiveWireCallbacks>,
}

impl FakeGeminiLive {
    /// Live can no longer be reached.
    pub(crate) fn refuse(&self) {
        self.0.lock().unwrap().refuse = true;
    }
    fn install(&self, app: &mut AppHarness) {
        let connector = self.connector();
        app.h.update(move |s, _| s.dictation.gemini_live_transcription.set_connector(connector));
    }

    /// An endpoint for Aiden Live itself; its sessions are ready at once.
    pub(crate) fn for_conversation() -> Self {
        Self(Arc::new(Mutex::new(GeminiLiveCalls { conversation: true, ..GeminiLiveCalls::default() })))
    }

    /// Connects here instead of to Google.
    pub(crate) fn connector(&self) -> aiden_desktop::live::transcription::LiveTranscriptionConnector {
        use aiden_live::gemini_live::protocol::{GeminiLiveConnector, LiveConnectError, LiveConnectParams};
        let fake = self.clone();
        Arc::new(move |key| {
            let fake = fake.clone();
            let connector: GeminiLiveConnector = Arc::new(move |params: LiveConnectParams| {
                let (fake, key) = (fake.clone(), key.clone());
                Box::pin(async move {
                    let mut calls = fake.0.lock().unwrap();
                    calls.keys.push(key);
                    calls.setups.push(params.setup_json());
                    calls.callbacks = Some(params.callbacks);
                    if calls.refuse {
                        return Err(LiveConnectError::Other("refused".to_owned()));
                    }
                    if calls.conversation {
                        let on_message = calls.callbacks.as_ref().map(|callbacks| Arc::clone(&callbacks.on_message));
                        tokio::spawn(async move { on_message.map(|say| say(json!({ "setupComplete": {} }))) });
                    }
                    Ok(Arc::new(FakeGeminiSocket(Arc::clone(&fake.0))) as _)
                })
            });
            connector
        })
    }

    /// How much audio the app has sent.
    pub(crate) fn audio_bytes(&self) -> usize {
        self.calls(|calls| calls.audio_bytes)
    }

    pub(crate) fn hears(&self, message: Value) {
        let callbacks = self.0.lock().unwrap().callbacks.clone().expect("the app connected");
        (callbacks.on_message)(message);
    }

    fn hangs_up(&self) {
        let callbacks = self.0.lock().unwrap().callbacks.clone().expect("the app connected");
        (callbacks.on_error)(None);
        (callbacks.on_close)(1011, String::new(), false);
    }

    fn calls<T>(&self, read: impl FnOnce(&GeminiLiveCalls) -> T) -> T {
        read(&self.0.lock().unwrap())
    }
}

struct FakeGeminiSocket(Arc<Mutex<GeminiLiveCalls>>);

impl aiden_live::gemini_live::protocol::GeminiLiveWireSession for FakeGeminiSocket {
    fn send_client_content(&self, _value: &Value) -> Result<(), String> {
        if self.0.lock().unwrap().conversation {
            return Ok(());
        }
        Err("dictation only sends audio".to_owned())
    }
    fn send_tool_response(&self, _value: &Value) -> Result<(), String> {
        Err("dictation only sends audio".to_owned())
    }
    fn send_realtime_input(&self, value: &Value) -> Result<(), String> {
        use base64::Engine as _;
        let mut calls = self.0.lock().unwrap();
        if value.get("audioStreamEnd").and_then(Value::as_bool) == Some(true) {
            calls.ended += 1;
            return Ok(());
        }
        let audio = value.get("audio").expect("audio");
        assert_eq!(audio.get("mimeType").and_then(Value::as_str), Some("audio/pcm;rate=16000"));
        let data = audio.get("data").and_then(Value::as_str).expect("base64 audio");
        calls.audio_bytes += base64::engine::general_purpose::STANDARD.decode(data).expect("valid base64").len();
        Ok(())
    }
    fn close(&self) {
        self.0.lock().unwrap().closed += 1;
    }
}

fn interim(text: &str) -> Value {
    json!({ "serverContent": { "interimInputTranscription": { "text": text } } })
}

fn finalized(text: &str) -> Value {
    json!({ "serverContent": { "inputTranscription": { "text": text } } })
}

/// Google's whole-recording endpoint on loopback: answers `text` and counts the uploads.
fn gemini_recording_server(text: &'static str) -> (String, Arc<Mutex<usize>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let endpoint = format!("http://{}/interactions", listener.local_addr().expect("addr"));
    let uploads = Arc::new(Mutex::new(0usize));
    let seen = Arc::clone(&uploads);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let seen = Arc::clone(&seen);
            std::thread::spawn(move || {
                let timeout = Some(std::time::Duration::from_secs(5));
                drop(stream.set_read_timeout(timeout));
                drop(stream.set_write_timeout(timeout));
                let Ok(cloned) = stream.try_clone() else { return };
                let mut reader = BufReader::new(cloned);
                let (mut length, mut chunked) = (0usize, false);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).is_err() || line == "\r\n" || line.is_empty() {
                        break;
                    }
                    let lower = line.to_ascii_lowercase();
                    if let Some(v) = lower.strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap_or(0);
                    }
                    if lower.starts_with("transfer-encoding:") && lower.contains("chunked") {
                        chunked = true;
                    }
                }
                let _body = read_http_body(&mut reader, length, chunked);
                *seen.lock().unwrap() += 1;
                let reply = aiden_json::to_string(&json!({
                    "steps": [{ "type": "model_output", "content": [{ "type": "text", "text": text }] }]
                }));
                if write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                )
                .is_ok()
                {
                    drop(stream.flush());
                    drop(stream.shutdown(std::net::Shutdown::Write));
                }
            });
        }
    });
    (endpoint, uploads)
}

/// The app with Google as the voice provider, a Live endpoint and a recording endpoint.
pub(crate) fn gemini_voice_app(recording_answer: &'static str) -> (AppHarness, FakeGeminiLive, Arc<Mutex<usize>>) {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let (endpoint, uploads) = gemini_recording_server(recording_answer);
    let live = FakeGeminiLive::default();
    live.install(&mut app);
    app.h.update(move |s, _| {
        s.services
            .provider_services
            .store_pi_api_key(aiden_shared::google_provider::GOOGLE_PROVIDER_ID, "fixture-google-key", false)
            .expect("key stored");
        s.dictation.gemini_recording_endpoint = endpoint;
    });
    patch_settings(&mut app, json!({ "voiceProvider": "gemini", "voiceLanguage": "en-GB" }));
    (app, live, uploads)
}

/// What the OS recorder does while it records: appends a second of speech-level PCM16 to the file
/// it created, then waits until Gemini Live heard it.
fn speak(app: &mut AppHarness, live: &FakeGeminiLive, recording: &'static str) {
    let dir = app.paths().user_data.join("dictation-captures");
    let find = move || {
        std::fs::read_dir(&dir).ok()?.flatten().map(|entry| entry.path()).find(|path| {
            path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(recording) && n.ends_with(".wav"))
        })
    };
    app.wait_until("the recorder created its file", |_| {
        find().is_some_and(|p| p.metadata().is_ok_and(|m| m.len() >= 44))
    });
    let path = find().expect("the recording file");
    let header = std::fs::read(&path).expect("read the recording header");
    assert_eq!(u16::from_le_bytes([header[22], header[23]]), 1, "mono");
    let rate = u32::from_le_bytes([header[24], header[25], header[26], header[27]]);
    let samples = (0..rate).flat_map(|i| {
        let phase = f64::from(i) * 220.0 * std::f64::consts::TAU / f64::from(rate);
        ((phase.sin() * 8_000.0) as i16).to_le_bytes()
    });
    let heard = live.calls(|c| c.audio_bytes);
    let mut file = std::fs::OpenOptions::new().append(true).open(&path).expect("open the recording");
    file.write_all(&samples.collect::<Vec<u8>>()).expect("append audio");
    app.wait_until("Gemini Live hears the microphone", |_| live.calls(|c| c.audio_bytes > heard));
}

fn set_draft(app: &mut AppHarness, draft: &'static str) {
    app.h.update(move |s, _| {
        s.composer.edit = rune::TextEdit::new(draft);
        s.composer.edit.set_caret(draft.len());
    });
    app.pump();
}

#[test]
fn composer_dictation_streams_to_gemini_live_and_shows_its_words_while_the_user_speaks() {
    let (mut app, live, uploads) = gemini_voice_app("never asked");
    set_draft(&mut app, "Please ship ");
    app.click_button("Start voice input");
    speak(&mut app, &live, "composer-");
    live.calls(|c| {
        assert_eq!(c.keys, ["fixture-google-key"]);
        let setup = &c.setups[0];
        assert_eq!(setup.get("model").and_then(Value::as_str), Some("models/gemini-3.5-transcribe-live"));
        assert_eq!(setup.get("generationConfig"), Some(&json!({ "responseModalities": ["TEXT"] })));
        assert_eq!(setup.get("inputAudioTranscription"), Some(&json!({ "languageCodes": ["en"], "mode": "VERBATIM" })));
    });

    live.hears(interim("the new"));
    app.wait_until("live words at the caret", |a| a.state().composer.edit.text == "Please ship the new");
    live.hears(finalized("the new"));
    live.hears(interim("bild"));
    app.wait_until("more live words", |a| a.state().composer.edit.text == "Please ship the new bild");

    app.click_button("Stop recording");
    app.wait_until("the audio is over", |_| live.calls(|c| c.ended == 1));
    assert!(app.state().composer_dictation.blocks_send(), "the draft waits for the final words");
    live.hears(json!({
        "serverContent": { "inputTranscription": { "text": "build" } },
        "usageMetadata": { "promptTokenCount": 100, "candidatesTokenCount": 20, "totalTokenCount": 120 },
    }));
    app.wait_until("the final words", |a| a.state().composer.edit.text == "Please ship the new build");
    app.wait_until("the mic is idle again", |a| a.button("Start voice input").is_some_and(|b| b.info.focusable));
    assert_eq!(live.calls(|c| c.closed), 1, "the socket closes with the dictation");
    assert_eq!(app.state().dictation.gemini_live_transcription.active_count(), 0);
    assert_eq!(*uploads.lock().unwrap(), 0, "the recording itself is not sent");
    let counted = format!("{} / false: 1, 0, 0, 120", google_usage(&app, "gemini-3.5-transcribe-live"));
    app.wait_until("the session is counted", |a| voice_usage(a) == [counted.as_str()]);
}

/// How [`voice_usage`] names Google's `model`: by the label its provider is saved with.
fn google_usage(app: &AppHarness, model: &str) -> String {
    let id = aiden_shared::google_provider::GOOGLE_PROVIDER_ID;
    let google = app.state().services.provider_services.providers.get(id).expect("Google is saved");
    format!("{id} / {} / {model}", google.label)
}

#[test]
fn words_gemini_live_finalized_survive_a_lost_connection() {
    let (mut app, live, uploads) = gemini_voice_app("never asked");
    app.click_button("Start voice input");
    speak(&mut app, &live, "composer-");
    live.hears(finalized("keep this"));
    app.wait_until("live words", |a| a.state().composer.edit.text == "keep this");
    live.hangs_up();
    app.click_button("Stop recording");
    app.wait_until("the kept words land", |a| a.button("Start voice input").is_some_and(|b| b.info.focusable));
    assert_eq!(app.state().composer.edit.text, "keep this");
    assert!(!app.has_text("Retry Gemini transcription?"));
    assert_eq!(*uploads.lock().unwrap(), 0);
    // The socket dropped after opening and the dictation finished on that failure: one failed session.
    let counted = format!("{} / false: 0, 1, 1, 0", google_usage(&app, "gemini-3.5-transcribe-live"));
    app.wait_until("the lost session is counted as failed", |a| voice_usage(a) == [counted.as_str()]);
}

#[test]
fn a_recording_gemini_live_could_not_transcribe_is_only_sent_when_the_user_says_so() {
    let (mut app, live, uploads) = gemini_voice_app("from the recording");
    live.0.lock().unwrap().refuse = true;
    set_draft(&mut app, "Draft ");
    for (attempt, (answer, expected, sent)) in
        [("Cancel", "Draft ", 0), ("Retry with recording", "Draft from the recording", 1)].into_iter().enumerate()
    {
        let attempt = attempt + 1;
        app.click_button("Start voice input");
        app.wait_until("the mic records", |a| a.button("Stop recording").is_some());
        let wav_path = app.paths().user_data.join("dictation-captures").join(format!("composer-{attempt}.wav"));
        app.wait_until("the recorder wrote its WAV header", |_| wav_path.metadata().is_ok_and(|m| m.len() >= 44));
        app.wait_until("Gemini Live attempted and refused connection", |_| live.calls(|c| c.keys.len() >= attempt));
        app.click_button("Stop recording");
        app.wait_until("the question", |a| a.role("dialog", "Retry Gemini transcription?").is_some());
        assert!(app.has_text_containing("This makes another Gemini API request and may incur cost."));
        snap(&mut app, "gemini-recorded-retry");
        for _ in 0..20 {
            app.pump();
        }
        assert_eq!(*uploads.lock().unwrap(), 0, "nothing is sent before the answer");
        app.click_button(answer);
        // The mic has the same name while it transcribes, so its button does not say this is over.
        app.wait_until("the dictation ends", |a| !a.state().composer_dictation.blocks_send());
        assert!(app.button("Start voice input").is_some(), "the mic is idle again");
        assert_eq!(app.state().composer.edit.text, expected);
        assert_eq!(*uploads.lock().unwrap(), sent);
        assert!(app.role("dialog", "Retry Gemini transcription?").is_none());
    }
    // Each session that never opened failed once, and the recording was one more request.
    let mut counted = vec![
        format!("{} / false: 0, 2, 2, 0", google_usage(&app, "gemini-3.5-transcribe-live")),
        format!("{} / false: 1, 0, 1, 0", google_usage(&app, aiden_voice::transcription::GEMINI_TRANSCRIPTION_MODEL)),
    ];
    counted.sort();
    app.wait_until("every request is counted", |a| voice_usage(a) == counted);
}

/// Going to another chat ends dictation (`resetKey`, use-voice-recorder.ts). The old chat's draft is as it was,
/// and still the person's only if they typed it.
#[test]
fn a_draft_left_during_dictation_keeps_its_author() {
    for typed in [false, true] {
        let (mut app, _live, uploads) = gemini_voice_app("never asked");
        app.send("Hello");
        app.wait_until("idle", |a| a.state().turns.live.is_empty() && a.button("Stop generating").is_none());
        let old_chat = app.state().open_chat_id().expect("the chat").to_owned();
        let text = "/goal Ship it";
        app.h.focus(aiden_feature_composer::COMPOSER_INPUT_KEY);
        if typed {
            app.type_text(text);
        } else {
            app.with_app(|s| s.composer.put_back(text, false));
        }
        app.click_button("Start voice input");
        app.wait_until("the mic records", |a| a.button("Stop recording").is_some());
        app.with_app(|s| s.new_chat(None));
        app.pump();
        assert!(app.button("Start voice input").is_some(), "the recording ended with the chat");
        assert_eq!(app.state().composer.edit.text, "");

        app.h.focus(aiden_feature_composer::COMPOSER_INPUT_KEY);
        app.type_text(text);
        assert!(app.state().composer.is_typed(), "the person wrote it here");
        app.h.update(move |s, tx| aiden_shell::host::SidebarHost::open_chat(s, &old_chat, tx));
        app.pump();
        assert_eq!((app.state().composer.edit.text.as_str(), app.state().composer.is_typed()), (text, typed));
        assert_eq!(*uploads.lock().unwrap(), 0);
    }
}

#[test]
fn the_pill_streams_to_gemini_live_and_asks_before_it_sends_a_recording() {
    let (mut app, live, uploads) = gemini_voice_app("from the recording");
    let field = FocusedField::default();
    let pasted = Arc::clone(&field.0);
    app.h.update(move |s, _| s.dictation.set_paster(Box::new(field.clone())));

    app.h.update(|s, _| aiden_desktop::dictation::toggle(s));
    speak(&mut app, &live, "dictation-");
    live.hears(interim("hello there"));
    app.wait_until(
        "the pill shows live words",
        |a| matches!(&a.state().dictation_pill.stage, DictationPillStage::Listening { preview } if preview == "hello there"),
    );
    app.advance_clock(1_000);
    app.h.update(|s, _| aiden_desktop::dictation::toggle(s));
    app.wait_until("the audio is over", |_| live.calls(|c| c.ended == 1));
    live.hears(finalized("hello there"));
    app.wait_until("the words are pasted", |a| {
        *pasted.lock().unwrap() == ["hello there"]
            && matches!(a.state().dictation_pill.stage, DictationPillStage::Done { .. })
    });
    let index = read_json(&app.paths().user_data.join("dictation-history").join("index.json"));
    let entry = index.get("entries").and_then(Value::as_array).and_then(|e| e.first().cloned()).expect("History");
    assert_eq!(entry.get("modelId").and_then(Value::as_str), Some("gemini-3.5-transcribe-live"));
    app.wait_until("the pill hides", |a| !a.state().dictation.pill_visible());

    // Nothing heard: the pill asks, and only its Retry sends the recording.
    live.0.lock().unwrap().refuse = true;
    app.h.update(|s, _| aiden_desktop::dictation::toggle(s));
    app.advance_clock(1_000);
    app.h.update(|s, _| aiden_desktop::dictation::toggle(s));
    app.wait_until("the pill asks", |a| {
        matches!(&a.state().dictation_pill.stage, DictationPillStage::Error { message, retryable: true }
            if message == "Retry saved audio? May cost more.")
    });
    assert_eq!(*uploads.lock().unwrap(), 0);
    app.h.update(|s, _| aiden_desktop::dictation::retry(s));
    app.wait_until("the recording's words are pasted", |_| pasted.lock().unwrap().len() == 2);
    assert_eq!(pasted.lock().unwrap()[1], "from the recording");
    assert_eq!(*uploads.lock().unwrap(), 1);
}

#[test]
fn starting_aiden_live_keeps_the_words_of_a_dictation_in_progress() {
    let (mut app, live, _uploads) = gemini_voice_app("never asked");
    let field = FocusedField::default();
    let pasted = Arc::clone(&field.0);
    app.h.update(move |s, _| s.dictation.set_paster(Box::new(field.clone())));

    app.click_button("Start voice input");
    speak(&mut app, &live, "composer-");
    app.h.update(|s, _| aiden_desktop::dictation::release_for_live(s));
    assert!(!app.state().dictation.composer_recording(), "the microphone is free");
    app.wait_until("the audio is over", |_| live.calls(|c| c.ended == 1));
    live.hears(finalized("composer words"));
    app.wait_until("the composer keeps its words", |a| a.state().composer.edit.text == "composer words");

    app.h.update(|s, _| aiden_desktop::dictation::toggle(s));
    speak(&mut app, &live, "dictation-");
    app.h.update(|s, _| aiden_desktop::dictation::release_for_live(s));
    app.wait_until("the pill's audio is over", |_| live.calls(|c| c.ended == 2));
    // Asking again while it transcribes holds no microphone and changes nothing.
    app.h.update(|s, _| aiden_desktop::dictation::release_for_live(s));
    live.hears(finalized("pill words"));
    app.wait_until("the pill delivers its words", |_| *pasted.lock().unwrap() == ["pill words"]);
}

#[test]
fn cancelling_the_pill_or_losing_the_window_ends_its_gemini_live_session() {
    let (mut app, live, uploads) = gemini_voice_app("never asked");
    app.h.update(|s, _| aiden_desktop::dictation::toggle(s));
    speak(&mut app, &live, "dictation-");
    app.h.update(|s, _| aiden_desktop::dictation::cancel(s));
    app.wait_until("the socket closes", |_| live.calls(|c| c.closed == 1));
    assert_eq!(app.state().dictation.gemini_live_transcription.active_count(), 0);

    app.click_button("Start voice input");
    speak(&mut app, &live, "composer-");
    assert_eq!(app.state().dictation.gemini_live_transcription.active_count(), 1);
    app.h.update(|s, _| s.live.owner.invalidate());
    assert_eq!(app.state().dictation.gemini_live_transcription.active_count(), 0);
    assert_eq!(*uploads.lock().unwrap(), 0);
    assert!(voice_usage(&app).is_empty(), "a cancelled session is not counted");
}

/// `prepareLocalSpeechStorage`: the start removes the Parakeet folder of early versions and what an
/// interrupted model download left behind, and nothing else.
#[test]
fn a_start_removes_the_old_voice_models_and_interrupted_downloads() {
    let app = AppHarness::launch(Options::default());
    let mut app = app.relaunch_with(|profile| {
        let data = &profile.paths.user_data;
        for file in
            ["parakeet-models/v2/model.onnx", "voice-models/.partial/unknown.part", "voice-models/mine/model.onnx"]
        {
            let file = data.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "bytes").unwrap();
        }
    });
    let data = app.paths().user_data.clone();
    app.wait_until("the old files to go", |_| {
        !data.join("parakeet-models").exists() && !data.join("voice-models/.partial/unknown.part").exists()
    });
    assert!(data.join("voice-models/mine/model.onnx").exists());
}
