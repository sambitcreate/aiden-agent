//! Production remote-only subagent MCP mutation host
//! (1:1 port of `main/services/subagents/subagent-mcp-mutation-host-core.ts`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_json::{Object, Value};
use aiden_mcp::exposure::is_mcp_tool_hidden;
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_subagents::authority_v2::SubagentMcpToolScopeV2;
use aiden_subagents::effect_v2::McpToolCallNotSentError;
use async_trait::async_trait;
use tokio::sync::{Mutex, oneshot};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::mcp::mutation::{
    McpDispatchError, SubagentMcpMutationBindingV2, SubagentMcpMutationHostV2, SubagentMcpMutationInspectionV2,
    SubagentMcpMutationRemoteSessionV2,
};
use crate::mcp::read::{
    FenceFn, SubagentMcpClientPort, SubagentMcpReadError, SubagentMcpReadErrorCode, SubagentMcpReadHost,
    normalize_subagent_mcp_inventory_v2, subagent_mcp_connection_fingerprint,
};

struct ProductionMcpMutationHost {
    read_host: Arc<dyn SubagentMcpReadHost>,
}

struct ProductionMcpMutationSession {
    server: McpServer,
    binding: SubagentMcpMutationBindingV2,
    client: Arc<dyn SubagentMcpClientPort>,
    closed: AtomicBool,
    dispatched: AtomicBool,
    release: Mutex<Option<oneshot::Sender<()>>>,
    lifecycle: Mutex<Option<JoinHandle<Result<(), SubagentMcpReadError>>>>,
}

#[async_trait]
impl SubagentMcpMutationRemoteSessionV2 for ProductionMcpMutationSession {
    async fn inspect(&self, signal: &CancellationToken) -> Result<SubagentMcpMutationInspectionV2, String> {
        if self.closed.load(Ordering::SeqCst) || signal.is_cancelled() {
            return Err("MCP mutation cancelled.".to_owned());
        }
        if !self.client.credential_revision_is_current(signal).await? {
            return Err("MCP credential revision changed.".to_owned());
        }
        let remote = self.client.list_tools(signal).await?;
        if !self.client.credential_revision_is_current(signal).await? {
            return Err("MCP credential revision changed.".to_owned());
        }
        let tools = normalize_subagent_mcp_inventory_v2(&remote, &|t| self.client.redact_credential_text(t))
            .map_err(|e| e.message)?;
        let matched = tools.into_iter().find(|candidate| candidate.scope.tool_name() == self.binding.tool.tool_name);
        let Some(tool) = matched else {
            return Err("MCP mutation binding changed.".to_owned());
        };
        let SubagentMcpToolScopeV2::Mutating { tool_name, schema_hash, effect_profile } = tool.scope else {
            return Err("MCP mutation binding changed.".to_owned());
        };
        let connection_fingerprint =
            subagent_mcp_connection_fingerprint(&self.server, self.client.credential_revision())
                .map_err(|e| e.message)?;
        Ok(SubagentMcpMutationInspectionV2 {
            server_id: self.server.id.clone(),
            connection_fingerprint,
            tool_name,
            schema_hash,
            effect_profile,
            input_schema: tool.input_schema,
        })
    }

    async fn dispatch_raw(
        &self,
        tool_name: &str,
        arguments: Object,
        signal: &CancellationToken,
        before_raw_bytes: FenceFn,
        before_retry: Option<FenceFn>,
    ) -> Result<Value, McpDispatchError> {
        if self.closed.load(Ordering::SeqCst)
            || self.dispatched.swap(true, Ordering::SeqCst)
            || tool_name != self.binding.tool.tool_name
        {
            return Err(McpDispatchError::NotSent(McpToolCallNotSentError(
                "MCP mutation raw dispatch is unavailable.".to_owned(),
            )));
        }
        self.client
            .call_tool_raw(tool_name, arguments, signal, before_raw_bytes, before_retry)
            .await
            .map_err(McpDispatchError::Other)
    }

    fn redact_credential_text(&self, text: &str) -> String {
        self.client.redact_credential_text(text)
    }

    async fn close(&self) -> Result<(), String> {
        if self.closed.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        if let Some(tx) = self.release.lock().await.take() {
            let _unused = tx.send(());
        }
        if let Some(handle) = self.lifecycle.lock().await.take() {
            match handle.await {
                Ok(Ok(())) => Ok(()),
                Ok(Err(e)) => Err(e.message),
                Err(e) => Err(format!("MCP mutation session close failed: {e}")),
            }
        } else {
            Ok(())
        }
    }
}

#[async_trait]
impl SubagentMcpMutationHostV2 for ProductionMcpMutationHost {
    async fn open_fresh_session(
        &self,
        binding: &SubagentMcpMutationBindingV2,
        signal: &CancellationToken,
    ) -> Result<Arc<dyn SubagentMcpMutationRemoteSessionV2>, String> {
        if signal.is_cancelled() {
            return Err("MCP mutation cancelled.".to_owned());
        }
        let server = self.read_host.resolve_server(&binding.server_id, signal).await?;
        let Some(server) = server else {
            return Err("Subagent MCP mutation requires a configured remote server.".to_owned());
        };
        if !server.enabled || server.transport == McpTransport::Stdio {
            return Err("Subagent MCP mutation requires a configured remote server.".to_owned());
        }
        if is_mcp_tool_hidden(Some(server.exposure), &server.hidden_tools, &binding.tool.tool_name) {
            return Err("MCP mutation binding changed.".to_owned());
        }

        let (release_tx, release_rx) = oneshot::channel::<()>();
        let (ready_tx, ready_rx) = oneshot::channel::<Result<Arc<dyn SubagentMcpClientPort>, String>>();
        let ready_slot = Arc::new(Mutex::new(Some(ready_tx)));
        let ready_slot_err = Arc::clone(&ready_slot);

        let read_host = Arc::clone(&self.read_host);
        let server_bg = server.clone();
        let signal_bg = signal.clone();

        let lifecycle = tokio::spawn(async move {
            let res = read_host
                .with_client_boxed(
                    &server_bg,
                    &signal_bg,
                    Box::new(move |client| {
                        Box::pin(async move {
                            if let Some(tx) = ready_slot.lock().await.take() {
                                drop(tx.send(Ok(client)));
                            }
                            drop(release_rx.await);
                            let unit: Box<dyn std::any::Any + Send> = Box::new(());
                            Ok(unit)
                        })
                    }),
                )
                .await;
            match res {
                Ok(_) => Ok(()),
                Err(err) => {
                    if let Some(tx) = ready_slot_err.lock().await.take() {
                        drop(tx.send(Err(err.message.clone())));
                    }
                    Err(err)
                }
            }
        });

        let client = match ready_rx.await {
            Ok(Ok(client)) => client,
            Ok(Err(msg)) => {
                drop(lifecycle.await);
                return Err(msg);
            }
            Err(_) => {
                drop(lifecycle.await);
                return Err(SubagentMcpReadError::new(
                    SubagentMcpReadErrorCode::CallFailed,
                    "MCP mutation session failed to open.",
                )
                .message);
            }
        };

        Ok(Arc::new(ProductionMcpMutationSession {
            server,
            binding: binding.clone(),
            client,
            closed: AtomicBool::new(false),
            dispatched: AtomicBool::new(false),
            release: Mutex::new(Some(release_tx)),
            lifecycle: Mutex::new(Some(lifecycle)),
        }))
    }
}

/// Fresh remote-only production client held for exactly one inspection/call lifecycle
/// (`createSubagentMcpMutationHost`).
pub fn create_subagent_mcp_mutation_host(
    read_host: Arc<dyn SubagentMcpReadHost>,
) -> Arc<dyn SubagentMcpMutationHostV2> {
    Arc::new(ProductionMcpMutationHost { read_host })
}
