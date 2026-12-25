//! Loopback Streamable HTTP MCP server (`127.0.0.1:<port>/mcp`) and host controller.
//!
//! 1:1 port of `main/services/aiden-mcp-server.ts` and `docs/aiden-mcp-server.md`.

use std::convert::Infallible;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use std::collections::HashSet;

use async_trait::async_trait;
use http::{Method, Request, Response, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::tools::{AidenMcpAccessLevel, AidenMcpApp, AidenMcpToolRunner};

pub const AIDEN_MCP_PATH: &str = "/mcp";
pub const AIDEN_MCP_BODY_LIMIT: usize = 1024 * 1024;
pub const AIDEN_MCP_PRODUCTION_PORT: u16 = 49_400;
pub const AIDEN_MCP_DEVELOPMENT_PORT: u16 = 50_400;
pub const AIDEN_MCP_MAX_APPS: usize = 16;
const DEFAULT_PORT_ATTEMPTS: u16 = 8;
const MAX_CONNECTIONS: usize = 16;

/// Why the MCP server failed to start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AidenMcpServerProblem {
    PortInUse,
    StartFailed,
}

/// Public status of Aiden's local MCP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AidenMcpServerStatus {
    pub supported: bool,
    pub enabled: bool,
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<AidenMcpServerProblem>,
}

/// Persisted MCP server settings (enabled + pinned port).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AidenMcpServerSettings {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

/// `AidenRemoteAgentAppProjection`: one outside app (revoked ones included) as the main process
/// lists it. Credentials never leave the registry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AidenMcpAppProjection {
    pub id: String,
    pub name: String,
    pub access: AidenMcpAccessLevel,
    pub created_at: i64,
    pub last_seen_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<i64>,
}

/// Credential + projection returned once when an app is issued.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssuedAidenMcpApp {
    pub credential: String,
    pub app: AidenMcpAppProjection,
}

/// `AidenRemoteAuthenticatedDevice` as `/mcp` reads it.
#[derive(Debug, Clone)]
pub struct AuthenticatedMcpDevice {
    pub id: String,
    pub name: String,
    /// Must be `"agent"` to authenticate on `/mcp`; phones/Macs are refused with 401.
    pub device_type: String,
    pub revoked: bool,
    pub capabilities: HashSet<String>,
}

/// The Remote state registry's MCP half (`AidenMcpHostDependencies.state` + `revokeDevice`).
#[async_trait]
pub trait AidenMcpStateStore: Send + Sync {
    async fn mcp_server_settings(&self) -> Result<AidenMcpServerSettings, String>;
    async fn set_mcp_server_enabled(&self, enabled: bool) -> Result<(), String>;
    async fn commit_mcp_server_port(&self, port: u16) -> Result<(), String>;
    async fn issue_agent_app(&self, name: &str, access: AidenMcpAccessLevel) -> Result<IssuedAidenMcpApp, String>;
    /// Outside apps, revoked ones included.
    async fn list_agent_apps(&self) -> Result<Vec<AidenMcpAppProjection>, String>;
    async fn authenticate(&self, token: &str) -> Option<AuthenticatedMcpDevice>;
    /// The Remote runtime's revocation, which fences the credential and ends its streams.
    async fn revoke_device(&self, device_id: &str) -> Result<bool, String>;
}

/// The runtime revocation `RegistryMcpStateStore` runs (`revokeAidenRemoteRuntimeDevice`).
pub type RevokeDevice = Arc<dyn Fn(String) -> crate::tools::BoxFuture<'static, Result<bool, String>> + Send + Sync>;

/// [`AidenMcpStateStore`] over the Remote state registry: settings and app records live in
/// Aiden's Remote state file (`aiden-remote-state.json`, owner-only), credentials only as salted
/// digests.
pub struct RegistryMcpStateStore {
    pub registry: Arc<aiden_remote_host::state::StateRegistry>,
    pub revoke: RevokeDevice,
}

impl RegistryMcpStateStore {
    /// A store whose revocation is the registry's own (no streams or chats to stop).
    pub fn registry_only(registry: Arc<aiden_remote_host::state::StateRegistry>) -> Self {
        let revoking = Arc::clone(&registry);
        Self {
            registry,
            revoke: Arc::new(move |device_id: String| {
                let registry = Arc::clone(&revoking);
                Box::pin(async move { registry.revoke_device(&device_id).await.map_err(|e| e.to_string()) })
            }),
        }
    }
}

fn access_from(access: aiden_remote_host::state::AgentAccess) -> AidenMcpAccessLevel {
    match access {
        aiden_remote_host::state::AgentAccess::Read => AidenMcpAccessLevel::Read,
        aiden_remote_host::state::AgentAccess::Supervised => AidenMcpAccessLevel::Supervised,
    }
}

fn project_app(app: aiden_remote_host::state::AgentAppProjection) -> AidenMcpAppProjection {
    AidenMcpAppProjection {
        id: app.id,
        name: app.name,
        access: access_from(app.access),
        created_at: app.created_at,
        last_seen_at: app.last_seen_at,
        revoked_at: app.revoked_at,
    }
}

#[async_trait]
impl AidenMcpStateStore for RegistryMcpStateStore {
    async fn mcp_server_settings(&self) -> Result<AidenMcpServerSettings, String> {
        let settings = self.registry.mcp_server_settings().await.map_err(|e| e.to_string())?;
        Ok(AidenMcpServerSettings {
            enabled: settings.enabled,
            port: settings.port.and_then(|p| u16::try_from(p).ok()),
        })
    }

    async fn set_mcp_server_enabled(&self, enabled: bool) -> Result<(), String> {
        self.registry.set_mcp_server_enabled(enabled).await.map_err(|e| e.to_string())
    }

    async fn commit_mcp_server_port(&self, port: u16) -> Result<(), String> {
        self.registry.commit_mcp_server_port(i64::from(port)).await.map_err(|e| e.to_string())
    }

    async fn issue_agent_app(&self, name: &str, access: AidenMcpAccessLevel) -> Result<IssuedAidenMcpApp, String> {
        let access = match access {
            AidenMcpAccessLevel::Read => aiden_remote_host::state::AgentAccess::Read,
            AidenMcpAccessLevel::Supervised => aiden_remote_host::state::AgentAccess::Supervised,
        };
        let (credential, app) = self.registry.issue_agent_app(name, access).await.map_err(|e| e.to_string())?;
        Ok(IssuedAidenMcpApp { credential, app: project_app(app) })
    }

    async fn list_agent_apps(&self) -> Result<Vec<AidenMcpAppProjection>, String> {
        Ok(self.registry.list_agent_apps().await.map_err(|e| e.to_string())?.into_iter().map(project_app).collect())
    }

    async fn authenticate(&self, token: &str) -> Option<AuthenticatedMcpDevice> {
        let device = self.registry.authenticate(token).await.ok().flatten()?;
        Some(AuthenticatedMcpDevice {
            id: device.id,
            name: device.name,
            device_type: device.device_type.as_str().to_owned(),
            revoked: device.revoked,
            capabilities: device.capabilities.iter().map(|c| c.as_str().to_owned()).collect(),
        })
    }

    async fn revoke_device(&self, device_id: &str) -> Result<bool, String> {
        (self.revoke)(device_id.to_owned()).await
    }
}

/// Ports to try in order: saved port alone, or default port + next 7 neighbours.
pub fn aiden_mcp_port_candidates(saved_port: Option<u16>, default_port: u16) -> Vec<u16> {
    if let Some(p) = saved_port {
        return vec![p];
    }
    (0..DEFAULT_PORT_ATTEMPTS).map(|i| default_port.saturating_add(i)).collect()
}

fn allowed_host(host: Option<&str>, port: u16) -> bool {
    let Some(h) = host else {
        return false;
    };
    let lower = h.to_ascii_lowercase();
    lower == format!("127.0.0.1:{port}") || lower == format!("localhost:{port}")
}

fn allowed_origin(origin: Option<&str>, port: u16) -> bool {
    let Some(o) = origin else {
        return true;
    };
    let lower = o.to_ascii_lowercase();
    lower == format!("http://127.0.0.1:{port}") || lower == format!("http://localhost:{port}")
}

fn extract_bearer(header_val: Option<&str>) -> Option<&str> {
    let token = header_val?.strip_prefix("Bearer ")?;
    let valid = token.len() == 43 && token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    valid.then_some(token)
}

struct RunningServer {
    port: u16,
    shutdown: CancellationToken,
    task: tokio::task::JoinHandle<()>,
    _registration: aiden_remote_server::loopback_ports::PortRegistration,
}

/// `AidenMcpHostDependencies`.
pub struct AidenMcpHostOptions {
    pub state: Arc<dyn AidenMcpStateStore>,
    pub tools: Arc<AidenMcpToolRunner>,
    /// `hostPlatformCapabilities().mcpServer`.
    pub supported: bool,
    /// The first port tried when none is saved yet.
    pub default_port: u16,
    pub app_version: String,
    /// Category-only events (`started`, `stopped`, `start-failed`, `request-failed`); never a
    /// credential, path, chat text or app name.
    pub log: Option<HostLog>,
    /// `reportAnalyticsEvent` (defaults to the process-wide reporter).
    pub analytics: Option<crate::tools::AnalyticsReport>,
}

/// The host's category-only log sink: an event name and an optional category.
pub type HostLog = Arc<dyn Fn(&str, Option<&str>) + Send + Sync>;

/// `AidenMcpHost`: the main-process controls for the MCP server: on and off, and connecting,
/// listing and disconnecting outside apps. It is off until the person turns it on, and it never
/// starts on a host without the `mcpServer` capability.
pub struct AidenMcpHost {
    state: Arc<dyn AidenMcpStateStore>,
    tools: Arc<AidenMcpToolRunner>,
    supported: bool,
    default_port: u16,
    app_version: String,
    log: HostLog,
    analytics: crate::tools::AnalyticsReport,
    runtime: Mutex<HostRuntime>,
    transition: Mutex<()>,
}

struct HostRuntime {
    running: Option<RunningServer>,
    problem: Option<AidenMcpServerProblem>,
}

const UNSUPPORTED: &str = "This computer cannot run Aiden's MCP server.";

impl AidenMcpHost {
    pub fn new(options: AidenMcpHostOptions) -> Self {
        Self {
            state: options.state,
            tools: options.tools,
            supported: options.supported,
            default_port: options.default_port,
            app_version: options.app_version,
            log: options.log.unwrap_or_else(|| Arc::new(|_: &str, _: Option<&str>| {})),
            analytics: options.analytics.unwrap_or_else(crate::tools::global_analytics_report),
            runtime: Mutex::new(HostRuntime { running: None, problem: None }),
            transition: Mutex::new(()),
        }
    }

    /// `status()`.
    pub async fn status(&self) -> AidenMcpServerStatus {
        let settings = self.state.mcp_server_settings().await.unwrap_or_default();
        let rt = self.runtime.lock().await;
        let running_port = rt.running.as_ref().map(|r| r.port);
        let port = running_port.or(settings.port);
        AidenMcpServerStatus {
            supported: self.supported,
            enabled: self.supported && settings.enabled,
            running: running_port.is_some(),
            port,
            url: port.map(|p| format!("http://127.0.0.1:{p}{AIDEN_MCP_PATH}")),
            problem: rt.problem,
        }
    }

    /// `initialize()`: starts the listener if the person turned it on. Run at launch.
    pub async fn initialize(&self) -> AidenMcpServerStatus {
        let _lock = self.transition.lock().await;
        self.reconcile().await;
        self.status().await
    }

    /// `setEnabled(enabled)`: saves the choice and opens or closes the listener. Calling it with
    /// `true` while on but not running (`port_in_use`, `start_failed`) tries again.
    pub async fn set_enabled(&self, enabled: bool) -> Result<AidenMcpServerStatus, String> {
        let _lock = self.transition.lock().await;
        if enabled && !self.supported {
            return Err(UNSUPPORTED.to_owned());
        }
        self.state.set_mcp_server_enabled(enabled).await?;
        self.reconcile().await;
        Ok(self.status().await)
    }

    /// `issueApp({ name, access })`: the credential is returned once; only its digest is kept.
    pub async fn issue_app(&self, name: &str, access: AidenMcpAccessLevel) -> Result<IssuedAidenMcpApp, String> {
        if !self.supported {
            return Err(UNSUPPORTED.to_owned());
        }
        let issued = self.state.issue_agent_app(name, access).await?;
        // Only the access level: never the app's name, its id or the credential.
        (self.analytics)("mcp_app_connected", serde_json::json!({ "access": issued.app.access.as_str() }));
        Ok(issued)
    }

    /// `listApps()`: outside apps, revoked ones included.
    pub async fn list_apps(&self) -> Result<Vec<AidenMcpAppProjection>, String> {
        self.state.list_agent_apps().await
    }

    /// `revokeApp(appId)`: its token stops working, and its waits and run streams end. Only an
    /// outside app can be disconnected here, never a phone or a Mac.
    pub async fn revoke_app(&self, app_id: &str) -> Result<bool, String> {
        let apps = self.state.list_agent_apps().await?;
        if !apps.iter().any(|a| a.id == app_id) {
            return Ok(false);
        }
        let revoked = self.state.revoke_device(app_id).await?;
        self.tools.revoke_app(app_id).await;
        Ok(revoked)
    }

    /// `stop()`: closes the listener and every open connection (app quit).
    pub async fn stop(&self) {
        let _lock = self.transition.lock().await;
        self.close().await;
    }

    async fn close(&self) {
        let server = self.runtime.lock().await.running.take();
        if let Some(server) = server {
            server.shutdown.cancel();
            drop(server.task.await);
            (self.log)("stopped", None);
        }
    }

    async fn reconcile(&self) {
        let settings = self.state.mcp_server_settings().await.unwrap_or_default();
        if !settings.enabled || !self.supported {
            self.runtime.lock().await.problem = None;
            self.close().await;
            return;
        }
        if self.runtime.lock().await.running.is_some() {
            return;
        }
        // A saved port that is busy is an error rather than a silent move, because every
        // connected app has that URL saved; with no saved port, port 0 lets the system choose.
        let mut candidates = aiden_mcp_port_candidates(settings.port, self.default_port);
        if settings.port.is_none() {
            candidates.push(0);
        }
        let mut bound = None;
        let mut failure = AidenMcpServerProblem::PortInUse;
        for port in candidates {
            let address = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
            match aiden_core::spawn_lock::bind_nonblocking(address).and_then(TcpListener::from_std) {
                Ok(listener) => {
                    bound = Some(listener);
                    break;
                }
                Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => {}
                Err(_) => {
                    failure = AidenMcpServerProblem::StartFailed;
                    break;
                }
            }
        }
        if bound.is_some() {
            failure = AidenMcpServerProblem::StartFailed;
        }
        let Some((listener, port)) = bound.and_then(|l| l.local_addr().ok().map(|a| (l, a.port()))) else {
            self.runtime.lock().await.problem = Some(failure);
            (self.log)(
                "start-failed",
                Some(if failure == AidenMcpServerProblem::PortInUse { "port_in_use" } else { "start_failed" }),
            );
            return;
        };
        let shutdown = CancellationToken::new();
        let task = spawn_accept_loop(
            listener,
            port,
            shutdown.clone(),
            Arc::clone(&self.state),
            Arc::clone(&self.tools),
            self.app_version.clone(),
            Arc::clone(&self.log),
        );
        let registration = aiden_remote_server::loopback_ports::register_listening_port(port);
        {
            let mut rt = self.runtime.lock().await;
            rt.problem = None;
            rt.running = Some(RunningServer { port, shutdown, task, _registration: registration });
        }
        (self.log)("started", None);
        if settings.port != Some(port) {
            drop(self.state.commit_mcp_server_port(port).await);
        }
    }
}

fn spawn_accept_loop(
    listener: TcpListener,
    port: u16,
    shutdown: CancellationToken,
    state: Arc<dyn AidenMcpStateStore>,
    tools: Arc<AidenMcpToolRunner>,
    app_version: String,
    log: HostLog,
) -> tokio::task::JoinHandle<()> {
    let active = Arc::new(AtomicUsize::new(0));
    tokio::spawn(async move {
        let mut connections = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                () = shutdown.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((stream, _peer)) = accepted else { continue };
                    if active.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
                        drop(stream);
                        continue;
                    }
                    active.fetch_add(1, Ordering::SeqCst);
                    let active = Arc::clone(&active);
                    let state = Arc::clone(&state);
                    let tools = Arc::clone(&tools);
                    let app_version = app_version.clone();
                    let log = Arc::clone(&log);
                    let closing = shutdown.child_token();
                    let request_parent = closing.clone();
                    connections.spawn(async move {
                        let svc = service_fn(move |req: Request<Incoming>| {
                            let state = Arc::clone(&state);
                            let tools = Arc::clone(&tools);
                            let app_version = app_version.clone();
                            let log = Arc::clone(&log);
                            // A long wait ends as soon as the app hangs up (the future is dropped)
                            // or the server closes.
                            let cancel = request_parent.child_token();
                            async move {
                                let guard = cancel.clone().drop_guard();
                                let response = handle_http(req, port, &state, &tools, &app_version, cancel).await;
                                drop(guard);
                                if response.status() == StatusCode::INTERNAL_SERVER_ERROR {
                                    log("request-failed", None);
                                }
                                Ok::<_, Infallible>(response)
                            }
                        });
                        let connection = http1::Builder::new().serve_connection(TokioIo::new(stream), svc);
                        tokio::pin!(connection);
                        tokio::select! {
                            _ = connection.as_mut() => {}
                            () = closing.cancelled() => {}
                        }
                        active.fetch_sub(1, Ordering::SeqCst);
                    });
                }
                Some(_) = connections.join_next(), if !connections.is_empty() => {}
            }
        }
        // Turning the server off closes every open connection too.
        connections.abort_all();
        while connections.join_next().await.is_some() {}
    })
}

/// MCP protocol revisions the server speaks (`SUPPORTED_PROTOCOL_VERSIONS`, newest first).
const SUPPORTED_PROTOCOL_VERSIONS: [&str; 4] = ["2025-06-18", "2025-03-26", "2024-11-05", "2024-10-07"];

async fn handle_http(
    req: Request<Incoming>,
    port: u16,
    state: &Arc<dyn AidenMcpStateStore>,
    tools: &Arc<AidenMcpToolRunner>,
    app_version: &str,
    cancel: CancellationToken,
) -> Response<Full<Bytes>> {
    let host = req.headers().get(header::HOST).and_then(|v| v.to_str().ok());
    let origin = req.headers().get(header::ORIGIN).and_then(|v| v.to_str().ok());
    if !allowed_host(host, port) || !allowed_origin(origin, port) {
        // A DNS-rebinding page arrives with a foreign Host or Origin.
        return text_response(StatusCode::FORBIDDEN, "Forbidden");
    }
    if req.uri().path() != AIDEN_MCP_PATH || req.uri().query().is_some() {
        return empty_response(StatusCode::NOT_FOUND);
    }
    if req.method() != Method::POST {
        // Stateless: no standalone event stream and no sessions to delete.
        return Response::builder()
            .status(StatusCode::METHOD_NOT_ALLOWED)
            .header(header::ALLOW, "POST")
            .body(Full::new(Bytes::new()))
            .unwrap_or_else(|_| empty_response(StatusCode::METHOD_NOT_ALLOWED));
    }

    let auth_header = req.headers().get(header::AUTHORIZATION).and_then(|v| v.to_str().ok());
    let app = match extract_bearer(auth_header) {
        Some(token) => match state.authenticate(token).await {
            // A phone's or Mac's credential reads exactly like an unknown one here.
            Some(dev) if dev.device_type == "agent" && !dev.revoked => {
                Some(AidenMcpApp { id: dev.id, name: dev.name, capabilities: dev.capabilities })
            }
            _ => None,
        },
        None => None,
    };
    let Some(app) = app else {
        return Response::builder()
            .status(StatusCode::UNAUTHORIZED)
            .header(header::WWW_AUTHENTICATE, "Bearer realm=\"aiden\"")
            .body(Full::new(Bytes::new()))
            .unwrap_or_else(|_| empty_response(StatusCode::UNAUTHORIZED));
    };

    let declared_too_large = req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<usize>().ok())
        .is_some_and(|len| len > AIDEN_MCP_BODY_LIMIT);
    let accept = req.headers().get(header::ACCEPT).and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
    let content_type =
        req.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();

    let mut body = req.into_body();
    if declared_too_large {
        drain_body_bounded(&mut body).await;
        return empty_response(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let mut buf = Vec::new();
    while let Some(frame_res) = body.frame().await {
        let Ok(frame) = frame_res else {
            return json_rpc_error(StatusCode::BAD_REQUEST, Value::Null, -32700, "Parse error");
        };
        if let Some(data) = frame.data_ref() {
            if buf.len().saturating_add(data.len()) > AIDEN_MCP_BODY_LIMIT {
                // Drain what the app is still uploading so the 413 reaches it.
                drain_body_bounded(&mut body).await;
                return empty_response(StatusCode::PAYLOAD_TOO_LARGE);
            }
            buf.extend_from_slice(data);
        }
    }
    let Ok(payload) = serde_json::from_slice::<Value>(&buf) else {
        return json_rpc_error(StatusCode::BAD_REQUEST, Value::Null, -32700, "Parse error");
    };

    // `StreamableHTTPServerTransport`'s request checks.
    if !(accept.contains("application/json") && accept.contains("text/event-stream")) {
        return json_rpc_error(
            StatusCode::NOT_ACCEPTABLE,
            Value::Null,
            -32000,
            "Not Acceptable: Client must accept both application/json and text/event-stream",
        );
    }
    if !content_type.contains("application/json") {
        return json_rpc_error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Value::Null,
            -32000,
            "Unsupported Media Type: Content-Type must be application/json",
        );
    }

    let messages: Vec<Value> = match payload {
        Value::Array(items) if !items.is_empty() => items,
        Value::Object(_) => vec![payload],
        _ => return json_rpc_error(StatusCode::BAD_REQUEST, Value::Null, -32600, "Invalid Request"),
    };
    let mut replies = Vec::new();
    for message in &messages {
        if let Some(reply) = handle_message(message, &app, tools, app_version, cancel.clone()).await {
            replies.push(reply);
        }
    }
    if replies.is_empty() {
        // Only notifications or responses: accepted, nothing to answer.
        return empty_response(StatusCode::ACCEPTED);
    }
    let body = if messages.len() == 1 && replies.len() == 1 { replies.remove(0) } else { Value::Array(replies) };
    json_response(StatusCode::OK, body)
}

/// One JSON-RPC message; `None` for a notification.
async fn handle_message(
    message: &Value,
    app: &AidenMcpApp,
    tools: &Arc<AidenMcpToolRunner>,
    app_version: &str,
    cancel: CancellationToken,
) -> Option<Value> {
    let obj = message.as_object()?;
    let id = obj.get("id").cloned();
    let method = obj.get("method").and_then(Value::as_str);
    let (Some(id), Some(method)) = (id, method) else {
        // A notification or a response to us: nothing to answer.
        return None;
    };
    let params = obj.get("params").cloned().unwrap_or_else(|| json!({}));
    let result = match method {
        "initialize" => {
            let requested = params.get("protocolVersion").and_then(Value::as_str);
            let version =
                requested.filter(|v| SUPPORTED_PROTOCOL_VERSIONS.contains(v)).unwrap_or(SUPPORTED_PROTOCOL_VERSIONS[0]);
            json!({
                "protocolVersion": version,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "aiden", "version": app_version },
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({ "tools": tools.list_tools(app) }),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(rpc_error(id, -32602, "Invalid params"));
            };
            let args = params.get("arguments").cloned().unwrap_or(Value::Null);
            let result = tools.call_tool(app, name, &args, cancel).await;
            serde_json::to_value(result).unwrap_or(Value::Null)
        }
        _ => return Some(rpc_error(id, -32601, "Method not found")),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

fn rpc_error(id: Value, code: i32, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

async fn drain_body_bounded(body: &mut Incoming) {
    let _res = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(Ok(_)) = body.frame().await {}
    })
    .await;
}

fn empty_response(status: StatusCode) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .body(Full::new(Bytes::new()))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())))
}

fn text_response(status: StatusCode, body: &'static str) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(Full::new(Bytes::from_static(body.as_bytes())))
        .unwrap_or_else(|_| empty_response(status))
}

fn json_response(status: StatusCode, body: Value) -> Response<Full<Bytes>> {
    let bytes = serde_json::to_vec(&body).unwrap_or_default();
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(bytes)))
        .unwrap_or_else(|_| empty_response(status))
}

fn json_rpc_error(status: StatusCode, id: Value, code: i32, message: &str) -> Response<Full<Bytes>> {
    json_response(
        status,
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message }
        }),
    )
}
