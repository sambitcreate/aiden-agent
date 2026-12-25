//! A connector's second try of a call (after it answered 401 and the sign-in was refreshed) asks the
//! helper's grant again (`assertRetryAuthority`, `subagent-mcp-read-core.ts`).

use std::any::Any;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use aiden_config::{ConfigRoots, PortableConfigStores, StoreHooks};
use aiden_core::{EnvSnapshot, RandomIds, SystemClock};
use aiden_json::{Object, Value, json};
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_subagent_tools::mcp::read::{
    FenceFn, SubagentMcpClientPort, SubagentMcpReadError, SubagentMcpReadHost, SubagentMcpRemoteTool,
    inspect_subagent_mcp_server,
};
use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, SubagentBudgetV2, SubagentCapabilitySetV2, SubagentMcpScopeV2,
    create_subagent_authority_v2,
};
use aiden_subagents::wire::{SubagentContextModeV2, SubagentExecutionModeV2};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use super::DesktopSubagentTools;
use super::child_grant::ChildGrant;
use super::child_mcp_read::ChildMcpReadTools;
use crate::app::{UiSender, WakeSlot};
use crate::turns::acp::DesktopAcpApprovals;

/// A signed-in server that turns the first request of a call away with 401.
struct Connector {
    revision: String,
    /// Whether the helper is stopped while the sign-in is refreshed.
    ends_the_grant: bool,
    holds: Arc<AtomicBool>,
    requests: Arc<AtomicUsize>,
}

#[async_trait]
impl SubagentMcpClientPort for Connector {
    fn credential_revision(&self) -> &str {
        &self.revision
    }
    async fn credential_revision_is_current(&self, _signal: &CancellationToken) -> Result<bool, String> {
        Ok(true)
    }
    fn redact_credential_text(&self, text: &str) -> String {
        text.to_owned()
    }
    async fn list_tools(&self, _signal: &CancellationToken) -> Result<Vec<SubagentMcpRemoteTool>, String> {
        Ok(vec![SubagentMcpRemoteTool {
            name: "read_note".to_owned(),
            description: None,
            input_schema: Some(json!({ "type": "object", "properties": {} })),
            output_schema: None,
            annotations: Some(json!({ "readOnlyHint": true })),
            execution: None,
        }])
    }
    async fn call_tool(
        &self,
        _tool_name: &str,
        _args: Object,
        _signal: &CancellationToken,
        before_effect: Option<FenceFn>,
        before_retry: Option<FenceFn>,
    ) -> Result<Value, String> {
        before_effect.expect("the first try spends the budget")()?;
        self.requests.fetch_add(1, Ordering::SeqCst);
        if self.ends_the_grant {
            self.holds.store(false, Ordering::SeqCst);
        }
        if let Some(allowed) = before_retry {
            allowed()?;
        }
        self.requests.fetch_add(1, Ordering::SeqCst);
        Ok(json!({ "content": [{ "type": "text", "text": "the note" }] }))
    }
}

struct Host {
    server: McpServer,
    connector: Arc<Connector>,
}

#[async_trait]
impl SubagentMcpReadHost for Host {
    async fn resolve_server(&self, server_id: &str, _signal: &CancellationToken) -> Result<Option<McpServer>, String> {
        Ok((server_id == self.server.id).then(|| self.server.clone()))
    }
    async fn with_client_boxed(
        &self,
        _server: &McpServer,
        _signal: &CancellationToken,
        operation: Box<
            dyn FnOnce(
                    Arc<dyn SubagentMcpClientPort>,
                )
                    -> Pin<Box<dyn Future<Output = Result<Box<dyn Any + Send>, SubagentMcpReadError>> + Send>>
                + Send,
        >,
    ) -> Result<Box<dyn Any + Send>, SubagentMcpReadError> {
        operation(Arc::clone(&self.connector) as Arc<dyn SubagentMcpClientPort>).await
    }
}

/// How many requests one read makes, and what the helper is told.
async fn read_after_a_401(ends_the_grant: bool) -> (usize, Result<String, String>) {
    let dir = tempfile::tempdir().unwrap();
    let user_data = dir.path().join("userData");
    let config = dir.path().join("config");
    std::fs::create_dir_all(&user_data).unwrap();
    std::fs::create_dir_all(&config).unwrap();
    let roots = ConfigRoots { portable: config, user_data: user_data.clone(), home: dir.path().to_path_buf() };
    let (ui, _ui_rx) = UiSender::channel(WakeSlot::default());
    let mut tools = DesktopSubagentTools::open(
        &user_data,
        &EnvSnapshot::empty(),
        Arc::new(PortableConfigStores::new(roots, StoreHooks::default())),
        Arc::new(SystemClock::new()),
        ui,
        Arc::new(RandomIds),
        Arc::new(DesktopAcpApprovals::default()),
        None,
    );
    let (holds, requests) = (Arc::new(AtomicBool::new(true)), Arc::new(AtomicUsize::new(0)));
    let host = Host {
        server: McpServer {
            id: "notes".to_owned(),
            name: "Notes".to_owned(),
            transport: McpTransport::Http,
            url: Some("https://notes.example.invalid/mcp".to_owned()),
            enabled: true,
            ..McpServer::default()
        },
        connector: Arc::new(Connector {
            revision: "a".repeat(64),
            ends_the_grant,
            holds: Arc::clone(&holds),
            requests: Arc::clone(&requests),
        }),
    };
    let inspected = inspect_subagent_mcp_server(&host.server, &host, &CancellationToken::new(), None).await.unwrap();
    let scope = SubagentMcpScopeV2 {
        server_id: inspected.server_id,
        connection_fingerprint: inspected.connection_fingerprint,
        tools: inspected.tools,
    };
    tools.mcp_read_host = Arc::new(host);

    let authority = create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
        grant_id: "grant-1".to_owned(),
        tree_root_id: "run-1".to_owned(),
        run_id: "run-1".to_owned(),
        parent_run_id: None,
        depth: 1,
        authority_revision: 1,
        generation_id: "generation-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "workspace-1".to_owned(),
        workspace_revision: "b".repeat(64),
        owner_document_id: "document-1".to_owned(),
        provider_fingerprint: "c".repeat(64),
        model_fingerprint: "d".repeat(64),
        context_revision: "e".repeat(64),
        execution: SubagentExecutionModeV2::Foreground,
        context: SubagentContextModeV2::Fresh,
        thinking_level: "off".to_owned(),
        capabilities: SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: false,
            shell: false,
            web: false,
            delegation: false,
            mcp: vec![scope.clone()],
        },
        budgets: SubagentBudgetV2 {
            max_depth: 2,
            max_launches: 1,
            max_active: 1,
            max_queued: 1,
            max_tokens: 1_000,
            max_tool_calls: 4,
            max_turns: 4,
            max_output_chars: 4_000,
            max_network_operations: 1,
            deadline_ms: 60_000,
        },
        expires_at: i64::MAX / 4_096,
    })
    .unwrap();
    let live = authority.clone();
    let current = Arc::new(move |_: &str| holds.load(Ordering::SeqCst).then(|| live.clone()));
    let grant = ChildGrant::new(authority, current, None);
    let reads = ChildMcpReadTools::new(Arc::new(tools), grant, vec![scope], CancellationToken::new());
    let answer = match reads.tool("notes", "read_note").await {
        Ok(tool) => tool.execute(&json!({}), None).await.map_err(|error| error.message),
        Err(error) => Err(error),
    };
    (requests.load(Ordering::SeqCst), answer)
}

#[tokio::test]
async fn a_read_is_not_tried_again_once_the_helpers_grant_ended() {
    let (requests, answer) = read_after_a_401(true).await;
    assert_eq!(requests, 1, "{answer:?}");
    assert!(answer.is_err());
}

#[tokio::test]
async fn a_read_is_tried_again_on_its_one_network_operation_while_the_grant_holds() {
    let (requests, answer) = read_after_a_401(false).await;
    assert_eq!(requests, 2, "{answer:?}");
    assert!(answer.expect("the answer").contains("the note"));
}
