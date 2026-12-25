//! Rust-only: a built-in provider's account sign-in in its setup dialog (`BuiltinProviderEditor`
//! in `builtin-provider-editor.tsx`): the choice of method, the questions a sign-in asks, and what
//! ends it.

use aiden_feature_providers::builtin_setup::{
    BUILTIN_AUTH_ANSWER, BUILTIN_DIALOG, BUILTIN_KEY_INPUT, deliver_builtin_auth_event, open_builtin_setup,
};
use aiden_feature_providers::codex::CodexChoice;
use aiden_feature_providers::fake::{FakeProvidersHost, builtin};
use aiden_feature_providers::{
    BuiltinAuthPrompt, BuiltinAuthQuestion, BuiltinAuthUiEvent, ProvidersReply, ProvidersRequest,
};
use aiden_json::json;
use aiden_provider_prefs::types::Provider;
use aiden_rune_test::Harness;

use crate::{a11y_field, click, dialog_open, has_text, mount};

type Dialog = Harness<FakeProvidersHost>;

fn anthropic(has_key: bool) -> Provider {
    let mut provider = builtin("anthropic", "Anthropic", &["claude"], has_key);
    provider.auth_methods = Some(json!([
        { "type": "api_key", "canLogin": true, "label": "Anthropic API key" },
        { "type": "oauth", "canLogin": true, "label": "Sign in with Claude" },
    ]));
    provider
}

fn set_up(method: Option<&'static str>) -> Dialog {
    let mut h = mount(FakeProvidersHost::with_providers(vec![anthropic(false)]));
    h.update(move |s, tx| open_builtin_setup(s, &anthropic(false), method, tx));
    h.settle();
    h
}

fn deliver(h: &mut Dialog, event: BuiltinAuthUiEvent) {
    h.update(move |s, tx| deliver_builtin_auth_event(s, event, tx));
    h.settle();
}

fn asks(h: &mut Dialog, question: BuiltinAuthQuestion, message: &str, placeholder: Option<&str>) {
    let prompt =
        BuiltinAuthPrompt { question, message: message.to_owned(), placeholder: placeholder.map(str::to_owned) };
    deliver(h, BuiltinAuthUiEvent::Prompt { provider_id: "anthropic".to_owned(), prompt });
}

fn press(h: &mut Dialog, name: &str) {
    let button = h.by_role("button", name).unwrap_or_else(|| panic!("no button {name}"));
    h.click_node(&button);
    h.settle();
}

fn disabled(h: &Dialog, name: &str) -> bool {
    h.by_role("button", name).unwrap_or_else(|| panic!("no button {name}")).info.disabled
}

fn answers(h: &Dialog) -> Vec<String> {
    let requests = h.state().requests.iter();
    requests
        .filter_map(|(_, request)| match request {
            ProvidersRequest::RespondBuiltinAuth { provider_id, value } if provider_id == "anthropic" => {
                Some(value.clone())
            }
            _ => None,
        })
        .collect()
}

#[test]
fn every_method_of_the_provider_is_offered_and_a_chosen_one_alone() {
    let mut h = set_up(None);
    assert!(h.by_role("button", "Anthropic API key").is_some());
    press(&mut h, "Sign in with Claude");
    assert!(matches!(
        h.state().last_request(),
        Some((_, ProvidersRequest::StartBuiltinAuth { provider_id, method }))
            if provider_id == "anthropic" && method == "oauth"
    ));
    assert!(has_text(&h, "Starting native provider setup…"));

    let h = set_up(Some("oauth"));
    assert!(h.by_role("button", "Anthropic API key").is_none());
    let mut h = set_up(Some("api_key"));
    assert!(has_text(&h, "Your provider bills API usage."));
    press(&mut h, "Anthropic API key");
    assert!(h.by_key(BUILTIN_KEY_INPUT).is_some());
}

#[test]
fn a_sign_in_asks_with_choices_text_and_secrets() {
    let mut h = set_up(Some("oauth"));
    press(&mut h, "Sign in with Claude");
    let option = |id: &str, label: &str| CodexChoice { id: id.to_owned(), label: label.to_owned(), description: None };
    let options = vec![option("browser", "Browser login"), option("copy_code", "Copy code login")];
    asks(&mut h, BuiltinAuthQuestion::Select(options), "Select a method:", None);
    assert!(h.by_role("group", "Select a method:").is_some());
    assert!(h.by_role("button", "Continue").is_none(), "a choice answers by itself");
    press(&mut h, "Copy code login");
    assert_eq!(answers(&h), ["copy_code"]);
    assert!(has_text(&h, "Continuing native provider setup…"));
    assert!(h.by_role("group", "Select a method:").is_none());

    // A blank answer is one only where the question says so.
    asks(&mut h, BuiltinAuthQuestion::Text, "Company domain (blank for github.com)", Some("company.ghe.com"));
    assert_eq!(a11y_field(&h, BUILTIN_AUTH_ANSWER, "placeholder").as_deref(), Some("company.ghe.com"));
    press(&mut h, "Continue");
    assert_eq!(answers(&h), ["copy_code", ""]);

    asks(&mut h, BuiltinAuthQuestion::Secret, "Paste the token", None);
    assert!(disabled(&h, "Continue"));
    h.update(|s, _| s.ui.builtin.as_mut().unwrap().auth_answer.text = " secret-token ".to_owned());
    h.settle();
    assert!(!has_text(&h, "secret-token"), "a secret is not shown");
    press(&mut h, "Continue");
    assert_eq!(answers(&h), ["copy_code", "", "secret-token"]);
}

#[test]
fn the_page_stays_reachable_while_its_code_can_be_pasted() {
    let mut h = set_up(Some("oauth"));
    press(&mut h, "Sign in with Claude");
    let (provider_id, url) = ("anthropic".to_owned(), "https://claude.ai/oauth/authorize".to_owned());
    let instructions = "Complete login in your browser.".to_owned();
    deliver(&mut h, BuiltinAuthUiEvent::AuthUrl { provider_id, url, instructions });
    assert!(has_text(&h, "Complete login in your browser."));
    asks(&mut h, BuiltinAuthQuestion::ManualCode, "Paste the code:", Some("code#state"));
    assert!(h.by_role("button", "Open sign-in page").is_some());
    assert!(h.by_key(BUILTIN_AUTH_ANSWER).is_some());

    // Another provider's event is not this dialog's.
    let other = BuiltinAuthUiEvent::Progress { provider_id: "xai".to_owned(), message: "Not mine".to_owned() };
    deliver(&mut h, other);
    assert!(!has_text(&h, "Not mine"));
}

#[test]
fn a_failed_sign_in_can_be_tried_again_and_a_stored_one_closes_the_setup() {
    let mut h = set_up(Some("oauth"));
    press(&mut h, "Sign in with Claude");
    h.update(|s, tx| s.respond(ProvidersReply::Provider(Err("Anthropic refused the sign-in.".to_owned())), tx));
    h.settle();
    assert!(has_text(&h, "Anthropic refused the sign-in."));
    assert!(!disabled(&h, "Sign in with Claude"));

    press(&mut h, "Sign in with Claude");
    assert!(!has_text(&h, "Anthropic refused the sign-in."));
    h.update(|s, tx| {
        let warning = Some("Signed in, but the model list could not be refreshed.".to_owned());
        s.respond(ProvidersReply::KeyStored { provider: anthropic(true), catalog_warning: warning }, tx);
    });
    h.settle();
    assert!(!dialog_open(&h));
    assert_eq!(h.state().count(|request| matches!(request, ProvidersRequest::CancelBuiltinAuth { .. })), 0);
}

#[test]
fn closing_the_setup_cancels_the_sign_in() {
    let mut h = set_up(Some("oauth"));
    click(&mut h, &format!("{BUILTIN_DIALOG}-cancel"));
    assert_eq!(h.state().count(|request| matches!(request, ProvidersRequest::CancelBuiltinAuth { .. })), 0);

    let mut h = set_up(Some("oauth"));
    press(&mut h, "Sign in with Claude");
    click(&mut h, &format!("{BUILTIN_DIALOG}-cancel"));
    assert!(!dialog_open(&h));
    assert!(matches!(
        h.state().last_request(),
        Some((_, ProvidersRequest::CancelBuiltinAuth { provider_id })) if provider_id == "anthropic"
    ));
}
