//! Typed ACP JSON-RPC 2.0 client connection over one agent process (`main/services/acp/connection.ts`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Value, json};
use async_trait::async_trait;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::errors::{AcpHarnessError, AcpHarnessErrorCode, abort_error, error_message, extract_stderr_crash_cause};
use crate::process::{AcpProcess, LineEvent};
use crate::protocol::{
    InitializeResponse, LoadSessionResponse, McpServer, NewSessionResponse, PROTOCOL_VERSION, PromptRequest,
    PromptResponse, ReadTextFileRequest, ReadTextFileResponse, RequestPermissionOutcome, RequestPermissionRequest,
    RequestPermissionResponse, ResumeSessionResponse, SessionNotification, WriteTextFileRequest,
};

pub const INITIALIZE_TIMEOUT_MS: u64 = 60_000;
pub const SESSION_TIMEOUT_MS: u64 = 120_000;
/// How long a closed pipe waits for the agent's exit, which names the cause (`preferExitError`).
const EXIT_AFTER_CLOSE_MS: u64 = 500;

const READ_TEXT_FILE: &str = "fs/read_text_file";
const WRITE_TEXT_FILE: &str = "fs/write_text_file";

fn method_not_found(method: &str) -> AcpHarnessError {
    AcpHarnessError::new(AcpHarnessErrorCode::Protocol, format!("\"Method not found\": {method}"))
        .with_rpc_code(Some(-32601))
}

#[async_trait]
pub trait AcpClientHandlers: Send + Sync {
    fn on_update(&self, notification: SessionNotification);
    async fn on_permission(&self, request: RequestPermissionRequest) -> RequestPermissionResponse;
    /// A client without file access has no such method, so the agent is told so (-32601).
    async fn read_text_file(&self, _request: ReadTextFileRequest) -> Result<ReadTextFileResponse, AcpHarnessError> {
        Err(method_not_found(READ_TEXT_FILE))
    }
    async fn write_text_file(&self, _request: WriteTextFileRequest) -> Result<(), AcpHarnessError> {
        Err(method_not_found(WRITE_TEXT_FILE))
    }
}

pub struct NoOpHandlers;

#[async_trait]
impl AcpClientHandlers for NoOpHandlers {
    fn on_update(&self, _notification: SessionNotification) {}
    async fn on_permission(&self, _request: RequestPermissionRequest) -> RequestPermissionResponse {
        RequestPermissionResponse { outcome: RequestPermissionOutcome::Cancelled }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct AcpClientCapabilityOptions {
    pub file_system: bool,
}

type PendingMap = HashMap<i64, oneshot::Sender<Result<Value, AcpHarnessError>>>;

pub struct AcpConnection {
    process: Arc<AcpProcess>,
    capabilities: AcpClientCapabilityOptions,
    handlers: Arc<Mutex<Arc<dyn AcpClientHandlers>>>,
    next_id: AtomicI64,
    pending: Arc<Mutex<PendingMap>>,
}

impl AcpConnection {
    pub fn new(
        process: Arc<AcpProcess>,
        handlers: Option<Arc<dyn AcpClientHandlers>>,
        capabilities: AcpClientCapabilityOptions,
    ) -> Arc<Self> {
        let handlers_arc: Arc<Mutex<Arc<dyn AcpClientHandlers>>> =
            Arc::new(Mutex::new(handlers.unwrap_or_else(|| Arc::new(NoOpHandlers))));
        let pending: Arc<Mutex<PendingMap>> = Arc::new(Mutex::new(HashMap::new()));

        let conn = Arc::new(Self {
            process: Arc::clone(&process),
            capabilities,
            handlers: Arc::clone(&handlers_arc),
            next_id: AtomicI64::new(1),
            pending: Arc::clone(&pending),
        });

        if let Some(mut stdout_rx) = process.take_stdout() {
            let proc_reader = Arc::clone(&process);
            let pending_reader = Arc::clone(&pending);
            let handlers_reader = Arc::clone(&handlers_arc);
            let caps = capabilities;
            tokio::spawn(async move {
                while let Some(ev) = stdout_rx.recv().await {
                    match ev {
                        LineEvent::Error(err) => {
                            fail_all_pending(&pending_reader, &err);
                            break;
                        }
                        LineEvent::Line(line) => {
                            let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                                continue;
                            };
                            let has_method = msg.get("method").and_then(Value::as_str).is_some();
                            let has_id = msg.get("id").is_some_and(|v| !v.is_null());
                            if has_method && !has_id {
                                // Notification from agent.
                                if msg.get("method").and_then(Value::as_str) == Some("session/update")
                                    && let Some(params) = msg.get("params")
                                    && let Ok(notif) = aiden_json::from_value::<SessionNotification>(params.clone())
                                {
                                    let h = handlers_reader.lock().unwrap_or_else(|e| e.into_inner()).clone();
                                    h.on_update(notif);
                                }
                            } else if has_method && has_id {
                                // Incoming request from agent to client.
                                let id = msg.get("id").cloned().unwrap_or(Value::Null);
                                let method = msg.get("method").and_then(Value::as_str).unwrap_or("").to_owned();
                                let params = msg.get("params").cloned().unwrap_or(Value::Null);
                                let proc_reply = Arc::clone(&proc_reader);
                                let h = handlers_reader.lock().unwrap_or_else(|e| e.into_inner()).clone();
                                tokio::spawn(async move {
                                    let reply = dispatch_agent_request(&method, params, h, caps).await;
                                    let envelope = match reply {
                                        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                                        Err(err) => json!({
                                            "jsonrpc": "2.0",
                                            "id": id,
                                            "error": { "code": err.rpc_code.unwrap_or(-32000), "message": err.message }
                                        }),
                                    };
                                    if let Ok(line) = serde_json::to_string(&envelope) {
                                        drop(proc_reply.write_line(&line));
                                    }
                                });
                            } else if has_id {
                                // Response to our request.
                                if let Some(id_num) = msg.get("id").and_then(Value::as_i64)
                                    && let Some(tx) =
                                        pending_reader.lock().unwrap_or_else(|e| e.into_inner()).remove(&id_num)
                                {
                                    if let Some(err_obj) = msg.get("error") {
                                        let code = err_obj.get("code").and_then(Value::as_i64);
                                        let text = err_obj
                                            .get("data")
                                            .and_then(|d| d.get("message"))
                                            .and_then(Value::as_str)
                                            .or_else(|| err_obj.get("message").and_then(Value::as_str))
                                            .unwrap_or("Protocol error");
                                        tx.send(Err(AcpHarnessError::new(
                                            AcpHarnessErrorCode::Protocol,
                                            error_message(text),
                                        )
                                        .with_rpc_code(code)))
                                            .ok();
                                    } else {
                                        // An agent may answer an empty response with null or no result at all.
                                        let result = msg
                                            .get("result")
                                            .filter(|result| !result.is_null())
                                            .cloned()
                                            .unwrap_or_else(|| json!({}));
                                        drop(tx.send(Ok(result)));
                                    }
                                }
                            }
                        }
                    }
                }
                // Nothing can answer once the agent's output ended. An agent that lingers is
                // stopped, so the open requests fail with its exit instead of waiting for ever.
                if exit_after_close(&proc_reader).await.is_none() {
                    proc_reader.close().await;
                }
            });
        }

        // Fail pending requests when the process exits.
        let proc_exit = Arc::clone(&process);
        let pending_exit = Arc::clone(&pending);
        tokio::spawn(async move {
            let exit = proc_exit.exited().await;
            fail_all_pending(&pending_exit, &exit_error(&exit));
        });

        conn
    }

    pub fn process(&self) -> &Arc<AcpProcess> {
        &self.process
    }

    pub fn set_handlers(&self, handlers: Arc<dyn AcpClientHandlers>) {
        *self.handlers.lock().unwrap_or_else(|e| e.into_inner()) = handlers;
    }

    pub fn pending_count(&self) -> usize {
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub async fn initialize(&self, cancel: Option<&CancellationToken>) -> Result<InitializeResponse, AcpHarnessError> {
        let params = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "clientCapabilities": {
                "fs": {
                    "readTextFile": self.capabilities.file_system,
                    "writeTextFile": self.capabilities.file_system
                },
                "terminal": false
            },
            "clientInfo": { "name": "aiden", "title": "Aiden", "version": "1" }
        });
        let val = self.request("initialize", params, INITIALIZE_TIMEOUT_MS, cancel, "starting the agent").await?;
        aiden_json::from_value(val)
            .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::Protocol, error_message(&e.to_string())))
    }

    pub async fn authenticate(
        &self,
        method_id: &str,
        cancel: Option<&CancellationToken>,
        timeout_ms: Option<u64>,
    ) -> Result<Value, AcpHarnessError> {
        self.request(
            "authenticate",
            json!({ "methodId": method_id }),
            timeout_ms.unwrap_or(SESSION_TIMEOUT_MS),
            cancel,
            "signing in",
        )
        .await
    }

    pub async fn new_session(
        &self,
        cwd: &str,
        mcp_servers: &[McpServer],
        cancel: Option<&CancellationToken>,
    ) -> Result<NewSessionResponse, AcpHarnessError> {
        let params = json!({ "cwd": cwd, "mcpServers": mcp_servers });
        let val = self.request("session/new", params, SESSION_TIMEOUT_MS, cancel, "starting a session").await?;
        aiden_json::from_value(val)
            .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::Protocol, error_message(&e.to_string())))
    }

    pub async fn resume_session(
        &self,
        session_id: &str,
        cwd: &str,
        mcp_servers: &[McpServer],
        cancel: Option<&CancellationToken>,
    ) -> Result<ResumeSessionResponse, AcpHarnessError> {
        let params = json!({ "sessionId": session_id, "cwd": cwd, "mcpServers": mcp_servers });
        let val = self.request("session/resume", params, SESSION_TIMEOUT_MS, cancel, "resuming the session").await?;
        aiden_json::from_value(val)
            .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::Protocol, error_message(&e.to_string())))
    }

    pub async fn load_session(
        &self,
        session_id: &str,
        cwd: &str,
        mcp_servers: &[McpServer],
        cancel: Option<&CancellationToken>,
    ) -> Result<LoadSessionResponse, AcpHarnessError> {
        let params = json!({ "sessionId": session_id, "cwd": cwd, "mcpServers": mcp_servers });
        let val = self.request("session/load", params, SESSION_TIMEOUT_MS, cancel, "loading the session").await?;
        aiden_json::from_value(val)
            .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::Protocol, error_message(&e.to_string())))
    }

    pub async fn set_config_option(
        &self,
        session_id: &str,
        config_id: &str,
        value: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<Value, AcpHarnessError> {
        self.request(
            "session/set_config_option",
            json!({ "sessionId": session_id, "configId": config_id, "value": value }),
            SESSION_TIMEOUT_MS,
            cancel,
            "changing a session setting",
        )
        .await
    }

    pub async fn set_mode(
        &self,
        session_id: &str,
        mode_id: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<Value, AcpHarnessError> {
        self.request(
            "session/set_mode",
            json!({ "sessionId": session_id, "modeId": mode_id }),
            SESSION_TIMEOUT_MS,
            cancel,
            "changing the session mode",
        )
        .await
    }

    /// No deadline: a turn may legitimately run for a long time.
    pub async fn prompt(&self, request: &PromptRequest) -> Result<PromptResponse, AcpHarnessError> {
        let params = aiden_json::to_value(request)
            .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, e.to_string()))?;
        let val = self.send_request("session/prompt", params, None, None, "running prompt").await?;
        aiden_json::from_value(val)
            .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::Protocol, error_message(&e.to_string())))
    }

    pub async fn cancel(&self, session_id: &str) {
        if !self.process.alive() {
            return;
        }
        let notif = json!({
            "jsonrpc": "2.0",
            "method": "session/cancel",
            "params": { "sessionId": session_id }
        });
        if let Ok(line) = serde_json::to_string(&notif) {
            drop(self.process.write_line(&line));
        }
    }

    pub async fn logout(&self, cancel: Option<&CancellationToken>) -> Result<Value, AcpHarnessError> {
        self.request("logout", json!({}), SESSION_TIMEOUT_MS, cancel, "signing out").await
    }

    pub async fn close(&self) {
        self.process.close().await;
    }

    async fn request(
        &self,
        method: &str,
        params: Value,
        timeout_ms: u64,
        cancel: Option<&CancellationToken>,
        label: &str,
    ) -> Result<Value, AcpHarnessError> {
        self.send_request(method, params, Some(timeout_ms), cancel, label).await
    }

    async fn send_request(
        &self,
        method: &str,
        params: Value,
        timeout_ms: Option<u64>,
        cancel: Option<&CancellationToken>,
        label: &str,
    ) -> Result<Value, AcpHarnessError> {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(abort_error(None));
        }
        if !self.process.alive() {
            let exit = self.process.exited().await;
            return Err(exit_error(&exit));
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).insert(id, tx);

        let envelope = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        });
        let line = serde_json::to_string(&envelope)
            .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::Protocol, e.to_string()))?;
        if let Err(err) = self.process.write_line(&line) {
            self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            return Err(exit_after_close(&self.process).await.unwrap_or(err));
        }

        let cancel_fut = async {
            match cancel {
                Some(tok) => tok.cancelled().await,
                None => std::future::pending::<()>().await,
            }
        };
        let timeout_fut = async {
            match timeout_ms {
                Some(ms) => tokio::time::sleep(Duration::from_millis(ms)).await,
                None => std::future::pending::<()>().await,
            }
        };

        let result = tokio::select! {
            res = rx => match res {
                Ok(val) => val,
                Err(_) => {
                    let exit = self.process.exited().await;
                    Err(exit_error(&exit))
                }
            },
            _ = cancel_fut => {
                self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                Err(abort_error(None))
            }
            _ = timeout_fut => {
                self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                Err(AcpHarnessError::new(AcpHarnessErrorCode::Timeout, format!("The agent took too long {label}.")))
            }
        };
        result
    }
}

/// The agent's exit failure, if it exits shortly after one of its pipes closed.
async fn exit_after_close(process: &AcpProcess) -> Option<AcpHarnessError> {
    let exit = tokio::time::timeout(Duration::from_millis(EXIT_AFTER_CLOSE_MS), process.exited()).await.ok()?;
    Some(exit_error(&exit))
}

/// "The agent stopped unexpectedly (code 1). <cause>": the cause comes from its last error output.
fn exit_error(exit: &crate::process::AcpProcessExit) -> AcpHarnessError {
    let detail = if let Some(sig) = &exit.signal {
        format!("signal {sig}")
    } else if let Some(code) = exit.code {
        format!("code {code}")
    } else {
        "code unknown".to_owned()
    };
    let mut message = format!("The agent stopped unexpectedly ({detail}).");
    if let Some(cause) = extract_stderr_crash_cause(&exit.stderr_tail) {
        message.push(' ');
        message.push_str(&cause);
    }
    AcpHarnessError::new(AcpHarnessErrorCode::ProcessExit, message)
}

fn fail_all_pending(pending: &Arc<Mutex<PendingMap>>, err: &AcpHarnessError) {
    let waiters: Vec<_> = {
        let mut guard = pending.lock().unwrap_or_else(|e| e.into_inner());
        guard.drain().map(|(_, tx)| tx).collect()
    };
    for tx in waiters {
        drop(tx.send(Err(err.clone())));
    }
}

async fn dispatch_agent_request(
    method: &str,
    params: Value,
    handlers: Arc<dyn AcpClientHandlers>,
    caps: AcpClientCapabilityOptions,
) -> Result<Value, AcpHarnessError> {
    match method {
        "session/request_permission" => {
            let req: RequestPermissionRequest = aiden_json::from_value(params)
                .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, e.to_string()))?;
            let resp = handlers.on_permission(req).await;
            aiden_json::to_value(&resp).map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::Protocol, e.to_string()))
        }
        // An unadvertised capability is a method this client does not have, not a refusal.
        READ_TEXT_FILE if caps.file_system => {
            let req: ReadTextFileRequest = aiden_json::from_value(params)
                .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, e.to_string()))?;
            let resp = handlers.read_text_file(req).await?;
            aiden_json::to_value(&resp).map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::Protocol, e.to_string()))
        }
        WRITE_TEXT_FILE if caps.file_system => {
            let req: WriteTextFileRequest = aiden_json::from_value(params)
                .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, e.to_string()))?;
            handlers.write_text_file(req).await?;
            Ok(json!({}))
        }
        _ => Err(method_not_found(method)),
    }
}
