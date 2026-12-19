//! port-of: main/services/concentrate-provider.test.ts

use std::sync::{Arc, Mutex};

use aiden_core::EnvSnapshot;
use aiden_json::{Value, json, to_string, to_value};
use aiden_pi_ai::ModelCost;
use aiden_providers::concentrate_provider::{
    CONCENTRATE_BASE_URL, concentrate_provider, parse_concentrate_models, register_aiden_builtin_providers,
};
use aiden_providers::http::FetchResponse;
use aiden_providers::pi_catalog_refresh::PiModelsRegistry;
use aiden_providers::pi_remote_catalog::{
    CancelToken, CatalogProvider, Persist, Publication, RefreshModelsContext, api_key_credential,
};
use aiden_providers::provider_list::builtin_provider_records;

use crate::support::FakeFetch;

fn model_row(overrides: &[(&str, Value)]) -> Value {
    let mut row = json!({
        "id": "gpt-5.6-terra",
        "display_name": "GPT 5.6 Terra",
        "max_input_tokens": 1_050_000,
        "max_tokens": 128_000,
        "capabilities": {
            "image_input": { "supported": true },
            "thinking": { "supported": true },
            "effort": {
                "supported": true,
                "low": { "supported": true },
                "medium": { "supported": true },
                "high": { "supported": true },
                "xhigh": { "supported": true },
                "max": { "supported": true }
            }
        }
    });
    for (key, value) in overrides {
        row.as_object_mut().unwrap().insert(*key, value.clone());
    }
    row
}

fn catalog(rows: Vec<Value>) -> Value {
    json!({ "data": Value::Array(rows) })
}

fn env() -> EnvSnapshot {
    EnvSnapshot::default()
}

/// ts: Concentrate catalog parsing keeps executable identities and reviewed capabilities
#[test]
fn concentrate_catalog_parsing_keeps_executable_identities_and_reviewed_capabilities() {
    let models = parse_concentrate_models(&catalog(vec![
        model_row(&[("id", json!("text-only")), ("display_name", json!("Text only")), ("capabilities", json!({}))]),
        model_row(&[]),
        model_row(&[("display_name", json!("duplicate is ignored"))]),
        model_row(&[("id", Value::from("x".repeat(257)))]),
    ]))
    .unwrap();

    assert_eq!(models.iter().map(|model| model.id.as_str()).collect::<Vec<_>>(), ["gpt-5.6-terra", "text-only"]);
    assert_eq!(models[0].input, ["text", "image"]);
    assert_eq!(models[0].api, "openai-responses");
    assert_eq!(models[0].provider, "concentrate");
    assert_eq!(models[0].base_url, CONCENTRATE_BASE_URL);
    assert!(models[0].reasoning);
    assert_eq!(
        models[0].thinking_level_map.clone().map(Value::Object),
        Some(json!({
            "off": null, "minimal": null, "low": "low", "medium": "medium", "high": "high", "xhigh": "xhigh", "max": "max"
        }))
    );
    assert_eq!(models[0].context_window, 1_050_000.0);
    assert_eq!(models[0].max_tokens, 128_000.0);
    assert_eq!(models[0].cost, ModelCost::default());
    assert_eq!(models[1].input, ["text"]);
    assert!(!models[1].reasoning);
}

/// ts: Concentrate is an Aiden built-in with bounded dynamic refresh and no secret projection
#[test]
fn concentrate_is_an_aiden_built_in_with_bounded_dynamic_refresh_and_no_secret_projection() {
    let fetch = FakeFetch::new(|_| Ok(FetchResponse::json(200, &to_string(&catalog(vec![model_row(&[])])))));
    let provider = concentrate_provider(Arc::new(fetch.clone()), env());
    let writes: Mutex<Vec<String>> = Mutex::default();
    provider
        .refresh_models(RefreshModelsContext {
            credential: Some(api_key_credential("sk-cn-test-secret")),
            stored: None,
            publish: &|publication: Publication| {
                if let Persist::Entry(entry) = &publication.persist {
                    writes.lock().unwrap().push(to_string(&to_value(&entry.models).unwrap()));
                }
                if let Some(update) = publication.update {
                    update();
                }
                Ok(true)
            },
            allow_network: true,
            force: true,
            signal: CancelToken::new(),
        })
        .unwrap();

    let requests = fetch.requests.lock().unwrap();
    assert_eq!(requests[0].url, format!("{CONCENTRATE_BASE_URL}/models"));
    let authorization = requests[0].headers.iter().find(|(name, _)| name == "authorization").unwrap();
    assert_eq!(authorization.1, "Bearer sk-cn-test-secret");
    assert_eq!(requests[0].redirect, Some("error"));
    assert_eq!(provider.base_url(), CONCENTRATE_BASE_URL);
    assert_eq!(provider.auth().unwrap().api_key.unwrap().name, "Concentrate API key");
    assert_eq!(provider.models()[0].id, "gpt-5.6-terra");
    let writes = writes.lock().unwrap();
    assert_eq!(writes.len(), 1);
    assert!(!writes[0].contains("sk-cn-test-secret"));

    let registry = PiModelsRegistry::new();
    register_aiden_builtin_providers(&registry, Arc::new(fetch.clone()), &env());
    assert_eq!(registry.get_provider("concentrate").unwrap().base_url(), CONCENTRATE_BASE_URL);
    // `provider.name` is display data, which the provider list carries in Rust.
    let record = builtin_provider_records(&|_| false).into_iter().find(|p| p.id == "concentrate").unwrap();
    assert_eq!(record.label, "Concentrate");
}

/// ts: Concentrate rejects empty, malformed, and oversized catalogs
#[test]
fn concentrate_rejects_empty_malformed_and_oversized_catalogs() {
    let parse = |value: Value| parse_concentrate_models(&value).unwrap_err();
    assert!(parse(json!({ "data": [] })).contains("no usable chat models"));
    assert!(parse(json!({ "object": "list" })).contains("invalid model catalog"));

    let provider = concentrate_provider(
        Arc::new(FakeFetch::new(|_| {
            Ok(FetchResponse {
                headers: vec![("content-length".to_owned(), "1048577".to_owned())],
                ..FetchResponse::json(200, &to_string(&catalog(vec![model_row(&[])])))
            })
        })),
        env(),
    );
    let error = provider
        .refresh_models(RefreshModelsContext {
            credential: None,
            stored: None,
            publish: &|_| Ok(true),
            allow_network: true,
            force: false,
            signal: CancelToken::new(),
        })
        .unwrap_err();
    assert!(error.message().contains("oversized model catalog"), "{}", error.message());
}
