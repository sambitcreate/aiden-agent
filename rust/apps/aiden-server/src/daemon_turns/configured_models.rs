//! The providers of a [`super::CliModelRuntime`]: Pi's built-in ones with the lists that
//! `aiden catalog refresh` saved, and what `<agentDir>/models.json` adds or changes
//! (Pi's `provider-composer.ts`).

use std::path::Path;

use aiden_json::{Object, Value};
use aiden_pi_ai::catalog::{PROVIDERS_WITHOUT_TRANSPORT, pinned_models, usable_provider_ids};
use aiden_pi_ai::prompt_cache_lifetimes::PromptCacheConfig;
use aiden_pi_ai::types::{API_ANTHROPIC_MESSAGES, API_GOOGLE_GENERATIVE_AI, API_OPENAI_COMPLETIONS, Model, ModelCost};
use aiden_providers::generation_runtime::without_message_threads;

use super::CliRegisteredProvider;
use super::model_lists::saved_lists;
use super::request_headers::ProviderHeaders;

/// The built-in providers that this app can talk to.
pub(super) fn builtin(agent_dir: &Path) -> Vec<CliRegisteredProvider> {
    let saved = saved_lists(agent_dir);
    usable_provider_ids()
        .filter_map(aiden_pi_ai::catalog::provider)
        .map(|builtin| {
            let mut models = saved.get(builtin.id).cloned().unwrap_or_else(|| pinned_models(builtin.id));
            for model in &mut models {
                without_message_threads(model);
            }
            let default_api = models.first().map(|m| m.api.clone()).unwrap_or_else(|| match builtin.id {
                "anthropic" => API_ANTHROPIC_MESSAGES.to_owned(),
                "google" => API_GOOGLE_GENERATIVE_AI.to_owned(),
                _ => API_OPENAI_COMPLETIONS.to_owned(),
            });
            let base_url = if !builtin.base_url.is_empty() {
                builtin.base_url.to_owned()
            } else {
                models.first().map(|m| m.base_url.clone()).unwrap_or_default()
            };
            CliRegisteredProvider {
                id: builtin.id.to_owned(),
                name: builtin.name.to_owned(),
                api: default_api,
                base_url,
                api_key: None,
                can_refresh_models: true,
                models,
                headers: ProviderHeaders::default(),
            }
        })
        .collect()
}

/// The model that lends its api and address to a later one (`findModelDefaults`).
fn find_model_defaults<'m>(models: &'m [Model], id: &str, api: Option<&str>) -> Option<&'m Model> {
    let first = |wanted: &dyn Fn(&Model) -> bool| models.iter().find(|model| wanted(model));
    first(&|model| model.id == id)
        .or_else(|| first(&|model| Some(model.api.as_str()) == api))
        .or_else(|| first(&|model| model.api == API_OPENAI_COMPLETIONS))
        .or_else(|| models.first())
}

/// The settings that are merged name by name. Any other one replaces the earlier value.
const NESTED_COMPAT: [&str; 4] =
    ["openRouterRouting", "vercelGatewayRouting", "chatTemplateKwargs", "chatTemplateArgs"];

/// Puts the compat settings of `over` on top of `base` (`mergeCompat`).
fn merge_compat(base: &mut Option<Object>, over: Option<&Object>) {
    let Some(over) = over else { return };
    let merged = base.get_or_insert_default();
    for (name, value) in over {
        let value = match (merged.get(name), value) {
            (Some(Value::Object(earlier)), Value::Object(later)) if NESTED_COMPAT.contains(&&**name) => {
                let mut nested = earlier.clone();
                for (name, value) in later {
                    nested.insert(name.clone(), value.clone());
                }
                Value::Object(nested)
            }
            _ => value.clone(),
        };
        merged.insert(name.clone(), value);
    }
}

fn text<'v>(object: &'v Object, name: &str) -> Option<&'v str> {
    object.get(name).and_then(Value::as_str)
}

fn numbers(cost: &Object) -> ModelCost {
    let number = |name: &str| cost.get(name).and_then(Value::as_f64).unwrap_or(0.0);
    ModelCost {
        input: number("input"),
        output: number("output"),
        cache_read: number("cacheRead"),
        cache_write: number("cacheWrite"),
        image_output: None,
        tiers: None,
    }
}

/// What the models of one provider in `models.json` take from it.
struct Defaults<'c> {
    provider_id: &'c str,
    /// Written in the file.
    own_api: Option<&'c str>,
    own_url: Option<&'c str>,
    /// Else the built-in provider's.
    api: &'c str,
    url: &'c str,
    compat: Option<&'c Object>,
    built_in: bool,
}

/// One of the `models` of a provider (`modelFromJson`). `earlier` are the ones before it.
fn model(from: &Defaults<'_>, definition: &Object, earlier: &[Model]) -> Option<Model> {
    let id = text(definition, "id").filter(|id| !id.is_empty())?;
    let own_api = text(definition, "api").or(from.own_api);
    let own_url = text(definition, "baseUrl").or(from.own_url);
    // A provider Pi does not ship has no defaults of its own: a model without an api or address
    // borrows an earlier model's.
    let lender = (!from.built_in).then(|| find_model_defaults(earlier, id, own_api)).flatten();
    let input = definition.get("input").and_then(Value::as_array);
    let mut model = Model {
        id: id.to_owned(),
        name: text(definition, "name").unwrap_or(id).to_owned(),
        api: own_api.or(lender.map(|lender| &*lender.api)).unwrap_or(from.api).to_owned(),
        provider: from.provider_id.to_owned(),
        base_url: own_url.or(lender.map(|lender| &*lender.base_url)).unwrap_or(from.url).to_owned(),
        reasoning: definition.get("reasoning").and_then(Value::as_bool).unwrap_or(false),
        input: input.map_or_else(
            || vec!["text".to_owned()],
            |kinds| kinds.iter().filter_map(|kind| kind.as_str().map(str::to_owned)).collect(),
        ),
        cost: definition.get("cost").and_then(Value::as_object).map(numbers).unwrap_or_default(),
        context_window: definition.get("contextWindow").and_then(Value::as_f64).unwrap_or(32_000.0),
        max_tokens: definition.get("maxTokens").and_then(Value::as_f64).unwrap_or(4096.0),
        compat: from.compat.cloned(),
        prompt_cache: definition.get("promptCache").and_then(Value::as_object).map(|cache| PromptCacheConfig {
            short: cache.get("short").and_then(Value::as_f64),
            long: cache.get("long").and_then(Value::as_f64),
        }),
        thinking_level_map: definition.get("thinkingLevelMap").and_then(Value::as_object).cloned(),
        ..Model::default()
    };
    merge_compat(&mut model.compat, definition.get("compat").and_then(Value::as_object));
    Some(model)
}

/// Whether `models.json` only adds to a built-in provider that this app has no transport for. With
/// an api of its own the name is just a name.
fn is_without_transport(id: &str, own_api: Option<&str>) -> bool {
    PROVIDERS_WITHOUT_TRANSPORT.contains(&id) && own_api.is_none_or(|api| api == id)
}

/// Adds the `providers` of `models.json` (`applyModelsJson`).
pub(super) fn apply(providers: &mut Vec<CliRegisteredProvider>, configured: &Object) {
    for (id, settings) in configured {
        let Some(settings) = settings.as_object() else { continue };
        let own_api = text(settings, "api").filter(|api| !api.is_empty());
        if is_without_transport(id, own_api) {
            continue;
        }
        let own_url = text(settings, "baseUrl").filter(|url| !url.is_empty());
        let existing = providers.iter().position(|provider| provider.id == **id);
        let (api, url) = match existing.map(|at| &providers[at]) {
            Some(built_in) => (built_in.api.clone(), built_in.base_url.clone()),
            None => (API_OPENAI_COMPLETIONS.to_owned(), String::new()),
        };
        let compat = settings.get("compat").and_then(Value::as_object);
        let defaults = Defaults {
            provider_id: id,
            own_api,
            own_url,
            api: own_api.unwrap_or(&api),
            url: own_url.unwrap_or(&url),
            compat,
            built_in: existing.is_some(),
        };
        let mut own_models = Vec::new();
        for definition in settings.get("models").and_then(Value::as_array).into_iter().flatten() {
            own_models.extend(definition.as_object().and_then(|one| model(&defaults, one, &own_models)));
        }
        let at = existing.unwrap_or_else(|| {
            providers.push(CliRegisteredProvider {
                id: id.to_string(),
                name: id.to_string(),
                api: String::new(),
                base_url: String::new(),
                api_key: None,
                can_refresh_models: false,
                models: Vec::new(),
                headers: ProviderHeaders::default(),
            });
            providers.len() - 1
        });
        let provider = &mut providers[at];
        provider.api = defaults.api.to_owned();
        provider.base_url = defaults.url.to_owned();
        provider.api_key = text(settings, "apiKey").map(str::to_owned);
        provider.headers = ProviderHeaders::read(settings);
        for model in &mut provider.models {
            if let Some(url) = own_url {
                url.clone_into(&mut model.base_url);
            }
            merge_compat(&mut model.compat, compat);
        }
        // The built-in models stay beside the ones of the file.
        for own in own_models {
            match provider.models.iter_mut().find(|model| model.id == own.id) {
                Some(slot) => *slot = own,
                None => provider.models.push(own),
            }
        }
        let overrides = settings.get("modelOverrides").and_then(Value::as_object);
        for model in &mut provider.models {
            let changes = overrides.and_then(|all| all.get(&model.id)).and_then(Value::as_object);
            merge_compat(&mut model.compat, changes.and_then(|one| one.get("compat")).and_then(Value::as_object));
            without_message_threads(model);
        }
    }
}

#[cfg(test)]
mod tests {
    use aiden_json::json;

    use super::*;

    /// The expected objects are Pi 1.8.0's (`mergeCompat`, `applyModelsJson`, `applyModelOverride`),
    /// with this app's own `supportsMessageThreads`.
    #[test]
    fn compat_is_merged_from_the_provider_to_the_model() {
        let configured = json!({
            "openrouter": {
                "compat": { "supportsStore": false, "openRouterRouting": { "only": ["a"], "sort": "price" } },
                "models": [{ "id": "own", "compat": { "supportsStore": true, "openRouterRouting": { "sort": "latency" } } }],
                "modelOverrides": { "own": { "compat": { "openRouterRouting": { "order": ["b"] }, "maxTokensField": "max_tokens" } } }
            }
        });
        let nowhere = Path::new("/nowhere/configured-models");
        let mut providers = builtin(nowhere);
        apply(&mut providers, configured.as_object().unwrap());
        let models = &providers.iter().find(|provider| provider.id == "openrouter").unwrap().models;
        let own = models.iter().find(|model| model.id == "own").unwrap();
        let merged = json!({ "supportsStore": true, "openRouterRouting": { "only": ["a"], "sort": "latency", "order": ["b"] },
            "maxTokensField": "max_tokens", "supportsMessageThreads": false });
        assert_eq!(own.compat.clone().map(Value::Object), Some(merged));
        // A built-in model keeps its own settings beside the provider's.
        let before = pinned_models("openrouter").into_iter().find(|model| model.compat.is_some()).unwrap();
        let after = models.iter().find(|model| model.id == before.id).unwrap().compat.clone().unwrap();
        assert_eq!(after.get("supportsStore"), Some(&json!(false)));
        for (name, value) in before.compat.unwrap().iter().filter(|(name, _)| !after_is_from_provider(name)) {
            assert_eq!(after.get(name), Some(value), "{name}");
        }
    }

    fn after_is_from_provider(name: &str) -> bool {
        ["supportsStore", "openRouterRouting"].contains(&name)
    }
}
