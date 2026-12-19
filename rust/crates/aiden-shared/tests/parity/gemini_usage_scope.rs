//! port-of: renderer/shared/gemini-usage-scope.test.ts

use aiden_json::{Value, json};
use aiden_shared::gemini_usage_scope::{can_use_gemini_chat_model, hidden_models_for_gemini_scope};
use aiden_shared::model_visibility::is_model_hidden;

/// ts: transcription-only hides current and future Google models without losing explicit choices
#[test]
fn transcription_only_hides_current_and_future_google_models_without_losing_explicit_choices() {
    let hidden = hidden_models_for_gemini_scope(
        Some(&json!({ "google": ["gemini-legacy"], "anthropic": ["claude-old"] })),
        "google",
        "transcription_only",
    )
    .unwrap()
    .map(Value::Object)
    .unwrap();
    assert_eq!(
        hidden,
        json!({
            "anthropic": { "defaultVisibility": "shown", "exceptions": ["claude-old"] },
            "google": { "defaultVisibility": "shown", "exceptions": ["gemini-legacy"], "policyHidden": true },
        })
    );
    assert!(is_model_hidden(Some(&hidden), "google", "gemini-future"));
    assert!(!is_model_hidden(Some(&hidden), "anthropic", "claude-new"));

    let restored = hidden_models_for_gemini_scope(Some(&hidden), "google", "models_and_transcription").unwrap();
    assert_eq!(
        restored.map(Value::Object),
        Some(json!({
            "anthropic": { "defaultVisibility": "shown", "exceptions": ["claude-old"] },
            "google": { "defaultVisibility": "shown", "exceptions": ["gemini-legacy"] },
        }))
    );
}

/// ts: transcription-only blocks new Google chat work but preserves an existing pinned chat
#[test]
fn transcription_only_blocks_new_google_chat_work_but_preserves_an_existing_pinned_chat() {
    assert!(!can_use_gemini_chat_model(Some("transcription_only"), "google", false));
    assert!(can_use_gemini_chat_model(Some("transcription_only"), "google", true));
    assert!(can_use_gemini_chat_model(Some("models_and_transcription"), "google", false));
    assert!(can_use_gemini_chat_model(Some("transcription_only"), "anthropic", false));
}
