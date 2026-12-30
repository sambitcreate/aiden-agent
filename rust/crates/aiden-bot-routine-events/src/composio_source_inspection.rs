//! Explicit foreground Composio source inspection
//! (`main/services/bot-routine-events/composio-source-inspection.ts`).

use std::sync::Arc;
use std::time::Duration;

use aiden_bots::mcp_inventory::bot_composio_service_descriptor;
use aiden_bots::runtime_authority::BotRuntimeConnectionAuthority;
use aiden_bots::tool_authority::bot_mcp_live_tool_matches_grant;
use aiden_composio::service_tool::{COMPOSIO_SERVICE_TOOL_NAME, is_composio_service_server};
use aiden_json::Value;
use aiden_mcp::server::McpServer;
use async_trait::async_trait;

use crate::connector_operation::{AdmittedSource, HostCheck, OwnedLease, client_output, plain_check, race_operation};
pub use crate::connector_operation::{BotConnectorMcpClientPort, ClientAction, ClientOutput, HostResult};
use crate::connector_source_admission::BotConnectorSourceAdmission;
use crate::connector_types::{BotConnectorWatchError, Refusals};
use crate::connector_watch_composio_probe::{
    ComposioWatchProbeKind, ComposioWatchProbePage, ComposioWatchProbePort, ComposioWatchProbeResult,
    ComposioWatchProbeTool, InspectComposioWatchOptions, inspect_composio_watch_schemas,
    public_composio_watch_probe_result,
};
use crate::mcp_inventory::COMPOSIO_WATCH_INVENTORY_LIMITS;
use crate::runtime_scope::{CheckFn, ForegroundLifetime, run_foreground_scope};
use crate::util::{AbortSignal, BoxFuture};

/// Ports for [`create_composio_source_inspection`].
pub struct ComposioSourceInspectionPorts {
    pub has_existing_connector: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    pub preflight: Arc<dyn Fn(String, McpServer, AbortSignal) -> BoxFuture<'static, HostResult<()>> + Send + Sync>,
    pub admit: Arc<dyn Fn(String, String) -> BoxFuture<'static, HostResult<BotConnectorSourceAdmission>> + Send + Sync>,
    pub connection: Arc<
        dyn Fn(
                BotConnectorSourceAdmission,
                String,
                Arc<dyn BotConnectorMcpClientPort>,
            ) -> BoxFuture<'static, HostResult<BotRuntimeConnectionAuthority>>
            + Send
            + Sync,
    >,
    pub with_client:
        Arc<dyn Fn(McpServer, AbortSignal, ClientAction) -> BoxFuture<'static, HostResult<ClientOutput>> + Send + Sync>,
    /// The host serializes publication with Bot mutation and deletion, and writes only structural
    /// evidence.
    pub publish:
        Arc<dyn Fn(String, ComposioWatchProbeResult, CheckFn) -> BoxFuture<'static, HostResult<()>> + Send + Sync>,
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    /// Tests may shorten, never extend, the whole-operation deadline (1..=15_000 ms).
    pub timeout_ms: Option<i64>,
}

/// Inspects Composio watch schemas in the foreground. Only the host's explicit Find sources path
/// builds one, never a watch read adapter.
pub struct ComposioSourceInspection {
    ports: Arc<ComposioSourceInspectionPorts>,
}

/// `createComposioSourceInspection`.
pub fn create_composio_source_inspection(ports: ComposioSourceInspectionPorts) -> ComposioSourceInspection {
    ComposioSourceInspection { ports: Arc::new(ports) }
}

impl ComposioSourceInspection {
    pub async fn inspect(
        &self,
        bot_id: &str,
        server: McpServer,
        signal: AbortSignal,
        assert_active: CheckFn,
    ) -> HostResult<String> {
        let timeout_ms = self.ports.timeout_ms.unwrap_or(15_000);
        let timeout_ms = u64::try_from(timeout_ms).ok().filter(|timeout_ms| (1..=15_000).contains(timeout_ms));
        let Some(timeout_ms) = timeout_ms else {
            return Err(BotConnectorWatchError::invalid("Invalid Composio inspection deadline."));
        };
        let deadline = AbortSignal::timeout(Duration::from_millis(timeout_ms));
        let operation_signal = AbortSignal::any(&[signal.clone(), deadline.clone()]);
        let lease = OwnedLease::default();
        let foreground: HostCheck = {
            let (ports, bot_id, server) = (self.ports.clone(), bot_id.to_owned(), server.clone());
            let signal = operation_signal.clone();
            Arc::new(move || {
                let active = assert_active.clone();
                let (ports, bot_id, server) = (ports.clone(), bot_id.clone(), server.clone());
                let signal = signal.clone();
                Box::pin(async move {
                    signal.check()?;
                    active().await?;
                    (ports.preflight)(bot_id, server, signal.clone()).await?;
                    signal.check()?;
                    Ok(())
                })
            })
        };
        let refusals = Refusals::default();
        let lifetime = ForegroundLifetime::new(operation_signal.clone(), plain_check(&foreground, &refusals));
        let work = inspect(
            self.ports.clone(),
            bot_id.to_owned(),
            server,
            operation_signal.clone(),
            foreground,
            lease.clone(),
            refusals.clone(),
        );
        let result = race_operation(&operation_signal, &lease, run_foreground_scope(lifetime, work)).await;
        if result.is_err() && deadline.is_aborted() && !signal.is_aborted() {
            return Err(BotConnectorWatchError::unavailable(
                "Composio inspection timed out. Try again in the foreground.",
            ));
        }
        result.map_err(|error| refusals.restore(error))
    }
}

async fn inspect(
    ports: Arc<ComposioSourceInspectionPorts>,
    bot_id: String,
    server: McpServer,
    signal: AbortSignal,
    foreground: HostCheck,
    lease: OwnedLease,
    refusals: Refusals,
) -> HostResult<String> {
    if !is_composio_service_server(&server) {
        return Err(BotConnectorWatchError::unavailable(
            "Restore the catalog Composio connection in Settings → Skills & Connectors → Connectors.",
        ));
    }
    if !(ports.has_existing_connector)(&server.id) {
        return Err(BotConnectorWatchError::unavailable(
            "Connect Composio in Settings → Skills & Connectors → Connectors, then find sources again.",
        ));
    }
    foreground().await?;
    let held = (ports.admit)(bot_id.clone(), server.id.clone()).await?;
    lease.hold(&held);
    signal.check()?;
    let source = AdmittedSource {
        signal: AbortSignal::any(&[signal, held.signal.clone()]),
        held,
        active: foreground,
        recheck: Arc::new(|| Box::pin(std::future::ready(Ok(())))),
        refusals,
    };
    let (with_client, server_id) = (ports.with_client.clone(), server.id.clone());
    let combined = source.signal.clone();
    let use_client: ClientAction = Box::new(move |raw| {
        Box::pin(async move {
            let grant = (ports.connection)(source.held.clone(), server_id, raw.clone()).await?;
            source.signal.check()?;
            (source.active)().await?;
            let descriptor = bot_composio_service_descriptor();
            let service = grant.tools.iter().find(|tool| tool.name == COMPOSIO_SERVICE_TOOL_NAME);
            if !service.is_some_and(|service| bot_mcp_live_tool_matches_grant(service, Some(&descriptor))) {
                return Err(BotConnectorWatchError::capability_denied(
                    "Allow Composio once in this Bot’s Access settings, then find sources again.",
                ));
            }
            let options = InspectComposioWatchOptions {
                kind: ComposioWatchProbeKind::Both,
                signal: Some(source.signal.clone()),
                now: ports.now.clone(),
                timeout_ms: None,
            };
            let result = inspect_composio_watch_schemas(&ProbePort { raw, source: source.clone() }, options).await;
            source.current().await?;
            let message = public_composio_watch_probe_result(&result).message;
            (ports.publish)(bot_id, result, plain_check(&source.current_check(), &source.refusals)).await?;
            Ok(Box::new(message) as ClientOutput)
        })
    });
    client_output(with_client(server, combined, use_client).await?)
}

/// The probe's fixed metadata reads on one admitted client.
struct ProbePort {
    raw: Arc<dyn BotConnectorMcpClientPort>,
    source: AdmittedSource,
}

#[async_trait]
impl ComposioWatchProbePort for ProbePort {
    fn foreground(&self) -> bool {
        true
    }

    async fn assert_current(&self, call_signal: &AbortSignal) -> Result<(), String> {
        call_signal.check()?;
        self.source.assert_current().await?;
        call_signal.check()
    }

    async fn list_tools(
        &self,
        cursor: Option<&str>,
        call_signal: &AbortSignal,
    ) -> Result<ComposioWatchProbePage, String> {
        if cursor.is_some() {
            return self.source.refuse("Composio’s tool information was incomplete.");
        }
        self.assert_current(call_signal).await?;
        let tools = self.raw.list(Some(COMPOSIO_WATCH_INVENTORY_LIMITS)).await?;
        self.assert_current(call_signal).await?;
        let tools = tools.iter().map(aiden_json::to_value).collect::<Result<Vec<Value>, _>>();
        Ok(ComposioWatchProbePage { tools: tools.map_err(|error| error.to_string())?, next_cursor: None })
    }

    async fn call(
        &self,
        tool: ComposioWatchProbeTool,
        args: &Value,
        call_signal: &AbortSignal,
    ) -> Result<Value, String> {
        self.assert_current(call_signal).await?;
        self.raw.call(tool.as_str(), args.clone()).await
    }
}
