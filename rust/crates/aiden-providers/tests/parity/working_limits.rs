//! port-of: main/services/models.test.ts
//!
//! What a chat uses of a model's context (v0.75.0, main/services/models.test.ts and
//! generation-context.test.ts).

use std::collections::BTreeMap;

use aiden_json::json;
use aiden_pi_ai::types::Model;
use aiden_provider_prefs::types::ProviderModelMetadata;
use aiden_providers::bundled_catalog::shipped_catalog;
use aiden_providers::catalog::*;

use crate::support::json as read;

fn catalog(text: &str) -> ModelCatalog {
    parse_model_catalog(&read(text)).unwrap()
}

fn hosted(id: &str) -> CatalogProvider {
    let (kind, url) = match id {
        "anthropic" => ("anthropic", "https://api.anthropic.com"),
        "openai" => ("openai", "https://api.openai.com/v1"),
        "openai-codex" => ("openai", "https://chatgpt.com/backend-api"),
        "azure" => ("openai", "https://example.openai.azure.com"),
        "openrouter" => ("openai", "https://openrouter.ai/api/v1"),
        _ => ("openai", "https://models.example.test/v1"),
    };
    CatalogProvider { kind: Some(kind.into()), ..CatalogProvider::new(id, url) }
}

fn with_metadata(provider: CatalogProvider, model: &str, metadata: ProviderModelMetadata) -> CatalogProvider {
    CatalogProvider { model_metadata: Some(BTreeMap::from([(model.to_owned(), metadata)])), ..provider }
}

fn overridden(provider: CatalogProvider, model: &str, overrides: aiden_json::Value) -> CatalogProvider {
    with_metadata(
        provider,
        model,
        ProviderModelMetadata { overrides: Some(overrides), ..ProviderModelMetadata::new("provider") },
    )
}

/// rust-only: v0.75.0 "parseModelCatalog validates limit.input and cost.tiers fields"
#[test]
fn the_list_is_checked_for_input_limits_and_price_steps() {
    let valid = catalog(
        r#"{"openai":{"models":{"gpt-tiered":{"name":"GPT Tiered","limit":{"context":1050000,"input":922000,"output":128000},"cost":{"input":2,"output":10,"cache_read":0.1,"cache_write":2.5,"tiers":[{"input":4,"output":15,"cache_read":0.2,"cache_write":5,"tier":{"type":"context","size":272000}}]}}}}}"#,
    );
    assert_eq!(resolve_runtime_limits(&valid, "openai", "gpt-tiered", None).context_window, 922_000.0);
    for (field, message) in [
        (r#""limit":{"context":400000,"input":-1}"#, "limit.input"),
        (r#""cost":{"input":1,"tiers":"invalid"}"#, "cost.tiers must be an array"),
        (r#""cost":{"input":1,"tiers":[null]}"#, "cost.tiers[0] must be an object"),
        (
            r#""cost":{"input":1,"tiers":[{"input":2,"tier":{"type":"","size":272000}}]}"#,
            "tier must have a non-empty type",
        ),
        (r#""cost":{"input":1,"tiers":[{"input":2,"tier":{"type":"context"}}]}"#, "tier.size"),
        (r#""cost":{"input":1,"tiers":[{"input":-2,"tier":{"type":"context","size":272000}}]}"#, "cost.tiers[0].input"),
    ] {
        let text = format!(r#"{{"openai":{{"models":{{"bad":{{"name":"Bad",{field}}}}}}}}}"#);
        let error = parse_model_catalog(&read(&text)).unwrap_err();
        assert!(error.contains(message), "{error}");
    }
}

/// rust-only: v0.75.0 "resolveRuntimeLimits uses min(limit.input, limit.context) for 400k models with 272k input"
#[test]
fn the_input_limit_counts_where_it_is_below_the_context() {
    let shipped = shipped_catalog();
    let exact = RuntimeModelMetadata {
        context_window: Some(400_000.0),
        max_tokens: Some(128_000.0),
        reasoning: Some(true),
        input: Some(vec!["text".into(), "image".into()]),
        ..RuntimeModelMetadata::default()
    };
    for model in ["gpt-5", "gpt-5.2"] {
        assert_eq!(resolve_runtime_limits(&shipped, "openai", model, None).context_window, 272_000.0);
        let limits = resolve_provider_runtime_limits(&shipped, &hosted("openai"), model, Some(&exact));
        assert_eq!(limits.context_window, 272_000.0);
    }
    let c = catalog(
        r#"{"openai":{"models":{"input-gt-context":{"name":"a","limit":{"context":128000,"input":256000}},"input-only":{"name":"b","limit":{"input":192000}},"input-lt-output":{"name":"c","limit":{"context":400000,"input":100000,"output":128000}}}}}"#,
    );
    assert_eq!(resolve_runtime_limits(&c, "openai", "input-gt-context", None).context_window, 128_000.0);
    assert_eq!(resolve_runtime_limits(&c, "openai", "input-only", None).context_window, 192_000.0);
    for limits in [
        resolve_runtime_limits(&c, "openai", "input-lt-output", None),
        resolve_provider_runtime_limits(&c, &hosted("openai"), "input-lt-output", None),
    ] {
        assert_eq!((limits.context_window, limits.max_tokens), (100_000.0, 100_000.0));
    }
}

/// rust-only: v0.75.0 "resolveProviderRuntimeLimits applies Claude, OpenAI/Codex, and GPT tier working caps"
#[test]
fn a_chat_uses_less_than_the_whole_context_of_claude_and_gpt_models() {
    let shipped = shipped_catalog();
    for (provider, model, most) in [
        ("anthropic", "claude-opus-5-5", CLAUDE_WORKING_CONTEXT_CAP),
        ("anthropic", "claude-sonnet-5-5", CLAUDE_WORKING_CONTEXT_CAP),
        ("anthropic", "claude-opus-4-6", CLAUDE_WORKING_CONTEXT_CAP),
        ("anthropic", "claude-sonnet-4-6", CLAUDE_WORKING_CONTEXT_CAP),
        ("openai-codex", "gpt-6.2-sol", OPENAI_SOL_TERRA_WORKING_CONTEXT_CAP),
        ("openai-codex", "gpt-6.1-sol", OPENAI_SOL_TERRA_WORKING_CONTEXT_CAP),
        ("openai", "gpt-6.2-sol", OPENAI_SOL_TERRA_WORKING_CONTEXT_CAP),
        ("openai", "gpt-6.1-sol", OPENAI_SOL_TERRA_WORKING_CONTEXT_CAP),
        ("openai", "gpt-6.2-astra", OPENAI_DEFAULT_WORKING_CONTEXT_CAP),
        ("openai-codex", "gpt-6.2-astra", OPENAI_DEFAULT_WORKING_CONTEXT_CAP),
        ("azure", "gpt-6.2-astra", OPENAI_DEFAULT_WORKING_CONTEXT_CAP),
        ("azure", "gpt-6.2-sol", OPENAI_DEFAULT_WORKING_CONTEXT_CAP),
        ("openrouter", "openai/gpt-6.1-sol", OPENAI_DEFAULT_WORKING_CONTEXT_CAP),
        ("openai-codex", "gpt-5.6-sol", OPENAI_DEFAULT_WORKING_CONTEXT_CAP),
        ("openai", "gpt-5.3-codex", OPENAI_DEFAULT_WORKING_CONTEXT_CAP),
        // GPT-6 is not yet 6.1: its price step counts.
        ("openai", "gpt-6-sol", 272_000.0),
    ] {
        let limits = resolve_provider_runtime_limits(&shipped, &hosted(provider), model, None);
        assert_eq!(limits.context_window, most, "{provider}/{model}");
        assert_eq!(limits.input, ["text", "image", "pdf"], "{provider}/{model}");
    }
}

/// rust-only: v0.75.0 "resolveProviderRuntimeLimits honors overrides, excludes local/custom providers, never increases windows, and clamps maxTokens"
#[test]
fn a_persons_own_length_and_local_and_custom_providers_are_never_lowered() {
    let c = catalog(
        r#"{"anthropic":{"models":{"claude-opus-5-5":{"name":"Claude Opus 5.5","family":"claude-opus","limit":{"context":1000000,"output":500000}},"claude-3-5-sonnet":{"name":"Claude 3.5 Sonnet","family":"claude-sonnet","limit":{"context":200000,"output":8192}}}},"openai":{"models":{"gpt-6.1-terra":{"name":"GPT-6.1 Terra","family":"gpt-terra","limit":{"context":1050000,"input":922000,"output":128000}}}},"azure":{"models":{"gpt-multi-tier":{"name":"GPT Multi Tier","family":"gpt","limit":{"context":1050000,"output":300000},"cost":{"input":2,"output":10,"cache_read":0.2,"cache_write":2.5,"tiers":[{"input":2,"output":10,"tier":{"type":"context","size":100000}},{"input":4,"output":20,"tier":{"type":"context","size":400000}},{"cache_write":5,"tier":{"type":"context","size":250000}}]}}}}}"#,
    );
    let most = |provider: &CatalogProvider, model: &str| {
        let limits = resolve_provider_runtime_limits(&c, provider, model, None);
        (limits.context_window, limits.max_tokens)
    };
    let own = overridden(hosted("anthropic"), "claude-opus-5-5", json!({ "contextLength": 1_000_000 }));
    assert_eq!(most(&own, "claude-opus-5-5"), (1_000_000.0, 500_000.0));
    assert_eq!(most(&hosted("anthropic"), "claude-opus-5-5"), (384_000.0, 384_000.0));
    assert_eq!(most(&hosted("anthropic"), "claude-3-5-sonnet").0, 200_000.0);
    assert_eq!(most(&hosted("openai"), "gpt-6.1-terra").0, 500_000.0);
    // The smallest step at which any price rises.
    assert_eq!(most(&hosted("azure"), "gpt-multi-tier"), (250_000.0, 250_000.0));
    let found = ProviderModelMetadata { context_length: Some(1_000_000.0), ..ProviderModelMetadata::new("provider") };
    let custom = CatalogProvider { kind: Some("anthropic".into()), ..hosted("custom:anthropic-proxy") };
    assert_eq!(most(&with_metadata(custom, "claude-opus-5-5", found.clone()), "claude-opus-5-5").0, 1_000_000.0);
    let local = CatalogProvider {
        deployment: Some("local".into()),
        base_url: "http://127.0.0.1:8080".into(),
        ..hosted("anthropic")
    };
    assert_eq!(most(&with_metadata(local, "claude-opus-5-5", found), "claude-opus-5-5").0, 1_000_000.0);
}

/// Pi's own record of each model the app offers, as it goes into a turn.
#[test]
fn every_pinned_model_keeps_its_limits_or_gets_smaller_ones() {
    let shipped = shipped_catalog();
    let mut lowered = 0;
    for id in aiden_pi_ai::catalog::builtin_provider_ids() {
        for model in aiden_pi_ai::catalog::pinned_models(id) {
            let provider = CatalogProvider::new(id, &model.base_url);
            let used = with_working_limits(&shipped, &provider, model.clone());
            assert!(used.context_window <= model.context_window && used.context_window > 0.0, "{id}/{}", model.id);
            assert!(used.max_tokens <= model.max_tokens && used.max_tokens > 0.0, "{id}/{}", model.id);
            let same = Model {
                context_window: model.context_window,
                max_tokens: model.max_tokens,
                input: model.input.clone(),
                ..used.clone()
            };
            assert_eq!(same, model, "nothing else changes");
            lowered += usize::from(used.context_window < model.context_window);
            if id == "anthropic" {
                assert!(used.context_window <= CLAUDE_WORKING_CONTEXT_CAP);
            }
            if id == "anthropic" && lookup_catalog_model_info(&shipped, id, &model.id).matched {
                assert!(used.input.iter().any(|kind| kind == "pdf"), "{} reads PDF files", model.id);
            }
        }
    }
    assert!(lowered > 20, "{lowered}");
}

/// A provider whose models models.dev is not asked about keeps the limits of the model's own record
/// (Electron gives such a model 8,192 output tokens).
#[test]
fn an_unmapped_provider_changes_only_what_the_person_set() {
    let shipped = shipped_catalog();
    let model = || Model {
        id: "claude-like".into(),
        context_window: 1_000_000.0,
        max_tokens: 128_000.0,
        input: vec!["text".into()],
        ..Model::default()
    };
    let groq = CatalogProvider::new("groq", "https://api.groq.com/openai/v1");
    assert_eq!(with_working_limits(&shipped, &groq, model()), model());
    let own = overridden(groq, "claude-like", json!({ "contextLength": 64_000 }));
    let used = with_working_limits(&shipped, &own, model());
    assert_eq!((used.context_window, used.max_tokens), (64_000.0, 64_000.0));
}

#[test]
fn without_images_a_model_still_reads_pdf_files() {
    let own = overridden(hosted("anthropic"), "claude-opus-5-5", json!({ "maxImages": 0 }));
    let limits = resolve_provider_runtime_limits(&shipped_catalog(), &own, "claude-opus-5-5", None);
    assert_eq!(limits.input, ["text", "pdf"]);
}

/// Without the list the caps by name still hold, and nothing is said about PDF files.
#[test]
fn without_the_list_claude_and_openai_models_are_capped_by_name() {
    let none = ModelCatalog::new();
    let used = |provider: &str, id: &str| {
        let model = Model { id: id.into(), context_window: 1_050_000.0, max_tokens: 128_000.0, ..Model::default() };
        with_working_limits(&none, &hosted(provider), model).context_window
    };
    assert_eq!(used("anthropic", "claude-opus-5-5"), 384_000.0);
    assert_eq!(used("openai", "gpt-6.2-terra"), 500_000.0);
    assert_eq!(used("openai-codex", "gpt-5.5"), 272_000.0);
    assert_eq!(used("openai", "gpt-5.5"), 1_050_000.0);
    for unlike in ["gpt-4o", "gpt-6.1.2", "o5", "gemini-3"] {
        assert_eq!(used("openai", unlike), 1_050_000.0, "{unlike}");
    }
}
