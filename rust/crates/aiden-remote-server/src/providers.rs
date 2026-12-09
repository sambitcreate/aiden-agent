//! `main/services/aiden-remote-providers.ts`: `POST /providers`, the create-only custom provider
//! a paired device adds. A remote request can never redirect or overwrite an existing credential:
//! the provider id is derived from the device and its creation key, a replay only recovers the
//! original receipt (never rotates the key), and a revoked device is refused before and after
//! every await.

use std::sync::Arc;

use aiden_json::{Object, Value};
use aiden_remote_host::ports::ProvidersPort;
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::ErrorCode;
use sha2::Digest as _;

/// `AIDEN_REMOTE_PROVIDER_CREATE_FEATURE`.
pub const AIDEN_REMOTE_PROVIDER_CREATE_FEATURE: &str = "providers-create-v1";

/// One declared model of a [`RemoteProviderCreation`] (`id` plus its explicit options).
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteProviderModel {
    /// Trimmed id.
    pub id: String,
    /// The validated options, in the order the request named them (the stored `overrides`).
    pub overrides: Object,
}

/// `RemoteProviderCreation`.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteProviderCreation {
    /// Trimmed label.
    pub label: String,
    /// `normalizeProviderBaseUrl(baseUrl)`.
    pub base_url: String,
    /// `openai` or `anthropic`.
    pub kind: String,
    /// `local` or `hosted`.
    pub deployment: String,
    /// Whether the endpoint needs a key.
    pub needs_key: bool,
    /// The trimmed key, exactly when `needs_key`.
    pub api_key: Option<String>,
    /// 1 to 32 models with distinct ids.
    pub models: Vec<RemoteProviderModel>,
}

fn invalid() -> HostError {
    HostError::service(
        ErrorCode::InvalidRequest,
        "Enter a valid provider name, endpoint, models, and authentication settings.",
        400,
    )
}

/// `bounded(text, max)`: a non-blank string of at most `max` UTF-16 units with no control
/// character.
fn bounded(text: Option<&Value>, max: usize) -> Option<&str> {
    let text = text?.as_str()?;
    let ok = !aiden_shared::js::trim(text).is_empty()
        && text.encode_utf16().count() <= max
        && !text.chars().any(|c| {
            let unit = c.encode_utf16(&mut [0; 2])[0];
            unit < 32 || unit == 127
        });
    ok.then_some(text)
}

fn parse_model(raw: &Value) -> HostResult<RemoteProviderModel> {
    let model = raw.as_object().ok_or_else(invalid)?;
    let id = bounded(model.get("id"), 128).ok_or_else(invalid)?;
    if ["vision", "reasoning", "toolCall"].iter().any(|key| model.get(key).and_then(Value::as_bool).is_none())
        || model.keys().any(|key| {
            !["id", "vision", "reasoning", "toolCall", "contextLength", "outputLimit", "maxImages"]
                .contains(&key.as_str())
        })
    {
        return Err(invalid());
    }
    let mut overrides = Object::new();
    for (key, value) in model {
        if key != "id" {
            overrides.insert(key.clone(), value.clone());
        }
    }
    let parsed =
        aiden_provider_prefs::custom_model_options::parse_custom_model_options(Some(&Value::Object(overrides.clone())))
            .map_err(|_| invalid())?
            .unwrap_or_default();
    if parsed.context_length.unwrap_or(1.0) > 1_000_000_000.0
        || parsed.output_limit.unwrap_or(1.0) > 1_000_000_000.0
        || parsed.max_images.unwrap_or(0.0) > 100.0
    {
        return Err(invalid());
    }
    if let (Some(context), Some(output)) = (parsed.context_length, parsed.output_limit)
        && context > 0.0
        && output > 0.0
        && output > context
    {
        return Err(invalid());
    }
    Ok(RemoteProviderModel { id: aiden_shared::js::trim(id).to_owned(), overrides })
}

/// `parseRemoteProviderCreation(input)`.
pub fn parse_remote_provider_creation(input: &Value) -> HostResult<RemoteProviderCreation> {
    let value = input.as_object().ok_or_else(invalid)?;
    const REQUIRED: [&str; 7] = ["label", "baseUrl", "kind", "deployment", "needsKey", "models", "confirmedForeground"];
    if REQUIRED.iter().any(|key| !value.contains_key(key))
        || value.keys().any(|key| !REQUIRED.contains(&key.as_str()) && key != "apiKey")
    {
        return Err(invalid());
    }
    let label = bounded(value.get("label"), 120).ok_or_else(invalid)?;
    let base_url = bounded(value.get("baseUrl"), 2048).ok_or_else(invalid)?;
    let kind = value.get("kind").and_then(Value::as_str).filter(|k| matches!(*k, "openai" | "anthropic"));
    let deployment = value.get("deployment").and_then(Value::as_str).filter(|d| matches!(*d, "local" | "hosted"));
    let needs_key = value.get("needsKey").and_then(Value::as_bool);
    let (Some(kind), Some(deployment), Some(needs_key)) = (kind, deployment, needs_key) else {
        return Err(invalid());
    };
    if value.get("confirmedForeground").and_then(Value::as_bool) != Some(true) {
        return Err(invalid());
    }
    let api_key = if needs_key {
        Some(aiden_shared::js::trim(bounded(value.get("apiKey"), 4096).ok_or_else(invalid)?).to_owned())
    } else if value.contains_key("apiKey") {
        return Err(invalid());
    } else {
        None
    };
    let raw_models = value.get("models").and_then(Value::as_array).filter(|m| (1..=32).contains(&m.len()));
    let models = raw_models.ok_or_else(invalid)?.iter().map(parse_model).collect::<HostResult<Vec<_>>>()?;
    let mut ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.len() != models.len() {
        return Err(invalid());
    }
    let base_url = aiden_providers::discovery::normalize_provider_base_url(base_url).map_err(|_| invalid())?;
    Ok(RemoteProviderCreation {
        label: aiden_shared::js::trim(label).to_owned(),
        base_url,
        kind: kind.to_owned(),
        deployment: deployment.to_owned(),
        needs_key,
        api_key,
        models,
    })
}

/// The provider store the service writes through (the desktop's or the server's `config.json`
/// plus its credential store).
pub trait ProviderStore: Send + Sync {
    /// `get(id)`: the stored provider.
    fn get<'a>(&'a self, id: &'a str) -> BoxFut<'a, HostResult<Option<Value>>>;
    /// `save(provider, key, isCurrent)`: publish the configuration, then install the key.
    fn save<'a>(
        &'a self,
        provider: &'a Value,
        key: Option<&'a str>,
        is_current: &'a (dyn Fn() -> bool + Send + Sync),
    ) -> BoxFut<'a, HostResult<Value>>;
    /// `recoverCredential(provider)`: whether the originally journaled key is installed.
    fn recover_credential<'a>(&'a self, provider: &'a Value) -> BoxFut<'a, HostResult<bool>>;
    /// `changed()`: the provider list changed.
    fn changed(&self);
}

/// `AidenRemoteProviderService`.
pub struct RemoteProviderService {
    store: Arc<dyn ProviderStore>,
    tail: tokio::sync::Mutex<()>,
}

/// `isDeepStrictEqual` over JSON values: object key order does not matter.
fn deep_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len() && a.iter().all(|(key, value)| b.get(key).is_some_and(|other| deep_equal(value, other)))
        }
        (Value::Array(a), Value::Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(x, y)| deep_equal(x, y)),
        _ => a == b,
    }
}

const FIELDS: [&str; 9] =
    ["id", "label", "baseUrl", "kind", "deployment", "needsKey", "models", "defaultModel", "modelMetadata"];

fn same_fields(a: &Value, b: &Value) -> bool {
    FIELDS.iter().all(|key| match (a.get(key), b.get(key)) {
        (None, None) => true,
        (Some(x), Some(y)) => deep_equal(x, y),
        _ => false,
    })
}

fn revoked() -> HostError {
    HostError::service(ErrorCode::CredentialRevoked, "This device is no longer authorized.", 403)
}

fn receipt(provider: &Value) -> Value {
    let mut out = Object::new();
    for key in ["id", "label", "models"] {
        out.insert(key, provider.get(key).cloned().unwrap_or(Value::Null));
    }
    Value::Object(out)
}

impl RemoteProviderService {
    /// Over `store`.
    pub fn new(store: Arc<dyn ProviderStore>) -> Self {
        Self { store, tail: tokio::sync::Mutex::new(()) }
    }

    /// `create(deviceId, key, input, isCurrent)`.
    pub async fn create(
        &self,
        device_id: &str,
        key: &str,
        input: &Value,
        is_current: &(dyn Fn() -> bool + Send + Sync),
    ) -> HostResult<Value> {
        if !(16..=128).contains(&key.len()) || !key.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
            return Err(HostError::service(ErrorCode::InvalidRequest, "A stable creation key is required.", 400));
        }
        let request = parse_remote_provider_creation(input)?;
        let seed = aiden_json::to_string(&Value::Array(vec![Value::from(device_id), Value::from(key)]));
        let digest = sha2::Sha256::digest(seed.as_bytes());
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        let id = format!("custom:remote-{}", &hex[..32]);
        let mut metadata = Object::new();
        for model in &request.models {
            let mut entry = Object::new();
            entry.insert("source", Value::from("provider"));
            entry.insert("manuallyAdded", Value::Bool(true));
            entry.insert("overrides", Value::Object(model.overrides.clone()));
            metadata.insert(model.id.clone(), Value::Object(entry));
        }
        let mut provider = Object::new();
        provider.insert("id", Value::from(id.as_str()));
        provider.insert("label", Value::from(request.label.as_str()));
        provider.insert("baseUrl", Value::from(request.base_url.as_str()));
        provider.insert("kind", Value::from(request.kind.as_str()));
        provider.insert("deployment", Value::from(request.deployment.as_str()));
        provider.insert("needsKey", Value::Bool(request.needs_key));
        provider.insert("isPreset", Value::Bool(false));
        provider.insert("models", Value::Array(request.models.iter().map(|m| Value::from(m.id.as_str())).collect()));
        provider.insert("defaultModel", Value::from(request.models[0].id.as_str()));
        provider.insert("modelMetadata", Value::Object(metadata));
        let provider = Value::Object(provider);

        let _serialized = self.tail.lock().await;
        if !is_current() {
            return Err(revoked());
        }
        if let Some(existing) = self.store.get(&id).await? {
            if !same_fields(&existing, &provider) {
                return Err(HostError::service(
                    ErrorCode::IdempotencyConflict,
                    "This creation key already belongs to a different provider. Refresh your providers before trying again.",
                    409,
                ));
            }
            // A lost receipt can be recovered after a restart. Never rotate a key on replay.
            // Config publication precedes key installation: a matching config alone does not
            // prove the original encrypted transaction completed.
            if existing.get("needsKey").and_then(Value::as_bool) == Some(true)
                && !self.store.recover_credential(&existing).await?
            {
                return Err(HostError::service(
                    ErrorCode::InternalError,
                    "Provider credentials are not ready. Try saving again after your computer's credential storage is available.",
                    503,
                ));
            }
            if !is_current() {
                return Err(revoked());
            }
            let recovered = self.store.get(&id).await?;
            if !recovered.as_ref().is_some_and(|recovered| same_fields(recovered, &provider)) {
                return Err(HostError::service(
                    ErrorCode::IdempotencyConflict,
                    "This provider changed during recovery. Refresh your providers before trying again.",
                    409,
                ));
            }
            if !is_current() {
                return Err(revoked());
            }
            self.store.changed();
            return Ok(receipt(&existing));
        }
        let saved = self.store.save(&provider, request.api_key.as_deref(), is_current).await?;
        self.store.changed();
        Ok(receipt(&saved))
    }
}

impl ProvidersPort for RemoteProviderService {
    fn create<'a>(
        &'a self,
        device_id: &'a str,
        key: &'a str,
        body: &'a Value,
        admitted: &'a (dyn Fn() -> bool + Send + Sync),
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(RemoteProviderService::create(self, device_id, key, body, admitted))
    }
}
