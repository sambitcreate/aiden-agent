//! Port of `main/services/model-runtime-core.ts`: resolve one chat turn's Pi model, owning
//! collection, transport and credentials, plus the Bot admission fence that pins resolved auth.
//!
//! The Pi `Models` collection is a small set of injected closures here ([`RuntimeModels`]): Aiden
//! only needs `getModel`, `getAuth`, `streamSimple` and the deferred calls around one runtime.
//! [`pi_transport_stream`] is Pi's dispatcher over the Rust transport (`aiden_pi_ai::transport`),
//! which serves the built-in providers and the openai-completions / anthropic-messages APIs a
//! custom endpoint uses.

#![allow(clippy::type_complexity, reason = "injected Pi closure signatures keep the TS dependency shape")]

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_generation_core::prompt_cache::{CacheModel, StableHeadRegistry, with_prompt_cache_breakpoints_payload};
use aiden_json::{Object, Value};
use aiden_pi_ai::transport::{Client, PayloadFn, stream_simple_with_payload};
use aiden_pi_ai::{AbortHandle, AssistantMessage, Context, EventStream, Model, SimpleStreamOptions};
use aiden_provider_prefs::types::Provider;

use crate::catalog::{CatalogProvider, RuntimeModelLimits, conservative_runtime_limits};
use crate::generation_runtime::{
    build_model, resolve_runtime_api_key, resolve_runtime_headers, with_opencode_session_attribution,
    without_message_threads,
};

/// `OPENAI_CODEX_PROVIDER_LABEL`.
pub const OPENAI_CODEX_PROVIDER_LABEL: &str = "ChatGPT / Codex";
/// `OPENAI_CODEX_BASE_URL`.
pub const OPENAI_CODEX_BASE_URL: &str = "https://chatgpt.com/backend-api";

const ANOTHER_MODEL: &str = "Pinned Bot provider auth cannot be reused for another model.";
const ANOTHER_PROVIDER: &str = "Pinned Bot provider auth cannot be reused for another provider.";

/// The options one `streamSimple` call carries: pi's `SimpleStreamOptions` plus the members the
/// Rust options struct leaves to the caller (`env`, `onPayload`, `signal`).
#[derive(Clone, Default)]
pub struct RuntimeStreamOptions {
    /// `apiKey`, `headers`, `sessionId`, `reasoning`, ...
    pub options: SimpleStreamOptions,
    /// `env`: provider configuration such as ADC paths and federation ids.
    pub env: Option<Object>,
    /// `onPayload`: sees the request body and may replace it.
    pub on_payload: Option<Arc<PayloadFn>>,
    /// `signal`.
    pub abort: Option<AbortHandle>,
}

impl std::fmt::Debug for RuntimeStreamOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeStreamOptions")
            .field("options", &self.options)
            .field("env", &self.env.as_ref().map(|env| env.keys().cloned().collect::<Vec<_>>()))
            .field("on_payload", &self.on_payload.is_some())
            .finish_non_exhaustive()
    }
}

impl From<SimpleStreamOptions> for RuntimeStreamOptions {
    fn from(options: SimpleStreamOptions) -> Self {
        Self { options, ..Self::default() }
    }
}

/// `ProviderStreams["streamSimple"]`: hands one request to a provider transport. `Err` is what
/// Pi throws synchronously.
pub type StreamSimple = dyn Fn(&Model, &Context, &RuntimeStreamOptions) -> Result<EventStream, String> + Send + Sync;

/// `fetchDeferred(model, handle, options)`: the settled deferred response.
pub type FetchDeferred =
    dyn Fn(&Model, &Value, &RuntimeStreamOptions) -> Result<Option<AssistantMessage>, String> + Send + Sync;

/// `cancelDeferred(model, handle, options)`.
pub type CancelDeferred = dyn Fn(&Model, &Value, &RuntimeStreamOptions) -> Result<(), String> + Send + Sync;

/// What `getAuth` is asked about: a provider id or a model.
#[derive(Debug, Clone, Copy)]
pub enum AuthTarget<'a> {
    /// `getAuth("google")`.
    Provider(&'a str),
    /// `getAuth(model)`.
    Model(&'a Model),
}

/// `getAuth`.
pub type GetAuth = dyn Fn(AuthTarget<'_>) -> Result<Option<AuthResult>, String> + Send + Sync;

/// The Pi `Models` member the runtime keeps: one provider's models, auth and dispatcher.
pub struct RuntimeModels {
    /// `getModel(provider, id)`.
    pub get_model: Box<dyn Fn(&str, &str) -> Option<Model> + Send + Sync>,
    /// `getAuth(providerOrModel)`; `None` when this collection resolves no auth itself.
    pub get_auth: Option<Arc<GetAuth>>,
    /// `streamSimple`.
    pub stream_simple: Arc<StreamSimple>,
    /// `fetchDeferred`, when the provider supports deferred responses.
    pub fetch_deferred: Option<Arc<FetchDeferred>>,
    /// `cancelDeferred`, when the provider supports deferred cancellation.
    pub cancel_deferred: Option<Arc<CancelDeferred>>,
}

impl RuntimeModels {
    /// A collection that only dispatches through `stream_simple`.
    pub fn streaming(stream_simple: Arc<StreamSimple>) -> Self {
        Self {
            get_model: Box::new(|_, _| None),
            get_auth: None,
            stream_simple,
            fetch_deferred: None,
            cancel_deferred: None,
        }
    }
}

impl std::fmt::Debug for RuntimeModels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeModels").finish_non_exhaustive()
    }
}

/// `ResolvedModelRuntime`.
pub struct ResolvedModelRuntime {
    /// The configured provider (legacy) or Pi's built-in record.
    pub provider: Provider,
    /// The request model.
    pub model: Model,
    /// The owning Pi collection.
    pub models: Arc<RuntimeModels>,
    /// A resolved legacy API key, when this runtime reads one.
    pub api_key: Option<String>,
    /// Runtime headers, when keyless.
    pub headers: Option<Object>,
    /// `streams.streamSimple`: the provider transport, with Aiden's prompt-cache breakpoints
    /// (Codex excepted: its stream is handed over as is).
    pub streams: Arc<StreamSimple>,
    /// The chats' stable heads the breakpoints read (shared with the turn that registers them).
    pub stable_heads: Arc<Mutex<StableHeadRegistry>>,
}

impl std::fmt::Debug for ResolvedModelRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolvedModelRuntime")
            .field("provider", &self.provider.id)
            .field("model", &self.model.id)
            .finish_non_exhaustive()
    }
}

/// `ModelRuntimeDependencies`: everything the resolver reads, injected.
pub struct ModelRuntimeDependencies {
    /// `getProvider`.
    pub get_provider: Box<dyn Fn(&str) -> Result<Option<Provider>, String> + Send + Sync>,
    /// `getApiKey`.
    pub get_api_key: Box<dyn Fn(&Provider) -> Result<Option<String>, String> + Send + Sync>,
    /// `resolveRuntimeLimits`.
    pub resolve_runtime_limits: Box<dyn Fn(&Provider, &str) -> Result<RuntimeModelLimits, String> + Send + Sync>,
    /// `codex.models`.
    pub codex_models: Arc<RuntimeModels>,
    /// `codex.prepareRuntimeModel`.
    pub codex_prepare_runtime_model: Box<dyn Fn(&str, Option<Arc<AtomicBool>>) -> Result<Model, String> + Send + Sync>,
    /// `codex.streamSimple`.
    pub codex_stream_simple: Arc<StreamSimple>,
    /// `native.models`.
    pub native_models: Arc<RuntimeModels>,
    /// `native.getProvider`.
    pub native_get_provider: Box<dyn Fn(&str) -> Option<Provider> + Send + Sync>,
    /// `native.getModel`.
    pub native_get_model: Box<dyn Fn(&str, &str) -> Option<Model> + Send + Sync>,
    /// `native.streamSimple`: Pi's dispatcher, also the API implementation a custom endpoint's
    /// provider uses (the Rust transport dispatches by `model.api`).
    pub native_stream_simple: Arc<StreamSimple>,
    /// The process's stable-head registry (`rememberStableHead`).
    pub stable_heads: Arc<Mutex<StableHeadRegistry>>,
}

/// Pi's `streamSimple` over the Rust transport: builds the request for `model.api`, runs
/// `onPayload`, and sends it.
pub fn pi_transport_stream(client: Client) -> Arc<StreamSimple> {
    Arc::new(move |model: &Model, context: &Context, options: &RuntimeStreamOptions| {
        let abort = options.abort.clone().unwrap_or_default();
        stream_simple_with_payload(&client, model, context, &options.options, abort, options.on_payload.as_deref())
    })
}

/// `withPromptCacheBreakpoints`: add Aiden's breakpoints on every request through `stream`. Runs
/// before any payload hook the caller passed, which then sees the final payload and whose
/// replacement wins.
pub fn with_prompt_cache_breakpoints(
    stream: Arc<StreamSimple>,
    stable_heads: Arc<Mutex<StableHeadRegistry>>,
) -> Arc<StreamSimple> {
    Arc::new(move |model: &Model, context: &Context, options: &RuntimeStreamOptions| {
        if model.api != "anthropic-messages" && model.api != "bedrock-converse-stream" {
            return stream(model, context, options);
        }
        let stable_head = stable_heads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .head_for(options.options.session_id.as_deref())
            .map(str::to_owned);
        let host_on_payload = options.on_payload.clone();
        let on_payload: Arc<PayloadFn> = Arc::new(move |payload: &Value, payload_model: &Model| {
            let cache_model =
                CacheModel { id: Some(payload_model.id.as_str()), name: Some(payload_model.name.as_str()) };
            let rewritten =
                with_prompt_cache_breakpoints_payload(payload, &payload_model.api, stable_head.as_deref(), cache_model);
            let current = rewritten.as_ref().unwrap_or(payload);
            let host_replacement = host_on_payload.as_ref().and_then(|hook| hook(current, payload_model));
            host_replacement.or(rewritten)
        });
        stream(model, context, &RuntimeStreamOptions { on_payload: Some(on_payload), ..options.clone() })
    })
}

fn catalog_of(provider: &Provider) -> CatalogProvider {
    CatalogProvider {
        id: provider.id.clone(),
        kind: Some(provider.kind.clone()),
        base_url: provider.base_url.clone(),
        model_metadata: provider.model_metadata.clone(),
        deployment: provider.deployment.clone(),
    }
}

fn codex_runtime_provider() -> Provider {
    Provider {
        id: crate::generation_runtime::OPENAI_CODEX_PROVIDER_ID.to_owned(),
        kind: "openai".to_owned(),
        label: OPENAI_CODEX_PROVIDER_LABEL.to_owned(),
        base_url: OPENAI_CODEX_BASE_URL.to_owned(),
        needs_key: true,
        is_preset: Some(true),
        ..Provider::default()
    }
}

/// `{ ...base, ...over }` for request headers: names compare case-insensitively (HTTP), and a
/// `None` value deletes a default header.
pub(crate) fn merge_headers(
    base: &[(String, Option<String>)],
    over: &[(String, Option<String>)],
) -> Vec<(String, Option<String>)> {
    let mut merged: Vec<(String, Option<String>)> =
        base.iter().filter(|(name, _)| !over.iter().any(|(o, _)| o.eq_ignore_ascii_case(name))).cloned().collect();
    merged.extend(over.iter().cloned());
    merged
}

pub(crate) fn header_pairs(headers: Option<&Object>) -> Vec<(String, Option<String>)> {
    headers
        .into_iter()
        .flat_map(Object::iter)
        .map(|(name, value)| (name.clone(), value.as_str().map(str::to_owned)))
        .collect()
}

pub(crate) fn merge_env(base: Option<&Object>, over: Option<&Object>) -> Option<Object> {
    if base.is_none() && over.is_none() {
        return None;
    }
    let mut env = base.cloned().unwrap_or_default();
    for (name, value) in over.into_iter().flat_map(Object::iter) {
        env.insert(name.clone(), value.clone());
    }
    Some(env)
}

/// `resolveModelRuntimeWith`: Electron-free resolver so legacy and OAuth routing stay
/// deterministic under test.
pub fn resolve_model_runtime_with(
    dependencies: &ModelRuntimeDependencies,
    provider_id: &str,
    model_id: &str,
    signal: Option<Arc<AtomicBool>>,
    conversation_id: Option<&str>,
) -> Result<ResolvedModelRuntime, String> {
    let stable_heads = Arc::clone(&dependencies.stable_heads);
    if provider_id == crate::generation_runtime::OPENAI_CODEX_PROVIDER_ID {
        let model = (dependencies.codex_prepare_runtime_model)(model_id, signal)?;
        return Ok(ResolvedModelRuntime {
            provider: codex_runtime_provider(),
            model,
            models: Arc::clone(&dependencies.codex_models),
            api_key: None,
            headers: None,
            streams: Arc::clone(&dependencies.codex_stream_simple),
            stable_heads,
        });
    }

    // Pi owns the model record, auth resolution and stream dispatcher for every built-in
    // provider. Never reconstruct one through /compat or read a legacy Aiden key here.
    if let Some(native_provider) = (dependencies.native_get_provider)(provider_id) {
        let Some(resolved_model) = (dependencies.native_get_model)(provider_id, model_id) else {
            return Err(format!(
                "Model \"{model_id}\" is not available through Pi's {} provider. Choose another model and try again.",
                native_provider.label
            ));
        };
        let mut model = resolved_model;
        with_opencode_session_attribution(&mut model, conversation_id);
        without_message_threads(&mut model);
        return Ok(ResolvedModelRuntime {
            provider: native_provider,
            model,
            models: Arc::clone(&dependencies.native_models),
            api_key: None,
            headers: None,
            // The breakpoints Pi leaves unused, on every request this runtime sends. The reviewed
            // per-API transports wrap the dispatcher first, so a newly cataloged API routes while
            // every other API keeps Pi's own implementation.
            streams: with_prompt_cache_breakpoints(
                crate::pi_provider_compatibility::with_aiden_pi_compatibility(
                    provider_id,
                    Arc::clone(&dependencies.native_stream_simple),
                ),
                Arc::clone(&stable_heads),
            ),
            stable_heads,
        });
    }

    let Some(provider) = (dependencies.get_provider)(provider_id)? else {
        return Err(format!("Provider \"{provider_id}\" not found."));
    };
    if !provider.models.iter().any(|model| model == model_id) {
        return Err(format!(
            "Model \"{model_id}\" is no longer available for {}. Choose another model and try again.",
            provider.label
        ));
    }
    let stored_api_key = if provider.needs_key { (dependencies.get_api_key)(&provider)? } else { None };
    let api_key = resolve_runtime_api_key(provider.needs_key, stored_api_key.as_deref());
    if provider.needs_key && api_key.is_none() {
        return Err(format!("No API key set for {}. Add one in Settings → Providers.", provider.label));
    }
    let limits = (dependencies.resolve_runtime_limits)(&provider, model_id)?;
    let mut model = build_model(&catalog_of(&provider), model_id, &limits);
    with_opencode_session_attribution(&mut model, conversation_id);
    without_message_threads(&mut model);
    let headers = resolve_runtime_headers(&provider.kind, provider.needs_key);

    // Custom endpoints use the same Pi provider/auth/model composition as built-ins: a one-model
    // provider whose auth resolves to the runtime key and headers, over the API implementation.
    let auth = AuthResult { api_key: api_key.clone(), headers: headers.clone(), base_url: None, env: None };
    let api = Arc::clone(&dependencies.native_stream_simple);
    let request_model = model.clone();
    let stream_auth = auth.clone();
    let provider_stream: Arc<StreamSimple> =
        Arc::new(move |model: &Model, context: &Context, options: &RuntimeStreamOptions| {
            if model.provider != request_model.provider {
                return Err(format!("Unknown provider: {}", model.provider));
            }
            let (request_model, request_options) = apply_auth(model, options, &stream_auth);
            api(&request_model, context, &request_options)
        });
    let auth_model = model.clone();
    let get_auth: Arc<GetAuth> = Arc::new(move |target: AuthTarget<'_>| {
        let provider = match target {
            AuthTarget::Provider(provider) => provider,
            AuthTarget::Model(model) => model.provider.as_str(),
        };
        Ok((provider == auth_model.provider).then(|| auth.clone()))
    });
    let lookup = model.clone();
    let models = Arc::new(RuntimeModels {
        get_model: Box::new(move |provider_id, id| {
            (provider_id == lookup.provider && id == lookup.id).then(|| lookup.clone())
        }),
        get_auth: Some(get_auth),
        stream_simple: Arc::clone(&provider_stream),
        fetch_deferred: None,
        cancel_deferred: None,
    });
    let streams = with_prompt_cache_breakpoints(provider_stream, Arc::clone(&stable_heads));
    Ok(ResolvedModelRuntime { provider, model, models, api_key, headers, streams, stable_heads })
}

/// Pi's `Models.applyAuth`: explicit request options win per field over the resolved auth.
pub fn apply_auth(model: &Model, options: &RuntimeStreamOptions, auth: &AuthResult) -> (Model, RuntimeStreamOptions) {
    let request_model = match &auth.base_url {
        Some(base_url) => Model { base_url: base_url.clone(), ..model.clone() },
        None => model.clone(),
    };
    let mut request = options.clone();
    request.options.api_key = options.options.api_key.clone().or_else(|| auth.api_key.clone());
    request.options.headers = merge_headers(&header_pairs(auth.headers.as_ref()), &options.options.headers);
    request.env = merge_env(auth.env.as_ref(), options.env.as_ref());
    (request_model, request)
}

/// `AuthResult`: one already-resolved Pi auth result plus its environment.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AuthResult {
    /// `auth.apiKey`.
    pub api_key: Option<String>,
    /// `auth.headers`.
    pub headers: Option<Object>,
    /// `auth.baseUrl` (a Bedrock or proxy override).
    pub base_url: Option<String>,
    /// `env`.
    pub env: Option<Object>,
}

/// The pinned request: the pinned base URL, the pinned API key (always: a caller's key never
/// replaces it), caller headers under the pinned ones, and caller env under the pinned env.
fn pin(model: &Model, options: &RuntimeStreamOptions, auth: &AuthResult) -> (Model, RuntimeStreamOptions) {
    let request_model = match &auth.base_url {
        Some(base_url) => Model { base_url: base_url.clone(), ..model.clone() },
        None => model.clone(),
    };
    (request_model, pinned_options(options, auth))
}

/// Merge the pinned auth into request options: the pinned key always wins (even when absent),
/// pinned headers and env override the caller's, and the caller's other headers and env are kept.
pub fn pinned_options(options: &RuntimeStreamOptions, auth: &AuthResult) -> RuntimeStreamOptions {
    let mut pinned = options.clone();
    pinned.options.api_key = auth.api_key.clone();
    pinned.options.headers = merge_headers(&options.options.headers, &header_pairs(auth.headers.as_ref()));
    pinned.env = merge_env(options.env.as_ref(), auth.env.as_ref());
    pinned
}

/// The provider's deferred calls a pinned Bot runtime may forward to.
#[derive(Default, Clone)]
pub struct PinnedDeferred {
    /// The provider's `fetchDeferred`.
    pub fetch_deferred: Option<Arc<FetchDeferred>>,
    /// The provider's `cancelDeferred`.
    pub cancel_deferred: Option<Arc<CancelDeferred>>,
}

impl std::fmt::Debug for PinnedDeferred {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PinnedDeferred")
            .field("fetch_deferred", &self.fetch_deferred.is_some())
            .field("cancel_deferred", &self.cancel_deferred.is_some())
            .finish()
    }
}

fn same_model(model: &Model, pinned: &Model) -> bool {
    model.provider == pinned.provider && model.id == pinned.id
}

/// `withPinnedBotProviderAuth`: freeze one already-resolved Pi auth result into a Bot request.
/// The wrapper delegates directly to the owning provider so Models cannot re-read ambient
/// env/profile/ADC authority after the Bot admission fence has been checked.
pub fn with_pinned_bot_provider_auth(
    runtime: ResolvedModelRuntime,
    auth: AuthResult,
    provider_stream: Arc<StreamSimple>,
    deferred: Option<PinnedDeferred>,
) -> ResolvedModelRuntime {
    let deferred = deferred.unwrap_or_default();
    let pinned_model = runtime.model.clone();

    let fetch_deferred: Arc<FetchDeferred> = {
        let (auth, pinned, fetch) = (auth.clone(), pinned_model.clone(), deferred.fetch_deferred);
        Arc::new(move |model: &Model, handle: &Value, options: &RuntimeStreamOptions| {
            let Some(fetch) = &fetch else {
                return Err("This pinned Bot provider does not support deferred responses.".to_owned());
            };
            if !same_model(model, &pinned) {
                return Err(ANOTHER_MODEL.to_owned());
            }
            let (request_model, request_options) = pin(model, options, &auth);
            fetch(&request_model, handle, &request_options)
        })
    };
    let cancel_deferred: Arc<CancelDeferred> = {
        let (auth, pinned, cancel) = (auth.clone(), pinned_model.clone(), deferred.cancel_deferred);
        Arc::new(move |model: &Model, handle: &Value, options: &RuntimeStreamOptions| {
            let Some(cancel) = &cancel else {
                return Err("This pinned Bot provider does not support deferred cancellation.".to_owned());
            };
            if !same_model(model, &pinned) {
                return Err(ANOTHER_MODEL.to_owned());
            }
            let (request_model, request_options) = pin(model, options, &auth);
            cancel(&request_model, handle, &request_options)
        })
    };
    let get_auth: Arc<GetAuth> = {
        let (auth, pinned) = (auth.clone(), pinned_model.clone());
        // Pi accepts either a provider id or a model. A provider lookup still refers to this one
        // admitted runtime; it cannot open ambient auth.
        Arc::new(move |target: AuthTarget<'_>| match target {
            AuthTarget::Provider(provider) if provider != pinned.provider => Err(ANOTHER_PROVIDER.to_owned()),
            AuthTarget::Model(model) if !same_model(model, &pinned) => Err(ANOTHER_MODEL.to_owned()),
            _ => Ok(Some(auth.clone())),
        })
    };
    // The bare provider stream skips the runtime's wrapper, so the pinned stream adds the same
    // breakpoints itself.
    let stream: Arc<StreamSimple> = {
        let pinned = pinned_model;
        with_prompt_cache_breakpoints(
            Arc::new(move |model: &Model, context: &Context, options: &RuntimeStreamOptions| {
                if !same_model(model, &pinned) {
                    return Err(ANOTHER_MODEL.to_owned());
                }
                let (request_model, request_options) = pin(model, options, &auth);
                provider_stream(&request_model, context, &request_options)
            }),
            Arc::clone(&runtime.stable_heads),
        )
    };
    let owner = Arc::clone(&runtime.models);
    let models = Arc::new(RuntimeModels {
        get_model: Box::new(move |provider_id, id| (owner.get_model)(provider_id, id)),
        get_auth: Some(get_auth),
        stream_simple: Arc::clone(&runtime.models.stream_simple),
        fetch_deferred: Some(fetch_deferred),
        cancel_deferred: Some(cancel_deferred),
    });
    ResolvedModelRuntime { models, streams: stream, ..runtime }
}

/// `CONSERVATIVE_RUNTIME_LIMITS` for callers that need the fallback.
pub fn conservative_limits() -> RuntimeModelLimits {
    conservative_runtime_limits()
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    fn ended() -> EventStream {
        let (_, receiver) = mpsc::channel();
        EventStream::new(receiver, AbortHandle::new())
    }

    fn dependencies(
        provider: Provider,
        seen: Arc<Mutex<Vec<(Model, RuntimeStreamOptions)>>>,
    ) -> ModelRuntimeDependencies {
        let api: Arc<StreamSimple> =
            Arc::new(move |model: &Model, _context: &Context, options: &RuntimeStreamOptions| {
                seen.lock().unwrap().push((model.clone(), options.clone()));
                Ok(ended())
            });
        let unused: Arc<StreamSimple> = Arc::new(|_: &Model, _: &Context, _: &RuntimeStreamOptions| Ok(ended()));
        ModelRuntimeDependencies {
            get_provider: Box::new(move |_| Ok(Some(provider.clone()))),
            get_api_key: Box::new(|_| Ok(Some(" saved-key ".to_owned()))),
            resolve_runtime_limits: Box::new(|_, _| Ok(conservative_runtime_limits())),
            codex_models: Arc::new(RuntimeModels::streaming(Arc::clone(&unused))),
            codex_prepare_runtime_model: Box::new(|_, _| Err("not called".to_owned())),
            codex_stream_simple: Arc::clone(&unused),
            native_models: Arc::new(RuntimeModels::streaming(unused)),
            native_get_provider: Box::new(|_| None),
            native_get_model: Box::new(|_, _| None),
            native_stream_simple: api,
            stable_heads: Arc::default(),
        }
    }

    fn custom(needs_key: bool) -> Provider {
        Provider {
            id: "custom:local".to_owned(),
            kind: "openai".to_owned(),
            label: "Local".to_owned(),
            base_url: "http://127.0.0.1:1234/v1".to_owned(),
            models: vec!["local-model".to_owned()],
            needs_key,
            ..Provider::default()
        }
    }

    #[test]
    fn a_custom_runtime_sends_its_resolved_key_unless_the_request_names_one() {
        let seen = Arc::default();
        let deps = dependencies(custom(true), Arc::clone(&seen));
        let runtime = resolve_model_runtime_with(&deps, "custom:local", "local-model", None, None).unwrap();
        (runtime.streams)(&runtime.model, &Context::default(), &RuntimeStreamOptions::default()).unwrap();
        let explicit = RuntimeStreamOptions::from(SimpleStreamOptions {
            api_key: Some("explicit".to_owned()),
            ..SimpleStreamOptions::default()
        });
        (runtime.models.stream_simple)(&runtime.model, &Context::default(), &explicit).unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].1.options.api_key.as_deref(), Some("saved-key"));
        assert_eq!(seen[1].1.options.api_key.as_deref(), Some("explicit"));
        let auth = runtime.models.get_auth.as_ref().unwrap()(AuthTarget::Provider("custom:local")).unwrap();
        assert_eq!(auth.and_then(|a| a.api_key).as_deref(), Some("saved-key"));
    }

    #[test]
    fn a_keyless_custom_runtime_deletes_the_default_authorization_header() {
        let seen = Arc::default();
        let deps = dependencies(custom(false), Arc::clone(&seen));
        let runtime = resolve_model_runtime_with(&deps, "custom:local", "local-model", None, None).unwrap();
        (runtime.streams)(&runtime.model, &Context::default(), &RuntimeStreamOptions::default()).unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].1.options.headers, vec![("Authorization".to_owned(), None)]);
    }

    #[test]
    fn pinned_get_auth_refuses_other_providers_and_models() {
        let deps = dependencies(custom(true), Arc::default());
        let runtime = resolve_model_runtime_with(&deps, "custom:local", "local-model", None, None).unwrap();
        let model = runtime.model.clone();
        let auth = AuthResult { api_key: Some("pinned".to_owned()), ..AuthResult::default() };
        let pinned = with_pinned_bot_provider_auth(
            runtime,
            auth.clone(),
            Arc::new(|_: &Model, _: &Context, _: &RuntimeStreamOptions| Ok(ended())),
            None,
        );
        let get_auth = pinned.models.get_auth.clone().unwrap();
        assert_eq!(get_auth(AuthTarget::Provider("custom:local")), Ok(Some(auth.clone())));
        assert_eq!(get_auth(AuthTarget::Model(&model)), Ok(Some(auth)));
        assert_eq!(get_auth(AuthTarget::Provider("google")), Err(ANOTHER_PROVIDER.to_owned()));
        let other = Model { id: "other".to_owned(), ..model.clone() };
        assert_eq!(get_auth(AuthTarget::Model(&other)), Err(ANOTHER_MODEL.to_owned()));
        let error =
            pinned.models.fetch_deferred.as_ref().unwrap()(&model, &Value::Null, &RuntimeStreamOptions::default())
                .unwrap_err();
        assert_eq!(error, "This pinned Bot provider does not support deferred responses.");
    }
}
