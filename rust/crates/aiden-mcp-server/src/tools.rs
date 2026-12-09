//! The tools Aiden's MCP server offers outside apps (Claude Code, Codex, ...).
//!
//! 1:1 port of `main/services/aiden-mcp-tools.ts`. Every tool is declared `read` or `write`. A
//! Read app sees and calls only reads; a Supervised app may also start, continue and stop turns.
//! Nothing here can answer an approval or a question: those stay with the person, in Aiden on this
//! computer. Every call goes through the same chat and stream services a paired phone uses
//! ([`AidenMcpServices`], implemented over the Remote services by [`RemoteMcpServices`]), so
//! workspace permissions, model resolution, idempotency and revocation behave exactly as there.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::Duration;

use aiden_core::{Clock, SystemClock};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::provenance::AidenMcpChatProvenance;
use crate::run_core::{ChatRunCore, ChatRunWaitOutcome, is_terminal_state, project_run_message};

/// Boxed future used by the dependency closures.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// `AidenRemoteAgentAccess`: the access level granted to an outside app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AidenMcpAccessLevel {
    Read,
    Supervised,
}

impl AidenMcpAccessLevel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Supervised => "supervised",
        }
    }

    /// `aidenRemoteAgentCapabilities(access)`.
    pub fn capabilities(self) -> HashSet<String> {
        let mut set = HashSet::new();
        set.insert("server:read".to_owned());
        set.insert("chat:read".to_owned());
        if self == Self::Supervised {
            set.insert("chat:write".to_owned());
        }
        set
    }
}

/// `AidenMcpApp`: the app a request authenticated as.
#[derive(Debug, Clone)]
pub struct AidenMcpApp {
    pub id: String,
    pub name: String,
    pub capabilities: HashSet<String>,
}

impl AidenMcpApp {
    pub fn access_level(&self) -> AidenMcpAccessLevel {
        if self.capabilities.contains("chat:write") {
            AidenMcpAccessLevel::Supervised
        } else {
            AidenMcpAccessLevel::Read
        }
    }
}

/// `AidenMcpLimits`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AidenMcpLimits {
    /// Turns (chat_start plus chat_send) one app may start per minute.
    pub turns_per_minute: usize,
    /// Runs one app may have going at once.
    pub concurrent_runs: usize,
    /// The longest a single `aiden_chat_wait` holds before answering `running`.
    pub max_wait_seconds: u64,
    /// Turn requests one app may have unanswered at once.
    pub pending_requests: usize,
    /// Turn requests all apps together may have unanswered.
    pub host_pending_requests: usize,
}

/// `DEFAULT_AIDEN_MCP_LIMITS`.
impl Default for AidenMcpLimits {
    fn default() -> Self {
        Self {
            turns_per_minute: 10,
            concurrent_runs: 2,
            max_wait_seconds: 55,
            pending_requests: 8,
            host_pending_requests: 32,
        }
    }
}

/// `CallToolResult`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpCallToolResult {
    pub content: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub structured_content: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_error: Option<bool>,
}

impl McpCallToolResult {
    /// `toolResult(value)`.
    pub fn ok(structured: Value) -> Self {
        let text = serde_json::to_string(&structured).unwrap_or_default();
        Self {
            content: vec![json!({ "type": "text", "text": text })],
            structured_content: Some(structured),
            is_error: None,
        }
    }

    /// `toolError(text)`.
    pub fn err(message: impl Into<String>) -> Self {
        Self {
            content: vec![json!({ "type": "text", "text": message.into() })],
            structured_content: None,
            is_error: Some(true),
        }
    }

    /// The refusal text of an error result.
    pub fn error_text(&self) -> Option<&str> {
        if self.is_error != Some(true) {
            return None;
        }
        self.content.first().and_then(|c| c.get("text")).and_then(Value::as_str)
    }
}

/// Why a service call failed, as the tool runner reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpError {
    /// `ToolRefusal`: shown to the app as-is.
    Refusal(String),
    /// `AidenRemoteServiceError`: its person-facing message is shown.
    Service(String),
    /// Anything else: redacted to "Aiden could not complete this request.".
    Internal,
}

pub type McpResult<T> = Result<T, McpError>;

impl From<aiden_remote_host::HostError> for McpError {
    fn from(error: aiden_remote_host::HostError) -> Self {
        match error {
            aiden_remote_host::HostError::Service(service) => Self::Service(service.message),
            aiden_remote_host::HostError::Message(_) => Self::Internal,
        }
    }
}

const MISSING_CHAT: &str = "This Aiden chat no longer exists.";
/// `ASSISTANT_WORKSPACE_ID` (`renderer/shared/assistant.ts`).
const ASSISTANT_WORKSPACE_ID: &str = "assistant";

/// A stream's status as the run core reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpStreamStatus {
    pub chat_id: String,
    /// `AidenRemoteStreamState` wire value (`queued`, `running`, `waiting_for_approval`, ...).
    pub state: String,
}

/// A run's pending approval card, as an app may see it (never answer it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpPendingApproval {
    pub tool_name: String,
    pub summary: String,
    pub expires_at: String,
}

/// `hasRecordedRequest`'s target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordedTarget<'a> {
    Create,
    Turn { chat_id: &'a str },
}

/// `AidenMcpServices`: the Remote chat, stream and workspace services a paired phone uses.
#[async_trait]
pub trait AidenMcpServices: Send + Sync {
    /// `workspaces.list({ git: false })`: workspace projections (never reads Git).
    async fn list_workspaces(&self) -> McpResult<Vec<Value>>;
    /// `chats.listSummaries(limit, cursor)`.
    async fn list_summaries(&self, limit: u32, cursor: Option<&str>) -> McpResult<Value>;
    /// `chats.messagesWindow(chatId, { before, limit })`.
    async fn messages_window(&self, chat_id: &str, before: Option<&str>, limit: u32) -> McpResult<Value>;
    /// `chats.classify(chatId)`: the owning Bot, if any.
    async fn classify(&self, chat_id: &str) -> McpResult<Option<String>>;
    /// `chats.isListedChat(chatId)`.
    async fn is_listed_chat(&self, chat_id: &str) -> McpResult<bool>;
    /// `chats.hasRecordedRequest(deviceId, target, key)`.
    fn has_recorded_request(&self, device_id: &str, target: RecordedTarget<'_>, key: &str) -> bool;
    /// `chats.runMutation`'s gate for an ordinary chat: the classification must not have changed.
    async fn run_mutation_check(&self, _device_id: &str, chat_id: &str, expected_bot: Option<&str>) -> McpResult<()> {
        let current = self.classify(chat_id).await?;
        if current.as_deref() != expected_bot {
            return Err(McpError::Service(MISSING_CHAT.to_owned()));
        }
        Ok(())
    }
    /// `chats.create(deviceId, key, input)`.
    async fn create(&self, device_id: &str, key: &str, input: Value) -> McpResult<Value>;
    /// `chats.startTurn(deviceId, chatId, key, input)`.
    async fn start_turn(&self, device_id: &str, chat_id: &str, key: &str, input: Value) -> McpResult<Value>;
    /// `streams.status(owner, runId)`.
    fn stream_status(&self, owner: &str, run_id: &str) -> McpResult<McpStreamStatus>;
    /// `streams.pendingApproval(owner, runId)`.
    fn pending_approval(&self, owner: &str, run_id: &str) -> Option<McpPendingApproval>;
    /// `streams.pendingQuestion(owner, runId)`.
    fn pending_question(&self, owner: &str, run_id: &str) -> bool;
    /// `streams.cancel(owner, runId, key)`.
    async fn cancel(&self, owner: &str, run_id: &str, key: &str) -> McpResult<()>;
    /// `streams.watch(owner, runId, { onChange })`: notifies `on_change` on each stream event and
    /// returns the detach. The run core also polls the status, so a service without push events
    /// keeps the default (no events, a no-op detach).
    fn watch(&self, _owner: &str, _run_id: &str, _on_change: Arc<Notify>) -> McpResult<Box<dyn FnOnce() + Send>> {
        Ok(Box::new(|| {}))
    }
}

/// `services()`: resolves the live chat services (refused while they are unavailable).
pub type ServicesProvider = Arc<dyn Fn() -> BoxFuture<'static, McpResult<Arc<dyn AidenMcpServices>>> + Send + Sync>;
/// `acquireAuthorization(appId, tracksMutationDrain)`: the Remote revocation fence.
pub type AcquireAuthorization = Arc<dyn Fn(&str, bool) -> Result<Box<dyn FnOnce() + Send>, String> + Send + Sync>;
/// `recordProvenance(chatId, provenance)`.
pub type RecordProvenance = Arc<dyn Fn(String, AidenMcpChatProvenance) -> BoxFuture<'static, ()> + Send + Sync>;
/// `hostName()`.
pub type HostName = Arc<dyn Fn() -> BoxFuture<'static, String> + Send + Sync>;
/// `reportAnalyticsEvent(event, props)` (registry events only: `mcp_app_connected`, `mcp_chat_started`).
pub type AnalyticsReport = Arc<dyn Fn(&str, Value) + Send + Sync>;

/// The default analytics hook: the process-wide reporter (`reportAnalyticsEvent`).
pub fn global_analytics_report() -> AnalyticsReport {
    Arc::new(|event: &str, props: Value| {
        let props = aiden_json::parse(&props.to_string()).ok();
        aiden_analytics::report::report_analytics_event(event, props.as_ref().and_then(aiden_json::Value::as_object));
    })
}

/// `AidenMcpToolDependencies`.
pub struct AidenMcpToolDependencies {
    pub services: ServicesProvider,
    pub acquire_authorization: AcquireAuthorization,
    pub record_provenance: Option<RecordProvenance>,
    pub app_version: String,
    pub host_name: HostName,
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    pub limits: Option<AidenMcpLimits>,
    /// Defaults to [`global_analytics_report`].
    pub analytics: Option<AnalyticsReport>,
}

const WAIT_DEFAULT_SECONDS: u64 = 25;
const READ_DEFAULT_MESSAGES: u32 = 20;
const READ_MAX_MESSAGES: u64 = 50;
const LIST_DEFAULT_CHATS: u32 = 20;
const LIST_MAX_CHATS: u64 = 50;
const TURN_TEXT_LIMIT: usize = 200_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Level {
    Read,
    Write,
}

struct ToolDefinition {
    name: &'static str,
    level: Level,
    capability: &'static str,
    title: &'static str,
    description: &'static str,
    schema: Value,
    annotations: Value,
}

struct Inner {
    deps: AidenMcpToolDependencies,
    tools: Vec<ToolDefinition>,
    limits: AidenMcpLimits,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    turn_times: StdMutex<HashMap<String, Vec<i64>>>,
    core: ChatRunCore,
    analytics: AnalyticsReport,
}

/// `AidenMcpToolRunner`: owns the tool catalog and the per-app limits (turn rate, runs at once,
/// unanswered requests). Following runs is the shared chat-run core's job, keyed by app id.
pub struct AidenMcpToolRunner {
    inner: Arc<Inner>,
}

fn lock<T>(mutex: &StdMutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl AidenMcpToolRunner {
    pub fn new(deps: AidenMcpToolDependencies) -> Self {
        let limits = deps.limits.unwrap_or_default();
        let now = deps.now.clone().unwrap_or_else(|| {
            let clock = SystemClock::new();
            Arc::new(move || clock.now_ms())
        });
        let host_name = Arc::clone(&deps.host_name);
        let core = ChatRunCore::new(Arc::new(move || {
            let host_name = Arc::clone(&host_name);
            Box::pin(async move { format!("Aiden on {}", host_name().await) })
        }));
        let analytics = deps.analytics.clone().unwrap_or_else(global_analytics_report);
        let tools = define_tools(limits);
        Self {
            inner: Arc::new(Inner {
                deps,
                tools,
                limits,
                now,
                turn_times: StdMutex::new(HashMap::new()),
                core,
                analytics,
            }),
        }
    }

    /// `levelOf(name)`: `Some(true)` for a write tool, `Some(false)` for a read one.
    pub fn is_write_tool(&self, name: &str) -> Option<bool> {
        self.inner.tools.iter().find(|t| t.name == name).map(|t| t.level == Level::Write)
    }

    /// `list(app)`: the tools this app may call. A Read app is never shown a write tool.
    pub fn list_tools(&self, app: &AidenMcpApp) -> Vec<Value> {
        self.inner.list(app)
    }

    /// `revokeApp(appId)`: forgets an app's limiter state and ends its waits.
    pub async fn revoke_app(&self, app_id: &str) {
        self.inner.core.forget(app_id);
        lock(&self.inner.turn_times).remove(app_id);
    }

    /// `call(app, name, args, signal)`.
    pub async fn call_tool(
        &self,
        app: &AidenMcpApp,
        name: &str,
        args: &Value,
        cancel: CancellationToken,
    ) -> McpCallToolResult {
        let Some(tool) = self.inner.tools.iter().find(|t| t.name == name) else {
            return McpCallToolResult::err("Aiden has no tool with that name.");
        };
        if !app.capabilities.contains(tool.capability) {
            return McpCallToolResult::err(if tool.level == Level::Write {
                "This app is connected to Aiden with Read access, so it cannot start, send or stop turns."
            } else {
                "This app does not have access to that Aiden tool."
            });
        }
        let empty = Map::new();
        let input = match args {
            Value::Null => &empty,
            Value::Object(map) => map,
            _ => return McpCallToolResult::err("The arguments do not match the tool's schema."),
        };
        if !schema_check(&tool.schema, input) {
            return McpCallToolResult::err("The arguments do not match the tool's schema.");
        }
        let release = match (self.inner.deps.acquire_authorization)(&app.id, tool.level == Level::Write) {
            Ok(release) => release,
            Err(_) => return McpCallToolResult::err("This app was disconnected from Aiden."),
        };
        struct Release(Option<Box<dyn FnOnce() + Send>>);
        impl Drop for Release {
            fn drop(&mut self) {
                if let Some(release) = self.0.take() {
                    release();
                }
            }
        }
        let _release = Release(Some(release));
        let outcome = match tool.name {
            "aiden_server_info" => Ok(self.inner.server_info(app).await),
            "aiden_workspace_list" => self.inner.workspace_list().await,
            "aiden_chat_list" => self.inner.chat_list(input).await,
            "aiden_chat_read" => self.inner.chat_read(input).await,
            "aiden_chat_wait" => self.inner.chat_wait(app, input, cancel).await,
            "aiden_chat_start" | "aiden_chat_send" => Inner::turn_request(&self.inner, app, tool.name, input).await,
            "aiden_chat_stop" => self.inner.chat_stop(app, input).await,
            _ => Err(McpError::Refusal("Aiden has no tool with that name.".to_owned())),
        };
        match outcome {
            Ok(result) => result,
            Err(McpError::Refusal(message) | McpError::Service(message)) => McpCallToolResult::err(message),
            Err(McpError::Internal) => McpCallToolResult::err("Aiden could not complete this request."),
        }
    }
}

impl Inner {
    fn list(&self, app: &AidenMcpApp) -> Vec<Value> {
        self.tools
            .iter()
            .filter(|tool| app.capabilities.contains(tool.capability))
            .map(|tool| {
                let mut annotations = Map::new();
                annotations.insert("title".to_owned(), Value::String(tool.title.to_owned()));
                if let Value::Object(extra) = &tool.annotations {
                    for (key, value) in extra {
                        annotations.insert(key.clone(), value.clone());
                    }
                }
                json!({
                    "name": tool.name,
                    "title": tool.title,
                    "description": tool.description,
                    "inputSchema": tool.schema,
                    "annotations": Value::Object(annotations),
                })
            })
            .collect()
    }

    async fn services(&self) -> McpResult<Arc<dyn AidenMcpServices>> {
        (self.deps.services)().await
    }

    async fn server_info(&self, app: &AidenMcpApp) -> McpCallToolResult {
        let tools: Vec<Value> = self.list(app).into_iter().filter_map(|t| t.get("name").cloned()).collect();
        McpCallToolResult::ok(json!({
            "name": "Aiden",
            "version": self.deps.app_version,
            "computer": (self.deps.host_name)().await,
            "app": { "name": app.name, "access": app.access_level().as_str() },
            "tools": tools,
        }))
    }

    async fn workspace_list(&self) -> McpResult<McpCallToolResult> {
        let services = self.services().await?;
        let workspaces: Vec<Value> = offered_workspaces(services.as_ref())
            .await?
            .into_iter()
            .map(|workspace| {
                json!({
                    "id": workspace.get("id").cloned().unwrap_or(Value::Null),
                    "name": workspace.get("name").cloned().unwrap_or(Value::Null),
                    "hasFolder": workspace.get("hasFolder").cloned().unwrap_or(Value::Bool(false)),
                    "toolPermission": workspace.get("permission").cloned().unwrap_or(Value::Null),
                })
            })
            .collect();
        Ok(McpCallToolResult::ok(json!({ "workspaces": workspaces })))
    }

    async fn chat_list(&self, args: &Map<String, Value>) -> McpResult<McpCallToolResult> {
        let services = self.services().await?;
        let limit = args.get("limit").and_then(Value::as_u64).map_or(LIST_DEFAULT_CHATS, |l| l as u32);
        let page = services.list_summaries(limit, args.get("cursor").and_then(Value::as_str)).await?;
        let chats: Vec<Value> = page
            .get("summaries")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .map(|summary| {
                let mut out = Map::new();
                for key in ["id", "workspaceId", "title", "updatedAt"] {
                    out.insert(key.to_owned(), summary.get(key).cloned().unwrap_or(Value::Null));
                }
                out.insert(
                    "running".to_owned(),
                    Value::Bool(summary.get("activity").and_then(Value::as_str) == Some("active")),
                );
                if summary.get("lastRunFailed").and_then(Value::as_bool) == Some(true) {
                    out.insert("lastRunFailed".to_owned(), Value::Bool(true));
                }
                Value::Object(out)
            })
            .collect();
        let mut out = json!({ "chats": chats });
        if let Some(next) = page.get("nextCursor").and_then(Value::as_str).filter(|c| !c.is_empty()) {
            out["nextCursor"] = Value::String(next.to_owned());
        }
        Ok(McpCallToolResult::ok(out))
    }

    async fn chat_read(&self, args: &Map<String, Value>) -> McpResult<McpCallToolResult> {
        let services = self.services().await?;
        let chat_id = str_arg(args, "chatId");
        require_ordinary_chat(services.as_ref(), chat_id).await?;
        let limit = args.get("limit").and_then(Value::as_u64).map_or(READ_DEFAULT_MESSAGES, |l| l as u32);
        let window = services.messages_window(chat_id, args.get("before").and_then(Value::as_str), limit).await?;
        let messages: Vec<Value> = window
            .get("messages")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .map(project_run_message)
            .collect();
        Ok(McpCallToolResult::ok(json!({
            "chatId": window.get("chatId").cloned().unwrap_or(Value::Null),
            "workspaceId": window.get("workspaceId").cloned().unwrap_or(Value::Null),
            "title": window.get("title").cloned().unwrap_or(Value::Null),
            "messages": messages,
            "hasOlder": window.get("hasOlder").cloned().unwrap_or(Value::Bool(false)),
        })))
    }

    async fn chat_wait(
        &self,
        app: &AidenMcpApp,
        args: &Map<String, Value>,
        cancel: CancellationToken,
    ) -> McpResult<McpCallToolResult> {
        let services = self.services().await?;
        let chat_id = str_arg(args, "chatId");
        let run_id = str_arg(args, "runId");
        require_ordinary_chat(services.as_ref(), chat_id).await?;
        let seconds = args
            .get("timeoutSeconds")
            .and_then(Value::as_u64)
            .unwrap_or_else(|| WAIT_DEFAULT_SECONDS.min(self.limits.max_wait_seconds));
        match self.core.wait(services.as_ref(), &app.id, chat_id, run_id, Duration::from_secs(seconds), cancel).await? {
            ChatRunWaitOutcome::Closed => Err(McpError::Refusal("This app was disconnected from Aiden.".to_owned())),
            ChatRunWaitOutcome::Aborted => Ok(McpCallToolResult::err("The wait ended because the request closed.")),
            ChatRunWaitOutcome::Snapshot(snapshot) => Ok(McpCallToolResult::ok(snapshot)),
        }
    }

    /// `turnRequest`: requests with the same clientRequestId share one outcome, so a retry joins a
    /// running request or replays its answer. The request keeps running when its HTTP client goes
    /// away (it runs on its own task), so unanswered ones are capped per app and across every app.
    async fn turn_request(
        this: &Arc<Self>,
        app: &AidenMcpApp,
        tool: &str,
        args: &Map<String, Value>,
    ) -> McpResult<McpCallToolResult> {
        let request_id = str_arg(args, "clientRequestId").to_owned();
        let runner = Arc::clone(this);
        let task_app = app.clone();
        let task_args = args.clone();
        let tool = tool.to_owned();
        let admit_runner = Arc::clone(this);
        this.core
            .request(
                &app.id,
                &request_id,
                move |pending| {
                    if pending.owner >= admit_runner.limits.pending_requests {
                        return Err(McpError::Refusal(format!(
                            "This app has {} requests Aiden is still answering. Wait for one to finish, then try again.",
                            admit_runner.limits.pending_requests
                        )));
                    }
                    if pending.total >= admit_runner.limits.host_pending_requests {
                        return Err(McpError::Refusal(
                            "Aiden is still answering too many requests from apps. Try again in a moment.".to_owned(),
                        ));
                    }
                    Ok(())
                },
                Box::pin(async move {
                    if tool == "aiden_chat_start" {
                        runner.chat_start(&task_app, &task_args).await
                    } else {
                        runner.chat_send(&task_app, &task_args).await
                    }
                }),
            )
            .await
    }

    async fn chat_start(&self, app: &AidenMcpApp, args: &Map<String, Value>) -> McpResult<McpCallToolResult> {
        let services = self.services().await?;
        let client_request_id = str_arg(args, "clientRequestId");
        let workspace_id = str_arg(args, "workspaceId");
        let provider_id = args.get("providerId").and_then(Value::as_str);
        let model_id = args.get("modelId").and_then(Value::as_str);
        // Only a workspace aiden_workspace_list offers: never a one-chat folder or the assistant's own.
        if !offered_workspaces(services.as_ref())
            .await?
            .iter()
            .any(|w| w.get("id").and_then(Value::as_str) == Some(workspace_id))
        {
            return Err(McpError::Refusal(
                "Aiden has no workspace with that id. List them with aiden_workspace_list.".to_owned(),
            ));
        }
        // A request Aiden already recorded replays its answer and is not counted again.
        let create_key = format!("mcp-create:{client_request_id}");
        let turn_key = format!("mcp-turn:{client_request_id}");
        let create_recorded = services.has_recorded_request(&app.id, RecordedTarget::Create, &create_key);
        if !create_recorded {
            self.admit_turn(services.as_ref(), app)?;
        }
        let mut create_input = Map::new();
        create_input.insert("workspaceId".to_owned(), Value::String(workspace_id.to_owned()));
        if let Some(provider_id) = provider_id {
            create_input.insert("providerId".to_owned(), Value::String(provider_id.to_owned()));
        }
        if let Some(model_id) = model_id {
            create_input.insert("modelId".to_owned(), Value::String(model_id.to_owned()));
        }
        let chat = services.create(&app.id, &create_key, Value::Object(create_input)).await?;
        let chat_id = chat.get("id").and_then(Value::as_str).ok_or(McpError::Internal)?.to_owned();
        if let Some(record) = &self.deps.record_provenance {
            record(
                chat_id.clone(),
                AidenMcpChatProvenance {
                    kind: "app".to_owned(),
                    app_id: app.id.clone(),
                    name: app.name.clone(),
                    started_at: (self.now)(),
                },
            )
            .await;
        }
        // The first turn goes through the same mutation fence as any other turn.
        let classification = require_ordinary_chat(services.as_ref(), &chat_id).await?;
        let turn_recorded = create_recorded
            && services.has_recorded_request(&app.id, RecordedTarget::Turn { chat_id: &chat_id }, &turn_key);
        if create_recorded && !turn_recorded {
            self.admit_turn(services.as_ref(), app)?;
        }
        services.run_mutation_check(&app.id, &chat_id, classification.as_deref()).await?;
        let turn = services.start_turn(&app.id, &chat_id, &turn_key, json!({ "text": str_arg(args, "text") })).await?;
        let stream_id = turn.get("streamId").and_then(Value::as_str).ok_or(McpError::Internal)?.to_owned();
        self.core.track(&app.id, &stream_id);
        // Counted once, when the chat's first turn starts. Never the prompt, chat or workspace.
        if !turn_recorded {
            let choice = if provider_id.is_some() || model_id.is_some() { "chosen" } else { "default" };
            (self.analytics)("mcp_chat_started", json!({ "model_choice": choice }));
        }
        Ok(McpCallToolResult::ok(json!({
            "chatId": chat_id,
            "turnId": turn.get("turnId").cloned().unwrap_or(Value::Null),
            "runId": stream_id,
            "state": "running",
        })))
    }

    async fn chat_send(&self, app: &AidenMcpApp, args: &Map<String, Value>) -> McpResult<McpCallToolResult> {
        let services = self.services().await?;
        let chat_id = str_arg(args, "chatId");
        let classification = require_ordinary_chat(services.as_ref(), chat_id).await?;
        let turn_key = format!("mcp-turn:{}", str_arg(args, "clientRequestId"));
        if !services.has_recorded_request(&app.id, RecordedTarget::Turn { chat_id }, &turn_key) {
            self.admit_turn(services.as_ref(), app)?;
        }
        services.run_mutation_check(&app.id, chat_id, classification.as_deref()).await?;
        let turn = services.start_turn(&app.id, chat_id, &turn_key, json!({ "text": str_arg(args, "text") })).await?;
        let stream_id = turn.get("streamId").and_then(Value::as_str).ok_or(McpError::Internal)?.to_owned();
        self.core.track(&app.id, &stream_id);
        Ok(McpCallToolResult::ok(json!({
            "chatId": chat_id,
            "turnId": turn.get("turnId").cloned().unwrap_or(Value::Null),
            "runId": stream_id,
            "state": "running",
        })))
    }

    async fn chat_stop(&self, app: &AidenMcpApp, args: &Map<String, Value>) -> McpResult<McpCallToolResult> {
        let services = self.services().await?;
        let chat_id = str_arg(args, "chatId");
        let run_id = str_arg(args, "runId");
        let classification = require_ordinary_chat(services.as_ref(), chat_id).await?;
        let status = self.core.status(services.as_ref(), &app.id, chat_id, run_id)?;
        if is_terminal_state(&status.state) {
            return Ok(McpCallToolResult::ok(json!({
                "chatId": chat_id,
                "runId": run_id,
                "stopped": false,
                "state": wait_state(&status.state),
            })));
        }
        services.run_mutation_check(&app.id, chat_id, classification.as_deref()).await?;
        services.cancel(&app.id, run_id, &format!("mcp-stop:{run_id}")).await?;
        Ok(McpCallToolResult::ok(json!({ "chatId": chat_id, "runId": run_id, "stopped": true })))
    }

    /// `admitTurn`: refuses a turn over this app's rate or concurrency limit, then counts it.
    fn admit_turn(&self, services: &dyn AidenMcpServices, app: &AidenMcpApp) -> McpResult<()> {
        let now = (self.now)();
        let mut times = lock(&self.turn_times);
        let mut recent: Vec<i64> = times
            .get(&app.id)
            .map(|t| t.iter().copied().filter(|time| now - time < 60_000).collect())
            .unwrap_or_default();
        if recent.len() >= self.limits.turns_per_minute {
            let retry_after = ((60_000 - (now - recent[0])) as f64 / 1_000.0).ceil().max(1.0) as i64;
            times.insert(app.id.clone(), recent);
            return Err(McpError::Refusal(format!(
                "This app started {} turns in the last minute. Try again in {retry_after} seconds.",
                self.limits.turns_per_minute
            )));
        }
        let running = self.core.live_runs(services, &app.id);
        if running >= self.limits.concurrent_runs {
            return Err(McpError::Refusal(format!(
                "This app already has {running} runs going in Aiden. Wait for one to finish or stop one first."
            )));
        }
        recent.push(now);
        times.insert(app.id.clone(), recent);
        Ok(())
    }
}

/// `offeredWorkspaces`: the person's named workspaces (never a one-chat folder or the assistant's).
async fn offered_workspaces(services: &dyn AidenMcpServices) -> McpResult<Vec<Value>> {
    Ok(services
        .list_workspaces()
        .await?
        .into_iter()
        .filter(|w| {
            w.get("noWorkspace").and_then(Value::as_bool) != Some(true)
                && w.get("id").and_then(Value::as_str) != Some(ASSISTANT_WORKSPACE_ID)
        })
        .collect())
}

/// `requireOrdinaryChat`: Bot, assistant and feature-owned chats read as missing, with the same
/// answer as an unknown id.
async fn require_ordinary_chat(services: &dyn AidenMcpServices, chat_id: &str) -> McpResult<Option<String>> {
    let classification = services.classify(chat_id).await?;
    if classification.is_some() || !services.is_listed_chat(chat_id).await? {
        return Err(McpError::Refusal(MISSING_CHAT.to_owned()));
    }
    Ok(classification)
}

/// `waitState(state)`.
fn wait_state(state: &str) -> &'static str {
    if state == "done" || state == "cancelled" {
        return "done";
    }
    if is_terminal_state(state) {
        return "failed";
    }
    if state == "waiting_for_approval" { "waiting_for_approval" } else { "running" }
}

fn str_arg<'a>(args: &'a Map<String, Value>, key: &str) -> &'a str {
    args.get(key).and_then(Value::as_str).unwrap_or_default()
}

// ---------------------------------------------------------------------------------------------
// Schemas (`Type.Object(..., { additionalProperties: false })`) and their check (`Value.Check`).
// ---------------------------------------------------------------------------------------------

fn define_tools(limits: AidenMcpLimits) -> Vec<ToolDefinition> {
    let read =
        json!({ "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false });
    let read_not_idempotent =
        json!({ "readOnlyHint": true, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false });
    let id = json!({ "type": "string", "pattern": "^[A-Za-z0-9._:-]{1,128}$", "maxLength": 128 });
    let client_request_id = json!({
        "type": "string",
        "pattern": "^[A-Za-z0-9._:-]{8,96}$",
        "minLength": 8,
        "maxLength": 96,
        "description": "A unique id you choose for this request. Retrying with the same id never starts a second turn.",
    });
    let turn_text = json!({ "type": "string", "minLength": 1, "maxLength": TURN_TEXT_LIMIT, "description": "The message to send." });
    let object = |properties: Value, required: &[&str]| {
        let mut schema = json!({ "type": "object", "properties": properties });
        if !required.is_empty() {
            schema["required"] = json!(required);
        }
        schema["additionalProperties"] = Value::Bool(false);
        schema
    };
    vec![
        ToolDefinition {
            name: "aiden_server_info",
            level: Level::Read,
            capability: "server:read",
            title: "Aiden server info",
            description: "Which Aiden this is, which computer it runs on, and this app's access.",
            schema: object(json!({}), &[]),
            annotations: read.clone(),
        },
        ToolDefinition {
            name: "aiden_workspace_list",
            level: Level::Read,
            capability: "chat:read",
            title: "List workspaces",
            description: "List the person's Aiden workspaces. A new chat starts in one of these.",
            schema: object(json!({}), &[]),
            annotations: read,
        },
        ToolDefinition {
            name: "aiden_chat_list",
            level: Level::Read,
            capability: "chat:read",
            title: "List chats",
            description: "List recent Aiden chats, newest first. Pass nextCursor back to page.",
            schema: object(
                json!({
                    "limit": { "type": "integer", "minimum": 1, "maximum": LIST_MAX_CHATS },
                    "cursor": { "type": "string", "minLength": 1, "maxLength": 512 },
                }),
                &[],
            ),
            annotations: read_not_idempotent.clone(),
        },
        ToolDefinition {
            name: "aiden_chat_read",
            level: Level::Read,
            capability: "chat:read",
            title: "Read a chat",
            description: "Read a chat's most recent messages. Pass `before` (a message id) to read older ones.",
            schema: object(
                json!({
                    "chatId": id,
                    "before": id,
                    "limit": { "type": "integer", "minimum": 1, "maximum": READ_MAX_MESSAGES },
                }),
                &["chatId"],
            ),
            annotations: read_not_idempotent.clone(),
        },
        ToolDefinition {
            name: "aiden_chat_wait",
            level: Level::Read,
            capability: "chat:read",
            title: "Wait for a run",
            description: "Wait until a run you started stops running, or the timeout passes. Returns running, waiting_for_approval, waiting_for_input, done or failed. Approvals and questions are answered by the person in Aiden; call again to keep waiting.",
            schema: object(
                json!({
                    "chatId": id,
                    "runId": id,
                    "timeoutSeconds": { "type": "integer", "minimum": 1, "maximum": limits.max_wait_seconds },
                }),
                &["chatId", "runId"],
            ),
            annotations: read_not_idempotent,
        },
        ToolDefinition {
            name: "aiden_chat_start",
            level: Level::Write,
            capability: "chat:write",
            title: "Start a chat",
            description: "Start a new Aiden chat in a workspace and send its first message. Tools follow that workspace's approval mode (Ask, Auto or Never ask, plus anything allowed in that workspace); whatever still needs approval goes to the person in Aiden. Follow the run with aiden_chat_wait.",
            schema: object(
                json!({
                    "clientRequestId": client_request_id,
                    "workspaceId": { "type": "string", "pattern": "^[A-Za-z0-9_-]{1,128}$", "maxLength": 128 },
                    "text": turn_text,
                    "providerId": { "type": "string", "minLength": 1, "maxLength": 256 },
                    "modelId": { "type": "string", "minLength": 1, "maxLength": 256 },
                }),
                &["clientRequestId", "workspaceId", "text"],
            ),
            annotations: json!({ "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": true }),
        },
        ToolDefinition {
            name: "aiden_chat_send",
            level: Level::Write,
            capability: "chat:write",
            title: "Send a message",
            description: "Send a follow-up message to an Aiden chat. Follow the run with aiden_chat_wait.",
            schema: object(
                json!({ "clientRequestId": client_request_id, "chatId": id, "text": turn_text }),
                &["clientRequestId", "chatId", "text"],
            ),
            annotations: json!({ "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": true }),
        },
        ToolDefinition {
            name: "aiden_chat_stop",
            level: Level::Write,
            capability: "chat:write",
            title: "Stop a run",
            description: "Stop a run this app started. Stopping a finished run does nothing.",
            schema: object(json!({ "chatId": id, "runId": id }), &["chatId", "runId"]),
            annotations: json!({ "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false }),
        },
    ]
}

/// `Value.Check(schema, input)` for the subset of JSON Schema the tool schemas use: object with
/// `properties`, `required` and `additionalProperties: false`; string `minLength`/`maxLength`
/// (UTF-16 code units, as JavaScript counts) and `pattern` (a single ASCII character class with a
/// `{min,max}` count); integer `minimum`/`maximum`.
fn schema_check(schema: &Value, input: &Map<String, Value>) -> bool {
    let properties = schema.get("properties").and_then(Value::as_object);
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|r| r.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if required.iter().any(|key| !input.contains_key(*key)) {
        return false;
    }
    input
        .iter()
        .all(|(key, value)| properties.and_then(|p| p.get(key)).is_some_and(|property| value_check(property, value)))
}

fn value_check(schema: &Value, value: &Value) -> bool {
    match schema.get("type").and_then(Value::as_str) {
        Some("string") => {
            let Some(text) = value.as_str() else { return false };
            let length = text.encode_utf16().count() as u64;
            if schema.get("minLength").and_then(Value::as_u64).is_some_and(|min| length < min) {
                return false;
            }
            if schema.get("maxLength").and_then(Value::as_u64).is_some_and(|max| length > max) {
                return false;
            }
            schema.get("pattern").and_then(Value::as_str).is_none_or(|pattern| class_pattern_matches(pattern, text))
        }
        Some("integer") => {
            let Some(number) = value.as_f64() else { return false };
            if number.fract() != 0.0 {
                return false;
            }
            if schema.get("minimum").and_then(Value::as_f64).is_some_and(|min| number < min) {
                return false;
            }
            !schema.get("maximum").and_then(Value::as_f64).is_some_and(|max| number > max)
        }
        Some("object") => value.as_object().is_some_and(|map| schema_check(schema, map)),
        _ => false,
    }
}

/// Matches `^[<class>]{min,max}$` where `<class>` lists ASCII ranges (`A-Z`) and literal characters.
fn class_pattern_matches(pattern: &str, text: &str) -> bool {
    let Some(body) = pattern.strip_prefix("^[").and_then(|p| p.strip_suffix('$')) else { return false };
    let Some((class, count)) = body.split_once("]{") else { return false };
    let Some((min, max)) = count.strip_suffix('}').and_then(|c| c.split_once(',')) else { return false };
    let (Ok(min), Ok(max)) = (min.parse::<usize>(), max.parse::<usize>()) else { return false };
    let class: Vec<char> = class.chars().collect();
    let allowed = |ch: char| {
        let mut index = 0;
        while index < class.len() {
            if index + 2 < class.len() && class[index + 1] == '-' {
                if (class[index]..=class[index + 2]).contains(&ch) {
                    return true;
                }
                index += 3;
            } else {
                if class[index] == ch {
                    return true;
                }
                index += 1;
            }
        }
        false
    };
    let count = text.chars().count();
    (min..=max).contains(&count) && text.chars().all(allowed)
}

// ---------------------------------------------------------------------------------------------
// The Remote services (`AidenRemoteChatService`, `AidenRemoteStreamService`, workspaces).
// ---------------------------------------------------------------------------------------------

/// [`AidenMcpServices`] over the Remote chat, stream and workspace services a paired phone uses.
pub struct RemoteMcpServices {
    pub chats: Arc<aiden_remote_server::chats::ChatService>,
    pub streams: aiden_remote_host::streams::StreamService,
    pub workspaces: Arc<dyn aiden_remote_host::ports::WorkspacesPort>,
}

impl RemoteMcpServices {
    /// The MCP view of a built Remote workspace API (`None` when a service is missing).
    pub fn from_api(api: &aiden_remote_server::access::RemoteApi) -> Option<Self> {
        Some(Self { chats: api.chats.clone()?, streams: api.streams.clone()?, workspaces: api.workspaces.clone()? })
    }
}

fn to_serde(value: &aiden_json::Value) -> Value {
    serde_json::from_str(&aiden_json::to_string(value)).unwrap_or(Value::Null)
}

fn to_aiden(value: &Value) -> McpResult<aiden_json::Value> {
    aiden_json::parse(&value.to_string()).map_err(|_| McpError::Internal)
}

#[async_trait]
impl AidenMcpServices for RemoteMcpServices {
    async fn list_workspaces(&self) -> McpResult<Vec<Value>> {
        Ok(self.workspaces.list()?.iter().map(to_serde).collect())
    }

    async fn list_summaries(&self, limit: u32, cursor: Option<&str>) -> McpResult<Value> {
        Ok(to_serde(&self.chats.list_summaries(limit, cursor)?))
    }

    async fn messages_window(&self, chat_id: &str, before: Option<&str>, limit: u32) -> McpResult<Value> {
        Ok(to_serde(&self.chats.messages_window(chat_id, before, limit)?))
    }

    async fn classify(&self, chat_id: &str) -> McpResult<Option<String>> {
        Ok(self.chats.classify(chat_id)?.bot_id)
    }

    async fn is_listed_chat(&self, chat_id: &str) -> McpResult<bool> {
        Ok(self.chats.is_listed_chat(chat_id)?)
    }

    fn has_recorded_request(&self, device_id: &str, target: RecordedTarget<'_>, key: &str) -> bool {
        match target {
            RecordedTarget::Create => self.chats.has_recorded_request(device_id, None, key),
            RecordedTarget::Turn { chat_id } => self.chats.has_recorded_request(device_id, Some(chat_id), key),
        }
    }

    async fn create(&self, device_id: &str, key: &str, input: Value) -> McpResult<Value> {
        Ok(to_serde(&self.chats.create(device_id, key, &to_aiden(&input)?).await?))
    }

    async fn start_turn(&self, device_id: &str, chat_id: &str, key: &str, input: Value) -> McpResult<Value> {
        Ok(to_serde(&self.chats.start_turn(device_id, chat_id, key, &to_aiden(&input)?).await?))
    }

    fn stream_status(&self, owner: &str, run_id: &str) -> McpResult<McpStreamStatus> {
        let status = self.streams.status(owner, run_id)?;
        Ok(McpStreamStatus { chat_id: status.chat_id, state: status.state.as_str().to_owned() })
    }

    fn pending_approval(&self, owner: &str, run_id: &str) -> Option<McpPendingApproval> {
        self.streams.pending_approval(owner, run_id).ok().flatten().map(|approval| McpPendingApproval {
            tool_name: approval.tool_name,
            summary: approval.summary,
            expires_at: approval.expires_at,
        })
    }

    fn pending_question(&self, owner: &str, run_id: &str) -> bool {
        self.streams.pending_question(owner, run_id).ok().flatten().is_some()
    }

    async fn cancel(&self, owner: &str, run_id: &str, key: &str) -> McpResult<()> {
        self.streams.cancel(owner, run_id, key).await?;
        Ok(())
    }
}
