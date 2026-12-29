//! port-of: main/services/on-demand-tools.test.ts
//!
//! Every case drives the real `OnDemandTools` controller (including through `RuntimeHarness`,
//! generative UI load notes, and the design-chat canvas everyday/on-demand tool split).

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

fn admitted_genui_tools() -> Vec<AdmittedTool> {
    use aiden_extensions::generative_ui::{GenerativeUiExtensionOptions, create_generative_ui_extension_runtime};
    use aiden_genui_core::guide::visualize_guide_load_notes;
    use aiden_genui_core::visual_routing::DesignCanvasState;

    let runtime = create_generative_ui_extension_runtime(GenerativeUiExtensionOptions {
        workspace_root: None,
        artifact_namespace: "ns".to_owned(),
        existing_chat_html_bytes: 0,
        existing_chat_html_count: 0,
        existing_chat_ui_count: 0,
        prefer_artifact_this_turn: false,
        on_request: false,
        remote_audience: false,
        design_canvas: DesignCanvasState::Off,
        workspace_artifacts: false,
        images: false,
        on_artifact: Arc::new(|_, _, _, _| Ok(true)),
        on_ui_visual: Some(Arc::new(|_, _| Ok(true))),
    });
    let to_load_notes = |modules: &[&str]| -> Vec<aiden_chat_orchestration::prompt::on_demand::OnDemandLoadNote> {
        visualize_guide_load_notes(modules, true)
            .into_iter()
            .map(|n| {
                let key = n.key.clone();
                let heading = Some(n.heading.clone());
                aiden_chat_orchestration::prompt::on_demand::OnDemandLoadNote {
                    key,
                    heading,
                    text: Arc::new(move || n.render()),
                }
            })
            .collect()
    };
    runtime
        .extension
        .tools()
        .into_iter()
        .map(|tool| {
            let mut admitted = AdmittedTool::new(tool);
            match admitted.name() {
                "render_ui" => {
                    admitted.on_demand_summary =
                        Some("Draw a native visual inside the reply; use when showing charts, stats, tables, or interactive controls.".to_owned());
                    admitted.on_demand_load_notes = to_load_notes(&["catalog"]);
                }
                "render_artifact" => {
                    admitted.on_demand_summary =
                        Some("Draw a sandboxed HTML visual inside the reply; use when custom canvas, 3D, or Plotly is needed.".to_owned());
                    admitted.on_demand_load_notes = to_load_notes(&["design", "html", "charts", "interactive"]);
                }
                _ => {}
            }
            admitted
        })
        .collect()
}

/// ts: visual and design tools tell the model when to load them, without a cut-off line
#[test]
fn visual_and_design_tools_tell_the_model_when_to_load_them_without_a_cut_off_line() {
    let mut render_ui = admitted_genui_tools().into_iter().find(|t| t.name() == "render_ui").unwrap();
    render_ui.on_demand_summary =
        Some("Draw a visual with native components; use when showing charts, stats, tables, or controls.".to_owned());
    let mut design_mode = FixtureTool::plain("design_mode", "Ask to open the design canvas.");
    design_mode.on_demand_summary =
        Some("Ask to open design mode; use when designing app screens, whole pages, or several directions.".to_owned());
    let tools = vec![FixtureTool::plain("read_file", "Read."), render_ui, design_mode];
    let names_set: HashSet<String> = ["render_ui", "design_mode"].into_iter().map(str::to_owned).collect();
    let loading = create_on_demand_tools(&tools, &names_set).unwrap();
    let lines: Vec<&str> = loading
        .loader
        .description()
        .lines()
        .filter(|line| line.starts_with("- render_ui:") || line.starts_with("- design_mode:"))
        .collect();
    assert_eq!(lines.len(), 2);
    for line in &lines {
        assert!(line.contains("use when"), "{line}");
        assert!(!line.ends_with('…'), "{line}");
    }
    let design_line = lines.iter().find(|l| l.starts_with("- design_mode:")).unwrap();
    assert!(design_line.contains("app screens") || design_line.contains("several directions"), "{design_line}");
}

/// ts: a design chat starts with the everyday canvas tools and loads the page and duplicate tools when it needs them
#[test]
fn a_design_chat_starts_with_the_everyday_canvas_tools_and_loads_the_page_and_duplicate_tools_when_it_needs_them() {
    use aiden_chat_orchestration::prompt::on_demand::{
        DESIGN_CANVAS_EVERYDAY_TOOL_NAMES, DESIGN_CANVAS_ON_DEMAND_TOOL_NAMES, apply_design_canvas_on_demand_summaries,
        default_on_demand_tool_names,
    };

    // 4a: design_inspect, where design_app is offered, is an everyday tool too.
    let mut canvas: Vec<AdmittedTool> = DESIGN_CANVAS_EVERYDAY_TOOL_NAMES
        .iter()
        .chain(DESIGN_CANVAS_ON_DEMAND_TOOL_NAMES.iter())
        .map(|name| {
            let description = match *name {
                "canvas_page" => "Add, rename, duplicate (with everything on it), delete (with its frames; never the last), move (step -1 or 1), show, or use (make it this chat's own page and show it) a design canvas page, named by name or id.",
                "canvas_duplicate" => "Copy any frame beside it (right unless side says). A group or artboard comes with its members and the arrows between them.",
                _ => "Design canvas tool.",
            };
            FixtureTool::plain(name, description)
        })
        .collect();
    canvas = apply_design_canvas_on_demand_summaries(canvas);

    let mut all_tools = vec![FixtureTool::plain("read_file", "Read.")];
    all_tools.extend(canvas);
    let loading = create_on_demand_tools(&all_tools, &default_on_demand_tool_names()).unwrap();

    let first = names(&loading.initial_tools(&[], &[], &[]));
    for everyday in
        ["canvas_read", "canvas_place_frame", "canvas_update_frame", "canvas_build", "canvas_inspect", "design_inspect"]
    {
        assert!(first.iter().any(|name| name == everyday), "{everyday} is declared from the start");
    }
    assert!(!first.iter().any(|name| name == "canvas_page") && !first.iter().any(|name| name == "canvas_duplicate"));

    let lines: Vec<&str> = loading
        .loader
        .description()
        .lines()
        .filter(|line| line.starts_with("- canvas_page:") || line.starts_with("- canvas_duplicate:"))
        .collect();
    assert_eq!(lines.len(), 2);
    for line in &lines {
        assert!(!line.ends_with('…'), "each has a whole catalog line: {line}");
    }

    let loaded = vec![AgentMessage::Assistant(faux_assistant_message(
        vec![faux_tool_call(
            "1",
            LOAD_TOOLS_TOOL_NAME,
            json!({ "names": ["canvas_duplicate"] }).as_object().unwrap().clone(),
        )],
        StopReason::ToolUse,
        1.0,
    ))];
    let later = names(&loading.initial_tools(&loaded, &[], &[]));
    assert!(later.iter().any(|name| name == "canvas_duplicate") && !later.iter().any(|name| name == "canvas_page"));
}

/// ts: loading a visual tool answers with its guide in the same step, and a guide part two loaded tools share comes once
#[tokio::test]
async fn loading_a_visual_tool_answers_with_its_guide_in_the_same_step_and_a_guide_part_two_loaded_tools_share_comes_once()
 {
    let mut tools = vec![FixtureTool::plain("read_file", "Read.")];
    tools.extend(admitted_genui_tools());
    let loading =
        create_on_demand_tools(&tools, &aiden_chat_orchestration::prompt::on_demand::default_on_demand_tool_names())
            .unwrap();
    let answer = |names: Vec<&str>| {
        let loader = loading.loader.clone();
        let owned: Vec<String> = names.into_iter().map(str::to_owned).collect();
        async move {
            let res = loader
                .execute(
                    "load",
                    json!({ "names": owned }).as_object().unwrap().clone(),
                    CancelSignal::new(),
                    ToolUpdates::new(),
                )
                .await
                .unwrap();
            res.content
                .into_iter()
                .filter_map(|p| match p {
                    aiden_pi_ai::Content::Text(t) => Some(t.text),
                    _ => None,
                })
                .collect::<String>()
        }
    };

    let ui = answer(vec!["render_ui"]).await;
    assert!(ui.starts_with("Loaded render_ui, preview_visual."), "{ui}");
    assert!(ui.contains("Aiden UI catalog (render_ui)"));
    assert!(ui.contains("do not call visualize_guide"));
    assert!(!ui.contains("## HTML structure"));

    let html = answer(vec!["render_artifact"]).await;
    assert!(html.contains("## HTML structure"));
    assert!(html.contains("## Charts"));
    assert!(!html.contains("Aiden UI catalog"));

    let both = answer(vec!["render_ui", "render_artifact"]).await;
    assert_eq!(both.matches("do not call visualize_guide").count(), 1, "the guide's lead-in appears once");
    assert!(both.find("Aiden UI catalog").unwrap() < both.find("## HTML structure").unwrap());

    let guide = answer(vec!["visualize_guide"]).await;
    assert_eq!(guide, "Loaded visualize_guide. Call it from your next step.");
}

/// ts: a load answer leaves out the guide parts the chat has already read, and its lead-in goes with what is sent
#[tokio::test]
async fn a_load_answer_leaves_out_the_guide_parts_the_chat_has_already_read_and_its_lead_in_goes_with_what_is_sent() {
    let mut tools = vec![FixtureTool::plain("read_file", "Read.")];
    tools.extend(admitted_genui_tools());
    let loading =
        create_on_demand_tools(&tools, &aiden_chat_orchestration::prompt::on_demand::default_on_demand_tool_names())
            .unwrap();
    let guide_tool = tools.iter().find(|t| t.name() == "visualize_guide").unwrap().tool.clone();
    let read_res = guide_tool
        .execute(
            "guide",
            json!({ "modules": ["design", "html"] }).as_object().unwrap().clone(),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    let messages = vec![
        AgentMessage::user_text("chart it", 1.0),
        AgentMessage::Assistant(faux_assistant_message(
            vec![faux_tool_call(
                "guide",
                "visualize_guide",
                json!({ "modules": ["design", "html"] }).as_object().unwrap().clone(),
            )],
            StopReason::ToolUse,
            2.0,
        )),
        AgentMessage::ToolResult(aiden_agent_core::AgentToolResultMessage {
            tool_call_id: "guide".to_owned(),
            tool_name: "visualize_guide".to_owned(),
            content: read_res.content,
            details: None,
            is_error: false,
            timestamp: 2.0,
            duration_ms: None,
            usage: None,
        }),
    ];
    let before = names(&loading.initial_tools(&messages, &[], &[]));
    assert!(before.contains(&"visualize_guide".to_owned()));

    let res = loading
        .loader
        .execute(
            "load",
            json!({ "names": ["render_artifact"] }).as_object().unwrap().clone(),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    let html: String = res
        .content
        .into_iter()
        .filter_map(|p| match p {
            aiden_pi_ai::Content::Text(t) => Some(t.text),
            _ => None,
        })
        .collect();
    assert!(!html.contains("## Design"), "the design part was read through visualize_guide");
    assert!(!html.contains("## HTML structure"));
    assert!(html.contains("## Charts") && html.contains("## Interactivity"));
    assert_eq!(html.matches("do not call visualize_guide").count(), 1);
}

/// rust-only: v0.74's `on-demand-tools.test.ts:516`, loading or calling a drawing tool also declares preview_visual from the next step, and only when the chat has it
#[tokio::test]
async fn loading_or_calling_a_drawing_tool_also_declares_preview_visual_from_the_next_step() {
    let mut tools = vec![FixtureTool::plain("read_file", "Read.")];
    tools.extend(admitted_genui_tools());
    let loading =
        create_on_demand_tools(&tools, &aiden_chat_orchestration::prompt::on_demand::default_on_demand_tool_names())
            .unwrap();
    let res = loading
        .loader
        .execute(
            "load",
            json!({ "names": ["render_artifact"] }).as_object().unwrap().clone(),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    let text: String = res
        .content
        .into_iter()
        .filter_map(|p| match p {
            aiden_pi_ai::Content::Text(t) => Some(t.text),
            _ => None,
        })
        .collect();
    assert!(text.starts_with("Loaded render_artifact, preview_visual. Call them from your next step."), "{text}");

    let messages_loaded = vec![
        AgentMessage::user_text("chart it", 1.0),
        AgentMessage::Assistant(faux_assistant_message(
            vec![faux_tool_call(
                "load-1",
                "load_tools",
                json!({ "names": ["render_artifact"] }).as_object().unwrap().clone(),
            )],
            StopReason::ToolUse,
            2.0,
        )),
    ];
    let loaded_names = names(&loading.initial_tools(&messages_loaded, &[], &[]));
    assert_eq!(&loaded_names[loaded_names.len() - 2..], &["render_artifact", "preview_visual"]);

    let messages_called = vec![
        AgentMessage::user_text("chart it", 1.0),
        AgentMessage::Assistant(faux_assistant_message(
            vec![faux_tool_call("call-1", "render_ui", Object::new())],
            StopReason::ToolUse,
            2.0,
        )),
    ];
    let called_names = names(&loading.initial_tools(&messages_called, &[], &[]));
    assert_eq!(&called_names[called_names.len() - 2..], &["render_ui", "preview_visual"]);

    // Loading preview_visual alone brings no drawing tool.
    let messages_preview = vec![
        AgentMessage::user_text("check", 1.0),
        AgentMessage::Assistant(faux_assistant_message(
            vec![faux_tool_call(
                "load-2",
                "load_tools",
                json!({ "names": ["preview_visual"] }).as_object().unwrap().clone(),
            )],
            StopReason::ToolUse,
            2.0,
        )),
    ];
    let preview_names = names(&loading.initial_tools(&messages_preview, &[], &[]));
    assert!(!preview_names.iter().any(|n| n == "render_artifact" || n == "render_ui"));
}
