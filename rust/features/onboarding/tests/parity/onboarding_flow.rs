//! port-of: renderer/components/onboarding-flow.test.tsx

use std::collections::BTreeMap;

use aiden_core::Platform;
use aiden_feature_onboarding::fake::FakeOnboardingHost;
use aiden_feature_onboarding::machine::{self, SCROLL_KEY, Step, heading_key};
use aiden_feature_onboarding::provider::{
    DiscoveryResult, FeatureCapabilities, FeatureDescription, LocalRuntime, OnboardingFeature,
    discovered_default_model, local_provider_draft, visible_onboarding_features,
};
use aiden_feature_onboarding::view::{FOOTER_KEY, NEXT_KEY, OTHER_KEY, PANEL_KEY, TTS_PRIVACY_KEY, panel_size};
use aiden_provider_prefs::types::{Provider, ProviderModelMetadata};
use pretty_assertions::assert_eq;

use crate::{mount, texts};

/// ts: local onboarding reuses canonical intent and never applies another choice's hidden URL
#[test]
fn local_onboarding_reuses_canonical_intent_and_never_applies_another_choices_hidden_url() {
    let mut metadata = BTreeMap::new();
    metadata.insert(
        "kept-model".to_owned(),
        ProviderModelMetadata { source: "provider".to_owned(), reasoning: Some(true), ..Default::default() },
    );
    let existing = Provider {
        id: "custom:lmstudio".to_owned(),
        kind: "anthropic".to_owned(),
        label: "Studio over Tailnet".to_owned(),
        base_url: "https://studio.example.ts.net/custom-api".to_owned(),
        models: vec!["kept-model".to_owned()],
        model_metadata: Some(metadata),
        default_model: Some("kept-model".to_owned()),
        needs_key: true,
        deployment: Some("hosted".to_owned()),
        is_preset: Some(false),
        is_builtin: Some(false),
        has_key: true,
        legacy_ids: Some(vec!["old-studio".to_owned()]),
        ..Provider::default()
    };

    let expected = Provider { has_key: false, legacy_ids: None, auth_methods: None, ..existing.clone() };
    assert_eq!(local_provider_draft(LocalRuntime::LmStudio, std::slice::from_ref(&existing)), expected);
    assert_eq!(local_provider_draft(LocalRuntime::Ollama, &[]).base_url, "http://127.0.0.1:11434/v1");
    assert_eq!(local_provider_draft(LocalRuntime::LmStudio, &[]).id, "custom:lmstudio");
    assert_eq!(local_provider_draft(LocalRuntime::Ollama, &[]).id, "custom:ollama");
}

/// ts: local discovery preserves a still-usable default before transient recommendations
#[test]
fn local_discovery_preserves_a_still_usable_default_before_transient_recommendations() {
    let mut provider = local_provider_draft(LocalRuntime::LmStudio, &[]);
    provider.default_model = Some("already-selected".to_owned());
    let discovery = |models: &[&str]| DiscoveryResult {
        models: models.iter().map(|m| (*m).to_owned()).collect(),
        recommended_model: Some("recommended".to_owned()),
    };
    assert_eq!(
        discovered_default_model(&provider, &discovery(&["recommended", "already-selected"])).as_deref(),
        Some("already-selected")
    );
    provider.default_model = Some("gone".to_owned());
    assert_eq!(
        discovered_default_model(&provider, &discovery(&["recommended", "fallback"])).as_deref(),
        Some("recommended")
    );
}

/// ts: onboarding keeps navigation fixed while its content scrolls
#[test]
fn onboarding_keeps_navigation_fixed_while_its_content_scrolls() {
    // Behavioural form of the source grep: the panel is min(600, h−60) tall, only the content
    // area scrolls (the footer stays put), and each step change puts the content back at the top.
    let mut host = FakeOnboardingHost::new();
    host.viewport = (900.0, 520.0);
    host.ui.index = 2;
    host.ui.privacy_open = true;
    let mut h = mount(host);
    let panel = h.by_key(PANEL_KEY).expect("panel");
    assert_eq!(panel.info.rect[3], panel_size((900.0, 520.0)).1);
    assert_eq!(panel_size((1280.0, 900.0)), (860.0, 600.0));

    let footer_before = h.by_key(FOOTER_KEY).expect("footer").info.rect;
    let heading_before = h.by_key(&heading_key(Step::Tour)).expect("heading").info.rect;
    assert!(h.wheel(SCROLL_KEY, -400.0));
    h.settle();
    assert_eq!(h.by_key(FOOTER_KEY).expect("footer").info.rect, footer_before, "the footer never scrolls");
    let heading_scrolled = h.by_key(&heading_key(Step::Tour)).expect("heading").info.rect;
    assert!(heading_scrolled[1] < heading_before[1], "the content scrolls");

    // Moving to another step resets the scroll and focuses its heading.
    h.update(machine::back);
    h.settle();
    h.update(|s, tx| {
        s.ui.connected = Some(aiden_feature_onboarding::Connected {
            id: "openai".to_owned(),
            label: "OpenAI".to_owned(),
            model: "gpt-5".to_owned(),
        });
        machine::next(s, tx);
    });
    h.settle();
    assert_eq!(h.state().ui.index, 2);
    assert_eq!(h.by_key(&heading_key(Step::Tour)).expect("heading").info.rect, heading_before);
    assert!(h.focused().is_some_and(|k| k.ends_with(&heading_key(Step::Tour))));
}

/// ts: profile onboarding keeps Web Search default-on without a first-run toggle
#[test]
fn profile_onboarding_keeps_web_search_default_on_without_a_first_run_toggle() {
    // The profile step offers only the name: no Web Search switch or copy. (The gallery tile's
    // wording is part of the feature gallery, v0.2.)
    let h = mount(FakeOnboardingHost::new());
    assert!(h.by_key(&heading_key(Step::Profile)).is_some());
    assert!(h.all_by_role("switch").is_empty());
    assert!(!texts(&h).iter().any(|t| t.contains("Web Search")));
}

/// ts: provider onboarding explains separate opt-in and cloud speech privacy without network setup
#[test]
fn provider_onboarding_explains_separate_opt_in_and_cloud_speech_privacy_without_network_setup() {
    let mut host = FakeOnboardingHost::new();
    host.ui.index = 2;
    let mut h = mount(host);
    assert!(h.by_key(TTS_PRIVACY_KEY).is_none(), "the disclosure sits in a closed details box");
    assert!(h.click(&format!("{OTHER_KEY}-summary")));
    h.settle();
    let disclosure = h.by_key(TTS_PRIVACY_KEY).and_then(|n| n.info.text).expect("tts disclosure");
    for phrase in [
        "off by default",
        "Settings → Voice & Speech → Text to Speech",
        "response text to Google",
        "local-model replies",
        "charges may apply",
    ] {
        assert!(disclosure.contains(phrase), "{phrase}");
    }
    // `OnboardingHost` has no speech call at all, so this screen cannot start one.
    assert!(h.by_role("button", "Start using Aiden").is_some_and(|n| n.key().ends_with(NEXT_KEY)));
}

/// ts: platform feature filtering preserves classifier consent and unavailable-feature boundaries
#[test]
fn platform_feature_filtering_preserves_classifier_consent_and_unavailable_feature_boundaries() {
    let feature = |id: &str, description: &str| OnboardingFeature {
        id: id.to_owned(),
        description: FeatureDescription::Text(description.to_owned()),
    };
    let features = vec![
        feature("models", "Platform model choices"),
        feature("commands", "Use Command-K to open commands."),
        feature("computerUse", "Control the desktop."),
        feature("bots", "Configure a Bot."),
        feature("botComputers", "Give a Bot a computer."),
        feature("botWatches", "Watch a supported connector."),
        feature("botOpenWork", "Track accepted Bot tasks."),
        feature("botRoutineModels", "Choose a routine model."),
        feature("botPeers", "Approve named Bot pairs."),
    ];
    let caps = |platform, on| FeatureCapabilities {
        computer_use: on,
        bots: on,
        bot_computers: on,
        platform,
        design_mode: None,
        design_live: None,
        mcp_server: None,
        child_chats: None,
    };
    let linux = visible_onboarding_features(&features, &caps(Platform::Linux, false));
    assert_eq!(linux.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(), ["models", "commands"]);
    let consent = |d: &str| {
        let classifiers =
            d.find("classifiers").is_some_and(|i| d[i..].contains("approve sending it; provider charges"));
        let local = d
            .find("Enable local llama.cpp classification")
            .is_some_and(|i| d[i..].contains("Advanced panel under Model options"));
        classifiers && local
    };
    assert!(consent(&linux[0].description));
    assert!(!linux[0].description.contains("Apple"));
    assert!(linux[1].description.contains("Ctrl-K"));
    match &features[1].description {
        FeatureDescription::Text(t) => assert_eq!(t, "Use Command-K to open commands."),
        FeatureDescription::ForComputer(_) => unreachable!(),
    }
    let mac = visible_onboarding_features(&features, &caps(Platform::MacOs, true));
    assert_eq!(mac.len(), 9);
    assert!(mac[0].description.contains("Apple models"));
    assert!(consent(&mac[0].description));
}
