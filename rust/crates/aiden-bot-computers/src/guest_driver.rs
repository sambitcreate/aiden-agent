//! Guest driver SSH bridge command and MCP-over-stdio session (`main/services/bot-computers/guest-driver.ts`).

use aiden_computer_use::contract::{
    CUA_DRIVER_ALLOWED_TOOLS, CUA_DRIVER_TOOL_SCHEMA, CuaDriverError, CuaDriverToolInfo,
};
use aiden_computer_use::driver::{CuaDriverCallOptions, CuaDriverHostLike, CuaDriverSessionLike};
use aiden_computer_use::session::CuaDriverSession;
use async_trait::async_trait;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio_util::sync::CancellationToken;

use crate::bounded_process::CancelToken;
use crate::guest_driver_install::{
    GuestDriverLocation, GuestDriverToolCaller, guest_driver_bridge_script, guest_driver_permissions_cancel,
    probe_guest_driver_cancel,
};
use crate::ssh::{GuestSshPaths, GuestSshTarget, guest_remote_command, guest_ssh_args};
use crate::types::BotComputerError;

/// Lifetime of one guest driver bridge (6 hours).
pub const GUEST_DRIVER_BRIDGE_LIFETIME_MS: u64 = 6 * 60 * 60_000;

/// One child process speaking MCP on stdio (`GuestDriverBridgeCommand`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestDriverBridgeCommand {
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

/// Build `/usr/bin/ssh ... <bridge script>` (`guestDriverSshBridge`).
pub fn guest_driver_ssh_bridge(
    target: &GuestSshTarget,
    location: &GuestDriverLocation,
    paths: &GuestSshPaths,
    env: BTreeMap<String, String>,
    ssh_command: Option<&str>,
) -> Result<GuestDriverBridgeCommand, BotComputerError> {
    let mut args = guest_ssh_args(target, paths, 10)?;
    args.push(guest_remote_command(&guest_driver_bridge_script(location, 10), GUEST_DRIVER_BRIDGE_LIFETIME_MS)?);
    Ok(GuestDriverBridgeCommand { command: ssh_command.unwrap_or("/usr/bin/ssh").to_owned(), args, env })
}

/// Error code for guest MCP driver sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestDriverErrorCode {
    UnsupportedTool,
    IncompatibleDriver,
    ConnectionFailed,
    ShutDown,
}

#[derive(Debug, Clone)]
pub struct GuestDriverError {
    pub code: GuestDriverErrorCode,
    pub message: String,
}

impl std::fmt::Display for GuestDriverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for GuestDriverError {}

/// Live MCP-over-stdio session to a guest driver bridge (`CuaDriverSession` over SSH).
pub struct GuestDriverSession {
    stdin: tokio::sync::Mutex<ChildStdin>,
    lines: tokio::sync::Mutex<tokio::io::Lines<BufReader<tokio::process::ChildStdout>>>,
    child: tokio::sync::Mutex<Child>,
    stderr_tail: Arc<Mutex<String>>,
    stderr_reader: tokio::sync::Mutex<tokio::task::JoinHandle<()>>,
    next_id: AtomicU64,
    pub ready: AtomicBool,
    pub tool_catalog: HashSet<String>,
    session_id: String,
}

/// How long a lost connection waits for the rest of the bridge's stderr.
const STDERR_DRAIN: Duration = Duration::from_secs(1);

impl GuestDriverSession {
    pub async fn connect(
        bridge: &GuestDriverBridgeCommand,
        cancel: Option<CancelToken>,
    ) -> Result<Arc<Self>, GuestDriverError> {
        if cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
            return Err(GuestDriverError {
                code: GuestDriverErrorCode::ConnectionFailed,
                message: "Guest driver connect cancelled.".to_owned(),
            });
        }
        let mut cmd = Command::new(&bridge.command);
        cmd.args(&bridge.args)
            .env_clear()
            .envs(&bridge.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = aiden_core::spawn_lock::with_spawn_lock(|| cmd.spawn()).map_err(|e| GuestDriverError {
            code: GuestDriverErrorCode::ConnectionFailed,
            message: format!("Failed to spawn guest driver bridge: {e}"),
        })?;
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let stderr = child.stderr.take().expect("stderr");
        let stderr_tail = Arc::new(Mutex::new(String::new()));
        let tail_bg = Arc::clone(&stderr_tail);
        let stderr_reader = tokio::spawn(async move {
            let mut reader = BufReader::new(stderr);
            let mut buf = String::new();
            while reader.read_line(&mut buf).await.unwrap_or(0) > 0 {
                let mut t = tail_bg.lock().unwrap();
                t.push_str(&buf);
                if t.len() > 4096 {
                    let cut = t.len() - 4096;
                    t.drain(..cut);
                }
                buf.clear();
            }
        });

        let mut session = Self {
            stdin: tokio::sync::Mutex::new(stdin),
            lines: tokio::sync::Mutex::new(BufReader::new(stdout).lines()),
            child: tokio::sync::Mutex::new(child),
            stderr_tail,
            stderr_reader: tokio::sync::Mutex::new(stderr_reader),
            next_id: AtomicU64::new(1),
            ready: AtomicBool::new(false),
            tool_catalog: HashSet::new(),
            session_id: format!("aiden-guest-{}", uuid::Uuid::new_v4()),
        };

        let init_res = session
            .rpc(
                "initialize",
                json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": { "name": "aiden", "version": "0.1.0" }
                }),
                cancel.as_ref(),
            )
            .await?;
        let _ = init_res;

        let tools_res = session.rpc("tools/list", json!({}), cancel.as_ref()).await?;
        let tools = tools_res.get("tools").and_then(Value::as_array).ok_or_else(|| GuestDriverError {
            code: GuestDriverErrorCode::IncompatibleDriver,
            message: "Guest driver returned no tools.".to_owned(),
        })?;

        let allowed: HashSet<&str> = CUA_DRIVER_ALLOWED_TOOLS.iter().copied().collect();
        let mut catalog = HashSet::new();
        for tool in tools {
            let Some(name) = tool.get("name").and_then(Value::as_str) else {
                continue;
            };
            if let Some(meta) = tool.get("_meta").or_else(|| tool.get("annotations"))
                && let Some(sv) = meta.get("schema_version").and_then(Value::as_str)
                && sv != CUA_DRIVER_TOOL_SCHEMA
            {
                let _ = session.close().await;
                return Err(GuestDriverError {
                    code: GuestDriverErrorCode::IncompatibleDriver,
                    message: format!("Incompatible tool schema version: {sv}"),
                });
            }
            if allowed.contains(name) {
                catalog.insert(name.to_owned());
            }
        }
        if let Some(sv) = tools_res.pointer("/_meta/schema_version").and_then(Value::as_str)
            && sv != CUA_DRIVER_TOOL_SCHEMA
        {
            let _ = session.close().await;
            return Err(GuestDriverError {
                code: GuestDriverErrorCode::IncompatibleDriver,
                message: format!("Incompatible tool schema version: {sv}"),
            });
        }
        if catalog.is_empty() {
            let _ = session.close().await;
            return Err(GuestDriverError {
                code: GuestDriverErrorCode::IncompatibleDriver,
                message: "Guest driver exposed no allowed tools.".to_owned(),
            });
        }
        session.tool_catalog = catalog;

        // Call start_session first.
        let sid = session.session_id.clone();
        let _ = session
            .rpc("tools/call", json!({ "name": "start_session", "arguments": { "session_id": sid } }), cancel.as_ref())
            .await?;
        session.ready.store(true, Ordering::SeqCst);
        Ok(Arc::new(session))
    }

    async fn rpc(&self, method: &str, params: Value, cancel: Option<&CancelToken>) -> Result<Value, GuestDriverError> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let req = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let mut line = serde_json::to_string(&req).unwrap();
        line.push('\n');
        {
            let mut stdin = self.stdin.lock().await;
            let sent = async {
                stdin.write_all(line.as_bytes()).await?;
                stdin.flush().await
            };
            if sent.await.is_err() {
                return Err(self.conn_err().await);
            }
        }
        let read_fut = async {
            let mut lines = self.lines.lock().await;
            loop {
                match lines.next_line().await {
                    Ok(Some(raw)) => {
                        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
                            continue;
                        };
                        if val.get("id").and_then(Value::as_u64) == Some(id) {
                            if let Some(err) = val.get("error") {
                                return Err(GuestDriverError {
                                    code: GuestDriverErrorCode::ConnectionFailed,
                                    message: err
                                        .get("message")
                                        .and_then(Value::as_str)
                                        .unwrap_or("MCP error")
                                        .to_owned(),
                                });
                            }
                            return Ok(val.get("result").cloned().unwrap_or(Value::Null));
                        }
                    }
                    Ok(None) | Err(_) => return Err(self.conn_err().await),
                }
            }
        };
        let cancel_fut = async {
            match cancel {
                Some(tok) => tok.cancelled().await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            res = read_fut => res,
            () = cancel_fut => {
                let _ = self.close().await;
                Err(GuestDriverError {
                    code: GuestDriverErrorCode::ConnectionFailed,
                    message: "Guest driver call cancelled.".to_owned(),
                })
            }
        }
    }

    /// The lost connection, in the guest's own words when it said any.
    async fn conn_err(&self) -> GuestDriverError {
        // The exit can be seen before the last words are read. A bridge that keeps stderr open must
        // not hold the error back.
        let mut reader = self.stderr_reader.lock().await;
        if !reader.is_finished() {
            let _ = tokio::time::timeout(STDERR_DRAIN, &mut *reader).await;
        }
        let diag = self.stderr_tail.lock().unwrap().trim().to_owned();
        let message = if diag.is_empty() { "Guest driver bridge disconnected.".to_owned() } else { diag };
        GuestDriverError { code: GuestDriverErrorCode::ConnectionFailed, message }
    }

    pub async fn call_allowed_tool(&self, name: &str, args: Value) -> Result<Value, GuestDriverError> {
        self.call_allowed_tool_cancel(name, args, None).await
    }

    pub async fn call_allowed_tool_cancel(
        &self,
        name: &str,
        args: Value,
        cancel: Option<&CancelToken>,
    ) -> Result<Value, GuestDriverError> {
        if !self.tool_catalog.contains(name) {
            return Err(GuestDriverError {
                code: GuestDriverErrorCode::UnsupportedTool,
                message: format!("Tool {name} is not allowed on the guest driver."),
            });
        }
        self.rpc("tools/call", json!({ "name": name, "arguments": args }), cancel).await
    }

    pub async fn close(&self) -> Result<(), String> {
        self.ready.store(false, Ordering::SeqCst);
        let mut child = self.child.lock().await;
        let _ = child.kill().await;
        let _ = child.wait().await;
        Ok(())
    }
}

#[async_trait]
impl GuestDriverToolCaller for GuestDriverSession {
    async fn call_tool(&self, name: &str, args: Value) -> Result<Value, String> {
        self.call_allowed_tool(name, args).await.map_err(|e| e.to_string())
    }

    async fn call_tool_cancel(&self, name: &str, args: Value, cancel: Option<&CancelToken>) -> Result<Value, String> {
        self.call_allowed_tool_cancel(name, args, cancel).await.map_err(|e| e.to_string())
    }
}

/// Bridge provider for the real guest driver host factory (`createGuestCuaDriverHostFactory` bridge).
#[async_trait]
pub trait GuestDriverBridgeProvider: Send + Sync {
    async fn bridge(&self) -> Result<GuestDriverBridgeCommand, String>;
}

/// Factory of `CuaDriverHostLike`s that speak Aiden's SSH bridge (`createGuestCuaDriverHostFactory`).
#[async_trait]
pub trait GuestDriverHostFactory: Send + Sync {
    async fn create_host_with_bridge(
        &self,
        bridge: Arc<dyn GuestDriverBridgeProvider>,
        cancel: Option<CancelToken>,
    ) -> Result<Arc<dyn CuaDriverHostLike>, String>;
}

struct CommandBridgeProvider(GuestDriverBridgeCommand);

#[async_trait]
impl GuestDriverBridgeProvider for CommandBridgeProvider {
    async fn bridge(&self) -> Result<GuestDriverBridgeCommand, String> {
        Ok(self.0.clone())
    }
}

/// Production guest driver host factory: each session is one hardened `/usr/bin/ssh` child
/// running the guest driver's MCP proxy (`SshGuestDriverHostFactory`).
pub struct SshGuestDriverHostFactory;

impl SshGuestDriverHostFactory {
    /// A provider that always hands out one fixed bridge command.
    pub fn fixed(command: GuestDriverBridgeCommand) -> Arc<dyn GuestDriverBridgeProvider> {
        Arc::new(CommandBridgeProvider(command))
    }
}

#[async_trait]
impl GuestDriverHostFactory for SshGuestDriverHostFactory {
    async fn create_host_with_bridge(
        &self,
        bridge: Arc<dyn GuestDriverBridgeProvider>,
        cancel: Option<CancelToken>,
    ) -> Result<Arc<dyn CuaDriverHostLike>, String> {
        Ok(Arc::new(SshGuestDriverHost {
            bridge,
            cancel,
            sessions: Mutex::new(Vec::new()),
            closed: AtomicBool::new(false),
        }))
    }
}

struct SshGuestDriverHost {
    bridge: Arc<dyn GuestDriverBridgeProvider>,
    cancel: Option<CancelToken>,
    sessions: Mutex<Vec<Arc<SshBridgeSession>>>,
    closed: AtomicBool,
}

struct SshBridgeSession {
    inner: Arc<CuaDriverSession>,
    child: tokio::sync::Mutex<Option<Child>>,
    closed: AtomicBool,
}

impl SshBridgeSession {
    async fn kill_child(&self) {
        if let Some(mut child) = self.child.lock().await.take() {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
    }
}

#[async_trait]
impl CuaDriverSessionLike for SshBridgeSession {
    fn ready(&self) -> bool {
        <CuaDriverSession as CuaDriverSessionLike>::ready(self.inner.as_ref())
    }

    fn tool_catalog(&self) -> BTreeMap<String, CuaDriverToolInfo> {
        self.inner.tool_catalog()
    }

    async fn call_tool(
        &self,
        name: &str,
        args: aiden_json::Object,
        options: CuaDriverCallOptions,
    ) -> Result<aiden_json::Value, CuaDriverError> {
        self.inner.call_tool(name, args, options).await
    }

    async fn close(&self) -> Result<(), CuaDriverError> {
        self.closed.store(true, Ordering::SeqCst);
        self.inner.close().await?;
        self.kill_child().await;
        Ok(())
    }
}

fn spawn_err(message: impl Into<String>) -> CuaDriverError {
    CuaDriverError::new("connection_failed", message)
}

#[async_trait]
impl CuaDriverHostLike for SshGuestDriverHost {
    async fn create_session(&self, cancel: CancellationToken) -> Result<Arc<dyn CuaDriverSessionLike>, CuaDriverError> {
        let shut_down = || CuaDriverError::new("shut_down", "The guest driver host has shut down.");
        if self.closed.load(Ordering::SeqCst) || cancel.is_cancelled() {
            return Err(shut_down());
        }
        if self.cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
            return Err(shut_down());
        }
        let command = self.bridge.bridge().await.map_err(spawn_err)?;
        if self.closed.load(Ordering::SeqCst) || cancel.is_cancelled() {
            return Err(shut_down());
        }
        let mut cmd = Command::new(&command.command);
        cmd.args(&command.args)
            .env_clear()
            .envs(&command.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = aiden_core::spawn_lock::with_spawn_lock(|| cmd.spawn())
            .map_err(|e| spawn_err(format!("Failed to spawn guest driver bridge: {e}")))?;
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let stderr = child.stderr.take().expect("stderr");
        let session = Arc::new(CuaDriverSession::new(stdout, stdin, None, None));
        {
            let inner = Arc::clone(&session);
            tokio::spawn(async move {
                let mut reader = BufReader::new(stderr);
                let mut buf = [0u8; 1024];
                while let Ok(n) = reader.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    inner.append_diagnostic(&String::from_utf8_lossy(&buf[..n]));
                }
            });
        }
        if let Err(err) = session.connect(true, Some(cancel), None).await {
            let _ = session.close().await;
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(err);
        }
        let wrapped = Arc::new(SshBridgeSession {
            inner: session,
            child: tokio::sync::Mutex::new(Some(child)),
            closed: AtomicBool::new(false),
        });
        self.sessions.lock().unwrap().push(Arc::clone(&wrapped));
        Ok(wrapped)
    }

    async fn shutdown(&self) -> Result<(), CuaDriverError> {
        self.closed.store(true, Ordering::SeqCst);
        let sessions: Vec<Arc<SshBridgeSession>> = self.sessions.lock().unwrap().drain(..).collect();
        for session in sessions {
            let _ = session.close().await;
        }
        Ok(())
    }
}

/// Adapter presenting a `CuaDriverSessionLike` to the guest-driver readiness helpers
/// (`guest_driver_permissions` / `probe_guest_driver`) in serde_json form.
pub struct SessionToolCallerAdapter {
    session: Arc<dyn CuaDriverSessionLike>,
    cancel: Option<CancelToken>,
}

impl SessionToolCallerAdapter {
    pub fn new(session: Arc<dyn CuaDriverSessionLike>, cancel: Option<CancelToken>) -> Self {
        Self { session, cancel }
    }
}

#[async_trait]
impl GuestDriverToolCaller for SessionToolCallerAdapter {
    async fn call_tool(&self, name: &str, args: Value) -> Result<Value, String> {
        let aiden_args = aiden_json::to_value(&args).map_err(|e| e.to_string())?;
        let aiden_args = aiden_args.as_object().cloned().unwrap_or_default();
        let call_cancel = self.cancel.as_ref().map(|token| {
            let ct = CancellationToken::new();
            let child = ct.clone();
            let token = token.clone();
            tokio::spawn(async move {
                token.cancelled().await;
                child.cancel();
            });
            ct
        });
        let options = CuaDriverCallOptions { cancel: call_cancel, timeout: None };
        if let Some(token) = &self.cancel
            && token.is_cancelled()
        {
            let _ = self.session.close().await;
            return Err("The guest driver call was cancelled.".to_owned());
        }
        let options_cancel = options.cancel.clone();
        let call = self.session.call_tool(name, aiden_args, options);
        let result = if let Some(ct) = options_cancel {
            tokio::select! {
                biased;
                () = ct.cancelled() => {
                    let _ = self.session.close().await;
                    return Err("The guest driver call was cancelled.".to_owned());
                }
                res = call => res,
            }
        } else {
            call.await
        };
        match result {
            Ok(value) => serde_json::to_value(&value).map_err(|e| e.to_string()),
            Err(err) => Err(err.message),
        }
    }

    async fn call_tool_cancel(&self, name: &str, args: Value, cancel: Option<&CancelToken>) -> Result<Value, String> {
        let Some(token) = cancel else {
            return self.call_tool(name, args).await;
        };
        if token.is_cancelled() {
            let _ = self.session.close().await;
            return Err("The guest driver call was cancelled.".to_owned());
        }
        let call = self.call_tool(name, args);
        tokio::select! {
            res = call => res,
            () = token.cancelled() => {
                let _ = self.session.close().await;
                Err("The guest driver call was cancelled.".to_owned())
            }
        }
    }
}

/// Convenience: permissions through the adapter.
pub async fn session_guest_driver_permissions(
    session: Arc<dyn CuaDriverSessionLike>,
    prompt: bool,
    cancel: Option<CancelToken>,
) -> Result<crate::guest_driver_install::GuestDriverPermissions, String> {
    let adapter = SessionToolCallerAdapter::new(session, cancel.clone());
    guest_driver_permissions_cancel(&adapter, prompt, cancel.as_ref()).await
}

/// Convenience: readiness probe through the adapter.
pub async fn session_probe_guest_driver(
    session: Arc<dyn CuaDriverSessionLike>,
    cancel: Option<CancelToken>,
) -> Result<crate::guest_driver_install::GuestDriverProbe, String> {
    let adapter = SessionToolCallerAdapter::new(session, cancel.clone());
    probe_guest_driver_cancel(&adapter, cancel.as_ref()).await
}
