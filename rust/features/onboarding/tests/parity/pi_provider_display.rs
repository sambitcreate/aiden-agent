//! port-of: renderer/lib/pi-provider-display.test.ts
//!
//! Which connection setup's ChatGPT card goes on with.

use aiden_feature_onboarding::fake::{FakeCall, FakeOnboardingHost};
use aiden_feature_onboarding::machine::chatgpt_ready_provider;
use aiden_feature_onboarding::view::NEXT_KEY;
use aiden_feature_onboarding::{OnboardingProviderChoice, ProvidersState};
use aiden_json::{Value, json};
use aiden_provider_prefs::types::Provider;

use super::{mount, texts};

pub(crate) fn openai() -> Provider {
    Provider {
        id: "openai".to_owned(),
        label: "OpenAI".to_owned(),
        is_builtin: Some(true),
        needs_key: true,
        has_key: true,
        models: vec!["current".to_owned(), "preferred".to_owned()],
        default_model: Some("preferred".to_owned()),
        ..Provider::default()
    }
}

/// The ChatGPT / Codex sign-in of an older version. The list has it only while it works.
fn legacy() -> Provider {
    Provider {
        id: "openai-codex".to_owned(),
        label: "ChatGPT / Codex".to_owned(),
        models: vec!["legacy".to_owned()],
        default_model: None,
        ..openai()
    }
}

/// The step with `providers`, whose chat models are found as the app finds them.
pub(crate) fn host(providers: Vec<Provider>, hidden: Option<&Value>) -> FakeOnboardingHost {
    let mut host = FakeOnboardingHost::new();
    host.ui.index = 1;
    host.ui.provider_choice = Some(OnboardingProviderChoice::OpenAiSignIn);
    host.chat_models = providers
        .iter()
        .filter_map(|provider| {
            let model = aiden_feature_providers::available_chat_model(provider, hidden, None)?;
            Some((provider.id.clone(), model.to_owned()))
        })
        .collect();
    host.providers = ProvidersState::Ready(providers);
    host
}

fn selection(providers: Vec<Provider>, hidden: Option<Value>) -> Option<(String, String)> {
    chatgpt_ready_provider(&host(providers, hidden.as_ref())).map(|(provider, model)| (provider.id, model))
}

fn pair(provider: &str, model: &str) -> Option<(String, String)> {
    Some((provider.to_owned(), model.to_owned()))
}

/// ts: ChatGPT onboarding resumes current OpenAI without reconnecting or switching to legacy, and respects hidden models
#[test]
fn chatgpt_onboarding_resumes_current_openai_without_switching_to_legacy_and_respects_hidden_models() {
    let both = || vec![legacy(), openai()];
    assert_eq!(selection(vec![openai()], None), pair("openai", "preferred"));
    assert_eq!(selection(both(), None), pair("openai", "preferred"));
    let removed = Provider { default_model: Some("removed".to_owned()), ..openai() };
    assert_eq!(selection(vec![legacy(), removed], None), pair("openai", "current"));
    assert_eq!(selection(both(), Some(json!({ "openai": ["preferred"] }))), pair("openai", "current"));
    let all_hidden = json!({ "openai": ["current", "preferred"] });
    assert_eq!(selection(both(), Some(all_hidden)), pair("openai-codex", "legacy"));
    let signed_out = Provider { has_key: false, ..openai() };
    assert_eq!(selection(vec![legacy(), signed_out], None), pair("openai-codex", "legacy"));
    assert_eq!(selection(vec![Provider { models: Vec::new(), ..openai() }], None), None);
    // A sign-in that needs attention is not in the list.
    assert_eq!(selection(Vec::new(), None), None);
}

/// rust-only: going on from the card saves the OpenAI connection, not the older sign-in.
#[test]
fn going_on_with_both_sign_ins_saves_openai() {
    let mut h = mount(host(vec![legacy(), openai()], None));
    assert!(texts(&h).iter().any(|text| text == "Connected and ready (preferred)."));
    assert!(h.click(NEXT_KEY));
    h.settle();
    assert_eq!(h.state().ui.ready_provider_id.as_deref(), Some("openai"));
    assert!(h.state().calls.contains(&FakeCall::PersistModel("openai".to_owned(), "preferred".to_owned())));
}
