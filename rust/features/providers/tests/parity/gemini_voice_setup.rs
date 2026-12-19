//! port-of: renderer/components/settings/gemini-voice-setup.test.tsx
//!
//! The TS file greps the dialog's and the page's source; here the page is used. The voice page's
//! half is in `aiden-feature-voice`.

use aiden_feature_providers::dialogs::{BUILTIN_DIALOG, BUILTIN_KEY_INPUT};
use aiden_feature_providers::fake::{FakeProvidersHost, FakeToast, builtin};
use aiden_feature_providers::gemini_access::{GEMINI_ACCESS_DIALOG, GEMINI_ACCESS_KEY};
use aiden_feature_providers::{ProvidersReply, ProvidersRequest};
use aiden_rune_test::Harness;

use crate::{click, has_text, mount};

const DIALOG: &str = "Set up Google Gemini access?";

fn page(has_key: bool, scope: Option<&str>) -> Harness<FakeProvidersHost> {
    let mut google = builtin("google", "Google", &["gemini-pro"], has_key);
    google.can_logout = Some(true);
    let openrouter = builtin("openrouter", "OpenRouter", &["some/model"], true);
    let mut host = FakeProvidersHost::with_providers(vec![google, openrouter]);
    host.gemini_scope = scope.map(str::to_owned);
    mount(host)
}

fn pick(h: &mut Harness<FakeProvidersHost>, title: &str) {
    let radios = h.all_by_role("radio");
    let radio = radios.iter().find(|r| r.name().is_some_and(|name| name.starts_with(title))).expect("the choice");
    h.click_node(radio);
    h.settle();
}

/// ts: Providers routes Google through the same purpose dialog and voice-only auth readiness
#[test]
fn providers_routes_google_through_the_same_purpose_dialog_and_voice_only_auth_readiness() {
    // Every other provider opens its own setup.
    let mut h = page(true, Some("transcription_only"));
    assert!(has_text(&h, "Transcription only · chat models hidden"));
    click(&mut h, "provider-manage-openrouter");
    assert!(h.by_key(GEMINI_ACCESS_DIALOG).is_none() && h.by_key(BUILTIN_DIALOG).is_some());

    // Google asks for its access, and saving it changes no voice provider.
    let mut h = page(true, Some("transcription_only"));
    click(&mut h, "provider-manage-google");
    assert!(h.by_role("dialog", DIALOG).is_some());
    assert!(h.by_key(BUILTIN_DIALOG).is_none());
    assert!(has_text(&h, "without changing your current Voice provider"));
    assert!(has_text(&h, "A Google API key is configured."));
    // The model list shows with the chat models, whatever the saved policy hides.
    assert!(h.by_key("model-visibility-hide-all-google").is_none());
    pick(&mut h, "Models + transcription");
    assert!(h.by_key("model-visibility-hide-all-google").is_some());
    let save = h.by_role("button", "Save Gemini access").expect("the confirm button");
    h.click_node(&save);
    h.settle();
    assert_eq!(h.state().gemini_scope.as_deref(), Some("models_and_transcription"));
    assert!(h.state().requests.is_empty(), "only the access is saved: {:?}", h.state().requests);
    assert!(h.by_role("dialog", DIALOG).is_none());
    assert!(h.state().toasts.contains(&FakeToast::Success("Gemini access updated.".to_owned())));

    // "Update API key" goes on to the key.
    click(&mut h, "provider-manage-google");
    h.focus(GEMINI_ACCESS_KEY);
    h.press("Enter");
    h.settle();
    assert!(h.by_role("dialog", DIALOG).is_none() && h.by_key(BUILTIN_DIALOG).is_some());

    // Without a key the choice waits for it, and a key with no chat model is enough.
    let mut h = page(false, None);
    click(&mut h, "provider-manage-google");
    assert!(has_text(&h, "A Google API key is required next."));
    let next = h.by_role("button", "Continue to API key").expect("the confirm button");
    h.click_node(&next);
    h.settle();
    assert!(h.by_key(BUILTIN_DIALOG).is_some());
    assert_eq!(h.state().gemini_scope, None, "nothing is saved before the key");
    if h.by_key(BUILTIN_KEY_INPUT).is_none() {
        click(&mut h, "builtin-provider-start");
    }
    h.focus(BUILTIN_KEY_INPUT);
    h.type_text("AIza-test");
    h.settle();
    click(&mut h, &format!("{BUILTIN_DIALOG}-confirm"));
    assert!(
        matches!(&h.state().requests.last().expect("the key is sent").1, ProvidersRequest::SetBuiltinKey { provider_id, .. } if provider_id == "google"),
        "{:?}",
        h.state().requests
    );
    let saved = builtin("google", "Google", &[], true);
    h.update(move |s, tx| s.respond(ProvidersReply::Provider(Ok(saved.clone())), tx));
    h.settle();
    assert_eq!(h.state().gemini_scope.as_deref(), Some("transcription_only"));
    assert!(h.by_key(BUILTIN_DIALOG).is_none());
    assert!(h.state().toasts.contains(&FakeToast::Success("Google is configured.".to_owned())));
}
