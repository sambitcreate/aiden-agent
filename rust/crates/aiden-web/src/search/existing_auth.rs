//! Optional OpenAI Web Search credential reuse (`main/services/web-search-auth-reuse.ts` and
//! `-core.ts`).
//!
//! Main-process only: a separate affirmative consent binds one exact persisted OpenAI credential
//! and model to a fixed Responses endpoint, storing a SHA-256 identity fingerprint and never the
//! secret. Status/options are renderer-safe projections; `resolve` returns request auth only to a
//! main-only adapter. Codex's ChatGPT backend contract is deliberately unsupported (visible as an
//! unavailable discovery option) until its Responses contract is reviewed.

use std::collections::BTreeMap;
use std::sync::Arc;

use base64::Engine as _;
use sha2::{Digest as _, Sha256};

use aiden_json::{Object, Value};

/// `WEB_SEARCH_EXISTING_AUTH_BINDING_VERSION`.
pub const WEB_SEARCH_EXISTING_AUTH_BINDING_VERSION: f64 = 1.0;
/// `WEB_SEARCH_EXISTING_AUTH_CONSENT_VERSION`.
pub const WEB_SEARCH_EXISTING_AUTH_CONSENT_VERSION: f64 = 1.0;
/// `OPENAI_WEB_SEARCH_RESPONSES_ENDPOINT`.
pub const OPENAI_WEB_SEARCH_RESPONSES_ENDPOINT: &str = "https://api.openai.com/v1/responses";
/// `OPENAI_CODEX_WEB_SEARCH_RESPONSES_ENDPOINT`.
pub const OPENAI_CODEX_WEB_SEARCH_RESPONSES_ENDPOINT: &str = "https://chatgpt.com/backend-api/codex/responses";
/// `WEB_SEARCH_EXISTING_AUTH_TARGET_PROVIDER_ID`.
pub const WEB_SEARCH_EXISTING_AUTH_TARGET_PROVIDER_ID: &str = "openai";
/// `WEB_SEARCH_EXISTING_AUTH_SOURCE_PROVIDER_IDS`.
pub const WEB_SEARCH_EXISTING_AUTH_SOURCE_PROVIDER_IDS: [&str; 2] = ["openai", "openai-codex"];
/// `WEB_SEARCH_EXISTING_AUTH_SUPPORTED_SOURCE_PROVIDER_IDS`.
pub const WEB_SEARCH_EXISTING_AUTH_SUPPORTED_SOURCE_PROVIDER_IDS: [&str; 1] = ["openai"];

/// `WebSearchExistingAuthModelApi`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExistingAuthModelApi {
    /// `openai-responses`
    OpenAiResponses,
    /// `openai-codex-responses`
    OpenAiCodexResponses,
}

impl ExistingAuthModelApi {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAiResponses => "openai-responses",
            Self::OpenAiCodexResponses => "openai-codex-responses",
        }
    }
}

/// `WebSearchExistingAuthEndpoint`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExistingAuthEndpoint {
    /// OpenAI API.
    OpenAi,
    /// ChatGPT/Codex backend.
    Codex,
}

impl ExistingAuthEndpoint {
    /// The URL.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAi => OPENAI_WEB_SEARCH_RESPONSES_ENDPOINT,
            Self::Codex => OPENAI_CODEX_WEB_SEARCH_RESPONSES_ENDPOINT,
        }
    }
}

fn source_spec(source: &str) -> (ExistingAuthModelApi, ExistingAuthEndpoint) {
    if source == "openai" {
        (ExistingAuthModelApi::OpenAiResponses, ExistingAuthEndpoint::OpenAi)
    } else {
        (ExistingAuthModelApi::OpenAiCodexResponses, ExistingAuthEndpoint::Codex)
    }
}

fn source_is_supported(source: &str) -> bool {
    WEB_SEARCH_EXISTING_AUTH_SUPPORTED_SOURCE_PROVIDER_IDS.contains(&source)
}

/// `WebSearchExistingAuthBindingState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExistingAuthBindingState {
    /// Never consented.
    NotConsented,
    /// Ready.
    Ready,
    /// The credential is gone.
    Revoked,
    /// A different credential identity now sits in the store.
    IdentityDrift,
    /// The model or endpoint identity changed.
    ModelUnavailable,
    /// The sign-in expired.
    Expired,
    /// The durable document is unreadable.
    Invalid,
}

impl ExistingAuthBindingState {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotConsented => "not-consented",
            Self::Ready => "ready",
            Self::Revoked => "revoked",
            Self::IdentityDrift => "identity-drift",
            Self::ModelUnavailable => "model-unavailable",
            Self::Expired => "expired",
            Self::Invalid => "invalid",
        }
    }
}

/// `WebSearchExistingAuthBinding`.
#[derive(Debug, Clone, PartialEq)]
pub struct ExistingAuthBinding {
    /// Source provider id.
    pub source_provider_id: String,
    /// Exact model id.
    pub model_id: String,
    /// Model API.
    pub model_api: ExistingAuthModelApi,
    /// Fixed endpoint.
    pub endpoint: ExistingAuthEndpoint,
    /// SHA-256 of the stable credential identity.
    pub credential_fingerprint: String,
    /// Consent timestamp.
    pub consented_at: f64,
}

/// `WebSearchExistingAuthBindingDocument`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExistingAuthBindingDocument {
    /// The single `openai` binding.
    pub binding: Option<ExistingAuthBinding>,
}

impl ExistingAuthBinding {
    /// As the durable document's `openai` object (TS key order).
    pub fn to_value(&self) -> Value {
        aiden_json::json!({
            "version": 1,
            "consentVersion": 1,
            "targetProviderId": WEB_SEARCH_EXISTING_AUTH_TARGET_PROVIDER_ID,
            "sourceProviderId": self.source_provider_id.as_str(),
            "modelId": self.model_id.as_str(),
            "modelApi": self.model_api.as_str(),
            "endpoint": self.endpoint.as_str(),
            "credentialFingerprint": self.credential_fingerprint.as_str(),
            "consentedAt": self.consented_at,
        })
    }
}

impl ExistingAuthBindingDocument {
    /// As the durable document (no secret field ever appears).
    pub fn to_value(&self) -> Value {
        let mut bindings = Object::new();
        if let Some(binding) = &self.binding {
            bindings.insert(WEB_SEARCH_EXISTING_AUTH_TARGET_PROVIDER_ID, binding.to_value());
        }
        aiden_json::json!({ "version": 1, "bindings": Value::Object(bindings) })
    }
}

/// `WebSearchExistingAuthConsentRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingAuthConsentRequest {
    /// Approved source provider.
    pub source_provider_id: String,
    /// Exact model id.
    pub model_id: String,
}

/// `WebSearchExistingAuthRendererModelOption`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingAuthRendererModelOption {
    /// Model id.
    pub id: String,
    /// Display name.
    pub label: String,
}

/// `WebSearchExistingAuthRendererOption`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingAuthRendererOption {
    /// Source provider.
    pub source_provider_id: String,
    /// Label.
    pub label: String,
    /// `api-key` or `subscription`.
    pub auth_kind: String,
    /// A compatible persisted credential (and model) exists.
    pub available: bool,
    /// Models compatible with the fixed Responses API.
    pub models: Vec<ExistingAuthRendererModelOption>,
}

/// `WebSearchExistingAuthRendererStatus`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingAuthRendererStatus {
    /// Always `openai`.
    pub target_provider_id: &'static str,
    /// State.
    pub state: ExistingAuthBindingState,
    /// `state === "ready"`.
    pub configured: bool,
    /// Source provider, when a binding exists.
    pub source_provider_id: Option<String>,
    /// Model id, when a binding exists.
    pub model_id: Option<String>,
}

/// `WebSearchExistingAuthError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingAuthError {
    /// Closed category.
    pub code: &'static str,
    /// User-facing message.
    pub message: String,
}

impl std::fmt::Display for ExistingAuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ExistingAuthError {}

fn has_control(value: &str) -> bool {
    value.chars().any(|c| (c as u32) <= 0x1f || (0x7f..=0x9f).contains(&(c as u32)))
}

fn bounded_text(value: Option<&Value>, label: &str, maximum: usize) -> Result<String, String> {
    let raw = value.and_then(Value::as_str).ok_or_else(|| format!("Web Search {label} is invalid."))?;
    let normalized = js_trim(raw);
    if normalized.is_empty()
        || has_control(normalized)
        || normalized.chars().count() > maximum
        || normalized.len() > maximum * 4
    {
        return Err(format!("Web Search {label} is invalid."));
    }
    Ok(normalized.to_owned())
}

fn source_provider_id(value: Option<&Value>) -> Result<String, String> {
    match value.and_then(Value::as_str) {
        Some(value @ ("openai" | "openai-codex")) => Ok(value.to_owned()),
        _ => Err("Web Search existing-auth source provider is invalid.".to_owned()),
    }
}

fn model_api(value: Option<&Value>) -> Result<ExistingAuthModelApi, String> {
    match value.and_then(Value::as_str) {
        Some("openai-responses") => Ok(ExistingAuthModelApi::OpenAiResponses),
        Some("openai-codex-responses") => Ok(ExistingAuthModelApi::OpenAiCodexResponses),
        _ => Err("Web Search existing-auth model API is invalid.".to_owned()),
    }
}

fn endpoint(value: Option<&Value>) -> Result<ExistingAuthEndpoint, String> {
    match value.and_then(Value::as_str) {
        Some(OPENAI_WEB_SEARCH_RESPONSES_ENDPOINT) => Ok(ExistingAuthEndpoint::OpenAi),
        Some(OPENAI_CODEX_WEB_SEARCH_RESPONSES_ENDPOINT) => Ok(ExistingAuthEndpoint::Codex),
        _ => Err("Web Search existing-auth endpoint is not an approved OpenAI endpoint.".to_owned()),
    }
}

fn fingerprint(value: Option<&Value>) -> Result<String, String> {
    let value = value.and_then(Value::as_str).unwrap_or("");
    if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return Err("Web Search existing-auth credential identity is invalid.".to_owned());
    }
    Ok(value.to_owned())
}

fn consented_at(value: Option<&Value>) -> Result<f64, String> {
    let value = value.and_then(Value::as_f64).unwrap_or(0.0);
    if !value.is_finite() || value.fract() != 0.0 || value <= 0.0 || value > 9_007_199_254_740_991.0 {
        return Err("Web Search existing-auth consent timestamp is invalid.".to_owned());
    }
    Ok(value)
}

fn known_keys(object: &Object, keys: &[&str]) -> bool {
    object.keys().all(|key| keys.contains(&key.as_str()))
}

/// `normalizeWebSearchExistingAuthBinding`.
pub fn normalize_existing_auth_binding(value: &Value) -> Result<ExistingAuthBinding, String> {
    let object = value.as_object().ok_or("Web Search existing-auth binding has an invalid shape.")?;
    if !known_keys(
        object,
        &[
            "version",
            "consentVersion",
            "targetProviderId",
            "sourceProviderId",
            "modelId",
            "modelApi",
            "endpoint",
            "credentialFingerprint",
            "consentedAt",
        ],
    ) {
        return Err("Web Search existing-auth binding has an invalid shape.".to_owned());
    }
    if object.get("version").and_then(Value::as_f64) != Some(WEB_SEARCH_EXISTING_AUTH_BINDING_VERSION) {
        return Err("Web Search existing-auth binding version is unsupported.".to_owned());
    }
    if object.get("consentVersion").and_then(Value::as_f64) != Some(WEB_SEARCH_EXISTING_AUTH_CONSENT_VERSION) {
        return Err("Web Search existing-auth consent version is unsupported.".to_owned());
    }
    if object.get("targetProviderId").and_then(Value::as_str) != Some(WEB_SEARCH_EXISTING_AUTH_TARGET_PROVIDER_ID) {
        return Err("Web Search existing-auth target provider is invalid.".to_owned());
    }
    let source = source_provider_id(object.get("sourceProviderId"))?;
    let api = model_api(object.get("modelApi"))?;
    let fixed = source_spec(&source);
    if api != fixed.0 || endpoint(object.get("endpoint"))? != fixed.1 {
        return Err("Web Search existing-auth provider identity does not match its endpoint.".to_owned());
    }
    Ok(ExistingAuthBinding {
        source_provider_id: source,
        model_id: bounded_text(object.get("modelId"), "existing-auth model", 256)?,
        model_api: api,
        endpoint: fixed.1,
        credential_fingerprint: fingerprint(object.get("credentialFingerprint"))?,
        consented_at: consented_at(object.get("consentedAt"))?,
    })
}

/// `normalizeWebSearchExistingAuthBindingDocument`.
pub fn normalize_existing_auth_binding_document(value: &Value) -> Result<ExistingAuthBindingDocument, String> {
    let object = value.as_object().ok_or("Web Search existing-auth binding document version is unsupported.")?;
    if !known_keys(object, &["version", "bindings"])
        || object.get("version").and_then(Value::as_f64) != Some(WEB_SEARCH_EXISTING_AUTH_BINDING_VERSION)
    {
        return Err("Web Search existing-auth binding document version is unsupported.".to_owned());
    }
    let bindings = object
        .get("bindings")
        .and_then(Value::as_object)
        .ok_or("Web Search existing-auth binding document has an invalid shape.")?;
    if bindings.keys().any(|key| key != WEB_SEARCH_EXISTING_AUTH_TARGET_PROVIDER_ID) {
        return Err("Web Search existing-auth binding document contains an unsupported target.".to_owned());
    }
    let binding = match bindings.get(WEB_SEARCH_EXISTING_AUTH_TARGET_PROVIDER_ID) {
        Some(value) => Some(normalize_existing_auth_binding(value)?),
        None => None,
    };
    Ok(ExistingAuthBindingDocument { binding })
}

/// `emptyWebSearchExistingAuthBindingDocument`.
pub fn empty_existing_auth_binding_document() -> ExistingAuthBindingDocument {
    ExistingAuthBindingDocument { binding: None }
}

/// `normalizeWebSearchExistingAuthConsent`.
pub fn normalize_existing_auth_consent(value: &Value) -> Result<ExistingAuthConsentRequest, String> {
    let object = value.as_object().ok_or("Web Search existing-auth consent is required.")?;
    if !known_keys(object, &["targetProviderId", "sourceProviderId", "modelId", "consent"]) {
        return Err("Web Search existing-auth consent contains unsupported fields.".to_owned());
    }
    if object.get("consent").and_then(Value::as_bool) != Some(true) {
        return Err("Web Search existing-auth consent is required.".to_owned());
    }
    if object.get("targetProviderId").and_then(Value::as_str) != Some(WEB_SEARCH_EXISTING_AUTH_TARGET_PROVIDER_ID) {
        return Err("Web Search existing-auth target provider is invalid.".to_owned());
    }
    Ok(ExistingAuthConsentRequest {
        source_provider_id: source_provider_id(object.get("sourceProviderId"))?,
        model_id: bounded_text(object.get("modelId"), "existing-auth model", 256)?,
    })
}

/// `webSearchExistingAuthSourceMetadata`.
pub fn existing_auth_source_metadata(source: &str) -> (String, String, ExistingAuthModelApi, ExistingAuthEndpoint) {
    let (api, endpoint) = source_spec(source);
    let label = if source == "openai" { "OpenAI API key" } else { "ChatGPT / Codex subscription" };
    let auth_kind = if source == "openai" { "api-key" } else { "subscription" };
    (label.to_owned(), auth_kind.to_owned(), api, endpoint)
}

/// `webSearchExistingAuthRendererStatus`.
pub fn existing_auth_renderer_status(
    state: ExistingAuthBindingState,
    binding: Option<&ExistingAuthBinding>,
) -> ExistingAuthRendererStatus {
    ExistingAuthRendererStatus {
        target_provider_id: WEB_SEARCH_EXISTING_AUTH_TARGET_PROVIDER_ID,
        state,
        configured: state == ExistingAuthBindingState::Ready,
        source_provider_id: binding.map(|b| b.source_provider_id.clone()),
        model_id: binding.map(|b| b.model_id.clone()),
    }
}

/// `webSearchExistingAuthRendererOptions`: pins `available === true`, fresh frozen shapes.
pub fn existing_auth_renderer_options(options: Vec<ExistingAuthRendererOption>) -> Vec<ExistingAuthRendererOption> {
    options
        .into_iter()
        .map(|option| ExistingAuthRendererOption {
            available: option.available,
            models: option
                .models
                .into_iter()
                .map(|model| ExistingAuthRendererModelOption { id: model.id, label: model.label })
                .collect(),
            ..option
        })
        .collect()
}

/// A stored credential, narrowed to what reuse reads (`Credential`).
#[derive(Debug, Clone, PartialEq)]
pub enum StoredCredential {
    /// An API key; `env` marks an ambient-only credential, which is never eligible.
    ApiKey {
        /// The saved key, absent for an ambient environment credential.
        key: Option<String>,
        /// Whether the credential only resolves from the environment.
        ambient: bool,
    },
    /// An OAuth sign-in.
    OAuth {
        /// Access token.
        access: Option<String>,
        /// Refresh token.
        refresh: Option<String>,
        /// Epoch ms expiry.
        expires: Option<f64>,
    },
}

/// `Pick<CredentialStore, "read">`.
pub trait CredentialRead {
    /// Read one provider's persisted credential.
    fn read(&self, provider_id: &str) -> Option<StoredCredential>;
}

/// A catalog provider (`{ id, baseUrl? }`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogProvider {
    /// Provider id.
    pub id: String,
    /// Fixed base URL.
    pub base_url: Option<String>,
}

/// A catalog model (`{ id, name, api }`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogModel {
    /// Model id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// API protocol.
    pub api: String,
}

/// Synchronous model metadata (never auth resolution).
pub trait ExistingAuthModelCatalog {
    /// The provider, if configured.
    fn provider(&self, provider_id: &str) -> Option<CatalogProvider>;
    /// One model.
    fn model(&self, provider_id: &str, model_id: &str) -> Option<CatalogModel>;
    /// Every model of a provider.
    fn models(&self, provider_id: &str) -> Vec<CatalogModel>;
}

/// The binding store surface (`load()` + `update(mutation, isCurrent)`).
pub trait ExistingAuthBindingStore {
    /// Load the durable document.
    fn load(&self) -> Result<ExistingAuthBindingDocument, String>;
    /// Apply and persist a mutation when the owner is current.
    fn update(
        &self,
        mutation: &mut dyn FnMut(&mut ExistingAuthBindingDocument),
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), String>;
}

/// Request auth returned only to a main-process adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedExistingAuth {
    /// Always `openai`.
    pub target_provider_id: &'static str,
    /// Source provider.
    pub source_provider_id: String,
    /// Exact model.
    pub model_id: String,
    /// Model API.
    pub model_api: ExistingAuthModelApi,
    /// Fixed endpoint.
    pub endpoint: ExistingAuthEndpoint,
    /// Secret material; main-only.
    pub credential: String,
    /// Request headers.
    pub headers: BTreeMap<String, String>,
}

struct PreparedCredential {
    credential: String,
    fingerprint: String,
    account_id: Option<String>,
    expires_at: Option<f64>,
}

struct BindingInspection {
    binding: Option<ExistingAuthBinding>,
    state: ExistingAuthBindingState,
    prepared: Option<PreparedCredential>,
}

fn non_empty_credential(value: Option<&str>) -> Option<String> {
    let normalized = js_trim(value?);
    if normalized.is_empty()
        || has_control(normalized)
        || normalized.chars().count() > 16_384
        || normalized.len() > 64 * 1024
    {
        return None;
    }
    Some(normalized.to_owned())
}

fn js_trim(value: &str) -> &str {
    value.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

fn decode_jwt_payload(token: &str) -> Option<Value> {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 || parts[1].is_empty() {
        return None;
    }
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(parts[1]).ok()?;
    aiden_json::parse(std::str::from_utf8(&bytes).ok()?).ok()
}

fn codex_account_id(token: &str) -> Option<String> {
    let payload = decode_jwt_payload(token)?;
    let account = payload.get("https://api.openai.com/auth").and_then(Value::as_object)?;
    let account_id = account.get("chatgpt_account_id").and_then(Value::as_str)?;
    let normalized = js_trim(account_id);
    if normalized.is_empty() || has_control(normalized) || normalized.chars().count() > 256 {
        return None;
    }
    Some(normalized.to_owned())
}

fn sha256_hex(value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn source_model_base_url(source: &str) -> &'static str {
    if source == "openai" { "https://api.openai.com/v1" } else { "https://chatgpt.com/backend-api" }
}

fn same_fixed_base_url(value: Option<&str>, expected: &str) -> bool {
    let Some(value) = value else { return false };
    let Ok(url) = url::Url::parse(js_trim(value)) else { return false };
    let Ok(expected) = url::Url::parse(expected) else { return false };
    url.scheme() == "https"
        && url.origin() == expected.origin()
        && url.path().trim_end_matches('/') == expected.path().trim_end_matches('/')
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
}

fn model_supports_spec(model: Option<&CatalogModel>, source: &str) -> bool {
    model.is_some_and(|model| model.api == source_spec(source).0.as_str())
}

fn credential_fingerprint(source: &str, prepared: &PreparedCredential) -> String {
    let identity = if source == "openai-codex" {
        prepared.account_id.clone().unwrap_or_default()
    } else {
        prepared.credential.clone()
    };
    sha256_hex(&format!("{source}\0{identity}"))
}

fn read_persisted_credential(credentials: &dyn CredentialRead, source: &str) -> Option<PreparedCredential> {
    let stored = credentials.read(source)?;
    if source == "openai" {
        let StoredCredential::ApiKey { key, ambient } = stored else { return None };
        if ambient {
            return None;
        }
        let key = non_empty_credential(key.as_deref())?;
        let mut prepared =
            PreparedCredential { credential: key, fingerprint: String::new(), account_id: None, expires_at: None };
        prepared.fingerprint = credential_fingerprint(source, &prepared);
        return Some(prepared);
    }
    let StoredCredential::OAuth { access, refresh, expires } = stored else { return None };
    let access = non_empty_credential(access.as_deref())?;
    non_empty_credential(refresh.as_deref())?;
    let expires = expires.filter(|value| value.is_finite())?;
    let account_id = codex_account_id(&access)?;
    let mut prepared = PreparedCredential {
        credential: access,
        fingerprint: String::new(),
        account_id: Some(account_id),
        expires_at: Some(expires),
    };
    prepared.fingerprint = credential_fingerprint(source, &prepared);
    Some(prepared)
}

/// `WebSearchExistingAuthReuseService`.
pub struct ExistingAuthReuseService {
    credentials: Arc<dyn CredentialRead + Send + Sync>,
    models: Arc<dyn ExistingAuthModelCatalog + Send + Sync>,
    store: Arc<dyn ExistingAuthBindingStore + Send + Sync>,
    now: Arc<dyn Fn() -> f64 + Send + Sync>,
}

impl ExistingAuthReuseService {
    /// Service over persisted credentials, catalog metadata, a binding store and a clock.
    pub fn new(
        credentials: Arc<dyn CredentialRead + Send + Sync>,
        models: Arc<dyn ExistingAuthModelCatalog + Send + Sync>,
        store: Arc<dyn ExistingAuthBindingStore + Send + Sync>,
        now: Arc<dyn Fn() -> f64 + Send + Sync>,
    ) -> Self {
        Self { credentials, models, store, now }
    }

    /// Read a redacted status; never resolves ambient auth or refreshes OAuth.
    pub fn status(&self) -> ExistingAuthRendererStatus {
        let inspection = self.inspect();
        existing_auth_renderer_status(inspection.state, inspection.binding.as_ref())
    }

    /// Enumerate source/model choices from local persisted auth and catalog state.
    pub fn options(&self) -> Vec<ExistingAuthRendererOption> {
        let mut result = Vec::new();
        for source in WEB_SEARCH_EXISTING_AUTH_SOURCE_PROVIDER_IDS {
            let (label, auth_kind, _, _) = existing_auth_source_metadata(source);
            if !source_is_supported(source) {
                result.push(ExistingAuthRendererOption {
                    source_provider_id: source.to_owned(),
                    label,
                    auth_kind,
                    available: false,
                    models: Vec::new(),
                });
                continue;
            }
            let provider = self.models.provider(source);
            let prepared = provider.as_ref().and_then(|_| read_persisted_credential(self.credentials.as_ref(), source));
            let models = match &provider {
                Some(provider) if same_fixed_base_url(provider.base_url.as_deref(), source_model_base_url(source)) => {
                    self.models
                        .models(source)
                        .into_iter()
                        .filter(|model| model_supports_spec(Some(model), source))
                        .map(|model| ExistingAuthRendererModelOption { id: model.id, label: model.name })
                        .filter(|model| !model.id.is_empty() && !model.label.is_empty())
                        .collect()
                }
                _ => Vec::new(),
            };
            let now = (self.now)();
            let available =
                prepared.as_ref().is_some_and(|prepared| prepared.expires_at.is_none_or(|expires| expires > now))
                    && !models.is_empty();
            result.push(ExistingAuthRendererOption {
                source_provider_id: source.to_owned(),
                label,
                auth_kind,
                available,
                models,
            });
        }
        existing_auth_renderer_options(result)
    }

    /// Persist a provider-scoped confirmation. The route and global switch are untouched.
    pub fn consent(
        &self,
        value: &Value,
        is_current: &dyn Fn() -> bool,
    ) -> Result<ExistingAuthRendererStatus, ExistingAuthError> {
        let request = normalize_existing_auth_consent(value).map_err(|message| {
            existing_auth_error(
                if message.contains("consent is required") { "consent-required" } else { "binding-invalid" },
                &message,
            )
        })?;
        if !is_current() {
            return Err(existing_auth_error("binding-invalid", "The renderer document is no longer active."));
        }
        let binding = self.build_binding(&request)?;
        if !is_current() {
            return Err(existing_auth_error("binding-invalid", "The renderer document is no longer active."));
        }
        let binding_for_store = binding.clone();
        self.store
            .update(&mut |document| document.binding = Some(binding_for_store.clone()), is_current)
            .map_err(|message| existing_auth_error("binding-invalid", &message))?;
        if !is_current() {
            return Err(existing_auth_error("binding-invalid", "The renderer document is no longer active."));
        }
        Ok(self.status())
    }

    /// Revoke only the Web Search binding; the model credential stays untouched.
    pub fn revoke(&self, is_current: &dyn Fn() -> bool) -> Result<ExistingAuthRendererStatus, ExistingAuthError> {
        if !is_current() {
            return Err(existing_auth_error("binding-invalid", "The renderer document is no longer active."));
        }
        self.store
            .update(&mut |document| document.binding = None, is_current)
            .map_err(|message| existing_auth_error("binding-invalid", &message))?;
        if !is_current() {
            return Err(existing_auth_error("binding-invalid", "The renderer document is no longer active."));
        }
        Ok(self.status())
    }

    /// Resolve the already-approved exact identity for a main-only adapter.
    pub fn resolve(&self) -> Result<ResolvedExistingAuth, ExistingAuthError> {
        let inspection = self.inspect();
        let Some(binding) = inspection.binding else {
            return Err(existing_auth_error(
                "binding-missing",
                "Web Search existing OpenAI account access has not been approved.",
            ));
        };
        if !source_is_supported(&binding.source_provider_id) {
            return Err(existing_auth_error(
                "unsupported-source",
                "ChatGPT / Codex Web Search reuse is unavailable until its Responses contract is reviewed.",
            ));
        }
        match inspection.state {
            ExistingAuthBindingState::Revoked => {
                return Err(existing_auth_error(
                    "credential-missing",
                    "The approved OpenAI account credential is no longer available.",
                ));
            }
            ExistingAuthBindingState::IdentityDrift => {
                return Err(existing_auth_error(
                    "identity-drift",
                    "The approved OpenAI account identity changed; approve it again in Web Search settings.",
                ));
            }
            ExistingAuthBindingState::Expired => {
                return Err(existing_auth_error(
                    "credential-expired",
                    "The approved ChatGPT / Codex sign-in has expired; sign in again before using Web Search.",
                ));
            }
            ExistingAuthBindingState::ModelUnavailable => {
                return Err(existing_auth_error(
                    "model-unavailable",
                    "The approved OpenAI Web Search model is no longer available.",
                ));
            }
            ExistingAuthBindingState::Ready => {}
            _ => {
                return Err(existing_auth_error(
                    "binding-invalid",
                    "The approved OpenAI Web Search account binding is unavailable.",
                ));
            }
        }
        let Some(prepared) = inspection.prepared else {
            return Err(existing_auth_error(
                "binding-invalid",
                "The approved OpenAI Web Search account binding is unavailable.",
            ));
        };
        let mut headers = BTreeMap::new();
        headers.insert("Accept".to_owned(), "application/json".to_owned());
        headers.insert("Authorization".to_owned(), format!("Bearer {}", prepared.credential));
        headers.insert("Content-Type".to_owned(), "application/json".to_owned());
        if binding.source_provider_id == "openai-codex" {
            let Some(account_id) = prepared.account_id.clone() else {
                return Err(existing_auth_error(
                    "credential-invalid",
                    "The approved ChatGPT / Codex sign-in is invalid.",
                ));
            };
            headers.insert("OpenAI-Beta".to_owned(), "responses=experimental".to_owned());
            headers.insert("chatgpt-account-id".to_owned(), account_id);
            headers.insert("originator".to_owned(), "pi".to_owned());
        }
        Ok(ResolvedExistingAuth {
            target_provider_id: WEB_SEARCH_EXISTING_AUTH_TARGET_PROVIDER_ID,
            source_provider_id: binding.source_provider_id,
            model_id: binding.model_id,
            model_api: binding.model_api,
            endpoint: binding.endpoint,
            credential: prepared.credential,
            headers,
        })
    }

    fn build_binding(&self, request: &ExistingAuthConsentRequest) -> Result<ExistingAuthBinding, ExistingAuthError> {
        if !source_is_supported(&request.source_provider_id) {
            return Err(existing_auth_error(
                "unsupported-source",
                "ChatGPT / Codex Web Search reuse is unavailable until its Responses contract is reviewed.",
            ));
        }
        let spec = source_spec(&request.source_provider_id);
        let provider = self.models.provider(&request.source_provider_id);
        let model = self.models.model(&request.source_provider_id, &request.model_id);
        if provider.is_none()
            || !same_fixed_base_url(
                provider.as_ref().and_then(|p| p.base_url.as_deref()),
                source_model_base_url(&request.source_provider_id),
            )
            || !model_supports_spec(model.as_ref(), &request.source_provider_id)
        {
            return Err(existing_auth_error(
                "model-unavailable",
                "The selected OpenAI Web Search model is unavailable.",
            ));
        }
        let Some(prepared) = read_persisted_credential(self.credentials.as_ref(), &request.source_provider_id) else {
            return Err(existing_auth_error(
                "credential-missing",
                "No eligible saved OpenAI or ChatGPT / Codex credential is available.",
            ));
        };
        if prepared.expires_at.is_some_and(|expires| expires <= (self.now)()) {
            return Err(existing_auth_error(
                "credential-expired",
                "The selected ChatGPT / Codex sign-in has expired; sign in again first.",
            ));
        }
        Ok(ExistingAuthBinding {
            source_provider_id: request.source_provider_id.clone(),
            model_id: request.model_id.clone(),
            model_api: spec.0,
            endpoint: spec.1,
            credential_fingerprint: prepared.fingerprint,
            consented_at: safe_timestamp((self.now)()),
        })
    }

    fn inspect(&self) -> BindingInspection {
        let document = match self.store.load() {
            Ok(document) => document,
            Err(_) => {
                return BindingInspection { binding: None, state: ExistingAuthBindingState::Invalid, prepared: None };
            }
        };
        let Some(binding) = document.binding else {
            return BindingInspection { binding: None, state: ExistingAuthBindingState::NotConsented, prepared: None };
        };
        let spec = source_spec(&binding.source_provider_id);
        if !source_is_supported(&binding.source_provider_id) {
            return BindingInspection {
                binding: Some(binding),
                state: ExistingAuthBindingState::ModelUnavailable,
                prepared: None,
            };
        }
        let provider = self.models.provider(&binding.source_provider_id);
        let model = self.models.model(&binding.source_provider_id, &binding.model_id);
        if provider.is_none()
            || !same_fixed_base_url(
                provider.as_ref().and_then(|p| p.base_url.as_deref()),
                source_model_base_url(&binding.source_provider_id),
            )
            || binding.model_api != spec.0
            || binding.endpoint != spec.1
            || !model_supports_spec(model.as_ref(), &binding.source_provider_id)
        {
            return BindingInspection {
                binding: Some(binding),
                state: ExistingAuthBindingState::ModelUnavailable,
                prepared: None,
            };
        }
        let Some(prepared) = read_persisted_credential(self.credentials.as_ref(), &binding.source_provider_id) else {
            return BindingInspection {
                binding: Some(binding),
                state: ExistingAuthBindingState::Revoked,
                prepared: None,
            };
        };
        if prepared.expires_at.is_some_and(|expires| expires <= (self.now)()) {
            return BindingInspection {
                binding: Some(binding),
                state: ExistingAuthBindingState::Expired,
                prepared: None,
            };
        }
        if prepared.fingerprint != binding.credential_fingerprint {
            return BindingInspection {
                binding: Some(binding),
                state: ExistingAuthBindingState::IdentityDrift,
                prepared: None,
            };
        }
        BindingInspection { binding: Some(binding), state: ExistingAuthBindingState::Ready, prepared: Some(prepared) }
    }
}

fn existing_auth_error(code: &'static str, message: &str) -> ExistingAuthError {
    ExistingAuthError { code, message: message.to_owned() }
}

fn safe_timestamp(value: f64) -> f64 {
    if value.is_finite() && value.fract() == 0.0 && value > 0.0 { value } else { 0.0 }
}
