//! `renderer/lib/mcp-preset-state.ts`: connector-card and MCP-row presentation derived from saved
//! preset state and the live connection.

use crate::catalog::McpPresetAuth;
use crate::exposure::McpExposure;
use crate::server::{McpServer, McpTransport};

/// `mcpPresetCredentialReady`.
pub fn mcp_preset_credential_ready(
    auth: &McpPresetAuth,
    has_stored_key: bool,
    draft_key: &str,
    authorized: bool,
) -> bool {
    match auth {
        McpPresetAuth::ApiKey { .. } => has_stored_key || !draft_key.trim().is_empty(),
        McpPresetAuth::OAuth => authorized,
        McpPresetAuth::None => true,
    }
}

/// `McpCardStatusColor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpCardStatusColor {
    /// Connected.
    Green,
    /// Failed or needs repair.
    Red,
    /// Needs a credential or sign-in.
    Warning,
    /// Idle, connecting, off, or not yet connected.
    Gray,
}

impl McpCardStatusColor {
    /// The token name the renderer maps to its status fill.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Green => "green",
            Self::Red => "red",
            Self::Warning => "warning",
            Self::Gray => "gray",
        }
    }
}

/// The badge on a connector card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpCardStatus {
    /// Badge label.
    pub label: String,
    /// Badge colour token.
    pub color: McpCardStatusColor,
}

/// The saved state a card reads (`McpPresetState` minus the preset record).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpPresetStateView {
    /// The preset's authentication kind.
    pub auth: McpPresetAuth,
    /// Whether a saved record exists.
    pub configured: bool,
    /// Whether the model may use it.
    pub enabled: bool,
    /// Whether its credential is usable.
    pub ready: bool,
    /// A broken sign-in.
    pub needs_sign_in: bool,
    /// A saved record that cannot be used.
    pub error: Option<String>,
}

/// `McpLiveStatus` as the cards read it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct McpLiveStatusView {
    /// `connecting`, `connected`, `failed`, `closed`, or absent.
    pub state: Option<String>,
    /// Need a fresh sign-in.
    pub needs_sign_in: bool,
    /// The last failure, bounded.
    pub error: Option<String>,
    /// Tool count from the last discovery.
    pub tool_count: Option<usize>,
}

/// `mcpPresetCardStatus`: saved state says whether it is set up; the live connection decides the
/// rest, so a failing connection is never shown as connected and nothing turns green early.
pub fn mcp_preset_card_status(
    state: &McpPresetStateView,
    live: Option<&McpLiveStatusView>,
    live_loaded: bool,
) -> Option<McpCardStatus> {
    if !state.configured {
        return None;
    }
    if state.error.is_some() {
        return Some(McpCardStatus { label: "Needs repair".to_owned(), color: McpCardStatusColor::Red });
    }
    if !state.ready {
        return Some(McpCardStatus {
            label: if state.auth == McpPresetAuth::OAuth { "Needs sign-in" } else { "Needs key" }.to_owned(),
            color: McpCardStatusColor::Warning,
        });
    }
    if !state.enabled {
        return Some(McpCardStatus { label: "Off".to_owned(), color: McpCardStatusColor::Gray });
    }
    if live.is_some_and(|live| live.needs_sign_in) || state.needs_sign_in {
        return Some(McpCardStatus { label: "Needs sign-in".to_owned(), color: McpCardStatusColor::Warning });
    }
    if !live_loaded {
        return None;
    }
    let (label, color) = match live.and_then(|live| live.state.as_deref()) {
        Some("connected") => ("Connected", McpCardStatusColor::Green),
        Some("failed") => ("Couldn’t connect", McpCardStatusColor::Red),
        Some("connecting") => ("Connecting…", McpCardStatusColor::Gray),
        Some("closed") => ("Idle", McpCardStatusColor::Gray),
        _ => ("Not connected yet", McpCardStatusColor::Gray),
    };
    Some(McpCardStatus { label: label.to_owned(), color })
}

/// `mcpServerEditorKind`.
pub fn mcp_server_editor_kind(server: &McpServer, presets_loaded: bool, presets: &[(String, String)]) -> &'static str {
    let Some(preset_id) = server.preset_id.as_deref() else { return "custom" };
    if !presets_loaded {
        return "loading";
    }
    if presets.iter().any(|(server_id, id)| server_id == &server.id && id == preset_id) {
        "preset"
    } else {
        "missing-preset"
    }
}

/// `mcpServerDraftForEditor`: a removed preset reopens as a custom draft so save is not origin-locked.
pub fn mcp_server_draft_for_editor(server: &McpServer, kind: &str) -> McpServer {
    if kind != "missing-preset" {
        return server.clone();
    }
    McpServer { preset_id: None, ..server.clone() }
}

/// `McpLiveTone`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpLiveTone {
    /// Connected.
    Green,
    /// Failed.
    Red,
    /// Needs sign-in.
    Warning,
    /// Idle or connecting.
    Neutral,
}

/// What a configured row says about its live connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpLiveStatusLine {
    /// Line label.
    pub label: String,
    /// Line tone.
    pub tone: McpLiveTone,
    /// The bounded error, for a failed connection.
    pub error: Option<String>,
}

/// `mcpLiveStatusView`.
pub fn mcp_live_status_view(status: Option<&McpLiveStatusView>, enabled: bool) -> Option<McpLiveStatusLine> {
    if !enabled {
        return None;
    }
    if status.is_some_and(|status| status.needs_sign_in) {
        return Some(McpLiveStatusLine { label: "Needs sign-in".to_owned(), tone: McpLiveTone::Warning, error: None });
    }
    let (label, tone) = match status.and_then(|status| status.state.as_deref()) {
        Some("connected") => ("Connected", McpLiveTone::Green),
        Some("connecting") => ("Connecting…", McpLiveTone::Neutral),
        Some("failed") => ("Couldn’t connect", McpLiveTone::Red),
        Some("closed") => ("Idle", McpLiveTone::Neutral),
        _ => ("Not connected yet", McpLiveTone::Neutral),
    };
    Some(McpLiveStatusLine { label: label.to_owned(), tone, error: status.and_then(|status| status.error.clone()) })
}

/// `mcpServerTileStatus`: the one status word on a saved connector's tile and its page header. A
/// launch waiting for approval comes first; a catalog connector then follows its card status; a
/// custom one follows the live connection.
pub fn mcp_server_tile_status(
    server: &McpServer,
    live: Option<&McpLiveStatusView>,
    live_loaded: bool,
    preset_state: Option<&McpPresetStateView>,
    awaiting_approval: bool,
) -> Option<McpCardStatus> {
    if awaiting_approval {
        return Some(McpCardStatus { label: "Needs approval".to_owned(), color: McpCardStatusColor::Warning });
    }
    // A catalog connector's status needs its preset state: show nothing rather than a guess while it loads.
    if server.preset_id.is_some() && preset_state.is_none() {
        return None;
    }
    if let Some(state) = preset_state.filter(|state| state.configured) {
        return mcp_preset_card_status(state, live, live_loaded);
    }
    if !server.enabled {
        return Some(McpCardStatus { label: "Off".to_owned(), color: McpCardStatusColor::Gray });
    }
    if !live_loaded {
        return None;
    }
    let view = mcp_live_status_view(live, true)?;
    let color = match view.tone {
        McpLiveTone::Green => McpCardStatusColor::Green,
        McpLiveTone::Red => McpCardStatusColor::Red,
        McpLiveTone::Warning => McpCardStatusColor::Warning,
        McpLiveTone::Neutral => McpCardStatusColor::Gray,
    };
    Some(McpCardStatus { label: view.label, color })
}

/// One sentence naming what relies on a server, or `None` when nothing does.
pub fn mcp_dependents_summary(schedules: &[String], bots: &[String]) -> Option<String> {
    let quote = |names: &[String]| names.iter().map(|name| format!("“{name}”")).collect::<Vec<_>>().join(", ");
    let mut parts = Vec::new();
    if !schedules.is_empty() {
        parts.push(format!(
            "{} {}",
            if schedules.len() == 1 { "Scheduled task" } else { "Scheduled tasks" },
            quote(schedules)
        ));
    }
    if !bots.is_empty() {
        parts.push(format!("{} {}", if bots.len() == 1 { "Bot" } else { "Bots" }, quote(bots)));
    }
    (!parts.is_empty()).then(|| parts.join(" and "))
}

/// `mcpConnectionChanged`: fields that decide where and how Aiden connects.
pub fn mcp_connection_changed(saved: &McpServer, draft: &McpServer) -> bool {
    fn pick(server: &McpServer) -> String {
        let map = |map: &std::collections::BTreeMap<String, String>| {
            if map.is_empty() { aiden_json::Value::Null } else { server_map(map) }
        };
        aiden_json::to_string(&aiden_json::Value::Array(vec![
            aiden_json::Value::from(server.transport.as_str()),
            server.command.as_deref().map_or(aiden_json::Value::Null, aiden_json::Value::from),
            aiden_json::Value::Array(server.args.iter().map(|arg| aiden_json::Value::from(arg.as_str())).collect()),
            server.url.as_deref().map_or(aiden_json::Value::Null, aiden_json::Value::from),
            map(&server.env),
            map(&server.headers),
            aiden_json::Value::Bool(server.oauth),
            server.auth_server_metadata_url.as_deref().map_or(aiden_json::Value::Null, aiden_json::Value::from),
            server.oauth_client_id.as_deref().map_or(aiden_json::Value::Null, aiden_json::Value::from),
            server.oauth_client_secret.as_deref().map_or(aiden_json::Value::Null, aiden_json::Value::from),
            server.auth_provider.as_deref().map_or(aiden_json::Value::Null, aiden_json::Value::from),
        ]))
    }
    pick(saved) != pick(draft)
}

fn server_map(map: &std::collections::BTreeMap<String, String>) -> aiden_json::Value {
    let mut object = aiden_json::Object::new();
    for (key, value) in map {
        object.insert(key.clone(), aiden_json::Value::from(value.as_str()));
    }
    aiden_json::Value::Object(object)
}

/// The transport a server record uses (`McpTransport` re-export convenience).
pub fn is_stdio(server: &McpServer) -> bool {
    server.transport == McpTransport::Stdio
}

/// The exposure a server record uses (`McpExposure` re-export convenience).
pub fn exposure(server: &McpServer) -> McpExposure {
    server.exposure
}
