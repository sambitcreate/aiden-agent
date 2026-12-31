//! port-of: renderer/components/onboarding-flow.test.tsx
//!
//! What setup's ChatGPT card says before a sign-in, and when one can start.

use aiden_feature_onboarding::ProvidersState;
use aiden_feature_onboarding::fake::{FakeCall, FakeOnboardingHost};
use aiden_feature_onboarding::view::CHATGPT_SIGN_IN_KEY;
use aiden_json::json;
use aiden_provider_prefs::types::Provider;

use super::pi_provider_display::{host, openai};
use super::{mount, texts};

const DISCLOSURE: &str = "Connect your ChatGPT subscription. Sign-in shares a random installation ID with OpenAI, never your chats or workspace details.";

fn signed_out(can_login: Option<bool>) -> FakeOnboardingHost {
    let methods = can_login.map(|can| json!([{ "type": "oauth", "label": "Account", "canLogin": can }]));
    host(vec![Provider { has_key: false, auth_methods: methods, ..openai() }], None)
}

/// ts: OpenAI onboarding discloses login identity and waits for an available auth method
#[test]
fn openai_onboarding_discloses_login_identity_and_waits_for_an_available_auth_method() {
    let mut saving = signed_out(Some(true));
    saving.ui.saving = true;
    let mut nothing_listed = signed_out(None);
    nothing_listed.providers = ProvidersState::Ready(Vec::new());
    for (waits, blocked) in [
        ("no method", signed_out(None)),
        ("a method that cannot sign in", signed_out(Some(false))),
        ("no OpenAI", nothing_listed),
        ("saving", saving),
    ] {
        let mut h = mount(blocked);
        assert!(texts(&h).iter().any(|text| text == DISCLOSURE), "{waits}");
        assert!(h.by_role("button", "Sign in with OpenAI").is_some(), "{waits}");
        h.click(CHATGPT_SIGN_IN_KEY);
        h.settle();
        assert!(h.state().calls.is_empty(), "{waits}: {:?}", h.state().calls);
    }

    let mut h = mount(signed_out(Some(true)));
    assert!(texts(&h).iter().any(|text| text == DISCLOSURE));
    assert!(h.state().calls.is_empty(), "drawing the step never starts a sign-in");
    assert!(!texts(&h).iter().any(|text| text.starts_with("Connected and ready")));
    assert!(h.click(CHATGPT_SIGN_IN_KEY));
    h.settle();
    let started = FakeCall::StartBuiltinOAuth { provider_id: "openai".to_owned(), method_type: "oauth".to_owned() };
    assert_eq!(h.state().calls, [started]);
    // What it shares stays on screen while the sign-in runs, and it cannot be started twice.
    assert!(texts(&h).iter().any(|text| text == DISCLOSURE));
    h.click(CHATGPT_SIGN_IN_KEY);
    h.settle();
    assert_eq!(h.state().calls.len(), 1);
}
