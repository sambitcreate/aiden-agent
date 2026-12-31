//! port-of: main/services/anthropic-provider.test.ts

use aiden_json::json;
use aiden_provider_prefs::thinking::ThinkingModel;
use aiden_provider_prefs::types::Provider;
use aiden_providers::anthropic_provider::{
    enrich_anthropic_providers, migrate_legacy_anthropic_preset, parse_anthropic_thinking_selection,
    parse_anthropic_thinking_selection_with,
};
use aiden_providers::google_provider::LastSelection;
use aiden_providers::thinking_selection::ThinkingSelection;

fn provider(models: &[&str]) -> Provider {
    Provider {
        id: "anthropic".to_owned(),
        kind: "anthropic".to_owned(),
        label: "Anthropic".to_owned(),
        base_url: "https://api.anthropic.com/v1".to_owned(),
        models: models.iter().map(|id| (*id).to_owned()).collect(),
        needs_key: true,
        has_key: true,
        ..Provider::default()
    }
}

fn selection(model_id: &str, level: &'static str) -> ThinkingSelection {
    ThinkingSelection { model_id: model_id.to_owned(), level }
}

/// rust-only: a case main had until v0.75.0, "projects pinned Claude effort capabilities onto configured models"
#[test]
fn projects_pinned_claude_effort_capabilities_onto_configured_models() {
    let enriched = enrich_anthropic_providers(vec![provider(&["claude-opus-4-8", "unknown-model"])]);
    let metadata = enriched[0].model_metadata.as_ref().unwrap();
    let levels = metadata["claude-opus-4-8"].thinking_levels.as_ref().unwrap();
    assert_eq!(levels, &["off", "low", "medium", "high", "xhigh", "max"]);
    assert!(!metadata.contains_key("unknown-model"));
}

/// rust-only: a case main had until v0.75.0, "refreshes only the untouched legacy Anthropic preset"
#[test]
fn refreshes_only_the_untouched_legacy_anthropic_preset() {
    let mut providers = vec![Provider {
        default_model: Some("claude-sonnet-4-20250514".to_owned()),
        is_preset: Some(true),
        ..provider(&["claude-sonnet-4-20250514", "claude-3-7-sonnet-latest", "claude-3-5-haiku-latest"])
    }];
    let mut settings =
        LastSelection { provider_id: Some("anthropic".to_owned()), model: Some("claude-sonnet-4-20250514".to_owned()) };
    assert!(migrate_legacy_anthropic_preset(&mut providers, &mut settings));
    assert_eq!(providers[0].models, ["claude-sonnet-5", "claude-opus-4-8", "claude-haiku-4-5"]);
    assert_eq!(settings.model.as_deref(), Some("claude-sonnet-5"));

    providers[0].models = vec!["custom-claude".to_owned()];
    assert!(!migrate_legacy_anthropic_preset(&mut providers, &mut settings));
    assert_eq!(providers[0].models, ["custom-claude"]);
}

/// ts: accepts only exact model-supported Claude effort selections
#[test]
fn accepts_only_exact_model_supported_claude_effort_selections() {
    let parse = |model: &str, level: &str| parse_anthropic_thinking_selection(&json!(model), &json!(level));
    assert_eq!(parse("claude-opus-4-8", "max").unwrap(), selection("claude-opus-4-8", "max"));
    assert!(parse("claude-opus-4-6", "xhigh").unwrap_err().contains("not supported"));
    assert!(parse("unknown-model", "high").unwrap_err().contains("does not support"));
    let remote = |id: &str| {
        (id == "claude-future-remote")
            .then(|| ThinkingModel::reasoning(json!({ "xhigh": "xhigh", "max": "max" }).as_object().cloned()))
    };
    assert_eq!(
        parse_anthropic_thinking_selection_with(&json!("claude-future-remote"), &json!("xhigh"), &remote).unwrap(),
        selection("claude-future-remote", "xhigh")
    );
}
