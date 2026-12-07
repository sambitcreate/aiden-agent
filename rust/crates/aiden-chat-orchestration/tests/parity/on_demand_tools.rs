//! port-of: main/services/on-demand-tools.test.ts
//!
//! The creative/design-tool cases (`render_ui`, `visualize_guide`, design canvas) are excluded to
//! the milestones that ship those tools (generative UI v0.3, design mode v0.6); every remaining
//! case drives the real `OnDemandTools` controller through `RuntimeHarness`.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use aiden_agent_core::{
    AgentContext, AgentHooks, AgentMessage, AgentTool, AgentToolResult, CancelSignal, CompletedTurn, RequestSnapshot,
    ToolExecution, ToolFailure, ToolUpdates, TurnUpdate,
};
use aiden_agent_runtime::{HarnessOptions, RuntimeHarness};
use aiden_agent_testkit::{FauxModel, FauxStep, clock, ids, text_reply, tool_reply};
use aiden_chat_orchestration::generation::context::{
    ContextTool, GenerationContextOptions, estimate_static_context_tokens,
};
use aiden_chat_orchestration::prompt::{
    AdmittedTool, LOAD_TOOLS_TOOL_NAME, MAX_ON_DEMAND_ROUTING_CHARACTERS, OnDemandTools, create_on_demand_tools,
    declare_on_demand_summary, on_demand_declared_names, on_demand_tool_summary,
};
use aiden_compaction::visible_projection::on_demand_declared_of_branch;
use aiden_json::{Object, Value, json};
use aiden_pi_ai::StopReason;
use aiden_pi_ai::faux::{faux_assistant_message, faux_tool_call};
use async_trait::async_trait;

/// A fixture tool that records its executions (`fixtureTool`).
struct FixtureTool {
    name: String,
    description: String,
    parameters: Value,
    calls: Arc<Mutex<Vec<String>>>,
}

impl FixtureTool {
    fn admitted(name: &str, description: &str, calls: &Arc<Mutex<Vec<String>>>) -> AdmittedTool {
        let parameters = json!({
            "type": "object",
            "properties": {
                "value": { "type": "string", "description": "x".repeat(400) }
            }
        });
        AdmittedTool::new(Arc::new(Self {
            name: name.to_owned(),
            description: description.to_owned(),
            parameters,
            calls: Arc::clone(calls),
        }))
    }

    fn plain(name: &str, description: &str) -> AdmittedTool {
        Self::admitted(name, description, &Arc::new(Mutex::new(Vec::new())))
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
    fn parameters(&self) -> &Value {
        &self.parameters
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        _arguments: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        self.calls.lock().unwrap().push(self.name.clone());
        Ok(AgentToolResult::text(format!("{} ran", self.name)))
    }
}

fn on_demand_names() -> HashSet<String> {
    ["render_chart", "make_schedule"].into_iter().map(str::to_owned).collect()
}

fn names(tools: &[AdmittedTool]) -> Vec<String> {
    tools.iter().map(|tool| tool.name().to_owned()).collect()
}

/// A hook that records what each request declared and applies `prepare` between tool steps.
struct OnDemandHooks {
    loading: OnDemandTools,
    catalog: Vec<AdmittedTool>,
    requests: Mutex<Vec<Vec<String>>>,
}

impl OnDemandHooks {
    fn new(loading: OnDemandTools, catalog: Vec<AdmittedTool>) -> Self {
        Self { loading, catalog, requests: Mutex::new(Vec::new()) }
    }

    fn current_tools(&self, context: &AgentContext) -> Vec<AdmittedTool> {
        let present: HashSet<&str> = context.tools.iter().map(|tool| tool.name()).collect();
        self.catalog.iter().filter(|tool| present.contains(tool.name())).cloned().collect()
    }
}

#[async_trait]
impl AgentHooks for OnDemandHooks {
    async fn prepare_request(
        &self,
        request: &RequestSnapshot,
        _signal: &CancelSignal,
    ) -> Result<Option<TurnUpdate>, aiden_agent_core::AgentError> {
        self.requests.lock().unwrap().push(request.context.tools.iter().map(|tool| tool.name().to_owned()).collect());
        Ok(None)
    }

    async fn prepare_next_turn(
        &self,
        turn: &CompletedTurn,
        _signal: &CancelSignal,
    ) -> Result<Option<TurnUpdate>, aiden_agent_core::AgentError> {
        let current = self.current_tools(&turn.context);
        let Some(next) = self.loading.prepare(&turn.context.messages, &current) else {
            return Ok(None);
        };
        let mut tools = turn.context.tools.clone();
        for tool in next {
            if !tools.iter().any(|present| present.name() == tool.name()) {
                tools.push(tool.tool.clone());
            }
        }
        Ok(Some(TurnUpdate {
            context: Some(AgentContext { messages: turn.context.messages.clone(), tools }),
            ..TurnUpdate::default()
        }))
    }
}

fn harness(
    loading: OnDemandTools,
    initial_tools: Vec<AdmittedTool>,
    steps: Vec<FauxStep>,
    initial_messages: Vec<AgentMessage>,
) -> (RuntimeHarness, Arc<OnDemandHooks>) {
    let model = FauxModel::new(steps);
    let mut catalog = loading.head_tools.clone();
    catalog.extend(loading.on_demand.clone());
    let hooks = Arc::new(OnDemandHooks::new(loading, catalog));
    let tools: Vec<Arc<dyn AgentTool>> = initial_tools.iter().map(|tool| tool.tool.clone()).collect();
    let harness = RuntimeHarness::new(HarnessOptions {
        model: model.model(),
        thinking_level: "off".to_owned(),
        tools,
        messages: initial_messages,
        stream: Arc::new(model),
        host: hooks.clone(),
        extensions: Vec::new(),
        spending_limit_reached: None,
        on_fault: None,
        durability: None,
        accounting: None,
        tool_execution: ToolExecution::Sequential,
        clock: clock(),
        ids: ids(),
    });
    (harness, hooks)
}

/// ts: a run declares everyday tools first and a loaded tool only from the next step, then runs it
#[tokio::test]
async fn a_run_declares_everyday_tools_first_and_a_loaded_tool_only_from_the_next_step_then_runs_it() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let tools = vec![
        FixtureTool::admitted("read_file", "Read a file.", &calls),
        FixtureTool::admitted("render_chart", "Render an interactive chart inline. Use it for numbers.", &calls),
        FixtureTool::admitted("make_schedule", "Create a scheduled task.", &calls),
    ];
    let loading = create_on_demand_tools(&tools, &on_demand_names()).unwrap();
    let steps = vec![
        FauxStep::Reply(tool_reply(&[("call-1", LOAD_TOOLS_TOOL_NAME, json!({ "names": ["render_chart"] }))])),
        FauxStep::Reply(tool_reply(&[("call-2", "render_chart", json!({ "value": "1,2,3" }))])),
        FauxStep::Reply(text_reply("done")),
    ];
    let head = loading.head_tools.clone();
    let (run, hooks) = harness(loading, head, steps, Vec::new());
    run.prompt("Chart these numbers").await.unwrap();

    let declared = hooks.requests.lock().unwrap().clone();
    assert_eq!(declared[0], vec!["read_file", LOAD_TOOLS_TOOL_NAME]);
    assert!(declared[1].contains(&"render_chart".to_owned()));
    assert!(!declared[1].contains(&"make_schedule".to_owned()), "only the requested tool is declared");
    assert_eq!(*calls.lock().unwrap(), vec!["render_chart"]);
}

/// ts: a chat that already loaded or called an on-demand tool declares it from the start of the next run
#[test]
fn a_chat_that_already_loaded_or_called_an_on_demand_tool_declares_it_from_the_start_of_the_next_run() {
    let tools = vec![
        FixtureTool::plain("read_file", "Read."),
        FixtureTool::plain("render_chart", "Chart."),
        FixtureTool::plain("make_schedule", "Schedule."),
    ];
    let loading = create_on_demand_tools(&tools, &on_demand_names()).unwrap();
    let history = |name: &str, args: Value| {
        vec![
            AgentMessage::user_text("hi", 1.0),
            AgentMessage::Assistant(faux_assistant_message(
                vec![faux_tool_call("call", name, args.as_object().cloned().unwrap_or_default())],
                StopReason::ToolUse,
                1.0,
            )),
        ]
    };
    let declared = |messages: &[AgentMessage]| names(&loading.initial_tools(messages, &[], &[]));
    assert_eq!(declared(&[]), vec!["read_file", LOAD_TOOLS_TOOL_NAME]);
    assert_eq!(
        declared(&history(LOAD_TOOLS_TOOL_NAME, json!({ "names": ["make_schedule"] }))),
        vec!["read_file", LOAD_TOOLS_TOOL_NAME, "make_schedule"]
    );
    // A direct call that failed as "not found" still marks the tool as wanted.
    assert_eq!(declared(&history("render_chart", json!({}))), vec!["read_file", LOAD_TOOLS_TOOL_NAME, "render_chart"]);
    // Names outside this chat's admitted inventory are never declared.
    assert_eq!(
        declared(&history(LOAD_TOOLS_TOOL_NAME, json!({ "names": ["run_anything"] }))),
        vec!["read_file", LOAD_TOOLS_TOOL_NAME]
    );
}

/// ts: the next run declares loaded tools in the same order the last request of the run did
#[tokio::test]
async fn the_next_run_declares_loaded_tools_in_the_same_order_the_last_request_of_the_run_did() {
    let tools = vec![
        FixtureTool::plain("read_file", "Read."),
        FixtureTool::plain("render_chart", "Chart."),
        FixtureTool::plain("make_schedule", "Schedule."),
    ];
    let loading = create_on_demand_tools(&tools, &on_demand_names()).unwrap();
    let steps = vec![
        FauxStep::Reply(tool_reply(&[("call-1", LOAD_TOOLS_TOOL_NAME, json!({ "names": ["make_schedule"] }))])),
        FauxStep::Reply(tool_reply(&[("call-2", LOAD_TOOLS_TOOL_NAME, json!({ "names": ["render_chart"] }))])),
        FauxStep::Reply(text_reply("done")),
    ];
    let head = loading.head_tools.clone();
    let (run, hooks) = harness(loading.clone(), head, steps, Vec::new());
    run.prompt("Plan and chart").await.unwrap();

    let last_declared = hooks.requests.lock().unwrap().last().cloned().unwrap();
    assert_eq!(last_declared, vec!["read_file", LOAD_TOOLS_TOOL_NAME, "make_schedule", "render_chart"]);
    assert_eq!(names(&loading.initial_tools(&run.state().messages, &[], &[])), last_declared);
}

/// ts: a tool loaded mid-run stays declared in its place after a compaction folds the load away
#[tokio::test]
async fn a_tool_loaded_mid_run_stays_declared_in_its_place_after_a_compaction_folds_the_load_away() {
    use aiden_agent_runtime::EntryKind;
    use aiden_agent_runtime::session::SessionEntry;

    let tools = vec![
        FixtureTool::plain("read_file", "Read."),
        FixtureTool::plain("render_chart", "Chart."),
        FixtureTool::plain("make_schedule", "Schedule."),
    ];
    let loading = create_on_demand_tools(&tools, &on_demand_names()).unwrap();
    // The chat's journal branch: an earlier run loaded make_schedule and recorded it at its start.
    let mut branch = vec![SessionEntry {
        id: "entry-1".to_owned(),
        parent_id: None,
        timestamp: 1.0,
        kind: EntryKind::Custom {
            custom_type: "aiden.on-demand-declared.v1".to_owned(),
            data: json!({ "names": ["make_schedule"] }),
        },
    }];
    let start_tools = loading.initial_tools(&[], &[], &on_demand_declared_of_branch(&branch));
    let recorded_at_start = on_demand_declared_names(&start_tools, &loading.on_demand);
    let steps = vec![
        FauxStep::Reply(tool_reply(&[("call-1", LOAD_TOOLS_TOOL_NAME, json!({ "names": ["render_chart"] }))])),
        FauxStep::Reply(text_reply("done")),
    ];
    let (run, hooks) = harness(loading.clone(), start_tools.clone(), steps, Vec::new());
    run.prompt("Chart it").await.unwrap();

    // The list grew mid-run, append-only, so the run records it again at its end.
    let at_end = loading.declared_names();
    assert_eq!(recorded_at_start, vec!["make_schedule"]);
    assert_eq!(at_end, vec!["make_schedule", "render_chart"]);
    let last_declared = hooks.requests.lock().unwrap().last().cloned().unwrap();
    assert_eq!(
        at_end,
        last_declared.iter().filter(|name| on_demand_names().contains(*name)).cloned().collect::<Vec<_>>(),
        "the record matches what the last request declared"
    );
    branch.push(SessionEntry {
        id: "entry-2".to_owned(),
        parent_id: Some("entry-1".to_owned()),
        timestamp: 2.0,
        kind: EntryKind::Custom {
            custom_type: "aiden.on-demand-declared.v1".to_owned(),
            data: json!({ "names": at_end }),
        },
    });

    // A compaction leaves only a summary, so the load is no longer in the transcript.
    let compacted = vec![AgentMessage::user_text("Summary of the chat so far.", 2.0)];
    let next_run = names(&loading.initial_tools(&compacted, &[], &on_demand_declared_of_branch(&branch)));
    assert_eq!(next_run, last_declared, "the next run starts with the list the last request declared");
    // With only the start record, the folded-away load would have dropped out.
    assert!(!names(&loading.initial_tools(&compacted, &[], &recorded_at_start)).contains(&"render_chart".to_owned()));
}

/// ts: loading cannot grant a tool the chat was not given, or one a host exclusion removed
#[tokio::test]
async fn loading_cannot_grant_a_tool_the_chat_was_not_given_or_one_a_host_exclusion_removed() {
    let tools = vec![FixtureTool::plain("read_file", "Read."), FixtureTool::plain("render_chart", "Chart.")];
    let loading = create_on_demand_tools(&tools, &on_demand_names()).unwrap();
    let error = loading
        .loader
        .execute(
            "a",
            json!({ "names": ["make_schedule"] }).as_object().unwrap().clone(),
            CancelSignal::default(),
            ToolUpdates::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.0, "Not loadable here: make_schedule. Load one of: render_chart.");
    let error = loading
        .loader
        .execute(
            "b",
            json!({ "names": [] }).as_object().unwrap().clone(),
            CancelSignal::default(),
            ToolUpdates::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.0, "Load one of: render_chart.");
    let loaded = loading
        .loader
        .execute(
            "c",
            json!({ "names": ["render_chart"] }).as_object().unwrap().clone(),
            CancelSignal::default(),
            ToolUpdates::default(),
        )
        .await
        .unwrap();
    assert!(
        loaded
            .content
            .iter()
            .filter_map(|part| match part {
                aiden_pi_ai::Content::Text(text) => Some(text.text.as_str()),
                _ => None,
            })
            .collect::<String>()
            .contains("Loaded render_chart")
    );
    let messages = vec![AgentMessage::Assistant(faux_assistant_message(
        vec![faux_tool_call(
            "call",
            LOAD_TOOLS_TOOL_NAME,
            json!({ "names": ["render_chart"] }).as_object().unwrap().clone(),
        )],
        StopReason::ToolUse,
        1.0,
    ))];
    let without_loader = vec![tools[0].clone()];
    assert!(loading.prepare(&messages, &without_loader).is_none());
    let only_everyday = vec![FixtureTool::plain("read_file", "Read.")];
    assert!(create_on_demand_tools(&only_everyday, &on_demand_names()).is_none());
}

/// ts: the held-back tools cost a one-line catalog entry instead of their full declaration
#[test]
fn the_held_back_tools_cost_a_one_line_catalog_entry_instead_of_their_full_declaration() {
    let mut tools = vec![FixtureTool::plain("read_file", "Read.")];
    for index in 0..10 {
        tools.push(FixtureTool::plain(
            &format!("tool_{index}"),
            &format!("Does thing {index}. {}", "Long guidance. ".repeat(40)),
        ));
    }
    let names_set: HashSet<String> = tools[1..].iter().map(|tool| tool.name().to_owned()).collect();
    let loading = create_on_demand_tools(&tools, &names_set).unwrap();
    let context_tool = |tool: &AdmittedTool| {
        ContextTool::builtin(tool.name(), tool.name(), tool.tool.description(), tool.tool.parameters().clone())
    };
    let options_with = |tools: &[AdmittedTool]| GenerationContextOptions {
        context_window: 200_000.0,
        system_prompt: String::new(),
        tools: tools.iter().map(context_tool).collect(),
        ..GenerationContextOptions::default()
    };
    let all = estimate_static_context_tokens(&options_with(&tools));
    let initial = estimate_static_context_tokens(&options_with(&loading.initial_tools(&[], &[], &[])));
    assert!(initial * 5.0 < all, "{initial} tokens up front instead of {all}");
    assert!(loading.loader.description().contains("- tool_3: Does thing 3."));
}

/// ts: catalog summaries keep the first sentence and stay short
#[test]
fn catalog_summaries_keep_the_first_sentence_and_stay_short() {
    assert_eq!(on_demand_tool_summary("Render a chart.  Use it often."), "Render a chart.");
    let long = on_demand_tool_summary(&format!("{}end.", "word ".repeat(40)));
    assert!(aiden_core::utf16_len(&long) <= 90);
    assert!(long.ends_with('…'));
}

/// ts: a tool's own routing line reaches the load_tools catalog whole, with when to use it
#[test]
fn a_tools_own_routing_line_reaches_the_load_tools_catalog_whole_with_when_to_use_it() {
    let routing = "Keep a live page in this workspace; use when the person wants something to come back to, like a pull request board or a release checklist.";
    assert!(routing.len() > 90);
    let declared = declare_on_demand_summary(
        FixtureTool::plain("keep_page", &format!("Pages persist. {}", "Long guidance. ".repeat(20))),
        routing,
    )
    .unwrap();
    let loading = create_on_demand_tools(
        &[FixtureTool::plain("read_file", "Read."), declared],
        &HashSet::from(["keep_page".to_owned()]),
    )
    .unwrap();
    assert!(loading.loader.description().contains(&format!("- keep_page: {routing}")));
    assert!(declare_on_demand_summary(FixtureTool::plain("a", "A."), "  ").is_err());
    assert!(
        declare_on_demand_summary(FixtureTool::plain("b", "B."), &"x".repeat(MAX_ON_DEMAND_ROUTING_CHARACTERS + 1))
            .is_err()
    );
}

/// ts: a preloaded tool is declared from the start without a load, and a chat mode that preloads every turn keeps one tool list
#[test]
fn a_preloaded_tool_is_declared_from_the_start_without_a_load_and_a_chat_mode_that_preloads_every_turn_keeps_one_tool_list()
 {
    let tools = vec![
        FixtureTool::plain("read_file", "Read."),
        FixtureTool::plain("render_chart", "Chart."),
        FixtureTool::plain("make_schedule", "Schedule."),
    ];
    let loading = create_on_demand_tools(&tools, &on_demand_names()).unwrap();
    let declared = |messages: &[AgentMessage], preload: &[&str], before: &[&str]| {
        names(&loading.initial_tools(
            messages,
            &preload.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>(),
            &before.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>(),
        ))
    };
    assert_eq!(declared(&[], &["render_chart"], &[]), vec!["read_file", LOAD_TOOLS_TOOL_NAME, "render_chart"]);
    // A name the chat was not given is never declared by preloading it, nor by an old record.
    assert_eq!(declared(&[], &["run_anything"], &["run_anything"]), vec!["read_file", LOAD_TOOLS_TOOL_NAME]);

    // A design chat preloads render_chart every turn; it then loads make_schedule.
    let history = vec![
        AgentMessage::user_text("plan", 1.0),
        AgentMessage::Assistant(faux_assistant_message(
            vec![faux_tool_call(
                "call",
                LOAD_TOOLS_TOOL_NAME,
                json!({ "names": ["make_schedule"] }).as_object().unwrap().clone(),
            )],
            StopReason::ToolUse,
            1.0,
        )),
    ];
    let first = declared(&[], &["render_chart"], &[]);
    let second = declared(&history, &["render_chart"], &first[2..].iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!(second, vec!["read_file", LOAD_TOOLS_TOOL_NAME, "render_chart", "make_schedule"]);
}

/// ts: a chat whose next turn preloads tools, and the turn after that, never reorder or drop what was declared before
#[test]
fn a_chat_whose_next_turn_preloads_tools_and_the_turn_after_that_never_reorder_or_drop_what_was_declared_before() {
    let tools = vec![
        FixtureTool::plain("read_file", "Read."),
        FixtureTool::plain("render_ui", "UI."),
        FixtureTool::plain("render_artifact", "HTML."),
        FixtureTool::plain("visualize_guide", "Guide."),
        FixtureTool::plain("make_schedule", "Schedule."),
    ];
    let visual = ["render_ui", "render_artifact", "visualize_guide"];
    let set: HashSet<String> = visual.iter().copied().chain(["make_schedule"]).map(str::to_owned).collect();
    let loading = create_on_demand_tools(&tools, &set).unwrap();
    // Each turn reads the list the previous turn recorded on the journal branch, as a chat run does.
    let mut branch: Vec<Vec<String>> = Vec::new();
    let mut turn = |messages: &[AgentMessage], preload: &[&str]| {
        let declared_before = branch.last().cloned().unwrap_or_default();
        let declared = loading.initial_tools(
            messages,
            &preload.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>(),
            &declared_before,
        );
        let recorded = on_demand_declared_names(&declared, &loading.on_demand);
        branch.push(recorded);
        names(&declared)
    };
    let is_prefix = |earlier: &[String], later: &[String]| {
        earlier.iter().enumerate().all(|(index, name)| later.get(index) == Some(name))
    };

    // Turn 1 loads make_schedule; turn 2 is a /visualize turn that calls only render_ui; turn 3 is an ordinary turn.
    let loaded = vec![
        AgentMessage::user_text("plan", 1.0),
        AgentMessage::Assistant(faux_assistant_message(
            vec![faux_tool_call(
                "call",
                LOAD_TOOLS_TOOL_NAME,
                json!({ "names": ["make_schedule"] }).as_object().unwrap().clone(),
            )],
            StopReason::ToolUse,
            1.0,
        )),
    ];
    let before = turn(&loaded, &[]);
    let visualizing = turn(&loaded, &visual);
    let called = {
        let mut messages = loaded.clone();
        messages.push(AgentMessage::Assistant(faux_assistant_message(
            vec![faux_tool_call("call-2", "render_ui", Object::new())],
            StopReason::ToolUse,
            2.0,
        )));
        messages
    };
    let after = turn(&called, &[]);

    assert_eq!(before, vec!["read_file", LOAD_TOOLS_TOOL_NAME, "make_schedule"]);
    assert!(is_prefix(&before, &visualizing), "the /visualize turn only adds at the end: {}", visualizing.join(", "));
    for name in visual {
        assert!(visualizing.contains(&name.to_owned()), "{name} is declared without a load");
    }
    assert_eq!(after, visualizing, "the turn after keeps every preloaded tool where it was, called or not");

    // A chat with no record yet (its first journaled turn) still never puts a preload before a used tool.
    let fresh =
        names(&loading.initial_tools(&called, &visual.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>(), &[]));
    assert!(fresh.iter().position(|name| name == "make_schedule") < fresh.iter().position(|name| name == "render_ui"));
}
