//! port-of: main/services/subagents/watchdog/subagent-watchdog.test.ts
//!
//! Rust-only: the child runner's mid-run Watchdog hook (TS `runSubagentChild`
//! `recordCommittedMutation` -> `watchdog.reviewMidRun`, `subagent-child-runner.ts`) driven by a
//! real `SubagentWatchdogController` through `supervisor_watchdog_controller`. The TS watchdog
//! tests call `controller.childHook` directly; no TS test runs it through the child runner.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::AgentToolResult;
use aiden_subagent_tools::watchdog::core::{
    SubagentWatchdogCadence, SubagentWatchdogFinding, SubagentWatchdogSettings, SubagentWatchdogVerdict,
    SubagentWatchdogVerdictSeverity, resolve_effective_subagent_watchdog_config,
};
use aiden_subagent_tools::watchdog::runner::{
    CreateSubagentWatchdogControllerInput, SubagentWatchdogCallOutcome, SubagentWatchdogController,
    supervisor_watchdog_controller,
};
use aiden_subagents::child_runtime::{
    AssembledChildTool, BoxFuture, ProductionChildToolsAssembly, ShellApprovalBinding, SubagentChildEvent,
    SubagentChildEventListener, SubagentChildMessage, SubagentChildPromptOutcome, SubagentChildSession,
    SubagentChildSessionInput, SubagentChildSessionOptions, SubagentChildSessionPolicy, run_subagent_child_session,
};
use aiden_subagents::contracts::{SubagentTaskRequest, SubagentTaskStatus};
use aiden_subagents::wire::{SubagentAcceptanceStatus, SubagentContextModeV2, SubagentWatchdogStatus};
use tempfile::TempDir;

fn blocker_controller(dir: &TempDir, reviews: Arc<AtomicU32>) -> Arc<SubagentWatchdogController> {
    Arc::new(SubagentWatchdogController::new(CreateSubagentWatchdogControllerInput {
        config: resolve_effective_subagent_watchdog_config(
            Some(&SubagentWatchdogSettings {
                enabled: Some(true),
                cadence: Some(SubagentWatchdogCadence::MidRun),
                mid_run_every_tool_calls: Some(1),
                ..Default::default()
            }),
            &HashMap::new(),
        ),
        allow_watchdog: true,
        workspace_root: dir.path().to_path_buf(),
        load_approved_guidance: None,
        invoke: Arc::new(move |_, _, _, _, _, _, _| {
            reviews.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                SubagentWatchdogCallOutcome::Ok {
                    verdict: SubagentWatchdogVerdict {
                        severity: SubagentWatchdogVerdictSeverity::Blocker,
                        scope_drift: false,
                        findings: vec![SubagentWatchdogFinding {
                            title: "Auth bug".to_owned(),
                            detail: "Missing check".to_owned(),
                            path: Some("src/auth.ts".to_owned()),
                        }],
                        guidance: None,
                    },
                }
            })
        }),
    }))
}

/// A child that runs `run_command` twice, then reports; records steers and cancels.
struct CommandSession {
    tools: Vec<AssembledChildTool>,
    listeners: Mutex<Vec<SubagentChildEventListener>>,
    steers: Arc<Mutex<Vec<String>>>,
    cancelled: Arc<AtomicU32>,
}

impl SubagentChildSession for CommandSession {
    fn subscribe(&self, listener: SubagentChildEventListener) {
        self.listeners.lock().unwrap().push(listener);
    }
    fn state_messages(&self) -> Vec<SubagentChildMessage> {
        Vec::new()
    }
    fn prompt<'a>(&'a self, _prompt: String) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn cancel(&self) {
        self.cancelled.fetch_add(1, Ordering::SeqCst);
    }
    fn steer(&self, instruction: String) {
        self.steers.lock().unwrap().push(instruction);
    }
    fn prompt_outcome<'a>(&'a self, _prompt: String) -> BoxFuture<'a, Result<SubagentChildPromptOutcome, String>> {
        Box::pin(async move {
            let emit = |ev: SubagentChildEvent| {
                for l in self.listeners.lock().unwrap().clone() {
                    l(ev.clone());
                }
            };
            emit(SubagentChildEvent::TurnStart);
            let cmd = self.tools.iter().find(|t| t.name == "run_command").expect("run_command mounted");
            for i in 0..2 {
                if self.cancelled.load(Ordering::SeqCst) > 0 {
                    return Ok(SubagentChildPromptOutcome::AppCancelled);
                }
                cmd.invoke(&format!("call-{i}"), serde_json::json!({ "command": "npm test" })).await?;
            }
            if self.cancelled.load(Ordering::SeqCst) > 0 {
                return Ok(SubagentChildPromptOutcome::AppCancelled);
            }
            emit(SubagentChildEvent::MessageEnd { message: SubagentChildMessage::assistant_text("Done.") });
            Ok(SubagentChildPromptOutcome::Completed)
        })
    }
}

struct Ran {
    result: aiden_subagents::contracts::SubagentTaskResult,
    steers: Vec<String>,
    cancelled: u32,
    commands: u32,
}

async fn run_child(watchdog: Option<Arc<dyn aiden_subagents::acceptance::SubagentChildWatchdogHook>>) -> Ran {
    let request: SubagentTaskRequest = serde_json::from_value(serde_json::json!({
        "role": "implementer",
        "label": "Fix auth",
        "task": "Fix the auth check",
    }))
    .unwrap();
    let steers: Arc<Mutex<Vec<String>>> = Arc::default();
    let cancelled: Arc<AtomicU32> = Arc::default();
    let commands: Arc<AtomicU32> = Arc::default();
    let (s, c, n) = (Arc::clone(&steers), Arc::clone(&cancelled), Arc::clone(&commands));
    let result = run_subagent_child_session(SubagentChildSessionInput {
        chat_id: "chat-wd".to_owned(),
        generation_id: "gen-wd".to_owned(),
        workspace_root: "/unused".to_owned(),
        permission: "full".to_owned(),
        thinking_level: "low".to_owned(),
        context_mode: SubagentContextModeV2::Fresh,
        request,
        v2_authority: None,
        execute_nested: None,
        policy: SubagentChildSessionPolicy::default(),
        signal: None,
        cancel_reason: None,
        transcript: None,
        telemetry: None,
        prepare_workspace_write_approval: None,
        on_cleanup_failure: None,
        record_usage: None,
        now_ms: None,
        build_tools: Arc::new(move || {
            let n = Arc::clone(&n);
            Box::pin(async move {
                Ok(ProductionChildToolsAssembly {
                    tools: vec![AssembledChildTool {
                        name: "run_command".to_owned(),
                        label: "Run command".to_owned(),
                        description: "Run a command".to_owned(),
                        parameters: serde_json::json!({ "type": "object" }),
                        execute: Arc::new(move |_id, _args| {
                            let n = Arc::clone(&n);
                            Box::pin(async move {
                                n.fetch_add(1, Ordering::SeqCst);
                                Ok(AgentToolResult::text("ok"))
                            })
                        }),
                    }],
                    outbound_approval_bindings: Vec::new(),
                    workspace_write_approval_bindings: Vec::new(),
                    mcp_mutation_approval_bindings: Vec::new(),
                    shell_approval_bindings: vec![ShellApprovalBinding { tool_name: "run_command".to_owned() }],
                })
            })
        }),
        create_child: Arc::new(move |spec| {
            Arc::new(CommandSession {
                tools: spec.tools,
                listeners: Mutex::new(Vec::new()),
                steers: Arc::clone(&s),
                cancelled: Arc::clone(&c),
            })
        }),
        options: SubagentChildSessionOptions { watchdog, ..Default::default() },
    })
    .await
    .unwrap();
    let steers = steers.lock().unwrap().clone();
    Ran { result, steers, cancelled: cancelled.load(Ordering::SeqCst), commands: commands.load(Ordering::SeqCst) }
}

/// A blocker steers the child; the second consecutive blocker halts it as rejected with the
/// blockers, and the result carries the watchdog status.
#[tokio::test]
async fn mid_run_blockers_steer_then_halt_the_child_as_rejected() {
    let dir = TempDir::new().unwrap();
    let reviews = Arc::new(AtomicU32::new(0));
    let ctrl = supervisor_watchdog_controller(blocker_controller(&dir, Arc::clone(&reviews)));
    let ran = run_child(ctrl.child_hook.clone()).await;

    assert_eq!(reviews.load(Ordering::SeqCst), 2, "one mid-run review per committed command");
    assert_eq!(ran.steers.len(), 1, "the first blocker steers the live child");
    assert!(ran.steers[0].contains("Auth bug"), "steer carries the finding: {:?}", ran.steers);
    assert_eq!(ran.cancelled, 1, "the stalemate cancels the child once");
    assert_eq!(ran.result.status, SubagentTaskStatus::Failed);
    assert_eq!(ran.result.acceptance_status, Some(SubagentAcceptanceStatus::Rejected));
    assert_eq!(ran.result.watchdog_status, Some(SubagentWatchdogStatus::Blocked));
    assert_eq!(
        ran.result.warning.as_deref(),
        Some("Subagent watchdog reached 2 consecutive blockers and halted steering.")
    );
    assert!(ran.result.acceptance_blockers.as_ref().is_some_and(|b| !b.is_empty()));
    // The same controller is the boundary runner the acceptance gate uses.
    assert!(ctrl.boundary_runner.is_some());
    assert!(ctrl.controller.downcast::<SubagentWatchdogController>().is_ok());
}

/// A disabled controller mounts no hook, so commands run unreviewed and the child completes.
#[tokio::test]
async fn a_disabled_watchdog_controller_leaves_the_child_unreviewed() {
    let dir = TempDir::new().unwrap();
    let reviews = Arc::new(AtomicU32::new(0));
    let disabled = Arc::new(SubagentWatchdogController::new(CreateSubagentWatchdogControllerInput {
        config: resolve_effective_subagent_watchdog_config(None, &HashMap::new()),
        allow_watchdog: true,
        workspace_root: dir.path().to_path_buf(),
        load_approved_guidance: None,
        invoke: {
            let reviews = Arc::clone(&reviews);
            Arc::new(move |_, _, _, _, _, _, _| {
                reviews.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { SubagentWatchdogCallOutcome::Unavailable { reason: "unused".to_owned() } })
            })
        },
    }));
    let ctrl = supervisor_watchdog_controller(disabled);
    assert!(ctrl.child_hook.is_none() && ctrl.boundary_runner.is_none());
    let ran = run_child(ctrl.child_hook).await;
    assert_eq!(ran.commands, 2);
    assert_eq!(reviews.load(Ordering::SeqCst), 0);
    assert_eq!(ran.result.status, SubagentTaskStatus::Completed);
    assert_eq!(ran.result.watchdog_status, None);
}
