//! Aiden's `design_app` tool (port of `app-tool.ts`).

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use aiden_design_core::canvas_summary::DESIGN_COMPONENTS_DATA_NOTE;
use aiden_design_core::design_app::{
    DesignAppPhase, DesignAppProblem, DesignAppSource, DesignAppStatus, FrameworkId, design_app_problem_message,
    mock_refusal_message, toolchain_problem_message,
};
use aiden_shared::follow_through::fence_as_data;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, oneshot};

use super::canvas_config::is_safe_workspace_relative_path;
use super::launch_support::{
    ActionActor, BoxFuture, CancelToken, DESIGN_APP_CONSENT_TIMEOUT_MS, DesignAppConsentOwner, DesignAppLogs,
    DesignAppScaffoldResult, DesignAppsSnapshot, DesignMockState, WorkspacePermission, last_lines, missing_module_hint,
};
use super::mock_app_core::DesignMockOffer;
use super::server_main::{
    DESIGN_APP_LOG_MAX_BYTES, DesignAppChooseInput, DesignAppLogsOptions, DesignAppRoutesResult,
    DesignAppScaffoldInput, DesignAppScaffoldPage, DesignAppServers, DesignAppStartInput, ScaffoldPhase,
};

/// Tool name.
pub const DESIGN_APP_TOOL_NAME: &str = "design_app";
/// Starts, restarts, chooses, scaffolds, and board starts per turn; the fifth is refused without acting.
pub const DESIGN_APP_STARTS_PER_TURN: usize = 4;
/// Default settle wait after a card (90s).
pub const DESIGN_APP_SETTLE_MS: u64 = 90_000;
/// Grace past the card's own timeout (5s).
pub const DESIGN_APP_CONSENT_GRACE_MS: u64 = 5_000;

const LOG_LINES_DEFAULT: usize = 50;
const LOG_LINES_MAX: usize = 200;
const LOG_CHARS_MAX: usize = 8_000;
const TAIL_CHARS_MAX: usize = 2_000;

/// Exact verbatim tool description matching `app-tool.ts`.
pub const DESIGN_APP_TOOL_DESCRIPTION: &str = "Run this workspace's web app for design mode: status, start, stop, restart, logs, or choose which app in a monorepo. routes lists the app's pages (from its files or .aiden/canvas.json); a route with [brackets] is a pattern that needs a value. components lists discovered *.canvas.{tsx,jsx} component cards and board status (read-only); board_start, board_stop, board_restart and board_logs run or inspect the component card board server (the first board_start asks the person on a card). The first start asks the person on a card. It runs only the app's own dev script, never other commands; use run_command for those. When status says there's no web app and offers a design app (mock), scaffold adds a small React app in design-app/ after the person allows it on a card (don't ask first; the card is the question), starts it and puts its / on the canvas; then each design is a route file in its src/routes. A root with a url in .aiden/canvas.json is a server the person runs: start connects to it after the person approves, stop disconnects, and Aiden never starts, stops or reads the output of that server.";

/// Exact on-demand summary matching `app-tool.ts`.
pub const DESIGN_APP_TOOL_SUMMARY: &str = "Run this workspace's web app for design mode: status, start, stop, restart, logs, choose the app, list its routes, or add a design app.";

const ACTIONS: [&str; 13] = [
    "status",
    "start",
    "stop",
    "restart",
    "logs",
    "choose",
    "routes",
    "scaffold",
    "components",
    "board_start",
    "board_stop",
    "board_restart",
    "board_logs",
];

fn is_starting_action(action: &str) -> bool {
    matches!(action, "start" | "restart" | "choose" | "scaffold" | "board_start" | "board_restart")
}

fn is_rootless_action(action: &str) -> bool {
    matches!(action, "status" | "start" | "routes" | "scaffold" | "components" | "board_start")
}

// ── Board & Component Discovery Contracts (6a/6b) ───────────────────────────

/// Canonical board status, snapshot, runtime, and initiator types.
pub use crate::components::common::{DesignBoardRuntime, DesignBoardSnapshot, DesignBoardStatus, DesignStartedBy};

/// One exported component card entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignComponentCardEntry {
    /// Exported symbol name.
    pub export_name: String,
    /// Optional card title.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Optional preview width.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    /// Optional preview height.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

/// One discovered `*.canvas.{tsx,jsx}` file entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignComponentFileEntry {
    /// Relative file path.
    pub file: String,
    /// File title.
    pub title: String,
    /// Cards exported by this file.
    pub cards: Vec<DesignComponentCardEntry>,
    /// Optional problem (`"unreadable"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// Result of static component card discovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum DesignComponentDiscovery {
    /// Discovery succeeded.
    #[serde(rename_all = "camelCase")]
    Ok {
        /// App root.
        app_root: String,
        /// Optional framework id.
        #[serde(skip_serializing_if = "Option::is_none")]
        framework: Option<FrameworkId>,
        /// Optional setup file path.
        #[serde(skip_serializing_if = "Option::is_none")]
        setup_file: Option<String>,
        /// Optional setup error.
        #[serde(skip_serializing_if = "Option::is_none")]
        setup_error: Option<String>,
        /// Discovered canvas files.
        files: Vec<DesignComponentFileEntry>,
        /// Whether file discovery was truncated.
        truncated: bool,
    },
    /// App is not a React app.
    #[serde(rename_all = "camelCase")]
    NotReact {
        /// Optional app root.
        #[serde(skip_serializing_if = "Option::is_none")]
        app_root: Option<String>,
        /// User-facing explanation.
        message: String,
    },
    /// Framework not supported.
    #[serde(rename_all = "camelCase")]
    NotSupported {
        /// Optional app root.
        #[serde(skip_serializing_if = "Option::is_none")]
        app_root: Option<String>,
        /// User-facing explanation.
        message: String,
    },
    /// Discovery unavailable.
    #[serde(rename_all = "camelCase")]
    Unavailable {
        /// Optional app root.
        #[serde(skip_serializing_if = "Option::is_none")]
        app_root: Option<String>,
        /// User-facing explanation.
        message: String,
    },
}

/// Input to board start/restart/retry.
#[derive(Clone)]
pub struct DesignBoardStartInput {
    /// Workspace id.
    pub workspace_id: String,
    /// Chat id.
    pub chat_id: String,
    /// App root.
    pub app_root: String,
    /// Initiator.
    pub by: ActionActor,
    /// Desktop owner window.
    pub owner: Option<Arc<dyn DesignAppConsentOwner>>,
    /// Workspace permission (when forwarded from IPC handlers).
    pub permission: Option<WorkspacePermission>,
}

/// Subset of `DesignAppServers` needed by `design_app` tool.
pub trait DesignAppToolServers: Send + Sync {
    /// Reads workspace snapshot.
    fn snapshot(&self, workspace_id: &str) -> BoxFuture<'static, DesignAppsSnapshot>;
    /// Starts an app.
    fn start(&self, input: DesignAppStartInput) -> BoxFuture<'static, DesignAppStatus>;
    /// Stops an app.
    fn stop(&self, workspace_id: &str, app_root: &str) -> BoxFuture<'static, DesignAppStatus>;
    /// Restarts an app.
    fn restart(&self, input: DesignAppStartInput) -> BoxFuture<'static, DesignAppStatus>;
    /// Chooses an app root / script.
    fn choose(&self, input: DesignAppChooseInput) -> BoxFuture<'static, DesignAppStatus>;
    /// Reads app logs.
    fn logs(
        &self,
        workspace_id: &str,
        app_root: &str,
        options: DesignAppLogsOptions,
    ) -> BoxFuture<'static, DesignAppLogs>;
    /// Subscribes to status snapshots.
    fn on_status(&self, listener: Box<dyn Fn(DesignAppsSnapshot) + Send + Sync>) -> Box<dyn FnOnce() + Send>;
    /// Discovers/merges app routes.
    fn routes(&self, workspace_id: &str, app_root: Option<String>) -> BoxFuture<'static, DesignAppRoutesResult>;
    /// Scaffolds a design app.
    fn scaffold(&self, input: DesignAppScaffoldInput) -> BoxFuture<'static, DesignAppScaffoldResult>;
}

impl DesignAppToolServers for DesignAppServers {
    fn snapshot(&self, workspace_id: &str) -> BoxFuture<'static, DesignAppsSnapshot> {
        let srv = self.clone();
        let ws = workspace_id.to_owned();
        Box::pin(async move { srv.snapshot(&ws).await })
    }

    fn start(&self, input: DesignAppStartInput) -> BoxFuture<'static, DesignAppStatus> {
        let srv = self.clone();
        Box::pin(async move { srv.start(input).await })
    }

    fn stop(&self, workspace_id: &str, app_root: &str) -> BoxFuture<'static, DesignAppStatus> {
        let srv = self.clone();
        let ws = workspace_id.to_owned();
        let root = app_root.to_owned();
        Box::pin(async move { srv.stop(&ws, &root).await })
    }

    fn restart(&self, input: DesignAppStartInput) -> BoxFuture<'static, DesignAppStatus> {
        let srv = self.clone();
        Box::pin(async move { srv.restart(input).await })
    }

    fn choose(&self, input: DesignAppChooseInput) -> BoxFuture<'static, DesignAppStatus> {
        let srv = self.clone();
        Box::pin(async move { srv.choose(input).await })
    }

    fn logs(
        &self,
        workspace_id: &str,
        app_root: &str,
        options: DesignAppLogsOptions,
    ) -> BoxFuture<'static, DesignAppLogs> {
        let srv = self.clone();
        let ws = workspace_id.to_owned();
        let root = app_root.to_owned();
        Box::pin(async move { srv.logs(&ws, &root, options).await })
    }

    fn on_status(&self, listener: Box<dyn Fn(DesignAppsSnapshot) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        self.on_status(listener)
    }

    fn routes(&self, workspace_id: &str, app_root: Option<String>) -> BoxFuture<'static, DesignAppRoutesResult> {
        let srv = self.clone();
        let ws = workspace_id.to_owned();
        Box::pin(async move { srv.routes(&ws, app_root.as_deref()).await })
    }

    fn scaffold(&self, input: DesignAppScaffoldInput) -> BoxFuture<'static, DesignAppScaffoldResult> {
        let srv = self.clone();
        Box::pin(async move { srv.scaffold(input).await })
    }
}

/// Subset of `DesignBoardServers` needed by `design_app` tool and IPC handlers.
pub trait DesignAppToolBoards: Send + Sync {
    /// Reads board snapshot.
    fn snapshot(&self, workspace_id: &str) -> BoxFuture<'static, DesignBoardSnapshot>;
    /// Starts a board server.
    fn start(&self, input: DesignBoardStartInput) -> BoxFuture<'static, DesignBoardStatus>;
    /// Stops a board server.
    fn stop(&self, workspace_id: &str, app_root: &str) -> BoxFuture<'static, DesignBoardStatus>;
    /// Restarts a board server.
    fn restart(&self, input: DesignBoardStartInput) -> BoxFuture<'static, DesignBoardStatus>;
    /// Retries a board server.
    fn retry(&self, input: DesignBoardStartInput) -> BoxFuture<'static, DesignBoardStatus>;
    /// Reads board logs.
    fn logs(
        &self,
        workspace_id: &str,
        app_root: &str,
        after: Option<usize>,
        max_bytes: usize,
    ) -> BoxFuture<'static, DesignAppLogs>;
    /// Subscribes to board status snapshots.
    fn on_status(&self, listener: Box<dyn Fn(DesignBoardSnapshot) + Send + Sync>) -> Box<dyn FnOnce() + Send>;
}

/// Timing waits for `design_app` tool attempts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesignAppToolWaits {
    /// Consent card timeout ms.
    pub consent_ms: u64,
    /// Settle timeout ms.
    pub settle_ms: u64,
    /// Grace past consent timeout ms.
    pub grace_ms: u64,
}

impl Default for DesignAppToolWaits {
    fn default() -> Self {
        Self {
            consent_ms: DESIGN_APP_CONSENT_TIMEOUT_MS,
            settle_ms: DESIGN_APP_SETTLE_MS,
            grace_ms: DESIGN_APP_CONSENT_GRACE_MS,
        }
    }
}

/// Callback types for `DesignAppToolDeps`.
pub type ToolOwnerFn = Arc<dyn Fn() -> Option<Arc<dyn DesignAppConsentOwner>> + Send + Sync>;
/// Checks whether design mode and workspace are still available.
pub type ToolStillAvailableFn = Arc<dyn Fn() -> BoxFuture<'static, bool> + Send + Sync>;
/// Component card discovery callback.
pub type ToolDiscoverComponentsFn =
    Arc<dyn Fn(Option<String>) -> BoxFuture<'static, DesignComponentDiscovery> + Send + Sync>;
/// Scaffold page target callback.
pub type ToolScaffoldPageFn = Arc<dyn Fn() -> Option<DesignAppScaffoldPage> + Send + Sync>;
/// Callback invoked when a scaffold writes files.
pub type ToolOnScaffoldedFn = Arc<dyn Fn() + Send + Sync>;

/// Dependencies for `create_design_app_tool`.
pub struct DesignAppToolDeps {
    /// Workspace id.
    pub workspace_id: String,
    /// Chat id.
    pub chat_id: String,
    /// Workspace permission for this turn.
    pub permission: WorkspacePermission,
    /// Owner window provider.
    pub owner: ToolOwnerFn,
    /// Availability check.
    pub still_available: ToolStillAvailableFn,
    /// App servers service.
    pub servers: Arc<dyn DesignAppToolServers>,
    /// Optional component board servers service.
    pub boards: Option<Arc<dyn DesignAppToolBoards>>,
    /// Optional static component discovery callback.
    pub discover_components: Option<ToolDiscoverComponentsFn>,
    /// Optional target page provider for `scaffold`.
    pub scaffold_page: Option<ToolScaffoldPageFn>,
    /// Optional callback invoked once scaffold writes files.
    pub on_scaffolded: Option<ToolOnScaffoldedFn>,
    /// Optional custom wait timings (for tests).
    pub waits: Option<DesignAppToolWaits>,
}

/// Result returned by `DesignAppTool::execute`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignAppToolOutput {
    /// JSON-serialized result text.
    pub text: String,
}

impl DesignAppToolOutput {
    /// Parses the JSON payload.
    pub fn json(&self) -> Result<Value, serde_json::Error> {
        serde_json::from_str(&self.text)
    }
}

/// The `design_app` tool instance (holds per-turn start counter).
pub struct DesignAppTool {
    deps: DesignAppToolDeps,
    waits: DesignAppToolWaits,
    starts: AtomicUsize,
}

/// Creates a new `design_app` tool for one turn.
pub fn create_design_app_tool(deps: DesignAppToolDeps) -> DesignAppTool {
    let waits = deps.waits.unwrap_or_default();
    DesignAppTool { deps, waits, starts: AtomicUsize::new(0) }
}

fn unavailable_json() -> Value {
    json!({
        "status": "unavailable",
        "message": "Design mode is off in this chat, or its workspace folder is no longer available, so design_app can't act.",
    })
}

fn result_output(value: Value) -> DesignAppToolOutput {
    DesignAppToolOutput { text: serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_owned()) }
}

fn error_output(message: &str) -> DesignAppToolOutput {
    result_output(json!({ "status": "error", "message": message }))
}

fn problem_code(problem: &DesignAppProblem) -> String {
    serde_json::to_value(problem)
        .ok()
        .and_then(|v| v.get("problem").and_then(Value::as_str).map(ToOwned::to_owned))
        .unwrap_or_default()
}

fn consent_outcome(problem: &DesignAppProblem) -> Option<(&'static str, &'static str)> {
    match problem {
        DesignAppProblem::ConsentDeclined => Some((
            "declined",
            "The person chose Not now for running this app. Carry on without the live app and don't start it again; they can start it themselves from the canvas.",
        )),
        DesignAppProblem::ConsentUnanswered => Some((
            "unanswered",
            "Nobody answered the run-app card. Carry on without the live app; the person can start it themselves from the canvas.",
        )),
        DesignAppProblem::ConsentUnavailable => Some((
            "unavailable",
            "No Aiden window could show the run-app card. Carry on without the live app; the person can start it from the canvas.",
        )),
        DesignAppProblem::DesktopOnly => Some((
            "desktop-only",
            "Only an Aiden window on this computer can start the app. Carry on without the live app.",
        )),
        _ => None,
    }
}

fn scaffold_consent_outcome(problem: &DesignAppProblem) -> Option<(&'static str, &'static str)> {
    match problem {
        DesignAppProblem::ConsentDeclined => Some((
            "declined",
            "The person chose Not now for adding a design app. Carry on without one and don't ask again; they can add it from the canvas's app chip.",
        )),
        DesignAppProblem::ConsentUnanswered => Some((
            "unanswered",
            "Nobody answered the design app card, so nothing was written. Carry on without a design app; the person can add one from the canvas.",
        )),
        DesignAppProblem::ConsentUnavailable => Some((
            "unavailable",
            "No Aiden window could show the design app card, so nothing was written. Carry on without a design app.",
        )),
        DesignAppProblem::DesktopOnly => {
            Some(("desktop-only", "Only an Aiden window on this computer can add a design app. Carry on without one."))
        }
        _ => None,
    }
}

fn crash_message(app: &DesignAppStatus) -> String {
    if let Some(Some(code)) = app.exit_code {
        return format!("The app's dev server stopped (exit code {code}).");
    }
    if let Some(ref sig) = app.signal {
        return format!("The app's dev server stopped ({sig}).");
    }
    "The app's dev server stopped.".to_owned()
}

fn insert_trouble(map: &mut Map<String, Value>, app: &DesignAppStatus) {
    let tail: Option<&str> = if app.phase == DesignAppPhase::Crashed {
        app.tail.as_deref()
    } else {
        match app.problem.as_ref() {
            Some(DesignAppProblem::InstallFailed { tail, .. }) | Some(DesignAppProblem::NotReady { tail }) => {
                Some(tail.as_str())
            }
            _ => None,
        }
    };
    let message = if let Some(ref p) = app.problem {
        Some(design_app_problem_message(p, app.mock == Some(true)))
    } else if app.phase == DesignAppPhase::Crashed {
        Some(crash_message(app))
    } else {
        None
    };
    let kept = tail.map(|t| last_lines(t, LOG_LINES_MAX, TAIL_CHARS_MAX)).unwrap_or_default();
    let hint = if kept.is_empty() { None } else { missing_module_hint(&kept) };
    if let Some(ref p) = app.problem {
        map.insert("problem".to_owned(), Value::String(problem_code(p)));
    }
    if let Some(m) = message {
        map.insert("message".to_owned(), Value::String(m));
    }
    if !kept.is_empty() {
        map.insert("output".to_owned(), Value::String(fence_as_data("Server output", &kept)));
    }
    if let Some(h) = hint {
        map.insert("hint".to_owned(), Value::String(h.to_owned()));
    }
}

fn describe_app(app: &DesignAppStatus) -> Value {
    let mut map = Map::new();
    map.insert("root".to_owned(), json!(app.app_root));
    if app.source == DesignAppSource::Attached {
        map.insert("source".to_owned(), json!("attached"));
    }
    map.insert("framework".to_owned(), json!(app.framework_label));
    if let Some(ref script) = app.script {
        map.insert("script".to_owned(), json!(script));
    }
    if app.source == DesignAppSource::Attached
        && let Some(ref url) = app.url
    {
        map.insert("configUrl".to_owned(), json!(url));
    }
    map.insert("phase".to_owned(), json!(app.phase));
    if let Some(ref by) = app.started_by {
        map.insert("startedBy".to_owned(), json!(by));
    }
    if app.phase == DesignAppPhase::Running
        && let Some(ref origin) = app.origin
    {
        map.insert("url".to_owned(), json!(origin));
    }
    insert_trouble(&mut map, app);
    Value::Object(map)
}

fn attempt_result(app: &DesignAppStatus) -> Value {
    if let Some(ref p) = app.problem
        && let Some((st, next)) = consent_outcome(p)
    {
        return json!({ "status": st, "next": next, "root": app.app_root });
    }
    if app.phase == DesignAppPhase::Running
        && let Some(ref origin) = app.origin
    {
        let mut map = Map::new();
        map.insert("status".to_owned(), json!("running"));
        map.insert("root".to_owned(), json!(app.app_root));
        if app.source == DesignAppSource::Attached {
            map.insert("source".to_owned(), json!("attached"));
        }
        map.insert("url".to_owned(), json!(origin));
        return Value::Object(map);
    }
    if app.phase == DesignAppPhase::Consent {
        return json!({
            "status": "consent",
            "root": app.app_root,
            "next": "The person hasn't answered the card yet; check status in a moment and don't start again.",
        });
    }
    if matches!(app.phase, DesignAppPhase::Installing | DesignAppPhase::Starting) {
        return json!({
            "status": app.phase,
            "root": app.app_root,
            "next": "It is still starting; check with status in a moment.",
        });
    }
    if app.problem.is_some() {
        let mut map = Map::new();
        map.insert("status".to_owned(), json!("failed"));
        map.insert("root".to_owned(), json!(app.app_root));
        insert_trouble(&mut map, app);
        return Value::Object(map);
    }
    if app.phase == DesignAppPhase::Crashed {
        let mut map = Map::new();
        map.insert("status".to_owned(), json!("crashed"));
        map.insert("root".to_owned(), json!(app.app_root));
        insert_trouble(&mut map, app);
        return Value::Object(map);
    }
    json!({ "status": app.phase, "root": app.app_root })
}

fn describe_mock(mock: &DesignMockState) -> Value {
    let mut map = match serde_json::to_value(&mock.offer) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    };
    if let DesignMockOffer::Refused { why, ref folder } = mock.offer {
        map.insert("message".to_owned(), json!(mock_refusal_message(why, folder.as_deref())));
    }
    if let Some(ref tc) = mock.problem {
        let code = serde_json::to_value(tc)
            .ok()
            .and_then(|v| v.get("problem").and_then(Value::as_str).map(ToOwned::to_owned))
            .unwrap_or_default();
        map.insert("problem".to_owned(), json!(code));
        map.insert("message".to_owned(), json!(toolchain_problem_message(tc)));
    }
    Value::Object(map)
}

fn scaffold_result_json(answer: &DesignAppScaffoldResult) -> Value {
    match answer {
        DesignAppScaffoldResult::Problem { problem } => {
            if let Some((st, next)) = scaffold_consent_outcome(problem) {
                return json!({ "status": st, "next": next });
            }
            if matches!(problem, DesignAppProblem::Unavailable) {
                return unavailable_json();
            }
            if let DesignAppProblem::ScaffoldRefused { why, folder } = problem {
                return json!({
                    "status": "refused",
                    "why": why,
                    "message": mock_refusal_message(*why, folder.as_deref()),
                });
            }
            json!({
                "status": "failed",
                "problem": problem_code(problem),
                "message": design_app_problem_message(problem, false),
            })
        }
        DesignAppScaffoldResult::Existing { root, app } => {
            let mut map = Map::new();
            map.insert("status".to_owned(), json!("existing"));
            map.insert("root".to_owned(), json!(root));
            map.insert("phase".to_owned(), json!(app.phase));
            if app.phase == DesignAppPhase::Running
                && let Some(ref origin) = app.origin
            {
                map.insert("url".to_owned(), json!(origin));
            }
            map.insert(
                "next".to_owned(),
                json!("This workspace already has a design app. Use design_app start with this root, and write its pages in src/routes."),
            );
            Value::Object(map)
        }
        DesignAppScaffoldResult::Scaffolded {
            root,
            kind,
            app,
            placed,
            aliases,
            stubs,
            globals,
            design_md,
            style_sources,
        } => {
            let mut map = Map::new();
            map.insert("status".to_owned(), json!("scaffolded"));
            map.insert("root".to_owned(), json!(root));
            map.insert("kind".to_owned(), json!(kind));
            map.insert("phase".to_owned(), json!(app.phase));
            if app.phase == DesignAppPhase::Running
                && let Some(ref origin) = app.origin
            {
                map.insert("url".to_owned(), json!(origin));
            }
            map.insert("placed".to_owned(), json!(placed));
            map.insert("aliases".to_owned(), json!(aliases));
            map.insert("stubs".to_owned(), json!(stubs));
            map.insert("globals".to_owned(), json!(globals));
            map.insert("designMd".to_owned(), json!(design_md));
            map.insert("styleSources".to_owned(), json!(style_sources));
            insert_trouble(&mut map, app);
            Value::Object(map)
        }
    }
}

fn routes_result_output(answer: DesignAppRoutesResult, root: Option<&str>) -> DesignAppToolOutput {
    match answer {
        DesignAppRoutesResult::Unavailable => result_output(unavailable_json()),
        DesignAppRoutesResult::ChooseRoot { roots } => {
            let roots_json = serde_json::to_string(&roots).unwrap_or_else(|_| "[]".to_owned());
            error_output(&format!("This workspace has several apps; name root, one of {roots_json}."))
        }
        DesignAppRoutesResult::UnknownRoot { roots } => {
            let roots_json = serde_json::to_string(&roots).unwrap_or_else(|_| "[]".to_owned());
            let shown = serde_json::to_string(root.unwrap_or(".")).unwrap_or_else(|_| "\".\"".to_owned());
            error_output(&format!("{shown} isn't one of this workspace's apps; use a root from {roots_json}."))
        }
        DesignAppRoutesResult::Routes(list) => {
            let mut map = Map::new();
            map.insert("status".to_owned(), json!("routes"));
            map.insert("root".to_owned(), json!(list.app_root));
            if let Some(fw) = list.framework {
                map.insert("framework".to_owned(), json!(fw));
            }
            map.insert("source".to_owned(), json!(list.source));
            map.insert("truncated".to_owned(), json!(list.truncated));
            let routes_val: Vec<Value> = list
                .routes
                .into_iter()
                .map(|entry| {
                    let mut m = Map::new();
                    m.insert("route".to_owned(), json!(entry.route));
                    if let Some(pat) = entry.pattern {
                        m.insert("pattern".to_owned(), json!(pat));
                    }
                    Value::Object(m)
                })
                .collect();
            map.insert("routes".to_owned(), Value::Array(routes_val));
            result_output(Value::Object(map))
        }
    }
}

fn insert_board_trouble(map: &mut Map<String, Value>, board: &DesignBoardStatus) {
    let tail = if board.phase == DesignAppPhase::Crashed { board.tail.as_deref() } else { None };
    let message = if let Some(ref p) = board.problem {
        Some(design_app_problem_message(p, false))
    } else if board.phase == DesignAppPhase::Crashed {
        if let Some(Some(code)) = board.exit_code {
            Some(format!("The component board server stopped (exit code {code})."))
        } else {
            Some("The component board server stopped.".to_owned())
        }
    } else {
        None
    };
    let kept = tail.map(|t| last_lines(t, LOG_LINES_MAX, TAIL_CHARS_MAX)).unwrap_or_default();
    let hint = if kept.is_empty() { None } else { missing_module_hint(&kept) };
    if let Some(ref p) = board.problem {
        map.insert("problem".to_owned(), Value::String(problem_code(p)));
    }
    if let Some(m) = message {
        map.insert("message".to_owned(), Value::String(m));
    }
    if !kept.is_empty() {
        map.insert("output".to_owned(), Value::String(fence_as_data("Board server output", &kept)));
    }
    if let Some(h) = hint {
        map.insert("hint".to_owned(), Value::String(h.to_owned()));
    }
}

fn board_attempt_result(board: &DesignBoardStatus) -> Value {
    if let Some(ref p) = board.problem
        && let Some((st, next)) = consent_outcome(p)
    {
        return json!({ "status": st, "next": next, "root": board.app_root });
    }
    if board.phase == DesignAppPhase::Running
        && let Some(ref origin) = board.origin
    {
        return json!({ "status": "running", "root": board.app_root, "url": origin });
    }
    if board.phase == DesignAppPhase::Consent {
        return json!({
            "status": "consent",
            "root": board.app_root,
            "next": "The person hasn't answered the component board card yet; check components in a moment and don't start again.",
        });
    }
    if board.phase == DesignAppPhase::Installing {
        return json!({
            "status": "installing",
            "root": board.app_root,
            "next": "Aiden is installing the component board runtime; check components in a moment.",
        });
    }
    if board.phase == DesignAppPhase::Starting {
        return json!({
            "status": "starting",
            "root": board.app_root,
            "next": "The component board is still starting; check with components in a moment.",
        });
    }
    if board.problem.is_some() {
        let mut map = Map::new();
        map.insert("status".to_owned(), json!("failed"));
        map.insert("root".to_owned(), json!(board.app_root));
        insert_board_trouble(&mut map, board);
        return Value::Object(map);
    }
    if board.phase == DesignAppPhase::Crashed {
        let mut map = Map::new();
        map.insert("status".to_owned(), json!("crashed"));
        map.insert("root".to_owned(), json!(board.app_root));
        insert_board_trouble(&mut map, board);
        return Value::Object(map);
    }
    json!({ "status": board.phase, "root": board.app_root })
}

enum WaitOutcome<T> {
    Settled(T),
    TimedOut(Option<T>),
    Aborted,
}

async fn wait_for_attempt(
    servers: &Arc<dyn DesignAppToolServers>,
    workspace_id: &str,
    app_root: Option<&str>,
    attempt: BoxFuture<'static, DesignAppStatus>,
    waits: DesignAppToolWaits,
    signal: Option<&CancelToken>,
) -> WaitOutcome<DesignAppStatus> {
    if signal.is_some_and(CancelToken::is_aborted) {
        return WaitOutcome::Aborted;
    }
    let (status_tx, mut status_rx) = mpsc::unbounded_channel::<DesignAppStatus>();
    let ws = workspace_id.to_owned();
    let root_filter = app_root.map(ToOwned::to_owned);
    let unsub = servers.on_status(Box::new(move |snap| {
        if snap.workspace_id != ws {
            return;
        }
        let filtered: Vec<&DesignAppStatus> =
            snap.apps.iter().filter(|a| root_filter.as_deref().is_none_or(|r| a.app_root == r)).collect();
        let card = filtered.iter().find(|a| a.phase == DesignAppPhase::Consent).copied();
        let moving = card.or_else(|| {
            filtered.iter().find(|a| matches!(a.phase, DesignAppPhase::Installing | DesignAppPhase::Starting)).copied()
        });
        if let Some(m) = moving {
            let _ = status_tx.send(m.clone()).ok();
        }
    }));

    let (done_tx, mut done_rx) = oneshot::channel();
    tokio::spawn(async move {
        let status = attempt.await;
        let _ = done_tx.send(status).ok();
    });

    let mut latest: Option<DesignAppStatus> = None;
    let sleep = tokio::time::sleep(Duration::from_millis(waits.settle_ms));
    tokio::pin!(sleep);

    let outcome = loop {
        tokio::select! {
            biased;
            () = async {
                match signal {
                    Some(s) => s.cancelled().await,
                    None => std::future::pending().await,
                }
            } => break WaitOutcome::Aborted,
            res = &mut done_rx => {
                match res {
                    Ok(settled) => break WaitOutcome::Settled(settled),
                    Err(_) => break WaitOutcome::TimedOut(latest),
                }
            }
            Some(moving) = status_rx.recv() => {
                let was_card = latest.as_ref().is_some_and(|l| l.phase == DesignAppPhase::Consent);
                let is_card = moving.phase == DesignAppPhase::Consent;
                latest = Some(moving);
                if is_card && !was_card {
                    sleep.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(waits.consent_ms + waits.grace_ms));
                } else if !is_card && was_card {
                    sleep.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(waits.settle_ms));
                }
            }
            () = &mut sleep => break WaitOutcome::TimedOut(latest),
        }
    };
    unsub();
    outcome
}

enum ScaffoldWaitOutcome {
    Done(Box<DesignAppScaffoldResult>, Option<ScaffoldPhase>),
    TimedOut(Option<ScaffoldPhase>),
    Aborted,
}

async fn wait_for_scaffold(
    start: impl FnOnce(Arc<dyn Fn(ScaffoldPhase) + Send + Sync>) -> BoxFuture<'static, DesignAppScaffoldResult>,
    waits: DesignAppToolWaits,
    signal: Option<&CancelToken>,
) -> ScaffoldWaitOutcome {
    if signal.is_some_and(CancelToken::is_aborted) {
        return ScaffoldWaitOutcome::Aborted;
    }
    let (phase_tx, mut phase_rx) = mpsc::unbounded_channel::<ScaffoldPhase>();
    let on_phase: Arc<dyn Fn(ScaffoldPhase) + Send + Sync> = Arc::new(move |p| {
        let _ = phase_tx.send(p).ok();
    });
    let fut = start(on_phase);
    let (done_tx, mut done_rx) = oneshot::channel();
    tokio::spawn(async move {
        let res = fut.await;
        let _ = done_tx.send(res).ok();
    });

    let mut phase: Option<ScaffoldPhase> = None;
    let sleep = tokio::time::sleep(Duration::from_millis(waits.settle_ms));
    tokio::pin!(sleep);

    loop {
        tokio::select! {
            biased;
            () = async {
                match signal {
                    Some(s) => s.cancelled().await,
                    None => std::future::pending().await,
                }
            } => return ScaffoldWaitOutcome::Aborted,
            res = &mut done_rx => {
                return match res {
                    Ok(done) => ScaffoldWaitOutcome::Done(Box::new(done), phase),
                    Err(_) => ScaffoldWaitOutcome::TimedOut(phase),
                };
            }
            Some(next) = phase_rx.recv() => {
                phase = Some(next);
                let ms = if next == ScaffoldPhase::Card {
                    waits.consent_ms + waits.grace_ms
                } else {
                    waits.settle_ms
                };
                sleep.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(ms));
            }
            () = &mut sleep => return ScaffoldWaitOutcome::TimedOut(phase),
        }
    }
}

async fn wait_for_board_attempt(
    boards: &Arc<dyn DesignAppToolBoards>,
    workspace_id: &str,
    app_root: &str,
    attempt: BoxFuture<'static, DesignBoardStatus>,
    waits: DesignAppToolWaits,
    signal: Option<&CancelToken>,
) -> WaitOutcome<DesignBoardStatus> {
    if signal.is_some_and(CancelToken::is_aborted) {
        return WaitOutcome::Aborted;
    }
    let (status_tx, mut status_rx) = mpsc::unbounded_channel::<DesignBoardStatus>();
    let ws = workspace_id.to_owned();
    let root = app_root.to_owned();
    let unsub = boards.on_status(Box::new(move |snap| {
        if snap.workspace_id != ws {
            return;
        }
        if let Some(m) = snap.boards.iter().find(|b| b.app_root == root)
            && matches!(m.phase, DesignAppPhase::Consent | DesignAppPhase::Installing | DesignAppPhase::Starting)
        {
            let _ = status_tx.send(m.clone()).ok();
        }
    }));

    let (done_tx, mut done_rx) = oneshot::channel();
    tokio::spawn(async move {
        let status = attempt.await;
        let _ = done_tx.send(status).ok();
    });

    let mut latest: Option<DesignBoardStatus> = None;
    let sleep = tokio::time::sleep(Duration::from_millis(waits.settle_ms));
    tokio::pin!(sleep);

    let outcome = loop {
        tokio::select! {
            biased;
            () = async {
                match signal {
                    Some(s) => s.cancelled().await,
                    None => std::future::pending().await,
                }
            } => break WaitOutcome::Aborted,
            res = &mut done_rx => {
                match res {
                    Ok(settled) => break WaitOutcome::Settled(settled),
                    Err(_) => break WaitOutcome::TimedOut(latest),
                }
            }
            Some(moving) = status_rx.recv() => {
                let was_card = latest.as_ref().is_some_and(|l| l.phase == DesignAppPhase::Consent);
                let is_card = moving.phase == DesignAppPhase::Consent;
                latest = Some(moving);
                if is_card && !was_card {
                    sleep.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(waits.consent_ms + waits.grace_ms));
                } else if !is_card && was_card {
                    sleep.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(waits.settle_ms));
                }
            }
            () = &mut sleep => break WaitOutcome::TimedOut(latest),
        }
    };
    unsub();
    outcome
}

impl DesignAppTool {
    /// Tool name.
    pub fn name(&self) -> &'static str {
        DESIGN_APP_TOOL_NAME
    }

    /// Tool description.
    pub fn description(&self) -> &'static str {
        DESIGN_APP_TOOL_DESCRIPTION
    }

    /// On-demand summary.
    pub fn summary(&self) -> &'static str {
        DESIGN_APP_TOOL_SUMMARY
    }

    fn no_access(&self, app_root: Option<&str>) -> Option<DesignAppToolOutput> {
        if matches!(self.deps.permission, WorkspacePermission::ReadOnly | WorkspacePermission::None) {
            let mut map = Map::new();
            map.insert("status".to_owned(), json!("failed"));
            if let Some(root) = app_root {
                map.insert("root".to_owned(), json!(root));
            }
            map.insert("problem".to_owned(), json!("no-access"));
            map.insert("message".to_owned(), json!(design_app_problem_message(&DesignAppProblem::NoAccess, false)));
            Some(result_output(Value::Object(map)))
        } else {
            None
        }
    }

    /// Executes one `design_app` tool invocation.
    pub async fn execute(&self, args: Value, signal: Option<CancelToken>) -> DesignAppToolOutput {
        let obj = match args {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        let action = obj.get("action").and_then(Value::as_str).unwrap_or("");
        if !ACTIONS.contains(&action) {
            return error_output(&format!("action must be one of {}.", ACTIONS.join(", ")));
        }

        let root: Option<String> = match obj.get("root") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => {
                if !is_safe_workspace_relative_path(s, None) || aiden_core::utf16_len(s) > 200 {
                    return error_output("root must be an app root from status, such as \".\" or \"apps/web\".");
                }
                Some(s.clone())
            }
            Some(_) => {
                return error_output("root must be an app root from status, such as \".\" or \"apps/web\".");
            }
        };
        if !is_rootless_action(action) && root.is_none() {
            return error_output(&format!("{action} needs root, an app root from status."));
        }

        let install: Option<bool> = match obj.get("install") {
            None | Some(Value::Null) => None,
            Some(Value::Bool(b)) => Some(*b),
            Some(_) => return error_output("install must be true or false."),
        };

        let script: Option<String> = match obj.get("script") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => {
                if s.is_empty() || aiden_core::utf16_len(s) > 200 {
                    return error_output("script must name a script in the app's package.json.");
                }
                Some(s.clone())
            }
            Some(_) => return error_output("script must name a script in the app's package.json."),
        };

        let lines: Option<usize> = match obj.get("lines") {
            None | Some(Value::Null) => None,
            Some(Value::Number(n)) => {
                let valid = n.as_u64().and_then(|u| usize::try_from(u).ok());
                match valid {
                    Some(v) if (1..=LOG_LINES_MAX).contains(&v) => Some(v),
                    _ => {
                        return error_output(&format!("lines must be a whole number from 1 to {LOG_LINES_MAX}."));
                    }
                }
            }
            Some(_) => {
                return error_output(&format!("lines must be a whole number from 1 to {LOG_LINES_MAX}."));
            }
        };

        if !(self.deps.still_available)().await {
            return result_output(unavailable_json());
        }

        if is_starting_action(action) && self.starts.load(Ordering::Relaxed) >= DESIGN_APP_STARTS_PER_TURN {
            return error_output(&format!(
                "design_app already started, restarted or chose apps {DESIGN_APP_STARTS_PER_TURN} times in this turn. Check status, and leave further starts to the person or a later turn."
            ));
        }

        if action == "routes" {
            let ans = self.deps.servers.routes(&self.deps.workspace_id, root.clone()).await;
            return routes_result_output(ans, root.as_deref());
        }

        if action == "components" {
            let Some(ref discover) = self.deps.discover_components else {
                return result_output(unavailable_json());
            };
            let discovered = discover(root).await;
            return match discovered {
                DesignComponentDiscovery::Ok { app_root, framework, setup_file, setup_error, files, truncated } => {
                    let board_snap = match self.deps.boards {
                        Some(ref b) => Some(b.snapshot(&self.deps.workspace_id).await),
                        None => None,
                    };
                    let board_status =
                        board_snap.as_ref().and_then(|s| s.boards.iter().find(|b| b.app_root == app_root));
                    let board_val = match board_status {
                        Some(bs) => {
                            let mut bm = Map::new();
                            bm.insert("phase".to_owned(), json!(bs.phase));
                            if bs.phase == DesignAppPhase::Running
                                && let Some(ref origin) = bs.origin
                            {
                                bm.insert("url".to_owned(), json!(origin));
                            }
                            insert_board_trouble(&mut bm, bs);
                            Value::Object(bm)
                        }
                        None => json!({ "phase": "stopped" }),
                    };
                    let mut map = Map::new();
                    map.insert("status".to_owned(), json!("components"));
                    map.insert("root".to_owned(), json!(app_root));
                    if let Some(fw) = framework {
                        map.insert("framework".to_owned(), json!(fw));
                    }
                    if let Some(sf) = setup_file {
                        map.insert("setupFile".to_owned(), json!(sf));
                    }
                    if let Some(se) = setup_error {
                        map.insert("setupError".to_owned(), json!(se));
                    }
                    map.insert("truncated".to_owned(), json!(truncated));
                    map.insert("board".to_owned(), board_val);
                    map.insert("files".to_owned(), json!(files));
                    map.insert("aboutComponents".to_owned(), json!(DESIGN_COMPONENTS_DATA_NOTE));
                    result_output(Value::Object(map))
                }
                DesignComponentDiscovery::NotReact { app_root, message } => {
                    let mut map = Map::new();
                    map.insert("status".to_owned(), json!("not-react"));
                    if let Some(r) = app_root {
                        map.insert("root".to_owned(), json!(r));
                    }
                    map.insert("message".to_owned(), json!(message));
                    result_output(Value::Object(map))
                }
                DesignComponentDiscovery::NotSupported { app_root, message } => {
                    let mut map = Map::new();
                    map.insert("status".to_owned(), json!("not-supported"));
                    if let Some(r) = app_root {
                        map.insert("root".to_owned(), json!(r));
                    }
                    map.insert("message".to_owned(), json!(message));
                    result_output(Value::Object(map))
                }
                DesignComponentDiscovery::Unavailable { app_root, message } => {
                    let mut map = Map::new();
                    map.insert("status".to_owned(), json!("unavailable"));
                    if let Some(r) = app_root {
                        map.insert("root".to_owned(), json!(r));
                    }
                    map.insert("message".to_owned(), json!(message));
                    result_output(Value::Object(map))
                }
            };
        }

        if matches!(action, "board_start" | "board_stop" | "board_restart" | "board_logs") {
            let Some(ref boards) = self.deps.boards else {
                return result_output(unavailable_json());
            };
            let mut board_root = root;
            if board_root.is_none() && action == "board_start" {
                let discovered = match self.deps.discover_components {
                    Some(ref d) => Some(d(None).await),
                    None => None,
                };
                let discovered_root = discovered.and_then(|d| match d {
                    DesignComponentDiscovery::Ok { app_root, .. } => Some(app_root),
                    DesignComponentDiscovery::NotReact { app_root, .. }
                    | DesignComponentDiscovery::NotSupported { app_root, .. }
                    | DesignComponentDiscovery::Unavailable { app_root, .. } => app_root,
                });
                board_root = Some(discovered_root.unwrap_or_else(|| ".".to_owned()));
            }
            let Some(board_root) = board_root else {
                return error_output(&format!("{action} needs root, an app root from status or components."));
            };
            if action == "board_stop" {
                let stopped = boards.stop(&self.deps.workspace_id, &board_root).await;
                return result_output(board_attempt_result(&stopped));
            }
            if action == "board_logs" {
                let probe = boards.logs(&self.deps.workspace_id, &board_root, Some(0), 0).await;
                let after = probe.end.saturating_sub(DESIGN_APP_LOG_MAX_BYTES);
                let read =
                    boards.logs(&self.deps.workspace_id, &board_root, Some(after), DESIGN_APP_LOG_MAX_BYTES).await;
                let kept = last_lines(&read.text, lines.unwrap_or(LOG_LINES_DEFAULT), LOG_CHARS_MAX);
                return result_output(json!({
                    "status": "ok",
                    "root": board_root,
                    "output": fence_as_data("Board server output", &kept),
                }));
            }
            if let Some(refused) = self.no_access(Some(&board_root)) {
                return refused;
            }
            self.starts.fetch_add(1, Ordering::Relaxed);
            let input = DesignBoardStartInput {
                workspace_id: self.deps.workspace_id.clone(),
                chat_id: self.deps.chat_id.clone(),
                app_root: board_root.clone(),
                by: ActionActor::Aiden,
                owner: (self.deps.owner)(),
                permission: None,
            };
            let attempt = if action == "board_start" { boards.start(input) } else { boards.restart(input) };
            return match wait_for_board_attempt(
                boards,
                &self.deps.workspace_id,
                &board_root,
                attempt,
                self.waits,
                signal.as_ref(),
            )
            .await
            {
                WaitOutcome::Aborted => error_output(
                    "The turn stopped while the component board was starting; the attempt goes on. Check components later.",
                ),
                WaitOutcome::Settled(settled) => result_output(board_attempt_result(&settled)),
                WaitOutcome::TimedOut(Some(latest)) => result_output(board_attempt_result(&latest)),
                WaitOutcome::TimedOut(None) => result_output(json!({
                    "status": "starting",
                    "root": board_root,
                    "next": "The component board is still starting; check with components in a moment.",
                })),
            };
        }

        let snapshot = self.deps.servers.snapshot(&self.deps.workspace_id).await;
        if action == "status" {
            let apps: Vec<Value> = snapshot.apps.iter().map(describe_app).collect();
            let candidates: Vec<Value> = snapshot
                .candidates
                .iter()
                .map(|c| {
                    let mut m = Map::new();
                    m.insert("root".to_owned(), json!(c.app_root));
                    m.insert("framework".to_owned(), json!(c.framework_label));
                    if let Some(ref s) = c.script {
                        m.insert("script".to_owned(), json!(s));
                    }
                    if let Some(ref n) = c.name {
                        m.insert("name".to_owned(), json!(n));
                    }
                    Value::Object(m)
                })
                .collect();
            let mut map = Map::new();
            map.insert("status".to_owned(), json!("ok"));
            map.insert("target".to_owned(), json!(snapshot.target));
            map.insert("apps".to_owned(), Value::Array(apps));
            map.insert("candidates".to_owned(), Value::Array(candidates));
            map.insert("chosen".to_owned(), json!(snapshot.chosen));
            if let Some(ref mock) = snapshot.mock {
                map.insert("mock".to_owned(), describe_mock(mock));
            }
            return result_output(Value::Object(map));
        }

        if action == "scaffold" {
            return self.execute_scaffold(signal.as_ref()).await;
        }

        if let Some(ref app_root) = root {
            let candidates_only = action == "choose";
            let mut known: HashSet<&str> = snapshot.candidates.iter().map(|c| c.app_root.as_str()).collect();
            if !candidates_only {
                for a in &snapshot.apps {
                    known.insert(a.app_root.as_str());
                }
                for ch in &snapshot.chosen {
                    known.insert(ch.as_str());
                }
            }
            if !known.contains(app_root.as_str()) {
                return error_output(&if candidates_only {
                    format!(
                        "{app_root} isn't one of this workspace's web apps; choose a root from status's candidates."
                    )
                } else {
                    format!("{app_root} isn't one of this workspace's apps; use a root from status.")
                });
            }
        }

        let current = root.as_deref().and_then(|r| snapshot.apps.iter().find(|a| a.app_root == r));

        if action == "stop" {
            let app_root = root.as_deref().unwrap_or(".");
            let stopped = self.deps.servers.stop(&self.deps.workspace_id, app_root).await;
            let disconnected = current
                .is_some_and(|c| c.source == DesignAppSource::Attached && c.phase == DesignAppPhase::Running)
                && stopped.phase == DesignAppPhase::Stopped;
            let mut res = attempt_result(&stopped);
            if disconnected && let Value::Object(ref mut m) = res {
                m.insert("next".to_owned(), json!("Disconnected. The server keeps running."));
            }
            return result_output(res);
        }

        if action == "logs" {
            let app_root = root.as_deref().unwrap_or(".");
            if current.is_some_and(|c| c.source == DesignAppSource::Attached) {
                return error_output("Aiden doesn't read the output of a server it didn't start.");
            }
            let probe = self
                .deps
                .servers
                .logs(
                    &self.deps.workspace_id,
                    app_root,
                    DesignAppLogsOptions { after: Some(0), run: None, max_bytes: 0 },
                )
                .await;
            let read = self
                .deps
                .servers
                .logs(
                    &self.deps.workspace_id,
                    app_root,
                    DesignAppLogsOptions {
                        after: Some(probe.end.saturating_sub(DESIGN_APP_LOG_MAX_BYTES)),
                        run: probe.run,
                        max_bytes: DESIGN_APP_LOG_MAX_BYTES,
                    },
                )
                .await;
            let kept = last_lines(&read.text, lines.unwrap_or(LOG_LINES_DEFAULT), LOG_CHARS_MAX);
            return result_output(json!({
                "status": "ok",
                "root": app_root,
                "output": fence_as_data("Server output", &kept),
            }));
        }

        if let Some(refused) = self.no_access(root.as_deref()) {
            return refused;
        }
        self.starts.fetch_add(1, Ordering::Relaxed);
        let owner = (self.deps.owner)();
        let attempt = match action {
            "start" => self.deps.servers.start(DesignAppStartInput {
                workspace_id: self.deps.workspace_id.clone(),
                app_root: root.clone(),
                by: ActionActor::Aiden,
                chat_id: self.deps.chat_id.clone(),
                owner,
                permission: self.deps.permission,
                install: None,
                signal: None,
            }),
            "restart" => self.deps.servers.restart(DesignAppStartInput {
                workspace_id: self.deps.workspace_id.clone(),
                app_root: root.clone(),
                by: ActionActor::Aiden,
                chat_id: self.deps.chat_id.clone(),
                owner,
                permission: self.deps.permission,
                install,
                signal: None,
            }),
            _ => self.deps.servers.choose(DesignAppChooseInput {
                workspace_id: self.deps.workspace_id.clone(),
                app_root: root.clone().unwrap_or_else(|| ".".to_owned()),
                script,
                by: ActionActor::Aiden,
                chat_id: self.deps.chat_id.clone(),
                owner,
                permission: self.deps.permission,
                signal: None,
            }),
        };

        match wait_for_attempt(
            &self.deps.servers,
            &self.deps.workspace_id,
            root.as_deref(),
            attempt,
            self.waits,
            signal.as_ref(),
        )
        .await
        {
            WaitOutcome::Aborted => {
                error_output("The turn stopped while the app was starting; the attempt goes on. Check status later.")
            }
            WaitOutcome::Settled(settled) => result_output(attempt_result(&settled)),
            WaitOutcome::TimedOut(Some(latest)) => result_output(attempt_result(&latest)),
            WaitOutcome::TimedOut(None) => {
                let mut map = Map::new();
                map.insert("status".to_owned(), json!("starting"));
                if let Some(r) = root {
                    map.insert("root".to_owned(), json!(r));
                }
                map.insert("next".to_owned(), json!("It is still starting; check with status in a moment."));
                result_output(Value::Object(map))
            }
        }
    }

    async fn execute_scaffold(&self, signal: Option<&CancelToken>) -> DesignAppToolOutput {
        if let Some(refused) = self.no_access(None) {
            return refused;
        }
        let Some(page) = self.deps.scaffold_page.as_ref().and_then(|f| f()) else {
            return result_output(unavailable_json());
        };
        self.starts.fetch_add(1, Ordering::Relaxed);
        let owner = (self.deps.owner)();
        let servers = Arc::clone(&self.deps.servers);
        let ws_id = self.deps.workspace_id.clone();
        let chat_id = self.deps.chat_id.clone();
        let perm = self.deps.permission;
        let waited = wait_for_scaffold(
            move |on_phase| {
                servers.scaffold(DesignAppScaffoldInput {
                    workspace_id: ws_id,
                    chat_id,
                    by: ActionActor::Aiden,
                    owner,
                    permission: perm,
                    page,
                    on_phase: Some(on_phase),
                    signal: None,
                })
            },
            self.waits,
            signal,
        )
        .await;

        let wrote = match &waited {
            ScaffoldWaitOutcome::Done(res, phase) => {
                matches!(
                    res.as_ref(),
                    DesignAppScaffoldResult::Scaffolded { .. } | DesignAppScaffoldResult::Existing { .. }
                ) || *phase == Some(ScaffoldPhase::App)
            }
            ScaffoldWaitOutcome::TimedOut(Some(ScaffoldPhase::App)) => true,
            _ => false,
        };
        if wrote && let Some(ref cb) = self.deps.on_scaffolded {
            cb();
        }
        match waited {
            ScaffoldWaitOutcome::Aborted => error_output(
                "The turn stopped while the design app was being added; the card and the start go on. Check status later.",
            ),
            ScaffoldWaitOutcome::Done(done, _) => result_output(scaffold_result_json(&done)),
            ScaffoldWaitOutcome::TimedOut(Some(ScaffoldPhase::Card)) => result_output(json!({
                "status": "consent",
                "next": "The person hasn't answered the design app card yet; check status in a moment and don't scaffold again.",
            })),
            ScaffoldWaitOutcome::TimedOut(_) => result_output(json!({
                "status": "starting",
                "next": "The design app is being written and started; check with status in a moment, and don't scaffold again.",
            })),
        }
    }
}
