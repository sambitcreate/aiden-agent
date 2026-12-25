//! What Settings and the Bot templates say about Bots and connectors: who uses a connector, whether
//! a Bot shows its tool activity, where Web Search grants are managed, and which suggested
//! connections are already set up.

use aiden_bots::capability::shared::CapabilityError;
use aiden_bots::suggest_connection::{ConnectionSetupEntry, connection_suggestion_for};
use aiden_bots::types::{BotChatActivityLevel, resolve_bot_chat_activity};
use aiden_feature_settings::SettingsHost as _;
use aiden_mcp::dependents::{
    BotConnection, BotConnectorBinding, McpDependent, McpServerDependents, ScheduledTaskScope,
    bots_granting_mcp_server, scheduled_tasks_using_mcp_server,
};
use aiden_mcp::server::McpServer;
use aiden_mcp::status_events::McpLiveStatus;
use aiden_shell_core::route::Route;

use super::ui::BOTS_PATH;
use crate::app::App;

/// `mcp:dependents` (`mcpServerDependents` in `main/handlers/phase2.ts`): the scheduled tasks and
/// the Bots with Custom access that name this connector.
pub(crate) fn mcp_dependents(app: &App, server_id: &str) -> McpServerDependents {
    let scopes: Vec<ScheduledTaskScope> = app
        .scheduled
        .view_state
        .tasks
        .iter()
        .map(|task| ScheduledTaskScope {
            id: task.id.clone(),
            name: task.name.clone(),
            mcp_server_ids: task.mcp_server_ids.clone(),
            mcp_server_bindings: task
                .mcp_server_bindings
                .as_ref()
                .map(|bindings| bindings.iter().map(|binding| binding.id.clone()).collect()),
        })
        .collect();
    McpServerDependents {
        schedules: scheduled_tasks_using_mcp_server(server_id, &scopes),
        bots: bots_granting(app, server_id),
    }
}

fn bots_granting(app: &App, server_id: &str) -> Vec<McpDependent> {
    if !app.services.bots.capabilities.bots {
        return Vec::new();
    }
    let bots: Vec<McpDependent> =
        app.bots_ui.cached_bots.iter().map(|bot| McpDependent { id: bot.id.clone(), name: bot.name.clone() }).collect();
    let access = &app.services.bots.runtime.capability_store;
    super::peers::run_sync(bots_granting_mcp_server(server_id, &bots, |bot_id| {
        let binding = match access.get_bot_binding(&bot_id) {
            Ok(binding) => binding,
            // A Bot without a stored policy (or a store still starting) grants nothing.
            Err(CapabilityError::Unavailable(_)) => None,
            Err(error) => {
                eprintln!("[bots] a Bot's access could not be read for its connectors: {error}");
                None
            }
        };
        let connections = binding.map(|binding| binding.connections).map(|connections| BotConnectorBinding {
            connections: connections.into_iter().map(|one| BotConnection { source_id: one.source_id }).collect(),
        });
        std::future::ready(connections)
    }))
}

/// `capabilities.bots` as Settings sees it.
pub(crate) fn bots_offered(app: &App) -> bool {
    app.settings_capabilities().bots == Some(true)
}

/// Some Bot on this computer is set to Detailed (`showsBotToolActivity` before the person chose).
pub(crate) fn some_bot_is_detailed(app: &App) -> bool {
    app.bots_ui
        .cached_bots
        .iter()
        .any(|bot| resolve_bot_chat_activity(bot.chat_activity).level == BotChatActivityLevel::Detailed)
}

/// "Manage Bot grants" and "Manage schedule grants" on the Web Search page.
pub(crate) fn open_grants(app: &mut App, target: &str) {
    match target {
        BOTS_PATH => app.navigate(Route::NotFound { pathname: BOTS_PATH.to_owned() }),
        _ => crate::hosts::scheduled::open_scheduled_view(app),
    }
}

/// The connector presets that are set up, switched on and signed in, read while Templates shows a
/// template. Readiness reads the credential store, so it is read again only when the template, the
/// connectors or their live status change, never on each frame.
#[derive(Default)]
pub(crate) struct ConnectedPresets {
    read_for: Option<(Option<String>, Vec<McpServer>, Vec<McpLiveStatus>)>,
    ids: Vec<String>,
}

/// Keep [`ConnectedPresets`] current while Templates is open.
pub(crate) fn poll_connected(app: &mut App) -> bool {
    if !app.bots_ui.create.templates_open {
        app.bots_ui.connected_presets = ConnectedPresets::default();
        return false;
    }
    let now = (
        app.bots_ui.create.templates_chosen.clone(),
        app.services.mcp.configured_servers(),
        app.services.mcp.live_statuses(),
    );
    if app.bots_ui.connected_presets.read_for.as_ref() == Some(&now) {
        return false;
    }
    let ids: Vec<String> = crate::hosts::mcp_controls::mcp_controls(app)
        .presets()
        .into_iter()
        .filter(|state| state.configured && state.enabled && state.ready)
        .map(|state| state.preset.id)
        .collect();
    let changed = ids != app.bots_ui.connected_presets.ids;
    app.bots_ui.connected_presets = ConnectedPresets { read_for: Some(now), ids };
    changed
}

/// `isConnected` in `use-connection-setup.tsx`: the suggestion's own preset is connected. Apps
/// reached through Composio are not reported: Aiden can't see inside it.
pub(crate) fn connection_connected(app: &App, plugin_id: &str) -> bool {
    match connection_suggestion_for(plugin_id).map(|suggestion| suggestion.setup_entry) {
        Some(ConnectionSetupEntry::McpPreset { preset_id }) => {
            app.bots_ui.connected_presets.ids.iter().any(|id| *id == *preset_id)
        }
        _ => false,
    }
}
