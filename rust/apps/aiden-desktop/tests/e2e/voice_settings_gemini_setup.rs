//! port-of: renderer/components/settings/voice-settings.test.tsx
//!
//! The voice-only Google key setup through the app path: Settings → Voice picks Gemini, the
//! disclosure hands off to Google's setup dialog (`BuiltinProviderEditor` with
//! `allowNoChatModel`), and once the key is stored the voice setup saves even though Google has
//! no chat model. As in the TS test, only the provider-auth boundary is stood in for: the key goes
//! straight into Pi's credential store and the setup's reply is delivered as
//! `providers:auth:done` would be (saving a real key refreshes Google's catalog over the network).

use aiden_desktop::providers::services::install_memory_keyring_for_test;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_providers::ProvidersReply;
use aiden_feature_settings::shell::CONTENT_KEY;
use aiden_json::Value;

fn reveal(app: &mut AppHarness, key: &str) {
    let Some(node) = app.h.by_key(key) else { return };
    let (_, y) = node.center();
    let (_, height) = app.options().viewport;
    if y > height - 160.0 || y < 60.0 {
        app.h.wheel(CONTENT_KEY, -(y - height / 2.0));
        app.pump();
    }
}

fn setting(app: &AppHarness, key: &str) -> Option<String> {
    let raw = app.state().services.settings.get_raw().unwrap_or_default();
    raw.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// ts: Gemini without a key collects one, then saves voice without needing a chat model
#[test]
fn gemini_without_a_key_collects_one_then_saves_voice_without_needing_a_chat_model() {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let google_id = aiden_shared::google_provider::GOOGLE_PROVIDER_ID;
    assert!(app.state().providers.list.iter().any(|p| p.id == google_id && !p.has_key), "Google starts without a key");
    app.click_button("Settings");
    app.click_button("Voice & Speech");
    app.wait_until("Voice & Speech page", |a| a.h.by_key("voice-speech-page").is_some());

    reveal(&mut app, "voice-provider-trigger");
    assert!(app.h.click("voice-provider-trigger"), "the Voice provider combobox");
    app.pump();
    app.click_role("option", "Online · Google Gemini");
    app.wait_until("the Gemini disclosure", |a| a.role("dialog", "Use Google Gemini for voice?").is_some());
    app.click_button("Continue to API key");

    app.wait_until("Google's setup dialog", |a| a.role("dialog", "Set up Google").is_some());
    assert!(app.h.click("builtin-provider-start"), "the dialog's API key method");
    app.pump();
    assert_ne!(setting(&app, "voiceProvider").as_deref(), Some("gemini"), "nothing saves before the key exists");

    // Pi stores the key; Google still has no chat models, which voice-only setup accepts.
    app.h.update(move |s, tx| {
        s.services.provider_services.store_pi_api_key(google_id, "fixture-google-key", false).expect("key stored");
        let mut google = s.providers.list.iter().find(|p| p.id == google_id).cloned().expect("the Google row");
        google.has_key = true;
        google.models = Vec::new();
        let pending = 9_001;
        s.providers_ui.builtin.as_mut().expect("Google's setup is open").pending = Some(pending);
        aiden_feature_providers::dialogs::deliver(s, pending, ProvidersReply::Provider(Ok(google)), tx);
    });
    app.wait_until("the Gemini voice setup is saved", |a| setting(a, "voiceProvider").as_deref() == Some("gemini"));
    assert_eq!(setting(&app, "geminiUsageScope").as_deref(), Some("transcription_only"));
    assert!(app.role("dialog", "Set up Google").is_none(), "the setup dialog closed");
    assert!(!app.has_text_containing("no usable chat model"));
}
