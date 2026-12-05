//! port-of: main/services/provider-model-info-core.test.ts

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use aiden_json::Value;
use aiden_provider_prefs::types::{ModelInfo, ProviderModelMetadata};
use aiden_providers::catalog::{
    CatalogProvider, ModelCatalog, parse_model_catalog, resolve_model_info, resolve_provider_runtime_limits,
};
use aiden_providers::model_info::*;
use indexmap::IndexMap;

use crate::support::json;

type Requests = Arc<Mutex<Vec<(String, Vec<String>)>>>;
type InfoFn = dyn Fn(&CatalogProvider, &str) -> ModelInfo + Send + Sync;

struct Reader {
    info: Box<InfoFn>,
    requests: Requests,
}

impl ModelCatalogReader for Reader {
    fn info(&self, provider: &CatalogProvider, model_id: &str) -> ModelInfo {
        self.requests.lock().unwrap().push((provider.id.clone(), vec![model_id.into()]));
        (self.info)(provider, model_id)
    }
    fn info_many(&self, provider: &CatalogProvider, model_ids: &[String]) -> IndexMap<String, ModelInfo> {
        self.requests.lock().unwrap().push((provider.id.clone(), model_ids.to_vec()));
        model_ids.iter().map(|id| (id.clone(), (self.info)(provider, id))).collect()
    }
}

fn cost() -> Value {
    json(r#"{"input":1.25,"output":10}"#)
}

fn pinned() -> ModelInfo {
    ModelInfo {
        name: Some("GPT-5.4".into()),
        vision: Some(true),
        tool_call: Some(true),
        reasoning: Some(true),
        open_weights: Some(false),
        context_length: Some(272_000.0),
        output_limit: Some(128_000.0),
        input_modalities: Some(vec!["text".into(), "image".into()]),
        ..ModelInfo::new("gpt-5.4", "provider", true)
    }
}

fn service(
    info: impl Fn(&CatalogProvider, &str) -> ModelInfo + Send + Sync + 'static,
    legacy: impl Fn(&str) -> Result<CatalogProvider, String> + Send + Sync + 'static,
    codex: impl Fn(&str) -> Option<ModelInfo> + Send + Sync + 'static,
) -> (ProviderModelInfo, Requests) {
    let requests: Requests = Arc::default();
    let service = ProviderModelInfo::new(ProviderModelInfoDependencies {
        models_catalog: Box::new(Reader { info: Box::new(info), requests: requests.clone() }),
        legacy_provider: Box::new(legacy),
        codex_model_info: Box::new(codex),
    });
    (service, requests)
}

fn fixture() -> (ProviderModelInfo, Requests) {
    service(
        |_, id| ModelInfo {
            name: Some(format!("Catalog {id}")),
            vision: Some(false),
            tool_call: Some(false),
            reasoning: Some(false),
            open_weights: Some(true),
            context_length: Some(1.0),
            cost: (id == "gpt-5.4").then(cost),
            ..ModelInfo::new(id, "models-dev", true)
        },
        |id| Ok(CatalogProvider::new(id, "https://example.test")),
        |id| (id == "gpt-5.4").then(pinned),
    )
}

/// ts: enriches pinned Codex models without replacing Pi-authoritative capabilities
#[test]
fn enriches_pinned_codex_models_without_replacing_pi_authoritative_capabilities() {
    let (service, requests) = fixture();
    let result = service.info("openai-codex", "gpt-5.4").unwrap();
    assert_eq!(result, ModelInfo { cost: Some(cost()), matched: true, ..pinned() });
    assert_eq!(*requests.lock().unwrap(), [("openai-codex".to_owned(), vec!["gpt-5.4".to_owned()])]);
}

/// ts: Codex enrichment grafts models.dev cost and canonical id onto Pi metadata
#[test]
fn codex_enrichment_grafts_models_dev_cost_and_canonical_id_onto_pi_metadata() {
    let catalog = ModelInfo {
        context_length: Some(1.0),
        cost: Some(cost()),
        canonical_model_id: Some("openai/gpt-5.4".into()),
        ..ModelInfo::new("gpt-5.4", "models-dev", true)
    };
    let result = merge_codex_model_info("gpt-5.4", Some(pinned()), &catalog);
    assert_eq!(result.cost, Some(cost()));
    assert_eq!(result.canonical_model_id.as_deref(), Some("openai/gpt-5.4"));
    assert_eq!(result.metadata_source, "provider");
    assert_eq!(result.context_length, pinned().context_length);
}

/// ts: keeps unknown Codex ids unavailable and enriches batches consistently
#[test]
fn keeps_unknown_codex_ids_unavailable_and_enriches_batches_consistently() {
    let (service, _) = fixture();
    let result = service.info_many("openai-codex", &["gpt-5.4".into(), "unknown".into()]).unwrap();
    assert_eq!(result["gpt-5.4"].cost, Some(cost()));
    assert_eq!(
        result["unknown"],
        ModelInfo {
            vision: Some(false),
            tool_call: Some(false),
            reasoning: Some(false),
            open_weights: Some(false),
            ..ModelInfo::new("unknown", "fallback", false)
        }
    );
}

/// ts: retains the existing catalog path for non-Codex providers
#[test]
fn retains_the_existing_catalog_path_for_non_codex_providers() {
    let (service, requests) = fixture();
    let result = service.info("anthropic", "claude-example").unwrap();
    assert_eq!(result.name.as_deref(), Some("Catalog claude-example"));
    assert_eq!(*requests.lock().unwrap(), [("anthropic".to_owned(), vec!["claude-example".to_owned()])]);
}

/// ts: uses provider-owned metadata when a newly published model is absent from bundled catalogs
#[test]
fn uses_provider_owned_metadata_when_a_newly_published_model_is_absent_from_bundled_catalogs() {
    let (service, _) = service(
        |_, id| unmatched(id),
        |id| {
            let metadata = ProviderModelMetadata {
                name: Some("Ox Alpha Free (Unlimited)".into()),
                model_type: Some("llm".into()),
                vision: Some(true),
                reasoning: Some(true),
                context_length: Some(1_000_000.0),
                ..ProviderModelMetadata::new("provider")
            };
            Ok(CatalogProvider {
                model_metadata: Some(BTreeMap::from([("ox-alpha-free".to_owned(), metadata)])),
                ..CatalogProvider::new(id, "https://opencode.ai/zen/v1")
            })
        },
        |_| None,
    );
    assert_eq!(
        service.info("opencode-go", "ox-alpha-free").unwrap(),
        ModelInfo {
            name: Some("Ox Alpha Free (Unlimited)".into()),
            vision: Some(true),
            tool_call: Some(false),
            reasoning: Some(true),
            open_weights: Some(false),
            model_type: Some("llm".into()),
            context_length: Some(1_000_000.0),
            input_modalities: Some(vec!["text".into(), "image".into()]),
            ..ModelInfo::new("ox-alpha-free", "provider", true)
        }
    );
}

/// ts: private connection image and reasoning switches follow request capabilities, not a public model name
#[test]
fn private_connection_image_and_reasoning_switches_follow_request_capabilities_not_a_public_model_name() {
    let overrides = Arc::new(Mutex::new(json(r#"{"maxImages":6,"contextLength":249972}"#)));
    let provider_with = {
        let overrides = overrides.clone();
        move || CatalogProvider {
            kind: Some("openai".into()),
            model_metadata: Some(BTreeMap::from([(
                "glm-5.3-flash".to_owned(),
                ProviderModelMetadata {
                    overrides: Some(overrides.lock().unwrap().clone()),
                    ..ProviderModelMetadata::new("provider")
                },
            )])),
            ..CatalogProvider::new("custom:private", "https://private.example.test/v1")
        }
    };
    let public_info = ModelInfo {
        name: Some("GLM-5.3-Flash".into()),
        vision: Some(true),
        reasoning: Some(true),
        input_modalities: Some(vec!["text".into(), "image".into()]),
        ..ModelInfo::new("glm-5.3-flash", "models-dev", true)
    };
    let legacy = provider_with.clone();
    let info = public_info.clone();
    let (service, _) = service(move |_, _| info.clone(), move |_| Ok(legacy()), |_| None);
    let first = service.info("custom:private", "glm-5.3-flash").unwrap();
    assert_eq!(first.name.as_deref(), Some("GLM-5.3-Flash"));
    assert_eq!(first.vision, Some(false));
    assert_eq!(first.reasoning, Some(false));
    assert_eq!(first.input_modalities, Some(vec!["text".to_owned()]));
    let empty = ModelCatalog::new();
    assert!(!resolve_provider_runtime_limits(&empty, &provider_with(), "glm-5.3-flash", None).input.contains(&"image"));
    *overrides.lock().unwrap() = json(r#"{"maxImages":6,"contextLength":249972,"vision":true,"reasoning":true}"#);
    let enabled = service.info_many("custom:private", &["glm-5.3-flash".into()]).unwrap()["glm-5.3-flash"].clone();
    assert_eq!(enabled.vision, Some(true));
    assert_eq!(enabled.reasoning, Some(true));
    assert!(resolve_provider_runtime_limits(&empty, &provider_with(), "glm-5.3-flash", None).input.contains(&"image"));
    *overrides.lock().unwrap() = json(r#"{"maxImages":0,"contextLength":249972,"vision":true,"reasoning":true}"#);
    assert_eq!(service.info("custom:private", "glm-5.3-flash").unwrap().vision, Some(false));
}

fn open_router_gateway_service(overrides: Option<&str>) -> (ProviderModelInfo, &'static str) {
    // models.dev knows an unrelated model only, so the gateway model is unmatched.
    let models_dev =
        parse_model_catalog(&json(r#"{"openrouter":{"models":{"other/model":{"name":"Other Model"}}}}"#)).unwrap();
    let model_id = "acme/fresh-model-20261001";
    let metadata = ProviderModelMetadata {
        name: Some("Fresh Model (gateway)".into()),
        context_length: Some(128_000.0),
        overrides: overrides.map(json),
        ..ProviderModelMetadata::new("provider")
    };
    let provider = CatalogProvider {
        model_metadata: Some(BTreeMap::from([(model_id.to_owned(), metadata)])),
        ..CatalogProvider::new("openrouter", "https://openrouter.ai/api/v1")
    };
    let (service, _) =
        service(move |p, id| resolve_model_info(&models_dev, p, id), move |_| Ok(provider.clone()), |_| None);
    (service, model_id)
}

/// ts: a gateway model models.dev does not know is described by the provider's own metadata
#[test]
fn a_gateway_model_models_dev_does_not_know_is_described_by_the_providers_own_metadata() {
    let (service, model_id) = open_router_gateway_service(None);
    let single = service.info("openrouter", model_id).unwrap();
    assert_eq!(single.name.as_deref(), Some("Fresh Model (gateway)"));
    assert_eq!(single.metadata_source, "provider");
    assert_eq!(single.context_length, Some(128_000.0));
    let batch = service.info_many("openrouter", &[model_id.into()]).unwrap()[model_id].clone();
    assert_eq!(batch.name.as_deref(), Some("Fresh Model (gateway)"));
}

/// ts: provider metadata overrides still apply through the fallback
#[test]
fn provider_metadata_overrides_still_apply_through_the_fallback() {
    let (service, model_id) = open_router_gateway_service(Some(r#"{"contextLength":64000}"#));
    let info = service.info("openrouter", model_id).unwrap();
    assert_eq!(info.context_length, Some(64_000.0));
    assert_eq!(
        info.detected_capabilities.as_ref().and_then(|d| d.get("contextLength")).and_then(Value::as_f64),
        Some(128_000.0)
    );
    let batch = service.info_many("openrouter", &[model_id.into()]).unwrap()[model_id].clone();
    assert_eq!(batch.context_length, Some(64_000.0));
}
