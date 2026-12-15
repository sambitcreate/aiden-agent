//! Connection suggestions for Bots (`renderer/shared/bot-connections.ts`): which connector to
//! offer, how to name it, and where its setup starts.

use super::connector_catalog::{COMPOSIO_APPS, CONNECTOR_CATALOG, is_connector_available};

/// `BotConnectionSetupEntry`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotConnectionSetupEntry {
    /// The suggestion is itself a connector preset.
    McpPreset {
        /// Catalog plugin id.
        preset_id: String,
    },
    /// Aiden cannot sign in to this app directly; Composio's preset covers it.
    Composio {
        /// Always `"composio"`.
        preset_id: String,
        /// The app's display name.
        app_name: String,
    },
}

impl BotConnectionSetupEntry {
    /// The `kind` string.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::McpPreset { .. } => "mcp-preset",
            Self::Composio { .. } => "composio",
        }
    }
}

/// `BotConnectionSuggestion`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotConnectionSuggestion {
    /// Catalog plugin id.
    pub plugin_id: String,
    /// Full display name.
    pub name: String,
    /// Icon id.
    pub icon_id: String,
    /// Where setup starts.
    pub setup_entry: BotConnectionSetupEntry,
}

/// `CONNECT_CARD_REASON_MAX_CHARS`.
pub const CONNECT_CARD_REASON_MAX_CHARS: usize = 280;

/// `ConnectCardStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConnectCardStatus {
    /// `"pending"`.
    Pending,
    /// `"connected"`.
    Connected,
    /// `"dismissed"`.
    Dismissed,
    /// `"needs_access"`.
    NeedsAccess,
}

enum SuggestionTarget {
    Preset(&'static str),
    Composio(&'static str),
}

fn suggestion_target(plugin_id: &str) -> Option<SuggestionTarget> {
    if let Some(app) = COMPOSIO_APPS.iter().find(|(id, _)| *id == plugin_id) {
        return Some(SuggestionTarget::Composio(app.1));
    }
    CONNECTOR_CATALOG
        .iter()
        .find(|entry| entry.id == plugin_id && is_connector_available(entry) && !entry.mac_app)
        .map(|entry| SuggestionTarget::Preset(entry.name))
}

/// `connectionSuggestionFor`: connectors that can be set up now, plus the apps Composio covers.
pub fn connection_suggestion_for(plugin_id: &str) -> Option<BotConnectionSuggestion> {
    let target = suggestion_target(plugin_id)?;
    let (name, setup_entry) = match target {
        SuggestionTarget::Preset(name) => {
            (name.to_owned(), BotConnectionSetupEntry::McpPreset { preset_id: plugin_id.to_owned() })
        }
        SuggestionTarget::Composio(name) => (
            name.to_owned(),
            BotConnectionSetupEntry::Composio { preset_id: "composio".to_owned(), app_name: name.to_owned() },
        ),
    };
    Some(BotConnectionSuggestion { plugin_id: plugin_id.to_owned(), name, icon_id: plugin_id.to_owned(), setup_entry })
}
