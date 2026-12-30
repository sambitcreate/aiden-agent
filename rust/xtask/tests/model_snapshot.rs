//! port-of: scripts/model-snapshot-core.test.mjs

#![allow(clippy::expect_used, reason = "test helpers fail the test loudly")]
//!
//! The release models.dev validator against the runtime catalog parser: both must accept exactly
//! the same payloads.

use aiden_providers::catalog::parse_model_catalog;
use aiden_xtask::model_snapshot::validate_models_dev_snapshot;
use serde_json::{Value, json};

fn runtime_accepts(payload: &Value) -> bool {
    let text = serde_json::to_string(payload).expect("serialize fixture");
    let Ok(value) = aiden_json::parse(&text) else { return false };
    parse_model_catalog(&value).is_ok()
}

/// ts: models.dev capability snapshots require at least one provider model
#[test]
fn models_dev_capability_snapshots_require_at_least_one_provider_model() {
    let snapshot = json!({
        "openai": {
            "models": {
                "openai/example": {
                    "name": "Example",
                    "limit": { "context": 128_000, "output": 16_000 },
                },
            },
        },
    });
    assert_eq!(validate_models_dev_snapshot(&snapshot).expect("valid snapshot"), &snapshot);
    let error = |payload: &Value| validate_models_dev_snapshot(payload).expect_err("must reject").to_string();
    assert!(error(&json!([])).contains("unexpected payload"));
    assert!(error(&json!({})).contains("empty catalog"));
    assert!(error(&json!({ "openai": { "models": {} } })).contains("empty catalog"));
    assert!(
        error(&json!({
            "openai": { "models": { "broken": { "name": "Broken", "modalities": { "input": { "length": 1 } } } } },
        }))
        .contains("modalities.input must be a string array")
    );
    assert!(
        error(&json!({
            "openai": { "models": { "broken": { "name": "Broken", "limit": { "context": "many" } } } },
        }))
        .contains("limit.context must be a non-negative number")
    );
}

/// ts: release and runtime models.dev validators accept the same payload corpus
#[test]
fn release_and_runtime_models_dev_validators_accept_the_same_payload_corpus() {
    let oversized = "x".repeat(513);
    let mut oversized_models = serde_json::Map::new();
    oversized_models.insert(oversized, json!({ "name": "Oversized identity" }));
    let corpus = vec![
        json!({
            "openai": {
                "models": {
                    "example": {
                        "name": "Example",
                        "attachment": true,
                        "modalities": { "input": ["text", "image"], "output": ["text"] },
                        "limit": { "context": 128_000, "input": 100_000, "output": 16_000 },
                        "cost": { "input": 2, "output": 10, "cache_read": 0.1, "cache_write": 2.5, "tiers": [
                            { "input": 4, "output": 15, "cache_read": 0.2, "cache_write": 5,
                              "tier": { "type": "context", "size": 64_000 } },
                        ] },
                    },
                },
            },
        }),
        json!({ "openai": { "models": { "": { "name": "Empty ID" } } } }),
        json!({ "openai": { "models": { "example": { "name": "" } } } }),
        json!({ "openai": { "models": { "example": { "name": "Example", "description": 42 } } } }),
        json!({ "openai": { "models": { "example": { "name": "Example", "family": false } } } }),
        json!({ "openai": { "models": { "example": { "name": "Example", "tool_call": "yes" } } } }),
        json!({ "openai": { "models": { "example": { "name": "Example", "modalities": { "input": [1] } } } } }),
        json!({ "openai": { "models": { "example": { "name": "Example", "limit": { "context": -1 } } } } }),
        json!({ "openai": { "models": { "example": { "name": "Example", "limit": { "context": 99_000_000_000_i64 } } } } }),
        json!({ "openai": { "models": oversized_models } }),
        json!({ "openai": {} }),
        json!({}),
        json!([]),
    ];
    let bad = [
        json!({ "limit": { "context": 128_000, "input": -1 } }),
        json!({ "limit": { "context": 128_000, "input": "100k" } }),
        json!({ "cost": { "tiers": "invalid" } }),
        json!({ "cost": { "tiers": [null] } }),
        json!({ "cost": { "tiers": [{ "input": 2, "tier": { "type": "", "size": 272_000 } }] } }),
        json!({ "cost": { "tiers": [{ "input": 2, "tier": { "type": "context", "size": "272k" } }] } }),
        json!({ "cost": { "tiers": [{ "input": 2, "tier": { "type": "context", "size": -1 } }] } }),
        json!({ "cost": { "tiers": [{ "input": 2, "tier": { "type": "context" } }] } }),
        json!({ "cost": { "tiers": [{ "output": -2, "tier": { "type": "context", "size": 272_000 } }] } }),
    ];
    for mut model in bad {
        model["name"] = json!("Example");
        let payload = json!({ "openai": { "models": { "example": model } } });
        assert!(validate_models_dev_snapshot(&payload).is_err() && !runtime_accepts(&payload), "{payload}");
    }
    for payload in &corpus {
        let release = validate_models_dev_snapshot(payload).is_ok();
        let runtime = runtime_accepts(payload);
        assert_eq!(runtime, release, "{}", serde_json::to_string(payload).expect("serialize"));
    }
}
