//! Rust-only end to end runs of [`GenerationService`] over a scripted [`FauxModel`]: commands go
//! through the [`CommandSender`], events come back through the sink, and turns run over a real
//! journal, compaction coordinator and rule book. Covers an approval-gated tool (allow,
//! remembered grant, deny, wrong owner), provider retries with their exact waits, cut-off
//! continuation, admission, per-response usage recording, compaction accounting and its timeline
//! step, the request-local context fallback, and memory-backed prompt assembly.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aiden_agent_core::AgentTool;
use aiden_agent_runtime::effects::{EffectStore, OperationState};
use aiden_agent_runtime::session::MemorySession;
use aiden_agent_runtime::{CompactionAppend, RuntimeExtension, SessionError, SessionPort};
use aiden_agent_testkit::{
    FakeLimits, FakeSpending, FakeTool, FauxModel, FauxStep, TEST_EPOCH_MS, clock, error_reply, ids, llm_text,
    memory_session, reply, text_reply, tool_reply,
};
use aiden_approvals::coordinator::{ApprovalOutcome as GateOutcome, tool_approval_block_reason};
use aiden_approvals::rules::{SCOPED_APPROVAL_OFFER, ToolApprovalRuleTarget, WorkspaceApprovalIdentity};
use aiden_chat_orchestration::mcp::McpTurnTools;
use aiden_chat_orchestration::projection::Deployment;
use aiden_chat_orchestration::service::{QUITTING, TurnToolContext};
use aiden_chat_orchestration::turn_compaction::TurnCompactionPreferences;
use aiden_chat_orchestration::{
    ApprovalAsk, ApprovalNeed, ApprovalPolicy, ChatRunInputAdmissionRequest, ChatRunInputMode, CommandSender,
    GenerationService, GenerationSink, ModelCatalog, OwedTurnContext, OwedTurnHost, OwedTurnPlan, PromptSource,
    ResponseCostStatus, ResponseUsage, ResponseUsageStatus, ServiceDeps, SessionFactory, ToolCatalog, UsageRecorder,
    open_rule_book,
};
use aiden_chats::store::{ChatStore, ChatStoreOptions, NewChat};
use aiden_compaction::ProviderRetry;
use aiden_core::QuitFence;
use aiden_generation_core::contracts::{
    AgentCommand, AgentCommandError, ApprovalDecision, ApprovalOutcome, GenerationEnd, GenerationEvent,
    GenerationEventBody, GenerationOwner, GenerationOwnerKind, LimitNotice, MemoryFact, MemoryFactsPort, MemoryScope,
    PortError, SpendingPort, StartReceipt, StartTurnParams, StatusPhase, ToolPhase, TurnUsageRecord,
    UsageLimitWaitView, UsageOwner, UsagePort,
};
use aiden_json::{JsString, Object, Value, json};
use aiden_mcp::identity::{McpAgentTool, McpAgentToolIdentity, ToolDiscoveryMetadata};
use aiden_pi_ai::{Message, Model, StopReason};
use aiden_protocol::GenerationCancellationOrigin;
use aiden_shared::tool_approval_scope::ToolApprovalScope;
use tokio::sync::{Notify, mpsc, oneshot};

struct Models(Model);
impl ModelCatalog for Models {
    fn resolve(&self, _provider_id: &str, _model: &str) -> Option<(Model, Deployment)> {
        Some((self.0.clone(), Deployment::Hosted))
    }
}

struct Tools(Vec<Arc<dyn AgentTool>>);
impl ToolCatalog for Tools {
    fn tools(&self, _chat_id: &str) -> Vec<Arc<dyn AgentTool>> {
        self.0.clone()
    }
}

struct Prompt;
impl PromptSource for Prompt {
    fn system_prompt(&self, _chat_id: &str, _model: &Model) -> String {
        "You are Aiden.".to_owned()
    }
}

#[derive(Default)]
struct Sessions(Mutex<HashMap<String, Arc<MemorySession>>>);
impl SessionFactory for Sessions {
    fn open(&self, chat_id: &str) -> Result<Arc<dyn SessionPort>, String> {
        let session =
            self.0.lock().unwrap().entry(chat_id.to_owned()).or_insert_with(|| memory_session(chat_id)).clone();
        Ok(session)
    }
}

struct Sink(mpsc::UnboundedSender<GenerationEvent>);
impl GenerationSink for Sink {
    fn emit(&self, event: GenerationEvent) {
        self.0.send(event).ok();
    }
}

fn rule_target(command: &str) -> ToolApprovalRuleTarget {
    ToolApprovalRuleTarget {
        tool_name: "run_command".into(),
        pattern: command.into(),
        workspace_id: "w1".into(),
        workspace_identity: WorkspaceApprovalIdentity {
            lexical: "/workspace".into(),
            canonical: "/workspace".into(),
            device: "1".into(),
            inode: "2".into(),
            birthtime: "3".into(),
        },
    }
}

/// A Block rule's refusal, as `llm-client.ts` words it.
const BLOCKED: &str = "A Block rule in Settings → Approvals stops this. Do not try it another way.";

/// Asks for `run_command` with the scoped offer, except `git push --force`, which a Block rule
/// refuses; every other tool runs.
struct AskForCommands;
impl ApprovalPolicy for AskForCommands {
    fn review(&self, _chat_id: &str, tool_name: &str, args: &Object) -> ApprovalNeed {
        if tool_name != "run_command" {
            return ApprovalNeed::Allow;
        }
        let command = args.get("command").and_then(Value::as_str).unwrap_or_default().to_owned();
        if command == "git push --force" {
            return ApprovalNeed::Refuse(BLOCKED.to_owned());
        }
        ApprovalNeed::Ask(Box::new(ApprovalAsk {
            summary: format!("Run {command}"),
            details: None,
            scopes: Some(SCOPED_APPROVAL_OFFER.to_vec()),
            rule_target: Some(rule_target(&command)),
        }))
    }

    /// `llm-client.ts` reads a shell call's command in plain words at request time, with the
    /// chat's workspace folder and the home directory.
    fn command_reading(
        &self,
        _chat_id: &str,
        tool_name: &str,
        args: &Object,
    ) -> Option<aiden_shared::command_reading::CommandReading> {
        let args = serde_json::to_value(Value::Object(args.clone())).ok()?;
        aiden_shared::command_reading::command_reading_for_call(
            tool_name,
            &args,
            aiden_shared::command_reading::CommandReadingOptions {
                workspace_root: Some("/workspace"),
                home: Some("/Users/aiden"),
            },
        )
    }

    /// `workspaceAutoWouldJudge(...)`: the fixture's only gated tool is a judged command.
    fn auto_would_judge(
        &self,
        _chat_id: &str,
        tool_name: &str,
        _args: &Object,
        _run: &dyn aiden_chat_orchestration::run_approval::RunApprovalPort,
    ) -> bool {
        tool_name == "run_command"
    }
}

struct Rig {
    model: FauxModel,
    service: GenerationService,
    commands: CommandSender,
    events: mpsc::UnboundedReceiver<GenerationEvent>,
    limits: Arc<FakeLimits>,
    _data: tempfile::TempDir,
}

fn rig(steps: Vec<FauxStep>, tools: Vec<Arc<dyn AgentTool>>) -> Rig {
    accounted_rig(steps, tools, None)
}

/// [`rig`], recording each run's usage in `usage`.
fn accounted_rig(steps: Vec<FauxStep>, tools: Vec<Arc<dyn AgentTool>>, usage: Option<Arc<dyn UsagePort>>) -> Rig {
    let model = FauxModel::new(steps);
    let (tx, events) = mpsc::unbounded_channel();
    let data = tempfile::tempdir().unwrap();
    let limits = Arc::new(FakeLimits::default());
    let service = GenerationService::new(ServiceDeps {
        runtime: Arc::new(model.clone()),
        models: Arc::new(Models(model.model())),
        tools: Arc::new(Tools(tools)),
        prompts: Arc::new(Prompt),
        approvals: Arc::new(AskForCommands),
        rules: Some(Arc::new(open_rule_book(data.path(), clock(), ids()))),
        limits: limits.clone(),
        spending: usage.as_ref().map(|_| Arc::new(FakeSpending::default()) as Arc<dyn SpendingPort>),
        usage,
        sessions: Arc::new(Sessions::default()),
        sink: Arc::new(Sink(tx)),
        provider_retry: ProviderRetry::default(),
        show_local_model_reasoning: None,
        clock: clock(),
        ids: ids(),
    });
    Rig { model, commands: service.start(), service, events, limits, _data: data }
}

fn owner(id: &str) -> GenerationOwner {
    GenerationOwner { kind: GenerationOwnerKind::Renderer, id: id.to_owned() }
}

impl Rig {
    async fn start(&self, stream_id: &str, chat_id: &str, text: &str) -> Result<StartReceipt, AgentCommandError> {
        let (tx, rx) = oneshot::channel();
        let params = StartTurnParams {
            chat_id: chat_id.to_owned(),
            provider_id: "faux".to_owned(),
            model: "faux".to_owned(),
            thinking_level: None,
            content: JsString::from(text),
            attachments: Vec::new(),
            turn_id: None,
            visible_message_id: None,
            extra: Object::new(),
        };
        assert!(self.commands.send(AgentCommand::StartTurn {
            stream_id: stream_id.to_owned(),
            owner: owner("doc-1"),
            params: Box::new(params),
            reply: Box::new(move |result| {
                tx.send(result).ok();
            }),
        }));
        rx.await.unwrap()
    }

    async fn approve(&self, approval_id: &str, owner_id: &str, decision: ApprovalDecision) -> bool {
        let (tx, rx) = oneshot::channel();
        assert!(self.commands.send(AgentCommand::Approve {
            approval_id: approval_id.to_owned(),
            owner: owner(owner_id),
            decision,
            reply: Box::new(move |settled| {
                tx.send(settled).ok();
            }),
        }));
        rx.await.unwrap()
    }

    /// Events until (and including) the first one `stop` accepts.
    async fn until(&mut self, stop: impl Fn(&GenerationEventBody) -> bool) -> Vec<GenerationEventBody> {
        let mut seen = Vec::new();
        loop {
            let event = self.events.recv().await.expect("the service keeps its sink");
            let done = stop(&event.body);
            seen.push(event.body);
            if done {
                return seen;
            }
        }
    }

    async fn until_end(&mut self) -> (Vec<GenerationEventBody>, GenerationEnd) {
        let seen = self.until(|b| matches!(b, GenerationEventBody::Done(_) | GenerationEventBody::Error { .. })).await;
        let end = match seen.last() {
            Some(GenerationEventBody::Done(end)) => end.clone(),
            other => panic!("expected Done, got {other:?}"),
        };
        (seen, end)
    }
}

fn approval_id(events: &[GenerationEventBody]) -> String {
    events
        .iter()
        .find_map(
            |b| if let GenerationEventBody::Approval(prompt) = b { Some(prompt.approval_id.clone()) } else { None },
        )
        .expect("an approval prompt")
}

fn content(end: &GenerationEnd) -> String {
    end.content.clone().map(String::from).unwrap_or_default()
}

fn text(reply: &str) -> FauxStep {
    FauxStep::Reply(text_reply(reply))
}

fn command_call(id: &str, command: &str) -> FauxStep {
    FauxStep::Reply(tool_reply(&[(id, "run_command", json!({ "command": command }))]))
}

#[tokio::test(start_paused = true)]
async fn an_approved_command_runs_and_an_always_grant_skips_the_next_prompt() {
    let tool = Arc::new(FakeTool::text("run_command", "tests passed"));
    let calls = tool.calls();
    let mut rig = rig(
        vec![command_call("c1", "npm test"), text("All green."), command_call("c2", "npm test"), text("Still green.")],
        vec![tool],
    );

    rig.start("s1", "chat-1", "run the tests").await.unwrap();
    let asked = rig.until(|b| matches!(b, GenerationEventBody::Approval(_))).await;
    let GenerationEventBody::Approval(prompt) = asked.last().unwrap() else { unreachable!() };
    assert_eq!(prompt.tool_name, "run_command");
    assert_eq!(String::from(prompt.summary.clone()), "Run npm test");
    assert_eq!(prompt.scopes.as_deref(), Some(&SCOPED_APPROVAL_OFFER[..]));
    assert!(calls.lock().unwrap().is_empty(), "nothing runs before the person answers");

    let id = approval_id(&asked);
    assert!(!rig.approve(&id, "someone-else", ApprovalDecision::Allow { scope: ToolApprovalScope::Once }).await);
    assert!(rig.approve(&id, "doc-1", ApprovalDecision::Allow { scope: ToolApprovalScope::Always }).await);
    assert!(!rig.approve(&id, "doc-1", ApprovalDecision::Deny).await, "an answered prompt is gone");

    let (events, end) = rig.until_end().await;
    assert!(
        events.contains(&GenerationEventBody::ApprovalWithdrawn { approval_id: id, outcome: ApprovalOutcome::Allowed })
    );
    // The call is announced before its approval card; its result follows the answer.
    assert!(asked.contains(&GenerationEventBody::Tool { phase: ToolPhase::Call, tool_name: "run_command".into() }));
    assert!(events.contains(&GenerationEventBody::Tool { phase: ToolPhase::Result, tool_name: "run_command".into() }));
    assert_eq!(content(&end), "All green.");
    assert!(!end.cancelled);
    assert_eq!(calls.lock().unwrap().len(), 1);

    // The remembered grant covers the same command in a new turn of another chat.
    rig.start("s2", "chat-2", "again").await.unwrap();
    let (events, end) = rig.until_end().await;
    assert!(!events.iter().any(|b| matches!(b, GenerationEventBody::Approval(_))));
    assert_eq!(content(&end), "Still green.");
    assert_eq!(calls.lock().unwrap().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn an_ask_card_carries_the_plain_words_reading_and_whether_auto_would_judge() {
    let tool = Arc::new(FakeTool::text("run_command", "deleted"));
    let mut rig = rig(
        vec![
            FauxStep::Reply(tool_reply(&[(
                "c1",
                "run_command",
                json!({ "command": "rm -rf build", "description": "Delete the build folder" }),
            )])),
            text("Done."),
        ],
        vec![tool],
    );

    rig.start("s1", "chat-1", "clean the build").await.unwrap();
    let asked = rig.until(|b| matches!(b, GenerationEventBody::Approval(_))).await;
    let GenerationEventBody::Approval(prompt) = asked.last().unwrap() else { unreachable!() };
    assert!(prompt.auto_would_judge, "the policy judged this run, so Auto would judge the command");
    let reading = prompt.reading.as_ref().expect("a command reading");
    assert_eq!(reading.get("explanation").and_then(Value::as_str), Some("Delete the build folder"));
    assert!(
        reading.get("tags").and_then(Value::as_array).is_some_and(|tags| !tags.is_empty()),
        "rm -rf carries risk tags"
    );

    let id = approval_id(&asked);
    assert!(rig.approve(&id, "doc-1", ApprovalDecision::Allow { scope: ToolApprovalScope::Once }).await);
    rig.until_end().await;
}

#[tokio::test(start_paused = true)]
async fn a_denied_command_never_runs_and_the_model_reads_why() {
    let tool = Arc::new(FakeTool::text("run_command", "must not run"));
    let calls = tool.calls();
    let mut rig = rig(vec![command_call("c1", "rm -rf build"), text("Understood, I won't.")], vec![tool]);

    rig.start("s1", "chat-1", "clean up").await.unwrap();
    let asked = rig.until(|b| matches!(b, GenerationEventBody::Approval(_))).await;
    let id = approval_id(&asked);
    assert!(rig.approve(&id, "doc-1", ApprovalDecision::Deny).await);

    let (events, end) = rig.until_end().await;
    assert!(
        events.contains(&GenerationEventBody::ApprovalWithdrawn { approval_id: id, outcome: ApprovalOutcome::Denied })
    );
    assert!(events.contains(&GenerationEventBody::Tool { phase: ToolPhase::Blocked, tool_name: "run_command".into() }));
    assert!(calls.lock().unwrap().is_empty());
    assert_eq!(content(&end), "Understood, I won't.");

    let requests = rig.model.requests();
    let tool_result = requests[1].last().unwrap();
    assert_eq!(llm_text(tool_result), tool_approval_block_reason(GateOutcome::Denied, false));
}

#[tokio::test(start_paused = true)]
async fn a_blocked_command_is_refused_without_asking_and_the_model_reads_the_rule() {
    let tool = Arc::new(FakeTool::text("run_command", "must not run"));
    let calls = tool.calls();
    let mut rig = rig(vec![command_call("c1", "git push --force"), text("I'll leave the push to you.")], vec![tool]);

    rig.start("s1", "chat-1", "push it").await.unwrap();
    let (events, end) = rig.until_end().await;
    assert!(!events.iter().any(|b| matches!(b, GenerationEventBody::Approval(_))), "a blocked call never asks");
    assert!(events.contains(&GenerationEventBody::Tool { phase: ToolPhase::Blocked, tool_name: "run_command".into() }));
    assert!(calls.lock().unwrap().is_empty());
    assert_eq!(content(&end), "I'll leave the push to you.");

    let requests = rig.model.requests();
    assert_eq!(llm_text(requests[1].last().unwrap()), BLOCKED);
}

#[tokio::test(start_paused = true)]
async fn transient_provider_failures_report_each_retry_with_its_exact_wait() {
    let mut rig = rig(
        vec![
            FauxStep::Reply(error_reply("", "502 Bad Gateway")),
            FauxStep::Reply(error_reply("", "502 Bad Gateway")),
            text("Recovered answer"),
        ],
        Vec::new(),
    );

    rig.start("s1", "chat-1", "flaky").await.unwrap();
    let (events, end) = rig.until_end().await;
    let retries: Vec<(f64, f64, f64)> = events
        .iter()
        .filter_map(|b| match b {
            GenerationEventBody::Status { phase: StatusPhase::Retrying, fields } => {
                let retry = fields.get("retry")?;
                let number = |key: &str| retry.get(key).and_then(Value::as_f64).unwrap();
                Some((number("attempt"), number("maxAttempts"), number("retryAt") - TEST_EPOCH_MS as f64))
            }
            _ => None,
        })
        .collect();
    assert_eq!(retries, vec![(2.0, 6.0, 2_000.0), (3.0, 6.0, 4_000.0)]);
    assert_eq!(rig.model.call_count(), 3);
    assert_eq!(content(&end), "Recovered answer");
}

#[tokio::test(start_paused = true)]
async fn a_cut_off_reply_continues_into_one_answer() {
    let mut rig =
        rig(vec![FauxStep::Reply(reply("The first half", StopReason::Length)), text(" and the end.")], Vec::new());

    rig.start("s1", "chat-1", "write it all").await.unwrap();
    let (events, end) = rig.until_end().await;
    assert_eq!(content(&end), "The first half and the end.");
    let streamed: String = events
        .iter()
        .filter_map(|b| match b {
            GenerationEventBody::Delta { delta, reset: false } => Some(String::from(delta.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(streamed, "The first half and the end.", "the continuation joins without a paragraph break");
    assert_eq!(rig.model.call_count(), 2);
}

#[tokio::test(start_paused = true)]
async fn admission_refuses_a_busy_chat_and_a_reached_limit() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let mut rig = rig(vec![FauxStep::Gated(gate.clone(), text_reply("Done.")), text("never")], Vec::new());

    rig.start("s1", "chat-1", "first").await.unwrap();
    assert_eq!(rig.start("s2", "chat-1", "second").await, Err(AgentCommandError::Busy));

    let notice = LimitNotice::UsageLimit(UsageLimitWaitView {
        owner: UsageOwner::Chat("chat-2".into()),
        provider_label: "Faux".into(),
        model_id: "faux".into(),
        next_try_at: 0.0,
        reset_at: None,
        trying: false,
    });
    *rig.limits.0.lock().unwrap() = Some(notice.clone());
    assert_eq!(rig.start("s3", "chat-2", "other").await, Err(AgentCommandError::Limited(notice)));
    *rig.limits.0.lock().unwrap() = None;

    gate.notify_one();
    let (_, end) = rig.until_end().await;
    assert_eq!(content(&end), "Done.");
    assert_eq!(rig.model.call_count(), 1);
}

/// Main's quit fence (#1144): work asked for while the app quits is refused, and quitting twice is safe.
#[tokio::test(start_paused = true)]
async fn no_reply_starts_once_the_app_is_quitting() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let mut rig = rig(vec![FauxStep::Gated(gate, text_reply("Never sent.")), text("never")], Vec::new());
    let quit = QuitFence::new();
    rig.service = rig.service.clone().with_quit_fence(quit.clone());
    rig.start("s1", "chat-1", "first").await.unwrap();

    // Committed before the teardown reaches the replies.
    quit.commit();
    let refused = Err(AgentCommandError::Failed(QUITTING.to_owned()));
    assert_eq!(rig.start("s2", "chat-2", "too late").await, refused);
    let grace = std::time::Duration::from_secs(5);
    assert!(rig.service.shutdown(grace).await, "the running reply was stopped and settled");
    assert!(rig.service.live_turns().is_empty());
    assert!(rig.service.shutdown(grace).await);
    assert_eq!(rig.start("s3", "chat-1", "still too late").await, refused);
}

/// `cancel(id, "application_shutdown")`: the reply a quit cuts off says so, keeps what it had
/// written, and is recorded as cancelled on its timeline.
#[tokio::test(start_paused = true)]
async fn a_reply_the_quit_cut_off_settles_with_its_text_and_says_why() {
    let mut rig = rig(vec![FauxStep::Hang("Half an ans".to_owned())], Vec::new());
    rig.start("s1", "chat-1", "first").await.unwrap();
    rig.until(|b| matches!(b, GenerationEventBody::Delta { delta, .. } if !delta.as_ref().is_empty())).await;
    assert!(rig.service.shutdown(std::time::Duration::from_secs(5)).await);
    let (_, end) = rig.until_end().await;
    assert_eq!(content(&end), "Half an ans");
    assert!(end.cancelled);
    assert_eq!(end.cancellation_origin, Some(GenerationCancellationOrigin::ApplicationShutdown));
    let timeline = end.timeline_snapshot.unwrap();
    assert_eq!(timeline.get("status").and_then(Value::as_str), Some("cancelled"));
    assert_eq!(timeline.get("cancellationOrigin").and_then(Value::as_str), Some("application_shutdown"));
}

/// `llm-client.ts` `cancel`: only the reply the quit itself cut off is recorded as interrupted. One
/// already stopped keeps its reason, so the next launch does not offer to resume it.
#[tokio::test(start_paused = true)]
async fn quitting_while_a_stopped_reply_unwinds_keeps_the_first_stop() {
    let hang = |text: &str| FauxStep::Hang(text.to_owned());
    let mut rig = rig(vec![hang("Stopped"), hang("Cut off")], Vec::new());
    let data = tempfile::tempdir().unwrap();
    let effects = Arc::new(EffectStore::open(data.path(), clock()));
    effects.initialize().unwrap();
    rig.service = rig.service.clone().with_effect_store(effects.clone());
    for (stream, chat) in [("s1", "chat-1"), ("s2", "chat-2")] {
        rig.start(stream, chat, "go").await.unwrap();
        rig.until(|b| matches!(b, GenerationEventBody::Delta { delta, .. } if !delta.as_ref().is_empty())).await;
    }

    // Nothing runs between the two: the stopped reply is still unwinding when the quit comes.
    rig.service.cancel_for_workspace_change("s1");
    assert!(rig.service.shutdown(std::time::Duration::from_secs(5)).await);

    let mut origins = [rig.until_end().await.1.cancellation_origin, rig.until_end().await.1.cancellation_origin];
    origins.sort_by_key(|origin| *origin == Some(GenerationCancellationOrigin::ApplicationShutdown));
    assert_eq!(
        origins,
        [
            Some(GenerationCancellationOrigin::WorkspaceAuthorityChange),
            Some(GenerationCancellationOrigin::ApplicationShutdown)
        ]
    );
    let state = |chat: &str| effects.operations_by_chat(chat).unwrap().last().unwrap().state;
    assert_eq!(state("chat-1"), OperationState::AppCancelled);
    assert_eq!(state("chat-2"), OperationState::Interrupted);
}

/// Stops the run while it records its usage: after the model finished, before the turn settles.
#[derive(Default)]
struct StopWhileSettling(std::sync::OnceLock<GenerationService>);
impl UsagePort for StopWhileSettling {
    fn record_turn(&self, _record: &TurnUsageRecord) -> Result<(), PortError> {
        if let Some(service) = self.0.get() {
            service.cancel_for_workspace_change("s1");
        }
        Ok(())
    }
}

/// `wasCancelled = runtimeOutcome.kind === "app_cancelled" || cancelRequested` (llm-client.ts).
#[tokio::test(start_paused = true)]
async fn a_stop_accepted_as_the_turn_settles_records_the_turn_as_stopped() {
    let stopper = Arc::new(StopWhileSettling::default());
    let mut rig = accounted_rig(vec![text("All of it.")], Vec::new(), Some(stopper.clone()));
    assert!(stopper.0.set(rig.service.clone()).is_ok());
    rig.start("s1", "chat-1", "first").await.unwrap();
    let (_, end) = rig.until_end().await;
    assert_eq!(content(&end), "All of it.");
    assert!(end.cancelled);
    assert_eq!(end.cancellation_origin, Some(GenerationCancellationOrigin::WorkspaceAuthorityChange));
    let timeline = end.timeline_snapshot.unwrap();
    assert_eq!(timeline.get("status").and_then(Value::as_str), Some("cancelled"));
}

/// Shutting the service down closes it even when no app shares a fence with it.
#[tokio::test(start_paused = true)]
async fn a_service_that_was_shut_down_starts_nothing() {
    let rig = rig(vec![text("never")], Vec::new());
    assert!(rig.service.shutdown(std::time::Duration::from_secs(1)).await);
    assert_eq!(rig.start("s1", "chat-1", "hello").await, Err(AgentCommandError::Failed(QUITTING.to_owned())));
    assert_eq!(rig.model.call_count(), 0);
}

#[derive(Default)]
struct RecordingUsage(Mutex<Vec<ResponseUsage>>);

impl UsageRecorder for RecordingUsage {
    fn record(&self, usage: &ResponseUsage) {
        self.0.lock().unwrap().push(usage.clone());
    }
}

struct AllowAllTools;
impl ApprovalPolicy for AllowAllTools {
    fn review(&self, _chat_id: &str, _tool_name: &str, _args: &Object) -> ApprovalNeed {
        ApprovalNeed::Allow
    }
}

#[tokio::test(start_paused = true)]
async fn usage_recorder_is_called_once_per_provider_response() {
    let tool = Arc::new(FakeTool::text("read_file", "contents"));
    let mut first = tool_reply(&[("c1", "read_file", json!({ "path": "a.txt" }))]);
    first.usage.input = 100.0;
    first.usage.output = 25.0;
    first.usage.total_tokens = 125.0;
    first.usage.cost.total = 0.01;
    let mut second = text_reply("All read.");
    second.usage.input = 200.0;
    second.usage.output = 40.0;
    second.usage.total_tokens = 240.0;
    second.usage.cost.total = 0.02;

    let model = FauxModel::new(vec![FauxStep::Reply(first), FauxStep::Reply(second)]);
    let (tx, mut events) = mpsc::unbounded_channel();
    let data = tempfile::tempdir().unwrap();
    let recorder = Arc::new(RecordingUsage::default());
    let service = GenerationService::new(ServiceDeps {
        runtime: Arc::new(model.clone()),
        models: Arc::new(Models(model.model())),
        tools: Arc::new(Tools(vec![tool])),
        prompts: Arc::new(Prompt),
        approvals: Arc::new(AllowAllTools),
        rules: Some(Arc::new(open_rule_book(data.path(), clock(), ids()))),
        limits: Arc::new(FakeLimits::default()),
        usage: None,
        spending: None,
        sessions: Arc::new(Sessions::default()),
        sink: Arc::new(Sink(tx)),
        provider_retry: ProviderRetry::default(),
        show_local_model_reasoning: None,
        clock: clock(),
        ids: ids(),
    })
    .with_usage_recorder(recorder.clone());

    let commands = service.start();
    let (rtx, rrx) = oneshot::channel();
    commands.send(AgentCommand::StartTurn {
        stream_id: "s-usage".to_owned(),
        owner: owner("doc-1"),
        params: Box::new(StartTurnParams {
            chat_id: "chat-usage".to_owned(),
            provider_id: "faux".to_owned(),
            model: "faux".to_owned(),
            thinking_level: None,
            content: JsString::from("read a.txt"),
            attachments: Vec::new(),
            turn_id: None,
            visible_message_id: None,
            extra: Object::new(),
        }),
        reply: Box::new(move |res| {
            rtx.send(res).ok();
        }),
    });
    rrx.await.unwrap().unwrap();

    while let Some(ev) = events.recv().await {
        if ev.is_terminal() {
            break;
        }
    }

    let recorded = recorder.0.lock().unwrap();
    assert_eq!(recorded.len(), 2, "must record once per provider response");
    assert_eq!(recorded[0].source, "chat");
    assert_eq!(recorded[0].status, ResponseUsageStatus::Completed);
    assert_eq!(recorded[0].tokens.unwrap().input, 100.0);
    assert_eq!(recorded[0].cost_status, ResponseCostStatus::Reported);
    assert_eq!(recorded[0].cost_usd, Some(0.01));
    assert_eq!(recorded[1].tokens.unwrap().output, 40.0);
    assert_eq!(recorded[1].cost_usd, Some(0.02));
}

#[tokio::test(start_paused = true)]
async fn oversized_active_request_triggers_context_fallback_and_emergency_error() {
    let model =
        FauxModel::with_model(aiden_agent_testkit::model_with_window(8_000.0), vec![text("I see the context notice.")]);
    let (tx, mut events) = mpsc::unbounded_channel();
    let data = tempfile::tempdir().unwrap();
    let service = GenerationService::new(ServiceDeps {
        runtime: Arc::new(model.clone()),
        models: Arc::new(Models(model.model())),
        tools: Arc::new(Tools(Vec::new())),
        prompts: Arc::new(Prompt),
        approvals: Arc::new(AllowAllTools),
        rules: Some(Arc::new(open_rule_book(data.path(), clock(), ids()))),
        limits: Arc::new(FakeLimits::default()),
        usage: None,
        spending: None,
        sessions: Arc::new(Sessions::default()),
        sink: Arc::new(Sink(tx)),
        provider_retry: ProviderRetry::default(),
        show_local_model_reasoning: None,
        clock: clock(),
        ids: ids(),
    });
    let commands = service.start();
    let (rtx, rrx) = oneshot::channel();
    commands.send(AgentCommand::StartTurn {
        stream_id: "s-emergency".to_owned(),
        owner: owner("doc-1"),
        params: Box::new(StartTurnParams {
            chat_id: "chat-emergency".to_owned(),
            provider_id: "faux".to_owned(),
            model: "faux".to_owned(),
            thinking_level: None,
            content: JsString::from("x".repeat(100_000).as_str()),
            attachments: Vec::new(),
            turn_id: None,
            visible_message_id: None,
            extra: Object::new(),
        }),
        reply: Box::new(move |res| {
            rtx.send(res).ok();
        }),
    });
    rrx.await.unwrap().unwrap();

    let mut terminal = None;
    while let Some(ev) = events.recv().await {
        if ev.is_terminal() {
            terminal = Some(ev.body);
            break;
        }
    }
    match terminal {
        Some(GenerationEventBody::Error { message, .. }) => {
            assert_eq!(
                message,
                "The active request is too large for this model context. Retry with a larger-context model or fewer/lower-size attachments."
            );
        }
        other => panic!("expected emergency Error, got {other:?}"),
    }
}

struct MemoryBackedPrompt;
impl PromptSource for MemoryBackedPrompt {
    fn system_prompt(&self, _chat_id: &str, _model: &Model) -> String {
        "Base prompt.".to_owned()
    }

    fn assemble_prompt_with_memory(
        &self,
        _chat_id: &str,
        _model: &Model,
        memory: Option<&dyn MemoryFactsPort>,
    ) -> (String, Option<Object>) {
        let fact = memory
            .and_then(|m| m.facts(&MemoryScope::Global).ok())
            .and_then(|facts| facts.into_iter().next())
            .map(|f| String::from(f.text))
            .unwrap_or_default();
        let mut sections = Object::new();
        sections.insert("memory", Value::from(fact.as_str()));
        (format!("Base prompt.\n\n{fact}"), Some(sections))
    }
}

struct FakeMemoryFacts;
impl MemoryFactsPort for FakeMemoryFacts {
    fn facts(&self, _scope: &MemoryScope) -> Result<Vec<MemoryFact>, PortError> {
        Ok(vec![MemoryFact { id: "f1".to_owned(), text: JsString::from("Remember rustfmt."), updated_at: 1.0 }])
    }
}

#[tokio::test(start_paused = true)]
async fn memory_facts_port_feeds_prompt_source_hook() {
    let model = FauxModel::new(vec![text("Got it.")]);
    let (tx, mut events) = mpsc::unbounded_channel();
    let data = tempfile::tempdir().unwrap();
    let service = GenerationService::new(ServiceDeps {
        runtime: Arc::new(model.clone()),
        models: Arc::new(Models(model.model())),
        tools: Arc::new(Tools(Vec::new())),
        prompts: Arc::new(MemoryBackedPrompt),
        approvals: Arc::new(AllowAllTools),
        rules: Some(Arc::new(open_rule_book(data.path(), clock(), ids()))),
        limits: Arc::new(FakeLimits::default()),
        usage: None,
        spending: None,
        sessions: Arc::new(Sessions::default()),
        sink: Arc::new(Sink(tx)),
        provider_retry: ProviderRetry::default(),
        show_local_model_reasoning: None,
        clock: clock(),
        ids: ids(),
    })
    .with_memory_facts(Arc::new(FakeMemoryFacts));

    let commands = service.start();
    let (rtx, rrx) = oneshot::channel();
    commands.send(AgentCommand::StartTurn {
        stream_id: "s-mem".to_owned(),
        owner: owner("doc-1"),
        params: Box::new(StartTurnParams {
            chat_id: "chat-mem".to_owned(),
            provider_id: "faux".to_owned(),
            model: "faux".to_owned(),
            thinking_level: None,
            content: JsString::from("hi"),
            attachments: Vec::new(),
            turn_id: None,
            visible_message_id: None,
            extra: Object::new(),
        }),
        reply: Box::new(move |res| {
            rtx.send(res).ok();
        }),
    });
    rrx.await.unwrap().unwrap();
    while let Some(ev) = events.recv().await {
        if ev.is_terminal() {
            break;
        }
    }
    let requests = model.requests();
    let sys_json = aiden_json::to_string(&aiden_json::to_value(&requests[0][0]).unwrap());
    assert_eq!(
        sys_json.matches("Remember rustfmt.").count(),
        1,
        "memory text must appear once on the wire: {sys_json}"
    );
    match &requests[0][0] {
        aiden_pi_ai::Message::System(sys) => {
            assert!(
                sys.sections.is_none(),
                "prompt_sections must feed the context meter only, not SystemMessage.sections"
            );
        }
        other => panic!("expected head SystemMessage, got {other:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn prompt_sections_stay_in_context_meter_while_system_sections_accept_only_refreshers() {
    struct SplitPrompt;
    impl PromptSource for SplitPrompt {
        fn system_prompt(&self, _chat_id: &str, _model: &Model) -> String {
            "Base prompt.\n\nMemory: keep clean.".to_owned()
        }
        fn context_prompt_sections(&self, _chat_id: &str, _model: &Model) -> Option<Object> {
            let mut o = Object::new();
            o.insert("memory", Value::from("Memory: keep clean."));
            o.insert("skills", Value::from("Skill A"));
            Some(o)
        }
        fn system_sections(&self, _chat_id: &str, _model: &Model) -> Option<Object> {
            let mut o = Object::new();
            o.insert("memory", Value::from("should not leak"));
            o.insert(aiden_chat_orchestration::prompt::MCP_SERVERS_SECTION, Value::from("mcp server list"));
            o.insert("agents-instructions-abc", Value::from("agents guidance"));
            Some(o)
        }
    }

    let model = FauxModel::new(vec![text("Ok.")]);
    let (tx, mut events) = mpsc::unbounded_channel();
    let data = tempfile::tempdir().unwrap();
    let service = GenerationService::new(ServiceDeps {
        runtime: Arc::new(model.clone()),
        models: Arc::new(Models(model.model())),
        tools: Arc::new(Tools(Vec::new())),
        prompts: Arc::new(SplitPrompt),
        approvals: Arc::new(AllowAllTools),
        rules: Some(Arc::new(open_rule_book(data.path(), clock(), ids()))),
        limits: Arc::new(FakeLimits::default()),
        usage: None,
        spending: None,
        sessions: Arc::new(Sessions::default()),
        sink: Arc::new(Sink(tx)),
        provider_retry: ProviderRetry::default(),
        show_local_model_reasoning: None,
        clock: clock(),
        ids: ids(),
    });
    let commands = service.start();
    let (rtx, rrx) = oneshot::channel();
    commands.send(AgentCommand::StartTurn {
        stream_id: "s-split".to_owned(),
        owner: owner("doc-1"),
        params: Box::new(StartTurnParams {
            chat_id: "chat-split".to_owned(),
            provider_id: "faux".to_owned(),
            model: "faux".to_owned(),
            thinking_level: None,
            content: JsString::from("hi"),
            attachments: Vec::new(),
            turn_id: None,
            visible_message_id: None,
            extra: Object::new(),
        }),
        reply: Box::new(move |res| {
            rtx.send(res).ok();
        }),
    });
    rrx.await.unwrap().unwrap();
    while let Some(ev) = events.recv().await {
        if ev.is_terminal() {
            break;
        }
    }
    let requests = model.requests();
    match &requests[0][0] {
        aiden_pi_ai::Message::System(sys) => {
            let sections = sys.sections.as_ref().expect("refresher sections preserved");
            assert!(!sections.contains_key("memory"));
            assert!(!sections.contains_key("skills"));
            assert_eq!(sections.get("mcp-servers").and_then(Value::as_str), Some("mcp server list"));
            assert_eq!(sections.get("agents-instructions-abc").and_then(Value::as_str), Some("agents guidance"));
        }
        other => panic!("expected head SystemMessage, got {other:?}"),
    }
}

/// A turn with a runtime extension and a connected MCP server carries the `<mcp_servers>`
/// section once on the wire: composing the extension's prompt onto the head must not fold the
/// section patch into the head's own text (which then also stays in the transcript as a patch).
#[tokio::test(start_paused = true)]
async fn an_mcp_servers_section_appears_once_when_runtime_extensions_compose_the_prompt() {
    struct PromptExtension;
    impl RuntimeExtension for PromptExtension {
        fn id(&self) -> &str {
            "prompt-extension"
        }
        fn system_prompt(&self) -> Option<String> {
            Some("Extension instructions.".to_owned())
        }
    }
    struct ExtensionPrompt;
    impl PromptSource for ExtensionPrompt {
        fn system_prompt(&self, _chat_id: &str, _model: &Model) -> String {
            "You are Aiden.".to_owned()
        }
        fn turn_extensions(&self, _chat_id: &str) -> Vec<Arc<dyn RuntimeExtension>> {
            vec![Arc::new(PromptExtension)]
        }
    }
    struct ServerTools(Arc<dyn AgentTool>);
    impl ToolCatalog for ServerTools {
        fn tools(&self, _chat_id: &str) -> Vec<Arc<dyn AgentTool>> {
            Vec::new()
        }
        fn mcp_turn(&self, _chat_id: &str, _turn: &TurnToolContext<'_>) -> McpTurnTools {
            McpTurnTools {
                tools: vec![self.0.clone()],
                metadata: vec![McpAgentTool {
                    name: "fixture__echo".to_owned(),
                    label: Some("fixture/echo".to_owned()),
                    description: "Echo.".to_owned(),
                    identity: Some(McpAgentToolIdentity {
                        server_id: "fixture".to_owned(),
                        tool_name: "echo".to_owned(),
                    }),
                    discovery: Some(ToolDiscoveryMetadata {
                        namespace: "mcp:fixture".to_owned(),
                        label: "Fixture".to_owned(),
                        alias: Some("fixture".to_owned()),
                        description: Some("Echo tools.".to_owned()),
                        instructions: None,
                    }),
                    ..McpAgentTool::default()
                }],
                late: None,
            }
        }
    }
    let model = FauxModel::new(vec![text("Ok.")]);
    let (tx, mut events) = mpsc::unbounded_channel();
    let data = tempfile::tempdir().unwrap();
    let echo: Arc<dyn AgentTool> = Arc::new(FakeTool::text("fixture__echo", "hello"));
    let service = GenerationService::new(ServiceDeps {
        runtime: Arc::new(model.clone()),
        models: Arc::new(Models(model.model())),
        tools: Arc::new(ServerTools(echo)),
        prompts: Arc::new(ExtensionPrompt),
        approvals: Arc::new(AllowAllTools),
        rules: Some(Arc::new(open_rule_book(data.path(), clock(), ids()))),
        limits: Arc::new(FakeLimits::default()),
        usage: None,
        spending: None,
        sessions: Arc::new(Sessions::default()),
        sink: Arc::new(Sink(tx)),
        provider_retry: ProviderRetry::default(),
        show_local_model_reasoning: None,
        clock: clock(),
        ids: ids(),
    });
    let commands = service.start();
    let (rtx, rrx) = oneshot::channel();
    commands.send(AgentCommand::StartTurn {
        stream_id: "s-section".to_owned(),
        owner: owner("doc-1"),
        params: Box::new(StartTurnParams {
            chat_id: "chat-section".to_owned(),
            provider_id: "faux".to_owned(),
            model: "faux".to_owned(),
            thinking_level: None,
            content: JsString::from("hi"),
            attachments: Vec::new(),
            turn_id: None,
            visible_message_id: None,
            extra: Object::new(),
        }),
        reply: Box::new(move |res| {
            rtx.send(res).ok();
        }),
    });
    rrx.await.unwrap().unwrap();
    while let Some(ev) = events.recv().await {
        if ev.is_terminal() {
            break;
        }
    }

    let requests = model.requests();
    let messages = &requests[0];
    // Non-retaining wire projection: system messages collapse into the leading one.
    let collapsed = aiden_pi_ai::transcript::collapse_system_messages(messages);
    let collapsed_text = match &collapsed[0] {
        Message::System(sys) => aiden_pi_ai::transcript::system_message_text(sys),
        other => panic!("expected leading SystemMessage, got {other:?}"),
    };
    assert_eq!(
        collapsed_text.matches("<mcp_servers>").count(),
        1,
        "expected one mcp_servers section on the wire: {collapsed_text}"
    );
    assert!(collapsed_text.contains("- fixture: Fixture (direct tools)"), "server listed: {collapsed_text}");
    assert!(collapsed_text.contains("Extension instructions."), "extension prompt composed: {collapsed_text}");

    // Retaining wire projection: the head, then later system updates.
    let mut retaining_text = String::new();
    let mut head = true;
    for message in messages {
        if let Message::System(system) = message {
            let text = if head {
                head = false;
                aiden_pi_ai::transcript::system_message_text(system)
            } else {
                aiden_pi_ai::transcript::render_system_message_update(system)
            };
            retaining_text.push_str(&text);
            retaining_text.push('\n');
        }
    }
    assert_eq!(
        retaining_text.matches("<mcp_servers>").count(),
        1,
        "expected one mcp_servers section on the retaining wire: {retaining_text}"
    );
}

/// A fresh chat and its resumed next turn both carry the `AGENTS.md` and `mcp_servers` sections
/// once on either wire projection: the extension prompt composes onto the head alone (never
/// pasting a patch into the head's text), and the harness's run-start reseed folds the patches
/// in as the head's sections ahead of the replayed turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agents_and_mcp_sections_appear_once_on_a_fresh_and_a_resumed_turn() {
    struct PromptExtension;
    impl RuntimeExtension for PromptExtension {
        fn id(&self) -> &str {
            "prompt-extension"
        }
        fn system_prompt(&self) -> Option<String> {
            Some("Extension instructions.".to_owned())
        }
    }
    struct RefreshingPrompt {
        user_data: std::path::PathBuf,
        global: std::path::PathBuf,
    }
    impl PromptSource for RefreshingPrompt {
        fn system_prompt(&self, _chat_id: &str, _model: &Model) -> String {
            "You are Aiden.".to_owned()
        }
        fn turn_extensions(&self, _chat_id: &str) -> Vec<Arc<dyn RuntimeExtension>> {
            vec![Arc::new(PromptExtension)]
        }
        fn agents_instruction_refresher(
            &self,
            chat_id: &str,
        ) -> Option<aiden_chat_orchestration::prompt::AgentsInstructionRefresher> {
            Some(
                aiden_chat_orchestration::prompt::AgentsInstructionRefresher::new(
                    &self.user_data,
                    chat_id,
                    &self.global,
                    None,
                    Arc::new(|| 1.0),
                )
                .unwrap(),
            )
        }
    }
    struct ServerTools(Arc<dyn AgentTool>);
    impl ToolCatalog for ServerTools {
        fn tools(&self, _chat_id: &str) -> Vec<Arc<dyn AgentTool>> {
            Vec::new()
        }
        fn mcp_turn(&self, _chat_id: &str, _turn: &TurnToolContext<'_>) -> McpTurnTools {
            McpTurnTools {
                tools: vec![self.0.clone()],
                metadata: vec![McpAgentTool {
                    name: "fixture__echo".to_owned(),
                    label: Some("fixture/echo".to_owned()),
                    description: "Echo.".to_owned(),
                    identity: Some(McpAgentToolIdentity {
                        server_id: "fixture".to_owned(),
                        tool_name: "echo".to_owned(),
                    }),
                    discovery: Some(ToolDiscoveryMetadata {
                        namespace: "mcp:fixture".to_owned(),
                        label: "Fixture".to_owned(),
                        alias: Some("fixture".to_owned()),
                        description: Some("Echo tools.".to_owned()),
                        instructions: None,
                    }),
                    ..McpAgentTool::default()
                }],
                late: None,
            }
        }
    }
    async fn start_turn(commands: &CommandSender, stream_id: &str, text: &str) {
        let (rtx, rrx) = oneshot::channel();
        assert!(commands.send(AgentCommand::StartTurn {
            stream_id: stream_id.to_owned(),
            owner: owner("doc-1"),
            params: Box::new(StartTurnParams {
                chat_id: "chat-sections".to_owned(),
                provider_id: "faux".to_owned(),
                model: "faux".to_owned(),
                thinking_level: None,
                content: JsString::from(text),
                attachments: Vec::new(),
                turn_id: None,
                visible_message_id: None,
                extra: Object::new(),
            }),
            reply: Box::new(move |res| {
                rtx.send(res).ok();
            }),
        }));
        rrx.await.unwrap().unwrap();
    }

    // Two turns of one chat; `retains` picks a model that keeps later system messages in place
    // (`resolveTranscript`) or one whose request folds them into the head (`collapseSystemMessages`).
    async fn two_turns(retains: bool) -> Vec<Vec<Message>> {
        let data = tempfile::tempdir().unwrap();
        let user_data = data.path().join("userData");
        let global = data.path().join("config");
        std::fs::create_dir_all(&user_data).unwrap();
        std::fs::create_dir_all(&global).unwrap();
        std::fs::write(global.join("AGENTS.md"), "AGENTS-RULE-42: prefer small diffs.").unwrap();

        let session = memory_session("chat-sections");
        let mut wire_model = FauxModel::new(Vec::new()).model();
        let mut compat = Object::new();
        compat.insert("supportsMidConvoSystemMessages", Value::Bool(retains));
        wire_model.compat = Some(compat);
        let model = FauxModel::with_model(wire_model, vec![text("First."), text("Second.")]);
        let (tx, mut events) = mpsc::unbounded_channel();
        let echo: Arc<dyn AgentTool> = Arc::new(FakeTool::text("fixture__echo", "hello"));
        let service = GenerationService::new(ServiceDeps {
            runtime: Arc::new(model.clone()),
            models: Arc::new(Models(model.model())),
            tools: Arc::new(ServerTools(echo)),
            prompts: Arc::new(RefreshingPrompt { user_data, global }),
            approvals: Arc::new(AllowAllTools),
            rules: Some(Arc::new(open_rule_book(data.path(), clock(), ids()))),
            limits: Arc::new(FakeLimits::default()),
            usage: None,
            spending: None,
            sessions: Arc::new(OneSession(Arc::clone(&session))),
            sink: Arc::new(Sink(tx)),
            provider_retry: ProviderRetry::default(),
            show_local_model_reasoning: None,
            clock: clock(),
            ids: ids(),
        });
        let commands = service.start();
        for (stream, prompt) in [("s-sections-1", "first question"), ("s-sections-2", "second question")] {
            start_turn(&commands, stream, prompt).await;
            while let Some(event) = events.recv().await {
                if event.is_terminal() {
                    break;
                }
            }
            assert!(service.commit_visible_turn(stream, &format!("visible-{stream}"), false));
        }
        let requests = model.requests();
        assert_eq!(requests.len(), 2, "one request per turn");
        requests
    }

    for retains in [false, true] {
        let requests = two_turns(retains).await;
        for (turn, messages) in requests.iter().enumerate() {
            // The head carries the composed prompt and never a section's text.
            let head = system_text(&messages[0]);
            assert!(head.contains("Extension instructions."), "retains={retains} turn {turn} head: {head}");
            assert!(
                !head.contains("<mcp_servers>") && !head.contains("AGENTS-RULE-42"),
                "retains={retains} turn {turn} head: {head}"
            );

            // Non-retaining wire text: every system message folds into the leading one.
            let collapsed = aiden_pi_ai::transcript::collapse_system_messages(messages);
            let Message::System(sys) = &collapsed[0] else { panic!("expected a leading system message") };
            let collapsed_text = aiden_pi_ai::transcript::system_message_text(sys);
            // Retaining wire text: the head, then each later system update.
            let mut retaining_text = String::new();
            for (index, message) in messages.iter().enumerate() {
                if let Message::System(system) = message {
                    retaining_text.push_str(&if index == 0 {
                        aiden_pi_ai::transcript::system_message_text(system)
                    } else {
                        aiden_pi_ai::transcript::render_system_message_update(system)
                    });
                    retaining_text.push('\n');
                }
            }
            for wire in [&collapsed_text, &retaining_text] {
                assert_eq!(wire.matches("<mcp_servers>").count(), 1, "retains={retains} turn {turn}: {wire}");
                assert_eq!(wire.matches("AGENTS-RULE-42").count(), 1, "retains={retains} turn {turn}: {wire}");
                assert_eq!(wire.matches("Extension instructions.").count(), 1, "retains={retains} turn {turn}: {wire}");
            }
        }
        // `prepareForPrompt` reseeds every run from the journal (`installCompactedMessages`): the
        // live head with every section patch folded in leads, then the replayed turn, then the new
        // prompt. The head's text stays the composed prompt; the patches ride as its sections.
        let second = &requests[1];
        let systems: Vec<usize> = second
            .iter()
            .enumerate()
            .filter(|(_, message)| matches!(message, Message::System(_)))
            .map(|(index, _)| index)
            .collect();
        assert_eq!(systems, vec![0], "retains={retains}: one leading system message: {second:?}");
        let Message::System(head) = &second[0] else { unreachable!() };
        let sections = head.sections.as_ref().expect("the folded patches");
        assert!(sections.contains_key("mcp-servers"), "retains={retains}: {sections:?}");
        assert!(sections.keys().any(|key| key.starts_with("agents-instructions-")), "retains={retains}: {sections:?}");
        let position = |needle: &str| {
            second
                .iter()
                .position(|message| matches!(message, Message::User(_)) && message_text(message).contains(needle))
                .unwrap_or_else(|| panic!("{needle} in {second:?}"))
        };
        let first_prompt = position("first question");
        let second_prompt = position("second question");
        assert!(
            matches!(&second[first_prompt + 1], Message::Assistant(_)) && first_prompt + 1 < second_prompt,
            "retains={retains}: the first turn replays before the new prompt: {second:?}"
        );
    }
}

fn structured_summary(label: &str) -> String {
    format!(
        "## Goal\n{label}\n\n## Constraints & Preferences\n- none\n\n## Progress\n### Done\n- [x] preserved state\n\n### In Progress\n- [ ] continue\n\n### Blocked\n- none\n\n## Key Decisions\n- preserve continuity\n\n## Next Steps\n1. Continue\n\n## Critical Context\n- {label}"
    )
}

#[tokio::test(start_paused = true)]
async fn a_threshold_compaction_records_its_summary_usage_and_shows_a_timeline_step() {
    // The replayed history and the reply both pass the window's threshold (4 000 - 1 000 reserve);
    // the reply reports 3 500 input tokens.
    let mut answer = text_reply("Answered.");
    answer.usage.input = 3_500.0;
    answer.usage.total_tokens = 3_500.0;
    let model = FauxModel::with_model(aiden_agent_testkit::model_with_window(4_000.0), vec![FauxStep::Reply(answer)]);
    let mut summary = reply(&structured_summary("checkpoint"), StopReason::Stop);
    summary.usage.input = 1_200.0;
    summary.usage.output = 300.0;
    summary.usage.total_tokens = 1_500.0;
    summary.usage.cost.total = 0.003;
    model.set_summaries(vec![summary]);

    let sessions = Arc::new(Sessions::default());
    let session = memory_session("chat-compact");
    for turn in 0..4 {
        let at = TEST_EPOCH_MS as f64 + f64::from(turn) * 10.0;
        session
            .append_message(&aiden_agent_core::AgentMessage::user_text(
                format!("turn-{turn}: {}", "x".repeat(1_000)),
                at,
            ))
            .await
            .unwrap();
        let mut earlier = text_reply(&format!("answer-{turn}: {}", "y".repeat(1_000)));
        earlier.timestamp = at + 1.0;
        session.append_message(&aiden_agent_core::AgentMessage::Assistant(earlier)).await.unwrap();
    }
    sessions.0.lock().unwrap().insert("chat-compact".to_owned(), session);

    let (tx, mut events) = mpsc::unbounded_channel();
    let data = tempfile::tempdir().unwrap();
    let recorder = Arc::new(RecordingUsage::default());
    let service = GenerationService::new(ServiceDeps {
        runtime: Arc::new(model.clone()),
        models: Arc::new(Models(model.model())),
        tools: Arc::new(Tools(Vec::new())),
        prompts: Arc::new(Prompt),
        approvals: Arc::new(AllowAllTools),
        rules: Some(Arc::new(open_rule_book(data.path(), clock(), ids()))),
        limits: Arc::new(FakeLimits::default()),
        usage: None,
        spending: None,
        sessions: sessions.clone(),
        sink: Arc::new(Sink(tx)),
        provider_retry: ProviderRetry::default(),
        show_local_model_reasoning: None,
        clock: clock(),
        ids: ids(),
    })
    .with_usage_recorder(recorder.clone());
    let commands = service.start();
    let (rtx, rrx) = oneshot::channel();
    commands.send(AgentCommand::StartTurn {
        stream_id: "s-compact".to_owned(),
        owner: owner("doc-1"),
        params: Box::new(StartTurnParams {
            chat_id: "chat-compact".to_owned(),
            provider_id: "faux".to_owned(),
            model: "faux".to_owned(),
            thinking_level: None,
            content: JsString::from("next"),
            attachments: Vec::new(),
            turn_id: None,
            visible_message_id: None,
            extra: Object::new(),
        }),
        reply: Box::new(move |res| {
            rtx.send(res).ok();
        }),
    });
    rrx.await.unwrap().unwrap();
    let mut terminal = None;
    while let Some(ev) = events.recv().await {
        if ev.is_terminal() {
            terminal = Some(ev.body);
            break;
        }
    }
    let Some(GenerationEventBody::Done(end)) = terminal else { panic!("expected Done, got {terminal:?}") };

    let recorded = recorder.0.lock().unwrap().clone();
    // One record per provider response: the turn's reply as `chat`, and every summary request the
    // model received (before and after the reply) as `compaction`.
    let count = |source: &str| recorded.iter().filter(|r| r.source == source).count();
    assert_eq!(count("chat"), 1);
    assert!(!model.completions().is_empty());
    assert_eq!(count("compaction"), model.completions().len());
    assert_eq!(count("chat") + count("compaction"), recorded.len());
    let checkpoint = recorded.iter().find(|r| r.source == "compaction").unwrap();
    assert_eq!(checkpoint.tokens.unwrap().total, 1_500.0);
    assert_eq!(checkpoint.cost_usd, Some(0.003));
    // Each summary is its own standalone request: a fresh `sessionId`, never the chat's, and
    // `cacheRetention: "none"` so it never writes the parent's cache.
    let identities = model.completion_identities();
    assert_eq!(identities.len(), model.completions().len());
    for (session_id, retention) in &identities {
        assert!(session_id.as_deref().is_some_and(|id| !id.is_empty() && id != "chat-compact"), "{session_id:?}");
        assert_eq!(*retention, Some(aiden_pi_ai::CacheRetention::None));
    }

    let snapshot = aiden_json::to_string(end.timeline_snapshot.as_ref().unwrap());
    assert!(snapshot.contains("compact_context"), "{snapshot}");
    assert!(snapshot.contains("\"completed\""), "{snapshot}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn effect_store_and_live_timeline_emit_during_tool_turn() {
    let model = FauxModel::new(vec![
        FauxStep::Reply(tool_reply(&[("tc-1", "read_file", json!({ "path": "notes.txt" }))])),
        text("Read it."),
    ]);
    let tool = Arc::new(FakeTool::text("read_file", "hello"));
    let data = tempfile::tempdir().unwrap();
    let effects = Arc::new(EffectStore::open(data.path(), clock()));
    effects.initialize().unwrap();
    let (tx, mut events) = mpsc::unbounded_channel();
    let service = GenerationService::new(ServiceDeps {
        runtime: Arc::new(model.clone()),
        models: Arc::new(Models(model.model())),
        tools: Arc::new(Tools(vec![tool])),
        prompts: Arc::new(Prompt),
        approvals: Arc::new(AllowAllTools),
        rules: Some(Arc::new(open_rule_book(data.path(), clock(), ids()))),
        limits: Arc::new(FakeLimits::default()),
        usage: None,
        spending: None,
        sessions: Arc::new(Sessions::default()),
        sink: Arc::new(Sink(tx)),
        provider_retry: ProviderRetry::default(),
        show_local_model_reasoning: None,
        clock: clock(),
        ids: ids(),
    })
    .with_effect_store(effects.clone());
    let commands = service.start();
    let (rtx, rrx) = oneshot::channel();
    commands.send(AgentCommand::StartTurn {
        stream_id: "s-fx".to_owned(),
        owner: owner("doc-1"),
        params: Box::new(StartTurnParams {
            chat_id: "chat-fx".to_owned(),
            provider_id: "faux".to_owned(),
            model: "faux".to_owned(),
            thinking_level: None,
            content: JsString::from("read notes"),
            attachments: Vec::new(),
            turn_id: None,
            visible_message_id: None,
            extra: Object::new(),
        }),
        reply: Box::new(move |res| {
            rtx.send(res).ok();
        }),
    });
    rrx.await.unwrap().unwrap();

    let mut timeline_events = 0usize;
    while let Some(ev) = events.recv().await {
        timeline_events += usize::from(matches!(ev.body, GenerationEventBody::Timeline { .. }));
        if ev.is_terminal() {
            break;
        }
    }
    assert!(timeline_events >= 1, "expected live Timeline events during tool execution");
    assert_eq!(effects.operations_by_chat("chat-fx").unwrap().len(), 1);
    let unsettled = || effects.effects_needing_recovery("chat-fx").unwrap().len();
    assert_eq!(unsettled(), 1);
    assert!(service.commit_visible_turn("s-fx", "visible-fx", false) && unsettled() == 0, "a saved reply settles them");
}

struct RecordingOwedHost {
    plans: Mutex<Vec<OwedTurnPlan<OwedTurnContext, GenerationCancellationOrigin>>>,
}

impl OwedTurnHost<OwedTurnContext, GenerationCancellationOrigin> for RecordingOwedHost {
    fn refuses(&self, _chat_id: &str) -> bool {
        false
    }
    fn start(&self, plan: OwedTurnPlan<OwedTurnContext, GenerationCancellationOrigin>) -> Result<(), String> {
        self.plans.lock().unwrap().push(plan);
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn admit_run_input_commits_message_and_delivers_with_visible_id() {
    let model = FauxModel::new(vec![
        FauxStep::Reply(tool_reply(&[("tc-gate", "gate_tool", json!({}))])),
        text("First done."),
        text("Follow-up answered."),
    ]);
    let release = Arc::new(Notify::new());
    let tool = Arc::new(FakeTool::text("gate_tool", "done").gated(release.clone()));
    let started = tool.started();
    let data = tempfile::tempdir().unwrap();
    let chats_dir = data.path().join("chats");
    std::fs::create_dir_all(&chats_dir).unwrap();
    let chats = Arc::new(ChatStore::new(chats_dir, ChatStoreOptions::default()));
    chats
        .create(NewChat {
            id: Some("chat-admit".to_owned()),
            provider_id: Some("faux".to_owned()),
            model: Some("faux".to_owned()),
            ..NewChat::default()
        })
        .unwrap();
    let owed_host = Arc::new(RecordingOwedHost { plans: Mutex::new(Vec::new()) });
    let (tx, mut events) = mpsc::unbounded_channel();
    let service = GenerationService::new(ServiceDeps {
        runtime: Arc::new(model.clone()),
        models: Arc::new(Models(model.model())),
        tools: Arc::new(Tools(vec![tool])),
        prompts: Arc::new(Prompt),
        approvals: Arc::new(AllowAllTools),
        rules: Some(Arc::new(open_rule_book(data.path(), clock(), ids()))),
        limits: Arc::new(FakeLimits::default()),
        usage: None,
        spending: None,
        sessions: Arc::new(Sessions::default()),
        sink: Arc::new(Sink(tx)),
        provider_retry: ProviderRetry::default(),
        show_local_model_reasoning: None,
        clock: clock(),
        ids: ids(),
    })
    .with_chat_store(chats.clone())
    .with_owed_turn_host(owed_host.clone());
    let commands = service.start();
    let (rtx, rrx) = oneshot::channel();
    commands.send(AgentCommand::StartTurn {
        stream_id: "s-admit".to_owned(),
        owner: owner("doc-1"),
        params: Box::new(StartTurnParams {
            chat_id: "chat-admit".to_owned(),
            provider_id: "faux".to_owned(),
            model: "faux".to_owned(),
            thinking_level: None,
            content: JsString::from("first"),
            attachments: Vec::new(),
            turn_id: None,
            visible_message_id: None,
            extra: Object::new(),
        }),
        reply: Box::new(move |res| {
            rtx.send(res).ok();
        }),
    });
    rrx.await.unwrap().unwrap();
    started.notified().await;

    let admitted = service
        .admit_run_input(ChatRunInputAdmissionRequest {
            chat_id: Some("chat-admit".to_owned()),
            owner_document_id: Some("doc-1".to_owned()),
            ..ChatRunInputAdmissionRequest::new("s-admit", ChatRunInputMode::Queue, "follow up prompt")
        })
        .await
        .unwrap();
    assert!(admitted.admitted);
    assert!(admitted.committed);
    let saved_id = admitted.message_id.clone().expect("committed message id");
    let chat = chats.get("chat-admit").unwrap().unwrap();
    let messages = chat.get("messages").and_then(Value::as_array).unwrap();
    assert!(messages.iter().any(|m| m.get("id").and_then(Value::as_str) == Some(saved_id.as_str())));

    release.notify_one();
    while let Some(ev) = events.recv().await {
        if ev.is_terminal() {
            break;
        }
    }
    assert!(model.requests().len() >= 3, "follow-up was delivered on the same run");
    assert!(owed_host.plans.lock().unwrap().is_empty());
}

/// A paired device's `skill` turn (`RemoteGenerationStart`, both hosts' path) refunds the skill
/// charge it handed to the generation: with room for one prepared skill, a second skill turn is
/// still admitted after the first one started.
#[tokio::test(start_paused = true)]
async fn a_remote_skill_turn_refunds_its_skill_reservation_once_the_generation_starts() {
    use aiden_chat_orchestration::generation::remote_start::RemoteGenerationStart;
    use aiden_chat_orchestration::generation::start::{ChatGenerationStartParams, start_generation_and_maybe_title};
    use aiden_chat_orchestration::{ChatTurnAdmission, ChatTurnAdmissionOptions, PreparedSkillInvocation};

    let mut rig = rig(vec![text("First."), text("Second.")], Vec::new());
    let admission = ChatTurnAdmission::new(ChatTurnAdmissionOptions {
        max_prepared_turns: 1.0,
        ..ChatTurnAdmissionOptions::default()
    });
    for (chat, stream) in [("chat-a", "stream-a"), ("chat-b", "stream-b")] {
        let lease = admission.try_begin(chat, "turn-1", "device-doc", false).expect("lease");
        lease.reserve_skill_preparation().expect("a skill slot is free");
        lease
            .prepare_skill_invocation(PreparedSkillInvocation {
                formatted_prompt: "SKILL: follow the checklist\n\nRun it".to_owned(),
                provenance: aiden_shared::skill_provenance::SkillProvenanceV1 {
                    name: "Checklist".to_owned(),
                    source: "configured",
                },
                workspace_id: "default".to_owned(),
                user_message_id: "msg-1".to_owned(),
            })
            .expect("prepared");
        lease.settle_async_work(false).expect("settled");
        let deps = RemoteGenerationStart::new(
            admission.clone(),
            lease,
            rig.commands.clone(),
            owner("remote:device"),
            StartTurnParams {
                chat_id: chat.to_owned(),
                provider_id: "faux".to_owned(),
                model: "faux".to_owned(),
                thinking_level: None,
                content: JsString::from("SKILL: follow the checklist\n\nRun it"),
                attachments: Vec::new(),
                turn_id: Some("turn-1".to_owned()),
                visible_message_id: None,
                extra: Object::new(),
            },
            chat.to_owned(),
            "turn-1".to_owned(),
            "device-doc".to_owned(),
        );
        let params = ChatGenerationStartParams {
            chat_id: chat.to_owned(),
            workspace_id: "default".to_owned(),
            provider_id: "faux".to_owned(),
            model: "faux".to_owned(),
        };
        assert!(start_generation_and_maybe_title(&deps, stream, &params).await, "{chat} starts");
        rig.until_end().await;
    }
}

/// A tool that always fails, and a model that keeps calling it while it is declared (four times
/// at most, then it answers).
fn failing_tool_rig() -> (Rig, Arc<Mutex<Vec<Object>>>) {
    let tool = Arc::new(FakeTool::new(
        "broken",
        Arc::new(|_| {
            Ok(aiden_agent_core::AgentToolResult {
                content: vec![aiden_pi_ai::Content::text("broken")],
                is_error: Some(true),
                ..aiden_agent_core::AgentToolResult::default()
            })
        }),
    ));
    let calls = tool.calls();
    let step = |request: usize| {
        FauxStep::Build(Box::new(move |messages: &[aiden_pi_ai::Message]| {
            if request > 4 || aiden_pi_ai::transcript::current_tools(messages).is_empty() {
                text_reply(aiden_agent_runtime::tool_loop_guard::ATTENDED_TOOL_FAILURE_RECOVERY_REPLY)
            } else {
                tool_reply(&[(&format!("call-{request}"), "broken", json!({}))])
            }
        }))
    };
    (rig((1..=5).map(step).collect(), vec![tool]), calls)
}

impl Rig {
    async fn start_with_extra(&self, stream_id: &str, chat_id: &str, text: &str, extra: Object) {
        let (tx, rx) = oneshot::channel();
        let params = StartTurnParams {
            chat_id: chat_id.to_owned(),
            provider_id: "faux".to_owned(),
            model: "faux".to_owned(),
            thinking_level: None,
            content: JsString::from(text),
            attachments: Vec::new(),
            turn_id: None,
            visible_message_id: None,
            extra,
        };
        assert!(self.commands.send(AgentCommand::StartTurn {
            stream_id: stream_id.to_owned(),
            owner: owner("doc-1"),
            params: Box::new(params),
            reply: Box::new(move |result| {
                tx.send(result).ok();
            }),
        }));
        rx.await.unwrap().unwrap();
    }
}

/// `llm-client.ts`: an attended Aiden-mode turn (`mode: "assistant"`) runs the tool-loop guard in
/// `prepareNextTurnWithContext`; two identical failures remove every tool for one text-only reply.
#[tokio::test(start_paused = true)]
async fn an_attended_aiden_mode_turn_stops_repeated_tool_failures_with_one_text_only_reply() {
    let (mut rig, calls) = failing_tool_rig();
    let mut extra = Object::new();
    extra.insert("mode", Value::from("assistant"));
    rig.start_with_extra("s1", "chat-1", "Do the thing", extra).await;
    let (_, end) = rig.until_end().await;
    assert_eq!(content(&end), aiden_agent_runtime::tool_loop_guard::ATTENDED_TOOL_FAILURE_RECOVERY_REPLY);
    assert_eq!(calls.lock().unwrap().len(), 2);
    let requests = rig.model.requests();
    assert_eq!(requests.len(), 3);
    assert!(aiden_pi_ai::transcript::current_tools(&requests[2]).is_empty());
    assert!(format!("{:?}", requests[2]).contains("Tool recovery reached its failure or permission limit"));
}

/// Without the attended Aiden mode the guard stays off and the declared tools stay put.
#[tokio::test(start_paused = true)]
async fn a_workspace_turn_keeps_its_tools_after_repeated_tool_failures() {
    let (mut rig, calls) = failing_tool_rig();
    rig.start_with_extra("s1", "chat-1", "Do the thing", Object::new()).await;
    let (_, end) = rig.until_end().await;
    assert_eq!(content(&end), aiden_agent_runtime::tool_loop_guard::ATTENDED_TOOL_FAILURE_RECOVERY_REPLY);
    assert_eq!(calls.lock().unwrap().len(), 4);
    assert_eq!(rig.model.requests().len(), 5);
    let requests = rig.model.requests();
    assert!(!aiden_pi_ai::transcript::current_tools(&requests[2]).is_empty());
    assert!(!format!("{:?}", requests[2]).contains("Tool recovery reached its failure or permission limit"));
}

/// `main/services/chat-frozen-state.ts` through the real service: a memory write mid-chat must not
/// rewrite the head. The second turn's system prompt is byte-identical to the first's, the fact
/// arrives as an `aiden-state-update` message right after the next prompt, and the journal holds
/// one head (journaled with the first prompt) and one update.
struct MutableFacts(Arc<Mutex<Vec<MemoryFact>>>);
impl MemoryFactsPort for MutableFacts {
    fn facts(&self, _scope: &MemoryScope) -> Result<Vec<MemoryFact>, PortError> {
        Ok(self.0.lock().unwrap().clone())
    }
}

struct HeadPrompt(Arc<dyn MemoryFactsPort>);
impl PromptSource for HeadPrompt {
    fn system_prompt(&self, _chat_id: &str, _model: &Model) -> String {
        "Base prompt.".to_owned()
    }

    /// The live-state prompt (`assembleChatPrompt`), for a journal that cannot plan a head.
    fn assemble_prompt_with_memory(
        &self,
        _chat_id: &str,
        _model: &Model,
        memory: Option<&dyn MemoryFactsPort>,
    ) -> (String, Option<Object>) {
        let scope = MemoryScope::Workspace("ws-frozen".to_owned());
        let facts = memory.and_then(|port| port.facts(&scope).ok()).unwrap_or_default();
        let block = aiden_chat_orchestration::prompt::format_always_on_memory(&scope, &facts);
        (format!("Base prompt.\n\n{block}").trim_end().to_owned(), None)
    }

    fn plan_chat_turn_head(
        &self,
        _chat_id: &str,
        _model: &Model,
        _memory: Option<&dyn MemoryFactsPort>,
        branch: &[aiden_agent_runtime::SessionEntry],
        prompt: bool,
    ) -> Option<aiden_chat_orchestration::prompt::PromptHeadPlan> {
        aiden_chat_orchestration::prompt::plan_workspace_prompt_head(
            aiden_chat_orchestration::prompt::WorkspaceHeadTurn {
                folder_path: Some("/workspace".to_owned()),
                branch: None,
                permission: aiden_chat_orchestration::prompt::ChatSystemPromptPermission::Ask,
                skill_snapshot: None,
                no_workspace: false,
                tools: Vec::new(),
                memory: Some((Arc::clone(&self.0), MemoryScope::Workspace("ws-frozen".to_owned()))),
                extra_extensions: Vec::new(),
                model_options: None,
                allow_on_demand_tools: false,
                journal: branch,
                journaled: true,
                prompt,
            },
        )
        .ok()
    }
}

struct OneSession(Arc<MemorySession>);
impl SessionFactory for OneSession {
    fn open(&self, _chat_id: &str) -> Result<Arc<dyn SessionPort>, String> {
        Ok(self.0.clone())
    }
}

fn system_text(message: &aiden_pi_ai::Message) -> String {
    match message {
        aiden_pi_ai::Message::System(system) => system.content.text(""),
        other => panic!("expected the head SystemMessage, got {other:?}"),
    }
}

fn message_text(message: &aiden_pi_ai::Message) -> String {
    match message {
        aiden_pi_ai::Message::User(user) => user.content.text(""),
        other => format!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_memory_write_mid_chat_leaves_the_head_bytes_and_arrives_as_a_state_update() {
    let facts = Arc::new(Mutex::new(Vec::new()));
    let memory: Arc<dyn MemoryFactsPort> = Arc::new(MutableFacts(Arc::clone(&facts)));
    let session = memory_session("frozen-head");
    let model = FauxModel::new(vec![text("Noted."), text("Done.")]);
    let (tx, mut events) = mpsc::unbounded_channel();
    let data = tempfile::tempdir().unwrap();
    let service = GenerationService::new(ServiceDeps {
        runtime: Arc::new(model.clone()),
        models: Arc::new(Models(model.model())),
        tools: Arc::new(Tools(Vec::new())),
        prompts: Arc::new(HeadPrompt(Arc::clone(&memory))),
        approvals: Arc::new(AllowAllTools),
        rules: Some(Arc::new(open_rule_book(data.path(), clock(), ids()))),
        limits: Arc::new(FakeLimits::default()),
        usage: None,
        spending: None,
        sessions: Arc::new(OneSession(Arc::clone(&session))),
        sink: Arc::new(Sink(tx)),
        provider_retry: ProviderRetry::default(),
        show_local_model_reasoning: None,
        clock: clock(),
        ids: ids(),
    })
    .with_memory_facts(Arc::clone(&memory));
    let commands = service.start();

    async fn start_turn(commands: &CommandSender, stream_id: &str, text: &str) {
        let (rtx, rrx) = oneshot::channel();
        assert!(commands.send(AgentCommand::StartTurn {
            stream_id: stream_id.to_owned(),
            owner: owner("doc-1"),
            params: Box::new(StartTurnParams {
                chat_id: "chat-frozen".to_owned(),
                provider_id: "faux".to_owned(),
                model: "faux".to_owned(),
                thinking_level: None,
                content: JsString::from(text),
                attachments: Vec::new(),
                turn_id: None,
                visible_message_id: None,
                extra: Object::new(),
            }),
            reply: Box::new(move |res| {
                rtx.send(res).ok();
            }),
        }));
        rrx.await.unwrap().unwrap();
    }

    start_turn(&commands, "s-frozen-1", "remember the release branch").await;
    // The first turn's completion before any memory fact exists.
    while let Some(event) = events.recv().await {
        if event.is_terminal() {
            break;
        }
    }
    // The desktop host saves the visible assistant and commits the turn's envelope.
    assert!(service.commit_visible_turn("s-frozen-1", "visible-frozen-1", false));
    // The person approves a fact mid-chat (the tool's write reaches the store the prompt reads).
    facts.lock().unwrap().push(MemoryFact {
        id: "f1".to_owned(),
        text: JsString::from("The release branch is stable."),
        updated_at: 1.0,
    });

    start_turn(&commands, "s-frozen-2", "now continue").await;
    while let Some(event) = events.recv().await {
        if event.is_terminal() {
            break;
        }
    }
    assert!(service.commit_visible_turn("s-frozen-2", "visible-frozen-2", false));

    let requests = model.requests();
    assert_eq!(requests.len(), 2, "one request per turn");
    let head = system_text(&requests[0][0]);
    assert_eq!(head, system_text(&requests[1][0]), "a memory write must not rewrite the head");
    assert!(!head.contains("The release branch is stable."), "the first head never stated the fact");
    assert!(
        !aiden_json::to_string(&aiden_json::to_value(&requests[0]).unwrap()).contains("<state_update>"),
        "the first turn records a head and sends no update"
    );

    // The fact arrives as the update right after the second prompt, never inside system.
    let update = requests[1]
        .iter()
        .skip_while(|message| !message_text(message).contains("now continue"))
        .skip(1)
        .map(message_text)
        .find(|text| text.contains("<state_update>"))
        .expect("a state update after the second prompt");
    assert!(update.contains("Added facts:"), "{update}");
    assert!(update.contains("- [memory:f1] The release branch is stable."), "{update}");

    // The journal: one head (with the first prompt) and one update, matching TS's shapes.
    let branch = session.branch().await.unwrap();
    let early: Vec<&aiden_agent_runtime::SessionEntry> = branch
        .iter()
        .filter(|entry| {
            matches!(&entry.kind,
            aiden_agent_runtime::EntryKind::Custom { custom_type, .. } if custom_type == "aiden.chat-head-state.v1")
        })
        .collect();
    assert_eq!(early.len(), 1, "a frozen head is journaled once, not every turn");
    let state = match &early[0].kind {
        aiden_agent_runtime::EntryKind::Custom { data, .. } => data.clone(),
        _ => unreachable!("filtered to the head entry"),
    };
    assert!(
        state.get("state").and_then(|state| state.get("memory")).and_then(Value::as_array).is_some_and(Vec::is_empty),
        "the head records the empty always-on block: {state:?}"
    );
    let updates: Vec<String> = branch
        .iter()
        .filter_map(|entry| match &entry.kind {
            aiden_agent_runtime::EntryKind::Message { message: aiden_agent_core::AgentMessage::Custom(custom) }
                if custom.custom_type == "aiden-state-update" =>
            {
                Some(custom.content.text("\n"))
            }
            _ => None,
        })
        .collect();
    assert_eq!(updates.len(), 1, "the update is journaled once");
    assert!(updates[0].contains("Added facts:"), "{}", updates[0]);
    assert!(updates[0].contains("- [memory:f1] The release branch is stable."), "{}", updates[0]);
}

/// A journal whose branch lives behind async I/O: it answers `branch()` but not `branch_blocking`.
struct AsyncOnlySession(Arc<MemorySession>);

#[async_trait::async_trait]
impl SessionPort for AsyncOnlySession {
    fn session_id(&self) -> String {
        self.0.session_id()
    }
    async fn append_message(&self, message: &aiden_agent_core::AgentMessage) -> Result<String, SessionError> {
        self.0.append_message(message).await
    }
    async fn append_compaction(&self, compaction: CompactionAppend) -> Result<String, SessionError> {
        self.0.append_compaction(compaction).await
    }
    async fn append_branch_summary(&self, from_id: &str, summary: &str) -> Result<String, SessionError> {
        self.0.append_branch_summary(from_id, summary).await
    }
    async fn append_custom_entry(&self, custom_type: &str, data: Value) -> Result<String, SessionError> {
        self.0.append_custom_entry(custom_type, data).await
    }
    async fn build_context(&self) -> Result<aiden_agent_runtime::SessionContext, SessionError> {
        self.0.build_context().await
    }
    async fn branch(&self) -> Result<Vec<aiden_agent_runtime::SessionEntry>, SessionError> {
        self.0.branch().await
    }
    async fn entries(&self) -> Result<Vec<aiden_agent_runtime::SessionEntry>, SessionError> {
        self.0.entries().await
    }
    async fn leaf_id(&self) -> Result<Option<String>, SessionError> {
        self.0.leaf_id().await
    }
    async fn move_to(&self, id: Option<&str>) -> Result<(), SessionError> {
        self.0.move_to(id).await
    }
}

struct AsyncOnlySessions(Arc<AsyncOnlySession>);
impl SessionFactory for AsyncOnlySessions {
    fn open(&self, _chat_id: &str) -> Result<Arc<dyn SessionPort>, String> {
        Ok(self.0.clone())
    }
}

/// A host whose journal cannot answer `SessionPort::branch_blocking` keeps today's behaviour: the
/// prompt states the live state (a memory write changes it) and no head or update is journaled.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_journal_that_cannot_answer_synchronously_keeps_the_live_state_prompt() {
    let facts = Arc::new(Mutex::new(Vec::new()));
    let memory: Arc<dyn MemoryFactsPort> = Arc::new(MutableFacts(Arc::clone(&facts)));
    let inner = memory_session("async-only-head");
    let session = Arc::new(AsyncOnlySession(Arc::clone(&inner)));
    let model = FauxModel::new(vec![text("Noted."), text("Done.")]);
    let (tx, mut events) = mpsc::unbounded_channel();
    let data = tempfile::tempdir().unwrap();
    let service = GenerationService::new(ServiceDeps {
        runtime: Arc::new(model.clone()),
        models: Arc::new(Models(model.model())),
        tools: Arc::new(Tools(Vec::new())),
        prompts: Arc::new(HeadPrompt(Arc::clone(&memory))),
        approvals: Arc::new(AllowAllTools),
        rules: Some(Arc::new(open_rule_book(data.path(), clock(), ids()))),
        limits: Arc::new(FakeLimits::default()),
        usage: None,
        spending: None,
        sessions: Arc::new(AsyncOnlySessions(session)),
        sink: Arc::new(Sink(tx)),
        provider_retry: ProviderRetry::default(),
        show_local_model_reasoning: None,
        clock: clock(),
        ids: ids(),
    })
    .with_memory_facts(Arc::clone(&memory));
    let commands = service.start();

    async fn start_turn(commands: &CommandSender, stream_id: &str, text: &str) {
        let (rtx, rrx) = oneshot::channel();
        assert!(commands.send(AgentCommand::StartTurn {
            stream_id: stream_id.to_owned(),
            owner: owner("doc-1"),
            params: Box::new(StartTurnParams {
                chat_id: "chat-async-only".to_owned(),
                provider_id: "faux".to_owned(),
                model: "faux".to_owned(),
                thinking_level: None,
                content: JsString::from(text),
                attachments: Vec::new(),
                turn_id: None,
                visible_message_id: None,
                extra: Object::new(),
            }),
            reply: Box::new(move |res| {
                rtx.send(res).ok();
            }),
        }));
        rrx.await.unwrap().unwrap();
    }

    start_turn(&commands, "s-async-1", "remember the release branch").await;
    while let Some(event) = events.recv().await {
        if event.is_terminal() {
            break;
        }
    }
    assert!(service.commit_visible_turn("s-async-1", "visible-async-1", false));
    facts.lock().unwrap().push(MemoryFact {
        id: "f1".to_owned(),
        text: JsString::from("The release branch is stable."),
        updated_at: 1.0,
    });
    start_turn(&commands, "s-async-2", "now continue").await;
    while let Some(event) = events.recv().await {
        if event.is_terminal() {
            break;
        }
    }

    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    assert_ne!(system_text(&requests[0][0]), system_text(&requests[1][0]), "the live state changed");
    assert!(system_text(&requests[1][0]).contains("The release branch is stable."));
    let branch = inner.branch().await.unwrap();
    assert!(
        !branch.iter().any(|entry| matches!(&entry.kind,
            aiden_agent_runtime::EntryKind::Custom { custom_type, .. } if custom_type == "aiden.chat-head-state.v1")),
        "no head is journaled for a journal that cannot answer synchronously"
    );
    assert!(
        !aiden_json::to_string(&aiden_json::to_value(&requests[1]).unwrap()).contains("<state_update>"),
        "without a journaled head there is nothing to update"
    );
}

struct LocalModels(Model);
impl ModelCatalog for LocalModels {
    fn resolve(&self, _provider_id: &str, _model: &str) -> Option<(Model, Deployment)> {
        Some((self.0.clone(), Deployment::Local))
    }
}

/// `llm-client.ts` reads `showLocalModelReasoning` from settings at each turn, so switching
/// the composer's reasoning visibility applies to the next local turn without a restart.
#[tokio::test(start_paused = true)]
async fn a_local_turn_reads_reasoning_visibility_when_it_starts() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let thinking = |answer: &str| {
        let mut message = text_reply(answer);
        message.content.insert(0, aiden_pi_ai::faux::faux_thinking("Weighing it."));
        FauxStep::Reply(message)
    };
    let model = FauxModel::new(vec![thinking("One."), thinking("Two.")]);
    let (tx, mut events) = mpsc::unbounded_channel();
    let data = tempfile::tempdir().unwrap();
    let visible = Arc::new(AtomicBool::new(false));
    let probe = visible.clone();
    let service = GenerationService::new(ServiceDeps {
        runtime: Arc::new(model.clone()),
        models: Arc::new(LocalModels(model.model())),
        tools: Arc::new(Tools(Vec::new())),
        prompts: Arc::new(Prompt),
        approvals: Arc::new(AskForCommands),
        rules: Some(Arc::new(open_rule_book(data.path(), clock(), ids()))),
        limits: Arc::new(FakeLimits::default()),
        usage: None,
        spending: None,
        sessions: Arc::new(Sessions::default()),
        sink: Arc::new(Sink(tx)),
        provider_retry: ProviderRetry::default(),
        show_local_model_reasoning: Some(true),
        clock: clock(),
        ids: ids(),
    })
    .with_show_local_model_reasoning(Arc::new(move || Some(probe.load(Ordering::SeqCst))));
    let rig = Rig {
        model,
        commands: service.start(),
        service,
        events: mpsc::unbounded_channel().1,
        limits: Arc::default(),
        _data: data,
    };
    let mut turn = async |stream: &str, text: &str| {
        rig.start(stream, "chat-1", text).await.unwrap();
        let mut seen = Vec::new();
        loop {
            let body = events.recv().await.unwrap().body;
            let done = matches!(body, GenerationEventBody::Done(_) | GenerationEventBody::Error { .. });
            seen.push(body);
            if done {
                return seen;
            }
        }
    };
    let reasoned =
        |seen: &[GenerationEventBody]| seen.iter().any(|b| matches!(b, GenerationEventBody::ReasoningDelta { .. }));

    assert!(!reasoned(&turn("s1", "first").await), "hidden while the setting is off");
    visible.store(true, Ordering::SeqCst);
    assert!(reasoned(&turn("s2", "second").await), "the next turn reads the setting again");
}

/// `interruptedStarts`: a lead whose `child_chats` start Aiden quit in the middle of.
struct InterruptedStarts;
impl ApprovalPolicy for InterruptedStarts {
    fn review(&self, _chat_id: &str, _tool_name: &str, _args: &Object) -> ApprovalNeed {
        ApprovalNeed::Allow
    }

    fn interrupted_child_chat_starts(&self, lead_chat_id: &str, call_keys: &[String]) -> Option<String> {
        (lead_chat_id == "chat-resume" && call_keys == ["call-start"]).then(|| {
            "Your child_chats start call \"call-start\" had already started \"Run tests\" (chat_id child-1). \
             Do not start these again: use child_chats list or wait to follow them."
                .to_owned()
        })
    }
}

/// `listEffectsNeedingRecoveryByChat` + `recordPiEffectRecoveryBoundary(promptJournal, effects,
/// interruptedStarts)` (`llm-client.ts`): the turn after Aiden quit mid-`child_chats` start
/// journals one no-repeat boundary naming the chats that start already made, before the model
/// reads the turn, and the effect is marked recovered so the next turn adds nothing.
#[tokio::test(start_paused = true)]
async fn a_resumed_lead_reads_the_chats_its_interrupted_start_already_made() {
    use aiden_agent_runtime::effects::{EffectState, Lane, PrepareEffect, Replay, StartOperation, terminal_digest};
    let data = tempfile::tempdir().unwrap();
    let effects = Arc::new(EffectStore::open(data.path(), clock()));
    effects.initialize().unwrap();
    let operation = StartOperation {
        operation_id: "op-start".to_owned(),
        run_id: "run-start".to_owned(),
        session_id: "session-chat-resume".to_owned(),
        chat_id: "chat-resume".to_owned(),
        lane: Lane::Foreground,
        contribution_revision: 0,
    };
    effects.start_operation(&operation).unwrap();
    let start = PrepareEffect {
        operation: operation.clone(),
        effect_id: "effect-start".to_owned(),
        turn_id: "turn-start".to_owned(),
        tool_call_id: "call-start".to_owned(),
        tool_name: "child_chats".to_owned(),
        replay: Replay::Never,
        arguments: json!({ "action": "start" }),
    };
    effects.prepare_effect(&start).unwrap();
    let effect_owner = aiden_agent_runtime::effects::EffectOwner {
        effect_id: "effect-start".to_owned(),
        operation_id: "op-start".to_owned(),
        run_id: "run-start".to_owned(),
        chat_id: "chat-resume".to_owned(),
    };
    effects.mark_dispatch_started(&effect_owner).unwrap();
    effects.finish_effect(&effect_owner, EffectState::Interrupted, &terminal_digest("quit")).unwrap();
    assert_eq!(effects.effects_needing_recovery("chat-resume").unwrap().len(), 1);

    let model = FauxModel::new(vec![text("Following the started chat.")]);
    let (tx, mut events) = mpsc::unbounded_channel();
    let service = GenerationService::new(ServiceDeps {
        runtime: Arc::new(model.clone()),
        models: Arc::new(Models(model.model())),
        tools: Arc::new(Tools(Vec::new())),
        prompts: Arc::new(Prompt),
        approvals: Arc::new(InterruptedStarts),
        rules: Some(Arc::new(open_rule_book(data.path(), clock(), ids()))),
        limits: Arc::new(FakeLimits::default()),
        usage: None,
        spending: None,
        sessions: Arc::new(Sessions::default()),
        sink: Arc::new(Sink(tx)),
        provider_retry: ProviderRetry::default(),
        show_local_model_reasoning: None,
        clock: clock(),
        ids: ids(),
    })
    .with_effect_store(effects.clone());
    let commands = service.start();
    let (rtx, rrx) = oneshot::channel();
    commands.send(AgentCommand::StartTurn {
        stream_id: "s-resume".to_owned(),
        owner: owner("doc-1"),
        params: Box::new(StartTurnParams {
            chat_id: "chat-resume".to_owned(),
            provider_id: "faux".to_owned(),
            model: "faux".to_owned(),
            thinking_level: None,
            content: JsString::from("Resume"),
            attachments: Vec::new(),
            turn_id: None,
            visible_message_id: None,
            extra: Object::new(),
        }),
        reply: Box::new(move |res| {
            rtx.send(res).ok();
        }),
    });
    rrx.await.unwrap().unwrap();
    while let Some(ev) = events.recv().await {
        if ev.is_terminal() {
            break;
        }
    }

    let requests = model.requests();
    let first = aiden_json::to_string(&Value::Array(
        requests[0].iter().map(|message| Value::from(llm_text(message))).collect(),
    ));
    assert!(first.contains("Aiden recovery boundary"), "{first}");
    assert!(first.contains("Tools involved: child_chats."), "{first}");
    assert!(first.contains("had already started \\\"Run tests\\\" (chat_id child-1)"), "{first}");
    assert!(effects.effects_needing_recovery("chat-resume").unwrap().is_empty(), "the boundary is recorded once");
}

/// A chat whose prompt states an approved memory fact, with the store read behind
/// `PromptSource::approved_memory_facts` (TS llm-client `approvedChatMemoryFacts`).
struct FactStatingPrompt {
    approved: Arc<Mutex<Vec<String>>>,
    hooked: bool,
}

const APPROVED_FACT: &str = "- [memory:fact-1] Prefers tabs over spaces.";

impl PromptSource for FactStatingPrompt {
    fn system_prompt(&self, _chat_id: &str, _model: &Model) -> String {
        format!("You are Aiden.\n\n{APPROVED_FACT}")
    }

    fn approved_memory_facts(
        &self,
        _chat_id: &str,
    ) -> Option<aiden_agent_runtime::side_call_prefix::ApprovedMemoryFacts> {
        if !self.hooked {
            return None;
        }
        let approved = Arc::clone(&self.approved);
        Some(Arc::new(move || {
            let lines = approved.lock().unwrap().clone();
            Box::pin(async move { Ok(lines) })
        }))
    }
}

/// Runs one turn of `chat_id` on a model with a documented prompt-cache lifetime.
async fn run_fact_stating_turn(chat_id: &str, prompt: FactStatingPrompt) {
    let model = Model {
        id: "claude-sonnet-4-6".to_owned(),
        provider: "anthropic".to_owned(),
        api: "anthropic-messages".to_owned(),
        ..aiden_pi_ai::faux::faux_model()
    };
    assert!(
        aiden_agent_runtime::side_call_prefix::model_prompt_cache_ttl_ms(&model, None) > 0.0,
        "the model's prompt cache has a documented lifetime"
    );
    let faux = FauxModel::with_model(model.clone(), vec![text("Noted.")]);
    let (tx, mut events) = mpsc::unbounded_channel();
    let data = tempfile::tempdir().unwrap();
    let service = GenerationService::new(ServiceDeps {
        runtime: Arc::new(faux.clone()),
        models: Arc::new(Models(model)),
        tools: Arc::new(Tools(Vec::new())),
        prompts: Arc::new(prompt),
        approvals: Arc::new(AllowAllTools),
        rules: Some(Arc::new(open_rule_book(data.path(), clock(), ids()))),
        limits: Arc::new(FakeLimits::default()),
        usage: None,
        spending: None,
        sessions: Arc::new(Sessions::default()),
        sink: Arc::new(Sink(tx)),
        provider_retry: ProviderRetry::default(),
        show_local_model_reasoning: None,
        clock: clock(),
        ids: ids(),
    });
    let commands = service.start();
    let (rtx, rrx) = oneshot::channel();
    commands.send(AgentCommand::StartTurn {
        stream_id: format!("s-{chat_id}"),
        owner: owner("doc-1"),
        params: Box::new(StartTurnParams {
            chat_id: chat_id.to_owned(),
            provider_id: "anthropic".to_owned(),
            model: "claude-sonnet-4-6".to_owned(),
            thinking_level: None,
            content: JsString::from("Indent this file."),
            attachments: Vec::new(),
            turn_id: None,
            visible_message_id: None,
            extra: Object::new(),
        }),
        reply: Box::new(move |res| {
            rtx.send(res).ok();
        }),
    });
    rrx.await.unwrap().unwrap();
    while let Some(ev) = events.recv().await {
        if ev.is_terminal() {
            break;
        }
    }
    let requests = faux.requests();
    let head = aiden_json::to_string(&aiden_json::to_value(&requests[0][0]).unwrap());
    assert!(head.contains("Prefers tabs over spaces."), "the chat's request states the fact: {head}");
}

/// The chat ledger reads the memory store behind the chat's request: while the fact it states is
/// approved, a side call (btw, the advisor, a cached fork) may continue that request; once the
/// fact is removed, none does. Without the hook a fact-stating request is never handed out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_request_stating_an_approved_memory_fact_stays_continuable_until_the_fact_is_removed() {
    let ledger = aiden_agent_runtime::side_call_prefix::chat_side_call_prefixes();
    let approved = Arc::new(Mutex::new(vec![APPROVED_FACT.to_owned()]));
    run_fact_stating_turn("chat-approved-fact", FactStatingPrompt { approved: Arc::clone(&approved), hooked: true })
        .await;
    let prefix = ledger.latest("chat-approved-fact").await;
    assert!(prefix.is_some(), "the approved fact keeps the chat's request continuable");
    assert!(prefix.unwrap().approved_memory_facts.is_some(), "the prefix carries the store read");

    approved.lock().unwrap().clear();
    assert!(ledger.latest("chat-approved-fact").await.is_none(), "a removed fact is never replayed");

    run_fact_stating_turn("chat-unhooked-fact", FactStatingPrompt { approved, hooked: false }).await;
    assert!(
        ledger.latest("chat-unhooked-fact").await.is_none(),
        "without the store read, a fact-stating request is never handed out"
    );
}

/// What one compaction left in the journal: the engine that wrote it and how many messages it kept.
fn checkpoints(entries: &[aiden_agent_runtime::session::SessionEntry]) -> Vec<(Option<String>, usize)> {
    entries
        .iter()
        .filter_map(|entry| match &entry.kind {
            aiden_agent_runtime::session::EntryKind::Compaction { retained_tail, details, .. } => Some((
                details.as_ref().and_then(|d| d.get("engine")).and_then(Value::as_str).map(str::to_owned),
                retained_tail.len(),
            )),
            _ => None,
        })
        .collect()
}

/// A chat of eight ~250-token messages on a model with `window`, whose saved app settings a test
/// can change between turns. Every reply reports 3 500 input tokens.
struct CompactionRig {
    model: FauxModel,
    session: Arc<MemorySession>,
    settings: Arc<Mutex<Value>>,
    commands: CommandSender,
    events: mpsc::UnboundedReceiver<GenerationEvent>,
    _data: tempfile::TempDir,
}

impl CompactionRig {
    async fn new(window: f64, settings: Value) -> Self {
        let answer = |text: &str| {
            let mut answer = text_reply(text);
            answer.usage.input = 3_500.0;
            answer.usage.total_tokens = 3_500.0;
            FauxStep::Reply(answer)
        };
        let model = FauxModel::with_model(
            aiden_agent_testkit::model_with_window(window),
            vec![answer("One."), answer("Two."), answer("Three.")],
        );
        model.set_summaries((0..6).map(|_| reply(&structured_summary("checkpoint"), StopReason::Stop)).collect());
        let session = memory_session("chat-engine");
        for turn in 0..4 {
            let at = TEST_EPOCH_MS as f64 + f64::from(turn) * 10.0;
            let ask = format!("Step {turn}: check the parser. {}", "It drops the last row. ".repeat(44));
            let ask = aiden_agent_core::AgentMessage::user_text(ask, at);
            session.append_message(&ask).await.unwrap();
            let mut earlier = text_reply(&format!("Checked step {turn}. {}", "The loop ends early. ".repeat(47)));
            earlier.timestamp = at + 1.0;
            session.append_message(&aiden_agent_core::AgentMessage::Assistant(earlier)).await.unwrap();
        }
        let sessions = Arc::new(Sessions::default());
        sessions.0.lock().unwrap().insert("chat-engine".to_owned(), session.clone());
        let (tx, events) = mpsc::unbounded_channel();
        let data = tempfile::tempdir().unwrap();
        let settings = Arc::new(Mutex::new(settings));
        let saved = settings.clone();
        let service = GenerationService::new(ServiceDeps {
            runtime: Arc::new(model.clone()),
            models: Arc::new(Models(model.model())),
            tools: Arc::new(Tools(Vec::new())),
            prompts: Arc::new(Prompt),
            approvals: Arc::new(AllowAllTools),
            rules: Some(Arc::new(open_rule_book(data.path(), clock(), ids()))),
            limits: Arc::new(FakeLimits::default()),
            usage: None,
            spending: None,
            sessions,
            sink: Arc::new(Sink(tx)),
            provider_retry: ProviderRetry::default(),
            show_local_model_reasoning: None,
            clock: clock(),
            ids: ids(),
        })
        .with_compaction_preferences(Arc::new(move || {
            TurnCompactionPreferences::from_settings(saved.lock().unwrap().as_object().unwrap())
        }));
        Self { model, session, settings, commands: service.start(), events, _data: data }
    }

    fn save(&self, settings: Value) {
        *self.settings.lock().unwrap() = settings;
    }

    /// Runs a turn to its Done and returns every checkpoint the journal then holds.
    async fn turn(&mut self, stream: &str, provider_id: &str) -> Vec<(Option<String>, usize)> {
        let (rtx, rrx) = oneshot::channel();
        assert!(self.commands.send(AgentCommand::StartTurn {
            stream_id: stream.to_owned(),
            owner: owner("doc-1"),
            params: Box::new(StartTurnParams {
                chat_id: "chat-engine".to_owned(),
                provider_id: provider_id.to_owned(),
                model: "faux-1".to_owned(),
                thinking_level: None,
                content: JsString::from("next"),
                attachments: Vec::new(),
                turn_id: None,
                visible_message_id: None,
                extra: Object::new(),
            }),
            reply: Box::new(move |res| {
                rtx.send(res).ok();
            }),
        }));
        rrx.await.unwrap().unwrap();
        loop {
            match self.events.recv().await.unwrap().body {
                GenerationEventBody::Done(_) => break,
                failed @ GenerationEventBody::Error { .. } => panic!("the turn failed: {failed:?}"),
                _ => {}
            }
        }
        checkpoints(&self.session.entries().await.unwrap())
    }
}

/// `settings.compactionEngine: "vcc"` compiles the checkpoint locally: no summary request.
#[tokio::test(start_paused = true)]
async fn automatic_compaction_uses_the_saved_engine() {
    // A short kept tail leaves VCC enough history to shrink.
    let budgets = json!({ "faux/faux-1": { "keepRecentTokens": 300 } });
    let saved = json!({ "compactionModelOverrides": budgets.clone() });
    let mut llm = CompactionRig::new(4_000.0, saved).await;
    let written = llm.turn("s1", "faux").await;
    assert!(!written.is_empty(), "the turn passes the threshold");
    assert!(written.iter().all(|(engine, _)| engine.as_deref() != Some("vcc")), "{written:?}");
    assert!(!llm.model.completions().is_empty(), "the LLM engine asks the model for its summary");

    let saved = json!({ "compactionEngine": "vcc", "compactionModelOverrides": budgets });
    let mut vcc = CompactionRig::new(4_000.0, saved).await;
    let written = vcc.turn("s1", "faux").await;
    assert!(!written.is_empty(), "the turn passes the threshold");
    assert!(written.iter().all(|(engine, _)| engine.as_deref() == Some("vcc")), "{written:?}");
    assert!(vcc.model.completions().is_empty(), "VCC sends no summary request");
}

/// The reply's 3 500 tokens stay under an 8 000 window's default threshold (6 000). Reserving
/// 5 000 for this model moves it to 3 000, from the next turn on.
#[tokio::test(start_paused = true)]
async fn a_saved_reserve_moves_the_trigger_for_the_next_turn() {
    let mut rig = CompactionRig::new(8_000.0, json!({})).await;
    assert_eq!(rig.turn("s1", "faux").await, vec![], "the defaults leave this chat alone");
    let budget = json!({ "reserveTokens": 5_000, "keepRecentTokens": 1_500 });
    rig.save(json!({ "compactionModelOverrides": { "faux/other": budget.clone() } }));
    assert_eq!(rig.turn("s2", "faux").await, vec![], "another model's budget does not apply");
    rig.save(json!({ "compactionModelOverrides": { "faux/faux-1": budget } }));
    assert!(!rig.turn("s3", "faux").await.is_empty(), "the saved reserve applies without a restart");
}

#[tokio::test(start_paused = true)]
async fn a_saved_recent_budget_changes_how_much_stays_verbatim() {
    let mut kept = Vec::new();
    for keep in [300, 1_500] {
        let budget = json!({ "reserveTokens": 5_000, "keepRecentTokens": keep });
        let settings = json!({ "compactionModelOverrides": { "faux/faux-1": budget } });
        let mut rig = CompactionRig::new(8_000.0, settings).await;
        let written = rig.turn("s1", "faux").await;
        kept.push(written.first().expect("a checkpoint").1);
    }
    assert!(kept[0] < kept[1], "a larger recent budget keeps more messages: {kept:?}");
}

/// Hand-edited budgets that do not parse count as unconfigured, as in `getCompactionSettings()`.
#[tokio::test(start_paused = true)]
async fn unreadable_saved_preferences_run_the_turn_on_the_defaults() {
    let broken = json!({
        "compactionEngine": "zip",
        "compactionModelOverrides": { "faux/faux-1": { "reserveTokens": -1 } },
    });
    let mut roomy = CompactionRig::new(8_000.0, broken.clone()).await;
    assert_eq!(roomy.turn("s1", "faux").await, vec![]);
    let mut full = CompactionRig::new(4_000.0, broken).await;
    assert!(!full.turn("s1", "faux").await.is_empty());
    assert!(!full.model.completions().is_empty(), "an unknown engine is the LLM");
}

/// `enabled: piUpgradeCompactionEnabled && !harnessProvider`: an agent harness compacts itself.
#[tokio::test(start_paused = true)]
async fn an_agent_harness_turn_is_never_compacted() {
    let mut rig = CompactionRig::new(4_000.0, json!({ "compactionEngine": "vcc" })).await;
    assert_eq!(rig.turn("s1", "antigravity").await, vec![]);
}

/// `durability.compactionReserveTokens` (llm-client.ts): a configured reserve override flows into
/// the runtime harness's preflight context projection, so compaction runs BEFORE the provider
/// request is sent rather than only after a reply's reported usage comes back.
#[tokio::test(start_paused = true)]
async fn a_saved_reserve_triggers_preflight_compaction_before_the_provider_request() {
    // History is ~2 040 tokens on a 10 000-token window (default preflight input budget is 6 976).
    // Give the reply tiny reported usage (100 tokens) so post-turn compaction never triggers on
    // usage alone — any checkpoint proves preflight projection saw the configured reserve.
    let make_rig = |settings: Value| async move {
        let mut answer = text_reply("Tiny.");
        answer.usage.input = 100.0;
        answer.usage.total_tokens = 100.0;
        let model =
            FauxModel::with_model(aiden_agent_testkit::model_with_window(10_000.0), vec![FauxStep::Reply(answer)]);
        model.set_summaries(vec![reply(&structured_summary("preflight-checkpoint"), StopReason::Stop)]);
        let session = memory_session("chat-engine");
        for turn in 0..4 {
            let at = TEST_EPOCH_MS as f64 + f64::from(turn) * 10.0;
            let ask = format!("Step {turn}: check the parser. {}", "It drops the last row. ".repeat(44));
            session.append_message(&aiden_agent_core::AgentMessage::user_text(ask, at)).await.unwrap();
            let mut earlier = text_reply(&format!("Checked step {turn}. {}", "The loop ends early. ".repeat(47)));
            earlier.timestamp = at + 1.0;
            session.append_message(&aiden_agent_core::AgentMessage::Assistant(earlier)).await.unwrap();
        }
        let sessions = Arc::new(Sessions::default());
        sessions.0.lock().unwrap().insert("chat-engine".to_owned(), session.clone());
        let (tx, events) = mpsc::unbounded_channel();
        let data = tempfile::tempdir().unwrap();
        let settings = Arc::new(Mutex::new(settings));
        let saved = settings.clone();
        let service = GenerationService::new(ServiceDeps {
            runtime: Arc::new(model.clone()),
            models: Arc::new(Models(model.model())),
            tools: Arc::new(Tools(Vec::new())),
            prompts: Arc::new(Prompt),
            approvals: Arc::new(AllowAllTools),
            rules: Some(Arc::new(open_rule_book(data.path(), clock(), ids()))),
            limits: Arc::new(FakeLimits::default()),
            usage: None,
            spending: None,
            sessions,
            sink: Arc::new(Sink(tx)),
            provider_retry: ProviderRetry::default(),
            show_local_model_reasoning: None,
            clock: clock(),
            ids: ids(),
        })
        .with_compaction_preferences(Arc::new(move || {
            TurnCompactionPreferences::from_settings(saved.lock().unwrap().as_object().unwrap())
        }));
        CompactionRig { model, session, settings, commands: service.start(), events, _data: data }
    };

    let mut default_rig = make_rig(json!({})).await;
    assert_eq!(default_rig.turn("s1", "faux").await, vec![], "default reserve leaves preflight alone");
    assert!(
        !default_rig.model.requests()[0].iter().any(|m| llm_text(m).contains("preflight-checkpoint")),
        "uncompacted history is sent under default reserve"
    );

    // reserveTokens=8 200 with keepRecentTokens=300 stays unclamped on LLM (input budget = 1 800),
    // below the ~2 040-token history, so preflight compacts before the first provider request.
    let budget = json!({ "reserveTokens": 8_200, "keepRecentTokens": 300 });
    let mut reserved_rig = make_rig(json!({ "compactionModelOverrides": { "faux/faux-1": budget } })).await;
    let written = reserved_rig.turn("s1", "faux").await;
    assert_eq!(written.len(), 1, "preflight wrote one checkpoint: {written:?}");
    let first_request = &reserved_rig.model.requests()[0];
    assert!(
        first_request.iter().any(|m| llm_text(m).contains("preflight-checkpoint")),
        "the first provider request already carries the preflight checkpoint"
    );
}
