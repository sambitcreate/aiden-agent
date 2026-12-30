//! port-of: main/services/pi-provider-contract.test.ts
//!
//! The pinned release is the bundled `data/providers/*.json` copied from pi-ai 1.10.0 plus the
//! generated provider table (`catalog_generated.rs`); both come from
//! `rust/tools/ts-fixtures/providers/pi-catalog.mjs`. Streams are built, not sent: `build_request`
//! is the exact byte seam the transport writes. `createInitialSystemMessage(prompt, tools)` is the
//! leading transcript system message carrying the prompt and `toolsAdded`.

use aiden_json::{Object, Value};

use crate::support::json;
use aiden_pi_ai::api::{anthropic_messages, openai_completions, openai_responses};
use aiden_pi_ai::auth::oauth_to_auth;
use aiden_pi_ai::catalog::{
    PI_DEFAULT_MODEL_PER_PROVIDER, available_models, builtin_provider_ids, pi_default_model_for, pinned_model,
    pinned_models, provider,
};
use aiden_pi_ai::catalog_generated::provider_data;
use aiden_pi_ai::provider_env::ProviderEnv;
use aiden_pi_ai::{Context, Message, MessageContent, SimpleStreamOptions, SystemMessage, Tool, UserMessage};
use aiden_providers::pi_metadata::pi_model_metadata_for;
use aiden_providers::provider_list::builtin_provider_records;

/// `normalizeContext({ messages: [createInitialSystemMessage(prompt, [fixture_read]), user] })`.
fn context(prompt: &str) -> Context {
    Context {
        system_prompt: None,
        messages: vec![
            Message::System(SystemMessage {
                content: MessageContent::Text(prompt.to_owned()),
                sections: None,
                tools_added: Some(vec![Tool {
                    name: "fixture_read".to_owned(),
                    description: "Read fixture".to_owned(),
                    parameters: json(r#"{"type":"object","properties":{}}"#),
                    constrained_sampling: None,
                }]),
                tools_removed: None,
                timestamp: 0.0,
            }),
            Message::User(UserMessage { content: MessageContent::Text("Hello".to_owned()), timestamp: 1.0 }),
        ],
        tools: None,
    }
}

fn options(reasoning: Option<&str>) -> SimpleStreamOptions {
    SimpleStreamOptions {
        api_key: Some("offline-fixture".to_owned()),
        reasoning: reasoning.map(str::to_owned),
        ..SimpleStreamOptions::default()
    }
}

/// ts: the pinned Pi release exposes native OpenAI Codex OAuth
#[test]
fn the_pinned_pi_release_exposes_native_openai_codex_oauth() {
    let provider_ids = builtin_provider_ids();
    let mut unique = provider_ids.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), provider_ids.len());
    assert!(provider_ids.contains(&"typesafe"));
    assert!(provider_ids.contains(&"radius"));
    let missing_auth: Vec<&str> = provider_ids
        .iter()
        .filter(|id| {
            let provider = provider(id).expect("pinned provider");
            !provider.api_key_login && !provider.oauth_login
        })
        .copied()
        .collect();
    assert_eq!(
        missing_auth,
        Vec::<&str>::new(),
        "Every pinned built-in must retain an explicit stored-auth setup path for Bots."
    );
    // `models.getProviders()` is every provider with a registered model document.
    let registered: Vec<&str> = provider_ids.iter().copied().filter(|id| provider_data(id).is_some()).collect();
    assert_eq!(registered, provider_ids);

    let codex = provider("openai-codex").expect("openai-codex is pinned");
    assert_eq!(codex.id, "openai-codex");
    assert_eq!(codex.name, "OpenAI Codex");
    assert_eq!(codex.base_url, "https://chatgpt.com/backend-api");
    assert_eq!(codex.oauth_name, Some("OpenAI (ChatGPT Plus/Pro)"));
    assert!(codex.oauth_login);
    assert!(codex.oauth_refresh);
    let mut expected = Object::new();
    expected.insert("apiKey", Value::from("lazy-load-smoke"));
    assert_eq!(
        oauth_to_auth(&json(
            r#"{"type":"oauth","access":"lazy-load-smoke","refresh":"refresh-test","expires":2000000000000}"#
        )),
        Some(expected)
    );

    let codex_models = pinned_models("openai-codex");
    for id in ["gpt-6.1-sol", "gpt-6.2-sol", "gpt-6.2-astra", "gpt-5.6-sol"] {
        assert!(codex_models.iter().any(|model| model.id == id), "{id}");
    }
    assert!(codex_models.iter().all(|model| model.api == "openai-codex-responses"));
    assert!(available_models("openai-codex", false).is_empty());
}

/// ts: every provider without a saved model starts on a model the pinned Pi catalog serves
#[test]
fn every_provider_without_a_saved_model_starts_on_a_model_the_pinned_pi_catalog_serves() {
    // As in main: google-ai-ultra needs the app's own Google client, so Pi leaves it out of its
    // built-in providers. The default still names a model of its bundled list.
    let ultra = include_str!("../../../aiden-pi-ai/data/providers/google-ai-ultra.json");
    for (provider_id, model_id) in PI_DEFAULT_MODEL_PER_PROVIDER {
        if *provider_id == "google-ai-ultra" {
            assert!(provider(provider_id).is_none());
            assert!(
                json(ultra)
                    .get("google-interactions")
                    .and_then(|models| models.get(&format!("chat:{model_id}")))
                    .is_some()
            );
            continue;
        }
        assert!(provider(provider_id).is_some(), "{provider_id} is a pinned Pi provider");
        assert!(pinned_model(provider_id, model_id).is_some(), "{provider_id}/{model_id} is in the pinned catalog");
    }
    for provider_id in ["openai", "azure", "openai-codex"] {
        let ids: Vec<String> = pinned_models(provider_id).into_iter().map(|m| m.id).collect();
        assert_eq!(pi_default_model_for(provider_id, &ids).as_deref(), Some("gpt-6.2-sol"), "{provider_id}");
    }
    assert_eq!(
        pi_default_model_for("custom:local", &["first".to_owned(), "second".to_owned()]).as_deref(),
        Some("first")
    );
    assert_eq!(pi_default_model_for("openai", &[]), None);
}

/// ts: GPT-6.2 Astra and Sol never offer thinking off on OpenAI, Azure or Codex
#[test]
fn gpt_6_2_astra_and_sol_never_offer_thinking_off_on_openai_azure_or_codex() {
    for model_id in ["gpt-6.2-sol", "gpt-6.2-astra"] {
        for provider_id in ["openai", "azure"] {
            let model = pinned_model(provider_id, model_id).unwrap_or_else(|| panic!("{provider_id}/{model_id}"));
            let metadata = pi_model_metadata_for(provider_id, &model);
            assert_eq!(metadata.thinking_can_disable, Some(false), "{provider_id}/{model_id}");
            let levels = metadata.thinking_levels.unwrap_or_default();
            assert!(!levels.is_empty(), "{provider_id}/{model_id} offers thinking");
            assert!(!levels.contains(&"off"), "{provider_id}/{model_id}");
        }
        let codex = pinned_model("openai-codex", model_id).unwrap_or_else(|| panic!("openai-codex/{model_id}"));
        let codex_levels = aiden_providers::pi_metadata::codex_thinking_levels_for_model(&codex);
        assert!(!codex_levels.is_empty() && !codex_levels.contains(&"off"), "openai-codex/{model_id}");
    }
}

/// ts: pinned provider streams serialize transcript prompts for thinking and GPT Responses
#[test]
fn pinned_provider_streams_serialize_transcript_prompts_for_thinking_and_gpt_responses() {
    let cases = [
        ("anthropic", "claude-opus-5-5", "anthropic-messages"),
        ("openai", "gpt-6-sol", "openai-responses"),
        ("github-copilot", "gpt-6-sol", "openai-responses"),
    ];
    for (provider_id, model_id, api) in cases {
        let model = pinned_model(provider_id, model_id).unwrap_or_else(|| panic!("{provider_id} catalog fixture"));
        assert_eq!(model.api, api, "{provider_id}/{model_id}");
        let payload = match api {
            "anthropic-messages" => {
                let request = anthropic_messages::build_request(
                    &model,
                    &context("Follow the host policy"),
                    &options(Some("high")),
                )
                .unwrap();
                aiden_json::parse(&request.body).unwrap()
            }
            _ => {
                let request =
                    openai_responses::build_request(&model, &context("Follow the host policy"), &options(Some("high")))
                        .unwrap();
                aiden_json::parse(&request.body).unwrap()
            }
        };
        assert!(payload.is_object(), "{provider_id} built a request");
        let serialized = aiden_json::to_string(&payload);
        assert!(serialized.contains("Follow the host policy"), "{provider_id}");
        assert!(serialized.contains("fixture_read"), "{provider_id}");
    }
}

/// ts: unknown local OpenAI-compatible endpoints omit strict tool mode by default
#[test]
fn unknown_local_openai_compatible_endpoints_omit_strict_tool_mode_by_default() {
    let template = pinned_model("openai", "gpt-6-sol").expect("gpt-6-sol");
    let mut model = template;
    model.provider = "custom:local".to_owned();
    model.api = "openai-completions".to_owned();
    model.base_url = "http://127.0.0.1:1234/v1".to_owned();
    model.compat = None;
    let request = openai_completions::build_request(&model, &context("Local host policy"), &options(None)).unwrap();
    let payload = aiden_json::parse(&request.body).unwrap();
    let tools = payload.get("tools").and_then(Value::as_array).unwrap_or(&Vec::new()).clone();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].get("function").and_then(|f| f.get("strict")), None);
}

/// A key every protocol accepts: Codex reads the account from it.
const ACCOUNT_KEY: &str =
    "e30.eyJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF9hY2NvdW50X2lkIjoiYWNjb3VudCJ9fQ.signature";

/// What a sign-in or the environment says beside the key.
fn setting(name: &str) -> Option<String> {
    let known = ["AZURE_OPENAI_RESOURCE_NAME", "CLOUDFLARE_ACCOUNT_ID", "CLOUDFLARE_GATEWAY_ID"];
    known.contains(&name).then(|| "entered".to_owned())
}

/// Why nothing can answer for `model`, found by building a request for it.
fn cannot_answer(model: &aiden_pi_ai::Model) -> Option<String> {
    let env = ProviderEnv::of(&model.provider, None, &setting);
    let options = SimpleStreamOptions { api_key: Some(ACCOUNT_KEY.to_owned()), env, ..SimpleStreamOptions::default() };
    match aiden_pi_ai::transport::prepare(model, &context("Prompt"), &options, 0.0) {
        Err(refused) => Some(refused),
        Ok((request, _)) if !request.url.starts_with("https://") || request.url.contains('{') => {
            Some(format!("no address: {}", request.url))
        }
        Ok(_) => None,
    }
}

/// Rust-only: nobody is offered a model that this app cannot send to, whatever the bundled lists
/// name, and a provider that has none left is not offered at all.
#[test]
fn every_offered_model_of_the_bundled_lists_has_a_transport() {
    let offered = builtin_provider_records(&|_| true);
    let mut unreachable = std::collections::BTreeMap::<String, (usize, String)>::new();
    for record in &offered {
        let bundled = pinned_models(&record.id);
        for id in &record.models {
            let model = bundled.iter().find(|model| model.id == *id).expect("a bundled model");
            if let Some(reason) = cannot_answer(model) {
                unreachable.entry(record.id.clone()).or_insert((0, reason)).0 += 1;
            }
        }
    }
    assert!(unreachable.is_empty(), "offered without a transport: {unreachable:#?}");
    assert!(pinned_models("openai-codex").iter().all(|model| cannot_answer(model).is_none()));

    // Nothing that works is hidden, and only Concentrate reads its models from the account.
    for id in builtin_provider_ids().into_iter().filter(|id| *id != "openai-codex") {
        let working = pinned_models(id).into_iter().filter(|model| cannot_answer(model).is_none());
        let working: Vec<String> = working.map(|model| model.id).collect();
        let record = offered.iter().find(|record| record.id == id);
        assert_eq!(record.map_or(&[][..], |record| &record.models), working, "{id}");
        assert_eq!(record.is_some(), !working.is_empty(), "{id}");
    }
    let empty: Vec<&str> = offered.iter().filter(|one| one.models.is_empty()).map(|one| one.id.as_str()).collect();
    assert_eq!(empty, ["concentrate"]);
}
