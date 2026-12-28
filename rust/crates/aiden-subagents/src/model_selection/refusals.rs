//! What `parseSubagentModelSettingsStrict` refuses where the lenient reader drops the field.

use serde_json::{Map, Value};

use super::{MAX_ALLOWED_MODELS, SubagentModelSettings, is_generation_thinking_level, is_subagent_model_key};

/// Refuses a setting that `kept`, the lenient reading of `given`, has not.
pub(super) fn refuse_dropped(given: &Map<String, Value>, kept: &SubagentModelSettings) -> Result<(), String> {
    for (key, dropped, reason) in [
        ("defaultModel", kept.default_model.is_none(), "Invalid defaultModel key."),
        ("defaultEffort", kept.default_effort.is_none(), "Invalid defaultEffort level."),
        ("maxEffort", kept.max_effort.is_none(), "Invalid maxEffort level."),
        ("allowCostlierModels", kept.allow_costlier_models.is_none(), "allowCostlierModels must be a boolean."),
        ("verifyResponseModel", kept.verify_response_model.is_none(), "verifyResponseModel must be a boolean."),
        ("autoResumeOnReopen", kept.auto_resume_on_reopen.is_none(), "autoResumeOnReopen must be a boolean."),
    ] {
        if dropped && given.contains_key(key) {
            return Err(reason.to_owned());
        }
    }
    if let Some(models) = given.get("allowedModels") {
        let Some(models) = models.as_array().filter(|models| models.len() <= MAX_ALLOWED_MODELS) else {
            return Err(format!("allowedModels must contain at most {MAX_ALLOWED_MODELS} keys."));
        };
        if !models.iter().all(|model| model.as_str().is_some_and(is_subagent_model_key)) {
            return Err("allowedModels contains an invalid provider/model key.".to_owned());
        }
    }
    if let Some(roles) = given.get("roles") {
        let Some(roles) = roles.as_object() else {
            return Err("subagentModels.roles must be a plain object.".to_owned());
        };
        for (role, choice) in roles {
            if !matches!(role.as_str(), "scout" | "planner" | "reviewer" | "implementer") {
                return Err(format!("Unknown subagent role \"{role}\"."));
            }
            check_choice(choice, &format!("role \"{role}\""))?;
        }
    }
    let agents = given.get("customAgents").and_then(Value::as_object);
    agents
        .into_iter()
        .flatten()
        .try_for_each(|(name, choice)| check_choice(choice, &format!("custom agent \"{name}\"")))
}

/// `parseRoleSettingStrict`.
fn check_choice(choice: &Value, label: &str) -> Result<(), String> {
    let Some(choice) = choice.as_object() else {
        return Err(format!("Invalid subagent model setting for {label}."));
    };
    if choice.keys().any(|key| !matches!(key.as_str(), "model" | "effort" | "locked")) {
        return Err(format!("Subagent model setting for {label} contains unknown keys."));
    }
    let valid = |key: &str, valid: fn(&str) -> bool| choice.get(key).is_none_or(|v| v.as_str().is_some_and(valid));
    if !valid("model", is_subagent_model_key) {
        return Err(format!("Invalid model key for {label}."));
    }
    if !valid("effort", is_generation_thinking_level) {
        return Err(format!("Invalid effort level for {label}."));
    }
    if !choice.get("locked").is_none_or(Value::is_boolean) {
        return Err(format!("Invalid locked flag for {label}."));
    }
    Ok(())
}
