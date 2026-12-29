//! Generative UI Pi runtime extension (`render_ui`, `render_artifact`, `visualize_guide`)
//! (`main/services/generative-ui-extension.ts` + `main/services/aiden-ui-tool.ts`).

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use aiden_agent_core::{AgentTool, AgentToolResult, CancelSignal, ToolFailure, ToolUpdates};
use aiden_agent_runtime::RuntimeExtension;
use aiden_artifacts::check::check_workspace_artifact_page;
use aiden_artifacts::check_report::{CheckReport, format_check_report};
use aiden_artifacts::markup_edits::{MAX_MARKUP_EDITS, apply_markup_edits, parse_markup_edits, utf16_len};
use aiden_chats::generative_ui_store::{ChatHtmlArtifact, GenerativeUiArtifactStore, RecoveryChat, StoreAvailability};
use aiden_genui_core::aiden_ui::{
    AIDEN_UI_CATALOG_VERSION, AIDEN_UI_LIMITS, AidenUiDiagnostic, AidenUiDiagnosticCode, ChatUiVisualV1,
    CompileAumOptions, compile_aum, parse_chat_ui_visual_v1,
};
use aiden_genui_core::generative_ui::{
    HTML_ARTIFACT_MIME_TYPE, MAX_HTML_ARTIFACT_BYTES, MAX_HTML_ARTIFACT_BYTES_PER_CHAT, MAX_HTML_ARTIFACT_TITLE_CHARS,
    MAX_HTML_ARTIFACTS_PER_CHAT, MAX_HTML_ARTIFACTS_PER_RESPONSE, PREVIEW_VISUAL_TOOL_NAME, RENDER_ARTIFACT_TOOL_NAME,
    RENDER_UI_TOOL_NAME, VISUALIZE_GUIDE_TOOL_NAME,
};
use aiden_genui_core::guide::{GENERATIVE_UI_GUIDE_MODULES, generative_ui_guide, is_generative_ui_guide_module};
use aiden_genui_core::html::{html_artifact_byte_length, require_generative_ui_title, validate_generative_ui_html};
use aiden_genui_core::placements::HtmlArtifactLayout;
use aiden_genui_core::script_check::{check_generative_ui_scripts, describe_generative_ui_script_check};
use aiden_genui_core::visual_routing::{DesignCanvasState, VisualDestinations, visual_routing_rule};
use aiden_json::schema::{described, literals};
use aiden_json::{Value, json};
use aiden_tools::seam::ReplayPolicy;
use async_trait::async_trait;
use sha2::{Digest as _, Sha256};

use crate::preview_visual::{
    DrawnVisual, DrawnVisualLayout, DrawnVisuals, PreviewCaptureFn, PreviewVisualToolOptions,
    create_preview_visual_tool,
};

/// `GENERATIVE_UI_EXTENSION_ID`.
pub const GENERATIVE_UI_EXTENSION_ID: &str = "aiden.gui.generative-ui";
/// `GENERATIVE_UI_TOOL_NAME`.
pub const GENERATIVE_UI_TOOL_NAME: &str = RENDER_ARTIFACT_TOOL_NAME;

const MAX_MARKUP_CHARS: usize = 400_000;
const MAX_REPORTED_DIAGNOSTICS: usize = 12;

/// Inline visuals preference for `should_enable_generative_ui_extension`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GenerativeUiInlineVisuals {
    /// `"automatic"`.
    Automatic,
    /// `"on_request"`.
    OnRequest,
    /// `"off"`.
    Off,
}

/// `GenerativeUiExtensionScope`.
#[derive(Debug, Clone, Default)]
pub struct GenerativeUiExtensionScope {
    /// Usage source (`"chat"`, etc.).
    pub usage_source: Option<String>,
    /// Interaction surface (`"desktop"`, `"remote"`, `"telegram"`, etc.).
    pub interaction_surface: Option<String>,
    /// Whether assistant mode is active.
    pub assistant_mode: bool,
    /// Optional workspace root (only needed for `path` rendering).
    pub workspace_root: Option<PathBuf>,
    /// Permission mode.
    pub permission: String,
    /// Whether excluded by caller.
    pub excluded: bool,
    /// User's Settings → Appearance choice (defaults to `Automatic`).
    pub inline_visuals: Option<GenerativeUiInlineVisuals>,
}

/// `shouldEnableGenerativeUiExtension`.
pub fn should_enable_generative_ui_extension(scope: &GenerativeUiExtensionScope) -> bool {
    let mode = scope.inline_visuals.unwrap_or(GenerativeUiInlineVisuals::Automatic);
    if mode == GenerativeUiInlineVisuals::Off {
        return false;
    }
    scope.usage_source.as_deref() == Some("chat")
        && scope.interaction_surface.as_deref() != Some("telegram")
        && !scope.assistant_mode
        && !scope.excluded
}

/// `generativeUiUnavailableReason`.
pub fn generative_ui_unavailable_reason(name: &str, on_request: bool, visualize: bool) -> Option<String> {
    if !on_request
        || visualize
        || !matches!(name, RENDER_ARTIFACT_TOOL_NAME | RENDER_UI_TOOL_NAME | PREVIEW_VISUAL_TOOL_NAME)
    {
        return None;
    }
    Some(format!(
        "{name} is not available in this turn: inline visuals are set to On request and this message did not use /visualize. Answer in text; the person can send /visualize to ask for a visual."
    ))
}

/// `GenerativeUiTurnStore`: the staging store calls a turn makes before it may draw
/// (`Pick<GenerativeUiArtifactStore, "availability" | "usageByChat" | "reconcilePersisted">`).
pub trait GenerativeUiTurnStore {
    /// `availability()`.
    fn availability(&self) -> Result<StoreAvailability, String>;
    /// `usageByChat(chatId)` as `(bytes, count)` of the chat's uncommitted visuals.
    fn usage_by_chat(&self, chat_id: &str) -> Result<(u64, usize), String>;
    /// `reconcilePersisted(chat)`.
    fn reconcile_persisted(&self, chat: &RecoveryChat) -> Result<(), String>;
}

impl GenerativeUiTurnStore for GenerativeUiArtifactStore {
    fn availability(&self) -> Result<StoreAvailability, String> {
        GenerativeUiArtifactStore::availability(self).map_err(|e| e.to_string())
    }

    fn usage_by_chat(&self, chat_id: &str) -> Result<(u64, usize), String> {
        GenerativeUiArtifactStore::usage_by_chat(self, chat_id).map_err(|e| e.to_string())
    }

    fn reconcile_persisted(&self, chat: &RecoveryChat) -> Result<(), String> {
        GenerativeUiArtifactStore::reconcile_persisted(self, chat).map_err(|e| e.to_string())
    }
}

/// Result of `prepare_generative_ui_turn_store`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreparedTurnStore {
    /// Pending staged bytes.
    pub pending_bytes: u64,
    /// Pending staged count.
    pub pending_count: usize,
    /// Reason drawing is unavailable on an On-request plain turn.
    pub unavailable_reason: Option<String>,
    /// Reconcile error captured on an On-request plain turn for logging.
    pub reconcile_error: Option<String>,
}

/// `prepareGenerativeUiTurnStore`.
pub fn prepare_generative_ui_turn_store<S: GenerativeUiTurnStore + ?Sized>(
    store: &S,
    chat: &RecoveryChat,
    on_request: bool,
    visualize: bool,
) -> Result<PreparedTurnStore, String> {
    let may_draw = !on_request || visualize;
    if let StoreAvailability::Unavailable { reason } = store.availability()? {
        let msg = format!("{reason} Open Aiden's developer log to locate the staging file that needs repair.");
        if may_draw {
            return Err(msg);
        }
        return Ok(PreparedTurnStore { unavailable_reason: Some(msg), ..Default::default() });
    }
    let mut reconcile_error = None;
    if store.usage_by_chat(&chat.id)?.1 > 0
        && let Err(err) = store.reconcile_persisted(chat)
    {
        if may_draw {
            return Err(err);
        }
        reconcile_error = Some(err);
    }
    let (pending_bytes, pending_count) = store.usage_by_chat(&chat.id)?;
    if pending_count > 0 {
        let msg =
            "A previous visual artifact could not be recovered. Delete this chat to discard it before continuing."
                .to_owned();
        if may_draw {
            return Err(msg);
        }
        return Ok(PreparedTurnStore { pending_bytes, pending_count, unavailable_reason: Some(msg), reconcile_error });
    }
    Ok(PreparedTurnStore { pending_bytes, pending_count, unavailable_reason: None, reconcile_error: None })
}

/// Callback invoked when `render_artifact` stages a valid HTML visual:
/// `(artifact, html, placement toolCallId, layout)`; `Ok(false)` means the host did not show it.
pub type OnHtmlArtifactFn =
    Arc<dyn Fn(ChatHtmlArtifact, String, String, HtmlArtifactLayout) -> Result<bool, String> + Send + Sync>;

/// Callback invoked when `render_ui` compiles a valid native visual.
pub type OnUiVisualFn = Arc<dyn Fn(ChatUiVisualV1, String) -> Result<bool, String> + Send + Sync>;

/// Options for `create_generative_ui_extension_runtime`.
pub struct GenerativeUiExtensionOptions {
    /// Optional workspace root for `path` rendering.
    pub workspace_root: Option<PathBuf>,
    /// Unique per-generation namespace for deterministic ids.
    pub artifact_namespace: String,
    /// Existing persisted HTML bytes in this chat.
    pub existing_chat_html_bytes: u64,
    /// Existing persisted HTML artifact count in this chat.
    pub existing_chat_html_count: usize,
    /// Existing persisted native visual count in this chat.
    pub existing_chat_ui_count: usize,
    /// True when the user invoked `/visualize` on this turn.
    pub prefer_artifact_this_turn: bool,
    /// True when Settings → Appearance → Inline visuals is `On request`.
    pub on_request: bool,
    /// True when the turn came from a paired remote device (`audience: "remote"`).
    pub remote_audience: bool,
    /// Design canvas state (`designCanvas` → `On`, `designModeOffered` → `Offered`).
    pub design_canvas: DesignCanvasState,
    /// Whether `workspace_artifact` is offered this turn.
    pub workspace_artifacts: bool,
    /// Whether image generation tools are offered this turn.
    pub images: bool,
    /// HTML artifact callback.
    pub on_artifact: OnHtmlArtifactFn,
    /// Native visual callback; when `None`, `render_ui` is not registered.
    pub on_ui_visual: Option<OnUiVisualFn>,
}

/// Runtime returned by `create_generative_ui_extension_runtime`.
pub struct GenerativeUiExtensionRuntime {
    /// Pi runtime extension (tools + system prompt section).
    pub extension: Arc<dyn RuntimeExtension>,
    /// Per-turn note (`/visualize` or remote audience); `None` where TS has `""`.
    pub turn_note: Option<String>,
}

struct GenerativeUiExtension {
    tools: Vec<Arc<dyn AgentTool>>,
    system_prompt: String,
    turn_note: Option<String>,
}

#[async_trait]
impl RuntimeExtension for GenerativeUiExtension {
    fn id(&self) -> &str {
        GENERATIVE_UI_EXTENSION_ID
    }
    fn system_prompt(&self) -> Option<String> {
        Some(self.system_prompt.clone())
    }
    async fn turn_note(&self) -> Option<String> {
        self.turn_note.clone()
    }
    fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        self.tools.clone()
    }
}

const ON_REQUEST_VISUALS_NOTE: &str = " Inline visuals are set to On request: draw one only in a turn where the person used /visualize. In other turns render_artifact, render_ui and preview_visual are refused, so answer in text.";

/// Optional `preview_visual` capture wiring for [`create_generative_ui_extension_runtime_with_preview`].
#[derive(Default)]
pub struct GenerativeUiPreviewOptions {
    /// Off-screen capture callback; when `None`, `preview_visual` is still declared and explains
    /// that previews are unavailable in this session.
    pub capture: Option<PreviewCaptureFn>,
    /// True when the active model reads images, so `preview_visual` returns the picture too.
    pub supports_images: bool,
}

/// `generativeUiTurnNote`: `None` when neither /visualize nor a remote audience applies.
pub fn generative_ui_turn_note(
    visualize: bool,
    design_canvas: DesignCanvasState,
    remote_audience: bool,
) -> Option<String> {
    let mut notes: Vec<&str> = Vec::new();
    if visualize {
        notes.push(if design_canvas == DesignCanvasState::Off {
            "The user invoked /visualize for this message; prefer render_artifact when a chart, diagram, dashboard, or interactive mockup would help."
        } else {
            "The user invoked /visualize for this message; prefer render_artifact when a chart or diagram would help."
        });
    }
    if remote_audience {
        notes.push(
            "This message was sent from a paired device such as a phone. There the user sees each visual as a still image (a snapshot of the column layout) with its text description, so its controls do nothing until they open the chat on this computer: make the first view carry the answer, keep text legible at phone width, and prefer the column layout.",
        );
    }
    if notes.is_empty() { None } else { Some(notes.join(" ")) }
}

fn render_artifact_description(design_canvas: DesignCanvasState) -> String {
    let middle = match design_canvas {
        DesignCanvasState::On => {
            "Use this only for small charts, diagrams, or widgets that support the reply; pages, screens, and UI mockups go on the design canvas as live app routes or component cards instead. "
        }
        DesignCanvasState::Offered => {
            "Use this for charts, diagrams, dashboards, interactive explainers, or a small UI sketch instead of huge Markdown tables; for whole pages, app screens or several design directions, ask to open design mode with design_mode instead. "
        }
        DesignCanvasState::Off => {
            "Use this for charts, diagrams, dashboards, interactive explainers, or UI mockups instead of huge Markdown tables. "
        }
    };
    format!(
        "Render an interactive HTML/CSS/JS visualization inline in the current Aiden chat, inside the reply at the point you call it. {middle}Provide either `html` (preferred) or a workspace-relative `.html` path. Vanilla HTML/CSS/JS only. Chart.js (`Chart`), Plotly (`Plotly`), and KaTeX (`katex`) are injected by Aiden—do not load CDN scripts or call network APIs. Do not use this for ordinary prose or raster images (use display_image)."
    )
}

fn render_artifact_parameters(design_canvas: DesignCanvasState) -> Value {
    let wide_for = match design_canvas {
        DesignCanvasState::On => "for multi-panel charts and wide tables.",
        DesignCanvasState::Offered => "for dashboards, multi-panel layouts, and wide tables.",
        DesignCanvasState::Off => "for dashboards, UI mockups, multi-panel layouts, and wide tables.",
    };
    let layout_description = format!(
        "Set before html. column (default): the reading column, about 690px wide, for charts, cards, diagrams, and small tools. wide: spans the whole chat pane (up to about 1280px) and follows the window size, {wide_for}"
    );
    json!({
        "type": "object",
        "properties": {
            "title": {
                "description": "Short visible title for the artifact frame.",
                "minLength": 1,
                "maxLength": MAX_HTML_ARTIFACT_TITLE_CHARS,
                "type": "string"
            },
            "layout": {
                "description": layout_description,
                "anyOf": [
                    { "const": "column", "type": "string" },
                    { "const": "wide", "type": "string" }
                ]
            },
            "html": {
                "description": "Complete HTML document or fragment. Mutually exclusive with path.",
                "minLength": 1,
                "maxLength": MAX_HTML_ARTIFACT_BYTES,
                "type": "string"
            },
            "path": {
                "description": "Workspace-relative .html file to copy into Aiden-owned storage. Needs workspace access; otherwise pass html.",
                "minLength": 1,
                "maxLength": 4096,
                "type": "string"
            }
        },
        "required": ["title"]
    })
}

struct RefusedOffRequestTool {
    inner: Arc<dyn AgentTool>,
    on_request: bool,
    visualize: bool,
}

#[async_trait]
impl AgentTool for RefusedOffRequestTool {
    fn name(&self) -> &str {
        self.inner.name()
    }
    fn label(&self) -> &str {
        self.inner.label()
    }
    fn description(&self) -> &str {
        self.inner.description()
    }
    fn parameters(&self) -> &Value {
        self.inner.parameters()
    }
    fn replay(&self) -> Option<ReplayPolicy> {
        self.inner.replay()
    }
    async fn execute(
        &self,
        tool_call_id: &str,
        arguments: aiden_json::Object,
        cancel: CancelSignal,
        updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        if let Some(reason) = generative_ui_unavailable_reason(self.inner.name(), self.on_request, self.visualize) {
            return Err(ToolFailure(reason));
        }
        self.inner.execute(tool_call_id, arguments, cancel, updates).await
    }
}

/// `createGenerativeUiExtensionRuntime`.
pub fn create_generative_ui_extension_runtime(options: GenerativeUiExtensionOptions) -> GenerativeUiExtensionRuntime {
    create_generative_ui_extension_runtime_with_preview(options, GenerativeUiPreviewOptions::default())
}

/// `createGenerativeUiExtensionRuntime` with off-screen `preview_visual` wiring.
pub fn create_generative_ui_extension_runtime_with_preview(
    options: GenerativeUiExtensionOptions,
    preview: GenerativeUiPreviewOptions,
) -> GenerativeUiExtensionRuntime {
    let mut tools: Vec<Arc<dyn AgentTool>> = Vec::new();
    let has_native = options.on_ui_visual.is_some();
    let design_canvas = options.design_canvas;
    let drawn = DrawnVisuals::new();

    tools.push(Arc::new(RenderArtifactTool {
        workspace_root: options.workspace_root.clone(),
        namespace: options.artifact_namespace.clone(),
        existing_chat_html_bytes: options.existing_chat_html_bytes,
        existing_chat_html_count: options.existing_chat_html_count,
        on_request: options.on_request,
        visualize: options.prefer_artifact_this_turn,
        on_artifact: options.on_artifact,
        drawn: Some(drawn.clone()),
        description: render_artifact_description(design_canvas),
        parameters: render_artifact_parameters(design_canvas),
        state: tokio::sync::Mutex::new(RenderArtifactState::default()),
    }));

    if let Some(on_ui_visual) = options.on_ui_visual {
        let drawn_ui = drawn.clone();
        let wrapped_ui: OnUiVisualFn = Arc::new(move |visual, call_id| {
            let presented = on_ui_visual(visual.clone(), call_id)?;
            if presented {
                drawn_ui.record(DrawnVisual::Ui {
                    title: visual.title.clone(),
                    visual_id: visual.id.clone(),
                    layout: if visual.layout.as_deref() == Some("wide") {
                        DrawnVisualLayout::Wide
                    } else {
                        DrawnVisualLayout::Column
                    },
                    visual,
                });
            }
            Ok(presented)
        });
        tools.push(create_render_ui_tool_with_gate(
            RenderUiToolOptions {
                namespace: options.artifact_namespace.clone(),
                existing_chat_ui_count: options.existing_chat_ui_count,
                on_ui_visual: wrapped_ui,
            },
            options.on_request,
            options.prefer_artifact_this_turn,
            Some(drawn.clone()),
        ));
    }

    let preview_tool = create_preview_visual_tool(PreviewVisualToolOptions {
        drawn,
        capture: preview.capture,
        supports_images: preview.supports_images,
    });
    tools.push(Arc::new(RefusedOffRequestTool {
        inner: preview_tool,
        on_request: options.on_request,
        visualize: options.prefer_artifact_this_turn,
    }));

    tools.push(create_visualize_guide_tool(true));

    let routing = visual_routing_rule(VisualDestinations {
        inline: true,
        workspace_artifact: options.workspace_artifacts,
        design_canvas,
        images: options.images,
    });
    let mut prompt = if has_native {
        "Aiden can draw inline visuals in this chat. Prefer render_ui, which composes Aiden's own native components (charts, stats, tables, comparisons, checklists, steps, simple filters and tabs); use render_artifact (sandboxed HTML) only for custom drawing or scripting. ".to_owned()
    } else {
        "Aiden can draw inline visuals in this chat with render_artifact. ".to_owned()
    };
    prompt.push_str("Use one when a comparison, trend, structure, process, or interactive what-if is clearer as a visual than as prose — not for plain answers or raster images (use display_image), and usually at most one per reply. Each visual appears inside your reply in the Aiden Agent chat, at the point you call the tool, on the chat's own background (no frame or border), with its height following its content. It defaults to the reading column (about 690px wide); pass layout \"wide\" (before the markup or html) when it needs room, such as ");
    prompt.push_str(match design_canvas {
        DesignCanvasState::On => "a multi-panel chart or wide table",
        DesignCanvasState::Offered => "a dashboard, multi-panel layout, or wide table",
        DesignCanvasState::Off => "a dashboard, UI mockup, multi-panel layout, or wide table",
    });
    prompt.push_str(", and it will span the chat pane and follow the window size. Either way its width changes with the window, so build it fluid. Before your first visual in a conversation, call visualize_guide with the modules you need (catalog for render_ui; design, html, charts, interactive for render_artifact). Keep the reply complete without the visual: state the key takeaway in a sentence. After drawing a complex visual you may check it once with preview_visual (its picture and measured height); fix what it shows with one redraw, and do not loop. Never load remote scripts or call network APIs from a visual, and do not claim inline visuals are unavailable while these tools are present.");
    if !routing.is_empty() {
        prompt.push(' ');
        prompt.push_str(&routing);
    }
    if design_canvas == DesignCanvasState::On {
        prompt.push_str(" Keep inline visuals to small charts, diagrams or widgets that support your reply.");
    }
    if options.on_request {
        prompt.push_str(ON_REQUEST_VISUALS_NOTE);
    }

    let turn_note = generative_ui_turn_note(options.prefer_artifact_this_turn, design_canvas, options.remote_audience);

    let extension: Arc<dyn RuntimeExtension> =
        Arc::new(GenerativeUiExtension { tools, system_prompt: prompt, turn_note: turn_note.clone() });
    GenerativeUiExtensionRuntime { extension, turn_note }
}

// --- render_ui tool ---

/// `RenderUiToolOptions` (`main/services/aiden-ui-tool.ts`).
pub struct RenderUiToolOptions {
    /// Unique per generation, so visual ids never collide across responses.
    pub namespace: String,
    /// Existing native visuals already on the chat.
    pub existing_chat_ui_count: usize,
    /// Called with `(visual, placement_tool_call_id)`; returning `Ok(false)` means the host did not show it.
    pub on_ui_visual: OnUiVisualFn,
}

/// `createRenderUiTool(options)`.
pub fn create_render_ui_tool(options: RenderUiToolOptions) -> Arc<dyn AgentTool> {
    create_render_ui_tool_with_gate(options, false, false, None)
}

fn create_render_ui_tool_with_gate(
    options: RenderUiToolOptions,
    on_request: bool,
    visualize: bool,
    drawn: Option<DrawnVisuals>,
) -> Arc<dyn AgentTool> {
    Arc::new(RenderUiTool {
        namespace: options.namespace,
        existing_chat_ui_count: options.existing_chat_ui_count,
        on_request,
        visualize,
        on_ui_visual: options.on_ui_visual,
        drawn,
        parameters: json!({
            "type": "object",
            "required": ["title"],
            "properties": {
                "title": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 120,
                    "description": "Short visible title; also the visual's alt text."
                },
                "layout": described(
                    literals(&["column", "wide"]),
                    "Set before markup. column (default): the reading column, about 690px. wide: spans the chat pane (up to about 1280px) for dashboards and wide tables.",
                ),
                "markup": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_MARKUP_CHARS,
                    "description": "Aiden UI Markup, starting with <Visual title=\"…\">. Put data in <Data name=\"data\">{json}</Data> and read it as $data. Required unless edits redraws a visual drawn earlier in this reply."
                },
                "edits": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_MARKUP_EDITS,
                    "items": {
                        "type": "object",
                        "required": ["old", "new"],
                        "properties": {
                            "old": {
                                "type": "string",
                                "minLength": 1,
                                "description": "Exact text from the markup the visual was last drawn from, matching one place only."
                            },
                            "new": { "type": "string", "description": "The text to put in its place; \"\" removes it." }
                        }
                    },
                    "description": "Instead of markup, to redraw a visual drawn earlier in this reply with the same title: replacements applied in order to the markup it was last drawn from, keeping its layout unless layout is set. All or nothing: if any old text is missing or matches more than one place, nothing is drawn and the error names that edit."
                }
            }
        }),
        state: tokio::sync::Mutex::new(RenderUiState::default()),
    })
}

fn format_us_int(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

fn diagnostic_code_str(code: AidenUiDiagnosticCode) -> &'static str {
    match code {
        AidenUiDiagnosticCode::UnknownElement => "unknown_element",
        AidenUiDiagnosticCode::UnknownProp => "unknown_prop",
        AidenUiDiagnosticCode::InvalidLiteral => "invalid_literal",
        AidenUiDiagnosticCode::InvalidExpression => "invalid_expression",
        AidenUiDiagnosticCode::Limit => "limit",
        AidenUiDiagnosticCode::Recovered => "recovered",
        AidenUiDiagnosticCode::DataInvalid => "data_invalid",
        AidenUiDiagnosticCode::BadChild => "bad_child",
    }
}

fn describe_ui_diagnostics(diagnostics: &[AidenUiDiagnostic]) -> String {
    if diagnostics.is_empty() {
        return String::new();
    }
    let mut lines: Vec<String> = diagnostics
        .iter()
        .take(MAX_REPORTED_DIAGNOSTICS)
        .map(|d| format!("- {}: {}", diagnostic_code_str(d.code), d.message))
        .collect();
    if diagnostics.len() > MAX_REPORTED_DIAGNOSTICS {
        lines.push(format!("- …and {} more", diagnostics.len() - MAX_REPORTED_DIAGNOSTICS));
    }
    format!(
        "\nRepairs Aiden made (the visual shows with them; if one changed what you meant, call render_ui again with the same title to replace it, and avoid them from now on):\n{}",
        lines.join("\n")
    )
}

fn describe_visual_check(visual: &ChatUiVisualV1) -> String {
    let clock = aiden_core::SystemClock::new();
    let start = aiden_core::Clock::monotonic(&clock);
    let now_ms = || aiden_core::Clock::monotonic(&clock).saturating_sub(start).as_millis() as u64;
    let check = check_workspace_artifact_page(visual, &[], &[], None, &now_ms);
    if check.findings.is_empty() {
        return String::new();
    }
    format_check_report(&CheckReport {
        label: "Visual check",
        findings: &check.findings,
        fix: "These draw empty; fix them and call render_ui again with the same title to replace the visual.",
        unchecked: &[],
        clean: None,
    })
}

fn count_tree_nodes(tree: &aiden_genui_core::aiden_ui::AidenUiNodeV1) -> usize {
    let json_text = serde_json::to_string(tree).unwrap_or_default();
    json_text.matches("\"t\":").count()
}

#[derive(Clone)]
struct DrawnUiVisual {
    id: String,
    tool_call_id: String,
    markup: String,
    layout: &'static str,
}

#[derive(Default)]
struct RenderUiState {
    titles: HashMap<String, DrawnUiVisual>,
    presented_count: usize,
}

struct RenderUiTool {
    namespace: String,
    existing_chat_ui_count: usize,
    on_request: bool,
    visualize: bool,
    on_ui_visual: OnUiVisualFn,
    drawn: Option<DrawnVisuals>,
    parameters: Value,
    state: tokio::sync::Mutex<RenderUiState>,
}

#[async_trait]
impl AgentTool for RenderUiTool {
    fn name(&self) -> &str {
        RENDER_UI_TOOL_NAME
    }

    fn label(&self) -> &str {
        "Render Visual"
    }

    fn description(&self) -> &str {
        "Draw a visual inside your reply with Aiden's own native components (charts, stats, tables, comparisons, checklists, steps, timelines, and simple interactive filters, tabs, and sliders). Write Aiden UI Markup: JSX-like catalog elements, {expressions} over <Data> and <Visual state={{…}}>, and actions like sendPrompt(\"…\"). Read visualize_guide with the catalog module first. Prefer this over render_artifact unless you need custom drawing or scripting."
    }

    fn parameters(&self) -> &Value {
        &self.parameters
    }

    fn replay(&self) -> Option<ReplayPolicy> {
        Some(ReplayPolicy::Never)
    }

    async fn execute(
        &self,
        tool_call_id: &str,
        obj: aiden_json::Object,
        cancel: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let _draw_guard = self.drawn.as_ref().map(DrawnVisuals::begin_draw);
        let mut st = self.state.lock().await;
        if let Some(reason) = generative_ui_unavailable_reason(RENDER_UI_TOOL_NAME, self.on_request, self.visualize) {
            return Err(ToolFailure(reason));
        }
        if cancel.is_cancelled() {
            return Err(ToolFailure("Rendering the visual was cancelled.".to_owned()));
        }
        let raw_title = obj.get("title").and_then(Value::as_str).unwrap_or("");
        let title = require_generative_ui_title(raw_title, RENDER_UI_TOOL_NAME).map_err(tool_fail)?;
        let requested_layout = match obj.get("layout") {
            None | Some(Value::Null) => None,
            Some(v) => match v.as_str() {
                Some("column") => Some("column"),
                Some("wide") => Some("wide"),
                _ => return Err(tool_fail(r#"render_ui layout must be "column" or "wide"."#)),
            },
        };
        let mut layout = requested_layout.unwrap_or("column");
        let raw_markup = obj.get("markup").filter(|v| !matches!(v, Value::Null));
        let raw_edits = obj.get("edits").filter(|v| !matches!(v, Value::Null));
        let markup: String = if let Some(edits_val) = raw_edits {
            if raw_markup.is_some() {
                return Err(tool_fail("render_ui takes either markup or edits, not both."));
            }
            let Some(earlier) = st.titles.get(title) else {
                return Err(tool_fail(format!(
                    "render_ui edits redraw a visual drawn earlier in this reply, and none is titled {}; send the whole markup.",
                    serde_json::to_string(title).unwrap_or_else(|_| format!("\"{title}\""))
                )));
            };
            let serde_edits: serde_json::Value = serde_json::to_value(edits_val).unwrap_or(serde_json::Value::Null);
            let parsed_edits = parse_markup_edits(Some(&serde_edits)).map_err(tool_fail)?;
            let edited = apply_markup_edits(
                &earlier.markup,
                &parsed_edits,
                "Send the edits again against the markup you last drew, or the whole markup.",
            )
            .map_err(tool_fail)?;
            layout = requested_layout.unwrap_or(earlier.layout);
            let edited_len = utf16_len(&edited);
            if edited_len > MAX_MARKUP_CHARS {
                return Err(tool_fail(format!(
                    "render_ui edits made the markup too long: {} characters, over the {} a visual can be. Nothing was drawn; send edits that remove more than they add, or shorter whole markup.",
                    format_us_int(edited_len),
                    format_us_int(MAX_MARKUP_CHARS)
                )));
            }
            edited
        } else {
            let s = raw_markup.and_then(Value::as_str).ok_or_else(|| tool_fail("render_ui needs markup."))?;
            let len = utf16_len(s);
            if len > MAX_MARKUP_CHARS {
                return Err(tool_fail(format!(
                    "render_ui markup is too long: {} characters, over the {} a visual can be.",
                    format_us_int(len),
                    format_us_int(MAX_MARKUP_CHARS)
                )));
            }
            s.to_owned()
        };

        let compiled = compile_aum(&markup, CompileAumOptions::default());
        let Some(tree) = compiled.tree else {
            return Err(tool_fail(format!(
                "render_ui produced no visual.{}",
                describe_ui_diagnostics(&compiled.diagnostics)
            )));
        };

        let replacing = st.titles.get(title).cloned();
        if replacing.is_none() {
            if st.presented_count >= AIDEN_UI_LIMITS.per_response {
                return Err(tool_fail(format!(
                    "Up to {} visuals can be drawn in one response.",
                    AIDEN_UI_LIMITS.per_response
                )));
            }
            if self.existing_chat_ui_count + st.presented_count >= AIDEN_UI_LIMITS.per_chat {
                return Err(tool_fail(format!("This chat has reached its {}-visual limit.", AIDEN_UI_LIMITS.per_chat)));
            }
        }
        let id = match &replacing {
            Some(prev) => prev.id.clone(),
            None => {
                let mut h = Sha256::new();
                h.update(self.namespace.as_bytes());
                h.update([0u8]);
                h.update(tool_call_id.as_bytes());
                let hex: String = h.finalize().iter().take(20).map(|b| format!("{b:02x}")).collect();
                format!("ui-{hex}")
            }
        };

        let visual = ChatUiVisualV1 {
            version: 1,
            kind: "ui".to_owned(),
            id: id.clone(),
            tool_call_id: None,
            title: title.to_owned(),
            catalog_version: AIDEN_UI_CATALOG_VERSION,
            tree,
            data_json: compiled.data_json,
            state: compiled.state,
            fallback_text: compiled.fallback_text,
            layout: if layout == "wide" { Some("wide".to_owned()) } else { None },
        };
        let validated = parse_chat_ui_visual_v1(&visual.to_aiden_value())
            .ok_or_else(|| tool_fail("render_ui produced a visual Aiden cannot store; simplify it."))?;
        if cancel.is_cancelled() {
            return Err(ToolFailure("Rendering the visual was cancelled.".to_owned()));
        }

        let placement_call_id = replacing.as_ref().map_or(tool_call_id, |r| r.tool_call_id.as_str()).to_owned();
        let nodes = count_tree_nodes(&validated.tree);
        let check_report = describe_visual_check(&validated);
        let presented = (self.on_ui_visual)(validated, placement_call_id).map_err(tool_fail)?;
        if presented {
            if let Some(prev) = &replacing {
                st.titles.insert(
                    title.to_owned(),
                    DrawnUiVisual { id: prev.id.clone(), tool_call_id: prev.tool_call_id.clone(), markup, layout },
                );
            } else {
                st.presented_count += 1;
                st.titles.insert(
                    title.to_owned(),
                    DrawnUiVisual { id, tool_call_id: tool_call_id.to_owned(), markup, layout },
                );
            }
        }
        let text = if !presented {
            if replacing.is_some() {
                format!(
                    "Aiden could not show this redraw of the visual \"{title}\" ({nodes} components); the person still sees the version drawn earlier in this reply, and later edits apply to that version's markup."
                )
            } else {
                format!(
                    "Aiden could not show the visual \"{title}\" ({nodes} components); the person does not see it, and edits later in this reply have no markup of it to change."
                )
            }
        } else {
            let lead = if replacing.is_some() {
                format!("Replaced the visual \"{title}\" in place; the person now sees this version")
            } else {
                format!("Rendered visual \"{title}\"")
            };
            format!("{lead} ({nodes} components).{}{}", describe_ui_diagnostics(&compiled.diagnostics), check_report)
        };
        Ok(AgentToolResult::text(text))
    }
}

// --- render_artifact tool ---

#[derive(Clone)]
struct DisplayedArtifact {
    media_id: String,
    size: u64,
    tool_call_id: String,
}

#[derive(Default)]
struct RenderArtifactState {
    titles: HashMap<String, DisplayedArtifact>,
    displayed_count: usize,
    displayed_bytes: u64,
}

fn tool_fail(msg: impl Into<String>) -> ToolFailure {
    ToolFailure(msg.into())
}

fn sha256_hex(parts: &[&[u8]]) -> String {
    let mut h = Sha256::new();
    for part in parts {
        h.update(part);
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

struct RenderArtifactTool {
    workspace_root: Option<PathBuf>,
    namespace: String,
    existing_chat_html_bytes: u64,
    existing_chat_html_count: usize,
    on_request: bool,
    visualize: bool,
    on_artifact: OnHtmlArtifactFn,
    drawn: Option<DrawnVisuals>,
    description: String,
    parameters: Value,
    /// Held across a call, like the TS `serial` promise chain.
    state: tokio::sync::Mutex<RenderArtifactState>,
}

/// `resolveWorkspaceHtml`: the supplied path, lexically resolved against `root`, as a relative path.
fn resolve_workspace_html(supplied: &str) -> Result<PathBuf, String> {
    let bytes = supplied.as_bytes();
    let windows_absolute =
        bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'\\' | b'/');
    if supplied.is_empty()
        || supplied.len() > 4096
        || supplied.contains('\0')
        || supplied.contains('\\')
        || Path::new(supplied).is_absolute()
        || windows_absolute
    {
        return Err("render_artifact path must be a relative workspace HTML file.".to_owned());
    }
    // `path.resolve(root, supplied)` then `isPathInside(root, absolute, { allowRoot: false })`.
    let mut relative: Vec<&std::ffi::OsStr> = Vec::new();
    let mut escaped = false;
    for comp in Path::new(supplied).components() {
        match comp {
            Component::Normal(part) => relative.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                if relative.pop().is_none() {
                    escaped = true;
                }
            }
            Component::RootDir | Component::Prefix(_) => escaped = true,
        }
    }
    if escaped || relative.is_empty() {
        return Err(format!("Path \"{supplied}\" is outside the workspace folder."));
    }
    let relative: PathBuf = relative.iter().collect();
    let ext = relative.extension().and_then(|s| s.to_str()).map(str::to_ascii_lowercase);
    if !matches!(ext.as_deref(), Some("html" | "htm")) {
        return Err(format!("{supplied} is not an .html or .htm file."));
    }
    Ok(relative)
}

/// The native `read-html`: every component below the canonical root is walked without following
/// symlinks, and the leaf must be a regular UTF-8 file of 1..=512 KiB.
fn read_workspace_html(canonical_root: &Path, relative: &Path) -> Option<String> {
    let mut cur = canonical_root.to_path_buf();
    for comp in relative.components() {
        cur.push(comp);
        let meta = std::fs::symlink_metadata(&cur).ok()?;
        if meta.file_type().is_symlink() {
            return None;
        }
    }
    let meta = std::fs::symlink_metadata(&cur).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_HTML_ARTIFACT_BYTES as u64 {
        return None;
    }
    let bytes = std::fs::read(&cur).ok()?;
    if bytes.is_empty() || bytes.len() > MAX_HTML_ARTIFACT_BYTES {
        return None;
    }
    String::from_utf8(bytes).ok()
}

#[async_trait]
impl AgentTool for RenderArtifactTool {
    fn name(&self) -> &str {
        RENDER_ARTIFACT_TOOL_NAME
    }

    fn label(&self) -> &str {
        "Render Artifact"
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn parameters(&self) -> &Value {
        &self.parameters
    }

    fn replay(&self) -> Option<ReplayPolicy> {
        Some(ReplayPolicy::Never)
    }

    async fn execute(
        &self,
        tool_call_id: &str,
        obj: aiden_json::Object,
        cancel: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let _draw_guard = self.drawn.as_ref().map(DrawnVisuals::begin_draw);
        if let Some(reason) =
            generative_ui_unavailable_reason(RENDER_ARTIFACT_TOOL_NAME, self.on_request, self.visualize)
        {
            return Err(ToolFailure(reason));
        }
        let mut st = self.state.lock().await;
        const CANCELLED: &str = "Artifact rendering was cancelled.";
        if cancel.is_cancelled() {
            return Err(tool_fail(CANCELLED));
        }
        let raw_title = obj.get("title").and_then(Value::as_str).unwrap_or("");
        let title = require_generative_ui_title(raw_title, RENDER_ARTIFACT_TOOL_NAME).map_err(tool_fail)?;
        let layout = match obj.get("layout") {
            None => HtmlArtifactLayout::Column,
            Some(v) => match v.as_str() {
                Some("column") => HtmlArtifactLayout::Column,
                Some("wide") => HtmlArtifactLayout::Wide,
                _ => return Err(tool_fail(r#"render_artifact layout must be "column" or "wide"."#)),
            },
        };
        let inline_html = obj.get("html").and_then(Value::as_str).filter(|s| !s.is_empty());
        let supplied_path = obj.get("path").and_then(Value::as_str).filter(|s| !s.is_empty());
        if inline_html.is_some() == supplied_path.is_some() {
            return Err(tool_fail("render_artifact requires exactly one of html or path."));
        }
        let (html, source_label) = if let Some(supplied_path) = supplied_path {
            let Some(root) = &self.workspace_root else {
                return Err(tool_fail("render_artifact path requires workspace access; pass html instead."));
            };
            let canonical_root = std::fs::canonicalize(root).map_err(|e| tool_fail(e.to_string()))?;
            if !canonical_root.is_dir() {
                return Err(tool_fail("The workspace root is not a directory."));
            }
            let relative = resolve_workspace_html(supplied_path).map_err(tool_fail)?;
            let relative_label = relative.to_string_lossy().into_owned();
            let html = read_workspace_html(&canonical_root, &relative)
                .ok_or_else(|| tool_fail(format!("Path \"{relative_label}\" could not be read safely.")))?;
            if cancel.is_cancelled() {
                return Err(tool_fail(CANCELLED));
            }
            (html, relative_label)
        } else {
            (inline_html.unwrap_or_default().to_owned(), "inline HTML".to_owned())
        };
        validate_generative_ui_html(&html).map_err(tool_fail)?;
        let script_check = describe_generative_ui_script_check(
            &check_generative_ui_scripts(&html),
            "call render_artifact again with the same title to replace it",
        );
        let size = html_artifact_byte_length(&html) as u64;
        let replacing = st.titles.get(title).cloned();
        let next_bytes = (st.displayed_bytes + size).saturating_sub(replacing.as_ref().map_or(0, |r| r.size));
        if replacing.is_none() {
            if st.displayed_count >= MAX_HTML_ARTIFACTS_PER_RESPONSE {
                return Err(tool_fail(format!(
                    "Up to {MAX_HTML_ARTIFACTS_PER_RESPONSE} HTML artifacts can be rendered in one response."
                )));
            }
            if self.existing_chat_html_count + st.displayed_count >= MAX_HTML_ARTIFACTS_PER_CHAT {
                return Err(tool_fail(format!(
                    "This chat has reached its {MAX_HTML_ARTIFACTS_PER_CHAT}-artifact limit."
                )));
            }
        }
        if next_bytes > (MAX_HTML_ARTIFACTS_PER_RESPONSE * MAX_HTML_ARTIFACT_BYTES) as u64
            || self.existing_chat_html_bytes + next_bytes > MAX_HTML_ARTIFACT_BYTES_PER_CHAT as u64
        {
            return Err(tool_fail("HTML artifacts reached this response or chat's storage limit."));
        }
        if cancel.is_cancelled() {
            return Err(tool_fail(CANCELLED));
        }
        let media_id = match &replacing {
            Some(r) => r.media_id.clone(),
            None => sha256_hex(&[self.namespace.as_bytes(), b"\0", tool_call_id.as_bytes()]),
        };
        let artifact = ChatHtmlArtifact {
            id: sha256_hex(&[html.as_bytes()]),
            title: title.to_owned(),
            mime_type: HTML_ARTIFACT_MIME_TYPE.to_owned(),
            size,
            media_id: media_id.clone(),
        };
        // A same-title replace stays where the visual first appeared.
        let placement_call_id = replacing.as_ref().map_or(tool_call_id, |r| r.tool_call_id.as_str()).to_owned();
        let presented = (self.on_artifact)(artifact, html, placement_call_id, layout).map_err(tool_fail)?;
        match (&replacing, presented) {
            (None, true) => {
                st.displayed_count += 1;
                st.displayed_bytes = next_bytes;
                st.titles.insert(
                    title.to_owned(),
                    DisplayedArtifact { media_id: media_id.clone(), size, tool_call_id: tool_call_id.to_owned() },
                );
            }
            (Some(previous), true) => {
                st.displayed_bytes = next_bytes;
                st.titles.insert(title.to_owned(), DisplayedArtifact { size, ..previous.clone() });
            }
            _ => {}
        }
        if presented && let Some(drawn) = &self.drawn {
            drawn.record(DrawnVisual::Html {
                title: title.to_owned(),
                visual_id: media_id,
                layout: match layout {
                    HtmlArtifactLayout::Wide => DrawnVisualLayout::Wide,
                    HtmlArtifactLayout::Column => DrawnVisualLayout::Column,
                },
            });
        }
        let text = match (&replacing, presented) {
            (None, _) => {
                format!("Rendered artifact \"{title}\" inline from {source_label} ({size} bytes).{script_check}")
            }
            (Some(_), true) => format!(
                "Replaced the artifact \"{title}\" in place from {source_label} ({size} bytes); the person now sees this version.{script_check}"
            ),
            (Some(_), false) => format!(
                "Aiden could not show this version of the artifact \"{title}\" from {source_label} ({size} bytes); the person still sees the version rendered earlier in this reply."
            ),
        };
        Ok(AgentToolResult::text(text))
    }
}

// --- visualize_guide tool ---

/// Guide modules that apply to workspace artifact pages (Aiden UI Markup).
const ARTIFACT_GUIDE_MODULES: [&str; 1] = ["catalog"];

struct VisualizeGuideTool {
    inline_visuals: bool,
    modules: &'static [&'static str],
    parameters: Value,
}

/// `createVisualizeGuideTool({ inlineVisuals })`. With inline visuals off it is still offered
/// beside `workspace_artifact`, whose pages use the same markup; it then serves only the markup
/// catalog and never mentions chat visual tools.
pub fn create_visualize_guide_tool(inline_visuals: bool) -> Arc<dyn AgentTool> {
    let modules: &'static [&'static str] =
        if inline_visuals { &GENERATIVE_UI_GUIDE_MODULES } else { &ARTIFACT_GUIDE_MODULES };
    let any_of: Vec<serde_json::Value> =
        modules.iter().map(|m| serde_json::json!({ "const": m, "type": "string" })).collect();
    let parameters = json!({
        "type": "object",
        "properties": {
            "modules": {
                "minItems": 1,
                "maxItems": modules.len(),
                "type": "array",
                "items": { "anyOf": any_of }
            }
        },
        "required": ["modules"]
    });
    Arc::new(VisualizeGuideTool { inline_visuals, modules, parameters })
}

#[async_trait]
impl AgentTool for VisualizeGuideTool {
    fn name(&self) -> &str {
        VISUALIZE_GUIDE_TOOL_NAME
    }

    fn label(&self) -> &str {
        "Visualize Guide"
    }

    fn description(&self) -> &str {
        if self.inline_visuals {
            "Read Aiden's design guidance for inline visuals before your first render_artifact call in a conversation. Request only the modules you need."
        } else {
            "Read the Aiden UI Markup guide (components, data, state and buttons) before your first workspace_artifact page in a conversation. Request the \"catalog\" module."
        }
    }

    fn parameters(&self) -> &Value {
        &self.parameters
    }

    fn replay(&self) -> Option<ReplayPolicy> {
        Some(ReplayPolicy::Never)
    }

    async fn execute(
        &self,
        _tool_call_id: &str,
        params: aiden_json::Object,
        _cancel: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let refusal =
            || tool_fail(format!("visualize_guide modules must be one or more of: {}.", self.modules.join(", ")));
        let Some(requested) = params.get("modules").and_then(Value::as_array) else {
            return Err(refusal());
        };
        if requested.is_empty() {
            return Err(refusal());
        }
        let mut names: Vec<&str> = Vec::with_capacity(requested.len());
        for module in requested {
            match module.as_str() {
                Some(name) if is_generative_ui_guide_module(name) && self.modules.contains(&name) => names.push(name),
                _ => return Err(refusal()),
            }
        }
        Ok(AgentToolResult::text(generative_ui_guide(&names, self.inline_visuals)))
    }
}
