//! Bot-only `suggest_connection` tool and connect-card readiness:
//! `main/services/bot-runtime-tools/suggest-connection.ts`, `renderer/shared/bot-connections.ts` and the
//! pending-card check of `main/services/bot-runtime/bot-tool-candidates.ts`.
//!
//! The tool appends a typed connect card to the Bot's chat so the person can choose to connect an app.
//! It never connects anything itself.

use std::sync::Arc;

use aiden_approvals::coordinator::AbortSignal;
use aiden_json::json;
use aiden_mcp::catalog::{ConnectorCatalogEntry, McpPresetAuth, get_connector_catalog_entry};
use aiden_mcp::exposure::mcp_server_offers_tools;
use aiden_mcp::presets::{McpPresetHost, assert_mcp_preset_server, get_mcp_preset, preset_server_id};
use aiden_mcp::server::McpServer;
use aiden_shared::js::{is_js_whitespace, trim as js_trim};
use aiden_tools::seam::{ReplayPolicy, ToolContent, ToolError, ToolResult, ToolSpec};
use serde::{Deserialize, Serialize};

/// `SUGGEST_CONNECTION_TOOL_NAME`.
pub const SUGGEST_CONNECTION_TOOL_NAME: &str = "suggest_connection";
/// `CONNECT_CARD_REASON_MAX_CHARS`.
pub const CONNECT_CARD_REASON_MAX_CHARS: usize = 280;
/// `BOT_CONNECT_CARD_ENTRY_KIND`: a connect card in the Bot's chat.
pub const CONNECT_CARD_ENTRY_KIND: &str = "aiden.connect-card";

const DESCRIPTION: &str = "Show the person a card offering to connect an app (for example Gmail, Google Calendar, Notion, or Composio for 500+ apps) when that would clearly help with what they asked. The card has a Connect button and a Not now button; you do not connect anything yourself. Give one short, plain reason written to the person. Do not suggest an app that is already connected or that they turned down. Mention a missing app at most once: if the person doesn't connect it, don't suggest it or bring it up again.";

/// `COMPOSIO_APPS`: apps people ask for by name that Aiden reaches through Composio.
pub const COMPOSIO_APPS: [(&str, &str); 6] = [
    ("gmail", "Gmail"),
    ("google-calendar", "Google Calendar"),
    ("outlook-email", "Outlook Email"),
    ("outlook-calendar", "Outlook Calendar"),
    ("slack", "Slack"),
    ("teams", "Teams"),
];

/// Where the preset setup flow starts for a suggestion (`BotConnectionSetupEntry`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind")]
pub enum ConnectionSetupEntry {
    /// The suggestion is itself a connector preset.
    #[serde(rename = "mcp-preset", rename_all = "camelCase")]
    McpPreset {
        /// The preset.
        preset_id: String,
    },
    /// Aiden cannot sign in to this app directly; Composio's preset covers it.
    #[serde(rename = "composio", rename_all = "camelCase")]
    Composio {
        /// Always `composio`.
        preset_id: &'static str,
        /// The app's name.
        app_name: String,
    },
}

/// `BotConnectionSuggestion`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionSuggestion {
    /// Catalog id.
    pub plugin_id: String,
    /// Full display name, used in "Connect {name}".
    pub name: String,
    /// Icon id.
    pub icon_id: String,
    /// Where setup starts.
    pub setup_entry: ConnectionSetupEntry,
}

/// `connectionSuggestionFor`: a connector that can be set up now, or an app Composio covers. A
/// connector served by a Mac app is set up in Settings only.
pub fn connection_suggestion_for(plugin_id: &str) -> Option<ConnectionSuggestion> {
    let suggestion = |name: &str, setup_entry| ConnectionSuggestion {
        plugin_id: plugin_id.to_owned(),
        name: name.to_owned(),
        icon_id: plugin_id.to_owned(),
        setup_entry,
    };
    if let Some((_, name)) = COMPOSIO_APPS.iter().find(|(id, _)| *id == plugin_id) {
        return Some(suggestion(
            name,
            ConnectionSetupEntry::Composio { preset_id: "composio", app_name: (*name).to_owned() },
        ));
    }
    let entry =
        get_connector_catalog_entry(plugin_id).filter(|entry| entry.is_available() && entry.mac_app.is_none())?;
    Some(suggestion(&entry.name, ConnectionSetupEntry::McpPreset { preset_id: entry.id }))
}

/// The Aiden connection (MCP server id) a suggestion stands for (`connectionSourceIdFor`), which is
/// what a Custom-access Bot's selection names. Composio apps have none of their own.
pub fn connection_source_id_for(plugin_id: &str) -> Option<String> {
    match connection_suggestion_for(plugin_id)?.setup_entry {
        ConnectionSetupEntry::McpPreset { preset_id } => Some(preset_server_id(&preset_id)),
        ConnectionSetupEntry::Composio { .. } => None,
    }
}

/// `BotConnectionReadinessDeps`.
pub struct BotConnectionReadinessDeps {
    /// The saved MCP servers.
    pub list_servers: Box<dyn Fn() -> Vec<McpServer> + Send + Sync>,
    /// The preset's API key is saved for this exact server configuration.
    pub has_preset_key: Box<dyn Fn(&McpServer) -> bool + Send + Sync>,
    /// OAuth tokens are saved for this server's current authorization binding.
    pub has_oauth_tokens: Box<SavedOAuthTokensFn>,
    /// The computer a preset is checked against.
    pub host: McpPresetHost,
}

/// Whether OAuth tokens are saved for a server and its catalog entry.
pub type SavedOAuthTokensFn = dyn Fn(&McpServer, &ConnectorCatalogEntry) -> bool + Send + Sync;

/// `isBotConnectionReady`: the plugin's own preset is saved, valid, switched on and signed in. Apps
/// reached through Composio are never reported connected: Aiden cannot see which ones it has linked.
pub fn is_bot_connection_ready(plugin_id: &str, deps: &BotConnectionReadinessDeps) -> bool {
    let Some(ConnectionSetupEntry::McpPreset { preset_id }) =
        connection_suggestion_for(plugin_id).map(|suggestion| suggestion.setup_entry)
    else {
        return false;
    };
    let Some(preset) = get_mcp_preset(&preset_id) else { return false };
    let server_id = preset_server_id(&preset_id);
    let servers = (deps.list_servers)();
    let Some(server) =
        servers.iter().find(|server| server.id == server_id && server.preset_id.as_deref() == Some(&preset_id))
    else {
        return false;
    };
    // Switched off for the model: the Bot cannot use it, so it is not connected for the Bot.
    if !server.enabled || !mcp_server_offers_tools(Some(server.exposure)) || server.is_workspace_only() {
        return false;
    }
    if assert_mcp_preset_server(server, &deps.host).is_err() {
        return false;
    }
    match preset.auth {
        McpPresetAuth::None => true,
        McpPresetAuth::ApiKey { .. } => (deps.has_preset_key)(server),
        McpPresetAuth::OAuth => (deps.has_oauth_tokens)(server, &preset),
    }
}

/// `ConnectCardStatus`. `NeedsAccess` is derived for the desktop only, never stored or sent to phones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectCardStatus {
    /// Waiting for the person.
    Pending,
    /// Connected and usable by this Bot.
    Connected,
    /// The person chose Not now.
    Dismissed,
    /// Connected in Aiden, but this Bot's access leaves it out.
    NeedsAccess,
}

/// The stored entry's `type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConnectCardType {
    /// `connect_card`.
    #[serde(rename = "connect_card")]
    ConnectCard,
}

/// `ConnectCardEntry`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectCardEntry {
    /// Always `connect_card`.
    #[serde(rename = "type")]
    pub kind: ConnectCardType,
    /// Plugin id.
    pub plugin_id: String,
    /// One-line reason.
    pub reason: String,
    /// Status.
    pub status: ConnectCardStatus,
}

type PluginCheck = Arc<dyn Fn(&str) -> bool + Send + Sync>;
type BotPluginCheck = Arc<dyn Fn(&str, &str) -> bool + Send + Sync>;
type AppendConnectCard = Arc<dyn Fn(&str, ConnectCardEntry) -> Result<(), String> + Send + Sync>;
type PendingCardCheck = Arc<dyn Fn(&str, &str) -> Result<bool, String> + Send + Sync>;

/// `ConnectCardStatusDeps`.
pub struct ConnectCardStatusDeps {
    /// The plugin is usable in Aiden.
    pub is_connected: PluginCheck,
    /// `(bot, source)`: this Bot's own (Custom) access leaves the connection out.
    pub bot_lacks_connection: BotPluginCheck,
    /// `(bot, plugin)`: the person chose Not now.
    pub is_dismissed: BotPluginCheck,
}

/// `resolveConnectCardStatus`: what a pending card shows now. Remote shows `NeedsAccess` as pending.
pub fn resolve_connect_card_status(
    bot_id: &str,
    card: &ConnectCardEntry,
    deps: &ConnectCardStatusDeps,
) -> ConnectCardStatus {
    let dismissed = || (deps.is_dismissed)(bot_id, &card.plugin_id);
    if (deps.is_connected)(&card.plugin_id) {
        let lacks = connection_source_id_for(&card.plugin_id)
            .is_some_and(|source| (deps.bot_lacks_connection)(bot_id, &source));
        if !lacks {
            return ConnectCardStatus::Connected;
        }
        // Not now on "Add to this Bot" settles the card without granting anything.
        return if dismissed() { ConnectCardStatus::Dismissed } else { ConnectCardStatus::NeedsAccess };
    }
    if dismissed() { ConnectCardStatus::Dismissed } else { card.status }
}

/// `SuggestConnectionStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SuggestConnectionStatus {
    /// Card shown.
    Suggested,
    /// Already connected and usable.
    AlreadyConnected,
    /// Connected for the Bot but narrowed out of this chat.
    ChatRestricted,
    /// Turned down earlier.
    Dismissed,
    /// A card already waits in the chat.
    Pending,
    /// Not an app Aiden can connect.
    UnknownPlugin,
}

impl SuggestConnectionStatus {
    /// The value in the result's details.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Suggested => "suggested",
            Self::AlreadyConnected => "already_connected",
            Self::ChatRestricted => "chat_restricted",
            Self::Dismissed => "dismissed",
            Self::Pending => "pending",
            Self::UnknownPlugin => "unknown_plugin",
        }
    }
}

/// `SuggestConnectionDeps`. Every check takes the plugin id.
#[derive(Clone)]
pub struct SuggestConnectionDeps {
    /// The plugin (or the preset that covers it) is already set up.
    pub is_connected: PluginCheck,
    /// Set up in Aiden but left out of this Bot's access: the card offers "Add to this Bot".
    pub bot_lacks_connection: Option<BotPluginCheck>,
    /// In the Bot's access but left out of this chat's narrower one: no card can change that.
    pub chat_lacks_connection: Option<BotPluginCheck>,
    /// The person chose Not now for this plugin on this Bot.
    pub is_dismissed: BotPluginCheck,
    /// Append a card to the Bot's chat.
    pub append_connect_card: AppendConnectCard,
    /// The chat already shows a pending card for the plugin.
    pub has_pending_card: Option<PendingCardCheck>,
}

fn one_line(value: &str) -> String {
    let flat = value.split(is_js_whitespace).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= CONNECT_CARD_REASON_MAX_CHARS {
        return flat;
    }
    let kept: String = flat.chars().take(CONNECT_CARD_REASON_MAX_CHARS - 1).collect();
    format!("{}…", kept.trim_end_matches(is_js_whitespace))
}

fn result(status: SuggestConnectionStatus, plugin_id: &str, text: String) -> ToolResult {
    ToolResult {
        content: vec![ToolContent::Text(text)],
        structured_content: None,
        details: json!({ "status": status.as_str(), "pluginId": plugin_id }),
    }
}

fn check_aborted(signal: Option<&AbortSignal>) -> Result<(), ToolError> {
    if signal.is_some_and(AbortSignal::aborted) {
        return Err(ToolError { message: "The suggestion was cancelled.".to_owned(), aborted: true });
    }
    Ok(())
}

fn suggest(
    bot_id: &str,
    deps: &SuggestConnectionDeps,
    arguments: &aiden_json::Value,
    signal: Option<&AbortSignal>,
) -> Result<ToolResult, ToolError> {
    let field = |name: &str| {
        arguments
            .as_object()
            .and_then(|object| object.get(name))
            .and_then(aiden_json::Value::as_str)
            .filter(|value| !js_trim(value).is_empty())
    };
    let plugin_id = field("pluginId").ok_or_else(|| ToolError::new("A pluginId is required."))?;
    let reason = field("reason").ok_or_else(|| ToolError::new("A reason is required."))?;
    check_aborted(signal)?;
    let Some(suggestion) = connection_suggestion_for(js_trim(plugin_id)) else {
        return Ok(result(
            SuggestConnectionStatus::UnknownPlugin,
            plugin_id,
            format!("\"{plugin_id}\" isn't an app Aiden can connect. Don't suggest it."),
        ));
    };
    let (id, name) = (suggestion.plugin_id.as_str(), suggestion.name.as_str());
    let lacks = |check: &Option<BotPluginCheck>| check.as_ref().is_some_and(|check| check(bot_id, id));
    let connected = (deps.is_connected)(id);
    let needs_access = connected && lacks(&deps.bot_lacks_connection);
    if connected && !needs_access {
        return Ok(if lacks(&deps.chat_lacks_connection) {
            result(
                SuggestConnectionStatus::ChatRestricted,
                id,
                format!(
                    "{name} is connected and in your Bot access, but this chat's own access was narrowed and leaves it out, so you can't use it here. Tell the person; a card can't change this chat's access."
                ),
            )
        } else {
            result(
                SuggestConnectionStatus::AlreadyConnected,
                id,
                format!("{name} is already connected. Use it instead of suggesting it."),
            )
        });
    }
    if (deps.is_dismissed)(bot_id, id) {
        return Ok(result(
            SuggestConnectionStatus::Dismissed,
            id,
            format!("The person chose Not now for {name}. Don't suggest it again."),
        ));
    }
    if let Some(pending) = &deps.has_pending_card
        && pending(bot_id, id).map_err(ToolError::new)?
    {
        return Ok(result(
            SuggestConnectionStatus::Pending,
            id,
            format!("A card to connect {name} is already waiting in the chat."),
        ));
    }
    check_aborted(signal)?;
    let card = ConnectCardEntry {
        kind: ConnectCardType::ConnectCard,
        plugin_id: id.to_owned(),
        reason: one_line(reason),
        status: ConnectCardStatus::Pending,
    };
    (deps.append_connect_card)(bot_id, card).map_err(ToolError::new)?;
    Ok(result(
        SuggestConnectionStatus::Suggested,
        id,
        if needs_access {
            format!(
                "{name} is connected in Aiden, but your access doesn't include it. Showed a card so the person can add it to you. Wait for them to add it or choose Not now."
            )
        } else {
            format!("Showed a card to connect {name}. Wait for the person to connect it or choose Not now.")
        },
    ))
}

/// `createSuggestConnectionTool`.
pub fn suggest_connection_tool(bot_id: impl Into<String>, deps: SuggestConnectionDeps) -> ToolSpec {
    let bot_id = bot_id.into();
    let mut tool = ToolSpec::new(
        SUGGEST_CONNECTION_TOOL_NAME,
        Arc::new(move |call, signal| suggest(&bot_id, &deps, &call.arguments, signal)),
    );
    tool.label = "Suggest Connection".to_owned();
    tool.description = DESCRIPTION.to_owned();
    tool.parameters = json!({
        "type": "object",
        "required": ["pluginId", "reason"],
        "properties": {
            "pluginId": {
                "type": "string",
                "description": "Catalog id, for example gmail, google-calendar, notion, outlook-email, or composio.",
            },
            "reason": {
                "type": "string",
                "description": "One short sentence to the person explaining why connecting helps.",
            },
        },
    });
    tool.replay = Some(ReplayPolicy::Never);
    tool
}

/// One entry of the calling conversation, as `has_pending_connect_card` reads it.
#[derive(Debug, Clone)]
pub struct BotCallLogEntry {
    /// Monotonic id.
    pub id: u64,
    /// Entry kind.
    pub kind: String,
    /// The first entry a compaction (or any entry that moves the head) still shows.
    pub head: Option<u64>,
    /// Entry payload.
    pub data: aiden_json::Value,
}

/// `connectCardPending`: whether the newest card for `plugin_id` the chat still shows is waiting.
/// `newest_first` is the calling conversation; entries before its current head are out of the chat.
pub fn has_pending_connect_card(newest_first: &[BotCallLogEntry], plugin_id: &str) -> bool {
    let mut head = None;
    for entry in newest_first {
        if head.is_some_and(|head| entry.id < head) {
            break;
        }
        if entry.kind == CONNECT_CARD_ENTRY_KIND {
            let field = |name: &str| entry.data.as_object().and_then(|card| card.get(name));
            if field("pluginId").and_then(aiden_json::Value::as_str) == Some(plugin_id) {
                return field("status").is_none_or(|status| status.as_str() == Some("pending"));
            }
        }
        head = head.or(entry.head);
    }
    false
}
