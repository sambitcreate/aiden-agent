//! port-of: renderer/shared/gemini-usage-scope.test.ts

use aiden_tts::{default_gemini_usage_scope, is_gemini_usage_scope};

/// ts: existing configured Gemini users keep model access while fresh voice setup is narrow
#[test]
fn existing_configured_gemini_users_keep_model_access_while_fresh_voice_setup_is_narrow() {
    assert_eq!(default_gemini_usage_scope(None, true), "models_and_transcription");
    assert_eq!(default_gemini_usage_scope(None, false), "transcription_only");
    assert_eq!(default_gemini_usage_scope(Some("transcription_only"), true), "transcription_only");
    assert!(is_gemini_usage_scope(Some("models_and_transcription")));
    assert!(!is_gemini_usage_scope(Some("future")));
}
