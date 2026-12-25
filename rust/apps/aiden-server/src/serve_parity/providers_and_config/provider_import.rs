//! `aiden provider import <models.json>` (`importProviders` in `packages/cli/src/providers.ts`).

use std::path::Path;

use serde_json::{Map, Value, json};

use super::models_config::check_models_config;
use crate::serve_parity::state::JsonStore;

/// Adds the providers of `input` to `<agentDir>/models.json`, replacing only those with the same id,
/// and answers with the imported ids. API keys stay in the file.
///
/// # Errors
/// Returns an error, with the file untouched, when `input` is not a models.json object or when Pi
/// would refuse the merged file.
pub async fn import_providers(agent_dir: &Path, input: &Value) -> Result<Value, String> {
    let input = input.as_object().ok_or_else(|| "Expected a models.json object.".to_owned())?;
    let providers =
        input.get("providers").and_then(Value::as_object).ok_or_else(|| "Expected a providers object.".to_owned())?;
    let _saved = JsonStore::new(agent_dir.join("models.json"), json!({}))
        .update(|draft| {
            let draft = draft
                .as_object_mut()
                .ok_or_else(|| "models.json does not hold an object, so it was left unchanged.".to_owned())?;
            let mut merged = match draft.get("providers") {
                None | Some(Value::Null) => Map::new(),
                Some(Value::Object(existing)) => existing.clone(),
                Some(_) => {
                    return Err("The providers in models.json are not an object, so it was left unchanged.".to_owned());
                }
            };
            merged.extend(providers.clone());
            for (key, value) in input {
                let _previous = draft.insert(key.clone(), value.clone());
            }
            let _previous = draft.insert("providers".to_owned(), Value::Object(merged));
            check_models_config(&Value::Object(draft.clone()))
        })
        .await?;
    Ok(json!({ "imported": providers.keys().collect::<Vec<_>>() }))
}
