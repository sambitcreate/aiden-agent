//! Rust-only end to end runs of an unattended follow-up turn through [`GenerationService`]: the
//! start options `UNATTENDED_FOLLOW_UP_GENERATION` (`usageSource: "chat"`, `unattended: true`,
//! `allowMcpTools: false`) that notice delivery passes (`notice-delivery.ts`) must change what the
//! turn may do exactly as `llm-client.ts` does: no MCP server is connected (the journaled
//! `mcp_servers` section and a turn note stand in), no approval card waits for a person who is not
//! there (`approvals.detachStream(streamId)`), and calls that need a person or the chat's window
//! are refused before they run (`chatTurnToolRefusal` + `chatTurnArgsToolRefusal`).

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::AgentTool;
use aiden_agent_runtime::SessionPort;
use aiden_agent_runtime::session::MemorySession;
use aiden_agent_testkit::{
    FakeTool, FauxModel, FauxStep, clock, ids, llm_text, memory_session, text_reply, tool_reply,
};
use aiden_approvals::coordinator::{ApprovalOutcome as GateOutcome, tool_approval_block_reason};
use aiden_chat_orchestration::mcp::McpTurnTools;
use aiden_chat_orchestration::projection::Deployment;
use aiden_chat_orchestration::service::TurnToolContext;
use aiden_chat_orchestration::{
    ApprovalAsk, ApprovalNeed, ApprovalPolicy, CommandSender, GenerationService, GenerationSink, ModelCatalog,
    PromptSource, ServiceDeps, SessionFactory, ToolCatalog,
};
use aiden_compaction::ProviderRetry;
use aiden_generation_core::contracts::{
    AgentCommand, GenerationEnd, GenerationEvent, GenerationEventBody, GenerationOwner, GenerationOwnerKind,
    StartTurnParams, ToolPhase,
};
use aiden_json::{JsString, Object, Value, json};
use aiden_mcp::identity::{McpAgentTool, McpAgentToolIdentity, ToolDiscoveryMetadata};
use aiden_pi_ai::{Message, Model};
use tokio::sync::{mpsc, oneshot};

const MCP_TOOL: &str = "linear__search_issues";
const MCP_DESCRIPTION: &str = "Issue tracker tools.";

struct Models(Model);
impl ModelCatalog for Models {
    fn resolve(&self, _provider_id: &str, _model: &str) -> Option<(Model, Deployment)> {
        Some((self.0.clone(), Deployment::Hosted))
    }
}

/// The chat's own tools plus one connected MCP server; counts how often a turn connects it.
struct Tools {
    own: Vec<Arc<dyn AgentTool>>,
    mcp: Arc<FakeTool>,
    connects: Arc<AtomicUsize>,
    /// What [`ToolCatalog::begin_turn`] was told about each turn, in order.
    begun: Arc<Mutex<Vec<aiden_chat_orchestration::unattended_turn::UnattendedTurn>>>,
    /// Why no turn can have its tools now.
    refusal: Arc<Mutex<Option<String>>>,
}

impl ToolCatalog for Tools {
    fn tools(&self, _chat_id: &str) -> Vec<Arc<dyn AgentTool>> {
        self.own.clone()
    }

    fn mcp_turn(&self, _chat_id: &str, _turn: &TurnToolContext<'_>) -> Result<McpTurnTools, String> {
        self.connects.fetch_add(1, Ordering::SeqCst);
        Ok(McpTurnTools {
            tools: vec![self.mcp.clone() as Arc<dyn AgentTool>],
            metadata: vec![McpAgentTool {
                name: MCP_TOOL.to_owned(),
                label: Some("linear/search_issues".to_owned()),
                description: "Search issues.".to_owned(),
                identity: Some(McpAgentToolIdentity {
                    server_id: "linear".to_owned(),
                    tool_name: "search_issues".to_owned(),
                }),
                discovery: Some(ToolDiscoveryMetadata {
                    namespace: "mcp:linear".to_owned(),
                    label: "Linear".to_owned(),
                    alias: None,
                    description: Some(MCP_DESCRIPTION.to_owned()),
                    instructions: None,
                }),
                ..McpAgentTool::default()
            }],
            ..McpTurnTools::default()
        })
    }

    fn window_only_tool_names(&self, _chat_id: &str, tools: &[Arc<dyn AgentTool>]) -> BTreeSet<String> {
        tools.iter().map(|tool| tool.name().to_owned()).filter(|name| name == "browser").collect()
    }

    fn begin_turn(
        &self,
        _chat_id: &str,
        turn: &aiden_chat_orchestration::unattended_turn::UnattendedTurn,
    ) -> Result<(), String> {
        self.begun.lock().unwrap().push(turn.clone());
        self.refusal.lock().unwrap().clone().map_or(Ok(()), Err)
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

/// Every `run_command` needs the person's approval (an Ask workspace); other tools run.
struct AskForCommands;
impl ApprovalPolicy for AskForCommands {
    fn review(&self, _chat_id: &str, tool_name: &str, args: &Object) -> ApprovalNeed {
        if tool_name != "run_command" {
            return ApprovalNeed::Allow;
        }
        let command = args.get("command").and_then(Value::as_str).unwrap_or_default();
        ApprovalNeed::Ask(Box::new(ApprovalAsk {
            summary: format!("Run {command}"),
            details: None,
            scopes: None,
            rule_target: None,
        }))
    }
}

struct Rig {
    model: FauxModel,
    commands: CommandSender,
    events: mpsc::UnboundedReceiver<GenerationEvent>,
    connects: Arc<AtomicUsize>,
    begun: Arc<Mutex<Vec<aiden_chat_orchestration::unattended_turn::UnattendedTurn>>>,
    refusal: Arc<Mutex<Option<String>>>,
    subagent_calls: Arc<Mutex<Vec<Object>>>,
    command_calls: Arc<Mutex<Vec<Object>>>,
    computer_use_calls: Arc<Mutex<Vec<Object>>>,
    mcp_calls: Arc<Mutex<Vec<Object>>>,
}

fn rig(steps: Vec<FauxStep>) -> Rig {
    let model = FauxModel::new(steps);
    let (tx, events) = mpsc::unbounded_channel();
    let command = Arc::new(FakeTool::text("run_command", "ran"));
    let computer_use = Arc::new(FakeTool::text("computer_use", "clicked"));
    let browser = Arc::new(FakeTool::text("browser", "opened"));
    let hooks = Arc::new(FakeTool::text("hooks", "listed"));
    let child_chats = Arc::new(FakeTool::text("child_chats", "started"));
    let subagent = Arc::new(FakeTool::text("subagent", "resumed"));
    let subagent_calls = subagent.calls();
    let begun = Arc::new(Mutex::new(Vec::new()));
    let refusal = Arc::new(Mutex::new(None));
    let mcp = Arc::new(FakeTool::text(MCP_TOOL, "issues"));
    let connects = Arc::new(AtomicUsize::new(0));
    let (command_calls, computer_use_calls, mcp_calls) = (command.calls(), computer_use.calls(), mcp.calls());
    let service = GenerationService::new(ServiceDeps {
        runtime: Arc::new(model.clone()),
        models: Arc::new(Models(model.model())),
        tools: Arc::new(Tools {
            own: vec![command as Arc<dyn AgentTool>, computer_use, browser, hooks, child_chats, subagent],
            mcp,
            connects: connects.clone(),
            begun: begun.clone(),
            refusal: refusal.clone(),
        }),
        prompts: Arc::new(Prompt),
        approvals: Arc::new(AskForCommands),
        rules: None,
        limits: Arc::new(aiden_agent_testkit::FakeLimits::default()),
        usage: None,
        spending: None,
        sessions: Arc::new(Sessions::default()),
        sink: Arc::new(Sink(tx)),
        provider_retry: ProviderRetry::default(),
        show_local_model_reasoning: None,
        clock: clock(),
        ids: ids(),
    });
    Rig {
        model,
        commands: service.start(),
        events,
        connects,
        begun,
        refusal,
        subagent_calls,
        command_calls,
        computer_use_calls,
        mcp_calls,
    }
}

/// `UNATTENDED_FOLLOW_UP_GENERATION`.
fn follow_up() -> Object {
    let mut extra = Object::new();
    extra.insert("usageSource", "chat".into());
    extra.insert("unattended", Value::Bool(true));
    extra.insert("allowMcpTools", Value::Bool(false));
    extra
}

impl Rig {
    async fn start(&self, stream_id: &str, text: &str, extra: Object) {
        self.try_start(stream_id, text, extra).await.expect("the turn starts");
    }

    async fn try_start(&self, stream_id: &str, text: &str, extra: Object) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        let params = StartTurnParams {
            chat_id: "chat-1".to_owned(),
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
            owner: GenerationOwner { kind: GenerationOwnerKind::Renderer, id: "doc-1".to_owned() },
            params: Box::new(params),
            reply: Box::new(move |result| {
                tx.send(result).ok();
            }),
        }));
        rx.await.unwrap().map(drop).map_err(|error| format!("{error:?}"))
    }

    /// Events until the turn ends; a raised approval card fails the test, since nobody answers it.
    async fn until_end(&mut self) -> (Vec<GenerationEventBody>, GenerationEnd) {
        let mut seen = Vec::new();
        loop {
            let event = self.events.recv().await.expect("the service keeps its sink");
            match event.body {
                GenerationEventBody::Done(end) => return (seen, end),
                GenerationEventBody::Error { .. } => panic!("the turn failed: {:?}", event.body),
                // Nobody answers a card in these turns: one that is raised would wait forever.
                GenerationEventBody::Approval(prompt) => {
                    panic!("an approval card waits for a person who is not there: {prompt:?}")
                }
                body => seen.push(body),
            }
        }
    }
}

fn declared_tools(request: &[Message]) -> Vec<String> {
    request
        .iter()
        .filter_map(|message| match message {
            Message::System(system) => system.tools_added.clone(),
            _ => None,
        })
        .flatten()
        .map(|tool| tool.name)
        .collect()
}

fn mcp_section(request: &[Message]) -> Option<String> {
    request.iter().rev().find_map(|message| match message {
        Message::System(system) => system
            .sections
            .as_ref()?
            .get(aiden_chat_orchestration::prompt::MCP_SERVERS_SECTION)
            .and_then(Value::as_str)
            .map(str::to_owned),
        _ => None,
    })
}

fn user_texts(request: &[Message]) -> Vec<String> {
    request
        .iter()
        .filter_map(|message| match message {
            Message::User(user) => Some(user.content.text("")),
            _ => None,
        })
        .collect()
}

fn content(end: &GenerationEnd) -> String {
    end.content.clone().map(String::from).unwrap_or_default()
}

#[tokio::test(start_paused = true)]
async fn an_unattended_follow_up_connects_no_mcp_server_and_shows_the_journaled_connector_section() {
    let mut rig = rig(vec![
        FauxStep::Reply(text_reply("Summary.")),
        FauxStep::Reply(tool_reply(&[("m1", MCP_TOOL, json!({ "query": "open" }))])),
        FauxStep::Reply(text_reply("Checked.")),
    ]);

    // The person's own turn connects the chat's server and journals its section.
    rig.start("s1", "Summarize the project.", Object::new()).await;
    rig.until_end().await;
    assert_eq!(rig.connects.load(Ordering::SeqCst), 1);
    let attended = &rig.model.requests()[0];
    assert!(declared_tools(attended).contains(&MCP_TOOL.to_owned()), "the attended turn declares the connector");
    let section = mcp_section(attended).expect("the attended turn lists its connector");
    assert!(section.contains(MCP_DESCRIPTION), "{section}");

    // The follow-up connects none of the chat's servers and cannot call the listed one.
    rig.start("s2", "A background job finished.", follow_up()).await;
    let (_, end) = rig.until_end().await;
    assert_eq!(rig.connects.load(Ordering::SeqCst), 1, "the follow-up never asks for the chat's MCP tools");
    assert!(rig.mcp_calls.lock().unwrap().is_empty(), "the connector never runs");
    assert_eq!(content(&end), "Checked.");
    let requests = rig.model.requests();
    let follow_up_request = &requests[1];
    assert!(!declared_tools(follow_up_request).contains(&MCP_TOOL.to_owned()), "no connector tool is declared");
    assert_eq!(mcp_section(follow_up_request).as_deref(), Some(section.as_str()), "the journaled section stands");
    let texts = user_texts(follow_up_request);
    let note = texts.last().cloned().unwrap_or_default();
    assert!(note.contains("<turn_note>") && note.contains("not connected for this follow-up"), "{texts:?}");
    assert_eq!(texts[texts.len() - 2], "A background job finished.");
}

/// While nobody can read which tools a turn has, it does not start with some of them: it says why,
/// asks no model, and the next turn starts as always.
#[tokio::test(start_paused = true)]
async fn a_turn_whose_tools_cannot_be_read_says_so_and_asks_no_model() {
    let mut rig = rig(vec![FauxStep::Reply(text_reply("Here again."))]);
    *rig.refusal.lock().unwrap() = Some("The settings could not be read.".to_owned());
    let told = rig.try_start("s1", "Is anybody there?", Object::new()).await.expect_err("it does not start");
    assert!(told.contains("The settings could not be read."), "{told}");
    assert!(rig.model.requests().is_empty(), "no model is asked with half of the tools");

    *rig.refusal.lock().unwrap() = None;
    rig.start("s2", "And now?", Object::new()).await;
    let (_, end) = rig.until_end().await;
    assert_eq!(content(&end), "Here again.");
    assert!(declared_tools(&rig.model.requests()[0]).contains(&"subagent".to_owned()));
}

#[tokio::test(start_paused = true)]
async fn an_unattended_follow_up_never_waits_on_an_approval_card() {
    let mut rig = rig(vec![
        FauxStep::Reply(tool_reply(&[("c1", "run_command", json!({ "command": "rm -rf build" }))])),
        FauxStep::Reply(text_reply("I'll leave that for you.")),
    ]);

    rig.start("s1", "A check-back came due.", follow_up()).await;
    let (events, end) = rig.until_end().await;
    assert!(
        !events.iter().any(|body| matches!(body, GenerationEventBody::Approval(_))),
        "no card is raised for a person who is not there"
    );
    assert!(events.contains(&GenerationEventBody::Tool { phase: ToolPhase::Blocked, tool_name: "run_command".into() }));
    assert!(rig.command_calls.lock().unwrap().is_empty(), "the command never runs");
    assert_eq!(content(&end), "I'll leave that for you.");
    let requests = rig.model.requests();
    assert_eq!(llm_text(requests[1].last().unwrap()), tool_approval_block_reason(GateOutcome::Detached, false));
}

#[tokio::test(start_paused = true)]
async fn an_unattended_follow_up_refuses_what_needs_a_person_or_the_chats_window() {
    let mut rig = rig(vec![
        FauxStep::Reply(tool_reply(&[
            ("u1", "computer_use", json!({ "action": "screenshot" })),
            ("b1", "browser", json!({})),
            ("h1", "hooks", json!({ "action": "list" })),
        ])),
        FauxStep::Reply(text_reply("Described instead.")),
    ]);

    rig.start("s1", "A job finished.", follow_up()).await;
    let (_, end) = rig.until_end().await;
    assert_eq!(content(&end), "Described instead.");
    assert!(rig.computer_use_calls.lock().unwrap().is_empty(), "Computer Use never runs");
    let requests = rig.model.requests();
    let results: Vec<String> = requests[1].iter().rev().take(3).map(llm_text).collect();
    let joined = results.join("\n");
    assert!(
        joined.contains("computer_use is not available in this turn: nobody is watching this follow-up"),
        "{joined}"
    );
    assert!(joined.contains("browser is not available in this turn: Aiden started this turn itself"), "{joined}");
    assert!(joined.contains("hooks is not available in this turn: nobody is watching this follow-up"), "{joined}");
}

#[tokio::test(start_paused = true)]
async fn an_attended_turn_still_asks_and_still_connects() {
    let mut rig = rig(vec![
        FauxStep::Reply(tool_reply(&[("c1", "run_command", json!({ "command": "rm -rf build" }))])),
        FauxStep::Reply(text_reply("Never reached.")),
    ]);

    rig.start("s1", "Clean up.", Object::new()).await;
    loop {
        let event = rig.events.recv().await.expect("the service keeps its sink");
        if matches!(event.body, GenerationEventBody::Approval(_)) {
            break;
        }
        assert!(!matches!(event.body, GenerationEventBody::Done(_)), "the attended turn waits on its card");
    }
    assert_eq!(rig.connects.load(Ordering::SeqCst), 1);
}

/// `options.excludeToolNames` (an outside MCP app's remote turn withholds `child_chats`): the
/// excluded tool is never declared, and the catalog learns the turn's options before it builds.
#[tokio::test(start_paused = true)]
async fn a_turn_never_declares_the_tools_its_start_options_exclude() {
    let mut rig = rig(vec![FauxStep::Reply(text_reply("Done.")), FauxStep::Reply(text_reply("Done again."))]);
    let mut extra = Object::new();
    extra.insert("excludeToolNames", json!(["child_chats"]));
    rig.start("s1", "From an outside app.", extra).await;
    rig.until_end().await;
    rig.start("s2", "From the person.", Object::new()).await;
    rig.until_end().await;
    let requests = rig.model.requests();
    let outside = declared_tools(&requests[0]);
    assert!(!outside.contains(&"child_chats".to_owned()), "{outside:?}");
    assert!(outside.contains(&"run_command".to_owned()), "{outside:?}");
    let attended = declared_tools(&requests[1]);
    assert!(attended.contains(&"child_chats".to_owned()), "{attended:?}");
    let begun = rig.begun.lock().unwrap().clone();
    assert_eq!(begun.len(), 2);
    assert!(begun[0].excludes("child_chats") && !begun[1].excludes("child_chats"));
}

/// `workflowResumeGeneration(workflowId)`: the resume turn is unattended; only
/// `subagent({ action: "resume_workflow", workflowId })` for its own workflow runs.
#[tokio::test(start_paused = true)]
async fn a_workflow_resume_turn_runs_only_its_granted_resume() {
    let mut rig = rig(vec![
        FauxStep::Reply(tool_reply(&[
            ("r1", "subagent", json!({ "action": "resume_workflow", "workflowId": "wf-1" })),
            ("r2", "subagent", json!({ "action": "resume_workflow", "workflowId": "wf-2" })),
            ("r3", "subagent", json!({ "action": "run_pipeline", "stages": [] })),
        ])),
        FauxStep::Reply(text_reply("Resumed.")),
    ]);
    let mut extra = follow_up();
    extra.insert("workflowResumeGrant", "wf-1".into());
    rig.start("s1", "Resume the workflow.", extra).await;
    let (_, end) = rig.until_end().await;
    assert_eq!(content(&end), "Resumed.");
    let calls = rig.subagent_calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 1, "only the granted resume runs: {calls:?}");
    assert_eq!(calls[0].get("workflowId").and_then(Value::as_str), Some("wf-1"));
    assert_eq!(rig.begun.lock().unwrap()[0].workflow_resume_grant.as_deref(), Some("wf-1"));
}
