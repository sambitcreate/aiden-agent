//! Rust-only end to end runs of the person's Aiden hooks on the shared turn path
//! ([`GenerationService::with_chat_hooks`], `llm-client.ts` `chatHooks`): a scripted
//! [`FauxModel`] drives real turns while a recording hook dispatcher answers each event, so these
//! check where every hook point fires in a real turn and what the model and the person see.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use aiden_agent_core::{AgentTool, SpecTool};
use aiden_agent_runtime::SessionPort;
use aiden_agent_runtime::session::MemorySession;
use aiden_agent_testkit::{
    FakeTool, FauxModel, FauxStep, clock, ids, llm_text, memory_session, text_reply, tool_reply,
};
use aiden_chat_orchestration::projection::Deployment;
use aiden_chat_orchestration::service::{ChatHooksRequest, TurnChatHooks};
use aiden_chat_orchestration::{
    ApprovalNeed, ApprovalPolicy, CommandSender, GenerationService, GenerationSink, ModelCatalog, PromptSource,
    ServiceDeps, SessionFactory, ToolCatalog, open_rule_book,
};
use aiden_compaction::ProviderRetry;
use aiden_generation_core::contracts::{
    AgentCommand, ApprovalDecision, GenerationEnd, GenerationEvent, GenerationEventBody, GenerationOwner,
    GenerationOwnerKind, StartTurnParams, StatusPhase, ToolPhase,
};
use aiden_hooks::{
    HookDispatchContext, HookDispatcher, HookEvent, HookOutcome, HookPayload, HookPermissionDecision, HookScope,
    WorkspaceChatHookOptions, WorkspaceChatHookTarget, WorkspaceChatHooks,
};
use aiden_json::{JsString, Object, Value, json};
use aiden_pi_ai::Model;
use aiden_shared::tool_approval_scope::ToolApprovalScope;
use aiden_tools::coding::{CodingToolsOptions, build_coding_tools};
use async_trait::async_trait;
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

/// Every tool runs without a card, so only the hooks decide.
struct AllowAll;
impl ApprovalPolicy for AllowAll {
    fn review(&self, _chat_id: &str, _tool_name: &str, _args: &Object) -> ApprovalNeed {
        ApprovalNeed::Allow
    }
}

/// The person's hooks: one scripted outcome per event (`Stop` answers once), every dispatch
/// recorded with its payload.
#[derive(Default)]
struct ScriptedHooks {
    outcomes: Mutex<BTreeMap<HookEvent, HookOutcome>>,
    seen: Mutex<Vec<(HookEvent, HookPayload, Vec<HookScope>)>>,
}

#[async_trait]
impl HookDispatcher for ScriptedHooks {
    async fn dispatch(
        &self,
        event: HookEvent,
        payload: HookPayload,
        context: HookDispatchContext,
    ) -> Result<HookOutcome, String> {
        self.seen.lock().unwrap().push((event, payload, context.scopes));
        let outcomes = self.outcomes.lock().unwrap();
        let mut outcome = outcomes.get(&event).cloned().unwrap_or_default();
        let stops = self.seen.lock().unwrap().iter().filter(|(e, _, _)| *e == HookEvent::Stop).count();
        if event == HookEvent::Stop && stops > 1 {
            // A Stop hook asks once; the next time the turn ends it lets it.
            outcome.continue_turn = None;
        }
        Ok(outcome)
    }

    fn has_hooks(&self, event: HookEvent, _scopes: &[HookScope], _tool_name: Option<&str>) -> bool {
        self.outcomes.lock().unwrap().contains_key(&event)
    }
}

impl ScriptedHooks {
    fn on(self: &Arc<Self>, event: HookEvent, outcome: HookOutcome) -> Arc<Self> {
        self.outcomes.lock().unwrap().insert(event, outcome);
        self.clone()
    }

    fn events(&self) -> Vec<HookEvent> {
        self.seen.lock().unwrap().iter().map(|(event, _, _)| *event).collect()
    }
}

struct Rig {
    model: FauxModel,
    commands: CommandSender,
    events: mpsc::UnboundedReceiver<GenerationEvent>,
    _data: tempfile::TempDir,
}

fn rig(steps: Vec<FauxStep>, tools: Vec<Arc<dyn AgentTool>>, hooks: Arc<ScriptedHooks>) -> Rig {
    let model = FauxModel::new(steps);
    let (tx, events) = mpsc::unbounded_channel();
    let data = tempfile::tempdir().unwrap();
    let dispatcher: Arc<dyn HookDispatcher> = hooks;
    let service = GenerationService::new(ServiceDeps {
        runtime: Arc::new(model.clone()),
        models: Arc::new(Models(model.model())),
        tools: Arc::new(Tools(tools)),
        prompts: Arc::new(Prompt),
        approvals: Arc::new(AllowAll),
        rules: Some(Arc::new(open_rule_book(data.path(), clock(), ids()))),
        limits: Arc::new(aiden_agent_testkit::FakeLimits::default()),
        usage: None,
        spending: None,
        sessions: Arc::new(Sessions::default()),
        sink: Arc::new(Sink(tx)),
        provider_retry: ProviderRetry::default(),
        show_local_model_reasoning: None,
        clock: clock(),
        ids: ids(),
    })
    .with_chat_hooks(Arc::new(move |request: &ChatHooksRequest<'_>| {
        let dispatcher = dispatcher.clone();
        let on_messages = request.on_messages.clone();
        Some(TurnChatHooks {
            hooks: WorkspaceChatHooks::new(
                WorkspaceChatHookTarget {
                    chat_id: request.chat_id.to_owned(),
                    workspace_root: Some("/work/repo".to_owned()),
                },
                "/Users/aiden",
                Arc::new(move || dispatcher.clone()),
                WorkspaceChatHookOptions { on_messages: Some(Arc::new(move |lines| on_messages(lines))) },
            ),
            tool_service: None,
        })
    }));
    Rig { model, commands: service.start(), events, _data: data }
}

fn owner() -> GenerationOwner {
    GenerationOwner { kind: GenerationOwnerKind::Renderer, id: "doc-1".to_owned() }
}

impl Rig {
    async fn start(&self, stream_id: &str, chat_id: &str, text: &str) {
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
            owner: owner(),
            params: Box::new(params),
            reply: Box::new(move |result| {
                tx.send(result).ok();
            }),
        }));
        rx.await.unwrap().unwrap();
    }

    async fn approve(&self, approval_id: &str, decision: ApprovalDecision) -> bool {
        let (tx, rx) = oneshot::channel();
        assert!(self.commands.send(AgentCommand::Approve {
            approval_id: approval_id.to_owned(),
            owner: owner(),
            decision,
            reply: Box::new(move |settled| {
                tx.send(settled).ok();
            }),
        }));
        rx.await.unwrap()
    }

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

    async fn until_settled(&mut self) -> Vec<GenerationEventBody> {
        self.until(|b| matches!(b, GenerationEventBody::Done(_) | GenerationEventBody::Error { .. })).await
    }
}

fn done(events: &[GenerationEventBody]) -> GenerationEnd {
    match events.last() {
        Some(GenerationEventBody::Done(end)) => end.clone(),
        other => panic!("expected Done, got {other:?}"),
    }
}

fn hook_messages(events: &[GenerationEventBody]) -> Vec<String> {
    events
        .iter()
        .filter_map(|body| match body {
            GenerationEventBody::Status { phase: StatusPhase::HookMessages, fields } => Some(fields),
            _ => None,
        })
        .flat_map(|fields| {
            fields
                .get("messages")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter_map(|line| line.as_str().map(str::to_owned))
        })
        .collect()
}

fn command_call(id: &str, command: &str) -> FauxStep {
    FauxStep::Reply(tool_reply(&[(id, "run_command", json!({ "command": command }))]))
}

fn outcome(edit: impl FnOnce(&mut HookOutcome)) -> HookOutcome {
    let mut outcome = HookOutcome { ran_hooks: vec!["lint".to_owned()], ..HookOutcome::default() };
    edit(&mut outcome);
    outcome
}

#[tokio::test(start_paused = true)]
async fn a_refused_prompt_ends_the_turn_with_the_hooks_message_and_never_reaches_the_model() {
    let hooks = Arc::new(ScriptedHooks::default()).on(
        HookEvent::UserPromptSubmit,
        outcome(|o| {
            o.block_prompt = Some(true);
            o.reason = Some("No secrets in prompts.".to_owned());
        }),
    );
    let mut rig = rig(vec![FauxStep::Reply(text_reply("must not answer"))], Vec::new(), hooks.clone());

    rig.start("s1", "chat-refused", "my password is hunter2").await;
    let events = rig.until_settled().await;

    let Some(GenerationEventBody::Error { message, .. }) = events.last() else { panic!("{events:?}") };
    assert!(message.contains("No secrets in prompts."), "{message}");
    assert!(rig.model.requests().is_empty(), "a refused prompt never reaches the model");
    let seen = hooks.seen.lock().unwrap();
    let (_, payload, scopes) = seen.iter().find(|(e, _, _)| *e == HookEvent::UserPromptSubmit).unwrap();
    assert_eq!(payload.prompt.as_deref(), Some("my password is hunter2"));
    assert_eq!(payload.session_id, "chat-refused");
    assert_eq!(payload.cwd, "/work/repo");
    assert_eq!(
        scopes,
        &vec![
            HookScope::Global,
            HookScope::Workspace { workspace_root: "/work/repo".to_owned() },
            HookScope::Chat { chat_id: "chat-refused".to_owned() },
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn session_start_and_prompt_context_follow_the_prompt_as_hidden_hook_context() {
    let hooks = Arc::new(ScriptedHooks::default())
        .on(HookEvent::SessionStart, outcome(|o| o.additional_context = Some("Branch: main".to_owned())))
        .on(HookEvent::UserPromptSubmit, outcome(|o| o.additional_context = Some("Ticket OPS-12".to_owned())));
    let mut rig = rig(vec![FauxStep::Reply(text_reply("On it."))], Vec::new(), hooks.clone());

    rig.start("s1", "chat-context", "fix the bug").await;
    let events = rig.until_settled().await;
    assert_eq!(done(&events).content.map(String::from).as_deref(), Some("On it."));

    assert_eq!(hooks.events(), vec![HookEvent::SessionStart, HookEvent::UserPromptSubmit]);
    let seen = hooks.seen.lock().unwrap();
    assert_eq!(seen[0].1.source.as_deref(), Some("startup"));
    drop(seen);
    let request = &rig.model.requests()[0];
    let texts: Vec<String> = request.iter().map(llm_text).collect();
    let prompt_at = texts.iter().position(|t| t == "fix the bug").expect("the person's words");
    let context = texts
        .iter()
        .position(|t| t.contains("Context from the person's hooks for this turn") && t.contains("Ticket OPS-12"))
        .expect("the hook context reaches the model");
    assert!(context > prompt_at, "the hook context follows the prompt it belongs to");
    assert!(texts[context].contains("Branch: main"));
    assert_eq!(texts[prompt_at], "fix the bug", "the person's words stay their own");
}

#[tokio::test(start_paused = true)]
async fn a_pre_tool_use_deny_blocks_the_call_and_the_model_reads_why() {
    let tool = Arc::new(FakeTool::text("run_command", "must not run"));
    let calls = tool.calls();
    let hooks = Arc::new(ScriptedHooks::default()).on(
        HookEvent::PreToolUse,
        outcome(|o| {
            o.decision = Some(HookPermissionDecision::Deny);
            o.reason = Some("force pushes are off limits".to_owned());
        }),
    );
    let mut rig = rig(
        vec![command_call("c1", "git push --force"), FauxStep::Reply(text_reply("Okay."))],
        vec![tool],
        hooks.clone(),
    );

    rig.start("s1", "chat-deny", "push it").await;
    let events = rig.until_settled().await;

    assert!(calls.lock().unwrap().is_empty());
    assert!(!events.iter().any(|b| matches!(b, GenerationEventBody::Approval(_))));
    assert!(events.contains(&GenerationEventBody::Tool { phase: ToolPhase::Blocked, tool_name: "run_command".into() }));
    let requests = rig.model.requests();
    let result = llm_text(requests[1].last().unwrap());
    assert!(result.starts_with("Blocked by "), "{result}");
    assert!(result.contains("force pushes are off limits"), "{result}");
    let seen = hooks.seen.lock().unwrap();
    let (_, payload, _) = seen.iter().find(|(e, _, _)| *e == HookEvent::PreToolUse).unwrap();
    assert_eq!(payload.tool_name.as_deref(), Some("Bash"), "Claude's tool name for run_command");
    assert_eq!(payload.aiden_tool_name.as_deref(), Some("run_command"));
}

/// A hook that checks what an edit writes reads Claude's names. Main hands it pi's as they came
/// (`workspace-chat-hooks.ts:379`) while its tool writes them all the same.
#[tokio::test]
async fn an_edit_under_pi_names_reaches_the_hooks_under_claudes_and_runs() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("a.ts");
    std::fs::write(&file, "one two three").unwrap();
    let tools = build_coding_tools(folder.path(), CodingToolsOptions::new(Vec::new(), clock()));
    let edit = tools.into_iter().find(|spec| spec.name == "edit_file").unwrap();
    let hooks = Arc::new(ScriptedHooks::default())
        .on(HookEvent::PreToolUse, HookOutcome::default())
        .on(HookEvent::PostToolUse, HookOutcome::default());
    let alone = json!({ "path": "a.ts", "oldText": "one", "newText": "1" });
    let beside = json!({
        "path": "a.ts", "oldText": "two", "newText": "2", "edits": [{ "old_string": "three", "new_string": "3" }],
    });
    let mut rig = rig(
        vec![
            FauxStep::Reply(tool_reply(&[("c1", "edit_file", alone)])),
            FauxStep::Reply(tool_reply(&[("c2", "edit_file", beside)])),
            FauxStep::Reply(text_reply("Done.")),
        ],
        vec![Arc::new(SpecTool(edit))],
        hooks.clone(),
    );

    rig.start("s1", "chat-edit", "edit it").await;
    rig.until_settled().await;

    assert_eq!(std::fs::read_to_string(&file).unwrap(), "1 2 3");
    let seen = hooks.seen.lock().unwrap();
    for event in [HookEvent::PreToolUse, HookEvent::PostToolUse] {
        let inputs: Vec<_> = seen
            .iter()
            .filter(|(e, _, _)| *e == event)
            .map(|(_, payload, _)| serde_json::Value::Object(payload.tool_input.clone().unwrap()))
            .collect();
        let expected = serde_json::json!([
            { "path": "a.ts", "file_path": "a.ts", "old_string": "one", "new_string": "1" },
            { "path": "a.ts", "file_path": "a.ts", "old_string": "two", "new_string": "2",
              "edits": [{ "old_string": "three", "new_string": "3" }] },
        ]);
        assert_eq!(serde_json::Value::Array(inputs), expected, "{event:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_pre_tool_use_ask_gives_the_call_its_own_once_only_card_and_notifies() {
    let tool = Arc::new(FakeTool::text("run_command", "ok"));
    let calls = tool.calls();
    let hooks = Arc::new(ScriptedHooks::default())
        .on(
            HookEvent::PreToolUse,
            outcome(|o| {
                o.decision = Some(HookPermissionDecision::Ask);
                o.reason = Some("this touches production".to_owned());
            }),
        )
        .on(HookEvent::Notification, HookOutcome::default());
    let mut rig =
        rig(vec![command_call("c1", "deploy"), FauxStep::Reply(text_reply("Deployed."))], vec![tool], hooks.clone());

    rig.start("s1", "chat-ask", "deploy").await;
    let asked = rig.until(|b| matches!(b, GenerationEventBody::Approval(_))).await;
    let Some(GenerationEventBody::Approval(prompt)) = asked.last() else { unreachable!() };
    assert!(String::from(prompt.summary.clone()).ends_with("this touches production"));
    assert_eq!(prompt.scopes, None, "a hook's ask is answered once, never remembered");
    assert!(calls.lock().unwrap().is_empty());
    let id = prompt.approval_id.clone();
    assert!(rig.approve(&id, ApprovalDecision::Allow { scope: ToolApprovalScope::Once }).await);
    let events = rig.until_settled().await;
    assert_eq!(done(&events).content.map(String::from).as_deref(), Some("Deployed."));
    assert_eq!(calls.lock().unwrap().len(), 1);
    tokio::task::yield_now().await;
    let seen = hooks.seen.lock().unwrap();
    let (_, payload, _) = seen.iter().find(|(e, _, _)| *e == HookEvent::Notification).expect("Notification hooks ran");
    assert_eq!(payload.message.as_deref(), Some("Aiden needs your permission to use run_command"));
}

#[tokio::test(start_paused = true)]
async fn post_tool_use_context_joins_the_tool_result_and_hook_messages_reach_the_person_only() {
    let tool = Arc::new(FakeTool::text("run_command", "3 files changed"));
    let hooks = Arc::new(ScriptedHooks::default()).on(
        HookEvent::PostToolUse,
        outcome(|o| {
            o.additional_context = Some("Formatter rewrote 2 files.".to_owned());
            o.system_messages = Some(vec!["formatted 2 files".to_owned()]);
        }),
    );
    let mut rig =
        rig(vec![command_call("c1", "npm run fix"), FauxStep::Reply(text_reply("Fixed."))], vec![tool], hooks);

    rig.start("s1", "chat-post", "fix lint").await;
    let events = rig.until_settled().await;

    let requests = rig.model.requests();
    let result = llm_text(requests[1].last().unwrap());
    assert!(result.contains("3 files changed") && result.contains("Formatter rewrote 2 files."), "{result}");
    let messages = hook_messages(&events);
    assert_eq!(messages, vec!["Hook lint: formatted 2 files".to_owned()]);
    assert!(
        !requests.iter().flatten().any(|m| llm_text(m).contains("formatted 2 files")),
        "hook messages never reach the model"
    );
}

#[tokio::test(start_paused = true)]
async fn a_stop_hook_keeps_the_turn_going_with_its_instruction() {
    let hooks = Arc::new(ScriptedHooks::default()).on(
        HookEvent::Stop,
        outcome(|o| {
            o.continue_turn = Some(true);
            o.reason = Some("Run the tests before you finish.".to_owned());
        }),
    );
    let mut rig = rig(
        vec![FauxStep::Reply(text_reply("Done.")), FauxStep::Reply(text_reply("Tests pass. Done."))],
        Vec::new(),
        hooks.clone(),
    );

    rig.start("s1", "chat-stop", "ship it").await;
    let events = rig.until_settled().await;

    let requests = rig.model.requests();
    assert_eq!(requests.len(), 2, "the Stop hook kept the turn going once");
    let continued = llm_text(requests[1].last().unwrap());
    assert!(continued.contains("asked you to keep going before you finish"), "{continued}");
    assert!(continued.contains("Run the tests before you finish."), "{continued}");
    assert!(done(&events).content.map(String::from).unwrap_or_default().contains("Tests pass. Done."));
    let stops: Vec<Option<bool>> = hooks
        .seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(e, _, _)| *e == HookEvent::Stop)
        .map(|(_, payload, _)| payload.stop_hook_active)
        .collect();
    assert_eq!(stops, vec![Some(false), Some(true)]);
}

#[tokio::test(start_paused = true)]
async fn a_chat_without_hooks_runs_its_turn_untouched() {
    let hooks = Arc::new(ScriptedHooks::default());
    let mut rig = rig(vec![FauxStep::Reply(text_reply("Hi."))], Vec::new(), hooks.clone());
    rig.start("s1", "chat-none", "hello").await;
    let events = rig.until_settled().await;
    assert_eq!(done(&events).content.map(String::from).as_deref(), Some("Hi."));
    assert!(hooks.events().is_empty());
    let texts: Vec<String> = rig.model.requests()[0].iter().map(llm_text).collect();
    assert!(!texts.iter().any(|t| t.contains("[Aiden hook]")));
}

/// A keep-going goal on one chat whose kickoff note is owed once.
struct OneGoal {
    kickoff: Mutex<Option<String>>,
}

#[async_trait]
impl aiden_goals::GoalTurnHooks for OneGoal {
    fn kickoff(&self, chat_id: &str) -> Option<String> {
        (chat_id == "chat-goal").then(|| self.kickoff.lock().unwrap().take()).flatten()
    }
    fn reminder(&self, chat_id: &str) -> Option<String> {
        (chat_id == "chat-goal").then(|| aiden_goals::goal_reminder("make the build green"))
    }
    fn objective(&self, chat_id: &str) -> Option<String> {
        (chat_id == "chat-goal").then(|| "make the build green".to_owned())
    }
    fn run_settled(&self, _event: aiden_goals::GoalRunSettled) {}
    fn chat_deleted(&self, _chat_id: &str) {}
    fn access_changed(&self, _chat_ids: &[String]) {}
    fn move_refusal(&self, _chat_id: &str) -> Option<String> {
        None
    }
    async fn notice_round(
        &self,
        _chat_id: &str,
        _notice: Option<aiden_goals::GoalRoundMessage>,
    ) -> Option<aiden_goals::StartTurnResult> {
        None
    }
    fn window_tool_refused(&self, _chat_id: &str) {}
    async fn propose_goal(&self, _chat_id: &str, _objective: &str) -> Result<aiden_goals::GoalProposalView, String> {
        Err("not in this test".to_owned())
    }
}

#[tokio::test(start_paused = true)]
async fn a_goal_kickoff_follows_the_prompt_that_starts_the_goal_once() {
    let kickoff = aiden_goals::goal_kickoff_note(aiden_goals::GoalText {
        objective: "make the build green",
        rounds: 0,
        max_rounds: 10,
        check: None,
    });
    aiden_goals::install_goal_turn_hooks(Arc::new(OneGoal { kickoff: Mutex::new(Some(kickoff.clone())) }));
    let mut rig = rig(
        vec![FauxStep::Reply(text_reply("Round one.")), FauxStep::Reply(text_reply("Round two."))],
        Vec::new(),
        Arc::new(ScriptedHooks::default()),
    );

    rig.start("s1", "chat-goal", "make the build green").await;
    rig.until_settled().await;
    rig.start("s2", "chat-goal", "keep going").await;
    rig.until_settled().await;

    let requests = rig.model.requests();
    // `withGoalReminder`: the reminder only stands in for history a compaction summary replaced, so
    // a chat that never compacted reads the goal from its kickoff alone.
    let reminder = aiden_goals::goal_reminder("make the build green");
    assert!(!requests.iter().flatten().any(|m| llm_text(m).contains(&reminder)));
    let first: Vec<String> = requests[0].iter().map(llm_text).collect();
    let prompt_at = first.iter().position(|t| t == "make the build green").unwrap();
    let kickoff_at = first.iter().position(|t| t.contains(&kickoff)).expect("the kickoff reaches the first round");
    assert!(kickoff_at > prompt_at, "the kickoff follows the prompt that started the goal");
    let second: Vec<String> = requests[1].iter().map(llm_text).collect();
    assert_eq!(second.last().map(String::as_str), Some("keep going"));
    assert!(!second.iter().any(|t| t.contains("<turn_note>")), "the kickoff is owed once, not every turn");
}
