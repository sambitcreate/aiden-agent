//! Live agent tools, prompt sections, turn placement hooks, and transcript HTML visual placement
//! wired over [`DesktopDesignRuntime`].
//!
//! Provides:
//! - Live `canvas_*` tools (`create_design_canvas_tools`)
//! - Live `design_system` tool (the turn's [`ChatDesignMdTurn`] over real `DesignMdReader`)
//! - Live `design_mode` tool (`DesignModeTool` toggling design mode on the chat)
//! - Live `design_app` tool (`create_design_app_tool` over real `DesignAppServers` + `DesignBoardServers`)
//! - `design_mode_prompt_section_for_turn`
//! - `place_turn_artifacts`, `place_turn_images`, `place_turn_styles` wired with `PendingEntries`

use std::collections::HashSet;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_agent_core::{AgentTool, AgentToolResult, CancelSignal, ToolFailure, ToolUpdates};
use aiden_core::{IdSource, RandomIds};
use aiden_design_canvas::app_frames::app_frame_errors::DesignAppFrameErrors;
use aiden_design_canvas::app_server_b::app_tool::{
    DESIGN_APP_TOOL_DESCRIPTION, DESIGN_APP_TOOL_NAME, DesignAppTool, DesignAppToolBoards, DesignAppToolDeps,
    DesignBoardStartInput, DesignComponentCardEntry, DesignComponentDiscovery, DesignComponentFileEntry,
    create_design_app_tool,
};
use aiden_design_canvas::app_server_b::launch_support::{
    ActionActor, CancelToken as AppCancelToken, DesignAppLogs, WorkspacePermission,
};
use aiden_design_canvas::app_server_b::server_main::DesignAppScaffoldPage;
use aiden_design_canvas::canvas_store::store::BoxFuture;
use aiden_design_canvas::canvas_store::views::DesignTurnPages;
use aiden_design_canvas::canvas_store::written_pages::{
    EARLIER_PAGES_LIMIT, PlaceWrittenComponentsInput, PlaceWrittenPagesInput, RouteWrittenFileSinks,
    WrittenComponentCard, WrittenRouteTurn, create_written_route_turn, place_written_components_on_canvas,
    place_written_pages_on_canvas, route_written_file, written_file_path, written_route_data,
};
use aiden_design_canvas::canvas_tools::artifact_frames::{
    CanvasArtifact, CanvasImage, PendingEntryFn, PlacedImagesOutcome, place_artifacts_on_canvas, place_images_on_canvas,
};
use aiden_design_canvas::canvas_tools::design_mode_tool::{
    ConsentAbortSignal, ConsentResult, DESIGN_MODE_TOOL_LABEL, DESIGN_MODE_TOOL_NAME, DesignModeTool,
    DesignModeToolDeps, design_mode_tool_definition,
};
use aiden_design_canvas::canvas_tools::skill::{DesignPromptMode, design_mode_prompt_section};
use aiden_design_canvas::canvas_tools::styles_frames::{DraftedStylesOutcome, place_drafted_styles_frame};
use aiden_design_canvas::canvas_tools::tools::{
    AbortToken, CanvasAppsDep, CanvasBoardsDep, CanvasFocusRequest, CanvasFrameErrorsDep, CanvasTool,
    CanvasToolContent, DesignCanvasToolDeps, DiscoveredComponentCard, DiscoveredComponentFile,
    StoredFrameError as ToolStoredFrameError, ToolAppStatus, ToolAppsSnapshot, ToolBoardStatus, ToolBoardsSnapshot,
    ToolComponentDiscovery, create_design_canvas_tools,
};
use aiden_design_canvas::components::board_server_main::{BoardRetryInput, BoardStartInput};
use aiden_design_canvas::components::common::{DesignBoardSnapshot, DesignBoardStatus, DesignStartedBy};
use aiden_design_canvas::components::component_discovery::{
    ComponentDiscoveryOutput, DesignComponentDiscovery as WorkspaceComponents,
};
use aiden_design_canvas::design_md::support::CancellationToken as MdCancelToken;
use aiden_design_core::canvas_summary::DesignViewState;
use aiden_design_core::design_app::DesignAppsSnapshot as CoreAppsSnapshot;
use aiden_json::schema::literals;
use aiden_json::{Object as AidenObject, Value as AidenValue, json as aiden_json};
use aiden_pi_ai::{Content, ImageContent};
use aiden_tools::seam::ReplayPolicy;
use async_trait::async_trait;
use serde_json::Value as SerdeValue;

use crate::design::canvas_snapshot::{report_app_frame_added, snapshot_for};
use crate::design::design_md_turn::{ChatDesignMdTurn, design_md_line};
use crate::design::runtime::{DesignRuntimeNotification, DesktopDesignRuntime};

fn serde_to_aiden(value: &SerdeValue) -> AidenValue {
    serde_json::to_string(value).ok().and_then(|s| aiden_json::parse(&s).ok()).unwrap_or_else(|| aiden_json!({}))
}

fn aiden_object_to_serde(obj: &AidenObject) -> SerdeValue {
    let raw = aiden_json::to_string(&AidenValue::Object(obj.clone()));
    serde_json::from_str(&raw).unwrap_or_else(|_| serde_json::json!({}))
}

fn replay_policy_from_str(s: &str) -> ReplayPolicy {
    match s {
        "safe" => ReplayPolicy::Safe,
        _ => ReplayPolicy::Never,
    }
}

fn lock_unpoisoned<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Callback invoked when the `design_mode` agent tool toggles design mode on a chat.
pub type DesignModeChangeFn = Arc<dyn Fn(&str, bool) -> Result<(), String> + Send + Sync>;

/// Turn-scoped configuration for assembling live design tools.
#[derive(Clone)]
pub struct DesignTurnToolsInput {
    pub chat_id: String,
    pub workspace_id: String,
    pub workspace_root: PathBuf,
    pub design_mode: bool,
    pub design_live: bool,
    pub sees_images: bool,
    pub permission: WorkspacePermission,
    pub view_state: Option<DesignViewState>,
    /// A person's own turn, not a scheduled, goal or lead chat's one.
    pub attended: bool,
    /// The turn doesn't exclude `canvas_place_frame`.
    pub may_place_frames: bool,
    /// The chat could write a DESIGN.md it is offered (`designOfferable`).
    pub offerable: bool,
    /// The turn has `ask_user_question`; the offer asks with it.
    pub ask_offered: bool,
    /// Optional callback invoked when the `design_mode` tool toggles design mode on `chat_id`.
    /// When absent, updates `DesktopDesignRuntime::set_chat_design_mode` directly.
    pub on_design_mode_change: Option<DesignModeChangeFn>,
}

// ── Adapters bridging DesktopDesignRuntime onto canvas/app tool traits ──

struct RuntimeAppsAdapter {
    runtime: Arc<DesktopDesignRuntime>,
}

impl CanvasAppsDep for RuntimeAppsAdapter {
    fn snapshot<'a>(&'a self, workspace_id: &'a str) -> BoxFuture<'a, ToolAppsSnapshot> {
        let srv = self.runtime.app_servers.clone();
        let ws = workspace_id.to_owned();
        Box::pin(async move {
            let snap = srv.snapshot(&ws).await;
            ToolAppsSnapshot {
                apps: snap
                    .apps
                    .into_iter()
                    .map(|a| ToolAppStatus {
                        app_root: a.app_root,
                        phase: a.phase,
                        exit_code: a.exit_code.flatten(),
                        signal: a.signal,
                    })
                    .collect(),
                candidates: snap.candidates.into_iter().map(|c| c.app_root).collect(),
                chosen: snap.chosen,
            }
        })
    }
}

struct RuntimeBoardsAdapter {
    runtime: Arc<DesktopDesignRuntime>,
}

impl CanvasBoardsDep for RuntimeBoardsAdapter {
    fn snapshot<'a>(&'a self, workspace_id: &'a str) -> BoxFuture<'a, ToolBoardsSnapshot> {
        let boards = self.runtime.board_servers.clone();
        let ws = workspace_id.to_owned();
        Box::pin(async move {
            let snap = boards.snapshot(&ws).await;
            ToolBoardsSnapshot {
                boards: snap
                    .boards
                    .into_iter()
                    .map(|b| ToolBoardStatus { app_root: b.app_root, phase: b.phase, exit_code: b.exit_code.flatten() })
                    .collect(),
            }
        })
    }
}

impl DesignAppToolBoards for RuntimeBoardsAdapter {
    fn snapshot(&self, workspace_id: &str) -> BoxFuture<'static, DesignBoardSnapshot> {
        let boards = self.runtime.board_servers.clone();
        let ws = workspace_id.to_owned();
        Box::pin(async move { boards.snapshot(&ws).await })
    }

    fn start(&self, input: DesignBoardStartInput) -> BoxFuture<'static, DesignBoardStatus> {
        let boards = self.runtime.board_servers.clone();
        let owner = self.runtime.primary_board_owner();
        let by = match input.by {
            ActionActor::Person => DesignStartedBy::Person,
            ActionActor::Aiden => DesignStartedBy::Aiden,
        };
        Box::pin(async move {
            boards
                .start(BoardStartInput {
                    chat_id: input.chat_id,
                    workspace_id: input.workspace_id,
                    app_root: input.app_root,
                    by,
                    owner,
                    signal: None,
                })
                .await
        })
    }

    fn stop(&self, workspace_id: &str, app_root: &str) -> BoxFuture<'static, DesignBoardStatus> {
        let boards = self.runtime.board_servers.clone();
        let ws = workspace_id.to_owned();
        let root = app_root.to_owned();
        Box::pin(async move { boards.stop(&ws, &root).await })
    }

    fn restart(&self, input: DesignBoardStartInput) -> BoxFuture<'static, DesignBoardStatus> {
        let boards = self.runtime.board_servers.clone();
        let owner = self.runtime.primary_board_owner();
        let by = match input.by {
            ActionActor::Person => DesignStartedBy::Person,
            ActionActor::Aiden => DesignStartedBy::Aiden,
        };
        Box::pin(async move {
            boards
                .restart(BoardStartInput {
                    chat_id: input.chat_id,
                    workspace_id: input.workspace_id,
                    app_root: input.app_root,
                    by,
                    owner,
                    signal: None,
                })
                .await
        })
    }

    fn retry(&self, input: DesignBoardStartInput) -> BoxFuture<'static, DesignBoardStatus> {
        let boards = self.runtime.board_servers.clone();
        let owner = self.runtime.primary_board_owner();
        Box::pin(async move {
            boards
                .retry(BoardRetryInput {
                    chat_id: input.chat_id,
                    workspace_id: input.workspace_id,
                    app_root: input.app_root,
                    owner,
                    signal: None,
                })
                .await
        })
    }

    fn logs(
        &self,
        workspace_id: &str,
        app_root: &str,
        after: Option<usize>,
        max_bytes: usize,
    ) -> BoxFuture<'static, DesignAppLogs> {
        let boards = self.runtime.board_servers.clone();
        let ws = workspace_id.to_owned();
        let root = app_root.to_owned();
        Box::pin(async move {
            let log = boards.logs(&ws, &root, after, Some(max_bytes)).await;
            DesignAppLogs {
                run: log.run,
                text: log.text,
                from: log.from,
                next: log.next,
                end: log.end,
                truncated: log.truncated,
            }
        })
    }

    fn on_status(&self, listener: Box<dyn Fn(DesignBoardSnapshot) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        let shared = Arc::new(listener);
        self.runtime.board_servers.on_status(Arc::new(move |snap| shared(snap)))
    }
}

struct RuntimeFrameErrorsAdapter {
    errors: Arc<Mutex<DesignAppFrameErrors>>,
}

impl CanvasFrameErrorsDep for RuntimeFrameErrorsAdapter {
    fn error_for(&self, workspace_id: &str, frame_id: &str, route: Option<&str>) -> Option<ToolStoredFrameError> {
        let err = lock_unpoisoned(&self.errors).error_for(workspace_id, frame_id, route)?;
        Some(ToolStoredFrameError {
            origin: match err.origin {
                aiden_design_core::app_frame_errors::AppFrameErrorReportOrigin::Page => "page".to_owned(),
                aiden_design_core::app_frame_errors::AppFrameErrorReportOrigin::Load => "load".to_owned(),
            },
            message: err.message,
            source: err.source,
            more: err.more.and_then(|m| usize::try_from(m).ok()),
        })
    }

    fn retain(&self, workspace_id: &str, frame_ids: &HashSet<String>) {
        lock_unpoisoned(&self.errors).retain(workspace_id, frame_ids);
    }
}

// ── AgentTool adapters ──

struct CanvasAgentTool {
    tool: CanvasTool,
    parameters: AidenValue,
}

impl CanvasAgentTool {
    fn new(tool: CanvasTool) -> Self {
        let parameters = serde_to_aiden(&tool.parameters);
        Self { tool, parameters }
    }
}

#[async_trait]
impl AgentTool for CanvasAgentTool {
    fn name(&self) -> &str {
        self.tool.name
    }

    fn label(&self) -> &str {
        self.tool.label
    }

    fn description(&self) -> &str {
        &self.tool.description
    }

    fn parameters(&self) -> &AidenValue {
        &self.parameters
    }

    fn replay(&self) -> Option<ReplayPolicy> {
        Some(replay_policy_from_str(self.tool.replay))
    }

    async fn execute(
        &self,
        _tool_call_id: &str,
        arguments: AidenObject,
        signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let abort = Arc::new(AbortToken::new());
        if signal.is_cancelled() {
            abort.abort();
        }
        let args = aiden_object_to_serde(&arguments);
        let running = self.tool.execute(args, Some(Arc::clone(&abort)));
        tokio::pin!(running);
        let output = tokio::select! {
            output = &mut running => output,
            () = signal.cancelled() => {
                abort.abort();
                (&mut running).await
            }
        };
        let output = output.map_err(|e| ToolFailure(e.to_string()))?;
        let content: Vec<Content> = output
            .content
            .into_iter()
            .map(|item| match item {
                CanvasToolContent::Text(t) => Content::text(t),
                CanvasToolContent::Image { data, mime_type } => Content::Image(ImageContent { data, mime_type }),
            })
            .collect();
        Ok(AgentToolResult { content, ..AgentToolResult::default() })
    }
}

fn design_system_parameters() -> AidenValue {
    aiden_json!({
        "type": "object",
        "properties": {
            "action": {
                "type": "string",
                "enum": ["read", "lint", "export", "draft"]
            },
            "appRoot": {
                "type": "string",
                "maxLength": 200,
                "description": "The app's folder, workspace-relative (\".\" for the root). Defaults to the app the canvas note names first."
            },
            "format": {
                "type": "string",
                "enum": ["css-tailwind", "json-tailwind", "dtcg", "css-vars"]
            },
            "content": {
                "type": "string",
                "maxLength": 65_536,
                "description": "lint only: DESIGN.md text to check before you write it."
            }
        },
        "required": ["action"]
    })
}

struct DesignSystemAgentTool {
    md: Arc<ChatDesignMdTurn>,
    parameters: AidenValue,
}

impl DesignSystemAgentTool {
    fn new(md: Arc<ChatDesignMdTurn>) -> Self {
        Self { md, parameters: design_system_parameters() }
    }
}

#[async_trait]
impl AgentTool for DesignSystemAgentTool {
    fn name(&self) -> &str {
        self.md.turn.tool.name
    }

    fn label(&self) -> &str {
        self.md.turn.tool.label
    }

    fn description(&self) -> &str {
        self.md.turn.tool.description
    }

    fn parameters(&self) -> &AidenValue {
        &self.parameters
    }

    fn replay(&self) -> Option<ReplayPolicy> {
        Some(ReplayPolicy::Safe)
    }

    async fn execute(
        &self,
        tool_call_id: &str,
        arguments: AidenObject,
        signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let token = MdCancelToken::new();
        if signal.is_cancelled() {
            token.abort();
        }
        let params = aiden_object_to_serde(&arguments);
        let run = self.md.turn.tool.execute(tool_call_id, &params, Some(&token));
        tokio::pin!(run);
        let result = tokio::select! {
            result = &mut run => result,
            () = signal.cancelled() => {
                token.abort();
                run.await
            }
        }
        .map_err(|e| ToolFailure(e.message))?;
        Ok(AgentToolResult::text(result.text().to_owned()))
    }
}

struct RuntimeDesignModeDeps {
    runtime: Arc<DesktopDesignRuntime>,
    chat_id: String,
    canvas_tool_names: Vec<String>,
    on_change: Option<DesignModeChangeFn>,
}

impl DesignModeToolDeps for RuntimeDesignModeDeps {
    fn is_on<'a>(&'a self) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(async move { self.runtime.chat_record(&self.chat_id).is_some_and(|c| c.design_mode) })
    }

    fn request_enter<'a>(
        &'a self,
        reason: String,
        signal: Option<&'a ConsentAbortSignal>,
    ) -> Pin<Box<dyn Future<Output = ConsentResult> + Send + 'a>> {
        Box::pin(async move {
            if signal.is_some_and(ConsentAbortSignal::is_aborted) {
                return ConsentResult::Unavailable;
            }
            let owner = self.runtime.primary_mode_owner();
            let result = self.runtime.mode_consent.request(&self.chat_id, &reason, owner, signal).await;
            if result == ConsentResult::Entered {
                self.runtime.forget_design_mode_decline(&self.chat_id);
                if let Some(ref cb) = self.on_change
                    && !self.runtime.chat_record(&self.chat_id).is_some_and(|c| c.design_mode)
                    && cb(&self.chat_id, true).is_err()
                {
                    return ConsentResult::Unavailable;
                }
                self.runtime.set_chat_design_mode(&self.chat_id, true);
            }
            result
        })
    }

    fn exit<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            if let Some(ref cb) = self.on_change {
                drop(cb(&self.chat_id, false));
            }
            self.runtime.revoke_design_grant(&self.chat_id);
            self.runtime.clear_design_styles_watch(&self.chat_id);
            self.runtime.set_chat_design_mode(&self.chat_id, false);
        })
    }

    fn canvas_tool_names(&self) -> &[String] {
        &self.canvas_tool_names
    }
}

struct DesignModeAgentTool {
    tool: DesignModeTool<RuntimeDesignModeDeps>,
    parameters: AidenValue,
}

impl DesignModeAgentTool {
    fn new(deps: RuntimeDesignModeDeps) -> Self {
        let def = design_mode_tool_definition();
        Self { tool: DesignModeTool::new(deps), parameters: def.parameters }
    }
}

#[async_trait]
impl AgentTool for DesignModeAgentTool {
    fn name(&self) -> &str {
        DESIGN_MODE_TOOL_NAME
    }

    fn label(&self) -> &str {
        DESIGN_MODE_TOOL_LABEL
    }

    fn description(&self) -> &str {
        self.tool.description()
    }

    fn parameters(&self) -> &AidenValue {
        &self.parameters
    }

    fn replay(&self) -> Option<ReplayPolicy> {
        Some(ReplayPolicy::Never)
    }

    async fn execute(
        &self,
        _tool_call_id: &str,
        arguments: AidenObject,
        signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let abort = ConsentAbortSignal::new();
        if signal.is_cancelled() {
            abort.abort();
        }
        let val = AidenValue::Object(arguments);
        let result = self.tool.execute(&val, Some(&abort)).await;
        Ok(AgentToolResult::text(aiden_json::to_string(&result)))
    }
}

fn design_app_parameters() -> AidenValue {
    aiden_json!({
        "type": "object",
        "properties": {
            "action": literals(&[
                "status", "start", "stop", "restart", "logs", "choose", "routes",
                "scaffold", "components", "board_start", "board_stop", "board_restart", "board_logs",
            ]),
            "root": { "type": "string", "maxLength": 200, "description": "An app root from status, such as \".\" or \"apps/web\"." },
            "script": { "type": "string", "maxLength": 200, "description": "choose: the package.json script that runs the app." },
            "install": { "type": "boolean", "description": "restart: install the dependencies first." },
            "lines": {
                "type": "integer",
                "minimum": 1,
                "maximum": 200,
                "description": "logs: how many of the newest lines, default 50."
            }
        },
        "required": ["action"]
    })
}

struct DesignAppAgentTool {
    tool: DesignAppTool,
    parameters: AidenValue,
}

impl DesignAppAgentTool {
    fn new(tool: DesignAppTool) -> Self {
        Self { tool, parameters: design_app_parameters() }
    }
}

#[async_trait]
impl AgentTool for DesignAppAgentTool {
    fn name(&self) -> &str {
        DESIGN_APP_TOOL_NAME
    }

    fn label(&self) -> &str {
        "Design app"
    }

    fn description(&self) -> &str {
        DESIGN_APP_TOOL_DESCRIPTION
    }

    fn parameters(&self) -> &AidenValue {
        &self.parameters
    }

    fn replay(&self) -> Option<ReplayPolicy> {
        Some(ReplayPolicy::Never)
    }

    async fn execute(
        &self,
        _tool_call_id: &str,
        arguments: AidenObject,
        signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let token = AppCancelToken::new();
        if signal.is_cancelled() {
            token.abort(Some("cancelled"));
        }
        let args = aiden_object_to_serde(&arguments);
        let output = self.tool.execute(args, Some(token)).await;
        Ok(AgentToolResult::text(output.text))
    }
}

impl DesktopDesignRuntime {
    /// Closes the open pages, their network policy and the file watchers. Nothing is written.
    pub(super) fn close_pages(&self) {
        let app_status = self._unsub_app_status.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(unsubscribe) = app_status {
            unsubscribe();
        }
        let board_status = self._unsub_board_status.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(unsubscribe) = board_status {
            unsubscribe();
        }
        self.page_broker.dispose();
        self.file_watcher.clear_all();
        self.design_md_watcher.close_all();
        self.app_save_watcher.close_all();
        self.grants.revoke_all();
        self.component_snapshots.dispose();
    }

    /// Lets go of what refers back to this runtime (`crate::quit`): the open pages, the boards, and
    /// what each chat's turn may do with the canvas, whose mode switch reaches the chat service.
    /// `shutdown` did the first two already, unless this is a crash. The window is gone too, so
    /// its unanswered consent cards close: a waiting card and its window hold each other.
    pub fn detach(&self) {
        if let Some(window) = self.primary_owner() {
            window.invalidate();
        }
        self.close_pages();
        self.board_servers.dispose();
        self.canvas_turns.clear();
    }
}

// ── Public builders for Wave I3-C2 (`turns/tools.rs`) ──

/// Builds the full live Design Mode tool set for a chat turn:
/// - `design_mode` (always included for eligible desktop workspace chats)
/// - When `input.design_mode` is true:
///   - all `canvas_*` tools over `runtime.chat_canvases` + `runtime.views` + `runtime.pending_entries`
///   - live `design_system` over `runtime.design_md_reader` (when `design_live`)
///   - live `design_app` over `runtime.app_servers` + `runtime.board_servers` (when `design_live`)
pub fn build_design_turn_tools(
    runtime: &Arc<DesktopDesignRuntime>,
    input: DesignTurnToolsInput,
) -> Vec<Arc<dyn AgentTool>> {
    let mut out: Vec<Arc<dyn AgentTool>> = Vec::new();
    let mut canvas_tool_names: Vec<String> = Vec::new();

    if input.design_mode {
        let pages = runtime.turn_pages(&input.chat_id, input.view_state.clone());
        let app_pages = pages.clone();
        let pending_entry = pending_entry_waiter(runtime, &input.chat_id);
        let broadcast_rt = Arc::clone(runtime);
        let still_rt = Arc::clone(runtime);
        let still_chat = input.chat_id.clone();
        let (focus_rt, focus_chat) = (Arc::clone(runtime), input.chat_id.clone());

        let disc_svc = Arc::clone(&runtime.component_discovery);
        let disc_ws = input.workspace_root.clone();

        let md_turn = input.design_live.then(|| runtime.design_md_turns.of(runtime, &input));
        let canvas_tools = create_design_canvas_tools(DesignCanvasToolDeps {
            chat_id: input.chat_id.clone(),
            workspace_root: input.workspace_root.clone(),
            store: Arc::clone(&runtime.chat_canvases)
                as Arc<dyn aiden_design_canvas::canvas_tools::tools::DesignCanvasStorePort>,
            broadcast: Arc::new(move |updated| {
                broadcast_rt.emit_notification(DesignRuntimeNotification::CanvasUpdated(updated));
            }),
            pages: Some(pages),
            still_available: Some(Arc::new(move || {
                let rt = Arc::clone(&still_rt);
                let cid = still_chat.clone();
                Box::pin(async move { rt.chat_record(&cid).is_some_and(|c| c.design_mode) })
            })),
            is_live: Some(Arc::clone(&runtime.live_chats)),
            pending_entry: Some(pending_entry),
            new_id: Some(Arc::new(|| RandomIds.uuid())),
            // `focusDesignCanvas`: the window showing the chat's canvas shows the page and fits the frames.
            focus: Some(Arc::new(move |request: CanvasFocusRequest| {
                focus_rt.emit_notification(DesignRuntimeNotification::FocusRequested(
                    aiden_design_canvas::canvas_tools::handlers::FocusRequest {
                        chat_id: focus_chat.clone(),
                        page_id: request.page_id,
                        frame_ids: request.frame_ids,
                        focus_id: request.focus_id,
                        own: None,
                    },
                ));
            })),
            snapshot: Some(snapshot_for(runtime, &input)),
            sees_images: input.sees_images,
            inspect: Some(crate::design::inspect_page::inspect_for(runtime, &input)),
            now_iso: None,
            view_state: input.view_state.clone(),
            design_md_line: md_turn.clone().map(design_md_line),
            design_live: input.design_live,
            apps: Some(Arc::new(RuntimeAppsAdapter { runtime: Arc::clone(runtime) })),
            boards: Some(Arc::new(RuntimeBoardsAdapter { runtime: Arc::clone(runtime) })),
            discover_components: Some(Arc::new(move |app_root: Option<String>| {
                let svc = Arc::clone(&disc_svc);
                let ws_root = disc_ws.clone();
                let root = app_root.unwrap_or_else(|| ".".to_owned());
                Box::pin(async move {
                    tokio::task::spawn_blocking(move || match svc.discover(&ws_root, &root, false) {
                        ComponentDiscoveryOutput::Ok(res) => ToolComponentDiscovery::Ok {
                            app_root: root,
                            files: res
                                .files
                                .into_iter()
                                .map(|f| DiscoveredComponentFile {
                                    file: f.file,
                                    title: Some(f.title),
                                    problem: f.problem.map(|p| format!("{p:?}").to_ascii_lowercase()),
                                    cards: f
                                        .cards
                                        .into_iter()
                                        .map(|c| DiscoveredComponentCard {
                                            export_name: c.export_name,
                                            title: c.title,
                                            width: c.width,
                                            height: c.height,
                                        })
                                        .collect(),
                                })
                                .collect(),
                            truncated: res.truncated,
                        },
                        ComponentDiscoveryOutput::Unconfined { app_root } => ToolComponentDiscovery::Error {
                            message: format!("App root '{app_root}' is outside the workspace."),
                        },
                    })
                    .await
                    .unwrap_or_else(|e| ToolComponentDiscovery::Error { message: e.to_string() })
                })
            })),
            // 3b (S85): what each live frame's guard blocked, summed over its mounts.
            blocked_for: input.design_live.then(|| {
                let broker = Arc::clone(&runtime.page_broker);
                Arc::new(move |frame_id: &str| broker.registry().map_or(0, |r| r.blocked_for_frame(frame_id)))
                    as Arc<dyn Fn(&str) -> i64 + Send + Sync>
            }),
            frame_errors: Some(Arc::new(RuntimeFrameErrorsAdapter { errors: Arc::clone(&runtime.app_frame_errors) })),
            on_app_frame_added: input
                .design_live
                .then(|| Arc::new(|width| report_app_frame_added("aiden", width)) as Arc<dyn Fn(i64) + Send + Sync>),
            inspect_app: input
                .design_live
                .then(|| crate::design::inspect_app::inspect_app_for(runtime, input.workspace_root.clone())),
        });

        for tool in canvas_tools {
            canvas_tool_names.push(tool.name.to_owned());
            out.push(Arc::new(CanvasAgentTool::new(tool)));
        }

        if input.design_live {
            // `mdTurn.tool`: a draft only places its Styles frame once the turn that wrote it ends.
            out.extend(md_turn.map(|turn| Arc::new(DesignSystemAgentTool::new(turn)) as Arc<dyn AgentTool>));

            // Live `design_app` tool backed by real `DesignAppServers` + `DesignBoardServers`.
            let app_still_rt = Arc::clone(runtime);
            let app_still_chat = input.chat_id.clone();
            let app_disc_svc = Arc::clone(&runtime.component_discovery);
            let app_disc_ws = input.workspace_root.clone();
            let app_owner_rt = Arc::clone(runtime);
            let app_page_chat = input.chat_id.clone();
            let app_tool = create_design_app_tool(DesignAppToolDeps {
                workspace_id: input.workspace_id.clone(),
                chat_id: input.chat_id.clone(),
                permission: input.permission,
                owner: Arc::new(move || app_owner_rt.primary_app_owner()),
                still_available: Arc::new(move || {
                    let rt = Arc::clone(&app_still_rt);
                    let cid = app_still_chat.clone();
                    Box::pin(async move { rt.chat_record(&cid).is_some_and(|c| c.design_mode) })
                }),
                servers: Arc::new(runtime.app_servers.clone()),
                boards: Some(Arc::new(RuntimeBoardsAdapter { runtime: Arc::clone(runtime) })),
                discover_components: Some(Arc::new(move |app_root: Option<String>| {
                    let svc = Arc::clone(&app_disc_svc);
                    let ws_root = app_disc_ws.clone();
                    let root = app_root.unwrap_or_else(|| ".".to_owned());
                    Box::pin(async move {
                        tokio::task::spawn_blocking(move || match svc.discover(&ws_root, &root, false) {
                            ComponentDiscoveryOutput::Ok(res) => DesignComponentDiscovery::Ok {
                                app_root: root,
                                framework: None,
                                setup_file: res.setup_file,
                                setup_error: res.setup_error.map(|e| format!("{e:?}")),
                                files: res
                                    .files
                                    .into_iter()
                                    .map(|f| DesignComponentFileEntry {
                                        file: f.file,
                                        title: f.title,
                                        cards: f
                                            .cards
                                            .into_iter()
                                            .map(|c| DesignComponentCardEntry {
                                                export_name: c.export_name,
                                                title: c.title,
                                                width: c.width.and_then(|v| u32::try_from(v).ok()),
                                                height: c.height.and_then(|v| u32::try_from(v).ok()),
                                            })
                                            .collect(),
                                        problem: f.problem.map(|p| format!("{p:?}").to_ascii_lowercase()),
                                    })
                                    .collect(),
                                truncated: res.truncated,
                            },
                            ComponentDiscoveryOutput::Unconfined { app_root } => {
                                DesignComponentDiscovery::Unavailable {
                                    app_root: Some(app_root),
                                    message: "App root is outside the workspace.".to_owned(),
                                }
                            }
                        })
                        .await
                        .unwrap_or_else(|e| DesignComponentDiscovery::Unavailable {
                            app_root: None,
                            message: e.to_string(),
                        })
                    })
                })),
                // The design app's `/` goes on the turn's page (`scaffoldPage: () => ({ pages:
                // designPages })`): the one Aiden showed or the message was sent from, else the
                // chat's own (`place_home` resolves it as `turn_pages` does).
                scaffold_page: Some(Arc::new(move || {
                    Some(app_pages.turn_page_id().map_or_else(
                        || DesignAppScaffoldPage::TurnPages(app_page_chat.clone()),
                        DesignAppScaffoldPage::PageId,
                    ))
                })),
                on_scaffolded: None,
                waits: None,
            });
            out.push(Arc::new(DesignAppAgentTool::new(app_tool)));
        }
    }

    // While design mode is off the canvas tools are held back, but "entered" names the ones the
    // next step declares (`canvasToolNames`).
    if !input.design_mode {
        let held = build_design_turn_tools(runtime, DesignTurnToolsInput { design_mode: true, ..input.clone() });
        canvas_tool_names.extend(held.iter().map(|t| t.name().to_owned()).filter(|name| name != "design_mode"));
    }

    // Live `design_mode` tool (toggles design mode on the chat).
    let mode_tool = DesignModeAgentTool::new(RuntimeDesignModeDeps {
        runtime: Arc::clone(runtime),
        chat_id: input.chat_id,
        canvas_tool_names,
        on_change: input.on_design_mode_change,
    });
    out.push(Arc::new(mode_tool));

    out
}

/// `prepareCanvasTools`: once design mode came on during a turn that started without it, the next
/// step declares the held canvas tools and gets the design-mode section.
pub(crate) fn prepare_entered_canvas_tools(
    runtime: &Arc<DesktopDesignRuntime>,
    chat_id: &str,
    excluded: &dyn Fn(&str) -> bool,
    now: f64,
    mut context: aiden_agent_core::AgentContext,
) -> aiden_agent_core::AgentContext {
    let Some(input) = runtime.entered_canvas_tools(chat_id) else { return context };
    let live = input.design_live;
    let held = build_design_turn_tools(runtime, DesignTurnToolsInput { design_mode: true, ..input });
    for tool in held {
        if !excluded(tool.name()) && !context.tools.iter().any(|t| t.name() == tool.name()) {
            context.tools.push(tool);
        }
    }
    context.messages = aiden_chat_orchestration::prompt::design_notes::with_design_mode_section(
        &context.messages,
        &design_mode_prompt_section_for_turn(live),
        now,
    )
    .0;
    context
}

/// Every tool [`build_design_turn_tools`] can declare or hold: a turn without the chat's window
/// refuses them all (`windowOnlyToolNames.add` for `canvasTools` and `designModeTool`).
pub const DESIGN_TURN_TOOL_NAMES: [&str; 15] = [
    "canvas_read",
    "canvas_place_frame",
    "canvas_update_frame",
    "canvas_remove_frame",
    "canvas_focus",
    "canvas_arrange",
    "canvas_page",
    "canvas_inspect",
    "canvas_comment",
    "canvas_duplicate",
    "canvas_build",
    "design_system",
    "design_app",
    "design_inspect",
    DESIGN_MODE_TOOL_NAME,
];

/// Builds the system-prompt design-mode section for a turn (`design_mode_prompt_section`).
pub fn design_mode_prompt_section_for_turn(design_live: bool) -> String {
    let mode = if design_live { DesignPromptMode::Live } else { DesignPromptMode::Limited };
    // `designMdLive(designLive)`: the DESIGN.md line goes with live apps.
    design_mode_prompt_section(design_live, mode)
}

fn pending_entry_waiter(runtime: &Arc<DesktopDesignRuntime>, chat_id: &str) -> PendingEntryFn {
    let pending = runtime.pending_entries.clone();
    let cid = chat_id.to_owned();
    Arc::new(move || {
        let pending = pending.clone();
        let cid = cid.clone();
        Box::pin(async move {
            pending.wait(&cid).await;
        })
    })
}

/// Places a turn's rendered HTML artifacts onto the chat's canvas, waiting on `PendingEntries`.
pub async fn place_turn_artifacts(
    runtime: &Arc<DesktopDesignRuntime>,
    chat_id: &str,
    pages: &DesignTurnPages,
    artifacts: &[CanvasArtifact],
) -> Result<bool, String> {
    let wait = pending_entry_waiter(runtime, chat_id);
    let broadcast_rt = Arc::clone(runtime);
    place_artifacts_on_canvas(
        chat_id,
        &runtime.chat_canvases,
        pages,
        artifacts,
        Some(&wait),
        Arc::new(move |updated| {
            broadcast_rt.emit_notification(DesignRuntimeNotification::CanvasUpdated(updated));
        }),
        &|| RandomIds.uuid(),
        None,
    )
    .await
}

/// Places a turn's generated workspace images onto the chat's canvas, waiting on `PendingEntries`.
pub async fn place_turn_images(
    runtime: &Arc<DesktopDesignRuntime>,
    chat_id: &str,
    pages: &DesignTurnPages,
    images: &[CanvasImage],
) -> Result<Option<PlacedImagesOutcome>, String> {
    let wait = pending_entry_waiter(runtime, chat_id);
    let broadcast_rt = Arc::clone(runtime);
    let check_rt = Arc::clone(runtime);
    let check_chat = chat_id.to_owned();
    place_images_on_canvas(
        chat_id,
        &runtime.chat_canvases,
        pages,
        images,
        Some(&wait),
        Some(move || {
            let rt = Arc::clone(&check_rt);
            let cid = check_chat.clone();
            async move { rt.chat_record(&cid).is_some_and(|c| c.design_mode) }
        }),
        Arc::new(move |updated| {
            broadcast_rt.emit_notification(DesignRuntimeNotification::CanvasUpdated(updated));
        }),
        &|| RandomIds.uuid(),
        None,
    )
    .await
}

/// Places a drafted `DESIGN.md` Styles frame onto the chat's canvas, waiting on `PendingEntries`.
pub async fn place_turn_styles(
    runtime: &Arc<DesktopDesignRuntime>,
    chat_id: &str,
    workspace_id: &str,
    app_root: &str,
    pages: &DesignTurnPages,
) -> DraftedStylesOutcome {
    let pending = runtime.pending_entries.clone();
    let cid = chat_id.to_owned();
    let srv = runtime.app_servers.clone();
    let broadcast_rt = Arc::clone(runtime);
    let check_rt = Arc::clone(runtime);
    let check_chat = chat_id.to_owned();
    place_drafted_styles_frame(
        chat_id,
        workspace_id,
        app_root,
        &runtime.chat_canvases,
        pages,
        move |ws_id| {
            let srv = srv.clone();
            let ws = ws_id.to_owned();
            async move {
                let snap = srv.snapshot(&ws).await;
                CoreAppsSnapshot {
                    workspace_id: snap.workspace_id,
                    target: snap.target,
                    apps: snap.apps,
                    candidates: snap.candidates,
                    chosen: snap.chosen,
                }
            }
        },
        move || {
            let rt = Arc::clone(&check_rt);
            let cid = check_chat.clone();
            async move { rt.chat_record(&cid).is_some_and(|c| c.design_mode) }
        },
        Some(move || async move {
            pending.wait(&cid).await;
        }),
        Arc::new(move |updated| {
            broadcast_rt.emit_notification(DesignRuntimeNotification::CanvasUpdated(updated));
        }),
        &|_| {},
        &|| RandomIds.uuid(),
        None,
    )
    .await
}

/// Discovery as the picker and the agent tool read it, with the discovered app's root.
pub(crate) fn tool_component_discovery(found: WorkspaceComponents) -> (Option<String>, DesignComponentDiscovery) {
    let discovery = match found {
        WorkspaceComponents::Ok { app_root, framework, setup_file, setup_error, files, truncated } => {
            DesignComponentDiscovery::Ok {
                app_root,
                framework,
                setup_file,
                setup_error: setup_error.map(|_| "board-setup-duplicate-react".to_owned()),
                files: files
                    .into_iter()
                    .map(|f| DesignComponentFileEntry {
                        file: f.file,
                        title: f.title,
                        cards: f
                            .cards
                            .into_iter()
                            .map(|c| DesignComponentCardEntry {
                                export_name: c.export_name,
                                title: c.title,
                                width: c.width.and_then(|v| u32::try_from(v).ok()),
                                height: c.height.and_then(|v| u32::try_from(v).ok()),
                            })
                            .collect(),
                        problem: f.problem.map(|_| "unreadable".to_owned()),
                    })
                    .collect(),
                truncated,
            }
        }
        WorkspaceComponents::NotReact { app_root, message } => {
            DesignComponentDiscovery::NotReact { app_root: Some(app_root), message }
        }
        WorkspaceComponents::NotSupported { app_root, message } => {
            DesignComponentDiscovery::NotSupported { app_root: Some(app_root), message }
        }
        WorkspaceComponents::Unavailable { app_root, message } => {
            DesignComponentDiscovery::Unavailable { app_root, message }
        }
    };
    let root = match &discovery {
        DesignComponentDiscovery::Ok { app_root, .. } => Some(app_root.clone()),
        DesignComponentDiscovery::NotReact { app_root, .. }
        | DesignComponentDiscovery::NotSupported { app_root, .. }
        | DesignComponentDiscovery::Unavailable { app_root, .. } => app_root.clone(),
    };
    (root, discovery)
}

/// A file Aiden wrote that may belong on the canvas.
enum WrittenFile {
    Route(String),
    Component(String),
}

/// Places the app routes Aiden writes during one turn (`placeWrittenRoute` in `llm-client.ts`): a
/// finished `write_file` / `edit_file` of a route file lands its route on this chat's page, in
/// write order and at most 12 a turn. Declares no tools and never changes a result.
pub struct WrittenRoutesExtension {
    turn: Arc<WrittenRouteTurn>,
    /// Writes waiting to be placed, in order (`pagesPlaced`); the worker ends with the turn.
    queue: tokio::sync::mpsc::UnboundedSender<WrittenFile>,
    saves: aiden_design_canvas::app_frames::app_save_watch::DesignAppSaveWatcher,
    workspace_id: String,
}

impl WrittenRoutesExtension {
    /// Builds the turn's placer; `None` without live app frames or for a chat that gets no canvas.
    pub fn for_turn(
        runtime: &Arc<DesktopDesignRuntime>,
        chat_id: &str,
        workspace_id: &str,
        workspace_root: PathBuf,
    ) -> Option<Arc<Self>> {
        if !runtime.design_live_enabled() || workspace_id.trim().is_empty() || workspace_id == "assistant" {
            return None;
        }
        if runtime.chat_record(chat_id).is_some_and(|chat| chat.bot_id.is_some()) {
            return None;
        }
        let servers = runtime.app_servers.clone();
        let ws = workspace_id.to_owned();
        let component_root = workspace_root.clone();
        let turn = Arc::new(create_written_route_turn(
            Arc::new(move || {
                let (servers, ws, root) = (servers.clone(), ws.clone(), workspace_root.clone());
                Box::pin(async move {
                    let snap = servers.snapshot(&ws).await;
                    let snapshot = CoreAppsSnapshot {
                        workspace_id: snap.workspace_id,
                        target: snap.target,
                        apps: snap.apps,
                        candidates: snap.candidates,
                        chosen: snap.chosen,
                    };
                    let config = tokio::task::spawn_blocking(move || {
                        aiden_design_canvas::design_md::support::read_canvas_config(&root)
                    })
                    .await
                    .ok()
                    .flatten();
                    written_route_data(Some(&snapshot), config.as_ref())
                })
            }),
            None,
        ));
        let (queue, mut writes) = tokio::sync::mpsc::unbounded_channel::<WrittenFile>();
        let placer = Arc::new(Self {
            turn: Arc::clone(&turn),
            queue,
            saves: runtime.app_save_watcher.clone(),
            workspace_id: workspace_id.to_owned(),
        });
        let (rt, chat, ws) = (Arc::clone(runtime), chat_id.to_owned(), workspace_id.to_owned());
        runtime.spawn(async move {
            let mut cards_placed = 0;
            while let Some(file) = writes.recv().await {
                match file {
                    WrittenFile::Route(path) => {
                        if let Err(error) = place_written_route(&rt, &chat, &ws, &turn, &path).await {
                            eprintln!("aiden: could not put a written route on the design canvas: {error}");
                        }
                    }
                    WrittenFile::Component(path) => {
                        let room = EARLIER_PAGES_LIMIT.saturating_sub(cards_placed);
                        match place_written_component(&rt, &chat, &ws, &component_root, path, room).await {
                            Ok(placed) => cards_placed += placed,
                            Err(error) => {
                                eprintln!("aiden: could not put written component cards on the design canvas: {error}");
                            }
                        }
                    }
                }
            }
        })?;
        Some(placer)
    }
}

/// Places at most `room` cards of a `*.canvas.*` file Aiden wrote (`placeWrittenComponent` in
/// `llm-client.ts`), and returns how many landed. Cards the person removed stay removed.
async fn place_written_component(
    runtime: &Arc<DesktopDesignRuntime>,
    chat_id: &str,
    workspace_id: &str,
    root: &std::path::Path,
    path: String,
    room: usize,
) -> Result<usize, String> {
    let check_rt = Arc::clone(runtime);
    let check_chat = chat_id.to_owned();
    let can_save = move || check_rt.chat_record(&check_chat).is_some_and(|chat| chat.design_mode);
    if room == 0 || !can_save() {
        return Ok(0);
    }
    let (rt, ws_root, written) = (Arc::clone(runtime), root.to_path_buf(), path.clone());
    let found = tokio::task::spawn_blocking(move || rt.discover_components_for_file(&ws_root, &written))
        .await
        .map_err(|error| error.to_string())?;
    let Some(WorkspaceComponents::Ok { app_root, files, .. }) = found else { return Ok(0) };
    let file = if app_root == "." { Some(path.as_str()) } else { path.strip_prefix(&format!("{app_root}/")) };
    let Some(entry) = files.into_iter().find(|f| Some(f.file.as_str()) == file && f.problem.is_none()) else {
        return Ok(0);
    };
    let cards: Vec<WrittenComponentCard> = entry
        .cards
        .iter()
        .take(room)
        .map(|card| WrittenComponentCard {
            app_root: app_root.clone(),
            component_file: entry.file.clone(),
            export_name: card.export_name.clone(),
            title: card.title.clone(),
            group_title: Some(entry.title.clone()),
            width: card.width,
            height: card.height,
            even_if_removed: false,
        })
        .collect();
    let broadcast_rt = Arc::clone(runtime);
    let placed = place_written_components_on_canvas(PlaceWrittenComponentsInput {
        chat_id: chat_id.to_owned(),
        cards,
        workspace_id: Some(workspace_id.to_owned()),
        should_save: Some(Arc::new(move || {
            let allowed = can_save();
            Box::pin(async move { allowed })
        })),
        store: Arc::clone(&runtime.chat_canvases),
        pages: runtime.turn_pages(chat_id, None),
        broadcast: Arc::new(move |updated| {
            broadcast_rt.emit_notification(DesignRuntimeNotification::CanvasUpdated(updated));
        }),
        new_id: Arc::new(|| RandomIds.uuid()),
        pending_entry: Some(pending_entry_waiter(runtime, chat_id)),
        is_live: Some(Arc::clone(&runtime.live_chats)),
    })
    .await
    .map_err(|error| error.to_string())?;
    let count = placed.frame_ids.len();
    if let (true, Some(page_id)) = (count > 0, placed.page_id) {
        runtime.emit_notification(DesignRuntimeNotification::FocusRequested(
            aiden_design_canvas::canvas_tools::handlers::FocusRequest {
                chat_id: chat_id.to_owned(),
                page_id,
                frame_ids: placed.frame_ids,
                focus_id: None,
                own: None,
            },
        ));
    }
    Ok(count)
}

async fn place_written_route(
    runtime: &Arc<DesktopDesignRuntime>,
    chat_id: &str,
    workspace_id: &str,
    turn: &WrittenRouteTurn,
    path: &str,
) -> Result<(), String> {
    let Some(route) = turn.route_for(path).await else { return Ok(()) };
    runtime.recent_written.note(chat_id, path);
    let check_rt = Arc::clone(runtime);
    let check_chat = chat_id.to_owned();
    let can_save = move || check_rt.chat_record(&check_chat).is_some_and(|chat| chat.design_mode);
    if turn.room() == 0 || !can_save() {
        return Ok(());
    }
    let broadcast_rt = Arc::clone(runtime);
    let placed = place_written_pages_on_canvas(PlaceWrittenPagesInput {
        chat_id: chat_id.to_owned(),
        store: Arc::clone(&runtime.chat_canvases),
        pages: runtime.turn_pages(chat_id, None),
        broadcast: Arc::new(move |updated| {
            broadcast_rt.emit_notification(DesignRuntimeNotification::CanvasUpdated(updated));
        }),
        new_id: Arc::new(|| RandomIds.uuid()),
        entry: None,
        should_save: Some(Arc::new(move || {
            let allowed = can_save();
            Box::pin(async move { allowed })
        })),
        pending_entry: Some(pending_entry_waiter(runtime, chat_id)),
        is_live: Some(Arc::clone(&runtime.live_chats)),
        routes: vec![route],
        fallback_route: None,
        workspace_id: Some(workspace_id.to_owned()),
    })
    .await
    .map_err(|error| error.to_string())?;
    turn.placed(placed.added.len());
    for width in &placed.added {
        report_app_frame_added("aiden", *width);
    }
    if let (false, Some(page_id)) = (placed.frame_ids.is_empty(), placed.page_id) {
        runtime.emit_notification(DesignRuntimeNotification::FocusRequested(
            aiden_design_canvas::canvas_tools::handlers::FocusRequest {
                chat_id: chat_id.to_owned(),
                page_id,
                frame_ids: placed.frame_ids,
                focus_id: None,
                own: None,
            },
        ));
    }
    Ok(())
}

#[async_trait]
impl aiden_agent_runtime::RuntimeExtension for WrittenRoutesExtension {
    fn id(&self) -> &str {
        "aiden.design-written-routes"
    }

    async fn after_tool_call(
        &self,
        call: aiden_agent_core::AfterToolCallContext<'_>,
    ) -> Result<Option<aiden_agent_core::AfterToolCallResult>, aiden_agent_core::AgentError> {
        if call.is_error {
            return Ok(None);
        }
        // 4b (S151): the next save a running app's watcher sees is Aiden's own.
        if let Some(path) = written_file_path(&call.tool_call.name, call.result.details.as_ref()) {
            self.saves.note_own_write(&self.workspace_id, &path);
        }
        if call.tool_call.name == DESIGN_APP_TOOL_NAME {
            // A scaffold adds an app: the next write reads the workspace's apps again.
            self.turn.reset().await;
        }
        let mut place = |path: String| drop(self.queue.send(WrittenFile::Route(path)));
        let mut place_card = |path: String| drop(self.queue.send(WrittenFile::Component(path)));
        route_written_file(
            &call.tool_call.name,
            call.result.details.as_ref(),
            RouteWrittenFileSinks {
                place_route: Some(&mut place),
                place_component: Some(&mut place_card),
                ..RouteWrittenFileSinks::default()
            },
        );
        Ok(None)
    }
}
