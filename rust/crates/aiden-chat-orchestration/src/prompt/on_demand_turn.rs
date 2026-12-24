//! On-demand tools in a workspace chat turn (`llm-client.ts` `start`, `chat-prompt-assembly.ts`).
//!
//! A turn whose tools include `codemode` declares its everyday tools and `load_tools`; the rest of
//! [`super::ON_DEMAND_TOOL_NAMES`] is declared from the step after the model loads or calls it, and
//! stays declared for the chat. Nothing here grants a tool: the turn admits, approves and runs
//! every tool as before.

use std::sync::{Arc, Mutex, PoisonError};

use aiden_agent_core::{AgentContext, AgentMessage, AgentTool};
use aiden_agent_runtime::SessionPort;
use aiden_compaction::visible_projection::on_demand_declared_of_branch;
use aiden_extensions::chat_turn_tool_policy::{
    PREVIEW_VISUAL_TOOL_NAME, RENDER_ARTIFACT_TOOL_NAME, RENDER_UI_TOOL_NAME, WORKSPACE_ARTIFACT_TOOL_NAME,
};
use aiden_genui_core::guide::visualize_guide_load_notes;
use aiden_json::Value;

use super::on_demand::{
    AdmittedTool, ON_DEMAND_DECLARED_ENTRY, OnDemandLoadNote, OnDemandTools, create_on_demand_tools,
    declare_on_demand_load_notes, declare_on_demand_summary, default_on_demand_tool_names, design_canvas_catalog_line,
    on_demand_declared_names,
};
use crate::app_tools::app_tool_summary;

const VISUALIZE_GUIDE_TOOL_NAME: &str = "visualize_guide";
const DESIGN_MODE_TOOL_NAME: &str = "design_mode";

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

fn admitted(tools: &[Arc<dyn AgentTool>]) -> Vec<AdmittedTool> {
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
            declare_on_demand_load_notes(entry, load_notes(name, inline_visuals))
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
    /// the start (`preloadedVisualToolNames`).
    pub(crate) fn of_turn(tools: &[Arc<dyn AgentTool>], preload: &[&str]) -> Option<Arc<Self>> {
        if !tools.iter().any(|tool| tool.name() == "codemode") {
            return None;
        }
        let tools = create_on_demand_tools(&admitted(tools), &default_on_demand_tool_names())?;
        Some(Arc::new(Self {
            tools,
            preload: preload.iter().map(|&name| name.to_owned()).collect(),
            recorded: Mutex::default(),
        }))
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
