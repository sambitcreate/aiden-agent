//! Voice & Speech desktop host: connects `aiden-voice` services and
//! `aiden-feature-voice` Rune views to `App` settings, composer draft,
//! dictation history store, and on-device speech model manager.

use aiden_feature_voice::composer_dictation::ComposerDictationState;
use aiden_feature_voice::history::ModelDisplayEntry;
use aiden_feature_voice::local_voice::{LocalVoiceAction, LocalVoiceModelView};
use aiden_feature_voice::shortcut::{DictationShortcutCapabilities, DictationShortcutPatch};
use aiden_feature_voice::voice_settings::{ResolvedVoiceProvider, VoiceInputAction, VoiceProviderChoice};
use aiden_feature_voice::{VoiceSpeechPageAction, VoiceSpeechPageState, voice_speech_page_view};
use aiden_json::{Value, json};
use aiden_settings_core::SettingsSection;
use aiden_voice::dictionary::apply_dictation_dictionary;
use aiden_voice::history::resolve_dictation_history_policy;
use aiden_voice::preferences::{DictationActivationMode, DictationLinuxPasteMethod};

use crate::app::App;

/// Hydrate [`VoiceSpeechPageState`] from persisted `AppSettings` and local disk state.
pub fn hydrate_voice_ui(app: &App) -> VoiceSpeechPageState {
    let mut ui = VoiceSpeechPageState::default();
    let mgr = app.dictation.local.models();
    let listed = mgr.list_models();

    // `localVoice:status` (`engineStatus()`): the engine of the model dictation would use now.
    // With nothing installed TS asks sherpa-onnx; the Rust worker has no sherpa-onnx yet, so it
    // asks the engine of this host's recommended model instead (transcribe.cpp on Apple silicon)
    // rather than report an engine the first download would not use.
    let raw_settings = app.services.settings.get_raw().unwrap_or_default();
    let installed: Vec<String> = listed.iter().filter(|m| m.installed).map(|m| m.id.clone()).collect();
    let chosen = raw_settings.get("localVoiceModel").and_then(Value::as_str).filter(|m| !m.is_empty());
    let family = aiden_voice::budget::effective_local_model_id(chosen, &installed)
        .map(str::to_owned)
        .or_else(|| listed.iter().find(|m| m.recommended).map(|m| m.id.clone()))
        .and_then(|id| aiden_voice::local_speech::catalog::speech_model(&id).map(|spec| spec.family));
    if let Some(family) = family {
        match app.dictation.local.known_status(family) {
            Some(status) => ui.local_voice.engine_error = (!status.ready).then(|| status.error.unwrap_or_default()),
            None => {
                ui.local_voice.engine_checking = true;
                app.dictation.local.probe_in_background(family, || {});
            }
        }
    }
    // Every running download, including one a paired phone started.
    ui.local_voice.downloading = app.dictation.local.download_progress().into_keys().collect();
    ui.local_voice.deleting = app.dictation.local.deleting();
    ui.local_voice.models = listed
        .iter()
        .map(|m| match aiden_voice::local_speech::catalog::speech_model(&m.id) {
            Some(spec) => LocalVoiceModelView::from_spec(spec, m.installed, m.recommended),
            None => LocalVoiceModelView {
                id: m.id.clone(),
                name: m.name.clone(),
                description: m.description.clone(),
                size_label: m.size_label.clone(),
                installed: m.installed,
                recommended: m.recommended,
                ..LocalVoiceModelView::default()
            },
        })
        .collect();
    ui.local_voice.progress = app.dictation.local.download_progress();

    ui.history.catalog = listed.iter().map(|m| ModelDisplayEntry { id: m.id.clone(), name: m.name.clone() }).collect();

    let raw = app.services.settings.get_raw().unwrap_or_default();
    let store = crate::dictation::history_store(
        &app.paths.user_data,
        app.env.clock.clone(),
        aiden_voice::history::resolve_dictation_history_policy(&raw),
    );
    ui.history.items = Some(store.list().unwrap_or_default());

    ui.shortcut.capabilities = DictationShortcutCapabilities {
        // `dictationPlatformBehavior().holdToTalk`: macOS watches the key (`watchMacKeyUntilUp`).
        dictation_hold_to_talk: aiden_voice::platform::dictation_platform_behavior(app.env.platform).hold_to_talk,
        dictation_hold_setup: app.dictation.linux_portal.desktop_entry_available(),
        platform: if cfg!(target_os = "macos") {
            "darwin".to_string()
        } else if cfg!(target_os = "linux") {
            "linux".to_string()
        } else {
            "other".to_string()
        },
        // `hostPlatformCapabilities().linuxPaste`: Linux types or pastes with xdotool, wtype,
        // dotool or ydotool (`dictation_linux`).
        linux_paste: cfg!(target_os = "linux"),
        // `hostPlatformCapabilities().accessibilityPaste`: macOS pastes through Accessibility.
        accessibility_paste: cfg!(target_os = "macos"),
        // No XDG portal assigns a hold trigger on this host.
        dictation_hold_trigger: None,
    };
    refresh_shortcut_rows(app, &mut ui.shortcut);

    ui.voice_input.installed_local_models = listed.iter().filter(|m| m.installed).map(|m| m.id.clone()).collect();
    refresh_voice_input(app, &mut ui, &raw);
    // Text to Speech is its own tab (`crate::tts`), which keeps its drafts.
    ui.tts = app.voice_ui.tts.clone();
    ui
}

/// `DictationHotkey` (`shortcut:get`) and `AccessibilityAccess` (`accessibility.isTrusted`).
fn refresh_shortcut_rows(app: &App, ui: &mut aiden_feature_voice::shortcut::DictationShortcutState) {
    use aiden_feature_voice::shortcut::{AccessibilityPermission, DictationHotkeyState};
    use aiden_keymap::accelerator::{KeyboardPlatform, pretty_accelerator_for_platform};
    use aiden_keymap::commands::CommandId;
    let binding = app.bindings().get(CommandId::DictationToggle).filter(|b| !b.is_empty());
    let registered = app.menu.shortcut_status().get(&CommandId::DictationToggle).copied();
    ui.hotkey = DictationHotkeyState::Ready {
        binding: Some(pretty_accelerator_for_platform(binding, KeyboardPlatform::from_host(app.env.platform))),
        // `global[].state`: an unbound command is off; a bound one is active once registered.
        runtime: match (binding, registered) {
            (None, _) => None,
            (Some(_), Some(true)) => Some("active".to_owned()),
            (Some(_), _) => Some("unavailable".to_owned()),
        },
    };
    if ui.capabilities.accessibility_paste && !ui.accessibility_requesting {
        ui.accessibility = match app.dictation.paster().accessibility_trusted() {
            Ok(true) => AccessibilityPermission::Granted,
            Ok(false) => AccessibilityPermission::Needed,
            Err(_) => AccessibilityPermission::Error(ACCESSIBILITY_CHECK_FAILED.to_owned()),
        };
    }
    if ui.capabilities.linux_paste {
        use aiden_voice::paste_linux::{LinuxDesktop, LinuxSessionType};
        let probed = crate::dictation_linux::SharedLinuxPaster::new(app.env.clock.clone()).status();
        let session = match probed.session {
            LinuxSessionType::X11 => "x11",
            LinuxSessionType::Wayland => "wayland",
            LinuxSessionType::Unknown => "unknown",
        };
        let desktop = match probed.desktop {
            LinuxDesktop::Gnome => "gnome",
            LinuxDesktop::Kde => "kde",
            LinuxDesktop::Other => "other",
        };
        ui.linux_paste_status = Some(aiden_feature_voice::shortcut::LinuxPasteToolStatus {
            session: session.to_owned(),
            desktop: desktop.to_owned(),
            installed: probed.installed.into_iter().map(|t| t.as_str().to_owned()).collect(),
            tool: probed.tool.map(|t| t.as_str().to_owned()),
            install_hint: probed.install_hint.map(|t| t.as_str().to_owned()),
        });
    }
}

/// `CHECK_FAILURE` (`accessibility-permission-core.ts`).
const ACCESSIBILITY_CHECK_FAILED: &str =
    "Aiden couldn’t check Accessibility access. Try again or open System Settings.";
/// `REQUEST_FAILURE`.
const ACCESSIBILITY_REQUEST_FAILED: &str =
    "Aiden couldn’t request Accessibility access. Open System Settings and add the current Aiden app manually.";

/// Re-reads the saved voice settings, the Google key and what dictation resolves to now.
fn refresh_voice_input(app: &App, ui: &mut VoiceSpeechPageState, raw: &aiden_json::Object) {
    apply_raw_voice_settings(ui, &Value::Object(raw.clone()));
    ui.voice_input.google_has_key =
        app.providers.list.iter().any(|p| p.id == aiden_shared::google_provider::GOOGLE_PROVIDER_ID && p.has_key);
    ui.voice_input.accessibility_paste = cfg!(target_os = "macos");
    ui.voice_input.linux_paste = cfg!(target_os = "linux");
    // The Automatic caption reads what dictation would use right now (`resolveVoiceProviderNow`).
    ui.voice_input.resolution = match crate::dictation::resolve_voice_now(app, raw) {
        aiden_voice::budget::VoiceProviderResolution::ReadyLocal { model_id, automatic } => {
            ResolvedVoiceProvider::Ready { provider: "local".to_owned(), model_id: Some(model_id), automatic }
        }
        aiden_voice::budget::VoiceProviderResolution::ReadyCloud { provider, automatic } => {
            ResolvedVoiceProvider::Ready { provider: provider.to_owned(), model_id: None, automatic }
        }
        aiden_voice::budget::VoiceProviderResolution::NeedsSetup { reason } => ResolvedVoiceProvider::NeedsSetup {
            reason: match reason {
                aiden_voice::budget::VoiceSetupReason::NoLocalModel => "no-local-model",
                aiden_voice::budget::VoiceSetupReason::NoProvider => "no-provider",
                aiden_voice::budget::VoiceSetupReason::LocalEngineUnavailable => "local-engine-unavailable",
            }
            .to_owned(),
        },
    };
}

fn apply_raw_voice_settings(ui: &mut VoiceSpeechPageState, raw: &Value) {
    ui.voice_input.voice_provider = match raw.get("voiceProvider").and_then(Value::as_str) {
        Some("local") => VoiceProviderChoice::Local,
        Some("openai") => VoiceProviderChoice::OpenAi,
        Some("gemini") => VoiceProviderChoice::Gemini,
        _ => VoiceProviderChoice::Auto,
    };
    ui.voice_input.voice_model = raw.get("voiceModel").and_then(Value::as_str).map(str::to_owned);
    ui.voice_input.gemini_usage_scope = raw.get("geminiUsageScope").and_then(Value::as_str).map(str::to_owned);
    ui.voice_input.voice_language = raw.get("voiceLanguage").and_then(Value::as_str).map(str::to_string);
    ui.voice_input.translate_to_english = raw.get("voiceTranslateToEnglish").and_then(Value::as_bool) == Some(true);
    ui.local_voice.selected_model_id = raw.get("localVoiceModel").and_then(Value::as_str).map(str::to_string);
    ui.voice_input.local_voice_model = ui.local_voice.selected_model_id.clone();
    ui.local_voice.trim_silence =
        aiden_tts::voice_trim_silence_enabled(raw.get("voiceTrimSilence").and_then(Value::as_bool));
    ui.local_voice.preload =
        aiden_tts::local_voice_preload_enabled(raw.get("localVoicePreload").and_then(Value::as_bool));
    if let Some(mins) = raw.get("localVoiceIdleUnloadMinutes").and_then(Value::as_f64) {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            ui.local_voice.idle_unload_minutes = mins.max(0.0) as u32;
        }
    }
    if let Some(mode) =
        raw.get("dictationActivationMode").and_then(Value::as_str).and_then(DictationActivationMode::parse)
    {
        ui.shortcut.activation_mode = mode;
    }
    if let Some(v) = raw.get("dictationSilenceStop").and_then(Value::as_bool) {
        ui.shortcut.silence_stop = v;
    }
    if let Some(v) = raw.get("dictationCleanup").and_then(Value::as_bool) {
        ui.shortcut.cleanup = v;
    }
    if let Some(v) = raw.get("dictationSounds").and_then(Value::as_bool) {
        ui.shortcut.sounds = v;
    }
    if let Some(m) =
        raw.get("dictationLinuxPasteMethod").and_then(Value::as_str).and_then(DictationLinuxPasteMethod::parse)
    {
        ui.shortcut.linux_paste_method = m;
    }
    let history_policy = resolve_dictation_history_policy(raw.as_object().unwrap_or(&aiden_json::Object::new()));
    ui.history.retention = history_policy.retention;
    ui.history.audio = history_policy.audio;
    if let Some(d) = raw.get("dictationDictionary") {
        ui.dictionary.entries = aiden_voice::dictionary::parse_dictation_dictionary(d);
    }
    if let Some(v) = raw.get("dictationVocabulary") {
        ui.vocabulary.terms = aiden_voice::vocabulary::parse_dictation_vocabulary(v);
    }
}

fn persist_voice_patch(app: &mut App, patch: &Value) -> Result<(), String> {
    app.services.settings.set(patch).map_err(|e| e.to_string())?;
    voice_settings_saved(app, patch);
    Ok(())
}

/// What every saved voice patch does to the window.
fn voice_settings_saved(app: &mut App, patch: &Value) {
    app.reload_settings();
    app.broadcast_notification(crate::shell_wiring::SETTINGS_CHANGED_CHANNEL, patch);
    app.sync();
    crate::dictation::maybe_preload_after_settings_patch(app, patch);
}

/// A paired phone saved `patch` (its dictation model): the window follows.
pub fn follow_remote_voice_patch(app: &mut App, patch: &Value) {
    voice_settings_saved(app, patch);
    reload_voice_models(app);
}

/// Re-reads the voice page after the installed models changed, keeping the manager and its
/// search open.
pub fn reload_voice_models(app: &mut App) {
    let manager_open = app.voice_ui.local_voice.manager_open;
    let query = std::mem::take(&mut app.voice_ui.local_voice.query);
    app.voice_ui = hydrate_voice_ui(app);
    app.voice_ui.local_voice.manager_open = manager_open;
    app.voice_ui.local_voice.query = query;
}

/// `savePreference`: one voice preference, telling the user when it didn't stick.
fn save_voice_preference(app: &mut App, patch: &Value, failure: &str) {
    if persist_voice_patch(app, patch).is_err() {
        app.voice_ui.voice_input.fail_save(failure);
        app.toast_error_now(failure, None);
    }
    let raw = app.services.settings.get_raw().unwrap_or_default();
    let mut ui = std::mem::take(&mut app.voice_ui);
    refresh_voice_input(app, &mut ui, &raw);
    app.voice_ui = ui;
}

/// Re-reads the voice rows after a save, keeping the page's open menus and manager.
fn refresh_after_voice_save(app: &mut App) {
    let raw = app.services.settings.get_raw().unwrap_or_default();
    let mut ui = std::mem::take(&mut app.voice_ui);
    refresh_voice_input(app, &mut ui, &raw);
    app.voice_ui = ui;
}

fn handle_voice_input_action(app: &mut App, action: VoiceInputAction) {
    use aiden_feature_voice::voice_settings::{
        LANGUAGE_SAVE_FAILED, MODEL_SAVE_FAILED, PROVIDER_SAVE_FAILED, TRANSLATE_SAVE_FAILED,
    };
    match action {
        VoiceInputAction::SetProvider(choice) => {
            let patch = match choice {
                VoiceProviderChoice::Auto => json!({ "voiceProvider": Value::Null }),
                VoiceProviderChoice::Local => json!({ "voiceProvider": "local" }),
                // A cloud choice also saves that provider's default model.
                VoiceProviderChoice::OpenAi => json!({
                    "voiceProvider": "openai",
                    "voiceModel": aiden_voice::transcription::resolve_cloud_voice_model("openai", None),
                }),
                VoiceProviderChoice::Gemini => json!({
                    "voiceProvider": "gemini",
                    "voiceModel": aiden_voice::transcription::resolve_cloud_voice_model("gemini", None),
                }),
            };
            save_voice_preference(app, &patch, PROVIDER_SAVE_FAILED);
        }
        VoiceInputAction::SetCloudModel(model) => {
            save_voice_preference(app, &json!({ "voiceModel": model }), MODEL_SAVE_FAILED);
        }
        VoiceInputAction::SetLanguage(language) => {
            save_voice_preference(app, &json!({ "voiceLanguage": language }), LANGUAGE_SAVE_FAILED);
        }
        VoiceInputAction::SetTranslateToEnglish(on) => {
            save_voice_preference(app, &json!({ "voiceTranslateToEnglish": on }), TRANSLATE_SAVE_FAILED);
        }
        VoiceInputAction::ConfirmGeminiVoiceSetup { scope } => confirm_gemini_voice_setup(app, &scope),
        VoiceInputAction::StartGoogleApiKeySetup { scope } => {
            // `BuiltinProviderEditor` for Google; the voice setup follows once its key is saved
            // (`dictation::poll` opens it, since opening a dialog needs the frame's `Tx`).
            app.dictation.gemini_key_setup = Some(crate::dictation::GeminiKeySetup { scope, opened: false });
        }
    }
}

/// `saveGeminiSetup`: Gemini for voice with the chosen access and its default model.
pub fn confirm_gemini_voice_setup(app: &mut App, scope: &str) {
    let model = aiden_voice::transcription::resolve_cloud_voice_model("gemini", None);
    match app.services.config.set_gemini_voice_setup(scope, &model) {
        Ok(_) => {
            app.reload_settings();
            app.reload_providers();
            app.voice_ui.voice_input.gemini_disclosure_open = false;
            app.toast_now(crate::app::ToastKind::Success, "Gemini voice is ready.", None);
        }
        Err(e) => {
            let message = e.to_string();
            app.voice_ui.voice_input.gemini_error =
                Some(if message.is_empty() { "Couldn't save Gemini voice setup.".to_owned() } else { message });
        }
    }
    let raw = app.services.settings.get_raw().unwrap_or_default();
    let mut ui = std::mem::take(&mut app.voice_ui);
    refresh_voice_input(app, &mut ui, &raw);
    app.voice_ui = ui;
    crate::tts::sync_voice_ui(app);
    app.sync();
}

fn handle_voice_action(app: &mut App, action: VoiceSpeechPageAction) {
    match action {
        VoiceSpeechPageAction::VoiceInput(vi) => handle_voice_input_action(app, vi),
        VoiceSpeechPageAction::LocalVoice(lv) => match lv {
            LocalVoiceAction::SelectModel(model_id) => {
                if persist_voice_patch(app, &json!({ "localVoiceModel": model_id })).is_err() {
                    app.toast_error_now("Aiden couldn’t choose that model.", None);
                }
                app.voice_ui.local_voice.selected_model_id = Some(model_id);
                refresh_after_voice_save(app);
            }
            LocalVoiceAction::DownloadModel { model_id, select_after } => {
                start_model_download(app, model_id, select_after);
            }
            LocalVoiceAction::CancelDownload(model_id) => {
                // The download thread answers with a cancellation, which settles quietly.
                app.dictation.local.cancel_download(&model_id);
            }
            LocalVoiceAction::DeleteModel(model_id) => {
                // `deleteLocalSpeechModel`: release the worker holding it, then remove the files,
                // off the UI thread; the card's Delete shows a spinner until it settles.
                if app.dictation.local.start_delete(&model_id) && !app.voice_ui.local_voice.deleting.contains(&model_id)
                {
                    app.voice_ui.local_voice.deleting.push(model_id);
                }
            }
            LocalVoiceAction::SetTrimSilence(on) => {
                if persist_voice_patch(app, &json!({ "voiceTrimSilence": on })).is_err() {
                    app.voice_ui.local_voice.trim_silence = !on;
                    app.toast_error_now("Aiden couldn’t change silence trimming.", None);
                }
            }
            LocalVoiceAction::SetPreload(on) => {
                if persist_voice_patch(app, &json!({ "localVoicePreload": on })).is_err() {
                    app.voice_ui.local_voice.preload = !on;
                    app.toast_error_now("Aiden couldn’t change when the on-device model loads.", None);
                }
            }
            LocalVoiceAction::SetIdleUnloadMinutes(mins) => {
                if persist_voice_patch(app, &json!({ "localVoiceIdleUnloadMinutes": mins })).is_err() {
                    app.toast_error_now("Aiden couldn’t change when the on-device model unloads.", None);
                } else {
                    // NOTE S-final3: `reconfigureIdleUnload` re-arms the timer with the new period.
                    app.dictation.local.reconfigure_idle();
                }
            }
        },
        VoiceSpeechPageAction::Shortcut(patch) => handle_shortcut_patch(app, patch),
        VoiceSpeechPageAction::HistoryRetention(r) => {
            let saved = persist_voice_patch(app, &json!({ "dictationHistoryRetention": r.as_str() })).is_ok();
            finish_history_settings_save(app, saved);
        }
        VoiceSpeechPageAction::HistoryAudio(a) => {
            let saved = persist_voice_patch(app, &json!({ "dictationHistoryAudio": a.as_str() })).is_ok();
            finish_history_settings_save(app, saved);
        }
        VoiceSpeechPageAction::HistoryItem(action) => handle_history_action(app, action),
        VoiceSpeechPageAction::DictionaryChanged(entries) => {
            let arr: Vec<Value> = entries.iter().map(|e| json!({ "from": e.from, "to": e.to })).collect();
            let saved = persist_voice_patch(app, &json!({ "dictationDictionary": arr })).is_ok();
            app.voice_ui.dictionary.finish_save(entries, saved);
            if !saved {
                app.toast_error_now(aiden_feature_voice::dictionary::DICTIONARY_SAVE_FAILED, None);
            }
        }
        VoiceSpeechPageAction::VocabularyChanged(terms) => {
            let arr: Vec<Value> = terms.iter().map(|t| Value::from(t.as_str())).collect();
            let saved = persist_voice_patch(app, &json!({ "dictationVocabulary": arr })).is_ok();
            app.voice_ui.vocabulary.finish_save(terms, saved);
            if !saved {
                app.toast_error_now(aiden_feature_voice::vocabulary::VOCABULARY_SAVE_FAILED, None);
            }
        }
        VoiceSpeechPageAction::Tts(tts_action) => crate::tts::handle_settings_action(app, tts_action),
    }
}

/// `patch` settled: the controls show what was saved, and a failure says so (`toast.error`).
fn finish_history_settings_save(app: &mut App, saved: bool) {
    let raw = app.services.settings.get_raw().unwrap_or_default();
    let policy = resolve_dictation_history_policy(&raw);
    let history = &mut app.voice_ui.history;
    history.saving = false;
    history.retention = policy.retention;
    history.audio = policy.audio;
    if saved {
        let store = crate::dictation::history_store(&app.paths.user_data, app.env.clock.clone(), policy);
        app.voice_ui.history.items = Some(store.list().unwrap_or_default());
    } else {
        app.toast_error_now(aiden_feature_voice::history::HISTORY_SETTINGS_SAVE_FAILED, None);
    }
}

/// `DictationHistorySettings`' row actions.
fn handle_history_action(app: &mut App, action: aiden_feature_voice::history::DictationHistoryAction) {
    use aiden_feature_voice::history::DictationHistoryAction;
    let raw = app.services.settings.get_raw().unwrap_or_default();
    let store = crate::dictation::history_store(
        &app.paths.user_data,
        app.env.clock.clone(),
        aiden_voice::history::resolve_dictation_history_policy(&raw),
    );
    let refresh = |app: &mut App| app.voice_ui.history.items = Some(store.list().unwrap_or_default());
    match action {
        DictationHistoryAction::Copy(id) => {
            let item = app.voice_ui.history.items.as_ref().and_then(|items| items.iter().find(|i| i.id == id).cloned());
            let Some(item) = item else {
                app.toast_error_now("Aiden couldn’t copy the text.", None);
                return;
            };
            let words = if item.status == aiden_voice::history::DictationHistoryStatus::Failed {
                item.raw_text.unwrap_or_default()
            } else {
                item.text
            };
            app.dictation.queue_copy(words);
            app.toast_now(crate::app::ToastKind::Success, "Copied", None);
        }
        DictationHistoryAction::Retry(id) => {
            let valid = aiden_voice::history_store::dispatch_dictation_history_channel(
                "dictation:historyRetry",
                true,
                &[json!(id.clone())],
                |_, _, _| Ok(Value::Null),
            );
            if valid.is_ok() {
                crate::dictation::retry_history_entry(app, id);
            } else {
                app.toast_error_now("Aiden couldn’t retry the dictation.", None);
            }
        }
        DictationHistoryAction::Play(id) => {
            let was_playing = app.voice_ui.history.playing_id.as_deref() == Some(id.as_str());
            app.dictation.stop_playback();
            app.voice_ui.history.playing_id = None;
            if was_playing {
                return;
            }
            let mut audio_out: Option<Option<aiden_voice::history_store::DictationAudio>> = None;
            let res = aiden_voice::history_store::dispatch_dictation_history_channel(
                "dictation:historyAudio",
                true,
                &[json!(id.clone())],
                |_, valid_id, _| {
                    let read = store.read_audio(valid_id.unwrap_or(&id))?;
                    audio_out = Some(read);
                    Ok(Value::Null)
                },
            );
            match (res, audio_out) {
                (Ok(_), Some(Some(audio))) => match play_recording(app, &id, &audio) {
                    Ok(child) => {
                        app.dictation.playback = Some((id.clone(), child));
                        app.voice_ui.history.playing_id = Some(id);
                    }
                    Err(()) => app.toast_error_now("Aiden couldn’t play the recording.", None),
                },
                (Ok(_), Some(None)) => app.toast_error_now("This recording is no longer saved.", None),
                _ => app.toast_error_now("Aiden couldn’t play the recording.", None),
            }
        }
        DictationHistoryAction::Star(id, starred) => {
            let res = aiden_voice::history_store::dispatch_dictation_history_channel(
                "dictation:historyStar",
                true,
                &[json!(id.clone()), json!(starred)],
                |_, valid_id, valid_starred| {
                    store.set_starred(valid_id.unwrap_or(&id), valid_starred.unwrap_or(starred))?;
                    Ok(json!(true))
                },
            );
            if res.is_err() {
                app.toast_error_now("Aiden couldn’t update the dictation.", None);
            }
            refresh(app);
        }
        DictationHistoryAction::Delete(id) => {
            if app.voice_ui.history.playing_id.as_deref() == Some(id.as_str()) {
                app.dictation.stop_playback();
                app.voice_ui.history.playing_id = None;
            }
            let res = aiden_voice::history_store::dispatch_dictation_history_channel(
                "dictation:historyDelete",
                true,
                &[json!(id.clone())],
                |_, valid_id, _| {
                    store.delete(valid_id.unwrap_or(&id))?;
                    Ok(json!(true))
                },
            );
            if res.is_err() {
                app.toast_error_now("Aiden couldn’t delete the dictation.", None);
            }
            refresh(app);
        }
        DictationHistoryAction::ClearAll => {
            // `clearAll`: stop playback, clear the store; close the confirmation on success.
            app.dictation.stop_playback();
            app.voice_ui.history.playing_id = None;
            let cleared = aiden_voice::history_store::dispatch_dictation_history_channel(
                "dictation:historyClear",
                true,
                &[],
                |_, _, _| {
                    store.clear()?;
                    Ok(Value::Null)
                },
            );
            app.voice_ui.history.clearing = false;
            match cleared {
                Ok(_) => app.voice_ui.history.confirm_clear = false,
                Err(_) => app.toast_error_now(aiden_feature_voice::history::HISTORY_CLEAR_FAILED, None),
            }
            refresh(app);
        }
    }
}

/// Plays a saved recording with the system player (`new Audio(url).play()`).
fn play_recording(
    app: &App,
    id: &str,
    audio: &aiden_voice::history_store::DictationAudio,
) -> Result<std::process::Child, ()> {
    if !cfg!(target_os = "macos") || audio.mime_type != aiden_voice::history_store::DictationAudioMime::Wav {
        return Err(());
    }
    let dir = app.paths.user_data.join("dictation-captures");
    std::fs::create_dir_all(&dir).map_err(|_| ())?;
    let path = dir.join(format!("playback-{id}.wav"));
    std::fs::write(&path, &audio.bytes).map_err(|_| ())?;
    std::process::Command::new("/usr/bin/afplay").arg(&path).spawn().map_err(|_| ())
}

/// `DictationShortcutSettings`' saves and buttons.
fn handle_shortcut_patch(app: &mut App, patch: DictationShortcutPatch) {
    use aiden_feature_voice::shortcut::AccessibilityPermission;
    let saved = match patch {
        DictationShortcutPatch::ActivationMode(mode) => {
            let hold = mode != DictationActivationMode::Toggle;
            let patch_val = json!({ "dictationActivationMode": mode.as_str() });
            let settings = &app.services.settings;
            let res =
                crate::dictation_linux::block_on_ready(app.dictation.hold_settings_tx.apply(hold, move |is_current| {
                    let patch_val = patch_val.clone();
                    async move {
                        if !is_current() {
                            return Ok(());
                        }
                        settings.set(&patch_val).map(|_| ()).map_err(|e| e.to_string())
                    }
                }));
            if res.is_err() {
                app.voice_ui.shortcut.fail_behavior_save();
                return;
            }
            app.reload_settings();
            app.broadcast_notification(
                crate::shell_wiring::SETTINGS_CHANGED_CHANNEL,
                &json!({ "dictationActivationMode": mode.as_str() }),
            );
            app.sync();
            res
        }
        DictationShortcutPatch::SilenceStop(on) => persist_voice_patch(app, &json!({ "dictationSilenceStop": on })),
        DictationShortcutPatch::Cleanup(on) => persist_voice_patch(app, &json!({ "dictationCleanup": on })),
        DictationShortcutPatch::Sounds(on) => persist_voice_patch(app, &json!({ "dictationSounds": on })),
        DictationShortcutPatch::LinuxPasteMethod(method) => {
            let res = persist_voice_patch(app, &json!({ "dictationLinuxPasteMethod": method.as_str() }));
            if res.is_err() {
                app.voice_ui.shortcut.fail_paste_method_save();
                return;
            }
            res
        }
        DictationShortcutPatch::ManageShortcuts => {
            // `navigate({ ...settingsLocation("shortcut"), replace: true })`.
            App::navigate(
                app,
                aiden_shell_core::route::Route::Settings { section: Some(SettingsSection::Shortcut.id().to_owned()) },
            );
            return;
        }
        DictationShortcutPatch::RetryShortcuts | DictationShortcutPatch::CheckAccessibility => {
            let mut ui = std::mem::take(&mut app.voice_ui.shortcut);
            ui.accessibility = AccessibilityPermission::Checking;
            refresh_shortcut_rows(app, &mut ui);
            app.voice_ui.shortcut = ui;
            return;
        }
        DictationShortcutPatch::GrantAccessibility => {
            app.voice_ui.shortcut.accessibility = match app.dictation.paster_mut().request_accessibility() {
                Ok(true) => AccessibilityPermission::Granted,
                Ok(false) => {
                    app.toast_now(
                        crate::app::ToastKind::Info,
                        "Enable Aiden Agent in System Settings → Privacy & Security → Accessibility, then come back.",
                        None,
                    );
                    AccessibilityPermission::Needed
                }
                Err(_) => AccessibilityPermission::Error(ACCESSIBILITY_REQUEST_FAILED.to_owned()),
            };
            return;
        }
        DictationShortcutPatch::OpenAccessibilitySettings => {
            // `shell.openExternal(ACCESSIBILITY_SETTINGS_URL)` through the app's opener seam.
            let url = aiden_core::OpenRequest::Url(crate::dictation::ACCESSIBILITY_SETTINGS_URL.to_owned());
            if app.env.opener.open(url).is_err() {
                app.toast_error_now("Aiden couldn’t open System Settings.", None);
            }
            return;
        }
    };
    let ui = &mut app.voice_ui.shortcut;
    ui.behavior_busy = false;
    ui.paste_busy = false;
    if saved.is_ok() {
        // Main keeps `dictationHoldToTalk` in step with the behavior; read back what landed.
        let raw = app.services.settings.get_raw().unwrap_or_default();
        apply_raw_voice_settings(&mut app.voice_ui, &Value::Object(raw));
    } else {
        app.voice_ui.shortcut.fail_switch_save();
    }
}

/// Settings → Voice & Speech page body registered in `PageRegistry`.
pub fn voice_speech_page(s: &App, section: SettingsSection, look: &aiden_feature_settings::Look) -> rune::El {
    if section == SettingsSection::Tts {
        return aiden_feature_voice::tts_settings::tts_settings_view(
            &s.voice_ui.tts,
            |app: &mut App| &mut app.voice_ui.tts,
            crate::tts::handle_settings_action,
            &look.p,
            &look.t,
        );
    }
    voice_speech_page_view(&s.voice_ui, |app: &mut App| &mut app.voice_ui, handle_voice_action, &look.p, &look.t)
}

/// Apply a live dictation snapshot (`voice:stream-text`) into the composer draft at the caret.
pub fn apply_composer_stream_text(app: &mut App, session_id: &str, committed: &str, tentative: &str) -> bool {
    let Some(preview) = app.composer_dictation.apply_stream_text(session_id, committed, tentative) else {
        return false;
    };
    // A Bot's composer takes the words once they are final.
    if app.bots_ui.voice_bot.is_none() {
        app.composer.edit = rune::TextEdit::new(preview);
    }
    true
}

/// Insert a finished composer dictation at the caret it started from (`insertDictation`): the
/// saved dictionary applies first, and the final transcript replaces any live preview once.
pub fn apply_composer_dictation_result(app: &mut App, raw_transcript: &str) {
    let raw = app.services.settings.get_raw().unwrap_or_default();
    let entries =
        aiden_voice::dictionary::parse_dictation_dictionary(raw.get("dictationDictionary").unwrap_or(&Value::Null));
    let corrected = apply_dictation_dictionary(raw_transcript, &entries);
    if crate::bots::chat_sync::take_transcript(app, &corrected) {
        app.composer_dictation = ComposerDictationState::default();
        return;
    }
    let (final_text, caret_chars) = app.composer_dictation.finish_transcription(&corrected);
    let caret_byte = final_text.char_indices().nth(caret_chars).map_or(final_text.len(), |(b, _)| b);
    app.composer.edit = rune::TextEdit::new(final_text);
    app.composer.edit.set_caret(caret_byte);
    app.composer_dictation = ComposerDictationState::default();
}

/// Puts the message box back as it was before dictation that came to nothing.
pub fn restore_composer_draft(app: &mut App) {
    let restored = app.composer_dictation.cancel();
    if app.bots_ui.voice_bot.is_none() {
        app.composer.edit = rune::TextEdit::new(restored);
    }
}

/// Begin composer voice dictation anchored at the composer's caret or selection.
pub fn begin_composer_dictation(app: &mut App, session_id: Option<String>) {
    let draft = app.composer.edit.text.clone();
    let chars = |byte: usize| draft.get(..byte.min(draft.len())).map_or(0, |prefix| prefix.chars().count());
    let (anchor, focus) = (chars(app.composer.edit.anchor), chars(app.composer.edit.focus));
    app.composer_dictation.start_recording(&draft, anchor.min(focus), anchor.max(focus), session_id);
}

/// A finished manual model download: (model id, select after, result).
pub type ModelDownloadDone = (String, bool, Result<(), String>);

/// Manage Models → Download (`localVoice:downloadModel`): downloads from the catalog's pinned URL
/// on a worker thread, only because the user pressed Download.
fn start_model_download(app: &mut App, model_id: String, select_after: bool) {
    if app.voice_downloads.iter().any(|(id, _)| *id == model_id) {
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel::<ModelDownloadDone>();
    let id = model_id.clone();
    // A paired phone lists this download too, and keeps showing one that failed.
    let downloads = app.tts.speech_downloads.clone();
    let started = app.dictation.local.start_download(&model_id, move |result| {
        downloads.finish(&id, &result);
        // The page may have closed the receiver; the download itself is done either way.
        drop(tx.send((id, select_after, result)));
    });
    if !started {
        return;
    }
    app.voice_downloads.push((model_id.clone(), rx));
    if !app.voice_ui.local_voice.downloading.contains(&model_id) {
        app.voice_ui.local_voice.downloading.push(model_id.clone());
    }
    app.voice_ui.local_voice.progress.entry(model_id).or_default();
}

/// Settles model deletes that finished off the UI thread: a failure is a toast, and the list
/// reloads either way (keeping the manager and its search open).
pub fn settle_model_deletes(app: &mut App) -> bool {
    let finished = app.dictation.local.take_finished_deletes();
    if finished.is_empty() {
        return false;
    }
    for (_, result) in &finished {
        if let Err(e) = result {
            app.toast_error_now(e, None);
        }
    }
    reload_voice_models(app);
    true
}

/// `AppSpec::poll` hook: settles finished model downloads.
pub fn poll_model_downloads(app: &mut App) -> bool {
    let mut done: Vec<ModelDownloadDone> = Vec::new();
    app.voice_downloads.retain(|(_, rx)| match rx.try_recv() {
        Ok(result) => {
            done.push(result);
            false
        }
        Err(std::sync::mpsc::TryRecvError::Empty) => true,
        Err(std::sync::mpsc::TryRecvError::Disconnected) => false,
    });
    let changed = !done.is_empty();
    for (model_id, select_after, result) in done {
        // The faster-build offer names the model it replaces (`FasterModelOffer.upgrade`).
        let replaced = app.voice_ui.local_voice.in_use().filter(|m| m.id != model_id).map(|m| m.name.clone());
        let name = app.voice_ui.local_voice.models.iter().find(|m| m.id == model_id).map(|m| m.name.clone());
        match result {
            Ok(()) => {
                if select_after && persist_voice_patch(app, &json!({ "localVoiceModel": model_id })).is_err() {
                    app.toast_error_now("Aiden couldn’t switch the on-device model.", None);
                }
                let manager_open = app.voice_ui.local_voice.manager_open;
                reload_voice_models(app);
                let message = match (manager_open, name, replaced) {
                    (false, Some(name), Some(old)) => {
                        format!("{name} is ready. You can remove {old} in Manage Models.")
                    }
                    _ => "Model downloaded.".to_owned(),
                };
                app.toast_now(aiden_ui::toast::ToastKind::Success, &message, None);
            }
            Err(message) => {
                app.voice_ui.local_voice.downloading.retain(|id| *id != model_id);
                app.voice_ui.local_voice.progress.remove(&model_id);
                if !message.to_lowercase().contains("cancel") {
                    app.toast_error_now(&message, None);
                }
            }
        }
    }
    changed
}
