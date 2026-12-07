//! port-of: main/services/assistant/tool-loop-guard.test.ts

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::{
    AgentContext, AgentError, AgentHooks, AgentMessage, AgentTool, AgentToolResult, CancelSignal, CompletedTurn,
    RequestSnapshot, ToolExecution, ToolFailure, ToolUpdates, TurnAction, TurnUpdate,
};
use aiden_agent_runtime::harness::HarnessExtras;
use aiden_agent_runtime::harness_context::GenerationContextOptions as RuntimeContextOptions;
use aiden_agent_runtime::session::EntryKind;
use aiden_agent_runtime::tool_loop_guard::{
    ATTENDED_TOOL_FAILURE_RECOVERY_REPLY, AttendedToolCall, advance_attended_tool_error_state, argument_digest,
    attended_tool_recovery_message, end_run_after_ignored_tool_recovery, record_attended_tool_arguments,
    recover_attended_tool_error_context,
};
use aiden_agent_runtime::{
    AppendEach, Durability, HarnessOptions, OutcomeKind, RunInput, RunOptions, RuntimeHarness, SessionPort,
};
use aiden_agent_testkit::{FauxModel, FauxStep, clock, ids, memory_session, model_with_window, text_reply, tool_reply};
use aiden_chat_orchestration::generation::context::{
    ContextTool, GenerationContextCompaction, GenerationContextOptions, GenerationContextTransform,
    GenerationEmergencyProjection,
};
use aiden_chat_orchestration::generation::turn_prep::{PiTurnContextPreparation, TurnPreparationOptions};
use aiden_compaction::{
    CompactionSettings, Coordinator, CoordinatorOptions, DEFAULT_COMPACTION_SETTINGS, ProviderRetry,
};
use aiden_generation_core::context::NextContextUsageProjection;
use aiden_json::{Object, json};
use aiden_pi_ai::Message;
use aiden_pi_ai::faux::{faux_assistant_message, faux_tool_call};
use aiden_pi_ai::transcript::current_tools;
use aiden_pi_ai::{Content, MessageContent, StopReason, SystemMessage};
use async_trait::async_trait;

fn error_result(id: &str, name: &str, text: Option<&str>) -> aiden_agent_core::AgentToolResultMessage {
    aiden_agent_core::AgentToolResultMessage {
        tool_call_id: id.to_owned(),
        tool_name: name.to_owned(),
        content: text.map(|text| vec![Content::text(text)]).unwrap_or_default(),
        details: None,
        usage: None,
        is_error: true,
        duration_ms: None,
        timestamp: 1.0,
    }
}

fn okay_result() -> aiden_agent_core::AgentToolResultMessage {
    let mut result = error_result("", "", None);
    result.is_error = false;
    result
}

/// ts: identical failures stop even with unrelated successes; independent failures can progress
#[test]
fn identical_failures_stop_even_with_unrelated_successes_independent_failures_can_progress() {
    let first = advance_attended_tool_error_state(None, &[error_result("", "one", None)], &[]);
    assert!(!first.should_stop);
    let second = advance_attended_tool_error_state(Some(&first), &[error_result("", "two", None), okay_result()], &[]);
    assert!(!second.should_stop);
    let success = advance_attended_tool_error_state(Some(&second), &[okay_result()], &[]);
    assert!(advance_attended_tool_error_state(Some(&success), &[error_result("", "one", None)], &[]).should_stop);
}

/// ts: changed arguments remain bounded and denied actions terminate immediately
#[test]
fn changed_arguments_remain_bounded_and_denied_actions_terminate_immediately() {
    let mut state = None;
    for index in 0..8 {
        let call = AttendedToolCall::new("call", "read", json!({ "path": format!("file{index}") }));
        state = Some(advance_attended_tool_error_state(state.as_ref(), &[error_result("call", "read", None)], &[call]));
        assert_eq!(state.as_ref().unwrap().should_stop, index == 7);
    }
    let denied =
        advance_attended_tool_error_state(None, &[error_result("", "", Some("The user denied this action."))], &[]);
    assert!(denied.should_stop);
    // A filesystem or HTTP permission error is not a user denial; the model may try another path.
    let call = AttendedToolCall::new("call", "read", json!({ "path": "/etc/shadow" }));
    let eacces = advance_attended_tool_error_state(
        None,
        &[error_result("call", "read", Some("EACCES: permission denied, open '/etc/shadow'"))],
        &[call],
    );
    assert!(!eacces.should_stop);
}

/// ts: repeated attended tool errors recover with one host-directed text-only turn
#[test]
fn repeated_attended_tool_errors_recover_with_one_host_directed_text_only_turn() {
    let context = AgentContext {
        messages: vec![
            AgentMessage::System(SystemMessage {
                content: MessageContent::Text("Aiden".to_owned()),
                sections: None,
                tools_added: None,
                tools_removed: None,
                timestamp: 0.0,
            }),
            AgentMessage::user_text("Create a briefing", 1.0),
        ],
        tools: vec![Arc::new(FixtureTool::new("schedule_task", "Schedule.", Arc::new(AtomicUsize::new(0)), None))],
    };
    let recovered = recover_attended_tool_error_context(&context, 2.0);
    assert!(recovered.tools.is_empty());
    assert_eq!(recovered.messages.last(), Some(&AgentMessage::user_text(attended_tool_recovery_message(), 2.0)));
    assert!(attended_tool_recovery_message().contains("exactly this text"));
    assert!(attended_tool_recovery_message().contains(ATTENDED_TOOL_FAILURE_RECOVERY_REPLY));
    let lower = attended_tool_recovery_message().to_lowercase();
    for banned in ["mcp", "automation", "project", "validation"] {
        assert!(!lower.contains(banned), "{banned}");
    }
}

/// ts: the ignored-recovery stop never ends a run before recovery was requested
#[test]
fn the_ignored_recovery_stop_never_ends_a_run_before_recovery_was_requested() {
    let never = end_run_after_ignored_tool_recovery(|| false);
    let turn = CompletedTurn {
        message: faux_assistant_message(Vec::new(), StopReason::ToolUse, 1.0),
        tool_results: vec![error_result("", "", None)],
        context: AgentContext { messages: Vec::new(), tools: Vec::new() },
        new_messages: Vec::new(),
    };
    assert_eq!(never(&turn), None);
    let requested = end_run_after_ignored_tool_recovery(|| true);
    let empty = CompletedTurn { tool_results: Vec::new(), ..turn.clone() };
    assert_eq!(requested(&empty), None);
    assert_eq!(requested(&turn), Some(TurnAction::End));
}

/// ts: turn preparation preserves unchanged identity and forwards cancellation and preparation errors
#[test]
fn turn_preparation_preserves_unchanged_identity_and_forwards_cancellation_and_preparation_errors() {
    let generation = Arc::new(Mutex::new(GenerationContextOptions {
        context_window: 16_000.0,
        system_prompt: "unchanged".to_owned(),
        tools: Vec::new(),
        ..GenerationContextOptions::default()
    }));
    let fresh = Arc::new(AtomicUsize::new(0));
    let preparation = PiTurnContextPreparation::new(TurnPreparationOptions {
        attended: true,
        generation: Arc::clone(&generation),
        on_recovery: Some(Arc::new({
            let fresh = Arc::clone(&fresh);
            move || {
                fresh.fetch_add(1, Ordering::SeqCst);
            }
        })),
        context_tool: None,
    });
    let context = AgentContext { messages: Vec::new(), tools: Vec::new() };
    let turn = CompletedTurn {
        message: faux_assistant_message(vec![Content::text("done")], StopReason::Stop, 1.0),
        tool_results: Vec::new(),
        context: context.clone(),
        new_messages: Vec::new(),
    };
    let signal = CancelSignal::new();
    let mut observed = false;
    let update = preparation
        .prepare(&turn, Some(&signal), &mut |value, received| {
            observed = received.is_some();
            Ok(value.clone())
        })
        .unwrap();
    assert!(update.is_none());
    assert!(observed);
    assert_eq!(
        generation.lock().unwrap().system_prompt,
        "unchanged",
        "identity-preserving preparation does not republish"
    );

    let failure = AgentError::new("instruction refresh failed");
    let error = preparation.prepare(&turn, Some(&signal), &mut |_, _| Err(failure.clone())).unwrap_err();
    assert_eq!(error, failure);
    assert_eq!(fresh.load(Ordering::SeqCst), 0);
}

/// ts: unattended preparation publishes trusted policy changes without applying the attended error guard
#[test]
fn unattended_preparation_publishes_trusted_policy_changes_without_applying_the_attended_error_guard() {
    let generation = Arc::new(Mutex::new(GenerationContextOptions {
        context_window: 16_000.0,
        system_prompt: "old".to_owned(),
        tools: Vec::new(),
        ..GenerationContextOptions::default()
    }));
    let preparation = PiTurnContextPreparation::new(TurnPreparationOptions {
        attended: false,
        generation: Arc::clone(&generation),
        on_recovery: Some(Arc::new(|| panic!("unattended calls do not trigger attended recovery"))),
        context_tool: None,
    });
    let context = AgentContext { messages: Vec::new(), tools: Vec::new() };
    let mut turn = CompletedTurn {
        message: faux_assistant_message(Vec::new(), StopReason::ToolUse, 1.0),
        tool_results: vec![error_result("failed", "broken", Some("error"))],
        context: context.clone(),
        new_messages: Vec::new(),
    };
    turn.message.content = vec![faux_tool_call("failed", "broken", Object::new())];
    for _ in 0..3 {
        let update = preparation
            .prepare(&turn, None, &mut |_, _| {
                Ok(AgentContext {
                    messages: vec![AgentMessage::System(SystemMessage {
                        content: MessageContent::Text("revised policy".to_owned()),
                        sections: None,
                        tools_added: None,
                        tools_removed: None,
                        timestamp: 1.0,
                    })],
                    tools: Vec::new(),
                })
            })
            .unwrap();
        assert_eq!(update.unwrap().messages.len(), 1);
        assert_eq!(generation.lock().unwrap().system_prompt, "revised policy");
    }
}

/// ts: unfingerprintable failures do not alias and terminal state stays bounded
#[test]
fn unfingerprintable_failures_do_not_alias_and_terminal_state_stays_bounded() {
    let mut state = None;
    for index in 0..12 {
        let call = AttendedToolCall::new("call", "edit", json!({ "text": format!("{index}").repeat(17_000) }));
        state = Some(advance_attended_tool_error_state(state.as_ref(), &[error_result("call", "edit", None)], &[call]));
        assert_eq!(state.as_ref().unwrap().should_stop, index >= 7);
        assert!(state.as_ref().unwrap().failures.len() <= 8);
        assert!(state.as_ref().unwrap().total_failures <= 8);
    }
}

/// ts: unhashable validated arguments never fall back to identical raw provider arguments
#[test]
fn unhashable_validated_arguments_never_fall_back_to_identical_raw_provider_arguments() {
    let mut state = None;
    for index in 0..2 {
        let mut call = AttendedToolCall::new(format!("call-{index}"), "edit", json!({ "template": "same" }));
        record_attended_tool_arguments(&mut call, &json!({ "text": format!("{index}").repeat(17_000) }));
        assert_eq!(call.executed_digest, Some(None));
        state =
            Some(advance_attended_tool_error_state(state.as_ref(), &[error_result(&call.id, "edit", None)], &[call]));
        assert!(!state.as_ref().unwrap().should_stop);
    }
    assert!(argument_digest(&json!({ "x": "small" })).is_some());
}

struct FixtureTool {
    name: String,
    description: String,
    calls: Arc<AtomicUsize>,
    reply: Option<String>,
    normalize: bool,
}

impl FixtureTool {
    fn new(name: &str, description: &str, calls: Arc<AtomicUsize>, reply: Option<&str>) -> Self {
        Self {
            name: name.to_owned(),
            description: description.to_owned(),
            calls,
            reply: reply.map(str::to_owned),
            normalize: false,
        }
    }
}

#[async_trait]
impl AgentTool for FixtureTool {
    fn name(&self) -> &str {
        &self.name
    }
    fn label(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn parameters(&self) -> &aiden_json::Value {
        static EMPTY: std::sync::OnceLock<aiden_json::Value> = std::sync::OnceLock::new();
        EMPTY.get_or_init(|| json!({ "type": "object", "properties": {} }))
    }
    fn prepare_arguments(&self, _arguments: &Object) -> Option<Object> {
        self.normalize.then(|| json!({ "value": "normalized" }).as_object().cloned().unwrap_or_default())
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        _arguments: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        match &self.reply {
            None => Ok(AgentToolResult::text("ok")),
            Some(text) => Ok(AgentToolResult {
                content: vec![Content::text(text)],
                is_error: Some(true),
                ..AgentToolResult::default()
            }),
        }
    }
}

type FinishTurn = dyn Fn(&CompletedTurn) -> Option<TurnAction> + Send + Sync;

struct RecoveryHooks {
    preparation: PiTurnContextPreparation,
    finish: Box<FinishTurn>,
}

#[async_trait]
impl AgentHooks for RecoveryHooks {
    async fn prepare_request(
        &self,
        _request: &RequestSnapshot,
        _signal: &CancelSignal,
    ) -> Result<Option<TurnUpdate>, AgentError> {
        Ok(None)
    }

    async fn prepare_next_turn(
        &self,
        turn: &CompletedTurn,
        signal: &CancelSignal,
    ) -> Result<Option<TurnUpdate>, AgentError> {
        let next = self.preparation.prepare(turn, Some(signal), &mut |context, _| Ok(context.clone()))?;
        Ok(next.map(|context| TurnUpdate { context: Some(context), ..TurnUpdate::default() }))
    }

    async fn finish_turn(
        &self,
        turn: &CompletedTurn,
        _signal: &CancelSignal,
    ) -> Result<Option<TurnAction>, AgentError> {
        Ok((self.finish)(turn))
    }
}

fn tool_call_step(id: &str) -> FauxStep {
    FauxStep::Reply(tool_reply(&[(id, "action", json!({ "value": "v" }))]))
}

fn run_recovery(
    model: FauxModel,
    tool: Arc<dyn AgentTool>,
    recovery: Arc<AtomicBool>,
    generation: Arc<Mutex<GenerationContextOptions>>,
) -> RuntimeHarness {
    let preparation = PiTurnContextPreparation::new(TurnPreparationOptions {
        attended: true,
        generation,
        on_recovery: Some(Arc::new({
            let recovery = Arc::clone(&recovery);
            move || {
                recovery.store(true, Ordering::SeqCst);
            }
        })),
        context_tool: None,
    });
    let finish = end_run_after_ignored_tool_recovery({
        let recovery = Arc::clone(&recovery);
        move || recovery.load(Ordering::SeqCst)
    });
    let _ = &recovery;
    let hooks = Arc::new(RecoveryHooks { preparation, finish: Box::new(finish) });
    RuntimeHarness::new(HarnessOptions {
        model: model.model(),
        thinking_level: "off".to_owned(),
        tools: vec![Arc::clone(&tool)],
        messages: vec![AgentMessage::user_text("Do the thing", 1.0)],
        stream: Arc::new(model),
        host: hooks,
        extensions: Vec::new(),
        spending_limit_reached: None,
        on_fault: None,
        durability: None,
        accounting: None,
        tool_execution: ToolExecution::Sequential,
        clock: clock(),
        ids: ids(),
    })
}

/// ts: attended recovery ends the run when the model keeps calling a removed tool
#[tokio::test]
async fn attended_recovery_ends_the_run_when_the_model_keeps_calling_a_removed_tool() {
    let calls = Arc::new(AtomicUsize::new(0));
    let tool = Arc::new(FixtureTool::new("action", "Always fails", Arc::clone(&calls), Some("broken")));
    // Responses models that declare tools in place keep removed tools in the request and are only
    // told not to call them, so the model keeps calling the tool after the recovery turn.
    let model = FauxModel::new(vec![tool_call_step("call-1"), tool_call_step("call-2"), tool_call_step("call-3")]);
    let recovery = Arc::new(AtomicBool::new(false));
    let generation = Arc::new(Mutex::new(GenerationContextOptions {
        context_window: 16_000.0,
        system_prompt: "Policy".to_owned(),
        tools: Vec::new(),
        ..GenerationContextOptions::default()
    }));
    let harness = run_recovery(model.clone(), tool, Arc::clone(&recovery), generation);
    harness.prompt("Do the thing").await.unwrap();
    assert!(recovery.load(Ordering::SeqCst));
    assert_eq!(model.call_count(), 3, "the run must not keep requesting after the ignored recovery");
    assert_eq!(model.pending(), 0);
    assert_eq!(calls.load(Ordering::SeqCst), 2, "the removed tool is never executed after recovery");
}

/// ts: real attended harness stops refused/cancelled actions and normalized repeated calls
#[tokio::test]
async fn real_attended_harness_stops_refused_cancelled_actions_and_normalized_repeated_calls() {
    for reason in [
        "The user declined this automation. Do not retry it.",
        "The action was cancelled before approval.",
        "normalized failure",
    ] {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut tool = FixtureTool::new("action", "Fixture action", Arc::clone(&calls), Some(reason));
        tool.normalize = true;
        let tool: Arc<dyn AgentTool> = Arc::new(tool);
        // The model calls the tool while one is declared and answers in text once none is.
        let step = |request: usize| {
            FauxStep::Build(Box::new(move |messages: &[Message]| {
                if current_tools(messages).is_empty() {
                    text_reply("Stopped.")
                } else {
                    tool_reply(&[(
                        &format!("call{request}"),
                        "action",
                        json!({ "value": format!("variant{request}") }),
                    )])
                }
            }))
        };
        let model = FauxModel::new((1..=4).map(step).collect());
        let recovery = Arc::new(AtomicBool::new(false));
        let generation = Arc::new(Mutex::new(GenerationContextOptions {
            context_window: 16_000.0,
            system_prompt: "Fixture".to_owned(),
            tools: Vec::new(),
            ..GenerationContextOptions::default()
        }));
        let harness = run_recovery(model.clone(), tool, Arc::clone(&recovery), generation);
        harness.prompt("Perform fixture action").await.unwrap();
        let effects = calls.load(Ordering::SeqCst);
        let expected = if reason == "normalized failure" { 2 } else { 1 };
        assert_eq!(effects, expected, "{reason}");
        assert_eq!(model.call_count(), effects + 1, "{reason}");
    }
}

struct ManagedRecoveryHooks {
    preparation: PiTurnContextPreparation,
    transform: GenerationContextTransform,
}

#[async_trait]
impl AgentHooks for ManagedRecoveryHooks {
    async fn transform_context(
        &self,
        messages: Vec<AgentMessage>,
        _signal: &CancelSignal,
    ) -> Result<Vec<AgentMessage>, AgentError> {
        Ok(self.transform.transform(&messages))
    }

    async fn prepare_next_turn(
        &self,
        turn: &CompletedTurn,
        signal: &CancelSignal,
    ) -> Result<Option<TurnUpdate>, AgentError> {
        let next = self.preparation.prepare(turn, Some(signal), &mut |context, _| Ok(context.clone()))?;
        Ok(next.map(|context| TurnUpdate { context: Some(context), ..TurnUpdate::default() }))
    }
}

/// ts: managed attended recovery publishes removed schemas before emergency context reduction
#[tokio::test]
async fn managed_attended_recovery_publishes_removed_schemas_before_emergency_context_reduction() {
    let model = model_with_window(16_000.0);
    assert_eq!(model.max_tokens, 4_000.0);
    let summary = FauxModel::with_model(model.clone(), Vec::new());
    summary.set_summaries(vec![text_reply(
        "Original user requested evidence. Two tool attempts failed; answer with the prescribed recovery message.",
    )]);
    let calls = Arc::new(AtomicUsize::new(0));
    let tool: Arc<dyn AgentTool> =
        Arc::new(FixtureTool::new("broken", &"d".repeat(16_000), Arc::clone(&calls), Some(&"e".repeat(2_400))));
    let user_content = format!("{:u<26000}", "ORIGINAL_USER_INTENT_47 ");
    let user = AgentMessage::user_text(user_content.clone(), 1.0);
    let session = memory_session("attended-recovery-fixture");
    let generation = Arc::new(Mutex::new(GenerationContextOptions {
        context_window: model.context_window,
        system_prompt: "Policy".to_owned(),
        tools: vec![ContextTool::from_agent_tool(tool.as_ref())],
        provider_id: Some(model.provider.clone()),
        model_id: Some(model.id.clone()),
        ..GenerationContextOptions::default()
    }));
    let reductions = Arc::new(Mutex::new(Vec::<(usize, f64, f64, GenerationEmergencyProjection)>::new()));
    let transform = GenerationContextTransform::shared(
        Arc::clone(&generation),
        Some(Arc::new({
            let reductions = Arc::clone(&reductions);
            move |result: &GenerationContextCompaction| {
                reductions.lock().unwrap().push((
                    result.removed_history_messages,
                    result.estimated_tokens_before,
                    result.estimated_tokens_after,
                    result.emergency_projection.clone(),
                ));
            }
        })),
    );
    let recoveries = Arc::new(AtomicUsize::new(0));
    let preparation = PiTurnContextPreparation::new(TurnPreparationOptions {
        attended: true,
        generation: Arc::clone(&generation),
        on_recovery: Some(Arc::new({
            let recoveries = Arc::clone(&recoveries);
            move || {
                recoveries.fetch_add(1, Ordering::SeqCst);
            }
        })),
        context_tool: None,
    });
    let foreground = FauxModel::with_model(
        model.clone(),
        vec![
            FauxStep::Reply(tool_reply(&[("failed-1", "broken", json!({}))])),
            FauxStep::Reply(tool_reply(&[("failed-2", "broken", json!({}))])),
            FauxStep::Reply(text_reply(
                "I couldn't complete that action after two tool attempts. Review the requested details and try again.",
            )),
        ],
    );
    let coordinator = Coordinator::new(CoordinatorOptions {
        session: session.clone(),
        runtime: Arc::new(summary.clone()),
        model: model.clone(),
        thinking_level: Some("off".to_owned()),
        settings: CompactionSettings { enabled: false, ..DEFAULT_COMPACTION_SETTINGS },
        provider_retry: ProviderRetry { enabled: true, max_retries: 1, base_delay_ms: 0.0 },
        clock: clock(),
        ids: ids(),
        on_event: None,
    })
    .unwrap();
    let projections = Arc::new(Mutex::new(Vec::<(f64, usize, bool)>::new()));
    let harness = RuntimeHarness::with_extras(
        HarnessOptions {
            model: model.clone(),
            thinking_level: "off".to_owned(),
            tools: vec![Arc::clone(&tool)],
            messages: vec![user.clone()],
            stream: Arc::new(foreground.clone()),
            host: Arc::new(ManagedRecoveryHooks { preparation, transform }),
            extensions: Vec::new(),
            spending_limit_reached: None,
            on_fault: None,
            durability: Some(Durability {
                session: session.clone(),
                compaction: Arc::new(coordinator),
                append_messages: Arc::new(AppendEach),
                effects: None,
            }),
            accounting: None,
            tool_execution: ToolExecution::Parallel,
            clock: clock(),
            ids: ids(),
        },
        HarnessExtras {
            initial_messages: vec![user.clone()],
            on_context_projection: Some(Arc::new({
                let projections = Arc::clone(&projections);
                move |projection: &NextContextUsageProjection, options: &RuntimeContextOptions| {
                    projections.lock().unwrap().push((
                        projection.context_tokens,
                        options.tools.len(),
                        projection.should_compact,
                    ));
                }
            })),
            ..HarnessExtras::default()
        },
    );
    let outcome = harness.run_managed(RunInput::ContinueDurableTail, RunOptions::default()).await.unwrap();
    let entries = session.branch().await.unwrap();
    let journal: Vec<&AgentMessage> = entries
        .iter()
        .filter_map(|entry| match &entry.kind {
            EntryKind::Message { message } => Some(message),
            _ => None,
        })
        .collect();
    assert_eq!(outcome.kind, OutcomeKind::Completed, "{outcome:?}");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let requests = foreground.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(recoveries.load(Ordering::SeqCst), 1);
    assert!(current_tools(&requests[2]).is_empty());
    let last = format!("{:?}", requests[2]);
    assert!(last.contains("Tool recovery reached its failure or permission limit"));
    assert!(journal.iter().any(|message| **message == user), "original journal evidence remains durable");
    assert!(last.contains("ORIGINAL_USER_INTENT_47"), "a fitting original request survives text-only recovery");
    assert_eq!(summary.call_count(), 0, "removed schemas cannot trigger unnecessary hidden summaries");
    assert!(summary.completions().is_empty(), "removed schemas cannot trigger unnecessary hidden summaries");
    assert_eq!(entries.iter().filter(|entry| matches!(entry.kind, EntryKind::Compaction { .. })).count(), 0);
    let projections = projections.lock().unwrap();
    assert_eq!(projections[2].1, 0);
    assert!(!projections[2].2);
    assert!(reductions.lock().unwrap().is_empty());
}
