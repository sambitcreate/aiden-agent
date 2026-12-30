//! port-of: renderer/components/settings/voice-settings.test.tsx

use aiden_feature_voice::dialogs::gemini_setup_dialog;
use aiden_feature_voice::voice_settings::{
    ResolvedVoiceProvider, VoiceInputAction, VoiceInputSettingsState, VoiceProviderChoice, save_failure,
    voice_input_settings_view,
};
use aiden_rune_test::Harness;
use rune::{Cx, El};

use crate::{has_text, is_checked, is_disabled, test_look};

const VIEWPORT: (f32, f32) = (900.0, 1400.0);

/// The page over a settings store: actions apply like `settings:set` does, unless saves fail.
#[derive(Default)]
pub(crate) struct Host {
    pub(crate) state: VoiceInputSettingsState,
    actions: Vec<VoiceInputAction>,
    fail_save: bool,
    failure: Option<&'static str>,
}

fn view(s: &Host, _: &mut Cx<Host>) -> El {
    let (p, t) = test_look();
    let dialog = gemini_setup_dialog(&s.state, |h: &mut Host| &mut h.state, apply, VIEWPORT, &crate::motion(), &p, &t);
    rune::col()
        .children(crate::save_banner(s.failure))
        .child(voice_input_settings_view(&s.state, |h: &mut Host| &mut h.state, apply, &crate::motion(), &p, &t))
        .children(dialog)
}

fn apply(h: &mut Host, action: VoiceInputAction) {
    h.actions.push(action.clone());
    if h.fail_save {
        h.failure = save_failure(&action);
        return;
    }
    match action {
        VoiceInputAction::SetProvider(c) => h.state.voice_provider = c,
        VoiceInputAction::SetLanguage(l) => h.state.voice_language = Some(l),
        VoiceInputAction::SetTranslateToEnglish(on) => h.state.translate_to_english = on,
        VoiceInputAction::SetCloudModel(m) => h.state.voice_model = Some(m),
        VoiceInputAction::ConfirmGeminiVoiceSetup { scope } => {
            h.state.voice_provider = VoiceProviderChoice::Gemini;
            h.state.gemini_usage_scope = Some(scope);
            h.state.gemini_disclosure_open = false;
        }
        VoiceInputAction::StartGoogleApiKeySetup { .. } => {}
    }
}

fn local_ready(model_id: &str, automatic: bool) -> ResolvedVoiceProvider {
    ResolvedVoiceProvider::Ready { provider: "local".into(), model_id: Some(model_id.into()), automatic }
}

fn cloud_ready(provider: &str) -> ResolvedVoiceProvider {
    ResolvedVoiceProvider::Ready { provider: provider.into(), model_id: None, automatic: false }
}

pub(crate) fn mount(state: VoiceInputSettingsState) -> Harness<Host> {
    let mut h = Harness::mount(Host { state, ..Host::default() }, view, VIEWPORT, false);
    h.settle();
    h
}

fn installed(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|s| (*s).to_owned()).collect()
}

/// `optionsOf`: open the named combobox and read its options.
fn options_of(h: &mut Harness<Host>, key: &str) -> Vec<String> {
    assert!(h.click(&format!("{key}-trigger")), "combobox {key}");
    h.settle();
    let labels = h
        .all_by_role("option")
        .into_iter()
        .map(|n| n.info.label.clone().or_else(|| n.info.text.clone()).unwrap_or_default())
        .collect();
    assert!(h.click(&format!("{key}-trigger")));
    h.settle();
    labels
}

/// `choose`: open the combobox and pick one option.
pub(crate) fn choose(h: &mut Harness<Host>, key: &str, label: &str) {
    assert!(h.click(&format!("{key}-trigger")), "combobox {key}");
    h.settle();
    let option = h.by_role("option", label).unwrap_or_else(|| panic!("option {label:?}"));
    let option_key = option.key().to_owned();
    assert!(h.click(&option_key));
    h.settle();
}

/// The shared `Select`: Escape and a click outside close the list and leave the choice alone; arrows
/// walk it and Return chooses.
#[test]
fn the_provider_list_takes_the_keys_and_closes_without_choosing() {
    const TRIGGER: &str = "voice-provider-trigger";
    let mut h = mount(VoiceInputSettingsState::default());
    let shown = |h: &Harness<Host>| h.all_by_role("option").len();
    h.focus(TRIGGER);
    h.press("Enter");
    h.settle();
    assert!(shown(&h) > 1);
    h.press("Escape");
    h.settle();
    assert_eq!(shown(&h), 0, "Escape closes it");
    assert_eq!(h.focused().as_deref(), Some(TRIGGER));

    assert!(h.click(TRIGGER));
    h.settle();
    h.click_at(VIEWPORT.0 - 4.0, VIEWPORT.1 - 4.0);
    h.settle();
    assert_eq!(shown(&h), 0, "a click outside closes it");
    assert!(h.state().actions.is_empty());

    assert!(h.click(TRIGGER));
    h.settle();
    h.press("ArrowDown");
    h.press("Enter");
    h.settle();
    assert_eq!(shown(&h), 0);
    assert_eq!(h.state().actions.len(), 1, "{:?}", h.state().actions);
}

/// Choosing the provider already in use says nothing, so its saved model stays.
#[test]
fn choosing_the_current_provider_again_saves_nothing() {
    let mut h = mount(VoiceInputSettingsState { voice_provider: VoiceProviderChoice::OpenAi, ..Default::default() });
    choose(&mut h, "voice-provider", "Online · OpenAI");
    assert!(h.all_by_role("option").is_empty());
    assert!(h.state().actions.is_empty(), "{:?}", h.state().actions);
}

/// ts: Automatic shows which provider dictation is using
#[test]
fn automatic_shows_which_provider_dictation_is_using() {
    let h = mount(VoiceInputSettingsState {
        resolution: local_ready("parakeet-v3", true),
        installed_local_models: installed(&["parakeet-v3"]),
        ..Default::default()
    });
    let trigger = h.by_key("voice-provider-trigger").expect("Voice provider combobox");
    let name =
        format!("{} {}", trigger.info.label.clone().unwrap_or_default(), trigger.info.text.clone().unwrap_or_default());
    assert!(
        name.contains("Automatic")
            || h.by_role("combobox", "Voice provider").is_some_and(|_| has_text(&h, "Automatic"))
    );
    assert!(has_text(&h, "Automatic — using On-device (Parakeet TDT 0.6B v3)"));
}

/// ts: a language the active model can't hear explains the fallback
#[test]
fn a_language_the_active_model_cant_hear_explains_the_fallback() {
    let h = mount(VoiceInputSettingsState {
        voice_provider: VoiceProviderChoice::Local,
        local_voice_model: Some("parakeet-v2".into()),
        voice_language: Some("de".into()),
        resolution: local_ready("parakeet-v2", false),
        installed_local_models: installed(&["parakeet-v2"]),
        ..Default::default()
    });
    assert!(has_text(&h, "Parakeet TDT 0.6B v2 doesn't support German. Using English."));
}

/// ts: the language list is Automatic then the active model's languages
#[test]
fn the_language_list_is_automatic_then_the_active_models_languages() {
    let mut h = mount(VoiceInputSettingsState {
        local_voice_model: Some("canary-180m-flash".into()),
        resolution: local_ready("canary-180m-flash", true),
        installed_local_models: installed(&["canary-180m-flash"]),
        ..Default::default()
    });
    assert!(has_text(&h, "Automatic — using On-device (Canary 180M Flash)"));
    assert_eq!(options_of(&mut h, "voice-language"), ["Automatic", "English", "German", "Spanish", "French"]);
}

/// ts: a supported language choice has no fallback notice
#[test]
fn a_supported_language_choice_has_no_fallback_notice() {
    let h = mount(VoiceInputSettingsState {
        local_voice_model: Some("canary-180m-flash".into()),
        voice_language: Some("de".into()),
        resolution: local_ready("canary-180m-flash", true),
        installed_local_models: installed(&["canary-180m-flash"]),
        ..Default::default()
    });
    assert!(has_text(&h, "Automatic — using On-device (Canary 180M Flash)"));
    assert!(!has_text(&h, "doesn't support"));
}

/// ts: cloud transcription offers the common cloud languages
#[test]
fn cloud_transcription_offers_the_common_cloud_languages() {
    let mut h = mount(VoiceInputSettingsState {
        voice_provider: VoiceProviderChoice::OpenAi,
        resolution: cloud_ready("openai"),
        ..Default::default()
    });
    let options = options_of(&mut h, "voice-language");
    assert_eq!(options[0], "Automatic");
    for language in ["English", "German", "Japanese", "Chinese", "Ukrainian"] {
        assert!(options.iter().any(|o| o == language), "{language}");
    }
    // On-device-only languages are not offered for cloud transcription.
    assert!(!options.iter().any(|o| o == "Cantonese"));
}

/// ts: the cloud Model picker is named by its row and offers the provider's models
#[test]
fn the_cloud_model_picker_is_named_by_its_row_and_offers_the_providers_models() {
    let mut h = mount(VoiceInputSettingsState {
        voice_provider: VoiceProviderChoice::OpenAi,
        resolution: cloud_ready("openai"),
        ..Default::default()
    });
    assert!(h.by_role("combobox", "Model").is_some() || h.by_key("voice-cloud-model-trigger").is_some());
    assert_eq!(options_of(&mut h, "voice-cloud-model"), ["Whisper", "GPT-4o Transcribe", "GPT-4o mini Transcribe"]);
}

/// ts: Translate to English appears only for a model that can translate
#[test]
fn translate_to_english_appears_only_for_a_model_that_can_translate() {
    let h = mount(VoiceInputSettingsState {
        local_voice_model: Some("parakeet-v3".into()),
        resolution: local_ready("parakeet-v3", true),
        installed_local_models: installed(&["parakeet-v3", "canary-180m-flash"]),
        ..Default::default()
    });
    assert!(has_text(&h, "Automatic — using On-device (Parakeet TDT 0.6B v3)"));
    assert!(h.by_key("switch-translate-english").is_none());
}

/// ts: Automatic on a model that can't detect the language says it uses English
#[test]
fn automatic_on_a_model_that_cant_detect_the_language_says_it_uses_english() {
    let h = mount(VoiceInputSettingsState {
        local_voice_model: Some("canary-180m-flash".into()),
        resolution: local_ready("canary-180m-flash", true),
        installed_local_models: installed(&["canary-180m-flash"]),
        ..Default::default()
    });
    assert!(has_text(
        &h,
        "Canary 180M Flash can't detect the language, so Automatic uses English. Choose the language you speak."
    ));
    assert!(!has_text(&h, "Automatic lets Canary 180M Flash decide"));
}

/// ts: Automatic on a model that detects the language lets the model decide
#[test]
fn automatic_on_a_model_that_detects_the_language_lets_the_model_decide() {
    let h = mount(VoiceInputSettingsState {
        local_voice_model: Some("parakeet-v3".into()),
        resolution: local_ready("parakeet-v3", true),
        installed_local_models: installed(&["parakeet-v3"]),
        ..Default::default()
    });
    assert!(has_text(&h, "Automatic lets Parakeet TDT 0.6B v3 decide"));
    assert!(!has_text(&h, "can't detect the language"));
}

/// ts: Translate to English is unavailable until a non-English source language is chosen
#[test]
fn translate_to_english_is_unavailable_until_a_non_english_source_language_is_chosen() {
    let canary = |language: Option<&str>| VoiceInputSettingsState {
        local_voice_model: Some("canary-180m-flash".into()),
        voice_language: language.map(str::to_owned),
        resolution: local_ready("canary-180m-flash", true),
        installed_local_models: installed(&["canary-180m-flash"]),
        ..Default::default()
    };
    let automatic = mount(canary(None));
    assert!(automatic.by_key("switch-translate-english").is_some());
    assert!(is_disabled(&automatic, "switch-translate-english"));
    assert!(has_text(&automatic, "Choose a language other than English to translate."));

    let english = mount(canary(Some("en")));
    assert!(is_disabled(&english, "switch-translate-english"));

    let german = mount(canary(Some("de")));
    assert!(!is_disabled(&german, "switch-translate-english"));
    assert!(!has_text(&german, "Choose a language other than English to translate."));
}

/// ts: turning on Translate to English saves the preference
#[test]
fn turning_on_translate_to_english_saves_the_preference() {
    let mut h = mount(VoiceInputSettingsState {
        local_voice_model: Some("canary-180m-flash".into()),
        voice_language: Some("de".into()),
        resolution: local_ready("canary-180m-flash", true),
        installed_local_models: installed(&["canary-180m-flash"]),
        ..Default::default()
    });
    assert!(!is_checked(&h, "switch-translate-english"));
    assert!(h.click("switch-translate-english"));
    h.settle();
    assert_eq!(h.state().actions, [VoiceInputAction::SetTranslateToEnglish(true)]);
    assert!(is_checked(&h, "switch-translate-english"), "the saved preference reads back on");
}

/// ts: choosing Gemini waits for the privacy disclosure before switching voice
#[test]
fn choosing_gemini_waits_for_the_privacy_disclosure_before_switching_voice() {
    let mut h = mount(VoiceInputSettingsState {
        resolution: local_ready("parakeet-v3", true),
        installed_local_models: installed(&["parakeet-v3"]),
        google_has_key: true,
        ..Default::default()
    });
    choose(&mut h, "voice-provider", "Online · Google Gemini");
    assert!(h.by_role("dialog", "Use Google Gemini for voice?").is_some());
    assert!(h.state().actions.is_empty());
    assert!(h.click("gemini-disclosure-confirm"));
    h.settle();
    assert_eq!(
        h.state().actions,
        // `defaultGeminiUsageScope(undefined, true)`: a key saved before scopes keeps its models.
        [VoiceInputAction::ConfirmGeminiVoiceSetup { scope: "models_and_transcription".into() }],
        "setGeminiVoiceSetup, and no plain settings patch"
    );
}

/// ts: choosing the language saves the spoken-language preference
#[test]
fn choosing_the_language_saves_the_spoken_language_preference() {
    let mut h = mount(VoiceInputSettingsState {
        resolution: local_ready("canary-180m-flash", true),
        installed_local_models: installed(&["canary-180m-flash"]),
        ..Default::default()
    });
    choose(&mut h, "voice-language", "German");
    assert_eq!(h.state().actions, [VoiceInputAction::SetLanguage("de".into())]);
}

/// ts: Gemini voice keeps its privacy and access choice reachable
#[test]
fn gemini_voice_keeps_its_privacy_and_access_choice_reachable() {
    let mut h = mount(VoiceInputSettingsState {
        voice_provider: VoiceProviderChoice::Gemini,
        gemini_usage_scope: Some("transcription_only".into()),
        resolution: cloud_ready("gemini"),
        google_has_key: true,
        ..Default::default()
    });
    assert!(has_text(&h, "Transcription only"));
    let button = h.by_role("button", "Privacy & access").expect("Privacy & access").key().to_owned();
    assert!(h.click(&button));
    h.settle();
    assert!(h.by_role("dialog", "Use Google Gemini for voice?").is_some());
}

/// ts: with nothing set up, Automatic points at fixes on this page
#[test]
fn with_nothing_set_up_automatic_points_at_fixes_on_this_page() {
    let h = mount(VoiceInputSettingsState {
        resolution: ResolvedVoiceProvider::NeedsSetup { reason: "no-provider".into() },
        ..Default::default()
    });
    assert!(has_text(&h, "No voice provider yet. Download an on-device model below or add an OpenAI or Gemini key."));
    assert!(!has_text(&h, "in Settings → Voice & Speech → Voice"));
}

/// ts: a provider change that fails to save tells the user
#[test]
fn a_provider_change_that_fails_to_save_tells_the_user() {
    let local = if cfg!(target_os = "macos") { "On this Mac · Private" } else { "On this computer · Private" };
    for option in [local, "Automatic", "Online · OpenAI"] {
        let start = if option == "Automatic" { VoiceProviderChoice::Local } else { VoiceProviderChoice::Auto };
        let mut h = Harness::mount(
            Host {
                state: VoiceInputSettingsState {
                    voice_provider: start,
                    resolution: local_ready("parakeet-v3", option != "Automatic"),
                    installed_local_models: installed(&["parakeet-v3"]),
                    ..Default::default()
                },
                fail_save: true,
                ..Host::default()
            },
            view,
            (900.0, 1400.0),
            false,
        );
        h.settle();
        choose(&mut h, "voice-provider", option);
        assert!(has_text(&h, "Aiden couldn’t change where your voice is processed."), "{option}");
    }
}

/// rust-only: the page's half of "Gemini without a key collects one, then saves voice without
/// needing a chat model" (the `/// ts:` port is the desktop e2e `voice_settings_gemini_setup`,
/// where Google's setup dialog and the save after its key live): Continue asks the host for
/// Google's key setup and saves nothing yet.
#[test]
fn gemini_without_a_key_starts_google_key_setup_before_saving_voice() {
    let mut h = mount(VoiceInputSettingsState {
        resolution: ResolvedVoiceProvider::NeedsSetup { reason: "no-provider".into() },
        google_has_key: false,
        ..Default::default()
    });
    choose(&mut h, "voice-provider", "Online · Google Gemini");
    assert!(h.by_role("dialog", "Use Google Gemini for voice?").is_some());
    assert!(h.click("gemini-disclosure-confirm"));
    h.settle();
    assert_eq!(
        h.state().actions,
        [VoiceInputAction::StartGoogleApiKeySetup { scope: "transcription_only".into() }],
        "key setup starts first; setGeminiVoiceSetup waits for the key"
    );
}

/// rust-only: VoiceSettings folds Vocabulary behind a SettingsDisclosure with saved counts and keeps Custom words InfoHint
#[test]
fn voice_settings_folds_vocabulary_behind_saved_counts_and_keeps_the_custom_words_hint() {
    use aiden_feature_voice::{VoiceSaveBanners, VoiceSpeechPageState, voice_speech_page_view};
    fn page(s: &VoiceSpeechPageState, _: &mut Cx<VoiceSpeechPageState>) -> El {
        let (p, t) = test_look();
        voice_speech_page_view(
            s,
            |s: &mut VoiceSpeechPageState| s,
            |_: &mut VoiceSpeechPageState, _| {},
            VoiceSaveBanners::default(),
            &crate::motion(),
            &p,
            &t,
        )
    }
    let mut h = Harness::mount(VoiceSpeechPageState::default(), page, (900.0, 2400.0), false);
    h.settle();
    assert!(has_text(&h, "0 custom words · 0 replacements"));
    assert!(!crate::fold_open(&h, "dictation-vocabulary-group"));
    assert!(h.click("dictation-vocabulary-group"));
    h.settle();
    assert!(crate::fold_open(&h, "dictation-vocabulary-group"));
    assert!(h.by_role("button", "About custom words").is_some());

    h.update(|s, _| {
        s.vocabulary.terms = vec!["Kubernetes".into()];
        s.dictionary.entries = [("aiden", "Aiden"), ("k8s", "Kubernetes")]
            .map(|(from, to)| aiden_voice::dictionary::DictationDictionaryEntry { from: from.into(), to: to.into() })
            .to_vec();
    });
    h.settle();
    assert!(has_text(&h, "1 custom word · 2 replacements"));
}
