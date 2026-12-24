//! port-of: renderer/components/settings/tts-settings.test.tsx

use aiden_feature_voice::tts_settings::{
    TtsSettingsAction, TtsSettingsSnapshotView, TtsSettingsState, clear_generated_audio, tts_settings_view,
};
use aiden_rune_test::Harness;
use aiden_tts::{
    TTS_LIMITS, TtsCredentialSource, TtsDeliveryPreferences, TtsDeliveryPreset, TtsReadingPreferences,
    TtsSettingsPatch, default_tts_settings,
};
use pretty_assertions::assert_eq;

use crate::{click_key, has_text, is_disabled, test_look};

struct Host {
    state: TtsSettingsState,
    actions: Vec<TtsSettingsAction>,
}

fn default_host() -> Host {
    let mut settings = default_tts_settings();
    settings.enabled = true;
    Host {
        state: TtsSettingsState {
            snapshot: Some(TtsSettingsSnapshotView {
                settings,
                settings_revision: "rev-1".into(),
                credential_ready: true,
                credential_source_label: "Saved Google key".into(),
            }),
            ..TtsSettingsState::default()
        },
        actions: Vec::new(),
    }
}

fn mount(host: Host) -> Harness<Host> {
    fn view(h: &Host, _cx: &mut rune::Cx<Host>) -> rune::El {
        let (p, t) = test_look();
        tts_settings_view(
            &h.state,
            |s: &mut Host| &mut s.state,
            |s: &mut Host, action| s.actions.push(action),
            &crate::motion(),
            &p,
            &t,
        )
    }
    Harness::mount(host, view, (960.0, 1200.0), true)
}

/// ts: the preview button drives the player controller and flips to Stop while active
#[test]
fn the_preview_button_drives_the_player_controller_and_flips_to_stop_while_active() {
    let mut h = mount(default_host());
    assert!(has_text(&h, "Preview sample"));
    assert!(!is_disabled(&h, "tts-preview-button"));
    click_key(&mut h, "tts-preview-button");
    assert_eq!(h.state().actions, vec![TtsSettingsAction::Preview]);

    let mut active_host = default_host();
    active_host.state.preview_active = true;
    let mut h_active = mount(active_host);
    assert!(has_text(&h_active, "Stop preview"));
    click_key(&mut h_active, "tts-preview-button");
    assert_eq!(h_active.state().actions, vec![TtsSettingsAction::StopPreview]);
}

/// ts: preview is unavailable until Read aloud is enabled and connected, but Stop always works
#[test]
fn preview_is_unavailable_until_read_aloud_is_enabled_and_connected_but_stop_always_works() {
    let mut disabled = default_host();
    disabled.state.snapshot.as_mut().unwrap().settings.enabled = false;
    let mut h_dis = mount(disabled);
    // When Read aloud is off, preview sits inside the Voice and model options fold (#1136).
    click_key(&mut h_dis, "tts-disabled-options-fold");
    assert!(is_disabled(&h_dis, "tts-preview-button"));

    let mut disconnected = default_host();
    disconnected.state.snapshot.as_mut().unwrap().credential_ready = false;
    let h_disc = mount(disconnected);
    assert!(is_disabled(&h_disc, "tts-preview-button"));
    assert!(has_text(&h_disc, "Needs setup"));

    let mut active_saving = default_host();
    active_saving.state.snapshot.as_mut().unwrap().settings.enabled = false;
    active_saving.state.saving = true;
    active_saving.state.preview_active = true;
    let h_act = mount(active_saving);
    // Active preview keeps the options fold open so Stop preview stays immediately reachable.
    assert!(!is_disabled(&h_act, "tts-preview-button"));
    assert!(has_text(&h_act, "Stop preview"));
}

/// The shared `Select`: Escape and a click outside close the list, arrows walk it, Return chooses,
/// and choosing the model already in use saves nothing.
#[test]
fn the_speech_model_list_takes_the_keys_and_saves_only_a_change() {
    const TRIGGER: &str = "tts-model-select";
    let mut h = mount(default_host());
    let shown = |h: &Harness<Host>| h.all_by_role("option").len();
    let open = |h: &mut Harness<Host>| {
        h.focus(TRIGGER);
        h.press("Enter");
        h.settle();
        assert!(shown(h) > 1);
    };
    open(&mut h);
    h.press("Escape");
    h.settle();
    assert_eq!(shown(&h), 0, "Escape closes it");
    open(&mut h);
    h.click_at(956.0, 1196.0);
    h.settle();
    assert_eq!(shown(&h), 0, "a click outside closes it");
    open(&mut h);
    let current = h.by_role("option", "Gemini 3.8 Flash TTS").expect("the chosen model");
    h.click_node(&current);
    h.settle();
    assert_eq!(shown(&h), 0);
    assert!(h.state().actions.is_empty(), "{:?}", h.state().actions);
    open(&mut h);
    // Opening starts on the chosen model.
    h.press("ArrowDown");
    h.press("Enter");
    h.settle();
    assert!(matches!(h.state().actions.as_slice(), [TtsSettingsAction::Patch(patch)] if patch.model.is_some()));
}

/// A preview that could not play says so once.
#[test]
fn a_preview_that_failed_says_so_once() {
    let mut host = default_host();
    host.state.preview_error = Some("The voice service is busy.".into());
    let h = mount(host);
    assert_eq!(h.all_by_role("alert").len(), 1);
    assert!(has_text(&h, "The voice service is busy."));
}

/// The options fold a preview opened stays open once the preview ends (`SettingsDisclosure`).
#[test]
fn the_options_fold_stays_open_when_the_preview_that_opened_it_ends() {
    let mut host = default_host();
    host.state.snapshot.as_mut().unwrap().settings.enabled = false;
    host.state.preview_active = true;
    host.state.sync_folds();
    let mut h = mount(host);
    assert!(h.by_key("tts-preview-button").is_some());
    h.update(|host, _| {
        host.state.preview_active = false;
        host.state.sync_folds();
    });
    h.settle();
    assert!(h.by_key("tts-preview-button").is_some(), "still open");
}

/// ts: the delivery note is bounded and saves on blur only when it changed
#[test]
fn the_delivery_note_is_bounded_and_saves_on_blur_only_when_it_changed() {
    let mut host = default_host();
    host.state.snapshot.as_mut().unwrap().settings.delivery =
        TtsDeliveryPreferences { preset: TtsDeliveryPreset::Calm, note: "slow".into() };
    host.state.set_delivery_note("slow");
    assert_eq!(host.state.commit_delivery_note_on_blur(), None);

    host.state.set_delivery_note(&"x".repeat(500));
    assert_eq!(host.state.delivery_note.text.chars().count(), TTS_LIMITS.delivery_note_max_chars);

    host.state.set_delivery_note("slower");
    assert_eq!(
        host.state.commit_delivery_note_on_blur(),
        Some(TtsSettingsPatch {
            delivery: Some(TtsDeliveryPreferences { preset: TtsDeliveryPreset::Calm, note: "slower".into() }),
            ..TtsSettingsPatch::default()
        })
    );
}

/// ts: settings render shared accessible controls, not native selects or page headings
#[test]
fn settings_render_shared_accessible_controls_not_native_selects_or_page_headings() {
    let mut dedicated = default_host();
    dedicated.state.snapshot.as_mut().unwrap().settings.credential_source = TtsCredentialSource::Dedicated;
    let mut h = mount(dedicated);
    click_key(&mut h, "tts-delivery-code-fold");
    for label in ["Speech model", "Google API key source", "Read aloud voice", "Delivery style"] {
        assert!(
            h.elements().iter().any(|e| e.role == "combobox" && e.label.as_deref() == Some(label)),
            "missing combobox: {label}"
        );
    }
    let key = h.by_role("textbox", "Dedicated Google API key").expect("the key field");
    assert!(key.info.rect[2] >= 100.0, "an empty key field has room to click and type: {:?}", key.info.rect);
    // `type="password"`: a typed key is never drawn.
    h.update(|s, _| s.state.dedicated_key.text = "AIza-secret".into());
    assert!(!has_text(&h, "AIza-secret"));
    // No page heading of its own: the page title belongs to the Settings shell.
    assert!(!h.elements().iter().any(|e| e.role == "heading" && e.text.as_deref() == Some("Text to Speech")));

    let h_saved = mount(default_host());
    assert!(!has_text(&h_saved, "Dedicated Google API key"));
}

/// ts: the page reads as three groups, in order
#[test]
fn the_page_reads_as_three_groups_in_order() {
    let h = mount(default_host());
    let labels: Vec<String> = h.elements().iter().filter_map(|e| e.text.clone()).collect();
    let pos_setup = labels.iter().position(|t| t == "Setup").unwrap();
    let pos_voice = labels.iter().position(|t| t == "Voice and delivery").unwrap();
    let pos_privacy = labels.iter().position(|t| t == "Privacy and storage").unwrap();
    assert!(pos_setup < pos_voice && pos_voice < pos_privacy);
}

/// ts: preview failures surface as an alert, and a load failure offers retry
#[test]
fn preview_failures_surface_as_an_alert_and_a_load_failure_offers_retry() {
    let mut with_err = default_host();
    with_err.state.preview_error = Some("Voice unavailable.".into());
    let h_err = mount(with_err);
    assert!(h_err.elements().iter().any(|e| {
        e.role == "alert"
            && (e.text.as_deref() == Some("Voice unavailable.") || e.label.as_deref() == Some("Voice unavailable."))
    }));

    let mut failed = default_host();
    failed.state.snapshot = None;
    failed.state.load_error = true;
    let mut h_failed = mount(failed);
    assert!(has_text(&h_failed, "could not be loaded"));
    click_key(&mut h_failed, "tts-retry");
    assert_eq!(h_failed.state().actions, vec![TtsSettingsAction::Retry]);

    let mut loading = default_host();
    loading.state.snapshot = None;
    loading.state.load_error = false;
    let h_loading = mount(loading);
    assert!(!has_text(&h_loading, "Try again"));
}

/// ts: clearing generated audio stops preview first and reports failure
#[test]
fn clearing_generated_audio_stops_preview_first_and_reports_failure() {
    let events = std::cell::RefCell::new(Vec::<String>::new());
    clear_generated_audio(
        || events.borrow_mut().push("stop".into()),
        || {
            events.borrow_mut().push("clear".into());
            Ok(())
        },
        |msg| events.borrow_mut().push(msg.to_owned()),
    );
    assert_eq!(*events.borrow(), vec!["stop", "clear", "Generated audio cleared."]);

    let mut failures: Vec<String> = Vec::new();
    clear_generated_audio(|| {}, || Err("ipc down".into()), |msg| failures.push(msg.to_owned()));
    assert_eq!(failures, vec!["Could not clear generated audio."]);
}

/// ts: each setup and reading switch is named by its row and saves its own setting
#[test]
fn each_setup_and_reading_switch_is_named_by_its_row_and_saves_its_own_setting() {
    let mut h = mount(default_host());
    click_key(&mut h, "tts-delivery-code-fold");
    click_key(&mut h, "tts-enabled-switch");
    click_key(&mut h, "tts-inline-code-switch");
    click_key(&mut h, "tts-fenced-code-switch");

    let reading = default_tts_settings().reading;
    assert_eq!(
        h.state().actions,
        vec![
            TtsSettingsAction::Patch(TtsSettingsPatch { enabled: Some(false), ..TtsSettingsPatch::default() }),
            TtsSettingsAction::Patch(TtsSettingsPatch {
                reading: Some(TtsReadingPreferences {
                    inline_code: !reading.inline_code,
                    fenced_code: reading.fenced_code,
                }),
                ..TtsSettingsPatch::default()
            }),
            TtsSettingsAction::Patch(TtsSettingsPatch {
                reading: Some(TtsReadingPreferences {
                    inline_code: reading.inline_code,
                    fenced_code: !reading.fenced_code,
                }),
                ..TtsSettingsPatch::default()
            }),
        ]
    );
}

fn disabled_host() -> Host {
    let mut host = default_host();
    host.state.snapshot.as_mut().unwrap().settings.enabled = false;
    host
}

/// Whether the node `key` sits inside the fold's body.
fn in_fold(h: &Harness<Host>, fold: &str, key: &str) -> bool {
    h.by_key(key).is_some_and(|n| n.info.path.contains(&format!("/{fold}-body")))
}

/// rust-only: when Read aloud is disabled, secondary controls fold while Cloud processing and Clear generated audio stay visible
#[test]
fn when_read_aloud_is_disabled_secondary_controls_fold_while_cloud_processing_and_clear_stay_visible() {
    let mut h = mount(disabled_host());
    assert!(has_text(&h, "Voice and model options"));
    assert!(!crate::fold_open(&h, "tts-disabled-options-fold"));
    for text in ["Cloud processing", "Clear generated audio"] {
        assert!(has_text(&h, text), "{text}");
    }
    click_key(&mut h, "tts-disabled-options-fold");
    assert!(crate::fold_open(&h, "tts-disabled-options-fold"));
    assert!(h.by_role("combobox", "Speech model").is_some());
}

/// rust-only: when Read aloud is off and setup is needed, the key source stays outside the fold
#[test]
fn when_read_aloud_is_off_and_setup_is_needed_the_key_source_stays_outside_the_fold() {
    let mut host = disabled_host();
    let snapshot = host.state.snapshot.as_mut().unwrap();
    snapshot.credential_ready = false;
    snapshot.credential_source_label = String::new();
    let h = mount(host);
    assert!(h.by_role("combobox", "Google API key source").is_some());
    assert!(!crate::fold_open(&h, "tts-disabled-options-fold"));
    assert!(!in_fold(&h, "tts-disabled-options-fold", "tts-credential-source"));
    assert!(has_text(&h, "Needs setup"));
    assert!(has_text(&h, "Saved Google key · Gemini 3.8 Flash TTS · Default (Kore) · Neutral"));
}

/// rust-only: a preview error stays outside the collapsed Voice and model options fold
#[test]
fn a_preview_error_stays_outside_the_collapsed_voice_and_model_options_fold() {
    let mut host = disabled_host();
    host.state.preview_error = Some("Voice unavailable.".into());
    let h = mount(host);
    let alerts = h.all_by_role("alert");
    assert_eq!(alerts.len(), 1);
    assert!(!alerts[0].info.path.contains("tts-disabled-options-fold"), "{}", alerts[0].info.path);
    assert!(has_text(&h, "Voice unavailable."));
}

/// rust-only: when Read aloud is enabled, Delivery & code reading folds behind a live summary and Speech model exposes an InfoHint
#[test]
fn when_read_aloud_is_enabled_delivery_folds_behind_a_live_summary_and_speech_model_has_a_hint() {
    let mut h = mount(default_host());
    assert!(has_text(&h, "No note · Inline code on · Code blocks off"));
    assert!(!crate::fold_open(&h, "tts-delivery-code-fold"));
    let hint = h.by_role("button", "About speech model").expect("About speech model");
    h.click_node(&hint);
    h.settle();
    assert_eq!(h.all_by_role("tooltip").len(), 1);
    assert!(has_text(&h, "Flash-Lite is faster"));
}

/// Each `Select` opens its options and saves the chosen one; picking the current one saves nothing.
#[test]
fn each_select_lists_its_options_and_saves_the_chosen_one() {
    let mut host = default_host();
    host.state.voices = aiden_tts::tts_starter_prebuilt_voices();
    let voice = host.state.voices[1].provider_voice_id.clone();
    let mut h = mount(host);
    click_key(&mut h, "tts-delivery-code-fold");
    assert!(!has_text(&h, "Calm"));
    for (trigger, option) in [
        ("tts-voice-select", voice.as_str()),
        ("tts-delivery-style-select", "calm"),
        ("tts-delivery-style-select", "neutral"),
        ("tts-credential-source", "dedicated"),
        ("tts-model-select", "gemini-3.8-flash-lite-tts"),
    ] {
        click_key(&mut h, trigger);
        click_key(&mut h, &format!("{trigger}-opt-{option}"));
        assert!(!has_text(&h, "Conversational"), "the listbox closes after a choice");
    }
    let note = default_tts_settings().delivery.note;
    assert_eq!(
        h.state().actions,
        vec![
            TtsSettingsAction::Patch(TtsSettingsPatch {
                selected_voice: Some(Some(aiden_tts::TtsSelectedVoice {
                    kind: aiden_tts::TtsVoiceKind::Prebuilt,
                    local_voice_id: voice,
                })),
                ..TtsSettingsPatch::default()
            }),
            TtsSettingsAction::Patch(TtsSettingsPatch {
                delivery: Some(TtsDeliveryPreferences { preset: TtsDeliveryPreset::Calm, note }),
                ..TtsSettingsPatch::default()
            }),
            TtsSettingsAction::Patch(TtsSettingsPatch {
                credential_source: Some(TtsCredentialSource::Dedicated),
                ..TtsSettingsPatch::default()
            }),
            TtsSettingsAction::Patch(TtsSettingsPatch {
                model: Some(aiden_tts::TtsModelId::Gemini38FlashLiteTts),
                ..TtsSettingsPatch::default()
            }),
        ]
    );
}
