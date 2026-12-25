//! One child's read-only MCP tools: each server is inspected once, on its first call. Every call
//! still re-checks the live tool.

use std::sync::Arc;

use aiden_subagent_tools::mcp::read::ReadOnlySubagentMcpTool;
use aiden_subagents::authority_v2::SubagentMcpScopeV2;
use tokio::sync::OnceCell;
use tokio_util::sync::CancellationToken;

use super::DesktopSubagentTools;
use super::child_grant::ChildGrant;

/// The read tools a child was granted, built per server when first used.
pub struct ChildMcpReadTools {
    tools: Arc<DesktopSubagentTools>,
    grant: ChildGrant,
    signal: CancellationToken,
    servers: Vec<(SubagentMcpScopeV2, OnceCell<Vec<ReadOnlySubagentMcpTool>>)>,
}

impl ChildMcpReadTools {
    /// Keeps `scopes` for one child; contacts no server yet.
    #[must_use]
    pub fn new(
        tools: Arc<DesktopSubagentTools>,
        grant: ChildGrant,
        scopes: Vec<SubagentMcpScopeV2>,
        signal: CancellationToken,
    ) -> Self {
        Self { tools, grant, signal, servers: scopes.into_iter().map(|scope| (scope, OnceCell::new())).collect() }
    }

    /// Whether the child was granted this tool for reading.
    #[must_use]
    pub fn grants(&self, server_id: &str, tool_name: &str) -> bool {
        self.servers
            .iter()
            .any(|(scope, _)| scope.server_id == server_id && scope.tools.iter().any(|t| t.tool_name() == tool_name))
    }

    /// The live tool. A failed inspection isn't kept, so the next call tries again.
    ///
    /// # Errors
    /// Returns the inspection's failure, or that the server no longer offers the tool.
    pub async fn tool(&self, server_id: &str, tool_name: &str) -> Result<&ReadOnlySubagentMcpTool, String> {
        let unavailable = || "Subagent MCP read tool is unavailable.".to_owned();
        let (scope, built) =
            self.servers.iter().find(|(scope, _)| scope.server_id == server_id).ok_or_else(unavailable)?;
        let tools = built
            .get_or_try_init(|| {
                self.tools.build_child_mcp_read_tools(&self.grant, vec![scope.clone()], self.signal.clone())
            })
            .await?;
        tools.iter().find(|tool| tool.label == tool_name).ok_or_else(unavailable)
    }
}

#[cfg(test)]
mod tests {
    use std::any::Any;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use aiden_config::{ConfigRoots, PortableConfigStores, StoreHooks};
    use aiden_core::{EnvSnapshot, RandomIds, SystemClock};
    use aiden_json::{Object, Value};
    use aiden_mcp::server::{McpServer, McpTransport};
    use aiden_subagent_tools::mcp::read::{
        FenceFn, SubagentMcpClientPort, SubagentMcpReadError, SubagentMcpReadHost, SubagentMcpRemoteTool,
        inspect_subagent_mcp_server,
    };
    use aiden_subagents::authority_v2::SubagentAuthorityV2;
    use async_trait::async_trait;

    use super::*;
    use crate::app::{UiSender, WakeSlot};
    use crate::turns::acp::DesktopAcpApprovals;

    type ReadOperation = Box<
        dyn FnOnce(
                Arc<dyn SubagentMcpClientPort>,
            )
                -> Pin<Box<dyn Future<Output = Result<Box<dyn Any + Send>, SubagentMcpReadError>> + Send>>
            + Send,
    >;

    /// A connector that refuses the first try, so its client signs in again and repeats the call.
    /// The helper's access may end in between.
    #[derive(Clone)]
    struct RefusesOnce {
        access: Arc<AtomicBool>,
        ends_between: bool,
        sent: Arc<AtomicUsize>,
        revision: String,
    }

    #[async_trait]
    impl SubagentMcpClientPort for RefusesOnce {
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
                name: "read_calendar".to_owned(),
                description: Some("Reads the calendar".to_owned()),
                input_schema: Some(aiden_json::json!({ "type": "object", "properties": {} })),
                output_schema: None,
                annotations: Some(aiden_json::json!({ "readOnlyHint": true })),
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
            before_effect.expect("a check before the call")()?;
            self.sent.fetch_add(1, Ordering::SeqCst);
            if self.ends_between {
                self.access.store(false, Ordering::SeqCst);
            }
            before_retry.expect("a check before the repeat")()?;
            self.sent.fetch_add(1, Ordering::SeqCst);
            Ok(aiden_json::json!({ "content": [{ "type": "text", "text": "Lunch at noon" }] }))
        }
    }

    #[async_trait]
    impl SubagentMcpReadHost for RefusesOnce {
        async fn resolve_server(
            &self,
            _server_id: &str,
            _signal: &CancellationToken,
        ) -> Result<Option<McpServer>, String> {
            Ok(Some(calendar()))
        }
        async fn with_client_boxed(
            &self,
            _server: &McpServer,
            _signal: &CancellationToken,
            operation: ReadOperation,
        ) -> Result<Box<dyn Any + Send>, SubagentMcpReadError> {
            operation(Arc::new(self.clone())).await
        }
    }

    fn calendar() -> McpServer {
        McpServer {
            id: "calendar".to_owned(),
            name: "Calendar".to_owned(),
            transport: McpTransport::Http,
            url: Some("https://calendar.example.test/mcp".to_owned()),
            enabled: true,
            ..McpServer::default()
        }
    }

    fn authority() -> SubagentAuthorityV2 {
        serde_json::from_value(serde_json::json!({
            "version": 2, "grantId": "grant-1", "treeRootId": "tree-1", "runId": "run-1", "depth": 1,
            "authorityRevision": 1, "generationId": "gen-1", "chatId": "chat-1", "workspaceId": "ws-1",
            "workspaceRevision": "rev-1", "ownerDocumentId": "doc-1", "providerFingerprint": "p-1",
            "modelFingerprint": "m-1", "contextRevision": "ctx-1", "execution": "foreground",
            "context": "fresh", "thinkingLevel": "off",
            "capabilities": {
                "workspaceRead": true, "workspaceWrite": false, "shell": false, "web": false,
                "delegation": false, "mcp": []
            },
            "budgets": {
                "maxLaunches": 4, "maxDepth": 2, "maxActive": 2, "maxQueued": 4, "maxTurns": 8,
                "maxToolCalls": 24, "maxOutputChars": 32_000, "maxTokens": 100_000,
                "maxNetworkOperations": 1, "deadlineMs": 60_000
            },
            "expiresAt": i64::from(u32::MAX) * 1_000
        }))
        .expect("authority")
    }

    /// Reads once through a connector that asks for a repeat; the answer, and how often it was sent.
    async fn read_calendar(ends_between: bool) -> (Result<String, String>, usize) {
        let dir = tempfile::tempdir().expect("profile");
        let roots = ConfigRoots {
            portable: dir.path().join("config"),
            user_data: dir.path().join("userData"),
            home: dir.path().to_path_buf(),
        };
        let (ui, _events) = UiSender::channel(WakeSlot::default());
        let mut tools = DesktopSubagentTools::open(
            &dir.path().join("userData"),
            &EnvSnapshot::empty(),
            Arc::new(PortableConfigStores::new(roots, StoreHooks::default())),
            Arc::new(SystemClock::new()),
            ui,
            Arc::new(RandomIds),
            Arc::new(DesktopAcpApprovals::default()),
            None,
        );
        let host = RefusesOnce {
            access: Arc::new(AtomicBool::new(true)),
            ends_between,
            sent: Arc::default(),
            revision: "a".repeat(64),
        };
        tools.mcp_read_host = Arc::new(host.clone());
        let signal = CancellationToken::new();
        let seen = inspect_subagent_mcp_server(&calendar(), &host, &signal, None)
            .await
            .map_err(|error| error.message)
            .expect("inspected");
        let scope = SubagentMcpScopeV2 {
            server_id: seen.server_id,
            connection_fingerprint: seen.connection_fingerprint,
            tools: seen.tools,
        };
        let (granted, access) = (authority(), Arc::clone(&host.access));
        let live = granted.clone();
        let grant = ChildGrant::new(
            granted,
            Arc::new(move |_run_id: &str| access.load(Ordering::SeqCst).then(|| live.clone())),
            None,
        );
        let children = ChildMcpReadTools::new(Arc::new(tools), grant, vec![scope], signal);
        let tool = children.tool("calendar", "read_calendar").await.expect("the granted tool");
        let answer = tool.execute(&aiden_json::json!({}), None).await;
        (answer.map_err(|error| error.message), host.sent.load(Ordering::SeqCst))
    }

    /// `subagent-tool-assembly.ts:137-150` `assertRetryAuthority: currentReadAuthority`: the repeat
    /// spends nothing more, and is not sent once the helper's access has ended.
    #[tokio::test]
    async fn a_repeated_read_is_sent_only_while_the_helper_still_has_access() {
        let (answer, sent) = read_calendar(false).await;
        assert!(answer.expect("the repeat is one call of the budget").contains("Lunch at noon"));
        assert_eq!(sent, 2);
        let (answer, sent) = read_calendar(true).await;
        answer.expect_err("access ended");
        assert_eq!(sent, 1, "the repeat must not go out");
    }
}
