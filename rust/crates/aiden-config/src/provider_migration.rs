//! `provider-config-migration-core.ts`: retire untouched pre-Pi cloud presets and move every
//! retained connection into Aiden's reserved `custom:` namespace, recording each move as a
//! provider alias so chats, caches, keys and preferences can follow it.
//!
//! Providers are kept as [`Value`] records in JavaScript key order, so fields this build does
//! not know survive the migration byte for byte.

use std::collections::HashSet;

use aiden_json::{Object, Value};
use aiden_shared::js;
use sha2::{Digest, Sha256};

use crate::guards::{MAX_CONFIG_ID_LENGTH, js_len};

/// `CUSTOM_PROVIDER_ID_PREFIX`.
pub const CUSTOM_PROVIDER_ID_PREFIX: &str = "custom:";

const GOOGLE_PROVIDER_ID: &str = aiden_shared::google_provider::GOOGLE_PROVIDER_ID;
const ANTHROPIC_DEFAULT_MODELS: [&str; 3] = ["claude-sonnet-5", "claude-opus-4-8", "claude-haiku-4-5"];
const GOOGLE_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";
const GOOGLE_DEFAULT_MODEL: &str = "gemini-2.5-flash";

/// IDs Aiden persisted before Pi became the cloud-provider authority.
const LEGACY_PI_PROVIDER_IDS: [&str; 6] = ["openai", "anthropic", GOOGLE_PROVIDER_ID, "gemini", "deepseek", "moonshot"];

/// IDs shipped briefly by onboarding before local presets adopted their reserved identities.
const RELEASED_ONBOARDING_LOCAL_PROVIDER_IDS: [(&str, &str); 2] =
    [("custom:onboarding-lmstudio", "custom:lmstudio"), ("custom:onboarding-ollama", "custom:ollama")];

/// The only older stock list we can safely recognize as Aiden's own preset.
const LEGACY_ANTHROPIC_PRESET_MODELS: [&str; 3] =
    ["claude-sonnet-4-20250514", "claude-3-7-sonnet-latest", "claude-3-5-haiku-latest"];

fn legacy_base_url(id: &str) -> Option<&'static str> {
    Some(match id {
        "openai" => "https://api.openai.com/v1",
        "anthropic" => "https://api.anthropic.com/v1",
        "google" | "gemini" => GOOGLE_BASE_URL,
        "deepseek" => "https://api.deepseek.com/v1",
        "moonshot" => "https://api.moonshot.ai/v1",
        _ => return None,
    })
}

fn legacy_preset_models(id: &str) -> Option<&'static [&'static str]> {
    Some(match id {
        "openai" => &["gpt-4o", "gpt-4o-mini", "gpt-4.1", "o3-mini"],
        "anthropic" => &ANTHROPIC_DEFAULT_MODELS,
        "deepseek" => &["deepseek-chat", "deepseek-reasoner"],
        "moonshot" => &["kimi-k2-0711-preview", "moonshot-v1-128k", "moonshot-v1-32k"],
        _ => return None,
    })
}

fn legacy_preset_default_model(id: &str) -> Option<&'static str> {
    Some(match id {
        "openai" => "gpt-4o",
        "anthropic" => ANTHROPIC_DEFAULT_MODELS[0],
        "google" | "gemini" => GOOGLE_DEFAULT_MODEL,
        "deepseek" => "deepseek-chat",
        "moonshot" => "kimi-k2-0711-preview",
        _ => return None,
    })
}

fn legacy_preset_label(id: &str) -> Option<&'static str> {
    Some(match id {
        "openai" => "OpenAI",
        "anthropic" => "Anthropic (Claude)",
        "google" | "gemini" => "Google Gemini",
        "deepseek" => "DeepSeek",
        "moonshot" => "Moonshot (Kimi)",
        _ => return None,
    })
}

/// `LegacyGooglePresetCatalog`: the bundled Google catalog an untouched preset matched.
#[derive(Clone, Debug, PartialEq)]
pub struct LegacyGooglePresetCatalog {
    /// `googleProviderModelIds()`.
    pub models: Vec<String>,
    /// `googleProviderModelMetadata()`, in catalog order.
    pub metadata: Value,
}

impl LegacyGooglePresetCatalog {
    /// The catalog this build bundles (`google-provider.ts`).
    #[must_use]
    pub fn bundled() -> Self {
        let entries = aiden_providers::pi_metadata::google_provider_model_metadata();
        let models = entries.iter().map(|(id, _)| id.clone()).collect();
        let metadata: Object = entries
            .into_iter()
            .map(|(id, metadata)| (id, aiden_json::to_value(&metadata).unwrap_or(Value::Null)))
            .collect();
        Self { models, metadata: Value::Object(metadata) }
    }
}

/// `ProviderConfigMigrationShape`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProviderConfigMigrationShape {
    /// Stored providers (intent and cache composed).
    pub providers: Vec<Value>,
    /// `settings.lastProviderId`.
    pub last_provider_id: Option<String>,
    /// Legacy custom ID -> reserved custom ID. Persisted so every consumer agrees.
    pub provider_id_aliases: Option<Object>,
}

/// `isCustomProviderId`.
#[must_use]
pub fn is_custom_provider_id(provider_id: &str) -> bool {
    provider_id.starts_with(CUSTOM_PROVIDER_ID_PREFIX) && js_len(provider_id) > js_len(CUSTOM_PROVIDER_ID_PREFIX)
}

/// `customProviderId`.
#[must_use]
pub fn custom_provider_id(provider_id: &str) -> String {
    let normalized = js::trim(provider_id);
    if is_custom_provider_id(normalized) {
        normalized.to_owned()
    } else {
        format!("{CUSTOM_PROVIDER_ID_PREFIX}{}", if normalized.is_empty() { "connection" } else { normalized })
    }
}

fn str_of<'a>(provider: &'a Value, key: &str) -> Option<&'a str> {
    provider.get(key).and_then(Value::as_str)
}

fn string_list(provider: &Value, key: &str) -> Vec<String> {
    provider
        .get(key)
        .and_then(Value::as_array)
        .map(|list| list.iter().map(|v| v.as_str().map(str::to_owned).unwrap_or_default()).collect())
        .unwrap_or_default()
}

fn exactly_equal(left: &[String], right: &[&str]) -> bool {
    left.len() == right.len() && left.iter().zip(right).all(|(l, r)| l == r)
}

fn has_only_expected_metadata(provider: &Value, google: Option<&LegacyGooglePresetCatalog>) -> bool {
    let id = str_of(provider, "id").unwrap_or_default();
    let metadata = provider.get("modelMetadata");
    if id == GOOGLE_PROVIDER_ID || id == "gemini" {
        let Some(google) = google else { return false };
        // `JSON.stringify` equality: key order counts, `undefined` never equals an object.
        return metadata.is_some_and(|m| aiden_json::to_string(m) == aiden_json::to_string(&google.metadata));
    }
    match metadata {
        None | Some(Value::Null) => true,
        Some(Value::Object(o)) => o.is_empty(),
        Some(_) => false,
    }
}

fn has_expected_preset_models(provider: &Value, models: &[&str]) -> bool {
    let listed = string_list(provider, "models");
    if exactly_equal(&listed, models) {
        return true;
    }
    str_of(provider, "id") == Some("anthropic")
        && str_of(provider, "defaultModel") == Some(LEGACY_ANTHROPIC_PRESET_MODELS[0])
        && exactly_equal(&listed, &LEGACY_ANTHROPIC_PRESET_MODELS)
}

fn has_expected_preset_default(provider: &Value, expected: Option<&str>) -> bool {
    let default = str_of(provider, "defaultModel");
    (expected.is_some() && default == expected)
        || (str_of(provider, "id") == Some("anthropic") && default == Some(LEGACY_ANTHROPIC_PRESET_MODELS[0]))
}

/// Remove only a byte-for-byte logical seeded preset. A user-saved model list, default, label,
/// auth requirement, deployment, or metadata is a real custom connection even when it still
/// points at the vendor's canonical URL.
fn is_untouched_pi_preset(provider: &Value, google: Option<&LegacyGooglePresetCatalog>) -> bool {
    let id = str_of(provider, "id").unwrap_or_default();
    let google_models: Vec<&str>;
    let models: Option<&[&str]> = if id == GOOGLE_PROVIDER_ID || id == "gemini" {
        google_models = google.map(|g| g.models.iter().map(String::as_str).collect()).unwrap_or_default();
        google.map(|_| google_models.as_slice())
    } else {
        legacy_preset_models(id)
    };
    provider.get("isPreset") == Some(&Value::Bool(true))
        && legacy_base_url(id).is_some_and(|url| str_of(provider, "baseUrl") == Some(url))
        && legacy_preset_label(id).is_some_and(|label| str_of(provider, "label") == Some(label))
        && has_expected_preset_default(provider, legacy_preset_default_model(id))
        && provider.get("needsKey") == Some(&Value::Bool(true))
        && str_of(provider, "deployment") == Some("hosted")
        && models.is_some_and(|models| has_expected_preset_models(provider, models))
        && has_only_expected_metadata(provider, google)
}

/// `needsLegacyGooglePresetCatalog`.
#[must_use]
pub fn needs_legacy_google_preset_catalog(providers: &[Value]) -> bool {
    providers.iter().any(|provider| {
        provider.get("isPreset") == Some(&Value::Bool(true))
            && matches!(str_of(provider, "id"), Some(id) if id == GOOGLE_PROVIDER_ID || id == "gemini")
    })
}

/// `s.slice(0, n)` in UTF-16 units.
fn js_slice_to(s: &str, n: usize) -> String {
    let units: Vec<u16> = s.encode_utf16().take(n).collect();
    String::from_utf16_lossy(&units)
}

fn unique_custom_id(source_id: &str, used: &mut HashSet<String>) -> String {
    let unbounded = custom_provider_id(source_id);
    let digest: String = Sha256::digest(unbounded.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    let digest = &digest[..12];
    let base = if js_len(&unbounded) <= MAX_CONFIG_ID_LENGTH {
        unbounded
    } else {
        format!("{}-{digest}", js_slice_to(&unbounded, MAX_CONFIG_ID_LENGTH - digest.len() - 1))
    };
    let mut candidate = base.clone();
    let mut suffix = 2;
    while used.contains(&candidate) {
        let collision = format!("-{suffix}");
        suffix += 1;
        candidate = format!("{}{collision}", js_slice_to(&base, MAX_CONFIG_ID_LENGTH - collision.len()));
    }
    used.insert(candidate.clone());
    candidate
}

fn own_alias<'a>(aliases: &'a Object, source: &str) -> Option<&'a str> {
    aliases.get(source).and_then(Value::as_str)
}

/// The end of `source`'s alias chain; `None` when it has no alias or the chain cycles.
#[must_use]
pub fn terminal_alias(aliases: &Object, source: &str) -> Option<String> {
    let mut cursor = source.to_owned();
    let mut target = own_alias(aliases, &cursor)?.to_owned();
    let mut visited: HashSet<String> = HashSet::from([source.to_owned()]);
    loop {
        if !visited.insert(target.clone()) {
            return None;
        }
        cursor = target;
        match own_alias(aliases, &cursor) {
            Some(next) => target = next.to_owned(),
            None => return Some(cursor),
        }
    }
}

fn flatten_alias_targets(aliases: &mut Object) {
    let sources: Vec<String> = aliases.keys().cloned().collect();
    for source in sources {
        if let Some(terminal) = terminal_alias(aliases, &source) {
            aliases.insert(source, Value::from(terminal.as_str()));
        }
    }
}

fn with_identity(provider: &Value, id: &str, label: Option<String>) -> Value {
    let mut record = provider.as_object().cloned().unwrap_or_default();
    record.insert("id", Value::from(id));
    if let Some(label) = label {
        record.insert("label", Value::from(label.as_str()));
    }
    record.insert("isPreset", Value::Bool(false));
    record.insert("isBuiltin", Value::Bool(false));
    Value::Object(record)
}

/// `migratePiProviderConfig`: remove old cloud presets so Pi is their sole authority. Every
/// retained connection gets an Aiden-reserved ID, preventing a future Pi provider from claiming
/// its endpoint or historical chats. Returns whether anything changed.
pub fn migrate_pi_provider_config(
    config: &mut ProviderConfigMigrationShape,
    google: Option<&LegacyGooglePresetCatalog>,
) -> bool {
    let before_providers = aiden_json::to_string(&Value::Array(config.providers.clone()));
    let before_aliases_object = config.provider_id_aliases.clone().unwrap_or_default();
    let before_aliases = aiden_json::to_string(&Value::Object(before_aliases_object.clone()));
    let mut aliases = before_aliases_object;
    let mut used: HashSet<String> = HashSet::new();
    for provider in &config.providers {
        used.insert(str_of(provider, "id").unwrap_or_default().to_owned());
    }
    for (source, target) in &aliases {
        used.insert(source.clone());
        if let Some(target) = target.as_str() {
            used.insert(target.to_owned());
        }
    }

    let mut next = Vec::with_capacity(config.providers.len());
    for provider in &config.providers {
        let id = str_of(provider, "id").unwrap_or_default().to_owned();
        if let Some((_, released)) = RELEASED_ONBOARDING_LOCAL_PROVIDER_IDS.iter().find(|(source, _)| *source == id) {
            // The canonical ID normally wins. If it is already an active provider or reserved
            // anywhere in the alias graph, retain both connections under a collision-safe
            // sibling instead of overwriting either endpoint intent.
            let target = unique_custom_id(&released[CUSTOM_PROVIDER_ID_PREFIX.len()..], &mut used);
            aliases.insert(id.as_str(), Value::from(target.as_str()));
            next.push(with_identity(provider, &target, None));
            continue;
        }
        let is_legacy_pi = LEGACY_PI_PROVIDER_IDS.contains(&id.as_str());
        if is_legacy_pi && is_untouched_pi_preset(provider, google) {
            continue;
        }
        // Old localhost entries and all historic custom connections move into the reserved
        // namespace. A retained edited preset is custom too.
        if !is_custom_provider_id(&id) {
            let source = if is_legacy_pi { format!("{id}-legacy") } else { id.clone() };
            let custom = unique_custom_id(&source, &mut used);
            aliases.insert(id.as_str(), Value::from(custom.as_str()));
            let label = is_legacy_pi.then(|| {
                let label = provider.get("label").map_or_else(|| "undefined".to_owned(), js_display);
                format!("{label} (custom)")
            });
            next.push(with_identity(provider, &custom, label));
            continue;
        }
        next.push(with_identity(provider, &id, None));
    }
    config.providers = next;
    // Preserve every historical source while compressing its route to the same terminal
    // provider, so a maximum-depth accepted graph stays inside the schema when migration adds
    // one final legacy-provider alias.
    flatten_alias_targets(&mut aliases);

    let previous = config.last_provider_id.clone();
    let migrated = previous.as_deref().and_then(|id| terminal_alias(&aliases, id)).or_else(|| {
        aiden_shared::google_provider::migrate_legacy_pi_provider_id(previous.as_deref()).map(str::to_owned)
    });
    let provider_changed = migrated != previous;
    if provider_changed {
        config.last_provider_id = migrated;
    }
    let aliases_json = aiden_json::to_string(&Value::Object(aliases.clone()));
    config.provider_id_aliases = Some(aliases);
    provider_changed
        || aiden_json::to_string(&Value::Array(config.providers.clone())) != before_providers
        || aliases_json != before_aliases
}

/// A template literal's rendering of a JSON value (`${provider.label}`).
fn js_display(value: &Value) -> String {
    match value {
        Value::String(s) => s.as_str().to_owned(),
        Value::Null => "null".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => aiden_json::js_number_to_string(*n),
        Value::Array(_) => String::new(),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}
