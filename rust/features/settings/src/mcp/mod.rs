//! Settings → Connectors (`renderer/components/settings/mcp-settings.tsx`,
//! `mcp-preset-setup.tsx`, `mcp-mac-app-setup.tsx`, `mcp-exposure-controls.tsx`,
//! `mcp-preset-icons.tsx`).

pub mod fields;
pub mod icons;
pub mod view;

use std::collections::{BTreeMap, BTreeSet};

use aiden_mcp::dependents::McpServerDependents;
use aiden_mcp::handlers::McpPresetStateRecord;
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_mcp::status::McpStatusView;
use aiden_mcp::status_events::{McpLiveStatus, McpToolSummary};
use aiden_ui::components::overlay::DialogState;
use rune::TextEdit;

/// One environment entry in a pending stdio launch approval (`McpPendingLaunchApproval.env`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpPendingEnvEntry {
    pub name: String,
    pub value: Option<String>,
    pub unavailable: bool,
}

/// Pending stdio launch approval card (`McpPendingLaunchApproval`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpPendingLaunchApproval {
    pub server_id: String,
    pub fingerprint: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<McpPendingEnvEntry>,
}

pub use fields::{
    COMPOSIO_SERVICE_TOOL_NAME, McpOAuthClientSecretDraft, McpProviderAuthHandlers, McpSecretFieldDraft,
    McpShareableProviderView, PROVIDER_AUTH_NONE, PROVIDER_AUTH_SELECT_KEY, args_to_lines,
    composio_service_requires_review, is_composio_service_connection, lines_to_args, mcp_oauth_client_secret_draft,
    mcp_oauth_client_secret_value, mcp_oauth_metadata_field, mcp_oauth_metadata_field_error, mcp_provider_auth_fields,
    mcp_secret_field_drafts, mcp_secret_field_record, mcp_shareable_providers, new_secret_value,
    provider_connector_key_sharing, provider_key_shareable,
};
pub use icons::{
    COMPOSIO_ICON_PATH, IMCP_ICON_PATH, PLUGIN_ICON_CATALOG_IDS, PLUGIN_ICON_SLUGS, PresetIconMark, SIMPLE_ICON_PATHS,
    mcp_preset_icon, plugin_icon_initial, preset_icon_mark,
};
pub use view::page;

/// Options passed to `mcp:save`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct McpSaveOptions {
    pub approve_launch: bool,
    pub from_editor: bool,
}

/// Result of `mcp:oauthStatus`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpOAuthStatusView {
    pub authorized: bool,
    pub needs_sign_in: bool,
    pub has_session: bool,
    pub provider_authorized: bool,
}

/// Result of `mcp:authorize`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpAuthorizeResult {
    pub authorized: bool,
    pub connection_error: Option<String>,
}

/// Result of `mcp:macAppStatus`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpMacAppStatusView {
    pub supported: bool,
    pub installed: bool,
    pub open: bool,
    pub command: Option<String>,
}

/// Result of `mcp:composioWatch:inspect`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpWatchInspectResult {
    pub message: String,
}

/// Result of an async or immediate host call.
#[derive(Debug, Clone, PartialEq)]
pub enum McpHostCall<T> {
    Ready(Result<T, String>),
    /// Operation is in flight; caller will complete it later via the corresponding `finish_*`
    /// method on [`McpSettingsUi`].
    Pending,
}

impl<T> From<Result<T, String>> for McpHostCall<T> {
    fn from(value: Result<T, String>) -> Self {
        Self::Ready(value)
    }
}

/// Custom connector editor dialog state (`McpEditor`).
#[derive(Debug, Clone)]
pub struct McpEditorState {
    pub original: McpServer,
    pub is_new: bool,
    pub dialog: DialogState,
    pub name: TextEdit,
    pub description: TextEdit,
    pub transport: McpTransport,
    pub command: TextEdit,
    pub args: TextEdit,
    pub env: Vec<McpSecretFieldDraft>,
    pub url: TextEdit,
    pub headers: Vec<McpSecretFieldDraft>,
    pub oauth: bool,
    pub oauth_client_id: TextEdit,
    pub oauth_client_secret: McpOAuthClientSecretDraft,
    pub auth_server_metadata_url: TextEdit,
    pub auth_provider: String,
    pub approved_provider_connection: Option<String>,
    pub provider_authorizing: bool,
    pub authorizing: bool,
    /// Signed in, for the client ID and metadata address in `authorized_for`: editing either
    /// asks for a sign-in again (`setAuthorized(false)` on change).
    pub authorized: bool,
    pub authorized_for: (String, String),
    pub needs_sign_in: bool,
    pub has_session: bool,
    pub signing_out: bool,
    pub testing: bool,
    pub saving: bool,
    pub save_error: Option<String>,
    pub stored_for_sign_in: bool,
    pub saved_by_user: bool,
    pub cancelled_sign_in: bool,
    pub closed: bool,
    pub sign_in_save_pending: bool,
    pub connection_menu_open: bool,
    pub provider_menu_open: bool,
    pub focused_field: Option<String>,
    pub next_field_id: usize,
}

impl McpEditorState {
    pub fn open_for(server: McpServer, is_new: bool, oauth_status: Option<McpOAuthStatusView>) -> Self {
        let env = mcp_secret_field_drafts(&server.env);
        let headers = mcp_secret_field_drafts(&server.headers);
        let next_field_id = env.len() + headers.len() + 1;
        let (authorized, needs_sign_in, has_session, approved_provider_connection) = match oauth_status {
            Some(status) => {
                let approved = if status.provider_authorized {
                    Some(provider_connection(
                        server.auth_provider.as_deref().unwrap_or(""),
                        server.url.as_deref().unwrap_or(""),
                        server.transport,
                    ))
                } else {
                    None
                };
                (status.authorized && !status.needs_sign_in, status.needs_sign_in, status.has_session, approved)
            }
            None => (false, false, false, None),
        };
        Self {
            name: TextEdit::new(&server.name),
            description: TextEdit::new(server.description.as_deref().unwrap_or("")),
            transport: server.transport,
            command: TextEdit::new(server.command.as_deref().unwrap_or("")),
            args: TextEdit::new(args_to_lines(&server.args)),
            env,
            url: TextEdit::new(server.url.as_deref().unwrap_or("")),
            headers,
            oauth: server.oauth,
            oauth_client_id: TextEdit::new(server.oauth_client_id.as_deref().unwrap_or("")),
            oauth_client_secret: mcp_oauth_client_secret_draft(server.oauth_client_secret.as_deref()),
            auth_server_metadata_url: TextEdit::new(server.auth_server_metadata_url.as_deref().unwrap_or("")),
            auth_provider: server.auth_provider.clone().unwrap_or_default(),
            approved_provider_connection,
            provider_authorizing: false,
            authorizing: false,
            authorized,
            authorized_for: (
                server.oauth_client_id.clone().unwrap_or_default(),
                server.auth_server_metadata_url.clone().unwrap_or_default(),
            ),
            needs_sign_in,
            has_session,
            signing_out: false,
            testing: false,
            saving: false,
            save_error: None,
            stored_for_sign_in: false,
            saved_by_user: false,
            cancelled_sign_in: false,
            closed: false,
            sign_in_save_pending: false,
            connection_menu_open: false,
            provider_menu_open: false,
            focused_field: None,
            next_field_id,
            original: server,
            is_new,
            dialog: DialogState::default(),
        }
    }

    /// The sign-in inputs as typed: the client ID and the metadata address.
    fn sign_in_inputs(&self) -> (String, String) {
        (self.oauth_client_id.text.clone(), self.auth_server_metadata_url.text.clone())
    }

    /// `authorized`, cleared once the client ID or metadata address is edited.
    pub fn is_authorized(&self) -> bool {
        self.authorized && self.authorized_for == self.sign_in_inputs()
    }

    /// Records a sign-in (or a test's sign-in state) against the inputs as typed now.
    pub fn set_authorized(&mut self, authorized: bool) {
        self.authorized = authorized;
        self.authorized_for = self.sign_in_inputs();
    }

    /// Whether the client ID differs from the saved record's: a saved secret belongs to the
    /// previous client and is never sent with another client ID.
    pub fn oauth_client_id_changed(&self) -> bool {
        self.oauth_client_id.text.trim() != self.original.oauth_client_id.as_deref().unwrap_or("").trim()
    }

    /// The saved secret marker still applies (`secret.saved` and the client ID unchanged).
    pub fn oauth_client_secret_saved(&self) -> bool {
        self.oauth_client_secret.saved && !self.oauth_client_id_changed()
    }

    /// `onProviderChange(id)`: choosing a provider key turns off OAuth and drops custom headers,
    /// the metadata address and the pre-registered client, which can't be combined with it.
    pub fn set_auth_provider(&mut self, id: &str) {
        self.auth_provider = id.to_owned();
        self.approved_provider_connection = None;
        if !id.is_empty() {
            self.oauth = false;
            self.headers.clear();
            self.auth_server_metadata_url = TextEdit::default();
            self.oauth_client_id = TextEdit::default();
            self.oauth_client_secret = mcp_oauth_client_secret_draft(None);
        }
    }

    pub fn build(&self) -> McpServer {
        let is_stdio = self.transport == McpTransport::Stdio;
        let has_provider = !self.auth_provider.is_empty();
        let oauth_on = !is_stdio && self.oauth && !has_provider;
        let non_empty = |s: &str| {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        };
        McpServer {
            id: self.original.id.clone(),
            name: self.name.text.trim().to_owned(),
            description: non_empty(&self.description.text),
            transport: self.transport,
            command: if is_stdio { non_empty(&self.command.text) } else { None },
            args: if is_stdio { lines_to_args(&self.args.text) } else { Vec::new() },
            env: if is_stdio { mcp_secret_field_record(&self.env) } else { BTreeMap::new() },
            url: if !is_stdio { non_empty(&self.url.text) } else { None },
            headers: if !is_stdio { mcp_secret_field_record(&self.headers) } else { BTreeMap::new() },
            oauth: oauth_on,
            auth_server_metadata_url: if oauth_on { non_empty(&self.auth_server_metadata_url.text) } else { None },
            oauth_client_id: if oauth_on { non_empty(&self.oauth_client_id.text) } else { None },
            oauth_client_secret: if !oauth_on {
                None
            } else if self.oauth_client_secret.saved && self.oauth_client_id_changed() {
                // The saved secret belonged to the previous client ID.
                None
            } else {
                mcp_oauth_client_secret_value(&self.oauth_client_id.text, &self.oauth_client_secret)
            },
            auth_provider: if !is_stdio { non_empty(&self.auth_provider) } else { None },
            preset_id: None,
            enabled: self.original.enabled,
            exposure: self.original.exposure,
            hidden_tools: self.original.hidden_tools.clone(),
        }
    }
}

/// The connection a provider key approval binds to (`JSON.stringify([provider, url, transport])`).
pub fn provider_connection(provider: &str, url: &str, transport: McpTransport) -> String {
    format!("{provider}\u{1f}{}\u{1f}{}", url.trim(), transport.as_str())
}

/// Catalog preset setup dialog state (`PresetSetupDialog` / `MacAppSetupDialog`).
#[derive(Debug, Clone)]
pub struct PresetSetupState {
    pub state: McpPresetStateRecord,
    pub existing: Option<McpServer>,
    pub dialog: DialogState,
    pub name: TextEdit,
    pub url: TextEdit,
    pub api_key: TextEdit,
    pub has_key: bool,
    pub authorized: bool,
    pub needs_sign_in: bool,
    pub has_session: bool,
    pub signing_out: bool,
    pub enabled: bool,
    pub testing: bool,
    pub authorizing: bool,
    pub saving: bool,
    pub toggling: bool,
    pub connection_error: Option<String>,
    pub stored_for_sign_in: bool,
    pub confirmed: bool,
    pub cancelled_sign_in: bool,
    pub closed: bool,
    pub sign_in_save_pending: bool,
    pub mac_app: Option<McpMacAppStatusView>,
    pub mac_app_test_failed: bool,
    pub focused_field: Option<String>,
    /// The `Connection details` disclosure (Name and Server address).
    pub details_open: bool,
}

impl PresetSetupState {
    pub fn open_for(
        state: McpPresetStateRecord,
        existing: Option<McpServer>,
        mac_app: Option<McpMacAppStatusView>,
    ) -> Self {
        let initial_url = if state.invalid_record {
            state.preset.url.clone().unwrap_or_default()
        } else {
            existing.as_ref().and_then(|s| s.url.clone()).or_else(|| state.preset.url.clone()).unwrap_or_default()
        };
        let name = existing.as_ref().map_or_else(|| state.preset.name.clone(), |s| s.name.clone());
        let enabled = existing.as_ref().is_none_or(|s| s.enabled);
        Self {
            name: TextEdit::new(name),
            url: TextEdit::new(initial_url),
            api_key: TextEdit::default().secure(),
            has_key: state.ready,
            authorized: state.ready,
            needs_sign_in: state.needs_sign_in,
            has_session: state.has_session,
            signing_out: false,
            enabled,
            testing: false,
            authorizing: false,
            saving: false,
            toggling: false,
            connection_error: None,
            stored_for_sign_in: false,
            confirmed: false,
            cancelled_sign_in: false,
            closed: false,
            sign_in_save_pending: false,
            mac_app,
            mac_app_test_failed: false,
            focused_field: None,
            details_open: false,
            state,
            existing,
            dialog: DialogState::default(),
        }
    }

    pub fn build(&self) -> McpServer {
        let exposure = self.existing.as_ref().map_or_default(|s| s.exposure);
        let hidden_tools = self.existing.as_ref().map_or_default(|s| s.hidden_tools.clone());
        if self.state.preset.transport() == "stdio" {
            let cmd = self
                .mac_app
                .as_ref()
                .and_then(|m| m.command.clone())
                .or_else(|| self.existing.as_ref().and_then(|s| s.command.clone()));
            return McpServer {
                id: self.state.server_id.clone(),
                name: self.name.text.trim().to_owned(),
                transport: McpTransport::Stdio,
                command: cmd,
                args: Vec::new(),
                preset_id: Some(self.state.preset.id.clone()),
                enabled: self.enabled,
                exposure,
                hidden_tools,
                ..McpServer::default()
            };
        }
        let url = {
            let trimmed = self.url.text.trim();
            if trimmed.is_empty() { self.state.preset.url.clone() } else { Some(trimmed.to_owned()) }
        };
        McpServer {
            id: self.state.server_id.clone(),
            name: self.name.text.trim().to_owned(),
            transport: McpTransport::Http,
            url,
            oauth: self.state.preset.auth == aiden_mcp::catalog::McpPresetAuth::OAuth,
            preset_id: Some(self.state.preset.id.clone()),
            enabled: self.enabled,
            exposure,
            hidden_tools,
            ..McpServer::default()
        }
    }
}

/// Remove confirmation dialog state.
#[derive(Debug, Clone)]
pub struct McpRemoveState {
    pub server: McpServer,
    pub dialog: DialogState,
    pub busy: bool,
    pub error: Option<String>,
}

/// Disable-with-dependents confirmation dialog state.
#[derive(Debug, Clone)]
pub struct McpDisableState {
    pub server: McpServer,
    pub dependents: McpServerDependents,
    pub dialog: DialogState,
}

/// Transient UI state for Settings → Connectors (`McpSettings`).
#[derive(Debug, Clone, Default)]
pub struct McpSettingsUi {
    pub search: TextEdit,
    pub search_focused: bool,
    pub category: String,
    pub overflow_open: bool,
    pub resetting: bool,
    pub toggling: BTreeSet<String>,
    pub expanded_tools: BTreeSet<String>,
    pub loaded_tools: BTreeMap<String, Vec<McpToolSummary>>,
    pub loaded_revisions: BTreeMap<String, String>,
    pub tool_load_error: BTreeMap<String, String>,
    pub composio_watch_busy: bool,
    pub composio_calendar_busy: bool,
    pub composio_watch_status: Option<String>,
    pub composio_calendar_status: Option<String>,
    pub editing: Option<McpEditorState>,
    pub setup: Option<PresetSetupState>,
    pub removing: Option<McpRemoveState>,
    pub disabling: Option<McpDisableState>,
    /// Live status map overlaid by pushed `mcp:statusChanged` notifications.
    pub live_override: BTreeMap<String, McpLiveStatus>,
    /// Whether live status has been hydrated from the host for this mount.
    pub mounted: bool,
    pub next_custom_id: u64,
    /// Edited by an indexed field whose row is gone (the editor closed mid-event); discarded.
    pub scratch_edit: TextEdit,
    /// New records whose sign-in save was still pending when their dialog closed: removed once
    /// that save settles (`discardSignInRecord` in the save's `finally`).
    pub pending_discard: BTreeSet<String>,
    /// The page heading's and the Directory's `InfoHint`s.
    pub heading_hint_open: bool,
    pub directory_hint_open: bool,
}

impl McpSettingsUi {
    pub fn active_category(&self) -> &str {
        if self.category.is_empty() { "all" } else { &self.category }
    }

    /// Applies a pushed `mcp:statusChanged` event (`emitNotification`).
    pub fn apply_live_status(&mut self, status: McpLiveStatus) {
        if status.removed {
            self.live_override.remove(&status.server_id);
            self.loaded_tools.remove(&status.server_id);
            self.loaded_revisions.remove(&status.server_id);
        } else {
            let rev_changed = self.loaded_revisions.get(&status.server_id) != status.tools_revision.as_ref();
            if rev_changed {
                self.loaded_tools.remove(&status.server_id);
                if let Some(rev) = &status.tools_revision {
                    self.loaded_revisions.insert(status.server_id.clone(), rev.clone());
                } else {
                    self.loaded_revisions.remove(&status.server_id);
                }
            }
            self.live_override.insert(status.server_id.clone(), status);
        }
    }

    /// Marks the page unmounted so returning to Connectors refreshes `mcp:liveStatus`.
    pub fn unmount(&mut self) {
        self.mounted = false;
        self.live_override.clear();
    }

    /// Completes an async toggle initiated for `server_id`.
    pub fn finish_toggle(&mut self, server_id: &str) {
        self.toggling.remove(server_id);
    }

    /// Completes an async Composio watch inspection.
    pub fn finish_composio_watch(&mut self, result: Result<McpWatchInspectResult, String>) {
        self.composio_watch_busy = false;
        self.composio_watch_status = Some(match result {
            Ok(r) => r.message,
            Err(_) => "The check could not finish. Review the existing Composio connection and try again.".to_owned(),
        });
    }

    /// Completes an async Composio Calendar read check.
    pub fn finish_composio_calendar(&mut self, result: Result<McpWatchInspectResult, String>) {
        self.composio_calendar_busy = false;
        self.composio_calendar_status = Some(match result {
            Ok(r) => r.message,
            Err(_) => {
                "The Calendar read check could not finish. Review the existing connection and try again.".to_owned()
            }
        });
    }
}

/// Helper to summarize a server's `McpStatusView` for toasts.
pub fn format_test_status_toast(status: &McpStatusView) -> Result<String, String> {
    if status.connected {
        let noun = if status.tool_count == 1 { "tool" } else { "tools" };
        Ok(format!("Connected — {} {noun} available.", status.tool_count))
    } else {
        Err(format!("Connection failed: {}", status.error.as_deref().unwrap_or("unknown error")))
    }
}
