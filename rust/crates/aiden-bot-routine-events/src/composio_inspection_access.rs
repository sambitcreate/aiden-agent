//! Offline-only access check for explicit Composio source inspection
//! (`main/services/bot-routine-events/composio-inspection-access.ts`).

use std::sync::Arc;

use aiden_bots::capability::connection_identity::is_composio_service_capability;
use aiden_bots::capability::store::BotCapabilityStore;
use aiden_bots::mcp_inventory::bot_composio_service_descriptor;
use aiden_bots::tool_authority::bot_mcp_live_tool_grant_facts;
use aiden_composio::service_tool::is_composio_service_server;
use aiden_mcp::exposure::mcp_server_offers_tools;
use aiden_mcp::server::McpServer;

use crate::connector_types::{BotConnectorWatchError, ConnectorWatchErrorCode};
use crate::util::{AbortSignal, BoxFuture};

pub struct ComposioInspectionAccessPorts {
    pub store: Arc<BotCapabilityStore>,
    pub current_server: Arc<dyn Fn(String) -> BoxFuture<'static, Result<Option<McpServer>, String>> + Send + Sync>,
    pub schedules_enabled: Arc<dyn Fn() -> BoxFuture<'static, Result<bool, String>> + Send + Sync>,
    pub connection_fingerprint:
        Arc<dyn Fn(String, AbortSignal) -> BoxFuture<'static, Result<Option<String>, String>> + Send + Sync>,
}

pub struct ComposioInspectionAccess {
    ports: Arc<ComposioInspectionAccessPorts>,
}

/// `createComposioInspectionAccess`.
pub fn create_composio_inspection_access(ports: ComposioInspectionAccessPorts) -> ComposioInspectionAccess {
    ComposioInspectionAccess { ports: Arc::new(ports) }
}

fn denied() -> BotConnectorWatchError {
    BotConnectorWatchError::new(
        ConnectorWatchErrorCode::CapabilityDenied,
        "Allow Composio once and Schedules in this Bot’s current Access settings, then find sources again.",
    )
}

fn unreadable(error: impl std::fmt::Display) -> BotConnectorWatchError {
    error.to_string().into()
}

impl ComposioInspectionAccess {
    pub async fn check(
        &self,
        bot_id: &str,
        server: &McpServer,
        signal: &AbortSignal,
    ) -> Result<(), BotConnectorWatchError> {
        signal.check()?;
        let current = (self.ports.current_server)(server.id.clone()).await?;
        let Some(current) = current else { return Err(denied()) };
        if !is_composio_service_server(&current)
            || !current.enabled
            || !mcp_server_offers_tools(Some(current.exposure))
            || !current.hidden_tools.is_empty()
            || !(self.ports.schedules_enabled)().await?
        {
            return Err(denied());
        }
        let policy = self.ports.store.get_bot_policy(bot_id).map_err(unreadable)?;
        if policy.access_mode == "custom" {
            let binding = self.ports.store.get_bot_binding(bot_id).map_err(unreadable)?;
            let connection = binding
                .as_ref()
                .and_then(|binding| binding.connections.iter().find(|item| item.source_id == server.id));
            let expected = bot_mcp_live_tool_grant_facts(&bot_composio_service_descriptor()).ok_or_else(denied)?;
            let custom = policy.custom.as_ref().ok_or_else(denied)?;
            let connection = connection.filter(|connection| {
                is_composio_service_capability(&connection.source_id, connection.access_identity.as_deref())
                    && custom.connection_ids.contains(&connection.option.id)
                    && matches!(connection.tools.as_slice(), [service]
                        if service.name == expected.name && service.exact_fingerprint == expected.exact_fingerprint)
            });
            let schedules = binding.as_ref().is_some_and(|binding| {
                binding
                    .other_capabilities
                    .iter()
                    .any(|item| item.kind == "schedules" && custom.other_capability_ids.contains(&item.option.id))
            });
            let Some(connection) = connection.filter(|_| schedules) else { return Err(denied()) };
            // The live credential is looked at only once the saved grant allows this source.
            let fingerprint = (self.ports.connection_fingerprint)(server.id.clone(), signal.clone()).await?;
            if fingerprint.as_deref() != Some(connection.connection_fingerprint.as_str()) {
                return Err(denied());
            }
            if self.ports.store.get_bot_policy(bot_id).map_err(unreadable)?.revision != policy.revision {
                return Err(denied());
            }
        }
        signal.check()?;
        Ok(())
    }
}
