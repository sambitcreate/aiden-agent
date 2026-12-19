//! port-of: renderer/lib/model-details.test.ts

use aiden_feature_models::format::{format_list_price, shows_list_price};
use aiden_json::{Value, json};
use aiden_provider_prefs::model_picker_data::ModelEntry;

fn price(cost: Value) -> Option<String> {
    format_list_price(Some(&cost))
}

fn shows(provider_id: &str, is_local: bool) -> bool {
    shows_list_price(&ModelEntry {
        value: format!("{provider_id}/model"),
        provider_id: provider_id.into(),
        model: "model".into(),
        label: "Model".into(),
        format: None,
        provider_label: provider_id.into(),
        provider_artwork: None,
        is_local,
        info: None,
    })
}

/// ts: list prices use cents under a dollar and trim whole and half dollars
#[test]
fn list_prices_use_cents_under_a_dollar_and_trim_whole_and_half_dollars() {
    assert_eq!(price(json!({ "input": 0.15, "output": 0.6 })).as_deref(), Some("$0.15 / $0.60 per 1M"));
    assert_eq!(price(json!({ "input": 3, "output": 15 })).as_deref(), Some("$3 / $15 per 1M"));
    assert_eq!(price(json!({ "input": 2.5, "output": 10.125 })).as_deref(), Some("$2.5 / $10.13 per 1M"));
    // Below a cent, three significant digits rather than "$0.00".
    assert_eq!(price(json!({ "input": 0.004, "output": 0.00125 })).as_deref(), Some("$0.004 / $0.00125 per 1M"));
}

/// ts: a list price with both sides at zero is free; a one-sided price names its side
#[test]
fn a_list_price_with_both_sides_at_zero_is_free_a_one_sided_price_names_its_side() {
    assert_eq!(price(json!({ "input": 0, "output": 0 })).as_deref(), Some("Free"));
    // A free side of a two-sided price says so rather than "$0.00".
    assert_eq!(price(json!({ "input": 0, "output": 5 })).as_deref(), Some("Free in / $5 out per 1M"));
    assert_eq!(price(json!({ "input": 0.15, "output": 0 })).as_deref(), Some("$0.15 in / Free out per 1M"));
    assert_eq!(price(json!({ "input": 1.25 })).as_deref(), Some("$1.25 in per 1M"));
    assert_eq!(price(json!({ "output": 0.4, "cacheRead": 0.1 })).as_deref(), Some("$0.40 out per 1M"));
    assert_eq!(price(json!({ "input": 0 })).as_deref(), Some("Free in"));
    assert_eq!(price(json!({ "output": 0 })).as_deref(), Some("Free out"));
    assert_eq!(price(json!({ "cacheRead": 0.1 })), None);
    assert_eq!(format_list_price(None), None);
}

/// ts: list price shows only for hosted, per-token, catalog-backed providers
#[test]
fn list_price_shows_only_for_hosted_per_token_catalog_backed_providers() {
    assert!(shows("anthropic", false));
    assert!(shows("openai", false));
    // A ChatGPT sign-in isn't billed per token.
    assert!(!shows("openai-codex", false));
    // A custom endpoint can inherit a public row's price that doesn't apply to it.
    assert!(!shows("my-gateway", false));
    // Private deployments under a catalog id are not billed at list price either.
    assert!(!shows("openai", true));
    assert!(!shows("constructor", false));
}
