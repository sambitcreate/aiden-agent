//! port-of: main/services/pi-agent-runtime-harness.test.ts

use std::sync::{Arc, Mutex};

use aiden_agent_core::{AgentContext, AgentError, AgentHooks, AgentMessage, CancelSignal, CompletedTurn, TurnUpdate};
use aiden_agent_runtime::effects::{
    EffectDatabase, EffectState, EffectStore, OperationState, Replay, effect_data_store,
};
use aiden_agent_runtime::harness::HarnessExtras;
use aiden_agent_runtime::harness_contributions::{
    ExtensionContribution, RuntimeResourceSnapshot, SkillResource, resolve_runtime_contribution_snapshot,
};
use aiden_agent_runtime::session::SessionPort;
use aiden_agent_runtime::{
    AppendEach, AppendMessages, CANVAS_STATUS_SECTION, EffectBinding, HostFaultKind, OutcomeKind, RunInput, RunOptions,
    canvas_status_notes_in, with_canvas_status_note, with_journaled_canvas_status_note,
};
use aiden_agent_testkit::{FakeTool, FauxStep, clock, memory_session, text_reply, tool_reply};
use aiden_compaction::chat_sync::append_pi_messages;
use aiden_core::FakeClock;
use aiden_fs::StoreError;
use aiden_fs::store::CacheFence;
use aiden_json::{Object, Value, json};
use aiden_pi_ai::{Message, MessageContent, StopReason, SystemMessage};
use aiden_tools::seam::ReplayPolicy;
use async_trait::async_trait;
use tokio::sync::Notify;

use crate::support::{Managed, managed, prompt};

struct TempRoot(std::path::PathBuf);

impl TempRoot {
    fn new(prefix: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("{prefix}{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn append(text: &str) -> RunInput {
    RunInput::AppendAndRun { message: prompt(text), following: Vec::new() }
}

struct PlanWaitAppend {
    trace: Arc<Mutex<Vec<&'static str>>>,
    at_plan_append: Arc<Notify>,
    release_plan: Arc<Notify>,
}

#[async_trait]
impl AppendMessages for PlanWaitAppend {
    async fn append(&self, session: &dyn SessionPort, messages: &[AgentMessage]) -> Result<(), AgentError> {
        if messages.iter().any(|m| matches!(m, AgentMessage::Assistant(a) if a.stop_reason == StopReason::ToolUse)) {
            self.trace.lock().unwrap().push("plan-append");
            self.at_plan_append.notify_waiters();
            self.at_plan_append.notify_one();
            self.release_plan.notified().await;
        }
        AppendEach.append(session, messages).await
    }
}

struct FailOnAssistantAppend;

#[async_trait]
impl AppendMessages for FailOnAssistantAppend {
    async fn append(&self, session: &dyn SessionPort, messages: &[AgentMessage]) -> Result<(), AgentError> {
        if messages.iter().any(|m| matches!(m, AgentMessage::Assistant(_))) {
            return Err(AgentError::new("PRIVATE_JOURNAL_CANARY"));
        }
        AppendEach.append(session, messages).await
    }
}

struct FailOnToolResultAppend;

#[async_trait]
impl AppendMessages for FailOnToolResultAppend {
    async fn append(&self, session: &dyn SessionPort, messages: &[AgentMessage]) -> Result<(), AgentError> {
        if messages.iter().any(|m| matches!(m, AgentMessage::ToolResult(_))) {
            return Err(AgentError::new("PRIVATE_RESULT_CANARY"));
        }
        AppendEach.append(session, messages).await
    }
}

struct DurableSectionHooks {
    patched: Mutex<bool>,
}

#[async_trait]
impl AgentHooks for DurableSectionHooks {
    async fn prepare_next_turn(
        &self,
        turn: &CompletedTurn,
        _signal: &CancelSignal,
    ) -> Result<Option<TurnUpdate>, AgentError> {
        let mut p = self.patched.lock().unwrap();
        if *p {
            return Ok(None);
        }
        *p = true;
        let mut messages = turn.context.messages.clone();
        let mut per_run_sections = Object::new();
        per_run_sections.insert("design-mode", Value::from("PER_RUN_SECTION"));
        messages.push(AgentMessage::System(SystemMessage {
            content: MessageContent::Text(String::new()),
            sections: Some(per_run_sections),
            tools_added: None,
            tools_removed: None,
            timestamp: 7.0,
        }));
        let (messages, _) = with_canvas_status_note(&messages, "The canvas has 1 frame.", 8.0);
        Ok(Some(TurnUpdate {
            context: Some(AgentContext { messages, tools: turn.context.tools.clone() }),
            ..TurnUpdate::default()
        }))
    }
}

/// Which effect-store write the fence refuses, like TS replacing `effectStore.prepareEffect` or
/// `effectStore.finishEffect` with a throwing function.
#[derive(Clone, Copy)]
enum FailWrite {
    Prepare,
    Finish,
}

fn fenced_effect_store(root: &std::path::Path, fail: FailWrite, canary: &'static str) -> Arc<EffectStore> {
    let clk = Arc::new(FakeClock::new(1));
    let hook: CacheFence<EffectDatabase> = Arc::new(move |prev, next| {
        let refused = match fail {
            // `prepareEffect` adds a new prepared record.
            FailWrite::Prepare => next.effects.len() > prev.map_or(0, |p| p.effects.len()),
            // `finishEffect` moves a record from dispatch to a terminal state.
            FailWrite::Finish => next.effects.iter().any(|effect| {
                matches!(effect.state, EffectState::Completed | EffectState::RemoteError)
                    && prev.is_some_and(|p| {
                        p.effects.iter().any(|old| old.effect_id == effect.effect_id && old.state != effect.state)
                    })
            }),
        };
        if refused { Err(StoreError::other(canary)) } else { Ok(()) }
    });
    let data = effect_data_store(root, clk.clone(), None, Some(hook));
    let store = Arc::new(EffectStore::from_data_store(data, clk));
    store.initialize().unwrap();
    store
}

/// ts: volatile memory follows every cache-stable prompt and skill contribution
#[test]
fn volatile_memory_follows_every_cache_stable_prompt_and_skill_contribution() {
    let resolved = resolve_runtime_contribution_snapshot(
        "base identity",
        &[],
        &RuntimeResourceSnapshot::default(),
        &[ExtensionContribution {
            id: "static".to_owned(),
            system_prompt: Some("static authority".to_owned()),
            volatile_system_prompt: Some("volatile approved memory".to_owned()),
            tools: Vec::new(),
            resources: RuntimeResourceSnapshot {
                skills: vec![SkillResource {
                    name: "stable-skill".to_owned(),
                    description: "stable".to_owned(),
                    content: "stable skill content".to_owned(),
                    file_path: "/skills/stable/SKILL.md".to_owned(),
                    disable_model_invocation: false,
                }],
                prompt_templates: Vec::new(),
            },
        }],
        0,
    )
    .unwrap();
    let base = resolved.system_prompt.find("base identity").unwrap();
    let authority = resolved.system_prompt.find("static authority").unwrap();
    let skill = resolved.system_prompt.find("stable-skill").unwrap();
    let memory = resolved.system_prompt.find("volatile approved memory").unwrap();
    assert!(base < authority && authority < skill && skill < memory);
}

/// ts: a design turn's canvas note reaches its first request and the journal, so the next turn's unchanged counts add nothing
#[tokio::test]
async fn a_design_turns_canvas_note_reaches_its_first_request_and_the_journal_so_the_next_turns_unchanged_counts_add_nothing()
 {
    let session = memory_session("canvas-note-start");
    append_pi_messages(session.as_ref(), &[AgentMessage::user_text("Sketch a pricing page", 1.0)], None).await.unwrap();
    let mut warnings: Vec<String> = Vec::new();
    let initial_context = session.build_context().await.unwrap().messages;
    let start = with_journaled_canvas_status_note(
        session.as_ref(),
        &initial_context,
        "The canvas has 2 frames, 0 open comments.",
        2.0,
        |error| warnings.push(error.0.clone()),
    )
    .await;
    let requests = Arc::new(Mutex::new(Vec::<String>::new()));
    let record = |out: Arc<Mutex<Vec<String>>>, reply_msg: aiden_pi_ai::AssistantMessage| {
        FauxStep::Build(Box::new(move |msgs: &[Message]| {
            out.lock().unwrap().push(format!("{msgs:?}"));
            reply_msg.clone()
        }))
    };
    let m = managed(
        vec![record(requests.clone(), text_reply("Here is the layout."))],
        Managed { initial_session: Some(session.clone()), messages: start, ..Managed::default() },
    );
    let result = m
        .harness
        .run_managed(
            RunInput::AppendAndRun { message: AgentMessage::user_text("Tighten it", 3.0), following: Vec::new() },
            RunOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(result.kind, OutcomeKind::Completed);
    {
        let reqs = requests.lock().unwrap();
        assert_eq!(reqs.len(), 1);
        assert!(reqs[0].contains("Design canvas when this was noted: The canvas has 2 frames, 0 open comments."));
    }
    assert!(warnings.is_empty());

    // The next turn rebuilds its transcript from the journal: the same counts add no note, so that
    // request starts with the same transcript.
    let next = session.build_context().await.unwrap().messages;
    assert_eq!(
        canvas_status_notes_in(&next),
        vec!["Design canvas when this was noted: The canvas has 2 frames, 0 open comments."]
    );
    let unchanged = with_journaled_canvas_status_note(
        session.as_ref(),
        &next,
        "The canvas has 2 frames, 0 open comments.",
        4.0,
        |error| warnings.push(error.0.clone()),
    )
    .await;
    assert_eq!(unchanged.len(), next.len());
    assert_eq!(canvas_status_notes_in(&session.build_context().await.unwrap().messages).len(), 1);

    // A changed count adds one note after the turn it follows.
    let changed = with_journaled_canvas_status_note(
        session.as_ref(),
        &next,
        "The canvas has 3 frames, 1 open comment.",
        5.0,
        |error| warnings.push(error.0.clone()),
    )
    .await;
    assert_eq!(changed.len(), next.len() + 1);
    assert_eq!(
        canvas_status_notes_in(&session.build_context().await.unwrap().messages),
        vec![
            "Design canvas when this was noted: The canvas has 2 frames, 0 open comments.",
            "Design canvas when this was noted: The canvas has 3 frames, 1 open comment.",
        ]
    );
}

/// ts: a section patch the host declares durable is journaled where it was added mid-reply, and other patches stay per-run
#[tokio::test]
async fn a_section_patch_the_host_declares_durable_is_journaled_where_it_was_added_mid_reply_and_other_patches_stay_per_run()
 {
    let tool = Arc::new(FakeTool::text("enter_design", "entered").with_replay(ReplayPolicy::Safe));
    let requests = Arc::new(Mutex::new(Vec::<String>::new()));
    let record = |out: Arc<Mutex<Vec<String>>>, reply_msg: aiden_pi_ai::AssistantMessage| {
        FauxStep::Build(Box::new(move |msgs: &[Message]| {
            out.lock().unwrap().push(format!("{msgs:?}"));
            reply_msg.clone()
        }))
    };
    let m = managed(
        vec![
            record(requests.clone(), tool_reply(&[("c1", "enter_design", json!({}))])),
            record(requests.clone(), text_reply("The canvas is ready.")),
        ],
        Managed {
            tools: vec![tool],
            host: Some(Arc::new(DurableSectionHooks { patched: Mutex::new(false) })),
            extras: HarnessExtras {
                durable_sections: vec![CANVAS_STATUS_SECTION.to_owned()],
                ..HarnessExtras::default()
            },
            ..Managed::default()
        },
    );
    let outcome = m.harness.run_managed(append("Design it"), RunOptions::default()).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::Completed);
    {
        let reqs = requests.lock().unwrap();
        assert_eq!(reqs.len(), 2);
        assert!(!reqs[0].contains("Design canvas when this was noted"));
        assert!(reqs[1].contains("Design canvas when this was noted: The canvas has 1 frame."));
        assert!(reqs[1].contains("PER_RUN_SECTION"));
    }

    let journal = m.session.build_context().await.unwrap().messages;
    assert_eq!(canvas_status_notes_in(&journal), vec!["Design canvas when this was noted: The canvas has 1 frame."]);
    assert!(!format!("{journal:?}").contains("PER_RUN_SECTION"));
    let roles: Vec<_> = journal.iter().map(AgentMessage::role).collect();
    assert_eq!(&roles[roles.len() - 3..], &["toolResult", "system", "assistant"]);
}

/// ts: managed run commits an assistant tool plan before executing effects
#[tokio::test]
async fn managed_run_commits_an_assistant_tool_plan_before_executing_effects() {
    let trace = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let at_plan_append = Arc::new(Notify::new());
    let release_plan = Arc::new(Notify::new());
    let tool = Arc::new(FakeTool::new(
        "durable_effect",
        Arc::new({
            let trace = trace.clone();
            move |_| {
                trace.lock().unwrap().push("tool");
                Ok(aiden_agent_core::AgentToolResult::text("effect done"))
            }
        }),
    ));
    let m = managed(
        vec![
            FauxStep::Reply(tool_reply(&[("c1", "durable_effect", json!({}))])),
            FauxStep::Reply(text_reply("complete")),
        ],
        Managed {
            tools: vec![tool],
            append: Some(Arc::new(PlanWaitAppend {
                trace: trace.clone(),
                at_plan_append: at_plan_append.clone(),
                release_plan: release_plan.clone(),
            })),
            ..Managed::default()
        },
    );
    let running = tokio::spawn({
        let h = m.harness.clone();
        async move { h.run_managed(append("run the effect"), RunOptions::default()).await }
    });
    at_plan_append.notified().await;
    assert_eq!(*trace.lock().unwrap(), vec!["plan-append"]);
    release_plan.notify_waiters();
    release_plan.notify_one();
    assert_eq!(running.await.unwrap().unwrap().kind, OutcomeKind::Completed);
    assert_eq!(*trace.lock().unwrap(), vec!["plan-append", "tool"]);
}

/// ts: managed effects record dispatch and terminal evidence outside the Pi journal
#[tokio::test]
async fn managed_effects_record_dispatch_and_terminal_evidence_outside_the_pi_journal() {
    let dir = TempRoot::new("aiden-effects-evidence-");
    let store = Arc::new(EffectStore::open(dir.path(), clock()));
    store.initialize().unwrap();
    let tool = Arc::new(
        FakeTool::text("durably_recorded_effect", "effect complete")
            .with_parameters(json!({
                "type": "object",
                "properties": { "value": { "type": "string" } },
                "required": ["value"]
            }))
            .with_replay(ReplayPolicy::Never),
    );
    let m = managed(
        vec![
            FauxStep::Reply(tool_reply(&[("c1", "durably_recorded_effect", json!({ "value": "private argument" }))])),
            FauxStep::Reply(text_reply("complete")),
        ],
        Managed {
            tools: vec![tool],
            effects: Some(EffectBinding { store: store.clone(), chat_id: "effect-chat".to_owned() }),
            ..Managed::default()
        },
    );
    let outcome = m.harness.run_managed(append("run"), RunOptions::default()).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::Completed);
    let ops = store.operations_by_chat("effect-chat").unwrap();
    let effects = store.effects_by_chat("effect-chat").unwrap();
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].state, OperationState::Completed);
    assert_eq!(effects.len(), 1);
    assert_eq!(effects[0].state, EffectState::Completed);
    assert_eq!(effects[0].replay, Replay::Never);
    assert!(effects[0].arguments.is_none());
    assert!(!format!("{:?}", effects[0]).contains("private argument"));
}

/// ts: managed effects allow provider tool-call IDs to repeat across turns
#[tokio::test]
async fn managed_effects_allow_provider_tool_call_i_ds_to_repeat_across_turns() {
    let dir = TempRoot::new("aiden-effects-repeat-");
    let store = Arc::new(EffectStore::open(dir.path(), clock()));
    store.initialize().unwrap();
    let tool = Arc::new(FakeTool::text("repeated_provider_id", "effect done"));
    let calls = tool.calls();
    let m = managed(
        vec![
            FauxStep::Reply(tool_reply(&[("provider-call-0", "repeated_provider_id", json!({}))])),
            FauxStep::Reply(tool_reply(&[("provider-call-0", "repeated_provider_id", json!({}))])),
            FauxStep::Reply(text_reply("complete")),
        ],
        Managed {
            tools: vec![tool],
            effects: Some(EffectBinding { store: store.clone(), chat_id: "repeat-chat".to_owned() }),
            ..Managed::default()
        },
    );
    let outcome = m.harness.run_managed(append("run twice"), RunOptions::default()).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::Completed);
    assert_eq!(m.model.call_count(), 3);
    assert_eq!(calls.lock().unwrap().len(), 2);
    assert_eq!(store.effects_by_chat("repeat-chat").unwrap().len(), 2);
}

/// ts: managed effects fail before dispatch when preparation cannot become durable
#[tokio::test]
async fn managed_effects_fail_before_dispatch_when_preparation_cannot_become_durable() {
    let dir = TempRoot::new("aiden-effects-prep-fail-");
    let store = fenced_effect_store(dir.path(), FailWrite::Prepare, "PRIVATE_EFFECT_PREPARE_CANARY");
    let tool = Arc::new(FakeTool::text("blocked_effect_dispatch", "unsafe"));
    let calls = tool.calls();
    let m = managed(
        vec![FauxStep::Reply(tool_reply(&[("c1", "blocked_effect_dispatch", json!({}))]))],
        Managed {
            tools: vec![tool],
            effects: Some(EffectBinding { store: store.clone(), chat_id: "prepare-chat".to_owned() }),
            ..Managed::default()
        },
    );
    let outcome = m.harness.run_managed(append("run"), RunOptions::default()).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::HostFailed(HostFaultKind::Session));
    assert_eq!(m.model.call_count(), 1);
    assert_eq!(calls.lock().unwrap().len(), 0);
    assert!(!format!("{outcome:?}").contains("PRIVATE_EFFECT_PREPARE_CANARY"));
}

/// ts: managed effects stop continuation when terminal evidence cannot persist
#[tokio::test]
async fn managed_effects_stop_continuation_when_terminal_evidence_cannot_persist() {
    let dir = TempRoot::new("aiden-effects-finish-fail-");
    let store = fenced_effect_store(dir.path(), FailWrite::Finish, "PRIVATE_EFFECT_FINISH_CANARY");
    let tool = Arc::new(FakeTool::text("terminal_write_failure", "effect happened"));
    let calls = tool.calls();
    let m = managed(
        vec![
            FauxStep::Reply(tool_reply(&[("c1", "terminal_write_failure", json!({}))])),
            FauxStep::Reply(text_reply("must not receive a second request")),
        ],
        Managed {
            tools: vec![tool],
            effects: Some(EffectBinding { store: store.clone(), chat_id: "finish-chat".to_owned() }),
            ..Managed::default()
        },
    );
    let outcome = m.harness.run_managed(append("run"), RunOptions::default()).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::HostFailed(HostFaultKind::Session));
    assert_eq!(m.model.call_count(), 1);
    assert_eq!(calls.lock().unwrap().len(), 1);
    assert!(!format!("{outcome:?}").contains("PRIVATE_EFFECT_FINISH_CANARY"));
}

/// ts: managed run fails closed when a tool plan cannot become durable
#[tokio::test]
async fn managed_run_fails_closed_when_a_tool_plan_cannot_become_durable() {
    let tool = Arc::new(FakeTool::text("must_not_run", "unsafe"));
    let calls = tool.calls();
    let journal_errors = Arc::new(Mutex::new(Vec::<(String, bool)>::new()));
    let m = managed(
        vec![FauxStep::Reply(tool_reply(&[("c1", "must_not_run", json!({}))]))],
        Managed {
            tools: vec![tool],
            append: Some(Arc::new(FailOnAssistantAppend)),
            extras: HarnessExtras {
                on_journal_error: Some(Arc::new({
                    let journal_errors = journal_errors.clone();
                    move |msg, is_cancel| journal_errors.lock().unwrap().push((msg.to_owned(), is_cancel))
                })),
                ..HarnessExtras::default()
            },
            ..Managed::default()
        },
    );
    let outcome = m.harness.run_managed(append("attempt effect"), RunOptions::default()).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::HostFailed(HostFaultKind::Session));
    assert_eq!(calls.lock().unwrap().len(), 0);
    assert!(!format!("{outcome:?}").contains("PRIVATE_JOURNAL_CANARY"));
    let errs = journal_errors.lock().unwrap();
    assert!(!errs.is_empty());
    assert!(!errs.iter().any(|(_, is_cancel)| *is_cancel));
}

/// ts: managed run starts no second provider step when a tool result cannot persist
#[tokio::test]
async fn managed_run_starts_no_second_provider_step_when_a_tool_result_cannot_persist() {
    let tool = Arc::new(FakeTool::text("one_durable_tool", "result"));
    let calls = tool.calls();
    let m = managed(
        vec![
            FauxStep::Reply(tool_reply(&[("c1", "one_durable_tool", json!({}))])),
            FauxStep::Reply(text_reply("must not run")),
        ],
        Managed { tools: vec![tool], append: Some(Arc::new(FailOnToolResultAppend)), ..Managed::default() },
    );
    let outcome = m.harness.run_managed(append("run once"), RunOptions::default()).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::HostFailed(HostFaultKind::Session));
    assert_eq!(calls.lock().unwrap().len(), 1);
    assert_eq!(m.model.call_count(), 1);
    assert!(!format!("{outcome:?}").contains("PRIVATE_RESULT_CANARY"));
}

/// ts: real command process receipts never promote tool success or model claims to task acceptance
#[tokio::test]
async fn real_command_process_receipts_never_promote_tool_success_or_model_claims_to_task_acceptance() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(EffectStore::new(dir.path(), Arc::new(FakeClock::new(1_000))));
    store.initialize().unwrap();

    let command = Arc::new(FakeTool::new(
        "run_command",
        Arc::new(|args| {
            let cmd = args.get("command").and_then(Value::as_str).unwrap_or("");
            if cmd.contains("exit 7") {
                Err(aiden_agent_core::ToolFailure("Command exited with code 7".to_owned()))
            } else {
                Ok(aiden_agent_core::AgentToolResult::text("checked"))
            }
        }),
    ));

    let m = managed(
        vec![
            FauxStep::Reply(tool_reply(&[(
                "success",
                "run_command",
                json!({ "command": "printf checked; exit 0", "description": "Prints checked" }),
            )])),
            FauxStep::Reply(tool_reply(&[(
                "failure",
                "run_command",
                json!({ "command": "exit 7", "description": "Exits with code 7" }),
            )])),
            FauxStep::Reply(text_reply("All task acceptance predicates passed.")),
        ],
        Managed {
            tools: vec![command],
            effects: Some(EffectBinding { store: Arc::clone(&store), chat_id: "command-chat".to_owned() }),
            ..Managed::default()
        },
    );
    let outcome = m.harness.run_managed(append("Run checks"), RunOptions::default()).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::Completed);

    let op = &store.operations_by_chat("command-chat").unwrap()[0];
    let scope = aiden_agent_runtime::verification::verification_run_scope(&op.run_id, &op.session_id);
    let receipts = store.verification().list("command-chat", &scope).unwrap();
    let tool_receipts: Vec<_> = receipts
        .iter()
        .filter(|r| r.kind == aiden_agent_runtime::verification::VerificationKind::ToolExecution)
        .collect();
    assert_eq!(
        tool_receipts.iter().map(|r| r.result).collect::<Vec<_>>(),
        vec![
            aiden_agent_runtime::verification::VerificationResult::Passed,
            aiden_agent_runtime::verification::VerificationResult::Failed,
        ]
    );
    assert!(
        tool_receipts
            .iter()
            .all(|r| r.limitations.contains(&aiden_agent_runtime::verification::VerificationLimitation::CommandOnly))
    );
    assert_eq!(
        receipts
            .iter()
            .filter(|r| r.kind == aiden_agent_runtime::verification::VerificationKind::TaskPredicate)
            .count(),
        0
    );
    let evidence = store.verification().read_evidence("command-chat", &scope, &tool_receipts[0].check_id).unwrap();
    assert!(evidence.contains("checked"), "unexpected evidence: {evidence}");
}

/// ts: a receipt that cannot be written never fails the command or the run
#[tokio::test]
async fn a_receipt_that_cannot_be_written_never_fails_the_command_or_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(EffectStore::new(dir.path(), Arc::new(FakeClock::new(1_000))));
    store.initialize().unwrap();
    // Deleting the chat's evidence fences every later receipt write for it.
    store.verification().delete_by_chat("fenced-chat").unwrap();

    let m = managed(
        vec![
            FauxStep::Reply(tool_reply(&[(
                "success",
                "run_command",
                json!({ "command": "printf checked; exit 0", "description": "Prints checked" }),
            )])),
            FauxStep::Reply(text_reply("done")),
        ],
        Managed {
            tools: vec![Arc::new(FakeTool::text("run_command", "checked"))],
            effects: Some(EffectBinding { store: Arc::clone(&store), chat_id: "fenced-chat".to_owned() }),
            ..Managed::default()
        },
    );
    let outcome = m.harness.run_managed(append("Run checks"), RunOptions::default()).await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::Completed);
    let tool_msg = m
        .harness
        .state()
        .messages
        .into_iter()
        .find_map(|msg| match msg {
            AgentMessage::ToolResult(tr) if tr.tool_name == "run_command" => Some(tr),
            _ => None,
        })
        .expect("run_command toolResult");
    assert!(!tool_msg.is_error);
}
