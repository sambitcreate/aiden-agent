//! `main/handlers/mcp-preset-states.ts`: builds the `mcp:presets` response. One malformed saved
//! preset record must not take the whole directory down, so each preset resolves on its own and a
//! failure becomes that preset's `error` instead of rejecting the call.

use futures_util::future::BoxFuture;

use crate::catalog::ConnectorCatalogEntry;
use crate::server::McpServer;

/// `McpPresetStateRecord`.
#[derive(Debug, Clone, PartialEq)]
pub struct McpPresetStateRecord {
    /// The catalog preset.
    pub preset: ConnectorCatalogEntry,
    /// Its deterministic server id.
    pub server_id: String,
    /// Whether a saved record exists.
    pub configured: bool,
    /// Whether the saved record is switched on.
    pub enabled: bool,
    /// Whether its credential is usable.
    pub ready: bool,
    /// Stored sign-in stopped working (refresh rejected).
    pub needs_sign_in: bool,
    /// OAuth presets: a browser sign-in is stored (usable or not).
    pub has_session: bool,
    /// Why the saved record for this preset is unusable.
    pub error: Option<String>,
    /// The saved record itself failed validation, so setup must rebuild it.
    pub invalid_record: bool,
}

/// One preset's stored sign-in state (`signIn`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct McpPresetSignInState {
    /// Stored sign-in needs a refresh.
    pub needs_sign_in: bool,
    /// A browser sign-in is stored.
    pub has_session: bool,
}

/// The injected storage the response reads (`buildMcpPresetStates`' arguments).
pub trait McpPresetStatePorts: Send + Sync {
    /// Throws when a saved record cannot be used as this preset.
    fn validate(&self, server: &McpServer) -> Result<(), String>;

    /// Whether the preset's credential is ready.
    fn is_ready<'a>(
        &'a self,
        preset: &'a ConnectorCatalogEntry,
        server_id: &'a str,
        existing: Option<&'a McpServer>,
    ) -> BoxFuture<'a, Result<bool, String>>;

    /// OAuth sign-in state of a saved preset record; `None` for presets without browser sign-in.
    fn sign_in<'a>(
        &'a self,
        _preset: &'a ConnectorCatalogEntry,
        _server_id: &'a str,
        _existing: &'a McpServer,
    ) -> BoxFuture<'a, Option<McpPresetSignInState>> {
        Box::pin(async { None })
    }
}

/// `buildMcpPresetStates`: each preset resolves on its own.
pub async fn build_mcp_preset_states(
    presets: &[ConnectorCatalogEntry],
    servers: &[McpServer],
    ports: &dyn McpPresetStatePorts,
) -> Vec<McpPresetStateRecord> {
    let mut states = Vec::with_capacity(presets.len());
    for preset in presets {
        let server_id = crate::presets::preset_server_id(&preset.id);
        let existing = servers
            .iter()
            .find(|server| server.id == server_id && server.preset_id.as_deref() == Some(preset.id.as_str()));
        let base_configured = existing.is_some();
        let base_enabled = existing.map(|server| server.enabled).unwrap_or(true);
        let failed = |error: String, invalid_record: bool| McpPresetStateRecord {
            preset: preset.clone(),
            server_id: server_id.clone(),
            configured: base_configured,
            enabled: base_enabled,
            ready: false,
            needs_sign_in: false,
            has_session: false,
            error: Some(error),
            invalid_record,
        };
        if let Some(existing) = existing
            && let Err(error) = ports.validate(existing)
        {
            states.push(failed(error, true));
            continue;
        }
        match ports.is_ready(preset, &server_id, existing).await {
            Err(error) => states.push(failed(error, false)),
            Ok(ready) => {
                let sign_in = match existing {
                    Some(existing) => ports.sign_in(preset, &server_id, existing).await,
                    None => None,
                };
                states.push(McpPresetStateRecord {
                    preset: preset.clone(),
                    server_id,
                    configured: base_configured,
                    enabled: base_enabled,
                    ready,
                    needs_sign_in: sign_in.is_some_and(|state| state.needs_sign_in),
                    has_session: sign_in.is_some_and(|state| state.has_session),
                    error: None,
                    invalid_record: false,
                });
            }
        }
    }
    states
}
