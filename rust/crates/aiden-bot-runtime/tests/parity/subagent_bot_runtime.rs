//! port-of: main/services/subagents/subagent-bot-runtime.test.ts

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::subagent_bot_runtime::{
    BotSubagentOrdinarySpending, OPENAI_CODEX_PROVIDER_ID, PreparedIsolatedStream, ResolvedSubagentRuntime,
    SubagentAuthRequest, SubagentAuthResolution, SubagentAuthResult, SubagentBoxFuture, SubagentGetAuth,
    SubagentInferenceIsolation, SubagentModelsRuntime, SubagentPrepareIsolatedStream, SubagentProviderAuthority,
    SubagentProviderInfo, SubagentRuntimeTransform, SubagentRuntimeTransformContext, SubagentStreamOptions,
    SubagentStreamSimple, register_subagent_provider_authority, run_bot_subagent_child,
};
use aiden_core::FakeClock;
use aiden_limits::dispatch_ledger::SpendingDispatchInput;
use aiden_limits::spending_core::{ScopeKind, SpendingDocument, SpendingOwner, SpendingOwnerScope};
use aiden_limits::spending_service::{SpendingPersistence, SpendingService, SpendingServiceDependencies};
use aiden_limits::zone::UTC;
use aiden_pi_ai::{Context, Model, ModelCost};
use aiden_subagents::child_runtime::{ChildScope, SubagentRuntimeRegistry};
use aiden_subagents::contracts::{SubagentTaskRequest, SubagentTaskResult, SubagentToolRequest};
use aiden_subagents::inference_process::{
    InferenceAssistantMessage, InferenceProcessStreamOwner, InferenceProcessTiming, KillableInferenceProcess,
    LaunchKillableProcessFn, ListenerDispose, SUBAGENT_INFERENCE_PROTOCOL_VERSION,
};
use aiden_subagents::supervisor::{
    BoxFuture as SupervisorBoxFuture, SubagentSupervisor, SubagentSupervisorConfig, SupervisorChildInput,
    SupervisorHooks, SupervisorPolicy,
};
use aiden_subagents::wire::{SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

type MessageListener = Arc<dyn Fn(Value) + Send + Sync>;
type ExitListener = Arc<dyn Fn(Option<i32>) + Send + Sync>;
type ErrorListener = Arc<dyn Fn(String) + Send + Sync>;

struct AnsweringProcess {
    requests: Arc<Mutex<Vec<Value>>>,
    alive: AtomicBool,
    request: Mutex<Option<Value>>,
    messages: Arc<Mutex<Vec<(usize, MessageListener)>>>,
    exits: Arc<Mutex<Vec<(usize, ExitListener)>>>,
    errors: Arc<Mutex<Vec<(usize, ErrorListener)>>>,
    next_id: AtomicUsize,
}

impl AnsweringProcess {
    fn new(requests: Arc<Mutex<Vec<Value>>>) -> Arc<Self> {
        Arc::new(Self {
            requests,
            alive: AtomicBool::new(true),
            request: Mutex::new(None),
            messages: Arc::new(Mutex::new(Vec::new())),
            exits: Arc::new(Mutex::new(Vec::new())),
            errors: Arc::new(Mutex::new(Vec::new())),
            next_id: AtomicUsize::new(1),
        })
    }

    fn schedule_message(&self, message: Value) {
        let messages = Arc::clone(&self.messages);
        std::thread::spawn(move || {
            for _ in 0..10 {
                std::thread::yield_now();
            }
            let listeners: Vec<MessageListener> =
                messages.lock().unwrap().iter().map(|(_, listener)| Arc::clone(listener)).collect();
            for listener in listeners {
                listener(message.clone());
            }
        });
    }

    fn schedule_exit(&self) {
        if !self.alive.swap(false, Ordering::AcqRel) {
            return;
        }
        let exits = Arc::clone(&self.exits);
        std::thread::spawn(move || {
            for _ in 0..10 {
                std::thread::yield_now();
            }
            let listeners: Vec<ExitListener> =
                exits.lock().unwrap().iter().map(|(_, listener)| Arc::clone(listener)).collect();
            for listener in listeners {
                listener(Some(0));
            }
        });
    }

    fn answer_event(&self, request: &Value, request_id: &str) -> Value {
        let model = &request["model"];
        let answer = json!({
            "role": "assistant",
            "content": [{ "type": "text", "text": "Selected child completed its bounded inspection." }],
            "api": model["api"],
            "provider": model["provider"],
            "model": model["id"],
            "usage": {
                "input": 0,
                "output": 0,
                "cacheRead": 0,
                "cacheWrite": 0,
                "totalTokens": 0,
                "cost": { "input": 0.4, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0.4 }
            },
            "stopReason": "stop",
            "timestamp": 0
        });
        json!({
            "kind": "event",
            "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
            "requestId": request_id,
            "sequence": 0,
            "event": compact_event(json!({ "type": "done", "reason": "stop", "message": answer }))
        })
    }
}

fn compact_event(event: Value) -> Value {
    aiden_subagents::inference_process::compact_assistant_message_event(&event)
}

impl KillableInferenceProcess for AnsweringProcess {
    fn is_launch_verified(&self) -> bool {
        true
    }

    fn verify_ready_identity(&self, launch_token: &str) -> bool {
        launch_token == "synthetic-owner"
    }

    fn post_message(&self, message: Value) -> Result<(), String> {
        let kind = message.get("kind").and_then(Value::as_str).unwrap_or("");
        let request_id = message.get("requestId").and_then(Value::as_str).unwrap_or("").to_owned();
        match kind {
            "start" => {
                self.requests.lock().unwrap().push(message.clone());
                *self.request.lock().unwrap() = Some(message);
                self.schedule_message(json!({
                    "kind": "ready",
                    "version": SUBAGENT_INFERENCE_PROTOCOL_VERSION,
                    "requestId": request_id,
                    "launchToken": "synthetic-owner"
                }));
            }
            "ready-ack" => {
                let request = self.request.lock().unwrap().clone().expect("start request");
                self.schedule_message(self.answer_event(&request, &request_id));
            }
            "terminal-ack" | "cancel" => self.schedule_exit(),
            _ => {}
        }
        Ok(())
    }

    fn terminate(&self) -> Result<bool, String> {
        self.schedule_exit();
        Ok(true)
    }

    fn kill_hard(&self) -> aiden_subagents::inference_process::BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            self.schedule_exit();
            Ok(())
        })
    }

    fn has_exited(&self) -> aiden_subagents::inference_process::BoxFuture<'_, Result<bool, String>> {
        Box::pin(async move { Ok(!self.alive.load(Ordering::Acquire)) })
    }

    fn on_message(&self, listener: MessageListener) -> ListenerDispose {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.messages.lock().unwrap().push((id, listener));
        let messages = Arc::clone(&self.messages);
        Box::new(move || messages.lock().unwrap().retain(|(entry, _)| *entry != id))
    }

    fn on_exit(&self, listener: ExitListener) -> ListenerDispose {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.exits.lock().unwrap().push((id, listener));
        let exits = Arc::clone(&self.exits);
        Box::new(move || exits.lock().unwrap().retain(|(entry, _)| *entry != id))
    }

    fn on_error(&self, listener: ErrorListener) -> ListenerDispose {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.errors.lock().unwrap().push((id, listener));
        let errors = Arc::clone(&self.errors);
        Box::new(move || errors.lock().unwrap().retain(|(entry, _)| *entry != id))
    }
}

struct Isolation {
    requests: Arc<Mutex<Vec<Value>>>,
    isolated: SubagentInferenceIsolation,
}

fn isolation() -> Isolation {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let requests_for_launch = Arc::clone(&requests);
    let launch: LaunchKillableProcessFn = Arc::new(move |_request: Value, _cancel: CancellationToken| {
        let requests = Arc::clone(&requests_for_launch);
        Box::pin(async move { Ok(AnsweringProcess::new(requests) as Arc<dyn KillableInferenceProcess>) })
    });
    let owner = Arc::new(InferenceProcessStreamOwner::new(
        launch,
        InferenceProcessTiming { term_grace_ms: 1, kill_grace_ms: 1, ..Default::default() },
        None,
    ));
    Isolation { requests, isolated: SubagentInferenceIsolation::new(owner) }
}

fn selected_auth_resolution() -> SubagentAuthResolution {
    SubagentAuthResolution {
        auth: SubagentAuthResult {
            api_key: Some("synthetic-selected-key".to_owned()),
            headers: Some(BTreeMap::from([("x-selected-account".to_owned(), "account-A".to_owned())])),
            base_url: None,
        },
        env: BTreeMap::from([("PI_CACHE_RETENTION".to_owned(), "selected".to_owned())]),
    }
}

fn unisolated_stream() -> SubagentStreamSimple {
    Arc::new(|model, _context, _options| {
        let model = model.clone();
        Box::pin(async move {
            let value = serde_json::to_value(&model).unwrap_or(Value::Null);
            InferenceAssistantMessage::error_for_model(&value, "error", "The unisolated transport must never be used.")
        })
    })
}

fn fixture_model(provider_id: &str) -> Model {
    Model {
        id: "selected-A".to_owned(),
        name: "Selected A".to_owned(),
        provider: provider_id.to_owned(),
        api: "openai-completions".to_owned(),
        base_url: "https://fixture.invalid".to_owned(),
        reasoning: true,
        input: vec!["text".to_owned()],
        cost: ModelCost::default(),
        context_window: 64_000.0,
        max_tokens: 4_000.0,
        ..Model::default()
    }
}

fn fixture_provider(provider_id: &str) -> SubagentProviderInfo {
    SubagentProviderInfo {
        id: provider_id.to_owned(),
        label: "Selected provider".to_owned(),
        kind: "openai".to_owned(),
        base_url: "https://fixture.invalid".to_owned(),
        needs_key: true,
        models: vec!["selected-A".to_owned()],
        deployment: Some("hosted".to_owned()),
    }
}

fn runtime_with(provider_id: &str, get_auth: Option<SubagentGetAuth>) -> ResolvedSubagentRuntime {
    let model = fixture_model(provider_id);
    let stream = unisolated_stream();
    let models = Arc::new(SubagentModelsRuntime { get_auth, stream_simple: Arc::clone(&stream) });
    ResolvedSubagentRuntime::new(
        fixture_provider(provider_id),
        model,
        models,
        Some("synthetic-selected-key".to_owned()),
        None,
        stream,
    )
}

fn runtime(provider_id: Option<&str>) -> ResolvedSubagentRuntime {
    let provider_id = provider_id.unwrap_or("fixture-selected");
    let get_auth: SubagentGetAuth = Arc::new(|_model, _request| {
        let resolution = selected_auth_resolution();
        Box::pin(async move { Ok(Some(resolution)) })
    });
    runtime_with(provider_id, Some(get_auth))
}

fn authority(current: Arc<AtomicBool>, signal: Option<BotAbortSignal>) -> SubagentProviderAuthority {
    let revalidate: Arc<dyn Fn() -> SubagentBoxFuture<Result<(), String>> + Send + Sync> = Arc::new(move || {
        let current = Arc::clone(&current);
        Box::pin(async move {
            if current.load(Ordering::SeqCst) {
                Ok(())
            } else {
                Err("The originating authority was revoked.".to_owned())
            }
        })
    });
    SubagentProviderAuthority { signal, revalidate }
}

fn allowing_authority(signal: Option<BotAbortSignal>) -> SubagentProviderAuthority {
    let revalidate: Arc<dyn Fn() -> SubagentBoxFuture<Result<(), String>> + Send + Sync> =
        Arc::new(|| Box::pin(async { Ok(()) }));
    SubagentProviderAuthority { signal, revalidate }
}

async fn run_revocation_case(auth: &str) {
    let f = isolation();
    let requests = Arc::clone(&f.requests);
    let entered = Arc::new(Notify::new());
    let hold = Arc::new(Notify::new());
    let current = Arc::new(AtomicBool::new(true));
    let preparations = Arc::new(AtomicUsize::new(0));
    let provider_id = if auth == "codex" { OPENAI_CODEX_PROVIDER_ID } else { "fixture-selected" };

    let mut source = if auth == "key" {
        let preparations = Arc::clone(&preparations);
        let entered = Arc::clone(&entered);
        let hold = Arc::clone(&hold);
        let get_auth: SubagentGetAuth = Arc::new(move |_model: &Model, _request: &SubagentAuthRequest| {
            let preparations = Arc::clone(&preparations);
            let entered = Arc::clone(&entered);
            let hold = Arc::clone(&hold);
            Box::pin(async move {
                preparations.fetch_add(1, Ordering::SeqCst);
                entered.notify_one();
                hold.notified().await;
                Ok(Some(SubagentAuthResolution {
                    auth: SubagentAuthResult {
                        api_key: Some("synthetic-selected-key".to_owned()),
                        ..Default::default()
                    },
                    env: BTreeMap::new(),
                }))
            })
        });
        runtime_with(provider_id, Some(get_auth))
    } else {
        runtime(Some(provider_id))
    };

    if auth == "codex" {
        let preparations = Arc::clone(&preparations);
        let entered = Arc::clone(&entered);
        let hold = Arc::clone(&hold);
        let prepare: SubagentPrepareIsolatedStream =
            Arc::new(move |model: &Model, _options: &SubagentStreamOptions| {
                let preparations = Arc::clone(&preparations);
                let entered = Arc::clone(&entered);
                let hold = Arc::clone(&hold);
                let model = model.clone();
                Box::pin(async move {
                    preparations.fetch_add(1, Ordering::SeqCst);
                    entered.notify_one();
                    hold.notified().await;
                    Ok(PreparedIsolatedStream {
                        model,
                        options: SubagentStreamOptions {
                            api_key: Some("synthetic-codex-key".to_owned()),
                            ..Default::default()
                        },
                        signal: None,
                        observe_result: None,
                    })
                })
            });
        source.prepare_isolated_stream = Some(prepare);
    }

    register_subagent_provider_authority(&source, authority(Arc::clone(&current), None)).unwrap();
    let mut options = SubagentStreamOptions::default();
    if auth == "headers" {
        let preparations = Arc::clone(&preparations);
        let entered = Arc::clone(&entered);
        let hold = Arc::clone(&hold);
        options.transform_headers = Some(Arc::new(move |headers| {
            let preparations = Arc::clone(&preparations);
            let entered = Arc::clone(&entered);
            let hold = Arc::clone(&hold);
            Box::pin(async move {
                preparations.fetch_add(1, Ordering::SeqCst);
                entered.notify_one();
                hold.notified().await;
                Ok(headers)
            })
        }));
    }
    let wrapped = f.isolated.wrap(&source, None);
    let task = tokio::spawn(async move {
        let future = (wrapped.models.stream_simple)(&wrapped.model, &Context::default(), &options);
        future.await
    });
    entered.notified().await;
    current.store(false, Ordering::SeqCst);
    hold.notify_one();
    let answer = task.await.unwrap();
    assert_eq!(answer.stop_reason, "error");
    assert_eq!(preparations.load(Ordering::SeqCst), 1);
    assert!(
        requests.lock().unwrap().is_empty(),
        "neither credential payload nor provider request crossed worker IPC after revocation"
    );
    let _ = f.isolated.shutdown().await;
}

/// ts: revocation during awaited ${auth} preparation sends no worker request
#[tokio::test]
async fn revocation_during_awaited_auth_preparation_sends_no_worker_request() {
    for auth in ["codex", "key", "headers"] {
        run_revocation_case(auth).await;
    }
}

/// ts: an already-ended Codex lease or a changed prepared model reaches no worker
#[tokio::test]
async fn an_already_ended_codex_lease_or_a_changed_prepared_model_reaches_no_worker() {
    for mode in ["ended", "switched"] {
        let f = isolation();
        let mut source = runtime(Some(OPENAI_CODEX_PROVIDER_ID));
        let lease = BotAbortSignal::new();
        if mode == "ended" {
            lease.abort("Prepared credential lease ended");
        }
        register_subagent_provider_authority(&source, allowing_authority(None)).unwrap();
        let switched = mode == "switched";
        let prepare: SubagentPrepareIsolatedStream =
            Arc::new(move |model: &Model, _options: &SubagentStreamOptions| {
                let model = model.clone();
                let lease = lease.clone();
                Box::pin(async move {
                    let request_model = if switched { Model { id: "unreviewed-B".to_owned(), ..model } } else { model };
                    Ok(PreparedIsolatedStream {
                        model: request_model,
                        options: SubagentStreamOptions {
                            api_key: Some("synthetic-selected-key".to_owned()),
                            ..Default::default()
                        },
                        signal: Some(lease),
                        observe_result: None,
                    })
                })
            });
        source.prepare_isolated_stream = Some(prepare);
        let wrapped = f.isolated.wrap(&source, None);
        let options = SubagentStreamOptions::default();
        let answer = (wrapped.models.stream_simple)(&wrapped.model, &Context::default(), &options).await;
        assert_eq!(answer.stop_reason, if mode == "ended" { "aborted" } else { "error" });
        assert!(f.requests.lock().unwrap().is_empty());
        let _ = f.isolated.shutdown().await;
    }
}

/// ts: selected source auth beats ambient/options credentials and its authority signal cancels before worker I/O
#[tokio::test]
async fn selected_source_auth_beats_ambient_options_credentials_and_its_authority_signal_cancels_before_worker_io() {
    let f = isolation();
    let source = runtime(None);
    let cancelled = BotAbortSignal::new();
    register_subagent_provider_authority(&source, allowing_authority(Some(cancelled.clone()))).unwrap();
    let options = SubagentStreamOptions {
        api_key: Some("synthetic-ambient-key".to_owned()),
        headers: BTreeMap::from([("x-selected-account".to_owned(), "account-B".to_owned())]),
        env: BTreeMap::from([("PI_CACHE_RETENTION".to_owned(), "ambient".to_owned())]),
        reasoning: None,
        signal: None,
        transform_headers: Some(Arc::new(|mut headers| {
            Box::pin(async move {
                headers.insert("x-selected-account".to_owned(), "account-C".to_owned());
                Ok(headers)
            })
        })),
    };
    let wrapped = f.isolated.wrap(&source, None);
    let answer = (wrapped.models.stream_simple)(&wrapped.model, &Context::default(), &options).await;
    assert_eq!(answer.stop_reason, "stop");
    {
        let requests = f.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        let request = &requests[0];
        assert_eq!(request["options"]["apiKey"].as_str(), Some("synthetic-selected-key"));
        assert_eq!(request["options"]["headers"]["x-selected-account"].as_str(), Some("account-A"));
        assert_eq!(request["options"]["env"]["PI_CACHE_RETENTION"].as_str(), Some("selected"));
    }
    cancelled.abort("Selected grant ended");
    let default_options = SubagentStreamOptions::default();
    let refused = (wrapped.models.stream_simple)(&wrapped.model, &Context::default(), &default_options).await;
    assert_eq!(refused.stop_reason, "aborted");
    assert_eq!(f.requests.lock().unwrap().len(), 1);
    let _ = f.isolated.shutdown().await;
}

struct MemorySpendingPersistence {
    stored: Arc<Mutex<Option<SpendingDocument>>>,
}

impl SpendingPersistence for MemorySpendingPersistence {
    fn load(&self) -> Result<Option<aiden_json::Value>, String> {
        Ok(self.stored.lock().unwrap().as_ref().map(SpendingDocument::to_value))
    }

    fn save(&self, document: &SpendingDocument) -> Result<(), String> {
        *self.stored.lock().unwrap() = Some(document.clone());
        Ok(())
    }
}

struct SupervisorFixture {
    registry: Arc<SubagentRuntimeRegistry>,
    isolation: SubagentInferenceIsolation,
    source: ResolvedSubagentRuntime,
    transform: Option<SubagentRuntimeTransform>,
    ordinary_spending: Option<BotSubagentOrdinarySpending>,
    registered_child: Arc<Mutex<Option<String>>>,
}

impl SupervisorHooks for SupervisorFixture {
    fn run_child<'a>(
        &'a self,
        input: SupervisorChildInput,
    ) -> SupervisorBoxFuture<'a, Result<SubagentTaskResult, String>> {
        Box::pin(async move {
            let scope = ChildScope {
                generation_id: "selected-parent".to_owned(),
                chat_id: "parent-chat".to_owned(),
                workspace_id: "parent-workspace".to_owned(),
                execution: SubagentExecutionModeV2::Foreground,
            };
            let handle = self.registry.create(input.identity.child_id.clone(), scope, None).await?;
            *self.registered_child.lock().unwrap() = Some(handle.child_id.clone());
            run_bot_subagent_child(
                &input,
                &handle,
                &self.isolation,
                &self.source,
                self.transform.clone(),
                self.ordinary_spending.clone(),
            )
            .await
        })
    }
}

/// ts: supervisor child isolation is transformed last, retains selected thinking and charges Bot/root once
#[tokio::test]
async fn supervisor_child_isolation_is_transformed_last_retains_selected_thinking_and_charges_bot_root_once() {
    let f = isolation();
    let source = runtime(None);
    register_subagent_provider_authority(&source, allowing_authority(None)).unwrap();
    let stored: Arc<Mutex<Option<SpendingDocument>>> = Arc::new(Mutex::new(None));
    let spending = Arc::new(SpendingService::new(SpendingServiceDependencies {
        persistence: Arc::new(MemorySpendingPersistence { stored: Arc::clone(&stored) }),
        settings: Arc::new(|| {
            Ok(Some(aiden_json::parse(r#"{"botMonthUsd":10,"routineRunUsd":1}"#).expect("settings json")))
        }),
        broadcast: Arc::new(|_| Ok(())),
        clock: Arc::new(FakeClock::new(1_700_000_000_000)),
        zone: Arc::new(UTC),
        on_error: None,
    }));
    let registry = Arc::new(SubagentRuntimeRegistry::new(None));
    let owner = SpendingOwner::bot_run("recipient-bot", "recipient-run").with_budget_scopes(vec![SpendingOwnerScope {
        kind: ScopeKind::Bot,
        id: "root-bot".to_owned(),
        run: Some("root-run".to_owned()),
    }]);
    let transforms = Arc::new(AtomicUsize::new(0));
    let transformed_child: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let registered_child: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let ordinary_charges = Arc::new(AtomicUsize::new(0));

    let transform: SubagentRuntimeTransform = {
        let spending = Arc::clone(&spending);
        let owner = owner.clone();
        let transforms = Arc::clone(&transforms);
        let transformed_child = Arc::clone(&transformed_child);
        let provider_id = source.provider.id.clone();
        let model_id = source.model.id.clone();
        Arc::new(move |isolated, identity: SubagentRuntimeTransformContext| {
            transforms.fetch_add(1, Ordering::SeqCst);
            *transformed_child.lock().unwrap() = Some(identity.child_id.clone());
            let spending = Arc::clone(&spending);
            let owner = owner.clone();
            let provider_id = provider_id.clone();
            let model_id = model_id.clone();
            let base_stream = Arc::clone(&isolated.streams);
            let dispatch_id = identity.child_id.clone();
            let stream: SubagentStreamSimple = Arc::new(move |model, context, options| {
                let base_stream = Arc::clone(&base_stream);
                let spending = Arc::clone(&spending);
                let owner = owner.clone();
                let provider_id = provider_id.clone();
                let model_id = model_id.clone();
                let dispatch_id = dispatch_id.clone();
                let model = model.clone();
                let context = context.clone();
                let options = options.clone();
                Box::pin(async move {
                    let input = SpendingDispatchInput { dispatch_id, owner, provider_id, model_id, counts: true };
                    spending.before_dispatch(&input).expect("beforeDispatch");
                    let message = base_stream(&model, &context, &options).await;
                    let cost = message.usage.get("cost").and_then(|cost| cost.get("total")).and_then(Value::as_f64);
                    spending.after_dispatch(&input, cost).expect("afterDispatch");
                    message
                })
            });
            isolated.with_stream_simple(stream)
        })
    };
    let ordinary_counter = Arc::clone(&ordinary_charges);
    let ordinary_spending: BotSubagentOrdinarySpending = Arc::new(move |_usd| {
        ordinary_counter.fetch_add(1, Ordering::SeqCst);
    });
    let hooks = Arc::new(SupervisorFixture {
        registry: Arc::clone(&registry),
        isolation: f.isolated.clone(),
        source: source.clone(),
        transform: Some(transform),
        ordinary_spending: Some(ordinary_spending),
        registered_child: Arc::clone(&registered_child),
    });
    let supervisor = SubagentSupervisor::new(
        SubagentSupervisorConfig {
            generation_id: "selected-parent".to_owned(),
            chat_id: "parent-chat".to_owned(),
            workspace_id: "parent-workspace".to_owned(),
            provider_id: source.provider.id.clone(),
            model_id: source.model.id.clone(),
            thinking_level: "high".to_owned(),
            default_execution: SubagentExecutionModeV2::Foreground,
            policy: SupervisorPolicy::default(),
            clock: None,
            now_f64: None,
            uuid_fn: None,
            projector: None,
            health_metrics: None,
            on_live_snapshots: None,
            on_live_transcript: None,
        },
        hooks,
    )
    .with_permission("ask");
    let result = supervisor
        .execute(SubagentToolRequest {
            context: SubagentContextModeV2::Fresh,
            fork_mode: None,
            execution: Some(SubagentExecutionModeV2::Foreground),
            capabilities: None,
            tasks: vec![SubagentTaskRequest {
                previous_run_id: None,
                role: SubagentRole::Scout,
                label: "Bound child".to_owned(),
                task: "Inspect the bounded synthetic input.".to_owned(),
                max_turns: None,
                capabilities: None,
                model: None,
                effort: None,
                worktree: None,
                output_schema: None,
                acceptance: None,
                agent: None,
            }],
        })
        .await
        .expect("supervisor result");
    assert!(result.contains("completed"), "{result}");
    assert_eq!(transforms.load(Ordering::SeqCst), 1);
    let transformed = transformed_child.lock().unwrap().clone();
    let registered = registered_child.lock().unwrap().clone();
    assert!(transformed.is_some());
    assert_eq!(
        transformed, registered,
        "accounting receives the actual allocated child identity, independent of callback order"
    );
    {
        let requests = f.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["model"]["id"].as_str(), Some("selected-A"));
        assert_eq!(requests[0]["options"]["reasoning"].as_str(), Some("high"));
        let asked = requests[0]["context"]["messages"].to_string();
        assert!(asked.contains("Inspect the bounded synthetic input."), "the helper is sent its task: {asked}");
    }
    let recipient = spending.status(ScopeKind::Bot, "recipient-bot").unwrap().expect("recipient status");
    assert!((recipient.spent_usd - 0.4).abs() < 1e-9);
    let root = spending.status(ScopeKind::Bot, "root-bot").unwrap().expect("root status");
    assert!((root.spent_usd - 0.4).abs() < 1e-9);
    let saved = stored.lock().unwrap().clone().expect("saved spending document");
    assert!((saved.runs.get("root-run").copied().unwrap_or_default() - 0.4).abs() < 1e-9);
    assert_eq!(saved.dispatches.as_ref().map(|dispatches| dispatches.len()), Some(1));
    assert_eq!(ordinary_charges.load(Ordering::SeqCst), 0, "the ordinary chat meter must not add a duplicate charge");
    let _ = registry.shutdown().await;
    let _ = f.isolated.shutdown().await;
}
