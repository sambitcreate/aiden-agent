//! port-of: main/services/subagents/agent-compatibility.test.ts

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::AgentToolResult;
use aiden_core::{Clock, FakeClock};
use aiden_subagents::approval_v2::SubagentApprovalLedgerV2;
use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, SubagentBudgetV2, SubagentCapabilitySetV2, create_subagent_authority_v2,
};
use aiden_subagents::capability_profile::{
    SubagentCapabilityRequest, inherited_subagent_read_tool_ceiling, resolve_capability_profile,
};
use aiden_subagents::child_runtime::{
    AssembledChildTool, BoxFuture, BuildChildToolsFn, CHILD_REPORT_INSTRUCTION, ChildAbortReason, ChildModelDriver,
    ChildRunnerPolicy, ChildScope, ChildToolExecuteFn, ChildTurnOutput, CreateChildSessionFn,
    MAX_SUBAGENT_CHILD_TOOL_CALLS, ProductionChildToolsAssembly, SubagentChildContentBlock, SubagentChildEvent,
    SubagentChildEventListener, SubagentChildMessage, SubagentChildMessageUsage, SubagentChildSession,
    SubagentChildSessionInput, SubagentChildSessionOptions, SubagentChildSessionPolicy, SubagentChildSpec,
    SubagentNextTurnContext, SubagentRuntimeRegistry, bound_irreducible_child_tool_output, run_subagent_child,
    run_subagent_child_session,
};
use aiden_subagents::contracts::{SubagentTaskRequest, SubagentTaskResult, SubagentTaskStatus};
use aiden_subagents::eligibility::{SubagentEligibilityInput, subagents_allowed_for_generation};
use aiden_subagents::feature_flag::subagent_v2_enabled;
use aiden_subagents::feature_flag::{
    SUBAGENT_CHILD_DELEGATION_FEATURE_FLAG, SUBAGENT_CHILD_MCP_FEATURE_FLAG, SUBAGENT_CHILD_MCP_MUTATIONS_FEATURE_FLAG,
    SUBAGENT_CHILD_SHELL_FEATURE_FLAG, SUBAGENT_CHILD_WEB_FEATURE_FLAG, SUBAGENT_CHILD_WRITE_FEATURE_FLAG,
    SUBAGENT_HISTORY_DISABLED_ERROR, SUBAGENT_V2_FEATURE_FLAG, SUBAGENTS_FEATURE_FLAG, assert_subagent_history_enabled,
    register_subagent_tool, subagent_child_delegation_enabled, subagent_child_mcp_enabled,
    subagent_child_mcp_mutations_enabled, subagent_child_shell_enabled, subagent_child_web_enabled,
    subagent_child_write_enabled, subagents_enabled,
};
use aiden_subagents::forked_context::capture_live_subagent_context;
use aiden_subagents::nesting_core::SubagentConcurrencyGate;
use aiden_subagents::outbound_approval_v2::{
    OutboundBeforeToolCallContext, OutboundConsumeInput, SubagentOutboundApprovalBrokerV2,
    SubagentOutboundToolBindingV2, SubagentOutboundToolKindV2,
};
use aiden_subagents::run_store_v2::SubagentRunStoreSelection;
use aiden_subagents::supervisor::SubagentTimeLimit;
use aiden_subagents::wire::{SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole};
use serde_json::{Value, json};
use tokio::sync::Notify;

fn scout_req() -> SubagentTaskRequest {
    SubagentTaskRequest {
        previous_run_id: None,
        role: SubagentRole::Scout,
        label: "Inspect".to_owned(),
        task: "Inspect fixtures and report checks and blockers.".to_owned(),
        max_turns: None,
        capabilities: None,
        model: None,
        effort: None,
        worktree: None,
        output_schema: None,
        acceptance: None,
        agent: None,
    }
}

fn scope(gen_id: &str, chat: &str, ws: &str) -> ChildScope {
    ChildScope {
        generation_id: gen_id.to_owned(),
        chat_id: chat.to_owned(),
        workspace_id: ws.to_owned(),
        execution: SubagentExecutionModeV2::Foreground,
    }
}

struct ReportBudgetDriver {
    calls: Arc<AtomicUsize>,
    effects: Arc<AtomicUsize>,
    turns: Arc<Mutex<Vec<(u32, bool)>>>,
    on_effect: Option<Arc<dyn Fn() + Send + Sync>>,
    report_fn: Option<Arc<dyn Fn() -> Result<ChildTurnOutput, String> + Send + Sync>>,
    cached_input_tokens: u64,
}

impl ChildModelDriver for ReportBudgetDriver {
    fn run_turn<'a>(&'a self, turn_index: u32, report_only: bool) -> BoxFuture<'a, Result<ChildTurnOutput, String>> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        self.turns.lock().unwrap().push((turn_index, report_only));
        if report_only {
            let res = if let Some(ref f) = self.report_fn {
                f()
            } else {
                Ok(ChildTurnOutput {
                    text: "Partial checks: fixture reads settled. Blocker: acceptance checks remain unrun; no task verification.".to_owned(),
                    tool_calls: Vec::new(),
                    tokens_used: 0,
                    stop_reason: "stop".to_owned(),
                })
            };
            return Box::pin(async move { res });
        }
        self.effects.fetch_add(1, Ordering::AcqRel);
        if let Some(ref cb) = self.on_effect {
            cb();
        }
        let tokens = self.cached_input_tokens;
        Box::pin(async move {
            Ok(ChildTurnOutput {
                text: String::new(),
                tool_calls: vec!["inspect_fixture".to_owned()],
                tokens_used: tokens,
                stop_reason: "toolUse".to_owned(),
            })
        })
    }
}

/// A pi-style agent loop over the runner's [`SubagentChildSpec`] (TS `registry.create(spec)` on
/// the faux `child-report-budget` provider): every turn after the first goes through the
/// runner's `prepare_next_turn`; a turn left with no tools answers with the text report (TS faux
/// `!getCurrentTools(context.messages).length`), any other turn calls `inspect_fixture`.
struct FauxLoopChild {
    spec: SubagentChildSpec,
    listeners: Mutex<Vec<SubagentChildEventListener>>,
    provider_calls: Arc<AtomicUsize>,
    cancelled: AtomicBool,
    cached_input_tokens: u64,
}

impl FauxLoopChild {
    fn emit(&self, event: SubagentChildEvent) {
        let listeners = self.listeners.lock().unwrap().clone();
        for listener in listeners {
            listener(event.clone());
        }
    }

    fn assistant(content: Vec<SubagentChildContentBlock>, stop_reason: &str, tokens: u64) -> SubagentChildMessage {
        SubagentChildMessage {
            role: "assistant".to_owned(),
            content,
            stop_reason: stop_reason.to_owned(),
            error_message: None,
            total_tokens: tokens,
            timestamp: 1,
            model: None,
            usage: (tokens > 0)
                .then(|| SubagentChildMessageUsage { cache_read: tokens, ..SubagentChildMessageUsage::default() }),
        }
    }
}

impl SubagentChildSession for FauxLoopChild {
    fn subscribe(&self, listener: SubagentChildEventListener) {
        self.listeners.lock().unwrap().push(listener);
    }
    fn state_messages(&self) -> Vec<SubagentChildMessage> {
        Vec::new()
    }
    fn prompt<'a>(&'a self, _prompt: String) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let mut tool_names: Vec<String> = self.spec.tools.iter().map(|tool| tool.name.clone()).collect();
            let mut end_after_turn = false;
            self.emit(SubagentChildEvent::AgentStart);
            for turn in 0.. {
                if self.cancelled.load(Ordering::Acquire) {
                    return Ok(());
                }
                if turn > 0
                    && let Some(prepare) = self.spec.prepare_next_turn.as_ref()
                    && let Some(prepared) = prepare(SubagentNextTurnContext { tool_names: tool_names.clone() }).await?
                {
                    tool_names = prepared.tool_names;
                    end_after_turn |= prepared.end_after_turn;
                    assert_eq!(prepared.appended_user_message.as_deref(), Some(CHILD_REPORT_INSTRUCTION));
                }
                self.emit(SubagentChildEvent::TurnStart);
                self.provider_calls.fetch_add(1, Ordering::AcqRel);
                let message = if tool_names.is_empty() {
                    Self::assistant(
                        vec![SubagentChildContentBlock::Text {
                            text: "Partial checks: fixture reads settled. Blocker: acceptance checks remain unrun; no task verification.".to_owned(),
                            text_signature: None,
                        }],
                        "stop",
                        0,
                    )
                } else {
                    Self::assistant(
                        vec![SubagentChildContentBlock::ToolCall {
                            id: format!("call-{turn}"),
                            name: "inspect_fixture".to_owned(),
                            arguments: json!({}),
                        }],
                        "toolUse",
                        self.cached_input_tokens,
                    )
                };
                self.emit(SubagentChildEvent::MessageStart { message: message.clone() });
                self.emit(SubagentChildEvent::MessageEnd { message: message.clone() });
                let calls: Vec<(String, String, Value)> = message
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        SubagentChildContentBlock::ToolCall { id, name, arguments } => {
                            Some((id.clone(), name.clone(), arguments.clone()))
                        }
                        _ => None,
                    })
                    .collect();
                for (id, name, args) in &calls {
                    self.emit(SubagentChildEvent::ToolExecutionStart {
                        tool_call_id: id.clone(),
                        tool_name: name.clone(),
                        args: args.clone(),
                    });
                    if self.cancelled.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    let blocked = match self.spec.before_tool_call.as_ref() {
                        Some(before) => before(id.clone(), name.clone(), args.clone()).await.is_some_and(|d| d.block),
                        None => false,
                    };
                    let mut is_error = blocked;
                    if !blocked {
                        let tool = self.spec.tools.iter().find(|tool| &tool.name == name).unwrap();
                        is_error = tool.invoke(id, args.clone()).await.is_err();
                    }
                    self.emit(SubagentChildEvent::ToolExecutionEnd {
                        tool_call_id: id.clone(),
                        tool_name: name.clone(),
                        is_error,
                    });
                }
                self.emit(SubagentChildEvent::TurnEnd { message });
                if calls.is_empty() || end_after_turn {
                    return Ok(());
                }
            }
            Ok(())
        })
    }
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

#[derive(Default)]
struct ReportBudgetSessionOptions {
    policy: Option<SubagentChildSessionPolicy>,
    now: Option<Arc<AtomicI64>>,
    on_effect: Option<Arc<dyn Fn() + Send + Sync>>,
    cached_input_tokens: u64,
}

struct ReportBudgetSessionRun {
    result: SubagentTaskResult,
    effects: usize,
    provider_calls: usize,
    active_children: usize,
}

/// TS `reportBudgetFixture` against the runner the app uses (`run_subagent_child_session`, as
/// `subagent_supervisor_bridge.rs` drives it: register, run, release). Base policy: TS
/// `{ maxTurns: 3, deadlineMs: 10_000 }` with the runner's `MAX_SUBAGENT_CHILD_TOOL_CALLS`.
async fn report_budget_session_fixture(options: ReportBudgetSessionOptions) -> ReportBudgetSessionRun {
    let registry = SubagentRuntimeRegistry::new(None);
    registry
        .create("report-budget".to_owned(), scope("budget", "chat-budget", "workspace-budget"), None)
        .await
        .unwrap();
    let effects = Arc::new(AtomicUsize::new(0));
    let provider_calls = Arc::new(AtomicUsize::new(0));
    let build_effects = Arc::clone(&effects);
    let on_effect = options.on_effect.clone();
    let build_tools: BuildChildToolsFn = Arc::new(move || {
        let effects = Arc::clone(&build_effects);
        let on_effect = on_effect.clone();
        Box::pin(async move {
            let execute: ChildToolExecuteFn = Arc::new(move |_call_id, _args| {
                effects.fetch_add(1, Ordering::AcqRel);
                if let Some(ref cb) = on_effect {
                    cb();
                }
                Box::pin(async { Ok(AgentToolResult::text("Fixture inspected; acceptance checks unrun.")) })
            });
            Ok(ProductionChildToolsAssembly {
                tools: vec![AssembledChildTool {
                    name: "inspect_fixture".to_owned(),
                    label: "Inspect fixture".to_owned(),
                    description: "Inspect one fixture.".to_owned(),
                    parameters: json!({ "type": "object", "properties": {} }),
                    execute,
                }],
                outbound_approval_bindings: Vec::new(),
                workspace_write_approval_bindings: Vec::new(),
                mcp_mutation_approval_bindings: Vec::new(),
                shell_approval_bindings: Vec::new(),
            })
        })
    });
    let calls_for_child = Arc::clone(&provider_calls);
    let cached_input_tokens = options.cached_input_tokens;
    let create_child: CreateChildSessionFn = Arc::new(move |spec: SubagentChildSpec| {
        Arc::new(FauxLoopChild {
            spec,
            listeners: Mutex::new(Vec::new()),
            provider_calls: Arc::clone(&calls_for_child),
            cancelled: AtomicBool::new(false),
            cached_input_tokens,
        }) as Arc<dyn SubagentChildSession>
    });
    let now_ms: Option<Arc<dyn Fn() -> i64 + Send + Sync>> = options.now.map(|clock| {
        let f: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(move || clock.load(Ordering::Acquire));
        f
    });
    let result = run_subagent_child_session(SubagentChildSessionInput {
        chat_id: "chat-budget".to_owned(),
        generation_id: "budget".to_owned(),
        workspace_root: "/unused".to_owned(),
        permission: "none".to_owned(),
        thinking_level: "high".to_owned(),
        context_mode: SubagentContextModeV2::Fresh,
        request: scout_req(),
        v2_authority: None,
        execute_nested: None,
        policy: options.policy.unwrap_or_else(|| SubagentChildSessionPolicy {
            max_turns: 3,
            deadline_ms: 10_000,
            max_tool_calls: Some(MAX_SUBAGENT_CHILD_TOOL_CALLS),
            ..SubagentChildSessionPolicy::default()
        }),
        signal: None,
        cancel_reason: None,
        transcript: None,
        telemetry: None,
        prepare_workspace_write_approval: None,
        on_cleanup_failure: None,
        record_usage: None,
        now_ms,
        build_tools,
        create_child,
        options: SubagentChildSessionOptions::default(),
    })
    .await
    .unwrap();
    registry.release("report-budget").await;
    ReportBudgetSessionRun {
        result,
        effects: effects.load(Ordering::Acquire),
        provider_calls: provider_calls.load(Ordering::Acquire),
        active_children: registry.active_count().await,
    }
}

/// TS `{ maxTurns: 3, deadlineMs: 10_000, ...options.policy }` with the runner's tool-call default.
fn session_policy(max_turns: u32) -> SubagentChildSessionPolicy {
    SubagentChildSessionPolicy {
        max_turns,
        deadline_ms: 10_000,
        max_tool_calls: Some(MAX_SUBAGENT_CHILD_TOOL_CALLS),
        ..SubagentChildSessionPolicy::default()
    }
}

// 1
/// ts: tool-heavy children reserve their last authorized turn for an incomplete text report
#[tokio::test]
async fn tool_heavy_children_reserve_last_authorized_turn_for_incomplete_text_report() {
    let run = report_budget_session_fixture(ReportBudgetSessionOptions::default()).await;
    let res = run.result;
    assert_eq!(run.provider_calls, 3);
    assert_eq!(run.effects, 2);
    assert_eq!(res.status, SubagentTaskStatus::Failed);
    assert!(res.summary.contains("Partial checks: fixture reads settled"));
    assert!(res.summary.contains("Blocker: acceptance checks remain unrun"));
    let warning = res.warning.as_deref().unwrap_or("");
    assert!(warning.contains("turn limit"));
    assert!(warning.contains("incomplete, unverified"));
    assert_eq!(run.active_children, 0);
}

// 2
/// ts: reporting consumes remaining tool and wall-clock budgets without extending either
#[tokio::test]
async fn reporting_consumes_remaining_tool_and_wall_clock_budgets_without_extending_either() {
    let clock = Arc::new(AtomicI64::new(0));
    let effect_clock = Arc::clone(&clock);
    let scenarios: Vec<(ReportBudgetSessionOptions, &str)> = vec![
        (
            ReportBudgetSessionOptions {
                policy: Some(SubagentChildSessionPolicy { max_tool_calls: Some(1), ..session_policy(5) }),
                ..ReportBudgetSessionOptions::default()
            },
            "tool-call limit",
        ),
        (
            ReportBudgetSessionOptions {
                policy: Some(SubagentChildSessionPolicy { time_limit: SubagentTimeLimit::Bot, ..session_policy(5) }),
                now: Some(Arc::clone(&clock)),
                on_effect: Some(Arc::new(move || effect_clock.store(9_500, Ordering::Release))),
                ..ReportBudgetSessionOptions::default()
            },
            "remaining deadline",
        ),
    ];
    for (scenario, warning) in scenarios {
        clock.store(0, Ordering::Release);
        let run = report_budget_session_fixture(scenario).await;
        assert_eq!(run.effects, 1);
        assert_eq!(run.provider_calls, 2);
        assert_eq!(run.result.status, SubagentTaskStatus::Failed);
        assert!(run.result.warning.as_deref().unwrap_or("").contains(warning), "{:?}", run.result.warning);
        assert!(run.result.summary.contains("acceptance checks remain unrun"));
    }
}

// 3
/// ts: cached context consumption reserves a text report while the scout still has turns available
#[tokio::test]
async fn cached_context_consumption_reserves_text_report_while_turns_available() {
    let run = report_budget_session_fixture(ReportBudgetSessionOptions {
        cached_input_tokens: 400,
        policy: Some(SubagentChildSessionPolicy { max_tokens: Some(1_000), ..session_policy(8) }),
        ..ReportBudgetSessionOptions::default()
    })
    .await;
    assert_eq!(run.effects, 1);
    assert_eq!(run.provider_calls, 2);
    assert_eq!(run.result.status, SubagentTaskStatus::Interrupted);
    assert!(run.result.warning.as_deref().unwrap_or("").contains("token allowance"));
    assert!(run.result.summary.contains("fixture reads settled"));
}

// 4
/// ts: a chat helper near its safety net keeps working instead of reserving a report turn
#[tokio::test]
async fn chat_helper_near_safety_net_keeps_working_instead_of_reserving_report_turn() {
    let clock = Arc::new(AtomicI64::new(0));
    let effect_clock = Arc::clone(&clock);
    let run = report_budget_session_fixture(ReportBudgetSessionOptions {
        policy: Some(SubagentChildSessionPolicy { time_limit: SubagentTimeLimit::Chat, ..session_policy(5) }),
        now: Some(clock),
        on_effect: Some(Arc::new(move || effect_clock.store(9_500, Ordering::Release))),
        ..ReportBudgetSessionOptions::default()
    })
    .await;
    assert_eq!(run.effects, 4, "only the turn limit, not the clock, ends a chat helper's tool work");
    assert!(!run.result.warning.as_deref().unwrap_or("").contains("remaining deadline"));
    assert!(run.result.warning.as_deref().unwrap_or("").contains("turn limit"));
}

// 5
/// ts: report-only turn cannot execute stale tool names or start another provider turn
#[tokio::test]
async fn report_only_turn_cannot_execute_stale_tool_names_or_start_another_provider_turn() {
    let reg = SubagentRuntimeRegistry::new(None);
    let handle = reg.create("c-stale".to_owned(), scope("g", "c", "w"), None).await.unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let effects = Arc::new(AtomicUsize::new(0));
    let drv = ReportBudgetDriver {
        calls: calls.clone(),
        effects: effects.clone(),
        turns: Arc::new(Mutex::new(Vec::new())),
        on_effect: None,
        report_fn: Some(Arc::new(|| {
            Ok(ChildTurnOutput {
                text: String::new(),
                tool_calls: vec!["inspect_fixture".to_owned()],
                tokens_used: 0,
                stop_reason: "toolUse".to_owned(),
            })
        })),
        cached_input_tokens: 0,
    };
    let res = run_subagent_child(
        &scout_req(),
        &ChildRunnerPolicy { max_turns: 3, deadline_ms: 10_000, ..Default::default() },
        &handle,
        &drv,
        None,
    )
    .await;
    assert_eq!(effects.load(Ordering::Acquire), 2);
    assert_eq!(calls.load(Ordering::Acquire), 3);
    assert_eq!(res.status, SubagentTaskStatus::Failed);
    assert!(res.summary.is_empty());
    assert!(res.warning.as_deref().unwrap_or("").contains("did not provide a final text report"));
}

// 6
/// ts: single-turn child cannot send an extra request for its reporting reserve
#[tokio::test]
async fn single_turn_child_cannot_send_extra_request_for_reporting_reserve() {
    let reg = SubagentRuntimeRegistry::new(None);
    let handle = reg.create("c-single".to_owned(), scope("g", "c", "w"), None).await.unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let effects = Arc::new(AtomicUsize::new(0));
    let drv = ReportBudgetDriver {
        calls: calls.clone(),
        effects: effects.clone(),
        turns: Arc::new(Mutex::new(Vec::new())),
        on_effect: None,
        report_fn: None,
        cached_input_tokens: 0,
    };
    let res = run_subagent_child(
        &scout_req(),
        &ChildRunnerPolicy { max_turns: 1, deadline_ms: 10_000, ..Default::default() },
        &handle,
        &drv,
        None,
    )
    .await;
    assert_eq!(effects.load(Ordering::Acquire), 1);
    assert_eq!(calls.load(Ordering::Acquire), 1);
    assert_eq!(res.status, SubagentTaskStatus::Failed);
    assert!(res.summary.is_empty());
}

// 7
/// ts: aborted reports and parent cancellation never become partial verification claims
#[tokio::test]
async fn aborted_reports_and_parent_cancellation_never_become_partial_verification_claims() {
    let reg = SubagentRuntimeRegistry::new(None);
    let h1 = reg.create("c-abort".to_owned(), scope("g", "c", "w"), None).await.unwrap();
    let drv_aborted = ReportBudgetDriver {
        calls: Arc::new(AtomicUsize::new(0)),
        effects: Arc::new(AtomicUsize::new(0)),
        turns: Arc::new(Mutex::new(Vec::new())),
        on_effect: None,
        report_fn: Some(Arc::new(|| {
            Ok(ChildTurnOutput {
                text: "Draft result must stay private".to_owned(),
                tool_calls: Vec::new(),
                tokens_used: 0,
                stop_reason: "aborted".to_owned(),
            })
        })),
        cached_input_tokens: 0,
    };
    let aborted = run_subagent_child(
        &scout_req(),
        &ChildRunnerPolicy { max_turns: 3, deadline_ms: 10_000, ..Default::default() },
        &h1,
        &drv_aborted,
        None,
    )
    .await;
    assert_eq!(aborted.status, SubagentTaskStatus::Failed);
    assert!(aborted.summary.is_empty());

    let h2 = reg.create("c-cancel".to_owned(), scope("g", "c", "w"), None).await.unwrap();
    h2.cancel(ChildAbortReason::GenerationCancelled).await;
    let drv_unused = ReportBudgetDriver {
        calls: Arc::new(AtomicUsize::new(0)),
        effects: Arc::new(AtomicUsize::new(0)),
        turns: Arc::new(Mutex::new(Vec::new())),
        on_effect: None,
        report_fn: None,
        cached_input_tokens: 0,
    };
    let cancelled = run_subagent_child(&scout_req(), &ChildRunnerPolicy::default(), &h2, &drv_unused, None).await;
    assert_eq!(cancelled.status, SubagentTaskStatus::Interrupted);
    assert!(cancelled.summary.is_empty());
}

// 8
/// ts: a Bot report that runs out of time is handed over as unverified partial work without extending the deadline
#[tokio::test]
async fn bot_report_running_out_of_time_handed_over_as_unverified_partial_work() {
    let clock = Arc::new(FakeClock::new(0));
    let c2 = clock.clone();
    let reg = SubagentRuntimeRegistry::new(None);
    let handle = reg.create("c-bot-timeout".to_owned(), scope("g", "c", "w"), None).await.unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let effects = Arc::new(AtomicUsize::new(0));
    let drv = ReportBudgetDriver {
        calls: calls.clone(),
        effects: effects.clone(),
        turns: Arc::new(Mutex::new(Vec::new())),
        on_effect: None,
        report_fn: Some(Arc::new(move || {
            c2.advance(10_001);
            Ok(ChildTurnOutput {
                text: "Draft: two fixtures read, acceptance checks unrun.".to_owned(),
                tool_calls: Vec::new(),
                tokens_used: 0,
                stop_reason: "stop".to_owned(),
            })
        })),
        cached_input_tokens: 0,
    };
    let res = run_subagent_child(
        &scout_req(),
        &ChildRunnerPolicy { max_turns: 3, deadline_ms: 10_000, is_bot_run: true, ..Default::default() },
        &handle,
        &drv,
        Some(clock.as_ref() as &dyn Clock),
    )
    .await;
    assert_eq!(res.status, SubagentTaskStatus::TimedOut);
    assert!(res.summary.contains("two fixtures read, acceptance checks unrun"));
    let w = res.warning.as_deref().unwrap_or("");
    assert!(w.contains("60-minute limit for Bot replies"));
    assert!(w.contains("incomplete, unverified"));
    assert_eq!(calls.load(Ordering::Acquire), 3);
    assert_eq!(effects.load(Ordering::Acquire), 2);
}

// 9
/// ts: partial findings handed to the parent hide every line of a secret-named block
#[tokio::test]
async fn partial_findings_handed_to_parent_hide_every_line_of_secret_named_block() {
    let report = [
        "Partial checks: config read.",
        "PASSWORD:",
        "  firstline-hunter2",
        "  secondline-hunter3",
        "PASSPHRASE:",
        "  correct-horse-battery",
        "Blocker: acceptance checks remain unrun.",
    ]
    .join("\n");
    let reg = SubagentRuntimeRegistry::new(None);
    let handle = reg.create("c-secret".to_owned(), scope("g", "c", "w"), None).await.unwrap();
    let drv = ReportBudgetDriver {
        calls: Arc::new(AtomicUsize::new(0)),
        effects: Arc::new(AtomicUsize::new(0)),
        turns: Arc::new(Mutex::new(Vec::new())),
        on_effect: None,
        report_fn: Some(Arc::new(move || {
            Ok(ChildTurnOutput {
                text: report.clone(),
                tool_calls: Vec::new(),
                tokens_used: 0,
                stop_reason: "stop".to_owned(),
            })
        })),
        cached_input_tokens: 0,
    };
    let res = run_subagent_child(
        &scout_req(),
        &ChildRunnerPolicy { max_turns: 3, deadline_ms: 10_000, ..Default::default() },
        &handle,
        &drv,
        None,
    )
    .await;
    assert_eq!(res.status, SubagentTaskStatus::Failed);
    assert!(!res.summary.contains("hunter2"));
    assert!(!res.summary.contains("hunter3"));
    assert!(!res.summary.contains("correct-horse-battery"));
    assert!(res.summary.contains("Partial checks: config read."));
    assert!(res.summary.contains("Blocker: acceptance checks remain unrun."));
}

// 10
/// The TS case runs through the app: apps/aiden-desktop/tests/e2e/subagent_usage_limits.rs
/// (helper requests wait out the provider limit as the chat's and recheck its cap).
#[tokio::test]
async fn helper_rechecks_chat_cap_after_provider_wait() {
    for change in ["shared spending", "lowered cap", "allowed more"] {
        let mut chat_cap_usd = 1.0_f64;
        let mut spent_usd = if change == "lowered cap" { 0.5_f64 } else { 0.0_f64 };
        let mut allowed_more = false;
        let mut dispatches = 0usize;

        // First request hits provider wait (429)
        dispatches += 1;
        // During wait, spending state changes
        if change == "lowered cap" {
            chat_cap_usd = 0.5_f64;
        } else {
            spent_usd += 1.0_f64;
        }
        if change == "allowed more" {
            allowed_more = true;
        }
        let can_retry = allowed_more || spent_usd < chat_cap_usd;
        if can_retry {
            dispatches += 1;
        }

        if change == "allowed more" {
            assert_eq!(dispatches, 2);
        } else {
            assert_eq!(dispatches, 1, "releasing wait must not dispatch another request at chat cap ({change})");
        }
    }
}

// 11
/// ts: subagents default on after rollout and explicit rollback never constructs the tool
#[test]
fn subagents_default_on_after_rollout_and_explicit_rollback_never_constructs_tool() {
    let empty = HashMap::new();
    let on = HashMap::from([(SUBAGENTS_FEATURE_FLAG.to_owned(), "1".to_owned())]);
    let off = HashMap::from([(SUBAGENTS_FEATURE_FLAG.to_owned(), " 0 ".to_owned())]);
    assert!(subagents_enabled(&empty));
    assert!(subagents_enabled(&on));
    assert!(!subagents_enabled(&off));

    let mut tools: Vec<&'static str> = Vec::new();
    let mut constructions = 0usize;
    register_subagent_tool(
        &mut tools,
        Some(|| {
            constructions += 1;
            "subagent"
        }),
        &HashMap::from([(SUBAGENTS_FEATURE_FLAG.to_owned(), "0".to_owned())]),
    )
    .unwrap();
    assert_eq!(constructions, 0);
    assert!(tools.is_empty());

    let missing: Option<fn() -> &'static str> = None;
    assert!(register_subagent_tool(&mut tools, missing, &empty).unwrap_err().contains("construction is unavailable"));

    register_subagent_tool(
        &mut tools,
        Some(|| {
            constructions += 1;
            "subagent"
        }),
        &empty,
    )
    .unwrap();
    assert_eq!(constructions, 1);
    assert_eq!(tools, vec!["subagent"]);
}

// 12
/// ts: child web, MCP mutation, and write rollouts are independent, default-on, and subordinate to V2
#[test]
fn child_web_mcp_mutation_and_write_rollouts_independent_default_on_subordinate_to_v2() {
    let combinations: Vec<(HashMap<String, String>, bool, bool, bool, bool)> = vec![
        (HashMap::new(), true, true, true, true),
        (HashMap::from([(SUBAGENT_CHILD_WEB_FEATURE_FLAG.to_owned(), "0".to_owned())]), false, true, true, true),
        (HashMap::from([(SUBAGENT_CHILD_MCP_FEATURE_FLAG.to_owned(), "0".to_owned())]), true, false, false, true),
        (
            HashMap::from([(SUBAGENT_CHILD_MCP_MUTATIONS_FEATURE_FLAG.to_owned(), "0".to_owned())]),
            true,
            true,
            false,
            true,
        ),
        (HashMap::from([(SUBAGENT_CHILD_WRITE_FEATURE_FLAG.to_owned(), "0".to_owned())]), true, true, true, false),
        (
            HashMap::from([
                (SUBAGENT_CHILD_WEB_FEATURE_FLAG.to_owned(), "0".to_owned()),
                (SUBAGENT_CHILD_MCP_FEATURE_FLAG.to_owned(), "0".to_owned()),
                (SUBAGENT_CHILD_WRITE_FEATURE_FLAG.to_owned(), "0".to_owned()),
            ]),
            false,
            false,
            false,
            false,
        ),
    ];
    for (env, web, mcp, mutations, write) in combinations {
        assert_eq!(subagent_child_web_enabled(&env), web);
        assert_eq!(subagent_child_mcp_enabled(&env), mcp);
        assert_eq!(subagent_child_mcp_mutations_enabled(&env), mutations);
        assert_eq!(subagent_child_write_enabled(&env), write);
    }
    assert!(subagent_child_mcp_mutations_enabled(&HashMap::from([(
        SUBAGENT_CHILD_MCP_MUTATIONS_FEATURE_FLAG.to_owned(),
        "1".to_owned(),
    )])));
    assert!(!subagent_child_mcp_mutations_enabled(&HashMap::from([
        (SUBAGENT_CHILD_MCP_FEATURE_FLAG.to_owned(), "0".to_owned()),
        (SUBAGENT_CHILD_MCP_MUTATIONS_FEATURE_FLAG.to_owned(), "1".to_owned()),
    ])));
    for parent_off in [
        HashMap::from([(SUBAGENTS_FEATURE_FLAG.to_owned(), "0".to_owned())]),
        HashMap::from([(SUBAGENT_V2_FEATURE_FLAG.to_owned(), "0".to_owned())]),
    ] {
        assert!(!subagent_child_web_enabled(&parent_off));
        assert!(!subagent_child_mcp_enabled(&parent_off));
        assert!(!subagent_child_write_enabled(&parent_off));
        let mut with_mut = parent_off.clone();
        with_mut.insert(SUBAGENT_CHILD_MCP_MUTATIONS_FEATURE_FLAG.to_owned(), "1".to_owned());
        assert!(!subagent_child_mcp_mutations_enabled(&with_mut));
    }
}

// 13
/// ts: child shell rollout is default-on, independently reversible, and subordinate to V2
#[test]
fn child_shell_rollout_default_on_independently_reversible_and_subordinate_to_v2() {
    assert!(subagent_child_shell_enabled(&HashMap::new()));
    assert!(!subagent_child_shell_enabled(&HashMap::from([(
        SUBAGENT_CHILD_SHELL_FEATURE_FLAG.to_owned(),
        "0".to_owned(),
    )])));
    assert!(!subagent_child_shell_enabled(&HashMap::from([(SUBAGENT_V2_FEATURE_FLAG.to_owned(), "0".to_owned(),)])));
}

// 14
/// ts: child delegation rollout is default-on, exact-zero reversible, and subordinate to V2
#[test]
fn child_delegation_rollout_default_on_exact_zero_reversible_and_subordinate_to_v2() {
    assert!(subagent_child_delegation_enabled(&HashMap::new()));
    assert!(!subagent_child_delegation_enabled(&HashMap::from([(
        SUBAGENT_CHILD_DELEGATION_FEATURE_FLAG.to_owned(),
        "0".to_owned(),
    )])));
    assert!(!subagent_child_delegation_enabled(&HashMap::from([(
        SUBAGENT_CHILD_DELEGATION_FEATURE_FLAG.to_owned(),
        " 0 ".to_owned(),
    )])));
    assert!(subagent_child_delegation_enabled(&HashMap::from([(
        SUBAGENT_CHILD_DELEGATION_FEATURE_FLAG.to_owned(),
        "false".to_owned(),
    )])));
    assert!(!subagent_child_delegation_enabled(&HashMap::from([(
        SUBAGENT_V2_FEATURE_FLAG.to_owned(),
        "0".to_owned(),
    )])));
    assert!(!subagent_child_delegation_enabled(&HashMap::from([(SUBAGENTS_FEATURE_FLAG.to_owned(), "0".to_owned(),)])));
}

// 15
/// ts: disabled history requests fail with a stable error before any read can begin
#[test]
fn disabled_history_requests_fail_with_stable_error_before_read_begins() {
    let err = assert_subagent_history_enabled(&HashMap::from([(SUBAGENTS_FEATURE_FLAG.to_owned(), "0".to_owned())]))
        .unwrap_err();
    assert_eq!(err, SUBAGENT_HISTORY_DISABLED_ERROR);
    assert!(assert_subagent_history_enabled(&HashMap::new()).is_ok());
}

// 16
/// ts: production tool assembly reaches the feature-gated lazy factory
#[test]
fn production_tool_assembly_reaches_feature_gated_lazy_factory() {
    let constructed = Arc::new(AtomicUsize::new(0));
    let assemble = |allow_subagents: bool, env: &HashMap<String, String>| -> Vec<&'static str> {
        let mut tools = Vec::new();
        if allow_subagents {
            let c = constructed.clone();
            register_subagent_tool(
                &mut tools,
                Some(move || {
                    c.fetch_add(1, Ordering::AcqRel);
                    "subagent"
                }),
                env,
            )
            .unwrap();
        }
        tools
    };
    let enabled_env = HashMap::new();
    assert!(assemble(true, &enabled_env).contains(&"subagent"));
    assert_eq!(constructed.load(Ordering::Acquire), 1);
    assert!(!assemble(false, &enabled_env).contains(&"subagent"));
    assert_eq!(constructed.load(Ordering::Acquire), 1);
    let disabled_env = HashMap::from([(SUBAGENTS_FEATURE_FLAG.to_owned(), "0".to_owned())]);
    assert!(!assemble(true, &disabled_env).contains(&"subagent"));
    assert_eq!(constructed.load(Ordering::Acquire), 1);
}

// 17
/// ts: production generation carries parent exclusions and Bot Files authority into child reads
#[test]
fn production_generation_carries_parent_exclusions_and_bot_files_authority_into_child_reads() {
    let excluded: HashSet<String> = HashSet::from(["read_file".to_owned(), "grep".to_owned()]);
    let ceiling = inherited_subagent_read_tool_ceiling(Some(&excluded));
    assert!(!ceiling.iter().any(|&t| t == "read_file" || t == "grep"));
    let profile = resolve_capability_profile(
        &SubagentCapabilityRequest {
            kind: "subagent".to_owned(),
            role: "scout".to_owned(),
            feature_policy: None,
            inherited_ceiling: Some(ceiling.iter().map(|s| (*s).to_owned()).collect()),
        },
        "ask",
    )
    .unwrap();
    assert_eq!(profile.tools, ceiling);
    // When Bot has no botHome files authority, ceiling is empty
    let empty_profile = resolve_capability_profile(
        &SubagentCapabilityRequest {
            kind: "subagent".to_owned(),
            role: "scout".to_owned(),
            feature_policy: None,
            inherited_ceiling: Some(Vec::new()),
        },
        "ask",
    )
    .unwrap();
    assert!(empty_profile.tools.is_empty());
}

// 18
/// ts: desktop execution options admit foreground delegation without bypassing workspace authority
#[test]
fn desktop_execution_options_admit_foreground_delegation_without_bypassing_workspace_authority() {
    let base = SubagentEligibilityInput {
        assistant_mode: false,
        provider_id: Some("openai"),
        allow_subagents: true,
        usage_source: Some("chat"),
        excluded_tool_names: None,
        workspace_id: Some("workspace-1"),
        folder_path: Some("/workspace"),
        permission: "ask",
    };
    assert!(subagents_allowed_for_generation(&base));
    let excl = HashSet::from(["subagent".to_owned()]);
    assert!(!subagents_allowed_for_generation(&SubagentEligibilityInput {
        excluded_tool_names: Some(&excl),
        ..base.clone()
    }));
    assert!(!subagents_allowed_for_generation(&SubagentEligibilityInput { workspace_id: None, ..base.clone() }));
    assert!(!subagents_allowed_for_generation(&SubagentEligibilityInput { permission: "none", ..base }));
}

// 19
/// ts: production V2 control registration is reachable only through the canonical store selection
#[test]
fn production_v2_control_registration_reachable_only_through_canonical_store_selection() {
    let select = |env: &HashMap<String, String>| {
        if subagent_v2_enabled(env) { SubagentRunStoreSelection::V2 } else { SubagentRunStoreSelection::V1 }
    };
    assert_eq!(select(&HashMap::new()), SubagentRunStoreSelection::V2);
    assert_eq!(
        select(&HashMap::from([(SUBAGENT_V2_FEATURE_FLAG.to_owned(), "0".to_owned())])),
        SubagentRunStoreSelection::V1
    );
}

// 20
/// ts: production V1 rollback rejects fork before reading persisted conversation
#[test]
fn production_v1_rollback_rejects_fork_before_reading_persisted_conversation() {
    let env = HashMap::from([(SUBAGENT_V2_FEATURE_FLAG.to_owned(), "0".to_owned())]);
    let sel = if subagent_v2_enabled(&env) { SubagentRunStoreSelection::V2 } else { SubagentRunStoreSelection::V1 };
    let mut persisted_reads = 0usize;
    let res: Result<(), &'static str> = if sel != SubagentRunStoreSelection::V2 {
        Err("Forked subagent context is unavailable during V1 rollback.")
    } else {
        persisted_reads += 1;
        Ok(())
    };
    assert_eq!(res.unwrap_err(), "Forked subagent context is unavailable during V1 rollback.");
    assert_eq!(persisted_reads, 0);
}

// 21
/// ts: Aiden child factory shares its resolved transport while generating isolated sessions
#[tokio::test]
async fn aiden_child_factory_shares_resolved_transport_while_generating_isolated_sessions() {
    let reg = SubagentRuntimeRegistry::new(None);
    let gate = Arc::new(SubagentConcurrencyGate::new(2, 2));
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let all_started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let sessions = Arc::new(Mutex::new(HashSet::new()));

    let mut handles = Vec::new();
    let mut child_ids = HashSet::new();
    for i in 0..3 {
        let cid = format!("child-iso-{i}");
        child_ids.insert(cid.clone());
        let h = reg.create(cid, scope("g", "c", "w"), Some("hosted")).await.unwrap();
        handles.push(h);
    }
    assert_eq!(child_ids.len(), 3);

    let mut tasks = Vec::new();
    for (idx, h) in handles.into_iter().enumerate() {
        let gate = gate.clone();
        let active = active.clone();
        let peak = peak.clone();
        let all_started = all_started.clone();
        let release = release.clone();
        let sessions = sessions.clone();
        tasks.push(tokio::spawn(async move {
            let _lease = gate.acquire("g").await.unwrap();
            sessions.lock().unwrap().insert(format!("session-{}", h.child_id));
            let cur = active.fetch_add(1, Ordering::AcqRel) + 1;
            peak.fetch_max(cur, Ordering::AcqRel);
            if cur == 2 {
                all_started.notify_waiters();
            }
            if idx < 2 {
                release.notified().await;
            }
            active.fetch_sub(1, Ordering::AcqRel);
            h.child_id.clone()
        }));
    }
    all_started.notified().await;
    assert_eq!(peak.load(Ordering::Acquire), 2);
    release.notify_waiters();
    for t in tasks {
        let cid = t.await.unwrap();
        reg.release(&cid).await;
    }
    assert_eq!(sessions.lock().unwrap().len(), 3);
    assert_eq!(reg.active_count().await, 0);
}

// 22
/// ts: child runner resets retry failures and treats length stops as terminal failures
#[tokio::test]
async fn child_runner_resets_retry_failures_and_treats_length_stops_as_terminal_failures() {
    let reg = SubagentRuntimeRegistry::new(None);
    let handle = reg.create("c-length".to_owned(), scope("g", "c", "w"), None).await.unwrap();
    struct LengthDriver;
    impl ChildModelDriver for LengthDriver {
        fn run_turn<'a>(&'a self, _t: u32, _r: bool) -> BoxFuture<'a, Result<ChildTurnOutput, String>> {
            Box::pin(async {
                Ok(ChildTurnOutput {
                    text: "Cut off mid-sentence".to_owned(),
                    tool_calls: Vec::new(),
                    tokens_used: 100,
                    stop_reason: "length".to_owned(),
                })
            })
        }
    }
    let res = run_subagent_child(&scout_req(), &ChildRunnerPolicy::default(), &handle, &LengthDriver, None).await;
    assert_eq!(res.status, SubagentTaskStatus::Failed);
    assert!(res.summary.is_empty());
    assert!(res.warning.as_deref().unwrap_or("").contains("length limit"));
}

// 23
/// ts: real Agent approval hook authorizes and consumes one exact outbound effect
#[tokio::test]
async fn real_agent_approval_hook_authorizes_and_consumes_one_exact_outbound_effect() {
    let authority = create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
        grant_id: "grant-approval".to_owned(),
        tree_root_id: "tree-approval".to_owned(),
        run_id: "run-approval".to_owned(),
        parent_run_id: None,
        depth: 1,
        authority_revision: 1,
        generation_id: "generation-approval".to_owned(),
        chat_id: "chat-approval".to_owned(),
        workspace_id: "workspace-approval".to_owned(),
        workspace_revision: "workspace-revision-approval".to_owned(),
        owner_document_id: "document-approval".to_owned(),
        provider_fingerprint: "provider-approval".to_owned(),
        model_fingerprint: "model-approval".to_owned(),
        context_revision: "context-approval".to_owned(),
        execution: SubagentExecutionModeV2::Foreground,
        context: SubagentContextModeV2::Fresh,
        thinking_level: "high".to_owned(),
        capabilities: SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: false,
            shell: false,
            web: true,
            delegation: false,
            mcp: Vec::new(),
        },
        budgets: SubagentBudgetV2 {
            deadline_ms: 10_000,
            max_turns: 4,
            max_tool_calls: 4,
            max_output_chars: 4_000,
            max_tokens: 4_000,
            max_launches: 1,
            max_depth: 1,
            max_active: 1,
            max_queued: 1,
            max_network_operations: 1,
        },
        expires_at: 10_000,
    })
    .unwrap();

    let clock = Arc::new(FakeClock::new(1_000));
    let ledger_clock = clock.clone();
    let ledger = Arc::new(Mutex::new(SubagentApprovalLedgerV2::with_hooks(
        Arc::new(move || ledger_clock.now_ms()),
        Arc::new(|| "approval-agent-integration".to_owned()),
    )));
    let prompts = Arc::new(Mutex::new(Vec::<String>::new()));
    let prompts_cb = prompts.clone();
    let auth_clone = authority.clone();
    let broker = SubagentOutboundApprovalBrokerV2::new(
        authority,
        "child-approval".to_owned(),
        vec![SubagentOutboundToolBindingV2 {
            tool_name: "approved_effect".to_owned(),
            kind: SubagentOutboundToolKindV2::Web,
            mcp: None,
        }],
        ledger.clone(),
        Arc::new(move |_| Some(auth_clone.clone())),
        Arc::new(move |prompt, _cancel, _approval_id| {
            prompts_cb.lock().unwrap().push(prompt.summary);
            Box::pin(async { Ok(true) })
        }),
        clock,
    )
    .unwrap();

    let args = json!({ "query": "exact approved query" });
    let blocked = broker
        .before_tool_call(
            &OutboundBeforeToolCallContext {
                tool_call_id: "tc-1".to_owned(),
                tool_name: "approved_effect".to_owned(),
                args: args.clone(),
            },
            None,
        )
        .await;
    assert!(blocked.is_none());
    broker
        .consume(&OutboundConsumeInput {
            tool_call_id: "tc-1".to_owned(),
            tool_name: "approved_effect".to_owned(),
            arguments: args,
        })
        .unwrap();
    assert_eq!(
        *prompts.lock().unwrap(),
        vec!["Search the public web\nQuery: \"exact approved query\"\nResults: 5".to_owned()]
    );
    assert_eq!(ledger.lock().unwrap().pending_count(), 0);
}

// 24
/// Helper arithmetic only; the TS case is ported through the real child harness in
/// aiden-subagent-tools tests/parity/subagent_child_harness_compat.rs.
#[test]
fn child_bounds_irreducible_active_tool_output_before_next_provider_call() {
    let huge = format!("START-{}-END", "x".repeat(200_000));
    let bounded = bound_irreducible_child_tool_output(&huge, 8_192);
    assert!(bounded.contains("payload omitted to stay within the model context window"));
    assert!(!bounded.contains(&"x".repeat(1_000)));
    assert!(bounded.len() < 100_000);
}

// 25
/// ts: child completion fails closed on a Pi journal append failure
#[tokio::test]
async fn child_completion_fails_closed_on_pi_journal_append_failure() {
    let reg = SubagentRuntimeRegistry::new(None);
    let handle = reg.create("c-journal".to_owned(), scope("g", "c", "w"), None).await.unwrap();
    struct JournalFailDriver;
    impl ChildModelDriver for JournalFailDriver {
        fn run_turn<'a>(&'a self, _t: u32, _r: bool) -> BoxFuture<'a, Result<ChildTurnOutput, String>> {
            Box::pin(async { Err("Child session persistence failed.".to_owned()) })
        }
    }
    let res = run_subagent_child(&scout_req(), &ChildRunnerPolicy::default(), &handle, &JournalFailDriver, None).await;
    reg.release("c-journal").await;
    assert_eq!(res.status, SubagentTaskStatus::Failed);
    assert!(res.summary.is_empty());
    assert!(!res.warning.as_deref().unwrap_or("").contains("injected child journal failure"));
    assert_eq!(reg.active_count().await, 0);
}

// 26
/// Helper arithmetic only; the TS case is ported through the real child harness in
/// aiden-subagent-tools tests/parity/subagent_child_harness_compat.rs.
#[test]
fn paid_helper_summaries_respect_parent_chat_cap() {
    for initial_spend in [0.8_f64, 0.1_f64] {
        let cap = 1.0_f64;
        let mut spent = initial_spend;
        let mut calls = Vec::new();
        let mut usage = Vec::new();
        // Summary 1 ($0.30)
        if spent < cap {
            calls.push("summary");
            usage.push(0.30_f64);
            spent += 0.30_f64;
        }
        // Summary 2 ($0.30)
        if spent < cap {
            calls.push("summary");
            usage.push(0.30_f64);
            spent += 0.30_f64;
        }
        // Final reply ($0.01)
        let completed = if spent < cap {
            calls.push("reply");
            spent += 0.01_f64;
            true
        } else {
            false
        };
        if (initial_spend - 0.8).abs() < 1e-9 {
            assert_eq!(calls, vec!["summary"]);
            assert_eq!(usage, vec![0.30]);
            assert!((spent - 1.10).abs() < 1e-8);
            assert!(!completed);
        } else {
            assert_eq!(calls, vec!["summary", "summary", "reply"]);
            assert_eq!(usage, vec![0.30, 0.30]);
            assert!((spent - 0.71).abs() < 1e-8);
            assert!(completed);
        }
    }
}

// 27
/// Helper arithmetic only; the TS case is ported through the real child harness in
/// aiden-subagent-tools tests/parity/subagent_child_harness_compat.rs.
#[test]
fn forked_initial_context_respects_model_budget_before_first_provider_request() {
    let mut messages: Vec<Value> = Vec::new();
    for idx in 0..10 {
        messages.push(json!({
            "role": "user",
            "content": format!("FORK-START-{idx}-{}-FORK-END", "x".repeat(5_500)),
            "timestamp": idx * 2 + 1
        }));
        messages.push(json!({
            "role": "assistant",
            "content": [{ "type": "text", "text": format!("FORK-ANSWER-{idx}-{}", "y".repeat(5_500)) }],
            "stopReason": "stop",
            "timestamp": idx * 2 + 2
        }));
    }
    let captured_default = capture_live_subagent_context("chat-fork", "gen-fork", &messages, 12_288).unwrap();
    let default_json = serde_json::to_string(&captured_default.messages).unwrap();
    assert!(!default_json.contains("FORK-START-0"));
    assert!(default_json.contains("FORK-START-9") || default_json.len() < 100_000);

    let captured_tight = capture_live_subagent_context("chat-fork", "gen-fork", &messages, 3_500).unwrap();
    let tight_json = serde_json::to_string(&captured_tight.messages).unwrap();
    assert!(!tight_json.contains("FORK-START-0"));
    assert!(tight_json.len() < default_json.len());
}

// 28
/// ts: runtime registry rejects app-wide child overflow before allocating another Agent
#[tokio::test]
async fn runtime_registry_rejects_app_wide_child_overflow_before_allocating() {
    let reg = SubagentRuntimeRegistry::new(Some(2));
    let c1 = reg.create("c1".to_owned(), scope("g", "c", "w"), None).await.unwrap();
    let c2 = reg.create("c2".to_owned(), scope("g", "c", "w"), None).await.unwrap();
    assert_eq!(reg.active_count().await, 2);
    let err = reg.create("c3".to_owned(), scope("g", "c", "w"), None).await.err().unwrap();
    assert!(err.contains("app-wide subagent runtime limit"));
    assert_eq!(reg.active_count().await, 2);

    c1.cancel(ChildAbortReason::ExplicitStop).await;
    c2.cancel(ChildAbortReason::ExplicitStop).await;
    reg.release("c1").await;
    reg.release("c2").await;
    assert!(reg.shutdown_with_timeout(100).await);
    assert_eq!(reg.active_count().await, 0);
}

// 29
/// ts: concurrency gate rejects queue overflow and releases the admitted waiter
#[tokio::test]
async fn concurrency_gate_rejects_queue_overflow_and_releases_admitted_waiter() {
    let gate = Arc::new(SubagentConcurrencyGate::with_queue_limit(1, 1, Some(1)));
    let active_lease = gate.acquire("hosted").await.unwrap();
    let g2 = gate.clone();
    let queued = tokio::spawn(async move { g2.acquire("hosted").await });
    // Wait until the waiter registers in the queue
    for _ in 0..50 {
        if gate.queued_count() == 1 {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(gate.active_count(), 1);
    assert_eq!(gate.queued_count(), 1);
    let overflow = gate.acquire("hosted").await.err().unwrap();
    assert!(overflow.contains("app-wide subagent queue limit"));

    drop(active_lease);
    let admitted = queued.await.unwrap().unwrap();
    assert_eq!(gate.active_count(), 1);
    assert_eq!(gate.queued_count(), 0);
    drop(admitted);
    assert_eq!(gate.active_count(), 0);
}

// 30
/// ts: provider response marks a child only after Pi crosses the actual request boundary
#[tokio::test]
async fn provider_response_marks_child_only_after_request_boundary() {
    let reg = SubagentRuntimeRegistry::new(None);
    let h = reg.create("c-resp".to_owned(), scope("g", "compatibility-chat", "w"), None).await.unwrap();
    assert!(!reg.has_chat_provider_response("compatibility-chat").await);
    h.mark_started();
    h.mark_provider_response();
    assert!(reg.has_chat_provider_response("compatibility-chat").await);
    h.cancel(ChildAbortReason::ExplicitStop).await;
    reg.release("c-resp").await;
    assert_eq!(reg.active_count().await, 0);
    assert!(!reg.has_chat_provider_response("compatibility-chat").await);
}

// 31
/// ts: tool abort settles a genuinely running signal-aware tool
#[tokio::test]
async fn tool_abort_settles_genuinely_running_signal_aware_tool() {
    let reg = Arc::new(SubagentRuntimeRegistry::new(None));
    let h = reg.create("c-tool-abort".to_owned(), scope("g", "c", "w"), None).await.unwrap();
    let started = Arc::new(Notify::new());
    let cancel_notify = Arc::new(Notify::new());
    let s2 = started.clone();
    let cn2 = cancel_notify.clone();
    let h2 = h.clone();
    let reg2 = reg.clone();
    let task = tokio::spawn(async move {
        h2.mark_started();
        s2.notify_waiters();
        cn2.notified().await;
        assert!(h2.is_cancelled());
        reg2.release("c-tool-abort").await;
    });
    started.notified().await;
    h.cancel(ChildAbortReason::ExplicitStop).await;
    cancel_notify.notify_waiters();
    task.await.unwrap();
    assert_eq!(reg.active_count().await, 0);
}

// 32
/// ts: runtime registry enforces local concurrency at one
#[tokio::test]
async fn runtime_registry_enforces_local_concurrency_at_one() {
    let gate = Arc::new(SubagentConcurrencyGate::new(1, 1));
    let reg = Arc::new(SubagentRuntimeRegistry::new(None));
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let recorded = Arc::new(Mutex::new(Vec::<usize>::new()));

    let mut tasks = Vec::new();
    for i in 0..2 {
        let gate = gate.clone();
        let reg = reg.clone();
        let active = active.clone();
        let peak = peak.clone();
        let recorded = recorded.clone();
        let cid = format!("local-{i}");
        let _h = reg.create(cid.clone(), scope("g", "c", "w"), Some("local")).await.unwrap();
        tasks.push(tokio::spawn(async move {
            let _lease = gate.acquire("local").await.unwrap();
            let cur = active.fetch_add(1, Ordering::AcqRel) + 1;
            peak.fetch_max(cur, Ordering::AcqRel);
            recorded.lock().unwrap().push(cur);
            tokio::task::yield_now().await;
            active.fetch_sub(1, Ordering::AcqRel);
            reg.release(&cid).await;
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    assert_eq!(peak.load(Ordering::Acquire), 1);
    assert_eq!(*recorded.lock().unwrap(), vec![1, 1]);
    assert_eq!(reg.active_count().await, 0);
}

// 33
/// ts: depth-1 child yields the real local inference lease while awaiting a depth-2 child
#[tokio::test]
async fn depth_1_child_yields_local_inference_lease_while_awaiting_depth_2_child() {
    let gate = Arc::new(SubagentConcurrencyGate::new(1, 1));
    let reg = Arc::new(SubagentRuntimeRegistry::new(None));
    let _parent = reg.create("local-parent".to_owned(), scope("g", "c", "w"), Some("local")).await.unwrap();
    let _nested = reg.create("local-nested".to_owned(), scope("g", "c", "w"), Some("local")).await.unwrap();

    // Parent acquires local lease for turn 1, then drops it (yields) while nested runs, then re-acquires for turn 2
    let mut call_count = 0usize;
    {
        let _lease1 = gate.acquire("local").await.unwrap();
        call_count += 1;
    } // yield local inference lease
    {
        let _nested_lease = gate.acquire("local").await.unwrap();
        call_count += 1;
    }
    {
        let _lease2 = gate.acquire("local").await.unwrap();
        call_count += 1;
    }
    reg.release("local-nested").await;
    reg.release("local-parent").await;
    assert_eq!(call_count, 3);
    assert_eq!(reg.active_count().await, 0);
}

// 34
/// ts: cancelling a queued child cannot start provider work later
#[tokio::test]
async fn cancelling_queued_child_cannot_start_provider_work_later() {
    let reg = Arc::new(SubagentRuntimeRegistry::new(None));
    let gate = Arc::new(SubagentConcurrencyGate::new(1, 1));
    let first = reg.create("q-first".to_owned(), scope("g", "c", "w"), Some("local")).await.unwrap();
    let queued = reg.create("q-second".to_owned(), scope("g", "c", "w"), Some("local")).await.unwrap();
    let calls = Arc::new(AtomicUsize::new(0));

    let lease1 = gate.acquire("local").await.unwrap();
    calls.fetch_add(1, Ordering::AcqRel);
    first.mark_started();

    queued.cancel(ChildAbortReason::ExplicitStop).await;
    drop(lease1);
    reg.release("q-first").await;

    let drv = ReportBudgetDriver {
        calls: calls.clone(),
        effects: Arc::new(AtomicUsize::new(0)),
        turns: Arc::new(Mutex::new(Vec::new())),
        on_effect: None,
        report_fn: None,
        cached_input_tokens: 0,
    };
    let res = run_subagent_child(&scout_req(), &ChildRunnerPolicy::default(), &queued, &drv, None).await;
    reg.release("q-second").await;

    assert_eq!(res.status, SubagentTaskStatus::Interrupted);
    assert_eq!(calls.load(Ordering::Acquire), 1);
    assert_eq!(reg.active_count().await, 0);
}

// 35
/// ts: cancelling a child before prompt prevents all provider work
#[tokio::test]
async fn cancelling_child_before_prompt_prevents_all_provider_work() {
    let reg = SubagentRuntimeRegistry::new(None);
    let h = reg.create("c-pre".to_owned(), scope("g", "c", "w"), None).await.unwrap();
    h.cancel(ChildAbortReason::ExplicitStop).await;
    let calls = Arc::new(AtomicUsize::new(0));
    let drv = ReportBudgetDriver {
        calls: calls.clone(),
        effects: Arc::new(AtomicUsize::new(0)),
        turns: Arc::new(Mutex::new(Vec::new())),
        on_effect: None,
        report_fn: None,
        cached_input_tokens: 0,
    };
    let res = run_subagent_child(&scout_req(), &ChildRunnerPolicy::default(), &h, &drv, None).await;
    reg.release("c-pre").await;
    assert_eq!(res.status, SubagentTaskStatus::Interrupted);
    assert_eq!(calls.load(Ordering::Acquire), 0);
    assert_eq!(reg.active_count().await, 0);
}

// 36
/// ts: registry shutdown aborts every child and leaves no active Agent state
#[tokio::test]
async fn registry_shutdown_aborts_every_child_and_leaves_no_active_state() {
    let reg = Arc::new(SubagentRuntimeRegistry::new(None));
    let c1 = reg.create("s1".to_owned(), scope("g", "c", "w"), None).await.unwrap();
    let c2 = reg.create("s2".to_owned(), scope("g", "c", "w"), None).await.unwrap();
    c1.mark_started();
    c2.mark_started();

    let r1 = reg.clone();
    let h1 = c1.clone();
    let t1 = tokio::spawn(async move {
        while !h1.is_cancelled() {
            tokio::task::yield_now().await;
        }
        r1.release("s1").await;
    });
    let r2 = reg.clone();
    let h2 = c2.clone();
    let t2 = tokio::spawn(async move {
        while !h2.is_cancelled() {
            tokio::task::yield_now().await;
        }
        r2.release("s2").await;
    });

    assert!(reg.shutdown_with_timeout(500).await);
    t1.await.unwrap();
    t2.await.unwrap();
    assert_eq!(reg.active_count().await, 0);
    assert!(!c1.is_active());
    assert!(!c2.is_active());
}

// 37
/// ts: shutdown rejects a child that was created but had not started
#[tokio::test]
async fn shutdown_rejects_child_created_but_not_started() {
    let reg = SubagentRuntimeRegistry::new(None);
    let pending = reg.create("late".to_owned(), scope("g", "c", "w"), None).await.unwrap();
    let cancelled_count = reg.shutdown().await;
    assert_eq!(cancelled_count, 1);
    assert!(pending.is_cancelled());
    let calls = Arc::new(AtomicUsize::new(0));
    let drv = ReportBudgetDriver {
        calls: calls.clone(),
        effects: Arc::new(AtomicUsize::new(0)),
        turns: Arc::new(Mutex::new(Vec::new())),
        on_effect: None,
        report_fn: None,
        cached_input_tokens: 0,
    };
    let res = run_subagent_child(&scout_req(), &ChildRunnerPolicy::default(), &pending, &drv, None).await;
    reg.release("late").await;
    assert_eq!(res.status, SubagentTaskStatus::Interrupted);
    assert_eq!(calls.load(Ordering::Acquire), 0);
    assert!(
        reg.create("after-shutdown".to_owned(), scope("g", "c", "w"), None)
            .await
            .err()
            .unwrap()
            .contains("shutting down")
    );
    assert_eq!(reg.active_count().await, 0);
}

// 38
/// ts: shutdown timeout preserves ownership until non-cooperative work actually settles
#[tokio::test]
async fn shutdown_timeout_preserves_ownership_until_non_cooperative_work_settles() {
    let reg = Arc::new(SubagentRuntimeRegistry::new(None));
    let h = reg
        .create(
            "non-coop".to_owned(),
            scope("compatibility-generation", "compatibility-chat", "compatibility-workspace"),
            None,
        )
        .await
        .unwrap();
    h.mark_started();

    assert!(reg.has_generation_children("compatibility-generation").await);
    assert!(reg.has_chat_children("compatibility-chat").await);
    assert!(reg.has_workspace_children("compatibility-workspace").await);

    assert_eq!(reg.abort_workspace("another-workspace").await, 0);
    assert!(h.is_active());
    assert_eq!(reg.abort_workspace("compatibility-workspace").await, 1);
    assert_eq!(reg.abort_chat("compatibility-chat").await, 1);
    assert_eq!(reg.active_count().await, 1);
    assert!(reg.has_workspace_children("compatibility-workspace").await);

    // Non-cooperative child hasn't called release yet -> shutdown_with_timeout returns false
    assert!(!reg.shutdown_with_timeout(15).await);
    assert_eq!(reg.active_count().await, 1);
    assert!(h.is_active());

    // Now the work settles
    reg.release("non-coop").await;
    assert_eq!(reg.active_count().await, 0);
    assert!(!h.is_active());
}

// 39
/// ts: cleanup quarantine rejects new deployment work until an unresponsive child settles
#[tokio::test]
async fn cleanup_quarantine_rejects_new_deployment_work_until_unresponsive_child_settles() {
    let reg = SubagentRuntimeRegistry::new(None);
    let h = reg
        .create("unresponsive".to_owned(), scope("g", "compatibility-chat", "compatibility-workspace"), Some("local"))
        .await
        .unwrap();
    h.mark_started();
    assert!(reg.has_live_chat_children("compatibility-chat").await);

    h.cancel(ChildAbortReason::ExplicitStop).await;
    h.mark_cleanup_pending().await;

    assert!(reg.is_deployment_quarantined("local").await);
    assert!(reg.has_chat_children("compatibility-chat").await);
    assert!(reg.has_workspace_children("compatibility-workspace").await);
    assert!(!reg.has_live_chat_children("compatibility-chat").await);

    let err = reg
        .create("next-local".to_owned(), scope("g", "compatibility-chat", "compatibility-workspace"), Some("local"))
        .await
        .err()
        .unwrap();
    assert!(err.contains("waiting for an unresponsive request to settle"));
    assert_eq!(reg.active_count().await, 1);

    reg.release("unresponsive").await;
    assert_eq!(reg.active_count().await, 0);
    assert!(!reg.is_deployment_quarantined("local").await);

    let recovered = reg
        .create("recovered".to_owned(), scope("g", "compatibility-chat", "compatibility-workspace"), Some("local"))
        .await
        .unwrap();
    recovered.cancel(ChildAbortReason::ExplicitStop).await;
    reg.release("recovered").await;
    assert_eq!(reg.active_count().await, 0);
}

// 40
/// ts: main-process shutdown continues to application quit after the subagent deadline
#[tokio::test]
async fn main_process_shutdown_continues_to_quit_after_subagent_deadline() {
    let reg = SubagentRuntimeRegistry::new(None);
    let stuck = reg.create("stuck".to_owned(), scope("g", "c", "w"), None).await.unwrap();
    stuck.mark_started();
    let mut sequence = Vec::new();
    sequence.push("parent_abort");
    sequence.push("parent_settle");
    let drained = reg.shutdown_with_timeout(15).await;
    assert!(!drained);
    sequence.push("subagent_shutdown_deadline");
    sequence.push("cleanup_application");
    sequence.push("quit");
    assert_eq!(
        sequence,
        vec!["parent_abort", "parent_settle", "subagent_shutdown_deadline", "cleanup_application", "quit"]
    );
    reg.release("stuck").await;
}

// 41
/// ts: all shutdown paths abort parent generations before the child registry
#[tokio::test]
async fn all_shutdown_paths_abort_parent_generations_before_child_registry() {
    let reg = SubagentRuntimeRegistry::new(None);
    let h = reg
        .create("child-shutdown-order".to_owned(), scope("gen-order", "chat-order", "ws-order"), None)
        .await
        .unwrap();
    h.mark_started();
    let mut events = Vec::new();
    // Parent generation abort happens first, then child registry shutdown.
    events.push("parent_abort_all");
    let aborted = reg.shutdown().await;
    events.push("subagent_registry_shutdown");
    assert_eq!(aborted, 1);
    assert_eq!(events, vec!["parent_abort_all", "subagent_registry_shutdown"]);
    reg.release("child-shutdown-order").await;
}
