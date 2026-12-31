//! The pi.dev model overlay: `main/services/pi-remote-catalog.ts` (403 lines) plus the provider
//! seam and shared catalog types the overlay, the owned models store
//! ([`crate::pi_models_store`]) and the refresh service ([`crate::pi_catalog_refresh`]) agree on.
//!
//! This is the ONE automatic network fetch in Aiden (AGENTS.md "Network and privacy"): a fixed
//! `https://pi.dev/api/models/providers/<id>` request, no credentials, refreshed at launch and
//! hourly with a 4-hour freshness window. Every other catalog (models.dev) is manual-only.
//! Tests drive [`HttpFetch`] fakes and a [`Clock`]; nothing here runs on its own.

use std::collections::{BTreeSet, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use aiden_core::Clock;
use aiden_json::{Object, Value};
use aiden_pi_ai::prompt_cache_lifetimes::PromptCacheConfig;
use aiden_pi_ai::types::{Model, ModelCost, ModelCostTier};
use aiden_provider_prefs::custom_model_options::parse_sampling_params_by_thinking_level;
use aiden_shared::google_provider::{GOOGLE_PROVIDER_ID, is_selectable_google_catalog_model};

use crate::http::{FetchError, FetchRequest, FetchResponse, HttpFetch};

/// The pinned pi-ai release the catalog must match (`package.json`).
pub const AIDEN_PI_CATALOG_VERSION: &str = "1.10.0";
/// `Date.parse("2026-12-11T22:05:30.887Z")`: the bundled catalog generation.
pub const AIDEN_PI_CATALOG_GENERATED_AT: i64 = 1_797_026_730_887;
/// The overlay's user agent. It carries no account or device identity.
pub const AIDEN_PI_CATALOG_USER_AGENT: &str = "Aiden-Agent pi-ai/1.10.0";
/// `PI_REMOTE_CATALOG_REFRESH_INTERVAL_MS`: four hours.
pub const PI_REMOTE_CATALOG_REFRESH_INTERVAL_MS: i64 = 4 * 60 * 60 * 1000;
/// The fixed catalog origin. Overridable only for loopback tests.
pub const DEFAULT_CATALOG_BASE_URL: &str = "https://pi.dev";
/// `MAX_CATALOG_BYTES`.
pub const MAX_CATALOG_BYTES: usize = 5 * 1024 * 1024;
/// `MAX_CATALOG_MODELS`.
pub const MAX_CATALOG_MODELS: usize = 10_000;
const MAX_MODEL_ID_LENGTH: usize = 256;
const MAX_MODEL_NAME_LENGTH: usize = 256;
const MAX_TOKEN_LIMIT: f64 = 10_000_000.0;
/// Pi knows two limits of a request, three of its images and four of their size.
const MAX_INPUT_LIMITS: usize = 16;
const MAX_COST_RATE: f64 = 1_000_000.0;
const UNKNOWN_COST_SENTINEL: f64 = -1_000_000.0;
const MAX_CATALOG_CLOCK_SKEW_MS: i64 = 5 * 60 * 1000;

/// Why a catalog, provider or auth operation failed. `name` mirrors a JS `error.name`; `cause`
/// keeps the nested failure the UI must not project across IPC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiError {
    /// `error.name` (`Error`, `AbortError`, ...).
    pub name: String,
    /// `error.message`.
    pub message: String,
    /// `error.cause`.
    pub cause: Option<Box<PiError>>,
}

impl PiError {
    /// A plain `Error`.
    pub fn new(message: impl Into<String>) -> Self {
        Self { name: "Error".to_owned(), message: message.into(), cause: None }
    }
    /// An error with a JS name.
    pub fn named(name: &str, message: impl Into<String>) -> Self {
        Self { name: name.to_owned(), message: message.into(), cause: None }
    }
    /// The cancellation error every aborted operation reports.
    pub fn abort() -> Self {
        Self::named("AbortError", "Model catalog refresh was cancelled.")
    }
    /// A failure that wrapped `cause`.
    pub fn with_cause(message: impl Into<String>, cause: PiError) -> Self {
        Self { name: "Error".to_owned(), message: message.into(), cause: Some(Box::new(cause)) }
    }
    /// `error.name`.
    pub fn name(&self) -> &str {
        &self.name
    }
    /// `error.message`.
    pub fn message(&self) -> &str {
        &self.message
    }
    /// `error.cause`.
    pub fn cause(&self) -> Option<&PiError> {
        self.cause.as_deref()
    }
}

impl std::fmt::Display for PiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for PiError {}

/// `AbortSignal`: an abort flag plus the tokens that can also abort it.
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    state: Arc<AtomicBool>,
    links: Vec<CancelToken>,
}

impl CancelToken {
    /// A signal that is not aborted.
    pub fn new() -> Self {
        Self::default()
    }
    /// `new AbortController().signal`.
    pub fn controller() -> (Arc<AbortController>, Self) {
        let controller = Arc::new(AbortController::new());
        let token = controller.signal();
        (controller, token)
    }
    /// Abort this signal (and everything linked to it).
    pub fn abort(&self) {
        self.state.store(true, Ordering::SeqCst);
    }
    /// `signal.aborted`.
    pub fn is_aborted(&self) -> bool {
        self.state.load(Ordering::SeqCst) || self.links.iter().any(CancelToken::is_aborted)
    }
    /// `AbortSignal.any([self, other])`.
    pub fn with_link(&self, other: CancelToken) -> CancelToken {
        let mut linked = self.clone();
        linked.links.push(other);
        linked
    }
    /// `signal.throwIfAborted()`.
    pub fn check(&self) -> Result<(), PiError> {
        if self.is_aborted() { Err(PiError::abort()) } else { Ok(()) }
    }
}

/// The aborting half of `AbortController`.
#[derive(Debug, Default)]
pub struct AbortController {
    signal: CancelToken,
}

impl AbortController {
    /// A fresh controller.
    pub fn new() -> Self {
        Self { signal: CancelToken::new() }
    }
    /// Its signal.
    pub fn signal(&self) -> CancelToken {
        self.signal.clone()
    }
    /// `controller.abort()`.
    pub fn abort(&self) {
        self.signal.abort();
    }
}

/// A Pi credential (`Credential`): the tagged JSON is opaque here, so `api_key` and `oauth` are
/// helpers rather than a closed enum pi-ai may extend.
pub type Credential = Value;

/// `{ type: "api_key", key }`.
pub fn api_key_credential(key: &str) -> Credential {
    let mut object = Object::new();
    object.insert("type", Value::from("api_key"));
    object.insert("key", Value::from(key));
    Value::Object(object)
}

/// `{ type: "oauth", access, refresh, expires }`.
pub fn oauth_credential(access: &str, refresh: &str, expires: i64) -> Credential {
    let mut object = Object::new();
    object.insert("type", Value::from("oauth"));
    object.insert("access", Value::from(access));
    object.insert("refresh", Value::from(refresh));
    object.insert("expires", Value::Number(expires as f64));
    Value::Object(object)
}

/// `credential.type`.
pub fn credential_type(credential: &Credential) -> Option<&str> {
    credential.get("type").and_then(Value::as_str)
}

/// `credential.key`.
pub fn credential_key(credential: &Credential) -> Option<&str> {
    credential.get("key").and_then(Value::as_str)
}

/// `credential.access`.
pub fn credential_access(credential: &Credential) -> Option<&str> {
    credential.get("access").and_then(Value::as_str)
}

/// `credential.expires`, milliseconds since the epoch.
pub fn credential_expires(credential: &Credential) -> Option<i64> {
    credential.get("expires").and_then(Value::as_f64).map(|v| v as i64)
}

/// `ctx.env(name)`.
pub type EnvLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;
/// `ctx.fileExists(path)`.
pub type FileProbe = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// `AuthContext`: the ambient environment and file checks `auth.apiKey.resolve` may read.
#[derive(Clone)]
pub struct AuthContext {
    /// `ctx.env(name)`.
    pub env: EnvLookup,
    /// `ctx.fileExists(path)`.
    pub file_exists: FileProbe,
}

impl std::fmt::Debug for AuthContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AuthContext")
    }
}

impl Default for AuthContext {
    /// Pi's default context: no ambient values (apps pass a captured
    /// [`aiden_core::EnvSnapshot`]) and the real filesystem.
    fn default() -> Self {
        Self { env: Arc::new(|_| None), file_exists: Arc::new(|path| std::path::Path::new(path).exists()) }
    }
}

impl AuthContext {
    /// A context over a captured environment snapshot and the real filesystem.
    pub fn from_env(snapshot: aiden_core::EnvSnapshot) -> Self {
        Self {
            env: Arc::new(move |name| snapshot.get(name).map(str::to_owned)),
            file_exists: Arc::new(|path| std::path::Path::new(path).exists()),
        }
    }
    /// `ctx.env(name)`.
    pub fn env(&self, name: &str) -> Option<String> {
        (self.env)(name)
    }
    /// `ctx.fileExists(path)`.
    pub fn file_exists(&self, path: &str) -> bool {
        (self.file_exists)(path)
    }
}

/// `auth.apiKey.resolve`.
pub type ApiKeyResolve = Arc<dyn Fn(&AuthContext) -> Result<Option<(String, Credential)>, PiError> + Send + Sync>;
/// An OAuth login step.
pub type OAuthLogin = Arc<dyn Fn() -> Result<Credential, PiError> + Send + Sync>;
/// An OAuth refresh step.
pub type OAuthRefresh = Arc<dyn Fn(&Credential) -> Result<Credential, PiError> + Send + Sync>;
/// OAuth credential projection.
pub type OAuthToAuth = Arc<dyn Fn(&Credential) -> Result<Value, PiError> + Send + Sync>;
/// A provider refresh hook.
pub type ProviderRefresh = Arc<dyn Fn(RefreshModelsContext<'_>) -> Result<(), PiError> + Send + Sync>;

/// `auth.apiKey`.
#[derive(Clone)]
pub struct ApiKeyAuth {
    /// Display name.
    pub name: String,
    /// `resolve({ ctx })`: `Some((api key, credential))` or `None`.
    pub resolve: ApiKeyResolve,
}

/// `auth.oauth`.
#[derive(Clone)]
pub struct OAuthAuth {
    /// Display name.
    pub name: String,
    /// `login()`.
    pub login: OAuthLogin,
    /// `refresh(credential)`.
    pub refresh: OAuthRefresh,
    /// `toAuth(credential)`.
    pub to_auth: OAuthToAuth,
}

/// `Provider.auth`.
#[derive(Clone, Default)]
pub struct AuthConfig {
    /// API-key resolution.
    pub api_key: Option<ApiKeyAuth>,
    /// OAuth login/refresh.
    pub oauth: Option<OAuthAuth>,
}

/// One stored catalog (`ModelsStoreEntry` plus Aiden's validators).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelsStoreEntry {
    /// The models.
    pub models: Vec<Model>,
    /// `checkedAt`.
    pub checked_at: Option<i64>,
    /// `lastModified`.
    pub last_modified: Option<i64>,
    /// `etag`.
    pub etag: Option<String>,
}

impl ModelsStoreEntry {
    /// An entry with only models.
    pub fn models(models: Vec<Model>) -> Self {
        Self { models, ..Self::default() }
    }
}

/// `ModelsPublication.persist`.
#[derive(Debug, Clone, PartialEq)]
pub enum Persist {
    /// `persist: undefined`: leave storage alone.
    Unchanged,
    /// `persist: null`: delete the entry.
    Delete,
    /// `persist: entry`.
    Entry(ModelsStoreEntry),
}

/// `ModelsPublication`.
pub struct Publication {
    /// What to persist.
    pub persist: Persist,
    /// `publication.update?.()`: called only after an accepted publication.
    pub update: Option<Box<dyn FnOnce() + Send>>,
}

impl Publication {
    /// `{ persist }`.
    pub fn persist(persist: Persist) -> Self {
        Self { persist, update: None }
    }
    /// `{ persist, update }`.
    pub fn with_update(persist: Persist, update: impl FnOnce() + Send + 'static) -> Self {
        Self { persist, update: Some(Box::new(update)) }
    }
}

impl std::fmt::Debug for Publication {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Publication").field("persist", &self.persist).finish_non_exhaustive()
    }
}

/// `RefreshModelsContext`.
pub struct RefreshModelsContext<'a> {
    /// `context.credential`.
    pub credential: Option<Credential>,
    /// `context.stored`.
    pub stored: Option<ModelsStoreEntry>,
    /// `context.publish`.
    pub publish: &'a dyn Fn(Publication) -> Result<bool, PiError>,
    /// `context.allowNetwork`.
    pub allow_network: bool,
    /// `context.force`.
    pub force: bool,
    /// `context.signal`.
    pub signal: CancelToken,
}

/// A Pi provider's catalog half (`Provider` minus streaming and UI metadata).
pub trait CatalogProvider: Send + Sync {
    /// `provider.id`.
    fn id(&self) -> &str;
    /// `provider.baseUrl`.
    fn base_url(&self) -> &str;
    /// `provider.getModels()`.
    fn models(&self) -> Vec<Model>;
    /// `provider.refreshModels(context)`. Providers without one are static catalogs.
    fn refresh_models(&self, context: RefreshModelsContext<'_>) -> Result<(), PiError>;
    /// `provider.auth`.
    fn auth(&self) -> Option<AuthConfig> {
        None
    }
    /// Whether this is a [`PiRemoteCatalog`] wrapper.
    fn remote_catalog(&self) -> bool {
        false
    }
    /// [`isPiRemoteCatalogCacheFresh`] for this provider.
    fn cache_is_fresh(&self, _entry: Option<&ModelsStoreEntry>) -> bool {
        false
    }
    /// Whether `provider.refreshModels` exists (a static catalog has none).
    fn has_refresh(&self) -> bool {
        false
    }
}

/// A static provider (pinned models, no refresh), the baseline `withPiRemoteCatalog` wraps and
/// the plain providers registry hydration restores.
pub struct StaticProvider {
    id: String,
    base_url: String,
    models: Vec<Model>,
    auth: Option<AuthConfig>,
    refresh: Option<ProviderRefresh>,
}

impl StaticProvider {
    /// A static catalog.
    pub fn new(id: impl Into<String>, base_url: impl Into<String>, models: Vec<Model>) -> Self {
        Self { id: id.into(), base_url: base_url.into(), models, auth: None, refresh: None }
    }
    /// Adds `auth`.
    pub fn with_auth(mut self, auth: AuthConfig) -> Self {
        self.auth = Some(auth);
        self
    }
    /// Adds a refresh hook.
    pub fn with_refresh(
        mut self,
        refresh: impl Fn(RefreshModelsContext<'_>) -> Result<(), PiError> + Send + Sync + 'static,
    ) -> Self {
        self.refresh = Some(Arc::new(refresh));
        self
    }
    /// The pinned provider for `id`: its catalog data and base URL.
    pub fn pinned(id: &str) -> Self {
        let base_url = aiden_pi_ai::catalog::provider(id).map(|p| p.base_url.to_owned()).unwrap_or_default();
        Self::new(id, base_url, aiden_pi_ai::catalog::pinned_models(id))
    }
}

impl CatalogProvider for StaticProvider {
    fn id(&self) -> &str {
        &self.id
    }
    fn base_url(&self) -> &str {
        &self.base_url
    }
    fn models(&self) -> Vec<Model> {
        self.models.clone()
    }
    fn refresh_models(&self, context: RefreshModelsContext<'_>) -> Result<(), PiError> {
        match &self.refresh {
            Some(refresh) => refresh(context),
            None => Ok(()),
        }
    }
    fn auth(&self) -> Option<AuthConfig> {
        self.auth.clone()
    }
    fn has_refresh(&self) -> bool {
        self.refresh.is_some()
    }
}

/// `additionalAidenPiApis`: the APIs Aiden's own transports add to a pinned provider. Pi 1.10.0
/// ships every API its catalogs name, so there are none.
pub fn additional_aiden_pi_apis(_provider_id: &str) -> Vec<&'static str> {
    Vec::new()
}

/// `googleProviderModels()`: the bundled google catalog filtered by the shared policy.
pub fn google_provider_models() -> Vec<Model> {
    aiden_pi_ai::catalog::pinned_models(GOOGLE_PROVIDER_ID)
        .into_iter()
        .filter(|model| is_selectable_google_catalog_model(&model.id))
        .collect()
}

/// `PiRemoteCatalogOptions`.
#[derive(Clone, Default)]
pub struct PiRemoteCatalogOptions {
    /// `catalogBaseUrl`.
    pub catalog_base_url: Option<String>,
    /// `fetchImpl`. The default is the app's [`crate::http::UreqFetch`].
    pub fetch: Option<Arc<dyn HttpFetch>>,
    /// `now`.
    pub clock: Option<Arc<dyn Clock>>,
    /// `supportedApis`.
    pub supported_apis: Vec<String>,
    /// `localGeneratedAt`.
    pub local_generated_at: Option<i64>,
}

/// `CatalogPolicy`.
#[derive(Debug, Clone, Default)]
pub struct CatalogPolicy {
    /// `allowedApis`.
    pub allowed_apis: Option<HashSet<String>>,
    /// `allowedOrigins`.
    pub allowed_origins: Option<HashSet<String>>,
    /// `allowEmptyBaseUrl`.
    pub allow_empty_base_url: bool,
}

fn record(value: &Value) -> Option<&Object> {
    value.as_object()
}

fn catalog_entries(value: &Value) -> Option<Vec<&Value>> {
    if let Some(array) = value.as_array() {
        return Some(array.iter().collect());
    }
    let object = record(value)?;
    if object.contains_key("models") {
        return object.get("models").and_then(Value::as_array).map(|models| models.iter().collect());
    }
    Some(object.values().collect())
}

fn safe_positive_integer(value: Option<&Value>) -> Option<f64> {
    let number = value?.as_f64()?;
    if number.is_finite() && number.fract() == 0.0 && number > 0.0 && number <= MAX_TOKEN_LIMIT {
        Some(number)
    } else {
        None
    }
}

fn safe_cost(value: Option<&Value>) -> Option<f64> {
    let number = value?.as_f64()?;
    if number.is_finite() && (number == UNKNOWN_COST_SENTINEL || (0.0..=MAX_COST_RATE).contains(&number)) {
        Some(number)
    } else {
        None
    }
}

fn cost_from(value: &Value) -> Option<ModelCost> {
    let cost = record(value)?;
    let input = safe_cost(cost.get("input"))?;
    let output = safe_cost(cost.get("output"))?;
    let cache_read = safe_cost(cost.get("cacheRead"))?;
    let cache_write = safe_cost(cost.get("cacheWrite"))?;
    let tiers = match cost.get("tiers") {
        None | Some(Value::Null) => None,
        Some(Value::Array(items)) if items.len() <= 16 => {
            let mut tiers = Vec::with_capacity(items.len());
            for item in items {
                let tier = record(item)?;
                tiers.push(ModelCostTier {
                    input_tokens_above: safe_positive_integer(tier.get("inputTokensAbove"))?,
                    input: safe_cost(tier.get("input"))?,
                    output: safe_cost(tier.get("output"))?,
                    cache_read: safe_cost(tier.get("cacheRead"))?,
                    cache_write: safe_cost(tier.get("cacheWrite"))?,
                });
            }
            Some(tiers)
        }
        _ => return None,
    };
    let image_output = safe_cost(cost.get("imageOutput"));
    Some(ModelCost { input, output, cache_read, cache_write, image_output, tiers })
}

fn safe_thinking_level_map(value: Option<&Value>) -> bool {
    let Some(value) = value else { return true };
    let Some(map) = record(value) else { return false };
    const LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];
    map.iter().all(|(key, entry)| {
        LEVELS.contains(&key.as_str())
            && match entry {
                Value::Null => true,
                Value::String(text) => !text.is_empty() && text.encode_utf16().count() <= 64,
                _ => false,
            }
    })
}

fn safe_compat(value: Option<&Value>) -> bool {
    fn visit(entry: &Value, depth: usize, nodes: &mut usize) -> bool {
        *nodes += 1;
        if *nodes > 512 || depth > 8 {
            return false;
        }
        match entry {
            Value::Null | Value::Bool(_) => true,
            Value::Number(number) => number.is_finite(),
            Value::String(text) => text.encode_utf16().count() <= 1_024 && !text.contains(['\r', '\n']),
            Value::Array(items) => items.len() <= 64 && items.iter().all(|item| visit(item, depth + 1, nodes)),
            Value::Object(object) => {
                object.len() <= 64
                    && object.iter().all(|(key, item)| {
                        !key.is_empty()
                            && key.encode_utf16().count() <= 128
                            && key != "__proto__"
                            && key != "prototype"
                            && key != "constructor"
                            && visit(item, depth + 1, nodes)
                    })
            }
        }
    }
    match value {
        None => true,
        Some(value) => visit(value, 0, &mut 0),
    }
}

fn safe_base_url(value: Option<&Value>, policy: &CatalogPolicy) -> Option<String> {
    let text = value?.as_str()?;
    if text.is_empty() {
        return if policy.allow_empty_base_url { Some(String::new()) } else { None };
    }
    if text.encode_utf16().count() > 2_048 {
        return None;
    }
    let url = url::Url::parse(text).ok()?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    if let Some(allowed) = &policy.allowed_origins {
        let origin = url.origin().ascii_serialization();
        if !allowed.contains(&origin) {
            return None;
        }
    }
    Some(text.to_owned())
}

fn safe_header_name(name: &str) -> bool {
    let count = name.encode_utf16().count();
    (1..=128).contains(&count)
        && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+.^_`|~-".contains(&byte))
}

fn safe_headers(value: Option<&Value>) -> bool {
    let Some(value) = value else { return true };
    let Some(headers) = record(value) else { return false };
    if headers.len() > 32 {
        return false;
    }
    headers.iter().all(|(name, entry)| {
        let forbidden = ["authorization", "cookie", "proxy-authorization", "x-api-key", "x-auth-token"];
        safe_header_name(name)
            && !forbidden.contains(&name.to_ascii_lowercase().as_str())
            && entry.as_str().is_some_and(|text| text.encode_utf16().count() <= 1_024 && !text.contains(['\r', '\n']))
    })
}

fn normalize_model(provider_id: &str, value: &Value, policy: &CatalogPolicy) -> Option<Model> {
    let model = record(value)?;
    let id = model.get("id").and_then(Value::as_str).map(str::trim).unwrap_or_default();
    let name = model.get("name").and_then(Value::as_str).map(str::trim).unwrap_or_default();
    let api = model.get("api").and_then(Value::as_str).unwrap_or_default();
    if id.is_empty()
        || id.encode_utf16().count() > MAX_MODEL_ID_LENGTH
        || name.is_empty()
        || name.encode_utf16().count() > MAX_MODEL_NAME_LENGTH
        || api.is_empty()
        || policy.allowed_apis.as_ref().is_some_and(|allowed| !allowed.contains(api))
    {
        return None;
    }
    let base_url = safe_base_url(model.get("baseUrl"), policy)?;
    let reasoning = model.get("reasoning")?.as_bool()?;
    let input = model.get("input")?.as_array()?;
    if input.is_empty() || input.len() > 2 {
        return None;
    }
    let mut seen = HashSet::new();
    let mut inputs = Vec::with_capacity(input.len());
    for entry in input {
        let text = entry.as_str()?;
        if text != "text" && text != "image" {
            return None;
        }
        if !seen.insert(text) {
            return None;
        }
        inputs.push(text.to_owned());
    }
    let cost = cost_from(model.get("cost")?)?;
    let context_window = safe_positive_integer(model.get("contextWindow"))?;
    let max_tokens = safe_positive_integer(model.get("maxTokens"))?;
    if !safe_thinking_level_map(model.get("thinkingLevelMap"))
        || !safe_compat(model.get("compat"))
        || !safe_headers(model.get("headers"))
    {
        return None;
    }
    let sampling_params_by_thinking_level = match model.get("samplingParamsByThinkingLevel") {
        None | Some(Value::Null) => None,
        Some(value) => {
            parse_sampling_params_by_thinking_level(value).ok()?;
            value.as_object().cloned()
        }
    };
    Some(Model {
        id: id.to_owned(),
        name: name.to_owned(),
        api: api.to_owned(),
        provider: provider_id.to_owned(),
        base_url,
        reasoning,
        thinking_level_map: model.get("thinkingLevelMap").and_then(Value::as_object).cloned(),
        input: inputs,
        cost,
        context_window,
        max_tokens,
        headers: model.get("headers").and_then(Value::as_object).cloned(),
        compat: model.get("compat").and_then(Value::as_object).cloned(),
        sampling_params: None,
        sampling_params_by_thinking_level,
        prompt_cache: cache_lifetimes(model.get("promptCache")),
        input_limits: input_limits(model.get("inputLimits")),
    })
}

/// How large a request and its images may be, as pi.dev says it (`ModelInputLimits` of Pi: numbers, in up to
/// three levels). Limits in another form are left out; the model stays.
fn input_limits(value: Option<&Value>) -> Option<Object> {
    fn are_limits(limits: &Object, levels: usize) -> bool {
        let few = !limits.is_empty() && limits.len() <= MAX_INPUT_LIMITS;
        few && limits.iter().all(|(_, limit)| match limit {
            Value::Object(limits) => levels > 1 && are_limits(limits, levels - 1),
            limit => limit.as_f64().is_some_and(|limit| limit.is_finite() && limit > 0.0),
        })
    }
    let limits = value?.as_object()?;
    are_limits(limits, 3).then(|| limits.clone())
}

/// How long the provider keeps a cached prompt, as pi.dev says it: what warms a cache in time asks for it.
/// Lifetimes that make no sense are left out; the model stays.
fn cache_lifetimes(value: Option<&Value>) -> Option<PromptCacheConfig> {
    let seconds = |name: &str| value?.get(name)?.as_f64().filter(|seconds| seconds.is_finite() && *seconds > 0.0);
    let lifetimes = PromptCacheConfig { short: seconds("short"), long: seconds("long") };
    (lifetimes != PromptCacheConfig::default()).then_some(lifetimes)
}

/// `parsePiRemoteCatalog`: validates a pi.dev catalog payload and pins every model to
/// `provider_id`. Non-chat operations (`type` other than `chat`) never become chat models.
pub fn parse_pi_remote_catalog(
    provider_id: &str,
    value: &Value,
    policy: &CatalogPolicy,
) -> Result<Vec<Model>, PiError> {
    let Some(entries) = catalog_entries(value) else {
        return Err(PiError::new(format!("Invalid model catalog for provider \"{provider_id}\".")));
    };
    if entries.len() > MAX_CATALOG_MODELS {
        return Err(PiError::new(format!("Invalid model catalog for provider \"{provider_id}\".")));
    }
    let mut models = Vec::new();
    let mut ids = BTreeSet::new();
    for entry in entries {
        let entry_type = record(entry).and_then(|model| model.get("type")).and_then(Value::as_str);
        if entry_type.is_some_and(|kind| kind != "chat") {
            continue;
        }
        let Some(model) = normalize_model(provider_id, entry, policy) else {
            return Err(PiError::new(format!("Invalid model catalog entry for provider \"{provider_id}\".")));
        };
        if !ids.insert(model.id.clone()) {
            return Err(PiError::new(format!("Invalid model catalog entry for provider \"{provider_id}\".")));
        }
        models.push(model);
    }
    Ok(models)
}

fn version_parts(value: &str) -> Option<[u64; 3]> {
    let core = value.trim().split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some([major, minor, patch])
}

/// `catalogVersionSupported`.
pub fn catalog_version_supported(minimum: Option<&str>) -> bool {
    let Some(minimum) = minimum.filter(|value| !value.is_empty()) else { return true };
    let Some(required) = version_parts(minimum) else { return false };
    let Some(installed) = version_parts(AIDEN_PI_CATALOG_VERSION) else { return false };
    for index in 0..3 {
        if installed[index] > required[index] {
            return true;
        }
        if installed[index] < required[index] {
            return false;
        }
    }
    true
}

/// `encodeURIComponent`.
fn encode_uri_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        let keep = byte.is_ascii_alphanumeric()
            || matches!(byte, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')');
        if keep {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

fn merge_models(baseline: &[Model], dynamic: &[Model]) -> Vec<Model> {
    let mut merged = baseline.to_vec();
    for model in dynamic {
        match merged.iter_mut().find(|entry| entry.id == model.id) {
            Some(entry) => *entry = model.clone(),
            None => merged.push(model.clone()),
        }
    }
    merged
}

/// `withPiRemoteCatalog`: adds a durable, credential-free pi.dev overlay to a static provider.
pub struct PiRemoteCatalog {
    provider: Arc<dyn CatalogProvider>,
    baseline: Vec<Model>,
    policy: CatalogPolicy,
    catalog_base_url: String,
    fetch: Arc<dyn HttpFetch>,
    clock: Arc<dyn Clock>,
    local_generated_at: i64,
    dynamic: Arc<Mutex<Vec<Model>>>,
    active: Mutex<Option<Arc<ActiveRefresh>>>,
}

/// `activeNetworkRefresh`: the in-flight network request a concurrent refresh joins, unless its
/// signal was aborted (then a new request starts instead).
struct ActiveRefresh {
    signal: CancelToken,
    done: Mutex<Option<Result<(), PiError>>>,
    wake: Condvar,
}

impl ActiveRefresh {
    fn complete(&self, result: Result<(), PiError>) {
        *self.done.lock().unwrap_or_else(PoisonError::into_inner) = Some(result);
        self.wake.notify_all();
    }
    /// `return activeNetworkRefresh.task`: wait for the joined request; the joiner's own abort
    /// releases it at once.
    fn join(&self, own: &CancelToken) -> Result<(), PiError> {
        let mut done = self.done.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(result) = done.as_ref() {
                return result.clone();
            }
            if own.is_aborted() {
                return Err(PiError::abort());
            }
            done = self.wake.wait_timeout(done, Duration::from_millis(5)).unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

impl std::fmt::Debug for PiRemoteCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PiRemoteCatalog").field("id", &self.provider.id()).finish_non_exhaustive()
    }
}

impl PiRemoteCatalog {
    /// Wraps `provider` with the overlay and the options the TS factory accepts.
    pub fn wrap(provider: Arc<dyn CatalogProvider>, options: PiRemoteCatalogOptions) -> Self {
        let baseline = provider.models();
        let mut allowed_apis: HashSet<String> = baseline.iter().map(|model| model.api.clone()).collect();
        allowed_apis.extend(options.supported_apis.iter().cloned());
        let mut allowed_origins = HashSet::new();
        let mut origins = vec![provider.base_url().to_owned()];
        origins.extend(baseline.iter().map(|model| model.base_url.clone()));
        for value in origins.iter().filter(|value| !value.is_empty()) {
            if let Ok(url) = url::Url::parse(value) {
                allowed_origins.insert(url.origin().ascii_serialization());
            }
        }
        let allow_empty_base_url = provider.base_url().is_empty() || baseline.iter().any(|m| m.base_url.is_empty());
        let policy = CatalogPolicy {
            allowed_apis: Some(allowed_apis),
            allowed_origins: Some(allowed_origins),
            allow_empty_base_url,
        };
        Self {
            baseline,
            policy,
            catalog_base_url: options
                .catalog_base_url
                .unwrap_or_else(|| DEFAULT_CATALOG_BASE_URL.to_owned())
                .trim_end_matches('/')
                .to_owned(),
            fetch: options.fetch.unwrap_or_else(|| Arc::new(crate::http::UreqFetch)),
            clock: options.clock.unwrap_or_else(|| Arc::new(aiden_core::SystemClock::new())),
            local_generated_at: options.local_generated_at.unwrap_or(AIDEN_PI_CATALOG_GENERATED_AT),
            dynamic: Arc::new(Mutex::new(Vec::new())),
            active: Mutex::new(None),
            provider,
        }
    }

    /// The catalog-policy view of a stored entry.
    fn restored_catalog(&self, entry: Option<&ModelsStoreEntry>) -> Option<(Vec<Model>, i64)> {
        let entry = entry?;
        let last_modified = entry.last_modified?;
        let accepted_at = entry.checked_at?;
        if last_modified <= self.local_generated_at
            || last_modified > accepted_at.saturating_add(MAX_CATALOG_CLOCK_SKEW_MS)
        {
            return None;
        }
        let models = parse_pi_remote_catalog(self.provider.id(), &models_value(&entry.models), &self.policy).ok()?;
        Some((models, last_modified))
    }

    /// `cacheIsFresh`.
    fn cache_is_fresh(&self, entry: Option<&ModelsStoreEntry>) -> bool {
        let Some(entry) = entry else { return false };
        let Some(checked_at) = entry.checked_at else { return false };
        let now = self.clock.now_ms();
        if checked_at > now.saturating_add(MAX_CATALOG_CLOCK_SKEW_MS)
            || now.saturating_sub(checked_at) >= PI_REMOTE_CATALOG_REFRESH_INTERVAL_MS
        {
            return false;
        }
        if self.restored_catalog(Some(entry)).is_some() {
            return true;
        }
        // A 404/501 is a valid negative cache entry: empty, with no validators.
        entry.models.is_empty() && entry.last_modified.is_none() && entry.etag.is_none()
    }

    fn set_dynamic(&self, models: Vec<Model>) {
        *self.dynamic.lock().unwrap_or_else(PoisonError::into_inner) = models;
    }

    fn dynamic(&self) -> Vec<Model> {
        self.dynamic.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn fetch_catalog(&self, signal: &CancelToken, validator: Option<&str>) -> Result<FetchResponse, PiError> {
        let url =
            format!("{}/api/models/providers/{}", self.catalog_base_url, encode_uri_component(self.provider.id()));
        let mut headers = vec![
            ("accept".to_owned(), "application/json".to_owned()),
            ("user-agent".to_owned(), AIDEN_PI_CATALOG_USER_AGENT.to_owned()),
        ];
        if let Some(validator) = validator {
            headers.push(("if-none-match".to_owned(), validator.to_owned()));
        }
        let request = FetchRequest::get(url, headers, 30_000, MAX_CATALOG_BYTES + 1);
        match self.fetch.fetch(&request) {
            Ok(response) => Ok(response),
            // `fetch(url, { signal })` rejects with an AbortError once its signal aborted.
            Err(FetchError::Cancelled) => Err(PiError::abort()),
            Err(_) if signal.is_aborted() => Err(PiError::abort()),
            Err(FetchError::TooLarge) => Err(PiError::new("Model catalog response is too large.")),
            Err(FetchError::Timeout) => Err(PiError::new("Model catalog request timed out.")),
            Err(FetchError::Transport(detail)) => {
                Err(PiError::new(format!("Model catalog request failed for {}: {detail}", self.provider.id())))
            }
        }
    }

    fn refresh(&self, context: &RefreshModelsContext<'_>) -> Result<(), PiError> {
        let stored = context.stored.clone();
        let restored = self.restored_catalog(stored.as_ref());
        self.set_dynamic(restored.as_ref().map(|(models, _)| models.clone()).unwrap_or_default());
        if !context.allow_network || context.signal.is_aborted() {
            return Ok(());
        }
        if !context.force && self.cache_is_fresh(stored.as_ref()) {
            return Ok(());
        }
        let mine = {
            let mut active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(current) = active.as_ref().filter(|current| !current.signal.is_aborted()) {
                let current = Arc::clone(current);
                drop(active);
                return current.join(&context.signal);
            }
            let mine = Arc::new(ActiveRefresh {
                signal: context.signal.clone(),
                done: Mutex::new(None),
                wake: Condvar::new(),
            });
            *active = Some(Arc::clone(&mine));
            mine
        };
        let result = self.refresh_network(context, stored.as_ref(), restored.as_ref());
        mine.complete(result.clone());
        let mut active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
        if active.as_ref().is_some_and(|current| Arc::ptr_eq(current, &mine)) {
            *active = None;
        }
        result
    }

    fn refresh_network(
        &self,
        context: &RefreshModelsContext<'_>,
        stored: Option<&ModelsStoreEntry>,
        restored: Option<&(Vec<Model>, i64)>,
    ) -> Result<(), PiError> {
        let validator = if restored.is_some() { stored.and_then(|entry| entry.etag.as_deref()) } else { None };
        let response = self.fetch_catalog(&context.signal, validator)?;
        if context.signal.is_aborted() {
            return Ok(());
        }
        let checked_at = self.clock.now_ms();
        if response.status == 304 && stored.is_some() && restored.is_some() {
            let mut entry = stored.cloned().unwrap_or_default();
            entry.checked_at = Some(checked_at.max(entry.checked_at.unwrap_or(0)));
            (context.publish)(Publication::persist(Persist::Entry(entry)))?;
            return Ok(());
        }
        if response.status == 404 || response.status == 501 {
            let mut retained = match (restored, stored) {
                (Some(_), Some(stored)) => stored.clone(),
                _ => ModelsStoreEntry::default(),
            };
            retained.checked_at = Some(match (restored, stored) {
                (Some(_), Some(stored)) => checked_at.max(stored.checked_at.unwrap_or(0)),
                _ => checked_at,
            });
            retained.etag = None;
            // The in-memory update runs inside the publication's queue slot, only when accepted.
            let dynamic = Arc::clone(&self.dynamic);
            let models = restored.map(|(models, _)| models.clone()).unwrap_or_default();
            (context.publish)(Publication::with_update(Persist::Entry(retained), move || {
                *dynamic.lock().unwrap_or_else(PoisonError::into_inner) = models;
            }))?;
            return Ok(());
        }
        if !(200..300).contains(&response.status) {
            return Err(PiError::new(format!(
                "Model catalog request failed for {}: {}",
                self.provider.id(),
                response.status
            )));
        }
        if let Some(minimum) = response.header("x-pi-model-catalog-minimum-version")
            && !catalog_version_supported(Some(minimum))
        {
            return Err(PiError::new(format!("{} model catalog requires Pi {minimum}.", self.provider.id())));
        }
        if response.body.len() > MAX_CATALOG_BYTES {
            return Err(PiError::new("Model catalog response is too large."));
        }
        if response.body.is_empty() {
            return Err(PiError::new("Model catalog response is empty."));
        }
        let text =
            std::str::from_utf8(&response.body).map_err(|_| PiError::new("Model catalog response is invalid JSON."))?;
        let value = aiden_json::parse(text).map_err(|_| PiError::new("Model catalog response is invalid JSON."))?;
        let refreshed = parse_pi_remote_catalog(self.provider.id(), &value, &self.policy)?;
        if context.signal.is_aborted() {
            return Ok(());
        }
        let last_modified = response.header("last-modified").and_then(parse_http_date);
        let Some(last_modified) = last_modified else {
            return Err(PiError::new(format!(
                "{} model catalog is missing a newer generation timestamp.",
                self.provider.id()
            )));
        };
        if last_modified <= self.local_generated_at {
            return Err(PiError::new(format!(
                "{} model catalog is missing a newer generation timestamp.",
                self.provider.id()
            )));
        }
        if last_modified > checked_at.saturating_add(MAX_CATALOG_CLOCK_SKEW_MS) {
            return Err(PiError::new(format!(
                "{} model catalog has an invalid future generation timestamp.",
                self.provider.id()
            )));
        }
        if let Some((_, cached)) = restored
            && last_modified < *cached
        {
            return Err(PiError::new(format!(
                "{} model catalog is older than the cached generation.",
                self.provider.id()
            )));
        }
        let entry = ModelsStoreEntry {
            models: refreshed.clone(),
            checked_at: Some(checked_at),
            last_modified: Some(last_modified),
            etag: response.header("etag").map(str::to_owned),
        };
        let dynamic = Arc::clone(&self.dynamic);
        let signal = context.signal.clone();
        (context.publish)(Publication::with_update(Persist::Entry(entry), move || {
            if !signal.is_aborted() {
                *dynamic.lock().unwrap_or_else(PoisonError::into_inner) = refreshed;
            }
        }))?;
        Ok(())
    }
}

/// The JSON array a stored entry's models serialize to (the parser accepts `Model` JSON).
fn models_value(models: &[Model]) -> Value {
    Value::Array(models.iter().filter_map(|model| aiden_json::to_value(model).ok()).collect())
}

/// `Date.parse` of an RFC 7231 HTTP date (`Wed, 23 Sep 2026 16:00:00 GMT`), in milliseconds.
pub fn parse_http_date(value: &str) -> Option<i64> {
    let tokens: Vec<&str> = value.split_whitespace().collect();
    if tokens.len() != 6 || !tokens[0].ends_with(',') || !tokens[5].eq_ignore_ascii_case("GMT") {
        return None;
    }
    let day: i64 = tokens[1].parse().ok()?;
    let month = match tokens[2] {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    };
    let year: i64 = tokens[3].parse().ok()?;
    let mut clock = tokens[4].split(':');
    let hour: i64 = clock.next()?.parse().ok()?;
    let minute: i64 = clock.next()?.parse().ok()?;
    let second: i64 = clock.next()?.parse().ok()?;
    let days = days_from_civil(year, month, day);
    Some(((days * 86_400) + hour * 3_600 + minute * 60 + second) * 1_000)
}

/// Days since 1970-01-01 for a proleptic Gregorian date (`Howard Hinnant`'s algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `isPiRemoteCatalogProvider`.
pub fn is_pi_remote_catalog_provider(provider: &dyn CatalogProvider) -> bool {
    provider.remote_catalog()
}

/// `isPiRemoteCatalogCacheFresh`.
pub fn is_pi_remote_catalog_cache_fresh(provider: &dyn CatalogProvider, entry: Option<&ModelsStoreEntry>) -> bool {
    provider.cache_is_fresh(entry)
}

impl CatalogProvider for PiRemoteCatalog {
    fn id(&self) -> &str {
        self.provider.id()
    }
    fn base_url(&self) -> &str {
        self.provider.base_url()
    }
    fn models(&self) -> Vec<Model> {
        merge_models(&self.baseline, &self.dynamic())
            .into_iter()
            .filter(|model| self.provider.id() != GOOGLE_PROVIDER_ID || is_selectable_google_catalog_model(&model.id))
            .collect()
    }
    fn refresh_models(&self, context: RefreshModelsContext<'_>) -> Result<(), PiError> {
        self.refresh(&context)
    }
    fn auth(&self) -> Option<AuthConfig> {
        self.provider.auth()
    }
    fn remote_catalog(&self) -> bool {
        true
    }
    fn cache_is_fresh(&self, entry: Option<&ModelsStoreEntry>) -> bool {
        PiRemoteCatalog::cache_is_fresh(self, entry)
    }
    fn has_refresh(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model_with(field: &str, value: Value) -> Model {
        let mut model = aiden_json::json!({
            "id": "m", "name": "M", "api": "openai-completions", "baseUrl": "https://example.com/v1",
            "reasoning": false, "input": ["text"], "contextWindow": 1000, "maxTokens": 100,
            "cost": { "input": 1, "output": 1, "cacheRead": 0, "cacheWrite": 0 },
        });
        model.as_object_mut().unwrap().insert(field, value);
        let list = Value::Array(vec![model]);
        parse_pi_remote_catalog("p", &list, &CatalogPolicy::default()).unwrap().remove(0)
    }

    /// Pi keeps how large a request and its images may be, and the npm version reads it from the lists that a
    /// refresh here saves.
    #[test]
    fn a_models_input_limits_survive_a_refresh_and_the_file() {
        let read = |limits: &str| model_with("inputLimits", aiden_json::parse(limits).unwrap());
        let limits = r#"{"maxRequestBytes":33554432,"images":{"maxPerRequest":100,"resize":{"maxWidth":2000}}}"#;
        let entry = ModelsStoreEntry { models: vec![read(limits)], ..ModelsStoreEntry::default() };
        let saved = crate::pi_models_store::entry_to_value(&entry);
        let again = crate::pi_models_store::entry_from_value(&saved).unwrap();
        let kept = again.models[0].input_limits.clone().expect("the limits are kept");
        assert_eq!(aiden_json::to_string(&Value::Object(kept)), limits);
        for senseless in ["{}", "\"2 MB\"", r#"{"maxRequestBytes":-1}"#, r#"{"images":{"a":{"b":{"c":1}}}}"#] {
            assert_eq!(read(senseless).input_limits, None, "{senseless}");
        }
    }

    /// Pi keeps what pi.dev says of a model's cache, and warming a cache in time needs it.
    #[test]
    fn a_models_cache_lifetimes_are_kept_and_senseless_ones_left_out() {
        let read = |lifetimes: Value| {
            model_with("promptCache", lifetimes).prompt_cache.map(|lifetimes| (lifetimes.short, lifetimes.long))
        };
        let json = |text: &str| aiden_json::parse(text).unwrap();
        assert_eq!(read(json(r#"{"short":300,"long":3600}"#)), Some((Some(300.0), Some(3_600.0))));
        assert_eq!(read(json(r#"{"short":-1,"long":3600}"#)), Some((None, Some(3_600.0))));
        assert_eq!((read(json("{}")), read(json("\"soon\""))), (None, None));
    }
}
