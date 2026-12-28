//! What a Bot's connector watches and its phone notices reach outside themselves
//! (`connector-host-main.ts`, `botConnectorSourceSelectionIds` in `bot-capability-services-main.ts` and
//! `issueKind` in `aiden-remote-service-main.ts`).

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use aiden_bot_routine_events::connector_types::BotConnectorWatchBinding;
use aiden_bots::capability::bindings::create_bot_capability_opaque_id_mint;
use aiden_bots::capability::catalog_core::{BotCapabilityOpaqueIdMint, OpaqueNamespace};
use aiden_bots::capability::connection_identity::{
    COMPOSIO_SERVICE_ACCESS_IDENTITY, COMPOSIO_SERVICE_SERVER_ID, bot_connection_capability_identity,
};
use aiden_bots::capability_key_store::BotCapabilityOpaqueKeyStore;
use aiden_chat_orchestration::mcp::McpManager;

use super::runtime::DesktopBotRuntime;

/// The ids a chat's reduced access uses for one connector and for Schedules.
pub type SourceSelectionIds =
    Arc<dyn Fn(&str) -> Pin<Box<dyn Future<Output = Result<Option<(String, String)>, String>> + Send>> + Send + Sync>;

/// Keeps an open connection from closing as idle until the returned function runs.
pub type RetainConnector = Arc<dyn Fn(&BotConnectorWatchBinding) -> Option<Arc<dyn Fn() + Send + Sync>> + Send + Sync>;

/// Mints the ids with the profile's own key, so they match only what that chat was really allowed.
pub fn source_selection_ids(service_dir: PathBuf) -> SourceSelectionIds {
    Arc::new(move |server_id| {
        let store = BotCapabilityOpaqueKeyStore::at(service_dir.clone());
        let access = (server_id == COMPOSIO_SERVICE_SERVER_ID).then_some(COMPOSIO_SERVICE_ACCESS_IDENTITY);
        let connection = bot_connection_capability_identity(server_id, access);
        Box::pin(async move {
            let mint = tokio::task::spawn_blocking(move || {
                let key = store.load().map_err(|error| error.to_string())?;
                create_bot_capability_opaque_id_mint(&key).map_err(|error| error.to_string())
            });
            let mint = mint.await.map_err(|error| error.to_string())??;
            let digest = "0".repeat(64);
            Ok(Some((
                mint.mint(OpaqueNamespace::Connection, &connection, &digest),
                mint.mint(OpaqueNamespace::Other, "schedules", &digest),
            )))
        })
    })
}

/// A watch between two checks keeps its connection. It never opens one.
pub fn retain_connector(mcp: &Arc<McpManager>) -> RetainConnector {
    let mcp = Arc::clone(mcp);
    Arc::new(move |binding| {
        let release = mcp.retain_existing_connector(&binding.server_id)?;
        Some(Arc::new(release))
    })
}

/// Reads the kind of one saved issue of a Bot.
pub type IssueKindOf = dyn Fn(&str, &str) -> Result<Option<String>, String> + Send + Sync;

/// The kind of a saved issue, for notices from before they named the capability their card needs.
pub fn issue_kind(bots: Arc<DesktopBotRuntime>) -> Arc<IssueKindOf> {
    Arc::new(move |bot_id, issue_id| {
        let issue = bots.services.issues.list(bot_id, false)?.into_iter().find(|issue| issue.id == issue_id);
        let kind = issue.map(|issue| serde_json::to_value(issue.kind)).transpose().map_err(|e| e.to_string())?;
        Ok(kind.and_then(|kind| kind.as_str().map(str::to_owned)))
    })
}
