//! Rust-only end to end runs of [`GenerationService`] over a scripted [`FauxModel`]: commands go
//! through the [`CommandSender`], events come back through the sink, and turns run over a real
//! journal, compaction coordinator and rule book. Covers an approval-gated tool (allow,
//! remembered grant, deny, wrong owner), provider retries with their exact waits, cut-off
//! continuation, and admission.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aiden_agent_core::AgentTool;
use aiden_agent_runtime::SessionPort;
use aiden_agent_runtime::session::MemorySession;
use aiden_agent_testkit::{
    FakeLimits, FakeTool, FauxModel, FauxStep, TEST_EPOCH_MS, clock, error_reply, ids, llm_text, memory_session, reply,
    text_reply, tool_reply,
};
use aiden_approvals::coordinator::{ApprovalOutcome as GateOutcome, tool_approval_block_reason};
use aiden_approvals::rules::{SCOPED_APPROVAL_OFFER, ToolApprovalRuleTarget, WorkspaceApprovalIdentity};
use aiden_chat_orchestration::projection::Deployment;
use aiden_chat_orchestration::{
    ApprovalAsk, ApprovalNeed, ApprovalPolicy, CommandSender, GenerationService, GenerationSink, ModelCatalog,
    PromptSource, ServiceDeps, SessionFactory, ToolCatalog, open_rule_book,
};
use aiden_compaction::ProviderRetry;
use aiden_generation_core::contracts::{
    AgentCommand, AgentCommandError, ApprovalDecision, ApprovalOutcome, GenerationEnd, GenerationEvent,
    GenerationEventBody, GenerationOwner, GenerationOwnerKind, LimitNotice, StartReceipt, StartTurnParams, StatusPhase,
    ToolPhase, UsageLimitWaitView, UsageOwner,
};
use aiden_json::{JsString, Object, Value, json};
use aiden_pi_ai::{Model, StopReason};
use aiden_shared::tool_approval_scope::ToolApprovalScope;
use tokio::sync::{mpsc, oneshot};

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

/// Asks for `run_command` with the scoped offer; every other tool runs.
struct AskForCommands;
impl ApprovalPolicy for AskForCommands {
    fn review(&self, _chat_id: &str, tool_name: &str, args: &Object) -> ApprovalNeed {
        if tool_name != "run_command" {
            return ApprovalNeed::Allow;
        }
        let command = args.get("command").and_then(Value::as_str).unwrap_or_default().to_owned();
        ApprovalNeed::Ask(Box::new(ApprovalAsk {
            summary: format!("Run {command}"),
            details: None,
            scopes: Some(SCOPED_APPROVAL_OFFER.to_vec()),
            rule_target: Some(rule_target(&command)),
        }))
    }
}

struct Rig {
    model: FauxModel,
    commands: CommandSender,
    events: mpsc::UnboundedReceiver<GenerationEvent>,
    limits: Arc<FakeLimits>,
    _data: tempfile::TempDir,
}

fn rig(steps: Vec<FauxStep>, tools: Vec<Arc<dyn AgentTool>>) -> Rig {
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
        usage: None,
        spending: None,
        sessions: Arc::new(Sessions::default()),
        sink: Arc::new(Sink(tx)),
        provider_retry: ProviderRetry::default(),
        show_local_model_reasoning: None,
        clock: clock(),
        ids: ids(),
    });
    Rig { model, commands: service.start(), events, limits, _data: data }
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
