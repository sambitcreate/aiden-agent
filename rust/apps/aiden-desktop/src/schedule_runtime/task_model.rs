//! The model a scheduled task runs on.

use aiden_acp::shared::{acp_harness_unavailable_reason, is_acp_harness_provider};
use aiden_feature_models::ModelSelection;
use aiden_json::Value;
use aiden_providers::provider_list::OPENAI_CODEX_PROVIDER_ID;
use aiden_schedule::ScheduledTask;
use aiden_shared::gemini_usage_scope::can_use_gemini_chat_model;
use aiden_shared::model_visibility::first_visible_model_for_provider;

use crate::app::App;

/// `prepareLlm`'s provider and model (`main/services/schedule-execution.ts:478-505`): the task's own,
/// else the saved app default. Never the model the window fell back to, because its provider may be
/// one that the person did not choose for this prompt.
///
/// `None`: an unpinned task posts into a chat that has a model of its own, and the chat keeps it.
///
/// # Errors
/// There is no such provider or model, or no unattended run may use it.
pub(super) fn resolve(
    app: &App,
    task: &ScheduledTask,
    chat_id: &str,
    in_a_persons_chat: bool,
) -> Result<Option<ModelSelection>, String> {
    let on = |provider_id: &str, model: &str| {
        Ok(Some(ModelSelection { provider_id: provider_id.to_owned(), model: model.to_owned(), thinking_level: None }))
    };
    let pinned = task.provider_id.as_deref().filter(|id| !id.is_empty());
    let model = task.model.as_deref().filter(|id| !id.is_empty());
    if let (Some(provider_id), Some(model)) = (pinned, model) {
        return on(provider_id, model);
    }
    if pinned.is_none() && in_a_persons_chat && app.chat_owns_model(chat_id) {
        return Ok(None);
    }
    let document = app.services.stores.settings.load().map_err(|error| error.to_string())?;
    let settings = document.get("settings");
    let text =
        |key: &str| settings.and_then(|all| all.get(key)).and_then(Value::as_str).filter(|value| !value.is_empty());
    let default = text("lastProviderId");
    if pinned.is_none() && default.is_some_and(is_acp_harness_provider) {
        return Err(
            "This task follows your last-used model, which can't run scheduled tasks. Pin a model in the task's settings."
                .to_owned(),
        );
    }
    let provider_id = pinned.or(default).ok_or("Choose a provider before running this scheduled task.")?;
    if let Some(reason) = acp_harness_unavailable_reason(Some(provider_id)) {
        return Err(reason);
    }
    let last_model = text("lastModel").filter(|_| default == Some(provider_id));
    let Some(provider) = app.providers.list.iter().find(|provider| provider.id == provider_id) else {
        return match model.or(last_model) {
            // ChatGPT leaves the list while it is signed out; the turn says so.
            Some(model) if provider_id == OPENAI_CODEX_PROVIDER_ID => on(provider_id, model),
            _ => Err(aiden_pi_ai::catalog::without_transport(provider_id)
                .or_else(|| app.providers.load_error.clone())
                .unwrap_or_else(|| "The task provider no longer exists.".to_owned())),
        };
    };
    if !can_use_gemini_chat_model(text("geminiUsageScope"), provider_id, false) {
        return Err("Google chat models are off while Gemini is configured for transcription only.".to_owned());
    }
    let model = model.or_else(|| {
        let hidden = settings.and_then(|all| all.get("hiddenModelsByProvider"));
        let preferred = [last_model, provider.default_model.as_deref()];
        first_visible_model_for_provider(hidden, provider_id, &provider.models, &preferred)
    });
    on(provider_id, model.ok_or("Choose a model before running this scheduled task.")?)
}
