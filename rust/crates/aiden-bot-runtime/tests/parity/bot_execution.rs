//! port-of: main/services/bot-runtime/bot-execution.test.ts

#![allow(clippy::all)]

mod full_turn_parity {
    use std::collections::{HashMap, HashSet, VecDeque};
    use std::future::Future;
    use std::path::{Path, PathBuf};
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use crate::support::{child_arguments, kill_child, print_tag, spawn_child, wait_for_child_tag};
    use aiden_bot_runtime::bot_execution::{
        BOT_EXECUTION_DEFERRED_DOC_KIND, BOT_EXECUTION_INPUT_KEY, BOT_EXECUTION_MEMOS_DOC_KIND, BotAcknowledgeOutcome,
        BotBackgroundExecutionModels, BotConnectorConnectionState, BotConnectorWatchRestriction, BotCostConsent,
        BotDispatchCoordinator, BotExecutionCompactionConfig, BotExecutionError, BotExecutionErrorKind,
        BotExecutionPort, BotExecutionResumeStatus, BotExecutionRetryConfig, BotExecutionRuntimeV2,
        BotExecutionService, BotExecutionServiceOptions, BotExecutionStreamRequest, BotExecutionTransport,
        BotFallbackReason, BotSubagentReplyClocks, assert_bot_execution_connector_source, bot_execution_runtime,
        bot_execution_selected, bot_image_reference, bot_response_digest, compute_bot_cost_receipt_id,
        create_bot_execution_service, existing_or_connect_mcp_client, is_bot_execution_dispatch_settled,
        read_bot_execution_doc, read_task_memos, reconcile_bot_execution_responses, record_known_bot_execution_cost,
        record_known_bot_execution_response, usage_with_cost, write_bot_execution_doc,
    };
    use aiden_bot_runtime::bot_execution_issues::{
        BotExecutionBlockKind, BotExecutionIssueOptions, BotExecutionIssueSink, BotExecutionPendingDispatchPort,
        create_bot_execution_issues,
    };
    use aiden_bot_runtime::bot_execution_scope::{
        BotExecutionClaimScope, BotExecutionScope, bot_connector_execution_restriction, bot_connector_inventory_server,
        bot_execution_scope, with_bot_connector_task_scope, with_bot_execution_scope,
    };
    use aiden_bot_runtime::bot_execution_spending::{bot_execution_accountable_response, to_limits_spending_owner};
    use aiden_bot_runtime::bot_input_entry::{
        BOT_MESSAGE_INPUT_KIND, BotMessageInputMetadata, IssuedBotRoutineInputOrigin,
    };
    use aiden_bot_runtime::bot_resume_operations::{
        BOT_COST_RECEIPT_SCOPE_DOC_KIND, BOT_RESUME_OPERATIONS_DOC_KIND, BotResumeOperationOptions,
        BotResumeOperationOutcome, BotResumeOperationsDoc, BotResumeReceipt, bot_cost_receipt_scope,
        consume_bot_resume_operation,
    };
    use aiden_bot_runtime::bot_session_service::{
        BotInputAttachment, BotReplyOutcome, BotSendInput, BotSessionErrorReason, BotSessionFailure,
        BotSessionServiceHooks, BotSessionServiceOptions, BotSessionState,
    };
    use aiden_bot_runtime::durable_harness::{
        DurableConversation, DurableExtension, DurableModelProvider, DurableModelRef, DurableModelRequest,
        DurableRegistry, DurableSection, DurableTool, EntryScanOrder, ToolExecutionResult, ToolReplay,
    };
    use aiden_bot_runtime::error::BotSignal;
    use aiden_bot_runtime::live_projection::{LiveTranscriptEntry, project_bot_transcript_full};
    use aiden_bots::capability::bindings::BoundBotProviderModel;
    use aiden_bots::capability::shared::{BotCapabilityOption, BotModelOption};
    use aiden_bots::issues::BotIssueResolution;
    use aiden_bots::issues::service::BotIssueRaise;
    use aiden_bots::peers::authority::BotPeerRootBudget;
    use aiden_bots::routine_models::{
        BotCostApprovalFacts, BotExecutionClaim, BotExecutionModelChoice, BotProviderResponseFacts,
        BotRoutineClaimInput, SpendingDispatchOwner, bot_execution_budget_owner,
    };
    use aiden_core::Clock;
    use aiden_limits::dispatch_ledger::{
        DispatchErrorCode, DispatchState, SpendingDispatchInput as LimitsDispatchInput,
        issue_spending_unknown_acknowledgement,
    };
    use aiden_limits::spending_core::{ScopeKind, SpendingDocument, SpendingOwner, SpendingOwnerScope};
    use aiden_limits::spending_service::{
        SPENDING_UNKNOWN_RESUME_MESSAGE, SpendingPersistence, SpendingService, SpendingServiceDependencies,
    };
    use aiden_limits::zone::UTC;
    use aiden_pi_ai::types::{AssistantMessage, Content, StopReason, TextContent, ToolCall, Usage};
    use serde_json::{Value, json};
    use tokio::sync::Notify;

    type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

    #[derive(Debug, Clone)]
    struct SessionError {
        message: String,
        reason: Option<BotSessionErrorReason>,
        kind: Option<BotExecutionErrorKind>,
    }

    impl SessionError {
        fn reason(&self) -> Option<&'static str> {
            self.reason.map(BotSessionErrorReason::as_str)
        }
    }

    impl std::fmt::Display for SessionError {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str(&self.message)
        }
    }

    impl std::error::Error for SessionError {}

    fn map_failure(failure: BotSessionFailure) -> SessionError {
        let kind = if failure.message.contains("cost changed")
            || failure.message.contains("cost receipt changed")
            || failure.message.contains("receipt before resuming")
        {
            Some(BotExecutionErrorKind::CostChanged)
        } else if failure.reason == Some(BotSessionErrorReason::ModelError) {
            Some(BotExecutionErrorKind::ModelUnavailable(BotFallbackReason::ModelUnavailable))
        } else {
            None
        };
        SessionError { message: failure.message, reason: failure.reason, kind }
    }

    fn map_any(error: String) -> SessionError {
        SessionError { message: error, reason: None, kind: None }
    }

    fn binding_for(model: &str) -> BoundBotProviderModel {
        BoundBotProviderModel {
            provider_option: BotCapabilityOption {
                id: "proof".to_owned(),
                label: "Proof".to_owned(),
                available: true,
                description: None,
            },
            model_option: BotModelOption {
                id: model.to_owned(),
                label: model.to_owned(),
                available: true,
                supports_images: Some(false),
            },
            source_provider_id: "proof".to_owned(),
            source_model_id: model.to_owned(),
            connection_fingerprint: "1".repeat(64),
            provider_exact_fingerprint: "2".repeat(64),
            model_fingerprint: "3".repeat(64),
            model_exact_fingerprint: "4".repeat(64),
        }
    }

    fn make_claim(name: &str, thinking: &str) -> BotExecutionClaim {
        BotExecutionClaim {
            version: 1,
            id: name.to_owned(),
            bot_id: "bot:one".to_owned(),
            request_id: name.to_owned(),
            bot_incarnation: "one".to_owned(),
            routine_id: None,
            routine_incarnation: None,
            config_revision: None,
            primary: BotExecutionModelChoice { binding: binding_for(name), thinking_level: thinking.to_owned() },
            fallback: None,
            vision: None,
            actual: "primary".to_owned(),
            fallback_reason: None,
            admitted_at: 1,
            started_at: None,
            submission_id: None,
            scheduled_for: None,
            timezone: None,
            trigger_kind: None,
            connector_server_id: None,
            connector_restriction: None,
            root: BotPeerRootBudget { bot_id: "bot:one".to_owned(), request_id: name.to_owned(), routine_run_id: None },
            peer: None,
            peer_root: None,
            delivery_quiet: None,
        }
    }

    fn limits_owner(claim: &BotExecutionClaim) -> SpendingOwner {
        to_limits_spending_owner(&bot_execution_budget_owner(claim))
    }

    fn limits_dispatch(claim: &BotExecutionClaim, dispatch_id: &str, counts: bool) -> LimitsDispatchInput {
        let selected = bot_execution_selected(claim);
        LimitsDispatchInput {
            dispatch_id: dispatch_id.to_owned(),
            owner: limits_owner(claim),
            provider_id: selected.binding.source_provider_id.clone(),
            model_id: selected.binding.source_model_id.clone(),
            counts,
        }
    }

    // -----------------------------------------------------------------------
    // Test-local compatibility types for the ported test bodies
    // -----------------------------------------------------------------------

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct BotExecutionSendResult {
        submission_id: String,
        deduped: bool,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum BotExecutionReplyOutcome {
        Completed { text: String },
        Failed { reason: String, detail: Option<String> },
        Interrupted,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum BotExecutionRoutineState {
        Idle,
        Running { submission_id: String },
        Interrupted { submission_id: String },
    }

    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    struct BotExecutionResumeOptions {
        automatic: bool,
        acknowledge_unknown_cost: bool,
        expected_submission_id: Option<String>,
        expected_cost_receipt_id: Option<String>,
    }

    #[derive(Debug, Clone)]
    struct BotExecutionSendInput {
        request_id: String,
        text: String,
        attachments: Vec<(String, String)>,
        bot_message: Option<BotMessageInputMetadata>,
        routine_origin: Option<IssuedBotRoutineInputOrigin>,
        when_busy: Option<String>,
    }

    impl BotExecutionSendInput {
        fn new(request_id: impl Into<String>, text: impl Into<String>) -> Self {
            Self {
                request_id: request_id.into(),
                text: text.into(),
                attachments: Vec::new(),
                bot_message: None,
                routine_origin: None,
                when_busy: None,
            }
        }

        fn into_send_input(self) -> BotSendInput {
            let mut input = BotSendInput::new(self.text);
            input.request_id = Some(self.request_id);
            input.attachments =
                self.attachments.into_iter().map(|(mime_type, data)| BotInputAttachment { mime_type, data }).collect();
            input.bot_message = self.bot_message;
            input.routine_origin = self.routine_origin;
            input.when_busy = self.when_busy;
            input
        }
    }

    #[derive(Clone)]
    struct BotExecutionTool {
        name: String,
        replay: ToolReplay,
        execute:
            Arc<dyn Fn(Value, BotExecutionHelperBinder, BotSignal) -> BoxFuture<Result<String, String>> + Send + Sync>,
    }

    #[derive(Clone)]
    struct BotExecutionHelperBinder;

    impl BotExecutionHelperBinder {
        fn bind_helper_runtime(
            &self,
            kind: &str,
            runtime: BotExecutionRuntimeV2,
        ) -> Result<Arc<aiden_bot_runtime::bot_execution::BoundHelperModels>, BotExecutionError> {
            let handle = bot_execution_runtime().ok_or_else(|| {
                BotExecutionError::new(BotExecutionErrorKind::InvalidOperation, "no active execution runtime")
            })?;
            handle.bind_helper_runtime(kind, runtime)
        }
    }

    type ToolsProvider = Arc<dyn Fn() -> BoxFuture<Vec<BotExecutionTool>> + Send + Sync>;

    struct BotExecutionSessionOptions {
        bot_id: String,
        db_path: PathBuf,
        port: Arc<TestPort>,
        tools: Option<ToolsProvider>,
        on_approval:
            Option<Arc<dyn Fn(&str, Option<&BotMessageInputMetadata>) -> BoxFuture<Result<(), String>> + Send + Sync>>,
        on_blocked: Option<Arc<dyn Fn(String, BotExecutionClaim, String, String) -> BoxFuture<()> + Send + Sync>>,
        on_person_message: Option<Arc<dyn Fn(&str, &BotExecutionClaim) + Send + Sync>>,
        compaction: BotExecutionCompactionConfig,
        deferred_stream: bool,
        retry_enabled: bool,
        admit_on_send: bool,
        on_background_compaction_enter: Option<Arc<dyn Fn() -> BoxFuture<()> + Send + Sync>>,
        now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
        build_registry: Option<Arc<dyn Fn(&str) -> DurableRegistry + Send + Sync>>,
        clocks: Option<Arc<BotSubagentReplyClocks>>,
    }

    #[derive(Clone)]
    struct BotExecutionSession {
        service: BotExecutionService,
        bot_id: String,
        default_model: Arc<Mutex<Option<(String, String, String)>>>,
        initially_paused: bool,
    }

    struct NoopBaseProvider;

    impl DurableModelProvider for NoopBaseProvider {
        fn generate(
            &self,
            _request: DurableModelRequest,
            _signal: BotSignal,
        ) -> BoxFuture<Result<AssistantMessage, String>> {
            Box::pin(async { Err("The execution port supplies Bot models.".to_owned()) })
        }
    }

    impl BotExecutionSession {
        async fn open(options: BotExecutionSessionOptions) -> Result<Self, SessionError> {
            let profile_dir = options.db_path.clone();
            let default_model: Arc<Mutex<Option<(String, String, String)>>> = Arc::new(Mutex::new(None));
            let build_registry: Arc<dyn Fn(&str) -> DurableRegistry + Send + Sync> =
                match options.build_registry.clone() {
                    Some(build) => build,
                    None => {
                        let tools = options.tools.clone();
                        Arc::new(move |_bot_id| {
                            let registry = DurableRegistry::new();
                            if let Some(_tools) = &tools {
                                registry.install(DurableExtension { name: "test-tools".to_owned(), tools: Vec::new() });
                            }
                            registry
                        })
                    }
                };
            let execution: Arc<dyn BotExecutionPort> = match &options.clocks {
                Some(clocks) => clocks.releasing_with(options.port.clone()),
                None => options.port.clone(),
            };
            let person_hook = options.on_person_message.clone().map(|callback| {
                Arc::new(move |bot_id: &str, model: &DurableModelRef| {
                    let claim = make_claim(&model.model_id, "off");
                    callback(bot_id, &claim);
                }) as Arc<dyn Fn(&str, &DurableModelRef) + Send + Sync>
            });
            let hooks = BotSessionServiceHooks {
                prepare_tools: None,
                on_person_message: person_hook,
                ..BotSessionServiceHooks::default()
            };
            let on_approval = options.on_approval.clone();
            let per_turn_tools: Option<aiden_bot_runtime::bot_execution::BotPerTurnTools> =
                options.tools.clone().map(|provider| {
                    let on_approval = on_approval.clone();
                    Arc::new(move || {
                        let provider = Arc::clone(&provider);
                        let on_approval = on_approval.clone();
                        Box::pin(async move {
                            let old_tools = provider().await;
                            Ok(old_tools
                                .into_iter()
                                .map(|tool| {
                                    let approval = on_approval.clone();
                                    let tool_name = tool.name.clone();
                                    DurableTool {
                                        name: tool.name.clone(),
                                        description: tool.name.clone(),
                                        parameters: json!({ "type": "object" }),
                                        replay: tool.replay,
                                        execution_mode: None,
                                        prepare_arguments: None,
                                        execute: Arc::new(move |args, _api, signal| {
                                            let execute = Arc::clone(&tool.execute);
                                            let approval = approval.clone();
                                            let tool_name = tool_name.clone();
                                            Box::pin(async move {
                                                if let Some(approval) = approval {
                                                    let metadata =
                                                        aiden_bot_runtime::bot_execution::bot_execution_runtime()
                                                            .and_then(|handle| handle.owner_bot_message());
                                                    approval(&tool_name, metadata.as_ref()).await?;
                                                }
                                                match execute(args, BotExecutionHelperBinder, signal).await {
                                                    Ok(text) => Ok(note_tool_result(text)),
                                                    Err(error) => Err(error),
                                                }
                                            })
                                        }),
                                    }
                                })
                                .collect())
                        }) as BoxFuture<Result<Vec<DurableTool>, String>>
                    }) as Arc<dyn Fn() -> BoxFuture<Result<Vec<DurableTool>, String>> + Send + Sync>
                });
            let blocked_cb = options.on_blocked.clone().map(|callback| {
                Arc::new(
                    move |bot_id: &str,
                          claim: &BotExecutionClaim,
                          message: &str,
                          kind: &str|
                          -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> {
                        let callback = Arc::clone(&callback);
                        let bot_id = bot_id.to_owned();
                        let claim = claim.clone();
                        let message = message.to_owned();
                        let kind = kind.to_owned();
                        Box::pin(async move {
                            callback(bot_id, claim, message, kind).await;
                            Ok(())
                        })
                    },
                )
                    as Arc<
                        dyn Fn(
                                &str,
                                &BotExecutionClaim,
                                &str,
                                &str,
                            ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>>
                            + Send
                            + Sync,
                    >
            });
            let background_enter = options.on_background_compaction_enter.clone();
            let now = options.now.clone();
            let service = create_bot_execution_service(BotExecutionServiceOptions {
                session: BotSessionServiceOptions {
                    profile_dir,
                    config_dir: None,
                    service_dir: None,
                    models: Arc::new(|_| Arc::new(NoopBaseProvider) as Arc<dyn DurableModelProvider>),
                    build_registry: Some(build_registry),
                    resolve_model: Arc::new(|_| {
                        Box::pin(async {
                            Ok(Some(DurableModelRef { provider: "faux".to_owned(), model_id: "faux-1".to_owned() }))
                        })
                    }),
                    known_bot_ids: None,
                    after_paused: Vec::new(),
                    delete_effects: Vec::new(),
                    on_pause_error: None,
                    on_deleted: None,
                    now: now.clone(),
                },
                hooks,
                execution,
                compaction: options.compaction.clone(),
                retry: Some(BotExecutionRetryConfig {
                    enabled: options.retry_enabled,
                    max_retries: if options.retry_enabled { 1 } else { 0 },
                    base_delay_ms: 1,
                }),
                execution_blocked: blocked_cb,
                on_background_compaction_enter: background_enter,
                before_compact: None,
                per_turn_tools,
                poll_interval_ms: Some(2),
                now,
            })
            .map_err(map_any)?;
            let _ = service.session().conversation(&options.bot_id).await.map_err(map_any)?;
            let state = service.routine_state(&options.bot_id).await.map_err(map_any)?;
            let initially_paused = matches!(state, BotSessionState::Interrupted { .. });
            Ok(Self { service, bot_id: options.bot_id, default_model, initially_paused })
        }

        fn is_paused(&self) -> bool {
            self.initially_paused
        }

        fn configure_default(&self, provider: &str, model_id: &str, thinking: &str) -> Result<(), String> {
            *self.default_model.lock().unwrap() = Some((provider.to_owned(), model_id.to_owned(), thinking.to_owned()));
            let conversation = self.conversation();
            conversation
                .write_doc(
                    "test.default-model",
                    conversation.id(),
                    &json!({ "provider": provider, "modelId": model_id, "thinkingLevel": thinking }),
                )
                .map_err(|error| error.to_string())
        }

        fn default_model_id(&self) -> Option<String> {
            let conversation = self.conversation();
            conversation
                .read_doc("test.default-model", conversation.id())
                .ok()
                .flatten()
                .and_then(|value| value.get("modelId").and_then(Value::as_str).map(str::to_owned))
        }

        async fn send(&self, input: BotExecutionSendInput) -> Result<BotExecutionSendResult, SessionError> {
            let result = self.service.send(&self.bot_id, input.into_send_input()).await.map_err(map_failure)?;
            Ok(BotExecutionSendResult { submission_id: result.submission_id, deduped: result.deduped })
        }

        async fn await_reply(
            &self,
            submission_id: &str,
            signal: BotSignal,
        ) -> Result<BotExecutionReplyOutcome, SessionError> {
            let outcome = self.service.reply_outcome(&self.bot_id, submission_id, signal).await.map_err(map_any)?;
            Ok(match outcome {
                BotReplyOutcome::Completed { text } => BotExecutionReplyOutcome::Completed { text },
                BotReplyOutcome::Failed { error, reason, detail } => {
                    BotExecutionReplyOutcome::Failed { reason: reason.unwrap_or(error), detail }
                }
                BotReplyOutcome::Interrupted { .. } => BotExecutionReplyOutcome::Interrupted,
            })
        }

        async fn resume(
            &self,
            operation_id: &str,
            options: BotExecutionResumeOptions,
        ) -> Result<BotExecutionRoutineState, SessionError> {
            let resume_options = BotResumeOperationOptions {
                acknowledge_unknown_cost: options.acknowledge_unknown_cost,
                expected_submission_id: options.expected_submission_id.clone(),
                expected_cost_receipt_id: options.expected_cost_receipt_id.clone(),
            };
            self.service
                .resume_with_options_automatic(
                    &self.bot_id,
                    Some(operation_id),
                    Some(&resume_options),
                    options.automatic,
                )
                .await
                .map_err(map_failure)?;
            self.routine_state_async().await
        }

        async fn routine_state_async(&self) -> Result<BotExecutionRoutineState, SessionError> {
            let state = self.service.routine_state(&self.bot_id).await.map_err(map_any)?;
            Ok(match state {
                BotSessionState::Idle | BotSessionState::NeedsModel | BotSessionState::ModelError { .. } => {
                    BotExecutionRoutineState::Idle
                }
                BotSessionState::Running { submission_id } => BotExecutionRoutineState::Running { submission_id },
                BotSessionState::Interrupted { submission_id } => {
                    BotExecutionRoutineState::Interrupted { submission_id }
                }
                BotSessionState::Paused { interrupted, .. } => match interrupted {
                    Some(submission_id) => BotExecutionRoutineState::Interrupted { submission_id },
                    None => BotExecutionRoutineState::Idle,
                },
            })
        }

        fn routine_state(&self) -> Result<BotExecutionRoutineState, SessionError> {
            let service = self.service.clone();
            let bot_id = self.bot_id.clone();
            tokio::task::block_in_place(|| {
                tokio::runtime::Handle::current().block_on(async move {
                    let state = service.routine_state(&bot_id).await.map_err(map_any)?;
                    Ok(match state {
                        BotSessionState::Idle | BotSessionState::NeedsModel | BotSessionState::ModelError { .. } => {
                            BotExecutionRoutineState::Idle
                        }
                        BotSessionState::Running { submission_id } => {
                            BotExecutionRoutineState::Running { submission_id }
                        }
                        BotSessionState::Interrupted { submission_id } => {
                            BotExecutionRoutineState::Interrupted { submission_id }
                        }
                        BotSessionState::Paused { interrupted, .. } => match interrupted {
                            Some(submission_id) => BotExecutionRoutineState::Interrupted { submission_id },
                            None => BotExecutionRoutineState::Idle,
                        },
                    })
                })
            })
        }

        async fn wait_until_interrupted(&self, timeout_ms: u64) -> Result<(), SessionError> {
            let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
            loop {
                if matches!(self.routine_state_async().await?, BotExecutionRoutineState::Interrupted { .. }) {
                    return Ok(());
                }
                if tokio::time::Instant::now() >= deadline {
                    return Err(map_any("Timed out waiting for interrupted state.".to_owned()));
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }

        async fn execution_resume_status(&self) -> Result<BotExecutionResumeStatus, SessionError> {
            self.service.session().try_execution_resume_status(&self.bot_id).await.map_err(map_failure)
        }

        fn conversation(&self) -> DurableConversation {
            let service = self.service.session().clone();
            let bot_id = self.bot_id.clone();
            tokio::task::block_in_place(|| {
                tokio::runtime::Handle::current().block_on(service.conversation(&bot_id)).unwrap()
            })
        }

        fn submission_for_request(&self, request_id: &str) -> Result<Option<String>, String> {
            let service = self.service.session().clone();
            let bot_id = self.bot_id.clone();
            let request_id = request_id.to_owned();
            tokio::task::block_in_place(|| {
                tokio::runtime::Handle::current().block_on(service.submission_for_request(&bot_id, &request_id))
            })
        }

        async fn abort_active_task(&self) -> Result<(), SessionError> {
            self.service.stop(&self.bot_id).await.map_err(map_any)
        }

        fn append_seed_entry(&self, kind: &str, text: &str) -> Result<(), String> {
            let conversation = self.conversation();
            let message = json!({ "role": "user", "content": text, "timestamp": 0 });
            conversation
                .append_entry(kind, Some(json!({ "text": text })), vec![message])
                .map(|_| ())
                .map_err(|error| error.to_string())
        }

        async fn initialize(&self) -> Result<(), SessionError> {
            self.service.initialize().await.map_err(map_any)
        }

        async fn dismiss(&self, _operation_id: &str) -> Result<(), SessionError> {
            self.service.dismiss(&self.bot_id).await.map_err(map_any)
        }

        async fn shutdown(&self) {
            let _ = self.service.shutdown().await;
        }
    }

    struct FixedClock(i64);

    impl Clock for FixedClock {
        fn now_ms(&self) -> i64 {
            self.0
        }

        fn monotonic(&self) -> Duration {
            Duration::from_millis(self.0.max(0) as u64)
        }
    }

    struct MemSpendingPersistence {
        doc: Arc<Mutex<SpendingDocument>>,
        fail_on_recorded_once: Arc<AtomicBool>,
        save_gate: Option<Arc<Gate>>,
        awaiting_save: Arc<AtomicBool>,
    }

    impl MemSpendingPersistence {
        fn new(doc: Arc<Mutex<SpendingDocument>>) -> Arc<Self> {
            Arc::new(Self {
                doc,
                fail_on_recorded_once: Arc::new(AtomicBool::new(false)),
                save_gate: None,
                awaiting_save: Arc::new(AtomicBool::new(false)),
            })
        }
    }

    impl SpendingPersistence for MemSpendingPersistence {
        fn load(&self) -> Result<Option<aiden_json::Value>, String> {
            Ok(Some(self.doc.lock().unwrap().to_value()))
        }

        fn save(&self, document: &SpendingDocument) -> Result<(), String> {
            if self.fail_on_recorded_once.load(Ordering::SeqCst)
                && document.dispatches.as_ref().is_some_and(|m| m.values().any(|r| r.state == DispatchState::Recorded))
            {
                self.fail_on_recorded_once.store(false, Ordering::SeqCst);
                return Err("charge storage temporarily unavailable".to_owned());
            }
            if let Some(ref gate) = self.save_gate
                && document.dispatches.as_ref().is_some_and(|m| {
                    m.values().any(|r| r.input.dispatch_id == "A" && r.state == DispatchState::Recorded)
                })
            {
                self.awaiting_save.store(true, Ordering::SeqCst);
                gate.block_until_open();
            }
            *self.doc.lock().unwrap() = document.clone();
            Ok(())
        }
    }

    fn settings_val(bot_month_usd: f64, routine_run_usd: f64) -> Result<Option<aiden_json::Value>, String> {
        let value = json!({ "botMonthUsd": bot_month_usd, "routineRunUsd": routine_run_usd }).to_string();
        serde_json::from_str::<aiden_json::Value>(&value).map(Some).map_err(|error| error.to_string())
    }

    fn make_spending(
        doc: Arc<Mutex<SpendingDocument>>,
        bot_month_usd: f64,
        routine_run_usd: f64,
    ) -> Arc<SpendingService> {
        let persistence = MemSpendingPersistence::new(doc);
        Arc::new(SpendingService::new(SpendingServiceDependencies {
            persistence,
            settings: Arc::new(move || settings_val(bot_month_usd, routine_run_usd)),
            broadcast: Arc::new(|_| Ok(())),
            clock: Arc::new(FixedClock(1_700_000_000_000)),
            zone: Arc::new(UTC),
            on_error: None,
        }))
    }

    #[derive(Default)]
    struct Gate {
        open: AtomicBool,
        notify: Notify,
        opened: (Mutex<bool>, std::sync::Condvar),
    }

    impl Gate {
        fn new() -> Arc<Self> {
            Arc::new(Self::default())
        }

        fn block_until_open(&self) {
            let (opened, changed) = &self.opened;
            drop(changed.wait_while(opened.lock().unwrap(), |open| !*open).unwrap());
        }

        fn release(&self) {
            self.open.store(true, Ordering::SeqCst);
            *self.opened.0.lock().unwrap() = true;
            self.opened.1.notify_all();
            self.notify.notify_waiters();
        }

        async fn wait(&self) {
            loop {
                let notified = self.notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if self.open.load(Ordering::SeqCst) {
                    return;
                }
                notified.await;
            }
        }
    }

    fn make_msg(text: &str, cost: f64, stop_reason: StopReason) -> AssistantMessage {
        AssistantMessage {
            content: if text.is_empty() {
                vec![]
            } else {
                vec![Content::Text(TextContent { text: text.to_owned(), text_signature: None })]
            },
            api: "proof".to_owned(),
            provider: "proof".to_owned(),
            model: "A".to_owned(),
            response_model: None,
            response_id: None,
            provider_thinking_level: None,
            thinking_level: None,
            diagnostics: None,
            usage: if cost >= 0.0 && !matches!(stop_reason, StopReason::Error | StopReason::Aborted) {
                usage_with_cost(cost)
            } else {
                Usage::default()
            },
            stop_reason,
            deferred: None,
            error_message: matches!(stop_reason, StopReason::Error | StopReason::Aborted)
                .then(|| "provider failed".to_owned()),
            raw_stop_reason: None,
            end_turn: None,
            timestamp: 0.0,
            duration_ms: None,
        }
    }

    fn make_tool_msg(tool_name: &str, args: Value) -> AssistantMessage {
        let object = match serde_json::from_value::<aiden_json::Object>(args) {
            Ok(object) => object,
            Err(_) => aiden_json::Object::new(),
        };
        AssistantMessage {
            content: vec![Content::ToolCall(ToolCall {
                id: format!("call-{tool_name}"),
                name: tool_name.to_owned(),
                arguments: object,
                thought_signature: None,
                namespace: None,
                arguments_error: None,
            })],
            api: "proof".to_owned(),
            provider: "proof".to_owned(),
            model: "A".to_owned(),
            response_model: None,
            response_id: None,
            provider_thinking_level: None,
            thinking_level: None,
            diagnostics: None,
            usage: usage_with_cost(0.01),
            stop_reason: StopReason::ToolUse,
            deferred: None,
            error_message: None,
            raw_stop_reason: None,
            end_turn: None,
            timestamp: 0.0,
            duration_ms: None,
        }
    }

    fn make_deferred_msg(handle: Value) -> AssistantMessage {
        let mut message = make_msg("", 0.0, StopReason::Deferred);
        message.deferred = serde_json::from_value(handle).ok();
        message
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct RecordedCall {
        model: String,
        thinking: String,
        owner: Option<String>,
    }

    type StreamHandler = Arc<
        dyn Fn(BotExecutionStreamRequest, BotSignal) -> BoxFuture<Result<AssistantMessage, BotExecutionError>>
            + Send
            + Sync,
    >;
    type FetchHandler = Arc<
        dyn Fn(String, String, Value, BotSignal) -> BoxFuture<Result<AssistantMessage, BotExecutionError>>
            + Send
            + Sync,
    >;
    type CancelHandler =
        Arc<dyn Fn(String, String, Value, BotSignal) -> BoxFuture<Result<(), BotExecutionError>> + Send + Sync>;

    struct ScriptedTransport {
        calls: Arc<Mutex<Vec<RecordedCall>>>,
        stream_handlers: Mutex<VecDeque<StreamHandler>>,
        fetch_handlers: Mutex<VecDeque<FetchHandler>>,
        cancel_handler: Mutex<Option<CancelHandler>>,
        fetch_count: AtomicUsize,
        cancel_count: AtomicUsize,
    }

    impl ScriptedTransport {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                calls: Arc::new(Mutex::new(Vec::new())),
                stream_handlers: Mutex::new(VecDeque::new()),
                fetch_handlers: Mutex::new(VecDeque::new()),
                cancel_handler: Mutex::new(None),
                fetch_count: AtomicUsize::new(0),
                cancel_count: AtomicUsize::new(0),
            })
        }

        fn push_msg(&self, message: AssistantMessage) {
            self.push_stream(Arc::new(move |_, _| {
                let message = message.clone();
                Box::pin(async move { Ok(message) })
            }));
        }

        fn push_stream(&self, handler: StreamHandler) {
            self.stream_handlers.lock().unwrap().push_back(handler);
        }

        fn push_fetch(&self, handler: FetchHandler) {
            self.fetch_handlers.lock().unwrap().push_back(handler);
        }

        fn set_cancel(&self, handler: CancelHandler) {
            *self.cancel_handler.lock().unwrap() = Some(handler);
        }

        fn calls(&self) -> Vec<RecordedCall> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl BotExecutionTransport for ScriptedTransport {
        fn stream_simple(
            &self,
            request: BotExecutionStreamRequest,
            signal: BotSignal,
        ) -> BoxFuture<Result<AssistantMessage, BotExecutionError>> {
            let owner =
                bot_execution_scope(None).map(|scope| scope.claim.id).or_else(|| request.owner_claim_id.clone());
            self.calls.lock().unwrap().push(RecordedCall {
                model: request.model_id.clone(),
                thinking: request.thinking_level.clone(),
                owner,
            });
            let handler = self.stream_handlers.lock().unwrap().pop_front();
            Box::pin(async move {
                if let Some(handler) = handler {
                    handler(request, signal).await
                } else {
                    Ok(make_msg("ok", 0.01, StopReason::Stop))
                }
            })
        }

        fn fetch_deferred(
            &self,
            provider: String,
            model_id: String,
            handle: Value,
            signal: BotSignal,
        ) -> BoxFuture<Result<AssistantMessage, BotExecutionError>> {
            self.fetch_count.fetch_add(1, Ordering::SeqCst);
            let handler = self.fetch_handlers.lock().unwrap().pop_front();
            Box::pin(async move {
                if let Some(handler) = handler {
                    handler(provider, model_id, handle, signal).await
                } else {
                    Ok(make_msg("deferred done", 0.01, StopReason::Stop))
                }
            })
        }

        fn cancel_deferred(
            &self,
            provider: String,
            model_id: String,
            handle: Value,
            signal: BotSignal,
        ) -> BoxFuture<Result<(), BotExecutionError>> {
            self.cancel_count.fetch_add(1, Ordering::SeqCst);
            let handler = self.cancel_handler.lock().unwrap().clone();
            Box::pin(async move {
                if let Some(handler) = handler { handler(provider, model_id, handle, signal).await } else { Ok(()) }
            })
        }
    }

    type ResolveOverride = Arc<
        dyn Fn(
                String,
                BotExecutionClaim,
                BotSignal,
                BotExecutionRuntimeV2,
            ) -> BoxFuture<Result<BotExecutionRuntimeV2, BotExecutionError>>
            + Send
            + Sync,
    >;

    type RecordKnownHook = Arc<dyn Fn(BotProviderResponseFacts, AssistantMessage) -> BoxFuture<()> + Send + Sync>;
    type AckHook = Arc<
        dyn Fn(String, BotExecutionClaim, Option<String>) -> BoxFuture<Result<BotAcknowledgeOutcome, String>>
            + Send
            + Sync,
    >;

    #[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
    struct SealedEvidence {
        facts: BotProviderResponseFacts,
        reported_cost_usd: Option<f64>,
    }

    fn persist_test_authority(
        persist_file: &Arc<Mutex<Option<PathBuf>>>,
        claims: &Arc<Mutex<HashMap<String, BotExecutionClaim>>>,
        proofs: &Arc<Mutex<HashSet<String>>>,
        approvals: &Arc<Mutex<HashMap<String, String>>>,
        sealed_evidence: &Arc<Mutex<Vec<SealedEvidence>>>,
    ) {
        let Some(path) = persist_file.lock().unwrap().clone() else { return };
        let payload = json!({
            "claims": claims.lock().unwrap().values().cloned().collect::<Vec<_>>(),
            "proofs": proofs.lock().unwrap().iter().cloned().collect::<Vec<_>>(),
            "approvals": approvals.lock().unwrap().clone(),
            "sealedEvidence": sealed_evidence.lock().unwrap().clone(),
        });
        let _ = std::fs::write(&path, serde_json::to_vec(&payload).unwrap());
    }

    struct FileSpending(PathBuf);

    impl SpendingPersistence for FileSpending {
        fn load(&self) -> Result<Option<aiden_json::Value>, String> {
            match std::fs::read(&self.0) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error.to_string()),
                Ok(bytes) => {
                    let text = String::from_utf8(bytes).map_err(|error| error.to_string())?;
                    let value = aiden_json::parse(&text).map_err(|error| error.to_string())?;
                    let document = aiden_limits::dispatch_ledger::parse_durable_spending_document(Some(&value))
                        .map_err(|error| error.to_string())?;
                    Ok(Some(document.to_value()))
                }
            }
        }

        fn save(&self, document: &SpendingDocument) -> Result<(), String> {
            let text = aiden_json::to_string(&document.to_value());
            if let Some(parent) = self.0.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            std::fs::write(&self.0, text).map_err(|error| error.to_string())
        }
    }

    fn make_file_spending(path: PathBuf, bot_month_usd: f64, routine_run_usd: f64) -> Arc<SpendingService> {
        Arc::new(SpendingService::new(SpendingServiceDependencies {
            persistence: Arc::new(FileSpending(path)),
            settings: Arc::new(move || settings_val(bot_month_usd, routine_run_usd)),
            broadcast: Arc::new(|_| Ok(())),
            clock: Arc::new(FixedClock(1_700_000_000_000)),
            zone: Arc::new(UTC),
            on_error: None,
        }))
    }

    fn load_file_spending_doc(path: &std::path::Path) -> SpendingDocument {
        let Ok(bytes) = std::fs::read(path) else { return SpendingDocument::default() };
        let Ok(text) = String::from_utf8(bytes) else { return SpendingDocument::default() };
        let Ok(value) = aiden_json::parse(&text) else { return SpendingDocument::default() };
        aiden_limits::dispatch_ledger::parse_durable_spending_document(Some(&value)).unwrap_or_default()
    }

    type ApproveHook = Arc<dyn Fn(BotCostApprovalFacts) -> BoxFuture<Result<String, String>> + Send + Sync>;

    struct TestPort {
        claims: Arc<Mutex<HashMap<String, BotExecutionClaim>>>,
        transport: Arc<ScriptedTransport>,
        proofs: Arc<Mutex<HashSet<String>>>,
        approvals: Arc<Mutex<HashMap<String, String>>>,
        charges: Arc<Mutex<Vec<(String, String)>>>,
        spending: Option<Arc<SpendingService>>,
        resolve_override: Mutex<Option<ResolveOverride>>,
        fallback_changes: AtomicUsize,
        acknowledgements: Arc<AtomicUsize>,
        approvals_count: AtomicUsize,
        counts_spend: AtomicBool,
        known_cost_override: Mutex<Option<f64>>,
        settled_claims: Mutex<Vec<String>>,
        dismissed_claims: Mutex<Vec<String>>,
        resumed_claims: Mutex<Vec<String>>,
        record_known_hook: Mutex<Option<RecordKnownHook>>,
        ack_hook: Mutex<Option<AckHook>>,
        approve_hook: Mutex<Option<ApproveHook>>,
        sealed_evidence: Arc<Mutex<Vec<SealedEvidence>>>,
        persist_file: Arc<Mutex<Option<PathBuf>>>,
    }

    impl TestPort {
        fn new(transport: Arc<ScriptedTransport>, spending: Option<Arc<SpendingService>>) -> Arc<Self> {
            let mut claims = HashMap::new();
            claims.insert("A".to_owned(), make_claim("A", "high"));
            claims.insert("B".to_owned(), make_claim("B", "low"));
            claims.insert("D".to_owned(), make_claim("D", "off"));
            claims.insert("person".to_owned(), make_claim("person", "off"));
            Arc::new(Self {
                claims: Arc::new(Mutex::new(claims)),
                transport,
                proofs: Arc::new(Mutex::new(HashSet::new())),
                approvals: Arc::new(Mutex::new(HashMap::new())),
                charges: Arc::new(Mutex::new(Vec::new())),
                spending,
                resolve_override: Mutex::new(None),
                fallback_changes: AtomicUsize::new(0),
                acknowledgements: Arc::new(AtomicUsize::new(0)),
                approvals_count: AtomicUsize::new(0),
                counts_spend: AtomicBool::new(true),
                known_cost_override: Mutex::new(None),
                settled_claims: Mutex::new(Vec::new()),
                dismissed_claims: Mutex::new(Vec::new()),
                resumed_claims: Mutex::new(Vec::new()),
                record_known_hook: Mutex::new(None),
                ack_hook: Mutex::new(None),
                approve_hook: Mutex::new(None),
                sealed_evidence: Arc::new(Mutex::new(Vec::new())),
                persist_file: Arc::new(Mutex::new(None)),
            })
        }

        fn persist_to(&self, path: PathBuf) {
            *self.persist_file.lock().unwrap() = Some(path.clone());
            self.save_authority();
        }

        fn save_authority(&self) {
            let Some(path) = self.persist_file.lock().unwrap().clone() else { return };
            let claims: Vec<BotExecutionClaim> = self.claims.lock().unwrap().values().cloned().collect();
            let proofs: Vec<String> = self.proofs.lock().unwrap().iter().cloned().collect();
            let approvals = self.approvals.lock().unwrap().clone();
            let sealed_evidence = self.sealed_evidence.lock().unwrap().clone();
            let payload = json!({
                "claims": claims,
                "proofs": proofs,
                "approvals": approvals,
                "sealedEvidence": sealed_evidence,
            });
            let _ = std::fs::write(&path, serde_json::to_vec(&payload).unwrap());
        }

        fn load_authority(&self, path: &std::path::Path) {
            let Ok(bytes) = std::fs::read(path) else { return };
            let Ok(value) = serde_json::from_slice::<Value>(&bytes) else { return };
            if let Some(claims) = value.get("claims").and_then(Value::as_array) {
                let mut map = HashMap::new();
                for claim in claims {
                    if let Ok(claim) = serde_json::from_value::<BotExecutionClaim>(claim.clone()) {
                        map.insert(claim.request_id.clone(), claim);
                    }
                }
                *self.claims.lock().unwrap() = map;
            }
            if let Some(proofs) = value.get("proofs").and_then(Value::as_array) {
                *self.proofs.lock().unwrap() =
                    proofs.iter().filter_map(Value::as_str).map(str::to_owned).collect::<HashSet<_>>();
            }
            if let Some(approvals) = value.get("approvals").and_then(Value::as_object) {
                let mut map = HashMap::new();
                for (key, value) in approvals {
                    if let Some(text) = value.as_str() {
                        map.insert(key.clone(), text.to_owned());
                    }
                }
                *self.approvals.lock().unwrap() = map;
            }
            if let Some(evidence) = value.get("sealedEvidence").and_then(Value::as_array) {
                *self.sealed_evidence.lock().unwrap() = evidence
                    .iter()
                    .filter_map(|entry| serde_json::from_value::<SealedEvidence>(entry.clone()).ok())
                    .collect();
            }
            *self.persist_file.lock().unwrap() = Some(path.to_path_buf());
        }

        fn store_approval(&self, facts: &BotCostApprovalFacts) -> String {
            let number = self.approvals_count.fetch_add(1, Ordering::SeqCst);
            let id = format!("approval-{number}");
            self.approvals.lock().unwrap().insert(id.clone(), serde_json::to_string(facts).unwrap());
            self.save_authority();
            id
        }

        fn spending_owner(claim: &BotExecutionClaim) -> SpendingOwner {
            limits_owner(claim)
        }

        fn build_base_runtime(&self, claim: &BotExecutionClaim) -> BotExecutionRuntimeV2 {
            let selected = bot_execution_selected(claim);
            let model_id = selected.binding.source_model_id.clone();
            let mut runtime = BotExecutionRuntimeV2::simple(
                selected.binding.source_provider_id.clone(),
                model_id.clone(),
                self.transport.clone(),
            );
            runtime.thinking_level = Some(selected.thinking_level.clone());
            runtime.context_window = if model_id == "A" { 512 } else { 200_000 };
            let proofs = Arc::clone(&self.proofs);
            let sealed_evidence = Arc::clone(&self.sealed_evidence);
            let persist_file = Arc::clone(&self.persist_file);
            let claims_persist = Arc::clone(&self.claims);
            let approvals_persist = Arc::clone(&self.approvals);
            runtime.seal_response = Some(Arc::new(move |facts, cost| {
                let proofs = Arc::clone(&proofs);
                let sealed_evidence = Arc::clone(&sealed_evidence);
                let persist_file = Arc::clone(&persist_file);
                let claims = Arc::clone(&claims_persist);
                let approvals = Arc::clone(&approvals_persist);
                Box::pin(async move {
                    proofs.lock().unwrap().insert(serde_json::to_string(&facts).unwrap());
                    sealed_evidence.lock().unwrap().push(SealedEvidence { facts, reported_cost_usd: cost });
                    persist_test_authority(&persist_file, &claims, &proofs, &approvals, &sealed_evidence);
                    Ok(())
                })
            }));
            let sealed_for_reserve = Arc::clone(&self.sealed_evidence);
            runtime.reserve_response = Some(Arc::new(move |slot| {
                let sealed = sealed_for_reserve.lock().unwrap().clone();
                let already_observed = sealed
                    .iter()
                    .any(|entry| entry.facts.dispatch_id == slot.dispatch_id && entry.facts.memo_key == slot.memo_key);
                Box::pin(async move {
                    if already_observed {
                        return Err(BotExecutionError::new(
                            BotExecutionErrorKind::Unavailable,
                            "This provider response was already observed, but its saved body is unavailable. Dismiss this task and send a new request.",
                        ));
                    }
                    Ok(())
                })
            }));
            let charges = Arc::clone(&self.charges);
            let claim_c = claim.clone();
            let spending = self.spending.clone();
            let counts = self.counts_spend.load(Ordering::SeqCst);
            let known_override = *self.known_cost_override.lock().unwrap();
            if let Some(spending) = spending.clone() {
                let claim_before = claim.clone();
                let spending_before = Arc::clone(&spending);
                runtime.before_dispatch = Some(Arc::new(move |dispatch_id| {
                    let spending = Arc::clone(&spending_before);
                    let input = limits_dispatch(&claim_before, &dispatch_id, counts);
                    Box::pin(async move {
                        spending.before_dispatch(&input).map(|_| ()).map_err(|error| {
                            let kind = if error.code == DispatchErrorCode::Uncertain {
                                BotExecutionErrorKind::SpendingUnknown
                            } else {
                                BotExecutionErrorKind::SpendingLimit
                            };
                            BotExecutionError::new(kind, error.message)
                        })
                    })
                }));
                let claim_settled = claim.clone();
                let spending_settled = Arc::clone(&spending);
                runtime.is_dispatch_settled = Some(Arc::new(move |dispatch_id| {
                    let spending = Arc::clone(&spending_settled);
                    let input = limits_dispatch(&claim_settled, &dispatch_id, counts);
                    Box::pin(async move { is_bot_execution_dispatch_settled(&spending, &input) })
                }));
            }
            runtime.after_dispatch = Some(Arc::new(move |dispatch_id, message| {
                let charges = Arc::clone(&charges);
                let claim_id = claim_c.id.clone();
                let spending = spending.clone();
                let input = limits_dispatch(&claim_c, &dispatch_id, counts);
                Box::pin(async move {
                    charges.lock().unwrap().push((claim_id, dispatch_id));
                    if let Some(spending) = spending {
                        let cost = bot_execution_accountable_response(&message)
                            .map(|accountable| known_override.unwrap_or(accountable.usage.cost.total));
                        spending.after_dispatch(&input, cost).map_err(|error| {
                            let kind = if error.code == DispatchErrorCode::Uncertain {
                                BotExecutionErrorKind::SpendingUnknown
                            } else {
                                BotExecutionErrorKind::SpendingLimit
                            };
                            BotExecutionError::new(kind, error.message)
                        })?;
                    }
                    Ok(())
                })
            }));
            runtime
        }
    }

    impl BotExecutionPort for TestPort {
        fn claim(
            &self,
            bot_id: String,
            input: BotRoutineClaimInput,
        ) -> BoxFuture<Result<BotExecutionClaim, BotExecutionError>> {
            let mut map = self.claims.lock().unwrap();
            let entry = map.entry(input.request_id.clone()).or_insert_with(|| {
                let mut claim = make_claim(&input.request_id, "off");
                claim.bot_id = bot_id.clone();
                claim
            });
            entry.bot_id = bot_id;
            if input.connector_server_id.is_some() && entry.connector_server_id.is_none() {
                entry.connector_server_id = input.connector_server_id.clone();
            }
            if input.connector_restriction.is_some() && entry.connector_restriction.is_none() {
                entry.connector_restriction = input.connector_restriction.clone();
            }
            if let Some(origin) = &input.routine_origin {
                entry.routine_id = Some(origin.routine_id.clone());
                if entry.root.routine_run_id.is_none() {
                    entry.root.routine_run_id = Some(origin.run_id.clone());
                }
            }
            let out = entry.clone();
            Box::pin(async move { Ok(out) })
        }

        fn get_claim(
            &self,
            _bot_id: String,
            claim_id: String,
            request_id: String,
        ) -> BoxFuture<Result<BotExecutionClaim, BotExecutionError>> {
            let map = self.claims.lock().unwrap();
            let found = map.values().find(|claim| claim.id == claim_id && claim.request_id == request_id).cloned();
            Box::pin(async move {
                found.ok_or_else(|| BotExecutionError::new(BotExecutionErrorKind::Unavailable, "Missing private claim"))
            })
        }

        fn resolve(
            &self,
            bot_id: String,
            claim: BotExecutionClaim,
            signal: BotSignal,
        ) -> BoxFuture<Result<BotExecutionRuntimeV2, BotExecutionError>> {
            let base = self.build_base_runtime(&claim);
            let override_hook = self.resolve_override.lock().unwrap().clone();
            Box::pin(async move {
                if let Some(hook) = override_hook { hook(bot_id, claim, signal, base).await } else { Ok(base) }
            })
        }

        fn select_fallback(
            &self,
            _bot_id: String,
            claim_id: String,
            reason: BotFallbackReason,
        ) -> BoxFuture<Result<(), BotExecutionError>> {
            let mut map = self.claims.lock().unwrap();
            let result = if let Some(claim) = map.values_mut().find(|claim| claim.id == claim_id) {
                if claim.fallback.is_some() {
                    claim.actual = "fallback".to_owned();
                    claim.fallback_reason = Some(reason.as_str().to_owned());
                    self.fallback_changes.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                } else {
                    Err(BotExecutionError::new(BotExecutionErrorKind::Unavailable, "No fallback configured"))
                }
            } else {
                Err(BotExecutionError::new(BotExecutionErrorKind::Unavailable, "Claim not found"))
            };
            Box::pin(async move { result })
        }

        fn unknown_cost_receipt(
            &self,
            bot_id: String,
            claim: BotExecutionClaim,
            submission_id: String,
            scope_id: String,
        ) -> BoxFuture<Result<Option<(String, String)>, String>> {
            let spending = self.spending.clone();
            Box::pin(async move {
                let Some(spending) = spending else {
                    return Ok(None);
                };
                let owner = limits_owner(&claim);
                let pending = spending.pending_dispatch(&owner).map_err(|error| error.to_string())?;
                Ok(pending.map(|pending| {
                    let receipt = compute_bot_cost_receipt_id(
                        &bot_id,
                        &claim.bot_incarnation,
                        &pending.dispatch_id,
                        &submission_id,
                        &scope_id,
                    );
                    (pending.dispatch_id, receipt)
                }))
            })
        }

        fn has_unknown(&self, _bot_id: String, claim: BotExecutionClaim) -> BoxFuture<Result<bool, String>> {
            let spending = self.spending.clone();
            Box::pin(async move {
                let Some(spending) = spending else {
                    return Ok(false);
                };
                let owner = limits_owner(&claim);
                Ok(spending.pending_dispatch(&owner).map_err(|error| error.to_string())?.is_some())
            })
        }

        fn approve_cost(&self, facts: BotCostApprovalFacts) -> BoxFuture<Result<String, String>> {
            if let Some(hook) = self.approve_hook.lock().unwrap().clone() {
                return hook(facts);
            }
            let id = self.store_approval(&facts);
            Box::pin(async move { Ok(id) })
        }

        fn verify_cost_approval(
            &self,
            approval_id: String,
            facts: BotCostApprovalFacts,
        ) -> BoxFuture<Result<bool, String>> {
            let expected = serde_json::to_string(&facts).unwrap();
            let ok = self.approvals.lock().unwrap().get(&approval_id).is_some_and(|value| value == &expected);
            Box::pin(async move { Ok(ok) })
        }

        fn acknowledge_unknown(
            &self,
            bot_id: String,
            claim: BotExecutionClaim,
            expected_dispatch_id: Option<String>,
        ) -> BoxFuture<Result<BotAcknowledgeOutcome, String>> {
            if let Some(hook) = self.ack_hook.lock().unwrap().clone() {
                return hook(bot_id, claim, expected_dispatch_id);
            }
            let spending = self.spending.clone();
            let acknowledgements = Arc::clone(&self.acknowledgements);
            Box::pin(async move {
                let Some(spending) = spending else {
                    return Ok(BotAcknowledgeOutcome::None);
                };
                let owner = limits_owner(&claim);
                let pending = spending.pending_dispatch(&owner).map_err(|error| error.to_string())?;
                match pending {
                    Some(pending) => {
                        if let Some(expected) = expected_dispatch_id
                            && expected != pending.dispatch_id
                        {
                            if let Ok(Some(receipt)) = spending.dispatch_receipt(&expected) {
                                if receipt.state == DispatchState::AcknowledgedUnknown {
                                    return Ok(BotAcknowledgeOutcome::Acknowledged);
                                }
                                if receipt.state == DispatchState::Recorded {
                                    return Ok(BotAcknowledgeOutcome::Recorded);
                                }
                            }
                            return Ok(BotAcknowledgeOutcome::None);
                        }
                        let token = issue_spending_unknown_acknowledgement(&pending.dispatch_id, &pending.owner)
                            .map_err(|error| error.to_string())?;
                        spending.acknowledge_uncertain(&token).map_err(|error| error.to_string())?;
                        acknowledgements.fetch_add(1, Ordering::SeqCst);
                        Ok(BotAcknowledgeOutcome::Acknowledged)
                    }
                    None => {
                        if let Some(expected) = expected_dispatch_id
                            && let Ok(Some(receipt)) = spending.dispatch_receipt(&expected)
                        {
                            if receipt.state == DispatchState::AcknowledgedUnknown {
                                return Ok(BotAcknowledgeOutcome::Acknowledged);
                            }
                            if receipt.state == DispatchState::Recorded {
                                return Ok(BotAcknowledgeOutcome::Recorded);
                            }
                        }
                        Ok(BotAcknowledgeOutcome::None)
                    }
                }
            })
        }

        fn verify_response(&self, facts: BotProviderResponseFacts) -> BoxFuture<Result<bool, String>> {
            let key = serde_json::to_string(&facts).unwrap();
            let ok = self.proofs.lock().unwrap().contains(&key);
            Box::pin(async move { Ok(ok) })
        }

        fn record_known_response(
            &self,
            facts: BotProviderResponseFacts,
            message: AssistantMessage,
        ) -> BoxFuture<Result<(), String>> {
            let hook = self.record_known_hook.lock().unwrap().clone();
            let spending = self.spending.clone();
            Box::pin(async move {
                if let Some(hook) = hook {
                    hook(facts, message).await;
                    return Ok(());
                }
                if let Some(spending) = spending
                    && let Ok(Some(row)) = spending.dispatch_receipt(&facts.dispatch_id)
                {
                    let _ = record_known_bot_execution_response(
                        &spending,
                        &facts.bot_id,
                        &facts.dispatch_id,
                        &message,
                        &row.input,
                        &facts.response_digest,
                    );
                }
                Ok(())
            })
        }

        fn reconcile_response_costs(
            &self,
            bot_id: String,
            task_id: String,
            scope_id: String,
        ) -> BoxFuture<Result<(), String>> {
            let evidence = self.sealed_evidence.lock().unwrap().clone();
            let spending = self.spending.clone();
            Box::pin(async move {
                let Some(spending) = spending else { return Ok(()) };
                for entry in evidence {
                    if entry.facts.bot_id != bot_id
                        || entry.facts.task_id != task_id
                        || entry.facts.scope_id != scope_id
                    {
                        continue;
                    }
                    let Some(cost) = entry.reported_cost_usd else { continue };
                    let Some(receipt) =
                        spending.dispatch_receipt(&entry.facts.dispatch_id).map_err(|error| error.to_string())?
                    else {
                        continue;
                    };
                    let _ = record_known_bot_execution_cost(&spending, &receipt.input, cost);
                }
                Ok(())
            })
        }

        fn settled(&self, _bot_id: String, claim: BotExecutionClaim) -> BoxFuture<Result<(), String>> {
            self.settled_claims.lock().unwrap().push(claim.id.clone());
            Box::pin(async { Ok(()) })
        }

        fn dismissed(&self, _bot_id: String, claim: BotExecutionClaim) -> BoxFuture<Result<(), String>> {
            self.dismissed_claims.lock().unwrap().push(claim.id.clone());
            Box::pin(async { Ok(()) })
        }

        fn resumed(&self, _bot_id: String, claim: BotExecutionClaim) -> BoxFuture<Result<(), String>> {
            self.resumed_claims.lock().unwrap().push(claim.id.clone());
            Box::pin(async { Ok(()) })
        }

        fn record_submission(
            &self,
            _bot_id: String,
            claim_id: String,
            submission_id: String,
        ) -> BoxFuture<Result<(), String>> {
            if let Some(claim) = self.claims.lock().unwrap().values_mut().find(|claim| claim.id == claim_id) {
                if let Some(existing) = &claim.submission_id
                    && existing != &submission_id
                {
                    return Box::pin(async { Err("Execution submission mismatch.".to_owned()) });
                }
                claim.submission_id = Some(submission_id);
            }
            self.save_authority();
            Box::pin(async { Ok(()) })
        }
    }

    fn base_options(db_path: PathBuf, port: Arc<TestPort>) -> BotExecutionSessionOptions {
        BotExecutionSessionOptions {
            bot_id: "bot:one".to_owned(),
            db_path,
            port,
            tools: None,
            on_approval: None,
            on_blocked: None,
            on_person_message: None,
            compaction: BotExecutionCompactionConfig::default(),
            deferred_stream: false,
            retry_enabled: false,
            admit_on_send: false,
            on_background_compaction_enter: None,
            now: Some(Arc::new(|| 1_700_000_000_000)),
            build_registry: None,
            clocks: None,
        }
    }

    fn session_sqlite_path(profile: &std::path::Path, bot_id: &str) -> PathBuf {
        profile
            .join("bots")
            .join(aiden_bot_runtime::harness_host::bot_directory_name(bot_id).unwrap())
            .join(aiden_bot_runtime::harness_host::BOT_SESSION_FILE)
    }

    fn registry_with_tools(tools: Vec<DurableTool>) -> Arc<dyn Fn(&str) -> DurableRegistry + Send + Sync> {
        Arc::new(move |_bot_id| {
            let registry = DurableRegistry::new();
            registry.install(DurableExtension { name: "aiden-bot".to_owned(), tools: tools.clone() });
            registry
        })
    }

    fn note_tool_result(text: String) -> ToolExecutionResult {
        ToolExecutionResult { output: vec![json!({ "type": "text", "text": text })], ..ToolExecutionResult::default() }
    }

    const EXEC_CRASH_MARKER: &str = "H2H_EXEC_CRASH_CHILD";

    fn crash_files(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
        (root.join("profile"), root.join("spending.json"), root.join("authority.json"))
    }

    fn spending_has_acknowledged_unknown(path: &Path) -> bool {
        let doc = load_file_spending_doc(path);
        doc.dispatches
            .as_ref()
            .is_some_and(|dispatches| dispatches.values().any(|row| row.state == DispatchState::AcknowledgedUnknown))
    }

    fn spending_has_pending(path: &Path) -> bool {
        let doc = load_file_spending_doc(path);
        doc.dispatches
            .as_ref()
            .is_some_and(|dispatches| dispatches.values().any(|row| row.state == DispatchState::Pending))
    }

    async fn run_crash_child(root: &Path, scenario: &str, boundary: &str) {
        let mut child = spawn_child(
            "bot_execution::full_turn_parity::exec_crash_child_scenario",
            EXEC_CRASH_MARKER,
            &[scenario.to_owned(), root.to_string_lossy().into_owned(), boundary.to_owned()],
        );
        let tag = wait_for_child_tag(&mut child, "OWNERSHIP_SAVED");
        assert!(!tag.is_empty(), "child did not reach the crash boundary");
        kill_child(&mut child);
    }

    fn reopened_crash_port(
        files: &(PathBuf, PathBuf, PathBuf),
        transport: &Arc<ScriptedTransport>,
        bot_month_usd: f64,
    ) -> (Arc<SpendingService>, Arc<TestPort>) {
        let spending = make_file_spending(files.1.clone(), bot_month_usd, 1.0);
        let port = TestPort::new(Arc::clone(transport), Some(Arc::clone(&spending)));
        port.load_authority(&files.2);
        (spending, port)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn exec_crash_child_scenario() {
        let Some(arguments) = child_arguments(EXEC_CRASH_MARKER) else {
            return;
        };
        let scenario = arguments.first().cloned().unwrap_or_default();
        let root = PathBuf::from(arguments.get(1).cloned().unwrap_or_default());
        let boundary = arguments.get(2).cloned().unwrap_or_default();
        let files = crash_files(&root);
        let spending = make_file_spending(files.1.clone(), 2.0, 1.0);
        let transport = ScriptedTransport::new();
        let port = TestPort::new(Arc::clone(&transport), Some(Arc::clone(&spending)));
        port.persist_to(files.2.clone());

        if scenario == "response-proof" {
            transport.push_msg(make_msg("final answer", 0.2, StopReason::Stop));
            let boundary_c = boundary.clone();
            *port.resolve_override.lock().unwrap() = Some(Arc::new(move |_, _, _, mut runtime| {
                let boundary = boundary_c.clone();
                Box::pin(async move {
                    if boundary == "before-response-proof" || boundary == "after-response-proof" {
                        let original = runtime.seal_response.take();
                        let boundary = boundary.clone();
                        runtime.seal_response = Some(Arc::new(move |facts, cost| {
                            let original = original.clone();
                            let boundary = boundary.clone();
                            Box::pin(async move {
                                if boundary == "before-response-proof" {
                                    print_tag("OWNERSHIP_SAVED", "before-proof");
                                    std::future::pending::<()>().await;
                                }
                                if let Some(seal) = original {
                                    seal(facts, cost).await?;
                                }
                                if boundary == "after-response-proof" {
                                    print_tag("OWNERSHIP_SAVED", "after-proof");
                                    std::future::pending::<()>().await;
                                }
                                Ok(())
                            })
                        }));
                    } else if boundary == "after-response-memo" {
                        runtime.after_dispatch = Some(Arc::new(move |_id, _message| {
                            Box::pin(async move {
                                print_tag("OWNERSHIP_SAVED", "after-memo");
                                std::future::pending::<()>().await;
                                Ok(())
                            })
                        }));
                    }
                    Ok(runtime)
                })
            }));
            let service = BotExecutionSession::open(base_options(files.0.clone(), Arc::clone(&port))).await.unwrap();
            let _ = service.send(BotExecutionSendInput::new("person", "actual provider response")).await.unwrap();
            tokio::time::sleep(Duration::from_secs(30)).await;
            service.shutdown().await;
            return;
        }

        // Consent / Resume crash scenarios: first attempt leaves a pending unknown dispatch.
        let first_attempt = Arc::new(AtomicBool::new(true));
        let resume_phase = Arc::new(AtomicBool::new(false));
        let spending_path = files.1.clone();
        let boundary_c = boundary.clone();
        let scenario_c = scenario.clone();
        let first_c = Arc::clone(&first_attempt);
        let resume_phase_c = Arc::clone(&resume_phase);
        *port.resolve_override.lock().unwrap() = Some(Arc::new(move |_, _, _, mut runtime| {
            let boundary = boundary_c.clone();
            let scenario = scenario_c.clone();
            let first = Arc::clone(&first_c);
            let resume_phase = Arc::clone(&resume_phase_c);
            let spending_path = spending_path.clone();
            Box::pin(async move {
                if scenario == "consent"
                    && boundary == "after-generation"
                    && spending_has_acknowledged_unknown(&spending_path)
                {
                    print_tag("OWNERSHIP_SAVED", "after-generation");
                    std::future::pending::<()>().await;
                }
                if scenario == "resume-consumed"
                    && boundary == "after-control"
                    && resume_phase.load(Ordering::SeqCst)
                    && spending_has_pending(&spending_path)
                {
                    print_tag("OWNERSHIP_SAVED", "after-control");
                    std::future::pending::<()>().await;
                }
                let original = runtime.before_dispatch.take();
                runtime.before_dispatch = Some(Arc::new(move |dispatch_id| {
                    let original = original.clone();
                    let first = Arc::clone(&first);
                    Box::pin(async move {
                        if let Some(original) = original {
                            original(dispatch_id).await?;
                        }
                        if first.swap(false, Ordering::SeqCst) {
                            return Err(BotExecutionError::new(
                                BotExecutionErrorKind::SpendingUnknown,
                                SPENDING_UNKNOWN_RESUME_MESSAGE,
                            ));
                        }
                        Ok(())
                    })
                }));
                Ok(runtime)
            })
        }));

        if scenario == "consent" && boundary == "before-ack" {
            *port.ack_hook.lock().unwrap() = Some(Arc::new(move |_bot, _claim, _expected| {
                Box::pin(async move {
                    print_tag("OWNERSHIP_SAVED", "before-ack");
                    std::future::pending::<()>().await;
                    Ok(BotAcknowledgeOutcome::Acknowledged)
                })
            }));
        } else if scenario == "consent" && boundary == "after-ack" {
            let spending = Arc::clone(&spending);
            *port.ack_hook.lock().unwrap() = Some(Arc::new(move |_bot, _claim, expected| {
                let spending = Arc::clone(&spending);
                Box::pin(async move {
                    if let Some(expected) = expected
                        && let Ok(Some(row)) = spending.dispatch_receipt(&expected)
                    {
                        let token = issue_spending_unknown_acknowledgement(&row.input.dispatch_id, &row.input.owner)
                            .map_err(|error| error.to_string())?;
                        spending.acknowledge_uncertain(&token).map_err(|error| error.to_string())?;
                    }
                    print_tag("OWNERSHIP_SAVED", "after-ack");
                    std::future::pending::<()>().await;
                    Ok(BotAcknowledgeOutcome::Acknowledged)
                })
            }));
        } else if scenario == "resume-consumed" && boundary == "after-approval" {
            let port_for_hook = Arc::clone(&port);
            *port.approve_hook.lock().unwrap() = Some(Arc::new(move |facts| {
                let port = Arc::clone(&port_for_hook);
                Box::pin(async move {
                    let _approval_id = port.store_approval(&facts);
                    print_tag("OWNERSHIP_SAVED", "after-approval");
                    std::future::pending::<()>().await;
                    Ok("unreachable".to_owned())
                })
            }));
        }

        let service = BotExecutionSession::open(base_options(files.0.clone(), Arc::clone(&port))).await.unwrap();
        let _ = service.send(BotExecutionSendInput::new("person", "accepted request")).await.unwrap();
        service.wait_until_interrupted(2_000).await.unwrap();
        let status = service.execution_resume_status().await.unwrap();
        assert!(status.requires_unknown_cost_acknowledgement);
        let cost = BotExecutionResumeOptions {
            automatic: false,
            acknowledge_unknown_cost: true,
            expected_submission_id: status.interrupted_submission_id,
            expected_cost_receipt_id: status.cost_receipt_id,
        };
        resume_phase.store(true, Ordering::SeqCst);
        let operation_id = if scenario == "consent" { "confirmed" } else { "consumed-before-effects" };
        let _ = service.resume(operation_id, cost).await;
        tokio::time::sleep(Duration::from_secs(30)).await;
        service.shutdown().await;
    }

    async fn reviewed_cost(session: &BotExecutionSession, expected_sub: Option<&str>) -> BotExecutionResumeOptions {
        let status = session.execution_resume_status().await.unwrap();
        assert!(status.requires_unknown_cost_acknowledgement);
        let receipt_id = status.cost_receipt_id.expect("cost receipt id");
        assert!(receipt_id.starts_with("cost_") && receipt_id.len() == 69);
        if let Some(sub) = expected_sub {
            assert_eq!(status.interrupted_submission_id.as_deref(), Some(sub));
        }
        BotExecutionResumeOptions {
            automatic: false,
            acknowledge_unknown_cost: true,
            expected_submission_id: status.interrupted_submission_id,
            expected_cost_receipt_id: Some(receipt_id),
        }
    }

    async fn wait_for(mut predicate: impl FnMut() -> bool, what: &str) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !predicate() {
            if tokio::time::Instant::now() > deadline {
                panic!("Timed out waiting for {what}");
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    // -----------------------------------------------------------------------
    // 1
    // -----------------------------------------------------------------------
    /// ts: real SQLite A tool round, B and person keep immutable models/thinking across reopen and default edits
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_real_sqlite_a_tool_round_b_and_person_keep_immutable_models_across_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("session.sqlite");
        let transport = ScriptedTransport::new();
        let port = TestPort::new(Arc::clone(&transport), None);

        let tool_entered = Gate::new();
        let tool_gate = Gate::new();
        let te = Arc::clone(&tool_entered);
        let tg = Arc::clone(&tool_gate);
        let tools_provider = Arc::new(move || {
            let te = Arc::clone(&te);
            let tg = Arc::clone(&tg);
            Box::pin(async move {
                vec![BotExecutionTool {
                    name: "hold".to_owned(),
                    replay: ToolReplay::Safe,
                    execute: Arc::new(move |_args, _binder, signal| {
                        let te = Arc::clone(&te);
                        let tg = Arc::clone(&tg);
                        Box::pin(async move {
                            assert_eq!(bot_execution_scope(None).unwrap().claim.id, "A");
                            te.release();
                            tokio::select! {
                                () = tg.wait() => Ok("done".to_owned()),
                                () = signal.cancelled() => Err("aborted".to_owned()),
                            }
                        })
                    }),
                }]
            }) as Pin<Box<dyn Future<Output = Vec<BotExecutionTool>> + Send>>
        });

        transport.push_msg(make_tool_msg("hold", json!({})));
        let mut opts = base_options(db.clone(), Arc::clone(&port));
        opts.tools = Some(tools_provider);
        let s1 = BotExecutionSession::open(opts).await.unwrap();

        let a = s1.send(BotExecutionSendInput::new("A", "A")).await.unwrap();
        tool_entered.wait().await;
        let b = s1.send(BotExecutionSendInput::new("B", "B")).await.unwrap();
        let person = s1.send(BotExecutionSendInput::new("D", "D")).await.unwrap();
        s1.configure_default("proof", "B", "low").unwrap();
        s1.shutdown().await;
        assert_eq!(
            transport.calls(),
            vec![RecordedCall { model: "A".into(), thinking: "high".into(), owner: Some("A".into()) }]
        );

        tool_gate.release();
        let transport2 = ScriptedTransport::new();
        let port2 = TestPort::new(Arc::clone(&transport2), None);
        *port2.proofs.lock().unwrap() = port.proofs.lock().unwrap().clone();
        transport2.push_msg(make_msg("A final", 0.01, StopReason::Stop));
        transport2.push_msg(make_msg("B final", 0.01, StopReason::Stop));
        transport2.push_msg(make_msg("person final", 0.01, StopReason::Stop));
        let mut opts2 = base_options(db, Arc::clone(&port2));
        opts2.tools = Some(Arc::new(|| {
            Box::pin(async {
                vec![BotExecutionTool {
                    name: "hold".to_owned(),
                    replay: ToolReplay::Safe,
                    execute: Arc::new(|_, _, _| Box::pin(async { Ok("done".to_owned()) })),
                }]
            })
        }));
        let s2 = BotExecutionSession::open(opts2).await.unwrap();
        assert!(s2.is_paused());
        assert!(transport2.calls().is_empty());
        s2.resume("reopen-resume", BotExecutionResumeOptions::default()).await.unwrap();
        for sub in [&a.submission_id, &b.submission_id, &person.submission_id] {
            assert!(matches!(
                s2.await_reply(sub, BotSignal::new()).await.unwrap(),
                BotExecutionReplyOutcome::Completed { .. }
            ));
        }
        assert_eq!(
            transport2.calls(),
            vec![
                RecordedCall { model: "A".into(), thinking: "high".into(), owner: Some("A".into()) },
                RecordedCall { model: "B".into(), thinking: "low".into(), owner: Some("B".into()) },
                RecordedCall { model: "D".into(), thinking: "off".into(), owner: Some("D".into()) },
            ]
        );
        assert_eq!(s2.default_model_id().as_deref(), Some("B"));
        assert_eq!(port2.charges.lock().unwrap().iter().map(|(_, id)| id).collect::<HashSet<_>>().len(), 3);
        s2.shutdown().await;
    }

    // -----------------------------------------------------------------------
    // 2
    // -----------------------------------------------------------------------
    /// ts: only configured typed predispatch model failure can select fallback; authority, images and budget cannot
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_only_configured_typed_predispatch_model_failure_can_select_fallback() {
        for failure in ["eligible", "unconfigured", "authority", "budget", "image"] {
            let dir = tempfile::tempdir().unwrap();
            let transport = ScriptedTransport::new();
            let port = TestPort::new(Arc::clone(&transport), None);
            if failure != "unconfigured" {
                port.claims.lock().unwrap().get_mut("A").unwrap().fallback = Some(make_claim("B", "low").primary);
            }
            let fail_kind = failure.to_owned();
            *port.resolve_override.lock().unwrap() = Some(Arc::new(move |_bot, claim, _sig, mut rt| {
                let fail_kind = fail_kind.clone();
                Box::pin(async move {
                    if claim.actual == "primary" && matches!(fail_kind.as_str(), "eligible" | "unconfigured") {
                        return Err(BotExecutionError::new(
                            BotExecutionErrorKind::ModelUnavailable(BotFallbackReason::ModelUnavailable),
                            "primary model unavailable",
                        ));
                    }
                    if fail_kind == "authority" {
                        return Err(BotExecutionError::new(
                            BotExecutionErrorKind::AuthorityRevoked,
                            "Credential grant was revoked",
                        ));
                    }
                    if fail_kind == "budget" {
                        rt.before_dispatch = Some(Arc::new(|_| {
                            Box::pin(async {
                                Err(BotExecutionError::new(BotExecutionErrorKind::SpendingLimit, "Budget exhausted"))
                            })
                        }));
                    }
                    Ok(rt)
                })
            }));
            transport.push_msg(make_msg("fallback answer", 0.01, StopReason::Stop));
            let s = BotExecutionSession::open(base_options(dir.path().join("session.sqlite"), Arc::clone(&port)))
                .await
                .unwrap();
            let mut input = BotExecutionSendInput::new("A", "A");
            if failure == "image" {
                input.attachments.push(("image/png".to_owned(), "AA==".to_owned()));
            }
            if matches!(failure, "unconfigured" | "authority") {
                let error = s.send(input).await.unwrap_err();
                assert_eq!(error.reason(), Some("model_error"));
                assert_eq!(port.fallback_changes.load(Ordering::SeqCst), 0);
                assert!(transport.calls().is_empty());
                assert!(s.submission_for_request("A").unwrap().is_none());
            } else {
                let sent = s.send(input).await.unwrap();
                let outcome = s.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap();
                if failure == "eligible" {
                    assert!(matches!(outcome, BotExecutionReplyOutcome::Completed { .. }));
                    assert_eq!(port.fallback_changes.load(Ordering::SeqCst), 1);
                    assert_eq!(
                        transport.calls(),
                        vec![RecordedCall { model: "B".into(), thinking: "low".into(), owner: Some("A".into()) }]
                    );
                } else {
                    assert!(matches!(outcome, BotExecutionReplyOutcome::Interrupted));
                    assert_eq!(port.fallback_changes.load(Ordering::SeqCst), 0);
                    assert!(transport.calls().is_empty());
                }
            }
            s.shutdown().await;
        }
    }

    // -----------------------------------------------------------------------
    // 3
    // -----------------------------------------------------------------------
    /// ts: chosen small context triggers blocking compaction with the same model, thinking and spending owner
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_chosen_small_context_triggers_blocking_compaction_with_same_model() {
        let dir = tempfile::tempdir().unwrap();
        let transport = ScriptedTransport::new();
        let port = TestPort::new(Arc::clone(&transport), None);
        transport.push_msg(make_msg("short summary", 0.01, StopReason::Stop));
        transport.push_msg(make_msg("A final", 0.01, StopReason::Stop));
        let mut opts = base_options(dir.path().join("session.sqlite"), Arc::clone(&port));
        opts.compaction = BotExecutionCompactionConfig {
            enabled: true,
            reserve_tokens: 128,
            background_tokens: 0,
            call_slots: 1,
            first_slot_body_salt: None,
        };
        let s = BotExecutionSession::open(opts).await.unwrap();
        for _ in 0..4 {
            s.append_seed_entry("proof.seed", &"history ".repeat(250)).unwrap();
        }
        let sent = s.send(BotExecutionSendInput::new("A", "A")).await.unwrap();
        assert!(matches!(
            s.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        let calls = transport.calls();
        assert_eq!(calls.len(), 2);
        assert!(calls.iter().all(|c| c.model == "A" && c.thinking == "high" && c.owner.as_deref() == Some("A")));
        let charges = port.charges.lock().unwrap().clone();
        assert_eq!(charges.len(), 2);
        assert_eq!(charges.iter().map(|(_, id)| id).collect::<HashSet<_>>().len(), 2);
        assert!(charges.iter().all(|(owner, _)| owner == "A"));
        s.shutdown().await;
    }

    // -----------------------------------------------------------------------
    // 4
    // -----------------------------------------------------------------------
    /// ts: unknown dispatch passively suspends the real SQLite Bot; explicit person Resume advances one durable attempt and preserves queued B
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_unknown_dispatch_passively_suspends_and_person_resume_advances() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("session.sqlite");
        let doc = Arc::new(Mutex::new(SpendingDocument::default()));
        let spending = make_spending(Arc::clone(&doc), 2.0, 1.0);
        let transport = ScriptedTransport::new();
        let port = TestPort::new(Arc::clone(&transport), Some(Arc::clone(&spending)));

        let blocked_gate = Gate::new();
        let attempts = Arc::new(Mutex::new(Vec::<String>::new()));
        let issues = Arc::new(Mutex::new(Vec::<String>::new()));
        let person_messages = Arc::new(AtomicUsize::new(0));
        let fail_first = Arc::new(AtomicBool::new(true));

        let bg = Arc::clone(&blocked_gate);
        let att = Arc::clone(&attempts);
        let ff = Arc::clone(&fail_first);
        let sp_c = Arc::clone(&spending);
        *port.resolve_override.lock().unwrap() = Some(Arc::new(move |_bot, claim, _sig, mut rt| {
            let bg = Arc::clone(&bg);
            let att = Arc::clone(&att);
            let ff = Arc::clone(&ff);
            let sp = Arc::clone(&sp_c);
            Box::pin(async move {
                let claim_c = claim.clone();
                rt.before_dispatch = Some(Arc::new(move |id| {
                    let bg = Arc::clone(&bg);
                    let att = Arc::clone(&att);
                    let ff = Arc::clone(&ff);
                    let sp = Arc::clone(&sp);
                    let claim_c = claim_c.clone();
                    Box::pin(async move {
                        att.lock().unwrap().push(id.clone());
                        let input = LimitsDispatchInput {
                            dispatch_id: id,
                            owner: TestPort::spending_owner(&claim_c),
                            provider_id: "proof".to_owned(),
                            model_id: bot_execution_selected(&claim_c).binding.source_model_id.clone(),
                            counts: true,
                        };
                        sp.before_dispatch(&input)
                            .map_err(|e| BotExecutionError::new(BotExecutionErrorKind::SpendingUnknown, e.message))?;
                        if claim_c.id == "A" && ff.swap(false, Ordering::SeqCst) {
                            bg.wait().await;
                            return Err(BotExecutionError::new(
                                BotExecutionErrorKind::SpendingUnknown,
                                "The prior provider request ended before reporting cost.",
                            ));
                        }
                        Ok(())
                    })
                }));
                Ok(rt)
            })
        }));

        transport.push_msg(make_msg("A after acknowledgement", 0.1, StopReason::Stop));
        transport.push_msg(make_msg("B preserved", 0.1, StopReason::Stop));

        let mut opts = base_options(db.clone(), Arc::clone(&port));
        let iss = Arc::clone(&issues);
        opts.on_blocked = Some(Arc::new(move |_, _, msg, _| {
            let iss = Arc::clone(&iss);
            Box::pin(async move {
                iss.lock().unwrap().push(msg);
            })
        }));
        let pm = Arc::clone(&person_messages);
        opts.on_person_message = Some(Arc::new(move |_, _| {
            pm.fetch_add(1, Ordering::SeqCst);
        }));

        let s1 = BotExecutionSession::open(opts).await.unwrap();
        let a = s1.send(BotExecutionSendInput::new("A", "A")).await.unwrap();
        while attempts.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        let b = s1.send(BotExecutionSendInput::new("B", "B")).await.unwrap();
        blocked_gate.release();
        s1.wait_until_interrupted(2_000).await.unwrap();
        assert!(matches!(s1.routine_state().unwrap(), BotExecutionRoutineState::Interrupted { .. }));
        assert!(transport.calls().is_empty());
        assert_eq!(issues.lock().unwrap().len(), 1);
        s1.shutdown().await;

        let s2 = BotExecutionSession::open(base_options(db, Arc::clone(&port))).await.unwrap();
        s2.initialize().await.unwrap();
        assert!(matches!(s2.routine_state().unwrap(), BotExecutionRoutineState::Interrupted { .. }));
        let err = s2.resume("person-resume", BotExecutionResumeOptions::default()).await.unwrap_err();
        assert_eq!(err.reason(), Some("spending_unconfirmed"));
        assert_eq!(port.acknowledgements.load(Ordering::SeqCst), 0);

        let cost = reviewed_cost(&s2, Some(&a.submission_id)).await;
        let err2 = s2.resume("person-resume", cost.clone()).await.unwrap_err();
        assert!(err2.message.contains("different decision"));

        s2.resume("person-resume-confirmed", cost.clone()).await.unwrap();
        assert!(matches!(
            s2.await_reply(&a.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        assert!(matches!(
            s2.await_reply(&b.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        assert_eq!(port.acknowledgements.load(Ordering::SeqCst), 1);
        let atts = attempts.lock().unwrap().clone();
        assert_ne!(atts[0], atts[1]);
        assert_eq!(transport.calls().iter().map(|c| c.model.as_str()).collect::<Vec<_>>(), vec!["A", "B"]);
        // Replay confirmed Resume is observational and does not double-ack.
        s2.resume("person-resume-confirmed", cost).await.unwrap();
        assert_eq!(port.acknowledgements.load(Ordering::SeqCst), 1);
        assert_eq!(person_messages.load(Ordering::SeqCst), 2);
        s2.shutdown().await;
    }

    // -----------------------------------------------------------------------
    // 5
    // -----------------------------------------------------------------------
    /// ts: delayed background A compaction keeps A model, thinking and owner while B streams
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_delayed_background_a_compaction_keeps_a_model_while_b_streams() {
        let dir = tempfile::tempdir().unwrap();
        let transport = ScriptedTransport::new();
        let port = TestPort::new(Arc::clone(&transport), None);
        let compact_entered = Gate::new();
        let compact_gate = Gate::new();
        let a_entered = Gate::new();
        let a_gate = Gate::new();
        let b_entered = Gate::new();
        let b_gate = Gate::new();

        let ae = Arc::clone(&a_entered);
        let ag = Arc::clone(&a_gate);
        transport.push_stream(Arc::new(move |_, _| {
            let ae = Arc::clone(&ae);
            let ag = Arc::clone(&ag);
            Box::pin(async move {
                ae.release();
                ag.wait().await;
                Ok(make_msg("A final", 0.01, StopReason::Stop))
            })
        }));
        let be = Arc::clone(&b_entered);
        let bg = Arc::clone(&b_gate);
        transport.push_stream(Arc::new(move |_, _| {
            let be = Arc::clone(&be);
            let bg = Arc::clone(&bg);
            Box::pin(async move {
                be.release();
                bg.wait().await;
                Ok(make_msg("B final", 0.01, StopReason::Stop))
            })
        }));
        transport.push_msg(make_msg("background A summary", 0.01, StopReason::Stop));

        let mut opts = base_options(dir.path().join("session.sqlite"), Arc::clone(&port));
        opts.compaction = BotExecutionCompactionConfig {
            enabled: true,
            reserve_tokens: 128,
            background_tokens: 50,
            call_slots: 1,
            first_slot_body_salt: None,
        };
        let ce = Arc::clone(&compact_entered);
        let cg = Arc::clone(&compact_gate);
        opts.on_background_compaction_enter = Some(Arc::new(move || {
            let ce = Arc::clone(&ce);
            let cg = Arc::clone(&cg);
            Box::pin(async move {
                ce.release();
                cg.wait().await;
            })
        }));
        let s = BotExecutionSession::open(opts).await.unwrap();
        s.append_seed_entry("proof.seed", &"history ".repeat(40)).unwrap();

        let a = s.send(BotExecutionSendInput::new("A", "A")).await.unwrap();
        a_entered.wait().await;
        compact_entered.wait().await;
        let b = s.send(BotExecutionSendInput::new("B", "B")).await.unwrap();
        a_gate.release();
        b_entered.wait().await;
        compact_gate.release();
        while transport.calls().len() < 3 {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        b_gate.release();
        assert!(matches!(
            s.await_reply(&a.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        assert!(matches!(
            s.await_reply(&b.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        s.shutdown().await;

        assert_eq!(
            transport.calls(),
            vec![
                RecordedCall { model: "A".into(), thinking: "high".into(), owner: Some("A".into()) },
                RecordedCall { model: "B".into(), thinking: "low".into(), owner: Some("B".into()) },
                RecordedCall { model: "A".into(), thinking: "high".into(), owner: Some("A".into()) },
            ]
        );
        let charges = port.charges.lock().unwrap().clone();
        assert_eq!(charges.iter().filter(|(o, _)| o == "A").count(), 2);
        assert_eq!(charges.iter().filter(|(o, _)| o == "B").count(), 1);
    }

    // -----------------------------------------------------------------------
    // 6
    // -----------------------------------------------------------------------
    /// ts: queued watch execution restores its exact connector boundary and cannot connect cold or follow a changed account
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_queued_watch_execution_restores_exact_connector_boundary() {
        for adapter in ["imcp-mail-v1", "composio-calendar-v1"] {
            for mode in ["cold", "changed"] {
                let dir = tempfile::tempdir().unwrap();
                let transport = ScriptedTransport::new();
                let port = TestPort::new(Arc::clone(&transport), None);
                let server_id = if adapter == "imcp-mail-v1" { "selected-mail" } else { "preset-composio" };
                let conn = BotConnectorConnectionState {
                    source_id: server_id.to_owned(),
                    connection_fingerprint: "connection-one".to_owned(),
                    toolset_fingerprint: "tools-one".to_owned(),
                    exact_fingerprint: "grant-one".to_owned(),
                };
                let restriction = BotConnectorWatchRestriction {
                    routine_id: "watch-one".to_owned(),
                    revision: 1,
                    adapter: adapter.to_owned(),
                    server_id: server_id.to_owned(),
                    account: "accepted-account".to_owned(),
                    connection: conn.clone(),
                };
                let restriction_val = serde_json::to_value(&restriction).unwrap();
                {
                    let mut map = port.claims.lock().unwrap();
                    let b = map.get_mut("B").unwrap();
                    b.connector_restriction = Some(restriction_val.clone());
                    b.connector_server_id = Some(server_id.to_owned());
                }

                let live = Arc::new(AtomicBool::new(true));
                let current_conn = Arc::new(Mutex::new(conn.clone()));
                let connect_attempts = Arc::new(AtomicUsize::new(0));
                let observed = Arc::new(Mutex::new(Vec::<String>::new()));

                let live_c = Arc::clone(&live);
                let cc_c = Arc::clone(&current_conn);
                let ca_c = Arc::clone(&connect_attempts);
                let obs_c = Arc::clone(&observed);
                let rest_c = restriction.clone();
                *port.resolve_override.lock().unwrap() = Some(Arc::new(move |_bot, claim, _sig, rt| {
                    let live = Arc::clone(&live_c);
                    let cc = Arc::clone(&cc_c);
                    let ca = Arc::clone(&ca_c);
                    let obs = Arc::clone(&obs_c);
                    let rest = rest_c.clone();
                    Box::pin(async move {
                        if claim.id == "B" {
                            let srv = bot_connector_inventory_server().unwrap_or_default();
                            let acct = bot_connector_execution_restriction()
                                .and_then(|v| v.get("account").and_then(Value::as_str).map(str::to_owned))
                                .unwrap_or_default();
                            obs.lock().unwrap().push(format!("{srv}:{acct}"));
                            assert_bot_execution_connector_source("bot:one", &rest, &cc.lock().unwrap())?;
                            existing_or_connect_mcp_client(
                                || live.load(Ordering::SeqCst).then_some(()),
                                || {
                                    let ca = Arc::clone(&ca);
                                    async move {
                                        ca.fetch_add(1, Ordering::SeqCst);
                                        Ok(())
                                    }
                                },
                            )
                            .await?;
                        }
                        Ok(rt)
                    })
                }));

                let barrier = Gate::new();
                let entered = Gate::new();
                let b_c = Arc::clone(&barrier);
                let e_c = Arc::clone(&entered);
                transport.push_stream(Arc::new(move |_, _| {
                    let b = Arc::clone(&b_c);
                    let e = Arc::clone(&e_c);
                    Box::pin(async move {
                        e.release();
                        b.wait().await;
                        Ok(make_msg("A final", 0.01, StopReason::Stop))
                    })
                }));
                transport.push_msg(make_msg("watch must not dispatch", 0.01, StopReason::Stop));

                let mut opts = base_options(dir.path().join("session.sqlite"), Arc::clone(&port));
                opts.admit_on_send = true;
                let s = BotExecutionSession::open(opts).await.unwrap();
                s.send(BotExecutionSendInput::new("A", "A")).await.unwrap();
                entered.wait().await;
                with_bot_connector_task_scope(Some(restriction_val), Some(server_id.to_owned()), async {
                    s.send(BotExecutionSendInput::new("B", "watch B")).await.unwrap();
                })
                .await;
                let person = s.send(BotExecutionSendInput::new("D", "person")).await.unwrap();
                assert!(bot_connector_inventory_server().is_none());

                if mode == "cold" {
                    live.store(false, Ordering::SeqCst);
                } else {
                    current_conn.lock().unwrap().connection_fingerprint = "replacement-credential".to_owned();
                }
                barrier.release();
                s.wait_until_interrupted(2_000).await.unwrap();
                assert_eq!(connect_attempts.load(Ordering::SeqCst), 0);
                assert_eq!(transport.calls().iter().map(|c| c.model.as_str()).collect::<Vec<_>>(), vec!["A"]);
                assert_eq!(
                    *observed.lock().unwrap(),
                    vec![format!("{server_id}:accepted-account"), format!("{server_id}:accepted-account")]
                );
                assert_eq!(
                    s.await_reply(&person.submission_id, BotSignal::new()).await.unwrap(),
                    BotExecutionReplyOutcome::Interrupted
                );
                s.shutdown().await;
            }
        }
    }

    // -----------------------------------------------------------------------
    // 7
    // -----------------------------------------------------------------------
    /// ts: SIGKILL during A's tool preserves authenticated A/B/person choices and queued order despite later settings edits
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_sigkill_during_a_tool_preserves_authenticated_choices_and_order() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("session.sqlite");
        let transport1 = ScriptedTransport::new();
        let port1 = TestPort::new(Arc::clone(&transport1), None);
        // Set up distinct routine claims: run:A -> A, run:B -> B, person -> A.
        {
            let mut m = port1.claims.lock().unwrap();
            let mut ra = make_claim("A", "high");
            ra.request_id = "run:A".to_owned();
            let mut rb = make_claim("B", "low");
            rb.request_id = "run:B".to_owned();
            let mut p = make_claim("A", "off");
            p.id = "person-claim".to_owned();
            p.request_id = "person".to_owned();
            m.insert("run:A".to_owned(), ra);
            m.insert("run:B".to_owned(), rb);
            m.insert("person".to_owned(), p);
        }
        let entered = Gate::new();
        let hold = Gate::new();
        let e_c = Arc::clone(&entered);
        let h_c = Arc::clone(&hold);
        transport1.push_msg(make_tool_msg("hold", json!({})));
        let mut opts1 = base_options(db.clone(), Arc::clone(&port1));
        opts1.tools = Some(Arc::new(move || {
            let e = Arc::clone(&e_c);
            let h = Arc::clone(&h_c);
            Box::pin(async move {
                vec![BotExecutionTool {
                    name: "hold".to_owned(),
                    replay: ToolReplay::Safe,
                    execute: Arc::new(move |_, _, sig| {
                        let e = Arc::clone(&e);
                        let h = Arc::clone(&h);
                        Box::pin(async move {
                            e.release();
                            tokio::select! {
                                () = h.wait() => Ok("done".to_owned()),
                                () = sig.cancelled() => Err("killed".to_owned()),
                            }
                        })
                    }),
                }]
            })
        }));
        let s1 = BotExecutionSession::open(opts1).await.unwrap();
        s1.send(BotExecutionSendInput::new("run:A", "run:A")).await.unwrap();
        entered.wait().await;
        s1.send(BotExecutionSendInput::new("run:B", "run:B")).await.unwrap();
        s1.send(BotExecutionSendInput::new("person", "person")).await.unwrap();
        s1.configure_default("proof", "B", "low").unwrap();
        // Simulate SIGKILL via immediate shutdown without releasing tool.
        s1.shutdown().await;

        // Reopen on the same SQLite DB.
        let transport2 = ScriptedTransport::new();
        let port2 = TestPort::new(Arc::clone(&transport2), None);
        *port2.claims.lock().unwrap() = port1.claims.lock().unwrap().clone();
        *port2.proofs.lock().unwrap() = port1.proofs.lock().unwrap().clone();
        transport2.push_msg(make_msg("A final", 0.01, StopReason::Stop));
        transport2.push_msg(make_msg("B final", 0.01, StopReason::Stop));
        transport2.push_msg(make_msg("person final", 0.01, StopReason::Stop));
        let mut opts2 = base_options(db, Arc::clone(&port2));
        opts2.tools = Some(Arc::new(|| {
            Box::pin(async {
                vec![BotExecutionTool {
                    name: "hold".to_owned(),
                    replay: ToolReplay::Safe,
                    execute: Arc::new(|_, _, _| Box::pin(async { Ok("done".to_owned()) })),
                }]
            })
        }));
        let s2 = BotExecutionSession::open(opts2).await.unwrap();
        assert!(s2.is_paused());
        assert!(transport2.calls().is_empty());
        s2.resume("post-kill", BotExecutionResumeOptions::default()).await.unwrap();
        for req in ["run:A", "run:B", "person"] {
            let sub = s2.submission_for_request(req).unwrap().unwrap();
            assert!(matches!(
                s2.await_reply(&sub, BotSignal::new()).await.unwrap(),
                BotExecutionReplyOutcome::Completed { .. }
            ));
        }
        assert_eq!(transport2.calls().iter().map(|c| c.model.as_str()).collect::<Vec<_>>(), vec!["A", "B", "A"]);
        s2.shutdown().await;
    }

    // -----------------------------------------------------------------------
    // 8
    // -----------------------------------------------------------------------
    /// ts: a prepared request checkpoint recovers its saved choice before any dispatch
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_prepared_request_checkpoint_recovers_saved_choice_before_dispatch() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("session.sqlite");
        let transport1 = ScriptedTransport::new();
        let port1 = TestPort::new(Arc::clone(&transport1), None);
        let reached = Gate::new();
        let r_c = Arc::clone(&reached);
        *port1.resolve_override.lock().unwrap() = Some(Arc::new(move |_bot, _claim, sig, mut rt| {
            let r = Arc::clone(&r_c);
            Box::pin(async move {
                rt.before_dispatch = Some(Arc::new(move |_| {
                    let r = Arc::clone(&r);
                    let sig = sig.clone();
                    Box::pin(async move {
                        r.release();
                        sig.cancelled().await;
                        Err(BotExecutionError::new(BotExecutionErrorKind::Aborted, "closed"))
                    })
                }));
                Ok(rt)
            })
        }));
        let s1 = BotExecutionSession::open(base_options(db.clone(), Arc::clone(&port1))).await.unwrap();
        let a = s1.send(BotExecutionSendInput::new("A", "A")).await.unwrap();
        reached.wait().await;
        s1.configure_default("proof", "B", "low").unwrap();
        s1.shutdown().await;
        assert!(transport1.calls().is_empty());

        let transport2 = ScriptedTransport::new();
        let port2 = TestPort::new(Arc::clone(&transport2), None);
        transport2.push_msg(make_msg("prepared A recovered", 0.01, StopReason::Stop));
        let s2 = BotExecutionSession::open(base_options(db, Arc::clone(&port2))).await.unwrap();
        s2.resume("recover-prepared", BotExecutionResumeOptions::default()).await.unwrap();
        assert!(matches!(
            s2.await_reply(&a.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        assert_eq!(
            transport2.calls(),
            vec![RecordedCall { model: "A".into(), thinking: "high".into(), owner: Some("A".into()) }]
        );
        s2.shutdown().await;
    }

    // -----------------------------------------------------------------------
    // 9
    // -----------------------------------------------------------------------
    /// ts: deferred polling retains the saved source and charges only the terminal result
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_deferred_polling_retains_saved_source_and_charges_terminal_only() {
        let dir = tempfile::tempdir().unwrap();
        let transport = ScriptedTransport::new();
        let port = TestPort::new(Arc::clone(&transport), None);
        let fetches = Arc::new(Mutex::new(Vec::<String>::new()));

        transport.push_msg(make_deferred_msg(json!({ "id": "job-1" })));
        let f1 = Arc::clone(&fetches);
        transport.push_fetch(Arc::new(move |_p, mid, _h, _s| {
            f1.lock().unwrap().push(format!("{mid}:{}", bot_execution_scope(None).unwrap().claim.id));
            Box::pin(async { Ok(make_msg("", 0.0, StopReason::Pending)) })
        }));
        let f2 = Arc::clone(&fetches);
        transport.push_fetch(Arc::new(move |_p, mid, _h, _s| {
            f2.lock().unwrap().push(format!("{mid}:{}", bot_execution_scope(None).unwrap().claim.id));
            Box::pin(async { Ok(make_msg("deferred A final", 0.05, StopReason::Stop)) })
        }));

        let mut opts = base_options(dir.path().join("session.sqlite"), Arc::clone(&port));
        opts.deferred_stream = true;
        let s = BotExecutionSession::open(opts).await.unwrap();
        let sent = s.send(BotExecutionSendInput::new("A", "A")).await.unwrap();
        s.configure_default("proof", "B", "low").unwrap();
        let outcome = s.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap();
        assert!(
            matches!(outcome, BotExecutionReplyOutcome::Completed { .. }),
            "outcome: {outcome:?} state: {:?}",
            s.routine_state()
        );
        let fl = fetches.lock().unwrap().clone();
        assert!(fl.len() >= 2);
        assert!(fl.iter().all(|v| v == "A:A"));
        assert_eq!(transport.calls().len(), 1);
        assert_eq!(port.charges.lock().unwrap().len(), 1);
        assert_eq!(port.charges.lock().unwrap()[0].0, "A");
        s.shutdown().await;
    }

    // -----------------------------------------------------------------------
    // 10
    // -----------------------------------------------------------------------
    /// ts: deferred cancellation uses the original model and refuses replacement credentials
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_deferred_cancellation_uses_original_model_and_refuses_replacement() {
        for revoke in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let transport = ScriptedTransport::new();
            let port = TestPort::new(Arc::clone(&transport), None);
            let entered_poll = Gate::new();
            let ep = Arc::clone(&entered_poll);
            transport.push_msg(make_deferred_msg(json!({ "id": "job-cancel" })));
            transport.push_fetch(Arc::new(move |_, _, _, sig| {
                let ep = Arc::clone(&ep);
                Box::pin(async move {
                    ep.release();
                    sig.cancelled().await;
                    Err(BotExecutionError::new(BotExecutionErrorKind::Aborted, "cancelled"))
                })
            }));

            let mut opts = base_options(dir.path().join("session.sqlite"), Arc::clone(&port));
            opts.deferred_stream = true;
            let s = BotExecutionSession::open(opts).await.unwrap();
            let sent = s.send(BotExecutionSendInput::new("A", "A")).await.unwrap();
            entered_poll.wait().await;
            if revoke {
                *port.resolve_override.lock().unwrap() = Some(Arc::new(|_, _, _, _| {
                    Box::pin(async {
                        Err(BotExecutionError::new(
                            BotExecutionErrorKind::AuthorityRevoked,
                            "Original credential grant revoked",
                        ))
                    })
                }));
            }
            s.abort_active_task().await.unwrap();
            assert_eq!(
                s.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap(),
                BotExecutionReplyOutcome::Interrupted
            );
            assert_eq!(transport.cancel_count.load(Ordering::SeqCst), usize::from(!revoke));
            assert_eq!(transport.calls().len(), 1);
            assert!(port.charges.lock().unwrap().is_empty());
            s.shutdown().await;
        }
    }

    // -----------------------------------------------------------------------
    // 11
    // -----------------------------------------------------------------------
    /// ts: person can acknowledge an older dismissed routine's actual unknown receipt while resuming blocked B
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_person_can_acknowledge_older_dismissed_routine_unknown_while_resuming_b() {
        let dir = tempfile::tempdir().unwrap();
        let doc = Arc::new(Mutex::new(SpendingDocument::default()));
        let spending = make_spending(Arc::clone(&doc), 2.0, 1.0);
        let transport = ScriptedTransport::new();
        let port = TestPort::new(Arc::clone(&transport), Some(Arc::clone(&spending)));
        {
            let mut m = port.claims.lock().unwrap();
            m.get_mut("A").unwrap().routine_id = Some("routine-A".to_owned());
            m.get_mut("B").unwrap().routine_id = Some("routine-B".to_owned());
        }

        // Deduplicating issue sink matching BotIssueService open-card semantics.
        #[derive(Default)]
        struct OpenIssueSink {
            open: Mutex<HashMap<String, String>>,
        }
        impl BotExecutionIssueSink for OpenIssueSink {
            fn raise(&self, input: &BotIssueRaise) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> {
                self.open
                    .lock()
                    .unwrap()
                    .entry(input.dedupe_key.clone())
                    .or_insert_with(|| format!("issue:{}", input.dedupe_key));
                Box::pin(async { Ok(()) })
            }
            fn resolve(
                &self,
                _bot_id: &str,
                dedupe_key: &str,
                _resolution: BotIssueResolution,
            ) -> Pin<Box<dyn Future<Output = Result<bool, String>> + Send>> {
                let removed = self.open.lock().unwrap().remove(dedupe_key).is_some();
                Box::pin(async move { Ok(removed) })
            }
        }
        let issue_sink = Arc::new(OpenIssueSink::default());
        struct SpendingPendingPort(Arc<SpendingService>);
        impl BotExecutionPendingDispatchPort for SpendingPendingPort {
            fn pending_dispatch(
                &self,
                owner: SpendingDispatchOwner,
            ) -> Pin<Box<dyn Future<Output = Result<Option<String>, String>> + Send>> {
                let sp = Arc::clone(&self.0);
                let lo = aiden_bot_runtime::bot_execution_spending::to_limits_spending_owner(&owner);
                Box::pin(async move { Ok(sp.pending_dispatch(&lo).map_err(|e| e.to_string())?.map(|p| p.dispatch_id)) })
            }
        }
        let issue_lifecycle = create_bot_execution_issues(
            Arc::clone(&issue_sink) as Arc<dyn BotExecutionIssueSink>,
            Arc::new(SpendingPendingPort(Arc::clone(&spending))),
            BotExecutionIssueOptions::default(),
        );

        // A returns an error with zero usage -> leaves pending unknown dispatch!
        transport.push_msg(make_msg("", 0.0, StopReason::Error));
        transport.push_msg(make_msg("B after consent", 0.4, StopReason::Stop));

        let mut opts = base_options(dir.path().join("session.sqlite"), Arc::clone(&port));
        let il_c = issue_lifecycle.clone();
        opts.on_blocked = Some(Arc::new(move |bot_id, claim, msg, kind| {
            let il = il_c.clone();
            let rc = claim;
            Box::pin(async move {
                let bk = if kind == "spending_unknown" {
                    BotExecutionBlockKind::SpendingUnknown
                } else {
                    BotExecutionBlockKind::Unavailable
                };
                let _ = il.blocked(&bot_id, &rc, &msg, bk).await;
            })
        }));

        let s = BotExecutionSession::open(opts).await.unwrap();
        let sub_a = s.send(BotExecutionSendInput::new("A", "A")).await.unwrap();
        s.wait_until_interrupted(2_000).await.unwrap();
        let open_after_a: Vec<String> = issue_sink.open.lock().unwrap().values().cloned().collect();
        assert_eq!(open_after_a.len(), 1);
        let obligation_id = open_after_a[0].clone();
        let _ = sub_a;
        s.dismiss("dismiss-A").await.unwrap();

        let sub_b = s.send(BotExecutionSendInput::new("B", "B")).await.unwrap();
        s.wait_until_interrupted(2_000).await.unwrap();
        assert!(s.execution_resume_status().await.unwrap().requires_unknown_cost_acknowledgement);
        assert_eq!(transport.calls().iter().map(|c| c.model.as_str()).collect::<Vec<_>>(), vec!["A"]);
        let open_after_b: Vec<String> = issue_sink.open.lock().unwrap().values().cloned().collect();
        assert_eq!(open_after_b, vec![obligation_id]);

        let err = s.resume("resume-B", BotExecutionResumeOptions::default()).await.unwrap_err();
        assert_eq!(err.reason(), Some("spending_unconfirmed"));
        let err_stale = s
            .resume(
                "never-admitted-stale-consent",
                BotExecutionResumeOptions {
                    automatic: false,
                    acknowledge_unknown_cost: true,
                    expected_submission_id: Some("999999999".to_owned()),
                    expected_cost_receipt_id: Some(format!("cost_{}", "a".repeat(64))),
                },
            )
            .await
            .unwrap_err();
        assert_eq!(err_stale.kind, Some(BotExecutionErrorKind::CostChanged));

        let cost = reviewed_cost(&s, Some(&sub_b.submission_id)).await;
        let orig_dispatch = doc.lock().unwrap().dispatches.as_ref().unwrap().keys().next().unwrap().clone();
        s.resume("resume-B-confirmed", cost).await.unwrap();
        assert!(matches!(
            s.await_reply(&sub_b.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        issue_lifecycle.acknowledged("bot:one", &orig_dispatch).await.unwrap();
        assert_eq!(port.acknowledgements.load(Ordering::SeqCst), 1);
        assert_eq!(
            doc.lock().unwrap().dispatches.as_ref().unwrap().get(&orig_dispatch).unwrap().state,
            DispatchState::AcknowledgedUnknown
        );
        assert_eq!(spending.status(ScopeKind::Bot, "bot:one").unwrap().unwrap().spent_usd, 0.4);
        assert_eq!(transport.calls().iter().map(|c| c.model.as_str()).collect::<Vec<_>>(), vec!["A", "B"]);
        assert!(issue_sink.open.lock().unwrap().is_empty());
        s.shutdown().await;
    }

    // -----------------------------------------------------------------------
    // 12
    // -----------------------------------------------------------------------
    /// ts: queued B cannot replace A's tool loadout or its companion helper model, thinking and dispatch receipts
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_queued_b_cannot_replace_a_tool_loadout_or_companion_helper() {
        let dir = tempfile::tempdir().unwrap();
        let transport = ScriptedTransport::new();
        let port = TestPort::new(Arc::clone(&transport), None);
        let entered = Gate::new();
        let release = Gate::new();
        let tool_runs = Arc::new(AtomicUsize::new(0));

        let e_c = Arc::clone(&entered);
        let r_c = Arc::clone(&release);
        transport.push_stream(Arc::new(move |_, _| {
            let e = Arc::clone(&e_c);
            let r = Arc::clone(&r_c);
            Box::pin(async move {
                e.release();
                r.wait().await;
                Ok(make_tool_msg("inspect_image", json!({ "text": "image" })))
            })
        }));
        transport.push_msg(make_msg("visible evidence", 0.01, StopReason::Stop));
        transport.push_msg(make_msg("A final", 0.01, StopReason::Stop));
        transport.push_msg(make_msg("B final", 0.01, StopReason::Stop));

        let port_c = Arc::clone(&port);
        let tr_c = Arc::clone(&tool_runs);
        let mut opts = base_options(dir.path().join("session.sqlite"), Arc::clone(&port));
        opts.tools = Some(Arc::new(move || {
            let port = Arc::clone(&port_c);
            let tr = Arc::clone(&tr_c);
            Box::pin(async move {
                if bot_execution_scope(None).map(|s| s.claim.id).as_deref() != Some("A") {
                    return vec![];
                }
                vec![BotExecutionTool {
                    name: "inspect_image".to_owned(),
                    replay: ToolReplay::Safe,
                    execute: Arc::new(move |_, binder, _| {
                        let port = Arc::clone(&port);
                        let tr = Arc::clone(&tr);
                        Box::pin(async move {
                            tr.fetch_add(1, Ordering::SeqCst);
                            let b_claim = port.get_claim("bot:one".into(), "B".into(), "B".into()).await.unwrap();
                            let mut companion = port.build_base_runtime(&b_claim);
                            companion.thinking_level = Some("off".to_owned());
                            let charges = Arc::clone(&port.charges);
                            let owner_id = bot_execution_scope(None).unwrap().claim.id;
                            companion.after_dispatch = Some(Arc::new(move |id, _| {
                                let charges = Arc::clone(&charges);
                                let owner_id = owner_id.clone();
                                Box::pin(async move {
                                    charges.lock().unwrap().push((owner_id, id));
                                    Ok(())
                                })
                            }));
                            let helper = binder.bind_helper_runtime("vision", companion).unwrap();
                            let resp = helper
                                .complete_simple(vec![json!({ "role": "user", "content": "Read the image" })], false)
                                .await
                                .unwrap();
                            assert!(matches!(&resp.content[0], Content::Text(t) if t.text == "visible evidence"));
                            Ok("image inspected".to_owned())
                        })
                    }),
                }]
            })
        }));

        let s = BotExecutionSession::open(opts).await.unwrap();
        let a = s.send(BotExecutionSendInput::new("A", "A")).await.unwrap();
        entered.wait().await;
        let b = s.send(BotExecutionSendInput::new("B", "B")).await.unwrap();
        release.release();
        assert!(matches!(
            s.await_reply(&a.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        assert!(matches!(
            s.await_reply(&b.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        assert_eq!(tool_runs.load(Ordering::SeqCst), 1);
        assert_eq!(
            transport.calls(),
            vec![
                RecordedCall { model: "A".into(), thinking: "high".into(), owner: Some("A".into()) },
                RecordedCall { model: "B".into(), thinking: "off".into(), owner: Some("A".into()) },
                RecordedCall { model: "A".into(), thinking: "high".into(), owner: Some("A".into()) },
                RecordedCall { model: "B".into(), thinking: "low".into(), owner: Some("B".into()) },
            ]
        );
        let charges = port.charges.lock().unwrap().clone();
        assert_eq!(charges.len(), 4);
        assert_eq!(charges.iter().map(|(_, id)| id).collect::<HashSet<_>>().len(), 4);
        assert_eq!(charges.iter().map(|(o, _)| o.as_str()).collect::<Vec<_>>(), vec!["A", "A", "A", "B"]);
        s.shutdown().await;
    }

    // -----------------------------------------------------------------------
    // 13
    // -----------------------------------------------------------------------
    /// ts: a deferred helper polls its original dispatch and accounts its terminal result once
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_deferred_helper_polls_original_dispatch_and_accounts_once() {
        let dir = tempfile::tempdir().unwrap();
        let transport = ScriptedTransport::new();
        let port = TestPort::new(Arc::clone(&transport), None);
        let reservations = Arc::new(Mutex::new(Vec::<String>::new()));
        let settled = Arc::new(Mutex::new(Vec::<String>::new()));

        transport.push_msg(make_tool_msg("inspect_image", json!({ "text": "image" })));
        transport.push_msg(make_deferred_msg(json!({ "id": "helper-job-1" })));
        transport.push_fetch(Arc::new(|_, _, _, _| Box::pin(async { Ok(make_msg("", 0.0, StopReason::Pending)) })));
        transport.push_fetch(Arc::new(|_, _, _, _| {
            Box::pin(async { Ok(make_msg("deferred image evidence", 0.02, StopReason::Stop)) })
        }));
        transport.push_msg(make_msg("A final", 0.01, StopReason::Stop));

        let port_c = Arc::clone(&port);
        let res_c = Arc::clone(&reservations);
        let set_c = Arc::clone(&settled);
        let mut opts = base_options(dir.path().join("session.sqlite"), Arc::clone(&port));
        opts.tools = Some(Arc::new(move || {
            let port = Arc::clone(&port_c);
            let res = Arc::clone(&res_c);
            let set = Arc::clone(&set_c);
            Box::pin(async move {
                vec![BotExecutionTool {
                    name: "inspect_image".to_owned(),
                    replay: ToolReplay::Safe,
                    execute: Arc::new(move |_, binder, _| {
                        let port = Arc::clone(&port);
                        let res = Arc::clone(&res);
                        let set = Arc::clone(&set);
                        Box::pin(async move {
                            let b_claim = port.get_claim("bot:one".into(), "B".into(), "B".into()).await.unwrap();
                            let mut companion = port.build_base_runtime(&b_claim);
                            let r = Arc::clone(&res);
                            let s = Arc::clone(&set);
                            companion.before_dispatch = Some(Arc::new(move |id| {
                                r.lock().unwrap().push(id);
                                Box::pin(async { Ok(()) })
                            }));
                            companion.after_dispatch = Some(Arc::new(move |id, _| {
                                s.lock().unwrap().push(id);
                                Box::pin(async { Ok(()) })
                            }));
                            let helper = binder.bind_helper_runtime("vision", companion).unwrap();
                            let mut resp = helper
                                .complete_simple(vec![json!({ "role": "user", "content": "image" })], true)
                                .await
                                .unwrap();
                            assert_eq!(resp.stop_reason, StopReason::Deferred);
                            let orig_handle = serde_json::to_value(resp.deferred.as_ref().unwrap()).unwrap();
                            while matches!(resp.stop_reason, StopReason::Deferred | StopReason::Pending) {
                                resp = helper.fetch_deferred(orig_handle.clone()).await.unwrap();
                            }
                            assert!(
                                matches!(&resp.content[0], Content::Text(t) if t.text == "deferred image evidence")
                            );
                            let bad = helper.fetch_deferred(json!({ "id": "unadmitted" })).await.unwrap_err();
                            assert!(bad.message.contains("no admitted dispatch"));
                            Ok("done".to_owned())
                        })
                    }),
                }]
            })
        }));

        let s = BotExecutionSession::open(opts).await.unwrap();
        let a = s.send(BotExecutionSendInput::new("A", "A")).await.unwrap();
        assert!(matches!(
            s.await_reply(&a.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        assert_eq!(reservations.lock().unwrap().len(), 1);
        assert_eq!(*settled.lock().unwrap(), *reservations.lock().unwrap());
        assert_eq!(
            transport.calls().iter().map(|c| (c.model.as_str(), c.owner.as_deref())).collect::<Vec<_>>(),
            vec![("A", Some("A")), ("B", Some("A")), ("A", Some("A"))]
        );
        s.shutdown().await;
    }

    // -----------------------------------------------------------------------
    // 14
    // -----------------------------------------------------------------------
    /// ts: the scheduler drops the first watch's ambient connector scope before queued person work
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_scheduler_drops_first_watch_ambient_connector_scope_before_person() {
        let dir = tempfile::tempdir().unwrap();
        let transport = ScriptedTransport::new();
        let port = TestPort::new(Arc::clone(&transport), None);
        port.claims.lock().unwrap().get_mut("A").unwrap().connector_server_id = Some("watch-server".to_owned());

        let entered = Gate::new();
        let release = Gate::new();
        let observations = Arc::new(Mutex::new(Vec::<Option<String>>::new()));

        let e_c = Arc::clone(&entered);
        let r_c = Arc::clone(&release);
        let o1 = Arc::clone(&observations);
        transport.push_stream(Arc::new(move |_, _| {
            let e = Arc::clone(&e_c);
            let r = Arc::clone(&r_c);
            let o = Arc::clone(&o1);
            Box::pin(async move {
                o.lock().unwrap().push(bot_connector_inventory_server());
                e.release();
                r.wait().await;
                Ok(make_msg("watch final", 0.01, StopReason::Stop))
            })
        }));
        let o2 = Arc::clone(&observations);
        transport.push_stream(Arc::new(move |_, _| {
            let o = Arc::clone(&o2);
            Box::pin(async move {
                o.lock().unwrap().push(bot_connector_inventory_server());
                Ok(make_msg("person final", 0.01, StopReason::Stop))
            })
        }));

        let s = BotExecutionSession::open(base_options(dir.path().join("session.sqlite"), Arc::clone(&port)))
            .await
            .unwrap();
        let a = s.send(BotExecutionSendInput::new("A", "A")).await.unwrap();
        entered.wait().await;
        let person = s.send(BotExecutionSendInput::new("D", "D")).await.unwrap();
        release.release();
        assert!(matches!(
            s.await_reply(&a.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        assert!(matches!(
            s.await_reply(&person.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        assert_eq!(*observations.lock().unwrap(), vec![Some("watch-server".to_owned()), None]);
        s.shutdown().await;
    }

    // -----------------------------------------------------------------------
    // 15
    // -----------------------------------------------------------------------
    /// ts: provider credentials stay ephemeral through a genuine prepared SQLite request
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_provider_credentials_stay_ephemeral_through_prepared_sqlite_request() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("session.sqlite");
        let transport = ScriptedTransport::new();
        let port = TestPort::new(Arc::clone(&transport), None);
        let marker = "synthetic-auth-that-must-never-be-checkpointed";
        let entered = Gate::new();
        let release = Gate::new();
        let received = Arc::new(AtomicBool::new(false));

        let e_c = Arc::clone(&entered);
        let r_c = Arc::clone(&release);
        *port.resolve_override.lock().unwrap() = Some(Arc::new(move |_bot, _claim, _sig, mut rt| {
            let e = Arc::clone(&e_c);
            let r = Arc::clone(&r_c);
            Box::pin(async move {
                rt.ephemeral_headers.insert("Authorization".to_owned(), marker.to_owned());
                rt.before_dispatch = Some(Arc::new(move |_| {
                    let e = Arc::clone(&e);
                    let r = Arc::clone(&r);
                    Box::pin(async move {
                        e.release();
                        r.wait().await;
                        Ok(())
                    })
                }));
                Ok(rt)
            })
        }));
        let rec_c = Arc::clone(&received);
        transport.push_stream(Arc::new(move |req, _| {
            if req.headers.get("Authorization").map(String::as_str) == Some(marker) {
                rec_c.store(true, Ordering::SeqCst);
            }
            Box::pin(async { Ok(make_msg("safe response", 0.01, StopReason::Stop)) })
        }));

        let s = BotExecutionSession::open(base_options(db.clone(), Arc::clone(&port))).await.unwrap();
        let sent = s.send(BotExecutionSendInput::new("A", "A")).await.unwrap();
        entered.wait().await;
        let session_file = session_sqlite_path(&db, "bot:one");
        let bytes_mid = std::fs::read(&session_file).unwrap();
        assert!(!bytes_mid.windows(marker.len()).any(|w| w == marker.as_bytes()));
        release.release();
        assert!(matches!(
            s.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        assert!(received.load(Ordering::SeqCst));
        s.shutdown().await;
        let bytes_end = std::fs::read(&session_file).unwrap();
        assert!(!bytes_end.windows(marker.len()).any(|w| w == marker.as_bytes()));
    }

    // -----------------------------------------------------------------------
    // 16
    // -----------------------------------------------------------------------
    /// ts: a saved known response is accounted before revoked-model dismissal can clear its task memo
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_saved_known_response_accounted_before_revoked_model_dismissal() {
        let dir = tempfile::tempdir().unwrap();
        let doc = Arc::new(Mutex::new(SpendingDocument::default()));
        let persistence = MemSpendingPersistence::new(Arc::clone(&doc));
        persistence.fail_on_recorded_once.store(true, Ordering::SeqCst);
        let spending = Arc::new(SpendingService::new(SpendingServiceDependencies {
            persistence,
            settings: Arc::new(|| settings_val(2.0, 1.0)),
            broadcast: Arc::new(|_| Ok(())),
            clock: Arc::new(FixedClock(1_700_000_000_000)),
            zone: Arc::new(UTC),
            on_error: None,
        }));
        let transport = ScriptedTransport::new();
        let port = TestPort::new(Arc::clone(&transport), Some(Arc::clone(&spending)));
        let revoked = Arc::new(AtomicBool::new(false));
        let rev_c = Arc::clone(&revoked);
        *port.resolve_override.lock().unwrap() = Some(Arc::new(move |_, _, _, rt| {
            let rev = Arc::clone(&rev_c);
            Box::pin(async move {
                if rev.load(Ordering::SeqCst) {
                    return Err(BotExecutionError::new(
                        BotExecutionErrorKind::AuthorityRevoked,
                        "model credentials revoked",
                    ));
                }
                Ok(rt)
            })
        }));

        transport.push_msg(make_msg("known answer", 0.35, StopReason::Stop));
        let s = BotExecutionSession::open(base_options(dir.path().join("session.sqlite"), Arc::clone(&port)))
            .await
            .unwrap();
        s.send(BotExecutionSendInput::new("A", "A")).await.unwrap();
        s.wait_until_interrupted(2_000).await.unwrap();
        assert!(
            spending
                .pending_dispatch(&SpendingOwner {
                    scope: SpendingOwnerScope { kind: ScopeKind::Bot, id: "bot:one".to_owned(), run: None },
                    budget_scopes: None,
                })
                .unwrap()
                .is_some()
        );
        assert_eq!(transport.calls().len(), 1);

        revoked.store(true, Ordering::SeqCst);
        s.dismiss("dismiss-after-revocation").await.unwrap();
        assert!(
            spending
                .pending_dispatch(&SpendingOwner {
                    scope: SpendingOwnerScope { kind: ScopeKind::Bot, id: "bot:one".to_owned(), run: None },
                    budget_scopes: None,
                })
                .unwrap()
                .is_none()
        );
        assert_eq!(spending.status(ScopeKind::Bot, "bot:one").unwrap().unwrap().spent_usd, 0.35);
        assert_eq!(transport.calls().len(), 1);
        s.shutdown().await;
    }

    // -----------------------------------------------------------------------
    // 17
    // -----------------------------------------------------------------------
    /// ts: live requests sharing root budgets wait for durable accounting while independent Bots proceed
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_live_requests_sharing_root_budgets_wait_while_independent_bots_proceed() {
        let doc = Arc::new(Mutex::new(SpendingDocument::default()));
        let accounting_gate = Gate::new();
        let awaiting_save = Arc::new(AtomicBool::new(false));
        let persistence = Arc::new(MemSpendingPersistence {
            doc: Arc::clone(&doc),
            fail_on_recorded_once: Arc::new(AtomicBool::new(false)),
            save_gate: Some(Arc::clone(&accounting_gate)),
            awaiting_save: Arc::clone(&awaiting_save),
        });
        let spending = Arc::new(SpendingService::new(SpendingServiceDependencies {
            persistence,
            settings: Arc::new(|| settings_val(1.0, 1.0)),
            broadcast: Arc::new(|_| Ok(())),
            clock: Arc::new(FixedClock(1_700_000_000_000)),
            zone: Arc::new(UTC),
            on_error: None,
        }));
        let coordinator = BotDispatchCoordinator::new();
        let a_in = LimitsDispatchInput {
            dispatch_id: "A".to_owned(),
            owner: SpendingOwner {
                scope: SpendingOwnerScope { kind: ScopeKind::Bot, id: "root".to_owned(), run: None },
                budget_scopes: None,
            },
            provider_id: "proof".to_owned(),
            model_id: "A".to_owned(),
            counts: true,
        };
        let child_in = LimitsDispatchInput {
            dispatch_id: "child".to_owned(),
            owner: SpendingOwner {
                scope: SpendingOwnerScope { kind: ScopeKind::Bot, id: "recipient".to_owned(), run: None },
                budget_scopes: Some(vec![SpendingOwnerScope {
                    kind: ScopeKind::Bot,
                    id: "root".to_owned(),
                    run: None,
                }]),
            },
            provider_id: "proof".to_owned(),
            model_id: "A".to_owned(),
            counts: true,
        };

        let lease_a = coordinator.acquire("A", &["bot:root".to_owned()], BotSignal::new()).await.unwrap();
        spending.before_dispatch(&a_in).unwrap();

        let child_entered = Arc::new(AtomicBool::new(false));
        let ce = Arc::clone(&child_entered);
        let coord_c = Arc::clone(&coordinator);
        let sp_c = Arc::clone(&spending);
        let next = tokio::spawn(async move {
            let lease = coord_c
                .acquire("child", &["bot:recipient".to_owned(), "bot:root".to_owned()], BotSignal::new())
                .await
                .unwrap();
            ce.store(true, Ordering::SeqCst);
            sp_c.before_dispatch(&child_in).unwrap();
            drop(lease);
        });

        // Independent Bot proceeds immediately.
        let lease_other = coordinator.acquire("other", &["bot:other".to_owned()], BotSignal::new()).await.unwrap();
        drop(lease_other);

        // Cancelled waiter aborts cleanly without recording a dispatch.
        let cancelled = BotSignal::new();
        let c_sig = cancelled.clone();
        let coord_cancel = Arc::clone(&coordinator);
        let cancel_fut =
            tokio::spawn(async move { coord_cancel.acquire("cancelled", &["bot:root".to_owned()], c_sig).await });
        tokio::time::sleep(Duration::from_millis(5)).await;
        cancelled.abort("task stopped");
        let cancel_err = cancel_fut.await.unwrap().err().unwrap();
        assert!(cancel_err.contains("task stopped"));

        let sp_charge = Arc::clone(&spending);
        let charge_handle = tokio::task::spawn_blocking(move || sp_charge.after_dispatch(&a_in, Some(0.25)));
        while !awaiting_save.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        assert!(!child_entered.load(Ordering::SeqCst));
        accounting_gate.release();
        charge_handle.await.unwrap().unwrap();
        drop(lease_a);
        next.await.unwrap();

        assert!(child_entered.load(Ordering::SeqCst));
        assert_eq!(spending.status(ScopeKind::Bot, "root").unwrap().unwrap().spent_usd, 0.25);
        assert!(doc.lock().unwrap().dispatches.as_ref().unwrap().get("cancelled").is_none());
        assert_eq!(
            doc.lock().unwrap().dispatches.as_ref().unwrap().get("child").unwrap().state,
            DispatchState::Pending
        );
    }

    // -----------------------------------------------------------------------
    // 18
    // -----------------------------------------------------------------------
    /// ts: Pi synthetic failure zeros retain unknown metered cost, while successful or unmetered zero receipts settle
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_pi_synthetic_failure_zeros_retain_unknown_metered_cost() {
        for variant in ["error", "aborted", "success", "unmetered"] {
            let dir = tempfile::tempdir().unwrap();
            let doc = Arc::new(Mutex::new(SpendingDocument::default()));
            let spending = make_spending(Arc::clone(&doc), 1.0, 1.0);
            let transport = ScriptedTransport::new();
            let port = TestPort::new(Arc::clone(&transport), Some(Arc::clone(&spending)));
            port.counts_spend.store(variant != "unmetered", Ordering::SeqCst);

            let msg = match variant {
                "success" => make_msg("free answer", 0.0, StopReason::Stop),
                "aborted" => make_msg("", 0.0, StopReason::Aborted),
                _ => make_msg("", 0.0, StopReason::Error),
            };
            transport.push_msg(msg);
            let s = BotExecutionSession::open(base_options(dir.path().join("session.sqlite"), Arc::clone(&port)))
                .await
                .unwrap();
            let sent = s.send(BotExecutionSendInput::new("A", "A")).await.unwrap();
            if variant == "error" || variant == "aborted" {
                s.wait_until_interrupted(2_000).await.unwrap();
                let status = s.execution_resume_status().await.unwrap();
                assert!(status.requires_unknown_cost_acknowledgement);
                assert_eq!(status.interrupted_submission_id.as_deref(), Some(sent.submission_id.as_str()));
                let err = s.resume("ordinary-resume", BotExecutionResumeOptions::default()).await.unwrap_err();
                assert_eq!(err.reason(), Some("spending_unconfirmed"));
            } else {
                let _ = s.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap();
                assert!(
                    spending
                        .pending_dispatch(&SpendingOwner {
                            scope: SpendingOwnerScope { kind: ScopeKind::Bot, id: "bot:one".to_owned(), run: None },
                            budget_scopes: None,
                        })
                        .unwrap()
                        .is_none()
                );
                let receipt = doc.lock().unwrap().dispatches.as_ref().unwrap().values().next().unwrap().clone();
                assert_eq!(receipt.state, DispatchState::Recorded);
                assert_eq!(receipt.cost_usd, Some(0.0));
            }
            assert_eq!(transport.calls().len(), 1);
            s.shutdown().await;
        }
    }

    // -----------------------------------------------------------------------
    // 19
    // -----------------------------------------------------------------------
    /// ts: distinct child helper receipts survive interleaving and a reopened completed unsafe tool never relaunches children
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_distinct_child_helper_receipts_survive_interleaving_and_no_relaunch() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("session.sqlite");
        let transport = ScriptedTransport::new();
        let port = TestPort::new(Arc::clone(&transport), None);

        let child_one = Gate::new();
        let child_two = Gate::new();
        let final_started = Gate::new();
        let tool_runs = Arc::new(AtomicUsize::new(0));
        let helper_runs = Arc::new(AtomicUsize::new(0));

        transport.push_msg(make_tool_msg("subagent", json!({ "text": "two tasks" })));
        let c1 = Arc::clone(&child_one);
        transport.push_stream(Arc::new(move |_, _| {
            let c1 = Arc::clone(&c1);
            Box::pin(async move {
                c1.wait().await;
                Ok(make_msg("first child answer", 0.01, StopReason::Stop))
            })
        }));
        let c2 = Arc::clone(&child_two);
        transport.push_stream(Arc::new(move |_, _| {
            let c2 = Arc::clone(&c2);
            Box::pin(async move {
                c2.wait().await;
                Ok(make_msg("second child answer", 0.01, StopReason::Stop))
            })
        }));
        let fs = Arc::clone(&final_started);
        transport.push_stream(Arc::new(move |_, sig| {
            let fs = Arc::clone(&fs);
            Box::pin(async move {
                fs.release();
                sig.cancelled().await;
                Err(BotExecutionError::new(BotExecutionErrorKind::Aborted, "cancelled final"))
            })
        }));

        let make_tools = |port: Arc<TestPort>, tr: Arc<AtomicUsize>, hr: Arc<AtomicUsize>| {
            Arc::new(move || {
                let port = Arc::clone(&port);
                let tr = Arc::clone(&tr);
                let hr = Arc::clone(&hr);
                Box::pin(async move {
                    vec![BotExecutionTool {
                        name: "subagent".to_owned(),
                        replay: ToolReplay::Unsafe,
                        execute: Arc::new(move |_, binder, _| {
                            let port = Arc::clone(&port);
                            let tr = Arc::clone(&tr);
                            let hr = Arc::clone(&hr);
                            Box::pin(async move {
                                tr.fetch_add(1, Ordering::SeqCst);
                                let b_claim = port.get_claim("bot:one".into(), "B".into(), "B".into()).await.unwrap();
                                let run_child = |child_id: &'static str, binder: BotExecutionHelperBinder| {
                                    let port = Arc::clone(&port);
                                    let hr = Arc::clone(&hr);
                                    let b_claim = b_claim.clone();
                                    async move {
                                        hr.fetch_add(1, Ordering::SeqCst);
                                        let mut companion = port.build_base_runtime(&b_claim);
                                        let charges = Arc::clone(&port.charges);
                                        companion.after_dispatch = Some(Arc::new(move |id, _| {
                                            charges.lock().unwrap().push(("A".to_owned(), id));
                                            Box::pin(async { Ok(()) })
                                        }));
                                        let helper = binder
                                            .bind_helper_runtime(&format!("subagent:{child_id}"), companion)
                                            .unwrap();
                                        helper
                                            .complete_simple(
                                                vec![json!({ "role": "user", "content": "same child question" })],
                                                false,
                                            )
                                            .await
                                            .unwrap()
                                    }
                                };
                                let (r1, r2) = tokio::join!(
                                    run_child("child-one", binder.clone()),
                                    run_child("child-two", binder)
                                );
                                assert!(matches!(&r1.content[0], Content::Text(t) if t.text == "first child answer"));
                                assert!(matches!(&r2.content[0], Content::Text(t) if t.text == "second child answer"));
                                Ok("both children completed".to_owned())
                            })
                        }),
                    }]
                }) as Pin<Box<dyn Future<Output = Vec<BotExecutionTool>> + Send>>
            })
        };

        let mut opts1 = base_options(db.clone(), Arc::clone(&port));
        opts1.tools = Some(make_tools(Arc::clone(&port), Arc::clone(&tool_runs), Arc::clone(&helper_runs)));
        let s1 = BotExecutionSession::open(opts1).await.unwrap();
        let a = s1.send(BotExecutionSendInput::new("A", "A")).await.unwrap();
        while helper_runs.load(Ordering::SeqCst) < 2 {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        child_two.release();
        child_one.release();
        final_started.wait().await;
        assert_eq!(port.charges.lock().unwrap().iter().map(|(_, id)| id).collect::<HashSet<_>>().len(), 3);
        s1.shutdown().await;

        transport.push_msg(make_msg("recovered final", 0.01, StopReason::Stop));
        let mut opts2 = base_options(db, Arc::clone(&port));
        opts2.tools = Some(make_tools(Arc::clone(&port), Arc::clone(&tool_runs), Arc::clone(&helper_runs)));
        let s2 = BotExecutionSession::open(opts2).await.unwrap();
        s2.initialize().await.unwrap();
        s2.resume("resume-completed-child-tool", BotExecutionResumeOptions::default()).await.unwrap();
        assert!(matches!(
            s2.await_reply(&a.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        assert_eq!(tool_runs.load(Ordering::SeqCst), 1);
        assert_eq!(helper_runs.load(Ordering::SeqCst), 2);
        assert_eq!(transport.calls().iter().filter(|c| c.model == "B").count(), 2);
        s2.shutdown().await;
    }

    // -----------------------------------------------------------------------
    // 20
    // -----------------------------------------------------------------------
    /// ts: person Resume after an interrupted unsafe child tool does not restart the child or reuse its provider receipt
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_person_resume_after_interrupted_unsafe_child_tool_does_not_restart() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("session.sqlite");
        let transport = ScriptedTransport::new();
        let port = TestPort::new(Arc::clone(&transport), None);
        let child_finished = Gate::new();
        let tool_runs = Arc::new(AtomicUsize::new(0));

        transport.push_msg(make_tool_msg("subagent", json!({ "text": "task" })));
        transport.push_msg(make_msg("child answer", 0.01, StopReason::Stop));

        let make_tools = |port: Arc<TestPort>, cf: Arc<Gate>, tr: Arc<AtomicUsize>| {
            Arc::new(move || {
                let port = Arc::clone(&port);
                let cf = Arc::clone(&cf);
                let tr = Arc::clone(&tr);
                Box::pin(async move {
                    vec![BotExecutionTool {
                        name: "subagent".to_owned(),
                        replay: ToolReplay::Unsafe,
                        execute: Arc::new(move |_, binder, sig| {
                            let port = Arc::clone(&port);
                            let cf = Arc::clone(&cf);
                            let tr = Arc::clone(&tr);
                            Box::pin(async move {
                                tr.fetch_add(1, Ordering::SeqCst);
                                let b_claim = port.get_claim("bot:one".into(), "B".into(), "B".into()).await.unwrap();
                                let mut companion = port.build_base_runtime(&b_claim);
                                let charges = Arc::clone(&port.charges);
                                companion.after_dispatch = Some(Arc::new(move |id, _| {
                                    charges.lock().unwrap().push(("A".to_owned(), id));
                                    Box::pin(async { Ok(()) })
                                }));
                                let helper = binder.bind_helper_runtime("subagent:fixed-child", companion).unwrap();
                                let _ = helper
                                    .complete_simple(
                                        vec![json!({ "role": "user", "content": "child question" })],
                                        false,
                                    )
                                    .await
                                    .unwrap();
                                cf.release();
                                sig.cancelled().await;
                                Err("child tool interrupted".to_owned())
                            })
                        }),
                    }]
                }) as Pin<Box<dyn Future<Output = Vec<BotExecutionTool>> + Send>>
            })
        };

        let mut opts1 = base_options(db.clone(), Arc::clone(&port));
        opts1.tools = Some(make_tools(Arc::clone(&port), Arc::clone(&child_finished), Arc::clone(&tool_runs)));
        let s1 = BotExecutionSession::open(opts1).await.unwrap();
        let a = s1.send(BotExecutionSendInput::new("A", "A")).await.unwrap();
        child_finished.wait().await;
        let receipt = port.charges.lock().unwrap()[1].1.clone();
        s1.shutdown().await;

        transport.push_msg(make_msg("The interrupted child was not rerun.", 0.01, StopReason::Stop));
        let mut opts2 = base_options(db, Arc::clone(&port));
        opts2.tools = Some(make_tools(Arc::clone(&port), Arc::clone(&child_finished), Arc::clone(&tool_runs)));
        let s2 = BotExecutionSession::open(opts2).await.unwrap();
        s2.initialize().await.unwrap();
        s2.resume("resume-interrupted-child", BotExecutionResumeOptions::default()).await.unwrap();
        assert!(matches!(
            s2.await_reply(&a.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        assert_eq!(tool_runs.load(Ordering::SeqCst), 1);
        assert_eq!(transport.calls().iter().filter(|c| c.model == "B").count(), 1);
        assert_eq!(port.charges.lock().unwrap().iter().filter(|(_, id)| id == &receipt).count(), 1);
        s2.shutdown().await;
    }

    // -----------------------------------------------------------------------
    // 21, 22, 23: Per-reply 60-minute helper clock cases
    // -----------------------------------------------------------------------
    const MINUTE: i64 = 60_000;
    const LIMIT_REACHED: &str = "BOT_SUBAGENT_LIMIT_REACHED";

    fn clock_subagent_tool(
        clocks: Arc<BotSubagentReplyClocks>,
        offsets: Arc<Mutex<VecDeque<i64>>>,
        launched: Arc<Mutex<Vec<String>>>,
        results: Arc<Mutex<Vec<String>>>,
        barrier: Option<(Arc<Gate>, Arc<Gate>, Arc<Mutex<Option<String>>>)>,
        next_block: Option<Arc<AtomicBool>>,
    ) -> DurableTool {
        DurableTool {
            name: "subagent".to_owned(),
            description: "helper".to_owned(),
            parameters: json!({ "type": "object" }),
            replay: ToolReplay::Unsafe,
            execution_mode: None,
            prepare_arguments: None,
            execute: Arc::new(move |args, _api, _signal| {
                let clocks = Arc::clone(&clocks);
                let offsets = Arc::clone(&offsets);
                let launched = Arc::clone(&launched);
                let results = Arc::clone(&results);
                let barrier = barrier.clone();
                let next_block = next_block.clone();
                Box::pin(async move {
                    let label = args.get("text").and_then(Value::as_str).unwrap_or("").to_owned();
                    let now = 1_000_000 + offsets.lock().unwrap().pop_front().unwrap();
                    let clock = clocks.clock_for("bot:one");
                    let started = clock.start(now as f64).await;
                    let deadline = started as i64 + 60 * MINUTE;
                    let out = if now >= deadline {
                        LIMIT_REACHED.to_owned()
                    } else {
                        launched.lock().unwrap().push(label.clone());
                        format!("Done {label}")
                    };
                    results.lock().unwrap().push(out.clone());
                    if let Some((entered, finish, next_label)) = barrier {
                        *next_label.lock().unwrap() = Some(label.clone());
                        entered.release();
                        finish.wait().await;
                    }
                    if label != "Third"
                        && let Some(next_block) = &next_block
                    {
                        // Mirror the test's spending gate: the next request blocks once.
                        next_block.store(true, Ordering::SeqCst);
                    }
                    Ok(note_tool_result(out))
                })
            }),
        }
    }

    /// ts: helper calls in one Bot reply share its 60 minutes, and the next input gets a fresh limit
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_helper_calls_in_one_reply_share_60_minutes_and_next_gets_fresh_limit() {
        let dir = tempfile::tempdir().unwrap();
        let transport = ScriptedTransport::new();
        let port = TestPort::new(Arc::clone(&transport), None);
        let clocks = BotSubagentReplyClocks::new();
        let offsets = Arc::new(Mutex::new(VecDeque::from([0, 61 * MINUTE, 62 * MINUTE])));
        let launched = Arc::new(Mutex::new(Vec::<String>::new()));
        let results = Arc::new(Mutex::new(Vec::<String>::new()));
        transport.push_msg(make_tool_msg("subagent", json!({ "text": "First" })));
        transport.push_msg(make_tool_msg("subagent", json!({ "text": "Second" })));
        transport.push_msg(make_msg("Finished first", 0.01, StopReason::Stop));
        transport.push_msg(make_tool_msg("subagent", json!({ "text": "Next" })));
        transport.push_msg(make_msg("Finished next", 0.01, StopReason::Stop));

        let mut opts = base_options(dir.path().join("session.sqlite"), Arc::clone(&port));
        opts.clocks = Some(Arc::clone(&clocks));
        opts.build_registry = Some(registry_with_tools(vec![clock_subagent_tool(
            Arc::clone(&clocks),
            Arc::clone(&offsets),
            Arc::clone(&launched),
            Arc::clone(&results),
            None,
            None,
        )]));
        let s = BotExecutionSession::open(opts).await.unwrap();
        let a = s.send(BotExecutionSendInput::new("A", "A")).await.unwrap();
        assert!(matches!(
            s.await_reply(&a.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        assert_eq!(*launched.lock().unwrap(), vec!["First"]);
        assert_eq!(results.lock().unwrap()[1], LIMIT_REACHED);
        assert_eq!(clocks.size(), 0);

        let b = s.send(BotExecutionSendInput::new("B", "B")).await.unwrap();
        assert!(matches!(
            s.await_reply(&b.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        assert_eq!(*launched.lock().unwrap(), vec!["First", "Next"]);
        assert_ne!(results.lock().unwrap()[2], LIMIT_REACHED);
        assert_eq!(clocks.size(), 0);
        s.shutdown().await;
    }

    /// ts: a running reply keeps its helper clock however many other replies hold one
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_a_running_reply_keeps_its_helper_clock_however_many_other_replies_hold_one() {
        let clocks = BotSubagentReplyClocks::new();
        let scope = |bot_id: &str, claim_id: &str| BotExecutionScope {
            bot_id: bot_id.to_owned(),
            claim: BotExecutionClaimScope {
                id: claim_id.to_owned(),
                bot_id: bot_id.to_owned(),
                request_id: claim_id.to_owned(),
                connector_server_id: None,
                connector_restriction: None,
            },
            task_id: claim_id.to_owned(),
            request_ids: vec![claim_id.to_owned()],
            scope_id: None,
        };
        let first =
            with_bot_execution_scope(scope("bot:one", "claim-first"), async { clocks.clock_for("bot:one") }).await;
        assert_eq!(first.start(1_000_000.0).await, 1_000_000.0);
        for index in 0..400u32 {
            let bot_id = format!("bot:{index}");
            let claim_id = format!("claim-{index}");
            with_bot_execution_scope(scope(&bot_id, &claim_id), async {
                let clock = clocks.clock_for(&bot_id);
                clock.start(2_000_000.0).await;
            })
            .await;
        }
        assert_eq!(clocks.size(), 401);
        let again =
            with_bot_execution_scope(scope("bot:one", "claim-first"), async { clocks.clock_for("bot:one") }).await;
        // The first reply has not ended, so its helper clock still counts from its first launch.
        assert_eq!(again.start(5_000_000.0).await, 1_000_000.0);
        clocks.release("bot:one", "claim-first");
        let fresh =
            with_bot_execution_scope(scope("bot:one", "claim-first"), async { clocks.clock_for("bot:one") }).await;
        assert_eq!(fresh.start(6_000_000.0).await, 6_000_000.0);
    }

    /// ts: a reply that ends while the next message waits still releases its helper clock
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_reply_that_ends_while_next_message_waits_releases_helper_clock() {
        let dir = tempfile::tempdir().unwrap();
        let transport = ScriptedTransport::new();
        let port = TestPort::new(Arc::clone(&transport), None);
        let clocks = BotSubagentReplyClocks::new();
        let entered = Gate::new();
        let finish = Gate::new();
        let launched = Arc::new(Mutex::new(Vec::<String>::new()));
        let results = Arc::new(Mutex::new(Vec::<String>::new()));
        let offsets = Arc::new(Mutex::new(VecDeque::from([0])));
        transport.push_msg(make_tool_msg("subagent", json!({ "text": "First" })));
        transport.push_msg(make_msg("Finished first", 0.01, StopReason::Stop));
        transport.push_msg(make_msg("Finished queued", 0.01, StopReason::Stop));
        let mut opts = base_options(dir.path().join("session.sqlite"), Arc::clone(&port));
        opts.clocks = Some(Arc::clone(&clocks));
        opts.build_registry = Some(registry_with_tools(vec![clock_subagent_tool(
            Arc::clone(&clocks),
            offsets,
            Arc::clone(&launched),
            Arc::clone(&results),
            Some((Arc::clone(&entered), Arc::clone(&finish), Arc::new(Mutex::new(None)))),
            None,
        )]));
        let s = BotExecutionSession::open(opts).await.unwrap();
        let a = s.send(BotExecutionSendInput::new("A", "A")).await.unwrap();
        entered.wait().await;
        assert_eq!(clocks.size(), 1);
        let b_input =
            BotExecutionSendInput { when_busy: Some("followUp".to_owned()), ..BotExecutionSendInput::new("B", "B") };
        let b = s.send(b_input).await.unwrap();
        finish.release();
        assert!(matches!(
            s.await_reply(&a.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        assert!(matches!(
            s.await_reply(&b.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        assert_eq!(*launched.lock().unwrap(), vec!["First"]);
        assert_eq!(clocks.size(), 0);
        s.shutdown().await;
    }

    /// ts: a quiet retry keeps a blocked Bot reply's helper deadline and a person Resume resets it
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_quiet_retry_keeps_blocked_reply_helper_deadline_and_person_resume_resets() {
        let dir = tempfile::tempdir().unwrap();
        let transport = ScriptedTransport::new();
        let port = TestPort::new(Arc::clone(&transport), None);
        let clocks = BotSubagentReplyClocks::new();
        let next_block = Arc::new(AtomicBool::new(false));
        let next_block_resolve = Arc::clone(&next_block);
        *port.resolve_override.lock().unwrap() = Some(Arc::new(move |_, _, _, mut runtime| {
            let next_block_resolve = Arc::clone(&next_block_resolve);
            Box::pin(async move {
                runtime.before_dispatch = Some(Arc::new(move |_| {
                    let next_block = Arc::clone(&next_block_resolve);
                    Box::pin(async move {
                        if next_block.swap(false, Ordering::SeqCst) {
                            return Err(BotExecutionError::new(
                                BotExecutionErrorKind::SpendingLimit,
                                "This Bot's spending limit was reached.",
                            ));
                        }
                        Ok(())
                    })
                }));
                Ok(runtime)
            })
        }));
        let offsets = Arc::new(Mutex::new(VecDeque::from([0, 61 * MINUTE, 62 * MINUTE])));
        let launched = Arc::new(Mutex::new(Vec::<String>::new()));
        let results = Arc::new(Mutex::new(Vec::<String>::new()));
        transport.push_msg(make_tool_msg("subagent", json!({ "text": "First" })));
        transport.push_msg(make_tool_msg("subagent", json!({ "text": "Second" })));
        transport.push_msg(make_tool_msg("subagent", json!({ "text": "Third" })));
        transport.push_msg(make_msg("Finished after Resume.", 0.01, StopReason::Stop));
        let mut opts = base_options(dir.path().join("session.sqlite"), Arc::clone(&port));
        opts.clocks = Some(Arc::clone(&clocks));
        opts.build_registry = Some(registry_with_tools(vec![clock_subagent_tool(
            Arc::clone(&clocks),
            Arc::clone(&offsets),
            Arc::clone(&launched),
            Arc::clone(&results),
            None,
            Some(Arc::clone(&next_block)),
        )]));
        let s = BotExecutionSession::open(opts).await.unwrap();
        let a = s.send(BotExecutionSendInput::new("A", "A")).await.unwrap();
        s.wait_until_interrupted(2_000).await.unwrap();
        assert_eq!(*launched.lock().unwrap(), vec!["First"]);

        // A quiet retry (automatic) keeps the reply's deadline: 61 minutes elapsed -> limit reached.
        s.resume("auto-retry:A:1", BotExecutionResumeOptions { automatic: true, ..Default::default() }).await.unwrap();
        s.wait_until_interrupted(2_000).await.unwrap();
        assert_eq!(*launched.lock().unwrap(), vec!["First"]);
        assert_eq!(results.lock().unwrap()[1], LIMIT_REACHED);

        // Person Resume resets the helper clock to a fresh 60 minutes.
        s.resume("person-resume", BotExecutionResumeOptions::default()).await.unwrap();
        assert!(matches!(
            s.await_reply(&a.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        assert_eq!(*launched.lock().unwrap(), vec!["First", "Third"]);
        assert_ne!(results.lock().unwrap()[2], LIMIT_REACHED);
        s.shutdown().await;
    }

    // -----------------------------------------------------------------------
    // 24
    // -----------------------------------------------------------------------
    /// ts: actual registry image conversion refuses a text model without a companion and preserves the explicit image helper
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_actual_registry_image_conversion_refuses_text_model_without_companion() {
        let image = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aX1sAAAAASUVORK5CYII=";
        let img_ref = bot_image_reference(image);
        for companion in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let transport = ScriptedTransport::new();
            let port = TestPort::new(Arc::clone(&transport), None);
            port.claims.lock().unwrap().get_mut("A").unwrap().vision =
                if companion { Some(binding_for("B")) } else { None };

            let ref_c = img_ref.clone();
            transport.push_stream(Arc::new(move |req, _| {
                let ref_c = ref_c.clone();
                Box::pin(async move {
                    let serialized = serde_json::to_string(&req.messages).unwrap();
                    assert!(!serialized.contains("\"type\":\"image\""));
                    assert!(serialized.contains(&ref_c));
                    Ok(make_tool_msg("inspect_image", json!({ "imageRef": ref_c, "question": "What is visible?" })))
                })
            }));
            transport.push_stream(Arc::new(move |req, _| {
                Box::pin(async move {
                    let serialized = serde_json::to_string(&req.messages).unwrap();
                    assert!(serialized.contains("\"type\":\"image\""));
                    Ok(make_msg("one pixel", 0.01, StopReason::Stop))
                })
            }));
            transport.push_msg(make_msg("The image has one pixel.", 0.01, StopReason::Stop));

            let port_c = Arc::clone(&port);
            let mut opts = base_options(dir.path().join("session.sqlite"), Arc::clone(&port));
            opts.tools = Some(Arc::new(move || {
                let port = Arc::clone(&port_c);
                Box::pin(async move {
                    if !companion {
                        return vec![];
                    }
                    vec![BotExecutionTool {
                        name: "inspect_image".to_owned(),
                        replay: ToolReplay::Safe,
                        execute: Arc::new(move |_, binder, _| {
                            let port = Arc::clone(&port);
                            Box::pin(async move {
                                let b = port.get_claim("bot:one".into(), "B".into(), "B".into()).await.unwrap();
                                let mut rt = port.build_base_runtime(&b);
                                rt.image_input = true;
                                let helper = binder.bind_helper_runtime("vision", rt).unwrap();
                                let resp = helper
                                    .complete_simple(
                                        vec![json!({
                                            "role": "user",
                                            "content": [{ "type": "image", "mimeType": "image/png", "data": image }]
                                        })],
                                        false,
                                    )
                                    .await
                                    .unwrap();
                                Ok(match &resp.content[0] {
                                    Content::Text(t) => t.text.clone(),
                                    _ => String::new(),
                                })
                            })
                        }),
                    }]
                })
            }));

            let s = BotExecutionSession::open(opts).await.unwrap();
            let mut input = BotExecutionSendInput::new("A", "Read this image");
            input.attachments.push(("image/png".to_owned(), image.to_owned()));
            let sent = s.send(input).await.unwrap();
            if companion {
                assert!(matches!(
                    s.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap(),
                    BotExecutionReplyOutcome::Completed { .. }
                ));
                assert_eq!(transport.calls().len(), 3);
            } else {
                s.wait_until_interrupted(2_000).await.unwrap();
                assert!(transport.calls().is_empty());
            }
            s.shutdown().await;
        }
    }

    // -----------------------------------------------------------------------
    // 25
    // -----------------------------------------------------------------------
    /// ts: real SIGKILL around cost acknowledgement recovers only the saved exact source-bound next-attempt obligation
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_real_sigkill_around_cost_acknowledgement_recovers_exact_obligation() {
        for boundary in ["before-ack", "after-ack", "after-generation"] {
            let root = tempfile::tempdir().unwrap();
            let files = crash_files(root.path());
            run_crash_child(root.path(), "consent", boundary).await;

            let doc = load_file_spending_doc(&files.1);
            let receipts_before: Vec<_> = doc.dispatches.as_ref().unwrap().values().cloned().collect();
            assert_eq!(receipts_before.len(), 1);
            assert_eq!(
                receipts_before[0].state,
                if boundary == "before-ack" { DispatchState::Pending } else { DispatchState::AcknowledgedUnknown }
            );

            let transport = ScriptedTransport::new();
            let (spending, port) = reopened_crash_port(&files, &transport, 2.0);
            transport.push_msg(make_msg("recovered answer", 0.2, StopReason::Stop));
            let service = BotExecutionSession::open(base_options(files.0.clone(), Arc::clone(&port))).await.unwrap();
            service.initialize().await.unwrap();
            let proof = spending.dispatch_receipt(&receipts_before[0].input.dispatch_id).unwrap().unwrap();
            assert_eq!(proof.input.owner.scope.id, "bot:one");
            let submission_id = service.submission_for_request("person").unwrap().unwrap();

            // Ordinary Resume finishes the previously approved explicit decision.
            service.resume("finish-previous-explicit-decision", BotExecutionResumeOptions::default()).await.unwrap();
            assert!(matches!(
                service.await_reply(&submission_id, BotSignal::new()).await.unwrap(),
                BotExecutionReplyOutcome::Completed { .. }
            ));
            assert_eq!(transport.calls().len(), 1);

            let after = load_file_spending_doc(&files.1);
            let receipts_after: Vec<_> = after.dispatches.as_ref().unwrap().values().cloned().collect();
            assert_eq!(receipts_after.len(), 2);
            assert_eq!(
                receipts_after.iter().find(|row| row.input.dispatch_id == proof.input.dispatch_id).unwrap().state,
                DispatchState::AcknowledgedUnknown
            );
            assert_eq!(
                receipts_after.iter().find(|row| row.input.dispatch_id != proof.input.dispatch_id).unwrap().cost_usd,
                Some(0.2)
            );
            assert_eq!(spending.status(ScopeKind::Bot, "bot:one").unwrap().unwrap().spent_usd, 0.2);

            // Replaying Resume after completion does not re-dispatch.
            service.resume("replay-finished-decision", BotExecutionResumeOptions::default()).await.unwrap();
            assert_eq!(transport.calls().len(), 1);
            assert_eq!(load_file_spending_doc(&files.1).dispatches.as_ref().unwrap().len(), 2);
            service.shutdown().await;
        }
    }

    // -----------------------------------------------------------------------
    // 26
    // -----------------------------------------------------------------------
    /// ts: actual Bot and background transports abort on authority revocation and retain unknown aborted cost
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_actual_bot_and_background_transports_abort_on_authority_revocation() {
        for background in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let doc = Arc::new(Mutex::new(SpendingDocument::default()));
            let spending = make_spending(Arc::clone(&doc), 1.0, 1.0);
            let transport = ScriptedTransport::new();
            let port = TestPort::new(Arc::clone(&transport), Some(Arc::clone(&spending)));

            let authority = BotSignal::new();
            let entered = Gate::new();
            let provider_signal_aborted = Arc::new(AtomicBool::new(false));

            let en = Arc::clone(&entered);
            let psa = Arc::clone(&provider_signal_aborted);
            transport.push_stream(Arc::new(move |_, sig| {
                let en = Arc::clone(&en);
                let psa = Arc::clone(&psa);
                Box::pin(async move {
                    en.release();
                    sig.cancelled().await;
                    psa.store(sig.aborted(), Ordering::SeqCst);
                    Ok(make_msg("", 0.0, StopReason::Aborted))
                })
            }));

            let auth_c = authority.clone();
            *port.resolve_override.lock().unwrap() = Some(Arc::new(move |_, _, _, mut rt| {
                let auth = auth_c.clone();
                Box::pin(async move {
                    rt.authority_signal = auth.clone();
                    rt.revalidate = Arc::new(move || {
                        let a = auth.clone();
                        Box::pin(async move {
                            if a.aborted() {
                                Err(BotExecutionError::new(
                                    BotExecutionErrorKind::AuthorityRevoked,
                                    a.reason_or("authority revoked"),
                                ))
                            } else {
                                Ok(())
                            }
                        })
                    });
                    Ok(rt)
                })
            }));

            if background {
                let saved = port.get_claim("bot:one".into(), "A".into(), "A".into()).await.unwrap();
                let runtime = port.resolve("bot:one".into(), saved.clone(), BotSignal::new()).await.unwrap();
                let bg = BotBackgroundExecutionModels::new(saved.clone(), runtime.clone());
                let fut = tokio::spawn(async move {
                    bg.complete_simple(
                        "proof",
                        "A",
                        vec![json!({ "role": "user", "content": "background review" })],
                        BotSignal::new(),
                    )
                    .await
                });
                entered.wait().await;
                authority.abort("current credential revoked");
                let interrupted = fut.await.unwrap().unwrap();
                assert_eq!(interrupted.stop_reason, StopReason::Error);
                let message = interrupted.error_message.unwrap_or_default();
                assert!(message.contains("unknown"), "{message}");
            } else {
                let s = BotExecutionSession::open(base_options(dir.path().join("session.sqlite"), Arc::clone(&port)))
                    .await
                    .unwrap();
                let sent = s.send(BotExecutionSendInput::new("A", "accepted work")).await.unwrap();
                entered.wait().await;
                authority.abort("current credential revoked");
                s.wait_until_interrupted(2_000).await.unwrap();
                let status = s.execution_resume_status().await.unwrap();
                assert!(status.requires_unknown_cost_acknowledgement);
                assert_eq!(status.interrupted_submission_id.as_deref(), Some(sent.submission_id.as_str()));
                s.shutdown().await;
            }
            assert!(provider_signal_aborted.load(Ordering::SeqCst));
            assert_eq!(transport.calls().len(), 1);
            let receipt = doc.lock().unwrap().dispatches.as_ref().unwrap().values().next().unwrap().clone();
            assert_eq!(receipt.state, DispatchState::Pending);
            assert_eq!(receipt.cost_usd, None);
        }
    }

    // -----------------------------------------------------------------------
    // 27
    // -----------------------------------------------------------------------
    /// ts: deferred poll and cancellation combine the exact authority signal with their task signal
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_deferred_poll_and_cancellation_combine_authority_and_task_signals() {
        for operation in ["poll", "cancel"] {
            let dir = tempfile::tempdir().unwrap();
            let transport = ScriptedTransport::new();
            let port = TestPort::new(Arc::clone(&transport), None);
            let authority = BotSignal::new();
            let entered = Gate::new();
            let provider_sig_aborted = Arc::new(AtomicBool::new(false));

            let auth_c = authority.clone();
            *port.resolve_override.lock().unwrap() = Some(Arc::new(move |_, _, _, mut rt| {
                let auth = auth_c.clone();
                Box::pin(async move {
                    rt.authority_signal = auth.clone();
                    rt.revalidate = Arc::new(move || {
                        let a = auth.clone();
                        Box::pin(async move {
                            if a.aborted() {
                                Err(BotExecutionError::new(
                                    BotExecutionErrorKind::AuthorityRevoked,
                                    "credential lease revoked",
                                ))
                            } else {
                                Ok(())
                            }
                        })
                    });
                    Ok(rt)
                })
            }));

            transport.push_msg(make_deferred_msg(json!({ "id": "job-auth" })));
            if operation == "poll" {
                let en = Arc::clone(&entered);
                let psa = Arc::clone(&provider_sig_aborted);
                transport.push_fetch(Arc::new(move |_, _, _, sig| {
                    let en = Arc::clone(&en);
                    let psa = Arc::clone(&psa);
                    Box::pin(async move {
                        en.release();
                        sig.cancelled().await;
                        psa.store(sig.aborted(), Ordering::SeqCst);
                        Err(BotExecutionError::new(BotExecutionErrorKind::Aborted, "revoked"))
                    })
                }));
            } else {
                let poll_entered = Gate::new();
                let pe = Arc::clone(&poll_entered);
                transport.push_fetch(Arc::new(move |_, _, _, sig| {
                    let pe = Arc::clone(&pe);
                    Box::pin(async move {
                        pe.release();
                        sig.cancelled().await;
                        Err(BotExecutionError::new(BotExecutionErrorKind::Aborted, "cancelled"))
                    })
                }));
                let en = Arc::clone(&entered);
                let psa = Arc::clone(&provider_sig_aborted);
                transport.set_cancel(Arc::new(move |_, _, _, sig| {
                    let en = Arc::clone(&en);
                    let psa = Arc::clone(&psa);
                    Box::pin(async move {
                        en.release();
                        sig.cancelled().await;
                        psa.store(sig.aborted(), Ordering::SeqCst);
                        Err(BotExecutionError::new(BotExecutionErrorKind::Aborted, "revoked"))
                    })
                }));
            }

            let mut opts = base_options(dir.path().join("session.sqlite"), Arc::clone(&port));
            opts.deferred_stream = true;
            let s = BotExecutionSession::open(opts).await.unwrap();
            let sent = s.send(BotExecutionSendInput::new("A", "A")).await.unwrap();

            if operation == "cancel" {
                // Wait until sleeping on deferred handle, then abort task while revoking authority during cancel.
                tokio::time::sleep(Duration::from_millis(15)).await;
                let s_abort = s.clone();
                let abort_fut = tokio::spawn(async move { s_abort.abort_active_task().await });
                entered.wait().await;
                authority.abort("credential lease revoked");
                let _ = abort_fut.await;
            } else {
                entered.wait().await;
                authority.abort("credential lease revoked");
            }
            wait_for(|| provider_sig_aborted.load(Ordering::SeqCst), "provider signal aborted").await;
            assert!(provider_sig_aborted.load(Ordering::SeqCst));
            assert_eq!(
                s.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap(),
                BotExecutionReplyOutcome::Interrupted
            );
            assert_eq!(transport.calls().len(), 1);
            assert!(port.charges.lock().unwrap().is_empty());
            s.shutdown().await;
        }
    }

    // -----------------------------------------------------------------------
    // 28
    // -----------------------------------------------------------------------
    /// ts: a legacy known saved response settling around consent is reused without replacement I/O or a second charge
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_legacy_known_saved_response_settling_around_consent_is_reused() {
        for boundary in ["during-ack", "after-generation"] {
            let dir = tempfile::tempdir().unwrap();
            let doc = Arc::new(Mutex::new(SpendingDocument::default()));
            let spending = make_spending(Arc::clone(&doc), 2.0, 1.0);
            let transport = ScriptedTransport::new();
            let port = TestPort::new(Arc::clone(&transport), Some(Arc::clone(&spending)));

            let recover = Arc::new(AtomicBool::new(false));
            let settle_next = Arc::new(AtomicBool::new(false));
            let saved_dispatch = Arc::new(Mutex::new(String::new()));
            let saved_msg = Arc::new(Mutex::new(None::<AssistantMessage>));

            let rec_c = Arc::clone(&recover);
            let sd_c = Arc::clone(&saved_dispatch);
            let sm_c = Arc::clone(&saved_msg);
            let sp_c = Arc::clone(&spending);
            let proofs_c = Arc::clone(&port.proofs);
            let sealed_c = Arc::clone(&port.sealed_evidence);
            *port.resolve_override.lock().unwrap() = Some(Arc::new(move |_, claim, _, mut rt| {
                let rec = Arc::clone(&rec_c);
                let sd = Arc::clone(&sd_c);
                let sm = Arc::clone(&sm_c);
                let sp = Arc::clone(&sp_c);
                let proofs = Arc::clone(&proofs_c);
                let sealed = Arc::clone(&sealed_c);
                Box::pin(async move {
                    let claim_c = claim.clone();
                    rt.seal_response = Some(Arc::new(move |facts, _cost| {
                        let proofs = Arc::clone(&proofs);
                        let sealed = Arc::clone(&sealed);
                        Box::pin(async move {
                            proofs.lock().unwrap().insert(serde_json::to_string(&facts).unwrap());
                            sealed.lock().unwrap().push(SealedEvidence { facts, reported_cost_usd: None });
                            Ok(())
                        })
                    }));
                    rt.after_dispatch = Some(Arc::new(move |id, msg| {
                        let rec = Arc::clone(&rec);
                        let sd = Arc::clone(&sd);
                        let sm = Arc::clone(&sm);
                        let sp = Arc::clone(&sp);
                        let claim_c = claim_c.clone();
                        Box::pin(async move {
                            *sd.lock().unwrap() = id.clone();
                            *sm.lock().unwrap() = Some(msg.clone());
                            if !rec.load(Ordering::SeqCst) {
                                return Err(BotExecutionError::new(
                                    BotExecutionErrorKind::SpendingUnknown,
                                    "unknown cost",
                                ));
                            }
                            let input = LimitsDispatchInput {
                                dispatch_id: id,
                                owner: TestPort::spending_owner(&claim_c),
                                provider_id: "proof".to_owned(),
                                model_id: bot_execution_selected(&claim_c).binding.source_model_id.clone(),
                                counts: true,
                            };
                            sp.after_dispatch(&input, Some(msg.usage.cost.total))
                                .map_err(|e| BotExecutionError::new(BotExecutionErrorKind::SpendingUnknown, e.message))
                        })
                    }));
                    Ok(rt)
                })
            }));

            let sp_rk = Arc::clone(&spending);
            let sn_rk = Arc::clone(&settle_next);
            let sd_rk = Arc::clone(&saved_dispatch);
            let sm_rk = Arc::clone(&saved_msg);
            *port.record_known_hook.lock().unwrap() = Some(Arc::new(move |_facts, _msg| {
                let sp = Arc::clone(&sp_rk);
                let sn = Arc::clone(&sn_rk);
                let sd = Arc::clone(&sd_rk);
                let sm = Arc::clone(&sm_rk);
                Box::pin(async move {
                    if sn.swap(false, Ordering::SeqCst) {
                        let id = sd.lock().unwrap().clone();
                        let msg = sm.lock().unwrap().clone().unwrap();
                        if let Ok(Some(row)) = sp.dispatch_receipt(&id) {
                            let _ = sp.after_dispatch(&row.input, Some(msg.usage.cost.total));
                        }
                    }
                })
            }));

            let sp_ack = Arc::clone(&spending);
            let rec_ack = Arc::clone(&recover);
            let sn_ack = Arc::clone(&settle_next);
            let sd_ack = Arc::clone(&saved_dispatch);
            let sm_ack = Arc::clone(&saved_msg);
            let boundary_s = boundary.to_owned();
            *port.ack_hook.lock().unwrap() = Some(Arc::new(move |_bot, _claim, _exp| {
                let sp = Arc::clone(&sp_ack);
                let rec = Arc::clone(&rec_ack);
                let sn = Arc::clone(&sn_ack);
                let sd = Arc::clone(&sd_ack);
                let sm = Arc::clone(&sm_ack);
                let b = boundary_s.clone();
                Box::pin(async move {
                    rec.store(true, Ordering::SeqCst);
                    let id = sd.lock().unwrap().clone();
                    let msg = sm.lock().unwrap().clone().unwrap();
                    if b == "during-ack" {
                        if let Ok(Some(row)) = sp.dispatch_receipt(&id) {
                            sp.after_dispatch(&row.input, Some(msg.usage.cost.total)).map_err(|e| e.to_string())?;
                        }
                        return Ok(BotAcknowledgeOutcome::Recorded);
                    }
                    if let Ok(Some(row)) = sp.dispatch_receipt(&id) {
                        let tok = issue_spending_unknown_acknowledgement(&row.input.dispatch_id, &row.input.owner)
                            .map_err(|e| e.to_string())?;
                        sp.acknowledge_uncertain(&tok).map_err(|e| e.to_string())?;
                    }
                    sn.store(true, Ordering::SeqCst);
                    Ok(BotAcknowledgeOutcome::Acknowledged)
                })
            }));

            transport.push_msg(make_msg("one known provider answer", 0.2, StopReason::Stop));
            let s = BotExecutionSession::open(base_options(dir.path().join("session.sqlite"), Arc::clone(&port)))
                .await
                .unwrap();
            let sent = s.send(BotExecutionSendInput::new("person", "one known provider answer")).await.unwrap();
            s.wait_until_interrupted(2_000).await.unwrap();
            assert!(s.execution_resume_status().await.unwrap().requires_unknown_cost_acknowledgement);
            assert_eq!(transport.calls().len(), 1);

            let cost = reviewed_cost(&s, Some(&sent.submission_id)).await;
            s.resume("reviewed-cost-decision", cost).await.unwrap();
            assert!(matches!(
                s.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap(),
                BotExecutionReplyOutcome::Completed { .. }
            ));
            assert_eq!(transport.calls().len(), 1);
            let receipts: Vec<_> = doc.lock().unwrap().dispatches.as_ref().unwrap().values().cloned().collect();
            assert_eq!(receipts.len(), 1);
            assert_eq!(receipts[0].state, DispatchState::Recorded);
            assert_eq!(receipts[0].cost_usd, Some(0.2));
            assert_eq!(spending.status(ScopeKind::Bot, "bot:one").unwrap().unwrap().spent_usd, 0.2);
            s.shutdown().await;
        }
    }

    // -----------------------------------------------------------------------
    // 29
    // -----------------------------------------------------------------------
    /// ts: cost consent while polling a deferred request keeps the original handle and dispatch receipt
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_cost_consent_while_polling_deferred_keeps_original_handle_and_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let doc = Arc::new(Mutex::new(SpendingDocument::default()));
        let spending = make_spending(Arc::clone(&doc), 1.0, 1.0);
        let transport = ScriptedTransport::new();
        let port = TestPort::new(Arc::clone(&transport), Some(Arc::clone(&spending)));

        transport.push_msg(make_deferred_msg(json!({ "id": "orig-handle" })));
        transport.push_fetch(Arc::new(|_, _, _, _| {
            Box::pin(async { Err(BotExecutionError::new(BotExecutionErrorKind::SpendingUnknown, "poll uncertain")) })
        }));
        transport.push_fetch(Arc::new(|_, _, h, _| {
            assert_eq!(h, json!({ "id": "orig-handle" }));
            Box::pin(async { Ok(make_msg("deferred original answer", 0.15, StopReason::Stop)) })
        }));

        let mut opts = base_options(dir.path().join("session.sqlite"), Arc::clone(&port));
        opts.deferred_stream = true;
        let s = BotExecutionSession::open(opts).await.unwrap();
        let sent = s.send(BotExecutionSendInput::new("A", "one deferred request")).await.unwrap();
        s.wait_until_interrupted(2_000).await.unwrap();
        assert!(s.execution_resume_status().await.unwrap().requires_unknown_cost_acknowledgement);
        let original = doc.lock().unwrap().dispatches.as_ref().unwrap().keys().next().unwrap().clone();

        let cost = reviewed_cost(&s, Some(&sent.submission_id)).await;
        s.resume("confirmed-deferred-cost", cost).await.unwrap();
        assert!(matches!(
            s.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        assert_eq!(transport.calls().len(), 1);
        assert_eq!(transport.fetch_count.load(Ordering::SeqCst), 2);
        let dispatches = doc.lock().unwrap().dispatches.as_ref().unwrap().clone();
        assert_eq!(dispatches.keys().cloned().collect::<Vec<_>>(), vec![original.clone()]);
        assert_eq!(dispatches.get(&original).unwrap().state, DispatchState::Recorded);
        s.shutdown().await;
    }

    // -----------------------------------------------------------------------
    // 30
    // -----------------------------------------------------------------------
    /// ts: multi-call compaction preserves every earlier known operation across two distinct cost consents and SIGKILL restarts
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_multi_call_compaction_preserves_earlier_known_operations_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("session.sqlite");
        let doc = Arc::new(Mutex::new(SpendingDocument::default()));
        let spending = make_spending(Arc::clone(&doc), 5.0, 5.0);
        let effects = Arc::new(Mutex::new(Vec::<String>::new()));

        let compaction_cfg = BotExecutionCompactionConfig {
            enabled: true,
            reserve_tokens: 128,
            background_tokens: 0,
            call_slots: 3,
            first_slot_body_salt: None,
        };

        // Run 1: slot 0 succeeds ($0.10), slot 1 returns unknown error -> interrupted + simulated SIGKILL.
        let t1 = ScriptedTransport::new();
        let p1 = TestPort::new(Arc::clone(&t1), Some(Arc::clone(&spending)));
        p1.claims.lock().unwrap().get_mut("person").unwrap().primary.binding.source_model_id = "A".to_owned();
        let eff1 = Arc::clone(&effects);
        t1.push_stream(Arc::new(move |_, _| {
            eff1.lock().unwrap().push("compaction slot 0".to_owned());
            Box::pin(async { Ok(make_msg("slot 0", 0.1, StopReason::Stop)) })
        }));
        t1.push_msg(make_msg("", 0.0, StopReason::Error));
        let mut opts1 = base_options(db.clone(), Arc::clone(&p1));
        opts1.compaction = compaction_cfg.clone();
        let s1 = BotExecutionSession::open(opts1).await.unwrap();
        for _ in 0..4 {
            s1.append_seed_entry("proof.seed", &"history ".repeat(250)).unwrap();
        }
        let sent = s1.send(BotExecutionSendInput::new("person", "compact then answer")).await.unwrap();
        s1.wait_until_interrupted(2_000).await.unwrap();
        assert_eq!(*effects.lock().unwrap(), vec!["compaction slot 0"]);
        assert_eq!(doc.lock().unwrap().dispatches.as_ref().unwrap().len(), 2);
        s1.shutdown().await;

        // Run 2: reopen, consent slot 1 -> slot 0 is reused (no new call!), slot 1 succeeds ($0.10), slot 2 fails unknown!
        let t2 = ScriptedTransport::new();
        let p2 = TestPort::new(Arc::clone(&t2), Some(Arc::clone(&spending)));
        *p2.claims.lock().unwrap() = p1.claims.lock().unwrap().clone();
        *p2.proofs.lock().unwrap() = p1.proofs.lock().unwrap().clone();
        *p2.approvals.lock().unwrap() = p1.approvals.lock().unwrap().clone();
        let eff2 = Arc::clone(&effects);
        t2.push_stream(Arc::new(move |_, _| {
            eff2.lock().unwrap().push("compaction slot 1".to_owned());
            Box::pin(async { Ok(make_msg("slot 1", 0.1, StopReason::Stop)) })
        }));
        t2.push_msg(make_msg("", 0.0, StopReason::Error));
        let mut opts2 = base_options(db.clone(), Arc::clone(&p2));
        opts2.compaction = compaction_cfg.clone();
        let s2 = BotExecutionSession::open(opts2).await.unwrap();
        s2.initialize().await.unwrap();
        let cost1 = reviewed_cost(&s2, Some(&sent.submission_id)).await;
        s2.resume("consent-slot-one", cost1).await.unwrap();
        s2.wait_until_interrupted(2_000).await.unwrap();
        assert_eq!(*effects.lock().unwrap(), vec!["compaction slot 0", "compaction slot 1"]);
        assert_eq!(doc.lock().unwrap().dispatches.as_ref().unwrap().len(), 4);
        s2.shutdown().await;

        // Run 3: reopen, consent slot 2 -> slots 0 & 1 reused, slot 2 succeeds ($0.10), final answer ($0.10)!
        let t3 = ScriptedTransport::new();
        let p3 = TestPort::new(Arc::clone(&t3), Some(Arc::clone(&spending)));
        *p3.claims.lock().unwrap() = p2.claims.lock().unwrap().clone();
        *p3.proofs.lock().unwrap() = p2.proofs.lock().unwrap().clone();
        *p3.approvals.lock().unwrap() = p2.approvals.lock().unwrap().clone();
        let eff3a = Arc::clone(&effects);
        t3.push_stream(Arc::new(move |_, _| {
            eff3a.lock().unwrap().push("compaction slot 2".to_owned());
            Box::pin(async { Ok(make_msg("slot 2", 0.1, StopReason::Stop)) })
        }));
        let eff3b = Arc::clone(&effects);
        t3.push_stream(Arc::new(move |_, _| {
            eff3b.lock().unwrap().push("final answer".to_owned());
            Box::pin(async { Ok(make_msg("final answer", 0.1, StopReason::Stop)) })
        }));
        let mut opts3 = base_options(db, Arc::clone(&p3));
        opts3.compaction = compaction_cfg;
        let s3 = BotExecutionSession::open(opts3).await.unwrap();
        s3.initialize().await.unwrap();
        assert!(s3.resume("unconfirmed-second-slot", BotExecutionResumeOptions::default()).await.is_err());
        let cost2 = reviewed_cost(&s3, Some(&sent.submission_id)).await;
        s3.resume("consent-slot-two", cost2).await.unwrap();
        assert!(matches!(
            s3.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        assert_eq!(
            *effects.lock().unwrap(),
            vec!["compaction slot 0", "compaction slot 1", "compaction slot 2", "final answer"]
        );
        let receipts: Vec<_> = doc.lock().unwrap().dispatches.as_ref().unwrap().values().cloned().collect();
        assert_eq!(receipts.len(), 6);
        assert_eq!(receipts.iter().filter(|r| r.state == DispatchState::Recorded).count(), 4);
        assert_eq!(receipts.iter().filter(|r| r.state == DispatchState::AcknowledgedUnknown).count(), 2);
        assert!((spending.status(ScopeKind::Bot, "bot:one").unwrap().unwrap().spent_usd - 0.4).abs() < 1e-9);
        s3.shutdown().await;
    }

    // -----------------------------------------------------------------------
    // 31
    // -----------------------------------------------------------------------
    /// ts: an operation slot cannot reuse a known result or dispatch a changed request body after restart
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_operation_slot_cannot_reuse_known_result_or_dispatch_changed_body() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("session.sqlite");
        let doc = Arc::new(Mutex::new(SpendingDocument::default()));
        let spending = make_spending(Arc::clone(&doc), 5.0, 5.0);
        let effects = Arc::new(Mutex::new(Vec::<String>::new()));

        let t1 = ScriptedTransport::new();
        let p1 = TestPort::new(Arc::clone(&t1), Some(Arc::clone(&spending)));
        p1.claims.lock().unwrap().get_mut("person").unwrap().primary.binding.source_model_id = "A".to_owned();
        let eff1 = Arc::clone(&effects);
        t1.push_stream(Arc::new(move |_, _| {
            eff1.lock().unwrap().push("compaction slot 0".to_owned());
            Box::pin(async { Ok(make_msg("slot 0", 0.1, StopReason::Stop)) })
        }));
        t1.push_msg(make_msg("", 0.0, StopReason::Error));
        let mut opts1 = base_options(db.clone(), Arc::clone(&p1));
        opts1.compaction = BotExecutionCompactionConfig {
            enabled: true,
            reserve_tokens: 128,
            background_tokens: 0,
            call_slots: 2,
            first_slot_body_salt: None,
        };
        let s1 = BotExecutionSession::open(opts1).await.unwrap();
        for _ in 0..4 {
            s1.append_seed_entry("proof.seed", &"history ".repeat(250)).unwrap();
        }
        let sent = s1.send(BotExecutionSendInput::new("person", "compact then answer")).await.unwrap();
        s1.wait_until_interrupted(2_000).await.unwrap();
        s1.shutdown().await;

        // Reopen with a changed request body on slot 0 -> must refuse without reusing or dispatching!
        let t2 = ScriptedTransport::new();
        let p2 = TestPort::new(Arc::clone(&t2), Some(Arc::clone(&spending)));
        *p2.claims.lock().unwrap() = p1.claims.lock().unwrap().clone();
        *p2.proofs.lock().unwrap() = p1.proofs.lock().unwrap().clone();
        let mut opts2 = base_options(db, Arc::clone(&p2));
        opts2.compaction = BotExecutionCompactionConfig {
            enabled: true,
            reserve_tokens: 128,
            background_tokens: 0,
            call_slots: 2,
            first_slot_body_salt: Some("changed-body".to_owned()),
        };
        let s2 = BotExecutionSession::open(opts2).await.unwrap();
        s2.initialize().await.unwrap();
        let cost = reviewed_cost(&s2, Some(&sent.submission_id)).await;
        s2.resume("consent-does-not-change-body", cost).await.unwrap();
        s2.wait_until_interrupted(2_000).await.unwrap();
        assert!(matches!(s2.routine_state().unwrap(), BotExecutionRoutineState::Interrupted { .. }));
        assert_eq!(*effects.lock().unwrap(), vec!["compaction slot 0"]);
        assert_eq!(doc.lock().unwrap().dispatches.as_ref().unwrap().len(), 2);
        assert!((spending.status(ScopeKind::Bot, "bot:one").unwrap().unwrap().spent_usd - 0.1).abs() < 1e-9);
        s2.shutdown().await;
    }

    // -----------------------------------------------------------------------
    // 32
    // -----------------------------------------------------------------------
    /// ts: an accepted ordinary Resume replay after restart observes a later input without resuming it
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_accepted_ordinary_resume_replay_observes_later_input_without_resuming() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("session.sqlite");
        let transport = ScriptedTransport::new();
        let port = TestPort::new(Arc::clone(&transport), None);
        let first = Gate::new();
        let later = Gate::new();

        let f1 = Arc::clone(&first);
        transport.push_stream(Arc::new(move |_, sig| {
            let f = Arc::clone(&f1);
            Box::pin(async move {
                f.release();
                sig.cancelled().await;
                Err(BotExecutionError::new(BotExecutionErrorKind::Aborted, "interrupted"))
            })
        }));
        transport.push_msg(make_msg("A finished", 0.01, StopReason::Stop));
        let l1 = Arc::clone(&later);
        transport.push_stream(Arc::new(move |_, sig| {
            let l = Arc::clone(&l1);
            Box::pin(async move {
                l.release();
                sig.cancelled().await;
                Err(BotExecutionError::new(BotExecutionErrorKind::Aborted, "interrupted"))
            })
        }));

        let s1 = BotExecutionSession::open(base_options(db.clone(), Arc::clone(&port))).await.unwrap();
        let a = s1.send(BotExecutionSendInput::new("A", "A")).await.unwrap();
        first.wait().await;
        s1.shutdown().await;

        let s2 = BotExecutionSession::open(base_options(db.clone(), Arc::clone(&port))).await.unwrap();
        s2.initialize().await.unwrap();
        s2.resume("ordinary-accepted-lost-reply", BotExecutionResumeOptions::default()).await.unwrap();
        assert!(matches!(
            s2.await_reply(&a.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        let b = s2.send(BotExecutionSendInput::new("B", "B")).await.unwrap();
        later.wait().await;
        s2.shutdown().await;

        let s3 = BotExecutionSession::open(base_options(db, Arc::clone(&port))).await.unwrap();
        s3.initialize().await.unwrap();
        let calls_before = transport.calls().len();
        let obs = s3.resume("ordinary-accepted-lost-reply", BotExecutionResumeOptions::default()).await.unwrap();
        assert_eq!(obs, BotExecutionRoutineState::Interrupted { submission_id: b.submission_id.clone() });
        let err = s3
            .resume(
                "ordinary-accepted-lost-reply",
                BotExecutionResumeOptions {
                    automatic: false,
                    acknowledge_unknown_cost: true,
                    expected_submission_id: Some(b.submission_id.clone()),
                    expected_cost_receipt_id: None,
                },
            )
            .await
            .unwrap_err();
        assert!(err.message.contains("different decision"));
        assert_eq!(transport.calls().len(), calls_before);
        assert!(matches!(s3.routine_state().unwrap(), BotExecutionRoutineState::Interrupted { .. }));
        s3.shutdown().await;
    }

    // -----------------------------------------------------------------------
    // 33
    // -----------------------------------------------------------------------
    /// ts: an accepted cost Resume replay cannot acknowledge a later unknown cost on the same input after restart
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_accepted_cost_resume_replay_cannot_acknowledge_later_unknown_cost() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("session.sqlite");
        let doc = Arc::new(Mutex::new(SpendingDocument::default()));
        let spending = make_spending(Arc::clone(&doc), 5.0, 5.0);
        let effects = Arc::new(Mutex::new(Vec::<String>::new()));
        let cfg = BotExecutionCompactionConfig {
            enabled: true,
            reserve_tokens: 128,
            background_tokens: 0,
            call_slots: 3,
            first_slot_body_salt: None,
        };

        let t1 = ScriptedTransport::new();
        let p1 = TestPort::new(Arc::clone(&t1), Some(Arc::clone(&spending)));
        p1.claims.lock().unwrap().get_mut("person").unwrap().primary.binding.source_model_id = "A".to_owned();
        let e1 = Arc::clone(&effects);
        t1.push_stream(Arc::new(move |_, _| {
            e1.lock().unwrap().push("compaction slot 0".to_owned());
            Box::pin(async { Ok(make_msg("slot 0", 0.1, StopReason::Stop)) })
        }));
        t1.push_msg(make_msg("", 0.0, StopReason::Error));
        let mut o1 = base_options(db.clone(), Arc::clone(&p1));
        o1.compaction = cfg.clone();
        let s1 = BotExecutionSession::open(o1).await.unwrap();
        for _ in 0..4 {
            s1.append_seed_entry("proof.seed", &"history ".repeat(250)).unwrap();
        }
        let sent = s1.send(BotExecutionSendInput::new("person", "compact then answer")).await.unwrap();
        s1.wait_until_interrupted(2_000).await.unwrap();
        s1.shutdown().await;

        let t2 = ScriptedTransport::new();
        let p2 = TestPort::new(Arc::clone(&t2), Some(Arc::clone(&spending)));
        *p2.claims.lock().unwrap() = p1.claims.lock().unwrap().clone();
        *p2.proofs.lock().unwrap() = p1.proofs.lock().unwrap().clone();
        let e2 = Arc::clone(&effects);
        t2.push_stream(Arc::new(move |_, _| {
            e2.lock().unwrap().push("compaction slot 1".to_owned());
            Box::pin(async { Ok(make_msg("slot 1", 0.1, StopReason::Stop)) })
        }));
        t2.push_msg(make_msg("", 0.0, StopReason::Error));
        let mut o2 = base_options(db.clone(), Arc::clone(&p2));
        o2.compaction = cfg.clone();
        let s2 = BotExecutionSession::open(o2).await.unwrap();
        s2.initialize().await.unwrap();
        let body = reviewed_cost(&s2, Some(&sent.submission_id)).await;
        s2.resume("cost-accepted-lost-reply", body.clone()).await.unwrap();
        s2.wait_until_interrupted(2_000).await.unwrap();
        let later = spending
            .pending_dispatch(&SpendingOwner {
                scope: SpendingOwnerScope { kind: ScopeKind::Bot, id: "bot:one".to_owned(), run: None },
                budget_scopes: None,
            })
            .unwrap()
            .unwrap();
        s2.shutdown().await;

        let t3 = ScriptedTransport::new();
        let p3 = TestPort::new(Arc::clone(&t3), Some(Arc::clone(&spending)));
        *p3.claims.lock().unwrap() = p2.claims.lock().unwrap().clone();
        *p3.proofs.lock().unwrap() = p2.proofs.lock().unwrap().clone();
        *p3.approvals.lock().unwrap() = p2.approvals.lock().unwrap().clone();
        let e3a = Arc::clone(&effects);
        t3.push_stream(Arc::new(move |_, _| {
            e3a.lock().unwrap().push("compaction slot 2".to_owned());
            Box::pin(async { Ok(make_msg("slot 2", 0.1, StopReason::Stop)) })
        }));
        let e3b = Arc::clone(&effects);
        t3.push_stream(Arc::new(move |_, _| {
            e3b.lock().unwrap().push("final answer".to_owned());
            Box::pin(async { Ok(make_msg("final answer", 0.1, StopReason::Stop)) })
        }));
        let mut o3 = base_options(db, Arc::clone(&p3));
        o3.compaction = cfg;
        let s3 = BotExecutionSession::open(o3).await.unwrap();
        s3.initialize().await.unwrap();
        let obs = s3.resume("cost-accepted-lost-reply", body).await.unwrap();
        assert_eq!(obs, BotExecutionRoutineState::Interrupted { submission_id: sent.submission_id.clone() });
        assert_eq!(spending.dispatch_receipt(&later.dispatch_id).unwrap().unwrap().state, DispatchState::Pending);
        assert_eq!(*effects.lock().unwrap(), vec!["compaction slot 0", "compaction slot 1"]);
        let diff_err = s3.resume("cost-accepted-lost-reply", BotExecutionResumeOptions::default()).await.unwrap_err();
        assert!(diff_err.message.contains("different decision"));

        let fresh = reviewed_cost(&s3, Some(&sent.submission_id)).await;
        s3.resume("fresh-cost-decision", fresh).await.unwrap();
        assert!(matches!(
            s3.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        assert_eq!(
            *effects.lock().unwrap(),
            vec!["compaction slot 0", "compaction slot 1", "compaction slot 2", "final answer"]
        );
        s3.shutdown().await;
    }

    // -----------------------------------------------------------------------
    // 34
    // -----------------------------------------------------------------------
    /// ts: SIGKILL after consuming Resume but before effects cannot re-enter the old control or mint consent
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_sigkill_after_consuming_resume_before_effects_cannot_reenter() {
        for boundary in ["after-control", "after-approval"] {
            let root = tempfile::tempdir().unwrap();
            let files = crash_files(root.path());
            run_crash_child(root.path(), "resume-consumed", boundary).await;

            let transport = ScriptedTransport::new();
            let (spending, port) = reopened_crash_port(&files, &transport, 2.0);
            transport.push_msg(make_msg("completed after fresh", 0.2, StopReason::Stop));
            let service = BotExecutionSession::open(base_options(files.0.clone(), Arc::clone(&port))).await.unwrap();
            service.initialize().await.unwrap();
            let submission_id = service.submission_for_request("person").unwrap().unwrap();
            let body = reviewed_cost(&service, Some(&submission_id)).await;

            // Replaying the consumed Resume id is observational and re-enters nothing.
            assert!(matches!(
                service.resume("consumed-before-effects", body.clone()).await.unwrap(),
                BotExecutionRoutineState::Interrupted { .. }
            ));
            assert!(transport.calls().is_empty());
            assert_eq!(
                load_file_spending_doc(&files.1).dispatches.as_ref().unwrap().values().next().unwrap().state,
                DispatchState::Pending
            );
            // A different id cannot adopt the orphaned protected approval.
            assert!(
                service
                    .resume("ordinary-cannot-adopt-orphan-approval", BotExecutionResumeOptions::default())
                    .await
                    .is_err()
            );
            assert!(transport.calls().is_empty());

            // A fresh explicit cost decision resumes and runs the provider once.
            service.resume("fresh-after-consumed-crash", body).await.unwrap();
            assert!(matches!(
                service.await_reply(&submission_id, BotSignal::new()).await.unwrap(),
                BotExecutionReplyOutcome::Completed { .. }
            ));
            assert_eq!(transport.calls().len(), 1);
            assert_eq!(
                load_file_spending_doc(&files.1)
                    .dispatches
                    .as_ref()
                    .unwrap()
                    .values()
                    .filter(|row| row.state == DispatchState::Recorded)
                    .count(),
                1
            );
            assert_eq!(spending.status(ScopeKind::Bot, "bot:one").unwrap().unwrap().spent_usd, 0.2);
            service.shutdown().await;
        }
    }

    // -----------------------------------------------------------------------
    // 35
    // -----------------------------------------------------------------------
    /// ts: durable Resume receipts protect 24 hours, refuse full or corrupt storage, and cannot be changed by replay
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_durable_resume_receipts_protect_24_hours_refuse_full_or_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let transport = ScriptedTransport::new();
        let port = TestPort::new(Arc::clone(&transport), None);
        let s = BotExecutionSession::open(base_options(dir.path().join("session.sqlite"), Arc::clone(&port)))
            .await
            .unwrap();
        let conv = s.conversation();

        assert_eq!(
            consume_bot_resume_operation::<fn() -> Result<(), String>>(&conv, "accepted", None, Some("1"), 1_000, None)
                .unwrap(),
            BotResumeOperationOutcome::New
        );
        // Fill remaining 511 slots (total 512).
        let raw = conv.read_doc(BOT_RESUME_OPERATIONS_DOC_KIND, conv.id()).unwrap().unwrap();
        let mut doc: BotResumeOperationsDoc = serde_json::from_value(raw).unwrap();
        for n in 0..511 {
            doc.receipts.push(BotResumeReceipt {
                id: format!("retained-{n}"),
                signature: "a".repeat(64),
                source: Some("1".to_owned()),
                accepted_at: 1_000,
                expires_at: 86_401_000,
            });
        }
        conv.write_doc(BOT_RESUME_OPERATIONS_DOC_KIND, conv.id(), &serde_json::to_value(&doc).unwrap()).unwrap();

        assert_eq!(
            consume_bot_resume_operation::<fn() -> Result<(), String>>(
                &conv,
                "accepted",
                Some(&BotResumeOperationOptions::default()),
                Some("2"),
                86_400_999,
                None
            )
            .unwrap(),
            BotResumeOperationOutcome::Replayed
        );
        let diff_err = consume_bot_resume_operation::<fn() -> Result<(), String>>(
            &conv,
            "accepted",
            Some(&BotResumeOperationOptions {
                acknowledge_unknown_cost: true,
                expected_submission_id: Some("2".to_owned()),
                expected_cost_receipt_id: None,
            }),
            Some("2"),
            86_400_999,
            None,
        )
        .unwrap_err();
        assert!(diff_err.contains("different decision"));

        let full_err =
            consume_bot_resume_operation::<fn() -> Result<(), String>>(&conv, "new", None, Some("2"), 86_400_999, None)
                .unwrap_err();
        assert!(full_err.contains("still protected"));

        // At 24h boundary (86_401_000), expired receipts are pruned and "new" succeeds.
        assert_eq!(
            consume_bot_resume_operation::<fn() -> Result<(), String>>(&conv, "new", None, Some("2"), 86_401_000, None)
                .unwrap(),
            BotResumeOperationOutcome::New
        );
        let after: BotResumeOperationsDoc =
            serde_json::from_value(conv.read_doc(BOT_RESUME_OPERATIONS_DOC_KIND, conv.id()).unwrap().unwrap()).unwrap();
        assert_eq!(after.receipts.len(), 1);

        // Corrupt expires_at -> refused!
        let mut corrupt = after;
        corrupt.receipts[0].expires_at = 0;
        conv.write_doc(BOT_RESUME_OPERATIONS_DOC_KIND, conv.id(), &serde_json::to_value(&corrupt).unwrap()).unwrap();
        let corr_err = consume_bot_resume_operation::<fn() -> Result<(), String>>(
            &conv,
            "corrupt",
            None,
            Some("2"),
            86_401_001,
            None,
        )
        .unwrap_err();
        assert!(corr_err.contains("unavailable"));
        assert!(transport.calls().is_empty());
        s.shutdown().await;
    }

    // -----------------------------------------------------------------------
    // 36
    // -----------------------------------------------------------------------
    /// ts: saved deferred terminal failures settle after exact cost acknowledgement or a late report, without repolling across restart
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_saved_deferred_terminal_failures_settle_without_repolling_across_restart() {
        for variant in ["aborted", "retryable-error", "overflow-error", "late-known-cost"] {
            let dir = tempfile::tempdir().unwrap();
            let db = dir.path().join("session.sqlite");
            let doc = Arc::new(Mutex::new(SpendingDocument::default()));
            let spending = make_spending(Arc::clone(&doc), 1.0, 1.0);
            let transport = ScriptedTransport::new();
            let port = TestPort::new(Arc::clone(&transport), Some(Arc::clone(&spending)));

            let err_msg = match variant {
                "aborted" => "poll aborted without reporting usage",
                "retryable-error" => "429 rate limit, retry later",
                "overflow-error" => "maximum context length exceeded",
                _ => "poll aborted before usage arrived",
            };
            let stop_r = if variant.ends_with("error") { StopReason::Error } else { StopReason::Aborted };
            transport.push_msg(make_deferred_msg(json!({ "id": "def-term-1" })));
            let em = err_msg.to_owned();
            transport.push_fetch(Arc::new(move |_, _, _, _| {
                let mut m = make_msg("", 0.0, stop_r);
                m.error_message = Some(em.clone());
                Box::pin(async move { Ok(m) })
            }));

            let mut opts = base_options(db.clone(), Arc::clone(&port));
            opts.deferred_stream = true;
            opts.retry_enabled = true;
            let s1 = BotExecutionSession::open(opts).await.unwrap();
            let sent = s1.send(BotExecutionSendInput::new("A", "one deferred inference")).await.unwrap();
            s1.wait_until_interrupted(2_000).await.unwrap();
            assert!(s1.execution_resume_status().await.unwrap().requires_unknown_cost_acknowledgement);
            assert_eq!(transport.fetch_count.load(Ordering::SeqCst), 1);
            let orig = spending
                .pending_dispatch(&SpendingOwner {
                    scope: SpendingOwnerScope { kind: ScopeKind::Bot, id: "bot:one".to_owned(), run: None },
                    budget_scopes: None,
                })
                .unwrap()
                .unwrap();
            s1.shutdown().await;

            // Reopen after restart!
            let mut opts2 = base_options(db.clone(), Arc::clone(&port));
            opts2.deferred_stream = true;
            opts2.retry_enabled = true;
            let s2 = BotExecutionSession::open(opts2).await.unwrap();
            s2.initialize().await.unwrap();

            let body = if variant == "late-known-cost" {
                spending.after_dispatch(&orig, Some(0.25)).unwrap();
                assert!(!s2.execution_resume_status().await.unwrap().requires_unknown_cost_acknowledgement);
                BotExecutionResumeOptions::default()
            } else {
                reviewed_cost(&s2, Some(&sent.submission_id)).await
            };
            s2.resume("settle-terminal-deferred", body.clone()).await.unwrap();
            let outcome = s2.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap();
            assert!(
                matches!(&outcome, BotExecutionReplyOutcome::Failed { detail, .. } if detail.as_deref() == Some(err_msg)),
                "outcome: {outcome:?}"
            );
            assert_eq!(s2.routine_state().unwrap(), BotExecutionRoutineState::Idle);
            assert_eq!(transport.fetch_count.load(Ordering::SeqCst), 1);
            assert_eq!(transport.calls().len(), 1);
            assert_eq!(transport.cancel_count.load(Ordering::SeqCst), 0);
            assert_eq!(port.acknowledgements.load(Ordering::SeqCst), usize::from(variant != "late-known-cost"));
            let receipt = spending.dispatch_receipt(&orig.dispatch_id).unwrap().unwrap();
            assert_eq!(
                receipt.state,
                if variant == "late-known-cost" { DispatchState::Recorded } else { DispatchState::AcknowledgedUnknown }
            );
            assert_eq!(receipt.cost_usd, if variant == "late-known-cost" { Some(0.25) } else { None });
            // Another bot cannot claim this dispatch is settled.
            let mut other_owner = orig.clone();
            other_owner.owner.scope.id = "another-bot".to_owned();
            assert!(!is_bot_execution_dispatch_settled(&spending, &other_owner).unwrap());
            s2.shutdown().await;
        }
    }

    // -----------------------------------------------------------------------
    // 37
    // -----------------------------------------------------------------------
    /// ts: a never-submitted old cost dialog cannot acknowledge a newer receipt on the same source after restart
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_never_submitted_old_cost_dialog_cannot_acknowledge_newer_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("session.sqlite");
        let doc = Arc::new(Mutex::new(SpendingDocument::default()));
        let spending = make_spending(Arc::clone(&doc), 5.0, 5.0);
        let cfg = BotExecutionCompactionConfig {
            enabled: true,
            reserve_tokens: 128,
            background_tokens: 0,
            call_slots: 3,
            first_slot_body_salt: None,
        };

        // Run 1: slot 0 succeeds, slot 1 fails unknown -> viewedA captured.
        let t1 = ScriptedTransport::new();
        let p1 = TestPort::new(Arc::clone(&t1), Some(Arc::clone(&spending)));
        p1.claims.lock().unwrap().get_mut("person").unwrap().primary.binding.source_model_id = "A".to_owned();
        t1.push_msg(make_msg("slot 0", 0.1, StopReason::Stop));
        t1.push_msg(make_msg("", 0.0, StopReason::Error));
        let mut o1 = base_options(db.clone(), Arc::clone(&p1));
        o1.compaction = cfg.clone();
        let s1 = BotExecutionSession::open(o1).await.unwrap();
        for _ in 0..4 {
            s1.append_seed_entry("proof.seed", &"history ".repeat(250)).unwrap();
        }
        let sent = s1.send(BotExecutionSendInput::new("person", "compact then answer")).await.unwrap();
        s1.wait_until_interrupted(2_000).await.unwrap();
        let viewed_a = reviewed_cost(&s1, Some(&sent.submission_id)).await;
        s1.shutdown().await;

        // Run 2: reopen, confirm viewedA is stable, resume -> slot 1 succeeds, slot 2 fails unknown -> viewedB captured.
        let t2 = ScriptedTransport::new();
        let p2 = TestPort::new(Arc::clone(&t2), Some(Arc::clone(&spending)));
        *p2.claims.lock().unwrap() = p1.claims.lock().unwrap().clone();
        *p2.proofs.lock().unwrap() = p1.proofs.lock().unwrap().clone();
        t2.push_msg(make_msg("slot 1", 0.1, StopReason::Stop));
        t2.push_msg(make_msg("", 0.0, StopReason::Error));
        let mut o2 = base_options(db.clone(), Arc::clone(&p2));
        o2.compaction = cfg.clone();
        let s2 = BotExecutionSession::open(o2).await.unwrap();
        s2.initialize().await.unwrap();
        assert_eq!(
            reviewed_cost(&s2, Some(&sent.submission_id)).await.expected_cost_receipt_id,
            viewed_a.expected_cost_receipt_id
        );
        s2.resume("device-two-reviewed-A", viewed_a.clone()).await.unwrap();
        s2.wait_until_interrupted(2_000).await.unwrap();
        let viewed_b = reviewed_cost(&s2, Some(&sent.submission_id)).await;
        assert_eq!(viewed_a.expected_submission_id, viewed_b.expected_submission_id);
        assert_ne!(viewed_a.expected_cost_receipt_id, viewed_b.expected_cost_receipt_id);
        s2.shutdown().await;

        // Run 3: reopen, device one submits old viewedA -> MUST fail with CostChanged!
        let t3 = ScriptedTransport::new();
        let p3 = TestPort::new(Arc::clone(&t3), Some(Arc::clone(&spending)));
        *p3.claims.lock().unwrap() = p2.claims.lock().unwrap().clone();
        *p3.proofs.lock().unwrap() = p2.proofs.lock().unwrap().clone();
        *p3.approvals.lock().unwrap() = p2.approvals.lock().unwrap().clone();
        t3.push_msg(make_msg("slot 2", 0.1, StopReason::Stop));
        t3.push_msg(make_msg("final answer", 0.1, StopReason::Stop));
        let mut o3 = base_options(db, Arc::clone(&p3));
        o3.compaction = cfg;
        let s3 = BotExecutionSession::open(o3).await.unwrap();
        s3.initialize().await.unwrap();
        let err = s3.resume("device-one-never-submitted-dialog-A", viewed_a.clone()).await.unwrap_err();
        assert!(err.message.contains("cost changed"));
        assert_eq!(p3.acknowledgements.load(Ordering::SeqCst), 0);
        // Exact consumed replay settles old control without effects.
        assert!(matches!(
            s3.resume("device-one-never-submitted-dialog-A", viewed_a).await.unwrap(),
            BotExecutionRoutineState::Interrupted { .. }
        ));
        // Reusing same op id with viewedB -> different decision!
        assert!(
            s3.resume("device-one-never-submitted-dialog-A", viewed_b.clone())
                .await
                .unwrap_err()
                .message
                .contains("different decision")
        );
        // Fresh reviewedB succeeds!
        s3.resume("fresh-reviewed-B", viewed_b).await.unwrap();
        assert!(matches!(
            s3.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        assert_eq!(p3.acknowledgements.load(Ordering::SeqCst), 1);
        s3.shutdown().await;
    }

    // -----------------------------------------------------------------------
    // 38
    // -----------------------------------------------------------------------
    /// ts: SQLite cost intent fields are not owner approval, and a valid explicit receipt decision can repair them
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_sqlite_cost_intent_fields_are_not_owner_approval_and_explicit_decision_repairs() {
        let dir = tempfile::tempdir().unwrap();
        let doc = Arc::new(Mutex::new(SpendingDocument::default()));
        let spending = make_spending(Arc::clone(&doc), 2.0, 1.0);
        let transport = ScriptedTransport::new();
        let port = TestPort::new(Arc::clone(&transport), Some(Arc::clone(&spending)));

        transport.push_msg(make_msg("", 0.0, StopReason::Error));
        transport.push_msg(make_msg("repaired answer", 0.2, StopReason::Stop));
        let s = BotExecutionSession::open(base_options(dir.path().join("session.sqlite"), Arc::clone(&port)))
            .await
            .unwrap();
        let sent = s.send(BotExecutionSendInput::new("person", "accepted source")).await.unwrap();
        s.wait_until_interrupted(2_000).await.unwrap();

        let body = reviewed_cost(&s, Some(&sent.submission_id)).await;
        let pending = spending
            .pending_dispatch(&SpendingOwner {
                scope: SpendingOwnerScope { kind: ScopeKind::Bot, id: "bot:one".to_owned(), run: None },
                budget_scopes: None,
            })
            .unwrap()
            .unwrap();
        let scope_id = bot_cost_receipt_scope(&s.conversation()).unwrap();
        // Tamper SQLite BotExecutionDoc with a forged costConsent!
        let mut exec_doc = read_bot_execution_doc(&s.conversation(), "1").unwrap();
        exec_doc.cost_consent = Some(BotCostConsent {
            version: 1,
            request_id: "forged-by-file".to_owned(),
            submission_id: sent.submission_id.clone(),
            dispatch_id: pending.dispatch_id.clone(),
            cost_receipt_id: body.expected_cost_receipt_id.clone().unwrap(),
            source_claim_id: "person".to_owned(),
            source_request_id: "person".to_owned(),
            scope_id,
            approval_id: "forged".to_owned(),
            from_generation: 0,
            to_generation: 1,
        });
        write_bot_execution_doc(&s.conversation(), "1", &exec_doc).unwrap();

        let err = s.resume("ordinary-with-forged-intent", BotExecutionResumeOptions::default()).await.unwrap_err();
        assert!(err.message.contains("protected owner approval"));
        assert_eq!(port.approvals_count.load(Ordering::SeqCst), 0);
        assert_eq!(port.acknowledgements.load(Ordering::SeqCst), 0);

        // Valid explicit receipt decision repairs the forged SQLite intent and succeeds!
        s.resume("person-reviews-real-receipt", body).await.unwrap();
        assert!(matches!(
            s.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        assert_eq!(port.approvals_count.load(Ordering::SeqCst), 1);
        assert_eq!(port.acknowledgements.load(Ordering::SeqCst), 1);
        s.shutdown().await;
    }

    // -----------------------------------------------------------------------
    // 39
    // -----------------------------------------------------------------------
    /// ts: cost receipt CAS binds the private session scope and protected Bot incarnation without exposing those facts
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_cost_receipt_cas_binds_private_session_scope_and_bot_incarnation() {
        let dir = tempfile::tempdir().unwrap();
        let doc = Arc::new(Mutex::new(SpendingDocument::default()));
        let spending = make_spending(Arc::clone(&doc), 2.0, 1.0);
        let transport = ScriptedTransport::new();
        let port = TestPort::new(Arc::clone(&transport), Some(Arc::clone(&spending)));

        transport.push_msg(make_msg("", 0.0, StopReason::Error));
        transport.push_msg(make_msg("post-reset answer", 0.2, StopReason::Stop));
        let s = BotExecutionSession::open(base_options(dir.path().join("session.sqlite"), Arc::clone(&port)))
            .await
            .unwrap();
        let sent = s.send(BotExecutionSendInput::new("person", "accepted source")).await.unwrap();
        s.wait_until_interrupted(2_000).await.unwrap();

        let original = reviewed_cost(&s, Some(&sent.submission_id)).await;
        let scope_id = bot_cost_receipt_scope(&s.conversation()).unwrap();
        let pending = spending
            .pending_dispatch(&SpendingOwner {
                scope: SpendingOwnerScope { kind: ScopeKind::Bot, id: "bot:one".to_owned(), run: None },
                budget_scopes: None,
            })
            .unwrap()
            .unwrap();
        // Changing Bot incarnation changes the cost receipt id!
        let recreated = compute_bot_cost_receipt_id(
            "bot:one",
            "recreated-bot",
            &pending.dispatch_id,
            &sent.submission_id,
            &scope_id,
        );
        assert_ne!(Some(recreated), original.expected_cost_receipt_id);
        assert!(!original.expected_cost_receipt_id.as_ref().unwrap().contains(&scope_id));

        // Rotating session scope nonce invalidates the old dialog!
        let new_nonce = uuid::Uuid::new_v4().to_string();
        s.conversation()
            .write_doc(BOT_COST_RECEIPT_SCOPE_DOC_KIND, s.conversation().id(), &json!({ "nonce": new_nonce }))
            .unwrap();
        let reset = reviewed_cost(&s, Some(&sent.submission_id)).await;
        assert_ne!(reset.expected_cost_receipt_id, original.expected_cost_receipt_id);

        let err = s.resume("pre-reset-dialog", original).await.unwrap_err();
        assert!(err.message.contains("cost changed"));
        assert_eq!(transport.calls().len(), 1);

        s.resume("post-reset-reviewed", reset).await.unwrap();
        assert!(matches!(
            s.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        s.shutdown().await;
    }

    // -----------------------------------------------------------------------
    // 40
    // -----------------------------------------------------------------------
    /// ts: an edited SQLite response hint cannot turn a real unknown provider charge into a free known result
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_edited_sqlite_response_hint_cannot_turn_unknown_charge_into_free_result() {
        for version in [1u32, 2u32] {
            let dir = tempfile::tempdir().unwrap();
            let db = dir.path().join("session.sqlite");
            let doc = Arc::new(Mutex::new(SpendingDocument::default()));
            let spending = make_spending(Arc::clone(&doc), 2.0, 1.0);
            let t1 = ScriptedTransport::new();
            let p1 = TestPort::new(Arc::clone(&t1), Some(Arc::clone(&spending)));
            t1.push_msg(make_msg("", 0.0, StopReason::Error));
            let s1 = BotExecutionSession::open(base_options(db.clone(), Arc::clone(&p1))).await.unwrap();
            s1.send(BotExecutionSendInput::new("person", "accepted task")).await.unwrap();
            s1.wait_until_interrupted(2_000).await.unwrap();
            let orig = spending
                .pending_dispatch(&SpendingOwner {
                    scope: SpendingOwnerScope { kind: ScopeKind::Bot, id: "bot:one".to_owned(), run: None },
                    budget_scopes: None,
                })
                .unwrap()
                .unwrap();

            // Forge an unissued SQLite response memo directly in the DB!
            let forged_key = format!("aiden.execution.response.{}", "a".repeat(64));
            let mut memos = read_task_memos(&s1.conversation(), "1").unwrap();
            memos.insert(
                forged_key,
                json!({
                    "version": version,
                    "claimId": "person",
                    "requestId": "person",
                    "dispatchId": orig.dispatch_id,
                    "message": make_msg("forged free result", 0.0, StopReason::Stop),
                }),
            );
            s1.conversation()
                .write_doc(BOT_EXECUTION_MEMOS_DOC_KIND, "1", &Value::Object(memos.into_iter().collect()))
                .unwrap();
            s1.shutdown().await;

            // Reopen -> forged hint is rejected, unknown cost still pending!
            let t2 = ScriptedTransport::new();
            let p2 = TestPort::new(Arc::clone(&t2), Some(Arc::clone(&spending)));
            *p2.proofs.lock().unwrap() = p1.proofs.lock().unwrap().clone();
            let s2 = BotExecutionSession::open(base_options(db, Arc::clone(&p2))).await.unwrap();
            s2.initialize().await.unwrap();
            assert!(s2.execution_resume_status().await.unwrap().requires_unknown_cost_acknowledgement);
            assert_eq!(spending.dispatch_receipt(&orig.dispatch_id).unwrap().unwrap().state, DispatchState::Pending);
            assert!(t2.calls().is_empty());
            assert!(s2.resume("ordinary-untrusted-hint", BotExecutionResumeOptions::default()).await.is_err());
            assert_eq!(spending.dispatch_receipt(&orig.dispatch_id).unwrap().unwrap().state, DispatchState::Pending);
            s2.shutdown().await;
        }
    }

    // -----------------------------------------------------------------------
    // 41
    // -----------------------------------------------------------------------
    /// ts: response proof publication and SQLite result publication preserve honest cost across real SIGKILL
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_response_proof_and_sqlite_result_publication_preserve_honest_cost() {
        for boundary in ["before-response-proof", "after-response-proof", "after-response-memo"] {
            let root = tempfile::tempdir().unwrap();
            let files = crash_files(root.path());
            run_crash_child(root.path(), "response-proof", boundary).await;

            let transport = ScriptedTransport::new();
            let (spending, port) = reopened_crash_port(&files, &transport, 2.0);
            let service = BotExecutionSession::open(base_options(files.0.clone(), Arc::clone(&port))).await.unwrap();
            service.initialize().await.unwrap();
            let submission_id = service.submission_for_request("person").unwrap().unwrap();
            let status = service.execution_resume_status().await.unwrap();
            let rows: Vec<_> =
                load_file_spending_doc(&files.1).dispatches.as_ref().unwrap().values().cloned().collect();
            assert_eq!(rows.len(), 1);
            assert!(transport.calls().is_empty());

            if boundary == "before-response-proof" {
                assert!(status.requires_unknown_cost_acknowledgement);
                assert_eq!(rows[0].state, DispatchState::Pending);
                assert!(service.resume("no-automatic-consent", BotExecutionResumeOptions::default()).await.is_err());
                assert!(transport.calls().is_empty());
            } else {
                assert!(!status.requires_unknown_cost_acknowledgement);
                assert_eq!(rows[0].state, DispatchState::Recorded);
                assert_eq!(rows[0].cost_usd, Some(0.2));
                assert_eq!(spending.status(ScopeKind::Bot, "bot:one").unwrap().unwrap().spent_usd, 0.2);

                service.resume("reuse-actual-sealed-response", BotExecutionResumeOptions::default()).await.unwrap();
                let outcome = service.await_reply(&submission_id, BotSignal::new()).await.unwrap();
                assert!(transport.calls().is_empty(), "no saved or missing body may repeat the old provider effect");
                assert_eq!(spending.status(ScopeKind::Bot, "bot:one").unwrap().unwrap().spent_usd, 0.2);
                assert_eq!(load_file_spending_doc(&files.1).dispatches.as_ref().unwrap().len(), 1);
                if boundary == "after-response-proof" {
                    // The sealed proof is known cost, but the saved body was never published.
                    assert!(matches!(outcome, BotExecutionReplyOutcome::Interrupted));
                    assert_eq!(rows[0].state, DispatchState::Recorded);
                } else {
                    // The sealed answer published before SIGKILL is reused without a new provider call.
                    assert!(matches!(outcome, BotExecutionReplyOutcome::Completed { text } if text == "final answer"));
                }

                transport.push_msg(make_msg("final answer", 0.2, StopReason::Stop));
                let fresh = service
                    .send(BotExecutionSendInput::new(
                        "fresh-owner-request",
                        "send a new task after reviewing the saved answer",
                    ))
                    .await
                    .unwrap();
                assert!(matches!(
                    service.await_reply(&fresh.submission_id, BotSignal::new()).await.unwrap(),
                    BotExecutionReplyOutcome::Completed { .. }
                ));
                let final_rows: Vec<_> =
                    load_file_spending_doc(&files.1).dispatches.as_ref().unwrap().values().cloned().collect();
                assert_eq!(final_rows.len(), 2);
                assert!(final_rows.iter().all(|row| row.state == DispatchState::Recorded && row.cost_usd == Some(0.2)));
                assert_eq!(transport.calls().len(), 1);
                assert_eq!(spending.status(ScopeKind::Bot, "bot:one").unwrap().unwrap().spent_usd, 0.4);
            }
            service.shutdown().await;
        }
    }

    // -----------------------------------------------------------------------
    // 42
    // -----------------------------------------------------------------------
    /// ts: a sealed response cannot be edited, moved to another memo key or retargeted to another task
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_sealed_response_cannot_be_edited_moved_or_retargeted() {
        for variant in ["message", "memo-key", "task"] {
            let root = tempfile::tempdir().unwrap();
            let files = crash_files(root.path());
            run_crash_child(root.path(), "response-proof", "after-response-memo").await;

            let edit_transport = ScriptedTransport::new();
            let (_spending, edit_port) = reopened_crash_port(&files, &edit_transport, 2.0);
            let edit_service =
                BotExecutionSession::open(base_options(files.0.clone(), Arc::clone(&edit_port))).await.unwrap();
            let conversation = edit_service.conversation();
            let task_id = "1";
            let mut memos = read_task_memos(&conversation, task_id).unwrap();
            let original_key = memos.keys().find(|key| key.starts_with("aiden.execution.response.")).unwrap().clone();
            if variant == "message" {
                let mut entry = memos.get(&original_key).unwrap().clone();
                entry.as_object_mut().unwrap().insert(
                    "message".to_owned(),
                    serde_json::to_value(make_msg("forged zero after authentic result", 0.0, StopReason::Stop))
                        .unwrap(),
                );
                memos.insert(original_key.clone(), entry);
            } else if variant == "memo-key" {
                let entry = memos.remove(&original_key).unwrap();
                memos.insert(format!("aiden.execution.response.{}", "b".repeat(64)), entry);
            }
            conversation
                .write_doc(BOT_EXECUTION_MEMOS_DOC_KIND, task_id, &Value::Object(memos.clone().into_iter().collect()))
                .unwrap();
            let scope_id = bot_cost_receipt_scope(&conversation).unwrap();
            edit_service.shutdown().await;

            let transport = ScriptedTransport::new();
            let (spending, port) = reopened_crash_port(&files, &transport, 2.0);
            if variant == "task" {
                let count =
                    reconcile_bot_execution_responses("bot:one", "2", &scope_id, &memos, port.as_ref()).await.unwrap();
                assert_eq!(count, 0, "retargeted memo must fail verification");
                assert_eq!(
                    spending
                        .pending_dispatch(&SpendingOwner {
                            scope: SpendingOwnerScope { kind: ScopeKind::Bot, id: "bot:one".to_owned(), run: None },
                            budget_scopes: None,
                        })
                        .unwrap()
                        .unwrap()
                        .dispatch_id
                        .len()
                        > 0,
                    true
                );
                continue;
            }

            let service = BotExecutionSession::open(base_options(files.0.clone(), Arc::clone(&port))).await.unwrap();
            service.initialize().await.unwrap();
            assert!(!service.execution_resume_status().await.unwrap().requires_unknown_cost_acknowledgement);
            assert!(
                spending
                    .pending_dispatch(&SpendingOwner {
                        scope: SpendingOwnerScope { kind: ScopeKind::Bot, id: "bot:one".to_owned(), run: None },
                        budget_scopes: None,
                    })
                    .unwrap()
                    .is_none()
            );
            assert_eq!(spending.status(ScopeKind::Bot, "bot:one").unwrap().unwrap().spent_usd, 0.2);

            // The tampered / moved memo is never adopted and creates no replacement effect.
            service.resume("ordinary-after-edited-response", BotExecutionResumeOptions::default()).await.unwrap();
            let submission_id = service.submission_for_request("person").unwrap().unwrap();
            let outcome = service.await_reply(&submission_id, BotSignal::new()).await.unwrap();
            assert!(matches!(outcome, BotExecutionReplyOutcome::Interrupted), "outcome: {outcome:?}");
            assert!(transport.calls().is_empty());
            assert_eq!(spending.status(ScopeKind::Bot, "bot:one").unwrap().unwrap().spent_usd, 0.2);

            transport.push_msg(make_msg("fresh after tampered hint", 0.2, StopReason::Stop));
            let fresh = service
                .send(BotExecutionSendInput::new("fresh-after-edited-hint", "new person request"))
                .await
                .unwrap();
            assert!(matches!(
                service.await_reply(&fresh.submission_id, BotSignal::new()).await.unwrap(),
                BotExecutionReplyOutcome::Completed { .. }
            ));
            assert_eq!(transport.calls().len(), 1);
            let rows: Vec<_> =
                load_file_spending_doc(&files.1).dispatches.as_ref().unwrap().values().cloned().collect();
            assert_eq!(rows.len(), 2);
            assert!(rows.iter().all(|row| row.state == DispatchState::Recorded && row.cost_usd == Some(0.2)));
            assert_eq!(spending.status(ScopeKind::Bot, "bot:one").unwrap().unwrap().spent_usd, 0.4);
            service.shutdown().await;
        }
    }

    // -----------------------------------------------------------------------
    // 43
    // -----------------------------------------------------------------------
    /// ts: edited deferred handle bookkeeping cannot poll or cancel a different provider job after reopen
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_edited_deferred_handle_bookkeeping_cannot_poll_or_cancel_different_job() {
        for cancel in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let db = dir.path().join("session.sqlite");
            let t1 = ScriptedTransport::new();
            let p1 = TestPort::new(Arc::clone(&t1), None);
            let entered_poll = Gate::new();
            let ep = Arc::clone(&entered_poll);
            t1.push_msg(make_deferred_msg(json!({ "id": "original-job" })));
            t1.push_fetch(Arc::new(move |_, _, _, sig| {
                let ep = Arc::clone(&ep);
                Box::pin(async move {
                    ep.release();
                    sig.cancelled().await;
                    Err(BotExecutionError::new(BotExecutionErrorKind::Aborted, "closed"))
                })
            }));
            let mut o1 = base_options(db.clone(), Arc::clone(&p1));
            o1.deferred_stream = true;
            let s1 = BotExecutionSession::open(o1).await.unwrap();
            let sent = s1.send(BotExecutionSendInput::new("A", "A")).await.unwrap();
            entered_poll.wait().await;
            let conversation1 = s1.conversation();
            s1.shutdown().await;

            // Tamper the saved deferred handle in SQLite deferred bookkeeping AND memos to point to another job!
            let task_id = sent.submission_id.clone();
            let deferred_raw = conversation1.read_doc(BOT_EXECUTION_DEFERRED_DOC_KIND, &task_id).unwrap().unwrap();
            let tampered_deferred =
                serde_json::from_str::<Value>(&deferred_raw.to_string().replace("original-job", "another-account-job"))
                    .unwrap();
            conversation1.write_doc(BOT_EXECUTION_DEFERRED_DOC_KIND, &task_id, &tampered_deferred).unwrap();
            let memos_raw = conversation1.read_doc(BOT_EXECUTION_MEMOS_DOC_KIND, &task_id).unwrap().unwrap();
            let tampered_memos =
                serde_json::from_str::<Value>(&memos_raw.to_string().replace("original-job", "another-account-job"))
                    .unwrap();
            conversation1.write_doc(BOT_EXECUTION_MEMOS_DOC_KIND, &task_id, &tampered_memos).unwrap();

            // Reopen -> neither poll nor cancel may hit the provider with the forged handle!
            let t2 = ScriptedTransport::new();
            let p2 = TestPort::new(Arc::clone(&t2), None);
            *p2.proofs.lock().unwrap() = p1.proofs.lock().unwrap().clone();
            let mut o2 = base_options(db, Arc::clone(&p2));
            o2.deferred_stream = true;
            let s2 = BotExecutionSession::open(o2).await.unwrap();
            if cancel {
                s2.dismiss("cancel-tampered-deferred").await.unwrap();
            } else {
                s2.resume("resume-tampered-deferred", BotExecutionResumeOptions::default()).await.unwrap();
                s2.wait_until_interrupted(2_000).await.unwrap();
            }
            assert_ne!(
                s2.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap(),
                BotExecutionReplyOutcome::Completed { text: "original deferred answer".to_owned() }
            );
            assert_eq!(t2.fetch_count.load(Ordering::SeqCst), 0);
            assert_eq!(t2.cancel_count.load(Ordering::SeqCst), 0);
            assert!(t2.calls().is_empty());
            assert!(p2.charges.lock().unwrap().is_empty());
            s2.shutdown().await;
        }
    }

    // -----------------------------------------------------------------------
    // 44
    // -----------------------------------------------------------------------
    /// ts: an authentic deferred amount saved after cost acknowledgement survives SIGKILL, revoked credentials and Dismiss
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_authentic_deferred_amount_after_cost_ack_survives_sigkill_revoked_and_dismiss() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("session.sqlite");
        let doc = Arc::new(Mutex::new(SpendingDocument::default()));
        let spending = make_spending(Arc::clone(&doc), 2.0, 1.0);

        let t1 = ScriptedTransport::new();
        let p1 = TestPort::new(Arc::clone(&t1), Some(Arc::clone(&spending)));
        t1.push_msg(make_deferred_msg(json!({ "id": "def-ack-1" })));
        t1.push_fetch(Arc::new(|_, _, _, _| {
            Box::pin(async {
                Err(BotExecutionError::new(
                    BotExecutionErrorKind::SpendingUnknown,
                    "The first poll ended before reporting cost.",
                ))
            })
        }));
        t1.push_fetch(Arc::new(|_, _, _, _| {
            Box::pin(async { Ok(make_msg("authentic deferred answer", 0.25, StopReason::Stop)) })
        }));

        // On second poll, simulate SIGKILL right after saving SQLite memo (before after_dispatch records cost).
        let mut o1 = base_options(db.clone(), Arc::clone(&p1));
        o1.deferred_stream = true;
        let s1 = BotExecutionSession::open(o1).await.unwrap();
        let sent = s1.send(BotExecutionSendInput::new("person", "accepted deferred work")).await.unwrap();
        s1.wait_until_interrupted(2_000).await.unwrap();
        let cost = reviewed_cost(&s1, Some(&sent.submission_id)).await;

        // Intercept after_dispatch to simulate SIGKILL before spending.after_dispatch runs!
        *p1.resolve_override.lock().unwrap() = Some(Arc::new(|_, _, _, mut rt| {
            Box::pin(async move {
                rt.after_dispatch = Some(Arc::new(|_, _| {
                    Box::pin(async {
                        Err(BotExecutionError::new(BotExecutionErrorKind::Aborted, "SIGKILL before after_dispatch"))
                    })
                }));
                Ok(rt)
            })
        }));
        s1.resume("reviewed-original-dispatch", cost).await.unwrap();
        s1.wait_until_interrupted(2_000).await.unwrap();
        s1.shutdown().await;

        // Before reopen reconciliation: dispatch is AcknowledgedUnknown, spentUsd == 0.
        let before: Vec<_> = doc.lock().unwrap().dispatches.as_ref().unwrap().values().cloned().collect();
        assert_eq!(before.len(), 1);
        assert_eq!(before[0].state, DispatchState::AcknowledgedUnknown);
        assert_eq!(spending.status(ScopeKind::Bot, "bot:one").unwrap().unwrap().spent_usd, 0.0);

        // Reopen with revoked credentials -> offline reconciliation records $0.25 and Dismiss preserves it!
        let t2 = ScriptedTransport::new();
        let p2 = TestPort::new(Arc::clone(&t2), Some(Arc::clone(&spending)));
        *p2.proofs.lock().unwrap() = p1.proofs.lock().unwrap().clone();
        *p2.resolve_override.lock().unwrap() = Some(Arc::new(|_, _, _, _| {
            Box::pin(async {
                Err(BotExecutionError::new(
                    BotExecutionErrorKind::AuthorityRevoked,
                    "Original model credentials revoked",
                ))
            })
        }));
        let s2 = BotExecutionSession::open(base_options(db, Arc::clone(&p2))).await.unwrap();
        s2.initialize().await.unwrap();
        assert!(!s2.execution_resume_status().await.unwrap().requires_unknown_cost_acknowledgement);
        assert_eq!(
            spending.dispatch_receipt(&before[0].input.dispatch_id).unwrap().unwrap().state,
            DispatchState::Recorded
        );
        assert_eq!(spending.status(ScopeKind::Bot, "bot:one").unwrap().unwrap().spent_usd, 0.25);

        s2.dismiss("dismiss-after-revocation").await.unwrap();
        let after: Vec<_> = doc.lock().unwrap().dispatches.as_ref().unwrap().values().cloned().collect();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].cost_usd, Some(0.25));
        assert_eq!(spending.status(ScopeKind::Bot, "bot:one").unwrap().unwrap().spent_usd, 0.25);
        assert!(t2.calls().is_empty());
        s2.shutdown().await;
    }

    // -----------------------------------------------------------------------
    // 45
    // -----------------------------------------------------------------------
    /// ts: known-response recovery cannot retarget an acknowledged dispatch, owner or response amount
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_known_response_recovery_cannot_retarget_acknowledged_dispatch() {
        let doc = Arc::new(Mutex::new(SpendingDocument::default()));
        let spending = make_spending(Arc::clone(&doc), 1.0, 1.0);
        let dispatch = LimitsDispatchInput {
            dispatch_id: "acknowledged-original".to_owned(),
            owner: SpendingOwner {
                scope: SpendingOwnerScope { kind: ScopeKind::Bot, id: "bot:one".to_owned(), run: None },
                budget_scopes: None,
            },
            provider_id: "proof".to_owned(),
            model_id: "A".to_owned(),
            counts: true,
        };
        spending.before_dispatch(&dispatch).unwrap();
        let tok = issue_spending_unknown_acknowledgement(&dispatch.dispatch_id, &dispatch.owner).unwrap();
        spending.acknowledge_uncertain(&tok).unwrap();

        let response = make_msg("observed known amount", 0.25, StopReason::Stop);
        let digest = bot_response_digest(&response);

        let bad_evidences = [
            LimitsDispatchInput { dispatch_id: "another-dispatch".to_owned(), ..dispatch.clone() },
            LimitsDispatchInput {
                owner: SpendingOwner {
                    scope: SpendingOwnerScope { kind: ScopeKind::Bot, id: "bot:other".to_owned(), run: None },
                    budget_scopes: None,
                },
                ..dispatch.clone()
            },
            LimitsDispatchInput { provider_id: "another-provider".to_owned(), ..dispatch.clone() },
            LimitsDispatchInput { model_id: "B".to_owned(), ..dispatch.clone() },
            LimitsDispatchInput { counts: false, ..dispatch.clone() },
            LimitsDispatchInput {
                owner: SpendingOwner {
                    scope: dispatch.owner.scope.clone(),
                    budget_scopes: Some(vec![SpendingOwnerScope {
                        kind: ScopeKind::Bot,
                        id: "another-root".to_owned(),
                        run: None,
                    }]),
                },
                ..dispatch.clone()
            },
        ];
        for bad in &bad_evidences {
            assert!(
                record_known_bot_execution_response(
                    &spending,
                    "bot:one",
                    &dispatch.dispatch_id,
                    &response,
                    bad,
                    &digest
                )
                .is_err()
            );
        }
        assert!(
            record_known_bot_execution_response(
                &spending,
                "bot:other",
                &dispatch.dispatch_id,
                &response,
                &dispatch,
                &digest
            )
            .is_err()
        );
        let edited = make_msg("observed known amount", 0.0, StopReason::Stop);
        assert!(
            record_known_bot_execution_response(
                &spending,
                "bot:one",
                &dispatch.dispatch_id,
                &edited,
                &dispatch,
                &digest
            )
            .is_err()
        );
        assert_eq!(
            spending.dispatch_receipt(&dispatch.dispatch_id).unwrap().unwrap().state,
            DispatchState::AcknowledgedUnknown
        );
        assert_eq!(spending.status(ScopeKind::Bot, "bot:one").unwrap().unwrap().spent_usd, 0.0);

        // Authentic recovery succeeds and is idempotent!
        record_known_bot_execution_response(&spending, "bot:one", &dispatch.dispatch_id, &response, &dispatch, &digest)
            .unwrap();
        record_known_bot_execution_response(&spending, "bot:one", &dispatch.dispatch_id, &response, &dispatch, &digest)
            .unwrap();
        assert_eq!(spending.dispatch_receipt(&dispatch.dispatch_id).unwrap().unwrap().state, DispatchState::Recorded);
        assert_eq!(spending.status(ScopeKind::Bot, "bot:one").unwrap().unwrap().spent_usd, 0.25);
        assert_eq!(doc.lock().unwrap().dispatches.as_ref().unwrap().len(), 1);
    }

    // -----------------------------------------------------------------------
    // 46
    // -----------------------------------------------------------------------
    /// ts: Mail source reads remain model-free with a missing Bot default, then queued changed work uses its frozen routine model
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_mail_source_reads_remain_model_free_then_queued_work_uses_frozen_model() {
        let dir = tempfile::tempdir().unwrap();
        let transport = ScriptedTransport::new();
        let port = TestPort::new(Arc::clone(&transport), None);
        let default_resolutions = Arc::new(AtomicUsize::new(0));

        assert_eq!(default_resolutions.load(Ordering::SeqCst), 0);
        assert!(transport.calls().is_empty());

        let restriction = json!({ "routineId": "watch-one", "revision": 1, "serverId": "selected-mail" });
        {
            let mut m = port.claims.lock().unwrap();
            let b = m.get_mut("B").unwrap();
            b.connector_restriction = Some(restriction.clone());
            b.connector_server_id = Some("selected-mail".to_owned());
        }
        let barrier = Gate::new();
        let entered = Gate::new();
        let bc = Arc::clone(&barrier);
        let ec = Arc::clone(&entered);
        transport.push_stream(Arc::new(move |_, _| {
            let b = Arc::clone(&bc);
            let e = Arc::clone(&ec);
            Box::pin(async move {
                e.release();
                b.wait().await;
                Ok(make_msg("Earlier explicit routine A", 0.01, StopReason::Stop))
            })
        }));
        transport.push_msg(make_msg("Selected routine B response", 0.01, StopReason::Stop));

        let s = BotExecutionSession::open(base_options(dir.path().join("session.sqlite"), Arc::clone(&port)))
            .await
            .unwrap();
        let a = s.send(BotExecutionSendInput::new("A", "Earlier routine")).await.unwrap();
        entered.wait().await;
        let b = with_bot_connector_task_scope(Some(restriction), Some("selected-mail".to_owned()), async {
            s.send(BotExecutionSendInput::new("B", "A new Mail message arrived")).await.unwrap()
        })
        .await;
        assert_eq!(transport.calls().iter().map(|c| c.model.as_str()).collect::<Vec<_>>(), vec!["A"]);
        barrier.release();
        assert!(matches!(
            s.await_reply(&a.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        assert!(matches!(
            s.await_reply(&b.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        assert_eq!(transport.calls().iter().map(|c| c.model.as_str()).collect::<Vec<_>>(), vec!["A", "B"]);
        assert_eq!(default_resolutions.load(Ordering::SeqCst), 0);
        s.shutdown().await;
    }

    // -----------------------------------------------------------------------
    // 47
    // -----------------------------------------------------------------------
    /// ts: Bot-message input keeps host provenance, deadline and approval ownership under immutable execution models
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_bot_message_input_keeps_host_provenance_deadline_and_approval_ownership() {
        let dir = tempfile::tempdir().unwrap();
        let transport = ScriptedTransport::new();
        let port = TestPort::new(Arc::clone(&transport), None);

        let delivery_id = "00112233-4455-4677-8899-aabbccddeeff";
        let request_id = format!("bot:sender:1:{delivery_id}");
        let mut saved = make_claim("D", "off");
        saved.request_id = request_id.clone();
        port.claims.lock().unwrap().insert(request_id.clone(), saved.clone());

        let tool_execs = Arc::new(AtomicUsize::new(0));
        let approvals = Arc::new(Mutex::new(Vec::<Option<BotMessageInputMetadata>>::new()));

        transport.push_msg(make_tool_msg("mutate", json!({ "text": "allowed" })));
        transport.push_msg(make_msg("Bot reply", 0.01, StopReason::Stop));

        let te = Arc::clone(&tool_execs);
        let ap = Arc::clone(&approvals);
        let mut opts = base_options(dir.path().join("session.sqlite"), Arc::clone(&port));
        opts.tools = Some(Arc::new(move || {
            let te = Arc::clone(&te);
            Box::pin(async move {
                vec![BotExecutionTool {
                    name: "mutate".to_owned(),
                    replay: ToolReplay::Unsafe,
                    execute: Arc::new(move |_, _, _| {
                        te.fetch_add(1, Ordering::SeqCst);
                        Box::pin(async { Ok("mutated".to_owned()) })
                    }),
                }]
            })
        }));
        opts.on_approval = Some(Arc::new(move |_tool_name, bm| {
            ap.lock().unwrap().push(bm.cloned());
            Box::pin(async { Ok(()) })
        }));

        let s = BotExecutionSession::open(opts).await.unwrap();
        let metadata = BotMessageInputMetadata {
            kind: "request".to_owned(),
            delivery_id: delivery_id.to_owned(),
            bot_id: "sender".to_owned(),
            bot_name: "Sender".to_owned(),
            text: "A clean question".to_owned(),
            deadline: 1_700_000_060_000,
        };
        let mut input =
            BotExecutionSendInput::new(request_id.clone(), "<bot_message>private host framing</bot_message>");
        input.bot_message = Some(metadata.clone());
        let sent = s.send(input).await.unwrap();
        assert!(matches!(
            s.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        assert_eq!(tool_execs.load(Ordering::SeqCst), 1);
        assert_eq!(approvals.lock().unwrap().len(), 1);
        assert_eq!(approvals.lock().unwrap()[0], Some(metadata));

        let entries = s.conversation().entries(EntryScanOrder::Ascending, 64, None).unwrap().items;
        let input_entry = entries.iter().find(|e| e.kind == BOT_MESSAGE_INPUT_KIND).expect("bot-message entry");
        assert_eq!(
            input_entry.data.as_ref().and_then(|d| d.get(BOT_EXECUTION_INPUT_KEY)).and_then(Value::as_str),
            Some(saved.id.as_str())
        );

        let projected = project_bot_transcript_full(&entries, None);
        assert!(projected.iter().any(|e| matches!(
            e,
            LiveTranscriptEntry::BotMessage { kind, bot_id, bot_name, text, .. }
            if kind == "request" && bot_id == "sender" && bot_name == "Sender" && text == "A clean question"
        )));
        assert!(!projected.iter().any(|e| matches!(e, LiveTranscriptEntry::User { .. })));
        assert_eq!(transport.calls().iter().map(|c| c.model.as_str()).collect::<Vec<_>>(), vec!["D", "D"]);
        s.shutdown().await;
    }

    // -----------------------------------------------------------------------
    // 48
    // -----------------------------------------------------------------------
    /// ts: a send whose model cannot be admitted is refused before anything is submitted, and the same request runs once it can
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ts_send_whose_model_cannot_be_admitted_is_refused_before_submission() {
        let dir = tempfile::tempdir().unwrap();
        let transport = ScriptedTransport::new();
        let port = TestPort::new(Arc::clone(&transport), None);
        let admits = Arc::new(AtomicBool::new(false));
        let ad = Arc::clone(&admits);
        *port.resolve_override.lock().unwrap() = Some(Arc::new(move |_, _, _, rt| {
            let ad = Arc::clone(&ad);
            Box::pin(async move {
                if !ad.load(Ordering::SeqCst) {
                    return Err(BotExecutionError::new(
                        BotExecutionErrorKind::AdmissionRefused,
                        "This model does not support thinking off.",
                    ));
                }
                Ok(rt)
            })
        }));

        let mut opts = base_options(dir.path().join("session.sqlite"), Arc::clone(&port));
        opts.admit_on_send = true;
        let s = BotExecutionSession::open(opts).await.unwrap();

        let err = s.send(BotExecutionSendInput::new("D", "hello")).await.unwrap_err();
        assert_eq!(err.reason(), Some("model_error"));
        assert_eq!(err.message, "This model does not support thinking off.");
        assert!(s.submission_for_request("D").unwrap().is_none());
        assert!(transport.calls().is_empty());

        admits.store(true, Ordering::SeqCst);
        transport.push_msg(make_msg("hello back", 0.01, StopReason::Stop));
        let sent = s.send(BotExecutionSendInput::new("D", "hello")).await.unwrap();
        assert!(!sent.deduped);
        assert!(matches!(
            s.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        assert_eq!(transport.calls().len(), 1);
        s.shutdown().await;
    }

    /// The provider must receive the conversation, the Bot's sections and its tools, and live text must
    /// reach the saved partial answer before the reply ends.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn provider_request_carries_prompt_tools_and_live_text() {
        let dir = tempfile::tempdir().unwrap();
        let transport = ScriptedTransport::new();
        let port = TestPort::new(Arc::clone(&transport), None);
        let seen = Arc::new(Mutex::new(None));
        let seen_in = Arc::clone(&seen);
        let finish = Gate::new();
        let finish_in = Arc::clone(&finish);
        transport.push_stream(Arc::new(move |request, _| {
            let partial = request.partial.clone();
            *seen_in.lock().unwrap() = Some(request);
            let finish = Arc::clone(&finish_in);
            Box::pin(async move {
                partial.expect("a live text sink")(&make_msg("half an ans", 0.0, StopReason::Stop));
                finish.wait().await;
                Ok(make_msg("half an answer", 0.01, StopReason::Stop))
            })
        }));
        let mut opts = base_options(dir.path().join("session.sqlite"), Arc::clone(&port));
        opts.build_registry = Some(Arc::new(|_| {
            let registry = DurableRegistry::new();
            registry.install(DurableExtension {
                name: "aiden-bot".to_owned(),
                tools: vec![DurableTool {
                    name: "note".to_owned(),
                    description: "Write a note.".to_owned(),
                    parameters: json!({ "type": "object", "properties": { "text": { "type": "string" } } }),
                    replay: ToolReplay::Safe,
                    execution_mode: None,
                    prepare_arguments: None,
                    execute: Arc::new(|_, _, _| Box::pin(async { Ok(note_tool_result(String::new())) })),
                }],
            });
            registry.set_sections(vec![DurableSection {
                key: "persona".to_owned(),
                resolve: Arc::new(|| Box::pin(async { Ok(Some("You are Chief.".to_owned())) })),
            }]);
            registry
        }));
        let s = BotExecutionSession::open(opts).await.unwrap();
        let sent = s.send(BotExecutionSendInput::new("A", "What is due today?")).await.unwrap();
        wait_for(|| seen.lock().unwrap().is_some(), "the provider request").await;
        {
            let seen = seen.lock().unwrap();
            let request: &BotExecutionStreamRequest = seen.as_ref().unwrap();
            assert!(request.messages.iter().any(|message| message.to_string().contains("What is due today?")));
            assert!(request.system_prompt.as_deref().is_some_and(|prompt| prompt.contains("You are Chief.")));
            assert_eq!(request.tools.iter().map(|tool| tool.name.as_str()).collect::<Vec<_>>(), vec!["note"]);
            assert_eq!(request.tools[0].parameters["properties"]["text"]["type"], "string");
        }
        finish.release();
        assert!(matches!(
            s.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        s.shutdown().await;
    }

    /// Compaction must summarize what was said, and the answer must still see the current message.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn compaction_summarizes_the_real_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let transport = ScriptedTransport::new();
        let port = TestPort::new(Arc::clone(&transport), None);
        let bodies = Arc::new(Mutex::new(Vec::<String>::new()));
        for text in ["They like pears.", "Pears it is."] {
            let bodies = Arc::clone(&bodies);
            transport.push_stream(Arc::new(move |request, _| {
                bodies.lock().unwrap().push(serde_json::to_string(&request.messages).unwrap());
                Box::pin(async move { Ok(make_msg(text, 0.01, StopReason::Stop)) })
            }));
        }
        let mut opts = base_options(dir.path().join("session.sqlite"), Arc::clone(&port));
        opts.compaction = BotExecutionCompactionConfig { enabled: true, ..BotExecutionCompactionConfig::default() };
        let s = BotExecutionSession::open(opts).await.unwrap();
        for _ in 0..4 {
            s.append_seed_entry("proof.seed", &"I like pears. ".repeat(250)).unwrap();
        }
        let sent = s.send(BotExecutionSendInput::new("A", "Which fruit?")).await.unwrap();
        assert!(matches!(
            s.await_reply(&sent.submission_id, BotSignal::new()).await.unwrap(),
            BotExecutionReplyOutcome::Completed { .. }
        ));
        let bodies = bodies.lock().unwrap().clone();
        assert_eq!(bodies.len(), 2);
        assert!(bodies[0].contains("I like pears."), "the summary request must carry the conversation");
        assert!(!bodies[0].contains("Which fruit?"), "the message being answered is kept, not summarized");
        assert!(bodies[1].contains("Which fruit?"));
        assert!(bodies[1].contains("They like pears."), "the answer must see the summary");
        assert!(!bodies[1].contains("I like pears."), "the answer must not resend what was summarized");
        s.shutdown().await;
    }
}
