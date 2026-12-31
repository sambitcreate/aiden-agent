//! Voice & Speech desktop host: connects `aiden-voice` services and
//! `aiden-feature-voice` Rune views to `App` settings, composer draft,
//! dictation history store, and on-device speech model manager.

use aiden_core::spawn_lock::SpawnLocked as _;
use aiden_feature_settings::Look;
use aiden_feature_settings::save_banner::{SaveOptions, SettingsSaveState, save_banner, save_banner_over, save_patch};
use aiden_feature_voice::composer_dictation::ComposerDictationState;
use aiden_feature_voice::history::ModelDisplayEntry;
use aiden_feature_voice::local_voice::{LocalVoiceAction, LocalVoiceModelView};
use aiden_feature_voice::shortcut::{DictationShortcutCapabilities, DictationShortcutPatch};
use aiden_feature_voice::voice_settings::{ResolvedVoiceProvider, VoiceInputAction, VoiceProviderChoice};
use aiden_feature_voice::{
    VoiceSaveBanners, VoiceSpeechPageAction, VoiceSpeechPageState, local_voice, shortcut, voice_settings,
    voice_speech_page_view,
};
use aiden_json::{Value, json};
use aiden_kernel::Slot;
use aiden_settings_core::SettingsSection;
use aiden_voice::dictionary::apply_dictation_dictionary;
use aiden_voice::history::resolve_dictation_history_policy;
use aiden_voice::preferences::{
    DictationActivationMode, resolve_dictation_activation_mode, resolve_dictation_linux_paste_method,
};

use crate::app::App;

/// The page's save controllers, one per `useSettingsSave()` on the React page.
mod scope {
    /// "Use your voice".
    pub const VOICE_INPUT: &str = "voice-input";
    /// The On-device engine section.
    pub const LOCAL_VOICE: &str = "local-voice";
    /// The model manager.
    pub const MODELS: &str = "voice-models";
    /// The Dictation shortcut section.
    pub const SHORTCUT: &str = "dictation-shortcut";
    /// The Linux paste rows.
    pub const LINUX_PASTE: &str = "dictation-linux-paste";
    /// Custom words.
    pub const VOCABULARY: &str = "dictation-vocabulary";
    /// Replacements.
    pub const DICTIONARY: &str = "dictation-dictionary";
    /// History.
    pub const HISTORY: &str = "dictation-history";
}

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
    ui.history.utc_offset_ms = crate::create_images::local_offset_ms;

    ui.shortcut.capabilities = DictationShortcutCapabilities {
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
        ..DictationShortcutCapabilities::default()
    };
    // A page opened again still shows the behavior the desktop is asking about.
    ui.shortcut.behavior_busy = app.voice_ui.shortcut.behavior_busy;
    ui.shortcut.activation_mode = app.voice_ui.shortcut.activation_mode;
    apply_hold_shortcut(app, &raw, &mut ui.shortcut);
    refresh_shortcut_rows(app, &mut ui.shortcut);

    ui.voice_input.installed_local_models = listed.iter().filter(|m| m.installed).map(|m| m.id.clone()).collect();
    refresh_voice_input(app, &mut ui, &raw);
    // Text to Speech is its own tab (`crate::tts`), which keeps its drafts.
    ui.tts = app.voice_ui.tts.clone();
    ui
}

/// What the shortcut can do now and the behavior that gives (`dictationHoldToTalk`,
/// `dictationHoldSetup` and `dictationHoldTrigger` in `main/handlers/app.ts`): macOS watches the
/// key, and Linux knows when it comes up only while the desktop holds the shortcut. A saved Hold
/// therefore reads Press to toggle until the desktop agreed to it in this run.
/// While the desktop asks, the page keeps showing what was chosen.
fn apply_hold_shortcut(
    app: &App,
    raw: &aiden_json::Object,
    ui: &mut aiden_feature_voice::shortcut::DictationShortcutState,
) {
    let portal = app.dictation.linux_portal();
    let hold = aiden_voice::platform::dictation_platform_behavior(app.env.platform).hold_to_talk || portal.active();
    ui.capabilities.dictation_hold_to_talk = hold;
    ui.capabilities.dictation_hold_setup = portal.setup_available() && crate::menu::can_bind_dictation_portal(app);
    ui.capabilities.dictation_hold_trigger = portal.trigger_description();
    if !ui.behavior_busy {
        ui.activation_mode = resolve_dictation_activation_mode(raw, hold);
    }
}

/// Keeps the open page in step when the desktop took the hold shortcut or gave it back.
pub(crate) fn refresh_hold_shortcut(app: &mut App) {
    let raw = app.services.settings.get_raw().unwrap_or_default();
    let mut ui = std::mem::take(&mut app.voice_ui.shortcut);
    apply_hold_shortcut(app, &raw, &mut ui);
    app.voice_ui.shortcut = ui;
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
    apply_hold_shortcut(app, raw, &mut ui.shortcut);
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
    // An absent key means its default, so a failed first change goes back to it.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        ui.local_voice.idle_unload_minutes = raw
            .get("localVoiceIdleUnloadMinutes")
            .and_then(Value::as_f64)
            .map_or(local_voice::DEFAULT_IDLE_UNLOAD_MINUTES, |minutes| minutes.max(0.0) as u32);
    }
    let on = |key: &str| raw.get(key).and_then(Value::as_bool) == Some(true);
    ui.shortcut.silence_stop = on("dictationSilenceStop");
    ui.shortcut.cleanup = on("dictationCleanup");
    ui.shortcut.sounds = on("dictationSounds");
    ui.shortcut.linux_paste_method = resolve_dictation_linux_paste_method(raw.get("dictationLinuxPasteMethod"));
    let history_policy = resolve_dictation_history_policy(raw.as_object().unwrap_or(&aiden_json::Object::new()));
    ui.history.retention = history_policy.retention;
    ui.history.audio = history_policy.audio;
    let saved = |key: &str| raw.get(key).unwrap_or(&Value::Null);
    ui.dictionary.entries = aiden_voice::dictionary::parse_dictation_dictionary(saved("dictationDictionary"));
    ui.vocabulary.terms = aiden_voice::vocabulary::parse_dictation_vocabulary(saved("dictationVocabulary"));
}

/// What a saved voice setting changes besides `settings.json`: the speech model it loads or unloads
/// and the page that shows it. `App::save_settings` calls this after every patch.
pub fn settings_saved(app: &mut App, patch: &Value) {
    let Some(keys) = patch.as_object() else { return };
    let voice = |key: &str| ["voice", "localVoice", "dictation"].iter().any(|prefix| key.starts_with(prefix));
    if !keys.keys().any(|key| voice(key)) {
        return;
    }
    crate::dictation::maybe_preload_after_settings_patch(app, patch);
    if keys.get("localVoiceIdleUnloadMinutes").is_some() {
        // `reconfigureIdleUnload` re-arms the timer with the new period.
        app.dictation.local.reconfigure_idle();
    }
    refresh_after_voice_save(app);
    if keys.get("dictationHistoryRetention").is_some() || keys.get("dictationHistoryAudio").is_some() {
        // A shorter policy deletes what it no longer keeps.
        let raw = app.services.settings.get_raw().unwrap_or_default();
        let policy = resolve_dictation_history_policy(&raw);
        let store = crate::dictation::history_store(&app.paths.user_data, app.env.clock.clone(), policy);
        app.voice_ui.history.items = Some(store.list().unwrap_or_default());
    }
}

/// Saves one of the page's settings; a failure stays in `scope`'s banner until it is retried or
/// dismissed. The page shows what `settings.json` holds either way.
fn save_voice(app: &mut App, scope: &str, patch: Value, failure: &str, options: SaveOptions) -> bool {
    let saved = save_patch(app, scope, patch, failure, options);
    refresh_after_voice_save(app);
    saved
}

/// A paired phone saved `patch` (its dictation model): the window follows.
pub fn follow_remote_voice_patch(app: &mut App, patch: &Value) {
    app.reload_settings();
    app.broadcast_notification(crate::shell_wiring::SETTINGS_CHANGED_CHANNEL, patch);
    app.sync();
    settings_saved(app, patch);
    reload_voice_models(app);
}

/// Re-reads the installed models, the downloads and the engine. What the page has open or typed
/// into stays as it is.
pub fn reload_voice_models(app: &mut App) {
    let fresh = hydrate_voice_ui(app);
    let ui = &mut app.voice_ui;
    let models = fresh.local_voice;
    ui.local_voice.selected_model_id = models.selected_model_id;
    ui.local_voice.models = models.models;
    ui.local_voice.engine_error = models.engine_error;
    ui.local_voice.engine_checking = models.engine_checking;
    ui.local_voice.downloading = models.downloading;
    ui.local_voice.progress = models.progress;
    ui.local_voice.deleting = models.deleting;
    ui.history.catalog = fresh.history.catalog;
    ui.voice_input.installed_local_models = fresh.voice_input.installed_local_models;
    ui.voice_input.local_voice_model = fresh.voice_input.local_voice_model;
    ui.voice_input.resolution = fresh.voice_input.resolution;
    clear_missing_model(app);
}

/// `ActiveModel`'s cleanup: a chosen model that is no longer installed is given up, so dictation
/// goes back to picking one. It runs when the page opens and when the model list changes, so a
/// failed cleanup waits for the banner's Retry instead of looping.
pub fn clear_missing_model(app: &mut App) {
    let open = matches!(app.route(), aiden_shell_core::route::Route::Settings { .. })
        && app.settings_ui.section == SettingsSection::Voice;
    let shown =
        matches!(app.voice_ui.voice_input.voice_provider, VoiceProviderChoice::Auto | VoiceProviderChoice::Local);
    let local = &app.voice_ui.local_voice;
    // A model still downloading is about to be installed.
    if !open || !shown || !local.downloading.is_empty() {
        return;
    }
    let missing = local
        .selected_model_id
        .as_deref()
        .is_some_and(|id| !id.is_empty() && !local.models.iter().any(|model| model.id == id && model.installed));
    if missing {
        save_voice(
            app,
            scope::LOCAL_VOICE,
            json!({ "localVoiceModel": "" }),
            local_voice::CLEAR_MISSING_MODEL_FAILED,
            SaveOptions::default(),
        );
    }
}

/// Re-reads the voice rows after a save, keeping the page's open menus and manager.
fn refresh_after_voice_save(app: &mut App) {
    let raw = app.services.settings.get_raw().unwrap_or_default();
    let mut ui = std::mem::take(&mut app.voice_ui);
    refresh_voice_input(app, &mut ui, &raw);
    app.voice_ui = ui;
}

fn handle_voice_input_action(app: &mut App, action: VoiceInputAction) {
    let failure = voice_settings::save_failure(&action).unwrap_or_default();
    let patch = match action {
        VoiceInputAction::SetProvider(choice) => match choice {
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
        },
        VoiceInputAction::SetCloudModel(model) => json!({ "voiceModel": model }),
        VoiceInputAction::SetLanguage(language) => json!({ "voiceLanguage": language }),
        VoiceInputAction::SetTranslateToEnglish(on) => json!({ "voiceTranslateToEnglish": on }),
        VoiceInputAction::ConfirmGeminiVoiceSetup { scope } => return confirm_gemini_voice_setup(app, &scope),
        VoiceInputAction::StartGoogleApiKeySetup { scope } => {
            // `BuiltinProviderEditor` for Google; the voice setup follows once its key is saved
            // (`dictation::poll` opens it, since opening a dialog needs the frame's `Tx`).
            app.dictation.gemini_key_setup = Some(crate::dictation::GeminiKeySetup { scope, opened: false });
            return;
        }
    };
    save_voice(app, scope::VOICE_INPUT, patch, failure, SaveOptions::non_optimistic());
}

fn handle_local_voice_action(app: &mut App, action: LocalVoiceAction) {
    let failure = local_voice::save_failure(&action).unwrap_or_default();
    let (scope, patch) = match action {
        LocalVoiceAction::SelectModel(id) => (scope::MODELS, json!({ "localVoiceModel": id })),
        LocalVoiceAction::SetTrimSilence(on) => (scope::LOCAL_VOICE, json!({ "voiceTrimSilence": on })),
        LocalVoiceAction::SetPreload(on) => (scope::LOCAL_VOICE, json!({ "localVoicePreload": on })),
        LocalVoiceAction::SetIdleUnloadMinutes(minutes) => {
            (scope::LOCAL_VOICE, json!({ "localVoiceIdleUnloadMinutes": minutes }))
        }
        LocalVoiceAction::DownloadModel { model_id, select_after } => {
            return start_model_download(app, model_id, select_after);
        }
        LocalVoiceAction::CancelDownload(model_id) => {
            // The download thread answers with a cancellation, which settles quietly.
            app.dictation.local.cancel_download(&model_id);
            return;
        }
        LocalVoiceAction::DeleteModel(model_id) => {
            // `deleteLocalSpeechModel`: release the worker holding it, then remove the files,
            // off the UI thread; the card's Delete shows a spinner until it settles.
            if app.dictation.local.start_delete(&model_id) && !app.voice_ui.local_voice.deleting.contains(&model_id) {
                app.voice_ui.local_voice.deleting.push(model_id);
            }
            return;
        }
    };
    save_voice(app, scope, patch, failure, SaveOptions::default());
}

/// `saveGeminiSetup`: Gemini for voice with the chosen access and its default model.
pub fn confirm_gemini_voice_setup(app: &mut App, scope: &str) {
    let google = aiden_shared::google_provider::GOOGLE_PROVIDER_ID;
    let has_google_auth = app.providers.list.iter().any(|p| p.id == google && p.has_key);
    if !has_google_auth {
        app.voice_ui.voice_input.gemini_error =
            Some("Add a Google API key in Providers before enabling Gemini voice.".to_owned());
        app.sync();
        return;
    }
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
        VoiceSpeechPageAction::LocalVoice(lv) => handle_local_voice_action(app, lv),
        VoiceSpeechPageAction::Shortcut(patch) => handle_shortcut_patch(app, patch),
        VoiceSpeechPageAction::HistoryRetention(r) => {
            save_history_settings(app, json!({ "dictationHistoryRetention": r.as_str() }));
        }
        VoiceSpeechPageAction::HistoryAudio(a) => {
            save_history_settings(app, json!({ "dictationHistoryAudio": a.as_str() }));
        }
        VoiceSpeechPageAction::HistoryOpen(open) => {
            app.voice_ui.history.history_open = open;
            if open {
                read_history(app);
            } else {
                app.dictation.stop_playback();
                app.voice_ui.history.playing_id = None;
            }
        }
        VoiceSpeechPageAction::HistoryItem(action) => handle_history_action(app, action),
        VoiceSpeechPageAction::DictionaryChanged(entries) => {
            let arr: Vec<Value> = entries.iter().map(|e| json!({ "from": e.from, "to": e.to })).collect();
            let saved = save_voice(
                app,
                scope::DICTIONARY,
                json!({ "dictationDictionary": arr }),
                aiden_feature_voice::dictionary::DICTIONARY_SAVE_FAILED,
                SaveOptions::default(),
            );
            app.voice_ui.dictionary.finish_save(entries, saved);
        }
        VoiceSpeechPageAction::VocabularyChanged(terms) => {
            let arr: Vec<Value> = terms.iter().map(|t| Value::from(t.as_str())).collect();
            let saved = save_voice(
                app,
                scope::VOCABULARY,
                json!({ "dictationVocabulary": arr }),
                aiden_feature_voice::vocabulary::VOCABULARY_SAVE_FAILED,
                SaveOptions::default(),
            );
            app.voice_ui.vocabulary.finish_save(terms, saved);
        }
        VoiceSpeechPageAction::Tts(tts_action) => crate::tts::handle_settings_action(app, tts_action),
    }
}

/// `patch`: how long dictations and their recordings are kept.
fn save_history_settings(app: &mut App, patch: Value) {
    let failure = aiden_feature_voice::history::HISTORY_SETTINGS_SAVE_FAILED;
    save_voice(app, scope::HISTORY, patch, failure, SaveOptions::non_optimistic());
    app.voice_ui.history.saving = false;
}

/// `DictationHistorySettings`' row actions.
/// `refresh`: reads the saved dictations again; one that can't be read shows as empty and says so.
fn read_history(app: &mut App) {
    let raw = app.services.settings.get_raw().unwrap_or_default();
    let policy = resolve_dictation_history_policy(&raw);
    let saved = crate::dictation::history_store(&app.paths.user_data, app.env.clock.clone(), policy).list();
    if saved.is_err() {
        app.toast_error_now("Aiden couldn’t read dictation history.", None);
    }
    app.voice_ui.history.items = Some(saved.unwrap_or_default());
}

fn handle_history_action(app: &mut App, action: aiden_feature_voice::history::DictationHistoryAction) {
    use aiden_feature_voice::history::DictationHistoryAction;
    let raw = app.services.settings.get_raw().unwrap_or_default();
    let store = crate::dictation::history_store(
        &app.paths.user_data,
        app.env.clock.clone(),
        aiden_voice::history::resolve_dictation_history_policy(&raw),
    );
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
                    Ok(playback) => {
                        app.dictation.playback = Some(playback);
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
            read_history(app);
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
            read_history(app);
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
            read_history(app);
        }
    }
}

/// Writes a temporary dictation playback WAV with owner-only permissions (`0700` dir / `0600` file
/// on Unix), replacing any stale file so loose permissions can never persist.
fn write_private_playback_wav(dir: &std::path::Path, id: &str, bytes: &[u8]) -> std::io::Result<std::path::PathBuf> {
    use std::io::Write as _;
    if id.is_empty() || id.contains('/') || id.contains('\\') || id == "." || id == ".." {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid playback id"));
    }
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    let path = dir.join(format!("playback-{id}.wav"));
    // Remove any pre-existing file before `create_new` so a stale world-readable copy is never reused.
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        open.mode(0o600);
    }
    let mut file = open.open(&path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if let Err(err) = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)) {
            drop(file);
            std::fs::remove_file(&path).ok();
            return Err(err);
        }
    }
    if let Err(err) = file.write_all(bytes) {
        drop(file);
        std::fs::remove_file(&path).ok();
        return Err(err);
    }
    Ok(path)
}

/// Plays a saved recording with `player` using a private staging WAV deleted when playback ends,
/// stops, fails to spawn, or drops.
fn play_recording_with_player(
    dir: &std::path::Path,
    player: &std::path::Path,
    id: &str,
    audio: &aiden_voice::history_store::DictationAudio,
) -> Result<crate::dictation::HistoryPlayback, ()> {
    if audio.mime_type != aiden_voice::history_store::DictationAudioMime::Wav {
        return Err(());
    }
    let path = write_private_playback_wav(dir, id, &audio.bytes).map_err(|_| ())?;
    match std::process::Command::new(player)
        .arg(&path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn_locked()
    {
        Ok(child) => Ok(crate::dictation::HistoryPlayback { id: id.to_owned(), child, path }),
        Err(_) => {
            std::fs::remove_file(&path).ok();
            Err(())
        }
    }
}

/// Plays a saved recording with the system player (`new Audio(url).play()`).
fn play_recording(
    app: &App,
    id: &str,
    audio: &aiden_voice::history_store::DictationAudio,
) -> Result<crate::dictation::HistoryPlayback, ()> {
    let player = crate::dictation_sounds::system_player_path().ok_or(())?;
    let dir = app.paths.user_data.join("dictation-captures");
    play_recording_with_player(&dir, &player, id, audio)
}

/// Settles an asynchronous Linux GlobalShortcuts portal bind started by [`handle_shortcut_patch`].
/// Stale completions (superseded by a newer activation-mode change) are discarded and close the
/// portal if the latest preference no longer wants hold-to-talk.
pub(crate) fn finish_hold_portal_bind(app: &mut App, rev: u64, outcome: Result<(), String>) -> bool {
    if rev != app.dictation.hold_bind_rev {
        if !app.dictation.hold_bind_latest_hold {
            app.dictation.linux_portal().close();
        }
        crate::menu::apply_shortcuts(app);
        return false;
    }
    let (mode, binding) = app.dictation.hold_bind_for.clone();
    if let Err(error) = outcome {
        app.dictation.hold_bind_latest_hold = false;
        // The ordinary toggle takes the shortcut back.
        crate::menu::apply_shortcuts(app);
        activation_mode_refused(app, mode, &error);
        return true;
    }
    // The desktop holds the shortcut now, unless it changed while the desktop asked.
    app.menu.desktop_holds(binding);
    crate::menu::apply_shortcuts(app);
    save_activation_mode(app, mode);
    true
}

fn shortcut_failure(patch: &DictationShortcutPatch) -> &'static str {
    shortcut::save_failure(patch).unwrap_or_default()
}

/// The desktop can't or won't hold the shortcut. Nothing was written, yet Retry must ask it again.
fn activation_mode_refused(app: &mut App, mode: DictationActivationMode, error: &str) {
    app.voice_ui.shortcut.behavior_busy = false;
    let mut state = app.settings_ui.save_state(scope::SHORTCUT).cloned().unwrap_or_default();
    state.save_with(
        json!({ "dictationActivationMode": mode.as_str() }),
        shortcut_failure(&DictationShortcutPatch::ActivationMode(mode)),
        SaveOptions::default(),
        |_| Err(error.to_owned()),
    );
    app.settings_ui.saves.insert(scope::SHORTCUT.to_owned(), state);
    refresh_after_voice_save(app);
}

/// Saves how the dictation shortcut behaves, once the desktop allowed it.
fn save_activation_mode(app: &mut App, mode: DictationActivationMode) {
    // Before the save: the page then shows what was saved instead of what was asked for.
    app.voice_ui.shortcut.behavior_busy = false;
    let failure = shortcut_failure(&DictationShortcutPatch::ActivationMode(mode));
    let patch = json!({ "dictationActivationMode": mode.as_str() });
    save_voice(app, scope::SHORTCUT, patch, failure, SaveOptions::default());
    if app.voice_ui.shortcut.activation_mode == DictationActivationMode::Toggle {
        // Press mode lets the desktop's shortcut session go, even one still being asked for or
        // one for a hold mode that could not be saved.
        let held = app.dictation.linux_portal().active();
        app.dictation.linux_portal().close();
        if held {
            crate::dictation::hold_portal::session_ended(app);
            crate::menu::apply_shortcuts(app);
        }
    }
}

/// The shortcut behavior chosen on the page. Hold on Linux asks the desktop first, off the UI
/// thread, so the window stays responsive while its permission dialog is open.
fn choose_activation_mode(app: &mut App, mode: DictationActivationMode) {
    let hold = mode != DictationActivationMode::Toggle;
    let needs_bind = hold && app.dictation.linux_portal().needs_bind();
    if needs_bind && !crate::menu::can_bind_dictation_portal(app) {
        activation_mode_refused(app, mode, "Enable the dictation global shortcut before setting up hold-to-talk.");
        return;
    }
    let rev = app.dictation.hold_bind_rev.wrapping_add(1);
    app.dictation.hold_bind_rev = rev;
    app.dictation.hold_bind_latest_hold = hold;
    if !needs_bind {
        save_activation_mode(app, mode);
        return;
    }
    // The page shows the choice, so Press to toggle can take it back while the desktop asks.
    app.voice_ui.shortcut.activation_mode = mode;
    app.voice_ui.shortcut.behavior_busy = true;
    app.dictation.hold_bind_pending = app.dictation.hold_bind_pending.saturating_add(1);
    // The desktop cannot assign a chord that Aiden still holds.
    crate::menu::apply_shortcuts(app);
    let binding = app.bindings().get(aiden_keymap::commands::CommandId::DictationToggle).map(str::to_owned);
    let trigger = binding.as_deref().and_then(aiden_keymap::accelerator_to_xdg_portal_trigger);
    app.dictation.hold_bind_for = (mode, binding);
    let (tx, ui) = (app.dictation.hold_bind_tx.clone(), app.services.ui.clone());
    app.dictation.linux_portal().start_bind_async(trigger, move |outcome| {
        tx.send((rev, outcome)).ok();
        ui.wake();
    });
}

/// The Dictation shortcut banner's Retry: a behavior goes through the desktop again, the switches
/// through the settings file.
fn retry_shortcut_saves(app: &mut App, scope: &'static str) {
    let failed = app.settings_ui.save_state(scope).map(SettingsSaveState::retryable).unwrap_or_default();
    for save in failed {
        let mode =
            save.patch.get("dictationActivationMode").and_then(Value::as_str).and_then(DictationActivationMode::parse);
        match mode {
            Some(mode) => choose_activation_mode(app, mode),
            None => {
                save_voice(app, scope, save.patch, &save.failure, save.options);
            }
        }
    }
}

/// `DictationShortcutSettings`' saves and buttons.
fn handle_shortcut_patch(app: &mut App, patch: DictationShortcutPatch) {
    use aiden_feature_voice::shortcut::AccessibilityPermission;
    let failure = shortcut_failure(&patch);
    let (scope, patch) = match patch {
        DictationShortcutPatch::ActivationMode(mode) => return choose_activation_mode(app, mode),
        DictationShortcutPatch::SilenceStop(on) => (scope::SHORTCUT, json!({ "dictationSilenceStop": on })),
        DictationShortcutPatch::Cleanup(on) => (scope::SHORTCUT, json!({ "dictationCleanup": on })),
        DictationShortcutPatch::Sounds(on) => (scope::SHORTCUT, json!({ "dictationSounds": on })),
        DictationShortcutPatch::LinuxPasteMethod(method) => {
            (scope::LINUX_PASTE, json!({ "dictationLinuxPasteMethod": method.as_str() }))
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
            app.voice_ui.shortcut.accessibility = match app.dictation.paster().request_accessibility() {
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
                app.toast_error_now(
                    "Aiden couldn’t open Accessibility Settings. Open Privacy & Security → Accessibility manually.",
                    None,
                );
            }
            return;
        }
    };
    save_voice(app, scope, patch, failure, SaveOptions::default());
    app.voice_ui.shortcut.paste_busy = false;
}

/// `SettingsSaveBanner`'s own `mb-7`.
const BANNER_MARGIN: f32 = 28.0;

/// Settings → Voice & Speech page body registered in `PageRegistry`.
pub fn voice_speech_page(s: &App, section: SettingsSection, look: &Look) -> rune::El {
    if section == SettingsSection::Tts {
        return aiden_feature_voice::tts_settings::tts_settings_view(
            &s.voice_ui.tts,
            |app: &mut App| &mut app.voice_ui.tts,
            crate::tts::handle_settings_action,
            save_banner_over(s, "tts", vec![crate::tts::SAVES], BANNER_MARGIN, crate::tts::retry_saves, look),
            &look.m,
            &look.p,
            &look.t,
        );
    }
    let banners = VoiceSaveBanners {
        voice_input: save_banner(s, scope::VOICE_INPUT, 16.0, look),
        local_voice: local_voice::LocalVoiceBanners {
            section: save_banner(s, scope::LOCAL_VOICE, BANNER_MARGIN, look),
            manager: save_banner(s, scope::MODELS, 0.0, look),
        },
        shortcut: shortcut::DictationShortcutBanners {
            section: save_banner_over(
                s,
                scope::SHORTCUT,
                vec![scope::SHORTCUT],
                BANNER_MARGIN,
                retry_shortcut_saves,
                look,
            ),
            linux_paste: save_banner(s, scope::LINUX_PASTE, 0.0, look),
        },
        vocabulary: save_banner(s, scope::VOCABULARY, 0.0, look),
        dictionary: save_banner(s, scope::DICTIONARY, 0.0, look),
        history: save_banner(s, scope::HISTORY, BANNER_MARGIN, look),
    };
    voice_speech_page_view(
        &s.voice_ui,
        |app: &mut App| &mut app.voice_ui,
        handle_voice_action,
        banners,
        &look.m,
        &look.p,
        &look.t,
    )
}

/// The open dialogs of Settings → Voice & Speech, which close with the page.
pub fn voice_speech_overlays(s: &App, look: &Look) -> Vec<rune::El> {
    if !matches!(s.route(), aiden_shell_core::route::Route::Settings { .. })
        || s.settings_ui.section != SettingsSection::Voice
    {
        return Vec::new();
    }
    aiden_feature_voice::dialogs::voice_speech_dialogs(
        &s.voice_ui,
        |app: &mut App| &mut app.voice_ui,
        handle_voice_action,
        s.viewport(),
        &look.m,
        &look.p,
        &look.t,
    )
}

/// Apply a live dictation snapshot (`voice:stream-text`) into the composer draft at the caret.
pub fn apply_composer_stream_text(app: &mut App, session_id: &str, committed: &str, tentative: &str) -> bool {
    let Some(preview) = app.composer_dictation.apply_stream_text(session_id, committed, tentative) else {
        return false;
    };
    // A Bot's composer takes the words once they are final.
    if crate::dictation::fills_composer(app) {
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
    if app.dictation.quick_chat {
        let words = crate::quick_chat::window::QuickChatWindowCommand::Dictated(corrected);
        app.quick_chat_bridge.send_to_window(words);
        app.composer.before_dictation = None;
        app.composer_dictation = ComposerDictationState::default();
        return;
    }
    if crate::bots::chat_sync::take_transcript(app, &corrected) {
        app.composer.before_dictation = None;
        app.composer_dictation = ComposerDictationState::default();
        return;
    }
    let (final_text, caret_chars) = app.composer_dictation.finish_transcription(&corrected);
    let caret_byte = final_text.char_indices().nth(caret_chars).map_or(final_text.len(), |(b, _)| b);
    app.composer.finish_dictation(&final_text);
    app.composer.edit.set_caret(caret_byte);
    app.composer_dictation = ComposerDictationState::default();
}

/// Puts the message box back as it was before dictation that came to nothing.
pub fn restore_composer_draft(app: &mut App) {
    let restored = app.composer_dictation.cancel();
    let before = app.composer.before_dictation.take();
    if crate::dictation::fills_composer(app) {
        let focused = app.composer.edit.focused;
        // The same box as before, so whose words it holds is still known.
        app.composer.edit =
            before.filter(|before| before.text == restored).unwrap_or_else(|| rune::TextEdit::new(restored));
        app.composer.edit.focused = focused;
    }
}

/// Begin composer voice dictation anchored at the composer's caret or selection.
pub fn begin_composer_dictation(app: &mut App, session_id: Option<String>) {
    app.composer.before_dictation = Some(app.composer.edit.clone());
    let draft = app.composer.edit.text.clone();
    let chars = |byte: usize| draft.get(..byte.min(draft.len())).map_or(0, |prefix| prefix.chars().count());
    let (anchor, focus) = (chars(app.composer.edit.anchor), chars(app.composer.edit.focus));
    app.composer_dictation.start_recording(&draft, anchor.min(focus), anchor.max(focus), session_id);
}

/// A finished manual model download: (model id, select after, result).
pub type ModelDownloadDone = (String, bool, Result<(), String>);

/// Manual on-device model downloads in flight (R-voice).
pub static VOICE_DOWNLOADS: Slot<Vec<(String, std::sync::mpsc::Receiver<ModelDownloadDone>)>> =
    Slot::new_untracked_mut();

slot_feature!(
    /// [`VOICE_DOWNLOADS`]' owner.
    VoiceDownloads,
    "voice-downloads",
    [VOICE_DOWNLOADS]
);

/// Manage Models → Download (`localVoice:downloadModel`): downloads from the catalog's pinned URL
/// on a worker thread, only because the user pressed Download.
fn start_model_download(app: &mut App, model_id: String, select_after: bool) {
    let downloading = crate::kernel_features::slots(app).peek(&VOICE_DOWNLOADS);
    if downloading.is_none_or(|all| all.iter().any(|(id, _)| *id == model_id)) {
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
    if let Some(all) = app.kernel.slots.get_mut(&VOICE_DOWNLOADS) {
        all.push((model_id.clone(), rx));
    }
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
    let Some(downloads) = app.kernel.slots.get_mut(&VOICE_DOWNLOADS) else { return false };
    downloads.retain(|(_, rx)| match rx.try_recv() {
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
                let manager_open = app.voice_ui.local_voice.manager_open;
                let action = LocalVoiceAction::DownloadModel { model_id: model_id.clone(), select_after };
                let chosen = local_voice::save_failure(&action).is_none_or(|failure| {
                    let patch = json!({ "localVoiceModel": model_id });
                    save_voice(app, scope::LOCAL_VOICE, patch, failure, SaveOptions::default())
                });
                reload_voice_models(app);
                if !chosen {
                    // The banner says so.
                    continue;
                }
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

#[cfg(test)]
mod gemini_key_guard_tests {
    use super::*;
    use crate::launch::{bootstrap, launch_env, test_profile};
    use aiden_core::{EnvSnapshot, Platform};
    use aiden_feature_onboarding::host::OnboardingHost;

    fn test_app() -> (tempfile::TempDir, App) {
        test_app_with(&EnvSnapshot::default())
    }

    fn test_app_with(env: &EnvSnapshot) -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().unwrap();
        let paths = test_profile(dir.path());
        std::fs::create_dir_all(paths.user_data.join("chats")).unwrap();
        bootstrap(&paths).unwrap();
        let env = launch_env(env, Platform::MacOs, (1280.0, 800.0));
        (dir, App::new(paths, env))
    }

    #[test]
    fn gemini_voice_and_onboarding_access_refuse_without_google_api_key() {
        let (_dir, mut app) = test_app();
        // Ensure no Google key is present in this test profile.
        app.providers.list.retain(|p| p.id != aiden_shared::google_provider::GOOGLE_PROVIDER_ID);

        let err = app.set_gemini_usage_scope("transcription_only").unwrap_err();
        assert_eq!(err, "Add a Google API key in Providers before updating Gemini access.");

        confirm_gemini_voice_setup(&mut app, "transcription_only");
        assert_eq!(
            app.voice_ui.voice_input.gemini_error.as_deref(),
            Some("Add a Google API key in Providers before enabling Gemini voice.")
        );
    }

    #[cfg(unix)]
    #[test]
    fn play_recording_uses_owner_only_mode_and_deletes_temp_wav_on_stop_drop_and_spawn_failure() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let captures = dir.path().join("dictation-captures");
        let audio = aiden_voice::history_store::DictationAudio {
            mime_type: aiden_voice::history_store::DictationAudioMime::Wav,
            bytes: b"RIFF\x24\x00\x00\x00WAVEfmt ".to_vec(),
        };

        // 1) Spawn failure must delete the staging WAV immediately.
        let missing_player = dir.path().join("no-such-player");
        assert!(play_recording_with_player(&captures, &missing_player, "entry-fail", &audio).is_err());
        assert!(!captures.join("playback-entry-fail.wav").exists(), "failed spawn must clean up WAV");

        // 2) Successful playback writes 0700 dir + 0600 file and deletes the WAV when stopped/dropped.
        let player = dir.path().join("fake-player.sh");
        std::fs::write(&player, "#!/bin/sh\nsleep 30\n").unwrap();
        std::fs::set_permissions(&player, std::fs::Permissions::from_mode(0o755)).unwrap();

        let playback = play_recording_with_player(&captures, &player, "entry-1", &audio).expect("playback started");
        let wav_path = playback.path.clone();
        assert!(wav_path.exists());
        let dir_mode = std::fs::metadata(&captures).unwrap().permissions().mode() & 0o777;
        let file_mode = std::fs::metadata(&wav_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700, "capture dir must be owner-only 0700");
        assert_eq!(file_mode, 0o600, "staging playback WAV must be owner-only 0600");

        let (_app_dir, mut app) = test_app();
        app.dictation.playback = Some(playback);
        app.dictation.stop_playback();
        assert!(!wav_path.exists(), "stop_playback must delete the staging playback WAV");
    }

    #[cfg(unix)]
    #[test]
    fn toggling_off_during_pending_linux_portal_bind_cancels_helper_immediately() {
        use std::os::unix::fs::PermissionsExt as _;

        let (dir, mut app) = test_app_with(&EnvSnapshot::from_pairs([("AIDEN_DEV_GLOBAL_SHORTCUTS", "1")]));
        // The desktop only takes over a dictation shortcut that is on.
        let command_id = aiden_keymap::CommandId::DictationToggle;
        let bind = aiden_keymap::overrides::KeybindingMutation::Bind {
            command_id,
            binding: "Command+Shift+D".to_owned(),
            replace: false,
        };
        crate::menu::save_keybinding_override(&mut app, bind).unwrap();
        let stalled = dir.path().join("stalled-portal.sh");
        std::fs::write(&stalled, "#!/bin/sh\nwhile [ -e \"$0\" ]; do sleep 0.05; done\n").unwrap();
        std::fs::set_permissions(&stalled, std::fs::Permissions::from_mode(0o755)).unwrap();

        let portal = crate::dictation_linux::LinuxPortalHost::with_platform_override(true, true, Some(stalled));
        app.dictation.set_linux_portal(std::sync::Arc::new(portal));

        // 1) Start Hold mode -> kicks off background portal bind (returns immediately without blocking).
        app.voice_ui.shortcut.behavior_busy = true;
        handle_shortcut_patch(&mut app, DictationShortcutPatch::ActivationMode(DictationActivationMode::Hold));
        assert_eq!(app.dictation.hold_bind_pending, 1);

        // Give the background thread a brief moment to spawn the helper, then switch back to Toggle.
        let (_k, tick) = std::sync::mpsc::channel::<()>();
        tick.recv_timeout(std::time::Duration::from_millis(80)).ok();

        handle_shortcut_patch(&mut app, DictationShortcutPatch::ActivationMode(DictationActivationMode::Toggle));

        // The stalled bind must abort well before the 120s timeout and send its stale completion.
        let (rev, outcome) = app
            .dictation
            .hold_bind_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("toggling back to Toggle must cancel pending Linux portal bind immediately");
        assert!(outcome.is_err(), "cancelled bind must settle with error, got {outcome:?}");
        app.dictation.hold_bind_pending = app.dictation.hold_bind_pending.saturating_sub(1);
        assert!(!finish_hold_portal_bind(&mut app, rev, outcome), "stale completion must be discarded");
        assert_eq!(app.dictation.hold_bind_pending, 0);
        assert!(!app.dictation.linux_portal().active());
    }
}
