//! `renderer/shared/gemini-usage-scope.ts`: what the Google key may be used for. `is` and
//! `default` live beside the voice settings in `aiden-tts`.

use aiden_json::{Object, Value};

use crate::google_provider::GOOGLE_PROVIDER_ID;
use crate::model_visibility::{ModelVisibilityError, with_provider_policy_hidden};

/// `"transcription_only"`.
pub const TRANSCRIPTION_ONLY: &str = "transcription_only";
/// `"models_and_transcription"`.
pub const MODELS_AND_TRANSCRIPTION: &str = "models_and_transcription";

/// `canUseGeminiChatModel`: transcription-only is an execution policy, with one explicit
/// legacy-chat exception.
pub fn can_use_gemini_chat_model(scope: Option<&str>, provider_id: &str, allow_existing_pinned_chat: bool) -> bool {
    provider_id != GOOGLE_PROVIDER_ID || scope != Some(TRANSCRIPTION_ONLY) || allow_existing_pinned_chat
}

/// `hiddenModelsForGeminiScope`.
///
/// # Errors
/// An invalid provider id.
pub fn hidden_models_for_gemini_scope(
    current: Option<&Value>,
    provider_id: &str,
    scope: &str,
) -> Result<Option<Object>, ModelVisibilityError> {
    with_provider_policy_hidden(current, provider_id, scope == TRANSCRIPTION_ONLY)
}
