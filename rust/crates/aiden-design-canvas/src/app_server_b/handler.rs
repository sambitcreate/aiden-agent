//! IPC handlers for `designApp:*` channels (port of `main/handlers/design-app.ts`).

use std::collections::HashMap;
use std::sync::Arc;

use aiden_design_core::design_app::{DesignAppStatus, chat_runs_design_apps};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::app_tool::{DesignAppToolBoards, DesignAppToolServers, DesignBoardStartInput, DesignComponentDiscovery};
use super::canvas_config::is_safe_workspace_relative_path;
use super::launch_support::{
    ActionActor, BoxFuture, ConsentService, DesignAppConsentAnswer, DesignAppConsentOwner, DesignAppRunningScan,
    WorkspacePermission,
};
use super::server_main::{
    DESIGN_APP_LOG_MAX_BYTES, DesignAppChooseInput, DesignAppConnectInput, DesignAppLogsOptions, DesignAppRunningInput,
    DesignAppScaffoldInput, DesignAppScaffoldPage, DesignAppStartInput,
};

const MAX_ID_CHARS: usize = 200;
const UNAVAILABLE: &str = "Live apps are not available.";
const DEFAULT_WORKSPACE_ID: &str = "default";

/// All `designApp:*` IPC channel names (matching `DESIGN_APP_CHANNELS` in `renderer/shared/design-app.ts`).
pub mod channels {
    /// Get workspace apps snapshot.
    pub const STATUS_GET: &str = "designApp:status:get";
    /// Get running apps whose save watch turned off this run.
    pub const SAVE_WATCH_OFF_GET: &str = "designApp:saveWatchOff:get";
    /// Start an app.
    pub const START: &str = "designApp:start";
    /// Stop/disconnect an app.
    pub const STOP: &str = "designApp:stop";
    /// Restart an app.
    pub const RESTART: &str = "designApp:restart";
    /// Choose an app root/script.
    pub const CHOOSE: &str = "designApp:choose";
    /// Read app logs.
    pub const LOGS: &str = "designApp:logs";
    /// Answer a consent card.
    pub const CONSENT_ANSWER: &str = "designApp:consentAnswer";
    /// Push status update.
    pub const STATUS: &str = "designApp:status";
    /// Push consent card request.
    pub const CONSENT: &str = "designApp:consent";
    /// Push consent card closed.
    pub const CONSENT_CLOSED: &str = "designApp:consentClosed";
    /// Scan running servers in workspace.
    pub const RUNNING: &str = "designApp:running";
    /// Connect to a scanned running server.
    pub const CONNECT: &str = "designApp:connect";
    /// Retry a failed/crashed app.
    pub const RETRY: &str = "designApp:retry";
    /// Scaffold a design app.
    pub const SCAFFOLD: &str = "designApp:scaffold";
    /// Get component board snapshot.
    pub const BOARD_STATUS_GET: &str = "designApp:boardStatus:get";
    /// Push board status update.
    pub const BOARD_STATUS: &str = "designApp:boardStatus";
    /// Start component board server.
    pub const BOARD_START: &str = "designApp:boardStart";
    /// Stop component board server.
    pub const BOARD_STOP: &str = "designApp:boardStop";
    /// Restart component board server.
    pub const BOARD_RESTART: &str = "designApp:boardRestart";
    /// Retry component board server.
    pub const BOARD_RETRY: &str = "designApp:boardRetry";
    /// Read component board logs.
    pub const BOARD_LOGS: &str = "designApp:boardLogs";
    /// Static component discovery.
    pub const COMPONENTS: &str = "designApp:components";
}

/// Chat record inspected by `designApp:*` handlers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignAppChat {
    /// Chat id.
    pub id: String,
    /// Optional workspace id (defaults to `"default"` when absent/empty).
    pub workspace_id: Option<String>,
    /// Bot id if this is a bot chat.
    pub bot_id: Option<String>,
    /// Whether this chat has a feature owner (e.g. design-project / routine).
    pub has_owner: bool,
    /// Whether design mode is enabled on this chat.
    pub design_mode: Option<bool>,
}

/// Workspace record returned to `designApp:*` handlers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandlerWorkspace {
    /// Workspace id.
    pub id: String,
    /// Optional folder path on disk.
    pub folder_path: Option<String>,
    /// Workspace permission.
    pub permission: WorkspacePermission,
}

/// Save-watch-off entry returned by `designApp:saveWatchOff:get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveWatchOffEntry {
    /// App root.
    pub app_root: String,
    /// Timestamp ms.
    pub since: u64,
}

/// Extended server trait for `designApp:*` handlers (adds `running`, `connect`, `retry`).
pub trait DesignAppHandlerServers: DesignAppToolServers {
    /// Scans running servers.
    fn running(&self, input: DesignAppRunningInput) -> BoxFuture<'static, DesignAppRunningScan>;
    /// Connects to a scanned running server.
    fn connect(&self, input: DesignAppConnectInput) -> BoxFuture<'static, DesignAppStatus>;
    /// Retries a failed/crashed app.
    fn retry(&self, input: DesignAppStartInput) -> BoxFuture<'static, DesignAppStatus>;
}

impl DesignAppHandlerServers for super::server_main::DesignAppServers {
    fn running(&self, input: DesignAppRunningInput) -> BoxFuture<'static, DesignAppRunningScan> {
        let srv = self.clone();
        Box::pin(async move { srv.running(input).await })
    }

    fn connect(&self, input: DesignAppConnectInput) -> BoxFuture<'static, DesignAppStatus> {
        let srv = self.clone();
        Box::pin(async move { srv.connect(input).await })
    }

    fn retry(&self, input: DesignAppStartInput) -> BoxFuture<'static, DesignAppStatus> {
        let srv = self.clone();
        Box::pin(async move { srv.retry(input).await })
    }
}

/// Async IPC handler function type.
pub type HandlerFn<E> = Arc<dyn Fn(E, Vec<Value>) -> BoxFuture<'static, Result<Value, String>> + Send + Sync>;

/// Callback types for `DesignAppHandlerDeps`.
pub type HandlerEnabledFn = Arc<dyn Fn() -> bool + Send + Sync>;
/// Extracts main-frame owner from event, or returns an error for subframe/stale/destroyed frame.
pub type HandlerOwnerFn<E> = Arc<dyn Fn(&E) -> Result<Arc<dyn DesignAppConsentOwner>, String> + Send + Sync>;
/// Chat lookup callback.
pub type HandlerGetChatFn = Arc<dyn Fn(String) -> BoxFuture<'static, Option<DesignAppChat>> + Send + Sync>;
/// Workspace lookup callback.
pub type HandlerWorkspaceFn = Arc<dyn Fn(String) -> BoxFuture<'static, Option<HandlerWorkspace>> + Send + Sync>;
/// Component discovery callback taking `(workspace_folder, app_root)`.
pub type HandlerDiscoverComponentsFn =
    Arc<dyn Fn(String, Option<String>) -> BoxFuture<'static, DesignComponentDiscovery> + Send + Sync>;
/// Checks whether `page_id` is on screen in `chat_id`.
pub type HandlerPageOnScreenFn = Arc<dyn Fn(String, String) -> BoxFuture<'static, bool> + Send + Sync>;
/// Returns save-watch-off entries for `workspace_id`.
pub type HandlerSaveWatchOffFn = Arc<dyn Fn(&str) -> Vec<SaveWatchOffEntry> + Send + Sync>;

/// Dependencies for `register_design_app_handlers`.
pub struct DesignAppHandlerDeps<E: Send + Sync + 'static> {
    /// Feature flag (`AIDEN_DESIGN_LIVE != 0`).
    pub enabled: HandlerEnabledFn,
    /// Main-frame document owner extractor.
    pub owner: HandlerOwnerFn<E>,
    /// Chat lookup.
    pub get_chat: HandlerGetChatFn,
    /// Workspace lookup.
    pub workspace: HandlerWorkspaceFn,
    /// App servers service.
    pub servers: Arc<dyn DesignAppHandlerServers>,
    /// Optional component board servers service.
    pub boards: Option<Arc<dyn DesignAppToolBoards>>,
    /// Optional static component discovery callback.
    pub discover_components: Option<HandlerDiscoverComponentsFn>,
    /// Page-on-screen guard for `scaffold`.
    pub page_on_screen: HandlerPageOnScreenFn,
    /// Consent broker.
    pub consent: Arc<dyn ConsentService>,
    /// Save-watch-off query.
    pub save_watch_off: HandlerSaveWatchOffFn,
}

/// Persisted workspace id for a chat (`persistedChatWorkspaceId`: absent/empty -> `"default"`).
pub fn persisted_chat_workspace_id(workspace_id: Option<&str>) -> String {
    match workspace_id {
        Some(id) if !id.trim().is_empty() => id.to_owned(),
        _ => DEFAULT_WORKSPACE_ID.to_owned(),
    }
}

fn chat_id_of(value: Option<&Value>) -> Result<String, String> {
    match value {
        Some(Value::String(s)) if !s.is_empty() && aiden_core::utf16_len(s) <= MAX_ID_CHARS => Ok(s.clone()),
        _ => Err("Expected a chat id for \"chatId\".".to_owned()),
    }
}

fn app_root_of(value: Option<&Value>) -> Result<String, String> {
    match value {
        Some(Value::String(s)) if is_safe_workspace_relative_path(s, None) => Ok(s.clone()),
        _ => Err("Expected an app root such as \".\" or \"apps/web\".".to_owned()),
    }
}

fn options_of(value: Option<&Value>) -> Result<serde_json::Map<String, Value>, String> {
    match value {
        None => Ok(serde_json::Map::new()),
        Some(Value::Object(m)) => Ok(m.clone()),
        _ => Err("Expected an options object.".to_owned()),
    }
}

fn is_safe_integer_u64(v: &Value) -> Option<u64> {
    let n = v.as_number()?;
    if let Some(u) = n.as_u64() {
        return (u <= 9_007_199_254_740_991).then_some(u);
    }
    if let Some(f) = n.as_f64()
        && f.is_finite()
        && f.fract() == 0.0
        && (0.0..=9_007_199_254_740_991.0).contains(&f)
    {
        return Some(f as u64);
    }
    None
}

fn pick_of(value: Option<&Value>) -> Result<(u16, u32), String> {
    let Some(Value::Object(m)) = value else {
        return Err("Expected a running server to connect.".to_owned());
    };
    let port = m
        .get("port")
        .and_then(is_safe_integer_u64)
        .filter(|&p| (1..=65_535).contains(&p))
        .and_then(|p| u16::try_from(p).ok())
        .ok_or_else(|| "Expected a port from 1 to 65535 for \"port\".".to_owned())?;
    let pid = m
        .get("pid")
        .and_then(is_safe_integer_u64)
        .filter(|&p| p >= 1)
        .and_then(|p| u32::try_from(p).ok())
        .ok_or_else(|| "Expected a process id for \"pid\".".to_owned())?;
    Ok((port, pid))
}

struct PersonContext {
    owner: Arc<dyn DesignAppConsentOwner>,
    chat: DesignAppChat,
    workspace_folder: String,
    workspace_id: String,
    chat_id: String,
    permission: WorkspacePermission,
}

async fn validate_person<E: Send + Sync + 'static>(
    deps: &DesignAppHandlerDeps<E>,
    event: &E,
    chat_id_arg: Option<&Value>,
) -> Result<PersonContext, String> {
    if !(deps.enabled)() {
        return Err(UNAVAILABLE.to_owned());
    }
    let owner = (deps.owner)(event)?;
    let chat_id = chat_id_of(chat_id_arg)?;
    let chat = (deps.get_chat)(chat_id.clone()).await;
    let Some(chat) = chat else {
        return Err("This chat can't run apps.".to_owned());
    };
    if !chat_runs_design_apps(true, chat.bot_id.as_deref(), chat.has_owner) {
        return Err("This chat can't run apps.".to_owned());
    }
    let ws_id = persisted_chat_workspace_id(chat.workspace_id.as_deref());
    let ws = (deps.workspace)(ws_id).await;
    let Some(ws) = ws else {
        return Err("This chat's workspace has no folder on this computer.".to_owned());
    };
    let Some(folder) = ws.folder_path else {
        return Err("This chat's workspace has no folder on this computer.".to_owned());
    };
    if folder.is_empty() {
        return Err("This chat's workspace has no folder on this computer.".to_owned());
    }
    Ok(PersonContext { owner, chat, workspace_folder: folder, workspace_id: ws.id, chat_id, permission: ws.permission })
}

/// Registers all 19 `designApp:*` IPC handlers and returns the channel dispatch map.
pub fn register_design_app_handlers<E: Send + Sync + 'static>(
    deps: DesignAppHandlerDeps<E>,
) -> HashMap<String, HandlerFn<E>> {
    let deps = Arc::new(deps);
    let mut map: HashMap<String, HandlerFn<E>> = HashMap::new();

    {
        let d = Arc::clone(&deps);
        map.insert(
            channels::STATUS_GET.to_owned(),
            Arc::new(move |event, args| {
                let d = Arc::clone(&d);
                Box::pin(async move {
                    let ctx = validate_person(&d, &event, args.first()).await?;
                    let snap = d.servers.snapshot(&ctx.workspace_id).await;
                    serde_json::to_value(snap).map_err(|e| e.to_string())
                })
            }),
        );
    }

    {
        let d = Arc::clone(&deps);
        map.insert(
            channels::SAVE_WATCH_OFF_GET.to_owned(),
            Arc::new(move |event, args| {
                let d = Arc::clone(&d);
                Box::pin(async move {
                    let ctx = validate_person(&d, &event, args.first()).await?;
                    let list = (d.save_watch_off)(&ctx.workspace_id);
                    serde_json::to_value(list).map_err(|e| e.to_string())
                })
            }),
        );
    }

    {
        let d = Arc::clone(&deps);
        map.insert(
            channels::START.to_owned(),
            Arc::new(move |event, args| {
                let d = Arc::clone(&d);
                Box::pin(async move {
                    let root = match args.get(1) {
                        None => None,
                        v => Some(app_root_of(v)?),
                    };
                    let ctx = validate_person(&d, &event, args.first()).await?;
                    let status = d
                        .servers
                        .start(DesignAppStartInput {
                            workspace_id: ctx.workspace_id,
                            app_root: root,
                            by: ActionActor::Person,
                            chat_id: ctx.chat_id,
                            owner: Some(ctx.owner),
                            permission: ctx.permission,
                            install: None,
                            signal: None,
                        })
                        .await;
                    serde_json::to_value(status).map_err(|e| e.to_string())
                })
            }),
        );
    }

    {
        let d = Arc::clone(&deps);
        map.insert(
            channels::STOP.to_owned(),
            Arc::new(move |event, args| {
                let d = Arc::clone(&d);
                Box::pin(async move {
                    let root = app_root_of(args.get(1))?;
                    let ctx = validate_person(&d, &event, args.first()).await?;
                    let status = d.servers.stop(&ctx.workspace_id, &root).await;
                    serde_json::to_value(status).map_err(|e| e.to_string())
                })
            }),
        );
    }

    {
        let d = Arc::clone(&deps);
        map.insert(
            channels::RESTART.to_owned(),
            Arc::new(move |event, args| {
                let d = Arc::clone(&d);
                Box::pin(async move {
                    let root = app_root_of(args.get(1))?;
                    let opts = options_of(args.get(2))?;
                    let install = match opts.get("install") {
                        None => None,
                        Some(Value::Bool(b)) => Some(*b),
                        _ => return Err("Expected a boolean for \"install\".".to_owned()),
                    };
                    let ctx = validate_person(&d, &event, args.first()).await?;
                    let status = d
                        .servers
                        .restart(DesignAppStartInput {
                            workspace_id: ctx.workspace_id,
                            app_root: Some(root),
                            by: ActionActor::Person,
                            chat_id: ctx.chat_id,
                            owner: Some(ctx.owner),
                            permission: ctx.permission,
                            install,
                            signal: None,
                        })
                        .await;
                    serde_json::to_value(status).map_err(|e| e.to_string())
                })
            }),
        );
    }

    {
        let d = Arc::clone(&deps);
        map.insert(
            channels::CHOOSE.to_owned(),
            Arc::new(move |event, args| {
                let d = Arc::clone(&d);
                Box::pin(async move {
                    let root = app_root_of(args.get(1))?;
                    let script = match args.get(2) {
                        None => None,
                        Some(Value::String(s)) if !s.is_empty() && aiden_core::utf16_len(s) <= MAX_ID_CHARS => {
                            Some(s.clone())
                        }
                        _ => return Err("Expected a script name for \"script\".".to_owned()),
                    };
                    let ctx = validate_person(&d, &event, args.first()).await?;
                    let status = d
                        .servers
                        .choose(DesignAppChooseInput {
                            workspace_id: ctx.workspace_id,
                            app_root: root,
                            script,
                            by: ActionActor::Person,
                            chat_id: ctx.chat_id,
                            owner: Some(ctx.owner),
                            permission: ctx.permission,
                            signal: None,
                        })
                        .await;
                    serde_json::to_value(status).map_err(|e| e.to_string())
                })
            }),
        );
    }

    {
        let d = Arc::clone(&deps);
        map.insert(
            channels::LOGS.to_owned(),
            Arc::new(move |event, args| {
                let d = Arc::clone(&d);
                Box::pin(async move {
                    let root = app_root_of(args.get(1))?;
                    let opts = options_of(args.get(2))?;
                    let after = match opts.get("after") {
                        None => None,
                        Some(v) => {
                            let n = is_safe_integer_u64(v)
                                .and_then(|u| usize::try_from(u).ok())
                                .ok_or_else(|| "Expected a non-negative whole number for \"after\".".to_owned())?;
                            Some(n)
                        }
                    };
                    let run = match opts.get("run") {
                        None => None,
                        Some(Value::String(s)) if !s.is_empty() && aiden_core::utf16_len(s) <= MAX_ID_CHARS => {
                            Some(s.clone())
                        }
                        _ => return Err("Expected a run id for \"run\".".to_owned()),
                    };
                    let ctx = validate_person(&d, &event, args.first()).await?;
                    let logs = d
                        .servers
                        .logs(
                            &ctx.workspace_id,
                            &root,
                            DesignAppLogsOptions { after, run, max_bytes: DESIGN_APP_LOG_MAX_BYTES },
                        )
                        .await;
                    serde_json::to_value(logs).map_err(|e| e.to_string())
                })
            }),
        );
    }

    {
        let d = Arc::clone(&deps);
        map.insert(
            channels::RUNNING.to_owned(),
            Arc::new(move |event, args| {
                let d = Arc::clone(&d);
                Box::pin(async move {
                    let ctx = validate_person(&d, &event, args.first()).await?;
                    let scan = d
                        .servers
                        .running(DesignAppRunningInput {
                            workspace_id: ctx.workspace_id,
                            owner: Some(ctx.owner),
                            permission: ctx.permission,
                        })
                        .await;
                    serde_json::to_value(scan).map_err(|e| e.to_string())
                })
            }),
        );
    }

    {
        let d = Arc::clone(&deps);
        map.insert(
            channels::CONNECT.to_owned(),
            Arc::new(move |event, args| {
                let d = Arc::clone(&d);
                Box::pin(async move {
                    let (port, pid) = pick_of(args.get(1))?;
                    let ctx = validate_person(&d, &event, args.first()).await?;
                    let status = d
                        .servers
                        .connect(DesignAppConnectInput {
                            workspace_id: ctx.workspace_id,
                            chat_id: ctx.chat_id,
                            owner: Some(ctx.owner),
                            permission: ctx.permission,
                            port,
                            pid,
                        })
                        .await;
                    serde_json::to_value(status).map_err(|e| e.to_string())
                })
            }),
        );
    }

    {
        let d = Arc::clone(&deps);
        map.insert(
            channels::RETRY.to_owned(),
            Arc::new(move |event, args| {
                let d = Arc::clone(&d);
                Box::pin(async move {
                    let root = app_root_of(args.get(1))?;
                    let ctx = validate_person(&d, &event, args.first()).await?;
                    let status = d
                        .servers
                        .retry(DesignAppStartInput {
                            workspace_id: ctx.workspace_id,
                            app_root: Some(root),
                            by: ActionActor::Person,
                            chat_id: ctx.chat_id,
                            owner: Some(ctx.owner),
                            permission: ctx.permission,
                            install: None,
                            signal: None,
                        })
                        .await;
                    serde_json::to_value(status).map_err(|e| e.to_string())
                })
            }),
        );
    }

    {
        let d = Arc::clone(&deps);
        map.insert(
            channels::SCAFFOLD.to_owned(),
            Arc::new(move |event, args| {
                let d = Arc::clone(&d);
                Box::pin(async move {
                    let opts = options_of(args.get(1))?;
                    let page_id = match opts.get("pageId") {
                        Some(Value::String(s)) if !s.is_empty() && aiden_core::utf16_len(s) <= MAX_ID_CHARS => {
                            s.clone()
                        }
                        _ => return Err("Expected a page id for \"pageId\".".to_owned()),
                    };
                    let ctx = validate_person(&d, &event, args.first()).await?;
                    if ctx.chat.design_mode != Some(true) {
                        return Err("This chat isn't in design mode.".to_owned());
                    }
                    if !(d.page_on_screen)(ctx.chat_id.clone(), page_id.clone()).await {
                        return Err("That page isn't on this chat's canvas.".to_owned());
                    }
                    let res = d
                        .servers
                        .scaffold(DesignAppScaffoldInput {
                            workspace_id: ctx.workspace_id,
                            chat_id: ctx.chat_id,
                            by: ActionActor::Person,
                            owner: Some(ctx.owner),
                            permission: ctx.permission,
                            page: DesignAppScaffoldPage::PageId(page_id),
                            on_phase: None,
                            signal: None,
                        })
                        .await;
                    serde_json::to_value(res).map_err(|e| e.to_string())
                })
            }),
        );
    }

    // 6a: board & components channels.
    {
        let d = Arc::clone(&deps);
        map.insert(
            channels::BOARD_STATUS_GET.to_owned(),
            Arc::new(move |event, args| {
                let d = Arc::clone(&d);
                Box::pin(async move {
                    let ctx = validate_person(&d, &event, args.first()).await?;
                    let Some(ref boards) = d.boards else {
                        return Ok(json!({ "workspaceId": ctx.workspace_id, "boards": [] }));
                    };
                    let snap = boards.snapshot(&ctx.workspace_id).await;
                    serde_json::to_value(snap).map_err(|e| e.to_string())
                })
            }),
        );
    }

    {
        let d = Arc::clone(&deps);
        map.insert(
            channels::BOARD_START.to_owned(),
            Arc::new(move |event, args| {
                let d = Arc::clone(&d);
                Box::pin(async move {
                    let root = match args.get(1) {
                        None => ".".to_owned(),
                        v => app_root_of(v)?,
                    };
                    let ctx = validate_person(&d, &event, args.first()).await?;
                    let Some(ref boards) = d.boards else {
                        return Err(UNAVAILABLE.to_owned());
                    };
                    let status = boards
                        .start(DesignBoardStartInput {
                            workspace_id: ctx.workspace_id,
                            chat_id: ctx.chat_id,
                            app_root: root,
                            by: ActionActor::Person,
                            owner: Some(ctx.owner),
                            permission: Some(ctx.permission),
                        })
                        .await;
                    serde_json::to_value(status).map_err(|e| e.to_string())
                })
            }),
        );
    }

    {
        let d = Arc::clone(&deps);
        map.insert(
            channels::BOARD_STOP.to_owned(),
            Arc::new(move |event, args| {
                let d = Arc::clone(&d);
                Box::pin(async move {
                    let root = app_root_of(args.get(1))?;
                    let ctx = validate_person(&d, &event, args.first()).await?;
                    let Some(ref boards) = d.boards else {
                        return Err(UNAVAILABLE.to_owned());
                    };
                    let status = boards.stop(&ctx.workspace_id, &root).await;
                    serde_json::to_value(status).map_err(|e| e.to_string())
                })
            }),
        );
    }

    {
        let d = Arc::clone(&deps);
        map.insert(
            channels::BOARD_RESTART.to_owned(),
            Arc::new(move |event, args| {
                let d = Arc::clone(&d);
                Box::pin(async move {
                    let root = app_root_of(args.get(1))?;
                    let ctx = validate_person(&d, &event, args.first()).await?;
                    let Some(ref boards) = d.boards else {
                        return Err(UNAVAILABLE.to_owned());
                    };
                    let status = boards
                        .restart(DesignBoardStartInput {
                            workspace_id: ctx.workspace_id,
                            chat_id: ctx.chat_id,
                            app_root: root,
                            by: ActionActor::Person,
                            owner: Some(ctx.owner),
                            permission: Some(ctx.permission),
                        })
                        .await;
                    serde_json::to_value(status).map_err(|e| e.to_string())
                })
            }),
        );
    }

    {
        let d = Arc::clone(&deps);
        map.insert(
            channels::BOARD_RETRY.to_owned(),
            Arc::new(move |event, args| {
                let d = Arc::clone(&d);
                Box::pin(async move {
                    let root = app_root_of(args.get(1))?;
                    let ctx = validate_person(&d, &event, args.first()).await?;
                    let Some(ref boards) = d.boards else {
                        return Err(UNAVAILABLE.to_owned());
                    };
                    let status = boards
                        .retry(DesignBoardStartInput {
                            workspace_id: ctx.workspace_id,
                            chat_id: ctx.chat_id,
                            app_root: root,
                            by: ActionActor::Person,
                            owner: Some(ctx.owner),
                            permission: Some(ctx.permission),
                        })
                        .await;
                    serde_json::to_value(status).map_err(|e| e.to_string())
                })
            }),
        );
    }

    {
        let d = Arc::clone(&deps);
        map.insert(
            channels::BOARD_LOGS.to_owned(),
            Arc::new(move |event, args| {
                let d = Arc::clone(&d);
                Box::pin(async move {
                    let root = app_root_of(args.get(1))?;
                    let opts = options_of(args.get(2))?;
                    let after = match opts.get("after") {
                        None => None,
                        Some(v) => {
                            let n = is_safe_integer_u64(v)
                                .and_then(|u| usize::try_from(u).ok())
                                .ok_or_else(|| "Expected a non-negative whole number for \"after\".".to_owned())?;
                            Some(n)
                        }
                    };
                    let ctx = validate_person(&d, &event, args.first()).await?;
                    let Some(ref boards) = d.boards else {
                        return Err(UNAVAILABLE.to_owned());
                    };
                    let logs = boards.logs(&ctx.workspace_id, &root, after, DESIGN_APP_LOG_MAX_BYTES).await;
                    serde_json::to_value(logs).map_err(|e| e.to_string())
                })
            }),
        );
    }

    {
        let d = Arc::clone(&deps);
        map.insert(
            channels::COMPONENTS.to_owned(),
            Arc::new(move |event, args| {
                let d = Arc::clone(&d);
                Box::pin(async move {
                    let root = match args.get(1) {
                        None => None,
                        v => Some(app_root_of(v)?),
                    };
                    let ctx = validate_person(&d, &event, args.first()).await?;
                    let Some(ref discover) = d.discover_components else {
                        return Err(UNAVAILABLE.to_owned());
                    };
                    let res = discover(ctx.workspace_folder, root).await;
                    serde_json::to_value(res).map_err(|e| e.to_string())
                })
            }),
        );
    }

    {
        let d = Arc::clone(&deps);
        map.insert(
            channels::CONSENT_ANSWER.to_owned(),
            Arc::new(move |event, args| {
                let d = Arc::clone(&d);
                Box::pin(async move {
                    if !(d.enabled)() {
                        return Ok(Value::Bool(false));
                    }
                    let Ok(owner) = (d.owner)(&event) else {
                        return Ok(Value::Bool(false));
                    };
                    let Some(request_id) = args.first().and_then(Value::as_str) else {
                        return Ok(Value::Bool(false));
                    };
                    let answer = match args.get(1).and_then(Value::as_str) {
                        Some("allow") => DesignAppConsentAnswer::Allow,
                        Some("decline") => DesignAppConsentAnswer::Decline,
                        _ => return Ok(Value::Bool(false)),
                    };
                    Ok(Value::Bool(d.consent.answer(request_id, answer, owner.as_ref())))
                })
            }),
        );
    }

    map
}

/// Callback invoked when design mode enters and live apps are enabled.
pub type DesignAppEnteredFn = Arc<dyn Fn(String, String, Arc<dyn DesignAppConsentOwner>) + Send + Sync>;

/// Dependencies for `create_design_mode_card_enter`.
pub struct DesignModeCardEnterDeps {
    /// Enables design mode on `chat_id` and returns the updated chat record.
    pub set_design_mode: Arc<dyn Fn(String) -> BoxFuture<'static, Option<DesignAppChat>> + Send + Sync>,
    /// Broadcasts design-mode entered to all windows.
    pub broadcast_entered: Arc<dyn Fn(&str) + Send + Sync>,
    /// Whether live apps are enabled.
    pub design_app_enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Starts the workspace's design apps for `(chat_id, workspace_id, owner)`.
    pub design_app_entered: DesignAppEnteredFn,
}

/// Executes the Enter path of Aiden's "Open design mode?" card.
pub async fn run_design_mode_card_enter(
    deps: &DesignModeCardEnterDeps,
    owner: Arc<dyn DesignAppConsentOwner>,
    chat_id: &str,
) {
    let chat = (deps.set_design_mode)(chat_id.to_owned()).await;
    (deps.broadcast_entered)(chat_id);
    if let Some(chat) = chat
        && chat_runs_design_apps(true, chat.bot_id.as_deref(), chat.has_owner)
        && (deps.design_app_enabled)()
    {
        let ws_id = persisted_chat_workspace_id(chat.workspace_id.as_deref());
        (deps.design_app_entered)(chat_id.to_owned(), ws_id, owner);
    }
}
