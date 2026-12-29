//! MCP Apps host (`main/services/mcp-apps-core.ts`): present an app after the tool call that
//! declared it, answer the app's own requests to its server, and hand its model context to the
//! next turn.
//!
//! App content is untrusted. An app reaches only the server that sent it, a tool call runs only
//! under Aiden's approval policy, and what the app tells the model travels as escaped data in the
//! turn note, never in the system prompt.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_core::{Clock, utf16_prefix};
use aiden_mcp::apps::MCP_APPS_EXTENSION_ID;
use aiden_mcp::apps::document::register_mcp_app_document;
use aiden_mcp::apps::ledger::{McpAppCallCapture, mcp_app_capture_token, take_mcp_app_call};
use aiden_mcp::apps::store::{McpAppAddInput, McpAppStore, ResolvedMcpAppDocument};
use aiden_mcp::exposure::McpExposure;
use aiden_mcp::server::McpServer;
use aiden_shared::mcp_apps::{
    McpAppCsp, McpAppResource, McpAppToolInfo, McpAppViewV1, ModelContextUpdate, fits_mcp_app_data, limits,
    mcp_app_bot_chat_id, mcp_app_bot_generation_id, mcp_app_tool_callable_by_app, normalize_mcp_app_model_context,
    normalize_mcp_app_tool_result, parse_mcp_app_resource,
};
use serde_json::{Map, Value, json};

use aiden_extensions::mcp_apps_policy::{
    McpAppApprovalQueue, McpAppToolVerdict, McpAppToolVerdictInput, TurnNoteAppContext, mcp_app_tool_verdict,
    mcp_apps_turn_note,
};
pub use aiden_extensions::mcp_apps_policy::{
    McpAppBotFacts, McpAppBotRuled, McpAppHookVerdict, McpAppToolApproval, McpAppToolCallOutcome, McpAppToolFacts,
};

use crate::mcp::McpAppServer;
use crate::service::PublicToolCallIdFn;

const RESOURCE_READ_TIMEOUT: Duration = Duration::from_secs(15);
const APP_REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
/// What an app gets back from one of its own `tools/call` or `resources/read` requests.
const APP_RESPONSE_CHARS: usize = 1024 * 1024;
const TIMED_OUT: &str = "The operation was aborted due to timeout";
const SERVER_GONE: &str = "This app's server is no longer set up in Aiden.";

/// One developer-log line: an event name and its details.
pub type McpAppsLog = Arc<dyn Fn(&str, Value) + Send + Sync>;

/// A boxed future of the app host's ports.
pub type McpAppFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

fn head(text: &str) -> &str {
    utf16_prefix(text, 64)
}

/// Audit trail (spec): which origins an app may reach, and what Aiden withheld.
fn log_present(log: &McpAppsLog, server_name: &str, tool_name: &str, resource: &McpAppResource) {
    let listed = |entries: &[String]| if entries.is_empty() { "none".to_owned() } else { entries.join(" ") };
    log(
        "present",
        json!({
            "server": head(server_name),
            "tool": head(tool_name),
            "connectDomains": listed(&resource.csp.connect_domains),
            "resourceDomains": listed(&resource.csp.resource_domains),
            "withheldPermissions": listed(&resource.denied_permissions),
            "withheldDomains": resource.ignored_domains.len(),
        }),
    );
}

/// What the app is handed: the arguments and the spec's result fields, each within the cap.
fn app_tool_data(capture: &McpAppCallCapture) -> (Map<String, Value>, Map<String, Value>) {
    let fits = |value: &Map<String, Value>| fits_mcp_app_data(&Value::Object(value.clone()), limits::TOOL_DATA_BYTES);
    let input = if fits(&capture.args) { capture.args.clone() } else { Map::new() };
    let mut result = normalize_mcp_app_tool_result(&capture.result);
    if !fits(&result) {
        let failed = result.get("isError") == Some(&Value::Bool(true));
        result = Map::new();
        let text = "The tool's result was too large to hand to this app.";
        result.insert("content".to_owned(), json!([{ "type": "text", "text": text }]));
        if failed {
            result.insert("isError".to_owned(), Value::Bool(true));
        }
    }
    (input, result)
}

/// Where one app goes.
struct AppPlace {
    chat_id: String,
    generation_id: String,
    tool_call_id: String,
    /// Taken while nobody watched: kept without its document until the person opens it.
    unattended: bool,
}

/// `McpAppsPresenterDeps`: stores the apps finished tool calls declare, then tells the chat.
#[derive(Clone)]
pub struct McpAppsPresenter {
    /// The chats' stored apps.
    pub store: Arc<McpAppStore>,
    /// The chat whose list of apps changed.
    pub notify_changed: Arc<dyn Fn(&str) + Send + Sync>,
    /// The developer log.
    pub log: McpAppsLog,
    /// The wall clock.
    pub clock: Arc<dyn Clock>,
}

impl McpAppsPresenter {
    /// `presentMcpApp`: reads, checks and stores one app. It never fails the tool call: what goes
    /// wrong is only logged.
    async fn present(&self, place: AppPlace, capture: McpAppCallCapture) {
        let (server, tool) = (capture.server_name.clone(), capture.tool.name.clone());
        if let Err(reason) = self.store_app(place, capture).await {
            let reason = utf16_prefix(&reason, 200);
            (self.log)("present-failed", json!({ "server": head(&server), "tool": head(&tool), "reason": reason }));
        }
    }

    async fn store_app(&self, place: AppPlace, capture: McpAppCallCapture) -> Result<(), String> {
        let (tool_input, tool_result) = app_tool_data(&capture);
        let mut resource = None;
        if place.unattended {
            let detail = json!({ "server": head(&capture.server_name), "tool": head(&capture.tool.name) });
            (self.log)("present-deferred", detail);
        } else {
            let read = tokio::time::timeout(RESOURCE_READ_TIMEOUT, (capture.read_resource)()).await;
            let read = read.map_err(|_| TIMED_OUT.to_owned())??;
            let read = parse_mcp_app_resource(&read, &capture.resource_uri)?;
            log_present(&self.log, &capture.server_name, &capture.tool.name, &read);
            resource = Some(read);
        }
        let (html, csp, prefers_border) = match resource {
            Some(resource) => (Some(resource.html), resource.csp, resource.prefers_border),
            None => (None, McpAppCsp::default(), None),
        };
        let input = McpAppAddInput {
            generation_id: place.generation_id,
            tool_call_id: place.tool_call_id,
            server_id: capture.server_id,
            server_name: capture.server_name,
            resource_uri: capture.resource_uri,
            tool: capture.tool,
            tool_input,
            tool_result,
            csp,
            prefers_border,
            html,
            unattended: place.unattended,
        };
        self.store.add(&place.chat_id, input)?;
        (self.notify_changed)(&place.chat_id);
        Ok(())
    }

    /// `createMcpAppsGenerationExtension`: one attended turn's extension. The tool result the model
    /// reads is never changed, and an app is stored in the background, so the reply never waits on
    /// its server.
    pub fn turn_extension(&self, turn: McpAppsTurn) -> Arc<dyn aiden_agent_runtime::RuntimeExtension> {
        Arc::new(TurnExtension { presenter: self.clone(), turn })
    }

    /// `presentBotMcpApp`: a Bot's tool call finished; the app its result names goes in the Bot's
    /// conversation, under a generation id that says when and in what order it was taken, since a
    /// Bot's call ids are the provider's own. Only a turn the person started at this desk
    /// (`attended`) reads the document now; any other app waits for Open app.
    pub async fn present_for_bot(&self, bot_id: &str, call_id: &str, details: Option<&Value>, attended: bool) {
        /// Captures taken in this process, so two in the same millisecond never share an id.
        static TAKEN: AtomicU64 = AtomicU64::new(0);
        let capture = mcp_app_capture_token(details).and_then(|token| take_mcp_app_call(&token));
        let Some(capture) = capture.filter(|_| !call_id.is_empty()) else { return };
        let sequence = TAKEN.fetch_add(1, Ordering::Relaxed) + 1;
        let now = u64::try_from(self.clock.now_ms()).unwrap_or(0);
        let place = AppPlace {
            chat_id: mcp_app_bot_chat_id(bot_id),
            generation_id: mcp_app_bot_generation_id(now, sequence),
            tool_call_id: call_id.to_owned(),
            unattended: !attended,
        };
        self.present(place, capture).await;
    }
}

/// One attended turn in a chat.
pub struct McpAppsTurn {
    /// The chat.
    pub chat_id: String,
    /// The turn (its stream id).
    pub generation_id: String,
    /// The transcript's id of one of the model's tool calls.
    pub public_tool_call_id: PublicToolCallIdFn,
    /// `mcpAppsTurnNoteForChat`: what the chat's apps tell the model with the person's message.
    pub turn_note: Arc<dyn Fn() -> McpAppFuture<'static, Option<String>> + Send + Sync>,
}

struct TurnExtension {
    presenter: McpAppsPresenter,
    turn: McpAppsTurn,
}

#[async_trait::async_trait]
impl aiden_agent_runtime::RuntimeExtension for TurnExtension {
    fn id(&self) -> &str {
        MCP_APPS_EXTENSION_ID
    }

    async fn turn_note(&self) -> Option<String> {
        (self.turn.turn_note)().await
    }

    async fn after_tool_call(
        &self,
        call: aiden_agent_core::AfterToolCallContext<'_>,
    ) -> Result<Option<aiden_agent_core::AfterToolCallResult>, aiden_agent_core::AgentError> {
        // Only the capture this call's own result names: never another chat's.
        let details = call.result.details.as_ref().map(Value::from);
        let Some(capture) = mcp_app_capture_token(details.as_ref()).and_then(|token| take_mcp_app_call(&token)) else {
            return Ok(None);
        };
        let Some(tool_call_id) = (self.turn.public_tool_call_id)(&call.tool_call.id) else {
            return Ok(None);
        };
        let place = AppPlace {
            chat_id: self.turn.chat_id.clone(),
            generation_id: self.turn.generation_id.clone(),
            tool_call_id,
            unattended: false,
        };
        let presenter = self.presenter.clone();
        tokio::spawn(async move { presenter.present(place, capture).await });
        Ok(None)
    }
}

/// `mcpAppsTurnNote`: the context updates the model has not seen, from apps whose server may still
/// reach the chat.
pub fn mcp_apps_note(store: &McpAppStore, chat_id: &str, admitted: impl Fn(&str) -> bool) -> Option<String> {
    let updates = store.take_model_context_updates(chat_id, admitted);
    let told = |update: aiden_mcp::apps::store::McpAppContextUpdate| TurnNoteAppContext {
        server_name: update.server_name,
        title: update.title,
        text: update.text,
    };
    mcp_apps_turn_note(&updates.into_iter().map(told).collect::<Vec<_>>())
}

/// Whether a server may still show apps at all: enabled and not hidden from chat.
pub fn mcp_app_server_is_live(server: &McpServer) -> bool {
    server.enabled && server.exposure != McpExposure::Hidden
}

// ---------------------------------------------------------------------------
// The app's own requests

/// `McpAppServerPortLike`: what one app request reaches on its own server.
#[async_trait::async_trait]
pub trait McpAppServerPort: Send + Sync {
    /// The tool as the server lists it now.
    fn tool(&self, name: &str) -> Option<aiden_json::Value>;
    /// The tool's name as the model sees it: what hooks and approval rules match.
    fn agent_tool_name(&self, name: &str) -> String;
    /// `tools/call`.
    async fn call(&self, name: &str, arguments: aiden_json::Value) -> Result<aiden_json::Value, String>;
    /// `resources/read`.
    async fn read(&self, uri: &str) -> Result<aiden_json::Value, String>;
}

#[async_trait::async_trait]
impl McpAppServerPort for McpAppServer {
    fn tool(&self, name: &str) -> Option<aiden_json::Value> {
        McpAppServer::tool(self, name).cloned()
    }

    fn agent_tool_name(&self, name: &str) -> String {
        McpAppServer::agent_tool_name(self, name)
    }

    async fn call(&self, name: &str, arguments: aiden_json::Value) -> Result<aiden_json::Value, String> {
        McpAppServer::call(self, name, arguments).await
    }

    async fn read(&self, uri: &str) -> Result<aiden_json::Value, String> {
        McpAppServer::read(self, uri).await
    }
}

/// One app tool call Aiden's approval policy is asked about.
#[derive(Debug, Clone)]
pub struct McpAppToolCall {
    /// The chat, or the Bot's conversation.
    pub chat_id: String,
    /// The app's server.
    pub server_id: String,
    /// The server's own tool name.
    pub remote_name: String,
    /// The tool's name as the model sees it.
    pub agent_tool_name: String,
    /// The tool as the server lists it now.
    pub tool: aiden_json::Value,
    /// The call's arguments.
    pub args: aiden_json::Value,
}

/// `McpAppRequestDeps`: the app's chats, connectors and approval policy.
#[async_trait::async_trait]
pub trait McpAppRequestHost: Send + Sync {
    /// The configured servers.
    fn servers(&self) -> Vec<McpServer>;
    /// Refuses when this chat may not reach the server now: a chat bound to a Bot, a workspace that
    /// switched the connector off, or a Bot's conversation whose Bot may not use the server.
    async fn admit_chat(&self, chat_id: &str, server_id: &str) -> Result<(), String>;
    /// The approval facts for one call; refuses when they can't be read or the call isn't allowed.
    async fn tool_facts(&self, call: &McpAppToolCall) -> Result<McpAppToolFacts, String>;
    /// The app's server, over its live connection.
    async fn connect(&self, server: &McpServer) -> Result<Box<dyn McpAppServerPort>, String>;
}

/// `createMcpAppRequests`: opens apps and answers their own requests.
pub struct McpAppRequests {
    store: Arc<McpAppStore>,
    host: Arc<dyn McpAppRequestHost>,
    log: McpAppsLog,
    clock: Arc<dyn Clock>,
    /// Calls waiting on an approval card, by approval id; a few per app at most.
    approvals: Mutex<McpAppApprovalQueue>,
}

/// A checked `tools/call`, or one the person just approved.
struct AppCall {
    name: String,
    arguments: Map<String, Value>,
    confirmed: bool,
}

async fn within<T>(limit: Duration, run: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    tokio::time::timeout(limit, run).await.unwrap_or_else(|_| Err(TIMED_OUT.to_owned()))
}

fn bounded_response(value: Value) -> Result<Value, String> {
    if fits_mcp_app_data(&value, APP_RESPONSE_CHARS) {
        Ok(value)
    } else {
        Err("The server's answer is too large to hand to the app.".to_owned())
    }
}

/// The tool as the approval card shows it.
fn card_tool(tool: &aiden_json::Value, name: &str) -> McpAppToolInfo {
    let text = |key: &str, limit: usize| {
        tool.get(key).and_then(aiden_json::Value::as_str).map(|text| utf16_prefix(text, limit).to_owned())
    };
    McpAppToolInfo {
        name: name.to_owned(),
        title: text("title", 256),
        description: text("description", 1024),
        input_schema: None,
    }
}

impl McpAppRequests {
    /// Requests over `store` and the app's chats, connectors and policy.
    pub fn new(
        store: Arc<McpAppStore>,
        host: Arc<dyn McpAppRequestHost>,
        log: McpAppsLog,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self { store, host, log, clock, approvals: Mutex::default() }
    }

    fn approvals(&self) -> std::sync::MutexGuard<'_, McpAppApprovalQueue> {
        self.approvals.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn now(&self) -> u64 {
        u64::try_from(self.clock.now_ms()).unwrap_or(0)
    }

    /// The app's server, while it may still reach this chat.
    async fn admitted_server(&self, chat_id: &str, server_id: &str) -> Result<McpServer, String> {
        let server = self.host.servers().into_iter().find(|server| server.id == server_id);
        let server = server.filter(mcp_app_server_is_live).ok_or_else(|| SERVER_GONE.to_owned())?;
        self.host.admit_chat(chat_id, &server.id).await?;
        Ok(server)
    }

    /// The app's document for one load, and what the frame needs to host it. An app taken while
    /// nobody watched has its server asked for the document now, once, and keeps it.
    pub async fn open(&self, chat_id: &str, app_id: &str) -> Result<(String, McpAppViewV1), String> {
        let stored = self.store.get(chat_id, app_id)?;
        let mut record = stored.record;
        let server = self.admitted_server(chat_id, &record.server_id).await?;
        let html = match stored.html {
            Some(html) => html,
            None => {
                let uri = record.resource_uri.clone();
                let read = async { self.host.connect(&server).await?.read(&uri).await };
                let read = Value::from(&within(RESOURCE_READ_TIMEOUT, read).await?);
                let resource = parse_mcp_app_resource(&read, &uri)?;
                log_present(&self.log, &record.server_name, &record.tool.name, &resource);
                let document = ResolvedMcpAppDocument {
                    html: resource.html,
                    csp: resource.csp,
                    prefers_border: resource.prefers_border,
                };
                let (resolved, html) = self.store.resolve_document(chat_id, app_id, document)?;
                record = resolved;
                html
            }
        };
        Ok((register_mcp_app_document(html, record.csp.clone()), record.to_view()))
    }

    /// `tools/call` from the app, to its own server only, under Aiden's approval policy. A call
    /// that must ask returns an approval; only [`Self::confirm_tool`] with its id runs it.
    pub async fn call_tool(
        &self,
        chat_id: &str,
        app_id: &str,
        name: String,
        arguments: Map<String, Value>,
    ) -> Result<McpAppToolCallOutcome, String> {
        self.decide_and_run(chat_id, app_id, AppCall { name, arguments, confirmed: false }).await
    }

    /// The person pressed Run on an approval card: the call it showed runs, after the policy is
    /// read again (a Block added meanwhile still stops it).
    pub async fn confirm_tool(
        &self,
        chat_id: &str,
        app_id: &str,
        approval_id: &str,
    ) -> Result<McpAppToolCallOutcome, String> {
        let waiting = self.approvals().take(chat_id, app_id, approval_id, self.now())?;
        let call = AppCall { name: waiting.name, arguments: waiting.args, confirmed: true };
        self.decide_and_run(chat_id, app_id, call).await
    }

    /// The person declined, or the frame went away: forget the waiting call.
    pub fn dismiss_tool(&self, chat_id: &str, app_id: &str, approval_id: &str) {
        self.approvals().dismiss(chat_id, app_id, approval_id);
    }

    /// Checks, decides and (when allowed) runs one app tool call.
    async fn decide_and_run(
        &self,
        chat_id: &str,
        app_id: &str,
        call: AppCall,
    ) -> Result<McpAppToolCallOutcome, String> {
        let record = self.store.get(chat_id, app_id)?.record;
        let server = self.admitted_server(chat_id, &record.server_id).await?;
        let run = async {
            let port = self.host.connect(&server).await?;
            let AppCall { name, arguments, confirmed } = call;
            let tool = port.tool(&name).ok_or("The app's server does not offer that tool.")?;
            if !mcp_app_tool_callable_by_app(tool.get("_meta").map(Value::from).as_ref()) {
                return Err("That tool is not available to apps.".to_owned());
            }
            if server.hidden_tools.contains(&name) {
                return Err("That tool is turned off in Aiden.".to_owned());
            }
            if !fits_mcp_app_data(&Value::Object(arguments.clone()), limits::TOOL_DATA_BYTES) {
                return Err("The tool call's arguments are too large.".to_owned());
            }
            let call = McpAppToolCall {
                chat_id: chat_id.to_owned(),
                server_id: server.id.clone(),
                agent_tool_name: port.agent_tool_name(&name),
                remote_name: name,
                tool,
                args: aiden_json::Value::from(Value::Object(arguments.clone())),
            };
            let facts = self.host.tool_facts(&call).await?;
            let verdict = mcp_app_tool_verdict(&McpAppToolVerdictInput {
                agent_tool_name: &call.agent_tool_name,
                remote_name: &call.remote_name,
                annotations: call.tool.get("annotations"),
                args: &call.args,
                facts: &facts,
            });
            let (server_name, tool_name) = (head(&record.server_name), head(&call.remote_name));
            let verdict = match verdict {
                McpAppToolVerdict::Block { reason } => {
                    (self.log)("app-tool-refused", json!({ "server": server_name, "tool": tool_name }));
                    return Ok(McpAppToolCallOutcome::Refused { notice: reason });
                }
                McpAppToolVerdict::Ask if !confirmed => {
                    let shown = card_tool(&call.tool, &call.remote_name);
                    let now = self.now();
                    let approval =
                        self.approvals().stage(chat_id, app_id, &record.server_name, shown, arguments, now)?;
                    return Ok(McpAppToolCallOutcome::Approval { approval });
                }
                McpAppToolVerdict::Ask => "ask",
                McpAppToolVerdict::Run => "run",
            };
            (self.log)(
                "app-tool-call",
                json!({ "server": server_name, "tool": tool_name, "verdict": verdict, "confirmed": confirmed }),
            );
            let result = Value::from(&port.call(&call.remote_name, call.args).await?);
            let result = normalize_mcp_app_tool_result(&result);
            bounded_response(Value::Object(result.clone()))?;
            Ok(McpAppToolCallOutcome::Result { result })
        };
        within(APP_REQUEST_TIMEOUT, run).await
    }

    /// `resources/read` from the app, against its own server.
    pub async fn read_resource(&self, chat_id: &str, app_id: &str, uri: &str) -> Result<Value, String> {
        let record = self.store.get(chat_id, app_id)?.record;
        let server = self.admitted_server(chat_id, &record.server_id).await?;
        let read = async { self.host.connect(&server).await?.read(uri).await };
        bounded_response(Value::from(&within(APP_REQUEST_TIMEOUT, read).await?))
    }

    /// `ui/update-model-context`: replaces what this app tells the model on the next turn.
    pub async fn update_model_context(
        &self,
        chat_id: &str,
        app_id: &str,
        params: &Map<String, Value>,
    ) -> Result<(), String> {
        let update = normalize_mcp_app_model_context(params).ok_or_else(|| {
            let limit = limits::MODEL_CONTEXT_BYTES / 1024;
            format!("Model context must be text or structured content within {limit} KiB.")
        })?;
        let record = self.store.get(chat_id, app_id)?.record;
        self.admitted_server(chat_id, &record.server_id).await?;
        let text = match &update {
            ModelContextUpdate::Set(text) => Some(text.as_str()),
            ModelContextUpdate::Clear => None,
        };
        self.store.set_model_context(chat_id, app_id, text)
    }
}

/// The extensions' notes for this turn, and apart from them the one with what MCP apps said, which
/// comes last, after the connectors' own note.
pub(crate) async fn extension_notes(
    extensions: &[Arc<dyn aiden_agent_runtime::RuntimeExtension>],
) -> (Vec<String>, String) {
    let (mut notes, mut apps_note) = (Vec::new(), String::new());
    for extension in extensions {
        let Some(note) = extension.turn_note().await else { continue };
        if extension.id() == MCP_APPS_EXTENSION_ID {
            apps_note = note;
        } else {
            notes.push(note);
        }
    }
    (notes, apps_note)
}
