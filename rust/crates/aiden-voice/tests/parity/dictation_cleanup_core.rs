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

#[test]
fn cleanup_usage_local_flag_matches_provider_deployment_and_numeric_custom_ids() {
    // Explicit deployment wins; without one, a remote URL on a local preset is hosted.
    assert!(!dictation_cleanup_usage_is_local(
        Some(&CleanupProviderInfo {
            id: "custom:ollama".into(),
            base_url: Some("https://ollama.example.com/v1".into()),
            deployment: None,
        }),
        "custom:ollama"
    ));
    assert!(dictation_cleanup_usage_is_local(
        Some(&CleanupProviderInfo {
            id: "custom:lmstudio".into(),
            base_url: Some("https://lm.example.com/v1".into()),
            deployment: Some("local".into()),
        }),
        "custom:lmstudio"
    ));
    assert!(!dictation_cleanup_usage_is_local(
        Some(&CleanupProviderInfo {
            id: "custom:ollama".into(),
            base_url: Some("http://127.0.0.1:11434/v1".into()),
            deployment: Some("hosted".into()),
        }),
        "custom:ollama"
    ));
    assert!(dictation_cleanup_usage_is_local(
        Some(&CleanupProviderInfo {
            id: "openai".into(),
            base_url: Some("http://127.0.0.2:8080/v1".into()),
            deployment: None,
        }),
        "openai"
    ));
    // Fallback when provider is missing follows `isLmStudioProviderId` / `isOllamaProviderId`.
    assert!(dictation_cleanup_usage_is_local(None, "custom:lmstudio-2"));
    assert!(dictation_cleanup_usage_is_local(None, "custom:ollama-10"));
    assert!(!dictation_cleanup_usage_is_local(None, "custom:lmstudio-1"));
    assert!(!dictation_cleanup_usage_is_local(None, "custom:lmstudio-02"));
    assert!(!dictation_cleanup_usage_is_local(None, "custom:ollama:extra"));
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
