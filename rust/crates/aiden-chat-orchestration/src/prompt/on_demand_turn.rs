//! On-demand tools in a workspace chat turn (`llm-client.ts` `start`, `chat-prompt-assembly.ts`).
//!
//! A turn whose tools include `codemode` declares its everyday tools and `load_tools`; the rest of
//! [`super::ON_DEMAND_TOOL_NAMES`] is declared from the step after the model loads or calls it, and
//! stays declared for the chat. Nothing here grants a tool: the turn admits, approves and runs
//! every tool as before.

use std::sync::{Arc, Mutex, PoisonError};

use aiden_agent_core::{AgentContext, AgentMessage, AgentTool};
use aiden_agent_runtime::{RuntimeExtension, SessionPort, without_system_prompt};
use aiden_compaction::visible_projection::on_demand_declared_of_branch;
use aiden_extensions::advisor::ADVISOR_TOOL_NAME;
use aiden_extensions::chat_turn_tool_policy::{
    PREVIEW_VISUAL_TOOL_NAME, RENDER_ARTIFACT_TOOL_NAME, RENDER_UI_TOOL_NAME, WORKSPACE_ARTIFACT_TOOL_NAME,
};
use aiden_extensions::rpiv_todo::TODO_TOOL_NAME;
use aiden_genui_core::guide::visualize_guide_load_notes;
use aiden_json::Value;

use super::on_demand::{
    AdmittedTool, ON_DEMAND_DECLARED_ENTRY, OnDemandLoadNote, OnDemandTools, create_on_demand_tools,
    declare_on_demand_load_notes, declare_on_demand_summary, default_on_demand_tool_names, design_canvas_catalog_line,
    has_on_demand_load_notes, on_demand_declared_names,
};
use crate::app_tools::app_tool_summary;

const VISUALIZE_GUIDE_TOOL_NAME: &str = "visualize_guide";
const DESIGN_MODE_TOOL_NAME: &str = "design_mode";

/// main: rpiv-todo/extension.ts `createTodoExtensionRuntime`.
const TODO_LINE: &str = "Manage multi-step task checklist (3+ checkpoints)";
/// main: advisor-runtime.ts `createExtension`.
const ADVISOR_LINE: &str = "Ask a stronger model";
/// main: web-search.ts `createTool`.
const WEB_SEARCH_LINE: &str = "Search the web";
/// main: memory-context.ts `createMemoryExtension`.
const RECALL_MEMORY_LINE: &str = "Search saved memory";
const REMEMBER_FACT_LINE: &str = "Save a memory fact";
const FORGET_FACT_LINE: &str = "Delete a memory fact";

/// The tools whose extension's prompt comes with the load, and the note's key there.
const GUIDANCE_ON_LOAD: [(&str, &str); 2] =
    [(TODO_TOOL_NAME, "aiden.rpiv.todo.guidance"), (ADVISOR_TOOL_NAME, "aiden.rpiv.advisor.guidance")];

/// main: aiden-ui-tool.ts `createRenderUiTool`.
const RENDER_UI_LINE: &str = "Draw charts, stats, tables or checklists inside your reply with Aiden's own components; use when a visual answers better than prose.";
/// main: generative-ui-extension.ts, a chat that also has `render_ui`.
const RENDER_ARTIFACT_BESIDE_UI_LINE: &str = "Draw custom HTML/JS inside your reply; use only for what render_ui cannot draw, such as canvas drawing, simulations, 3D or Plotly.";
/// main: generative-ui-extension.ts, a chat without `render_ui`.
const RENDER_ARTIFACT_LINE: &str =
    "Draw an HTML/JS chart, diagram or widget inside your reply; use when a visual answers better than prose.";
/// main: preview-visual-tool.ts `createPreviewVisualTool`.
const PREVIEW_VISUAL_LINE: &str =
    "Look at a visual you drew in this reply: its picture, height and errors; check a complex one once.";
/// main: generative-ui-extension.ts `createVisualizeGuideTool`, with inline visuals.
const VISUALIZE_GUIDE_LINE: &str = "Read how to build inline visuals and artifact pages; call it before your first render_ui or render_artifact in a chat.";
/// main: generative-ui-extension.ts `createVisualizeGuideTool`, artifact pages only.
const VISUALIZE_GUIDE_PAGES_LINE: &str =
    "Read the markup guide for workspace_artifact pages; call it before your first page in a chat.";
/// main: workspace-artifacts/tool.ts `createWorkspaceArtifactTool`.
const WORKSPACE_ARTIFACT_LINE: &str = "Keep a live page in this workspace's Artifacts tab; use when the person wants something to come back to, like a pull request board or checklist.";
/// main: design-canvas/design-mode-tool.ts `createDesignModeTool`.
const DESIGN_MODE_LINE: &str = "Ask to open the design canvas; use when the person wants whole pages, app screens or several directions to compare side by side.";
/// main: generative-ui-extension.ts `RENDER_ARTIFACT_GUIDE_MODULES`.
const RENDER_ARTIFACT_GUIDE_MODULES: [&str; 4] = ["design", "html", "charts", "interactive"];

/// The tool's own `load_tools` line (`declareOnDemandSummary`), if main declares one.
fn catalog_line(name: &str, render_ui: bool, inline_visuals: bool) -> Option<&'static str> {
    match name {
        RENDER_UI_TOOL_NAME => Some(RENDER_UI_LINE),
        RENDER_ARTIFACT_TOOL_NAME if render_ui => Some(RENDER_ARTIFACT_BESIDE_UI_LINE),
        RENDER_ARTIFACT_TOOL_NAME => Some(RENDER_ARTIFACT_LINE),
        PREVIEW_VISUAL_TOOL_NAME => Some(PREVIEW_VISUAL_LINE),
        VISUALIZE_GUIDE_TOOL_NAME if inline_visuals => Some(VISUALIZE_GUIDE_LINE),
        VISUALIZE_GUIDE_TOOL_NAME => Some(VISUALIZE_GUIDE_PAGES_LINE),
        WORKSPACE_ARTIFACT_TOOL_NAME => Some(WORKSPACE_ARTIFACT_LINE),
        DESIGN_MODE_TOOL_NAME => Some(DESIGN_MODE_LINE),
        TODO_TOOL_NAME => Some(TODO_LINE),
        ADVISOR_TOOL_NAME => Some(ADVISOR_LINE),
        "web_search" => Some(WEB_SEARCH_LINE),
        "recall_memory" => Some(RECALL_MEMORY_LINE),
        "remember_fact" => Some(REMEMBER_FACT_LINE),
        "forget_fact" => Some(FORGET_FACT_LINE),
        _ => app_tool_summary(name).or_else(|| design_canvas_catalog_line(name)),
    }
}

/// The guide parts sent with the tool when it loads (`declareOnDemandLoadNotes`).
fn load_notes(name: &str, inline_visuals: bool) -> Vec<OnDemandLoadNote> {
    let modules: &[&str] = match name {
        RENDER_ARTIFACT_TOOL_NAME => &RENDER_ARTIFACT_GUIDE_MODULES,
        RENDER_UI_TOOL_NAME | WORKSPACE_ARTIFACT_TOOL_NAME => &["catalog"],
        _ => return Vec::new(),
    };
    visualize_guide_load_notes(modules, inline_visuals)
        .into_iter()
        .map(|note| OnDemandLoadNote {
            key: note.key.clone(),
            heading: Some(note.heading.clone()),
            text: Arc::new(move || note.render()),
        })
        .collect()
}

/// What the extension that brings the tool says of it, sent when the tool loads.
fn guidance_note(name: &str, extensions: &[Arc<dyn RuntimeExtension>]) -> Option<OnDemandLoadNote> {
    let (_, key) = GUIDANCE_ON_LOAD.into_iter().find(|(tool, _)| *tool == name)?;
    let brings = |extension: &&Arc<dyn RuntimeExtension>| extension.tools().iter().any(|tool| tool.name() == name);
    let prompt = extensions.iter().find(brings)?.system_prompt()?;
    Some(OnDemandLoadNote { key: key.to_owned(), heading: None, text: Arc::new(move || prompt.clone()) })
}

fn admitted(tools: &[Arc<dyn AgentTool>], extensions: &[Arc<dyn RuntimeExtension>]) -> Vec<AdmittedTool> {
    let offered = |name: &str| tools.iter().any(|tool| tool.name() == name);
    let (render_ui, inline_visuals) = (offered(RENDER_UI_TOOL_NAME), offered(RENDER_ARTIFACT_TOOL_NAME));
    tools
        .iter()
        .map(|tool| {
            let mut entry = AdmittedTool::new(tool.clone());
            let name = tool.name();
            if let Some(line) = catalog_line(name, render_ui, inline_visuals) {
                entry = declare_on_demand_summary(entry.clone(), line).unwrap_or(entry);
            }
            let mut notes = load_notes(name, inline_visuals);
            notes.extend(guidance_note(name, extensions));
            declare_on_demand_load_notes(entry, notes)
        })
        .collect()
}

fn executable(tools: Vec<AdmittedTool>) -> Vec<Arc<dyn AgentTool>> {
    tools.into_iter().map(|entry| entry.tool).collect()
}

/// One turn's held-back tools.
pub(crate) struct TurnOnDemandTools {
    tools: OnDemandTools,
    preload: Vec<String>,
    /// The list the chat's journal last recorded (`onDemandDeclaredRecord.recorded`).
    recorded: Mutex<Vec<String>>,
}

impl TurnOnDemandTools {
    /// Holds back the on-demand tools in `tools`, the turn's final admitted inventory. `None`
    /// without `codemode`, or when the turn has none of them. `preload` names those declared from
    /// the start (`preloadedVisualToolNames`); `extensions` are the turn's, for the guidance that comes
    /// with a load.
    pub(crate) fn of_turn(
        tools: &[Arc<dyn AgentTool>],
        extensions: &[Arc<dyn RuntimeExtension>],
        preload: &[&str],
    ) -> Option<Arc<Self>> {
        if !tools.iter().any(|tool| tool.name() == "codemode") {
            return None;
        }
        let tools = create_on_demand_tools(&admitted(tools, extensions), &default_on_demand_tool_names())?;
        Some(Arc::new(Self {
            tools,
            preload: preload.iter().map(|&name| name.to_owned()).collect(),
            recorded: Mutex::default(),
        }))
    }

    /// The turn's extensions, those silenced whose prompt `load_tools` answers with: every tool they bring
    /// is held back and carries its guidance (`chat-prompt-assembly.ts` `effectiveExtensions`).
    pub(crate) fn without_deferred_guidance(
        &self,
        extensions: Vec<Arc<dyn RuntimeExtension>>,
    ) -> Vec<Arc<dyn RuntimeExtension>> {
        let waits = |name: &str| {
            self.tools.on_demand.iter().any(|entry| entry.name() == name && has_on_demand_load_notes(entry))
        };
        extensions
            .into_iter()
            .map(|extension| {
                let tools = extension.tools();
                let told_on_load = !tools.is_empty() && tools.iter().all(|tool| waits(tool.name()));
                if told_on_load { without_system_prompt(extension) } else { extension }
            })
            .collect()
    }

    /// The tools the transcript head declares, fixed for the chat (`headTools`).
    pub(crate) fn head_tools(&self) -> Vec<Arc<dyn AgentTool>> {
        executable(self.tools.head_tools.clone())
    }

    /// The tools a run with no history can call (`toolsFor([], preload)`).
    pub(crate) fn first_tools(&self) -> Vec<Arc<dyn AgentTool>> {
        executable(self.tools.initial_tools(&[], &self.preload, &[]))
    }

    /// Held-back tools a codemode script can still call (`onDemandCallable`).
    pub(crate) fn callable(&self) -> Vec<Arc<dyn AgentTool>> {
        self.tools
            .on_demand
            .iter()
            .map(|entry| entry.tool.clone())
            .filter(|tool| aiden_agent_runtime::codemode::is_pi_codemode_callable(tool.as_ref()))
            .collect()
    }

    /// The tools this run starts with over the chat's journaled `history`: those it loaded, called
    /// or was given before stay declared, in the place an earlier run declared them. Journals the
    /// list when it changed.
    pub(crate) async fn start(&self, journal: &dyn SessionPort, history: &[AgentMessage]) -> Vec<Arc<dyn AgentTool>> {
        let before = journal.branch().await.map(|branch| on_demand_declared_of_branch(&branch)).unwrap_or_default();
        let tools = self.tools.initial_tools(history, &self.preload, &before);
        let now = on_demand_declared_names(&tools, &self.tools.on_demand);
        if now != before {
            record(journal, &now).await;
        }
        *self.recorded.lock().unwrap_or_else(PoisonError::into_inner) = now;
        executable(tools)
    }

    /// Declares the tools the transcript has loaded or called since the last step.
    pub(crate) fn prepare(&self, mut context: AgentContext) -> AgentContext {
        let current: Vec<AdmittedTool> = context.tools.iter().cloned().map(AdmittedTool::new).collect();
        if let Some(next) = self.tools.prepare(&context.messages, &current) {
            context.tools.extend(executable(next.into_iter().skip(current.len()).collect()));
        }
        context
    }

    /// Journals the list again when the run grew it, inside the turn's own envelope.
    pub(crate) async fn finish(&self, journal: &dyn SessionPort) {
        let now = self.tools.declared_names();
        let grew = *self.recorded.lock().unwrap_or_else(PoisonError::into_inner) != now;
        if grew {
            record(journal, &now).await;
        }
    }
}

async fn record(journal: &dyn SessionPort, names: &[String]) {
    let data: Value = aiden_json::json!({ "names": names });
    // A record that cannot be written only costs the next run its order: the tools the chat
    // loaded are still found in its messages.
    drop(journal.append_custom_entry(ON_DEMAND_DECLARED_ENTRY, data).await);
}

#[cfg(test)]
mod tests {
    use aiden_agent_core::{CancelSignal, SpecTool, ToolUpdates};
    use aiden_extensions::rpiv_todo::{TodoState, create_todo_extension_runtime};
    use aiden_json::json;
    use aiden_pi_ai::{AssistantMessage, Content, ToolCall};
    use aiden_tools::seam::{ToolError, ToolSpec};

    use super::*;

    const HELD_BACK: [(&str, &str); 5] = [
        ("todo", "Manage multi-step task checklist (3+ checkpoints)"),
        ("web_search", "Search the web"),
        ("recall_memory", "Search saved memory"),
        ("remember_fact", "Save a memory fact"),
        ("forget_fact", "Delete a memory fact"),
    ];

    fn tool(name: &str) -> Arc<dyn AgentTool> {
        Arc::new(SpecTool(ToolSpec::new(name, Arc::new(|_, _| Err(ToolError::new("not run"))))))
    }

    fn todo_extension() -> Arc<dyn RuntimeExtension> {
        create_todo_extension_runtime(TodoState { tasks: Vec::new(), next_id: 1 }, None)
            .expect("the todo runtime")
            .extension
    }

    fn turn() -> (Arc<TurnOnDemandTools>, Arc<dyn RuntimeExtension>) {
        let todo = todo_extension();
        let mut tools: Vec<_> = ["read_file", "codemode"].into_iter().map(tool).collect();
        tools.extend(todo.tools());
        tools.extend(HELD_BACK.iter().skip(1).map(|(name, _)| tool(name)));
        let held = TurnOnDemandTools::of_turn(&tools, std::slice::from_ref(&todo), &[]).expect("a turn with codemode");
        (held, todo)
    }

    fn names(tools: &[Arc<dyn AgentTool>]) -> Vec<&str> {
        tools.iter().map(|tool| tool.name()).collect()
    }

    /// v0.75: todo, web_search, and memory tools are on-demand and todo delivers its guidance on load
    #[tokio::test]
    async fn todo_web_search_and_memory_wait_for_a_load_and_todo_is_explained_with_it() {
        let (held, todo) = turn();
        let first = held.first_tools();
        assert_eq!(names(&first), ["read_file", "codemode", "load_tools"]);
        let list = HELD_BACK.map(|(name, line)| format!("- {name}: {line}")).join("\n");
        let loader = first.last().expect("the loader");
        assert_eq!(loader.description(), format!("Load tools by name (usable next step):\n{list}"));

        let guidance = todo.system_prompt().expect("the todo guidance");
        assert!(guidance.contains("at least three distinct, verifiable checkpoints"));
        let Value::Object(arguments) = json!({ "names": ["todo"] }) else { unreachable!() };
        let answer = loader.execute("load-todo", arguments, CancelSignal::new(), ToolUpdates::new()).await;
        let answer = answer.expect("the answer");
        let [Content::Text(text)] = answer.content.as_slice() else { panic!("one text: {:?}", answer.content) };
        assert_eq!(text.text, format!("Loaded todo. Call it from your next step.\n\n{guidance}"));
    }

    #[test]
    fn an_extension_the_load_explains_says_nothing_before_it_and_keeps_its_tools() {
        let (held, todo) = turn();
        let quiet = held.without_deferred_guidance(vec![todo.clone()]);
        assert_eq!((quiet[0].id(), quiet[0].system_prompt()), (todo.id(), None));
        assert_eq!(names(&quiet[0].tools()), ["todo"]);
        assert_eq!(quiet[0].observes_runtime_events(), todo.observes_runtime_events());

        // Without the todo tool behind the loader the prompt still says it.
        let other = TurnOnDemandTools::of_turn(&[tool("codemode"), tool("web_search")], &[], &[]).expect("held back");
        assert!(other.without_deferred_guidance(vec![todo])[0].system_prompt().is_some());
    }

    /// A chat from before v0.75 called these tools with no load and no record of it.
    #[tokio::test]
    async fn an_old_chat_that_used_such_a_tool_keeps_it_declared() {
        let (held, _) = turn();
        let mut called = AssistantMessage::pending(&aiden_agent_core::unknown_model(), 1.0);
        called.content = ["web_search", "todo"]
            .map(|name| {
                Content::ToolCall(ToolCall {
                    id: format!("call-{name}"),
                    name: name.to_owned(),
                    arguments: aiden_json::Object::new(),
                    thought_signature: None,
                    namespace: None,
                    arguments_error: None,
                })
            })
            .into();
        let journal = aiden_agent_testkit::memory_session("chat-1");
        let history = [AgentMessage::Assistant(called)];
        let expected = ["read_file", "codemode", "load_tools", "web_search", "todo"];
        assert_eq!(names(&held.start(journal.as_ref(), &history).await), expected);
        // Once the call is gone from the context, the record still declares them, in the same order.
        assert_eq!(names(&held.start(journal.as_ref(), &[]).await), expected);
    }
}
