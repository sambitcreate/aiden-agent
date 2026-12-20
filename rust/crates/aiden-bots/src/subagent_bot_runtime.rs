//! The Bot runtime side of isolated subagent inference.
//!
//! Ports the parent-only authority registry (`main/services/subagents/subagent-runtime-authority.ts`)
//! and the isolated model runtime wrapper (`main/services/subagents/subagent-inference-process.ts`)
//! onto the real inference process owner, worker protocol, startup retry and child runner in
//! `aiden-subagents`. It also wires one Bot helper child through the isolation owner, the
//! optional task-owned runtime transform (Bot/root accounting) and the ordinary child spending
//! hook (which must stay unused when a task-owned transform exists).

#![allow(clippy::type_complexity)]

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_pi_ai::types::{Message, MessageContent, UserMessage};
use aiden_pi_ai::{Context, Model};
use aiden_subagents::child_runtime::{
    BoxFuture as ChildBoxFuture, ChildModelDriver, ChildRunnerPolicy, ChildTurnOutput, SubagentRuntimeChildHandle,
    run_subagent_child,
};
use aiden_subagents::contracts::{SubagentTaskRequest, SubagentTaskResult};
use aiden_subagents::eligibility::can_dispatch_subagent_model;
use aiden_subagents::inference_process::{
    InferenceAssistantMessage, InferenceEventStream, InferenceProcessStreamOwner, InferenceStreamHooks,
    InferenceTerminalMetadata, OnTerminalHook, SUBAGENT_INFERENCE_PROTOCOL_VERSION, StartupRetryPrivateFailureReport,
    ambient_provider_env, prepare_subagent_inference_context, prepare_subagent_inference_options,
    with_zero_activity_startup_retry,
};
use aiden_subagents::role_catalog::{SubagentRolePromptAuthority, subagent_role_system_prompt, subagent_task_prompt};
use aiden_subagents::supervisor::SupervisorChildInput;
use aiden_subagents::wire::SubagentContextModeV2;
use serde_json::{Map, Value, json};

use crate::capability::abort::BotAbortSignal;

/// `OPENAI_CODEX_PROVIDER_ID`.
pub const OPENAI_CODEX_PROVIDER_ID: &str = "openai-codex";

/// Boxed future used by the async runtime hooks.
pub type SubagentBoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// Provider record on a resolved Bot subagent runtime.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubagentProviderInfo {
    /// Provider id.
    pub id: String,
    /// Display label.
    pub label: String,
    /// Provider kind.
    pub kind: String,
    /// Base URL.
    pub base_url: String,
    /// Whether a key is needed.
    pub needs_key: bool,
    /// Models the provider exposes.
    pub models: Vec<String>,
    /// Hosted or local deployment.
    pub deployment: Option<String>,
}

/// Resolved provider auth (`AuthResult`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SubagentAuthResult {
    /// API key.
    pub api_key: Option<String>,
    /// Headers.
    pub headers: Option<BTreeMap<String, String>>,
    /// Base URL override.
    pub base_url: Option<String>,
}

/// `getAuth` result: auth plus provider environment.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SubagentAuthResolution {
    /// Auth fields.
    pub auth: SubagentAuthResult,
    /// Ambient provider environment overrides.
    pub env: BTreeMap<String, String>,
}

/// Input to `models.getAuth`.
#[derive(Debug, Clone, Default)]
pub struct SubagentAuthRequest {
    /// Explicit request key, or the runtime key.
    pub api_key: Option<String>,
    /// Explicit request environment.
    pub env: BTreeMap<String, String>,
}

/// Async `models.getAuth`.
pub type SubagentGetAuth = Arc<
    dyn Fn(&Model, &SubagentAuthRequest) -> SubagentBoxFuture<Result<Option<SubagentAuthResolution>, String>>
        + Send
        + Sync,
>;

/// One `streamSimple` request's options.
#[derive(Clone, Default)]
pub struct SubagentStreamOptions {
    /// Ambient API key.
    pub api_key: Option<String>,
    /// Ambient headers.
    pub headers: BTreeMap<String, String>,
    /// Ambient environment.
    pub env: BTreeMap<String, String>,
    /// Thinking/reasoning level.
    pub reasoning: Option<String>,
    /// Optional request abort signal.
    pub signal: Option<BotAbortSignal>,
    /// Optional awaited header transform.
    pub transform_headers: Option<
        Arc<
            dyn Fn(BTreeMap<String, String>) -> SubagentBoxFuture<Result<BTreeMap<String, String>, String>>
                + Send
                + Sync,
        >,
    >,
}

/// Async `streamSimple`, resolving to the terminal assistant message.
pub type SubagentStreamFuture = SubagentBoxFuture<InferenceAssistantMessage>;
/// `streamSimple` implementation.
pub type SubagentStreamSimple =
    Arc<dyn Fn(&Model, &Context, &SubagentStreamOptions) -> SubagentStreamFuture + Send + Sync>;

/// The models collection a resolved runtime carries.
#[derive(Clone)]
pub struct SubagentModelsRuntime {
    /// `getAuth`, when this collection resolves credentials.
    pub get_auth: Option<SubagentGetAuth>,
    /// `streamSimple`.
    pub stream_simple: SubagentStreamSimple,
}

/// Prepared Codex isolated stream (`prepareIsolatedStream` result).
pub struct PreparedIsolatedStream {
    /// Prepared model (must stay the admitted model).
    pub model: Model,
    /// Prepared request options.
    pub options: SubagentStreamOptions,
    /// Prepared credential lease signal.
    pub signal: Option<BotAbortSignal>,
    /// Provider result observer, including sanitized-wire terminal metadata (`authenticationFailure`).
    pub observe_result: Option<Arc<dyn Fn(&InferenceAssistantMessage, &InferenceTerminalMetadata) + Send + Sync>>,
}

/// `prepareIsolatedStream` hook.
pub type SubagentPrepareIsolatedStream = Arc<
    dyn Fn(&Model, &SubagentStreamOptions) -> SubagentBoxFuture<Result<PreparedIsolatedStream, String>> + Send + Sync,
>;

/// Parent-only authority for the source runtime of an isolated helper request.
#[derive(Clone)]
pub struct SubagentProviderAuthority {
    /// Optional cancellation signal.
    pub signal: Option<BotAbortSignal>,
    /// Revalidate originating authority before worker I/O.
    pub revalidate: Arc<dyn Fn() -> SubagentBoxFuture<Result<(), String>> + Send + Sync>,
}

/// A resolved model runtime (`ResolvedModelRuntime`).
#[derive(Clone)]
pub struct ResolvedSubagentRuntime {
    /// Provider record.
    pub provider: SubagentProviderInfo,
    /// Request model.
    pub model: Model,
    /// Owning models collection.
    pub models: Arc<SubagentModelsRuntime>,
    /// Resolved ambient API key.
    pub api_key: Option<String>,
    /// Runtime headers.
    pub headers: Option<BTreeMap<String, String>>,
    /// The provider transport.
    pub streams: SubagentStreamSimple,
    /// Optional Codex isolated stream preparer.
    pub prepare_isolated_stream: Option<SubagentPrepareIsolatedStream>,
    /// Ambient process environment snapshot supplied by the host application.
    pub ambient_env: BTreeMap<String, String>,
    authority: Arc<Mutex<Option<SubagentProviderAuthority>>>,
}

impl ResolvedSubagentRuntime {
    /// A runtime over explicit provider, model, models and transport.
    pub fn new(
        provider: SubagentProviderInfo,
        model: Model,
        models: Arc<SubagentModelsRuntime>,
        api_key: Option<String>,
        headers: Option<BTreeMap<String, String>>,
        streams: SubagentStreamSimple,
    ) -> Self {
        Self {
            provider,
            model,
            models,
            api_key,
            headers,
            streams,
            prepare_isolated_stream: None,
            ambient_env: BTreeMap::new(),
            authority: Arc::new(Mutex::new(None)),
        }
    }

    /// A copy of this runtime whose transport (both `models.streamSimple` and `streams`) is
    /// `stream`. Keeps the same registered provider authority.
    pub fn with_stream_simple(&self, stream: SubagentStreamSimple) -> Self {
        let mut next = self.clone();
        next.streams = Arc::clone(&stream);
        next.models = Arc::new(SubagentModelsRuntime { get_auth: self.models.get_auth.clone(), stream_simple: stream });
        next
    }
}

/// `registerSubagentProviderAuthority`: attach the parent-only authority to `runtime`.
pub fn register_subagent_provider_authority(
    runtime: &ResolvedSubagentRuntime,
    authority: SubagentProviderAuthority,
) -> Result<(), String> {
    let mut slot = runtime.authority.lock().unwrap_or_else(PoisonError::into_inner);
    if slot.is_some() {
        return Err("This helper runtime already has an originating authority.".to_owned());
    }
    *slot = Some(authority);
    Ok(())
}

/// `subagentProviderAuthority`.
pub fn subagent_provider_authority(runtime: &ResolvedSubagentRuntime) -> Option<SubagentProviderAuthority> {
    runtime.authority.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// Diagnostic context passed into `wrap` (mirrors the TS optional context).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubagentInferenceDiagnosticContext {
    /// Run id.
    pub run_id: String,
    /// Generation id.
    pub generation_id: String,
    /// Child id.
    pub child_id: String,
}

/// `SubagentInferenceIsolation`: wraps a resolved runtime so only the provider request crosses
/// the owned inference worker boundary.
#[derive(Clone)]
pub struct SubagentInferenceIsolation {
    owner: Arc<InferenceProcessStreamOwner>,
    shutdown_controller: BotAbortSignal,
}

impl SubagentInferenceIsolation {
    /// An isolation facade over a real inference process owner.
    pub fn new(owner: Arc<InferenceProcessStreamOwner>) -> Self {
        Self { owner, shutdown_controller: BotAbortSignal::new() }
    }

    /// `wrap(runtime, diagnosticContext)`.
    pub fn wrap(
        &self,
        runtime: &ResolvedSubagentRuntime,
        _diagnostic_context: Option<SubagentInferenceDiagnosticContext>,
    ) -> ResolvedSubagentRuntime {
        let authority = subagent_provider_authority(runtime);
        let shutdown_controller = self.shutdown_controller.clone();
        let owner = Arc::clone(&self.owner);
        let first_isolated_request = Arc::new(AtomicBool::new(true));
        let runtime_for_stream = runtime.clone();

        let isolated_stream: SubagentStreamSimple = Arc::new(move |model, context, options| {
            let runtime = runtime_for_stream.clone();
            let authority = authority.clone();
            let shutdown = shutdown_controller.clone();
            let owner = Arc::clone(&owner);
            let startup_retry_enabled = first_isolated_request.swap(false, Ordering::AcqRel);
            let model = model.clone();
            let context = context.clone();
            let options = options.clone();
            Box::pin(async move {
                let preparation_aborted = || {
                    shutdown.aborted()
                        || options.signal.as_ref().is_some_and(BotAbortSignal::aborted)
                        || authority.as_ref().and_then(|a| a.signal.as_ref()).is_some_and(BotAbortSignal::aborted)
                };
                if preparation_aborted() {
                    return aborted_inference_message(&model);
                }
                if let Some(auth) = &authority
                    && let Err(error) = (auth.revalidate)().await
                {
                    if preparation_aborted() {
                        return aborted_inference_message(&model);
                    }
                    return error_inference_message(&model, &error);
                }
                if preparation_aborted() {
                    return aborted_inference_message(&model);
                }
                if !can_dispatch_subagent_model(&model.provider) {
                    return error_inference_message(&model, "Subagents are not available for agent-backed providers.");
                }

                let request_model;
                let request_options;
                let mut lease_signal: Option<BotAbortSignal> = None;
                let mut observe_result: Option<
                    Arc<dyn Fn(&InferenceAssistantMessage, &InferenceTerminalMetadata) + Send + Sync>,
                > = None;

                if model.provider == OPENAI_CODEX_PROVIDER_ID {
                    let Some(prepare) = runtime.prepare_isolated_stream.clone() else {
                        return error_inference_message(&model, "OpenAI Codex isolated dispatch is unavailable.");
                    };
                    let prepared = match prepare(&model, &options).await {
                        Ok(prepared) => prepared,
                        Err(error) => {
                            if preparation_aborted() {
                                return aborted_inference_message(&model);
                            }
                            return error_inference_message(&model, &error);
                        }
                    };
                    request_model = prepared.model;
                    let mut options_from_lease = prepared.options;
                    let allowed_env: BTreeMap<String, String> =
                        ambient_provider_env(&model.provider, &options_from_lease.env).into_iter().collect();
                    options_from_lease.env = allowed_env;
                    options_from_lease.signal = None;
                    request_options = options_from_lease;
                    lease_signal = prepared.signal;
                    observe_result = prepared.observe_result;
                } else {
                    let Some(get_auth) = runtime.models.get_auth.clone() else {
                        return error_inference_message(
                            &model,
                            &format!("Provider is not configured: {}", model.provider),
                        );
                    };
                    let auth_request = SubagentAuthRequest {
                        api_key: options.api_key.clone().or(runtime.api_key.clone()),
                        env: options.env.clone(),
                    };
                    let resolution = match get_auth(&model, &auth_request).await {
                        Ok(Some(resolution)) => resolution,
                        Ok(None) => {
                            return error_inference_message(
                                &model,
                                &format!("Provider is not configured: {}", model.provider),
                            );
                        }
                        Err(error) => {
                            if preparation_aborted() {
                                return aborted_inference_message(&model);
                            }
                            return error_inference_message(&model, &error);
                        }
                    };
                    let selected_headers = resolution.auth.headers.clone().or(runtime.headers.clone());
                    let api_key = if authority.is_some() {
                        resolution.auth.api_key.clone()
                    } else {
                        options.api_key.clone().or(resolution.auth.api_key.clone())
                    };
                    let mut headers = if authority.is_some() {
                        merge_headers(Some(&options.headers), selected_headers.as_ref())
                    } else {
                        merge_headers(selected_headers.as_ref(), Some(&options.headers))
                    };
                    if let Some(transform_headers) = &options.transform_headers {
                        match transform_headers(headers.clone()).await {
                            Ok(transformed) => headers = transformed,
                            Err(error) => {
                                if preparation_aborted() {
                                    return aborted_inference_message(&model);
                                }
                                return error_inference_message(&model, &error);
                            }
                        }
                    }
                    if authority.is_some() {
                        headers = merge_headers(Some(&headers), selected_headers.as_ref());
                    }
                    request_model = match &resolution.auth.base_url {
                        Some(base_url) => Model { base_url: base_url.clone(), ..model.clone() },
                        None => model.clone(),
                    };
                    let env_source = if authority.is_some() {
                        resolution.env.clone()
                    } else {
                        let mut source = runtime.ambient_env.clone();
                        source.extend(resolution.env.clone());
                        source.extend(options.env.clone());
                        source
                    };
                    let allowed_env: BTreeMap<String, String> =
                        ambient_provider_env(&model.provider, &env_source).into_iter().collect();
                    request_options = SubagentStreamOptions {
                        api_key,
                        headers,
                        env: allowed_env,
                        reasoning: options.reasoning.clone(),
                        signal: options.signal.clone(),
                        transform_headers: None,
                    };
                }

                if preparation_aborted() {
                    return aborted_inference_message(&model);
                }
                if let Some(auth) = &authority
                    && let Err(error) = (auth.revalidate)().await
                {
                    if preparation_aborted() {
                        return aborted_inference_message(&model);
                    }
                    return error_inference_message(&model, &error);
                }
                if preparation_aborted() {
                    return aborted_inference_message(&model);
                }
                if authority.is_some()
                    && (request_model.provider != runtime.model.provider || request_model.id != runtime.model.id)
                {
                    return error_inference_message(
                        &model,
                        "Isolated authentication cannot switch the originating task's model.",
                    );
                }
                let request_aborted = preparation_aborted()
                    || lease_signal.as_ref().is_some_and(BotAbortSignal::aborted)
                    || request_options.signal.as_ref().is_some_and(BotAbortSignal::aborted);
                if request_aborted {
                    return aborted_inference_message(&model);
                }

                let request_model_json = serde_json::to_value(&request_model).unwrap_or(Value::Null);
                let context_json = serde_json::to_value(&context).unwrap_or_else(|_| json!({ "messages": [] }));
                let mut options_map = Map::new();
                if let Some(api_key) = &request_options.api_key {
                    options_map.insert("apiKey".to_owned(), json!(api_key));
                }
                if !request_options.headers.is_empty() {
                    options_map.insert("headers".to_owned(), json!(request_options.headers));
                }
                if !request_options.env.is_empty() {
                    options_map.insert("env".to_owned(), json!(request_options.env));
                }
                if let Some(reasoning) = &request_options.reasoning {
                    options_map.insert("reasoning".to_owned(), json!(reasoning));
                }
                let prepared_context = prepare_subagent_inference_context(&context_json);
                let prepared_options = prepare_subagent_inference_options(&Value::Object(options_map));

                let on_terminal: Option<OnTerminalHook> = observe_result.map(|observe| {
                    Arc::new(move |message: &InferenceAssistantMessage, meta: &InferenceTerminalMetadata| {
                        observe(message, meta);
                    }) as OnTerminalHook
                });
                let hooks = InferenceStreamHooks {
                    model: request_model_json.clone(),
                    on_payload: None,
                    on_response: None,
                    on_terminal,
                };

                let mut abort_inputs = vec![shutdown.clone()];
                if let Some(signal) = &options.signal {
                    abort_inputs.push(signal.clone());
                }
                if let Some(signal) = authority.as_ref().and_then(|a| a.signal.as_ref()) {
                    abort_inputs.push(signal.clone());
                }
                if let Some(signal) = &lease_signal {
                    abort_inputs.push(signal.clone());
                }
                if let Some(signal) = &request_options.signal {
                    abort_inputs.push(signal.clone());
                }
                let combined_signal = BotAbortSignal::any(&abort_inputs);
                let request_cancel = aiden_subagents::inference_process::CancellationToken::new();
                if combined_signal.aborted() {
                    request_cancel.cancel();
                }
                struct AbortTaskOnDrop(Option<tokio::task::JoinHandle<()>>);
                impl Drop for AbortTaskOnDrop {
                    fn drop(&mut self) {
                        if let Some(handle) = self.0.take() {
                            handle.abort();
                        }
                    }
                }
                let _cancel_guard = AbortTaskOnDrop(Some({
                    let watch_cancel = request_cancel.clone();
                    tokio::spawn(async move {
                        while !watch_cancel.is_cancelled() {
                            if combined_signal.aborted() {
                                watch_cancel.cancel();
                                break;
                            }
                            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                        }
                    })
                }));

                let owner_for_attempt = Arc::clone(&owner);
                let model_for_attempt = request_model_json.clone();
                let context_for_attempt = prepared_context;
                let options_for_attempt = prepared_options;
                let cancel_for_attempt = request_cancel.clone();
                let request_id_prefix = format!("subagent-{}-", std::process::id());
                let request_counter = Arc::new(AtomicU64::new(1));
                let create_attempt = move || {
                    let sequence = request_counter.fetch_add(1, Ordering::AcqRel);
                    let request = json!({
                        "kind": "start",
                        "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
                        "requestId": format!("{request_id_prefix}{sequence}"),
                        "model": model_for_attempt,
                        "context": context_for_attempt,
                        "options": options_for_attempt,
                    });
                    let stream = owner_for_attempt.stream(request, hooks.clone(), Some(cancel_for_attempt.clone()));
                    Ok::<InferenceEventStream, String>(stream)
                };
                let stream = with_zero_activity_startup_retry(
                    request_model_json,
                    create_attempt,
                    Some(request_cancel),
                    startup_retry_enabled,
                    vec![250, 750, 1_500],
                    None::<fn(StartupRetryPrivateFailureReport)>,
                );
                stream.result().await
            })
        });

        let models = Arc::new(SubagentModelsRuntime {
            get_auth: runtime.models.get_auth.clone(),
            stream_simple: Arc::clone(&isolated_stream),
        });
        ResolvedSubagentRuntime { models, streams: isolated_stream, ..runtime.clone() }
    }

    /// `shutdown()`: abort preparation and stop every active worker stream.
    pub async fn shutdown(&self) -> bool {
        self.shutdown_controller.abort("Subagent inference isolation is shutting down.");
        self.owner.shutdown().await
    }
}

fn merge_headers(
    base: Option<&BTreeMap<String, String>>,
    override_headers: Option<&BTreeMap<String, String>>,
) -> BTreeMap<String, String> {
    let mut merged = base.cloned().unwrap_or_default();
    if let Some(overrides) = override_headers {
        for (name, value) in overrides {
            merged.insert(name.clone(), value.clone());
        }
    }
    merged
}

fn model_value(model: &Model) -> Value {
    serde_json::to_value(model)
        .unwrap_or_else(|_| json!({ "api": model.api, "provider": model.provider, "id": model.id }))
}

fn aborted_inference_message(model: &Model) -> InferenceAssistantMessage {
    InferenceAssistantMessage::error_for_model(
        &model_value(model),
        "aborted",
        "The isolated provider request was cancelled.",
    )
}

fn error_inference_message(model: &Model, message: &str) -> InferenceAssistantMessage {
    InferenceAssistantMessage::error_for_model(&model_value(model), "error", message)
}

/// `SubagentRuntimeTransformContext`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentRuntimeTransformContext {
    /// Allocated child id.
    pub child_id: String,
    /// Run id.
    pub run_id: String,
}

/// `SubagentRuntimeTransform`: task-owned wrapper around the isolated runtime.
pub type SubagentRuntimeTransform =
    Arc<dyn Fn(ResolvedSubagentRuntime, SubagentRuntimeTransformContext) -> ResolvedSubagentRuntime + Send + Sync>;

/// Ordinary child spending hook (`createSpendingMeter`'s record half). Used only when no
/// task-owned runtime transform exists, so a Bot/root charge is not added a second time.
pub type BotSubagentOrdinarySpending = Arc<dyn Fn(f64) + Send + Sync>;

fn message_cost_usd(message: &InferenceAssistantMessage) -> f64 {
    message.usage.get("cost").and_then(|cost| cost.get("total")).and_then(Value::as_f64).unwrap_or(0.0)
}

fn assistant_text(message: &InferenceAssistantMessage) -> String {
    message
        .content
        .iter()
        .filter_map(|part| {
            (part.get("type").and_then(Value::as_str) == Some("text"))
                .then(|| part.get("text").and_then(Value::as_str))
                .flatten()
        })
        .collect::<Vec<_>>()
        .join("")
}

/// What a fresh helper is told: its role, that it has no tools on this lane, and its one task.
fn fresh_child_context(request: &SubagentTaskRequest) -> Context {
    let authority = SubagentRolePromptAuthority { workspace_read: false, ..SubagentRolePromptAuthority::default() };
    Context {
        system_prompt: Some(subagent_role_system_prompt(request.role, &authority)),
        messages: vec![Message::User(UserMessage {
            content: MessageContent::Text(subagent_task_prompt(&request.task)),
            timestamp: 0.0,
        })],
        tools: None,
    }
}

struct BotSubagentChildDriver {
    runtime: ResolvedSubagentRuntime,
    context: Context,
    thinking_level: String,
}

impl ChildModelDriver for BotSubagentChildDriver {
    fn run_turn<'a>(
        &'a self,
        _turn_index: u32,
        _report_only: bool,
    ) -> ChildBoxFuture<'a, Result<ChildTurnOutput, String>> {
        Box::pin(async move {
            let options = SubagentStreamOptions {
                reasoning: Some(self.thinking_level.clone()),
                ..SubagentStreamOptions::default()
            };
            let message = (self.runtime.streams)(&self.runtime.model, &self.context, &options).await;
            if message.stop_reason == "error" || message.stop_reason == "aborted" {
                return Err(message
                    .error_message
                    .clone()
                    .unwrap_or_else(|| "The isolated provider request failed.".to_owned()));
            }
            let tokens_used = message.usage.get("totalTokens").and_then(Value::as_u64).unwrap_or(0);
            Ok(ChildTurnOutput {
                text: assistant_text(&message),
                tool_calls: Vec::new(),
                tokens_used,
                stop_reason: message.stop_reason.clone(),
            })
        })
    }
}

/// Run one text-only Bot helper child against the real child runner, applying inference isolation first
/// and the task-owned runtime transform second (the order the TS registry uses).
pub async fn run_bot_subagent_child(
    input: &SupervisorChildInput,
    handle: &SubagentRuntimeChildHandle,
    isolation: &SubagentInferenceIsolation,
    source_runtime: &ResolvedSubagentRuntime,
    transform_runtime: Option<SubagentRuntimeTransform>,
    ordinary_spending: Option<BotSubagentOrdinarySpending>,
) -> Result<SubagentTaskResult, String> {
    // This lane is text only. A request it cannot honour is refused, never quietly narrowed.
    if input.context.mode != SubagentContextModeV2::Fresh {
        return Err("This helper cannot receive the parent conversation.".to_owned());
    }
    let child_id = handle.child_id.clone();
    let run_id = input.identity.run_id.clone();
    let isolated = isolation.wrap(
        source_runtime,
        Some(SubagentInferenceDiagnosticContext {
            run_id: run_id.clone(),
            generation_id: String::new(),
            child_id: child_id.clone(),
        }),
    );
    let has_transform = transform_runtime.is_some();
    let child_runtime = match transform_runtime {
        Some(transform) => {
            let next = transform(
                isolated,
                SubagentRuntimeTransformContext { child_id: child_id.clone(), run_id: run_id.clone() },
            );
            if next.provider.id != source_runtime.provider.id
                || next.model.provider != source_runtime.model.provider
                || next.model.id != source_runtime.model.id
            {
                return Err("A child runtime transform cannot switch its admitted model.".to_owned());
            }
            next
        }
        None => isolated,
    };
    let child_runtime = if !has_transform {
        match ordinary_spending {
            Some(charge) => {
                let base_stream = Arc::clone(&child_runtime.streams);
                let metered: SubagentStreamSimple = Arc::new(move |model, context, options| {
                    let base_stream = Arc::clone(&base_stream);
                    let charge = Arc::clone(&charge);
                    let model = model.clone();
                    let context = context.clone();
                    let options = options.clone();
                    Box::pin(async move {
                        let message = base_stream(&model, &context, &options).await;
                        charge(message_cost_usd(&message));
                        message
                    })
                });
                child_runtime.with_stream_simple(metered)
            }
            None => child_runtime,
        }
    } else {
        child_runtime
    };
    let driver = BotSubagentChildDriver {
        runtime: child_runtime,
        context: fresh_child_context(&input.request),
        thinking_level: input.thinking_level.clone(),
    };
    Ok(run_subagent_child(&input.request, &ChildRunnerPolicy::default(), handle, &driver, None).await)
}
