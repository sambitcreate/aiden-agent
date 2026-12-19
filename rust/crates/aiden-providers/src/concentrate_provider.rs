//! Port of `main/services/concentrate-provider.ts`: Aiden's own built-in provider over Pi's
//! `openai-responses` transport. Its public catalog is fetched only by a provider refresh the
//! caller starts (a saved key, "Update model catalogs"); nothing here runs on its own.

use std::sync::Arc;

use aiden_core::EnvSnapshot;
use aiden_json::{Object, Value};
use aiden_pi_ai::catalog_generated::BuiltinProvider;
use aiden_pi_ai::types::{Model, ModelCost};

use crate::http::{FetchError, FetchRequest, HttpFetch};
use crate::pi_catalog_refresh::{AccountCatalogProvider, PiModelsRegistry};
use crate::pi_remote_catalog::{ApiKeyAuth, AuthConfig, PiError, api_key_credential, credential_key, credential_type};

/// `CONCENTRATE_PROVIDER_ID`.
pub const CONCENTRATE_PROVIDER_ID: &str = "concentrate";
/// `CONCENTRATE_PROVIDER_NAME`.
pub const CONCENTRATE_PROVIDER_NAME: &str = "Concentrate";
/// `CONCENTRATE_BASE_URL`.
pub const CONCENTRATE_BASE_URL: &str = "https://api.concentrate.ai/v1";
/// The variable Pi's `envApiKeyAuth` reads for this provider.
pub const CONCENTRATE_API_KEY_ENV: &str = "CONCENTRATE_API_KEY";
const API_KEY_NAME: &str = "Concentrate API key";

const DEFAULT_MODEL: &str = "gpt-5.6-terra";
const MAX_CATALOG_BYTES: usize = 1_048_576;
const MAX_CATALOG_MODELS: usize = 512;
const MAX_MODEL_ID_LENGTH: usize = 256;
const MAX_MODEL_NAME_LENGTH: usize = 160;
const MAX_MODEL_TOKEN_LIMIT: f64 = 2_000_000.0;
/// Pi bounds a catalog refresh by its own signal; this is the transport's backstop.
const CATALOG_TIMEOUT_MS: u64 = 30_000;

const INVALID_CATALOG: &str = "Concentrate returned an invalid model catalog.";

/// The provider's registry entry, beside Pi's pinned `BUILTIN_PROVIDERS`.
pub static CONCENTRATE_BUILTIN: BuiltinProvider = BuiltinProvider {
    id: CONCENTRATE_PROVIDER_ID,
    name: CONCENTRATE_PROVIDER_NAME,
    base_url: CONCENTRATE_BASE_URL,
    api_key_login: true,
    api_key_name: Some(API_KEY_NAME),
    oauth_login: false,
    oauth_name: None,
    oauth_refresh: false,
};

fn bounded_positive_integer(value: Option<&Value>, fallback: f64) -> f64 {
    value
        .and_then(Value::as_f64)
        .filter(|n| n.fract() == 0.0 && *n > 0.0 && *n <= MAX_MODEL_TOKEN_LIMIT)
        .unwrap_or(fallback)
}

fn supported(value: Option<&Value>) -> bool {
    value.and_then(|value| value.get("supported")).and_then(Value::as_bool) == Some(true)
}

fn thinking_level_map(capabilities: Option<&Value>) -> Option<Object> {
    let capability = |name: &str| capabilities.and_then(|value| value.get(name));
    let effort = capability("effort");
    if !supported(capability("thinking")) && !supported(effort) {
        return None;
    }
    let mut map = Object::new();
    map.insert("off", Value::Null);
    map.insert("minimal", Value::Null);
    for level in ["low", "medium", "high", "xhigh", "max"] {
        let offered = supported(effort.and_then(|effort| effort.get(level)));
        map.insert(level, if offered { Value::from(level) } else { Value::Null });
    }
    Some(map)
}

/// `parseConcentrateModels`: the public projection as Pi's bounded runtime contract. The catalog
/// publishes no pricing, so rates stay zero and runs are reported as unpriced.
pub fn parse_concentrate_models(value: &Value) -> Result<Vec<Model>, String> {
    let data = value.get("data").and_then(Value::as_array).ok_or(INVALID_CATALOG)?;
    let js_len = |text: &str| text.encode_utf16().count();
    let text =
        |entry: &Value, key: &str| entry.get(key).and_then(Value::as_str).map(str::trim).unwrap_or_default().to_owned();
    let mut models: Vec<Model> = Vec::new();
    for entry in data.iter().take(MAX_CATALOG_MODELS) {
        let id = text(entry, "id");
        if id.is_empty() || js_len(&id) > MAX_MODEL_ID_LENGTH || models.iter().any(|model| model.id == id) {
            continue;
        }
        let name = Some(text(entry, "display_name"))
            .filter(|name| !name.is_empty() && js_len(name) <= MAX_MODEL_NAME_LENGTH)
            .unwrap_or_else(|| id.clone());
        let capabilities = entry.get("capabilities");
        let levels = thinking_level_map(capabilities);
        let images = supported(capabilities.and_then(|value| value.get("image_input")));
        let mut compat = Object::new();
        compat.insert("supportsDeveloperRole", Value::from(true));
        compat.insert("sessionAffinityFormat", Value::from("openai-nosession"));
        compat.insert("supportsLongCacheRetention", Value::from(false));
        compat.insert("supportsToolSearch", Value::from(false));
        models.push(Model {
            id,
            name,
            api: "openai-responses".to_owned(),
            provider: CONCENTRATE_PROVIDER_ID.to_owned(),
            base_url: CONCENTRATE_BASE_URL.to_owned(),
            reasoning: levels.is_some(),
            thinking_level_map: levels,
            input: if images { vec!["text".to_owned(), "image".to_owned()] } else { vec!["text".to_owned()] },
            cost: ModelCost::default(),
            context_window: bounded_positive_integer(entry.get("max_input_tokens"), 128_000.0),
            max_tokens: bounded_positive_integer(entry.get("max_tokens"), 16_384.0),
            compat: Some(compat),
            ..Model::default()
        });
    }
    if models.is_empty() {
        return Err("Concentrate returned no usable chat models.".to_owned());
    }
    if let Some(preferred) = models.iter().position(|model| model.id == DEFAULT_MODEL) {
        let model = models.remove(preferred);
        models.insert(0, model);
    }
    Ok(models)
}

fn fetch_catalog(fetch: &dyn HttpFetch, key: Option<&str>) -> Result<Vec<Model>, String> {
    const OVERSIZED: &str = "Concentrate returned an oversized model catalog.";
    let mut headers = vec![("accept".to_owned(), "application/json".to_owned())];
    if let Some(key) = key.map(str::trim).filter(|key| !key.is_empty()) {
        headers.push(("authorization".to_owned(), format!("Bearer {key}")));
    }
    let request = FetchRequest {
        redirect: Some("error"),
        ..FetchRequest::get(format!("{CONCENTRATE_BASE_URL}/models"), headers, CATALOG_TIMEOUT_MS, MAX_CATALOG_BYTES)
    };
    let response = fetch.fetch(&request).map_err(|error| match error {
        FetchError::TooLarge => OVERSIZED.to_owned(),
        FetchError::Timeout => "Concentrate model refresh timed out.".to_owned(),
        FetchError::Cancelled | FetchError::Transport(_) => "Concentrate model refresh failed.".to_owned(),
    })?;
    if !(200..300).contains(&response.status) {
        return Err(format!("Concentrate model refresh failed ({}).", response.status));
    }
    let declared = response.header("content-length").and_then(|value| value.trim().parse::<u64>().ok());
    if declared.is_some_and(|length| length > MAX_CATALOG_BYTES as u64) || response.body.len() > MAX_CATALOG_BYTES {
        return Err(OVERSIZED.to_owned());
    }
    if response.body.is_empty() {
        return Err("Concentrate returned an empty model catalog.".to_owned());
    }
    let text = std::str::from_utf8(&response.body).map_err(|_| INVALID_CATALOG)?;
    parse_concentrate_models(&aiden_json::parse(text).map_err(|_| INVALID_CATALOG)?)
}

/// `concentrateProvider(fetch)`: no shipped models; a refresh with a key discovers them.
pub fn concentrate_provider(fetch: Arc<dyn HttpFetch>, env: EnvSnapshot) -> AccountCatalogProvider {
    let auth = AuthConfig {
        api_key: Some(ApiKeyAuth {
            name: API_KEY_NAME.to_owned(),
            resolve: Arc::new(move |context| {
                let key = env
                    .get(CONCENTRATE_API_KEY_ENV)
                    .map(str::to_owned)
                    .or_else(|| context.env(CONCENTRATE_API_KEY_ENV))
                    .filter(|key| !key.is_empty());
                Ok(key.map(|key| (key.clone(), api_key_credential(&key))))
            }),
        }),
        oauth: None,
    };
    AccountCatalogProvider::new(CONCENTRATE_PROVIDER_ID, CONCENTRATE_BASE_URL, Vec::new())
        .with_auth(auth)
        .with_discovery(move |context| {
            let key = context
                .credential
                .as_ref()
                .filter(|credential| credential_type(credential) == Some("api_key"))
                .and_then(|credential| credential_key(credential).map(str::to_owned));
            fetch_catalog(fetch.as_ref(), key.as_deref()).map_err(PiError::new)
        })
}

/// `registerAidenBuiltinProviders`: add Aiden's own built-ins after Pi's pinned catalog.
pub fn register_aiden_builtin_providers(registry: &PiModelsRegistry, fetch: Arc<dyn HttpFetch>, env: &EnvSnapshot) {
    registry.set_provider(Arc::new(concentrate_provider(fetch, env.clone())));
}
