//! The bundled pi-ai 1.6.0 catalog for the providers Aiden ships natively: Anthropic and
//! OpenAI chat models (`providers/data/*.json`, copied verbatim into `data/`). Nothing here
//! fetches; models.dev and other catalogs stay manual-only in the app.

use aiden_json::Value;

use crate::types::Model;

const ANTHROPIC: &str = include_str!("../data/anthropic.json");
const OPENAI: &str = include_str!("../data/openai.json");

fn flatten_chat(text: &str) -> Vec<Model> {
    let Ok(groups) = aiden_json::parse(text) else { return Vec::new() };
    let mut out: Vec<Model> = Vec::new();
    for models in groups.as_object().into_iter().flat_map(|g| g.values()) {
        for model in models.as_object().into_iter().flat_map(|m| m.values()) {
            if model.get("type").and_then(Value::as_str) != Some("chat") {
                continue;
            }
            if let Ok(parsed) = aiden_json::from_value::<Model>(model.clone()) {
                // `Object.fromEntries` keeps the last model per id at the first id's position.
                if let Some(existing) = out.iter_mut().find(|m| m.id == parsed.id) {
                    *existing = parsed;
                } else {
                    out.push(parsed);
                }
            }
        }
    }
    out
}

/// The chat models of a bundled provider (`anthropic` or `openai`), in catalog order.
pub fn builtin_models(provider: &str) -> Vec<Model> {
    match provider {
        "anthropic" => flatten_chat(ANTHROPIC),
        "openai" => flatten_chat(OPENAI),
        _ => Vec::new(),
    }
}

/// `getModel(provider, id)` over the bundled catalog.
pub fn builtin_model(provider: &str, id: &str) -> Option<Model> {
    builtin_models(provider).into_iter().find(|m| m.id == id)
}
