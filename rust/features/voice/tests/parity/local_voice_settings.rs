//! port-of: renderer/components/settings/local-voice-settings.test.tsx

use aiden_feature_voice::local_voice::{
    LocalVoiceAction, LocalVoiceBanners, LocalVoiceModelView, LocalVoiceSettingsState, local_voice_settings_view,
};
use aiden_rune_test::Harness;
use aiden_voice::local_speech::catalog::{
    SpeechModelHost, portable_speech_models, recommended_speech_model_id, speech_models_for_host,
};
use rune::{Cx, El};

use crate::{click_key, has_text, is_checked, test_look};

/// `localModelsTestCatalog`: the real pinned catalog shaped like `localModels:list`.
pub fn catalog(installed: &[&str], apple_silicon: bool) -> Vec<LocalVoiceModelView> {
    let specs = if apple_silicon {
        speech_models_for_host(SpeechModelHost { platform: "darwin", arch: "arm64" })
    } else {
        portable_speech_models()
    };
    let recommended = recommended_speech_model_id(&specs);
    specs
        .iter()
        .map(|spec| LocalVoiceModelView::from_spec(spec, installed.contains(&spec.id), Some(spec.id) == recommended))
        .collect()
}

/// The section over the main process: settings saves and downloads that land on disk.
#[derive(Default)]
struct Host {
    state: LocalVoiceSettingsState,
    patches: Vec<LocalVoiceAction>,
    downloads: Vec<String>,
    apple_silicon: bool,
}

fn view(s: &Host, _: &mut Cx<Host>) -> El {
    let (p, t) = test_look();
    local_voice_settings_view(
        &s.state,
        |h: &mut Host| &mut h.state,
        apply,
        LocalVoiceBanners::default(),
        &crate::motion(),
        &p,
        &t,
    )
}

fn apply(h: &mut Host, action: LocalVoiceAction) {
    match action {
        LocalVoiceAction::DownloadModel { model_id, select_after } => {
            // Main lists the download once it lands; a chosen model follows its faster build.
            h.downloads.push(model_id.clone());
            let mut installed: Vec<String> =
                h.state.models.iter().filter(|m| m.installed).map(|m| m.id.clone()).collect();
            installed.push(model_id.clone());
            let ids: Vec<&str> = installed.iter().map(String::as_str).collect();
            h.state.models = catalog(&ids, h.apple_silicon);
            h.state.downloading.retain(|d| *d != model_id);
            if select_after {
                h.state.selected_model_id = Some(model_id.clone());
                h.patches.push(LocalVoiceAction::SelectModel(model_id));
            }
        }
        other => h.patches.push(other),
    }
}

fn mount(selected: Option<&str>, models: Vec<LocalVoiceModelView>, apple_silicon: bool) -> Harness<Host> {
    let state =
        LocalVoiceSettingsState { selected_model_id: selected.map(str::to_owned), models, ..Default::default() };
    let mut h = Harness::mount(Host { state, apple_silicon, ..Host::default() }, view, (900.0, 1400.0), false);
    h.settle();
    h
}

fn default_catalog() -> Vec<LocalVoiceModelView> {
    catalog(&["parakeet-v3", "whisper-turbo"], false)
}

/// ts: Automatic with no chosen model shows the model dictation will use
#[test]
fn automatic_with_no_chosen_model_shows_the_model_dictation_will_use() {
    let h = mount(None, default_catalog(), false);
    assert!(has_text(&h, "Parakeet TDT 0.6B v3 (automatic)"));
    assert!(!has_text(&h, "None selected"));
}

/// ts: an explicitly chosen installed model is shown as-is
#[test]
fn an_explicitly_chosen_installed_model_is_shown_as_is() {
    let h = mount(Some("whisper-turbo"), default_catalog(), false);
    assert!(has_text(&h, "Whisper Large v3 Turbo"));
    assert!(!has_text(&h, "Whisper Large v3 Turbo (automatic)"));
}

/// ts: choosing a model in the manager keeps the provider choice untouched
#[test]
fn choosing_a_model_in_the_manager_keeps_the_provider_choice_untouched() {
    let mut h = mount(None, default_catalog(), false);
    click_key(&mut h, "local-manage-models");
    let uses: Vec<String> = h
        .all_by_role("button")
        .into_iter()
        .filter(|n| {
            n.info
                .label
                .as_deref()
                .is_some_and(|label| ["Use Parakeet TDT 0.6B v3", "Use Whisper Large v3 Turbo"].contains(&label))
        })
        .map(|n| n.key().to_owned())
        .collect();
    assert_eq!(uses.len(), 2, "one Use per installed model, named by it");
    click_key(&mut h, &uses[1]);
    assert_eq!(h.state().patches, [LocalVoiceAction::SelectModel("whisper-turbo".into())]);
}

/// ts: Trim silence is on by default and can be turned off
#[test]
fn trim_silence_is_on_by_default_and_can_be_turned_off() {
    let mut h = mount(None, default_catalog(), false);
    click_key(&mut h, "local-voice-performance-fold");
    assert!(is_checked(&h, "switch-trim-silence"));
    click_key(&mut h, "switch-trim-silence");
    assert_eq!(h.state().patches, [LocalVoiceAction::SetTrimSilence(false)]);
}

/// ts: Load in advance is on by default and can be turned off
#[test]
fn load_in_advance_is_on_by_default_and_can_be_turned_off() {
    let mut h = mount(None, default_catalog(), false);
    click_key(&mut h, "local-voice-performance-fold");
    assert!(is_checked(&h, "switch-local-preload"));
    click_key(&mut h, "switch-local-preload");
    assert_eq!(h.state().patches, [LocalVoiceAction::SetPreload(false)]);
}

/// ts: Free memory when idle defaults to 10 minutes
#[test]
fn free_memory_when_idle_defaults_to_10_minutes() {
    let mut h = mount(None, default_catalog(), false);
    click_key(&mut h, "local-voice-performance-fold");
    let trigger = h.by_key("local-idle-unload-trigger").expect("Unload the on-device model");
    let name = format!("{:?} {:?}", trigger.info.label, trigger.info.text);
    assert!(name.contains("Unload the on-device model") || has_text(&h, "Unload the on-device model"));
    assert!(has_text(&h, "After 10 minutes"));
}

/// ts: Engine performance folds preload, idle unload, and trim silence behind a live summary
#[test]
fn engine_performance_folds_preload_idle_unload_and_trim_silence_behind_a_live_summary() {
    let mut h = mount(None, default_catalog(), false);
    assert!(has_text(&h, "Preload on · Unload after 10m · Trim silence on"));
    assert!(!crate::fold_open(&h, "local-voice-performance-fold"));
    click_key(&mut h, "local-voice-performance-fold");
    assert!(crate::fold_open(&h, "local-voice-performance-fold"));
    click_key(&mut h, "switch-local-preload");
    assert!(has_text(&h, "Preload off · Unload after 10m · Trim silence on"));
    click_key(&mut h, "switch-trim-silence");
    assert!(has_text(&h, "Preload off · Unload after 10m · Trim silence off"));
    for (minutes, words) in [(0, "Never unload"), (60, "Unload after 1h")] {
        h.update(move |s, _| s.state.idle_unload_minutes = minutes);
        h.settle();
        assert!(has_text(&h, words), "{words}");
    }
}

/// ts: Engine performance rows expose accessible InfoHint triggers
#[test]
fn engine_performance_rows_expose_accessible_info_hint_triggers() {
    let mut h = mount(None, default_catalog(), false);
    click_key(&mut h, "local-voice-performance-fold");
    for topic in ["loading in advance", "freeing memory when idle", "trim silence"] {
        let trigger = h.by_role("button", &format!("About {topic}")).unwrap_or_else(|| panic!("About {topic}"));
        h.click_node(&trigger);
        h.settle();
        assert_eq!(h.all_by_role("tooltip").len(), 1, "{topic}");
        h.click_node(&trigger);
        h.settle();
        assert!(h.all_by_role("tooltip").is_empty(), "{topic} closes");
    }
}

/// A faster build's download shows its progress and can be cancelled
/// (`FasterModelOffer`, `local-voice-settings.tsx`).
#[test]
fn a_faster_build_download_shows_its_progress_and_cancels() {
    let mut h = mount(Some("parakeet-v3"), catalog(&["parakeet-v3"], true), true);
    h.update(|s, _| {
        s.state.downloading.push("parakeet-v3-metal".into());
        s.state.progress.insert(
            "parakeet-v3-metal".into(),
            aiden_feature_voice::local_voice::ModelDownloadProgressView { percentage: 42, ..Default::default() },
        );
    });
    h.settle();
    assert!(has_text(&h, "Downloading… 42%"));
    click_key(&mut h, "local-cancel-metal");
    assert_eq!(h.state().patches, [LocalVoiceAction::CancelDownload("parakeet-v3-metal".into())]);
}

/// ts: off Apple silicon, Parakeet v3 has no faster build to offer
#[test]
fn off_apple_silicon_parakeet_v3_has_no_faster_build_to_offer() {
    let h = mount(None, default_catalog(), false);
    assert!(has_text(&h, "Parakeet TDT 0.6B v3 (automatic)"));
    assert!(h.by_key("local-download-metal").is_none());
}

/// ts: on Apple silicon, a chosen Parakeet v3 is offered Metal, and the choice follows the download
#[test]
fn on_apple_silicon_a_chosen_parakeet_v3_is_offered_metal_and_the_choice_follows_the_download() {
    let mut h = mount(Some("parakeet-v3"), catalog(&["parakeet-v3"], true), true);
    click_key(&mut h, "local-download-metal");
    assert_eq!(h.state().downloads, ["parakeet-v3-metal"]);
    assert!(has_text(&h, "Parakeet TDT 0.6B v3 · Metal"));
    assert_eq!(h.state().patches, [LocalVoiceAction::SelectModel("parakeet-v3-metal".into())]);
    assert!(h.by_key("local-download-metal").is_none());
}

/// ts: on Apple silicon, Automatic stays Automatic and simply picks the Metal build up
#[test]
fn on_apple_silicon_automatic_stays_automatic_and_simply_picks_the_metal_build_up() {
    let mut h = mount(None, catalog(&["parakeet-v3"], true), true);
    click_key(&mut h, "local-download-metal");
    assert_eq!(h.state().downloads, ["parakeet-v3-metal"]);
    assert!(h.state().patches.is_empty(), "no settings write");
}

/// ts: a model without a faster build gets no offer, even on Apple silicon
#[test]
fn a_model_without_a_faster_build_gets_no_offer_even_on_apple_silicon() {
    let h = mount(Some("whisper-turbo"), catalog(&["parakeet-v3", "whisper-turbo"], true), true);
    assert!(has_text(&h, "Whisper Large v3 Turbo"));
    assert!(h.by_key("local-download-metal").is_none());
}

/// ts: Download and Use keeps the faster build chosen when the model list answers after settings
#[test]
fn download_and_use_keeps_the_faster_build_chosen_when_the_model_list_answers_after_settings() {
    let mut h = mount(Some("parakeet-v3"), catalog(&["parakeet-v3"], true), true);
    click_key(&mut h, "local-download-metal");
    // Let any late update run against the settled lists.
    for _ in 0..8 {
        h.settle();
    }
    assert_eq!(h.state().patches, [LocalVoiceAction::SelectModel("parakeet-v3-metal".into())]);
    assert!(has_text(&h, "Parakeet TDT 0.6B v3 · Metal"));
}
