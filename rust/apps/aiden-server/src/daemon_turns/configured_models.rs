//! The providers of a [`super::CliModelRuntime`]: Pi's built-in ones with the lists that
//! `aiden catalog refresh` saved, and what `<agentDir>/models.json` adds or changes
//! (Pi's `provider-composer.ts`).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_core::EnvSnapshot;
use aiden_json::{Object, Value};
use aiden_pi_ai::catalog::{builtin_provider_ids, model_not_supported, pinned_models, provider_not_supported};
use aiden_pi_ai::prompt_cache_lifetimes::PromptCacheConfig;
use aiden_pi_ai::transport::{can_reach, speaks};
use aiden_pi_ai::types::{API_ANTHROPIC_MESSAGES, API_GOOGLE_GENERATIVE_AI, API_OPENAI_COMPLETIONS, Model, ModelCost};
use aiden_providers::bundled_catalog::shipped_catalog;
use aiden_providers::catalog::{CatalogProvider, with_working_limits};
use aiden_providers::generation_runtime::without_message_threads;
use aiden_remote_server::catalog::RemoteModels;

use super::model_lists::saved_lists;
use super::request_headers::ProviderHeaders;
use super::{CliModelRuntime, CliRegisteredProvider, lock, read_json_optional};

/// Pi's built-in providers.
pub(super) fn builtin(agent_dir: &Path) -> Vec<CliRegisteredProvider> {
    let saved = saved_lists(agent_dir);
    builtin_provider_ids()
        .into_iter()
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
                own_lengths: BTreeSet::new(),
            }
        })
        .collect()
}

impl CliRegisteredProvider {
    /// The model as a turn uses it: one of Pi's with the context a chat should use of it, unless
    /// `models.json` sets its context length.
    pub(super) fn working_model(&self, id: &str) -> Option<Model> {
        let model = self.models.iter().find(|model| model.id == id)?.clone();
        if !self.can_refresh_models || self.own_lengths.contains(id) {
            return Some(model);
        }
        let provider = CatalogProvider::new(&self.id, &model.base_url);
        Some(with_working_limits(&shipped_catalog(), &provider, model))
    }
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

/// Adds the `providers` of `models.json` (`applyModelsJson`).
pub(super) fn apply(providers: &mut Vec<CliRegisteredProvider>, configured: &Object) {
    for (id, settings) in configured {
        let Some(settings) = settings.as_object() else { continue };
        let own_api = text(settings, "api").filter(|api| !api.is_empty());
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
                own_lengths: BTreeSet::new(),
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
            provider.own_lengths.insert(own.id.clone());
            match provider.models.iter_mut().find(|model| model.id == own.id) {
                Some(slot) => *slot = own,
                None => provider.models.push(own),
            }
        }
        let overrides = settings.get("modelOverrides").and_then(Value::as_object);
        for model in &mut provider.models {
            let changes = overrides.and_then(|all| all.get(&model.id)).and_then(Value::as_object);
            merge_compat(&mut model.compat, changes.and_then(|one| one.get("compat")).and_then(Value::as_object));
            let number = |name: &str| changes.and_then(|one| one.get(name)).and_then(Value::as_f64);
            if let Some(length) = number("contextWindow") {
                model.context_window = length;
                provider.own_lengths.insert(model.id.clone());
            }
            model.max_tokens = number("maxTokens").unwrap_or(model.max_tokens);
            without_message_threads(model);
        }
    }
}

/// What [`take_unreachable`] took out, to tell a person who still has one of them chosen.
#[derive(Default)]
pub(super) struct Unreachable {
    /// Providers with no model left, by id and name.
    providers: Vec<(String, String)>,
    /// Models of the other providers: the provider's id, then the model.
    models: Vec<(String, String, Model)>,
}

impl Unreachable {
    /// Why nothing answers for this model, when that is because this app can't send to it.
    pub fn reason(&self, provider_id: &str, model_id: &str) -> Option<String> {
        if let Some((_, name)) = self.providers.iter().find(|(id, _)| id == provider_id) {
            return Some(provider_not_supported(name));
        }
        let taken = self.models.iter().find(|(id, _, model)| id == provider_id && model.id == model_id);
        taken.map(|(_, provider, model)| model_not_supported(&model.name, provider))
    }
}

/// Takes out the models that this app can't send to, and the providers that have none left. What is
/// in the files stays. A provider that a person set up without naming models stays if a model of it
/// would work, and one without an address stays too: that is for the person to repair.
pub(super) fn take_unreachable(providers: &mut Vec<CliRegisteredProvider>) -> Unreachable {
    let mut taken = Unreachable::default();
    providers.retain_mut(|provider| {
        let built_in = provider.can_refresh_models;
        let id = provider.id.clone();
        let works = |api: &str, address: &str| can_reach(&id, api, address) || (!built_in && speaks(api));
        let models = std::mem::take(&mut provider.models).into_iter();
        let (kept, out): (Vec<Model>, Vec<Model>) = models.partition(|model| works(&model.api, &model.base_url));
        let stays = !kept.is_empty() || works(&provider.api, &provider.base_url);
        provider.models = kept;
        if stays {
            taken.models.extend(out.into_iter().map(|model| (provider.id.clone(), provider.name.clone(), model)));
        } else {
            taken.providers.push((provider.id.clone(), provider.name.clone()));
        }
        stays
    });
    taken
}

impl CliModelRuntime {
    /// Why [`Self::get_model`] has no such model: this app can't send to it, or what `otherwise` says.
    pub(crate) fn unavailable(&self, provider_id: &str, model_id: &str, otherwise: impl FnOnce() -> String) -> String {
        self.unsupported(provider_id, model_id).unwrap_or_else(otherwise)
    }

    /// Why this app can't send to a model that [`Self::get_model`] doesn't have, if that is why.
    fn unsupported(&self, provider_id: &str, model_id: &str) -> Option<String> {
        lock(&self.inner).unreachable.reason(provider_id, model_id)
    }
}

/// The model for new work, by the names the catalog reads (`getSettings`, remote-chats.ts:132-138): the
/// agent profile calls them `defaultProvider` and `defaultModel`.
fn chosen_model(settings: Option<&Value>) -> Value {
    let mut chosen = Object::new();
    for (from, to) in [("defaultProvider", "lastProviderId"), ("defaultModel", "lastModel")] {
        if let Some(value) = settings.and_then(|settings| settings.get(from)) {
            chosen.insert(to, value.clone());
        }
    }
    Value::Object(chosen)
}

/// Builds a live [`RemoteModels`] (`impl ModelsPort`) backed by [`CliModelRuntime`] and
/// `<agentDir>/settings.json`, returning `{ providers, defaults }` matching
/// `aiden-remote-server`'s `catalog::models(&providers)`.
///
/// Re-reads `auth.json`, `models.json`, and `settings.json` on each request so credential and
/// model changes take effect immediately without restarting `aiden serve`.
pub fn cli_remote_models(agent_dir: PathBuf, env: EnvSnapshot) -> RemoteModels {
    let settings = agent_dir.join("settings.json");
    let open = Arc::new(move || CliModelRuntime::open_with_env(&agent_dir, env.clone()));
    let runtime = Arc::clone(&open);
    RemoteModels::new(
        Arc::new(move || runtime().map(|runtime| runtime.list_available_providers()).unwrap_or_default()),
        Arc::new(move || chosen_model(read_json_optional(&settings).ok().flatten().as_ref())),
    )
    .with_unsupported(Arc::new(move |provider_id, model_id| {
        open().ok()?.unsupported(provider_id, model_id.unwrap_or_default())
    }))
}

#[cfg(test)]
mod tests {
    use aiden_json::json;

    use super::*;

    /// The expected objects are Pi 1.10.0's (`mergeCompat`, `applyModelsJson`, `applyModelOverride`),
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

    #[test]
    fn a_turn_uses_what_models_json_sets_for_a_built_in_model_and_else_less_than_all() {
        let configured = json!({
            "anthropic": {
                "models": [{ "id": "claude-opus-4-6", "contextWindow": 900_000 }],
                "modelOverrides": { "claude-opus-5-5": { "contextWindow": 1_000_000, "maxTokens": 64_000 } }
            }
        });
        let mut providers = builtin(Path::new("/nowhere/configured-models"));
        let used = |providers: &[CliRegisteredProvider], provider: &str, id: &str| {
            let provider = providers.iter().find(|one| one.id == provider).unwrap();
            let model = provider.working_model(id).unwrap();
            (model.context_window, model.max_tokens)
        };
        assert_eq!(used(&providers, "anthropic", "claude-opus-5-5"), (384_000.0, 128_000.0));
        assert_eq!(used(&providers, "openai", "gpt-6.2-sol-healthcare").0, 500_000.0);
        assert_eq!(used(&providers, "openai", "gpt-5.5").0, 272_000.0);
        apply(&mut providers, configured.as_object().unwrap());
        assert_eq!(used(&providers, "anthropic", "claude-opus-5-5"), (1_000_000.0, 64_000.0));
        assert_eq!(used(&providers, "anthropic", "claude-opus-4-6").0, 900_000.0);
        assert_eq!(used(&providers, "anthropic", "claude-sonnet-5-5").0, 384_000.0);
    }

    /// What a chat's turn is given, from the files in the agent folder.
    #[test]
    fn the_runtime_gives_a_turn_the_capped_model() {
        let dir = tempfile::tempdir().unwrap();
        let env = EnvSnapshot::from_pairs([("ANTHROPIC_API_KEY".to_owned(), "key".to_owned())]);
        let given = || {
            let runtime = CliModelRuntime::open_with_env(dir.path(), env.clone()).unwrap();
            runtime.get_model("anthropic", "claude-opus-5-5").unwrap().0
        };
        let model = given();
        assert_eq!(model.context_window, 384_000.0);
        assert!(model.input.iter().any(|kind| kind == "pdf"));
        let own = r#"{"providers":{"anthropic":{"modelOverrides":{"claude-opus-5-5":{"contextWindow":1000000}}}}}"#;
        std::fs::write(dir.path().join("models.json"), own).unwrap();
        assert_eq!(given().context_window, 1_000_000.0);
    }

    fn after_is_from_provider(name: &str) -> bool {
        ["supportsStore", "openRouterRouting"].contains(&name)
    }
}
