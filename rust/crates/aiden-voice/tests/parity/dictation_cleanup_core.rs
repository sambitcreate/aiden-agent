//! port-of: main/services/dictation-cleanup-core.test.ts

use aiden_json::json;
use aiden_voice::cleanup::{
    CleanupProviderInfo, build_dictation_cleanup_request, build_dictation_cleanup_user_prompt,
    dictation_cleanup_usage_is_local, sanitize_dictation_cleanup_output,
};

/// ts: cleanup output keeps the original when the model returns empty or padded junk
#[test]
fn cleanup_output_keeps_original_when_model_returns_empty_or_padded_junk() {
    assert_eq!(sanitize_dictation_cleanup_output(Some("  "), "hello"), "hello");
    assert_eq!(sanitize_dictation_cleanup_output(Some("```\n\n```"), "hello"), "hello");
    assert_eq!(sanitize_dictation_cleanup_output(Some(&"x".repeat(50_000)), "hi"), "hi");
}

/// ts: cleanup output unwraps a fenced reply
#[test]
fn cleanup_output_unwraps_fenced_reply() {
    assert_eq!(sanitize_dictation_cleanup_output(Some("```text\nHello there.\n```"), "hello there"), "Hello there.");
    assert!(build_dictation_cleanup_user_prompt("um hello").contains("um hello"));
}

/// ts: cleanup usage local flag follows the resolved provider, then preset ids
#[test]
fn cleanup_usage_local_flag_follows_resolved_provider_then_preset_ids() {
    assert!(!dictation_cleanup_usage_is_local(
        Some(&CleanupProviderInfo {
            id: "openai".into(),
            base_url: Some("https://api.openai.com/v1".into()),
            deployment: None,
        }),
        "openai"
    ));
    assert!(dictation_cleanup_usage_is_local(
        Some(&CleanupProviderInfo {
            id: "custom:ollama".into(),
            base_url: Some("http://127.0.0.1:11434".into()),
            deployment: Some("local".into()),
        }),
        "custom:ollama"
    ));
    assert!(dictation_cleanup_usage_is_local(None, "custom:lmstudio"));
    assert!(!dictation_cleanup_usage_is_local(None, "openai"));
}

/// ts: the cleanup request is a one-off that writes no prompt cache
#[test]
fn cleanup_request_is_one_off_that_writes_no_prompt_cache() {
    let req = build_dictation_cleanup_request("um hello", Some("cleanup-secret"), 1_000);
    assert_eq!(req.options.get("cacheRetention"), Some(&json!("none")));
    assert_eq!(req.options.get("apiKey"), Some(&json!("cleanup-secret")));
    let serialized = aiden_json::to_string(&req.context);
    assert!(serialized.contains("um hello"));
}
