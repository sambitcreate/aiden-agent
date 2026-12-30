//! On-demand tool deferral (`main/services/on-demand-tools.ts`, `main/services/pi-runtime-tool.ts`).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use aiden_agent_core::{
    AgentError, AgentMessage, AgentTool, AgentToolResult, AgentToolResultMessage, CancelSignal, ToolFailure,
    ToolUpdates,
};
use aiden_core::utf16_len;
use aiden_json::{Object, Value, json};
use aiden_pi_ai::Content;
use aiden_tools::seam::{ExecutionMode, ReplayPolicy, ToolSpec};
use async_trait::async_trait;

use super::sections::ToolDiscoveryMetadata;

pub use aiden_shared::built_in_skills::LOAD_TOOLS_TOOL_NAME;

/// Journal entry recording the on-demand tools a run declared (`ON_DEMAND_DECLARED_ENTRY`).
pub const ON_DEMAND_DECLARED_ENTRY: &str = "aiden.on-demand-declared.v1";

/// Maximum routing summary characters (`MAX_ON_DEMAND_ROUTING_CHARACTERS`).
pub const MAX_ON_DEMAND_ROUTING_CHARACTERS: usize = 160;
const MAX_SUMMARY_CHARACTERS: usize = 90;
const MAX_NAMES_PER_CALL: usize = 20;

/// Built-in tools a chat declares only once the model loads them (`ON_DEMAND_TOOL_NAMES`).
pub const ON_DEMAND_TOOL_NAMES: &[&str] = &[
    "subagent",
    "advisor",
    "todo",
    "web_search",
    "recall_memory",
    "remember_fact",
    "forget_fact",
    "schedule_task",
    "list_projects",
    "list_mcp_servers",
    "list_mcp_events",
    "share_image",
    "workspace_artifact",
    "render_artifact",
    "render_ui",
    "preview_visual",
    "visualize_guide",
    "display_image",
    "generate_image",
    "classify",
    "list_operation_models",
    "list_image_references",
    "background_job",
    "follow_pull_request",
    "aiden_help",
    "aiden_get_state",
    "aiden_show_controls",
    "aiden_set_preference",
    "aiden_open",
    "aiden_usage",
    "aiden_window",
    "aiden_manage_mcp",
    "aiden_manage_providers",
    "aiden_manage_chats",
    "aiden_manage_workspaces",
    "aiden_git",
    "pull_request",
    "aiden_bots",
    "aiden_propose_skill",
    "aiden_propose_automation",
    "aiden_voice",
    "aiden_system_proposals",
    "terminal_panel",
    "create_images_studio",
    "vcc_recall",
    "computer_use",
    "form_fill",
    "device_list",
    "device_open",
    "device_screenshot",
    "device_close",
    "inspect_image",
    "routines",
    "hooks",
    "design_mode",
    // The rarely used canvas tools; the everyday ones are declared while design mode is on.
    "canvas_page",
    "canvas_duplicate",
];

/// Everyday design-canvas tools declared upfront while design mode is on (`createDesignCanvasTools`).
pub const DESIGN_CANVAS_EVERYDAY_TOOL_NAMES: &[&str] = &[
    "canvas_read",
    "canvas_place_frame",
    "canvas_update_frame",
    "canvas_remove_frame",
    "canvas_focus",
    "canvas_arrange",
    "canvas_inspect",
    "canvas_comment",
    "canvas_build",
    "design_inspect",
];

/// Rarely used design-canvas tools held back behind `load_tools` (`ON_DEMAND_TOOL_NAMES`).
pub const DESIGN_CANVAS_ON_DEMAND_TOOL_NAMES: &[&str] = &["canvas_page", "canvas_duplicate"];

/// Whole `load_tools` catalog lines for on-demand design canvas tools (`CANVAS_CATALOG_LINES`).
pub const CANVAS_CATALOG_LINES: &[(&str, &str)] = &[
    (
        "canvas_page",
        "Add, rename, duplicate, reorder, show, use or delete design canvas pages, when the canvas needs another page or this chat another page of its own.",
    ),
    (
        "canvas_duplicate",
        "Copy a design canvas frame or group beside it, or lay out a page's light/dark, width or tweak variants in one labelled group.",
    ),
];

/// The `load_tools` line of a tool that the desktop's chats and the server's share, if main declares one.
pub fn shared_catalog_line(name: &str) -> Option<&'static str> {
    Some(match name {
        // main: rpiv-todo/extension.ts `createTodoExtensionRuntime`.
        "todo" => "Manage multi-step task checklist (3+ checkpoints)",
        // main: web-search.ts `createTool`.
        "web_search" => "Search the web",
        // main: memory-context.ts `createMemoryExtension`.
        "recall_memory" => "Search saved memory",
        "remember_fact" => "Save a memory fact",
        "forget_fact" => "Delete a memory fact",
        _ => return None,
    })
}

/// Returns the routing catalog line for a held-back design canvas tool, if any.
pub fn design_canvas_catalog_line(name: &str) -> Option<&'static str> {
    CANVAS_CATALOG_LINES.iter().find_map(|&(tool_name, line)| (tool_name == name).then_some(line))
}

/// Attaches the design-canvas `load_tools` catalog lines to matching tools (`CANVAS_CATALOG_LINES`).
pub fn apply_design_canvas_on_demand_summaries(tools: Vec<AdmittedTool>) -> Vec<AdmittedTool> {
    tools
        .into_iter()
        .map(|mut tool| {
            if let Some(line) = design_canvas_catalog_line(tool.name()) {
                tool.on_demand_summary = Some(line.to_owned());
            }
            tool
        })
        .collect()
}

const CODEMODE_WORKSPACE_TOOLS: &[&str] =
    &["read_file", "list_dir", "glob", "grep", "write_file", "edit_file", "run_command"];

/// Returns the default `ON_DEMAND_TOOL_NAMES` set.
pub fn default_on_demand_tool_names() -> HashSet<String> {
    ON_DEMAND_TOOL_NAMES.iter().map(|s| (*s).to_owned()).collect()
}

/// Note returned alongside `load_tools` (`OnDemandLoadNote`).
#[derive(Clone)]
pub struct OnDemandLoadNote {
    /// Deduplication key.
    pub key: String,
    /// Optional heading emitted once before the first note carrying it.
    pub heading: Option<String>,
    /// Lazy text producer.
    pub text: Arc<dyn Fn() -> String + Send + Sync>,
}

/// An admitted [`AgentTool`] together with its prompt/codemode metadata.
#[derive(Clone)]
pub struct AdmittedTool {
    /// Underlying executable tool.
    pub tool: Arc<dyn AgentTool>,
    /// Crash-recovery replay policy.
    pub replay: ReplayPolicy,
    /// Explicit codemode admission (`None` falls back to workspace built-ins).
    pub codemode: Option<bool>,
    /// Declared to the provider even when codemode would defer it.
    pub always_declared: bool,
    /// Discovery namespace metadata (for MCP / discoverable tools).
    pub discovery: Option<ToolDiscoveryMetadata>,
    /// Whether this tool was marked as an MCP tool (`markMcpAgentTool`).
    pub is_mcp: bool,
    /// Custom catalog summary line (`declareOnDemandSummary`).
    pub on_demand_summary: Option<String>,
    /// Load notes (`declareOnDemandLoadNotes`).
    pub on_demand_load_notes: Vec<OnDemandLoadNote>,
}

impl AdmittedTool {
    /// Wraps any [`AgentTool`] with default metadata.
    pub fn new(tool: Arc<dyn AgentTool>) -> Self {
        let replay = tool.replay().unwrap_or(ReplayPolicy::Never);
        Self {
            tool,
            replay,
            codemode: None,
            always_declared: false,
            discovery: None,
            is_mcp: false,
            on_demand_summary: None,
            on_demand_load_notes: Vec::new(),
        }
    }

    /// Wraps a [`ToolSpec`], preserving `codemode`, `replay`, and `mcp`.
    pub fn from_spec(spec: ToolSpec) -> Self {
        let replay = spec.replay.unwrap_or(ReplayPolicy::Never);
        let codemode = if spec.codemode { Some(true) } else { None };
        let is_mcp = spec.mcp.is_some();
        Self {
            tool: Arc::new(aiden_agent_core::SpecTool(spec)),
            replay,
            codemode,
            always_declared: false,
            discovery: None,
            is_mcp,
            on_demand_summary: None,
            on_demand_load_notes: Vec::new(),
        }
    }

    /// Tool name.
    pub fn name(&self) -> &str {
        self.tool.name()
    }

    /// Sets `codemode`.
    pub fn with_codemode(mut self, codemode: bool) -> Self {
        self.codemode = Some(codemode);
        self
    }

    /// Sets `discovery` and `is_mcp`.
    pub fn with_mcp_discovery(mut self, discovery: ToolDiscoveryMetadata) -> Self {
        self.discovery = Some(discovery);
        self.is_mcp = true;
        self
    }
}

#[async_trait]
impl AgentTool for AdmittedTool {
    fn name(&self) -> &str {
        self.tool.name()
    }
    fn label(&self) -> &str {
        self.tool.label()
    }
    fn description(&self) -> &str {
        self.tool.description()
    }
    fn parameters(&self) -> &Value {
        self.tool.parameters()
    }
    fn execution_mode(&self) -> Option<ExecutionMode> {
        self.tool.execution_mode()
    }
    fn replay(&self) -> Option<ReplayPolicy> {
        Some(self.replay)
    }
    fn prepare_arguments(&self, arguments: &Object) -> Option<Object> {
        self.tool.prepare_arguments(arguments)
    }
    async fn execute(
        &self,
        tool_call_id: &str,
        arguments: Object,
        signal: CancelSignal,
        updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        self.tool.execute(tool_call_id, arguments, signal, updates).await
    }
}

/// `isPiCodemodeCallable(tool)`.
pub fn is_codemode_callable(tool: &AdmittedTool) -> bool {
    let name = tool.name();
    name != "codemode"
        && tool.codemode != Some(false)
        && (tool.codemode == Some(true) || CODEMODE_WORKSPACE_TOOLS.contains(&name))
}

/// `partitionPiCodemodeTools(tools)` -> `(declared, deferred)`.
pub fn partition_codemode_tools(tools: &[AdmittedTool]) -> (Vec<AdmittedTool>, Vec<AdmittedTool>) {
    let enabled = tools.iter().any(|t| t.name() == "codemode");
    let mut declared = Vec::new();
    let mut deferred = Vec::new();
    for tool in tools {
        if enabled
            && tool.codemode == Some(true)
            && !tool.always_declared
            && tool.discovery.is_some()
            && is_codemode_callable(tool)
        {
            deferred.push(tool.clone());
        } else {
            declared.push(tool.clone());
        }
    }
    (declared, deferred)
}

fn collapse_ws_trim(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn utf16_slice(s: &str, max_units: usize) -> &str {
    let mut units = 0usize;
    for (idx, ch) in s.char_indices() {
        let len = ch.len_utf16();
        if units + len > max_units {
            return &s[..idx];
        }
        units += len;
    }
    s
}

/// `declareOnDemandSummary`: give a held-back tool its own one-line catalog entry (what it does and
/// when to use it) instead of its description's cut first sentence.
pub fn declare_on_demand_summary(mut tool: AdmittedTool, summary: &str) -> Result<AdmittedTool, String> {
    let line = summary.split_whitespace().collect::<Vec<_>>().join(" ");
    let line_len = aiden_core::utf16_len(&line);
    if line.is_empty() || line_len > MAX_ON_DEMAND_ROUTING_CHARACTERS {
        return Err(format!(
            "{}'s catalog line must be 1 to {} characters.",
            tool.name(),
            MAX_ON_DEMAND_ROUTING_CHARACTERS
        ));
    }
    tool.on_demand_summary = Some(line);
    Ok(tool)
}

/// `declareOnDemandLoadNotes`: notes sent back in the same `load_tools` answer that loads the tool.
pub fn declare_on_demand_load_notes(mut tool: AdmittedTool, notes: Vec<OnDemandLoadNote>) -> AdmittedTool {
    tool.on_demand_load_notes.extend(notes);
    tool
}

/// `hasOnDemandLoadNotes`: whether the tool's guidance comes with the `load_tools` answer that loads it.
pub fn has_on_demand_load_notes(tool: &AdmittedTool) -> bool {
    !tool.on_demand_load_notes.is_empty()
}

/// `onDemandDeclaredNames`: the on-demand names in `tools`, in declared order.
pub fn on_demand_declared_names(tools: &[AdmittedTool], on_demand: &[AdmittedTool]) -> Vec<String> {
    let names: HashSet<&str> = on_demand.iter().map(AdmittedTool::name).collect();
    tools.iter().map(AdmittedTool::name).filter(|name| names.contains(name)).map(str::to_owned).collect()
}

/// `onDemandToolSummary(description)`.
pub fn on_demand_tool_summary(description: &str) -> String {
    let flat = collapse_ws_trim(description);
    let mut sentence = flat.as_str();
    for (idx, ch) in flat.char_indices() {
        if matches!(ch, '.' | '!' | '?') {
            let after = idx + ch.len_utf8();
            if after == flat.len() || flat[after..].starts_with(char::is_whitespace) {
                sentence = &flat[..after];
                break;
            }
        }
    }
    if utf16_len(sentence) <= MAX_SUMMARY_CHARACTERS {
        sentence.to_owned()
    } else {
        format!("{}…", utf16_slice(sentence, MAX_SUMMARY_CHARACTERS - 1).trim_end())
    }
}

/// `onDemandCatalogLine(tool)`.
pub fn on_demand_catalog_line(tool: &AdmittedTool) -> String {
    tool.on_demand_summary.clone().unwrap_or_else(|| on_demand_tool_summary(tool.tool.description()))
}

/// On-demand tools that load with another (`ON_DEMAND_COMPANIONS`): loading or calling the key
/// also declares these when the chat has them. A drawing tool brings `preview_visual`, so checking
/// what was drawn needs no second load.
pub const ON_DEMAND_COMPANIONS: &[(&str, &[&str])] =
    &[("render_artifact", &["preview_visual"]), ("render_ui", &["preview_visual"])];

fn with_companions(names: impl IntoIterator<Item = String>, available: &HashSet<String>) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for name in names {
        if !available.contains(&name) {
            continue;
        }
        if seen.insert(name.clone()) {
            out.push(name.clone());
        }
        for &(key, companions) in ON_DEMAND_COMPANIONS {
            if key == name {
                for &companion in companions {
                    if available.contains(companion) && seen.insert(companion.to_owned()) {
                        out.push(companion.to_owned());
                    }
                }
            }
        }
    }
    out
}

/// `onDemandToolsUsed(messages, available)`: on-demand tool names loaded or called, in first-use
/// order, each followed by its companions (`ON_DEMAND_COMPANIONS`).
pub fn on_demand_tools_used(messages: &[AgentMessage], available: &HashSet<String>) -> Vec<String> {
    let mut used = Vec::new();
    for message in messages {
        let AgentMessage::Assistant(assistant) = message else { continue };
        for block in &assistant.content {
            let Content::ToolCall(tc) = block else { continue };
            if tc.name == LOAD_TOOLS_TOOL_NAME {
                let Some(names) = tc.arguments.get("names").and_then(Value::as_array) else { continue };
                for entry in names {
                    if let Some(name) = entry.as_str() {
                        used.push(name.to_owned());
                    }
                }
            } else {
                used.push(tc.name.clone());
            }
        }
    }
    with_companions(used, available)
}

fn tool_result_texts_contains(messages: &[AgentMessage], needle: &str) -> bool {
    messages.iter().any(|m| match m {
        AgentMessage::ToolResult(AgentToolResultMessage { is_error: false, content, .. }) => {
            let text: String = content
                .iter()
                .map(|c| match c {
                    Content::Text(t) => t.text.as_str(),
                    _ => "",
                })
                .collect::<Vec<_>>()
                .join("\n");
            text.contains(needle)
        }
        _ => false,
    })
}

struct LoadToolsTool {
    available: Vec<String>,
    by_name: HashMap<String, AdmittedTool>,
    description: String,
    parameters: Value,
    transcript: Arc<Mutex<Vec<AgentMessage>>>,
}

#[async_trait]
impl AgentTool for LoadToolsTool {
    fn name(&self) -> &str {
        LOAD_TOOLS_TOOL_NAME
    }
    fn label(&self) -> &str {
        "Load tools"
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn parameters(&self) -> &Value {
        &self.parameters
    }
    fn replay(&self) -> Option<ReplayPolicy> {
        Some(ReplayPolicy::Safe)
    }

    async fn execute(
        &self,
        _tool_call_id: &str,
        arguments: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let requested = arguments.get("names").and_then(Value::as_array);
        let list: Vec<String> = requested.into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect();
        let unknown: Vec<&str> =
            list.iter().filter(|name| !self.by_name.contains_key(name.as_str())).map(String::as_str).collect();
        if list.is_empty() || !unknown.is_empty() {
            let prefix = if unknown.is_empty() {
                String::new()
            } else {
                let slice: Vec<&str> = unknown.iter().copied().take(10).collect();
                format!("Not loadable here: {}. ", slice.join(", "))
            };
            return Err(ToolFailure(format!("{prefix}Load one of: {}.", self.available.join(", "))));
        }
        let available: HashSet<String> = self.by_name.keys().cloned().collect();
        let loaded = with_companions(list, &available);
        let transcript = self.transcript.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        let mut note_seen = HashSet::new();
        let mut headed = HashSet::new();
        let mut notes = Vec::new();
        for name in &loaded {
            let Some(tool) = self.by_name.get(name) else { continue };
            for note in &tool.on_demand_load_notes {
                if !note_seen.insert(note.key.clone()) {
                    continue;
                }
                let text = (note.text)().trim().to_owned();
                if text.is_empty() || tool_result_texts_contains(&transcript, &text) {
                    continue;
                }
                if let Some(heading) = note.heading.as_deref().map(str::trim).filter(|h| !h.is_empty())
                    && headed.insert(heading.to_owned())
                {
                    notes.push(heading.to_owned());
                }
                notes.push(text);
            }
        }
        let lead = format!(
            "Loaded {}. Call {} from your next step.",
            loaded.join(", "),
            if loaded.len() == 1 { "it" } else { "them" }
        );
        let mut parts = vec![lead];
        parts.extend(notes);
        Ok(AgentToolResult::text(parts.join("\n\n")))
    }
}

/// On-demand tool controller (`OnDemandTools`).
#[derive(Clone)]
pub struct OnDemandTools {
    /// The `load_tools` loader tool.
    pub loader: AdmittedTool,
    /// Held-back tools.
    pub on_demand: Vec<AdmittedTool>,
    /// Fixed head tools (`everyday + [loader]`).
    pub head_tools: Vec<AdmittedTool>,
    everyday: Vec<AdmittedTool>,
    by_name: HashMap<String, AdmittedTool>,
    available: HashSet<String>,
    transcript: Arc<Mutex<Vec<AgentMessage>>>,
    declared: Arc<Mutex<Vec<String>>>,
}

impl OnDemandTools {
    /// Tells `load_tools` what the chat holds now: a note it still shows is not repeated.
    pub fn see(&self, messages: &[AgentMessage]) {
        *self.transcript.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = messages.to_vec();
    }

    /// Returns the tools declared at the start of a run over `messages`.
    pub fn initial_tools(
        &self,
        messages: &[AgentMessage],
        preload: &[String],
        declared_before: &[String],
    ) -> Vec<AdmittedTool> {
        self.see(messages);
        let mut order = Vec::new();
        let mut listed = HashSet::new();
        let mut add = |name: &str| {
            if self.available.contains(name) && listed.insert(name.to_owned()) {
                order.push(name.to_owned());
            }
        };
        for name in declared_before {
            add(name);
        }
        for name in on_demand_tools_used(messages, &self.available) {
            add(&name);
        }
        let wanted: HashSet<&str> = preload.iter().map(String::as_str).collect();
        for tool in &self.on_demand {
            if wanted.contains(tool.name()) {
                add(tool.name());
            }
        }
        *self.declared.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = order.clone();
        let mut out = self.everyday.clone();
        out.push(self.loader.clone());
        for name in order {
            if let Some(t) = self.by_name.get(&name) {
                out.push(t.clone());
            }
        }
        out
    }

    /// Declares any on-demand tools the transcript loaded or called since the last step.
    /// Returns `Some(next_tools)` if additions occurred, else `None`.
    pub fn prepare(&self, messages: &[AgentMessage], current_tools: &[AdmittedTool]) -> Option<Vec<AdmittedTool>> {
        self.see(messages);
        let present: HashSet<&str> = current_tools.iter().map(AdmittedTool::name).collect();
        if !present.contains(LOAD_TOOLS_TOOL_NAME) {
            return None;
        }
        let additions: Vec<AdmittedTool> = on_demand_tools_used(messages, &self.available)
            .into_iter()
            .filter(|name| !present.contains(name.as_str()))
            .filter_map(|name| self.by_name.get(&name).cloned())
            .collect();
        if additions.is_empty() {
            return None;
        }
        {
            let mut declared = self.declared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            for tool in &additions {
                if !declared.iter().any(|n| n == tool.name()) {
                    declared.push(tool.name().to_owned());
                }
            }
        }
        let mut next = current_tools.to_vec();
        next.extend(additions);
        Some(next)
    }

    /// On-demand tool names declared so far in this run, in declared order.
    pub fn declared_names(&self) -> Vec<String> {
        self.declared.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }
}

/// Hold back the on-demand tools in `tools`, or `None` when there are none (`createOnDemandTools`).
pub fn create_on_demand_tools(tools: &[AdmittedTool], names: &HashSet<String>) -> Option<OnDemandTools> {
    let on_demand: Vec<AdmittedTool> = tools.iter().filter(|t| names.contains(t.name())).cloned().collect();
    if on_demand.is_empty() || tools.iter().any(|t| t.name() == LOAD_TOOLS_TOOL_NAME) {
        return None;
    }
    let everyday: Vec<AdmittedTool> = tools.iter().filter(|t| !names.contains(t.name())).cloned().collect();
    let available_order: Vec<String> = on_demand.iter().map(|t| t.name().to_owned()).collect();
    let by_name: HashMap<String, AdmittedTool> = on_demand.iter().map(|t| (t.name().to_owned(), t.clone())).collect();
    let available: HashSet<String> = available_order.iter().cloned().collect();
    let catalog = on_demand
        .iter()
        .map(|tool| format!("- {}: {}", tool.name(), on_demand_catalog_line(tool)))
        .collect::<Vec<_>>()
        .join("\n");
    let description = format!("Load tools by name (usable next step):\n{catalog}");
    let parameters = json!({
        "type": "object",
        "properties": {
            "names": {
                "type": "array",
                "items": { "type": "string", "maxLength": 64 },
                "minItems": 1,
                "maxItems": MAX_NAMES_PER_CALL
            }
        },
        "required": ["names"]
    });
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let loader_impl = Arc::new(LoadToolsTool {
        available: available_order,
        by_name: by_name.clone(),
        description,
        parameters,
        transcript: transcript.clone(),
    });
    let mut loader = AdmittedTool::new(loader_impl);
    loader.replay = ReplayPolicy::Safe;

    let mut head_tools = everyday.clone();
    head_tools.push(loader.clone());

    Some(OnDemandTools {
        loader,
        on_demand,
        head_tools,
        everyday,
        by_name,
        available,
        transcript,
        declared: Arc::new(Mutex::new(Vec::new())),
    })
}

/// For a request over `messages`: whether an on-demand tool's declaration is still held back
/// (neither loaded nor called in the transcript) (`withheldUntilLoaded`).
pub fn withheld_until_loaded(messages: &[AgentMessage], on_demand: &HashSet<String>) -> HashSet<String> {
    let used: HashSet<String> = on_demand_tools_used(messages, on_demand).into_iter().collect();
    on_demand.iter().filter(|name| !used.contains(*name)).cloned().collect()
}

/// Unused error guard placeholder to satisfy module imports cleanly.
#[allow(dead_code, reason = "helper for runtime integration")]
fn _assert_send_sync() {
    fn check<T: Send + Sync>() {}
    check::<OnDemandTools>();
    check::<AgentError>();
}
