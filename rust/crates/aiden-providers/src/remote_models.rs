//! The paired-device model projection of `main/services/aiden-remote-models.ts`
//! (`AidenRemoteModelService.list` / `resolve`): which providers and models a phone may name, and
//! the thinking ladder and image capability each one runs with.
//!
//! The projection is data only; the remote server owns the protocol envelope. `list` keeps the
//! TS 900 KiB catalog budget (providers and models past it are left out, and an oversized
//! projection is refused). Provider artwork crosses as bounded normalized PNG data. The Agent
//! Slider projection (revision 70) is built by the remote server over this catalog
//! (`aiden-remote-server::catalog`), which reserves its bound through
//! [`RemoteModelSettings::agent_slider_reserve_bytes`] and attaches it as `agentSlider`.

#![allow(clippy::type_complexity, reason = "injected Pi closure signatures keep the TS dependency shape")]

use aiden_json::{Object, Value};
use aiden_provider_prefs::custom_model_options::custom_model_thinking_levels;
use aiden_provider_prefs::thinking::{ANTHROPIC, CODEX, GOOGLE, normalize_provider_thinking_level};
use aiden_provider_prefs::types::{Provider, ProviderModelMetadata};

/// A configured provider, as the app hands it to the projection.
pub type RemoteProvider = Provider;
use aiden_shared::generation_thinking::is_generation_thinking_level;

/// `MAX_REMOTE_MODEL_ID_LENGTH`.
pub const MAX_REMOTE_MODEL_ID_LENGTH: usize = 256;
/// `MAX_REMOTE_MODEL_CATALOG_BYTES`: the serialized projection's ceiling.
pub const MAX_REMOTE_MODEL_CATALOG_BYTES: usize = 900 * 1024;
/// `REMOTE_MODEL_CATALOG_RESERVE_BYTES`.
pub const REMOTE_MODEL_CATALOG_RESERVE_BYTES: usize = 4 * 1024;
/// The error `list` fails with when even the bounded projection is too large.
pub const REMOTE_MODEL_CATALOG_TOO_LARGE: &str = "The configured model catalog is too large for a paired device.";

/// Agent harnesses run only in chats open on the Mac, never from a paired device.
pub const ACP_HARNESS_PROVIDER_IDS: [&str; 1] = ["antigravity"];

/// The settings the projection reads (`AppSettings` subset).
#[derive(Debug, Clone, Default)]
pub struct RemoteModelSettings {
    /// `hiddenModelsByProvider`.
    pub hidden_models_by_provider: Option<Value>,
    /// `providerThinkingByModel`.
    pub provider_thinking_by_model: Option<Value>,
    /// `googleThinkingByModel`.
    pub google_thinking_by_model: Option<Value>,
    /// `codexThinkingByModel`.
    pub codex_thinking_by_model: Option<Value>,
    /// `anthropicThinkingByModel`.
    pub anthropic_thinking_by_model: Option<Value>,
    /// `lastProviderId`.
    pub last_provider_id: Option<String>,
    /// `lastModel`.
    pub last_model: Option<String>,
    /// `geminiUsageScope`.
    pub gemini_usage_scope: Option<String>,
    /// `lastThinkingLevel`.
    pub last_thinking_level: Option<String>,
    /// Whether the host has a readable Agent Slider (`readableAgentSlider(settings)`): a new
    /// chat then starts on the computer's last level, fitted.
    pub agent_slider: bool,
    /// `agentSliderBytesBound(slider)`: room the provider budget leaves for the slider.
    pub agent_slider_reserve_bytes: usize,
}

/// `AidenRemoteModelProjection`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteModelProjection {
    /// `id`.
    pub id: String,
    /// `label`.
    pub label: String,
    /// `supportsImages`.
    pub supports_images: bool,
    /// `thinkingLevels`.
    pub thinking_levels: Option<Vec<String>>,
    /// `defaultThinkingLevel`.
    pub default_thinking_level: Option<String>,
    /// `thinkingCanDisable`.
    pub thinking_can_disable: Option<bool>,
    /// `hidden`.
    pub hidden: bool,
}

/// `AidenRemoteProviderProjection`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteProviderProjection {
    /// `id`.
    pub id: String,
    /// `label`.
    pub label: String,
    /// `models`.
    pub models: Vec<RemoteModelProjection>,
    /// `artwork`: `{ mimeType: "image/png", dataBase64 }`, normalized and within the budget.
    pub artwork: Option<Value>,
}

/// `AidenRemoteModelsProjection`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteModelsProjection {
    /// `providers`.
    pub providers: Vec<RemoteProviderProjection>,
    /// `defaults` (`providerId` / `modelId`).
    pub defaults: Object,
}

impl RemoteModelProjection {
    /// The wire object, keys in the TS order (`hidden` and the thinking fields only when set).
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("id", Value::from(self.id.as_str()));
        out.insert("label", Value::from(self.label.as_str()));
        out.insert("supportsImages", Value::Bool(self.supports_images));
        if self.hidden {
            out.insert("hidden", Value::Bool(true));
        }
        if let Some(levels) = &self.thinking_levels {
            out.insert("thinkingLevels", Value::Array(levels.iter().map(|l| Value::from(l.as_str())).collect()));
            if let Some(level) = &self.default_thinking_level {
                out.insert("defaultThinkingLevel", Value::from(level.as_str()));
            }
            if let Some(can_disable) = self.thinking_can_disable {
                out.insert("thinkingCanDisable", Value::Bool(can_disable));
            }
        }
        Value::Object(out)
    }
}

impl RemoteProviderProjection {
    /// The wire object.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("id", Value::from(self.id.as_str()));
        out.insert("label", Value::from(self.label.as_str()));
        out.insert("models", Value::Array(self.models.iter().map(RemoteModelProjection::to_value).collect()));
        if let Some(artwork) = &self.artwork {
            out.insert("artwork", artwork.clone());
        }
        Value::Object(out)
    }
}

impl RemoteModelsProjection {
    /// The wire object (`{ providers, defaults }`).
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("providers", Value::Array(self.providers.iter().map(RemoteProviderProjection::to_value).collect()));
        out.insert("defaults", Value::Object(self.defaults.clone()));
        Value::Object(out)
    }
}

/// `Buffer.byteLength(JSON.stringify(value), "utf8")`.
fn json_bytes(value: &Value) -> usize {
    aiden_json::to_string(value).len()
}

/// The resolved model a remote turn runs on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedRemoteModel {
    /// `providerId`.
    pub provider_id: String,
    /// `modelId`.
    pub model_id: String,
    /// `thinkingLevels`.
    pub thinking_levels: Vec<String>,
    /// `supportsImages`.
    pub supports_images: bool,
}

fn js_len(value: &str) -> usize {
    value.encode_utf16().count()
}

fn bounded(value: &str, maximum: usize) -> String {
    value.chars().take(maximum).collect()
}

/// `isAcpHarnessProvider`.
pub fn is_acp_harness_provider(provider_id: &str) -> bool {
    ACP_HARNESS_PROVIDER_IDS.contains(&provider_id)
}

/// `acpHarnessUnavailableReason(providerId)` for a harness provider.
pub fn acp_harness_unavailable_reason(provider_id: &str) -> String {
    let label = if provider_id == "antigravity" { "Google Antigravity" } else { "This provider" };
    format!("{label} runs only in chats you have open on this computer. Choose another model here.")
}

/// `isModelHidden`.
pub fn is_model_hidden(hidden: Option<&Value>, provider_id: &str, model_id: &str) -> bool {
    let Some(rule) = hidden.and_then(|h| h.get(provider_id)) else { return false };
    if let Some(list) = rule.as_array() {
        return list.iter().any(|id| id.as_str().is_some_and(|id| id == "*" || id == model_id));
    }
    if rule.get("policyHidden").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    let exception = rule
        .get("exceptions")
        .and_then(Value::as_array)
        .is_some_and(|exceptions| exceptions.iter().any(|id| id.as_str() == Some(model_id)));
    if rule.get("defaultVisibility").and_then(Value::as_str) == Some("hidden") { !exception } else { exception }
}

fn saved_level(settings: &RemoteModelSettings, provider_id: &str, model_id: &str) -> Option<String> {
    let map = match provider_id {
        "google" => settings.google_thinking_by_model.as_ref(),
        "openai-codex" => settings.codex_thinking_by_model.as_ref(),
        "anthropic" => settings.anthropic_thinking_by_model.as_ref(),
        _ => settings.provider_thinking_by_model.as_ref().and_then(|m| m.get(provider_id)),
    }?;
    map.get(model_id).and_then(Value::as_str).map(str::to_owned)
}

/// `fittedThinkingLevel(providerId, levels, requested)`: the level `requested` runs with on a
/// model offering `levels`, as the model defaults are fitted. `None` when it offers no levels.
pub fn fitted_thinking_level(provider_id: &str, levels: &[String], requested: Option<&str>) -> Option<String> {
    let family = |is: fn(&str) -> bool| levels.iter().filter(|l| is(l)).cloned().collect::<Vec<_>>();
    let subset = match provider_id {
        "google" => family(|l| GOOGLE.is_level_str(l)),
        "openai-codex" => family(|l| CODEX.is_level_str(l)),
        "anthropic" => family(|l| ANTHROPIC.is_level_str(l)),
        _ => levels.to_vec(),
    };
    if levels.is_empty() {
        return None;
    }
    mapped_level(provider_id, &subset, requested).or_else(|| match provider_id {
        "google" => Some("off".to_owned()),
        "openai-codex" => Some("medium".to_owned()),
        "anthropic" => Some("high".to_owned()),
        _ => None,
    })
}

/// `normalize<Family>ThinkingLevel` over an explicit subset (the level list has already been
/// filtered by the family's own level grammar).
fn mapped_level(provider_id: &str, levels: &[String], requested: Option<&str>) -> Option<String> {
    if levels.is_empty() {
        return None;
    }
    let contains = |level: &str| levels.iter().any(|l| l == level);
    let chosen = match provider_id {
        "google" => {
            if requested.is_some_and(|value| GOOGLE.is_level_str(value) && contains(value)) {
                requested.unwrap_or_default()
            } else {
                levels.first().map(String::as_str).unwrap_or("off")
            }
        }
        "openai-codex" => {
            if requested.is_some_and(|value| CODEX.is_level_str(value) && contains(value)) {
                requested.unwrap_or_default()
            } else if contains("medium") {
                "medium"
            } else {
                levels.first().map(String::as_str).unwrap_or("medium")
            }
        }
        "anthropic" => {
            if requested.is_some_and(|value| ANTHROPIC.is_level_str(value) && contains(value)) {
                requested.unwrap_or_default()
            } else if contains("high") {
                "high"
            } else {
                levels.first().map(String::as_str).unwrap_or("high")
            }
        }
        _ => {
            let refs: Vec<&str> = levels.iter().map(String::as_str).collect();
            return Some(normalize_provider_thinking_level(&refs, requested).to_owned());
        }
    };
    Some(chosen.to_owned())
}

fn configured_levels(provider: &Provider, metadata: Option<&ProviderModelMetadata>) -> Option<Vec<String>> {
    if provider.kind != "openai" {
        return None;
    }
    let overrides = metadata?.overrides.as_ref()?;
    overrides.get("effortControl")?;
    let options =
        aiden_provider_prefs::custom_model_options::parse_custom_model_options(Some(overrides)).ok().flatten();
    Some(custom_model_thinking_levels(options.as_ref()).unwrap_or_default().into_iter().map(str::to_owned).collect())
}

fn project_model(provider: &Provider, model_id: &str, settings: &RemoteModelSettings) -> RemoteModelProjection {
    let metadata = provider.metadata(model_id);
    let configured = configured_levels(provider, metadata);
    let raw_levels =
        configured.clone().or_else(|| metadata.and_then(|m| m.thinking_levels.clone())).unwrap_or_default();
    let levels: Vec<String> = raw_levels
        .into_iter()
        .take(8)
        .map(|level| bounded(&level, 32))
        .filter(|level| is_generation_thinking_level(level))
        .collect();
    let has_levels = !levels.is_empty();
    let saved = saved_level(settings, &provider.id, model_id);
    let default_level = mapped_level(&provider.id, &levels, saved.as_deref());
    let vision = metadata
        .and_then(|m| m.overrides.as_ref().and_then(|o| o.get("vision")).and_then(Value::as_bool).or(m.vision))
        == Some(true)
        && metadata.and_then(|m| m.overrides.as_ref().and_then(|o| o.get("maxImages")).and_then(Value::as_f64))
            != Some(0.0);
    // Only a model with levels carries `thinkingCanDisable`.
    let thinking_can_disable = has_levels.then(|| match &configured {
        Some(_) => levels.iter().any(|level| level == "off"),
        None => metadata.is_none_or(|m| m.thinking_can_disable != Some(false)),
    });
    RemoteModelProjection {
        id: model_id.to_owned(),
        label: bounded(metadata.and_then(|m| m.name.as_deref()).unwrap_or(model_id), 256),
        supports_images: vision,
        hidden: is_model_hidden(settings.hidden_models_by_provider.as_ref(), &provider.id, model_id),
        thinking_levels: has_levels.then_some(levels),
        default_thinking_level: if has_levels { default_level } else { None },
        thinking_can_disable,
    }
}

/// `AidenRemoteModelService`.
pub struct RemoteModelService {
    list_providers: Box<dyn Fn() -> Result<Vec<Provider>, String> + Send + Sync>,
    get_settings: Box<dyn Fn() -> Result<RemoteModelSettings, String> + Send + Sync>,
}

impl RemoteModelService {
    /// Over the app's provider list and settings.
    pub fn new(
        list_providers: Box<dyn Fn() -> Result<Vec<Provider>, String> + Send + Sync>,
        get_settings: Box<dyn Fn() -> Result<RemoteModelSettings, String> + Send + Sync>,
    ) -> Self {
        Self { list_providers, get_settings }
    }

    /// `list`.
    pub fn list(&self) -> Result<RemoteModelsProjection, String> {
        let configured = (self.list_providers)()?;
        let settings = (self.get_settings)()?;
        let mut serialized_bytes = r#"{"providers":[],"defaults":{}}"#.len()
            + REMOTE_MODEL_CATALOG_RESERVE_BYTES
            + settings.agent_slider_reserve_bytes;
        let mut providers = Vec::new();
        for provider in &configured {
            if (!provider.has_key && provider.needs_key)
                // Agent harnesses run only in chats open on the Mac, never from a phone.
                || is_acp_harness_provider(&provider.id)
                || provider.id.is_empty()
                || js_len(&provider.id) > MAX_REMOTE_MODEL_ID_LENGTH
            {
                continue;
            }
            let mut projected = RemoteProviderProjection {
                id: provider.id.clone(),
                label: bounded(&provider.label, 256),
                models: Vec::new(),
                artwork: None,
            };
            let base_bytes = json_bytes(&projected.to_value()) + 1;
            if serialized_bytes + base_bytes > MAX_REMOTE_MODEL_CATALOG_BYTES {
                break;
            }
            serialized_bytes += base_bytes;
            let mut artwork_bytes = 0;
            if let Some(artwork) = provider.artwork.as_ref().and_then(crate::artwork::normalize_provider_artwork) {
                let bytes = json_bytes(&artwork) + 12;
                if serialized_bytes + bytes <= MAX_REMOTE_MODEL_CATALOG_BYTES {
                    projected.artwork = Some(artwork);
                    serialized_bytes += bytes;
                    artwork_bytes = bytes;
                }
            }
            for id in &provider.models {
                if id.is_empty()
                    || js_len(id) > MAX_REMOTE_MODEL_ID_LENGTH
                    || provider.metadata(id).and_then(|m| m.model_type.as_deref()) == Some("embedding")
                {
                    continue;
                }
                let model = project_model(provider, id, &settings);
                let model_bytes = json_bytes(&model.to_value()) + 1;
                if serialized_bytes + model_bytes > MAX_REMOTE_MODEL_CATALOG_BYTES {
                    break;
                }
                projected.models.push(model);
                serialized_bytes += model_bytes;
            }
            if projected.models.is_empty() {
                serialized_bytes -= base_bytes + artwork_bytes;
            } else {
                providers.push(projected);
            }
        }
        let chosen = settings.last_provider_id.as_deref().filter(|id| !id.is_empty());
        let mut startable = providers.iter().filter(|provider| provider.models.iter().any(|model| !model.hidden));
        // Main goes on to the first other provider when the chosen one can't answer (ELECTRON-DEFECTS.md).
        let selected = startable.find(|provider| chosen.is_none_or(|chosen| provider.id == chosen));
        let provider_default = selected
            .and_then(|selected| configured.iter().find(|entry| entry.id == selected.id))
            .and_then(|entry| entry.default_model.as_deref());
        let selected_model = selected
            .and_then(|provider| {
                provider
                    .models
                    .iter()
                    .find(|model| Some(model.id.as_str()) == settings.last_model.as_deref() && !model.hidden)
            })
            .or_else(|| {
                selected.and_then(|provider| {
                    provider.models.iter().find(|model| Some(model.id.as_str()) == provider_default && !model.hidden)
                })
            })
            .or_else(|| selected.and_then(|provider| provider.models.iter().find(|model| !model.hidden)));
        let mut defaults = Object::new();
        // A chosen provider that can't answer is still named, without a model: the phones then show no
        // model and ask for one. Without a `providerId` they would start on the first listed provider.
        if let Some(provider_id) = selected.map(|provider| provider.id.as_str()).or(chosen) {
            defaults.insert("providerId", Value::from(provider_id));
        }
        if let Some(model) = selected_model {
            defaults.insert("modelId", Value::from(model.id.as_str()));
        }
        // With a slider, a new chat starts on the computer's last stop, level included, but only
        // when the default is exactly that last model.
        if settings.agent_slider
            && let (Some(provider), Some(model), Some(level)) =
                (selected, selected_model, settings.last_thinking_level.as_deref())
            && Some(provider.id.as_str()) == settings.last_provider_id.as_deref()
            && Some(model.id.as_str()) == settings.last_model.as_deref()
        {
            let levels: Vec<String> = model
                .thinking_levels
                .clone()
                .unwrap_or_default()
                .into_iter()
                .filter(|level| is_generation_thinking_level(level))
                .collect();
            if let Some(fitted) = fitted_thinking_level(&provider.id, &levels, Some(level)) {
                defaults.insert("thinkingLevel", Value::from(fitted.as_str()));
            }
        }
        let projection = RemoteModelsProjection { providers, defaults };
        if json_bytes(&projection.to_value()) > MAX_REMOTE_MODEL_CATALOG_BYTES {
            return Err(REMOTE_MODEL_CATALOG_TOO_LARGE.to_owned());
        }
        Ok(projection)
    }

    /// `resolve`: the provider and model a remote turn may name.
    pub fn resolve(&self, provider_id: Option<&str>, model_id: Option<&str>) -> Result<ResolvedRemoteModel, String> {
        self.resolve_with(provider_id, model_id, false)
    }

    /// `resolve(providerId, modelId, { allowExistingPinnedGemini })`: a chat already pinned to a
    /// Google model keeps running while Gemini is configured for transcription only.
    pub fn resolve_with(
        &self,
        provider_id: Option<&str>,
        model_id: Option<&str>,
        allow_existing_pinned_gemini: bool,
    ) -> Result<ResolvedRemoteModel, String> {
        if let Some(provider_id) = provider_id
            && is_acp_harness_provider(provider_id)
        {
            return Err(acp_harness_unavailable_reason(provider_id));
        }
        let projection = self.list()?;
        let settings = (self.get_settings)()?;
        // A named provider or model is looked up as named, never replaced by the default.
        let wanted_provider = provider_id.or_else(|| projection.defaults.get("providerId").and_then(Value::as_str));
        let provider = wanted_provider.and_then(|id| projection.providers.iter().find(|candidate| candidate.id == id));
        let model = provider.and_then(|provider| {
            model_id
                .or_else(|| projection.defaults.get("modelId").and_then(Value::as_str))
                .and_then(|id| provider.models.iter().find(|candidate| candidate.id == id))
        });
        let (Some(provider), Some(model)) = (provider, model) else {
            return Err("Choose a configured Aiden provider and model before starting this turn.".to_owned());
        };
        if settings.gemini_usage_scope.as_deref() == Some("transcription_only")
            && !allow_existing_pinned_gemini
            && matches!(provider.id.as_str(), "gemini" | "google")
        {
            return Err("Google chat models are off while Gemini is configured for transcription only.".to_owned());
        }
        Ok(ResolvedRemoteModel {
            provider_id: provider.id.clone(),
            model_id: model.id.clone(),
            thinking_levels: model.thinking_levels.clone().unwrap_or_default(),
            supports_images: model.supports_images,
        })
    }
}

#[cfg(test)]
mod budget_tests {
    use super::*;

    #[test]
    fn list_stops_adding_models_at_the_paired_device_catalog_budget() {
        let models: Vec<String> = (0..6000).map(|i| format!("{i:0>6}-{}", "m".repeat(200))).collect();
        let provider = Provider {
            id: "custom:big".to_owned(),
            kind: "openai".to_owned(),
            label: "Big".to_owned(),
            models: models.clone(),
            needs_key: false,
            ..Provider::default()
        };
        let small = Provider { id: "custom:after".to_owned(), models: vec!["after".to_owned()], ..provider.clone() };
        let service = RemoteModelService::new(
            Box::new(move || Ok(vec![provider.clone(), small.clone()])),
            Box::new(|| Ok(RemoteModelSettings::default())),
        );
        let projection = service.list().unwrap();
        let bytes = json_bytes(&projection.to_value());
        // Close to the ceiling (models stop only when the next would not fit), never over it.
        assert!(bytes <= MAX_REMOTE_MODEL_CATALOG_BYTES, "{bytes}");
        assert!(bytes > MAX_REMOTE_MODEL_CATALOG_BYTES - 2 * REMOTE_MODEL_CATALOG_RESERVE_BYTES, "{bytes}");
        let kept = &projection.providers[0].models;
        assert!(kept.len() < models.len() && kept.len() > 1000, "{}", kept.len());
        assert_eq!(
            kept.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            models[..kept.len()].iter().map(String::as_str).collect::<Vec<_>>()
        );
        // A later provider small enough for the room left is still offered, as in TS.
        assert!(projection.providers.iter().skip(1).all(|p| p.id == "custom:after"));
    }
}
